//! Vérifications avant de lancer un graphe : ce qui ferait échouer tous les nœuds pour une
//! raison d'environnement (bac à sable inutilisable, commande de gate introuvable) est signalé
//! tout de suite, au lieu d'envoyer les agents en réparation sur un problème qu'ils ne peuvent
//! pas corriger.

use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

use crate::gates::Gate;
use crate::orchestrator::{Graph, NodeKind};
use crate::platform::Canonicalize;
#[cfg(unix)]
use crate::process::Run;
use crate::tasks::Autonomy;

/// Problèmes qui empêchent de lancer le graphe (vide : tout va bien).
pub(crate) fn check(root: &Path, graph: &Graph) -> Vec<String> {
    let mut problems = Vec::new();
    let agents = graph
        .nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Agent && !n.state.is_done())
        .collect::<Vec<_>>();
    let bubblewrap = agents
        .iter()
        .any(|n| n.executor_in(&graph.config).assistant().capabilities().bubblewrap);
    if graph.config.autonomy == Autonomy::Auto
        && bubblewrap
        && let Err(e) = sandbox()
    {
        #[cfg(unix)]
        problems.push(format!(
            "Le bac à sable de l'autonomie « auto » ne fonctionne pas sur cette machine ({e}) : \
             les commandes des agents échoueraient toutes. Choisissez l'autonomie « bypass » (sans bac \
             à sable ; « edits » refuse les commandes sans interface) dans les réglages du graphe, \
             ou rendez bubblewrap utilisable (paquets \
             bubblewrap et socat ; sur Ubuntu 23.10 et plus, AppArmor bloque les espaces de noms : \
             sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0)."
        ));
        #[cfg(windows)]
        problems.push(format!(
            "Le bac à sable de l'autonomie « auto » ne fonctionne pas sur cette machine ({e}) : \
             les commandes des agents échoueraient toutes. Choisissez l'autonomie « bypass » (sans bac \
             à sable ; « edits » refuse les commandes sans interface) dans les réglages du graphe."
        ));
    }
    // Gates de chaque dépôt où travaille le graphe, et vérifications propres aux agents.
    let mut repos: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| n.kind.uses_repo() && !n.state.is_done())
        .map(|n| n.repo.as_str())
        .collect();
    repos.sort_unstable();
    repos.dedup();
    for repo in repos {
        let dir = crate::tasks::repo_dir(root, repo);
        let mut gates: Vec<Gate> = crate::gates::load(&dir).map(|c| c.gates).unwrap_or_default();
        for n in agents.iter().filter(|n| n.repo == repo) {
            gates.extend(
                n.checks
                    .iter()
                    .map(|c| Gate::new(&format!("{} : vérification", n.id), c, "")),
            );
        }
        for g in gates.iter().filter(|g| g.enabled) {
            if let Some(p) = missing_program(&dir, g) {
                problems.push(p);
            }
        }
    }
    if let Some((_, free)) = crate::sysmon::measure(root) {
        let worktrees = crate::sysmon::ideuh_space(root).map(|s| s.worktrees);
        problems.extend(low_space(free, worktrees));
    }
    problems
}

/// Avertissements avant de lancer un graphe (le lancement n'est pas bloqué) : une machine qui
/// ferait échouer les vérifications de tous les nœuds sans que les agents y puissent quelque chose.
pub(crate) fn warnings(root: &Path, graph: &Graph) -> Vec<String> {
    let mut out = Vec::new();
    let mut repos: Vec<&str> = graph
        .nodes
        .iter()
        .filter(|n| n.kind.uses_repo() && !n.state.is_done())
        .map(|n| n.repo.as_str())
        .collect();
    repos.sort_unstable();
    repos.dedup();
    if let Some(node) = node_version() {
        for repo in repos {
            let dir = crate::tasks::repo_dir(root, repo);
            out.extend(node_engine_warnings(&dir, &node));
        }
    }
    out.extend(inotify_usage().and_then(|(max, used)| inotify_warning(max, used)));
    out
}

/// Version de Node du PATH de l'utilisateur (`22.1.0`), si Node est installé.
fn node_version() -> Option<String> {
    let node = crate::tasks::find_in_path("node")?;
    let out = std::process::Command::new(node).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.trim().trim_start_matches('v');
    (!v.is_empty()).then(|| v.to_string())
}

