//! Questions du cœur en attente d'une réponse (demandes de Claude par le MCP, modifications
//! locales avant une fusion). Elles sont prises ici, onglet du projet ouvert ou non ; la boîte est
//! `ui::ask`. Le cœur décide du reste : bypass des permissions, délai et expiration.

use std::time::{Duration, Instant};

use gpui::{Context, EventEmitter};
use ideuh_core::core::question::{self, Ask, Question};

use super::AppState;

/// Question posée, et jusqu'à quand le cœur attend sa réponse.
#[derive(Debug, Clone)]
pub struct PendingAsk {
    pub ask: Ask,
    pub deadline: Instant,
}

/// La liste des questions en attente a changé.
pub struct AsksChanged;

/// Demande de Claude menée sans confirmation (bypass des permissions) : à signaler.
pub struct AutoAccepted(pub Question);

impl EventEmitter<AsksChanged> for AppState {}
impl EventEmitter<AutoAccepted> for AppState {}

impl AppState {
    /// Questions en attente, la plus ancienne d'abord.
    pub fn asks(&self) -> &[PendingAsk] {
        &self.asks
    }

    pub(super) fn asked(&mut self, ask: Ask, cx: &mut Context<Self>) {
        let deadline = Instant::now() + Duration::from_secs(ask.timeout);
        self.asks.push(PendingAsk { ask, deadline });
        cx.emit(AsksChanged);
    }

    /// Question refermée par le cœur, faute de réponse à temps.
    pub(super) fn ask_expired(&mut self, id: u64, cx: &mut Context<Self>) {
        self.asks.retain(|pending| pending.ask.id != id);
        cx.emit(AsksChanged);
    }

    /// Rend le choix de l'utilisateur au cœur.
    pub fn answer_ask(&mut self, id: u64, accepted: bool, cx: &mut Context<Self>) {
        question::reply(self.core(), id, accepted);
        self.ask_expired(id, cx);
    }
}
