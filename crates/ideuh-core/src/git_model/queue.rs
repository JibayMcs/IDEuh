//! Une opération Git à la fois par projet. Comme dans la version Tauri, une opération demandée
//! pendant une autre est refusée (« Opération Git en cours : Push… »), et non mise en attente :
//! elle partirait plus tard sur un dépôt qui a changé entre-temps.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::messages::GitOp;
use crate::error::Error;

/// File des opérations d'un projet ; les clones partagent le même état.
#[derive(Clone, Default)]
pub struct GitQueue(Arc<Mutex<Option<GitOp>>>);

/// Opération en cours : la file est libérée quand elle est abandonnée (`drop`), même en cas
/// d'erreur ou de panique.
#[must_use = "la file est libérée dès que cette valeur est abandonnée"]
pub struct Running(GitQueue);

/// Échec d'une opération ; texte à afficher : [`Failure::message`].
#[derive(Debug)]
pub enum Failure {
    /// Une autre opération est en cours : rien n'a été lancé.
    Busy(GitOp),
    Failed(Error),
}

impl GitQueue {
    fn current(&self) -> MutexGuard<'_, Option<GitOp>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opération en cours, à afficher par [`GitOp::label`].
    pub fn busy(&self) -> Option<GitOp> {
        self.current().clone()
    }

    /// Prend la file pour `op` ; sinon, renvoie l'opération qui l'occupe.
    pub fn start(&self, op: GitOp) -> std::result::Result<Running, GitOp> {
        let mut current = self.current();
        if let Some(other) = &*current {
            return Err(other.clone());
        }
        *current = Some(op);
        drop(current);
        Ok(Running(self.clone()))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *self.0.current() = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_operation_is_refused_while_another_runs() {
        let queue = GitQueue::default();
        let push = queue.start(GitOp::Push).unwrap();
        assert_eq!(queue.busy(), Some(GitOp::Push));
        assert_eq!(queue.start(GitOp::Pull).err(), Some(GitOp::Push));
        drop(push);
        assert_eq!(queue.busy(), None);
    }
}