/// Paquets dont `engines.node` est contrôlé : le projet et les outils de test (leurs binaires
/// optionnels sautés par npm sous un Node trop ancien font échouer vitest).
const ENGINE_PACKAGES: [&str; 4] = ["", "node_modules/vitest", "node_modules/vite", "node_modules/rolldown"];

fn node_engine_warnings(dir: &Path, node: &str) -> Vec<String> {
    let mut out = Vec::new();
    for pkg in ENGINE_PACKAGES {
        let file = dir.join(pkg).join("package.json");
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(range) = json["engines"]["node"].as_str() else {
            continue;
        };
        if node_satisfies(node, range) == Some(false) {
            let name = if pkg.is_empty() {
                "le projet"
            } else {
                &pkg["node_modules/".len()..]
            };
            out.push(format!(
                "Node {node} (PATH) ne satisfait pas engines.node « {range} » de {name} : npm peut sauter \
                 des binaires optionnels et les tests échoueraient (« Cannot find native binding »). \
                 Passez à une version de Node compatible puis réinstallez les dépendances."
            ));
        }
    }
    out
}

fn version_parts(v: &str) -> Option<[u64; 3]> {
    let mut it = v.trim().trim_start_matches(['v', '=']).split('.');
    let mut part = || -> Option<u64> {
        match it.next() {
            None | Some("x" | "X" | "*") => Some(0),
            Some(p) => p.split(['-', '+']).next()?.parse().ok(),
        }
    };
    Some([part()?, part()?, part()?])
}

/// Première version après la plage couverte par une version partielle (`20` -> 21.0.0,
/// `20.3` -> 20.4.0, `20.3.1` -> 20.3.2).
fn next(want: [u64; 3], given: usize) -> [u64; 3] {
    match given {
        1 => [want[0] + 1, 0, 0],
        2 => [want[0], want[1] + 1, 0],
        _ => [want[0], want[1], want[2] + 1],
    }
}

/// Une version vérifie-t-elle une plage `engines` (`>=20.19.0 || ^22.12.0`, `~18`, `>=18 <23`…) ?
/// `None` : plage non comprise (pas d'avertissement).
fn node_satisfies(version: &str, range: &str) -> Option<bool> {
    let v = version_parts(version)?;
    let mut any = false;
    for alt in range.split("||") {
        let mut ok = true;
        let mut tokens = alt.split_whitespace();
        while let Some(tok) = tokens.next() {
            // « >= 18 » : l'opérateur peut être séparé de la version.
            let (op, rest) = ["<=", ">=", "<", ">", "^", "~", "="]
                .iter()
                .find_map(|op| tok.strip_prefix(op).map(|r| (*op, r)))
                .unwrap_or(("=", tok));
            let rest = if rest.is_empty() { tokens.next()? } else { rest };
            if matches!(rest, "*" | "x" | "X") {
                continue;
            }
            let want = version_parts(rest)?;
            let given = rest.trim_start_matches('v').split('.').count();
            let pass = match op {
                ">=" => v >= want,
                // Borne partielle (`<=20`, `>20.3`) : toute la plage 20.x (20.3.x) est incluse.
                ">" => v >= next(want, given),
                "<=" => v < next(want, given),
                "<" => v < want,
                "^" => {
                    let upper = if want[0] > 0 {
                        [want[0] + 1, 0, 0]
                    } else if want[1] > 0 {
                        [0, want[1] + 1, 0]
                    } else {
                        [0, 0, want[2] + 1]
                    };
                    v >= want && v < upper
                }
                "~" => {
                    let upper = if given == 1 {
                        [want[0] + 1, 0, 0]
                    } else {
                        [want[0], want[1] + 1, 0]
                    };
                    v >= want && v < upper
                }
                _ => match given {
                    1 => v[0] == want[0],
                    2 => v[..2] == want[..2],
                    _ => v == want,
                },
            };
            ok &= pass;
        }
        any |= ok;
    }
    Some(any)
}

/// Avertissement quand les watches inotify libres passent sous 10 % de la limite de l'utilisateur.
fn inotify_warning(max: u64, used: u64) -> Option<String> {
    if max == 0 {
        return None;
    }
    let free = max.saturating_sub(used);
    (free * 10 < max).then(|| {
        format!(
            "Il ne reste que {free} watches inotify libres sur {max} (limite fs.inotify.max_user_watches) : \
             les surveillances de fichiers (vitest, watchers) échoueraient avec « OS file watch limit \
             reached ». Fermez les outils qui surveillent beaucoup de fichiers ou relevez la limite \
             (sudo sysctl fs.inotify.max_user_watches=524288)."
        )
    })
}

