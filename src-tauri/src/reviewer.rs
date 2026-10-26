//! Relecture d'une tâche par un second Claude, en lecture seule (Read, Grep, Glob) : il reçoit
//! la consigne, le diff depuis la base, le résultat des gates et les règles du projet
//! (CLAUDE.md, AGENTS.md), et rend une revue structurée (`--json-schema`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use git2::{DiffFormat, DiffOptions, Oid, Repository};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::claude_cli::{Oneshot, Tools};
use crate::error::{Error, Result, blocking};
use crate::guard;
use crate::process::Cancel;
use crate::settings::{ReviewMode, SettingsState};
use crate::tasks::{TaskInfo, find, fingerprint, info, last_verification, open_db, repo_paths, sql};

const REVIEW_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// Diff montré au relecteur ; au-delà, il lit les fichiers lui-même.
const DIFF_BYTES: usize = 150_000;
const RULES_BYTES: usize = 20_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Blocker,
    Major,
    Minor,
    /// À vérifier hors du dépôt (à l'écran, autre plateforme, outil externe) : ne bloque rien.
    External,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub severity: Severity,
    pub file: String,
    #[serde(default)]
    pub line: Option<u32>,
    pub title: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Review {
    /// `approve` ou `changes`.
    pub verdict: String,
    pub summary: String,
    #[serde(default)]
    pub findings: Vec<Finding>,
}

impl Review {
    pub(crate) fn count(&self, s: Severity) -> usize {
        self.findings.iter().filter(|f| f.severity == s).count()
    }
    /// Approuvée : aucun point bloquant ni majeur, quel que soit le verdict annoncé.
    pub fn approved(&self) -> bool {
        self.count(Severity::Blocker) == 0 && self.count(Severity::Major) == 0
    }
}

/// Schéma imposé à la sortie du relecteur.
const SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "verdict": { "type": "string", "enum": ["approve", "changes"] },
    "summary": { "type": "string" },
    "findings": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "severity": { "type": "string", "enum": ["blocker", "major", "minor", "external"] },
          "file": { "type": "string" },
          "line": { "type": "integer" },
          "title": { "type": "string" },
          "detail": { "type": "string" }
        },
        "required": ["severity", "file", "title", "detail"]
      }
    }
  },
  "required": ["verdict", "summary", "findings"]
}"#;

/// Dernière revue d'une tâche, pour sa carte.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSummary {
    pub at: i64,
    pub approved: bool,
    pub blockers: usize,
    pub majors: usize,
    pub minors: usize,
    pub externals: usize,
    /// Le worktree n'a pas bougé depuis la revue.
    pub current: bool,
}

struct Stored {
    at: i64,
    fingerprint: String,
    model: String,
    review: Review,
}

fn last(db: &Connection, task_id: &str) -> Result<Option<Stored>> {
    db.query_row(
        "SELECT at, fingerprint, model, review FROM reviews WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
        [task_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, String>(3)?)),
    )
    .optional()
    .map_err(sql)?
    .map(|(at, fingerprint, model, json)| {
        Ok(Stored {
            at,
            fingerprint,
            model,
            review: serde_json::from_str(&json)?,
        })
    })
    .transpose()
}

pub fn summary(db: &Connection, task_id: &str, print: Option<&str>) -> Option<ReviewSummary> {
    let s = last(db, task_id).ok().flatten()?;
    Some(ReviewSummary {
        at: s.at,
        approved: s.review.approved(),
        blockers: s.review.count(Severity::Blocker),
        majors: s.review.count(Severity::Major),
        minors: s.review.count(Severity::Minor),
        externals: s.review.count(Severity::External),
        current: print.is_some_and(|p| p == s.fingerprint),
    })
}

/// Diff de la tâche depuis sa base (commits et travail en cours, nouveaux fichiers compris).
pub fn task_diff(worktree: &Path, base_sha: &str) -> Result<(String, bool)> {
    let repo = Repository::open(worktree)?;
    let base = repo.find_commit(Oid::from_str(base_sha)?)?.tree()?;
    let mut opts = DiffOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .show_untracked_content(true);
    let diff = repo.diff_tree_to_workdir_with_index(Some(&base), Some(&mut opts))?;
    let mut text = String::new();
    let mut truncated = false;
    diff.print(DiffFormat::Patch, |_, _, line| {
        if text.len() > DIFF_BYTES {
            truncated = true;
            return false;
        }
        if matches!(line.origin(), '+' | '-' | ' ') {
            text.push(line.origin());
        }
        text.push_str(&String::from_utf8_lossy(line.content()));
        true
    })
    .or_else(|e| if truncated { Ok(()) } else { Err(e) })?;
    Ok((text, truncated))
}

