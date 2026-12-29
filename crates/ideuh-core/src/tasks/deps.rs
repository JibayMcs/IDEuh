//! Dépendances d'un worktree (`node_modules`, `vendor`) : reprises du projet principal par liens
//! physiques tant que le fichier de verrouillage est identique, installées sinon. Ce qu'IDEuh a
//! posé est noté dans le dossier Git du worktree : une fusion qui change le verrou se voit, et les
//! dépendances sont alors refaites. Un dossier qu'IDEuh n'a pas posé n'est jamais touché.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::platform::{Canonicalize, Slash, Take, copy_tree};
use crate::process::Run;

/// Ce qu'IDEuh a posé dans un worktree, dans son dossier Git.
const STATE_FILE: &str = "ideuh-deps.json";
const INSTALL_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Entry {
    pub path: PathBuf,
    /// Empreinte des verrous à la pose (vide : aucun).
    #[serde(default)]
    pub lock: String,
    /// Faux pendant la pose : interrompue, elle est à refaire.
    pub done: bool,
}

/// Dossiers posés par IDEuh dans un worktree.
#[derive(Debug, Default)]
pub(super) struct State {
    file: Option<PathBuf>,
    entries: BTreeMap<String, Entry>,
}

impl State {
    pub fn load(git_root: &Path) -> Self {
        let file = git2::Repository::open(git_root).ok().map(|r| r.path().join(STATE_FILE));
        let entries = file
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self { file, entries }
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.entries.get(name)
    }

    pub fn set(&mut self, name: &str, entry: Entry) -> Result<()> {
        self.entries.insert(name.to_string(), entry);
        if let Some(file) = &self.file {
            std::fs::write(file, serde_json::to_vec_pretty(&self.entries)?)?;
        }
        Ok(())
    }
}

/// Dossier de dépendances connu.
struct Kind {
    dir: &'static str,
    /// Verrous possibles, avec l'outil et la commande qui installent exactement leur contenu.
    locks: &'static [(&'static str, &'static str, &'static str)],
    /// Écrits en place par les outils : vraies copies, comme les fichiers posés à la racine du
    /// dossier (`.package-lock.json`, `.modules.yaml`, `autoload.php`…). Voir aussi [`Kind::take`].
    copies: &'static [&'static str],
    /// Caches propres à chaque worktree.
    skipped: &'static [&'static str],
    /// Écrits par l'outil à la fin d'une installation.
    installed: &'static [&'static str],
}

const KINDS: [Kind; 2] = [
    Kind {
        dir: "node_modules",
        locks: &[
            ("package-lock.json", "npm", "npm ci --no-audit --no-fund"),
            ("pnpm-lock.yaml", "pnpm", "pnpm install --frozen-lockfile"),
            ("yarn.lock", "yarn", "yarn install --frozen-lockfile"),
            ("bun.lock", "bun", "bun install --frozen-lockfile"),
        ],
        copies: &[".pnpm/lock.yaml"],
        skipped: &[".vite", ".vite-temp", ".cache"],
        installed: &[
            ".package-lock.json",
            ".modules.yaml",
            ".yarn-integrity",
            ".yarn-state.yml",
        ],
    },
    Kind {
        dir: "vendor",
        locks: &[(
            "composer.lock",
            "composer",
            "composer install --no-interaction --no-progress",
        )],
        // `composer/` : `installed.*`, `autoload_*.php`, `ClassLoader.php`… (`composer dump-autoload`).
        copies: &["composer", "pestphp/pest/.temp"],
        skipped: &[],
        installed: &["composer/installed.json"],
    },
];

fn kind_of(rel: &str) -> Option<&'static Kind> {
    let name = Path::new(rel).file_name()?;
    KINDS.iter().find(|k| name == k.dir)
}

impl Kind {
    fn take(&self, rel: &Path, is_dir: bool) -> Take {
        let top = rel.components().count() == 1;
        if top && self.skipped.iter().any(|s| rel == Path::new(s)) {
            Take::Skip
        } else if !is_dir && (top || self.written_in_place(rel)) {
            Take::Copy
        } else {
            Take::Link
        }
    }

