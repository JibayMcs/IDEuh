//! Exécuteur du cœur : les travaux bloquants (disque, Git, processus) et les tâches de fond.
//!
//! Un seul pour le processus, créé au premier usage et accessible sans [`super::Core`]
//! (`error::blocking` n'a pas de contexte). L'interface peut le partager : l'adaptateur Tauri le
//! donne à Tauri au démarrage, pour ne pas avoir deux jeux de fils.

use std::future::Future;
use std::sync::LazyLock;

use tokio::runtime::{Handle, Runtime};

/// Travail lancé : son résultat s'attend avec `.await`, depuis n'importe quel exécuteur.
/// L'abandonner ne l'arrête pas.
pub type Task<T> = tokio::task::JoinHandle<T>;

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| Runtime::new().expect("exécuteur du cœur"));

/// Accès à l'exécuteur, pour l'interface qui le partage.
pub fn handle() -> Handle {
    RUNTIME.handle().clone()
}

/// Lance un travail bloquant sur un fil prévu pour cela.
pub fn spawn_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Task<T> {
    RUNTIME.spawn_blocking(f)
}

/// Lance une tâche asynchrone de fond.
pub fn spawn<F>(future: F) -> Task<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    RUNTIME.spawn(future)
}

/// Attend une tâche asynchrone depuis un fil ordinaire (jamais depuis une tâche asynchrone).
pub fn block_on<F: Future>(future: F) -> F::Output {
    RUNTIME.block_on(future)
}

#[cfg(test)]
mod tests {
    use crate::error::{Error, Result, blocking};

    #[test]
    fn runs_blocking_work_and_reports_panics() {
        assert_eq!(super::block_on(blocking(|| Ok(2 + 2))).unwrap(), 4);
        let failed: Result<()> = super::block_on(blocking(|| Err(Error::msg("raté"))));
        assert_eq!(failed.unwrap_err().to_string(), "raté");
        // Un travail qui panique est une erreur pour l'appelant, pas la fin du processus.
        let panicked: Result<()> = super::block_on(super::spawn(blocking(|| panic!("bogue")))).unwrap();
        assert!(panicked.is_err());
    }
}
