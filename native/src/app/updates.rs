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
        // La réponse du serveur n'est pas signée : seule la signature dit la version. Toute release
        // native en porte une (scripts/sign-release.sh), donc une signature sans version est refusée.
        require_signed_version: true,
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

/// La recherche compare à la version en cours, pas à celle qui est installée et attend.
fn offered(phase: &UpdatePhase, info: UpdateInfo) -> Option<UpdateInfo> {
    match phase {
        UpdatePhase::Ready { version } if !updater::newer_version(&info.version, version) => None,
        _ => Some(info),
    }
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

    /// Mise à jour à proposer. Si une version attend le redémarrage, seule une plus récente qu'elle
    /// en est une.
    pub fn update_found(&self) -> Option<UpdateInfo> {
        offered(&self.updates.phase, updater::status(&self.updates.found)?)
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

    /// `scripts/release.sh` change la version de l'application : la version native doit suivre,
    /// sinon elle se verrait proposer sa propre version, ou jamais la suivante.
    #[test]
    fn the_version_is_the_one_of_the_application() {
        let version = config().current_version;
        let line = format!("version = \"{version}\"");
        let core = include_str!("../../../crates/ideuh-core/Cargo.toml");
        assert!(core.lines().any(|l| l == line), "cœur : {line} attendu");
        // Tant que la version Tauri est là, la sienne suit aussi.
        let tauri = concat!(env!("CARGO_MANIFEST_DIR"), "/../src-tauri/tauri.conf.json");
        if let Ok(text) = std::fs::read_to_string(tauri) {
            let tauri: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(tauri["version"], version.as_str());
        }
    }

    #[test]
    fn only_a_newer_version_than_the_pending_one_is_offered() {
        let ready = UpdatePhase::Ready {
            version: "1.2.0".into(),
        };
        let found = |phase: &UpdatePhase, version: &str| {
            let info = UpdateInfo {
                version: version.into(),
                current: "1.0.0".into(),
                notes: String::new(),
                date: None,
            };
            offered(phase, info).is_some()
        };
        for version in ["1.1.9", "1.2.0", "v1.2.0", "1.2.0-rc.1", "illisible"] {
            assert!(!found(&ready, version), "{version}");
        }
        assert!(found(&ready, "1.2.1"));
        assert!(found(&ready, "v1.10.0"));
        assert!(found(&UpdatePhase::Idle, "1.1.9"));
    }

    /// Vecteurs signés par une clé de test (la clé de production n'est pas disponible ici) pour le
    /// contenu `contenu de test` : une signature sans `version:`, puis une avec `version:0.4.38`.
    /// Signatures minisign déterministes, générées une fois par le cœur (`crates/ideuh-core`).
    const CLE_DE_TEST: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXkKUldSc3lrdGI3Y0Z2ZXlsa2dpdWF1cnRKY0NIYWE3K2VRSmdqMUtDaEtOUVVLdVh0Lzh2QTJiZ2IK";
    const SANS_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBkZSB0ZXN0ClJXUnN5a3RiN2NGdmUwbzVVZ0pmWktvczQ2dTk2YXF0K0lqUlNkdS9CemNZRHpVbjBZZnJDNHFXYkVYcUlHMmVpVGlGWFJMM1R4WU1JQnFxQUlRdkpqUlNOZU9IU2oyUlZnYz0KdHJ1c3RlZCBjb21tZW50OiB0aW1lc3RhbXA6MAlmaWxlOnRlc3QKejFYTjFtWFFHWkNsZitpNGRubVlzeUY2THNxWXhXWEJCaXdhQmxuMVlNQmpleHhLR2Jsd3NXZmRDSVAzSEtMeWc0TVIyY1ByWkw1QzA0MjJPbEhlQXc9PQo=";
    const AVEC_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBkZSB0ZXN0ClJXUnN5a3RiN2NGdmUwbzVVZ0pmWktvczQ2dTk2YXF0K0lqUlNkdS9CemNZRHpVbjBZZnJDNHFXYkVYcUlHMmVpVGlGWFJMM1R4WU1JQnFxQUlRdkpqUlNOZU9IU2oyUlZnYz0KdHJ1c3RlZCBjb21tZW50OiB0aW1lc3RhbXA6MAlmaWxlOnRlc3QJdmVyc2lvbjowLjQuMzgKem4zUCtDbGFnM2t3OUFpM3lkSWEyVytjclpxOTYvTXY4TFkyMU1pTjR5SDNmVThuYzVSTVRMUGloS0tHeXVqcllYUmJHcy9HdDYzdVFhSEdLdG9nQ3c9PQo=";

    /// La configuration native refuse une signature valide qui ne dit pas de version : la réponse du
    /// serveur n'étant pas signée, sans cela un ancien fichier signé pourrait être annoncé comme
    /// plus récent.
    #[test]
    fn the_native_configuration_refuses_a_signature_without_version() {
        let mut config = config();
        assert!(config.require_signed_version);
        // Seule la clé change : le reste de la configuration est celui de l'application.
        config.pubkey = CLE_DE_TEST.into();
        let data = b"contenu de test";
        assert!(updater::check_signature(&config, data, SANS_VERSION, "0.4.38").is_err());
        assert!(updater::check_signature(&config, data, AVEC_VERSION, "0.4.38").is_ok());
        assert!(updater::check_signature(&config, data, AVEC_VERSION, "0.4.39").is_err());
        // Même signature, configuration qui ne l'exige pas : c'est bien ce réglage qui la refuse.
        config.require_signed_version = false;
        assert!(updater::check_signature(&config, data, SANS_VERSION, "0.4.38").is_ok());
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

    /// Le cœur lance l'installateur avec `/P` (mode passif, voir ses tests) : le script NSIS de la
    /// version native doit le comprendre.
    #[test]
    fn the_windows_installer_understands_the_mode_of_the_contract() {
        let contract: Value = serde_json::from_str(include_str!(
            "../../../crates/ideuh-core/tests/contracts/updater.json"
        ))
        .unwrap();
        assert_eq!(contract["installation_windows"], "passive");
        let script = include_str!("../../packaging/windows/installer.nsi");
        for option in ["\"/P\"", "\"/UPDATE\"", "\"/R\""] {
            assert!(script.contains(option), "installer.nsi ignore {option}");
        }
    }
}
