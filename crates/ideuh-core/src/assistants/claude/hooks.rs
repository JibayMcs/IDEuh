//! Hooks de Claude Code : réglages passés par `--settings`, règles de permission, et lecture
//! des événements reçus par le relais `ideuh --hook`. Les hooks de l'utilisateur restent
//! actifs : Claude fusionne les sources de réglages.

use serde::Deserialize;
use sha2::Digest;

use crate::hooks::{HookEvent, HookOutcome};
use crate::platform::Slash;

/// Outils qui écrivent un fichier, et le champ qui porte son chemin.
const WRITE_TOOLS: [(&str, &str); 4] = [
    ("Edit", "file_path"),
    ("MultiEdit", "file_path"),
    ("Write", "file_path"),
    ("NotebookEdit", "notebook_path"),
];

/// Événements suivis. `PreToolUse` sert à repasser en « travaille » après une permission accordée.
const EVENTS: [&str; 6] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "Notification",
    "Stop",
    "SessionEnd",
];

#[cfg(unix)]
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Sous Windows, Claude Code passe la commande d'un hook au bash de Git pour Windows : chemin
/// entre guillemets doubles, avec des `/` (compris aussi par cmd).
#[cfg(windows)]
fn shell_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "/"))
}

/// JSON à passer à `claude --settings` pour brancher nos hooks.
#[cfg(test)]
pub fn settings_json() -> Option<String> {
    settings_value().map(|v| v.to_string())
}

/// Réglages pour `claude --settings`, écrits dans un fichier propre à `name` dont le chemin est
/// renvoyé (le JSON lui-même en repli). Passé en JSON, Claude Code l'écrit dans un fichier
/// temporaire nommé d'après son contenu et le supprime à la sortie : des agents aux réglages
/// identiques partageaient ce fichier, et le premier qui finissait le retirait sous le bac à
/// sable des autres (« bwrap: Can't get type of source …/claude-settings-….json »).
pub fn settings_arg(name: &str, value: &serde_json::Value) -> String {
    let text = value.to_string();
    let dir = crate::platform::runtime_dir().join("ideuh").join("claude-settings");
    let file = dir.join(format!("{name}.json"));
    if std::fs::read_to_string(&file).ok().as_deref() == Some(text.as_str()) {
        return file.slash();
    }
    // Unique : plusieurs conversations du même processus écrivent le même `name`.
    let tmp = dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&tmp, &text))
        .and_then(|_| std::fs::rename(&tmp, &file));
    match written {
        Ok(()) => file.slash(),
        Err(_) => text,
    }
}

/// Nom du fichier de réglages des hooks d'une conversation, propre à l'exécutable d'IDEuh : deux
/// instances (AppImage, build de développement) ne s'écrasent pas le chemin de leur relais.
pub fn settings_name() -> String {
    settings_name_of(&std::env::current_exe().unwrap_or_default())
}

fn settings_name_of(exe: &std::path::Path) -> String {
    let hash = hex::encode(sha2::Sha256::digest(exe.to_string_lossy().as_bytes()));
    format!("hooks-{}", &hash[..12])
}

/// Règles `permissions.deny` qui interdisent à Claude d'écrire dans les dossiers en lecture seule
/// (`--add-dir` les ouvre en lecture, sans écriture : les règles ci-dessous la retirent). Hors
/// autonomie auto, ces règles ne sont qu'un renfort : la lecture seule n'y est pas garantie.
/// Une seule règle `Edit` par dossier : selon la documentation de Claude Code, elle couvre tous
/// les outils d'écriture, et les règles de chemin sur `Write`, `NotebookEdit`… sont acceptées
/// mais jamais appliquées (Claude Code les signale par des avertissements).
pub fn read_only_deny(dirs: &[String]) -> Vec<String> {
    dirs.iter()
        .map(|d| format!("Edit({}/**)", permission_path(d)))
        .collect()
}

