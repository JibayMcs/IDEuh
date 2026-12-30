//! Installation de bout en bout : serveur HTTP local, clé jetable et faux AppImage. Le vrai serveur
//! n'est jamais contacté.
#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use std::io::{ErrorKind, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::json;

use super::install::{INSTALLER_ARGS, Installer};
use super::tests::{CleDeTest, serveur};
use super::*;
use crate::core::testing::{Recorder, core_in};

const ANCIEN: &[u8] = b"ancien AppImage";
const NOUVEAU: &[u8] = b"nouvel AppImage, un peu plus long";

/// Un IDEuh 0.4.37 dans un dossier temporaire, dont le serveur de mises à jour est `listener`.
struct Banc {
    dir: PathBuf,
    core: Core,
    recorder: Arc<Recorder>,
    state: UpdateState,
    cle: CleDeTest,
    base: String,
    /// À donner à [`serveur`].
    listener: Option<TcpListener>,
}

impl Banc {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ideuh-install-{}", uuid::Uuid::new_v4()));
        let (core, recorder) = core_in(&dir.join("config"));
        std::fs::create_dir_all(dir.join("apps")).unwrap();
        std::fs::write(dir.join("apps/IDEuh.AppImage"), ANCIEN).unwrap();
        let cle = CleDeTest::new();
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        core.set_update_config(UpdateConfig {
            current_version: "0.4.37".into(),
            endpoints: vec![format!(
                "{base}/update/{{{{target}}}}/{{{{arch}}}}/{{{{current_version}}}}"
            )],
            pubkey: cle.pubkey_b64(),
            require_signed_version: false,
        });
        Self {
            dir,
            core,
            recorder,
            state: UpdateState::default(),
            cle,
            base,
            listener: Some(listener),
        }
    }

    fn appimage(&self) -> PathBuf {
        self.dir.join("apps/IDEuh.AppImage")
    }

    fn acces(&self, appimage: &Path) -> Access {
        Access {
            key: Some("cle-de-test".into()),
            appimage: Some(appimage.to_path_buf()),
        }
    }

    fn annonce(&self, signature: &str) -> (u16, Vec<u8>) {
        let annonce = json!({
            "version": "0.4.38",
            "url": format!("{}/fichier", self.base),
            "signature": signature,
        });
        (200, annonce.to_string().into_bytes())
    }

    /// Cherche puis installe, comme l'utilisateur.
    fn installe(&self, appimage: &Path) -> Result<Restart> {
        let acces = self.acces(appimage);
        let (tx, _rx) = mpsc::channel();
        let progres: StreamSink<UpdateProgress> = Arc::new(tx);
        executor::block_on(async {
            let info = check_now_with(&acces, &self.core, &self.state).await?;
            assert_eq!(info.expect("version plus récente").version, "0.4.38");
            install_with(&acces, &self.core, &self.state, &progres).await
        })
    }

    /// L'ancien fichier est intact, rien ne traîne à côté, et la mise à jour reste proposée.
    fn rien_n_a_change(&self) {
        assert_eq!(std::fs::read(self.appimage()).unwrap(), ANCIEN);
        assert_eq!(std::fs::read_dir(self.dir.join("apps")).unwrap().count(), 1);
        assert_eq!(status(&self.state).expect("toujours proposée").version, "0.4.38");
    }
}

