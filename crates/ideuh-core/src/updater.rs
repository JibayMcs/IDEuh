//! Mises à jour d'IDEuh. Le dépôt GitHub est privé : les releases sont servies par
//! ideuh.jibaymcs.fr (dépôt ideuh-backend), qui exige une clé d'accès. La CI signe l'AppImage
//! (Linux) et l'installateur NSIS (Windows). Recherche au démarrage puis toutes les six heures,
//! une seule fois pour toute l'application ; l'installation est décidée par l'utilisateur
//! (barre de titre), puis IDEuh redémarre.
//!
//! La recherche, le téléchargement et la vérification de la signature sont ici, sans Tauri, avec
//! le même comportement que le plugin de mise à jour. La version installée, les points d'accès et
//! la clé publique ([`UpdateConfig`]) sont fournis au cœur par l'interface qui l'héberge
//! (`Shared::set_update_config`) ; sans eux, pas de mise à jour.
//!
//! [`install`] remplace l'application et rend de quoi la relancer, pour la version native. La
//! version Tauri installe par son plugin (`src-tauri/src/commands/updater.rs`), à partir de
//! [`download`].

mod install;
#[cfg(test)]
mod install_tests;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use minisign_verify::{PublicKey, Signature};
use reqwest::StatusCode;
use reqwest::header::ACCEPT;
use semver::Version;
use serde::Deserialize;

use crate::core::{Core, CoreEvent, StreamSink, UpdateInfo, UpdateProgress, executor};
use crate::error::{Error, Result, blocking};
pub use install::{Installer, Restart};

/// Clé d'accès au serveur de mises à jour, fournie à la compilation par la CI (secret
/// `IDEUH_UPDATE_KEY`) : jamais dans le dépôt. Sans elle (builds locaux), pas de mise à jour.
const ACCESS_KEY: Option<&str> = option_env!("IDEUH_UPDATE_KEY");
const FIRST_CHECK: Duration = Duration::from_secs(20);
const PERIOD: Duration = Duration::from_secs(6 * 3600);
const USER_AGENT: &str = concat!("IDEuh/", env!("CARGO_PKG_VERSION"));
/// En-tête qui porte la clé d'accès au serveur (contrat figé : `tests/contracts/updater.json`).
const ACCESS_HEADER: &str = "Authorization";

fn access_header_value(key: &str) -> String {
    format!("Bearer {key}")
}

/// En-tête d'accès de ce build (nom, valeur), pour l'installation par le plugin.
pub fn access_header() -> Option<(&'static str, String)> {
    ACCESS_KEY.map(|key| (ACCESS_HEADER, access_header_value(key)))
}

/// Ce que l'interface fournit au cœur pour les mises à jour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateConfig {
    /// Version installée.
    pub current_version: String,
    /// Adresses interrogées dans l'ordre, avec les variables `{{target}}`, `{{arch}}` et
    /// `{{current_version}}`.
    pub endpoints: Vec<String>,
    /// Fichier `.pub` minisign encodé en base64.
    pub pubkey: String,
    /// Refuser une signature qui ne porte pas de version.
    pub require_signed_version: bool,
}

impl UpdateConfig {
    /// Lit la configuration au format du plugin de mise à jour de Tauri (`plugins.updater`).
    pub fn from_plugin(current_version: impl Into<String>, updater: &serde_json::Value) -> Result<Self> {
        let invalid = invalid_config;
        let endpoints = updater["endpoints"].as_array().ok_or_else(invalid)?;
        Ok(Self {
            current_version: current_version.into(),
            endpoints: endpoints
                .iter()
                .filter_map(|e| e.as_str().map(str::to_string))
                .collect(),
            pubkey: updater["pubkey"].as_str().ok_or_else(invalid)?.to_string(),
            require_signed_version: updater["requireSignedVersion"].as_bool().unwrap_or(false),
        })
    }
}

fn invalid_config() -> Error {
    Error::msg("mises à jour : configuration invalide")
}

/// D'où viennent les mises à jour et comment les vérifier.
struct Source {
    current: Version,
    endpoints: Vec<String>,
    /// Fichier `.pub` minisign encodé en base64.
    pubkey: String,
    require_signed_version: bool,
    key: Option<String>,
}

