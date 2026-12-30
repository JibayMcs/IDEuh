//! Écriture du projet de démonstration : un dépôt Git jetable, sa base `.ideuh/ideuh.db`, et des
//! réglages à part. Aucun agent, aucune commande réseau : seulement `git` en local et des fichiers.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};
use ideuh_core::core::{APP_ID, AppPaths};
use ideuh_core::local_store::{EditorTabs, save_editor_tabs};
use ideuh_core::orchestrator::GraphConfig;
use ideuh_core::orchestrator::store::list_graphs;
use ideuh_core::platform::{Canonicalize, Slash};
use ideuh_core::settings::{Settings, SettingsState};
use ideuh_core::tasks::{STATE_DIR, ensure_state_dir, worktree_path};
use rusqlite::Connection;
use serde_json::json;

use crate::graphs::{self, FAILED_NODE, Graph, MERGED_NODE};

/// Un programme sans dépendance, que l'on peut compiler hors ligne.
const FILES: [(&str, &str); 6] = [
    (
        "Cargo.toml",
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    ),
    (
        "README.md",
        "# Projet de démonstration\n\nDonnées fictives, préparées par `ideuh-native-demo`.\n\n\
         - [x] route de recherche\n- [ ] filtres par date\n\n\
         | Fichier | Rôle |\n| --- | --- |\n| `src/search.rs` | recherche |\n",
    ),
    (
        "src/main.rs",
        "mod search;\n\nfn main() {\n    for title in search::find(\"démo\") {\n        \
         println!(\"{title}\");\n    }\n}\n",
    ),
    ("src/search.rs", SEARCH),
    (
        "docs/compte-rendu-de-la-reunion-sur-la-recherche-instantanee.md",
        "# Compte rendu\n\nUn nom de fichier long, pour les onglets et l'explorateur.\n",
    ),
    (
        ".ideuh/gates.toml",
        "[[gate]]\nname = \"tests\"\ncommand = \"cargo test --offline\"\n",
    ),
];

const SEARCH: &str = "const TITLES: [&str; 2] = [\"Projet démo\", \"Autre projet\"];\n\n\
                      /// Titres qui contiennent `query`.\n\
                      pub fn find(query: &str) -> Vec<&'static str> {\n    \
                      TITLES.into_iter().filter(|t| t.contains(query)).collect()\n}\n";

/// Ce qui a été préparé.
pub struct Demo {
    pub root: PathBuf,
    /// Dossiers à donner à l'application, sous le nom de la variable qui les désigne.
    pub env: Vec<(&'static str, PathBuf)>,
}

/// `git` sans la configuration, les hooks ni la signature de l'utilisateur.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let mut command = Command::new("git");
    command
        .args(["-c", "user.name=Démonstration"])
        .args(["-c", "user.email=demo@example.invalid"])
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", nothing)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    // Lancé depuis un hook, `git` viserait sinon le dépôt de ce hook.
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
        command.env_remove(name);
    }
    let out = command.output().context("git introuvable")?;
    let error = String::from_utf8_lossy(&out.stderr);
    ensure!(out.status.success(), "git {} : {error}", args.join(" "));
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn write(root: &Path, file: &str, text: &str) -> Result<()> {
    let path = root.join(file);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, text).with_context(|| path.display().to_string())
}

/// Prépare tout dans `base`, qui doit être absent ou vide : rien n'est jamais écrasé.
pub fn prepare(base: &Path, states: bool) -> Result<Demo> {
    if base.exists() && std::fs::read_dir(base)?.next().is_some() {
        bail!("{} n'est pas vide : donnez un dossier neuf", base.display());
    }
    std::fs::create_dir_all(base)?;
    let base = base.canonical()?;
    let root = base.join("projet-demo");
    std::fs::create_dir(&root)?;
    git(&root, &["init", "-q", "-b", "main"])?;
    ensure_state_dir(&root)?;
    for (file, text) in FILES {
        write(&root, file, text)?;
    }
    git(&root, &["add", "."])?;
    git(&root, &["commit", "-q", "-m", "Projet de démonstration"])?;
    let sha = git(&root, &["rev-parse", "HEAD"])?;

    let db = database(&root)?;
    let mut graphs = graphs::all();
    if states {
        graphs.push(graphs::states());
    }
    for graph in &graphs {
        let id = insert_graph(&db, graph)?;
        if graph.nodes.iter().any(|n| n.task.id == FAILED_NODE) {
            integrated_task(&db, &root, id, &sha)?;
            failed_task(&db, &root, id, &sha)?;
        }
    }

    // Après les worktrees : modifié et jamais commité, dans la copie de travail seulement.
    let readme = FILES[1].1;
    write(
        &root,
        "README.md",
        &format!("{readme}\nLigne pas encore commitée.\n"),
    )?;
    let env = settings(&base)?;
    open_files(&base, &root)?;
    Ok(Demo { root, env })
}

