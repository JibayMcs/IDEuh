//! Gates d'un worktree, variables remplacées, et référence des échecs déjà présents : une gate
//! `baseline = true` est lancée une fois sur la base du run (dans un worktree temporaire) et ses
//! échecs sont tolérés ensuite. Avec un rapport JUnit, la comparaison se fait test par test :
//! seul un nouvel échec fait échouer la gate.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

use rusqlite::{Connection, OptionalExtension, params};

use super::{WorktreeVars, open_db, sql, worktree_path};
use crate::error::Result;
use crate::gates::{self, Gate, GateCause, GateResult};
use crate::git_cli::{LOCAL_TIMEOUT, git};
use crate::process::Cancel;

/// Résultat d'une gate sur la base.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Baseline {
    pub failed: bool,
    pub failures: Vec<String>,
}

/// Un calcul de référence à la fois par projet (il lance les tests).
static COMPUTING: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

/// Base de référence : celle du run ouvert du dépôt, sinon celle de la tâche.
pub(crate) fn baseline_sha(root: &Path, repo: &str, fallback: &str) -> String {
    crate::integration::run_info(root, repo)
        .ok()
        .flatten()
        .map(|r| r.base_sha)
        .unwrap_or_else(|| fallback.to_string())
}

/// Lance les gates dans `cwd` (variables du worktree remplacées) puis applique la référence de
/// `base_sha` aux gates `baseline`. À appeler avec une place de la file des vérifications.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_gates(
    root: &Path,
    cwd: &Path,
    gates: &[Gate],
    vars: &WorktreeVars,
    cfg: &crate::settings::Tasks,
    cancel: &Cancel,
    base_sha: &str,
    live: Option<&Path>,
    progress: impl FnMut(&str),
) -> Result<Vec<GateResult>> {
    let expanded: Vec<Gate> = gates
        .iter()
        .map(|g| g.expanded(vars).bounded(cfg.rust_builds))
        .collect();
    let env = super::worktree_env(root, cfg, vars);
    let mut results = gates::run_all(cwd, &expanded, &env, cancel, live, progress)?;
    let wanted: Vec<&Gate> = gates
        .iter()
        .filter(|g| g.baseline && g.enabled)
        .filter(|g| results.iter().any(|r| r.name == g.name && !r.passed && !r.env_error))
        .collect();
    if wanted.is_empty() || base_sha.is_empty() {
        return Ok(results);
    }
    let base = match reference(root, cwd, base_sha, &wanted, cfg, cancel) {
        Ok(b) => b,
        Err(e) => {
            for r in results.iter_mut().filter(|r| wanted.iter().any(|g| g.name == r.name)) {
                r.note = Some(format!("référence de la base indisponible : {e}"));
            }
            return Ok(results);
        }
    };
    for r in results.iter_mut() {
        if let Some(b) = base.get(&r.name) {
            apply(r, b);
        }
    }
    Ok(results)
}

