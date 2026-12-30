//! Mises à jour de l'application native : ce que l'interface affiche et demande. La recherche, la
//! vérification et l'installation sont au cœur (`ideuh_core::updater`).
//!
//! `AppState` se notifie à chaque changement. Une version trouvée est aussi annoncée par
//! `CoreEvent::UpdateAvailable`. Rien ne s'installe sans [`AppState::install_update`], et le
//! redémarrage passe par la fermeture protégée ([`CloseTarget::Restart`]) : refusé, la version
//! installée attend ([`UpdatePhase::Ready`]) un nouvel appel à [`AppState::restart_to_update`], ou
//! sous Linux le prochain lancement.

use std::sync::Arc;

use gpui::{Context, SharedString};
use ideuh_core::core::{Closed, Core, Sink, UpdateInfo, UpdateProgress, executor};
use ideuh_core::updater::{self, Restart, UpdateConfig, UpdateState};

use super::closing::CloseTarget;
use super::state::{AppState, flatten};

/// Points d'accès et clé publique du serveur de mises à jour : ceux de la version Tauri, figés par
/// `crates/ideuh-core/tests/contracts/updater.json`.
const ENDPOINT: &str = "https://ideuh.jibaymcs.fr/update/{{target}}/{{arch}}/{{current_version}}";
const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDBDNEUyNDkwNjY2QTA5QzQKUldURUNXcG1rQ1JPREEyRTdNQ3dweWlWMjRrN1pITzNxV0owSDdNTndna1VDSE0rV2xhMGRISUEK";

/// Configuration des mises à jour de cette version.
pub fn config() -> UpdateConfig {
    UpdateConfig {
        current_version: env!("CARGO_PKG_VERSION").into(),
        endpoints: vec![ENDPOINT.into()],
        pubkey: PUBKEY.into(),
        require_signed_version: false,
    }
}

/// Donne la configuration au cœur, sauf si cet exécutable ne peut pas se remplacer : sans elle, le
/// cœur ne cherche rien.
pub(super) fn configure(core: &Core) {
    if cfg!(windows) || updater::runs_from_appimage() {
        core.set_update_config(config());
    }
}

#[derive(Debug, Clone, Default)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    /// Téléchargement, puis vérification et installation.
    Installing(UpdateProgress),
    /// Installée (Windows : prête à l'être) ; il reste à redémarrer.
    Ready {
        version: String,
    },
}

#[derive(Default)]
pub(super) struct Updates {
    /// Partagé avec la recherche de fond du cœur.
    pub found: UpdateState,
    phase: UpdatePhase,
    error: Option<SharedString>,
    /// L'erreur vient d'une installation.
    install_failed: bool,
    /// De quoi redémarrer, en phase `Ready`.
    restart: Option<Restart>,
}

/// Progression vers le fil principal.
struct Progress(smol::channel::Sender<UpdateProgress>);

impl Sink<UpdateProgress> for Progress {
    fn send(&self, progress: UpdateProgress) -> Result<(), Closed> {
        self.0.try_send(progress).map_err(|_| Closed)
    }
}

impl AppState {
    /// Faux : build local ou lancé hors AppImage, qui ne cherche jamais rien.
    pub fn can_update(&self) -> bool {
        updater::available(self.core())
    }

    /// Mise à jour à proposer. Celle qui est déjà installée n'en est plus une, même si une recherche
    /// la retrouve avant le redémarrage.
    pub fn update_found(&self) -> Option<UpdateInfo> {
        let info = updater::status(&self.updates.found)?;
        match &self.updates.phase {
            UpdatePhase::Ready { version } if updater::same_version(version, &info.version) => None,
            _ => Some(info),
        }
    }

    pub fn update_phase(&self) -> &UpdatePhase {
        &self.updates.phase
    }

    /// Échec de la dernière recherche ou installation demandée.
    pub fn update_error(&self) -> Option<&SharedString> {
        self.updates.error.as_ref()
    }