fn version(text: &str) -> Option<Version> {
    Version::parse(text.trim_start_matches('v')).ok()
}

/// Vrai si deux versions annoncées désignent la même version (`0.4.38` et `v0.4.38`, par
/// exemple). Une version illisible n'est jamais la même qu'une autre.
pub fn same_version(a: &str, b: &str) -> bool {
    matches!((version(a), version(b)), (Some(a), Some(b)) if a == b)
}

/// Vrai si `a` est strictement plus récente que `b`. Une version illisible ne l'est jamais.
pub fn newer_version(a: &str, b: &str) -> bool {
    matches!((version(a), version(b)), (Some(a), Some(b)) if a > b)
}

fn configured(core: &Core, key: Option<&str>) -> Result<Source> {
    source(core.update_config().ok_or_else(invalid_config)?, key)
}

fn source(config: &UpdateConfig, key: Option<&str>) -> Result<Source> {
    Ok(Source {
        current: version(&config.current_version).ok_or_else(invalid_config)?,
        endpoints: config.endpoints.clone(),
        pubkey: config.pubkey.clone(),
        require_signed_version: config.require_signed_version,
        key: key.map(str::to_string),
    })
}

/// Noms de la plateforme et de l'architecture attendus par le serveur (ceux du plugin).
fn target() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        os => os,
    }
}

fn arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86" => "i686",
        "arm" => "armv7",
        arch => arch,
    }
}

impl Source {
    fn url(&self, endpoint: &str) -> String {
        endpoint
            .replace("{{current_version}}", &self.current.to_string().replace('+', "%2B"))
            .replace("{{target}}", target())
            .replace("{{arch}}", arch())
    }

    fn get(&self, client: &reqwest::Client, url: &str, accept: &str) -> reqwest::RequestBuilder {
        let request = client.get(url).header(ACCEPT, accept);
        match &self.key {
            Some(key) => request.header(ACCESS_HEADER, access_header_value(key)),
            None => request,
        }
    }
}

fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| Error::msg(e.to_string()))
}

/// Réponse du serveur quand une version est proposée.
#[derive(Deserialize)]
struct RemoteRelease {
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
    url: String,
    signature: String,
}

/// Mise à jour trouvée : ce que l'interface en affiche, et de quoi la télécharger.
#[derive(Debug, Clone)]
pub struct Release {
    pub info: UpdateInfo,
    url: String,
    signature: String,
}

/// Mise à jour trouvée, gardée pour l'installer à la demande.
#[derive(Default, Clone)]
pub struct UpdateState(Arc<Mutex<Option<Release>>>);

impl UpdateState {
    /// Retire la mise à jour trouvée pour l'installer.
    pub fn take(&self) -> Option<Release> {
        self.0.lock().unwrap().take()
    }

    /// Range la mise à jour trouvée (ou la remet après un échec d'installation).
    pub fn set(&self, release: Option<Release>) {
        *self.0.lock().unwrap() = release;
    }

    /// Remet une mise à jour non installée, sauf si une recherche en a trouvé une autre entre-temps.
    fn put_back(&self, release: Release) {
        self.0.lock().unwrap().get_or_insert(release);
    }
}

/// Interroge les points d'accès dans l'ordre ; `None` : pas de version plus récente.
async fn find(source: &Source) -> Result<Option<Release>> {
    let client = client()?;
    let mut failure = None;
    for endpoint in &source.endpoints {
        let request = source.get(&client, &source.url(endpoint), "application/json");
        let response = match request.send().await {
            Ok(response) => response,
            Err(e) => {
                failure = Some(e.to_string());
                continue;
            }
        };
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if !response.status().is_success() {
            continue;
        }
        let parsed = response
            .bytes()
            .await
            .map_err(|e| e.to_string())
            .and_then(|body| serde_json::from_slice::<RemoteRelease>(&body).map_err(|e| e.to_string()));
        match parsed {
            Ok(remote) => return newer(source, remote),
            Err(e) => failure = Some(e),
        }
    }
    Err(Error::msg(
        failure.unwrap_or_else(|| "aucune version annoncée par le serveur".into()),
    ))
}

