//! MCP d'IDEuh : depuis une conversation, Claude construit, lance et mène les graphes de
//! l'orchestrateur, avec tout le contexte de la discussion.
//!
//! `ideuh --mcp` est un serveur MCP (stdio) branché par `--mcp-config` sur les conversations
//! lancées par IDEuh, et seulement elles (pas les agents des tâches). Il relaie chaque appel
//! d'outil à l'IDEuh ouvert par le socket local des hooks (hooks.rs) ; l'application l'exécute
//! avec les fonctions de l'interface, qui se met donc à jour en direct. Lancer un graphe et
//! fusionner le run demandent une confirmation à l'utilisateur, sauf avec le bypass des
//! permissions : le cœur les valide alors seul et l'interface le signale (core/question.rs).

use crate::core::question::{ASK_TIMEOUT, Answer, Question, ask};
use crate::core::{Core, ProjectEvent};
use crate::disk::ProjectEntry;
use crate::platform::net::UnixStream;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::assistants::AssistantId;
use crate::error::{Error, Result, blocking};
use crate::integration::RunInfo;
use crate::orchestrator::{
    GraphConfig, GraphNode, NodeEdit, NodeWarning, PlannedTask, VerifyMode, load_graph, read_only_dirs,
    read_only_warning, save_held, validate,
};
use crate::orchestrator::{GraphStatus, NodeState, store};
use crate::platform::Slash;
use crate::reviewer::{Finding, Review};
use crate::scheduler::{FixRequest, NodeAction};
use crate::tasks::{open_db, sql};

/// Projet de la conversation, passé au serveur par la configuration MCP.
const PROJECT_ENV: &str = "IDEUH_PROJECT";
/// Attente maximale de `graph_wait`.
const WAIT_MAX: u64 = 15 * 60;
/// Sorties des nœuds (rapports) au-delà : tronquées dans `graph_get`.
const OUTPUT_CHARS: usize = 6_000;
/// Dernières lignes de la sortie d'une vérification en échec, dans `run_status`.
const GATE_LINES: usize = 60;

// ---------------------------------------------------------------------------
// Configuration passée aux conversations
// ---------------------------------------------------------------------------

/// Serveur `ideuh` à brancher sur une conversation du projet, sur le socket de cette instance ;
/// chaque assistant l'écrit à sa façon ([`crate::assistants::Assistant::mcp_args`]). Dans une
/// AppImage, ses bibliothèques lui sont rendues : ce serveur est le binaire d'IDEuh.
pub(crate) fn conversation_server(core: &Core, root: &Path) -> Option<Value> {
    let socket = core.hook_socket()?;
    let exe = std::env::current_exe().ok()?;
    let libs = std::env::var_os("APPDIR").and_then(|_| std::env::var("LD_LIBRARY_PATH").ok());
    Some(server_of(&exe, root, &socket.0, libs))
}

/// Description du serveur, sans l'application ni l'environnement (figée par contracts).
/// `libs` : `LD_LIBRARY_PATH` à rendre au serveur (AppImage).
pub(crate) fn server_of(exe: &Path, root: &Path, socket: &Path, libs: Option<String>) -> Value {
    let mut env = json!({
        PROJECT_ENV: root.slash(),
        crate::hooks::SOCKET_ENV: socket.to_string_lossy(),
    });
    if let Some(libs) = libs {
        env["LD_LIBRARY_PATH"] = json!(libs);
    }
    json!({ "type": "stdio", "command": exe, "args": ["--mcp"], "env": env })
}

// ---------------------------------------------------------------------------
// Serveur stdio (`ideuh --mcp`)
// ---------------------------------------------------------------------------

const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

