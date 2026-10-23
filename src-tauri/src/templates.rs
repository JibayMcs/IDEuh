//! Modèles de workflows pour l'orchestrateur : graphes réutilisables (« fonctionnalité +
//! tests + relecture », « correction de bug »…). Intégrés à IDEuh, propres au projet
//! (`.ideuh/templates/`, versionnables) ou globaux (`~/.config/ideuh/templates/`).
//! `{objectif}` dans un titre ou une consigne est remplacé par l'objectif saisi.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::orchestrator::{Lock, LockMode, NodeKind, Planned, PlannedTask, Risk, load_graph};
use crate::platform::Slash;
use crate::tasks::{STATE_DIR, open_db, slugify};

pub const PLACEHOLDER: &str = "{objectif}";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Builtin,
    Project,
    Global,
}

/// Nœud d'un modèle : la tâche, son modèle de Claude éventuel et sa position.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TemplateNode {
    #[serde(flatten)]
    pub task: PlannedTask,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Template {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub nodes: Vec<TemplateNode>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TemplateInfo {
    pub id: String,
    pub scope: Scope,
    pub name: String,
    pub description: String,
    pub nodes: usize,
    /// Types des nœuds, dans l'ordre (aperçu).
    pub kinds: Vec<NodeKind>,
}

// ---------------------------------------------------------------------------
// Modèles intégrés
// ---------------------------------------------------------------------------

fn node(id: &str, kind: NodeKind, title: &str, goal: &str, deps: &[&str]) -> TemplateNode {
    TemplateNode {
        task: PlannedTask {
            id: id.into(),
            title: title.into(),
            goal: goal.into(),
            kind,
            repo: String::new(),
            climb: None,
            effort: None,
            tier: None,
            command: None,
            depends: deps.iter().map(|d| d.to_string()).collect(),
            paths: vec![],
            locks: vec![],
            acceptance: vec![],
            checks: vec![],
            read_only_paths: vec![],
            risk: Risk::Low,
        },
        model: None,
        x: None,
        y: None,
    }
}

fn builtins() -> Vec<(&'static str, Template)> {
    use NodeKind::*;
    let mut feature_impl = node(
        "impl",
        Agent,
        "Implémenter",
        "Implémente : {objectif}\n\nAppuie-toi sur le rapport d'exploration. Reste dans le style du projet.",
        &["explore"],
    );
    feature_impl.task.acceptance = vec!["Le comportement demandé fonctionne".into()];
    let mut fix = node(
        "fix",
        Agent,
        "Corriger",
        "Corrige le bug : {objectif}\n\nLe test qui le reproduit doit passer, sans casser les autres.",
        &["repro"],
    );
    fix.task.risk = Risk::Medium;
    let mut upgrade = node(
        "upgrade",
        Agent,
        "Mettre à jour et adapter",
        "Fais la montée de version : {objectif}\n\nMets à jour la dépendance et le fichier de verrou, puis adapte le code aux changements d'API relevés par l'exploration.",
        &["explore"],
    );
    upgrade.task.risk = Risk::High;
    upgrade.task.locks = vec![
        Lock {
            pattern: "package.json".into(),
            mode: LockMode::Exclusive,
        },
        Lock {
            pattern: "Cargo.toml".into(),
            mode: LockMode::Exclusive,
        },
    ];
    vec![
        (
            "fonctionnalite",
            Template {
                name: "Fonctionnalité complète".into(),
                description: "Exploration, implémentation, tests, vérification, relecture et validation.".into(),
                nodes: vec![
                    node(
                        "explore",
                        Explore,
                        "Explorer le code concerné",
                        "Pour : {objectif}\n\nQuels fichiers, fonctions et tests sont concernés ? Quelles conventions suivre ?",
                        &[],
                    ),
                    feature_impl,
                    node(
                        "tests",
                        Agent,
                        "Écrire les tests",
                        "Écris les tests de : {objectif}\n\nCas nominaux, cas limites et erreurs, dans le style des tests existants.",
                        &["impl"],
                    ),
                    node("check", Check, "Vérifications complètes", "", &["tests"]),
                    node(
                        "review",
                        Review,
                        "Relecture globale",
                        "Vérifie que {objectif} est complet, cohérent et testé.",
                        &["check"],
                    ),
                    node("approve", Approval, "Valider avant fusion", "", &["review"]),
                ],
            },
        ),
        (
            "bug",
            Template {
                name: "Correction de bug".into(),
                description: "Trouver la cause, la reproduire par un test, corriger, vérifier, relire.".into(),
                nodes: vec![
                    node(
                        "cause",
                        Explore,
                        "Trouver la cause",
                        "Bug : {objectif}\n\nOù se situe la cause probable ? Quel chemin d'exécution y mène ?",
                        &[],
                    ),
                    node(
                        "repro",
                        Agent,
                        "Reproduire par un test",
                        "Écris un test qui reproduit le bug : {objectif}\n\nCe test doit échouer tant que le bug n'est pas corrigé : ne corrige rien ici.",
                        &["cause"],
                    ),
                    fix,
                    node("check", Check, "Vérifications complètes", "", &["fix"]),
                    node(
                        "review",
                        Review,
                        "Relecture",
                        "La correction de « {objectif} » traite-t-elle la cause, sans régression ?",
                        &["check"],
                    ),
                ],
            },
        ),
        (
            "dependance",
            Template {
                name: "Montée de version".into(),
                description: "Impact de la montée, mise à jour et adaptation du code, vérifications, validation."
                    .into(),
                nodes: vec![
                    node(
                        "explore",
                        Explore,
                        "Mesurer l'impact",
                        "Montée de version : {objectif}\n\nQuels usages de la dépendance dans le projet ? Quels changements cassants entre les versions ?",
                        &[],
                    ),
                    upgrade,
                    node("check", Check, "Vérifications complètes", "", &["upgrade"]),
                    node("approve", Approval, "Valider la montée de version", "", &["check"]),
                ],
            },
        ),
        (
            "documentation",
            Template {
                name: "Documentation".into(),
                description: "Explorer, rédiger ou mettre à jour la documentation, relire.".into(),
                nodes: vec![
                    node(
                        "explore",
                        Explore,
                        "Comprendre le sujet",
                        "À documenter : {objectif}\n\nQue fait le code aujourd'hui ? Que dit déjà la documentation ?",
                        &[],
                    ),
                    node(
                        "write",
                        Agent,
                        "Rédiger la documentation",
                        "Documente : {objectif}\n\nMets à jour le README ou la documentation existante plutôt que d'en créer une autre.",
                        &["explore"],
                    ),
                    node(
                        "review",
                        Review,
                        "Relire la documentation",
                        "La documentation de « {objectif} » est-elle exacte par rapport au code, claire et complète ?",
                        &["write"],
                    ),
                ],
            },
        ),
    ]
}

// ---------------------------------------------------------------------------
// Fichiers
// ---------------------------------------------------------------------------

fn project_dir(root: &Path) -> PathBuf {
    root.join(STATE_DIR).join("templates")
}

fn global_dir() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .ok_or_else(|| Error::msg("dossier de configuration introuvable"))?
        .join("ideuh")
        .join("templates"))
}

