//! Ouverture d'un fichier du projet par l'application par défaut du système (vidéo, son, PDF…).

use std::path::Path;

use crate::core::Core;
use crate::error::{Error, Result};
use crate::guard;

/// Fichiers que le système exécuterait au lieu de les afficher : jamais ouverts d'ici, un projet
/// peut en contenir de n'importe quelle provenance.
const PROGRAMS: [&str; 41] = [
    "app",
    "appimage",
    "application",
    "appref-ms",
    "appx",
    "bat",
    "chm",
    "cmd",
    "com",
    "command",
    "cpl",
    "deb",
    "desktop",
    "exe",
    "flatpakref",
    "gadget",
    "hta",
    "inf",
    "jar",
    "js",
    "jse",
    "lnk",
    "msi",
    "msix",
    "msp",
    "pif",
    "ps1",
    "py",
    "pyw",
    "reg",
    "rpm",
    "run",
    "scf",
    "scr",
    "sh",
    "url",
    "vbe",
    "vbs",
    "workflow",
    "wsf",
    "wsh",
];

/// Ouvrir ce fichier le lancerait (d'après son extension).
pub fn is_program(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Windows ignore les points et les espaces à la fin d'un nom.
    let name = name.trim_end_matches(['.', ' ']);
    let extension = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    extension.is_some_and(|e| PROGRAMS.contains(&e.as_str()))
}

/// Ouvre un fichier du projet avec l'application par défaut. Bloquant : hors du fil principal.
pub fn open_file(core: &Core, path: &str) -> Result<()> {
    core.host.open_path(&guard::check(core, path)?)
}

/// Ouvre un fichier déjà autorisé avec l'application par défaut du système : `xdg-open` sous Linux,
/// `open` sous macOS, `ShellExecuteW` sous Windows. Sert à `Host::open_path`. Bloquant.
pub fn open_path(path: &Path) -> Result<()> {
    if !path.is_absolute() || !path.is_file() {
        return Err(Error::msg(format!("fichier introuvable : {}", path.display())));
    }
    if is_program(path) {
        return Err(Error::msg(format!(
            "ouverture refusée : {} est un programme",
            path.display()
        )));
    }
    system_open(path)
}

#[cfg(not(windows))]
fn system_open(path: &Path) -> Result<()> {
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    open_with(std::process::Command::new(opener), path)
}

/// Lance `opener` sur `path`. Son échec n'est connu que s'il est rapide : `xdg-open` rend la main
/// aussitôt, ou reste là tant que l'application est ouverte.
#[cfg(not(windows))]
fn open_with(mut opener: std::process::Command, path: &Path) -> Result<()> {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const WAIT: Duration = Duration::from_secs(2);

    opener.arg(path);
    crate::process::child_env(&mut opener);
    let mut child = opener
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| Error::msg(format!("application par défaut : {e}")))?;
    let start = Instant::now();
    while start.elapsed() < WAIT {
        match child.try_wait()? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => return Err(no_application(path)),
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    // Attendu à part : pas de processus zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

fn no_application(path: &Path) -> Error {
    Error::msg(format!("aucune application n'a pu ouvrir {}", path.display()))
}

#[cfg(windows)]
fn system_open(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let native = std::ffi::OsString::from(path.to_string_lossy().replace('/', "\\"));
    let wide: Vec<u16> = native.encode_wide().chain([0]).collect();
    // Un fil à part : COM y est initialisé comme l'extension du shell l'attend, sans toucher à celui
    // de l'appelant.
    let opened = std::thread::spawn(move || {
        // SAFETY : `wide` est une chaîne UTF-16 terminée par zéro qui vit pendant tout l'appel ; les
        // autres pointeurs sont nuls, ce que ShellExecuteW accepte. CoUninitialize répond à une
        // initialisation réussie du même fil.
        unsafe {
            let com = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let result = ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
            if com >= 0 {
                CoUninitialize();
            }
            // Au-delà de 32 : réussi (documentation de ShellExecuteW).
            result as isize > 32
        }
    });
    match opened.join() {
        Ok(true) => Ok(()),
        _ => Err(no_application(path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::testing::{core_in, core_with};
    use crate::platform::Slash;
    use crate::settings::Settings;

    fn folder() -> std::path::PathBuf {
        let folder = std::env::temp_dir().join(format!("ideuh-open-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn programs_are_never_opened() {
        for name in ["a.exe", "a.EXE", "a.bat. ", "photo.png.lnk", "x.desktop", "x.sh"] {
            assert!(is_program(Path::new(name)), "{name}");
        }
        for name in ["a.pdf", "exe", "a.exe.png", "vidéo.mp4", "LICENSE"] {
            assert!(!is_program(Path::new(name)), "{name}");
        }
        let base = folder();
        let script = base.join("piège.desktop");
        std::fs::write(&script, "").unwrap();
        assert!(open_path(&script).is_err());
        assert!(open_path(&base.join("absent.pdf")).is_err());
        assert!(open_path(Path::new("relatif.pdf")).is_err());
        crate::test_util::remove_dir(&base);
    }

    #[test]
    fn a_file_is_opened_by_the_host_if_allowed() {
        let base = folder();
        let file = base.join("doc.pdf");
        std::fs::write(&file, "%PDF-1.7").unwrap();

        // Hors de tout projet ouvert.
        let (core, host) = core_in(&base);
        assert!(open_file(&core, &file.slash()).is_err());
        assert!(host.take_calls().is_empty());

        let mut settings = Settings::default();
        settings.security.bypass_permissions = true;
        let (core, host) = core_with(&base, settings);
        open_file(&core, &file.slash()).unwrap();
        assert_eq!(host.take_calls(), [format!("open-path {}", file.display())]);
        crate::test_util::remove_dir(&base);
    }

    /// Un faux `xdg-open` reçoit le chemin tel quel ; son échec est rapporté.
    #[cfg(unix)]
    #[test]
    fn the_opener_receives_the_path_and_reports_its_failure() {
        let base = folder();
        let file = base.join("ma vidéo d'été $HOME.mp4");
        std::fs::write(&file, "x").unwrap();
        let (script, seen) = (base.join("opener.sh"), base.join("vu"));
        std::fs::write(&script, "printf '%s' \"$2\" > \"$1\"").unwrap();
        // Par `sh` : exécuter un fichier qu'un autre fil vient d'écrire peut échouer (ETXTBSY).
        let mut opener = std::process::Command::new("sh");
        opener.arg(&script).arg(&seen);
        open_with(opener, &file).unwrap();
        assert_eq!(std::fs::read_to_string(&seen).unwrap(), file.to_str().unwrap());

        let mut refused = std::process::Command::new("sh");
        refused.args(["-c", "exit 3"]);
        let error = open_with(refused, &file).unwrap_err().to_string();
        assert!(error.contains("aucune application"), "{error}");
        let missing = std::process::Command::new("ideuh-sans-xdg-open");
        assert!(open_with(missing, &file).is_err());
        crate::test_util::remove_dir(&base);
    }
}