fn instructions() -> String {
    format!(
        "Outils de l'orchestrateur d'IDEuh, l'éditeur de l'utilisateur. Un graphe \
découpe un objectif en nœuds exécutés par des agents en parallèle, chacun dans sa branche et son \
worktree ; le travail terminé est fusionné une tâche à la fois dans une branche d'intégration (le \
run), vérifié, puis fusionné dans la branche de l'utilisateur à la fin.

Plusieurs projets peuvent être ouverts (onglets ou fenêtres d'IDEuh) : par défaut les outils \
visent celui de cette conversation ou du dossier courant ; project_list les liste, et le paramètre \
`project` de chaque outil en vise un autre.

Quand l'utilisateur te demande d'orchestrer un travail :
1. Explore le dépôt si besoin, puis crée un brouillon (graph_create) avec tous les nœuds. Il \
s'ouvre dans l'éditeur de graphe de l'utilisateur. Corrige les problèmes renvoyés (`errors`) avec \
graph_update_nodes jusqu'à ce qu'il n'y en ait plus, et présente le plan en quelques lignes.
2. Lance-le (graph_run) : sauf bypass des permissions actif dans IDEuh, l'utilisateur confirme le \
lancement dans IDEuh ; en bypass, le graphe part sans confirmation (IDEuh le signale à \
l'utilisateur), donc assure-toi d'abord que l'utilisateur a validé le plan dans la conversation. \
Un refus n'est pas une erreur à contourner, demande-lui ce qu'il veut changer.
3. Suis l'avancement avec graph_wait (il rend la main quand un nœud attend une décision, quand le \
graphe s'arrête, ou au bout du délai). Rappelle-le avec `since` = le `cursor` de la réponse \
précédente : il ne revient alors que pour une décision nouvelle (`new: true` dans `decisions`) ou \
un arrêt survenu depuis, jamais pour une décision déjà vue (une montée à valider que tu as laissée \
en attente, par exemple). Un nœud `blocked` ou `failed` : lis son `message`, sa relecture \
(`review.findings`, points numérotés à partir de 1 : champ `number`) ou son journal (node_log), \
puis node_fix (corriger des points, en écarter d'autres avec une raison, consigne libre ; `fix` et \
`dismiss` prennent ces numéros, 0 est refusé), node_instruct (consigne à l'agent d'un nœud agent \
arrêté) ou node_action (retry, done, skip ; cancel_climb sur une montée à valider dont tu ne veux pas). N'écarte un point de relecture que s'il est vraiment \
faux ou hors sujet, et dis-le à l'utilisateur.
4. Graphe terminé : résume ce qui a été fait, puis propose la fusion (run_merge). Sauf bypass des \
permissions actif, l'utilisateur la confirme dans IDEuh ; en bypass, IDEuh la mène sans aucune \
confirmation : ne lance run_merge qu'après l'accord explicite de l'utilisateur dans la conversation.

Disque : disk_usage dit ce que pèse chaque projet et ce qui est récupérable ; propose alors un \
nettoyage (disk_cleanup), que l'utilisateur confirme dans IDEuh.

Suivi hors du dépôt (tâches, saisies de temps, tickets, notes, messages dans un outil externe) : il \
revient à toi seule, une seule fois, après la fusion. Les agents d'un graphe ne le font pas, même si \
les consignes globales de l'utilisateur le demandent, sauf si la consigne de leur nœud le demande \
explicitement.

Réponses allégées : graph_create, graph_update, graph_update_nodes et graph_get renvoient un résumé du graphe (réglages, état, message, problèmes du plan et, pour chaque nœud, id, titre, kind, état, message, dépendances, modèle, effort, palier) : ni consigne ni sortie. Pour la consigne ou la sortie d'un nœud, graph_get avec `nodeIds` (détail complet de ces nœuds) ; `detail: full` renvoie tout. graph_get garde les relectures en attente de décision, points numérotés. run_status ne montre la sortie que des vérifications en échec (60 dernières lignes) ; `full: true` montre toute la sortie.

Déroulé d'un graphe (`config.verify`, `final` pour les nouveaux graphes) : chaque agent code et \
lance ses propres tests ciblés (`checks` de son nœud), jamais la suite complète ; puis la relecture \
et la relecture de sécurité, en parallèle ; puis une seule vérification finale avec toute la suite, \
que IDEuh ajoute lui-même à la fin ; puis la fusion. Aucune vérification intermédiaire, quelle que \
soit la taille du graphe : ne mets ni nœud `test` ni nœud `check`. Avec `each`, IDEuh vérifie chaque \
nœud puis l'état intégré.

Relecture de sécurité (`config.securityReview`) : quand le travail touche à des accès, des données \
personnelles, du réseau, des fichiers reçus ou des commandes, propose-la à l'utilisateur ; ne \
l'active jamais d'office.

Règles de découpage (les mêmes que celles du Planner d'IDEuh) :
{}

Un nœud s'ajoute, se modifie et se supprime (graph_update_nodes) tant qu'il n'a pas démarré, que \
le graphe soit en brouillon, en pause ou en cours : inutile de le mettre en pause pour cela. Sur un \
graphe qui tourne, un nœud ajouté sans dépendance en attente part aussitôt (donne sa consigne \
complète d'emblée), et une modification qui rendrait le plan invalide est refusée en entier. Pour \
relire ou ajuster la suite après une étape, pose un point de pause sur son nœud (node_pause_after) : \
le graphe se met en pause quand il se termine. Un nœud démarré ne se supprime plus. Sur un nœud \
démarré mais arrêté (nœud ni en cours (running, \
verifying, repairing, reviewing, queued, integrating), ni intégré (merged)), seuls `model`, \
`effort` et `tier` changent, pour son prochain démarrage (retry ou reprise, session conservée) ; \
le reste (goal, checks, paths, depends…) est ignoré et signalé dans `warnings`, et un paramètre \
ou un champ inconnu est refusé. Un nœud relayé (escalated : il a buté, son relais reprend la tâche) \
ne change plus du tout : modifie le relais, dont l'identifiant est dans `warnings`. Modèles et \
coût : chaque nœud tourne sous l'assistant du graphe (config.executor : \
claude, codex ou local) ou le sien (`executor`). Quand le graphe escalade (config.escalate, \
d'office pour les nouveaux graphes), laisse `model` vide : le nœud démarre au premier palier de \
l'échelle de son assistant (project_config_get > assistants.ladders : modèle et effort de \
raisonnement par palier), et s'il bute après ses réparations, IDEuh greffe un nœud relais sur \
le palier suivant (même tâche, même session) ; la dernière montée attend l'accord de \
l'utilisateur. `tier` fait démarrer plus haut une tâche vraiment difficile (architecture, bug \
retors) ; garde le bas de l'échelle pour ce qui lit beaucoup et décide peu (explorations, \
modifications mécaniques, tests). Un `model` (alias `opus`, `sonnet`, `haiku` ou identifiant \
complet), avec au besoin son `effort` (low, medium, high, xhigh, max), fixe le nœud : il \
n'escalade plus. Ne choisis jamais le modèle le plus cher par défaut : le quota de l'utilisateur \
en dépend. Un agent arrêté sur un mauvais chemin : node_action stop (tout de suite), \
puis reset (nouveau worktree depuis l'état intégré, tentatives remises à zéro) ou retry. Pour \
tout reprendre : graph_cancel ou graph_delete avec cleanup (worktrees et branches agent/* \
supprimés) et run_abandon (branche d'intégration ideuh/run-* supprimée).

Configuration du projet (project_config_get pour la lire, project_config_set pour l'écrire, \
avant de lancer un graphe) :
- `.ideuh/gates.toml` : vérifications lancées dans le worktree de chaque tâche après le tour de \
son agent, et sur le run. Tables `[[gate]]` : name, command (sh -c, avec CI=1), dir (sous-dossier, \
vide = racine), timeout (secondes, 900), idle_timeout (facultatif : secondes sans aucune \
sortie avant arrêt), kill_grace (secondes entre SIGTERM et SIGKILL, 10), enabled, baseline (true : les échecs déjà présents sur \
la base du run sont tolérés, seuls les nouveaux comptent), junit (rapport JUnit écrit par la \
commande, relatif à dir, pour comparer test par test), resources (ressources de la machine que \
la gate prend, ex. [\"gpu\"]) et machine_exclusive (true : aucune autre gate sur la machine pendant \
celle-ci, pour une mesure de performances). Les ressources sont partagées par tous les graphes, \
worktrees, projets et instances d'IDEuh : une gate attend les siennes (sans entamer son timeout). \
Tables `[resources.<nom>]` : capacity (gates simultanées, 1 par défaut ; entre projets, la plus \
petite s'applique). Déclare-les pour tout ce qui ne supporte pas deux exécutions à la fois (rendu \
GPU, port fixe, appareil). Sans fichier, IDEuh les détecte \
(package.json, Cargo.toml, composer.json, phpunit.xml…).
- `.ideuh/worktree.toml`, table `[worktree]` : préparation d'un worktree neuf (qui n'a que les \
fichiers suivis par Git) : setup (commande à la création : composer install, npm ci…), copy \
(fichiers copiés du projet : .env…), hardlink (dossiers repris en liens physiques : vendor, \
public/build… ; un lien symbolique ne suffit pas pour l'autoload de Composer), sparse_exclude \
(gros dossiers versionnés non extraits dans les worktrees de tâche, sauf si les paths du nœud les \
touchent), env (variables d'environnement des agents, gates et setup), timeout. Sans fichier : node_modules et vendor sont \
repris tant que leur fichier de verrou est identique.
- Variables dans les commandes des gates, setup et env : {{worktree}}, {{slug}}, {{task_id}}, {{root}} \
(aussi IDEUH_WORKTREE, IDEUH_SLUG…). Isolez les ressources partagées : une base de données par \
worktree (`DB_DATABASE = \"app_wt_{{slug}}\"`), sinon les agents en parallèle se marchent dessus.
- `.ideuh/run.toml` : configurations d'exécution de l'utilisateur ([[config]] name, command, cwd, \
env) ; sans rapport avec les graphes.
Dossiers en lecture seule (`readOnlyPaths`, dans config ou sur un nœud, cumulés) : code d'un autre \
projet, documentation, qu'un agent doit consulter sans jamais le modifier (par exemple l'audit d'un \
projet voisin). Chemins absolus ou `~/…`, existants (un dossier absent est refusé). Les agents \
Claude les reçoivent en lecture seule ; Codex ne dispose pas de cette option, son bac à sable workspace-write n'écrit que dans le worktree (protection réelle en autonomie auto). Seule l'autonomie « auto » garantit la lecture seule, hors Windows (pas de bac à sable de Claude Code sous Windows natif) : en « bypass », en « edits » ou sous Windows, IDEuh le signale dans `warnings` sans l'empêcher.
Avant le lancement, IDEuh vérifie le bac à sable de l'autonomie auto et l'existence des commandes \
des gates (y compris dans les worktrees) ; une gate qui ne peut pas tourner (code 126/127) \
bloque le nœud au lieu d'envoyer l'agent en réparation.",
        crate::orchestrator::planner::graph_rules(VerifyMode::Final)
    )
}

/// Assistants qu'un graphe ou un nœud peut choisir : les intégrés et ceux des réglages.
fn executors() -> Vec<String> {
    crate::assistants::AssistantRegistry::shared()
        .iter()
        .filter(|a| a.problem().is_none())
        .map(|a| a.id().to_string())
        .collect()
}

fn node_schema() -> Value {
    json!({
        "type": "object",
        "description": "Nœud du graphe. À la création, `id` et `title` sont obligatoires ; à la modification d'un nœud existant, seuls les champs donnés changent.",
        "properties": {
            "id": { "type": "string", "description": "Identifiant court et stable (t1, t2…)." },
            "title": { "type": "string" },
            "goal": { "type": "string", "description": "Consigne complète et autonome pour l'agent (ou la question d'un nœud explore, le message d'un notify, l'action d'un human)." },
            "kind": { "type": "string", "enum": ["agent", "shell", "human", "approval", "check", "test", "review", "security", "explore", "notify", "shutdown"], "description": "agent par défaut. shutdown éteint la machine de l'utilisateur : seulement s'il l'a demandé." },
            "repo": { "type": "string", "description": "Dépôt où travaille le nœud, relatif à la racine du projet (api, apps/front…) ; vide : le dépôt racine. Obligatoire quand le projet contient plusieurs dépôts (voir project_config_get), sauf pour human, approval, notify et shutdown. paths et locks sont relatifs à ce dépôt." },
            "command": { "type": "string", "description": "Commande d'un nœud shell (ou d'un nœud test, à défaut de checks)." },
            "depends": { "type": "array", "items": { "type": "string" }, "description": "Identifiants des nœuds dont celui-ci a besoin." },
            "paths": { "type": "array", "items": { "type": "string" }, "description": "Fichiers ou motifs (src/lib/**) que la tâche crée ou modifie, relatifs au dépôt du nœud." },
            "locks": { "type": "array", "items": { "type": "object", "properties": {
                "pattern": { "type": "string" },
                "mode": { "type": "string", "enum": ["exclusive", "shared"] }
            }, "required": ["pattern", "mode"] } },
            "acceptance": { "type": "array", "items": { "type": "string" }, "description": "Critères d'acceptation vérifiables." },
            "checks": { "type": "array", "items": { "type": "string" }, "description": "Tests ciblés du nœud, lancés par l'agent lui-même avant de finir (graphe final) ; jamais la suite complète du projet, qui tourne une seule fois dans la vérification finale. Graphe each : vérifications du nœud, rapides." },
            "powerOff": { "type": "object", "description": "Nœud shutdown : quand éteindre, en plus de ses dépendances. Sans heure, l'extinction attend aussi la fin du travail en cours dans IDEuh ; à l'heure dite, les graphes en cours sont mis en pause. Aucun nœud ne peut dépendre d'un shutdown.", "properties": {
                "at": { "type": "string", "description": "Heure locale, 2026-12-31T23:30." },
                "afterMerge": { "type": "boolean", "description": "Une fois le run du graphe fusionné." }
            } },
            "risk": { "type": "string", "enum": ["low", "medium", "high"], "description": "low par défaut." },
            "model": { "type": "string", "description": "Modèle propre au nœud (sinon celui du graphe ou, si le graphe escalade, celui du palier). Un nœud avec son modèle n'escalade pas." },
            "effort": { "type": "string", "description": "Effort de raisonnement propre au nœud (low, medium, high, xhigh, max), avec son modèle à lui. Sans modèle propre, l'effort est celui du palier." },
            "executor": { "type": "string", "enum": executors(), "description": "Assistant de l'agent de ce nœud (sinon celui du graphe). Ne change pas un nœud déjà démarré." },
            "tier": { "type": "integer", "minimum": 0, "description": "Graphe qui escalade : palier de départ dans l'échelle de l'exécuteur (0 = le plus économique, voir project_config_get > assistants.ladders). Jamais le dernier palier, qui attend l'accord de l'utilisateur." },
            "readOnlyPaths": { "type": "array", "items": { "type": "string" }, "description": "Dossiers absolus (ou ~/…) que l'agent du nœud peut lire mais jamais modifier, en plus de ceux du graphe (config.readOnlyPaths) : code d'un autre projet, documentation. Un dossier absent est refusé." }
        },
        "required": ["id"]
    })
}

fn config_schema() -> Value {
    json!({
        "type": "object",
        "description": "Réglages d'exécution (seuls les champs donnés changent).",
        "properties": {
            "agentModel": { "type": "string", "description": "Modèle des agents : alias (opus, sonnet, haiku) ou identifiant complet (claude-opus-5-5…)." },
            "parallelism": { "type": "integer", "minimum": 1, "maximum": 8, "description": "Tâches menées de front." },
            "autonomy": { "type": "string", "enum": ["auto", "edits", "bypass"], "description": "Permissions des agents : auto (mode auto de Claude Code, fichiers limités au worktree ; par défaut), edits (modifications acceptées, commandes soumises à accord), bypass (aucune restriction)." },
            "executor": { "type": "string", "enum": executors(), "description": "Assistant des agents (chaque nœud peut en changer)." },
            "plannerModel": { "type": "string", "description": "Modèle du Planner (replanification) : alias (opus, sonnet, haiku) ou identifiant complet." },
            "plannerExecutor": { "type": "string", "enum": executors(), "description": "Assistant du Planner (replanification)." },
            "escalate": { "type": "boolean", "description": "Escalade : un agent qui bute passe le relais à un nœud greffé sur le palier suivant de l'échelle de modèles (Préférences > Assistants), la dernière montée attend l'accord de l'utilisateur. Laisse le modèle des nœuds vide pour qu'ils commencent au premier palier." },
            "verify": { "type": "string", "enum": ["final", "each"], "description": "Vérifications : final (nouveaux graphes) : chaque agent code et lance ses tests ciblés, jamais la suite complète ; une seule vérification finale avec toute la suite, ajoutée par IDEuh à la fin, aucune vérification intermédiaire ; each : IDEuh vérifie chaque nœud puis l'état intégré." },
            "securityReview": { "type": "boolean", "description": "Relecture de sécurité : au lancement, ajoute un nœud security (/security-review de Claude Code) après les derniers nœuds de code, en parallèle de la relecture, avant la vérification finale. Faux par défaut : à proposer à l'utilisateur quand le travail touche à des accès, des données personnelles, du réseau, des fichiers reçus ou des commandes, sans l'activer d'office." },
            "pauseAt": { "type": "integer", "minimum": 0, "maximum": 100, "description": "Pause automatique à ce pourcentage du quota (Claude ou Codex, selon les assistants du graphe ; 0 = jamais)." },
            "readOnlyPaths": { "type": "array", "items": { "type": "string" }, "description": "Dossiers absolus (ou ~/…) que tous les agents du graphe peuvent lire mais jamais modifier (code d'un autre projet, documentation). Remplace la liste actuelle ; [] la vide. Un dossier absent est refusé." }
        }
    })
}

/// Résultat de `tools/list` (figé par contracts).
pub(crate) fn tools_list() -> Value {
    json!({ "tools": tools() })
}

fn tools() -> Value {
    let graph_id = json!({ "type": "integer", "description": "Identifiant du graphe." });
    let node_id = json!({ "type": "string", "description": "Identifiant du nœud." });
    let tool = |name: &str, description: &str, properties: Value, required: &[&str]| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": { "type": "object", "properties": properties, "required": required },
        })
    };
    let mut list = json!([
        tool(
            "project_list",
            "Projets ouverts dans IDEuh (une ou plusieurs fenêtres) : chemin et nom, à passer en `project` aux autres outils.",
            json!({}),
            &[],
        ),
        tool(
            "graph_list",
            "Graphes du projet : identifiant, titre, état, avancement, coût.",
            json!({}),
            &[]
        ),
        tool(
            "graph_get",
            "Graphe : résumé par défaut (réglages, état, problèmes du plan, et pour chaque nœud : état, message, dépendances, modèle, palier ; ni consigne ni sortie). Les relectures en attente de décision y figurent, points numérotés. `nodeIds` : détail complet (consigne, relecture, sortie) de ces nœuds seulement. `detail: full` : tout, objectif et points écartés compris.",
            json!({
                "graphId": graph_id,
                "detail": { "type": "string", "enum": ["summary", "full"], "description": "summary par défaut." },
                "nodeIds": { "type": "array", "items": { "type": "string" }, "description": "Nœuds dont le détail complet est renvoyé." },
            }),
            &["graphId"],
        ),
        tool(
            "graph_create",
            "Crée un graphe en brouillon (ouvert dans l'éditeur de l'utilisateur) avec ses nœuds. Renvoie un résumé du graphe (sans consignes ni sorties : graph_get avec `nodeIds` pour les lire) et les problèmes du plan à corriger.",
            json!({
                "title": { "type": "string", "description": "Titre court." },
                "objective": { "type": "string", "description": "Objectif du graphe, en quelques phrases." },
                "nodes": { "type": "array", "items": node_schema() },
                "config": config_schema(),
            }),
            &["title", "objective", "nodes"],
        ),
        tool(
            "graph_update_nodes",
            "Ajoute ou modifie des nœuds (par identifiant ; un nœud existant ne change que sur les champs donnés) et en supprime. Un paramètre ou une clé de nœud inconnu est refusé. Permis en brouillon, en pause et pendant que le graphe tourne, sans le mettre en pause : un nœud ajouté démarre dès que ses dépendances sont intégrées. Sur un graphe qui tourne, une modification qui rendrait le plan invalide (cycle, dépendance inconnue…) est refusée en entier, rien n'est enregistré : donne ensemble les nœuds qui dépendent les uns des autres. Nœud pas encore démarré (pending, ready) : tout se modifie, et il se supprime. Nœud démarré : il ne se supprime pas (refusé), et seuls model, effort et tier changent, tant qu'il est arrêté (ni en cours : running, verifying, repairing, reviewing, queued, integrating ; ni merged), et servent à son prochain démarrage (retry, reprise) avec sa session. Nœud relayé (escalated) : rien ne change, son relais (identifiant dans `warnings`) reprend la tâche. Tout ce qui est ignoré est listé dans `warnings` (nœud, champs, raison) : rien n'est appliqué en silence. Renvoie `warnings`, un résumé du graphe (sans consignes ni sorties) et les problèmes du plan.",
            json!({
                "graphId": graph_id,
                "upsert": { "type": "array", "items": node_schema() },
                "remove": { "type": "array", "items": { "type": "string" }, "description": "Nœuds à supprimer (retirés aussi des dépendances des autres)." },
            }),
            &["graphId"],
        ),
        tool(
            "graph_update",
            "Change le titre, l'objectif ou les réglages d'exécution d'un graphe. Renvoie `warnings` (par exemple agentModel ou executor changé alors que l'escalade est active : sans effet sur les nœuds sans model propre) et un résumé du graphe.",
            json!({
                "graphId": graph_id,
                "title": { "type": "string" },
                "objective": { "type": "string" },
                "config": config_schema(),
            }),
            &["graphId"],
        ),
        tool(
            "graph_run",
            "Lance (ou relance après une pause) un graphe sans problème de plan. L'utilisateur confirme dans IDEuh, sauf bypass des permissions actif : le graphe part alors sans confirmation.",
            json!({ "graphId": graph_id }),
            &["graphId"],
        ),
        tool(
            "graph_pause",
            "Met un graphe en pause tout de suite : agents et vérifications en cours arrêtés, sauf l'intégration en cours d'une tâche du graphe, qui se termine (la réponse le dit, et dit si la sortie des vérifications est confirmée), ils reprendront là où ils en étaient (graph_run). À préférer à graph_cancel, qui termine le graphe définitivement.",
            json!({ "graphId": graph_id }),
            &["graphId"],
        ),
        tool(
            "graph_wait",
            "Attend qu'un nœud ait besoin d'une décision (blocked, failed), que le graphe s'arrête (terminé, en pause, annulé) ou que le délai passe, puis renvoie l'état des nœuds, les décisions en attente (`decisions`, avec leur relecture numérotée) et `cursor`. Sans `since`, rend la main tout de suite si un nœud attend déjà une décision ou si le graphe ne tourne plus. Avec `since` (le `cursor` de l'appel précédent), ne rend la main que pour une décision née depuis (`new: true`) ou un arrêt (pause, fin, annulation) survenu depuis : une décision déjà vue ne le réveille plus, elle reste listée avec `new: false`.",
            json!({
                "graphId": graph_id,
                "timeoutSeconds": { "type": "integer", "minimum": 10, "maximum": WAIT_MAX, "description": "Délai maximal (300 par défaut)." },
                "since": { "type": "integer", "minimum": 0, "description": "`cursor` de l'appel précédent (0 ou absent : toutes les décisions sont nouvelles)." },
            }),
            &["graphId"],
        ),
        tool(
            "node_log",
            "Journal de l'agent d'un nœud : outils appelés, messages, fins de tour (les dernières étapes).",
            json!({
                "graphId": graph_id,
                "nodeId": node_id,
                "limit": { "type": "integer", "minimum": 1, "maximum": 300, "description": "Étapes (60 par défaut)." },
            }),
            &["graphId", "nodeId"],
        ),
        tool(
            "node_fix",
            "Nœud arrêté (relecture, vérification, commande, validation…) : un nœud de correction part avec les points choisis et la consigne, puis le nœud se relance. Les points écartés ne seront plus relevés par les relectures suivantes. Les points se désignent par leur numéro dans la relecture (`number`, à partir de 1) ; un numéro hors limites, 0 compris, est refusé. La réponse nomme chaque point traité.",
            json!({
                "graphId": graph_id,
                "nodeId": node_id,
                "fix": { "type": "array", "items": { "type": "integer", "minimum": 1 }, "description": "Numéros (à partir de 1) des points de relecture à corriger." },
                "dismiss": { "type": "array", "items": { "type": "object", "properties": {
                    "number": { "type": "integer", "minimum": 1, "description": "Numéro (à partir de 1) du point." },
                    "reason": { "type": "string" }
                }, "required": ["number", "reason"] }, "description": "Points écartés, avec leur raison." },
                "instruction": { "type": "string", "description": "Consigne libre pour la correction." },
            }),
            &["graphId", "nodeId"],
        ),
        tool(
            "node_instruct",
            "Agent d'un nœud arrêté : il reprend sa session avec cette consigne.",
            json!({ "graphId": graph_id, "nodeId": node_id, "text": { "type": "string" } }),
            &["graphId", "nodeId", "text"],
        ),
        tool(
            "node_action",
            "Action sur un nœud : stop (arrête tout de suite l'agent en cours ; le nœud attend ensuite une décision), et sur un nœud arrêté : retry (nouvelle série de tentatives, l'agent reprend sa session), reset (repartir de zéro : worktree recréé depuis l'état intégré, tentatives remises à 0), done (fait ou validé à la main : le travail d'un nœud agent part aussitôt à l'intégration dans le run, graphe en pause ou non), skip (ignoré, ses dépendants partent), reject (refusé, ses dépendants restent bloqués), cancel_climb (sur un relais « montée à valider » : le retire sans relancer, le nœud précédent reste arrêté en attente de décision). retry et reset sur un nœud retirent aussi ses relais pas encore démarrés (dépendants rebranchés sur lui) ; un relais déjà démarré fait refuser l'action.",
            json!({
                "graphId": graph_id,
                "nodeId": node_id,
                "action": { "type": "string", "enum": ["stop", "retry", "reset", "done", "skip", "reject", "cancel_climb"] },
            }),
            &["graphId", "nodeId", "action"],
        ),
        tool(
            "node_pause_after",
            "Pose (`enabled: true`) ou retire (`false`) un point de pause à la fin d'un nœud, graphe en cours ou non : quand ce nœud se termine (intégré, ignoré, ou arrêté en attente d'une décision), le graphe se met en pause comme avec graph_pause, avant qu'aucun de ses dépendants ne démarre ; graph_run le reprend. Ne sert qu'une fois. Si le nœud se termine pendant une pause manuelle, graph_run pose aussitôt ce point de pause, avant tout démarrage. Sur un nœud déjà arrêté, il attend sa prochaine fin ; si le nœud escalade, son relais en hérite. Refusé sur un graphe terminé et sur un nœud déjà terminé (intégré, ignoré, ou relayé par une montée). Visible dans le résumé du graphe (`pauseAfter`).",
            json!({
                "graphId": graph_id,
                "nodeId": node_id,
                "enabled": { "type": "boolean", "description": "true : poser, false : retirer." },
            }),
            &["graphId", "nodeId", "enabled"],
        ),
        tool(
            "graph_cancel",
            "Annule un graphe définitivement (il ne pourra plus être relancé ; pour arrêter puis reprendre, graph_pause) : les agents en cours sont arrêtés. cleanup : supprime aussi les worktrees et branches agent/* de ses nœuds (travail non intégré perdu).",
            json!({ "graphId": graph_id, "cleanup": { "type": "boolean", "description": "false par défaut." } }),
            &["graphId"],
        ),
        tool(
            "graph_delete",
            "Supprime un graphe (pas en cours d'exécution). cleanup : avec les worktrees et branches agent/* de ses nœuds.",
            json!({ "graphId": graph_id, "cleanup": { "type": "boolean", "description": "false par défaut." } }),
            &["graphId"],
        ),
        tool(
            "run_abandon",
            "Abandonne le run d'intégration ouvert d'un dépôt : sa branche ideuh/run-* et son worktree sont supprimés (les tâches restent). Le prochain graphe repartira de la branche courante.",
            json!({ "repo": { "type": "string", "description": "Dépôt du run (chemin relatif à la racine du projet, ex. api) ; vide : le dépôt racine." } }),
            &[],
        ),
        tool(
            "project_config_get",
            "Configuration du projet pour les graphes : dépôts (champ repo des nœuds), gates retenues (déclarées dans .ideuh/gates.toml, sinon détectées, avec resources et machine_exclusive) et ressources déclarées, préparation des worktrees (.ideuh/worktree.toml), configurations d'exécution (.ideuh/run.toml), et assistants des préférences avec les échelles d'escalade (lecture seule).",
            json!({}),
            &[],
        ),
        tool(
            "project_config_set",
            "Écrit la configuration du projet : gates et resources (remplacent ceux de .ideuh/gates.toml) et/ou worktree (remplace .ideuh/worktree.toml). Renvoie la configuration obtenue.",
            json!({
                "gates": { "type": "array", "items": { "type": "object", "properties": {
                    "name": { "type": "string" },
                    "command": { "type": "string", "description": "Lancée par sh -c ; variables {worktree}, {slug}, {task_id}, {root}." },
                    "dir": { "type": "string", "description": "Sous-dossier du projet (vide = racine)." },
                    "timeout": { "type": "integer", "description": "Secondes (900 par défaut)." },
                    "idle_timeout": { "type": "integer", "description": "Secondes sans aucune sortie avant arrêt (facultatif)." },
                    "kill_grace": { "type": "integer", "description": "Secondes entre SIGTERM et SIGKILL à l'arrêt (10 par défaut)." },
                    "enabled": { "type": "boolean" },
                    "baseline": { "type": "boolean", "description": "Échecs déjà présents sur la base du run tolérés." },
                    "junit": { "type": "string", "description": "Rapport JUnit écrit par la commande (relatif à dir)." },
                    "resources": { "type": "array", "items": { "type": "string" }, "description": "Ressources de la machine prises pendant la gate (ex. gpu)." },
                    "machine_exclusive": { "type": "boolean", "description": "Aucune autre gate sur la machine pendant celle-ci." }
                }, "required": ["name", "command"] } },
                "resources": { "type": "object", "description": "Ressources déclarées, par nom (remplace les tables [resources.*] ; absent : conservées).", "additionalProperties": { "type": "object", "properties": {
                    "capacity": { "type": "integer", "description": "Gates simultanées sur la machine (1 par défaut)." }
                } } },
                "worktree": { "type": "object", "properties": {
                    "setup": { "type": "string" },
                    "copy": { "type": "array", "items": { "type": "string" } },
                    "hardlink": { "type": "array", "items": { "type": "string" } },
                    "sparse_exclude": { "type": "array", "items": { "type": "string" }, "description": "Dossiers versionnés non extraits dans les worktrees de tâche, sauf si les paths du nœud les touchent." },
                    "env": { "type": "object", "additionalProperties": { "type": "string" } },
                    "timeout": { "type": "integer" }
                } },
            }),
            &[],
        ),
        tool(
            "run_status",
            "Run d'intégration ouvert d'un dépôt (un par dépôt du projet) : branche, branche cible, tâches intégrées ou en file, résultats des vérifications (nom, réussite, code, durée), raison qui retient la fusion (`mergeBlocker`) et dernière vérification demandée par run_verify (`verification`). La sortie n'est donnée que pour les vérifications en échec, sur leurs 60 dernières lignes ; `full: true` donne toute la sortie de toutes.",
            json!({
                "repo": { "type": "string", "description": "Dépôt du run (chemin relatif à la racine du projet, ex. api) ; vide : le dépôt racine." },
                "full": { "type": "boolean", "description": "Toute la sortie de toutes les vérifications (false par défaut)." },
            }),
            &[],
        ),
        tool(
            "run_verify",
            "Lance toutes les vérifications activées sur l'état actuel du run ouvert d'un dépôt, sans les relancer si cet état exact les a déjà passées. Rend la main tout de suite : le résultat se lit avec run_status (champ `verification`). À utiliser quand run_merge refuse un run pas entièrement vérifié (nœud final ignoré, run partagé par plusieurs graphes, tâche intégrée sans vérification).",
            json!({
                "repo": { "type": "string", "description": "Dépôt du run (chemin relatif à la racine du projet, ex. api) ; vide : le dépôt racine." }
            }),
            &[],
        ),
        tool(
            "run_merge",
            "Fusionne le run dans la branche de l'utilisateur, après sa confirmation dans IDEuh, sauf bypass des permissions actif : la fusion part alors sans confirmation, n'appelle donc cet outil qu'après l'accord de l'utilisateur dans la conversation (ses modifications locales sur les mêmes fichiers peuvent être mises de côté puis remises). Refusée tant qu'un graphe du projet a un nœud actif sur ce dépôt (en cours, en vérification, réparation, relecture, intégration ou file ; un graphe en cours sans nœud actif sur ce dépôt ne bloque rien) : attendre sa fin, ou le mettre en pause (un graphe en pause n'empêche pas la fusion, mais ses nœuds démarrés devront intégrer la nouvelle base). Refusée aussi tant que toutes les vérifications activées n'ont pas réussi sur l'état exact du run : lancer run_verify, puis recommencer.",
            json!({
                "cleanup": { "type": "boolean", "description": "Supprimer ensuite les tâches intégrées (worktrees et branches). Vrai par défaut." },
                "repo": { "type": "string", "description": "Dépôt du run (chemin relatif à la racine du projet, ex. api) ; vide : le dépôt racine." }
            }),
            &[],
        ),
        tool(
            "disk_usage",
            "Poids sur le disque du projet visé, ou de tous les projets connus d'IDEuh (`all`) : poids total, poids de .ideuh/, part récupérable par disk_cleanup, dernier usage et graphes en cours. Les fichiers en liens physiques ne sont comptés qu'une fois. Résultat gardé en cache quelques minutes ; le premier calcul d'un gros projet peut prendre du temps.",
            json!({
                "all": { "type": "boolean", "description": "Tous les projets connus (onglets et projets récents), du plus lourd au plus léger ; false par défaut." },
                "detail": { "type": "boolean", "description": "Ajoute la ventilation de .ideuh/ et la liste des éléments récupérables ; false par défaut." },
                "refresh": { "type": "boolean", "description": "Recalcule sans le cache ; false par défaut." },
            }),
            &[],
        ),
        tool(
            "disk_cleanup",
            "Supprime la part récupérable du projet visé (worktrees de tâches intégrées et de runs fusionnés, builds périmés, worktrees orphelins), jamais celui d'un nœud actif ni un travail non commité. L'utilisateur confirme dans IDEuh, sauf bypass des permissions actif : le nettoyage part alors sans confirmation, n'appelle donc cet outil qu'après l'accord de l'utilisateur dans la conversation (voir disk_usage avec detail).",
            json!({}),
            &[],
        ),
    ]);
    // Chaque outil peut viser un autre projet ouvert que celui du dossier courant.
    for t in list.as_array_mut().into_iter().flatten() {
        if t["name"] != "project_list" {
            t["inputSchema"]["properties"]["project"] = json!({
                "type": "string",
                "description": "Projet visé (chemin ou nom, voir project_list) ; par défaut celui de cette conversation ou du dossier courant."
            });
        }
    }
    list
}

