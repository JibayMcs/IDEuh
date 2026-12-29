//! Écriture d'une valeur hors du fil principal, une à la fois : une valeur remplacée avant d'être
//! écrite ne l'est jamais, et la dernière enregistrée est toujours la plus récente.

use std::sync::{Arc, Mutex};

use ideuh_core::core::executor;
use ideuh_core::error::Result;

type Write<T> = Arc<dyn Fn(T) -> Result<()> + Send + Sync>;

struct Pending<T> {
    value: Option<T>,
    writing: bool,
}

pub struct Saver<T> {
    pending: Arc<Mutex<Pending<T>>>,
    write: Write<T>,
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
            write: Arc::new(write),
        }
    }

    pub fn save(&self, value: T) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        pending.value = Some(value);
        if std::mem::replace(&mut pending.writing, true) {
            return;
        }
        let (pending, write) = (self.pending.clone(), self.write.clone());
        executor::spawn_blocking(move || {
            loop {
                let next = {
                    let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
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
}
