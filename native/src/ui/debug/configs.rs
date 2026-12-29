//! Configurations d'exécution : celles de `.ideuh/run.toml` et les programmes détectés, comme
//! `src/lib/run.ts`. Le choix est commun avec la version Tauri (`ideuh.run:<racine>`).

use gpui::{Context, SharedString, Window};
use gpui_component::WindowExt;
use gpui_component::notification::Notification;
use ideuh_core::core::executor;
use ideuh_core::dap_session::launch::adapter_for;
use ideuh_core::local_store;
use ideuh_core::run::{RunConfig, run_configs};

use super::DebugView;
use crate::app;
use crate::ui::graph::flatten;
use crate::ui::i18n::t;

/// Ordre des groupes du menu, celui de `RunToolbar.tsx`.
const KINDS: [&str; 10] = [
    "saved", "npm", "cargo", "godot", "dotnet", "make", "composer", "go", "python", "script",
];

#[derive(Default)]
pub(super) struct Configs {
    /// Les enregistrées, puis les détectées ; `None` tant qu'elles ne sont pas lues.
    list: Option<Vec<RunConfig>>,
    /// `run.toml` illisible : les programmes détectés restent proposés.
    pub error: Option<SharedString>,
    selected: Option<String>,
    loading: bool,
    /// Demandé avant la fin de la lecture.
    pending: Option<Pending>,
    /// Le fichier a changé pendant la lecture en cours : à relire.
    stale: bool,
}

/// Ce qui attend la lecture des configurations.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pending {
    Debug,
    Run,
    Edit,
}

impl Configs {
    pub fn select(&mut self, id: Option<String>) {
        self.selected = id;
    }

    /// Celle qui a été choisie, sinon la première.
    pub fn selected(&self) -> Option<&RunConfig> {
        let list = self.list.as_ref()?;
        let chosen = list.iter().find(|c| Some(&c.id) == self.selected.as_ref());
        chosen.or(list.first())
    }

    /// Groupes non vides du menu : clé du titre, configurations.
    pub fn groups(&self) -> Vec<(String, Vec<RunConfig>)> {
        let list = self.list.as_deref().unwrap_or_default();
        let of = |kind: &str| list.iter().filter(|c| c.kind == kind).cloned().collect();
        let groups = KINDS.map(|kind| (format!("run.kinds.{kind}"), of(kind)));
        let filled = groups
            .into_iter()
            .filter(|(_, l): &(_, Vec<_>)| !l.is_empty());
        filled.collect()
    }

    /// Les programmes détectés, qu'on peut copier dans `run.toml`.
    fn detected(&self) -> Vec<RunConfig> {
        let list = self.list.as_deref().unwrap_or_default();
        list.iter().filter(|c| c.kind != "saved").cloned().collect()
    }

    fn saved(&self) -> Vec<RunConfig> {
        let list = self.list.as_deref().unwrap_or_default();
        list.iter().filter(|c| c.kind == "saved").cloned().collect()
    }

    pub fn is_loading(&self) -> bool {
        self.loading && self.list.is_none()
    }
}