/// La version annoncée, seulement si elle est plus récente que la version installée.
fn newer(source: &Source, remote: RemoteRelease) -> Result<Option<Release>> {
    let announced =
        version(&remote.version).ok_or_else(|| Error::msg(format!("version invalide : {}", remote.version)))?;
    if announced <= source.current {
        return Ok(None);
    }
    Ok(Some(Release {
        info: UpdateInfo {
            version: announced.to_string(),
            current: source.current.to_string(),
            notes: remote.notes.unwrap_or_default(),
            date: remote.pub_date,
        },
        url: remote.url,
        signature: remote.signature,
    }))
}

/// Vérifie la signature minisign (clé et signature en base64) et, quand la signature la porte,
/// que la version signée est celle annoncée : la réponse du serveur n'est pas signée.
fn verify(data: &[u8], signature: &str, pubkey: &str, announced: &str, require_version: bool) -> Result<()> {
    let text = |b64: &str| {
        B64.decode(b64)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .ok_or_else(|| Error::msg("signature ou clé publique illisible"))
    };
    let invalid = |e: minisign_verify::Error| Error::msg(format!("signature refusée : {e}"));
    let key = PublicKey::decode(&text(pubkey)?).map_err(invalid)?;
    let signature = Signature::decode(&text(signature)?).map_err(invalid)?;
    key.verify(data, &signature, true).map_err(invalid)?;
    // Le commentaire n'est fiable qu'après la vérification, qui le couvre.
    let signed = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"));
    match signed {
        Some(signed) => {
            let same = match (version(signed), version(announced)) {
                (Some(a), Some(b)) => a == b,
                _ => signed == announced,
            };
            if same {
                Ok(())
            } else {
                Err(Error::msg(format!(
                    "version signée ({signed}) différente de la version annoncée ({announced})"
                )))
            }
        }
        None if require_version => Err(Error::msg("la signature ne porte pas de version")),
        None => Ok(()),
    }
}

/// Fichier téléchargé dont la signature est valide : seul [`fetch`] en crée, et l'installation
/// n'accepte rien d'autre.
struct Verified(Vec<u8>);

async fn fetch(source: &Source, release: &Release, progress: &StreamSink<UpdateProgress>) -> Result<Verified> {
    let interrupted = |e: reqwest::Error| Error::msg(format!("téléchargement : {e}"));
    let request = source.get(&client()?, &release.url, "application/octet-stream");
    let mut response = request.send().await.map_err(interrupted)?;
    if !response.status().is_success() {
        return Err(Error::msg(format!("téléchargement refusé : {}", response.status())));
    }
    let total = response.content_length();
    let mut data = Vec::new();
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(interrupted)? {
        received += chunk.len() as u64;
        let _ = progress.send(UpdateProgress { received, total });
        data.extend_from_slice(&chunk);
    }
    verify(
        &data,
        &release.signature,
        &source.pubkey,
        &release.info.version,
        source.require_signed_version,
    )?;
    Ok(Verified(data))
}

/// Télécharge une mise à jour ; ses octets ne sont rendus que si leur signature est valide.
pub async fn download(core: &Core, release: &Release, progress: &StreamSink<UpdateProgress>) -> Result<Vec<u8>> {
    let file = fetch(&configured(core, ACCESS_KEY)?, release, progress).await?;
    Ok(file.0)
}

/// Vérifie des octets téléchargés avec la configuration donnée, comme le fait [`fetch`] (sans
/// réseau). La configuration de chaque version passe ici pour être testée.
pub fn check_signature(config: &UpdateConfig, data: &[u8], signature: &str, announced: &str) -> Result<()> {
    verify(
        data,
        signature,
        &config.pubkey,
        announced,
        config.require_signed_version,
    )
}

/// Ce qui permet à ce processus de se mettre à jour.
struct Access {
    key: Option<String>,
    /// Fichier de l'AppImage d'où IDEuh a été lancé.
    appimage: Option<PathBuf>,
}

impl Access {
    fn of_process() -> Self {
        Self {
            key: ACCESS_KEY.map(str::to_string),
            appimage: std::env::var_os("APPIMAGE").map(PathBuf::from),
        }
    }