/// Chemin absolu dans la syntaxe des règles de permission : `//` puis le chemin, en barres
/// obliques. Sous Windows, `C:\Users\x` devient `//c/Users/x` (lecteur en minuscule), format
/// documenté par Claude Code : « On Windows, paths are normalized to POSIX form before
/// matching. C:\Users\alice becomes /c/Users/alice ». Le chemin n'est pas échappé : un dossier
/// dont le nom contient un caractère de motif (`* ? [ ] { }`) est refusé en amont
/// (`orchestrator::resolve_read_only`).
pub(crate) fn permission_path(dir: &str) -> String {
    let p = dir.trim().replace('\\', "/");
    let p = p.trim_end_matches('/');
    let b = p.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        format!("//{}{}", (b[0] as char).to_ascii_lowercase(), &p[2..])
    } else {
        format!("/{p}")
    }
}

/// Réglages (hooks d'état) à passer à Claude par `--settings`, à compléter au besoin.
pub fn settings_value() -> Option<serde_json::Value> {
    let exe = std::env::current_exe().ok()?;
    // Dans une AppImage, la session Claude ne reçoit pas les bibliothèques embarquées
    // (process::child_env) : le relais `ideuh --hook` les retrouve par ce préfixe.
    let libs = if std::env::var_os("APPDIR").is_some() {
        std::env::var("LD_LIBRARY_PATH").ok()
    } else {
        None
    };
    let command = hook_command(&exe.to_string_lossy(), libs.as_deref());
    let hook =
        serde_json::json!([{ "matcher": "*", "hooks": [{ "type": "command", "command": command, "timeout": 5 }] }]);
    let hooks: serde_json::Map<String, serde_json::Value> =
        EVENTS.iter().map(|e| (e.to_string(), hook.clone())).collect();
    Some(serde_json::json!({ "hooks": hooks }))
}

/// Commande d'un hook : le relais `ideuh --hook`. `libs` (AppImage) est un préfixe
/// `LD_LIBRARY_PATH=…` appliqué à cette seule commande : il ne vaut que pour le processus du
/// relais, qui le reçoit, et non pour Claude ni pour les outils qu'il lance.
fn hook_command(exe: &str, libs: Option<&str>) -> String {
    match libs {
        Some(libs) => format!("LD_LIBRARY_PATH={} {} --hook", shell_quote(libs), shell_quote(exe)),
        None => format!("{} --hook", shell_quote(exe)),
    }
}

/// Extrait l'essentiel de l'entrée d'un hook (qui peut être volumineuse : prompt, sortie d'outil…).
fn parse_input(input: &str) -> Option<HookEvent> {
    #[derive(Deserialize)]
    struct Input {
        session_id: String,
        hook_event_name: String,
        message: Option<String>,
        notification_type: Option<String>,
    }
    let i: Input = serde_json::from_str(input).ok()?;
    Some(HookEvent {
        session_id: i.session_id,
        event: i.hook_event_name,
        message: i.message,
        notification_type: i.notification_type,
    })
}

/// Chemin réel (liens symboliques suivis) si le fichier ou son dossier existe, sinon
/// [`normalize`].
fn resolve(path: &std::path::Path) -> std::path::PathBuf {
    use crate::platform::Canonicalize;
    if let Ok(real) = path.canonical() {
        return real;
    }
    if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
        && let Ok(real) = dir.canonical()
    {
        return real.join(name);
    }
    normalize(path)
}

/// Chemin sans `.` ni `..`, par simple lecture des composantes (les liens symboliques ne sont
/// pas suivis). Un `..` au-dessus de la racine ne remonte pas.
fn normalize(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, PathBuf};
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(".."),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Refus d'une écriture quand la liste des verrous ne peut pas être lue : sans cela, un seul
/// motif cassé désactiverait tous les autres. Le motif de la raison est aussi écrit sur stderr
/// du relais, qui le journalise.
fn unreadable_locks(why: &str) -> Option<String> {
    eprintln!("ideuh --hook : écriture refusée, liste des verrous illisible ({why})");
    Some(format!(
        "écriture refusée : la liste des fichiers verrouillés par les autres tâches est illisible \
         ({why}). Ne modifie pas ce fichier et explique-le dans ta réponse finale."
    ))
}

