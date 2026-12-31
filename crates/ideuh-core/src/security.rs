//! Relecture de sécurité : `/security-review` de Claude Code sur le travail intégré d'un run.
//! La commande compare toujours à `origin/HEAD` : elle tourne dans un clone jetable du run où
//! cette référence désigne la base du run. Les références du dépôt de l'utilisateur ne changent
//! jamais.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::error::{Error, Result};
use crate::process::{Cancel, Run};
use crate::reviewer::{Finding, Review, Severity};

const TIMEOUT: Duration = Duration::from_secs(30 * 60);
const CLONE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Lecture seule : tout autre outil est refusé (`dontAsk`).
const ALLOWED_TOOLS: &str = "Read,Grep,Glob,Bash(git diff:*),Bash(git status:*),Bash(git log:*),Bash(git show:*),Task";

/// Bac à sable de Claude Code, imposé par IDEuh à cette commande (les réglages de l'utilisateur
/// ne sont pas lus) : son Bash passe par bubblewrap, qui n'écrit que dans le dossier courant, le
/// clone jetable. Ainsi `git diff --output=<chemin>` ne peut écrire ailleurs, quelle que soit la
/// forme donnée à l'option, et une commande hors bac à sable n'est pas permise.
const SANDBOX: &str = r#"{"sandbox":{"enabled":true,"failIfUnavailable":true,"allowUnsandboxedCommands":false}}"#;

/// Début du nom des clones : `ideuh-security-<pid d'IDEuh>-<identifiant>`.
const CLONE_PREFIX: &str = "ideuh-security-";

/// Titre du point qui porte un rapport illisible (jamais filtré par les points écartés).
pub(crate) const UNREADABLE: &str = "Rapport de sécurité illisible";

/// Format demandé à la commande : le programme doit reconnaître un rapport vide d'un échec.
pub(crate) const FORMAT: &str = "Your final reply is parsed by a program. Report each vulnerability in its own \
section starting with `# Vuln N: <category>: `path:line``, with a `* Severity: High|Medium|Low` line. If there \
is no vulnerability to report, reply with the line `# No vulnerabilities` followed by one sentence. If you could \
not analyze the changes, say so plainly and do not write that line. Write the descriptions in French, keep the \
headings and labels in English.";

/// Clone jetable du run, supprimé à la fin quoi qu'il arrive.
pub(crate) struct RunClone {
    pub(crate) dir: PathBuf,
}

impl Drop for RunClone {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.dir)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("[ideuh] clone de relecture non supprimé ({}) : {e}", self.dir.display());
        }
    }
}

/// Clone la branche `branch` du dépôt `source`, avec `origin/HEAD` sur `base`.
pub(crate) fn clone_run(source: &Path, branch: &str, base: &str) -> Result<RunClone> {
    // Créé avant le clone : un clone interrompu est supprimé aussi. Le processus d'IDEuh dans le nom
    // dit à qui il appartient, si IDEuh s'arrête avant de le supprimer (voir `sweep_orphans`).
    let clone = RunClone {
        dir: std::env::temp_dir().join(format!("{CLONE_PREFIX}{}-{}", std::process::id(), uuid::Uuid::new_v4())),
    };
    let from = source.to_string_lossy();
    let to = clone.dir.to_string_lossy();
    crate::git_cli::git(
        source,
        &["clone", "--quiet", "--shared", "--branch", branch, &from, &to],
        CLONE_TIMEOUT,
    )?;
    let lc = crate::git_cli::LOCAL_TIMEOUT;
    // Référence symbolique retirée d'abord : sinon la mise à jour suivrait la branche visée.
    let _ = crate::git_cli::git(
        &clone.dir,
        &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
        lc,
    );
    crate::git_cli::git(
        &clone.dir,
        &["update-ref", "--no-deref", "refs/remotes/origin/HEAD", base],
        lc,
    )?;
    Ok(clone)
}

/// Au démarrage : retire les clones des instances d'IDEuh disparues (fermées pendant une relecture,
/// ou plantées avant leur suppression). Ceux d'une instance encore en cours restent.
pub fn sweep_orphans() {
    sweep_in(&std::env::temp_dir(), std::process::id(), crate::platform::alive);
}

/// [`sweep_orphans`] dans `dir`, pour IDEuh de pid `own` ; `alive` dit si un pid vit encore.
fn sweep_in(dir: &Path, own: u32, alive: impl Fn(u32) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let pid = entry
            .file_name()
            .to_str()
            .and_then(|n| n.strip_prefix(CLONE_PREFIX))
            .and_then(|rest| rest.split('-').next())
            .and_then(|pid| pid.parse::<u32>().ok());
        let Some(pid) = pid else { continue };
        if pid == own || alive(pid) || !entry.path().is_dir() {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => eprintln!(
                "[ideuh] clone de relecture orphelin supprimé ({})",
                entry.path().display()
            ),
            Err(e) => eprintln!(
                "[ideuh] clone de relecture orphelin non supprimé ({}) : {e}",
                entry.path().display()
            ),
        }
    }
}