    /// Mises à jour possibles : build de la CI (clé d'accès). Sous Linux, lancé depuis son AppImage
    /// (ce fichier est remplacé ; un binaire de développement ne se remplace pas) ; sous Windows,
    /// l'installateur NSIS (mode passif) ferme et remplace IDEuh.
    fn enabled(&self) -> bool {
        self.key.is_some() && (cfg!(windows) || self.appimage.is_some())
    }

    fn ensure(&self, core: &Core) -> Result<()> {
        if self.enabled() && core.update_config().is_some() {
            return Ok(());
        }
        Err(Error::msg(
            "mises à jour disponibles seulement pour une version publiée (pas pour un build local)",
        ))
    }
}

/// Vrai si cette application peut chercher et installer une mise à jour. Sinon, aucune requête
/// n'est faite.
pub fn available(core: &Core) -> bool {
    Access::of_process().ensure(core).is_ok()
}

/// Vrai si l'exécutable en cours vient de l'AppImage que désigne `APPIMAGE`. La variable seule ne
/// suffit pas : un programme lancé depuis une autre AppImage (un terminal, par exemple) en hérite,
/// et c'est elle qu'IDEuh remplacerait.
pub fn runs_from_appimage() -> bool {
    let (Some(_), Some(mount)) = (std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR")) else {
        return false;
    };
    std::env::current_exe().is_ok_and(|exe| is_inside(&exe, Path::new(&mount)))
}

fn is_inside(exe: &Path, mount: &Path) -> bool {
    match (exe.canonicalize(), mount.canonicalize()) {
        (Ok(exe), Ok(mount)) => mount.parent().is_some() && exe.starts_with(mount),
        _ => false,
    }
}

/// Cherche une version plus récente, la garde et l'annonce.
async fn check(access: &Access, core: &Core, state: &UpdateState) -> Result<Option<UpdateInfo>> {
    let release = find(&configured(core, access.key.as_deref())?)
        .await
        .map_err(|e| Error::msg(format!("mises à jour : {e}")))?;
    let info = release.as_ref().map(|r| r.info.clone());
    state.set(release);
    if let Some(info) = &info {
        core.emit(CoreEvent::UpdateAvailable(info.clone()));
    }
    Ok(info)
}

/// Recherche au démarrage (après un délai, pour ne pas le ralentir) puis à intervalles. À appeler
/// une seule fois par application.
pub fn spawn_checks(core: Core, state: UpdateState) {
    spawn_checks_with(Access::of_process(), core, state, FIRST_CHECK);
}

/// Rend faux si aucune recherche n'aura lieu.
fn spawn_checks_with(access: Access, core: Core, state: UpdateState, first: Duration) -> bool {
    if access.ensure(&core).is_err() {
        return false;
    }
    std::thread::spawn(move || {
        std::thread::sleep(first);
        loop {
            if let Err(e) = executor::block_on(check(&access, &core, &state)) {
                eprintln!("[ideuh] {e}");
            }
            std::thread::sleep(PERIOD);
        }
    });
    true
}

/// Mise à jour déjà trouvée (un onglet ouvert après la recherche la demande ici).
pub fn status(state: &UpdateState) -> Option<UpdateInfo> {
    state.0.lock().unwrap().as_ref().map(|r| r.info.clone())
}

/// Recherche demandée par l'utilisateur.
pub async fn check_now(core: &Core, state: &UpdateState) -> Result<Option<UpdateInfo>> {
    check_now_with(&Access::of_process(), core, state).await
}

async fn check_now_with(access: &Access, core: &Core, state: &UpdateState) -> Result<Option<UpdateInfo>> {
    access.ensure(core)?;
    check(access, core, state).await
}

/// Télécharge la mise à jour trouvée, vérifie sa signature et l'installe. Rend de quoi redémarrer,
/// à lancer une fois l'application fermée ; d'ici là, rien n'est arrêté. En cas d'échec, l'ancienne
/// version est intacte et la mise à jour reste proposée.
pub async fn install(core: &Core, state: &UpdateState, progress: &StreamSink<UpdateProgress>) -> Result<Restart> {
    install_with(&Access::of_process(), core, state, progress).await
}