/// (limite, watches utilisés par les processus de l'utilisateur), sous Linux.
#[cfg(target_os = "linux")]
fn inotify_usage() -> Option<(u64, u64)> {
    let max: u64 = std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()?
        .trim()
        .parse()
        .ok()?;
    // Une instance inotify héritée (fork, shell puis enfant) apparaît dans plusieurs processus :
    // on ne la compte qu'une fois.
    let mut seen = std::collections::HashSet::new();
    let mut used = 0;
    for proc in std::fs::read_dir("/proc").ok()?.flatten() {
        if !proc.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(fds) = std::fs::read_dir(proc.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            let is_inotify = std::fs::read_link(fd.path()).is_ok_and(|l| l.to_string_lossy() == "anon_inode:inotify");
            if !is_inotify {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(proc.path().join("fdinfo").join(fd.file_name())) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("inotify wd:")).collect();
            // Le noyau n'expose pas d'identifiant d'instance : deux descripteurs qui listent
            // exactement les mêmes watches (wd, inode, périphérique) sont la même instance héritée.
            // Limite connue : deux watchers indépendants sur le même dossier (deux vitest, par
            // exemple) ont souvent ces mêmes lignes et ne sont comptés qu'une fois ; l'estimation
            // peut donc sous-compter, et l'avertissement arriver un peu tard.
            if lines.is_empty() || seen.insert(lines.join("\n")) {
                used += lines.len() as u64;
            }
        }
    }
    Some((max, used))
}

#[cfg(not(target_os = "linux"))]
fn inotify_usage() -> Option<(u64, u64)> {
    None
}

/// Espace libre minimal de la partition du projet pour lancer un graphe.
const MIN_FREE: u64 = 5 * 1024 * 1024 * 1024;

fn gib(bytes: u64) -> String {
    format!("{:.1} Go", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
}

/// Problème signalé quand l'espace libre est sous le seuil (`worktrees` : place prise par les
/// worktrees des agents, si connue).
fn low_space(free: u64, worktrees: Option<u64>) -> Option<String> {
    if free >= MIN_FREE {
        return None;
    }
    let taken = worktrees
        .map(|w| format!(" Les worktrees des agents occupent {}.", gib(w)))
        .unwrap_or_default();
    Some(format!(
        "Il ne reste que {} libres sur la partition du projet (seuil : {}).{taken} Libérez de la \
         place avant de lancer : supprimez les worktrees des tâches terminées (intégrez ou \
         supprimez les graphes finis avec l'option de nettoyage) et videz le dossier \
         .ideuh/worktrees/.target si besoin.",
        gib(free),
        gib(MIN_FREE)
    ))
}

/// Pas de bac à sable de Claude Code sous Windows (bubblewrap n'existe que sous Linux).
#[cfg(windows)]
fn sandbox() -> Result<(), String> {
    Err("le bac à sable de Claude Code n'existe pas sous Windows".into())
}

/// Le bac à sable de Claude Code sous Linux : bubblewrap avec un espace de noms réseau (et
/// socat pour son mandataire réseau). Un essai réel, l'erreur courante étant
/// « loopback: Failed RTM_NEWADDR » quand les espaces de noms sont bloqués.
#[cfg(unix)]
fn sandbox() -> Result<(), String> {
    let bwrap = crate::tasks::find_in_path("bwrap").ok_or("bubblewrap (bwrap) introuvable")?;
    if crate::tasks::find_in_path("socat").is_none() {
        return Err("socat introuvable".into());
    }
    let mut cmd = std::process::Command::new(bwrap);
    cmd.args([
        "--new-session",
        "--die-with-parent",
        "--unshare-net",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "true",
    ]);
    match Run::new("bwrap", Duration::from_secs(15)).finish(cmd) {
        Ok(out) if out.success => Ok(()),
        Ok(out) => Err(format!(
            "bwrap : {}",
            out.stdout.trim().lines().last().unwrap_or("échec").trim()
        )),
        Err(e) => Err(e.to_string()),
    }
}

/// Commandes du shell qui n'ont pas de programme à chercher.
const BUILTINS: [&str; 14] = [
    "cd", "test", "[", "echo", "true", "false", "export", "source", ".", "exec", "env", "set", "if", "!",
];

/// Programme lancé par une commande de gate : le premier mot qui n'est ni une affectation
/// (`CI=1`), ni une commande du shell.
fn program(command: &str) -> Option<String> {
    let first = command.split(['&', ';', '|', '\n']).next()?;
    // Commande du shell en tête (`cd api && …`) : rien de fiable à vérifier.
    first
        .split_whitespace()
        .find(|w| !(w.contains('=') && !w.starts_with('/') && !w.starts_with('.')))
        .filter(|w| !BUILTINS.contains(w))
        .map(|w| w.trim_matches(['"', '\'']).to_string())
        .filter(|w| !w.is_empty() && !w.starts_with('$') && !w.contains('{'))
}

/// La commande d'une gate est introuvable dans le projet, ou n'existera pas dans les worktrees
/// (fichier ignoré par Git, que rien ne prépare).
fn missing_program(root: &Path, gate: &Gate) -> Option<String> {
    let program = program(&gate.command)?;
    if !program.contains('/') {
        return crate::tasks::find_in_path(&program).is_none().then(|| {
            format!(
                "Gate « {} » : la commande « {program} » est introuvable (PATH). Installez-la ou \
                 corrigez .ideuh/gates.toml.",
                gate.name
            )
        });
    }
    let dir = root.join(&gate.dir);
    let path = dir.join(&program);
    if !path.exists() {
        return Some(format!(
            "Gate « {} » : « {program} » n'existe pas dans le projet (dépendances non installées ?). \
             Installez-les ou corrigez .ideuh/gates.toml.",
            gate.name
        ));
    }
    let rel = path.strip_prefix(root).ok()?.to_path_buf();
    let repo = git2::Repository::discover(root).ok()?;
    let workdir = repo.workdir()?.canonical().ok()?;
    let in_repo = root.canonical().ok()?.join(&rel);
    let repo_rel = in_repo.strip_prefix(&workdir).ok()?;
    if !repo.is_path_ignored(repo_rel).unwrap_or(false) || prepared(root, &rel) {
        return None;
    }
    Some(format!(
        "Gate « {} » : « {program} » est ignoré par Git, il n'existera pas dans les worktrees des \
         tâches. Préparez-les dans .ideuh/worktree.toml (hardlink = [\"{}\"] ou une commande setup).",
        gate.name,
        rel.components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy())
            .unwrap_or_default()
    ))
}

