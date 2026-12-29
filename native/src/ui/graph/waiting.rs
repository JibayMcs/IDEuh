//! Attentes de ressources annoncées par le cœur (`resources::Wait::message`,
//! `gates::waiting_message`), écrites en français dans l'activité et le message d'un nœud :
//! traduites ici à l'affichage.

use gpui::SharedString;

use crate::ui::i18n::{t, t_with};

/// Ce qui est entre `start` et `end`, s'il y a quelque chose.
fn inside<'a>(text: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let inside = text.strip_prefix(start)?.strip_suffix(end)?;
    (!inside.is_empty()).then_some(inside)
}

/// Texte d'une activité ou d'un message ; inchangé si ce n'est pas une attente de ressource.
pub fn translate_wait(text: &SharedString) -> SharedString {
    if !text.starts_with("en ") {
        return text.clone();
    }
    if let Some(name) = inside(text, "en attente de la ressource ", "") {
        t_with("tasks.wait.resource", &[("resource", name)])
    } else if let Some(names) = inside(text, "en attente des ressources ", "") {
        t_with("tasks.wait.resources", &[("resource", names)])
    } else if inside(text, "en attente de la machine entière (", ")").is_some() {
        t("tasks.wait.machine")
    } else if inside(text, "en attente de la fin d'une gate exclusive (", ")").is_some() {
        t("tasks.wait.barrier")
    } else if let Some(holders) = inside(text, "en file d'attente (occupée par ", ")") {
        t_with("tasks.wait.queue", &[("holders", holders)])
    } else if text == ideuh_core::gates::WAITING {
        t("tasks.wait.queueUnknown")
    } else {
        text.clone()
    }
}

#[cfg(test)]
mod tests {
    use ideuh_core::gates::waiting_message;
    use ideuh_core::resources::Wait;
    use ideuh_core::settings::Language;

    use super::*;
    use crate::i18n::set_language;

    /// Les messages viennent du cœur : en changer un sans changer sa traduction échoue ici.
    #[test]
    fn waits_of_the_core_are_translated() {
        set_language(Language::En);
        let wait = |wait: Wait| translate_wait(&wait.message().into());
        let resources = |names: &[&str]| {
            let names = names.iter().map(ToString::to_string);
            wait(Wait::Resources(names.collect()))
        };
        assert_eq!(resources(&["gpu"]), "waiting for the gpu resource");
        assert_eq!(resources(&["db", "gpu"]), "waiting for resources: db, gpu");
        assert_eq!(wait(Wait::Machine), t("tasks.wait.machine"));
        assert_eq!(wait(Wait::Barrier), t("tasks.wait.barrier"));
        let queue = |holders: &str| translate_wait(&waiting_message(holders).into());
        assert_eq!(
            queue("nœud n2, PID 7"),
            "queued, slot held by nœud n2, PID 7"
        );
        assert_eq!(queue(""), t("tasks.wait.queueUnknown"));
        for other in ["Edit math.ts", "en cours", ""] {
            assert_eq!(translate_wait(&other.into()), other);
        }
    }
}
