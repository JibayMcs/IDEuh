//! États stockés en texte dans SQLite et transmis tels quels à l'interface : une énumération
//! Rust, son nom en base (et en JSON), et les conversions dans les deux sens.

/// Déclare une énumération dont chaque variante a un nom texte, utilisé par serde et SQLite.
macro_rules! sql_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $text:literal, )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
        pub enum $name {
            $( $(#[$vmeta])* #[serde(rename = $text)] $variant, )+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $text, )+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $( $text => Some(Self::$variant), )+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl rusqlite::types::ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
                Ok(self.as_str().into())
            }
        }

        impl rusqlite::types::FromSql for $name {
            fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                let text = value.as_str()?;
                Self::parse(text).ok_or_else(|| {
                    rusqlite::types::FromSqlError::Other(
                        format!("{} inconnu : {text}", stringify!($name)).into(),
                    )
                })
            }
        }
    };
}

pub(crate) use sql_enum;

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    sql_enum! {
        /// Exemple.
        pub enum Color {
            Red = "red",
            DarkBlue = "dark-blue",
        }
    }

    #[test]
    fn round_trips() {
        assert_eq!(serde_json::to_string(&Color::DarkBlue).unwrap(), r#""dark-blue""#);
        assert_eq!(Color::parse("red"), Some(Color::Red));
        let db = Connection::open_in_memory().unwrap();
        let c: Color = db.query_row("SELECT ?1", [Color::DarkBlue], |r| r.get(0)).unwrap();
        assert_eq!(c, Color::DarkBlue);
        assert!(db.query_row("SELECT 'vert'", [], |r| r.get::<_, Color>(0)).is_err());
    }
}