/// Un lancement de `/security-review`.
pub(crate) struct Call<'a> {
    pub binary: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    /// Ajout à la consigne système (format, priorités, points écartés).
    pub system: &'a str,
    pub cancel: &'a Cancel,
}

/// Arguments de la commande : lecture seule, bac à sable imposé ([`SANDBOX`]).
fn arguments(call: &Call) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "/security-review",
        "--output-format",
        "json",
        "--permission-mode",
        "dontAsk",
        "--allowedTools",
        ALLOWED_TOOLS,
        "--no-session-persistence",
        "--strict-mcp-config",
        "--setting-sources",
        "",
        "--settings",
        SANDBOX,
    ]
    .map(String::from)
    .to_vec();
    if !call.model.trim().is_empty() {
        args.extend(["--model".into(), call.model.trim().into()]);
    }
    if !call.effort.trim().is_empty() {
        args.extend(["--effort".into(), call.effort.trim().into()]);
    }
    args.extend(["--append-system-prompt".into(), call.system.into()]);
    args
}

/// Lance la commande dans `cwd`, entrée standard fermée ; rend la réponse JSON brute.
pub(crate) fn run(call: &Call, cwd: &Path) -> Result<String> {
    let mut cmd = crate::claude_cli::claude_command(call.binary, cwd);
    cmd.args(arguments(call));
    Run::new("relecture de sécurité", TIMEOUT)
        .cancel(call.cancel)
        .exec(cmd)
        .map(|o| o.stdout)
}

/// Rapport d'une réponse. Une erreur, ou un tour sans aucun échange (la commande s'est arrêtée
/// avant le modèle, sur une erreur git par exemple), est un échec, même annoncé « success ».
pub(crate) fn reply(stdout: &str) -> Result<String> {
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|e| {
        let start: String = stdout.trim().chars().take(200).collect();
        Error::msg(format!("réponse illisible ({e}) : {start}"))
    })?;
    let text = v["result"].as_str().unwrap_or("").trim();
    let shown: String = text.chars().take(2000).collect();
    if v["is_error"].as_bool() == Some(true) || v["subtype"].as_str().is_some_and(|s| s != "success") {
        let why = if shown.is_empty() {
            v["subtype"].as_str().unwrap_or("échec de Claude")
        } else {
            &shown
        };
        return Err(Error::msg(why.to_string()));
    }
    if v["num_turns"].as_u64().unwrap_or(0) == 0 {
        return Err(Error::msg(format!(
            "la commande /security-review n'a rien analysé (0 échange) : {shown}"
        )));
    }
    let error = ["Error:", "fatal:", "API Error", "Shell command "];
    if text.is_empty() || error.iter().any(|p| text.starts_with(p)) {
        return Err(Error::msg(if text.is_empty() {
            "réponse vide".to_string()
        } else {
            shown
        }));
    }
    Ok(text.to_string())
}

/// Ligne sans ses marques Markdown de début (titre, liste, gras).
fn bare(line: &str) -> String {
    line.trim()
        .trim_start_matches(['#', '*', '-', '_', ' '])
        .replace("**", "")
}

/// Valeur d'une ligne « * Nom: valeur ».
fn field(line: &str, name: &str) -> Option<String> {
    let line = bare(line);
    let (key, value) = line.split_once(':')?;
    key.trim()
        .eq_ignore_ascii_case(name)
        .then(|| value.trim_matches([' ', '*', '`']).to_string())
}

static HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*#{1,4}\s*\**\s*(?i:vuln)\s*\d+\s*\**\s*:\s*(.*)$").unwrap());
static LOCATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?P<file>[^\s:]*[./][^\s:]*?)(?::(?P<line>\d+)(?:[-:]\d+)*)?$").unwrap());
static EMPTY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(no|aucune) (high[- ]confidence |significant |exploitable |new )?(security )?(vulnerabilit(y|ies)|vulnérabilité)( (were|was|has been|have been|n'a été))? ?(found|identified|detected|relevée|trouvée|identifiée)",
    )
    .unwrap()
});

/// `chemin[:ligne]`, si le texte en est un.
fn location(text: &str) -> Option<(String, Option<u32>)> {
    let c = LOCATION.captures(text.trim().trim_matches(['`', '(', ')', ',', '*']))?;
    Some((
        c["file"].to_string(),
        c.name("line").and_then(|l| l.as_str().parse().ok()),
    ))
}

