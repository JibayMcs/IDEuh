//! Modèle Git pour l'interface : la logique du panneau Git, de l'Historique et des conflits,
//! portée du TypeScript (`src/lib/commitGraph.ts`, `conflicts.ts`, `conflictEditor.ts`,
//! `blame.ts` et `git.ts`).
//!
//! - [`commit_graph`] : voies du graphe des commits ;
//! - [`conflicts`] : blocs de conflit d'un texte et leur résolution ;
//! - [`file_diff`] : blocs et patch entre deux textes ;
//! - [`blame`] : annotations regroupées par commit ;
//! - [`queue`] : une opération Git à la fois ;
//! - [`draft`] : brouillon de commit d'un dépôt, et quand il peut partir ;
//! - [`rebase_plan`] : liste d'un rebase interactif, valable ou risquée ;
//! - [`stash`] : mise de côté toujours à sa place ;
//! - [`messages`] : textes affichés (opération en cours, réussite, refus, erreur).
//!
//! Les commandes elles-mêmes sont dans [`crate::git`], [`crate::git_cli`] et
//! [`crate::git_rebase`] : tout un côté d'un conflit et « marquer résolu », par exemple, sont
//! [`crate::git_cli::git_take_side`] et [`crate::git_cli::git_mark_resolved`].

pub mod blame;
pub mod commit_graph;
pub mod conflicts;
pub mod draft;
pub mod file_diff;
pub mod messages;
pub mod queue;
pub mod rebase_plan;
pub mod stash;
