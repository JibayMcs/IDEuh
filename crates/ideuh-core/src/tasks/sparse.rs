//! Checkout partiel des worktrees de tâche (`sparse_exclude` de `worktree.toml`) : les gros
//! dossiers versionnés ne sont pas extraits. Leurs entrées restent dans l'index, marquées
//! `skip-worktree` : rien n'est supprimé, ni par un commit ni par une fusion. `git` le sait ;
//! libgit2 non, qui les voit supprimées, d'où [`hidden`] et [`diff_to_work`].

use std::collections::HashSet;
use std::path::Path;

use git2::{Diff, DiffOptions, Index, IndexEntryExtendedFlag, Repository, Tree};

use crate::error::{Error, Result};
use crate::git_cli::{LOCAL_TIMEOUT, git, git_cmd};
use crate::platform::Slash;
use crate::process::Run;

/// Dossier de `sparse_exclude` normalisé ; `None` s'il n'est pas un sous-dossier du projet.
pub(crate) fn normalize(dir: &str) -> Option<String> {
    let dir = dir.trim().replace('\\', "/");
    if dir.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = dir.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    (!parts.is_empty() && !parts.contains(&"..")).then(|| parts.join("/"))
}

/// Dossiers à exclure d'un worktree : ceux de la configuration que les chemins prévus par la
/// tâche (`paths` du nœud, fichiers ou motifs) ne touchent pas.
fn excluded(config: &[String], paths: &[String]) -> Vec<String> {
    config
        .iter()
        .filter_map(|d| normalize(d))
        .filter(|d| !touched(d, paths))
        .collect()
}

fn touched(dir: &str, paths: &[String]) -> bool {
    paths.iter().any(|p| crate::scheduler::overlap(dir, p))
}

/// Motif de `sparse-checkout` (sans cône) d'un dossier du projet, situé en `sub` dans le dépôt.
fn pattern(sub: &Path, dir: &str) -> String {
    let mut out = String::from("/");
    for c in sub.join(dir).slash().chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('/');
    out
}

/// `git worktree add` d'une tâche, sans les dossiers exclus. Renvoie ceux qui le sont.
pub(crate) fn add_worktree(
    workdir: &Path,
    worktree: &Path,
    branch: &str,
    base: &str,
    sub: &Path,
    config: &[String],
    paths: &[String],
) -> Result<Vec<String>> {
    let dirs = excluded(config, paths);
    let wt = worktree.slash();
    let mut add = vec!["worktree", "add", "-b", branch, &wt, base];
    if !dirs.is_empty() {
        add.insert(2, "--no-checkout");
    }
    git(workdir, &add, LOCAL_TIMEOUT)?;
    if dirs.is_empty() {
        return Ok(dirs);
    }
    let patterns: Vec<String> = dirs.iter().map(|d| format!("!{}", pattern(sub, d))).collect();
    let mut set = vec!["sparse-checkout", "set", "--no-cone", "/*"];
    set.extend(patterns.iter().map(String::as_str));
    let checked_out =
        git(worktree, &set, LOCAL_TIMEOUT).and_then(|_| git(worktree, &["checkout", "-q"], LOCAL_TIMEOUT));
    if let Err(e) = checked_out {
        let _ = git(workdir, &["worktree", "remove", "--force", &wt], LOCAL_TIMEOUT);
        let _ = git(workdir, &["branch", "-D", branch], LOCAL_TIMEOUT);
        return Err(Error::msg(format!("checkout partiel (sparse_exclude) : {e}")));
    }
    Ok(dirs)
}

/// Reprend dans un worktree existant les dossiers exclus que `paths` touche désormais, puis
/// renvoie ceux qui restent absents. Ne réexclut jamais un dossier repris.
pub(crate) fn include(worktree: &Path, sub: &Path, config: &[String], paths: &[String]) -> Result<Vec<String>> {
    if config.is_empty() || !is_sparse(worktree) {
        return Ok(Vec::new());
    }
    let hidden = hidden(&Repository::open(worktree)?);
    let mut absent = Vec::new();
    for dir in config.iter().filter_map(|d| normalize(d)) {
        let prefix = format!("{}/", sub.join(&dir).slash());
        if !hidden.iter().any(|f| f.starts_with(&prefix)) {
            continue;
        }
        if touched(&dir, paths) {
            git(
                worktree,
                &["sparse-checkout", "add", &pattern(sub, &dir)],
                LOCAL_TIMEOUT,
            )?;
        } else {
            absent.push(dir);
        }
    }
    Ok(absent)
}

