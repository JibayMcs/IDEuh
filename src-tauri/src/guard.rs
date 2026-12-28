//! Garde-fou sur les chemins reçus du frontend : sans le bypass, seules les commandes
//! visant le projet ouvert (et le dossier des réglages) sont acceptées.

use std::path::{Component, Path, PathBuf};

use crate::core::AsCore;
use crate::error::{Error, Result};
use crate::platform::Canonicalize;
use crate::settings::settings_path;

/// Résout `..`, `.` et les liens symboliques sans exiger que le chemin existe
/// (création de fichier) : on canonicalise le plus long ancêtre existant.
fn resolve(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(Error::msg(format!("chemin relatif refusé : {}", path.display())));
    }
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match existing.file_name() {
            Some(name) => rest.push(name.to_os_string()),
            None => break,
        }
        if !existing.pop() {
            break;
        }
    }
    let mut out = existing.canonical()?;
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    // Les composants restants ne peuvent pas contenir `..` (file_name() ne renvoie jamais `..`),
    // mais on revérifie pour ne pas dépendre de ce détail.
    if out.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Error::msg("chemin invalide"));
    }
    Ok(out)
}

fn is_allowed(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|r| path.starts_with(r))
}

/// Vérifie qu'un chemin est dans une des racines autorisées et le renvoie résolu.
pub fn authorize(path: &Path, roots: &[PathBuf]) -> Result<PathBuf> {
    let resolved = resolve(path)?;
    if is_allowed(&resolved, roots) {
        Ok(resolved)
    } else {
        Err(Error::msg(format!(
            "Accès refusé hors du projet : {} (activer le bypass pour lever la restriction)",
            path.display()
        )))
    }
}

/// Vérifie qu'un chemin est autorisé et le renvoie résolu.
pub fn check(app: &impl AsCore, path: impl AsRef<Path>) -> Result<PathBuf> {
    let path = path.as_ref();
    if app.core().settings.get().security.bypass_permissions {
        return Ok(path.to_path_buf());
    }
    // Projets ouverts dans les onglets.
    let mut roots = crate::tabs::roots(app);
    if let Some(dir) = settings_path().ok().and_then(|p| p.parent().map(Path::to_path_buf))
        && let Ok(dir) = dir.canonical()
    {
        roots.push(dir);
    }
    authorize(path, &roots)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escapes_and_accepts_new_files() {
        let tmp = std::env::temp_dir().join(format!("ideuh-guard-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("projet");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("dehors")).unwrap();
        let root = root.canonical().unwrap();
        let roots = vec![root.clone()];

        let ok = |p: PathBuf| is_allowed(&resolve(&p).unwrap(), &roots);
        assert!(ok(root.join("src")));
        assert!(ok(root.join("src/nouveau/fichier.rs")), "fichier pas encore créé");
        assert!(!ok(root.join("../dehors")), "sortie par ..");
        assert!(!ok(root.join("src/../../dehors/x")));

        // Lien symbolique dans le projet pointant dehors (sous Windows, en créer un demande
        // des droits particuliers).
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(tmp.join("dehors"), root.join("lien")).unwrap();
            assert!(!ok(root.join("lien/secret")));
        }

        assert!(resolve(Path::new("relatif/chemin")).is_err());
        crate::test_util::remove_dir(tmp);
    }

    /// Seuls les projets ouverts dans les onglets sont accessibles.
    #[test]
    fn check_follows_the_open_tabs() {
        let tmp = std::env::temp_dir().join(format!("ideuh-check-{}", uuid::Uuid::new_v4()));
        let root = tmp.join("projet");
        std::fs::create_dir_all(&root).unwrap();
        let (core, _) = crate::core::testing::core_in(&tmp);
        assert!(check(&core, &root).is_err());
        crate::tabs::open_folder(&core, Some(&root)).unwrap();
        assert_eq!(check(&core, &root).unwrap(), root.canonical().unwrap());
        assert!(check(&core, &tmp).is_err());
        crate::test_util::remove_dir(tmp);
    }
}