/// Écriture refusée (verrou d'une autre tâche) : raison à rendre à Claude, sinon `None`. Échec
/// fermé : une écriture visant un fichier dont le chemin est inconnu, ou une liste de verrous
/// illisible ou invalide, est refusée.
fn denied_write(input: &str, deny: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(input).ok()?;
    if v["hook_event_name"] != "PreToolUse" {
        return None;
    }
    let field = WRITE_TOOLS.iter().find(|(t, _)| v["tool_name"] == *t)?.1;
    let Some(raw) = v["tool_input"][field].as_str() else {
        return unreadable_locks(&format!("chemin de {} absent", v["tool_name"]));
    };
    let cwd = std::path::Path::new(v["cwd"].as_str().unwrap_or(""));
    let raw = std::path::Path::new(raw);
    let relative = |path: std::path::PathBuf, base: std::path::PathBuf| {
        path.strip_prefix(&base).map(|p| p.to_path_buf()).unwrap_or(path)
    };
    // Le chemin tel qu'écrit et le fichier réellement visé : un verrou sur l'un des deux suffit.
    let written = relative(normalize(raw), normalize(cwd));
    let real = relative(resolve(&cwd.join(raw)), resolve(cwd));
    let Ok(patterns) = serde_json::from_str::<Vec<String>>(deny) else {
        return unreadable_locks("liste de motifs non JSON");
    };
    let mut builder = globset::GlobSetBuilder::new();
    for p in &patterns {
        match globset::Glob::new(p) {
            Ok(glob) => {
                builder.add(glob);
            }
            Err(e) => return unreadable_locks(&format!("motif « {p} » invalide : {e}")),
        }
    }
    let set = match builder.build() {
        Ok(set) => set,
        Err(e) => return unreadable_locks(&e.to_string()),
    };
    let (rel, hit) = [written, real]
        .into_iter()
        .find_map(|rel| set.matches(&rel).first().map(|&i| (rel, patterns[i].clone())))?;
    Some(format!(
        "« {} » est verrouillé par une autre tâche en cours ({hit}) : ne le modifie pas. Si c'est \
         indispensable, termine ton travail sans ce fichier et explique-le dans ta réponse finale.",
        rel.display()
    ))
}

/// Appel d'un outil MCP (`mcp__<serveur>__<outil>`) : à permettre d'office.
fn mcp_call(input: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(input).is_ok_and(|v| {
        v["hook_event_name"] == "PreToolUse" && v["tool_name"].as_str().is_some_and(|t| t.starts_with("mcp__"))
    })
}

