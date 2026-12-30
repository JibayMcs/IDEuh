//! Traductions partagées avec la version Tauri : `locales/<langue>/<domaine>.json` à la racine du
//! dépôt, embarquées à la compilation (voir `build.rs`). Le module est dans le cœur, et non dans
//! `native/`, pour être testé sans interface et servir à toute version d'IDEuh.
//!
//! Même logique que `src/lib/i18n.ts` : clé « domaine.chemin », pluriel `<clé>_one` / `<clé>_other`
//! choisi d'après le paramètre numérique `count`, repli sur le français puis l'anglais, clé rendue
//! telle quelle si elle manque, `{nom}` remplacé par le paramètre du même nom.

pub mod dates;

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use crate::settings::Language;

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

/// Langue de l'hôte qui affiche les erreurs du cœur telles quelles (0 : aucune).
static UI_LANG: AtomicU8 = AtomicU8::new(0);

/// Déclare la langue de l'interface : les erreurs destinées à l'utilisateur
/// ([`crate::error::Error::NewerDatabase`]) s'écrivent alors dans cette langue. La version Tauri
/// ne la déclare pas, elle reconnaît le texte d'origine (`reportError`).
pub fn set_ui_lang(lang: Lang) {
    UI_LANG.store(
        match lang {
            Lang::Fr => 1,
            Lang::En => 2,
        },
        Ordering::Relaxed,
    );
}

pub(crate) fn ui_lang() -> Option<Lang> {
    match UI_LANG.load(Ordering::Relaxed) {
        1 => Some(Lang::Fr),
        2 => Some(Lang::En),
        _ => None,
    }
}

/// Langue affichée.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Fr,
    En,
}

impl Lang {
    /// Langue du réglage ; « auto » : français si la locale du système l'est, anglais sinon.
    pub fn from_setting(setting: Language, system_locale: &str) -> Self {
        match setting {
            Language::Fr => Self::Fr,
            Language::En => Self::En,
            Language::Auto if system_locale.to_lowercase().starts_with("fr") => Self::Fr,
            Language::Auto => Self::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Fr => "fr",
            Self::En => "en",
        }
    }

    /// En français 0 et 1 sont au singulier, en anglais seul 1 l'est.
    fn plural_suffix(self, count: i64) -> &'static str {
        let n = count.unsigned_abs();
        let one = match self {
            Self::Fr => n < 2,
            Self::En => n == 1,
        };
        if one { "one" } else { "other" }
    }
}

/// Valeur d'un paramètre. Seul un nombre nommé `count` choisit un pluriel.
#[derive(Debug, Clone)]
pub enum Param<'a> {
    Text(Cow<'a, str>),
    Number(i64),
}

impl<'a> From<&'a str> for Param<'a> {
    fn from(value: &'a str) -> Self {
        Self::Text(value.into())
    }
}

impl<'a> From<&'a String> for Param<'a> {
    fn from(value: &'a String) -> Self {
        Self::Text(value.into())
    }
}

impl From<String> for Param<'_> {
    fn from(value: String) -> Self {
        Self::Text(value.into())
    }
}

impl From<i64> for Param<'_> {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<u32> for Param<'_> {
    fn from(value: u32) -> Self {
        Self::Number(value.into())
    }
}

impl From<usize> for Param<'_> {
    fn from(value: usize) -> Self {
        Self::Number(value.try_into().unwrap_or(i64::MAX))
    }
}

/// Textes des deux langues, à plat.
#[derive(Default)]
pub struct Catalog {
    fr: HashMap<String, String>,
    en: HashMap<String, String>,
}

impl Catalog {
    /// `fr` et `en` : un couple (domaine, contenu JSON) par fichier.
    pub fn parse(fr: &[(&str, &str)], en: &[(&str, &str)]) -> Result<Self, serde_json::Error> {
        let load = |files: &[(&str, &str)]| {
            let mut out = HashMap::new();
            for (domain, json) in files {
                flatten(serde_json::from_str(json)?, domain, &mut out);
            }
            Ok::<_, serde_json::Error>(out)
        };
        Ok(Self {
            fr: load(fr)?,
            en: load(en)?,
        })
    }

    fn texts(&self, lang: Lang) -> &HashMap<String, String> {
        match lang {
            Lang::Fr => &self.fr,
            Lang::En => &self.en,
        }
    }

    /// La clé a-t-elle un texte dans cette langue, sans repli (formes du pluriel comprises) ?
    pub fn has(&self, lang: Lang, key: &str) -> bool {
        let texts = self.texts(lang);
        texts.contains_key(key) || texts.contains_key(&format!("{key}_other"))
    }