    /// Vrai si [`Self::update_error`] vient d'une installation.
    pub fn update_install_failed(&self) -> bool {
        self.updates.install_failed
    }

    /// Recherche demandée par l'utilisateur ; son résultat est dans [`Self::update_found`].
    pub fn check_update(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.updates.phase, UpdatePhase::Idle) {
            return;
        }
        self.updates.phase = UpdatePhase::Checking;
        self.updates.error = None;
        cx.notify();
        let (core, found) = (self.core().clone(), self.updates.found.clone());
        let checking = executor::spawn(async move { updater::check_now(&core, &found).await });
        cx.spawn(async move |this, cx| {
            let result = flatten(checking.await);
            let _ = this.update(cx, |this, cx| {
                this.updates.phase = UpdatePhase::Idle;
                this.updates.error = result.err();
                this.updates.install_failed = false;
                cx.notify();
            });
        })
        .detach();
    }

    /// Télécharge, vérifie et installe la mise à jour trouvée, puis demande à redémarrer.
    pub fn install_update(&mut self, cx: &mut Context<Self>) {
        // Une version déjà installée peut l'être à nouveau par une plus récente.
        if self.update_found().is_none()
            || !matches!(
                self.updates.phase,
                UpdatePhase::Idle | UpdatePhase::Ready { .. }
            )
        {
            return;
        }
        let version = updater::status(&self.updates.found).map(|info| info.version);
        let before = std::mem::replace(
            &mut self.updates.phase,
            UpdatePhase::Installing(UpdateProgress {
                received: 0,
                total: None,
            }),
        );
        self.updates.error = None;
        cx.notify();
        let (progress, received) = smol::channel::unbounded();
        let (core, found) = (self.core().clone(), self.updates.found.clone());
        let installing = executor::spawn(async move {
            updater::install(&core, &found, &(Arc::new(Progress(progress)) as _)).await
        });
        cx.spawn(async move |this, cx| {
            // Le canal se ferme avec l'installation.
            while let Ok(mut progress) = received.recv().await {
                while let Ok(newer) = received.try_recv() {
                    progress = newer;
                }
                let _ = this.update(cx, |this, cx| {
                    this.updates.phase = UpdatePhase::Installing(progress);
                    cx.notify();
                });
            }
            let result = flatten(installing.await);
            let _ = this.update(cx, |this, cx| match result {
                Ok(restart) => this.update_installed(version.unwrap_or_default(), restart, cx),
                Err(e) => {
                    this.updates.phase = before;
                    this.updates.error = Some(e);
                    this.updates.install_failed = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn update_installed(
        &mut self,
        version: String,
        restart: Restart,
        cx: &mut Context<Self>,
    ) {
        self.updates.phase = UpdatePhase::Ready { version };
        self.updates.restart = Some(restart);
        cx.notify();
        self.restart_to_update(cx);
    }

    /// Redémarre dans la version installée, si rien ne s'y oppose (voir [`super::closing`]).
    pub fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        if self.updates.restart.is_some() {
            self.request_close(CloseTarget::Restart, cx);
        }
    }

    /// La fermeture est acquise : la nouvelle version partira à la sortie.
    pub(super) fn arm_restart(&mut self) {
        *self.next.borrow_mut() = self.updates.restart.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// `npm run release` change la version de l'application : la version native doit suivre, sinon
    /// elle se verrait proposer sa propre version, ou jamais la suivante.
    #[test]
    fn the_version_is_the_one_of_the_application() {
        let tauri: Value =
            serde_json::from_str(include_str!("../../../src-tauri/tauri.conf.json")).unwrap();
        assert_eq!(tauri["version"], config().current_version.as_str());
    }

    #[test]
    fn the_server_and_the_key_are_those_of_the_contract() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../../crates/ideuh-core/tests/contracts/updater.json"
        ))
        .unwrap();
        let config = config();
        assert_eq!(
            contract["requete"]["points_d_acces"],
            serde_json::json!(config.endpoints)
        );
        assert_eq!(contract["cle_publique"]["base64"], config.pubkey.as_str());
    }
}