/// Titre et emplacement d'un en-tête « XSS: `a.py:3` ».
fn heading(rest: &str) -> (String, Option<(String, Option<u32>)>) {
    let rest = rest.trim().trim_end_matches('*');
    let quoted: Vec<&str> = rest.split('`').skip(1).step_by(2).collect();
    let found = quoted
        .iter()
        .rev()
        .find_map(|q| location(q).map(|at| (format!("`{q}`"), at)))
        .or_else(|| {
            let last = rest.split_whitespace().last()?;
            location(last).map(|at| (last.to_string(), at))
        });
    let (title, at) = match found {
        Some((written, at)) => (rest.replace(&written, ""), Some(at)),
        None => (rest.to_string(), None),
    };
    let title = title.replace('`', "");
    let mut title = title.trim_matches([' ', ':', '-', '*', '(', ')', ',']);
    for word in [" in", " at", " dans"] {
        title = title.strip_suffix(word).unwrap_or(title);
    }
    (title.to_string(), at)
}

/// Faille d'une section ; `None` si sa sévérité ne se lit pas.
fn finding(number: usize, rest: &str, body: &[&str]) -> Option<Finding> {
    let value = |name: &str| body.iter().find_map(|l| field(l, name));
    let severity = value("Severity")?;
    let severity = match severity
        .split(|c: char| !c.is_alphabetic())
        .next()?
        .to_lowercase()
        .as_str()
    {
        "critical" | "high" => Severity::Blocker,
        "medium" => Severity::Major,
        "low" => Severity::Minor,
        _ => return None,
    };
    let (title, at) = heading(rest);
    let (file, line) = at
        .or_else(|| value("File").or_else(|| value("Location")).and_then(|v| location(&v)))
        .unwrap_or_default();
    let line = line.or_else(|| value("Line").and_then(|v| v.split('-').next()?.trim().parse().ok()));
    Some(Finding {
        severity,
        file,
        line,
        title: if title.is_empty() {
            format!("Faille {number}")
        } else {
            title
        },
        detail: body.join("\n").trim().to_string(),
    })
}

/// Le rapport dit-il clairement qu'il n'y a rien ? Au moindre doute, non.
fn says_nothing_found(report: &str) -> bool {
    let lower = report.to_lowercase();
    let failed = [
        "could not run",
        "couldn't run",
        "could not analyze",
        "couldn't analyze",
        "unable to",
        "fatal:",
        "permission denied",
    ];
    if failed.iter().any(|f| lower.contains(f)) || report.lines().any(|l| field(l, "Severity").is_some()) {
        return false;
    }
    let marker = report.lines().any(|l| {
        l.trim_start().starts_with('#')
            && bare(l)
                .trim_end_matches(['.', '*'])
                .eq_ignore_ascii_case("no vulnerabilities")
    });
    let first = report
        .lines()
        .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .map(bare);
    marker || first.is_some_and(|l| EMPTY.is_match(&l))
}