/// Base du projet, au schéma du cœur : il l'applique lui-même en ouvrant un fichier vide.
fn database(root: &Path) -> Result<Connection> {
    let path = root.join(STATE_DIR).join("ideuh.db");
    std::fs::File::create_new(&path)?;
    list_graphs(root)?;
    Ok(Connection::open(&path)?)
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn insert_graph(db: &Connection, graph: &Graph) -> Result<i64> {
    // Les réglages des captures, jamais ceux de l'utilisateur.
    let config = GraphConfig {
        escalate: true,
        ..GraphConfig::default()
    };
    db.execute(
        "INSERT INTO graphs (title, objective, summary, status, config, created_at)
         VALUES (?1, ?2, '', ?3, ?4, ?5)",
        (
            &graph.title,
            &graph.objective,
            graph.status.as_str(),
            serde_json::to_string(&config)?,
            now(),
        ),
    )?;
    let id = db.last_insert_rowid();
    for (position, node) in graph.nodes.iter().enumerate() {
        db.execute(
            "INSERT INTO graph_nodes
                 (graph_id, node_id, position, spec, state, attempts, message, output)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            (
                id,
                &node.task.id,
                i64::try_from(position)?,
                serde_json::to_string(&node.task)?,
                node.state.as_str(),
                node.attempts,
                &node.message,
                &node.output,
            ),
        )?;
    }
    Ok(id)
}

/// Tâche d'un nœud, avec son worktree et un commit sur sa branche ; renvoie ce commit.
fn task(
    db: &Connection,
    root: &Path,
    (graph, node): (i64, &str),
    base: &str,
    change: (&str, &str),
) -> Result<String> {
    let id = format!("demo-{node}");
    let worktree = worktree_path(root, &id);
    let branch = format!("agent/{id}");
    git(
        root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            &worktree.slash(),
            base,
        ],
    )?;
    write(&worktree, change.0, change.1)?;
    git(&worktree, &["add", "."])?;
    git(
        &worktree,
        &["commit", "-q", "-m", &format!("Travail de {node}")],
    )?;
    db.execute(
        "INSERT INTO tasks (id, slug, title, prompt, base_branch, base_sha, autonomy, session_id,
                            created_at)
         SELECT ?1, ?1, json_extract(spec, '$.title'), json_extract(spec, '$.goal'), 'main', ?2,
                'auto', ?1, ?3
         FROM graph_nodes WHERE graph_id = ?4 AND node_id = ?5",
        (&id, base, now(), graph, node),
    )?;
    db.execute(
        "UPDATE graph_nodes SET task_id = ?1 WHERE graph_id = ?2 AND node_id = ?3",
        (&id, graph, node),
    )?;
    git(&worktree, &["rev-parse", "HEAD"])
}

/// Un travail intégré dans un run ouvert : la validation a des changements à montrer.
fn integrated_task(db: &Connection, root: &Path, graph: i64, base: &str) -> Result<()> {
    let text = SEARCH.replace("contains(query)", "to_lowercase().contains(query)");
    let sha = task(
        db,
        root,
        (graph, MERGED_NODE),
        base,
        ("src/search.rs", &text),
    )?;
    let run = "ideuh/run-1";
    let worktree = worktree_path(root, "_run-1").slash();
    git(root, &["worktree", "add", "-q", "-b", run, &worktree, &sha])?;
    db.execute(
        "INSERT INTO runs (repo, number, branch, target, base_sha, status, created_at)
         VALUES ('', 1, ?1, 'main', ?2, 'open', ?3)",
        (run, base, now()),
    )?;
    db.execute(
        "INSERT INTO run_items (run_id, task_id, position, status, sha, updated_at)
         VALUES (?1, ?2, 1, 'integrated', ?3, ?4)",
        (
            db.last_insert_rowid(),
            format!("demo-{MERGED_NODE}"),
            &sha,
            now(),
        ),
    )?;
    Ok(())
}

/// Une tâche dont la dernière vérification a échoué, réparations épuisées.
fn failed_task(db: &Connection, root: &Path, graph: i64, base: &str) -> Result<()> {
    let text = format!(
        "{SEARCH}\n#[test]\nfn filters_by_date() {{\n    assert!(find(\"2026\").len() == 1);\n}}\n"
    );
    let sha = task(
        db,
        root,
        (graph, FAILED_NODE),
        base,
        ("src/search.rs", &text),
    )?;
    let results = json!([{
        "name": "tests",
        "command": "cargo test --offline",
        "passed": false,
        "code": 101,
        "durationMs": 1840,
        "output": "running 1 test\ntest search::filters_by_date ... FAILED\n\n\
                   assertion failed: find(\"2026\").len() == 1\n\n\
                   test result: FAILED. 0 passed; 1 failed\n",
        "cause": "failed",
        "cleanupConfirmed": true,
    }]);
    let id = format!("demo-{FAILED_NODE}");
    db.execute(
        "INSERT INTO verifications (task_id, at, fingerprint, passed, results)
         VALUES (?1, ?2, ?3, 0, ?4)",
        (&id, now(), fingerprint(&sha), results.to_string()),
    )?;
    db.execute(
        "UPDATE tasks SET attempts = 3, needs_human = 1 WHERE id = ?1",
        [&id],
    )?;
    Ok(())
}

