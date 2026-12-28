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

/// En-tête qui porte la clé d'accès au serveur (contrat figé : `tests/contracts/updater.json`).
const ACCESS_HEADER: &str = "Authorization";

fn access_header_value(key: &str) -> String {
    format!("Bearer {key}")
}

pub fn plugin<R: Runtime>() -> TauriPlugin<R, tauri_plugin_updater::Config> {
    let mut builder = tauri_plugin_updater::Builder::new();
    if let Some(key) = ACCESS_KEY {
        builder = builder
            .header(ACCESS_HEADER, access_header_value(key))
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

/// Contrat des mises à jour : configuration, requêtes, fichiers, réponse et clé publique.
/// Instantané : `tests/contracts/updater.json`. Aucun secret : la clé d'accès est absente, seul
/// le nom de l'en-tête et son format sont figés. Voir `tests/contracts/README.md`.
#[cfg(test)]
mod tests {
    use super::*;

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64;
    use minisign_verify::{PublicKey, Signature};
    use ring::rand::{SecureRandom, SystemRandom};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::{Value, json};
    use tauri_plugin_updater::RemoteRelease;

    /// `tauri.conf.json` et la CI de publication : la configuration lue par le plugin et les
    /// noms de fichiers que la CI publie.
    const CONFIG: &str = include_str!("../tauri.conf.json");
    const RELEASE: &str = include_str!("../../.github/workflows/release.yml");

    /// Noms publiés par la CI (`{version}` est remplacé par la variable de la CI).
    const APPIMAGE: &str = "IDEuh-{version}-x86_64.AppImage";
    const INSTALLEUR: &str = "IDEuh-{version}-x64-setup.exe";
    const SOMMES: &str = "SHA256SUMS";

    fn updater_config() -> Value {
        let conf: Value = serde_json::from_str(CONFIG).expect("tauri.conf.json");
        conf["plugins"]["updater"].clone()
    }

    /// Variables `{{nom}}` d'un point d'accès, dans l'ordre où elles apparaissent.
    fn variables(url: &str) -> Vec<String> {
        url.split("{{")
            .skip(1)
            .filter_map(|s| s.split_once("}}").map(|(nom, _)| format!("{{{{{nom}}}}}")))
            .collect()
    }

    /// Nom d'un fichier de la CI pour une version donnée (`{version}` remplacé).
    fn nom_publie(modele: &str, version: &str) -> String {
        modele.replace("{version}", version)
    }

    fn snapshot() -> Value {
        let conf = updater_config();
        let endpoints = conf["endpoints"].clone();
        let vars: Vec<String> = endpoints
            .as_array()
            .expect("endpoints")
            .iter()
            .flat_map(|e| variables(e.as_str().expect("point d'accès")))
            .collect();
        let pubkey = conf["pubkey"].as_str().expect("pubkey");
        let cle_texte = String::from_utf8(B64.decode(pubkey).expect("pubkey base64")).expect("pubkey");
        let identifiant = cle_texte
            .lines()
            .next()
            .and_then(|l| l.rsplit(' ').next())
            .expect("identifiant");
        json!({
            "requete": {
                "methode": "GET",
                "points_d_acces": endpoints,
                "variables": vars,
                "en_tete": { "nom": ACCESS_HEADER, "valeur": access_header_value("<IDEUH_UPDATE_KEY>") },
            },
            "fichiers": {
                "linux": {
                    "telechargement": APPIMAGE,
                    "signature": format!("{APPIMAGE}.sig"),
                },
                "windows": {
                    "telechargement": INSTALLEUR,
                    "signature": format!("{INSTALLEUR}.sig"),
                },
                "sommes": SOMMES,
            },
            "reponse": {
                "sans_mise_a_jour": 204,
                "exemple": {
                    "version": "0.4.38",
                    "notes": "Notes de la version.",
                    "pub_date": "2026-12-28T00:00:00Z",
                    "url": "https://ideuh.jibaymcs.fr/telechargement/IDEuh-0.4.38-x86_64.AppImage",
                    "signature": "<contenu du fichier .sig, en base64>",
                },
            },
            "cle_publique": {
                "identifiant": identifiant,
                "base64": pubkey,
            },
            "installation_windows": conf["windows"]["installMode"],
        })
    }

    #[test]
    fn contracts_mise_a_jour_instantane() {
        let snap = snapshot();
        crate::contracts::check("updater.json", &snap);

        // Le plugin doit accepter la clé publique et la réponse telles que figées.
        let cle = String::from_utf8(B64.decode(snap["cle_publique"]["base64"].as_str().unwrap()).unwrap()).unwrap();
        PublicKey::decode(&cle).expect("clé publique minisign valide");

        let exemple = snap["reponse"]["exemple"].clone();
        let release: RemoteRelease = serde_json::from_value(exemple.clone()).expect("réponse du serveur");
        assert_eq!(release.version.to_string(), "0.4.38");
        assert!(release.pub_date.is_some());
        let url = exemple["url"].as_str().unwrap();
        assert!(
            url.ends_with(&nom_publie(APPIMAGE, "0.4.38")),
            "l'URL doit désigner le fichier publié"
        );
    }

    #[test]
    fn contracts_mise_a_jour_noms_publies_par_la_ci() {
        // Chaque nom du contrat doit être celui que la CI écrit dans release.yml.
        for modele in [APPIMAGE, INSTALLEUR] {
            let attendu = modele.replace("{version}", "${{ steps.version.outputs.version }}");
            assert!(RELEASE.contains(&attendu), "release.yml ne publie pas {attendu}");
        }
        assert!(
            RELEASE.contains("\"$OUT.sig\""),
            "la CI doit publier la signature sous le nom suivi"
        );
        assert!(RELEASE.contains(SOMMES));
    }

    /// Clé de test générée à la volée (aucune clé privée n'est versionnée).
    struct CleDeTest {
        paire: Ed25519KeyPair,
        identifiant: [u8; 8],
    }

    impl CleDeTest {
        fn new() -> Self {
            let rng = SystemRandom::new();
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("clé de test");
            let paire = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("clé de test");
            let mut identifiant = [0u8; 8];
            rng.fill(&mut identifiant).expect("identifiant de test");
            Self { paire, identifiant }
        }

        /// Fichier `.pub` minisign, encodé en base64 comme `plugins.updater.pubkey`.
        fn pubkey_b64(&self) -> String {
            let mut bin = b"Ed".to_vec();
            bin.extend(self.identifiant);
            bin.extend(self.paire.public_key().as_ref());
            let texte = format!("untrusted comment: minisign public key\n{}\n", B64.encode(bin));
            B64.encode(texte)
        }

        /// Fichier `.sig` minisign, encodé en base64 comme le champ `signature` de la réponse.
        fn sig_b64(&self, donnees: &[u8]) -> String {
            let signature = self.paire.sign(donnees);
            let mut bin = b"Ed".to_vec();
            bin.extend(self.identifiant);
            bin.extend(signature.as_ref());
            let commentaire = "timestamp:0\tfile:test";
            let mut globale = signature.as_ref().to_vec();
            globale.extend(commentaire.as_bytes());
            let globale = self.paire.sign(&globale);
            let texte = format!(
                "untrusted comment: signature de test\n{}\ntrusted comment: {commentaire}\n{}\n",
                B64.encode(bin),
                B64.encode(globale.as_ref()),
            );
            B64.encode(texte)
        }
    }

    /// Vérifie comme le plugin (`verify_signature`) : clé et signature décodées de base64.
    fn verifie(pubkey_b64: &str, sig_b64: &str, donnees: &[u8]) -> bool {
        let texte = |b64: &str| B64.decode(b64).ok().and_then(|b| String::from_utf8(b).ok());
        let (Some(cle), Some(sig)) = (texte(pubkey_b64), texte(sig_b64)) else {
            return false;
        };
        match (PublicKey::decode(&cle), Signature::decode(&sig)) {
            (Ok(cle), Ok(sig)) => cle.verify(donnees, &sig, true).is_ok(),
            _ => false,
        }
    }

    /// Même signature, avec un octet de la partie signature modifié.
    fn altere(sig_b64: &str) -> String {
        let texte = String::from_utf8(B64.decode(sig_b64).unwrap()).unwrap();
        let mut lignes: Vec<String> = texte.lines().map(str::to_string).collect();
        let mut bin = B64.decode(&lignes[1]).unwrap();
        bin[20] ^= 0x01;
        lignes[1] = B64.encode(bin);
        B64.encode(lignes.join("\n") + "\n")
    }

    #[test]
    fn signature_minisign_valide_acceptee_alteree_refusee() {
        let cle = CleDeTest::new();
        let pubkey = cle.pubkey_b64();
        let donnees = b"contenu de l'AppImage de test";
        let sig = cle.sig_b64(donnees);

        assert!(verifie(&pubkey, &sig, donnees), "signature valide refusée");
        assert!(!verifie(&pubkey, &sig, b"contenu altere"), "contenu altéré accepté");
        assert!(!verifie(&pubkey, &altere(&sig), donnees), "signature altérée acceptée");
        assert!(
            !verifie(&CleDeTest::new().pubkey_b64(), &sig, donnees),
            "autre clé acceptée"
        );
    }
}
