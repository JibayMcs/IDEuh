//! Session de débogage du cœur, pour l'interface native (l'interface Solid garde la sienne, dans
//! `src/lib/debug/`). Une seule session à la fois par projet.
//!
//! - [`session`] : [`DebugSession`], lancement, points d'arrêt, arrêts, pile, variables, pas à
//!   pas, console ;
//! - [`connection`] : requêtes et réponses DAP avec un adaptateur, sur un [`Transport`] ;
//! - [`launch`] : adaptateur à utiliser et arguments de `launch` (fonctions pures) ;
//! - [`backend`] : branchement sur les adaptateurs de [`crate::dap`] et la boîte à outils.
//!
//! js-debug ouvre une session enfant (`startDebugging`) qui porte le programme : c'est elle qui
//! reçoit points d'arrêt, arrêts et commandes.
//!
//! L'éditeur fournit un [`DebugHost`], qui reçoit des [`DebugEvent`], et lit l'état par
//! [`DebugSession::with_state`]. Les textes à traduire sont rendus sous forme de données
//! ([`ConsoleText`], [`Phase`]).

pub mod backend;
pub mod connection;
pub mod launch;
pub mod session;

#[cfg(test)]
mod tests;

pub use backend::CoreBackend;
pub use connection::{Connection, DapError, Transport};
pub use launch::Adapter;
pub use session::{
    Backend, Breakpoint, ConsoleKind, ConsoleLine, ConsoleText, DebugEvent, DebugHost, DebugSession, DebugState,
    DebugStatus, Frame, Phase, Scope, Thread, Variable,
};