/// Empreinte que le cœur (`tasks::verify::scan`) donne à un worktree propre sur ce commit : le
/// résultat est alors montré comme à jour. Un test la compare à la sienne.
fn fingerprint(sha: &str) -> String {
    let mut hasher = DefaultHasher::new();
    Some(sha.to_string()).hash(&mut hasher);
    Vec::<(String, u64, u128)>::new().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Dossiers de configuration, de cache et de données de l'instance de démonstration.
fn settings(base: &Path) -> Result<Vec<(&'static str, PathBuf)>> {
    let env: Vec<_> = [
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
    ]
    .map(|(name, dir)| (name, base.join(dir)))
    .to_vec();
    for (_, dir) in &env {
        std::fs::create_dir(dir)?;
    }
    write(
        base,
        "config/ideuh/settings.toml",
        "[appearance]\ntheme = \"dark\"\nui_font_size = 13\nlanguage = \"fr\"\n",
    )?;
    Ok(env)
}

/// Fichiers déjà ouverts dans l'éditeur au premier lancement.
fn open_files(base: &Path, root: &Path) -> Result<()> {
    let mut paths = AppPaths::under(base);
    paths.data = Some(base.join("data").join(APP_ID));
    std::fs::create_dir_all(paths.data_dir()?)?;
    let (core, _requests) = ideuh_native::app::core(paths, SettingsState::new(Settings::default()));
    let files: Vec<String> = ["src/main.rs", "src/search.rs", FILES[4].0]
        .iter()
        .map(|file| root.join(file).slash())
        .collect();
    let active = files.first().cloned();
    save_editor_tabs(&core, &root.slash(), &EditorTabs { files, active })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ideuh_core::orchestrator::{GraphStatus, NodeState, Plan, validate};
    use ideuh_core::tasks;

    #[test]
    fn the_four_graphs_are_ready_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let demo = prepare(&dir.path().join("demo"), true).unwrap();
        // Lu par le cœur, reprise des graphes interrompus comprise.
        let graphs = list_graphs(&demo.root).unwrap();
        let mut found: Vec<_> = graphs
            .iter()
            .map(|g| (g.id, g.title.as_str(), g.nodes, g.status))
            .collect();
        found.sort_by_key(|graph| graph.0);
        assert_eq!(
            found,
            [
                (1, "Démo : graphe vide", 0, GraphStatus::Draft),
                (2, "Démo : ajout d'une API", 5, GraphStatus::Draft),
                (3, "Démo : recherche instantanée", 18, GraphStatus::Paused),
                (4, "Démo : 200 nœuds", 200, GraphStatus::Paused),
                (5, "Démo : tous les états", 14, GraphStatus::Done),
            ]
        );

        // La vérification en échec est à jour, le travail intégré a son worktree.
        let tasks = tasks::list(&demo.root).unwrap();
        let task = |node: &str| {
            let id = format!("demo-{node}");
            tasks.iter().find(|task| task.id == id).unwrap()
        };
        let failed = task(FAILED_NODE);
        let verification = failed.verification.as_ref().unwrap();
        assert!(!verification.passed && verification.current);
        assert_eq!(verification.failed, ["tests"]);
        assert!(failed.exists && failed.needs_human);
        assert_eq!(failed.graph.as_ref().unwrap().state, NodeState::Blocked);
        assert!(task(MERGED_NODE).exists);

        let changed = git(&demo.root, &["status", "--porcelain"]).unwrap();
        assert_eq!(changed, "M README.md");
    }

    #[test]
    fn an_existing_folder_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("important.txt"), "à garder").unwrap();
        assert!(prepare(dir.path(), false).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// Des plans que le cœur accepterait de lancer, et des états possibles : un nœud terminé n'a
    /// que des dépendances terminées.
    #[test]
    fn plans_are_valid_and_states_consistent() {
        let root = std::env::temp_dir();
        for graph in graphs::all().into_iter().filter(|g| !g.nodes.is_empty()) {
            let plan = Plan {
                title: graph.title.clone(),
                summary: String::new(),
                tasks: graph.nodes.iter().map(|n| n.task.clone()).collect(),
            };
            let errors = validate(&plan, &root, &[String::new()]);
            assert!(errors.is_empty(), "{} : {errors:?}", graph.title);
            for node in graph.nodes.iter().filter(|n| n.state != NodeState::Pending) {
                for before in &node.task.depends {
                    let before = graph.nodes.iter().find(|n| n.task.id == *before);
                    assert!(before.unwrap().state.is_done(), "{}", node.task.id);
                }
            }
            assert!(!graph.nodes.iter().any(|n| n.state.is_active()));
        }
    }
}
