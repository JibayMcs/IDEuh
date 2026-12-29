//! Symboles : état de l'index du projet, icônes par genre et filtre du plan du fichier. Ctrl+T et
//! Ctrl+F12 les affichent dans la palette (`ui/palette`) ; l'index et l'analyse sont ceux du cœur
//! (`ideuh_core::index`).

#[cfg(test)]
mod ui_tests;

use gpui::{App, AppContext, Context, Entity, SharedString, Subscription};
use ideuh_core::core::{CoreEvent, ProjectEvent, executor};
use ideuh_core::index::{self, IndexStatus, Kind, Symbol};
use ideuh_core::platform::Slash;

use super::i18n::{t, t_with};
use super::icons::IconName;
use crate::app::Workspace;

/// État de l'index d'un projet, suivi par l'événement `index:status`.
pub struct IndexIndicator {
    status: Option<IndexStatus>,
    _events: Subscription,
}

impl IndexIndicator {
    pub fn new(workspace: &Entity<Workspace>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx: &mut Context<Self>| {
            let events = cx.subscribe(workspace, |this: &mut Self, _, event: &CoreEvent, cx| {
                if let CoreEvent::Project {
                    event: ProjectEvent::IndexStatus(status),
                    ..
                } = event
                {
                    this.status = Some(status.clone());
                    cx.notify();
                }
            });
            // L'indexation a pu commencer, et finir, avant l'abonnement.
            let state = workspace.read(cx);
            if let Some(root) = state.root().map(|root| root.slash()) {
                let core = state.core().clone();
                let read = executor::spawn_blocking(move || index::index_status(&core, &root));
                cx.spawn(async move |this, cx| {
                    let found = read.await;
                    let _ = this.update(cx, |this, cx| {
                        // Un événement arrivé entre-temps est plus récent.
                        if let Ok(Ok(status)) = found
                            && this.status.is_none()
                        {
                            this.status = Some(status);
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            Self {
                status: None,
                _events: events,
            }
        })
    }

    pub fn status(&self) -> Option<&IndexStatus> {
        self.status.as_ref()
    }

    /// Ligne affichée ; vide tant que l'état n'est pas connu.
    pub fn text(&self) -> SharedString {
        self.status.as_ref().map(status_text).unwrap_or_default()
    }
}

/// L'état de l'index en une ligne, comme la version Tauri.
pub fn status_text(status: &IndexStatus) -> SharedString {
    if status.disabled {
        return t("symbols.index.disabled");
    }
    let base = if status.indexing {
        let (done, total) = (status.done.to_string(), status.total.to_string());
        t_with(
            "symbols.index.indexing",
            &[("done", &done), ("total", &total)],
        )
    } else {
        let (symbols, files) = (status.symbols.to_string(), status.files.to_string());
        t_with(
            "symbols.index.ready",
            &[("symbols", &symbols), ("files", &files)],
        )
    };
    if !status.truncated {
        return base;
    }
    let max = status.max_files.to_string();
    let truncated = t_with("symbols.index.truncated", &[("max", &max)]);
    format!("{base} · {truncated}").into()
}

pub fn kind_icon(kind: Kind) -> IconName {
    match kind {
        Kind::Class | Kind::Struct | Kind::Impl => IconName::Box,
        Kind::Enum | Kind::EnumMember => IconName::List,
        Kind::Interface => IconName::Puzzle,
        Kind::Function | Kind::Method | Kind::Constructor => IconName::SquareFunction,
        Kind::Module => IconName::Package,
        Kind::Macro => IconName::Zap,
        Kind::Type => IconName::Braces,
        Kind::Constant => IconName::Hash,
        Kind::Variable | Kind::Field | Kind::Property => IconName::Variable,
        Kind::Event => IconName::Bell,
    }
}

/// Plan du fichier : rangs des symboles dont le nom contient les lettres saisies, dans l'ordre.
/// L'ordre reste celui du fichier. Les blocs `impl` ne sont que des conteneurs.
pub fn outline_filter(symbols: &[Symbol], query: &str) -> Vec<usize> {
    let query = query.to_lowercase();
    symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| symbol.kind != Kind::Impl)
        .filter(|(_, symbol)| {
            let name = symbol.name.to_lowercase();
            let mut letters = name.chars();
            query.chars().all(|q| letters.any(|c| c == q))
        })
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> IndexStatus {
        IndexStatus {
            disabled: false,
            truncated: false,
            max_files: 10,
            indexing: true,
            done: 3,
            total: 7,
            files: 2,
            symbols: 12,
        }
    }

    #[test]
    fn status_follows_the_index() {
        let mut status = status();
        assert_eq!(
            status_text(&status),
            t_with("symbols.index.indexing", &[("done", "3"), ("total", "7")])
        );
        status.indexing = false;
        status.truncated = true;
        let text = status_text(&status);
        assert!(text.contains("12") && text.contains("10"), "{text}");
        status.disabled = true;
        assert_eq!(status_text(&status), t("symbols.index.disabled"));
    }

    #[test]
    fn outline_keeps_the_file_order_and_skips_impl_blocks() {
        let text = "struct Zed;\nimpl Zed { fn alpha(&self) {} }\nfn beta() {}\n";
        let parsed = executor::spawn(index::index_outline("a.rs".into(), text.into()));
        let symbols = smol::block_on(parsed).unwrap().unwrap();
        let names = |query| -> Vec<String> {
            outline_filter(&symbols, query)
                .into_iter()
                .map(|i| symbols[i].name.to_string())
                .collect()
        };
        assert_eq!(names(""), ["Zed", "alpha", "beta"]);
        assert_eq!(names("aa"), ["alpha"]);
        assert!(names("zzz").is_empty());
    }
}
