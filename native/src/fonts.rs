//! Police à chasse fixe du terminal et de l'éditeur.
//!
//! JetBrains Mono est embarquée (OFL 1.1, voir `assets/fonts/jetbrains-mono/OFL.txt`) : gpui
//! remplace une famille absente par une police proportionnelle, illisible dans une grille à cases
//! fixes. Le nom réglé passe donc toujours par [`resolve`] avant d'atteindre le texte.

use std::borrow::Cow;
use std::collections::HashMap;

use gpui::{App, Global, SharedString};

/// Famille déclarée par les fichiers embarqués.
pub const EMBEDDED: &str = "JetBrains Mono";

/// Nom de la police web de la version Tauri, valeur par défaut du réglage `editor.font_family`.
const ALIAS: &str = "JetBrains Mono Variable";

/// Familles à chasse fixe essayées, dans l'ordre, quand la famille réglée manque.
const FALLBACKS: &[&str] = &[
    EMBEDDED,
    "DejaVu Sans Mono",
    "Liberation Mono",
    "Noto Sans Mono",
    "Consolas",
    "Menlo",
];

const FILES: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Regular.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Bold.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-Italic.ttf"),
    include_bytes!("../assets/fonts/jetbrains-mono/JetBrainsMono-BoldItalic.ttf"),
];

#[derive(Default)]
struct Fonts {
    /// Résolutions déjà faites : lister les polices à chaque image coûterait trop.
    resolved: HashMap<SharedString, SharedString>,
    /// Famille du réglage, résolue, que le thème donne à l'éditeur.
    mono: Option<SharedString>,
}

impl Global for Fonts {}

/// Enregistre la police embarquée auprès du système de texte ; à appeler au démarrage.
pub fn register(cx: &mut App) {
    let files = FILES.iter().map(|file| Cow::Borrowed(*file)).collect();
    if let Err(e) = cx.text_system().add_fonts(files) {
        eprintln!("[ideuh] police embarquée non enregistrée : {e:#}");
    }
    cx.set_global(Fonts::default());
}

/// La famille à employer pour `requested`, parmi les familles `installed`.
fn choose(requested: &str, installed: &[String]) -> SharedString {
    let find = |name: &str| {
        installed
            .iter()
            .find(|family| family.eq_ignore_ascii_case(name))
    };
    let requested = requested.trim();
    let wanted = find(requested).or_else(|| {
        requested
            .eq_ignore_ascii_case(ALIAS)
            .then(|| find(EMBEDDED))
            .flatten()
    });
    wanted
        .or_else(|| FALLBACKS.iter().find_map(|name| find(name)))
        .map_or_else(|| EMBEDDED.into(), |family| family.clone().into())
}

/// La famille réglée si elle existe, sinon une police à chasse fixe, avec un avertissement au
/// journal (une fois par famille).
pub fn resolve(requested: &str, cx: &mut App) -> SharedString {
    if let Some(family) = cx.default_global::<Fonts>().resolved.get(requested) {
        return family.clone();
    }
    let family = choose(requested, &cx.text_system().all_font_names());
    let name = requested.trim();
    let expected = name.eq_ignore_ascii_case(&family)
        || (name.eq_ignore_ascii_case(ALIAS) && family.as_ref() == EMBEDDED);
    if !name.is_empty() && !expected {
        eprintln!("[ideuh] police « {name} » absente : « {family} » utilisée");
    }
    cx.default_global::<Fonts>()
        .resolved
        .insert(requested.to_string().into(), family.clone());
    family
}

/// Retient la famille du réglage pour le thème ([`theme_family`]).
pub fn set_mono(requested: &str, cx: &mut App) {
    let family = resolve(requested, cx);
    cx.default_global::<Fonts>().mono = Some(family);
}

/// Famille à chasse fixe du thème, une fois le réglage lu.
pub fn theme_family(cx: &App) -> Option<SharedString> {
    cx.try_global::<Fonts>()?.mono.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_missing_family_falls_back_to_a_monospace_one() {
        let all = installed(&["Arial", "DejaVu Sans Mono", "JetBrains Mono"]);
        assert_eq!(choose("Police absente", &all).as_ref(), EMBEDDED);
        assert_eq!(choose("", &all).as_ref(), EMBEDDED);
        assert_eq!(choose(ALIAS, &all).as_ref(), EMBEDDED);
        assert_eq!(
            choose("dejavu sans mono", &all).as_ref(),
            "DejaVu Sans Mono"
        );
        let system = installed(&["Arial", "Menlo", "Liberation Mono"]);
        assert_eq!(
            choose("Police absente", &system).as_ref(),
            "Liberation Mono"
        );
        // Une police « Variable » installée par l'utilisateur passe avant l'alias.
        let variable = installed(&[EMBEDDED, ALIAS]);
        assert_eq!(choose(ALIAS, &variable).as_ref(), ALIAS);
    }

    /// Avec le vrai système de texte, sans affichage : les cases du terminal sont justes.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_resolved_font_has_a_fixed_width() {
        let text_system = gpui_platform::current_platform(true).text_system();
        let cx = gpui::TestAppContext::build_with_text_system(
            gpui::TestDispatcher::new(0),
            None,
            text_system,
        );
        cx.update(|cx| {
            register(cx);
            // Vrai système de texte, et non le factice des tests sans affichage.
            let installed = cx.text_system().all_font_names();
            assert!(installed.iter().any(|family| family == EMBEDDED));
            for requested in ["Police absente", ALIAS, EMBEDDED] {
                let family = resolve(requested, cx);
                assert_eq!(family.as_ref(), EMBEDDED, "{requested}");
                let text_system = cx.text_system();
                let font_id = text_system.resolve_font(&gpui::font(family));
                let width = |ch| {
                    text_system
                        .advance(font_id, gpui::px(13.), ch)
                        .unwrap()
                        .width
                };
                assert_eq!(width('i'), width('M'), "{requested}");
            }
        });
    }
}