/// Échecs d'une gate comparés à ceux de la base.
pub(crate) fn apply(r: &mut GateResult, base: &Baseline) {
    if r.passed || r.env_error || !base.failed {
        return;
    }
    if r.failures.is_empty() || base.failures.is_empty() {
        r.passed = true;
        r.cause = GateCause::Passed;
        r.note = Some("déjà en échec sur la base du run (sans rapport JUnit : comparaison globale)".into());
        return;
    }
    let known: BTreeSet<&String> = base.failures.iter().collect();
    let new: Vec<&String> = r.failures.iter().filter(|f| !known.contains(f)).collect();
    if new.is_empty() {
        r.passed = true;
        r.cause = GateCause::Passed;
        r.note = Some(format!(
            "{} échec(s) déjà présent(s) sur la base du run, aucun nouveau",
            r.failures.len()
        ));
    } else {
        r.note = Some(format!(
            "nouveaux échecs par rapport à la base : {}",
            new.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
}

fn stored(db: &Connection, sha: &str, gate: &Gate) -> Result<Option<Baseline>> {
    db.query_row(
        "SELECT failed, failures FROM gate_baselines WHERE sha = ?1 AND gate = ?2 AND command = ?3",
        params![sha, gate.name, gate.command],
        |r| {
            Ok(Baseline {
                failed: r.get(0)?,
                failures: serde_json::from_str(&r.get::<_, String>(1)?).unwrap_or_default(),
            })
        },
    )
    .optional()
    .map_err(sql)
}

/// Référence des gates `wanted` sur `sha` : enregistrée, sinon calculée dans un worktree
/// temporaire (préparé comme les autres), puis gardée en base.
pub(crate) fn reference(
    root: &Path,
    cwd: &Path,
    sha: &str,
    wanted: &[&Gate],
    cfg: &crate::settings::Tasks,
    cancel: &Cancel,
) -> Result<HashMap<String, Baseline>> {
    let lock = COMPUTING.lock().unwrap().entry(root.to_path_buf()).or_default().clone();
    let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let db = open_db(root)?;
    let mut out = HashMap::new();
    let mut missing = Vec::new();
    for g in wanted {
        match stored(&db, sha, g)? {
            Some(b) => {
                out.insert(g.name.clone(), b);
            }
            None => missing.push((*g).clone()),
        }
    }
    if missing.is_empty() {
        return Ok(out);
    }
    // Dépôt des vérifications (celui de la tâche ou du run : plusieurs dépôts possibles par
    // projet) : retrouvé depuis le dossier où elles tournent, un worktree de ce dépôt.
    let found = git2::Repository::discover(cwd)?;
    let workdir = found
        .workdir()
        .ok_or_else(|| crate::error::Error::msg("dépôt sans copie de travail"))?
        .to_path_buf();
    let sub = cwd.strip_prefix(&workdir).map(Path::to_path_buf).unwrap_or_default();
    // Dossier du dépôt principal (pas le worktree) : sa configuration et ses dépendances.
    let dir = found
        .commondir()
        .parent()
        .map(|main| main.join(&sub))
        .unwrap_or_else(|| root.to_path_buf());
    let short: String = sha.chars().take(10).collect();
    let wt = worktree_path(root, format!(".baseline-{short}"));
    if wt.exists() {
        let _ = git(
            &workdir,
            &["worktree", "remove", "--force", &wt.to_string_lossy()],
            LOCAL_TIMEOUT,
        );
        let _ = std::fs::remove_dir_all(&wt);
    }
    git(
        &workdir,
        &["worktree", "add", "--detach", &wt.to_string_lossy(), sha],
        LOCAL_TIMEOUT,
    )?;
    let result = (|| {
        let cwd = if sub.as_os_str().is_empty() {
            wt.clone()
        } else {
            wt.join(&sub)
        };
        super::prepare_dependencies(&dir, &wt, &sub);
        let vars = WorktreeVars::new(&cwd, "baseline", "baseline", &dir);
        super::ensure_prepared(&dir, &wt, &cwd, &vars, cfg)?;
        let gates: Vec<Gate> = missing
            .iter()
            .map(|g| g.expanded(&vars).bounded(cfg.rust_builds))
            .collect();
        let env = super::worktree_env(root, cfg, &vars);
        gates::run_all(&cwd, &gates, &env, cancel, None, |_| {})
    })();
    let _ = git(
        &workdir,
        &["worktree", "remove", "--force", &wt.to_string_lossy()],
        LOCAL_TIMEOUT,
    );
    let _ = std::fs::remove_dir_all(&wt);
    for (g, r) in missing.iter().zip(result?) {
        let b = Baseline {
            failed: !r.passed && !r.env_error,
            failures: r.failures.clone(),
        };
        db.execute(
            "INSERT OR REPLACE INTO gate_baselines (sha, gate, command, failed, failures, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                sha,
                g.name,
                g.command,
                b.failed,
                serde_json::to_string(&b.failures)?,
                chrono::Utc::now().timestamp()
            ],
        )
        .map_err(sql)?;
        out.insert(g.name.clone(), b);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(failures: &[&str]) -> GateResult {
        GateResult {
            name: "phpunit".into(),
            command: "x".into(),
            passed: false,
            code: Some(1),
            duration_ms: 0,
            output: String::new(),
            env_error: false,
            failures: failures.iter().map(|s| s.to_string()).collect(),
            note: None,
            cause: Default::default(),
            cleanup_confirmed: true,
            process: None,
        }
    }

    #[test]
    fn tolerates_only_known_failures() {
        let base = Baseline {
            failed: true,
            failures: vec!["A::a".into(), "A::b".into()],
        };
        let mut known = result(&["A::a"]);
        apply(&mut known, &base);
        assert!(known.passed, "{:?}", known.note);
        let mut new = result(&["A::a", "B::c"]);
        apply(&mut new, &base);
        assert!(!new.passed);
        assert!(new.note.unwrap().contains("B::c"));
        // Base qui passait : tout échec est nouveau.
        let mut r = result(&["A::a"]);
        apply(
            &mut r,
            &Baseline {
                failed: false,
                failures: vec![],
            },
        );
        assert!(!r.passed);
        // Sans rapport JUnit : comparaison globale.
        let mut r = result(&[]);
        apply(
            &mut r,
            &Baseline {
                failed: true,
                failures: vec![],
            },
        );
        assert!(r.passed);
    }

    #[test]
    fn computes_reference_on_base_commit() {
        let root = std::env::temp_dir().join(format!("ideuh-baseline-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let lc = LOCAL_TIMEOUT;
        for a in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
        ] {
            git(&root, a, lc).unwrap();
        }
        // Rapport JUnit : un test déjà en échec sur la base.
        std::fs::write(
            root.join("t.sh"),
            "cat > report.xml <<'X'\n<testsuite><testcase classname=\"A\" name=\"vieux\"><failure/></testcase></testsuite>\nX\nexit 1\n",
        )
        .unwrap();
        git(&root, &["add", "-A"], lc).unwrap();
        git(&root, &["commit", "-qm", "base"], lc).unwrap();
        let sha = git(&root, &["rev-parse", "HEAD"], lc).unwrap().trim().to_string();
        let gate = Gate {
            baseline: true,
            junit: "report.xml".into(),
            ..Gate::new("tests", "sh t.sh", "")
        };
        let base = reference(&root, &root, &sha, &[&gate], &Default::default(), &Cancel::new()).unwrap();
        assert_eq!(
            base["tests"],
            Baseline {
                failed: true,
                failures: vec!["A::vieux".into()]
            }
        );
        // Gardée en base, worktree temporaire supprimé.
        assert!(stored(&open_db(&root).unwrap(), &sha, &gate).unwrap().is_some());
        assert!(
            !root
                .join(super::super::WORKTREES_DIR)
                .join(format!(".baseline-{}", &sha[..10]))
                .exists()
        );
        // Dans un worktree : le même échec est toléré.
        let vars = WorktreeVars::new(&root, "t", "t", &root);
        let results = run_gates(
            &root,
            &root,
            &[gate],
            &vars,
            &Default::default(),
            &Cancel::new(),
            &sha,
            None,
            |_| {},
        )
        .unwrap();
        assert!(results[0].passed, "{:?}", results[0]);
        crate::test_util::remove_dir(&root);
    }
}