fn rules(cwd: &Path) -> String {
    ["CLAUDE.md", "AGENTS.md"]
        .iter()
        .filter_map(|f| {
            let text = std::fs::read_to_string(cwd.join(f)).ok()?;
            let text: String = text.chars().take(RULES_BYTES).collect();
            Some(format!("### {f}\n{text}"))
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn prompt(task: &TaskInfo, diff: &str, truncated: bool, gates: &str, rules: &str) -> String {
    let consigne = if task.prompt.is_empty() {
        "(pas de consigne écrite)"
    } else {
        &task.prompt
    };
    prompt_for(&task.branch, &task.title, consigne, diff, truncated, gates, rules)
}

/// Consigne du relecteur, pour une tâche ou pour tout le travail intégré d'un run.
pub fn prompt_for(
    branch: &str,
    title: &str,
    consigne: &str,
    diff: &str,
    truncated: bool,
    gates: &str,
    rules: &str,
) -> String {
    let mut p = format!(
        "Tu es le relecteur d'une tâche réalisée par un autre agent dans ce dépôt (dossier courant, \
branche {branch}). Tu travailles en lecture seule : lis le code autour des changements quand c'est \
utile (Read, Grep, Glob).

Cherche ce qui compte : bugs, régressions, API ou comportements cassés, cas limites oubliés, \
failles de sécurité, tests manquants pour du code nouveau ou modifié, écarts avec la consigne ou \
avec les règles du projet. Ignore le style et les préférences personnelles. Chaque point cite un \
fichier (chemin relatif) et, si possible, une ligne. Sévérité : blocker (ne doit pas être intégré), \
major (à corriger avant intégration), minor (amélioration facultative), external (à vérifier hors du \
dépôt). Verdict « approve » s'il n'y a ni blocker ni major, sinon « changes ». Résumé en deux ou trois \
phrases, en français.

Ce qui ne se tranche qu'à l'écran, sur une autre plateforme ou dans le comportement d'un outil \
externe ne se déduit pas du dépôt : ne le classe jamais en blocker ni en major, même en cas de \
doute. Relève-le en sévérité external (il ne bloque rien, l'utilisateur le vérifie lui-même).

Tu ne juges que ce qui est dans le dépôt. Ce que la consigne demande hors du dépôt (notes, \
documents ou outils externes, déploiement, comptes, réglages d'un service) ne peut pas apparaître \
dans le diff : ne le relève pas comme manquant.

## Tâche : {title}
{consigne}
"
    );
    if !gates.is_empty() {
        p += &format!("\n## Vérifications automatiques (gates)\n{gates}\n");
    }
    if !rules.is_empty() {
        p += &format!("\n## Règles du projet\n{rules}\n");
    }
    p += &format!("\n## Diff depuis la base\n```diff\n{diff}\n```\n");
    if truncated {
        p += "(diff tronqué : lis les fichiers concernés pour la suite)\n";
    }
    p
}

static RUNNING: LazyLock<Mutex<HashMap<String, Arc<Cancel>>>> = LazyLock::new(Default::default);

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOptions {
    /// Lancée automatiquement (après des gates réussies) : sautée si rien n'a changé.
    pub auto: bool,
    /// Points bloquants ou majeurs : préparer le rapport pour l'agent (dans la limite des tentatives).
    pub repair: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewOutcome {
    pub skipped: bool,
    pub review: Option<Review>,
    pub approved: bool,
    pub repair: Option<String>,
    pub needs_human: bool,
}

#[tauri::command]
pub async fn task_review(
    root: String,
    id: String,
    options: ReviewOptions,
    app: AppHandle,
    settings: State<'_, SettingsState>,
) -> Result<ReviewOutcome> {
    let root = guard::check(&app, &root)?;
    let settings = settings.get();
    blocking(move || review(&root, &id, &options, &settings)).await
}

#[tauri::command]
pub fn task_review_cancel(id: String) {
    if let Some(cancel) = RUNNING.lock().unwrap().get(&id) {
        cancel.cancel();
    }
}

pub fn review(
    root: &Path,
    id: &str,
    opts: &ReviewOptions,
    settings: &crate::settings::Settings,
) -> Result<ReviewOutcome> {
    if settings.tasks.review == ReviewMode::Off {
        return Err(Error::msg("relecture désactivée (Préférences > Tâches)"));
    }
    let db = open_db(root)?;
    let row = find(&db, id)?;
    let (workdir, sub) = repo_paths(root, &row.repo)?;
    let task = info(&db, root, (&workdir, &sub), &row);
    if !task.exists {
        return Err(Error::msg(format!(
            "le worktree de la tâche « {} » n'existe plus",
            row.title
        )));
    }
    let worktree = Path::new(&task.worktree);
    let print = fingerprint(worktree).unwrap_or_default();
    if opts.auto
        && let Some(prev) = last(&db, id)?
        && prev.fingerprint == print
    {
        let approved = prev.review.approved();
        return Ok(ReviewOutcome {
            skipped: true,
            review: Some(prev.review),
            approved,
            repair: None,
            needs_human: row.needs_human,
        });
    }

    let (diff, truncated) = task_diff(worktree, &row.base_sha)?;
    if diff.trim().is_empty() {
        return Err(Error::msg("rien à relire : la tâche n'a encore rien modifié"));
    }
    let gates = last_verification(&db, id)?
        .map(|v| {
            v.results
                .iter()
                .map(|r| format!("- {} : {}", r.name, if r.passed { "réussie" } else { "en échec" }))
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let cwd = Path::new(&task.cwd);
    let input = prompt(&task, &diff, truncated, &gates, &rules(cwd));
    let model = settings.tasks.review_model.trim().to_string();
    let turn = crate::turns::Turn::claude(&model).task(id);
    let review = run_reviewer(
        cwd,
        &input,
        settings.assistants.review,
        "",
        &model,
        settings,
        id,
        (root, turn),
    )?;

    db.execute(
        "INSERT INTO reviews (task_id, at, fingerprint, model, review) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            id,
            chrono::Utc::now().timestamp(),
            print,
            model,
            serde_json::to_string(&review)?
        ],
    )
    .map_err(sql)?;

    let approved = review.approved();
    let (mut repair, mut needs_human) = (None, row.needs_human);
    if !approved && opts.repair {
        match crate::tasks::next_attempt(&row, settings.tasks.max_attempts) {
            Some(label) => {
                crate::tasks::set_attempts(&db, id, row.attempts + 1, false)?;
                repair = Some(repair_message(&task, &review, &label)?);
            }
            None => {
                needs_human = true;
                crate::tasks::set_attempts(&db, id, row.attempts, true)?;
            }
        }
    }
    Ok(ReviewOutcome {
        skipped: false,
        review: Some(review),
        approved,
        repair,
        needs_human,
    })
}

/// Lance le relecteur (lecture seule, sortie structurée) dans `cwd`, annulable sous `key`.
#[allow(clippy::too_many_arguments)]
pub fn run_reviewer(
    cwd: &Path,
    input: &str,
    engine: crate::orchestrator::Executor,
    effort: &str,
    model: &str,
    settings: &crate::settings::Settings,
    key: &str,
    (root, turn): (&Path, crate::turns::Turn),
) -> Result<Review> {
    let cancel = Arc::new(Cancel::new());
    RUNNING.lock().unwrap().insert(key.to_string(), cancel.clone());
    let out = Oneshot {
        what: "relecture",
        engine,
        effort,
        model,
        tools: Tools::ReadOnly,
        schema: Some(SCHEMA),
        timeout: REVIEW_TIMEOUT,
        cancel: Some(&cancel),
        record: Some((root, crate::turns::TurnKind::Review, turn)),
    }
    .run(settings, cwd, input);
    RUNNING.lock().unwrap().remove(key);
    parse(&out?)
}

/// Règles du projet (CLAUDE.md, AGENTS.md) vues depuis `cwd`.
pub fn project_rules(cwd: &Path) -> String {
    rules(cwd)
}

/// Rapport Markdown d'une revue (pour l'agent, ou pour le résultat d'un nœud de relecture).
pub fn report_text(title: &str, review: &Review) -> String {
    let mut out = format!("# Relecture : {title}\n\n{}\n", review.summary);
    for f in &review.findings {
        let sev = match f.severity {
            Severity::Blocker => "BLOQUANT",
            Severity::Major => "MAJEUR",
            Severity::Minor => "mineur",
            Severity::External => "HORS DÉPÔT",
        };
        let at = f.line.map_or(f.file.clone(), |l| format!("{}:{l}", f.file));
        out += &format!("\n## [{sev}] {} ({at})\n\n{}\n", f.title, f.detail);
    }
    out
}

/// Position de la parenthèse ouvrante qui ferme le texte (`None` s'il ne finit pas par `)`).
fn matching_open(text: &str) -> Option<usize> {
    if !text.ends_with(')') {
        return None;
    }
    let mut depth = 0;
    for (i, c) in text.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Relecture relue depuis son rapport (`report_text`) : nœuds relus avant que la relecture
/// structurée soit enregistrée. `None` si le texte n'a pas ce format.
pub fn parse_report(text: &str) -> Option<Review> {
    let mut sections = text.split("\n## [");
    let head = sections.next()?;
    let summary = head
        .lines()
        .skip_while(|l| l.starts_with("# ") || l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();
    let mut findings = Vec::new();
    for section in sections {
        let (heading, detail) = section.split_once('\n').unwrap_or((section, ""));
        let (sev, rest) = heading.split_once("] ")?;
        let severity = match sev {
            "BLOQUANT" => Severity::Blocker,
            "MAJEUR" => Severity::Major,
            "HORS DÉPÔT" => Severity::External,
            _ => Severity::Minor,
        };
        // « titre (fichier:ligne) » : le dernier groupe entre parenthèses (équilibrées, un
        // chemin peut en contenir) donne l'emplacement.
        let (title, at) = match matching_open(rest) {
            Some(i) => (&rest[..i], &rest[i + 1..rest.len() - 1]),
            None => (rest, ""),
        };
        let (file, line) = match at.rsplit_once(':') {
            Some((f, l)) if l.parse::<u32>().is_ok() => (f.to_string(), l.parse().ok()),
            _ => (at.to_string(), None),
        };
        findings.push(Finding {
            severity,
            file,
            line,
            title: title.trim().to_string(),
            detail: detail.trim().to_string(),
        });
    }
    let approved = findings
        .iter()
        .all(|f| matches!(f.severity, Severity::Minor | Severity::External));
    Some(Review {
        verdict: if approved { "approve" } else { "changes" }.into(),
        summary,
        findings,
    })
}

fn parse(stdout: &str) -> Result<Review> {
    crate::claude_cli::reply_structured(stdout, "relecture")
}

fn repair_message(task: &TaskInfo, review: &Review, label: &str) -> Result<String> {
    // Les points « hors dépôt » (rendu à l'écran, machine…) ne se corrigent pas dans le code.
    let in_repo = Review {
        findings: review
            .findings
            .iter()
            .filter(|f| f.severity != Severity::External)
            .cloned()
            .collect(),
        ..review.clone()
    };
    let shown = crate::tasks::save_report(task, "review", &report_text(&task.title, &in_repo))?;
    Ok(format!(
        "La relecture d'IDEuh demande des corrections ({label}) : {} point(s) bloquant(s) ou majeur(s). \
         Le rapport est dans {}. Corrige ce qui est justifié (explique brièvement ce que tu écartes), \
         relance les vérifications concernées, puis committe.",
        review.count(Severity::Blocker) + review.count(Severity::Major),
        shown.display()
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDetails {
    pub at: i64,
    pub model: String,
    pub review: Review,
}

#[tauri::command]
pub async fn task_review_details(root: String, id: String, app: AppHandle) -> Result<Option<ReviewDetails>> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let db = open_db(&root)?;
        Ok(last(&db, &id)?.map(|s| ReviewDetails {
            at: s.at,
            model: s.model,
            review: s.review,
        }))
    })
    .await
}

/// Rapport de la dernière revue transmis à la demande de l'utilisateur.
#[tauri::command]
pub async fn task_review_message(root: String, id: String, app: AppHandle) -> Result<String> {
    let root = guard::check(&app, &root)?;
    blocking(move || {
        let db = open_db(&root)?;
        let row = find(&db, &id)?;
        let (workdir, sub) = repo_paths(&root, &row.repo)?;
        let task = info(&db, &root, (&workdir, &sub), &row);
        let stored = last(&db, &id)?.ok_or_else(|| Error::msg("aucune relecture"))?;
        repair_message(&task, &stored.review, "à la demande")
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_round_trips() {
        let review = Review {
            verdict: "changes".into(),
            summary: "Deux problèmes.\nVoir ci-dessous.".into(),
            findings: vec![
                Finding {
                    severity: Severity::Blocker,
                    file: "src/a (copie).rs".into(),
                    line: Some(12),
                    title: "Panique sur entrée vide".into(),
                    detail: "Détail\nsur deux lignes".into(),
                },
                Finding {
                    severity: Severity::Minor,
                    file: "docs/x.md".into(),
                    line: None,
                    title: "Roadmap absente (hors diff)".into(),
                    detail: "D".into(),
                },
            ],
        };
        let back = parse_report(&report_text("Relecture globale", &review)).unwrap();
        assert_eq!(back.summary, review.summary);
        assert_eq!(back.findings.len(), 2);
        assert_eq!(back.findings[0].file, "src/a (copie).rs");
        assert_eq!(back.findings[0].line, Some(12));
        assert_eq!(back.findings[0].severity, Severity::Blocker);
        assert_eq!(back.findings[0].detail, "Détail\nsur deux lignes");
        assert_eq!(back.findings[1].title, "Roadmap absente (hors diff)");
        assert_eq!(back.findings[1].file, "docs/x.md");
        assert!(!back.approved());
    }

    #[test]
    fn parses_structured_output() {
        let out = r#"{"type":"result","is_error":false,"result":"{}","structured_output":
            {"verdict":"approve","summary":"ok","findings":[
              {"severity":"minor","file":"a.ts","line":3,"title":"t","detail":"d"}]}}"#;
        let r = parse(out).unwrap();
        assert!(r.approved() && r.findings[0].line == Some(3));
        // Verdict optimiste mais point majeur : non approuvée.
        let out = r#"{"is_error":false,"structured_output":{"verdict":"approve","summary":"s",
            "findings":[{"severity":"major","file":"b.rs","title":"t","detail":"d"}]}}"#;
        assert!(!parse(out).unwrap().approved());
        let err = parse(r#"{"is_error":true,"result":"quota atteint"}"#).unwrap_err();
        assert!(err.to_string().contains("quota atteint"));
    }

    #[test]
    fn external_points_do_not_block() {
        let out = r#"{"is_error":false,"structured_output":{"verdict":"changes","summary":"s",
            "findings":[{"severity":"external","file":"ui.tsx","title":"Rendu à l'écran","detail":"d"}]}}"#;
        let r = parse(out).unwrap();
        assert_eq!(r.findings[0].severity, Severity::External);
        assert!(r.approved());
        assert!(SCHEMA.contains("\"external\""));
        assert!(prompt_for("b", "t", "c", "", false, "", "").contains("external"));
        // Le rapport relu garde la catégorie.
        let text = report_text("T", &r);
        assert!(text.contains("[HORS DÉPÔT]"));
        let back = parse_report(&text).unwrap();
        assert_eq!(back.findings[0].severity, Severity::External);
        assert!(back.approved());
    }

    #[test]
    fn diff_includes_new_files() {
        let tmp = std::env::temp_dir().join(format!("ideuh-review-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        let repo = Repository::init(&tmp).unwrap();
        let mut cfg = repo.config().unwrap();
        cfg.set_str("user.name", "T").unwrap();
        cfg.set_str("user.email", "t@t").unwrap();
        std::fs::write(tmp.join("a.txt"), "un\n").unwrap();
        let lc = crate::git_cli::LOCAL_TIMEOUT;
        crate::git_cli::git(&tmp, &["add", "-A"], lc).unwrap();
        crate::git_cli::git(&tmp, &["commit", "-qm", "init"], lc).unwrap();
        let base = repo.head().unwrap().target().unwrap().to_string();
        std::fs::write(tmp.join("a.txt"), "deux\n").unwrap();
        std::fs::write(tmp.join("b.txt"), "nouveau\n").unwrap();
        let (diff, truncated) = task_diff(&tmp, &base).unwrap();
        assert!(!truncated);
        assert!(
            diff.contains("-un") && diff.contains("+deux") && diff.contains("+nouveau"),
            "{diff}"
        );
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