    /// Fichier que l'outil réécrit en place, sous la racine du dossier : `copies`, l'état d'une
    /// installation imbriquée (`installed`) et les lanceurs de tout `.bin` (scripts de pnpm et de
    /// Windows ; ailleurs des liens symboliques, recréés).
    fn written_in_place(&self, rel: &Path) -> bool {
        self.copies.iter().any(|c| rel.starts_with(c))
            || self.installed.iter().any(|f| rel.ends_with(f))
            || (self.dir == "node_modules" && rel.components().any(|c| c.as_os_str() == ".bin"))
    }

    /// Verrous qui régissent `rel` dans `base` : ceux du dossier parent le plus proche qui en a
    /// (un paquet d'un monorepo suit le verrou de la racine).
    fn lock_files(&self, base: &Path, rel: &str) -> Vec<PathBuf> {
        Path::new(rel)
            .ancestors()
            .skip(1)
            .map(|dir| {
                let files = self.locks.iter().map(|(lock, ..)| base.join(dir).join(lock));
                files.filter(|f| f.is_file()).collect::<Vec<_>>()
            })
            .find(|found| !found.is_empty())
            .unwrap_or_default()
    }

    /// Empreinte de ces verrous ; vide sans verrou.
    fn lock_print(&self, base: &Path, rel: &str) -> String {
        let files = self.lock_files(base, rel);
        if files.is_empty() {
            return String::new();
        }
        let mut hash = Sha256::new();
        for f in files {
            hash.update(f.strip_prefix(base).unwrap_or(&f).slash());
            hash.update([0]);
            hash.update(std::fs::read(&f).unwrap_or_default());
            hash.update([0]);
        }
        hex::encode(hash.finalize())
    }

    /// L'outil a installé dans `dir` après le dernier changement des verrous (`npm install` de
    /// l'agent) : le dossier leur correspond déjà.
    fn installed_since(&self, dir: &Path, locks: &[PathBuf]) -> bool {
        let at = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let changed = locks.iter().filter_map(|l| at(l)).max();
        let installed = self.installed.iter().filter_map(|f| at(&dir.join(f))).max();
        matches!((installed, changed), (Some(i), Some(c)) if i >= c)
    }
}

/// Dossiers à reprendre du projet : ceux de `worktree.toml`, puis `node_modules` et `vendor` d'office.
pub(super) fn wanted(root: &Path, explicit: &[String]) -> Vec<(String, bool)> {
    let mut all: Vec<(String, bool)> = explicit
        .iter()
        .map(|p| (p.trim_end_matches('/').to_string(), true))
        .collect();
    for kind in &KINDS {
        // Un `vendor` sans Composer (Go, Ruby…) n'est pas forcément une dépendance installée.
        let ours = kind.dir == "node_modules" || root.join("composer.lock").is_file();
        if ours && root.join(kind.dir).is_dir() && !all.iter().any(|(p, _)| p == kind.dir) {
            all.push((kind.dir.to_string(), false));
        }
    }
    all
}

/// Liens physiques de `from` vers `to`, avec les vraies copies que demande le dossier.
fn link(root: &Path, cwd: &Path, rel: &str) -> Result<String> {
    // Un dossier qui est lui-même un lien (autre disque) : son contenu, jamais le lien.
    let from = root.join(rel).canonical()?;
    let to = cwd.join(rel);
    let kind = kind_of(rel);
    let how = |p: &Path, is_dir: bool| kind.map_or(Take::Link, |k| k.take(p, is_dir));
    let replaced = copy_tree(&from, &to, (root, cwd), &how).map_err(|e| {
        let _ = std::fs::remove_dir_all(&to);
        Error::msg(format!("liens physiques de {rel} : {e}"))
    })?;
    Ok(match replaced {
        0 => format!("{rel} partagé (liens physiques)"),
        n => format!("{rel} partagé ({n} fichier(s) copiés : liens physiques impossibles)"),
    })
}

/// Outil et commande d'installation, avec le dossier où la lancer.
fn installer(kind: &Kind, cwd: &Path, rel: &str) -> Option<(&'static str, String, PathBuf)> {
    let lock = kind.lock_files(cwd, rel).into_iter().next()?;
    let (name, tool, command) = kind.locks.iter().find(|(l, ..)| lock.ends_with(l))?;
    let berry = *name == "yarn.lock" && std::fs::read_to_string(&lock).is_ok_and(|t| t.contains("__metadata:"));
    let command = if berry { "yarn install --immutable" } else { command };
    Some((tool, command.to_string(), lock.parent()?.to_path_buf()))
}