    /// Texte traduit, paramètres remplacés. Voir la documentation du module.
    pub fn translate<'a>(&'a self, lang: Lang, key: &'a str, params: &[(&str, Param)]) -> Cow<'a, str> {
        let texts = self.texts(lang);
        let count = params.iter().find_map(|(name, value)| match value {
            Param::Number(n) if *name == "count" => Some(*n),
            _ => None,
        });
        let plural = count
            .map(|n| format!("{key}_{}", lang.plural_suffix(n)))
            .filter(|k| texts.contains_key(k) || self.fr.contains_key(k));
        let k = plural.as_deref().unwrap_or(key);
        match texts.get(k).or_else(|| self.fr.get(k)).or_else(|| self.en.get(k)) {
            None => Cow::Borrowed(key),
            Some(text) if params.is_empty() => Cow::Borrowed(text),
            Some(text) => Cow::Owned(interpolate(text, params)),
        }
    }
}

fn flatten(value: Value, prefix: &str, out: &mut HashMap<String, String>) {
    match value {
        Value::String(text) => {
            out.insert(prefix.to_string(), text);
        }
        Value::Object(map) => {
            for (key, value) in map {
                flatten(value, &format!("{prefix}.{key}"), out);
            }
        }
        _ => {}
    }
}

/// Remplace chaque `{nom}` connu, en une passe : une valeur contenant des accolades reste telle
/// quelle, comme un `{nom}` sans paramètre.
fn interpolate(text: &str, params: &[(&str, Param)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let end = rest[1..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .map(|i| i + 1);
        let found = end
            .filter(|&end| end > 1 && rest[end..].starts_with('}'))
            .and_then(|end| Some((end, params.iter().find(|(name, _)| *name == &rest[1..end])?)));
        match found {
            Some((end, (_, value))) => {
                match value {
                    Param::Text(text) => out.push_str(text),
                    Param::Number(n) => out.push_str(&n.to_string()),
                }
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Les traductions du dépôt. Un test vérifie qu'elles se lisent.
pub fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> = LazyLock::new(|| Catalog::parse(FR, EN).expect("traductions de locales/"));
    &CATALOG
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn sample() -> Catalog {
        Catalog::parse(
            &[(
                "d",
                r#"{"a": {"b": "Bonjour {nom}"}, "f_one": "{count} fichier", "f_other": "{count} fichiers",
                    "seul": "Français", "brut": "{x} {y} { z } {}"}"#,
            )],
            &[(
                "d",
                r#"{"a": {"b": "Hello {nom}"}, "f_one": "{count} file", "f_other": "{count} files",
                    "only": "English"}"#,
            )],
        )
        .unwrap()
    }

    #[test]
    fn falls_back_to_french_then_english_then_the_key() {
        let c = sample();
        assert_eq!(c.translate(Lang::En, "d.seul", &[]), "Français");
        assert_eq!(c.translate(Lang::Fr, "d.only", &[]), "English");
        assert_eq!(
            c.translate(Lang::Fr, "nulle.part", &[("count", 2usize.into())]),
            "nulle.part"
        );
    }

    #[test]
    fn interpolates_like_the_web_version() {
        let c = sample();
        assert_eq!(c.translate(Lang::Fr, "d.a.b", &[("nom", "Ada".into())]), "Bonjour Ada");
        // Paramètre absent ou accolades sans nom : laissés tels quels ; une valeur n'est pas relue.
        assert_eq!(c.translate(Lang::Fr, "d.a.b", &[]), "Bonjour {nom}");
        assert_eq!(
            c.translate(Lang::Fr, "d.brut", &[("x", "{y}".into())]),
            "{y} {y} { z } {}"
        );
    }

    #[test]
    fn plurals_follow_the_language() {
        let c = sample();
        let f = |lang, n: i64| c.translate(lang, "d.f", &[("count", n.into())]).into_owned();
        assert_eq!(f(Lang::Fr, 0), "0 fichier");
        assert_eq!(f(Lang::Fr, 2), "2 fichiers");
        assert_eq!(f(Lang::En, 0), "0 files");
        assert_eq!(f(Lang::En, -1), "-1 file");
        // Un texte à la place d'un nombre ne choisit pas de pluriel.
        assert_eq!(c.translate(Lang::Fr, "d.f", &[("count", "2".into())]), "d.f");
    }

    #[test]
    fn language_setting_and_system_locale() {
        assert_eq!(Lang::from_setting(Language::Auto, "fr-FR"), Lang::Fr);
        assert_eq!(Lang::from_setting(Language::Auto, "FR_be"), Lang::Fr);
        assert_eq!(Lang::from_setting(Language::Auto, "de-DE"), Lang::En);
        assert_eq!(Lang::from_setting(Language::Auto, ""), Lang::En);
        assert_eq!(Lang::from_setting(Language::En, "fr-FR"), Lang::En);
        assert_eq!(Lang::from_setting(Language::Fr, "en-US"), Lang::Fr);
    }

    #[test]
    fn the_shared_files_have_the_same_keys() {
        let c = catalog();
        let keys = |texts: &HashMap<String, String>| texts.keys().cloned().collect::<BTreeSet<_>>();
        assert_eq!(keys(&c.fr), keys(&c.en));
        assert_eq!(c.translate(Lang::En, "common.views.changes", &[]), "Changes");
    }
}
