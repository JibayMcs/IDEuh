//! Installation du support d'un langage par la boîte à outils du cœur : proposition, avancement,
//! échec. Rien n'est installé hors d'IDEuh.

use std::fmt::Display;
use std::path::Path;
use std::sync::Arc;

use gpui::{Context, SharedString};
use ideuh_core::core::{Closed, Core, Sink, executor};
use ideuh_core::error::Result as CoreResult;
use ideuh_core::lsp_client::document::editor_language;
use ideuh_core::toolchain::{
    InstallEvent, Language, LanguageStatus, toolchain_install, toolchain_status,
};

use super::LspProject;
use crate::ui::i18n::{t, t_with};

/// Installation en cours, ou qui a échoué.
#[derive(Debug, Clone, PartialEq)]
pub(in crate::ui) struct Install {
    pub text: SharedString,
    /// Part téléchargée, si elle est connue.
    pub ratio: Option<f32>,
    pub error: Option<SharedString>,
}

impl Install {
    pub fn preparing() -> Self {
        Self {
            text: t("lsp.install.preparing"),
            ratio: None,
            error: None,
        }
    }

    pub fn failed(error: SharedString) -> Self {
        Self {
            text: t("lsp.install.failed"),
            ratio: None,
            error: Some(error),
        }
    }
}

struct Progress(smol::channel::Sender<InstallEvent>);

impl Sink<InstallEvent> for Progress {
    fn send(&self, event: InstallEvent) -> Result<(), Closed> {
        self.0.try_send(event).map_err(|_| Closed)
    }
}

/// Installe ce qui manque à un langage. Les étapes arrivent par le canal, qui se ferme à la fin.
pub(in crate::ui) fn run(
    core: &Core,
    id: &'static str,
) -> (
    smol::channel::Receiver<InstallEvent>,
    executor::Task<CoreResult<()>>,
) {
    let core = core.clone();
    let (sender, events) = smol::channel::unbounded();
    let installing =
        executor::spawn(
            async move { toolchain_install(&core, id, Arc::new(Progress(sender))).await },
        );
    (events, installing)
}

/// Message d'un travail de fond qui a échoué ou s'est interrompu.
pub(in crate::ui) fn failure<E: Display>(
    result: Result<CoreResult<()>, E>,
) -> Option<SharedString> {
    match result {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e.to_string().into()),
        Err(e) => Some(e.to_string().into()),
    }
}

/// Taille en Mo ou Go.
pub(in crate::ui) fn size_text(bytes: u64) -> SharedString {
    let mega = bytes as f64 / 1024. / 1024.;
    if mega >= 1024. {
        t_with("lsp.size.gb", &[("n", &format!("{:.1}", mega / 1024.))])
    } else {
        t_with("lsp.size.mb", &[("n", &format!("{mega:.0}"))])
    }
}

/// Texte et part faite d'une étape ; `None` si elle n'a rien de nouveau à dire. `languages` donne
/// le nom affiché des composants.
pub(in crate::ui) fn step(event: &InstallEvent, languages: &[LanguageStatus]) -> Option<Install> {
    let name = |id: &str| {
        let mut components = languages.iter().flat_map(|l| &l.components);
        let known = components.find(|component| component.id == id);
        known.map_or(id, |component| component.name).to_string()
    };
    let (text, ratio) = match event {
        InstallEvent::Download {
            component,
            received,
            total,
        } => {
            let values = [
                ("name", name(component)),
                ("received", size_text(*received).to_string()),
                ("total", size_text(*total).to_string()),
            ];
            let values = values.each_ref().map(|(key, value)| (*key, value.as_str()));
            let ratio = (*total > 0).then_some(*received as f32 / *total as f32);
            (t_with("lsp.install.downloading", &values), ratio)
        }
        InstallEvent::Extract { component } => (
            t_with("lsp.install.extracting", &[("name", &name(component))]),
            None,
        ),
        InstallEvent::Setup { component, .. } => (
            t_with("lsp.install.installing", &[("name", &name(component))]),
            None,
        ),
        InstallEvent::Done { .. } => return None,
    };
    Some(Install {
        text,
        ratio,
        error: None,
    })
}

impl LspProject {
    /// Relit ce qui est installé (disque).
    pub(super) fn read_languages(&mut self, cx: &mut Context<Self>) {
        let core = self.core.clone();
        let reading = executor::spawn_blocking(move || toolchain_status(&core));
        cx.spawn(async move |this, cx| {
            if let Ok(languages) = reading.await {
                let _ = this.update(cx, |this, cx| {
                    this.languages = languages;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn language_status(&self, id: &str) -> Option<&LanguageStatus> {
        self.languages.iter().find(|language| language.id == id)
    }

    pub(super) fn installing(&self, id: &str) -> Option<&Install> {
        self.installs.get(id)
    }

    /// Langage dont proposer l'installation pour ce fichier.
    pub(super) fn offer(&self, path: &Path) -> Option<&'static Language> {
        self.servers.as_ref()?.offer_for(editor_language(path)?)
    }

    pub(super) fn dismiss_offer(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(servers) = &self.servers {
            servers.dismiss_offer(id);
        }
        cx.notify();
    }

    pub(super) fn forget_install(&mut self, id: &str, cx: &mut Context<Self>) {
        self.installs.remove(id);
        cx.notify();
    }

    /// Installe ce qui manque à un langage, puis démarre son serveur.
    pub(super) fn install(&mut self, id: &'static str, cx: &mut Context<Self>) {
        if self.installs.get(id).is_some_and(|i| i.error.is_none()) {
            return;
        }
        self.installs.insert(id, Install::preparing());
        cx.notify();
        let (events, installing) = run(&self.core, id);
        cx.spawn(async move |this, cx| {
            // Le canal se ferme avec l'installation.
            while let Ok(event) = events.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(install) = step(&event, &this.languages) {
                        this.installs.insert(id, install);
                        cx.notify();
                    }
                });
            }
            let failure = failure(installing.await);
            let _ = this.update(cx, |this, cx| {
                match failure {
                    Some(error) => {
                        this.installs.insert(id, Install::failed(error));
                    }
                    None => {
                        this.installs.remove(id);
                        this.restart(id);
                    }
                }
                this.read_languages(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_are_described() {
        let event = InstallEvent::Download {
            component: "rust-analyzer".into(),
            received: 5 << 20,
            total: 20 << 20,
        };
        let install = step(&event, &[]).unwrap();
        assert_eq!(install.ratio, Some(0.25));
        for part in ["rust-analyzer", "5", "20"] {
            assert!(install.text.contains(part), "{}", install.text);
        }
        let done = InstallEvent::Done {
            component: "rust-analyzer".into(),
        };
        assert_eq!(step(&done, &[]), None);
        assert!(size_text(5 << 29).contains("2.5"));
    }
}