fn install(command: &str, dir: &Path, env: &[(String, String)]) -> Result<()> {
    let mut cmd = crate::platform::sh();
    cmd.args(["-c", command]).current_dir(dir);
    // Sans terminal : pnpm refuserait sinon de remplacer un dossier.
    cmd.env("CI", "1").envs(env.iter().map(|(k, v)| (k, v)));
    Run::new(command, INSTALL_TIMEOUT).exec(cmd).map(|_| ())
}

/// Installation d'un dossier dont le verrou diffère de celui du projet.
pub(super) struct Install<'a> {
    /// Environnement du worktree.
    pub env: &'a [(String, String)],
    /// Commande `setup` à venir : les outils qu'elle cite installent déjà.
    pub setup: &'a str,
}

/// Met `rel` à jour dans le worktree : repris du projet si les verrous concordent, sinon installé
/// (`None` : seulement signalé). Renvoie ce qui a été fait ; rien si le dossier est à jour ou n'est
/// pas d'IDEuh.
pub(super) fn sync(
    root: &Path,
    cwd: &Path,
    (rel, explicit): (&str, bool),
    state: &mut State,
    how: Option<&Install>,
) -> Result<Option<String>> {
    let (from, to) = (root.join(rel), cwd.join(rel));
    let kind = kind_of(rel);
    let lock = kind.map(|k| k.lock_print(cwd, rel)).unwrap_or_default();
    let entry = |done| Entry {
        path: to.clone(),
        lock: lock.clone(),
        done,
    };
    let known = state.get(rel).cloned();
    if let Ok(meta) = std::fs::symlink_metadata(&to) {
        // Suivi par Git, ou posé par l'agent : pas à nous.
        let Some(known) = &known else { return Ok(None) };
        if known.done && known.lock == lock {
            return Ok(None);
        }
        if known.done && kind.is_some_and(|k| k.installed_since(&to, &k.lock_files(cwd, rel))) {
            state.set(rel, entry(true))?;
            return Ok(None);
        }
        // Remplacé entre-temps par un lien ou un fichier : l'agent en a décidé ainsi.
        if !meta.is_dir() {
            return Ok(None);
        }
        // Les liens physiques partent, les fichiers du projet restent.
        std::fs::remove_dir_all(&to)?;
    }
    if !from.exists() && known.is_none() {
        return Ok(None);
    }
    let source = kind.map(|k| k.lock_print(root, rel)).unwrap_or_default();
    if from.exists() && source == lock && (explicit || !lock.is_empty()) {
        state.set(rel, entry(false))?;
        let note = link(root, cwd, rel)?;
        state.set(rel, entry(true))?;
        return Ok(Some(note));
    }
    let Some((tool, command, dir)) = kind.and_then(|k| installer(k, cwd, rel)) else {
        return Ok(Some(format!("{rel} non repris : aucun fichier de verrouillage")));
    };
    let Some(how) = how else {
        return Ok(Some(format!(
            "{rel} à installer : fichier de verrouillage différent de celui du projet"
        )));
    };
    if how.setup.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| w == tool) {
        return Ok(Some(format!("{rel} laissé à setup ({tool})")));
    }
    state.set(rel, entry(false))?;
    install(&command, &dir, how.env)?;
    state.set(rel, entry(true))?;
    Ok(Some(format!("{rel} installé ({command}) : verrou différent")))
}

