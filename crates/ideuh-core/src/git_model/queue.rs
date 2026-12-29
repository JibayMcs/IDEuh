//! Une opération Git à la fois par projet. Comme dans la version Tauri, une opération demandée
//! pendant une autre est refusée (« Opération Git en cours : Push… »), et non mise en attente :
//! elle partirait plus tard sur un dépôt qui a changé entre-temps.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::messages::GitOp;
use crate::core::executor;
use crate::error::{Error, Result};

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

    /// Mène une opération : `work` n'est pas commencé si la file est occupée. L'état Git est à
    /// relire ensuite, réussite ou échec.
    ///
    /// `work` tourne dans l'exécuteur du cœur et va au bout même si l'appelant abandonne l'attente :
    /// la file n'est libérée qu'une fois Git terminé, jamais pendant qu'il écrit encore.
    pub async fn run<T: Send + 'static>(
        &self,
        op: GitOp,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> std::result::Result<T, Failure> {
        let running = self.start(op).map_err(Failure::Busy)?;
        let work = executor::spawn(async move {
            let _running = running;
            work.await
        });
        let done = work.await.unwrap_or_else(|e| Err(Error::msg(e.to_string())));
        done.map_err(Failure::Failed)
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
    use crate::core::executor::block_on;

    #[test]
    fn an_operation_is_refused_while_another_runs() {
        let queue = GitQueue::default();
        let push = queue.start(GitOp::Push).unwrap();
        assert_eq!(queue.busy(), Some(GitOp::Push));
        let started = Arc::new(Mutex::new(false));
        let seen = started.clone();
        let refused = block_on(queue.run(GitOp::Pull, async move {
            *seen.lock().unwrap() = true;
            Ok(())
        }));
        assert!(matches!(refused, Err(Failure::Busy(GitOp::Push))));
        assert!(!*started.lock().unwrap());
        drop(push);
        assert_eq!(queue.busy(), None);
    }

    #[test]
    fn the_queue_is_free_after_a_success_or_a_failure() {
        let queue = GitQueue::default();
        let inside = queue.clone();
        let seen = block_on(queue.run(GitOp::Fetch, async move { Ok(inside.busy()) }));
        assert_eq!(seen.unwrap(), Some(GitOp::Fetch));
        let failed = block_on(queue.run(GitOp::Fetch, async { Err::<(), _>(Error::msg("réseau")) }));
        assert!(matches!(failed, Err(Failure::Failed(e)) if e.to_string() == "réseau"));
        assert_eq!(queue.busy(), None);
    }

    #[test]
    fn an_abandoned_operation_keeps_the_queue_until_git_is_done() {
        use std::sync::mpsc::channel;
        use std::time::{Duration, Instant};

        let queue = GitQueue::default();
        let (started, is_started) = channel();
        let (finish, finished) = channel::<()>();
        let inside = queue.clone();
        let waiting = executor::spawn(async move {
            let work = crate::error::blocking(move || {
                started.send(()).unwrap();
                finished.recv().unwrap();
                Ok(())
            });
            inside.run(GitOp::Push, work).await
        });
        is_started.recv().unwrap();
        // L'appelant n'attend plus ; la commande, elle, tourne encore.
        waiting.abort();
        assert!(block_on(waiting).unwrap_err().is_cancelled());
        assert_eq!(queue.busy(), Some(GitOp::Push));
        finish.send(()).unwrap();
        let limit = Instant::now() + Duration::from_secs(10);
        while queue.busy().is_some() {
            assert!(Instant::now() < limit, "file jamais libérée");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
