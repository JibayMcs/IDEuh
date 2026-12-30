//! Installation d'une mise à jour vérifiée, et ce qu'il reste à lancer pour y passer.
//!
//! - Linux : le fichier de l'AppImage est remplacé d'un seul renommage. L'IDEuh en cours garde
//!   l'ancien, monté, jusqu'à sa sortie.
//! - Windows : l'installateur NSIS est écrit dans un dossier temporaire ; il n'est lancé qu'à la
//!   sortie, car il remplace l'exécutable en cours.
//!
//! Rien ici n'accepte des octets non vérifiés : seule la vérification de la signature crée un
//! [`Verified`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::Verified;
use crate::error::{Error, Result};
use crate::fs::{create_beside, follow_links, sync_parent};
use crate::platform::Slash;

/// Arguments de l'installateur NSIS, ceux du plugin de Tauri : passif, mise à jour (et non première
/// installation), relance d'IDEuh. Sans `/ARGS` : les onglets enregistrés sont rouverts seuls.
#[cfg(any(windows, test))]
pub(super) const INSTALLER_ARGS: &str = "/P /UPDATE /R";

/// Ce qui fait passer à la version installée, à lancer une fois IDEuh arrêté ([`Restart::launch`]).
#[derive(Debug)]
pub enum Restart {
    /// AppImage déjà remplacée : la relancer.
    AppImage(PathBuf),
    /// Installateur Windows : il remplace IDEuh, puis le relance.
    Installer(Installer),
}

/// Installateur écrit dans son dossier temporaire, supprimé avec lui s'il n'est jamais lancé.
#[derive(Debug)]
pub struct Installer {
    path: PathBuf,
    /// Empreinte des octets vérifiés : le fichier peut attendre longtemps avant d'être lancé.
    digest: [u8; 32],
}

/// Installe `file` : `appimage` est le fichier d'où IDEuh a été lancé (Linux).
pub(super) fn place(appimage: Option<&Path>, version: &str, file: &Verified) -> Result<Restart> {
    if cfg!(windows) {
        return Installer::prepare(&std::env::temp_dir(), version, file).map(Restart::Installer);
    }
    let appimage = appimage.ok_or_else(|| Error::msg("IDEuh n'a pas été lancé depuis son AppImage"))?;
    replace(appimage, file)?;
    Ok(Restart::AppImage(appimage.to_path_buf()))
}

/// Remplace le fichier que désigne `path`, au bout des liens symboliques, en gardant ses droits et
/// son propriétaire. Contrairement à `fs::write_atomic`, jamais d'écriture en place : si le
/// renommage n'est pas possible, c'est une erreur et l'ancien fichier reste intact.
pub(super) fn replace(path: &Path, file: &Verified) -> Result<()> {
    let target = follow_links(path)?;
    let failed = |e: &dyn std::fmt::Display| {
        Error::msg(format!(
            "remplacement de {} impossible, l'ancienne version est gardée : {e}",
            target.slash()
        ))
    };
    let existing = std::fs::metadata(&target).map_err(|e| failed(&e))?;
    if !existing.is_file() {
        return Err(failed(&"ce n'est pas un fichier"));
    }
    let (temporary, mut new) = create_beside(&target, Some(&existing))
        .map_err(|e| failed(&e))?
        .ok_or_else(|| failed(&"le dossier n'est pas modifiable, ou le fichier appartient à un autre utilisateur"))?;
    let written = new.write_all(&file.0).and_then(|()| new.sync_all()).and_then(|()| {
        drop(new);
        std::fs::rename(&temporary, &target)
    });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(failed(&e));
    }
    sync_parent(&target);
    Ok(())
}

impl Installer {
    /// Écrit l'installateur dans un dossier neuf de `temp`, que l'utilisateur seul peut lire.
    pub(super) fn prepare(temp: &Path, version: &str, file: &Verified) -> Result<Self> {
        let dir = temp.join(format!("ideuh-update-{}", uuid::Uuid::new_v4()));
        // Échoue si le dossier existe : il est forcément à nous.
        create_private(&dir)?;
        let installer = Self {
            path: dir.join(format!("IDEuh-{version}-x64-setup.exe")),
            digest: Sha256::digest(&file.0).into(),
        };
        let mut out = std::fs::File::create_new(&installer.path)?;
        out.write_all(&file.0)?;
        out.sync_all()?;
        Ok(installer)
    }

    #[cfg(test)]
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Le fichier est encore celui dont la signature a été vérifiée.
    pub(super) fn check(&self) -> Result<()> {
        let digest: [u8; 32] = Sha256::digest(std::fs::read(&self.path)?).into();
        if digest == self.digest {
            Ok(())
        } else {
            Err(Error::msg("l'installateur a été modifié depuis sa vérification"))
        }
    }

    fn launch(self) -> Result<()> {
        self.check()?;
        run_installer(&self.path)?;
        // L'installateur tourne : son dossier ne doit pas disparaître.
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Installer {
    fn drop(&mut self) {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

#[cfg(unix)]
fn create_private(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(dir)
}

/// Sous Windows, le dossier temporaire est déjà propre à l'utilisateur.
#[cfg(not(unix))]
fn create_private(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir(dir)
}

/// Par le shell de Windows, comme le plugin de Tauri : il demande l'élévation s'il la faut.
#[cfg(windows)]
fn run_installer(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain([0]).collect() };
    let (verb, file, args) = (
        wide("open".as_ref()),
        wide(path.as_os_str()),
        wide(INSTALLER_ARGS.as_ref()),
    );
    // SAFETY : les trois chaînes UTF-16 sont terminées par zéro et vivent pendant tout l'appel ; les
    // autres pointeurs sont nuls, ce que ShellExecuteW accepte.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // Au-delà de 32 : réussi (documentation de ShellExecuteW).
    if result as isize > 32 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().into())
    }
}

#[cfg(not(windows))]
fn run_installer(_: &Path) -> Result<()> {
    Err(Error::msg("l'installateur ne se lance que sous Windows"))
}

impl Restart {
    /// À appeler en tout dernier, services arrêtés, juste avant la fin du processus. Si
    /// l'installateur ne démarre pas, la version en place est relancée : l'utilisateur n'est pas
    /// laissé sans IDEuh.
    pub fn launch(self) -> Result<()> {
        match self {
            Self::AppImage(path) => start(&path),
            Self::Installer(installer) => installer.launch().inspect_err(|_| {
                if cfg!(windows)
                    && let Ok(current) = std::env::current_exe()
                {
                    let _ = start(&current);
                }
            }),
        }
    }
}

/// Lance IDEuh, détaché de ce processus, sans l'environnement de l'AppImage qui se termine.
fn start(program: &Path) -> Result<()> {
    let mut command = Command::new(program);
    crate::process::child_env(&mut command);
    // Le dossier courant peut être dans le montage de l'AppImage, qui va disparaître.
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    command.stdin(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut tries = 0;
    loop {
        match command.spawn() {
            Ok(_) => return Ok(()),
            // Un processus lancé pendant l'écriture peut garder le fichier ouvert un instant.
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(Error::msg(format!("lancement de {} : {e}", program.slash()))),
        }
    }
}