/// Dossiers installés par `setup` : suivis eux aussi, pour être refaits si leur verrou change.
pub(super) fn adopt(root: &Path, cwd: &Path, rel: &str, state: &mut State) -> Result<()> {
    let Some(kind) = kind_of(rel) else { return Ok(()) };
    let path = cwd.join(rel);
    if state.get(rel).is_none() && root.join(rel).exists() && path.is_dir() {
        let lock = kind.lock_print(cwd, rel);
        state.set(rel, Entry { path, lock, done: true })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    /// Projet avec dépendances installées, et dossier de worktree portant les mêmes verrous.
    fn project() -> (PathBuf, PathBuf, PathBuf) {
        let tmp = std::env::temp_dir().join(format!("ideuh-deps-{}", uuid::Uuid::new_v4()));
        let (root, wt) = (tmp.join("p"), tmp.join("wt"));
        for base in [&root, &wt] {
            write(base.join("package-lock.json"), "v1");
            write(base.join("composer.lock"), "v1");
        }
        for f in [
            "node_modules/.package-lock.json",
            "node_modules/.vite/deps/x.js",
            "node_modules/.vite-temp/x",
            "node_modules/.cache/x",
            "node_modules/pkg/index.js",
            "node_modules/pkg/.cache/garde",
            "vendor/pest-plugins.json",
            "vendor/pestphp/pest/.temp/test-results",
            "vendor/pestphp/pest/src/Pest.php",
        ] {
            write(root.join(f), "racine");
        }
        (tmp, root, wt)
    }

    #[test]
    fn same_lock_shares_with_real_copies_of_files_written_in_place() {
        let (tmp, root, wt) = project();
        let mut state = State::default();
        let all = wanted(&root, &[]);
        assert_eq!(all, [("node_modules".into(), false), ("vendor".into(), false)]);
        for (rel, explicit) in &all {
            let note = sync(&root, &wt, (rel, *explicit), &mut state, None).unwrap().unwrap();
            assert!(note.contains("liens physiques"), "{note}");
        }
        for skipped in [".vite", ".vite-temp", ".cache"] {
            assert!(!wt.join("node_modules").join(skipped).exists(), "{skipped}");
        }
        assert!(wt.join("node_modules/pkg/.cache/garde").exists());
        for (file, shared) in [
            ("node_modules/.package-lock.json", false),
            ("vendor/pest-plugins.json", false),
            ("vendor/pestphp/pest/.temp/test-results", false),
            ("node_modules/pkg/index.js", true),
            ("vendor/pestphp/pest/src/Pest.php", true),
        ] {
            write(wt.join(file), "worktree");
            assert_eq!(read(root.join(file)) == "worktree", shared, "{file}");
        }
        // À jour : rien n'est refait.
        assert_eq!(sync(&root, &wt, ("vendor", false), &mut state, None).unwrap(), None);
        crate::test_util::remove_dir(tmp);
    }

    /// Fichiers réécrits en place par Composer, npm, pnpm et yarn : jamais le même inode que ceux
    /// du projet, et une écriture dans le worktree n'atteint pas le projet.
    #[test]
    fn files_rewritten_by_the_tools_never_share_an_inode_with_the_project() {
        let (tmp, root, wt) = project();
        let copied = [
            "vendor/autoload.php",
            "vendor/composer/installed.json",
            "vendor/composer/installed.php",
            "vendor/composer/autoload_classmap.php",
            "vendor/composer/autoload_static.php",
            "vendor/composer/ClassLoader.php",
            "vendor/composer/InstalledVersions.php",
            "vendor/composer/semver/src/Semver.php",
            "node_modules/.package-lock.json",
            "node_modules/.modules.yaml",
            "node_modules/.pnpm-workspace-state-v1.json",
            "node_modules/.yarn-integrity",
            "node_modules/.yarn-state.yml",
            "node_modules/.pnpm/lock.yaml",
            "node_modules/.bin/vite",
            "node_modules/.pnpm/a@1/node_modules/a/node_modules/.bin/b",
            "node_modules/pkg/node_modules/.package-lock.json",
        ];
        for f in copied {
            write(root.join(f), "racine");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("../pkg/index.js", root.join("node_modules/.bin/pkg")).unwrap();
        let mut state = State::default();
        for rel in ["node_modules", "vendor"] {
            sync(&root, &wt, (rel, false), &mut state, None).unwrap().unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let inode = |p: PathBuf| std::fs::symlink_metadata(p).unwrap().ino();
            for f in copied.into_iter().chain(["node_modules/.bin/pkg"]) {
                assert_ne!(inode(root.join(f)), inode(wt.join(f)), "{f}");
            }
            // Le lien recréé mène au paquet du worktree ; le code des paquets reste partagé.
            assert!(
                wt.join("node_modules/.bin/pkg")
                    .canonical()
                    .unwrap()
                    .starts_with(wt.canonical().unwrap())
            );
            let shared = "node_modules/pkg/index.js";
            assert_eq!(inode(root.join(shared)), inode(wt.join(shared)));
        }
        for f in copied {
            assert_eq!(read(wt.join(f)), "racine", "{f}");
            write(wt.join(f), "worktree");
            assert_eq!(read(root.join(f)), "racine", "{f}");
        }
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn different_lock_is_never_linked_even_when_asked() {
        let (tmp, root, wt) = project();
        write(wt.join("composer.lock"), "v2");
        let mut state = State::default();
        let note = sync(&root, &wt, ("vendor", true), &mut state, None).unwrap().unwrap();
        assert!(note.contains("à installer") && !wt.join("vendor").exists());
        // `setup` installe déjà avec le même outil : pas de double installation.
        let how = Install {
            env: &[],
            setup: "composer install --quiet",
        };
        let note = sync(&root, &wt, ("vendor", true), &mut state, Some(&how))
            .unwrap()
            .unwrap();
        assert!(note.contains("setup"), "{note}");
        // Sans verrou connu, un `hardlink` explicite reste repris tel quel.
        write(root.join("public/build/app.js"), "x");
        sync(&root, &wt, ("public/build", true), &mut state, None).unwrap();
        assert!(wt.join("public/build/app.js").exists());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn a_lock_changed_by_a_merge_is_seen_and_foreign_folders_are_kept() {
        let (tmp, root, wt) = project();
        let mut state = State::default();
        sync(&root, &wt, ("node_modules", false), &mut state, None).unwrap();
        let old = std::time::SystemTime::now() - Duration::from_secs(3600);
        let installed = std::fs::File::options()
            .write(true)
            .open(wt.join("node_modules/.package-lock.json"))
            .unwrap();
        installed.set_modified(old).unwrap();
        // Fusion : le verrou du worktree change, ses dépendances périmées partent.
        write(wt.join("package-lock.json"), "v2");
        let note = sync(&root, &wt, ("node_modules", false), &mut state, None).unwrap();
        assert!(note.unwrap().contains("à installer"));
        assert!(!wt.join("node_modules").exists());
        assert_eq!(read(root.join("node_modules/pkg/index.js")), "racine");
        // Le projet rejoint le même verrou : repris à nouveau.
        write(root.join("package-lock.json"), "v2");
        sync(&root, &wt, ("node_modules", false), &mut state, None).unwrap();
        assert!(wt.join("node_modules/pkg/index.js").exists());
        // L'agent installe lui-même : verrou changé, mais dossier déjà conforme.
        write(wt.join("package-lock.json"), "v3");
        write(wt.join("node_modules/.package-lock.json"), "v3");
        assert_eq!(
            sync(&root, &wt, ("node_modules", false), &mut state, None).unwrap(),
            None
        );
        assert!(wt.join("node_modules").exists());
        // Dossier qu'IDEuh n'a pas posé (suivi par Git…) : jamais touché.
        write(wt.join("vendor/suivi.php"), "x");
        write(wt.join("composer.lock"), "v9");
        assert_eq!(sync(&root, &wt, ("vendor", false), &mut state, None).unwrap(), None);
        assert!(wt.join("vendor/suivi.php").exists());
        // Pose interrompue : reprise du début.
        write(wt.join("package-lock.json"), "v2");
        let half = Entry {
            path: wt.join("node_modules"),
            lock: String::new(),
            done: false,
        };
        state.set("node_modules", half).unwrap();
        std::fs::remove_dir_all(wt.join("node_modules/pkg")).unwrap();
        sync(&root, &wt, ("node_modules", false), &mut state, None).unwrap();
        assert!(wt.join("node_modules/pkg/index.js").exists());
        crate::test_util::remove_dir(tmp);
    }

    #[test]
    fn a_monorepo_package_follows_the_nearest_lock() {
        let (tmp, root, wt) = project();
        write(root.join("apps/web/node_modules/a.js"), "x");
        let mut state = State::default();
        write(wt.join("package-lock.json"), "v2");
        let rel = ("apps/web/node_modules", true);
        let note = sync(&root, &wt, rel, &mut state, None).unwrap().unwrap();
        assert!(note.contains("à installer"), "{note}");
        write(wt.join("package-lock.json"), "v1");
        sync(&root, &wt, rel, &mut state, None).unwrap();
        assert!(wt.join("apps/web/node_modules/a.js").exists());
        crate::test_util::remove_dir(tmp);
    }
}
