//! Ce qu'un diff compare, et sa lecture par le cœur.

use std::path::Path;

use gpui::SharedString;
use gpui_component::diff::DiffFile;
use ideuh_core::core::{Core, executor};
use ideuh_core::error::{Error, Result};
use ideuh_core::fs::{FileContent, read_file};
use ideuh_core::git::git_file_at;
use ideuh_core::git_cli::{Hunk, git_hunks};
use ideuh_core::git_model::file_diff::{full_patch, hunks, unix_lines};
use ideuh_core::review::conversation_baseline;

use crate::editor::language_of;
use crate::ui::i18n::t;

/// Version d'un fichier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rev {
    /// Le fichier tel qu'il est sur le disque.
    Disk,
    Head,
    /// `id` : toute révision que Git comprend (`<commit>^` : son parent) ; `label` : son nom à
    /// l'écran.
    Commit {
        id: String,
        label: String,
    },
    /// Le fichier tel que la conversation `id` du projet `root` l'a trouvé.
    Conversation {
        root: String,
        id: String,
    },
}

impl Rev {
    pub fn label(&self) -> SharedString {
        match self {
            Self::Disk => t("native.git.diff.disk"),
            Self::Head => "HEAD".into(),
            Self::Commit { label, .. } => label.clone().into(),
            Self::Conversation { .. } => t("native.git.diff.conversation"),
        }
    }

    /// Un commit ne change plus, ni le début d'une conversation ; les autres versions sont à relire quand l'état Git change.
    pub(super) fn is_fixed(&self) -> bool {
        matches!(self, Self::Commit { .. } | Self::Conversation { .. })
    }
}

/// Deux versions d'un fichier à comparer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Dossier du dépôt.
    pub dir: String,
    pub path: String,
    /// Ancien chemin d'un fichier renommé, cherché dans la version de départ.
    pub old_path: Option<String>,
    pub from: Rev,
    pub to: Rev,
}

impl Source {
    /// Ce que le dossier de travail change depuis HEAD.
    pub fn working(dir: String, path: String, old_path: Option<String>) -> Self {
        Self {
            dir,
            path,
            old_path,
            from: Rev::Head,
            to: Rev::Disk,
        }
    }

    /// Ce qu'un commit change, par rapport à son premier parent.
    pub fn commit(
        dir: String,
        id: &str,
        short: &str,
        path: String,
        old_path: Option<String>,
    ) -> Self {
        let rev = |suffix: &str| Rev::Commit {
            id: format!("{id}{suffix}"),
            label: format!("{short}{suffix}"),
        };
        Self {
            dir,
            path,
            old_path,
            from: rev("^"),
            to: rev(""),
        }
    }

    /// Ce qui a changé depuis le début d'une conversation. `dir` : dépôt du fichier, dont les
    /// versions restent proposées.
    pub fn conversation(dir: String, root: String, id: String, path: String) -> Self {
        Self {
            dir,
            path,
            old_path: None,
            from: Rev::Conversation { root, id },
            to: Rev::Disk,
        }
    }

    /// Ce qu'une tâche a changé depuis sa base, travail non commité compris. `dir` : son worktree.
    pub fn task(dir: String, base: &str, path: String, old_path: Option<String>) -> Self {
        let label = base.chars().take(7).collect();
        Self {
            dir,
            path,
            old_path,
            from: Rev::Commit {
                id: base.to_string(),
                label,
            },
            to: Rev::Disk,
        }
    }

    pub(super) fn is_working(&self) -> bool {
        self.from == Rev::Head && self.to == Rev::Disk
    }
}

/// Un diff lu.
#[derive(Default)]
pub(super) struct Content {
    /// Texte du patch : le même, rien n'est à redessiner.
    pub patch: String,
    pub files: Vec<DiffFile>,
    pub hunks: Vec<Hunk>,
    /// Pourquoi il n'y a rien à montrer.
    pub note: Option<SharedString>,
}

impl Content {
    pub fn note(note: impl Into<SharedString>) -> Self {
        Self {
            note: Some(note.into()),
            ..Self::default()
        }
    }
}

/// Texte d'une version ; `None` : binaire ou trop volumineux. Un fichier absent est vide.
async fn text(
    core: &Core,
    dir: &str,
    rev: &Rev,
    path: &str,
    old_path: Option<&str>,
) -> Result<Option<String>> {
    let mut content = None;
    if *rev == Rev::Disk {
        let file = path.to_string();
        let exists = executor::spawn_blocking(move || Path::new(&file).is_file()).await;
        if exists.unwrap_or(false) {
            content = Some(read_file(core, path).await?);
        }
    } else if let Rev::Conversation { root, id } = rev {
        content = conversation_baseline(core, root, id, path).await?;
        if content.is_none() {
            return Err(Error::msg(t("native.git.diff.untouched")));
        }
    } else {
        let id = match rev {
            Rev::Commit { id, .. } => id.as_str(),
            _ => "HEAD",
        };
        for path in old_path.into_iter().chain([path]) {
            content = git_file_at(core, dir, id.into(), path.into()).await?;
            if content.is_some() {
                break;
            }
        }
    }
    Ok(match content {
        None => Some(String::new()),
        Some(FileContent::Text { content }) => Some(unix_lines(content)),
        Some(_) => None,
    })
}

/// Lit les deux versions et leurs différences. `git_blocks` : blocs demandés à Git, ceux que l'on
/// peut écarter ou annuler.
pub(super) async fn read(core: Core, source: Source, git_blocks: bool) -> Result<Content> {
    let Source {
        dir,
        path,
        old_path,
        from,
        to,
    } = source;
    let old = text(&core, &dir, &from, &path, old_path.as_deref()).await?;
    let new = text(&core, &dir, &to, &path, None).await?;
    let (Some(old), Some(new)) = (old, new) else {
        return Ok(Content::note(t("editor.diffUnavailable")));
    };
    let blocks = match git_blocks {
        true => Some(git_hunks(&core, &dir, path.clone()).await?),
        false => None,
    };
    let parsing = executor::spawn_blocking(move || -> Result<Content> {
        let hunks = match blocks {
            Some(blocks) => blocks,
            None => hunks(&old, &new)?,
        };
        if hunks.is_empty() {
            return Ok(Content::note(t("native.node.noDiff")));
        }
        let patch = full_patch(&old, &new, &hunks);
        let language = language_of(Path::new(&path));
        let files = DiffFile::parse(&patch).map_err(|e| Error::msg(e.to_string()))?;
        let files = files.into_iter().map(|file| file.with_language(language));
        Ok(Content {
            files: files.collect(),
            patch,
            hunks,
            note: None,
        })
    });
    parsing.await.map_err(|e| Error::msg(e.to_string()))?
}
