//! Mises à jour d'IDEuh. Le dépôt GitHub est privé : les releases sont servies par
//! ideuh.jibaymcs.fr (dépôt ideuh-backend), qui exige une clé d'accès. La CI signe l'AppImage
//! (Linux) et l'installateur NSIS (Windows) ;
//! le plugin vérifie la signature avant d'installer. Recherche au démarrage puis toutes les six
//! heures, une seule fois pour toute l'application ; l'installation est décidée par
//! l'utilisateur (barre de titre), puis IDEuh redémarre.

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Emitter, Manager, Runtime, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::error::{Error, Result};

/// Clé d'accès au serveur de mises à jour, fournie à la compilation par la CI (secret
/// `IDEUH_UPDATE_KEY`) : jamais dans le dépôt. Sans elle (builds locaux), pas de mise à jour.
const ACCESS_KEY: Option<&str> = option_env!("IDEUH_UPDATE_KEY");
const FIRST_CHECK: Duration = Duration::from_secs(20);
const PERIOD: Duration = Duration::from_secs(6 * 3600);

/// Mise à jour trouvée, gardée pour l'installer à la demande.
#[derive(Default)]
pub struct UpdateState(Mutex<Option<Update>>);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub version: String,
    pub current: String,
    pub notes: String,
    pub date: Option<String>,
}

impl UpdateInfo {
    fn of(u: &Update) -> Self {
        Self {
            version: u.version.clone(),
            current: u.current_version.clone(),
            notes: u.body.clone().unwrap_or_default(),
            date: u.date.map(|d| d.to_string()),
        }
    }
}

/// Avancement du téléchargement (octets reçus, taille annoncée).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub received: u64,
    pub total: Option<u64>,
}

pub fn plugin<R: Runtime>() -> TauriPlugin<R, tauri_plugin_updater::Config> {
    let mut builder = tauri_plugin_updater::Builder::new();
    if let Some(key) = ACCESS_KEY {
        builder = builder
            .header("Authorization", format!("Bearer {key}"))
            .expect("clé d'accès aux mises à jour invalide");
    }
    builder.build()
}

/// Mises à jour possibles : build de la CI (clé d'accès). Sous Linux, lancé depuis son AppImage
/// (le plugin remplace ce fichier ; un binaire de développement ne se remplace pas) ; sous
/// Windows, le plugin lance l'installateur NSIS (mode passif), qui ferme et remplace IDEuh.
fn enabled() -> bool {
    ACCESS_KEY.is_some() && (cfg!(windows) || std::env::var_os("APPIMAGE").is_some())
}

async fn check<R: Runtime>(app: &AppHandle<R>) -> Result<Option<UpdateInfo>> {
    let update = app
        .updater()
        .map_err(|e| Error::msg(format!("mises à jour : {e}")))?
        .check()
        .await
        .map_err(|e| Error::msg(format!("mises à jour : {e}")))?;
    let info = update.as_ref().map(UpdateInfo::of);
    *app.state::<UpdateState>().0.lock().unwrap() = update;
    if let Some(info) = &info {
        let _ = app.emit("update:available", info);
    }
    Ok(info)
}

/// Recherche au démarrage (après un délai, pour ne pas le ralentir) puis à intervalles.
pub fn spawn_checks(app: &AppHandle) {
    if !enabled() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(FIRST_CHECK);
        loop {
            if let Err(e) = tauri::async_runtime::block_on(check(&app)) {
                eprintln!("[ideuh] {e}");
            }
            std::thread::sleep(PERIOD);
        }
    });
}

/// Mise à jour déjà trouvée (un onglet ouvert après la recherche la demande ici).
#[tauri::command]
pub fn update_status(state: State<'_, UpdateState>) -> Option<UpdateInfo> {
    state.0.lock().unwrap().as_ref().map(UpdateInfo::of)
}

/// Recherche demandée par l'utilisateur.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Option<UpdateInfo>> {
    if !enabled() {
        return Err(Error::msg(
            "mises à jour disponibles seulement pour une version publiée (pas pour un build local)",
        ));
    }
    check(&app).await
}

/// Télécharge la mise à jour trouvée, vérifie sa signature, remplace l'application et redémarre
/// (sous Windows, l'installateur ferme IDEuh lui-même).
#[tauri::command]
pub async fn update_install(app: AppHandle, on_progress: Channel<Progress>) -> Result<()> {
    let update = app
        .state::<UpdateState>()
        .0
        .lock()
        .unwrap()
        .take()
        .ok_or_else(|| Error::msg("aucune mise à jour à installer"))?;
    let mut received = 0u64;
    let result = update
        .download_and_install(
            |chunk, total| {
                received += chunk as u64;
                let _ = on_progress.send(Progress { received, total });
            },
            || {},
        )
        .await;
    if let Err(e) = result {
        // Rien n'a été remplacé : la mise à jour reste proposée.
        *app.state::<UpdateState>().0.lock().unwrap() = Some(update);
        return Err(Error::msg(format!("installation de la mise à jour : {e}")));
    }
    app.restart()
}