/// Point d'entrée de `ideuh --mcp`.
pub fn serve() {
    let out = std::sync::Arc::new(Mutex::new(std::io::stdout()));
    let send = |out: &Mutex<std::io::Stdout>, msg: Value| {
        let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
        let _ = writeln!(out, "{msg}");
        let _ = out.flush();
    };
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(id) = msg.get("id").cloned() else {
            continue; // notification
        };
        let method = msg["method"].as_str().unwrap_or("");
        let reply = |result: Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });
        match method {
            "initialize" => {
                let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
                let version = PROTOCOL_VERSIONS
                    .iter()
                    .find(|v| **v == asked)
                    .unwrap_or(&PROTOCOL_VERSIONS[0]);
                send(
                    &out,
                    reply(json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "ideuh", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": instructions(),
                    })),
                );
            }
            "ping" => send(&out, reply(json!({}))),
            "tools/list" => {
                crate::settings::load_declarations();
                send(&out, reply(tools_list()));
            }
            "tools/call" => {
                // Un appel peut durer (confirmation, attente) : les autres messages continuent.
                let out = out.clone();
                let params = msg["params"].clone();
                std::thread::spawn(move || {
                    let tool = params["name"].as_str().unwrap_or("").to_string();
                    let args = params.get("arguments").cloned().unwrap_or(json!({}));
                    let (text, is_error) = match relay(&tool, args) {
                        Ok(Value::String(s)) => (s, false),
                        Ok(v) => (serde_json::to_string_pretty(&v).unwrap_or_default(), false),
                        Err(e) => (e, true),
                    };
                    send(
                        &out,
                        json!({ "jsonrpc": "2.0", "id": id, "result": {
                            "content": [{ "type": "text", "text": text }],
                            "isError": is_error,
                        }}),
                    );
                });
            }
            _ => send(
                &out,
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("méthode inconnue : {method}") } }),
            ),
        }
    }
}

/// Transmet un appel d'outil à IDEuh et attend sa réponse.
fn relay(tool: &str, mut args: Value) -> std::result::Result<Value, String> {
    if tool == "project_list" {
        return Ok(json!(
            instances()
                .iter()
                .flat_map(|i| i.roots.iter().map(move |r| json!({
                    "project": r,
                    "name": Path::new(r).file_name().map(|n| n.slash()),
                    "pid": i.pid,
                })))
                .collect::<Vec<_>>()
        ));
    }
    let wanted = args
        .as_object_mut()
        .and_then(|o| o.remove("project"))
        .and_then(|p| p.as_str().map(str::to_string));
    let (socket, root) = target(wanted.as_deref())?;
    let mut stream = UnixStream::connect(socket)
        .map_err(|_| "IDEuh n'est plus ouvert : impossible de joindre l'éditeur".to_string())?;
    let _ = stream.set_read_timeout(Some(ASK_TIMEOUT + Duration::from_secs(60)));
    let request = json!({ "mcp": { "root": root, "tool": tool, "args": args } });
    writeln!(stream, "{request}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| format!("pas de réponse d'IDEuh : {e}"))?;
    let reply: Value = serde_json::from_str(&line).map_err(|_| "réponse d'IDEuh illisible".to_string())?;
    match reply.get("error").and_then(Value::as_str) {
        Some(e) => Err(e.to_string()),
        None => Ok(reply.get("ok").cloned().unwrap_or(Value::Null)),
    }
}

// ---------------------------------------------------------------------------
// IDEuh ouverts : un Claude lancé à part trouve l'éditeur du projet de son dossier
// ---------------------------------------------------------------------------

/// Une instance d'IDEuh ouverte : son socket et ses projets.
#[derive(Debug, Clone, serde::Serialize, Deserialize, PartialEq)]
pub(crate) struct Instance {
    pid: u32,
    socket: String,
    roots: Vec<String>,
}

impl Instance {
    pub(crate) fn new(pid: u32, socket: &Path, roots: &[PathBuf]) -> Self {
        Instance {
            pid,
            socket: socket.slash(),
            roots: roots.iter().map(|r| r.slash()).collect(),
        }
    }
}

pub(crate) fn registry_dir() -> PathBuf {
    crate::platform::runtime_dir().join("ideuh").join("instances")
}

/// Projets ouverts dans cette instance (annonce lue par les serveurs MCP lancés à part).
pub fn announce(core: &Core, roots: &[PathBuf]) {
    let Some(socket) = core.hook_socket() else {
        return;
    };
    let me = Instance::new(std::process::id(), &socket.0, roots);
    write_announcement(&registry_dir(), &me);
}

/// Écrit `<dir>/<pid>.json`, par renommage pour qu'il ne soit jamais lu à moitié.
pub(crate) fn write_announcement(dir: &Path, me: &Instance) {
    let _ = std::fs::create_dir_all(dir);
    let tmp = dir.join(format!(".{}.json", me.pid));
    if std::fs::write(&tmp, serde_json::to_string(me).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(format!("{}.json", me.pid)));
    }
}

/// Fermeture d'IDEuh : l'annonce disparaît.
pub fn withdraw() {
    let _ = std::fs::remove_file(registry_dir().join(format!("{}.json", std::process::id())));
}

/// Instances encore en vie (une annonce restée après un plantage est ignorée et retirée).
fn instances() -> Vec<Instance> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(registry_dir()).into_iter().flatten().flatten() {
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let Ok(i) = serde_json::from_str::<Instance>(&text) else {
            continue;
        };
        if crate::platform::alive(i.pid) && Path::new(&i.socket).exists() {
            out.push(i);
        } else {
            let _ = std::fs::remove_file(e.path());
        }
    }
    out
}