fn dir_of(root: &Path, scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::Project => Ok(project_dir(root)),
        Scope::Global => global_dir(),
        Scope::Builtin => Err(Error::msg("les modèles intégrés ne se modifient pas")),
    }
}

fn read_dir(dir: &Path, scope: Scope) -> Vec<(String, Scope, Template)> {
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let id = e.path().file_stem()?.slash();
            let t: Template = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            Some((id, scope, t))
        })
        .collect();
    out.sort_by_key(|a| a.2.name.to_lowercase());
    out
}

fn all(root: &Path) -> Vec<(String, Scope, Template)> {
    let mut out: Vec<_> = builtins()
        .into_iter()
        .map(|(id, t)| (id.to_string(), Scope::Builtin, t))
        .collect();
    out.extend(read_dir(&project_dir(root), Scope::Project));
    if let Ok(dir) = global_dir() {
        out.extend(read_dir(&dir, Scope::Global));
    }
    out
}

pub fn list(root: &Path) -> Vec<TemplateInfo> {
    all(root)
        .into_iter()
        .map(|(id, scope, t)| TemplateInfo {
            id,
            scope,
            description: t.description,
            nodes: t.nodes.len(),
            kinds: t.nodes.iter().map(|n| n.task.kind).collect(),
            name: t.name,
        })
        .collect()
}