impl DebugView {
    pub(super) fn load_configs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref().filter(|_| !self.configs.loading) else {
            return;
        };
        self.configs.loading = true;
        let core = self.workspace.read(cx).core().clone();
        let root = project.root.clone();
        let reading = executor::spawn(async move { run_configs(&core, &root).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(reading.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.configs.loading = false;
                if std::mem::take(&mut this.configs.stale) {
                    this.load_configs(window, cx);
                    return;
                }
                let pending = this.configs.pending.take();
                match result {
                    Ok(found) => {
                        this.configs.error = found.error.map(Into::into);
                        let mut list = found.saved;
                        list.extend(found.detected);
                        this.configs.list = Some(list);
                        this.sync_run(cx);
                        match pending {
                            Some(Pending::Debug) => this.start(window, cx),
                            Some(Pending::Run) => this.run(window, cx),
                            Some(Pending::Edit) => this.show_editor(window, cx),
                            None => {}
                        }
                    }
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Le fichier vient d'être écrit : une lecture déjà en cours serait périmée.
    pub(super) fn reload_configs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.configs.loading {
            self.configs.stale = true;
        } else {
            self.load_configs(window, cx);
        }
    }

    pub(super) fn select_config(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        self.configs.select(Some(id.to_string()));
        let core = self.workspace.read(cx).core().clone();
        let (root, id) = (project.root.clone(), id.to_string());
        executor::spawn_blocking(move || {
            if let Err(e) = local_store::save_selected_run(&core, &root, &id) {
                eprintln!("[ideuh] configuration choisie non enregistrée : {e}");
            }
        });
        self.sync_run(cx);
        cx.notify();
    }

    /// Débogue la configuration choisie, une fois les configurations lues.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready(Pending::Debug, window, cx) {
            return;
        }
        let refusal = match self.configs.selected() {
            None => t("run.none"),
            Some(config) if adapter_for(config).is_none() => t("debug.unsupported"),
            Some(config) => {
                let config = config.clone();
                let start =
                    |session: super::DebugSession| async move { session.start(config).await };
                return self.launch(start, window, cx);
            }
        };
        window.push_notification(Notification::warning(refusal), cx);
    }

    /// Lance la configuration choisie sans déboguer, dans un terminal du panneau du bas.
    pub(super) fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready(Pending::Run, window, cx) {
            return;
        }
        let Some(config) = self.configs.selected().cloned() else {
            window.push_notification(Notification::warning(t("run.none")), cx);
            return;
        };
        // Retenue : celle qu'on arrête ensuite, même si la liste change.
        self.select_config(&config.id, cx);
        self.terminals.update(cx, |terminals, cx| {
            terminals.run_config(&config, window, cx);
        });
    }

    /// Ouvre l'éditeur de `run.toml`, sur le fichier relu : une version ancienne écraserait à
    /// l'enregistrement ce qui a été changé à la main.
    pub(super) fn edit_configs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            window.push_notification(Notification::warning(t("native.debug.notReady")), cx);
            return;
        }
        self.configs.pending = Some(Pending::Edit);
        self.load_configs(window, cx);
    }

    fn show_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = &self.project else { return };
        // La lecture a pu durer : ne rien ouvrir par-dessus un autre projet ou les réglages.
        let state = app::state(cx);
        let state = state.read(cx);
        if state.active() != Some(&self.workspace) || state.settings_open() {
            return;
        }
        // Fichier illisible : l'enregistrement le remplacerait, et perdrait son contenu.
        if let Some(error) = &self.configs.error {
            window.push_notification(Notification::error(error.clone()), cx);
            return;
        }
        let core = self.workspace.read(cx).core().clone();
        let root = project.root.clone();
        let (saved, detected) = (self.configs.saved(), self.configs.detected());
        let opened = super::editor::open(core, root, saved, detected, window, cx);
        #[cfg(all(test, unix))]
        {
            self.editor_dialog = opened;
        }
        #[cfg(not(all(test, unix)))]
        let _ = opened;
    }

    /// Les configurations sont lues ; sinon la demande attend leur lecture.
    fn ready(&mut self, pending: Pending, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Sans projet lu, il n'y a ni configuration ni session : le dire plutôt que rien faire.
        if self.project.is_none() {
            window.push_notification(Notification::warning(t("native.debug.notReady")), cx);
            return false;
        }
        if self.configs.list.is_none() {
            self.configs.pending = Some(pending);
            self.load_configs(window, cx);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_configuration_is_the_default_one() {
        let config = |id: &str, kind: &str| RunConfig {
            id: id.into(),
            name: id.into(),
            command: String::new(),
            cwd: String::new(),
            env: Default::default(),
            kind: kind.into(),
        };
        let mut configs = Configs::default();
        assert!(configs.selected().is_none());
        configs.list = Some(vec![
            config("a", "saved"),
            config("b", "make"),
            config("c", "npm"),
        ]);
        configs.select(Some("disparue".into()));
        assert_eq!(configs.selected().unwrap().id, "a");
        configs.select(Some("c".into()));
        assert_eq!(configs.selected().unwrap().id, "c");
        let groups = configs.groups();
        let ids: Vec<_> = groups.iter().map(|(_, list)| list[0].id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
        for kind in KINDS {
            let key = format!("run.kinds.{kind}");
            assert_ne!(t(&key).as_ref(), key);
        }
    }
}