/// Relecture tirée du rapport Markdown. Un rapport qui ne se lit pas devient un point unique qui
/// le porte en entier et attend une décision.
pub(crate) fn review(report: &str) -> Review {
    let lines: Vec<&str> = report.lines().collect();
    let starts: Vec<(usize, &str)> = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| Some((i, HEADING.captures(l)?.get(1)?.as_str())))
        .collect();
    let findings: Option<Vec<Finding>> = starts
        .iter()
        .enumerate()
        .map(|(n, (at, rest))| {
            let end = starts.get(n + 1).map_or(lines.len(), |s| s.0);
            finding(n + 1, rest, &lines[at + 1..end])
        })
        .collect();
    // Un en-tête qui ne se lit pas (« Vulnerability 2: ») laisse sa section dans la précédente : une
    // sévérité de plus que de points lus, et le rapport n'est pas celui qu'on croit.
    let severities = lines.iter().filter(|l| field(l, "Severity").is_some()).count();
    match findings {
        Some(findings) if !findings.is_empty() && severities == findings.len() => {
            let mut review = Review {
                verdict: "approve".into(),
                summary: format!("{} faille(s) signalée(s) par /security-review.", findings.len()),
                findings,
            };
            if !review.approved() {
                review.verdict = "changes".into();
            }
            review
        }
        Some(_) if says_nothing_found(report) => Review {
            verdict: "approve".into(),
            summary: "Aucune vulnérabilité signalée par /security-review.".into(),
            findings: vec![],
        },
        _ => Review {
            verdict: "changes".into(),
            summary: "Le rapport de /security-review ne se lit pas : il est donné en entier, à vous de décider.".into(),
            findings: vec![Finding {
                severity: Severity::Major,
                file: "(rapport)".into(),
                line: None,
                title: UNREADABLE.into(),
                detail: report.trim().to_string(),
            }],
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: &str = "# Vuln 1: XSS: `web/page.py:42`\n\n* Severity: High\n* Description: entrée non échappée\n\
* Recommendation: échapper\n\n# Vuln 2: SQL Injection in `db.py`\n\n**Severity:** Medium\n* Line: 7-9\n\n\
## Vuln 3: weak_hash: `src/auth.rs:3-5`\n- **Severity**: Low\n";

    #[test]
    fn reads_a_report_with_several_vulnerabilities() {
        let r = review(REPORT);
        let got: Vec<_> = r
            .findings
            .iter()
            .map(|f| (f.severity, f.title.as_str(), f.file.as_str(), f.line))
            .collect();
        assert_eq!(
            got,
            [
                (Severity::Blocker, "XSS", "web/page.py", Some(42)),
                (Severity::Major, "SQL Injection", "db.py", Some(7)),
                (Severity::Minor, "weak_hash", "src/auth.rs", Some(3)),
            ]
        );
        assert!(r.findings[0].detail.contains("entrée non échappée"));
        assert!(!r.findings[0].detail.contains("SQL"));
        assert!(!r.approved() && r.verdict == "changes");
    }

    #[test]
    fn reads_an_empty_report() {
        for text in [
            "# No vulnerabilities\n\nLe changement ne présente pas de risque.",
            "# Security Review\n\nNo high-confidence security vulnerabilities were identified in this change.",
        ] {
            let r = review(text);
            assert!(r.approved() && r.findings.is_empty(), "{text}");
        }
    }

    #[test]
    fn an_unreadable_report_asks_for_a_decision() {
        for text in [
            "I was unable to run git diff, so no vulnerabilities were identified.",
            "Tout semble correct.",
            "# Vuln 1: XSS: `a.py:1`\n\nPas de sévérité.",
            "* Severity: High\n\n# No vulnerabilities",
        ] {
            let r = review(text);
            assert!(!r.approved(), "{text}");
            assert_eq!(r.findings[0].title, UNREADABLE);
            assert_eq!(r.findings[0].detail, text.trim());
        }
    }

    #[test]
    fn a_heading_that_does_not_read_makes_the_report_unreadable() {
        // « Vulnerability 2 » ne s'ouvre pas : sa sévérité resterait dans la section précédente.
        let r =
            review("# Vuln 1: XSS: `a.py:1`\n* Severity: Low\n\n# Vulnerability 2: SQLi: `b.py:2`\n* Severity: High\n");
        assert!(!r.approved());
        assert_eq!(r.findings.len(), 1);
        assert_eq!(r.findings[0].title, UNREADABLE);
    }

    #[test]
    fn the_review_command_runs_in_a_sandbox() {
        let cancel = Cancel::new();
        let call = Call {
            binary: "claude",
            model: "",
            effort: "",
            system: "consigne",
            cancel: &cancel,
        };
        let args = arguments(&call);
        let at = args.iter().position(|a| a == "--settings").expect("--settings absent");
        let settings: serde_json::Value = serde_json::from_str(&args[at + 1]).unwrap();
        assert_eq!(settings["sandbox"]["enabled"], true);
        assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
        assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
    }

    #[test]
    fn only_clones_of_gone_instances_are_swept() {
        let dir = std::env::temp_dir().join(format!("ideuh-sweep-{}", uuid::Uuid::new_v4()));
        let clone = |pid: u32| dir.join(format!("{CLONE_PREFIX}{pid}-{}", uuid::Uuid::new_v4()));
        let (gone, running, own) = (clone(111), clone(222), clone(333));
        let other = dir.join("autre-dossier");
        for d in [&gone, &running, &own, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        sweep_in(&dir, 333, |pid| pid == 222);
        assert!(!gone.exists(), "clone d'une instance disparue gardé");
        assert!(running.exists(), "clone d'une instance en cours supprimé");
        assert!(own.exists() && other.exists());
        crate::test_util::remove_dir(dir);
    }

    #[test]
    fn a_turn_without_exchange_is_a_failure() {
        let fake = r#"{"type":"result","subtype":"success","is_error":false,"num_turns":0,
            "result":"Error: Shell command failed: fatal: ambiguous argument 'origin/HEAD...'"}"#;
        let err = reply(fake).unwrap_err().to_string();
        assert!(err.contains("0 échange") && err.contains("origin/HEAD"), "{err}");
        let err = reply(r#"{"subtype":"success","is_error":false,"num_turns":2,"result":"API Error: 529"}"#);
        assert!(err.is_err());
        assert!(reply(r#"{"subtype":"error_max_turns","num_turns":9,"result":""}"#).is_err());
        let ok = reply(r##"{"subtype":"success","is_error":false,"num_turns":3,"result":"# No vulnerabilities"}"##);
        assert_eq!(ok.unwrap(), "# No vulnerabilities");
    }
}
