//! Commandes slash intégrées de Claude Code, lues dans `slash_commands.json`, que la version Tauri
//! importe aussi (`src/lib/slashCommands.ts`). Celles de l'utilisateur, du projet et des plugins
//! sont lues à part ([`crate::claude_cli::project_commands`]).

use std::collections::HashMap;
use std::sync::LazyLock;

use regex::Regex;
use serde::Deserialize;

use crate::i18n::Lang;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    /// Version de Claude Code décrite par la liste, et sa page de référence.
    pub version: String,
    pub url: String,
    /// Mots français des arguments et leur équivalent anglais.
    arg_words: HashMap<String, String>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Deserialize)]
pub struct Group {
    /// Clé de traduction (`slash.categories.<category>`).
    pub category: String,
    pub commands: Vec<Builtin>,
}

#[derive(Debug, Deserialize)]
pub struct Builtin {
    /// Nom sans la barre oblique, aussi clé de sa description (`slash.commands.<name>`).
    pub name: String,
    /// `<arg>` obligatoire, `[arg]` facultatif ; vide sans argument.
    #[serde(default)]
    pub args: String,
    /// `skill` ou `workflow` ; absent : commande.
    pub kind: Option<String>,
}

pub fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
        serde_json::from_str(include_str!("slash_commands.json")).expect("slash_commands.json invalide")
    });
    &CATALOG
}

/// Arguments dans la langue de l'interface (les mots-clés de Claude restent tels quels).
pub fn localize_args(args: &str, lang: Lang) -> String {
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}-]+").unwrap());
    if lang == Lang::Fr {
        return args.to_string();
    }
    WORD.replace_all(args, |found: &regex::Captures| {
        let word = &found[0];
        catalog().arg_words.get(word).map_or(word, String::as_str).to_string()
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_described() {
        let texts = crate::i18n::catalog();
        for group in &catalog().groups {
            for command in &group.commands {
                let key = format!("slash.commands.{}", command.name);
                assert_ne!(texts.translate(Lang::Fr, &key, &[]), key);
            }
        }
    }

    #[test]
    fn arguments_follow_the_language() {
        assert_eq!(localize_args("[nom] <chemin>", Lang::En), "[name] <path>");
        assert_eq!(localize_args("[nom]", Lang::Fr), "[nom]");
    }
}