async fn install_with(
    access: &Access,
    core: &Core,
    state: &UpdateState,
    progress: &StreamSink<UpdateProgress>,
) -> Result<Restart> {
    access.ensure(core)?;
    let release = state
        .take()
        .ok_or_else(|| Error::msg("aucune mise à jour à installer"))?;
    let installed = async {
        let file = fetch(&configured(core, access.key.as_deref())?, &release, progress).await?;
        let (appimage, version) = (access.appimage.clone(), release.info.version.clone());
        blocking(move || install::place(appimage.as_deref(), &version, &file)).await
    };
    match installed.await {
        Ok(restart) => Ok(restart),
        Err(e) => {
            state.put_back(release);
            Err(Error::msg(format!("installation de la mise à jour : {e}")))
        }
    }
}

/// Contrat des mises à jour : configuration, requêtes, fichiers, réponse et clé publique.
/// Instantané : `tests/contracts/updater.json`. Aucun secret : la clé d'accès est absente, seul
/// le nom de l'en-tête et son format sont figés. Voir `tests/contracts/README.md`.
#[cfg(test)]
mod tests {
    use super::*;

    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use ring::rand::{SecureRandom, SystemRandom};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::{Value, json};

    /// L'instantané : sa configuration est celle que la version native fournit au cœur, comme le
    /// vérifient les tests de `native/src/app/updates.rs`.
    const INSTANTANE: &str = include_str!("../tests/contracts/updater.json");

    /// La CI de publication : les noms de fichiers qu'elle publie.
    const RELEASE: &str = include_str!("../../../.github/workflows/release.yml");

    /// Noms publiés par la CI (`{version}` est remplacé par la variable de la CI).
    const APPIMAGE: &str = "IDEuh-{version}-x86_64.AppImage";
    const INSTALLEUR: &str = "IDEuh-{version}-x64-setup.exe";
    const SOMMES: &str = "SHA256SUMS";

    /// La configuration figée, au format du plugin.
    fn updater_config() -> Value {
        let figee: Value = serde_json::from_str(INSTANTANE).expect("updater.json");
        json!({
            "endpoints": figee["requete"]["points_d_acces"],
            "pubkey": figee["cle_publique"]["base64"],
            "windows": { "installMode": figee["installation_windows"] },
        })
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
        let source = source(&UpdateConfig::from_plugin("0.4.37", &updater_config()).unwrap(), None).unwrap();
        assert_eq!(source.endpoints.len(), 1);
        assert!(!source.require_signed_version);

        // Le cœur doit accepter la clé publique et la réponse telles que figées.
        let cle = String::from_utf8(B64.decode(snap["cle_publique"]["base64"].as_str().unwrap()).unwrap()).unwrap();
        PublicKey::decode(&cle).expect("clé publique minisign valide");

        let exemple = snap["reponse"]["exemple"].clone();
        let release: RemoteRelease = serde_json::from_value(exemple.clone()).expect("réponse du serveur");
        assert_eq!(release.version, "0.4.38");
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
    pub(super) struct CleDeTest {
        paire: Ed25519KeyPair,
        identifiant: [u8; 8],
    }

    impl CleDeTest {
        pub fn new() -> Self {
            let rng = SystemRandom::new();
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).expect("clé de test");
            let paire = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).expect("clé de test");
            let mut identifiant = [0u8; 8];
            rng.fill(&mut identifiant).expect("identifiant de test");
            Self { paire, identifiant }
        }

        /// Fichier `.pub` minisign, encodé en base64 comme `plugins.updater.pubkey`.
        pub fn pubkey_b64(&self) -> String {
            let mut bin = b"Ed".to_vec();
            bin.extend(self.identifiant);
            bin.extend(self.paire.public_key().as_ref());
            let texte = format!("untrusted comment: minisign public key\n{}\n", B64.encode(bin));
            B64.encode(texte)
        }

        /// Fichier `.sig` minisign, encodé en base64 comme le champ `signature` de la réponse.
        pub fn sig_b64(&self, donnees: &[u8]) -> String {
            self.sig_commentee(donnees, "timestamp:0\tfile:test")
        }

