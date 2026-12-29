//! Lignes affichées des portées et des variables dépliées.

use std::collections::BTreeMap;

use ideuh_core::dap_session::{Scope, Variable};

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Row {
    Scope {
        scope: Scope,
        open: bool,
    },
    Variable {
        variable: Variable,
        depth: usize,
        open: bool,
    },
}

impl Row {
    /// Référence à déplier ou replier (0 : rien dessous), et si elle est dépliée.
    pub fn reference(&self) -> (i64, bool) {
        match self {
            Self::Scope { scope, open } => (scope.variables_reference, *open),
            Self::Variable { variable, open, .. } => (variable.variables_reference, *open),
        }
    }
}

type Children = BTreeMap<i64, Vec<Variable>>;

pub(super) fn rows(scopes: &[Scope], children: &Children) -> Vec<Row> {
    let mut rows = Vec::new();
    for scope in scopes {
        let open = children.contains_key(&scope.variables_reference);
        let scope = scope.clone();
        let reference = scope.variables_reference;
        rows.push(Row::Scope { scope, open });
        add(reference, children, &mut Vec::new(), &mut rows);
    }
    rows
}

/// `parents` : références déjà dépliées au-dessus. Un objet qui se contient, chez un adaptateur qui
/// lui garde la même référence, se déplierait sans fin.
fn add(reference: i64, children: &Children, parents: &mut Vec<i64>, rows: &mut Vec<Row>) {
    parents.push(reference);
    for variable in children.get(&reference).into_iter().flatten() {
        let below = variable.variables_reference;
        let open = children.contains_key(&below) && !parents.contains(&below);
        rows.push(Row::Variable {
            variable: variable.clone(),
            depth: parents.len() - 1,
            open,
        });
        if open {
            add(below, children, parents, rows);
        }
    }
    parents.pop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_variables_show_their_children_once() {
        let variable = |name: &str, variables_reference| Variable {
            name: name.into(),
            value: String::new(),
            type_name: None,
            variables_reference,
        };
        let scope = |name: &str, variables_reference| Scope {
            name: name.into(),
            variables_reference,
        };
        let children = [
            (1, vec![variable("x", 0), variable("moi", 5)]),
            (5, vec![variable("moi", 5), variable("fermé", 6)]),
        ];
        let rows = rows(&[scope("Local", 1), scope("Global", 2)], &children.into());
        let shown: Vec<_> = rows
            .iter()
            .map(|row| match row {
                Row::Scope { scope, open } => (scope.name.as_str(), 0, *open),
                Row::Variable {
                    variable,
                    depth,
                    open,
                } => (variable.name.as_str(), *depth, *open),
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Local", 0, true),
                ("x", 0, false),
                ("moi", 0, true),
                ("moi", 1, false),
                ("fermé", 1, false),
                ("Global", 0, false),
            ]
        );
    }
}
