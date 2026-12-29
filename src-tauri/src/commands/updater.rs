//! Mises à jour (`updater.rs` du cœur), et leur installation par le plugin de Tauri : la recherche, le
//! téléchargement et la vérification de la signature sont au cœur, avec la configuration de
//! `tauri.conf.json` que [`config`] lui fournit.

use tauri::ipc::Channel;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Runtime, State};
use tauri_plugin_updater::UpdaterExt;

use crate::adapter::sink;
use ideuh_core::core::{Core, StreamSink, UpdateInfo, UpdateProgress};
use ideuh_core::error::{Error, Result};
use ideuh_core::updater::{self, Release, UpdateConfig, UpdateState};

pub fn plugin<R: Runtime>() -> TauriPlugin<R, tauri_plugin_updater::Config> {
    let mut builder = tauri_plugin_updater::Builder::new();
    if let Some((name, value)) = updater::access_header() {
        builder = builder
            .header(name, value)
            .expect("clé d'accès aux mises à jour invalide");
    }
    builder.build()
}

/// Configuration des mises à jour, tirée de celle de l'application (`plugins.updater`).
pub fn config(app: &tauri::Config, version: String) -> Result<UpdateConfig> {
    let updater = app
        .plugins
        .0
        .get("updater")
        .ok_or_else(|| Error::msg("mises à jour : configuration absente"))?;
    UpdateConfig::from_plugin(version, updater)
}

#[tauri::command]
pub fn update_status(state: State<'_, UpdateState>) -> Option<UpdateInfo> {
    updater::status(&state)
}

#[tauri::command]
pub async fn update_check(core: State<'_, Core>, state: State<'_, UpdateState>) -> Result<Option<UpdateInfo>> {
    updater::check_now(&core, &state).await
}

/// Télécharge la mise à jour trouvée, vérifie sa signature, remplace l'application et redémarre
/// (sous Windows, l'installateur ferme IDEuh lui-même).
#[tauri::command]
pub async fn update_install(
    app: AppHandle,
    on_progress: Channel<UpdateProgress>,
    state: State<'_, UpdateState>,
    core: State<'_, Core>,
) -> Result<()> {
    let release = state
        .take()
        .ok_or_else(|| Error::msg("aucune mise à jour à installer"))?;
    if let Err(e) = install(&app, &core, &release, sink(on_progress)).await {
        // Rien n'a été remplacé : la mise à jour reste proposée.
        state.set(Some(release));
        return Err(Error::msg(format!("installation de la mise à jour : {e}")));
    }
    app.restart()
}

async fn install(app: &AppHandle, core: &Core, release: &Release, progress: StreamSink<UpdateProgress>) -> Result<()> {
    let failed = |e: tauri_plugin_updater::Error| Error::msg(e.to_string());
    // Le plugin n'installe qu'à partir de sa propre recherche : on la refait avant de
    // télécharger. Les octets installés sont ceux que le cœur a vérifiés.
    let installer = app
        .updater()
        .map_err(failed)?
        .check()
        .await
        .map_err(failed)?
        .ok_or_else(|| Error::msg("cette mise à jour n'est plus proposée"))?;
    // Les octets téléchargés sont ceux de `release` : le plugin ne doit pas installer une autre
    // version que celle que le cœur a vérifiée.
    if !updater::same_version(&installer.version, &release.info.version) {
        return Err(Error::msg(format!(
            "la recherche du plugin donne la version {} au lieu de {} : installation annulée",
            installer.version, release.info.version
        )));
    }
    let bytes = updater::download(core, release, &progress).await?;
    installer.install(bytes).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Ce que l'application fournit au cœur est ce que fige le contrat des mises à jour, dont le
    /// reste est testé dans `updater.rs` du cœur.
    #[test]
    fn contracts_mise_a_jour_configuration() {
        let app: tauri::Config = serde_json::from_str(include_str!("../../tauri.conf.json")).expect("tauri.conf.json");
        let contract: Value =
            serde_json::from_str(include_str!("../../../crates/ideuh-core/tests/contracts/updater.json"))
                .expect("updater.json");
        let version = env!("CARGO_PKG_VERSION");
        assert_eq!(app.version.as_deref(), Some(version));
        let config = config(&app, version.to_string()).unwrap();
        assert_eq!(config.current_version, version);
        assert_eq!(json!(config.endpoints), contract["requete"]["points_d_acces"]);
        assert_eq!(config.pubkey, contract["cle_publique"]["base64"]);
        assert!(!config.require_signed_version);
        assert_eq!(
            app.plugins.0["updater"]["windows"]["installMode"],
            contract["installation_windows"]
        );
    }
}
