//! Tests seulement : combien d'applications de test vivent en même temps, et la fin de ce qu'elles
//! surveillent.
//!
//! Chaque projet ouvert prend deux instances inotify, et Linux en accorde souvent 128 par
//! utilisateur, partagées avec les autres applications. Au-delà, un projet s'ouvre sans
//! surveillance : un test qui attend un changement du disque l'attendrait en vain.

use std::cell::RefCell;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

use gpui::{App, Global};
use ideuh_core::core::Core;
use ideuh_core::{project, tabs};

const SLOTS: usize = 8;
/// Un test ne se bloque pas pour autant si des places n'ont pas été rendues.
const PATIENCE: Duration = Duration::from_secs(20);

static USED: Mutex<usize> = Mutex::new(0);
static FREED: Condvar = Condvar::new();

/// Place d'un test ; une fois rendue, ses projets ne sont plus surveillés.
struct Slot(Vec<Core>);

thread_local! {
    /// gpui ne détruit pas l'application d'un test, mais chaque test a son fil : la place est
    /// rendue à la fin du fil, même après un échec. Avec `--test-threads=1`, ils partagent le même,
    /// et l'application suivante la reprend.
    static SLOT: RefCell<Option<Slot>> = const { RefCell::new(None) };
}

/// Marque l'application qui tient la place du fil.
struct Held;

impl Global for Held {}

impl Drop for Slot {
    fn drop(&mut self) {
        for core in &self.0 {
            for id in tabs::loaded_labels(core) {
                project::closed(core, &id, None);
            }
        }
        *USED.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        FREED.notify_one();
    }
}

/// Prend une place pour l'application `cx`, la même si elle a déjà un cœur.
pub fn hold(core: &Core, cx: &mut App) {
    if !cx.has_global::<Held>() {
        cx.set_global(Held);
        SLOT.with(|slot| slot.take());
        let used = USED.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut used, _) = FREED
            .wait_timeout_while(used, PATIENCE, |used| *used >= SLOTS)
            .unwrap_or_else(PoisonError::into_inner);
        *used += 1;
        SLOT.with(|slot| slot.replace(Some(Slot(Vec::new()))));
    }
    SLOT.with_borrow_mut(|slot| {
        if let Some(slot) = slot {
            slot.0.push(core.clone());
        }
    });
}