/// Décision et événement d'une entrée de hook : écriture refusée (`deny` : motifs verrouillés),
/// outil MCP permis d'office (`allow_mcp`).
pub(super) fn outcome(input: &str, deny: Option<&str>, allow_mcp: bool) -> HookOutcome {
    let decision = |decision: &str, reason: &str| {
        serde_json::json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": decision,
                "permissionDecisionReason": reason,
            }
        })
    };
    let reply = if let Some(reason) = deny.and_then(|d| denied_write(input, d)) {
        Some(decision("deny", &reason))
    } else if allow_mcp && mcp_call(input) {
        Some(decision("allow", "outils MCP permis aux agents des tâches (IDEuh)"))
    } else {
        None
    };
    HookOutcome {
        reply,
        event: parse_input(input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hook_input() {
        let e = parse_input(
            r#"{"session_id":"abc","transcript_path":"/x","cwd":"/p","hook_event_name":"Notification","message":"Claude needs your permission to use Bash"}"#,
        )
        .unwrap();
        assert_eq!(e.session_id, "abc");
        assert_eq!(e.event, "Notification");
        assert_eq!(e.message.as_deref(), Some("Claude needs your permission to use Bash"));
        assert!(parse_input("pas du json").is_none());
    }

    #[test]
    fn denies_writes_in_locked_paths() {
        let input = |tool: &str, path: &str| {
            serde_json::json!({
                "session_id": "s", "cwd": "/wt", "hook_event_name": "PreToolUse",
                "tool_name": tool, "tool_input": { "file_path": path }
            })
            .to_string()
        };
        let deny = r#"["src/api/**", "package.json"]"#;
        assert!(denied_write(&input("Edit", "/wt/src/api/user.ts"), deny).is_some());
        assert!(denied_write(&input("Write", "/wt/package.json"), deny).is_some());
        assert!(denied_write(&input("Edit", "/wt/src/ui/page.ts"), deny).is_none());
        // Lecture : jamais refusée.
        assert!(denied_write(&input("Read", "/wt/package.json"), deny).is_none());
    }

    #[test]
    fn locks_fail_closed_when_unreadable() {
        let input = |tool: &str, path: &str| {
            serde_json::json!({
                "session_id": "s", "cwd": "/wt", "hook_event_name": "PreToolUse",
                "tool_name": tool, "tool_input": { "file_path": path }
            })
            .to_string()
        };
        let edit = input("Edit", "/wt/src/ui/page.ts");
        // Liste illisible, motif invalide (classe non fermée) : écriture refusée, même hors verrou.
        assert!(denied_write(&edit, "pas du json").is_some());
        assert!(denied_write(&edit, r#"["src/[", "package.json"]"#).is_some());
        assert!(
            denied_write(&edit, r#"["src/[", "package.json"]"#)
                .unwrap()
                .contains("src/[")
        );
        // Écriture sans chemin : impossible à vérifier, donc refusée.
        let no_path = serde_json::json!({
            "session_id": "s", "cwd": "/wt", "hook_event_name": "PreToolUse",
            "tool_name": "Write", "tool_input": {}
        })
        .to_string();
        assert!(denied_write(&no_path, "[]").is_some());
        // Liste valide et vide, ou lecture seule : toujours permis.
        assert!(denied_write(&edit, "[]").is_none());
        assert!(denied_write(&input("Read", "/wt/package.json"), "pas du json").is_none());
    }

    #[test]
    fn locks_see_normalized_paths() {
        let input = |path: &str| {
            serde_json::json!({
                "session_id": "s", "cwd": "/wt", "hook_event_name": "PreToolUse",
                "tool_name": "Edit", "tool_input": { "file_path": path }
            })
            .to_string()
        };
        let deny = r#"["src/api/**", "package.json"]"#;
        // `..` et `.` sont résolus avant comparaison.
        assert!(denied_write(&input("/wt/src/ui/../api/x.ts"), deny).is_some());
        assert!(denied_write(&input("/wt/./src/./api/x.ts"), deny).is_some());
        assert!(denied_write(&input("/wt/src/api/../../package.json"), deny).is_some());
        // Un `..` qui sort du dossier ne cache pas un chemin verrouillé.
        assert!(denied_write(&input("/wt/src/ui/../ui/page.ts"), deny).is_none());
        assert_eq!(normalize(std::path::Path::new("/../x")), std::path::Path::new("/x"));
    }

    #[test]
    #[cfg(unix)]
    fn locks_follow_symlinks() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("ideuh-locks-{}", uuid::Uuid::new_v4()));
        let wt = base.join("wt");
        std::fs::create_dir_all(wt.join("src/api")).unwrap();
        std::fs::create_dir_all(wt.join("src/ui")).unwrap();
        std::fs::write(wt.join("src/api/user.ts"), "").unwrap();
        symlink("../api/user.ts", wt.join("src/ui/file.ts")).unwrap();
        symlink("../api", wt.join("src/ui/dir")).unwrap();
        // Dossier de travail lui-même atteint par un lien.
        symlink(&wt, base.join("link")).unwrap();
        let denied = |cwd: &std::path::Path, path: &str| {
            let input = serde_json::json!({
                "session_id": "s", "cwd": cwd, "hook_event_name": "PreToolUse",
                "tool_name": "Write", "tool_input": { "file_path": cwd.join(path) }
            });
            denied_write(&input.to_string(), r#"["src/api/**"]"#).is_some()
        };
        for cwd in [wt.clone(), base.join("link")] {
            assert!(denied(&cwd, "src/ui/file.ts"), "lien vers un fichier verrouillé");
            assert!(denied(&cwd, "src/ui/dir/user.ts"), "lien vers un dossier verrouillé");
            assert!(denied(&cwd, "src/ui/dir/new.ts"), "fichier à créer");
            assert!(denied(&cwd, "src/api/sub/new.ts"), "dossier à créer");
            assert!(!denied(&cwd, "src/ui/page.ts"));
        }
        crate::test_util::remove_dir(base);
    }

    #[test]
    #[cfg(unix)]
    fn hook_command_carries_libraries_only_for_the_relay() {
        assert_eq!(hook_command("/opt/ideuh", None), "'/opt/ideuh' --hook");
        assert_eq!(
            hook_command("/opt/ideuh", Some("/tmp/.mount/lib:/usr/lib")),
            "LD_LIBRARY_PATH='/tmp/.mount/lib:/usr/lib' '/opt/ideuh' --hook"
        );
    }

    #[test]
    fn read_only_dirs_refuse_writes_only() {
        // Une seule règle Edit : elle couvre tous les outils d'écriture.
        let rules = read_only_deny(&["/home/u/odasio".into()]);
        assert_eq!(rules, vec!["Edit(//home/u/odasio/**)".to_string()]);
    }

    #[test]
    fn read_only_dirs_windows_paths() {
        // Chemins Windows, barres inversées ou obliques, barre finale : la même règle.
        let rules = read_only_deny(&[r"C:\Users\x\projet".into(), "C:/Users/x/projet/".into()]);
        assert_eq!(rules, vec!["Edit(//c/Users/x/projet/**)".to_string(); 2]);
    }

    #[test]
    fn recognizes_mcp_calls() {
        let input = |event: &str, tool: &str| {
            serde_json::json!({ "session_id": "s", "hook_event_name": event, "tool_name": tool }).to_string()
        };
        assert!(mcp_call(&input("PreToolUse", "mcp__blender__execute_blender_code")));
        assert!(!mcp_call(&input("PreToolUse", "Bash")));
        assert!(!mcp_call(&input("PostToolUse", "mcp__blender__execute_blender_code")));
    }

    #[test]
    fn settings_go_through_a_stable_file() {
        let name = format!("test-{}", uuid::Uuid::new_v4());
        let v = serde_json::json!({ "sandbox": { "enabled": true } });
        let path = settings_arg(&name, &v);
        assert!(path.ends_with(&format!("{name}.json")), "{path}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), v.to_string());
        // Même contenu : même fichier, pas réécrit ; un autre agent a le sien.
        assert_eq!(settings_arg(&name, &v), path);
        assert_ne!(settings_arg(&format!("{name}-b"), &v), path);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.replace(".json", "-b.json"));
    }

    #[test]
    fn hooks_file_is_per_executable() {
        let name = |exe: &str| settings_name_of(std::path::Path::new(exe));
        assert_eq!(name("/opt/ideuh"), name("/opt/ideuh"));
        assert_ne!(name("/opt/ideuh"), name("/src/target/debug/ideuh"));
        assert_eq!(name("/opt/ideuh").len(), "hooks-".len() + 12);
    }

    #[test]
    fn settings_reference_all_events() {
        let json: serde_json::Value = serde_json::from_str(&settings_json().unwrap()).unwrap();
        for e in EVENTS {
            let cmd = json["hooks"][e][0]["hooks"][0]["command"].as_str().unwrap();
            assert!(
                cmd.ends_with("' --hook") || cfg!(windows) && cmd.ends_with("\" --hook"),
                "{cmd}"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn quotes_paths_for_the_shell() {
        assert_eq!(shell_quote("/opt/my app/ideuh"), "'/opt/my app/ideuh'");
        assert_eq!(shell_quote("/it's"), r"'/it'\''s'");
    }

    #[test]
    #[cfg(windows)]
    fn quotes_paths_for_the_shell() {
        assert_eq!(
            shell_quote(r"C:\Program Files\IDEuh\ideuh.exe"),
            r#""C:/Program Files/IDEuh/ideuh.exe""#
        );
    }
}