/// Projet visé par un appel : celui demandé (chemin ou nom), sinon celui de la conversation
/// lancée par IDEuh, sinon celui qui contient le dossier courant. Quand plusieurs instances
/// l'annoncent, celle qui tient son bail.
fn target(wanted: Option<&str>) -> std::result::Result<(String, String), String> {
    let conversation = match (std::env::var_os(crate::hooks::SOCKET_ENV), std::env::var(PROJECT_ENV)) {
        (Some(socket), Ok(root)) => Some((socket.slash(), root)),
        _ => None,
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    target_in(&instances(), wanted, conversation, &cwd)
}

/// [`target`] sur une liste d'instances, un environnement et un dossier courant donnés.
fn target_in(
    all: &[Instance],
    wanted: Option<&str>,
    conversation: Option<(String, String)>,
    cwd: &Path,
) -> std::result::Result<(String, String), String> {
    let pairs: Vec<(String, String)> = all
        .iter()
        .flat_map(|i| i.roots.iter().map(|r| (i.socket.clone(), r.clone())))
        .collect();
    // Instance qui tient le bail du projet, parmi celles qui l'annoncent ; sinon celle proposée.
    let leader = |socket: &str, root: &str| -> (String, String) {
        let socket = crate::lease::holder_written(Path::new(root))
            .and_then(|h| all.iter().find(|i| i.pid == h.pid && i.roots.iter().any(|r| r == root)))
            .map_or_else(|| socket.to_string(), |i| i.socket.clone());
        (socket, root.to_string())
    };
    if let Some(w) = wanted.map(str::trim).filter(|w| !w.is_empty()) {
        let w = w.trim_end_matches('/');
        return pairs
            .iter()
            .find(|(_, r)| r == w || Path::new(r).file_name().is_some_and(|n| n.to_string_lossy() == w))
            .map(|(socket, r)| leader(socket, r))
            .ok_or_else(|| no_project(&pairs, &format!("aucun IDEuh ouvert sur « {w} »")));
    }
    if let Some((socket, root)) = conversation {
        return Ok(leader(&socket, &root));
    }
    pairs
        .iter()
        .filter(|(_, r)| cwd.starts_with(r))
        .max_by_key(|(_, r)| r.len())
        .map(|(socket, r)| leader(socket, r))
        .ok_or_else(|| {
            no_project(
                &pairs,
                &format!("aucun IDEuh ouvert sur ce dossier ({})", cwd.display()),
            )
        })
}

fn no_project(pairs: &[(String, String)], why: &str) -> String {
    if pairs.is_empty() {
        return format!("{why} : ouvrez le projet dans IDEuh.");
    }
    let list: Vec<&str> = pairs.iter().map(|(_, r)| r.as_str()).collect();
    format!(
        "{why}. Projets ouverts : {} (paramètre `project` de chaque outil).",
        list.join(", ")
    )
}

/// Arguments de `claude` qui retirent puis ajoutent le serveur (figés par contracts).
pub(crate) const INSTALL_REMOVE_ARGS: [&str; 5] = ["mcp", "remove", "--scope", "user", "ideuh"];

pub(crate) fn install_add_args(program: &str) -> [&str; 8] {
    ["mcp", "add", "--scope", "user", "ideuh", "--", program, "--mcp"]
}

/// Installe le serveur `ideuh` pour Claude, dans tous les dossiers (`claude mcp add --scope
/// user`) : un Claude lancé dans un terminal pilote alors l'IDEuh ouvert sur son projet.
pub async fn mcp_install(core: &Core) -> Result<String> {
    let settings = core.settings.get();
    blocking(move || {
        let program = launcher();
        let claude = crate::assistants::claude::sessions::resolve_claude(&settings.claude.binary);
        let run = |args: &[&str]| {
            let mut cmd = std::process::Command::new(&claude);
            cmd.args(args);
            crate::process::Run::new("claude mcp", Duration::from_secs(60)).finish(cmd)
        };
        // Déjà installé (autre chemin) : remplacé.
        let _ = run(&INSTALL_REMOVE_ARGS);
        let out = run(&install_add_args(&program))?;
        if out.success {
            Ok(program)
        } else {
            Err(Error::msg(format!("claude mcp add : {}", out.stderr.trim())))
        }
    })
    .await
}

/// Commande stable pour relancer IDEuh : `ideuh` du PATH (lien vers l'AppImage installée),
/// sinon l'AppImage elle-même, sinon ce binaire.
fn launcher() -> String {
    if let Some(p) = crate::process::user_path() {
        for dir in std::env::split_paths(&p) {
            let c = dir.join("ideuh");
            if c.is_file() {
                return c.slash();
            }
        }
    }
    std::env::var("APPIMAGE")
        .ok()
        .or_else(|| std::env::current_exe().ok().map(|e| e.slash()))
        .unwrap_or_else(|| "ideuh".into())
}

// ---------------------------------------------------------------------------
// Côté application : exécution des outils
// ---------------------------------------------------------------------------

/// Appel d'outil reçu sur le socket des hooks.
#[derive(Deserialize)]
pub struct Call {
    pub root: String,
    pub tool: String,
    #[serde(default)]
    pub args: Value,
}

/// Exécute l'appel et écrit la réponse sur le socket.
pub fn answer(core: &Core, call: Call, mut stream: UnixStream) {
    let reply = match call_tool(core, &call) {
        Ok(v) => json!({ "ok": v }),
        Err(e) => json!({ "error": e.to_string() }),
    };
    let _ = writeln!(stream, "{reply}");
}

/// Outils qui pilotent l'orchestrateur ou écrivent sa configuration (gates, worktrees) : refusés
/// quand une autre instance tient le bail.
const ORCHESTRATION_TOOLS: [&str; 16] = [
    "project_config_set",
    "graph_create",
    "graph_update",
    "graph_update_nodes",
    "graph_run",
    "graph_pause",
    "graph_cancel",
    "graph_delete",
    "node_fix",
    "node_instruct",
    "node_action",
    "node_pause_after",
    "run_abandon",
    "run_verify",
    "run_merge",
    "disk_cleanup",
];

/// Le bail rendu est à garder le temps de l'appel.
fn ensure_may_call(tool: &str, root: &Path) -> Result<Option<crate::lease::Pin>> {
    ORCHESTRATION_TOOLS
        .contains(&tool)
        .then(|| crate::lease::ensure(root))
        .transpose()
}

fn call_tool(core: &Core, call: &Call) -> Result<Value> {
    let root = crate::guard::check(core, &call.root)?;
    let root = root.as_path();
    let a = &call.args;
    check_tool_args(&call.tool, a)?;
    // Refusé avant tout : ni confirmation demandée à l'utilisateur, ni effet partiel.
    let _lease = ensure_may_call(&call.tool, root)?;
    let graph = || a["graphId"].as_i64().ok_or_else(|| Error::msg("graphId manquant"));
    let node = || {
        a["nodeId"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| Error::msg("nodeId manquant"))
    };
    match call.tool.as_str() {
        "graph_list" => Ok(serde_json::to_value(store::list_graphs(root)?)?),
        "graph_get" => view(root, graph()?, &Detail::of_get(a)?),
        "graph_create" => create(core, root, a),
        "graph_update_nodes" => {
            let id = graph()?;
            let upsert = a["upsert"].as_array().cloned().unwrap_or_default();
            let remove: Vec<String> = serde_json::from_value(a["remove"].clone()).unwrap_or_default();
            let mut warnings = update_nodes(root, id, &upsert, &remove)?;
            warnings.extend(read_only_notice(root, id)?);
            changed(core, root, id);
            with_warnings(view(root, id, &Detail::default())?, warnings)
        }
        "graph_update" => {
            let id = graph()?;
            let mut warnings = update(root, id, a)?;
            warnings.extend(read_only_notice(root, id)?);
            changed(core, root, id);
            with_warnings(view(root, id, &Detail::default())?, warnings)
        }
        "graph_run" => run(core, root, graph()?),
        "graph_pause" => {
            let id = graph()?;
            let stopped = crate::scheduler::pause(root, id)?;
            changed(core, root, id);
            // Une intégration en cours d'une tâche du graphe n'est pas arrêtée par la pause : la
            // réponse ne dit pas « vérifications sorties » tant qu'elle tourne.
            Ok(json!(if !stopped {
                crate::scheduler::with_integration_note(
                    root,
                    id,
                    "Graphe en pause : l'arrêt des vérifications en cours n'est pas confirmé (un gate peut tourner encore), il se poursuit en arrière-plan. Vérifiez avec graph_get avant de reprendre avec graph_run.",
                )
            } else if crate::scheduler::integration_running(root, id) {
                "Graphe en pause : agents arrêtés ; l'intégration en cours d'une tâche du graphe n'est pas arrêtée par la pause et se termine (son résultat sera repris), reprise avec graph_run.".to_string()
            } else {
                "Graphe en pause : agents arrêtés et vérifications sorties, reprise avec graph_run.".to_string()
            }))
        }
        "graph_wait" => wait(
            root,
            graph()?,
            a["timeoutSeconds"].as_u64().unwrap_or(300),
            a["since"].as_i64(),
        ),
        "node_log" => {
            let limit = a["limit"].as_u64().unwrap_or(60).clamp(1, 300) as usize;
            let log = crate::scheduler::node_log(root, graph()?, &node()?, limit)?;
            Ok(json!(
                log.iter()
                    .map(|e| format!("[{}] {}", e.kind, e.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            ))
        }
        "node_fix" => {
            let id = graph()?;
            let node = node()?;
            let current = load_graph(&open_db(root)?, id)?;
            let target = current
                .nodes
                .iter()
                .find(|n| n.id == node)
                .ok_or_else(|| Error::msg(format!("nœud inconnu : {node}")))?;
            let findings = target.review.as_ref().map_or(&[][..], |r| r.findings.as_slice());
            let (request, lines) = fix_request(&target.title, findings, a)?;
            let created = crate::scheduler::fix(
                root,
                id,
                &node,
                &request,
                &core.settings.get().assistants.correction_rungs,
            )?;
            changed(core, root, id);
            let head = match created {
                Some(n) => format!("Nœud de correction « {n} » créé ; le nœud se relancera après lui."),
                None if target.kind.is_review() && target.review.is_some() => {
                    let titles: Vec<&str> = request
                        .dismiss
                        .iter()
                        .filter_map(|(i, _)| findings.get(*i).map(|f| f.title.as_str()))
                        .collect();
                    format!("Relecture validée ; points écartés : {}.", titles.join(", "))
                }
                None => "Points écartés ; le nœud se relance.".to_string(),
            };
            Ok(json!(std::iter::once(head).chain(lines).collect::<Vec<_>>().join("\n")))
        }
        "node_instruct" => {
            let id = graph()?;
            crate::scheduler::instruct(root, id, &node()?, a["text"].as_str().unwrap_or(""))?;
            changed(core, root, id);
            Ok(json!("Consigne transmise : l'agent reprend sa session avec."))
        }
        "node_action" => {
            let id = graph()?;
            let name = a["action"].as_str().unwrap_or("");
            if name == "stop" {
                let stopped = crate::scheduler::stop_node(root, id, &node()?)?;
                changed(core, root, id);
                return Ok(json!(if stopped {
                    "Agent arrêté : le nœud attend une décision (retry, reset, skip…)."
                } else {
                    "Aucun agent en cours sur ce nœud."
                }));
            }
            let action = NodeAction::parse(name).ok_or_else(|| {
                Error::msg("action inconnue (stop, retry, reset, done, skip, reject ou cancel_climb)")
            })?;
            let queued = crate::scheduler::node_action(root, id, &node()?, action)?;
            if queued {
                crate::scheduler::start_integration(core, root, id, &node()?);
            }
            changed(core, root, id);
            Ok(json!(match (action, queued) {
                (NodeAction::Done, true) => {
                    "Nœud : done. Travail commité et mis dans la file d'intégration du run : le nœud est « integrating », puis « merged » une fois fusionné (ou « blocked » en cas de conflit), même graphe en pause.".to_string()
                }
                _ => format!("Nœud : {}.", action.as_str()),
            }))
        }
        "node_pause_after" => {
            let (id, node) = (graph()?, node()?);
            let enabled = a["enabled"]
                .as_bool()
                .ok_or_else(|| Error::msg("enabled manquant (true ou false)"))?;
            crate::scheduler::pause_point::set(root, id, &node, enabled)?;
            crate::scheduler::pause_point::emit(core, root, id, &node, enabled);
            Ok(json!(if enabled {
                format!("Point de pause posé : le graphe se mettra en pause à la fin de « {node} ».")
            } else {
                format!("Point de pause retiré de « {node} ».")
            }))
        }
        "graph_cancel" => {
            let id = graph()?;
            let stopped = crate::scheduler::cancel(root, id, a["cleanup"].as_bool().unwrap_or(false))?;
            changed(core, root, id);
            Ok(json!(if stopped {
                "Graphe annulé : agents arrêtés et vérifications sorties."
            } else {
                "Graphe annulé, mais l'arrêt des vérifications en cours n'est pas confirmé (un gate peut tourner encore)."
            }))
        }
        "graph_delete" => {
            let id = graph()?;
            crate::orchestrator::store::delete(root, id, a["cleanup"].as_bool().unwrap_or(false))?;
            changed(core, root, id);
            Ok(json!("Graphe supprimé."))
        }
        "run_abandon" => {
            crate::integration::abandon(root, a["repo"].as_str().unwrap_or_default())?;
            crate::tabs::emit_project(core, root, ProjectEvent::TasksQueue);
            Ok(json!("Run abandonné : branche et worktree d'intégration supprimés."))
        }
        "project_config_get" => project_view(core, root),
        "project_config_set" => {
            set_gates(root, a)?;
            if let Some(w) = a.get("worktree").filter(|w| !w.is_null()) {
                let config: crate::tasks::setup::WorktreeConfig =
                    serde_json::from_value(w.clone()).map_err(|e| Error::msg(format!("worktree : {e}")))?;
                crate::tasks::setup::save(root, &config)?;
            }
            project_view(core, root)
        }
        "run_status" => match crate::integration::run_info(root, a["repo"].as_str().unwrap_or_default())? {
            Some(run) => {
                let repo = run.repo.clone();
                let mut view = run_view(run, a["full"].as_bool().unwrap_or(false))?;
                view["mergeBlocker"] = json!(crate::integration::merge_blocker(root, &repo)?);
                view["verification"] = json!(crate::integration::run_verification(root, &repo));
                Ok(view)
            }
            None => Ok(json!("Aucun run ouvert : rien n'a encore été intégré.")),
        },
        "run_verify" => {
            crate::integration::spawn_verify(core, root, a["repo"].as_str().unwrap_or_default())?;
            Ok(json!(
                "Vérification du run lancée : son résultat est dans run_status, champ `verification`."
            ))
        }
        "run_merge" => merge(
            core,
            root,
            a["repo"].as_str().unwrap_or_default(),
            a["cleanup"].as_bool().unwrap_or(true),
        ),
        "disk_usage" => disk_usage(core, root, a),
        "disk_cleanup" => disk_cleanup(core, root),
        other => Err(Error::msg(format!("outil inconnu : {other}"))),
    }
}

/// Attente maximale d'un `disk_usage` sur tous les projets : au-delà, ce qui calcule encore est
/// rendu sans poids, marqué `computing`, et `partial` est vrai.
const DISK_ALL_WAIT: Duration = Duration::from_secs(15);

/// Poids des projets (disk_usage) : celui visé, ou tous les projets connus (`all`).
fn disk_usage(core: &Core, root: &Path, a: &Value) -> Result<Value> {
    let flag = |key: &str| a[key].as_bool().unwrap_or(false);
    let entries: Vec<ProjectEntry> = if flag("all") {
        disk_usage_all(core, flag("refresh"))
    } else {
        let report = crate::disk::measure(root, flag("refresh"));
        vec![ProjectEntry {
            root: report.root.clone(),
            name: report.name.clone(),
            report: Some(report),
            computing: false,
        }]
    };
    let partial = entries.iter().any(|e| e.computing);
    let mut sized: Vec<&ProjectEntry> = entries.iter().filter(|e| e.report.is_some()).collect();
    sized.sort_by_key(|e| std::cmp::Reverse(e.report.as_ref().map_or(0, |r| r.total)));
    let total: u64 = sized.iter().filter_map(|e| e.report.as_ref()).map(|r| r.total).sum();
    let recoverable: u64 = sized
        .iter()
        .filter_map(|e| e.report.as_ref())
        .map(|r| r.recoverable_bytes)
        .sum();
    let mut projects: Vec<Value> = sized
        .iter()
        .filter_map(|e| Some((e, e.report.as_deref()?)))
        .map(|(e, r)| {
            let mut view = disk_view(r, flag("detail"));
            if e.computing {
                // Poids connu, mais un nouveau calcul est en cours : valeur d'avant.
                view["computing"] = json!(true);
                view["note"] = json!("Poids en cours de mise à jour : valeurs du calcul précédent.");
            }
            view
        })
        .collect();
    projects.extend(
        entries
            .iter()
            .filter(|e| e.report.is_none())
            .map(|e| json!({ "project": e.root, "name": e.name, "computing": e.computing })),
    );
    Ok(json!({
        "total": crate::disk::human(total),
        "recoverable": crate::disk::human(recoverable),
        "partial": partial,
        "projects": projects,
    }))
}

/// Tous les projets connus, sans attendre plus que [`DISK_ALL_WAIT`] : le cache sert, et les
/// calculs manquants tournent en arrière-plan (voir `disk::overview`).
fn disk_usage_all(core: &Core, refresh: bool) -> Vec<ProjectEntry> {
    let deadline = Instant::now() + DISK_ALL_WAIT;
    let mut entries = crate::disk::overview(core, refresh).projects;
    while entries.iter().any(|e| e.computing) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        entries = crate::disk::overview(core, false).projects;
    }
    entries
}

/// Un projet pour Claude : tailles lisibles, ventilation et éléments seulement avec `detail`.
fn disk_view(r: &crate::disk::ProjectDisk, detail: bool) -> Value {
    let size = crate::disk::human;
    let graphs: Vec<String> = r
        .running_graphs
        .iter()
        .map(|g| format!("#{} « {} » ({} nœud(s) actif(s))", g.id, g.title, g.active_nodes))
        .collect();
    let mut out = json!({
        "project": r.root,
        "total": size(r.total),
        "totalBytes": r.total,
        "ideuh": size(r.ideuh.total),
        "recoverable": size(r.recoverable_bytes),
        "recoverableBytes": r.recoverable_bytes,
        "lastUsed": r.last_used.and_then(|t| chrono::DateTime::from_timestamp(t, 0)).map(|t| t.to_rfc3339()),
        "runningGraphs": graphs,
        "warning": r.warning,
    });
    if detail {
        let i = &r.ideuh;
        out["breakdown"] = json!({
            "taskWorktrees": size(i.task_worktrees),
            "integrationWorktrees": size(i.integration_worktrees),
            "targets": size(i.targets),
            "dependencies": size(i.dependencies),
            "database": size(i.database),
            "reports": size(i.reports),
            "media": size(i.media),
            "conversations": size(i.conversations),
            "other": size(i.other),
        });
        out["items"] = r
            .recoverable
            .iter()
            .map(|x| json!({ "kind": x.kind, "path": x.label, "size": size(x.bytes) }))
            .collect();
    }
    prune(out)
}

/// Nettoyage confirmé par l'utilisateur : seuls les éléments annoncés sont supprimés, et
/// seulement s'ils sont toujours récupérables au moment de le faire.
fn disk_cleanup(core: &Core, root: &Path) -> Result<Value> {
    let report = crate::disk::measure(root, true);
    if let Some(warning) = &report.warning {
        return Err(Error::msg(format!("nettoyage impossible : {warning}")));
    }
    if report.recoverable.is_empty() {
        return Ok(json!("Rien à nettoyer dans ce projet."));
    }
    let question = Question::Cleanup {
        project: report.name.clone(),
        count: report.recoverable.len(),
        size: crate::disk::human(report.recoverable_bytes),
        items: report.recoverable.iter().map(|r| r.label.clone()).collect(),
    };
    match ask(core, root, &question, Instant::now() + ASK_TIMEOUT)? {
        Answer::Refused => return Err(Error::msg("nettoyage refusé par l'utilisateur dans IDEuh")),
        Answer::Auto => crate::tabs::emit_project(core, root, ProjectEvent::McpAuto(question)),
        Answer::Accepted => {}
    }
    let approved: Vec<String> = report.recoverable.iter().map(|r| r.path.clone()).collect();
    let done = crate::disk::cleanup(root, &approved)?;
    crate::tabs::emit_project(core, root, ProjectEvent::TasksQueue);
    Ok(prune(json!({
        "freed": crate::disk::human(done.freed),
        "removed": done.removed,
        "kept": done.kept,
    })))
}

/// Paramètres de `node_fix`. Les numéros (à partir de 1, comme `number` dans la relecture) sont
/// convertis en indices internes ; renvoie aussi, pour chaque point traité, sa ligne de réponse.
fn fix_request(node: &str, findings: &[Finding], a: &Value) -> Result<(FixRequest, Vec<String>)> {
    let number = |v: &Value| -> Result<usize> {
        let n = v
            .as_i64()
            .ok_or_else(|| Error::msg(format!("numéro de point invalide : {v}")))?;
        match usize::try_from(n) {
            Ok(n) if (1..=findings.len()).contains(&n) => Ok(n - 1),
            _ if findings.is_empty() => Err(Error::msg(format!(
                "« {node} » n'a pas de relecture : aucun point à numéroter"
            ))),
            _ => Err(Error::msg(format!(
                "point n°{n} hors limites : la relecture de « {node} » a {} points, numérotés 1 à {}",
                findings.len(),
                findings.len()
            ))),
        }
    };
    let list = |key: &str| -> Result<&[Value]> {
        match &a[key] {
            Value::Null => Ok(&[]),
            Value::Array(items) => Ok(items),
            _ => Err(Error::msg(format!("« {key} » : liste de numéros attendue"))),
        }
    };
    let mut fix: Vec<usize> = Vec::new();
    for v in list("fix")? {
        let i = number(v)?;
        if !fix.contains(&i) {
            fix.push(i);
        }
    }
    let mut dismiss: Vec<(usize, String)> = Vec::new();
    for d in list("dismiss")? {
        let i = number(&d["number"])?;
        let reason = d["reason"]
            .as_str()
            .ok_or_else(|| Error::msg(format!("point n°{} : raison manquante", i + 1)))?;
        if dismiss.iter().any(|(j, _)| *j == i) {
            return Err(Error::msg(format!(
                "point n°{} écarté deux fois : une seule raison par point",
                i + 1
            )));
        }
        dismiss.push((i, reason.trim().to_string()));
    }
    if let Some((i, _)) = dismiss.iter().find(|(i, _)| fix.contains(i)) {
        return Err(Error::msg(format!("point n°{} à la fois corrigé et écarté", i + 1)));
    }
    let mut lines: Vec<String> = fix
        .iter()
        .map(|i| format!("- point n°{} « {} » : corrigé", i + 1, findings[*i].title))
        .collect();
    lines.extend(
        dismiss
            .iter()
            .map(|(i, reason)| format!("- point n°{} « {} » : écarté ({reason})", i + 1, findings[*i].title)),
    );
    let request = FixRequest {
        findings: fix,
        dismiss,
        instruction: a["instruction"].as_str().unwrap_or("").to_string(),
    };
    Ok((request, lines))
}

fn changed(core: &Core, root: &Path, id: i64) {
    crate::scheduler::emit_changed(core, root, id);
}

/// Niveau de détail d'un graphe renvoyé à Claude : par défaut le résumé, sans consignes ni sorties.
#[derive(Default)]
struct Detail {
    /// Tous les nœuds en entier, objectif et points écartés compris.
    full: bool,
    /// Nœuds dont le détail complet est renvoyé (`nodeIds`).
    nodes: Vec<String>,
    /// Relectures des nœuds en attente de décision, points numérotés.
    reviews: bool,
}

impl Detail {
    /// Paramètres `detail` et `nodeIds` de graph_get : résumé, relectures en attente comprises.
    fn of_get(a: &Value) -> Result<Self> {
        let full = match a["detail"].as_str() {
            None | Some("summary") => false,
            Some("full") => true,
            Some(other) => return Err(Error::msg(format!("detail inconnu : {other} (summary ou full)"))),
        };
        let nodes = match &a["nodeIds"] {
            Value::Null => vec![],
            v => serde_json::from_value(v.clone())
                .map_err(|_| Error::msg("« nodeIds » : liste d'identifiants de nœuds attendue"))?,
        };
        Ok(Self {
            full,
            nodes,
            reviews: true,
        })
    }
}

/// Graphe lisible par Claude : champs vides omis, selon `detail` (résumé par défaut).
fn view(root: &Path, id: i64, detail: &Detail) -> Result<Value> {
    crate::scheduler::recover(root)?;
    let graph = store::load_live(root, id)?;
    if let Some(missing) = detail.nodes.iter().find(|n| !graph.nodes.iter().any(|g| g.id == **n)) {
        return Err(Error::msg(format!("nœud inconnu : {missing}")));
    }
    let errors = if graph.status.may_be_invalid() {
        validate(&store::plan_of(&graph), root, &crate::repos::ids(root))
    } else {
        vec![]
    };
    let nodes: Vec<Value> = graph
        .nodes
        .iter()
        .map(|n| {
            if detail.full || detail.nodes.contains(&n.id) {
                full_node(n)
            } else {
                node_summary(n, detail.reviews)
            }
        })
        .collect();
    let mut out = json!({
        "id": graph.id,
        "title": graph.title,
        "status": graph.status,
        "message": graph.message,
        "config": graph.config,
        "errors": errors,
        "nodes": nodes,
    });
    if detail.full {
        out["objective"] = json!(graph.objective);
        out["dismissed"] = json!(graph.dismissed);
    }
    Ok(prune(out))
}

/// Nœud en résumé : de quoi suivre le plan, sans consigne ni sortie. La relecture n'y figure que
/// si `reviews` et que le nœud attend une décision.
fn node_summary(n: &GraphNode, reviews: bool) -> Value {
    let pending = matches!(n.state, NodeState::Blocked | NodeState::Failed);
    let review = n.review.as_ref().filter(|_| reviews && pending).map(review_view);
    prune(json!({
        "id": n.id,
        "title": n.title,
        "kind": n.kind,
        "state": n.state,
        "message": n.message,
        "depends": n.depends,
        "repo": n.repo,
        "model": n.model,
        "effort": n.effort,
        "tier": n.tier,
        "executor": n.executor,
        "pauseAfter": n.pause_after.then_some(true),
        "review": review,
    }))
}

/// Nœud en entier : consigne, sortie (tronquée si très longue) et relecture numérotée.
fn full_node(n: &GraphNode) -> Value {
    let mut v = serde_json::to_value(n).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        for k in ["x", "y", "taskId"] {
            o.remove(k);
        }
        if let Some(text) = &n.output
            && text.chars().count() > OUTPUT_CHARS
        {
            let cut: String = text.chars().take(OUTPUT_CHARS).collect();
            o.insert("output".into(), json!(format!("{cut}\n[… tronqué]")));
        }
        if let Some(review) = &n.review {
            o.insert("review".into(), review_view(review));
        }
    }
    prune(v)
}

/// Run pour Claude : la sortie des vérifications seulement quand elles échouent, et seulement leurs
/// dernières lignes ; `full` donne toute la sortie de toutes.
fn run_view(run: RunInfo, full: bool) -> Result<Value> {
    let mut v = serde_json::to_value(run)?;
    for item in v["items"].as_array_mut().into_iter().flatten() {
        for gate in item["results"].as_array_mut().into_iter().flatten() {
            if full {
                continue;
            }
            if gate["passed"].as_bool().unwrap_or(false) {
                if let Some(o) = gate.as_object_mut() {
                    o.remove("output");
                }
            } else if let Some(cut) = gate["output"].as_str().map(|o| tail(o, GATE_LINES)) {
                gate["output"] = json!(cut);
            }
        }
    }
    Ok(v)
}

/// Les `lines` dernières lignes de `text`, précédées de la mention de ce qui a été coupé.
fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text.lines().collect();
    if all.len() <= lines {
        return text.to_string();
    }
    let cut = all.len() - lines;
    format!("[… {cut} lignes plus anciennes tronquées]\n{}", all[cut..].join("\n"))
}

