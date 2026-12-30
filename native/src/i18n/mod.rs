//! Langue courante de l'interface. Les textes (`locales/`, repris de la version Tauri) et les
//! règles de repli, d'interpolation et de pluriel sont dans le cœur (`ideuh_core::i18n`).

use gpui::SharedString;
use ideuh_core::i18n::{Lang, Param, catalog};
use ideuh_core::settings::Language;

/// Langue commune à tout le processus.
#[cfg(not(test))]
mod current {
    use std::sync::atomic::{AtomicBool, Ordering};

    static FRENCH: AtomicBool = AtomicBool::new(true);

    pub fn set(french: bool) {
        FRENCH.store(french, Ordering::Relaxed);
    }

    pub fn french() -> bool {
        FRENCH.load(Ordering::Relaxed)
    }
}

/// Dans les tests, une langue par fil : ils tournent en parallèle, et chaque test de fenêtre pose
/// la sienne (`ui::init`) sans changer celle des autres.
#[cfg(test)]
mod current {
    use std::cell::Cell;

    thread_local! {
        static FRENCH: Cell<bool> = const { Cell::new(true) };
    }

    pub fn set(french: bool) {
        FRENCH.set(french);
    }

    pub fn french() -> bool {
        FRENCH.get()
    }
}

/// Langue de l'interface, d'après les réglages ; « auto » suit la langue du système.
pub fn set_language(language: Language) {
    // Dans les tests, pas la langue de la machine : un fil de fond garde le français par défaut.
    let locale = if cfg!(test) {
        "fr".into()
    } else {
        sys_locale::get_locale().unwrap_or_default()
    };
    let lang = Lang::from_setting(language, &locale);
    current::set(lang == Lang::Fr);
    // Erreurs écrites par le cœur (base trop récente).
    ideuh_core::i18n::set_ui_lang(lang);
    // Textes des composants de gpui-component.
    gpui_component::set_locale(lang.code());
}

/// Langue affichée.
pub fn lang() -> Lang {
    if current::french() {
        Lang::Fr
    } else {
        Lang::En
    }
}

fn translate(key: &str, params: &[(&str, Param)]) -> SharedString {
    catalog().translate(lang(), key, params).into_owned().into()
}

/// Texte de la clé « domaine.chemin » dans la langue courante. Une clé inconnue s'affiche telle
/// quelle.
pub fn t(key: &str) -> SharedString {
    translate(key, &[])
}

/// Comme [`t`], en remplaçant `{nom}` par la valeur de `nom`.
pub fn t_with(key: &str, values: &[(&str, &str)]) -> SharedString {
    let params: Vec<(&str, Param)> = values.iter().map(|&(n, v)| (n, v.into())).collect();
    translate(key, &params)
}

/// Comme [`t_with`], avec un nombre `{count}` qui choisit la forme du pluriel.
pub fn t_count(key: &str, count: i64, values: &[(&str, &str)]) -> SharedString {
    let mut params: Vec<(&str, Param)> = values.iter().map(|&(n, v)| (n, v.into())).collect();
    params.push(("count", count.into()));
    translate(key, &params)
}

/// Taille en octets ([`ideuh_core::disk::human`]), avec le séparateur décimal de la langue.
pub fn byte_size(bytes: u64) -> String {
    let text = ideuh_core::disk::human(bytes);
    match lang() {
        Lang::Fr => text.replace('.', ","),
        Lang::En => text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_chosen_language() {
        set_language(Language::En);
        assert_eq!(t("common.views.changes"), "Changes");
        assert_eq!(t_with("common.time.minutesAgo", &[("n", "5")]), "5 min ago");
        assert_eq!(t("cle.inconnue"), "cle.inconnue");
        set_language(Language::Fr);
        assert_eq!(t("common.views.changes"), "Modifications");
    }

    #[test]
    fn sizes_use_the_decimal_mark_of_the_language() {
        set_language(Language::Fr);
        assert_eq!(byte_size(584 * 1024), "584,0 Kio");
        assert_eq!(byte_size(12), "12 o");
        set_language(Language::En);
        assert_eq!(byte_size(584 * 1024), "584.0 Kio");
    }

    #[test]
    fn a_test_keeps_its_language_while_another_changes_it() {
        set_language(Language::Fr);
        // Pas `set_language` : la langue des composants de gpui-component est globale.
        std::thread::spawn(|| current::set(false)).join().unwrap();
        assert_eq!(lang(), Lang::Fr);
    }
}