/// Dossiers exclus du checkout partiel d'un worktree et encore absents du disque, chemins depuis
/// la racine du dépôt, lus dans les motifs `!` de `git sparse-checkout list` (sans rien modifier).
/// Vide hors checkout partiel. Sert aux sessions manuelles, qui ne reçoivent pas la note du nœud.
pub(crate) fn excluded_dirs(worktree: &Path) -> Vec<String> {
    if !is_sparse(worktree) {
        return Vec::new();
    }
    let Ok(patterns) = git(worktree, &["sparse-checkout", "list"], LOCAL_TIMEOUT) else {
        return Vec::new();
    };
    patterns
        .lines()
        .filter_map(|l| l.strip_prefix('!'))
        .filter_map(|p| p.strip_prefix('/')?.strip_suffix('/'))
        .map(unescape)
        .filter(|d| !d.is_empty() && !worktree.join(d).exists())
        .collect()
}

/// Inverse de [`pattern`] pour les caractères échappés.
fn unescape(pattern: &str) -> String {
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        out.push(if c == '\\' { chars.next().unwrap_or(c) } else { c });
    }
    out
}

/// Le worktree est-il en checkout partiel ? Demandé à `git` : le réglage est propre au worktree.
pub(crate) fn is_sparse(worktree: &Path) -> bool {
    git(worktree, &["config", "--bool", "core.sparseCheckout"], LOCAL_TIMEOUT).is_ok_and(|v| v.trim() == "true")
}

/// Fichiers `skip-worktree` absents du disque : libgit2 les croit supprimés, à écarter de ses
/// statuts. Ceux qui sont présents (capture réécrite), libgit2 les croit à l'inverse inchangés :
/// leur bit est retiré de l'index en mémoire, jamais écrit, comme le fait `git`. À appeler avant
/// de demander un statut ou un diff à `repo`. Hors checkout partiel, l'index n'est pas parcouru.
pub(crate) fn hidden(repo: &Repository) -> HashSet<String> {
    let mut absent = HashSet::new();
    // Lu par libgit2, configuration propre au worktree comprise : pas de processus `git` ici.
    let sparse = repo.config().and_then(|c| c.get_bool("core.sparseCheckout"));
    if !sparse.unwrap_or(false) {
        return absent;
    }
    let (Some(workdir), Ok(mut index)) = (repo.workdir(), repo.index()) else {
        return absent;
    };
    let skip = IndexEntryExtendedFlag::SKIP_WORKTREE.bits();
    let skipped: Vec<_> = index.iter().filter(|e| e.flags_extended & skip != 0).collect();
    for mut entry in skipped {
        let path = String::from_utf8_lossy(&entry.path).into_owned();
        if workdir.join(&path).symlink_metadata().is_err() {
            absent.insert(path);
        } else {
            entry.flags_extended &= !skip;
            // En cas d'échec, seul l'affichage du fichier réécrit manque : `git` le commite.
            let _ = index.add(&entry);
        }
    }
    absent
}