/// Un chemin du projet sera présent dans les worktrees : copié, repris en liens physiques ou
/// produit par `setup` (supposé), ou repris d'office : `node_modules` et `vendor` de Composer
/// (liens physiques si leur verrou est identique, installés sinon, voir tasks/deps.rs).
fn prepared(root: &Path, rel: &Path) -> bool {
    let npm_lock = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock"]
        .iter()
        .any(|l| root.join(l).is_file());
    let composer_lock = root.join("composer.lock").is_file();
    if (rel.starts_with("node_modules") && npm_lock) || (rel.starts_with("vendor") && composer_lock) {
        return true;
    }
    match crate::tasks::setup::load(root) {
        Ok(Some(c)) => {
            !c.setup.trim().is_empty()
                || c.copy
                    .iter()
                    .chain(&c.hardlink)
                    .any(|p| rel.starts_with(p.trim_end_matches('/')))
        }
        Ok(None) | Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn flags_low_free_space() {
        use super::{MIN_FREE, low_space};
        assert!(low_space(MIN_FREE, None).is_none());
        assert!(low_space(MIN_FREE + 1, Some(1)).is_none());
        let p = low_space(MIN_FREE - 1, None).unwrap();
        assert!(p.contains("5.0 Go") && !p.contains("occupent"));
        assert!(low_space(1 << 30, Some(3 << 30)).unwrap().contains("occupent 3.0 Go"));
    }

    use super::*;

    #[test]
    fn checks_node_against_engines() {
        assert_eq!(node_satisfies("22.1.0", "^20.19.0 || >=22.12.0"), Some(false));
        assert_eq!(node_satisfies("22.12.0", "^20.19.0 || >=22.12.0"), Some(true));
        assert_eq!(node_satisfies("20.19.4", "^20.19.0 || >=22.12.0"), Some(true));
        assert_eq!(node_satisfies("18.20.0", ">=20"), Some(false));
        assert_eq!(node_satisfies("20.0.0", ">= 20"), Some(true));
        assert_eq!(node_satisfies("24.1.0", ">=18 <23"), Some(false));
        assert_eq!(node_satisfies("18.5.0", "~18.4.0"), Some(false));
        assert_eq!(node_satisfies("20.3.0", "20"), Some(true));
        assert_eq!(node_satisfies("20.3.0", "*"), Some(true));
        assert_eq!(node_satisfies("20.3.0", "<=20"), Some(true));
        assert_eq!(node_satisfies("21.0.0", "<=20"), Some(false));
        assert_eq!(node_satisfies("20.3.0", ">20"), Some(false));
        assert_eq!(node_satisfies("21.0.0", ">20"), Some(true));
        assert_eq!(node_satisfies("20.3.5", "<=20.3"), Some(true));
        assert_eq!(node_satisfies("20.4.0", ">20.3"), Some(true));
        assert_eq!(node_satisfies("20.3.5", "<20"), Some(false));
        assert_eq!(node_satisfies("19.9.0", "<20"), Some(true));
        assert_eq!(node_satisfies("20.3.0", "n'importe quoi"), None);
    }

    #[test]
    fn warns_when_node_is_too_old_for_a_package() {
        let dir = std::env::temp_dir().join(format!("ideuh-engines-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("node_modules/vitest")).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"engines":{"node":">=18"}}"#).unwrap();
        std::fs::write(
            dir.join("node_modules/vitest/package.json"),
            r#"{"engines":{"node":"^20.19.0 || >=22.12.0"}}"#,
        )
        .unwrap();
        let w = node_engine_warnings(&dir, "20.10.0");
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("vitest") && w[0].contains("20.10.0"));
        assert!(node_engine_warnings(&dir, "22.12.0").is_empty());
        crate::test_util::remove_dir(dir);
    }

    #[test]
    fn warns_below_ten_percent_of_inotify_watches() {
        assert!(inotify_warning(8192, 0).is_none());
        assert!(inotify_warning(8192, 7000).is_none());
        let w = inotify_warning(8192, 7400).unwrap();
        assert!(w.contains("792") && w.contains("8192"));
        assert!(inotify_warning(8192, 9000).is_some());
        assert!(inotify_warning(0, 0).is_none());
    }

    #[test]
    fn finds_the_program_of_a_command() {
        assert_eq!(
            program("vendor/bin/phpunit --log-junit r.xml").as_deref(),
            Some("vendor/bin/phpunit")
        );
        assert_eq!(program("CI=1 DB=x npm test").as_deref(), Some("npm"));
        assert_eq!(program("cd api && cargo test").as_deref(), None);
        assert_eq!(program("./gradlew build").as_deref(), Some("./gradlew"));
        assert_eq!(program("sh .ideuh/gate.sh").as_deref(), Some("sh"));
    }

    #[test]
    fn reports_missing_and_unprepared_programs() {
        let root = std::env::temp_dir().join(format!("ideuh-preflight-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("vendor/bin")).unwrap();
        git2::Repository::init(&root).unwrap();
        std::fs::write(root.join(".gitignore"), "/vendor/\n").unwrap();
        std::fs::write(root.join("vendor/bin/phpunit"), "").unwrap();
        let gate = |c: &str| Gate::new("tests", c, "");
        assert!(missing_program(&root, &gate("sh -c true")).is_none());
        assert!(missing_program(&root, &gate("commande-qui-n-existe-pas-ideuh x")).is_some());
        assert!(
            missing_program(&root, &gate("bin/absent"))
                .unwrap()
                .contains("n'existe pas")
        );
        // Ignoré par Git sans préparation : signalé ; repris d'office avec un composer.lock.
        assert!(
            missing_program(&root, &gate("vendor/bin/phpunit"))
                .unwrap()
                .contains("worktree.toml")
        );
        std::fs::write(root.join("composer.lock"), "{}").unwrap();
        assert!(missing_program(&root, &gate("vendor/bin/phpunit")).is_none());
        // node_modules : repris d'office tant qu'un verrou npm existe.
        std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
        std::fs::write(root.join("node_modules/.bin/tsc"), "").unwrap();
        std::fs::write(root.join(".gitignore"), "/vendor/\n/node_modules/\n").unwrap();
        assert!(missing_program(&root, &gate("./node_modules/.bin/tsc")).is_some());
        std::fs::write(root.join("package-lock.json"), "{}").unwrap();
        assert!(missing_program(&root, &gate("./node_modules/.bin/tsc")).is_none());
        crate::test_util::remove_dir(root);
    }
}
