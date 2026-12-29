//! Écriture d'une valeur hors du fil principal, une à la fois : une valeur remplacée avant d'être
//! écrite ne l'est jamais, et la dernière enregistrée est toujours la plus récente, même écrite sur
//! place par [`Saver::finish`].

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ideuh_core::core::executor;
use ideuh_core::error::Result;

type Write<T> = Arc<dyn Fn(T) -> Result<()> + Send + Sync>;

struct Pending<T> {
    value: Option<T>,
    writing: bool,
}

pub struct Saver<T> {
    pending: Arc<Mutex<Pending<T>>>,
    /// Tenu du choix de la valeur à la fin de son écriture : une autre ne la double pas.
    turn: Arc<Mutex<()>>,
    write: Write<T>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T: Send + 'static> Saver<T> {
    /// `what` nomme la valeur dans le journal quand une écriture échoue.
    pub fn new(
        what: &'static str,
        write: impl Fn(T) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        let write = move |value| {
            write(value).inspect_err(|e| eprintln!("[ideuh] {what} non enregistré : {e}"))
        };
        Self {
            pending: Arc::new(Mutex::new(Pending {
                value: None,
                writing: false,
            })),
            turn: Arc::default(),
            write: Arc::new(write),
        }
    }

    pub fn save(&self, value: T) {
        let mut pending = lock(&self.pending);
        pending.value = Some(value);
        if std::mem::replace(&mut pending.writing, true) {
            return;
        }
        let (pending, turn) = (self.pending.clone(), self.turn.clone());
        let write = self.write.clone();
        executor::spawn_blocking(move || {
            loop {
                let _turn = lock(&turn);
                let next = {
                    let mut pending = lock(&pending);
                    pending.writing = pending.value.is_some();
                    pending.value.take()
                };
                let Some(value) = next else {
                    break;
                };
                // Déjà dit dans le journal ; la valeur suivante a sa chance.
                let _ = write(value);
            }
        });
    }

    /// Avant une fermeture : écrit ici `last`, ou à défaut ce qui attend encore, après la fin de
    /// l'écriture en cours. Bloquant.
    pub fn finish(&self, last: Option<T>) {
        let _turn = lock(&self.turn);
        let waiting = lock(&self.pending).value.take();
        if let Some(value) = last.or(waiting) {
            let _ = (self.write)(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    /// L'écriture de la fermeture passe après celle qui est en cours, et remplace celle qui attend.
    #[test]
    fn the_last_value_is_written_last() {
        let (started, begun) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let written = Arc::new(Mutex::new(Vec::new()));
        let log = written.clone();
        let released = Mutex::new(released);
        let saver = Saver::new("essai", move |value: u32| {
            if value == 1 {
                started.send(()).unwrap();
                lock(&released).recv().unwrap();
            }
            lock(&log).push(value);
            Ok(())
        });
        saver.save(1);
        begun.recv().unwrap();
        saver.save(2);
        std::thread::scope(|scope| {
            let finishing = scope.spawn(|| saver.finish(Some(3)));
            release.send(()).unwrap();
            finishing.join().unwrap();
        });
        // La valeur 2 a pu passer entre les deux, jamais après.
        assert_eq!(lock(&written).first(), Some(&1));
        assert_eq!(lock(&written).last(), Some(&3));
        saver.finish(None);
        assert_eq!(lock(&written).last(), Some(&3));
    }

    /// La dernière valeur gagne ; une valeur remplacée pendant une écriture n'est jamais écrite.
    #[test]
    fn a_replaced_value_is_never_written() {
        let (started, begun) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let written = Arc::new(Mutex::new(Vec::new()));
        let log = written.clone();
        let released = Mutex::new(released);
        let saver = Saver::new("essai", move |value: u32| {
            if value == 1 {
                started.send(()).unwrap();
                lock(&released).recv().unwrap();
            }
            lock(&log).push(value);
            Ok(())
        });
        saver.save(1);
        begun.recv().unwrap();
        saver.save(2);
        saver.save(3);
        release.send(()).unwrap();
        saver.finish(None);
        assert_eq!(*lock(&written), [1, 3]);
    }
}