/// Relecture pour Claude : points numérotés à partir de 1 (`number`, comme `node_fix` les prend).
fn review_view(review: &Review) -> Value {
    let findings: Vec<Value> = review
        .findings
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let mut f = serde_json::to_value(f).unwrap_or_default();
            f["number"] = json!(i + 1);
            f
        })
        .collect();
    json!({ "verdict": review.verdict, "summary": review.summary, "findings": findings })
}

/// Retire les champs nuls ou vides (moins de jetons pour Claude).
fn prune(v: Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(
            o.into_iter()
                .filter(|(_, v)| match v {
                    Value::Null => false,
                    Value::Array(a) => !a.is_empty(),
                    Value::String(s) => !s.is_empty(),
                    _ => true,
                })
                .collect(),
        ),
        other => other,
    }
}

/// Refuse les clés de `given` absentes de `schema` (propriétés déclarées), en citant celles
/// attendues. `project` est retiré des outils par le serveur avant l'appel, mais reste permis.
fn check_keys(given: &Value, schema: &Value, kind: &str, target: &str) -> Result<()> {
    let (Some(given), Some(props)) = (given.as_object(), schema["properties"].as_object()) else {
        return Ok(());
    };
    let unknown: Vec<String> = given
        .keys()
        .filter(|k| k.as_str() != "project" && !props.contains_key(*k))
        .map(|k| format!("« {k} »"))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let expected: Vec<&str> = props.keys().map(String::as_str).filter(|k| *k != "project").collect();
    Err(Error::msg(format!(
        "{kind} inconnu {} pour {target} ; attendus : {}",
        unknown.join(", "),
        expected.join(", ")
    )))
}

/// Paramètres de premier niveau d'un outil, vérifiés sur son schéma déclaré.
fn check_tool_args(tool: &str, args: &Value) -> Result<()> {
    let list = tools();
    match list.as_array().and_then(|l| l.iter().find(|t| t["name"] == tool)) {
        Some(t) => check_keys(args, &t["inputSchema"], "paramètre", tool),
        None => Ok(()),
    }
}

/// Réponse d'un outil de modification : `warnings` en tête (vide si rien n'a été ignoré).
fn with_warnings(view: Value, warnings: Vec<String>) -> Result<Value> {
    let mut out = serde_json::Map::new();
    out.insert("warnings".into(), json!(warnings));
    if let Value::Object(o) = view {
        out.extend(o);
    }
    Ok(Value::Object(out))
}

/// Réglages : ceux donnés remplacent les actuels.
fn merged_config(root: &Path, current: &GraphConfig, patch: &Value) -> Result<GraphConfig> {
    check_keys(patch, &config_schema(), "réglage", "config")?;
    let mut v = serde_json::to_value(current)?;
    if let (Some(base), Some(patch)) = (v.as_object_mut(), patch.as_object()) {
        for (k, val) in patch {
            if [
                "agentModel",
                "parallelism",
                "autonomy",
                "pauseAt",
                "executor",
                "plannerModel",
                "plannerExecutor",
                "escalate",
                "verify",
                "readOnlyPaths",
                "securityReview",
            ]
            .contains(&k.as_str())
            {
                base.insert(k.clone(), val.clone());
            }
        }
    }
    let invalid = |e: serde_json::Error| Error::msg(format!("réglages invalides : {e}"));
    // Un assistant demandé doit être au registre (la base, elle, relit aussi les anciens).
    for key in ["executor", "plannerExecutor"] {
        if let Some(id) = patch.get(key) {
            serde_json::from_value::<crate::assistants::AssistantId>(id.clone()).map_err(invalid)?;
        }
    }
    let config: GraphConfig = serde_json::from_value(v).map_err(invalid)?;
    read_only_dirs(root, &config.read_only_paths, &[])?;
    Ok(config)
}

fn create(core: &Core, root: &Path, a: &Value) -> Result<Value> {
    let id = new_graph(root, a)?;
    crate::tabs::emit_project(core, root, ProjectEvent::GraphOpen { graph_id: id });
    changed(core, root, id);
    with_warnings(view(root, id, &Detail::default())?, read_only_notice(root, id)?)
}

/// Avertissement lecture seule du graphe, s'il a des dossiers de ce type hors autonomie auto.
fn read_only_notice(root: &Path, id: i64) -> Result<Vec<String>> {
    let graph = load_graph(&open_db(root)?, id)?;
    let used = !graph.config.read_only_paths.is_empty() || graph.nodes.iter().any(|n| !n.read_only_paths.is_empty());
    let notice = used.then(|| read_only_warning(graph.config.autonomy)).flatten();
    Ok(notice.map(str::to_string).into_iter().collect())
}