fn find(root: &Path, id: &str, scope: Scope) -> Result<Template> {
    all(root)
        .into_iter()
        .find(|(i, s, _)| i == id && *s == scope)
        .map(|(_, _, t)| t)
        .ok_or_else(|| Error::msg("modèle introuvable"))
}

/// Enregistre un graphe comme modèle (positions et modèles de Claude compris).
pub fn save_from_graph(root: &Path, graph: i64, name: &str, description: &str, scope: Scope) -> Result<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(Error::msg("nom de modèle vide"));
    }
    let g = load_graph(&open_db(root)?, graph)?;
    if g.nodes.is_empty() {
        return Err(Error::msg("le graphe est vide"));
    }
    let template = Template {
        name: name.to_string(),
        description: description.trim().to_string(),
        nodes: g
            .nodes
            .iter()
            .map(|n| TemplateNode {
                task: n.task.clone(),
                model: n.model.clone(),
                x: n.x,
                y: n.y,
            })
            .collect(),
    };
    let dir = dir_of(root, scope)?;
    std::fs::create_dir_all(&dir)?;
    let base = slugify(name);
    let mut id = base.clone();
    let mut k = 2;
    while dir.join(format!("{id}.json")).exists() {
        id = format!("{base}-{k}");
        k += 1;
    }
    std::fs::write(
        dir.join(format!("{id}.json")),
        serde_json::to_string_pretty(&template)? + "\n",
    )?;
    Ok(id)
}

pub fn delete(root: &Path, id: &str, scope: Scope) -> Result<()> {
    let path = dir_of(root, scope)?.join(format!("{id}.json"));
    if !path.starts_with(dir_of(root, scope)?) || id.contains('/') {
        return Err(Error::msg("identifiant de modèle invalide"));
    }
    std::fs::remove_file(path)?;
    Ok(())
}

/// Nœuds du modèle avec l'objectif à la place de `{objectif}` (gardé tel quel tant que
/// l'objectif est vide : il sera remplacé quand l'utilisateur le saisira).
pub fn instantiate(template: &Template, objective: &str) -> Vec<TemplateNode> {
    let objective = objective.trim();
    let fill = |s: &str| {
        if objective.is_empty() {
            s.to_string()
        } else {
            fill_placeholder(s, objective)
        }
    };
    template
        .nodes
        .iter()
        .map(|n| {
            let mut n = n.clone();
            n.task.title = fill(&n.task.title);
            n.task.goal = fill(&n.task.goal);
            n.task.acceptance = n.task.acceptance.iter().map(|a| fill(a)).collect();
            n
        })
        .collect()
}

pub fn fill_placeholder(text: &str, objective: &str) -> String {
    text.replace(PLACEHOLDER, objective)
}

pub fn graph_from(root: &Path, id: &str, scope: Scope, objective: &str) -> Result<Planned> {
    let template = find(root, id, scope)?;
    let nodes = instantiate(&template, objective);
    let first_line = objective.lines().next().unwrap_or("").trim();
    let title = if first_line.is_empty() {
        template.name.clone()
    } else {
        format!(
            "{} : {}",
            template.name,
            first_line.chars().take(60).collect::<String>()
        )
    };
    let tasks: Vec<PlannedTask> = nodes.iter().map(|n| n.task.clone()).collect();
    let planned = crate::orchestrator::create_graph(root, &title, objective, &tasks)?;
    // Modèles de Claude et positions du modèle.
    let edits: Vec<crate::orchestrator::NodeEdit> = nodes
        .into_iter()
        .map(|n| crate::orchestrator::NodeEdit {
            // Dépôt choisi à la création (projet à un seul dépôt, dans un sous-dossier).
            task: PlannedTask {
                repo: planned
                    .graph
                    .nodes
                    .iter()
                    .find(|g| g.id == n.task.id)
                    .map(|g| g.repo.clone())
                    .unwrap_or_default(),
                ..n.task
            },
            model: n.model,
            executor: None,
            x: n.x,
            y: n.y,
        })
        .collect();
    if edits.iter().any(|e| e.model.is_some() || e.x.is_some()) {
        return crate::orchestrator::save_graph(root, planned.graph.id, &edits);
    }
    Ok(planned)
}

