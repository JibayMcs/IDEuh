//! Traductions : `native/locales/fr.json` et `en.json`, une clé par texte, embarquées dans le
//! binaire. Un test refuse une clé présente dans une seule langue.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::SharedString;
use ideuh_core::settings::Language;

type Texts = HashMap<String, SharedString>;

static FR: LazyLock<Texts> = LazyLock::new(|| parse(include_str!("../../locales/fr.json")));
static EN: LazyLock<Texts> = LazyLock::new(|| parse(include_str!("../../locales/en.json")));
static FRENCH: AtomicBool = AtomicBool::new(true);

fn parse(json: &str) -> Texts {
    let texts: HashMap<String, String> = serde_json::from_str(json).expect("traductions");
    texts.into_iter().map(|(k, v)| (k, v.into())).collect()
}

/// Langue de l'interface, d'après les réglages.
pub fn set_language(language: Language) {
    let french = match language {
        Language::Fr => true,
        Language::En => false,
        Language::Auto => is_french(&sys_locale::get_locale().unwrap_or_default()),
    };
    FRENCH.store(french, Ordering::Relaxed);
    // Textes des composants de gpui-component.
    gpui_component::set_locale(if french { "fr" } else { "en" });
}

fn is_french(locale: &str) -> bool {
    locale.to_lowercase().starts_with("fr")
}

/// Texte de la clé dans la langue courante. Une clé inconnue s'affiche telle quelle.
pub fn t(key: &str) -> SharedString {
    let texts = if FRENCH.load(Ordering::Relaxed) {
        &FR
    } else {
        &EN
    };
    texts
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string().into())
}

/// Comme [`t`], en remplaçant `{nom}` par la valeur de `nom`.
pub fn t_with(key: &str, values: &[(&str, &str)]) -> SharedString {
    let mut text = t(key).to_string();
    for (name, value) in values {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    text.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn both_languages_have_the_same_keys() {
        let keys = |texts: &Texts| texts.keys().cloned().collect::<BTreeSet<_>>();
        assert_eq!(keys(&FR), keys(&EN));
    }

    #[test]
    fn unknown_keys_and_system_locales() {
        assert_eq!(t("cle.inconnue"), "cle.inconnue");
        assert!(is_french("fr-FR") && is_french("FR") && !is_french("en-US") && !is_french(""));
    }
}