/// Brouillon, réglages et nœuds d'un graphe créé par Claude. Réglages et nœuds sont vérifiés
/// avant l'enregistrement : une erreur ne laisse ni graphe ni brouillon orphelin.
fn new_graph(root: &Path, a: &Value) -> Result<i64> {
    let config = a["config"]
        .is_object()
        .then(|| merged_config(root, &GraphConfig::defaults(), &a["config"]))
        .transpose()?;
    let title = a["title"].as_str().unwrap_or("");
    let objective = a["objective"].as_str().unwrap_or("");
    let id = store::create_graph(root, title, objective, &[])?.graph.id;
    if let Some(config) = config {
        store::set_config(root, id, &config)?;
    }
    let nodes = a["nodes"].as_array().cloned().unwrap_or_default();
    if let Err(e) = update_nodes(root, id, &nodes, &[]) {
        // Graphe vide inutile : on ne laisse pas de brouillon orphelin.
        let _ = open_db(root)?.execute("UPDATE graphs SET status = 'deleted' WHERE id = ?1", [id]);
        return Err(e);
    }
    Ok(id)
}

/// Ajouts, modifications partielles et suppressions de nœuds, enregistrés comme depuis
/// l'éditeur (mêmes règles : seuls les nœuds pas encore démarrés changent).
fn update_nodes(root: &Path, id: i64, upsert: &[Value], remove: &[String]) -> Result<Vec<String>> {
    let _lease = crate::lease::ensure(root)?;
    // Lecture et enregistrement d'un seul tenant : rien ne démarre ni ne change entre les deux.
    crate::scheduler::with_plan(root, id, || update_nodes_held(root, id, upsert, remove))
}

/// [`update_nodes`], plan tenu par l'appelant.
fn update_nodes_held(root: &Path, id: i64, upsert: &[Value], remove: &[String]) -> Result<Vec<String>> {
    let graph = load_graph(&open_db(root)?, id)?;
    let mut edits: Vec<NodeEdit> = graph
        .nodes
        .iter()
        .filter(|n| !remove.contains(&n.id))
        .map(NodeEdit::of)
        .collect();
    if !remove.is_empty() {
        for e in &mut edits {
            e.task.depends.retain(|d| !remove.contains(d));
        }
    }
    for patch in upsert {
        check_keys(patch, &node_schema(), "champ", "un nœud")?;
        let Some(node_id) = patch["id"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(Error::msg("nœud sans identifiant (`id`)"));
        };
        let existing = edits.iter_mut().find(|e| e.task.id == node_id);
        let base = match &existing {
            Some(e) => serde_json::to_value(&e.task)?,
            None => json!({ "goal": "", "kind": "agent", "risk": "low" }),
        };
        let mut v = base;
        if let (Some(o), Some(p)) = (v.as_object_mut(), patch.as_object()) {
            for (k, val) in p {
                // model et executor ne sont pas des champs du plan : ils se traitent à part.
                if !matches!(k.as_str(), "model" | "executor") && !val.is_null() {
                    o.insert(k.clone(), val.clone());
                }
            }
        }
        let task: PlannedTask =
            serde_json::from_value(v).map_err(|e| Error::msg(format!("nœud « {node_id} » invalide : {e}")))?;
        let model = patch["model"].as_str().map(str::to_string);
        let executor = match patch.get("executor").filter(|x| !x.is_null()) {
            Some(x) => Some(serde_json::from_value::<AssistantId>(x.clone()).map_err(|_| {
                Error::msg(format!(
                    "exécuteur de « {node_id} » inconnu : {x} (claude, codex ou local)"
                ))
            })?),
            None => None,
        };
        match existing {
            Some(e) => {
                e.task = task;
                if model.is_some() {
                    e.model = model;
                }
                if executor.is_some() {
                    e.executor = executor;
                }
            }
            None => edits.push(NodeEdit {
                task,
                model,
                executor,
                x: None,
                y: None,
            }),
        }
    }
    let saved = save_held(root, id, &edits)?;
    Ok(saved.warnings.iter().map(NodeWarning::message).collect())
}

/// Titre, objectif et réglages ; renvoie ce qui n'aura pas l'effet attendu.
fn update(root: &Path, id: i64, a: &Value) -> Result<Vec<String>> {
    let mut warnings = Vec::new();
    let graph = load_graph(&open_db(root)?, id)?;
    if a["title"].is_string() || a["objective"].is_string() {
        if !graph.status.is_editable() {
            return Err(Error::msg("titre et objectif d'un graphe terminé ne changent plus"));
        }
        store::rename_graph(
            root,
            id,
            a["title"].as_str().unwrap_or(&graph.title),
            a["objective"].as_str().unwrap_or(&graph.objective),
        )?;
    }
    if a["config"].is_object() {
        let config = merged_config(root, &graph.config, &a["config"])?;
        if config.escalate
            && (config.agent_model != graph.config.agent_model || config.executor != graph.config.executor)
            && graph.nodes.iter().any(|n| n.model.is_none() && n.kind.uses_repo())
        {
            warnings.push(
                "escalade active : agentModel n'est utilisé que si l'escalade est coupée ; fixez model ou tier sur les nœuds"
                    .to_string(),
            );
        }
        store::set_config(root, id, &config)?;
    }
    Ok(warnings)
}

/// Écrit les gates et les ressources données à project_config_set ; ce qui est absent est
/// conservé. Sans gates.toml, des ressources seules sont refusées : les écrire figerait les gates
/// détectées dans le fichier.
fn set_gates(root: &Path, a: &Value) -> Result<()> {
    let given = |key: &str| a.get(key).filter(|v| !v.is_null()).cloned();
    let invalid = |key: &str, e: serde_json::Error| Error::msg(format!("{key} : {e}"));
    let (gates, resources) = (given("gates"), given("resources"));
    if gates.is_none() && resources.is_none() {
        return Ok(());
    }
    let gates: Option<Vec<crate::gates::Gate>> = gates
        .map(|g| serde_json::from_value(g).map_err(|e| invalid("gates", e)))
        .transpose()?;
    let Some(resources) = resources else {
        crate::gates::save(root, &gates.unwrap_or_default())?;
        return Ok(());
    };
    let resources = serde_json::from_value(resources).map_err(|e| invalid("resources", e))?;
    let gates = match gates {
        Some(g) => g,
        None => {
            let current = crate::gates::load(root)?;
            if !current.from_file {
                return Err(Error::msg(
                    "resources : pas de gates.toml, les gates du projet sont détectées ; donnez aussi `gates` pour les déclarer",
                ));
            }
            current.gates
        }
    };
    crate::gates::save_with(root, &gates, &resources)?;
    Ok(())
}

/// Configuration du projet pour les graphes (project_config_get).
/// Configuration du projet, avec les assistants et les échelles d'escalade des préférences
/// (lecture seule : ce sont les réglages de l'utilisateur).
fn project_view(core: &Core, root: &Path) -> Result<Value> {
    let mut v = project_config(root)?;
    let a = core.settings.get().assistants;
    v["assistants"] = json!({
        "planner": a.planner,
        "agents": a.agents,
        "review": a.review,
        "escalation": a.escalation,
        "repairsPerRung": a.repairs_per_rung,
        "correctionRungs": a.correction_rungs,
        "ladders": core
            .assistants
            .iter()
            .filter(|x| x.problem().is_none() && x.has_ladder(&a))
            .map(|x| (x.id().to_string(), json!(x.ladder(&a))))
            .collect::<serde_json::Map<_, _>>(),
    });
    Ok(v)
}

fn project_config(root: &Path) -> Result<Value> {
    let gates = crate::gates::load(root)?;
    let worktree = crate::tasks::setup::load(root)?;
    // Un run.toml illisible est dit dans la réponse, sans masquer le reste de la configuration.
    let (run, run_error) = match crate::run::saved(root) {
        Ok(run) => (run, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
    // Dépôts du projet (champ `repo` des nœuds) et vérifications de chacun.
    let repos: Vec<Value> = crate::repos::discover(root)
        .into_iter()
        .map(|r| {
            let (gates, resources) = crate::gates::load(&crate::tasks::repo_dir(root, &r.id))
                .map(|g| (g.gates, g.resources))
                .unwrap_or_default();
            json!({ "repo": r.id, "branch": r.branch, "gates": gates, "resources": resources })
        })
        .collect();
    Ok(json!({
        "repos": repos,
        "gates": {
            "path": gates.path,
            "declared": gates.from_file,
            "gates": gates.gates,
            "resources": gates.resources,
        },
        "worktree": {
            "path": crate::tasks::setup::worktree_path(root),
            "declared": worktree.is_some(),
            "config": worktree,
        },
        "run": {
            "path": root.join(crate::tasks::STATE_DIR).join(crate::run::RUN_FILE),
            "configs": run,
            "error": run_error,
        },
    }))
}

fn run(core: &Core, root: &Path, id: i64) -> Result<Value> {
    let graph = load_graph(&open_db(root)?, id)?;
    let errors = validate(&store::plan_of(&graph), root, &crate::repos::ids(root));
    if !errors.is_empty() {
        return Err(Error::msg(format!(
            "le plan a des problèmes, à corriger avant de lancer :\n- {}",
            errors.join("\n- ")
        )));
    }
    if graph.status == GraphStatus::Running {
        return Ok(json!("Le graphe tourne déjà."));
    }
    let question = Question::Run {
        graph_id: id,
        title: graph.title,
        nodes: graph.nodes.len(),
        parallelism: graph.config.parallelism,
        agent_model: graph.config.agent_model,
        autonomy: graph.config.autonomy,
        executor: graph.config.executor,
    };
    match ask(core, root, &question, Instant::now() + ASK_TIMEOUT)? {
        Answer::Refused => {
            return Err(Error::msg(
                "l'utilisateur a refusé le lancement : demande-lui ce qu'il veut changer",
            ));
        }
        Answer::Auto => crate::tabs::emit_project(core, root, ProjectEvent::McpAuto(question)),
        Answer::Accepted => {}
    }
    let settings = core.settings.get();
    crate::scheduler::start(core, root, id, &settings)?;
    changed(core, root, id);
    Ok(json!(
        "Graphe lancé. Suis-le avec graph_wait (il rend la main quand une décision est attendue)."
    ))
}

pub(crate) fn merge(core: &Core, root: &Path, repo: &str, cleanup: bool) -> Result<Value> {
    let run = crate::integration::run_info(root, repo)?.ok_or_else(|| Error::msg("aucun run ouvert"))?;
    // Inutile de demander l'accord de l'utilisateur pour une fusion qui sera refusée.
    if let Some(reason) = crate::integration::merge_blocker(root, repo)? {
        return Err(Error::msg(reason));
    }
    let refused = || Error::msg("l'utilisateur a refusé la fusion");
    // Un seul délai pour la confirmation et les modifications locales : `relay` n'attend pas plus.
    let deadline = Instant::now() + ASK_TIMEOUT;
    let question = Question::Merge {
        cleanup,
        repo: repo.to_string(),
        branch: run.branch,
        target: run.target,
    };
    let answer = ask(core, root, &question, deadline)?;
    if answer == Answer::Refused {
        return Err(refused());
    }
    let message = crate::integration::merge_for_user(core, root, repo, cleanup, deadline)?.ok_or_else(refused)?;
    if answer == Answer::Auto {
        crate::tabs::emit_project(core, root, ProjectEvent::McpAuto(question));
    }
    Ok(json!(message))
}

/// Graphe à l'arrêt, ou nœuds qui attendent une décision.
fn needs_attention(status: GraphStatus, states: &[(String, NodeState)]) -> bool {
    status != GraphStatus::Running
        || states
            .iter()
            .any(|(_, s)| matches!(s, NodeState::Blocked | NodeState::Failed))
}

/// Numéro du dernier événement du graphe : curseur de `graph_wait`.
fn last_event(db: &Connection, graph: i64) -> Result<i64> {
    db.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM graph_events WHERE graph_id = ?1",
        [graph],
        |r| r.get(0),
    )
    .map_err(sql)
}

/// Dernier événement de décision (`blocked`, `failed`) de chaque nœud, jusqu'au curseur `upto`.
fn decision_events(db: &Connection, graph: i64, upto: i64) -> Result<HashMap<String, i64>> {
    let mut stmt = db
        .prepare(
            "SELECT node_id, MAX(id) FROM graph_events
             WHERE graph_id = ?1 AND id <= ?2 AND node_id IS NOT NULL AND kind IN ('blocked', 'failed')
             GROUP BY node_id",
        )
        .map_err(sql)?;
    let rows = stmt
        .query_map(params![graph, upto], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(sql)?;
    rows.collect::<rusqlite::Result<HashMap<String, i64>>>().map_err(sql)
}

/// Dernier arrêt du graphe (pause, fin, annulation) jusqu'au curseur `upto` ; 0 : aucun.
fn last_stop(db: &Connection, graph: i64, upto: i64) -> Result<i64> {
    db.query_row(
        "SELECT COALESCE(MAX(id), 0) FROM graph_events
         WHERE graph_id = ?1 AND id <= ?2 AND node_id IS NULL AND kind IN ('paused', 'done', 'cancelled')",
        params![graph, upto],
        |r| r.get(0),
    )
    .map_err(sql)
}

/// État du graphe pour `graph_wait`, et s'il faut rendre la main. Sans `since`, tout nœud qui
/// attend une décision compte. Avec `since`, seules comptent les décisions nées après lui et
/// les arrêts survenus après lui ; le curseur renvoyé couvre exactement ce qui a été lu.
fn look(root: &Path, id: i64, since: Option<i64>) -> Result<(bool, Value)> {
    crate::scheduler::recover(root)?;
    let db = open_db(root)?;
    // Curseur lu avant l'état : tout événement qu'il couvre est déjà reflété dans l'état lu ensuite.
    let cursor = last_event(&db, id)?;
    let graph = load_graph(&db, id)?;
    let decided = decision_events(&db, id, cursor)?;
    let stopped = last_stop(&db, id, cursor)?;
    let states: Vec<(String, NodeState)> = graph.nodes.iter().map(|n| (n.id.clone(), n.state)).collect();
    let mut fresh = false;
    let decisions: Vec<Value> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.state, NodeState::Blocked | NodeState::Failed))
        .map(|n| {
            let new = since.is_none_or(|s| decided.get(&n.id).is_some_and(|at| *at > s));
            fresh |= new;
            prune(json!({
                "id": n.id,
                "title": n.title,
                "state": n.state,
                "message": n.message,
                "new": new,
                "review": n.review.as_ref().map(review_view),
            }))
        })
        .collect();
    let attention = match since {
        None => needs_attention(graph.status, &states),
        Some(s) => stopped > s || fresh,
    };
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (_, s) in &states {
        *counts.entry(s.as_str()).or_default() += 1;
    }
    let nodes: Vec<Value> = graph
        .nodes
        .iter()
        .map(|n| prune(json!({ "id": n.id, "title": n.title, "state": n.state, "message": n.message })))
        .collect();
    let reply = json!({
        "status": graph.status,
        "message": graph.message,
        "cursor": cursor,
        "counts": counts,
        "nodes": nodes,
        "decisions": decisions,
    });
    Ok((attention, reply))
}