        fn sig_commentee(&self, donnees: &[u8], commentaire: &str) -> String {
            let signature = self.paire.sign(donnees);
            let mut bin = b"Ed".to_vec();
            bin.extend(self.identifiant);
            bin.extend(signature.as_ref());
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

    /// Vérification du cœur, pour une signature sans version.
    fn verifie(pubkey_b64: &str, sig_b64: &str, donnees: &[u8]) -> bool {
        verify(donnees, sig_b64, pubkey_b64, "0.4.38", false).is_ok()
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

    #[test]
    fn version_signee_differente_refusee() {
        let cle = CleDeTest::new();
        let sig = cle.sig_commentee(b"x", "timestamp:0\tversion:0.4.38");
        assert!(verify(b"x", &sig, &cle.pubkey_b64(), "v0.4.38", true).is_ok());
        assert!(verify(b"x", &sig, &cle.pubkey_b64(), "0.4.39", false).is_err());
        assert!(verify(b"x", &cle.sig_b64(b"x"), &cle.pubkey_b64(), "0.4.38", true).is_err());
    }

    /// Serveur HTTP local : répond à une requête par connexion, et rend les requêtes reçues.
    pub(super) fn serveur(
        listener: TcpListener,
        reponses: Vec<(u16, Vec<u8>)>,
    ) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            reponses
                .into_iter()
                .map(|(statut, corps)| {
                    let (mut flux, _) = listener.accept().unwrap();
                    let mut lecture = BufReader::new(flux.try_clone().unwrap());
                    let mut requete = String::new();
                    while lecture.read_line(&mut requete).unwrap() > 2 {}
                    let entete = format!(
                        "HTTP/1.1 {statut} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                        corps.len()
                    );
                    flux.write_all(entete.as_bytes()).unwrap();
                    flux.write_all(&corps).unwrap();
                    requete
                })
                .collect()
        })
    }

    #[test]
    fn recherche_et_telechargement_sans_tauri() {
        let cle = CleDeTest::new();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let annonce = json!({
            "version": "0.4.38",
            "url": format!("{base}/fichier"),
            "signature": cle.sig_b64(b"paquet"),
        })
        .to_string()
        .into_bytes();
        let requetes = serveur(
            listener,
            vec![
                (200, annonce),
                (200, b"paquet".to_vec()),
                (200, b"altere".to_vec()),
                (204, vec![]),
            ],
        );
        let source = Source {
            current: Version::new(0, 4, 37),
            endpoints: vec![format!(
                "{base}/update/{{{{target}}}}/{{{{arch}}}}/{{{{current_version}}}}"
            )],
            pubkey: cle.pubkey_b64(),
            require_signed_version: false,
            key: Some("secret".into()),
        };

        executor::block_on(async {
            let release = find(&source).await.unwrap().expect("version plus récente");
            assert_eq!(
                (release.info.version.as_str(), release.info.current.as_str()),
                ("0.4.38", "0.4.37")
            );
            let (tx, rx) = std::sync::mpsc::channel();
            let progres: StreamSink<UpdateProgress> = Arc::new(tx);
            assert_eq!(fetch(&source, &release, &progres).await.unwrap().0, b"paquet");
            assert_eq!(rx.try_iter().last().map(|p| p.received), Some(6));
            assert!(
                fetch(&source, &release, &progres).await.is_err(),
                "contenu altéré accepté"
            );
            assert!(find(&source).await.unwrap().is_none());
        });

        let requetes = requetes.join().unwrap();
        let attendue = format!("GET /update/{}/{}/0.4.37 ", target(), arch());
        assert!(requetes[0].starts_with(&attendue), "{}", requetes[0]);
        assert!(requetes[1].to_lowercase().contains("authorization: bearer secret"));
    }

    #[test]
    fn la_configuration_vient_de_l_interface() {
        let tmp = std::env::temp_dir().join(format!("ideuh-update-{}", uuid::Uuid::new_v4()));
        let (core, _) = crate::core::testing::core_in(&tmp);
        assert!(
            configured(&core, None).is_err(),
            "sans configuration, pas de mise à jour"
        );
        let config = UpdateConfig::from_plugin("v1.2.3", &updater_config()).unwrap();
        core.set_update_config(config);
        assert_eq!(configured(&core, None).unwrap().current, Version::new(1, 2, 3));
        assert!(UpdateConfig::from_plugin("1.0.0", &json!({})).is_err());
        crate::test_util::remove_dir(tmp);
    }
}