// ---------------------------------------------------------------------------
// Commandes
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn template_list(root: String, app: AppHandle) -> Result<Vec<TemplateInfo>> {
    let root = guard::check(&app, &root)?;
    blocking(move || Ok(list(&root))).await
}

#[tauri::command]
pub async fn template_save(
    root: String,
    graph: i64,
    name: String,
    description: String,
    scope: Scope,
    app: AppHandle,
) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || save_from_graph(&root, graph, &name, &description, scope)).await
}

#[tauri::command]
pub async fn template_delete(root: String, id: String, scope: Scope, app: AppHandle) -> Result<()> {
    let root = guard::check(&app, &root)?;
    blocking(move || delete(&root, &id, scope)).await
}

#[tauri::command]
pub async fn graph_from_template(
    root: String,
    id: String,
    scope: Scope,
    objective: String,
    app: AppHandle,
) -> Result<Planned> {
    let root = guard::check(&app, &root)?;
    blocking(move || graph_from(&root, &id, scope, &objective)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_are_valid_plans() {
        for (id, t) in builtins() {
            let plan = crate::orchestrator::Plan {
                title: t.name.clone(),
                summary: String::new(),
                tasks: instantiate(&t, "un objectif").into_iter().map(|n| n.task).collect(),
            };
            let errors = crate::orchestrator::validate(&plan, std::path::Path::new("/projet"), &[String::new()]);
            assert!(errors.is_empty(), "{id} : {errors:?}");
            assert!(
                t.nodes.iter().any(|n| n.task.goal.contains(PLACEHOLDER)),
                "{id} sans {{objectif}}"
            );
        }
    }

    #[test]
    fn saves_and_instantiates_templates() {
        let root = std::env::temp_dir().join(format!("ideuh-tpl-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();

        // Graphe depuis un modèle intégré : objectif injecté, liens conservés.
        let g = graph_from(&root, "bug", Scope::Builtin, "le total est faux\ndétails").unwrap();
        assert!(g.errors.is_empty(), "{:?}", g.errors);
        assert_eq!(g.graph.title, "Correction de bug : le total est faux");
        let fix = g.graph.nodes.iter().find(|n| n.id == "fix").unwrap();
        assert!(fix.goal.starts_with("Corrige le bug : le total est faux\ndétails"));
        assert_eq!(fix.depends, ["repro"]);

        // Ce graphe enregistré comme modèle du projet, puis réutilisé.
        let id = save_from_graph(&root, g.graph.id, "Mon flux", "à moi", Scope::Project).unwrap();
        assert_eq!(id, "mon-flux");
        assert!(project_dir(&root).join("mon-flux.json").exists());
        let mine = list(&root).into_iter().find(|t| t.scope == Scope::Project).unwrap();
        assert_eq!((mine.name.as_str(), mine.nodes), ("Mon flux", 5));
        assert_eq!(
            save_from_graph(&root, g.graph.id, "Mon flux", "", Scope::Project).unwrap(),
            "mon-flux-2"
        );
        let again = graph_from(&root, "mon-flux", Scope::Project, "autre").unwrap();
        assert_eq!(again.graph.nodes.len(), 5);
        // Sans objectif, le repère reste pour être rempli plus tard.
        let blank = graph_from(&root, "documentation", Scope::Builtin, "").unwrap();
        assert!(blank.graph.nodes.iter().any(|n| n.goal.contains(PLACEHOLDER)));
        delete(&root, "mon-flux", Scope::Project).unwrap();
        assert!(delete(&root, "bug", Scope::Builtin).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