/// Diff d'un arbre vers le travail en cours, nouveaux fichiers compris. En checkout partiel, la
/// comparaison porte sur une copie de l'index mise à jour par `git add -A --sparse` : l'index du
/// worktree n'est pas touché et les fichiers exclus gardent leur version indexée.
pub(crate) fn diff_to_work<'r>(repo: &'r Repository, base: &Tree, opts: &mut DiffOptions) -> Result<Diff<'r>> {
    let workdir = repo
        .workdir()
        .ok_or_else(|| Error::msg("dépôt sans copie de travail"))?;
    if hidden(repo).is_empty() {
        return Ok(repo.diff_tree_to_workdir_with_index(Some(base), Some(opts))?);
    }
    let copy = std::env::temp_dir().join(format!("ideuh-diff-index-{}", uuid::Uuid::new_v4()));
    let diff = (|| -> Result<Diff<'r>> {
        let real = repo.path().join("index");
        std::fs::copy(&real, &copy)?;
        // Même date que l'original, dont dépend la détection des fichiers modifiés par Git.
        let modified = std::fs::metadata(&real)?.modified()?;
        std::fs::File::options()
            .write(true)
            .open(&copy)?
            .set_modified(modified)?;
        let mut add = git_cmd(workdir);
        add.args(["add", "-A", "--sparse"]).env("GIT_INDEX_FILE", &copy);
        Run::new("git add", LOCAL_TIMEOUT).exec(add)?;
        let index = Index::open(&copy)?;
        Ok(repo.diff_tree_to_index(Some(base), Some(&index), Some(opts))?)
    })();
    let _ = std::fs::remove_file(&copy);
    diff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::worktree::{NewTask, WorkCommit, commit_work, create, merge};
    use std::path::PathBuf;

    fn project() -> PathBuf {
        let root = std::env::temp_dir().join(format!("ideuh-sparse-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("docs/captures")).unwrap();
        std::fs::create_dir_all(root.join(".ideuh")).unwrap();
        let run = |args: &[&str]| git(&root, args, LOCAL_TIMEOUT).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "t@t"]);
        std::fs::write(root.join("docs/captures/a.png"), "a").unwrap();
        std::fs::write(root.join("docs/captures/b.png"), "b").unwrap();
        std::fs::write(root.join("main.txt"), "un\n").unwrap();
        std::fs::write(root.join(".gitignore"), ".ideuh/\n").unwrap();
        std::fs::write(
            root.join(".ideuh/worktree.toml"),
            "[worktree]\nsparse_exclude = [\"docs/captures/\"]\n",
        )
        .unwrap();
        run(&["add", "-A"]);
        run(&["commit", "-qm", "init"]);
        root
    }

    fn task(root: &Path, title: &str, paths: &[&str]) -> PathBuf {
        let new = NewTask {
            title: title.into(),
            prompt: "p".into(),
            base: None,
            model: None,
            autonomy: crate::tasks::Autonomy::Edits,
            executor: None,
            repo: None,
            paths: paths.iter().map(|p| p.to_string()).collect(),
        };
        PathBuf::from(create(root, new).unwrap().task.worktree)
    }

    #[test]
    fn excludes_unless_the_task_paths_touch() {
        let config = vec!["docs/captures".to_string(), "../x".to_string(), ".".to_string()];
        let of = |paths: &[&str]| excluded(&config, &paths.iter().map(|p| p.to_string()).collect::<Vec<_>>());
        for paths in [&[][..], &["src/**", "docs/guide.md", "README.md"]] {
            assert_eq!(of(paths), ["docs/captures"], "{paths:?}");
        }
        for paths in [&["docs/captures/a.png"][..], &["docs/**"], &["docs"]] {
            assert!(of(paths).is_empty(), "{paths:?}");
        }
        assert_eq!(pattern(Path::new("jeu"), "a[1]"), "/jeu/a\\[1]/");
    }

    /// Session manuelle : elle sait quels dossiers manquent, et plus dès qu'ils sont repris.
    #[test]
    fn a_manual_session_is_told_which_dirs_are_absent() {
        let root = project();
        let wt = task(&root, "Manuelle", &["main.txt"]);
        assert_eq!(excluded_dirs(&wt), ["docs/captures"]);
        git(&wt, &["sparse-checkout", "add", "/docs/captures/"], LOCAL_TIMEOUT).unwrap();
        assert!(wt.join("docs/captures/a.png").is_file());
        assert!(excluded_dirs(&wt).is_empty());
        // Un worktree complet, ou le dépôt lui-même, n'a rien d'absent à signaler.
        assert!(excluded_dirs(&root).is_empty());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn excluded_files_survive_a_task_an_integration_and_a_merge() {
        let root = project();
        let wt = task(&root, "Partielle", &["main.txt"]);
        assert!(!wt.join("docs/captures").exists());
        assert!(
            task(&root, "Complète", &["docs/captures/**"])
                .join("docs/captures/a.png")
                .is_file()
        );

        // Rien de modifié : ni statut, ni diff, ni commit.
        let repo = Repository::open(&wt).unwrap();
        let base = repo.head().unwrap().peel_to_commit().unwrap().id().to_string();
        assert_eq!(hidden(&repo).len(), 2);
        assert!(crate::git::status(&wt).unwrap().changes.is_empty());
        assert_eq!(crate::tasks::verify::scan(&wt).unwrap().0, 0);
        assert!(crate::tasks::changed_files(&wt, &base).unwrap().is_empty());
        assert_eq!(commit_work(&wt, "rien").unwrap(), WorkCommit::Clean);

        // Une capture réécrite, seule, compte comme un travail à intégrer.
        std::fs::create_dir_all(wt.join("docs/captures")).unwrap();
        std::fs::write(wt.join("docs/captures/a.png"), "A").unwrap();
        assert_eq!(crate::tasks::verify::scan(&wt).unwrap().0, 1);
        assert_eq!(crate::git::status(&wt).unwrap().changes.len(), 1);
        assert_eq!(crate::tasks::changed_files(&wt, &base).unwrap().len(), 1);

        // Travail de la tâche, dont une capture réécrite et une nouvelle dans le dossier exclu.
        std::fs::write(wt.join("main.txt"), "deux\n").unwrap();
        std::fs::create_dir_all(wt.join("docs/captures")).unwrap();
        std::fs::write(wt.join("docs/captures/a.png"), "A").unwrap();
        std::fs::write(wt.join("docs/captures/c.png"), "c").unwrap();
        let names =
            |files: Vec<crate::git::CommitFile>| -> Vec<String> { files.into_iter().map(|f| f.rel_path).collect() };
        let expected = ["docs/captures/a.png", "docs/captures/c.png", "main.txt"];
        assert_eq!(names(crate::tasks::changed_files(&wt, &base).unwrap()), expected);
        let (diff, _) = crate::reviewer::task_diff(&wt, &base).unwrap();
        assert!(diff.contains("c.png") && !diff.contains("b.png"), "{diff}");
        assert_eq!(crate::git::status(&wt).unwrap().changes.len(), 3);
        assert_eq!(crate::tasks::verify::scan(&wt).unwrap().0, 3);
        assert_eq!(commit_work(&wt, "travail").unwrap(), WorkCommit::Committed);
        assert_eq!(names(crate::tasks::changed_files(&wt, &base).unwrap()), expected);

        // Intégration dans un run (worktree complet), puis fusion dans la branche du projet.
        let id = crate::tasks::list(&root).unwrap()[0].id.clone();
        let (run_branch, run_wt) = crate::integration::open_or_create(&root, "").unwrap();
        git(
            &run_wt,
            &["merge", "--no-ff", "-qm", "intégration", "agent/partielle"],
            LOCAL_TIMEOUT,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(run_wt.join("docs/captures/b.png")).unwrap(),
            "b"
        );
        git(&root, &["merge", "--no-ff", "-qm", "run", &run_branch], LOCAL_TIMEOUT).unwrap();
        merge(&root, &id).unwrap();
        for (file, content) in [("a.png", "A"), ("b.png", "b"), ("c.png", "c")] {
            let path = root.join("docs/captures").join(file);
            assert_eq!(std::fs::read_to_string(path).unwrap(), content, "{file}");
        }
        assert!(
            git(&root, &["status", "--porcelain"], LOCAL_TIMEOUT)
                .unwrap()
                .trim()
                .is_empty()
        );
        crate::test_util::remove_dir(root);
    }

    /// Le réglage est propre au worktree : le dépôt principal n'est pas en checkout partiel, et
    /// son index n'est pas parcouru (une entrée `skip-worktree` posée à la main n'y est pas vue).
    #[test]
    fn hidden_only_reads_the_index_of_a_sparse_worktree() {
        let root = project();
        let wt = task(&root, "Partielle", &["main.txt"]);
        assert_eq!(hidden(&Repository::open(&wt).unwrap()).len(), 2);

        let file = "docs/captures/a.png";
        git(&root, &["update-index", "--skip-worktree", file], LOCAL_TIMEOUT).unwrap();
        std::fs::remove_file(root.join(file)).unwrap();
        assert!(hidden(&Repository::open(&root).unwrap()).is_empty());
        git(&root, &["config", "core.sparseCheckout", "true"], LOCAL_TIMEOUT).unwrap();
        assert_eq!(hidden(&Repository::open(&root).unwrap()).len(), 1);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn an_existing_worktree_takes_back_a_folder() {
        let root = project();
        let wt = task(&root, "Reprise", &[]);
        let config = vec!["docs/captures".to_string()];
        let sub = Path::new("");
        assert_eq!(include(&wt, sub, &config, &[]).unwrap(), ["docs/captures"]);
        assert!(include(&wt, sub, &config, &["docs/**".into()]).unwrap().is_empty());
        assert!(wt.join("docs/captures/b.png").is_file());
        assert!(include(&wt, sub, &config, &[]).unwrap().is_empty());
        crate::test_util::remove_dir(root);
    }
}
