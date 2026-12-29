//! Journal des vérifications d'un nœud (`gates::live_mark` du cœur) : la sortie des gates au fil
//! de l'eau, entre des lignes de marqueurs (U+001E puis un objet JSON). Comme
//! `src/lib/liveChecks.ts`.

use serde_json::Value;

const MARK: char = '\u{1e}';

#[derive(Debug, Clone, Default, PartialEq)]
pub struct LiveGate {
    pub name: String,
    pub command: String,
    /// Début, en millisecondes Unix.
    pub start: u64,
    /// Fin ; absente tant que la gate tourne (ou si elle a été interrompue sans marqueur).
    pub end: Option<u64>,
    pub passed: Option<bool>,
    pub code: Option<i64>,
    pub ms: Option<u64>,
    pub cause: Option<String>,
    pub cleanup_confirmed: Option<bool>,
    pub pid: Option<u64>,
    /// Scope systemd ; absent : groupe de processus `pid`.
    pub scope: Option<String>,
    /// Lancement impossible (commande introuvable…).
    pub error: Option<String>,
    pub output: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveNote {
    pub kind: String,
    pub detail: Option<String>,
    /// Attente d'une ressource : la gate qui attend, et les ressources attendues.
    pub gate: Option<String>,
    pub resource: Option<String>,
}

/// Étape : vérifications, réparation, relecture, file d'intégration, intégration…
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LivePhase {
    /// `verify`, `repair`, `review`, `queue`, `shell` ou `integrate:<branche>`.
    pub kind: String,
    /// Début, en millisecondes Unix (0 : inconnu).
    pub at: u64,
    pub notes: Vec<LiveNote>,
    pub gates: Vec<LiveGate>,
}

fn last_phase(phases: &mut Vec<LivePhase>) -> &mut LivePhase {
    if phases.is_empty() {
        phases.push(LivePhase {
            kind: "verify".into(),
            ..Default::default()
        });
    }
    let last = phases.len() - 1;
    &mut phases[last]
}

pub fn parse_live(text: &str) -> Vec<LivePhase> {
    let mut phases: Vec<LivePhase> = Vec::new();
    // Gate qui reçoit les lignes de sortie : la dernière, tant qu'elle n'est pas close.
    let mut open = false;
    let mut lines: Vec<&str> = Vec::new();
    let flush = |phases: &mut Vec<LivePhase>, open: bool, lines: &[&str]| {
        if let Some(gate) = phases.last_mut().and_then(|p| p.gates.last_mut())
            && open
        {
            gate.output = lines.join("\n").trim().to_string();
        }
    };
    for line in text.split('\n') {
        let Some(mark) = line.strip_prefix(MARK) else {
            if open {
                lines.push(line);
            }
            continue;
        };
        let Ok(mark) = serde_json::from_str::<Value>(mark) else {
            continue;
        };
        let string = |key: &str| mark.get(key).and_then(Value::as_str).map(str::to_string);
        let number = |key: &str| mark.get(key).and_then(Value::as_u64);
        let at = number("at").unwrap_or(0);
        if let Some(kind) = string("phase") {
            flush(&mut phases, open, &lines);
            open = false;
            phases.push(LivePhase {
                kind,
                at,
                ..Default::default()
            });
        } else if let Some(name) = string("start") {
            flush(&mut phases, open, &lines);
            open = true;
            lines.clear();
            last_phase(&mut phases).gates.push(LiveGate {
                name,
                command: string("command").unwrap_or_default(),
                start: at,
                ..Default::default()
            });
        } else if let Some(name) = string("process") {
            if let Some(gate) = phases.last_mut().and_then(|p| p.gates.last_mut())
                && open
                && gate.name == name
            {
                gate.pid = number("pid").or(gate.pid);
                gate.scope = string("scope").or(gate.scope.take());
            }
        } else if let Some(name) = string("end") {
            flush(&mut phases, open, &lines);
            if let Some(gate) = phases.last_mut().and_then(|p| p.gates.last_mut())
                && open
                && gate.name == name
            {
                gate.end = Some(at);
                gate.passed = Some(mark.get("passed") == Some(&Value::Bool(true)));
                gate.code = mark.get("code").and_then(Value::as_i64);
                gate.ms = number("ms").or(Some(at.saturating_sub(gate.start)));
                gate.cause = string("cause");
                gate.cleanup_confirmed = mark.get("cleanupConfirmed").and_then(Value::as_bool);
                gate.error = string("error");
            }
            open = false;
        } else if let Some(kind) = string("note") {
            last_phase(&mut phases).notes.push(LiveNote {
                kind,
                detail: string("detail"),
                gate: string("gate"),
                resource: string("resource"),
            });
        }
    }
    flush(&mut phases, open, &lines);
    phases
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mark(value: serde_json::Value) -> String {
        format!("\n{MARK}{value}\n")
    }

    #[test]
    fn phases_and_gates() {
        let text = [
            mark(json!({"phase": "verify", "at": 1000})),
            mark(json!({"note": "waiting", "at": 1100})),
            mark(json!({"start": "build", "command": "dotnet build", "at": 2000})),
            "Restoring...\nBuild succeeded.".into(),
            mark(json!({"end": "build", "passed": true, "code": 0, "ms": 3000, "at": 5000})),
            mark(json!({"start": "tests", "command": "dotnet test", "at": 5000})),
            "Passed 12\n".into(),
            mark(json!({"end": "tests", "passed": false, "code": 1, "ms": 800, "at": 5800})),
            mark(json!({"phase": "integrate:ideuh/run-3", "at": 9000})),
            mark(json!({"start": "build", "command": "dotnet build", "at": 9100})),
            "en cours".into(),
        ]
        .concat();
        let phases = parse_live(&text);
        let kinds: Vec<&str> = phases.iter().map(|p| p.kind.as_str()).collect();
        assert_eq!(kinds, ["verify", "integrate:ideuh/run-3"]);
        assert_eq!((phases[0].at, phases[1].at), (1000, 9000));
        assert_eq!(phases[0].notes[0].kind, "waiting");
        let gates: Vec<_> = phases[0]
            .gates
            .iter()
            .map(|g| (g.name.as_str(), g.passed, g.ms, g.output.as_str()))
            .collect();
        assert_eq!(
            gates,
            [
                (
                    "build",
                    Some(true),
                    Some(3000),
                    "Restoring...\nBuild succeeded."
                ),
                ("tests", Some(false), Some(800), "Passed 12"),
            ]
        );
        // Gate en cours : pas de fin, sortie partielle.
        let running = &phases[1].gates[0];
        assert_eq!((running.end, running.output.as_str()), (None, "en cours"));
    }

    #[test]
    fn process_cause_and_cleanup() {
        let text = [
            mark(json!({"start": "tests", "command": "godot", "at": 1})),
            mark(json!({"process": "tests", "pid": 42, "scope": "ideuh-gate-1-a.scope", "at": 2})),
            "sortie".into(),
            mark(
                json!({"end": "tests", "passed": false, "code": null, "ms": 5,
                "cause": "timeout", "cleanupConfirmed": true, "at": 6}),
            ),
        ]
        .concat();
        let gate = &parse_live(&text)[0].gates[0];
        assert_eq!(gate.pid, Some(42));
        assert_eq!(gate.scope.as_deref(), Some("ideuh-gate-1-a.scope"));
        assert_eq!(gate.cause.as_deref(), Some("timeout"));
        assert_eq!(gate.cleanup_confirmed, Some(true));
        assert_eq!(gate.output, "sortie");
    }

    #[test]
    fn empty_or_unreadable() {
        assert!(parse_live("").is_empty());
        assert!(parse_live("\u{1e}{pas du json\nsortie hors gate").is_empty());
    }
}