impl Drop for Banc {
    fn drop(&mut self) {
        crate::test_util::remove_dir(&self.dir);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn de_la_recherche_au_remplacement_par_un_lien() {
    use std::os::unix::fs::PermissionsExt;
    let mut banc = Banc::new();
    let fichier = banc.appimage();
    std::fs::set_permissions(&fichier, PermissionsExt::from_mode(0o750)).unwrap();
    // Lien relatif, comme `~/.local/bin/ideuh`.
    let lien = banc.dir.join("ideuh");
    std::os::unix::fs::symlink("apps/IDEuh.AppImage", &lien).unwrap();
    let reponses = vec![banc.annonce(&banc.cle.sig_b64(NOUVEAU)), (200, NOUVEAU.to_vec())];
    let requetes = serveur(banc.listener.take().unwrap(), reponses);

    let restart = banc.installe(&lien).unwrap();
    assert!(matches!(restart, Restart::AppImage(path) if path == lien));
    assert_eq!(std::fs::read(&fichier).unwrap(), NOUVEAU);
    assert_eq!(
        std::fs::metadata(&fichier).unwrap().permissions().mode() & 0o7777,
        0o750
    );
    assert_eq!(std::fs::read_link(&lien).unwrap(), Path::new("apps/IDEuh.AppImage"));
    assert_eq!(std::fs::read_dir(banc.dir.join("apps")).unwrap().count(), 1);
    assert!(status(&banc.state).is_none());
    let annonces = banc.recorder.take_events();
    assert!(annonces.iter().any(|e| matches!(e, CoreEvent::UpdateAvailable(_))));
    let requetes = requetes.join().unwrap();
    assert!(requetes.iter().all(|r| r.contains("Bearer cle-de-test")));
}

#[cfg(target_os = "linux")]
#[test]
fn une_signature_fausse_n_installe_rien() {
    let mut banc = Banc::new();
    // Signé par une autre clé, puis bonne signature d'un autre contenu.
    let autre_cle = CleDeTest::new().sig_b64(NOUVEAU);
    let autre_contenu = banc.cle.sig_b64(b"autre");
    let reponses = vec![
        banc.annonce(&autre_cle),
        (200, NOUVEAU.to_vec()),
        banc.annonce(&autre_contenu),
        (200, NOUVEAU.to_vec()),
    ];
    let requetes = serveur(banc.listener.take().unwrap(), reponses);
    for _ in 0..2 {
        assert!(banc.installe(&banc.appimage()).is_err());
        banc.rien_n_a_change();
    }
    requetes.join().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn un_telechargement_coupe_n_installe_rien() {
    let mut banc = Banc::new();
    let annonce = banc.annonce(&banc.cle.sig_b64(NOUVEAU));
    let listener = banc.listener.take().unwrap();
    let coupe = listener.try_clone().unwrap();
    let serveur = std::thread::spawn(move || {
        serveur(listener, vec![annonce]).join().unwrap();
        let (mut flux, _) = coupe.accept().unwrap();
        let _ = flux.read(&mut [0; 4096]).unwrap();
        let entete = format!("HTTP/1.1 200 X\r\ncontent-length: {}\r\n\r\n", NOUVEAU.len());
        flux.write_all(entete.as_bytes()).unwrap();
        flux.write_all(&NOUVEAU[..10]).unwrap();
    });
    let erreur = banc.installe(&banc.appimage()).unwrap_err().to_string();
    assert!(erreur.contains("téléchargement"), "{erreur}");
    banc.rien_n_a_change();
    serveur.join().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn un_dossier_non_modifiable_est_une_erreur_claire() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY : sans argument ni effet.
    if unsafe { libc::geteuid() } == 0 {
        return; // root écrit partout
    }
    let mut banc = Banc::new();
    let reponses = vec![banc.annonce(&banc.cle.sig_b64(NOUVEAU)), (200, NOUVEAU.to_vec())];
    let requetes = serveur(banc.listener.take().unwrap(), reponses);
    let apps = banc.dir.join("apps");
    std::fs::set_permissions(&apps, PermissionsExt::from_mode(0o500)).unwrap();
    let installe = banc.installe(&banc.appimage());
    std::fs::set_permissions(&apps, PermissionsExt::from_mode(0o700)).unwrap();
    let erreur = installe.unwrap_err().to_string();
    assert!(erreur.contains("n'est pas modifiable"), "{erreur}");
    banc.rien_n_a_change();
    requetes.join().unwrap();
}

#[test]
fn sans_cle_ou_hors_appimage_aucune_requete() {
    let banc = Banc::new();
    let mut refuses = vec![Access {
        key: None,
        appimage: Some(banc.appimage()),
    }];
    if cfg!(not(windows)) {
        refuses.push(Access {
            key: Some("cle-de-test".into()),
            appimage: None,
        });
    }
    let (tx, _rx) = mpsc::channel();
    let progres: StreamSink<UpdateProgress> = Arc::new(tx);
    for acces in refuses {
        executor::block_on(async {
            assert!(check_now_with(&acces, &banc.core, &banc.state).await.is_err());
            let installe = install_with(&acces, &banc.core, &banc.state, &progres).await;
            assert!(installe.is_err());
        });
        let (core, state) = (banc.core.clone(), banc.state.clone());
        assert!(!spawn_checks_with(acces, core, state, Duration::ZERO));
    }
    assert!(status(&banc.state).is_none());
    // Personne ne s'est connecté.
    let listener = banc.listener.as_ref().unwrap();
    listener.set_nonblocking(true).unwrap();
    assert_eq!(listener.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
}

#[test]
fn la_recherche_de_fond_annonce_la_version() {
    let mut banc = Banc::new();
    let annonce = banc.annonce("signature vérifiée au téléchargement seulement");
    let requetes = serveur(banc.listener.take().unwrap(), vec![annonce]);
    let acces = banc.acces(&banc.appimage());
    let (core, state) = (banc.core.clone(), banc.state.clone());
    assert!(spawn_checks_with(acces, core, state, Duration::ZERO));
    requetes.join().unwrap();
    for _ in 0..500 {
        if status(&banc.state).is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("mise à jour non annoncée");
}

#[test]
fn l_appimage_d_un_autre_programme_n_est_pas_la_notre() {
    let banc = Banc::new();
    let exe = banc.dir.join("apps/IDEuh.AppImage");
    assert!(is_inside(&exe, &banc.dir));
    assert!(!is_inside(&exe, &banc.dir.join("config")));
    assert!(!is_inside(&exe, Path::new("/")));
}

#[test]
fn l_installateur_est_prive_verifie_et_nettoye() {
    let banc = Banc::new();
    let prepare = || Installer::prepare(&banc.dir, "0.4.38", &Verified(NOUVEAU.to_vec())).unwrap();
    let installateur = prepare();
    let path = installateur.path().to_path_buf();
    assert!(path.ends_with("IDEuh-0.4.38-x64-setup.exe"));
    assert_eq!(std::fs::read(&path).unwrap(), NOUVEAU);
    installateur.check().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let droits = std::fs::metadata(path.parent().unwrap()).unwrap().permissions();
        assert_eq!(droits.mode() & 0o777, 0o700);
    }
    std::fs::write(&path, b"autre chose").unwrap();
    assert!(installateur.check().is_err(), "installateur modifié accepté");
    drop(installateur);
    assert!(!path.parent().unwrap().exists(), "dossier temporaire laissé");
    assert_eq!(INSTALLER_ARGS, "/P /UPDATE /R");
    // `/P` est le mode « passive » que fige le contrat des mises à jour.
    let contrat: serde_json::Value = serde_json::from_str(include_str!("../../tests/contracts/updater.json")).unwrap();
    assert_eq!(contrat["installation_windows"], "passive");
    assert!(INSTALLER_ARGS.split(' ').any(|a| a == "/P"));
}

/// La relance lance bien le fichier installé, depuis un dossier qui ne disparaîtra pas.
#[cfg(target_os = "linux")]
#[test]
fn la_relance_lance_le_nouveau_fichier() {
    use std::os::unix::fs::PermissionsExt;
    let banc = Banc::new();
    let fichier = banc.appimage();
    std::fs::set_permissions(&fichier, PermissionsExt::from_mode(0o755)).unwrap();
    let temoin = banc.dir.join("lance");
    let script = format!("#!/bin/sh\necho \"$# $APPIMAGE\" > '{}'\n", temoin.display());
    install::replace(&fichier, &Verified(script.into_bytes())).unwrap();
    Restart::AppImage(fichier).launch().unwrap();
    for _ in 0..500 {
        if std::fs::read_to_string(&temoin).is_ok_and(|t| t.trim() == "0") {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("nouvelle version non lancée");
}