fn wait(root: &Path, id: i64, timeout: u64, since: Option<i64>) -> Result<Value> {
    let deadline = Instant::now() + Duration::from_secs(timeout.clamp(10, WAIT_MAX));
    loop {
        let (attention, mut reply) = look(root, id, since)?;
        if attention || Instant::now() >= deadline {
            reply["timedOut"] = json!(!attention);
            return Ok(reply);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deux instances annoncent le même projet : celle qui tient le bail est visée, et les
    /// outils d'orchestration sont refusés par l'autre.
    #[test]
    fn target_is_the_lease_holder() {
        let root = std::env::temp_dir().join(format!("ideuh-target-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let slash = root.slash();
        let me = std::process::id();
        let instance = |pid, socket: &str| Instance::new(pid, Path::new(socket), std::slice::from_ref(&root));
        let lease = crate::lease::tests::other_instance(&root);
        for all in [
            [instance(me + 1, "/autre"), instance(me, "/bail")],
            [instance(me, "/bail"), instance(me + 1, "/autre")],
        ] {
            let expected = ("/bail".to_string(), slash.clone());
            assert_eq!(target_in(&all, Some(&slash), None, &root).unwrap(), expected);
            assert_eq!(target_in(&all, None, None, &root.join("src")).unwrap(), expected);
            // Conversation ouverte par l'instance en lecture seule.
            let conversation = Some(("/autre".to_string(), slash.clone()));
            assert_eq!(target_in(&all, None, conversation, &root).unwrap(), expected);
        }
        for tool in ORCHESTRATION_TOOLS {
            assert!(tools().as_array().unwrap().iter().any(|t| t["name"] == tool), "{tool}");
        }
        let e = ensure_may_call("graph_run", &root).unwrap_err().to_string();
        assert!(e.contains("autre instance"), "{e}");
        ensure_may_call("graph_get", &root).unwrap();
        // La configuration (gates, worktrees) ne s'écrit pas non plus sans le bail.
        let e = ensure_may_call("project_config_set", &root).unwrap_err().to_string();
        assert!(e.contains("autre instance"), "{e}");
        ensure_may_call("project_config_get", &root).unwrap();
        drop(lease);
        drop(ensure_may_call("graph_run", &root).unwrap());
        drop(ensure_may_call("project_config_set", &root).unwrap());
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn project_config_roundtrip() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("composer.json"), "{}").unwrap();
        std::fs::write(root.join("phpunit.xml"), "").unwrap();
        let before = project_config(&root).unwrap();
        assert_eq!(before["gates"]["declared"], false);
        assert_eq!(before["gates"]["gates"][0]["command"], "vendor/bin/phpunit");
        // Ressources seules sans gates.toml : refusées, les gates restent détectées.
        assert!(set_gates(&root, &json!({ "resources": { "gpu": { "capacity": 2 } } })).is_err());
        assert!(!crate::gates::gates_path(&root).exists());
        let gate = crate::gates::Gate {
            baseline: true,
            junit: "junit.xml".into(),
            ..crate::gates::Gate::new(
                "phpunit",
                "DB_DATABASE=t_{slug} vendor/bin/phpunit --log-junit junit.xml",
                "",
            )
        };
        crate::gates::save(&root, &[gate]).unwrap();
        let after = project_config(&root).unwrap();
        assert_eq!(after["gates"]["declared"], true);
        assert_eq!(after["gates"]["gates"][0]["baseline"], true);
        assert_eq!(after["gates"]["gates"][0]["junit"], "junit.xml");
        assert_eq!(after["gates"]["gates"][0]["resources"], json!([]));
        assert_eq!(after["gates"]["gates"][0]["machine_exclusive"], false);
        // Ressources seules, puis gates seules : l'autre partie est conservée.
        set_gates(&root, &json!({ "resources": { "gpu": { "capacity": 2 } } })).unwrap();
        set_gates(
            &root,
            &json!({ "gates": [{ "name": "rendu", "command": "x", "resources": ["gpu"], "machine_exclusive": true }] }),
        )
        .unwrap();
        let v = project_config(&root).unwrap();
        assert_eq!(v["gates"]["resources"]["gpu"]["capacity"], 2);
        assert_eq!(v["gates"]["gates"][0]["resources"], json!(["gpu"]));
        assert_eq!(v["gates"]["gates"][0]["machine_exclusive"], true);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn tools_are_well_formed() {
        let tools = tools();
        let tools = tools.as_array().unwrap();
        assert_eq!(tools.len(), 24);
        for t in tools {
            assert!(t["name"].as_str().is_some_and(|n| !n.is_empty()));
            assert_eq!(t["inputSchema"]["type"], "object");
            for r in t["inputSchema"]["required"].as_array().unwrap() {
                let r = r.as_str().unwrap();
                assert!(t["inputSchema"]["properties"][r].is_object(), "{} : {r}", t["name"]);
            }
        }
        assert!(instructions().contains("Maximise le parallélisme"));
        // Conversation qui pilote : le suivi hors du dépôt se fait une seule fois, par elle.
        let text = instructions();
        assert!(text.contains("une seule fois, après la fusion"));
        assert!(text.contains("Les agents d'un graphe ne le font pas"));
    }

    fn finding(title: &str) -> Finding {
        Finding {
            severity: crate::reviewer::Severity::Major,
            file: "src/a.rs".into(),
            line: None,
            title: title.into(),
            detail: String::new(),
        }
    }

    /// Refusé par l'utilisateur, un graphe ne part pas ; accepté, si.
    #[test]
    fn graph_run_waits_for_the_user() {
        let base = std::env::temp_dir().join(format!("ideuh-mcp-run-{}", uuid::Uuid::new_v4()));
        let root = base.join("projet");
        std::fs::create_dir_all(&root).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "T"],
            &["config", "commit.gpgsign", "false"],
            &["commit", "-q", "--allow-empty", "-m", "init"],
        ] {
            crate::git_cli::git(&root, args, crate::git_cli::LOCAL_TIMEOUT).unwrap();
        }
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        let human = json!({ "id": "h", "title": "Décider", "goal": "décider", "kind": "human" });
        update_nodes(&root, id, &[human], &[]).unwrap();
        let (core, _) = crate::core::testing::core_in(&base);
        let status = || load_graph(&open_db(&root).unwrap(), id).unwrap().status;

        let user = crate::core::question::answer_next(&core, false);
        let e = run(&core, &root, id).unwrap_err().to_string();
        user.join().unwrap();
        assert!(e.contains("refusé le lancement"), "{e}");
        assert_eq!(status(), GraphStatus::Draft);

        let user = crate::core::question::answer_next(&core, true);
        run(&core, &root, id).unwrap();
        user.join().unwrap();
        assert_eq!(status(), GraphStatus::Running);
        crate::scheduler::pause(&root, id).unwrap();
        crate::lease::tests::forget(&root);
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn graph_wait_since_skips_decisions_already_seen() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-wait-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        update_nodes(
            &root,
            id,
            &[
                json!({ "id": "t1", "title": "Monter" }),
                json!({ "id": "t2", "title": "Fixer" }),
            ],
            &[],
        )
        .unwrap();
        // Un nœud qui attend une décision, consigné comme le fait le scheduler.
        let decide = |node: &str, state: &str| {
            let db = open_db(&root).unwrap();
            db.execute(
                "UPDATE graph_nodes SET state = ?1 WHERE graph_id = ?2 AND node_id = ?3",
                params![state, id, node],
            )
            .unwrap();
            db.execute(
                "INSERT INTO graph_events (graph_id, node_id, at, kind, text) VALUES (?1, ?2, 0, ?3, '')",
                params![id, node, state],
            )
            .unwrap();
        };
        // Statut « brouillon » : `recover` ne touche pas aux graphes sans runner ici.
        decide("t1", "blocked");
        let (attention, first) = look(&root, id, None).unwrap();
        assert!(attention);
        assert_eq!(first["decisions"][0]["new"], true);
        let cursor = first["cursor"].as_i64().unwrap();
        // Décision déjà vue : ne réveille pas, elle reste listée sans drapeau `new`.
        let (attention, seen) = look(&root, id, Some(cursor)).unwrap();
        assert!(!attention, "{seen}");
        assert_eq!(seen["decisions"][0]["new"], false);
        // Décision nouvelle : réveille, et seule celle-ci est marquée.
        decide("t2", "blocked");
        let (attention, next) = look(&root, id, Some(cursor)).unwrap();
        assert!(attention);
        assert_eq!(next["decisions"][0]["new"], false);
        assert_eq!(next["decisions"][1]["new"], true);
        // Arrêt survenu après le curseur : réveille aussi, même sans décision nouvelle.
        let cursor = next["cursor"].as_i64().unwrap();
        assert!(!look(&root, id, Some(cursor)).unwrap().0);
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'paused' WHERE id = ?1", [id])
            .unwrap();
        db.execute(
            "INSERT INTO graph_events (graph_id, node_id, at, kind, text) VALUES (?1, NULL, 0, 'paused', '')",
            [id],
        )
        .unwrap();
        drop(db);
        let (attention, paused) = look(&root, id, Some(cursor)).unwrap();
        assert!(attention);
        assert_eq!(paused["status"], "paused");
        // Sans `since`, tout nœud qui attend une décision réveille toujours.
        assert!(look(&root, id, None).unwrap().0);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn graph_wait_since_wakes_on_integration_blocked() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-wait-int-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        update_nodes(&root, id, &[json!({ "id": "t1", "title": "Monter" })], &[]).unwrap();
        open_db(&root)
            .unwrap()
            .execute(
                "UPDATE graph_nodes SET state = 'integrating' WHERE graph_id = ?1 AND node_id = 't1'",
                [id],
            )
            .unwrap();
        let cursor = look(&root, id, None).unwrap().1["cursor"].as_i64().unwrap();
        // Intégration lancée à la main qui échoue : c'est une décision nouvelle.
        crate::scheduler::end_integration(&root, id, "t1", NodeState::Blocked, Some("conflit".into())).unwrap();
        let (attention, next) = look(&root, id, Some(cursor)).unwrap();
        assert!(attention, "{next}");
        assert_eq!(next["decisions"][0]["new"], true);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn node_fix_numbers_start_at_one() {
        let findings = vec![finding("Panique"), finding("Test manquant"), finding("Roadmap")];
        let (request, lines) = fix_request(
            "Revue",
            &findings,
            &json!({ "fix": [1, 2, 2], "dismiss": [{ "number": 3, "reason": "hors dépôt" }], "instruction": "garde l'API" }),
        )
        .unwrap();
        assert_eq!(request.findings, [0, 1]);
        assert_eq!(request.dismiss, [(2, "hors dépôt".to_string())]);
        assert_eq!(request.instruction, "garde l'API");
        assert_eq!(
            lines,
            [
                "- point n°1 « Panique » : corrigé",
                "- point n°2 « Test manquant » : corrigé",
                "- point n°3 « Roadmap » : écarté (hors dépôt)",
            ]
        );
        // 0 et les numéros hors limites sont refusés, avec la plage.
        for bad in [
            json!({ "fix": [0] }),
            json!({ "fix": [4] }),
            json!({ "dismiss": [{ "number": 0, "reason": "x" }] }),
        ] {
            let err = fix_request("Revue", &findings, &bad).unwrap_err().to_string();
            assert!(err.contains("numérotés 1 à 3"), "{err}");
        }
        assert!(
            fix_request("Tests", &[], &json!({ "fix": [1] }))
                .unwrap_err()
                .to_string()
                .contains("pas de relecture")
        );
        let both = json!({ "fix": [1], "dismiss": [{ "number": 1, "reason": "x" }] });
        let err = fix_request("Revue", &findings, &both).unwrap_err().to_string();
        assert!(err.contains("à la fois corrigé et écarté"), "{err}");
        // Le même point écarté deux fois est refusé.
        let twice = json!({ "dismiss": [{ "number": 2, "reason": "x" }, { "number": 2, "reason": "y" }] });
        let err = fix_request("Revue", &findings, &twice).unwrap_err().to_string();
        assert!(err.contains("point n°2 écarté deux fois"), "{err}");
        // La relecture montre les mêmes numéros.
        let review = Review {
            verdict: "changes".into(),
            summary: "s".into(),
            findings: vec![finding("Panique"), finding("Test manquant"), finding("Roadmap")],
        };
        let view = review_view(&review);
        assert_eq!(view["findings"][0]["number"], 1);
        assert_eq!(view["findings"][2]["number"], 3);
    }

    #[test]
    fn graph_summary_hides_goals_and_outputs_until_asked() {
        let (root, id) = paused_with_node("blocked");
        let review = Review {
            verdict: "changes".into(),
            summary: "s".into(),
            findings: vec![finding("Panique"), finding("Test manquant")],
        };
        open_db(&root)
            .unwrap()
            .execute(
                "UPDATE graph_nodes SET output = 'rapport', review = ?1 WHERE node_id = 't1'",
                [serde_json::to_string(&review).unwrap()],
            )
            .unwrap();
        // Résumé de graph_get : ni consigne ni sortie, mais la relecture en attente de décision.
        let summary = view(&root, id, &Detail::of_get(&json!({})).unwrap()).unwrap();
        let t1 = &summary["nodes"][0];
        assert!(t1.get("goal").is_none() && t1.get("output").is_none(), "{summary}");
        assert_eq!(t1["review"]["findings"][1]["number"], 2);
        assert!(summary.get("objective").is_none() && summary.get("dismissed").is_none());
        // Réponse d'une modification : résumé sans relecture.
        let light = view(&root, id, &Detail::default()).unwrap();
        assert!(light["nodes"][0].get("review").is_none(), "{light}");
        // Détail complet sur demande : tout, objectif compris.
        let full = view(
            &root,
            id,
            &Detail {
                full: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(full["nodes"][0]["goal"], "faire");
        assert_eq!(full["nodes"][0]["output"], "rapport");
        assert_eq!(full["objective"], "objectif");
        // Certains nœuds seulement (`nodeIds`), les autres restent en résumé.
        let some = view(&root, id, &Detail::of_get(&json!({ "nodeIds": ["t1"] })).unwrap()).unwrap();
        assert_eq!(some["nodes"][0]["goal"], "faire");
        assert!(Detail::of_get(&json!({ "detail": "tout" })).is_err());
        let err = view(&root, id, &Detail::of_get(&json!({ "nodeIds": ["t9"] })).unwrap()).unwrap_err();
        assert!(err.to_string().contains("t9"), "{err}");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn run_status_shows_output_only_for_failed_gates() {
        let make_run = || {
            let long: String = (1..=100).map(|i| format!("ligne {i}\n")).collect();
            let gate = |name: &str, passed: bool| crate::gates::GateResult {
                name: name.into(),
                command: "cmd".into(),
                passed,
                code: Some(if passed { 0 } else { 1 }),
                duration_ms: 1200,
                output: long.clone(),
                env_error: false,
                failures: vec![],
                note: None,
                cause: Default::default(),
                cleanup_confirmed: true,
                process: None,
            };
            RunInfo {
                repo: String::new(),
                number: 1,
                branch: "ideuh/run-1".into(),
                target: "main".into(),
                worktree: String::new(),
                cwd: String::new(),
                base_sha: String::new(),
                created_at: 0,
                processing: false,
                items: vec![crate::integration::RunItem {
                    task_id: "t1".into(),
                    title: "Monter".into(),
                    status: crate::integration::ItemStatus::Verifying,
                    message: None,
                    results: Some(vec![gate("tests", true), gate("lint", false)]),
                    sha: None,
                }],
            }
        };
        // Gate réussie : nom, réussite, code et durée, sans sortie.
        let v = run_view(make_run(), false).unwrap();
        let passed = &v["items"][0]["results"][0];
        assert!(passed.get("output").is_none(), "{v}");
        assert_eq!(
            (
                passed["name"].as_str(),
                passed["passed"].as_bool(),
                passed["durationMs"].as_u64()
            ),
            (Some("tests"), Some(true), Some(1200))
        );
        // Gate en échec : seulement ses 60 dernières lignes, avec la mention de la troncature.
        let out = v["items"][0]["results"][1]["output"].as_str().unwrap();
        assert!(
            out.starts_with("[… 40 lignes plus anciennes tronquées]\nligne 41\n"),
            "{out}"
        );
        assert!(out.ends_with("ligne 100"));
        assert_eq!(out.lines().count(), 61);
        // `full` : toute la sortie de toutes les gates, sans troncature.
        let all = run_view(make_run(), true).unwrap();
        assert!(all["items"][0]["results"][0]["output"].is_string());
        let out = all["items"][0]["results"][1]["output"].as_str().unwrap();
        assert_eq!(out.lines().count(), 100);
        assert!(!out.contains("tronquées"));
    }

    #[test]
    fn prunes_empty_fields() {
        let v = prune(json!({ "a": null, "b": [], "c": "", "d": 0, "e": [1], "f": "x" }));
        assert_eq!(v, json!({ "d": 0, "e": [1], "f": "x" }));
    }

    #[test]
    fn attention_when_blocked_or_stopped() {
        let s = |st: NodeState| vec![("t1".to_string(), st)];
        assert!(!needs_attention(GraphStatus::Running, &s(NodeState::Running)));
        assert!(needs_attention(GraphStatus::Running, &s(NodeState::Blocked)));
        assert!(needs_attention(GraphStatus::Running, &s(NodeState::Failed)));
        assert!(needs_attention(GraphStatus::Done, &s(NodeState::Merged)));
        assert!(needs_attention(GraphStatus::Paused, &s(NodeState::Ready)));
    }

    #[test]
    fn nodes_are_created_patched_and_removed() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        update_nodes(
            &root,
            id,
            &[
                json!({ "id": "t1", "title": "Explorer", "kind": "explore", "goal": "où ?" }),
                json!({ "id": "t2", "title": "Faire", "goal": "faire", "depends": ["t1"], "model": "haiku" }),
                json!({ "id": "t3", "title": "Vérifier", "kind": "check", "depends": ["t2"] }),
            ],
            &[],
        )
        .unwrap();
        // Modification partielle : seul le titre change.
        update_nodes(&root, id, &[json!({ "id": "t2", "title": "Faire mieux" })], &[]).unwrap();
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        let t2 = g.nodes.iter().find(|n| n.id == "t2").unwrap();
        assert_eq!(
            (t2.title.as_str(), t2.goal.as_str(), t2.model.as_deref()),
            ("Faire mieux", "faire", Some("haiku"))
        );
        assert_eq!(t2.depends, ["t1"]);
        // Suppression : retiré aussi des dépendances.
        update_nodes(&root, id, &[], &["t1".into()]).unwrap();
        let v = view(&root, id, &Detail::default()).unwrap();
        assert_eq!(v["nodes"].as_array().unwrap().len(), 2);
        assert!(v["nodes"][0].get("depends").is_none(), "{v}");
        assert!(v.get("errors").is_none(), "{v}");
        // Nœud nouveau sans titre : erreur lisible.
        let err = update_nodes(&root, id, &[json!({ "id": "t9" })], &[]).unwrap_err();
        assert!(err.to_string().contains("« t9 »"), "{err}");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn unknown_parameters_and_keys_are_refused() {
        let err = check_tool_args("graph_update_nodes", &json!({ "graphId": 1, "nodes": [] })).unwrap_err();
        assert_eq!(
            err.to_string(),
            "paramètre inconnu « nodes » pour graph_update_nodes ; attendus : graphId, upsert, remove"
        );
        check_tool_args(
            "graph_update_nodes",
            &json!({ "graphId": 1, "upsert": [], "project": "p" }),
        )
        .unwrap();
        let root = std::env::temp_dir().join(format!("ideuh-mcp-strict-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        let err = update_nodes(&root, id, &[json!({ "id": "t1", "title": "A", "gaol": "x" })], &[]).unwrap_err();
        assert!(
            err.to_string().contains("« gaol »") && err.to_string().contains("goal"),
            "{err}"
        );
        let err = merged_config(&root, &GraphConfig::default(), &json!({ "model": "opus" })).unwrap_err();
        assert!(
            err.to_string().contains("« model »") && err.to_string().contains("agentModel"),
            "{err}"
        );
        crate::test_util::remove_dir(root);
    }

    /// Graphe en pause dont le nœud t1 est dans l'état donné.
    fn paused_with_node(state: &str) -> (PathBuf, i64) {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-stopped-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        update_nodes(
            &root,
            id,
            &[json!({ "id": "t1", "title": "Faire", "goal": "faire" })],
            &[],
        )
        .unwrap();
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'paused' WHERE id = ?1", [id])
            .unwrap();
        db.execute("UPDATE graph_nodes SET state = ?1 WHERE node_id = 't1'", [state])
            .unwrap();
        (root, id)
    }

    #[test]
    fn stopped_node_takes_model_effort_and_tier_but_not_goal() {
        let (root, id) = paused_with_node("blocked");
        let warnings = update_nodes(
            &root,
            id,
            &[json!({ "id": "t1", "model": "opus", "effort": "high", "tier": 1, "goal": "autre chose" })],
            &[],
        )
        .unwrap();
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        let t1 = &g.nodes[0];
        assert_eq!(
            (t1.model.as_deref(), t1.effort.as_deref(), t1.tier, t1.goal.as_str()),
            (Some("opus"), Some("high"), Some(1), "faire")
        );
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains("« t1 »") && warnings[0].contains("goal"),
            "{warnings:?}"
        );
        assert!(warnings[0].starts_with("« t1 » : goal ignoré"), "{warnings:?}");
        // Sans changement de contenu : aucun avertissement.
        assert!(
            update_nodes(&root, id, &[json!({ "id": "t1", "tier": 0 })], &[])
                .unwrap()
                .is_empty()
        );
        crate::test_util::remove_dir(root);
    }

    /// Graphe en cours : ajout et suppression permis, plan invalide refusé en entier ; le point
    /// de pause se pose, se voit dans le résumé et se retire.
    #[test]
    fn running_graph_takes_new_nodes_and_a_pause_point() {
        let (root, id) = paused_with_node("running");
        let db = open_db(&root).unwrap();
        db.execute("UPDATE graphs SET status = 'running' WHERE id = ?1", [id])
            .unwrap();
        let new =
            |deps: &[&str]| json!({ "id": "n", "title": "Suite", "goal": "g", "kind": "notify", "depends": deps });
        let err = update_nodes(&root, id, &[new(&["zz"])], &[]).unwrap_err().to_string();
        assert!(err.contains("le graphe tourne"), "{err}");
        update_nodes(&root, id, &[new(&["t1"])], &[]).unwrap();
        assert!(update_nodes(&root, id, &[], &["t1".into()]).is_err());

        crate::scheduler::pause_point::set(&root, id, "t1", true).unwrap();
        let summary = |i: usize| node_summary(&load_graph(&db, id).unwrap().nodes[i], false);
        assert_eq!(summary(0)["pauseAfter"], json!(true));
        assert!(summary(1)["pauseAfter"].is_null());
        crate::scheduler::pause_point::set(&root, id, "t1", false).unwrap();
        assert!(summary(0)["pauseAfter"].is_null());

        update_nodes(&root, id, &[], &["n".into()]).unwrap();
        assert_eq!(load_graph(&db, id).unwrap().nodes.len(), 1);
        drop(db);
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn running_node_ignores_everything_with_a_warning() {
        let (root, id) = paused_with_node("running");
        let warnings = update_nodes(&root, id, &[json!({ "id": "t1", "model": "opus" })], &[]).unwrap();
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(g.nodes[0].model, None);
        assert!(
            warnings[0].contains("model") && warnings[0].contains("en cours"),
            "{warnings:?}"
        );
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn agent_model_with_escalation_warns() {
        let (root, id) = paused_with_node("pending");
        let warnings = update(
            &root,
            id,
            &json!({ "config": { "escalate": true, "agentModel": "opus" } }),
        )
        .unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("escalade active"), "{warnings:?}");
        // Réglage appliqué malgré l'avertissement ; un changement sans rapport n'en produit pas.
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(g.config.agent_model, "opus");
        assert!(
            update(&root, id, &json!({ "config": { "parallelism": 3 } }))
                .unwrap()
                .is_empty()
        );
        let v = with_warnings(view(&root, id, &Detail::default()).unwrap(), warnings).unwrap();
        assert_eq!(v.as_object().unwrap().keys().next().unwrap(), "warnings");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn busy_queued_and_reviewing_nodes_warn_instead_of_silently_ignoring() {
        for state in ["queued", "reviewing"] {
            let (root, id) = paused_with_node(state);
            let warnings = update_nodes(&root, id, &[json!({ "id": "t1", "model": "opus" })], &[]).unwrap();
            let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
            assert_eq!(g.nodes[0].model, None, "{state}");
            assert_eq!(warnings.len(), 1, "{state} : {warnings:?}");
            assert!(warnings[0].contains("model"), "{state} : {warnings:?}");
            crate::test_util::remove_dir(root);
        }
    }

    #[test]
    fn escalated_node_refuses_tuning_and_names_its_relay() {
        let (root, id) = paused_with_node("escalated");
        // Relais greffé sur t1 (même tâche, palier suivant), comme le fait l'escalade.
        let relay = json!({
            "id": "t1-p1", "title": "Faire · palier 2", "goal": "faire", "kind": "agent", "risk": "low",
            "climb": { "rung": 1, "from": "t1", "reason": "bloqué" }
        });
        let db = open_db(&root).unwrap();
        db.execute(
            "INSERT INTO graph_nodes (graph_id, node_id, position, spec, state) VALUES (?1, 't1-p1', 1, ?2, 'pending')",
            rusqlite::params![id, relay.to_string()],
        )
        .unwrap();
        drop(db);
        let warnings = update_nodes(
            &root,
            id,
            &[json!({ "id": "t1", "model": "opus", "effort": "high", "tier": 1 })],
            &[],
        )
        .unwrap();
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        let t1 = &g.nodes[0];
        assert_eq!((t1.model.as_deref(), t1.effort.as_deref(), t1.tier), (None, None, None));
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("t1-p1"), "{warnings:?}");
        assert!(
            warnings[0].contains("model") && warnings[0].contains("tier"),
            "{warnings:?}"
        );
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn declared_assistants_join_the_schemas() {
        let _lock = crate::assistants::registry_lock();
        let registry = crate::assistants::AssistantRegistry::shared();
        let listed = |schema: Value, key: &str| schema["properties"][key]["enum"].clone();
        assert_eq!(listed(node_schema(), "executor"), json!(["claude", "codex", "local"]));
        let declaration = crate::assistants::Declaration {
            id: "mon-agent".into(),
            binary: "agent".into(),
            stream: "text".into(),
            command: vec!["{prompt}".into()],
            ..Default::default()
        };
        registry.declare(std::slice::from_ref(&declaration));
        let all = json!(["claude", "codex", "local", "mon-agent"]);
        assert_eq!(listed(node_schema(), "executor"), all);
        assert_eq!(listed(config_schema(), "executor"), all);
        assert_eq!(listed(config_schema(), "plannerExecutor"), all);

        let root = std::env::temp_dir().join(format!("ideuh-mcp-declared-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        let node = json!({ "id": "t1", "title": "A", "executor": "mon-agent" });
        update_nodes(&root, id, &[node], &[]).unwrap();
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(graph.nodes[0].executor.map(AssistantId::as_str), Some("mon-agent"));
        let unknown = json!({ "executor": "absent" });
        assert!(merged_config(&root, &graph.config, &unknown).is_err());
        let config = merged_config(&root, &graph.config, &json!({ "executor": "mon-agent" })).unwrap();
        store::set_config(&root, id, &config).unwrap();
        // Déclaration retirée : le graphe et son nœud restent lisibles.
        registry.declare(&[]);
        let graph = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(graph.config.executor.as_str(), "mon-agent");
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn node_executor_and_planner_settings_are_applied() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-exec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        let id = store::create_graph(&root, "T", "objectif", &[]).unwrap().graph.id;
        update_nodes(
            &root,
            id,
            &[json!({ "id": "t1", "title": "A", "executor": "codex" })],
            &[],
        )
        .unwrap();
        let g = load_graph(&open_db(&root).unwrap(), id).unwrap();
        assert_eq!(g.nodes[0].executor, Some(AssistantId::CODEX));
        // Un exécuteur inconnu est refusé, avec les valeurs possibles.
        let err = update_nodes(&root, id, &[json!({ "id": "t1", "executor": "gpt" })], &[]).unwrap_err();
        assert!(err.to_string().contains("claude, codex ou local"), "{err}");
        // Réglages du Planner : appliqués, et déclarés dans le schéma.
        let c = merged_config(
            &root,
            &GraphConfig::default(),
            &json!({ "plannerModel": "sonnet", "plannerExecutor": "codex" }),
        )
        .unwrap();
        assert_eq!(
            (c.planner_model.as_str(), c.planner_executor),
            ("sonnet", AssistantId::CODEX)
        );
        let props = &config_schema()["properties"];
        assert!(props["plannerModel"].is_object() && props["plannerExecutor"].is_object());
        assert!(node_schema()["properties"]["executor"].is_object());
        crate::test_util::remove_dir(root);
    }

    #[test]
    fn read_only_paths_are_checked_and_expanded() {
        use crate::platform::Canonicalize;
        let base = std::env::temp_dir().join(format!("ideuh-mcp-ro-{}", uuid::Uuid::new_v4()));
        let (dir, root) = (base.join("odasio"), base.join("projet"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let patch = json!({ "readOnlyPaths": [dir.to_string_lossy(), format!("{}/", dir.display())] });
        let config = merged_config(&root, &GraphConfig::default(), &patch).unwrap();
        // Les valeurs sont gardées telles quelles ; le dossier réel, lui, n'apparaît qu'une fois.
        assert_eq!(config.read_only_paths.len(), 2);
        assert_eq!(
            read_only_dirs(&root, &config.read_only_paths, &[]).unwrap(),
            vec![dir.canonical().unwrap().slash()]
        );
        // Un dossier absent est refusé avec son nom.
        let missing = base.join("absent").to_string_lossy().into_owned();
        let err = merged_config(&root, &GraphConfig::default(), &json!({ "readOnlyPaths": [missing] })).unwrap_err();
        assert!(err.to_string().contains("introuvable"), "{err}");
        // La racine du projet est refusée par une erreur explicite.
        let patch = json!({ "readOnlyPaths": [root.to_string_lossy()] });
        let err = merged_config(&root, &GraphConfig::default(), &patch).unwrap_err();
        assert!(err.to_string().contains("racine du dépôt du projet"), "{err}");
        // Présent dans le schéma du graphe et du nœud, pour que les clés soient acceptées.
        assert!(config_schema()["properties"]["readOnlyPaths"].is_object());
        assert!(node_schema()["properties"]["readOnlyPaths"].is_object());
        crate::test_util::remove_dir(base);
    }

    #[test]
    fn invalid_config_leaves_no_draft() {
        let root = std::env::temp_dir().join(format!("ideuh-mcp-config-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        crate::git_cli::git(&root, &["init", "-q"], crate::git_cli::LOCAL_TIMEOUT).unwrap();
        new_graph(
            &root,
            &json!({ "title": "Bon", "objective": "o", "nodes": [{ "id": "t1", "title": "A" }] }),
        )
        .unwrap();
        let err = new_graph(
            &root,
            &json!({ "title": "Mauvais", "objective": "o", "nodes": [{ "id": "t1", "title": "A" }], "config": { "gaol": 1 } }),
        )
        .unwrap_err();
        assert!(err.to_string().contains("« gaol »"), "{err}");
        // Seul le graphe valable existe : pas de brouillon orphelin.
        assert_eq!(store::list_graphs(&root).unwrap().len(), 1);
        crate::test_util::remove_dir(root);
    }
}
