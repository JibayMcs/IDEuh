//! Réglages utilisateur : `~/.config/ideuh/settings.toml`.
//!
//! Le fichier est la source de vérité : l'écran de préférences l'écrit, et une édition
//! à la main est rechargée à chaud (watcher). On le régénère toujours avec un commentaire
//! par clé, pour qu'il reste lisible et documenté. Ce qu'IDEuh n'y reconnaît pas (réglage d'une
//! version plus récente, clé ajoutée à la main) est repris à chaque écriture ; un fichier illisible
//! est copié à côté avant d'être remplacé.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use notify::RecursiveMode;
use serde::{Deserialize, Serialize};
use toml_edit::{DocumentMut, Item, TableLike, Value};

use crate::assistants::{AssistantId, AssistantRegistry, Declaration};
use crate::core::{Core, CoreEvent};
use crate::error::{Error, Result};
use crate::platform::Slash;
use crate::watch::Watcher;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Dark,
    Light,
    System,
}

/// Langue de l'interface.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Celle du système (français si la locale est française, anglais sinon).
    #[default]
    Auto,
    Fr,
    En,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Appearance {
    pub theme: Theme,
    pub ui_font_size: u32,
    pub language: Language,
    /// Coûts (équivalent API) et jetons affichés dans l'interface.
    pub show_costs: bool,
    /// Ressources de la machine dans la barre de titre.
    pub show_system: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Editor {
    pub font_family: String,
    pub font_size: u32,
    pub line_height: u32,
    pub tab_size: u32,
    pub word_wrap: bool,
    pub minimap: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Terminal {
    pub font_size: u32,
    /// Vide = `$SHELL`.
    pub shell: String,
    /// Rendu WebGL de xterm. Nouvelle clé (l'ancienne `webgl`, vraie par défaut, est ignorée) :
    /// sous WebKitGTK il provoque des à-coups de plusieurs centaines de ms à la frappe.
    pub webgl_renderer: bool,
    pub scrollback: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Claude {
    /// Vide = détection automatique (PATH, ~/.local/bin…).
    pub binary: String,
    /// Options ajoutées à chaque lancement ; une option (et sa valeur) par entrée,
    /// découpée comme dans un shell (`--model sonnet`, `--append-system-prompt "…"`).
    pub args: Vec<String>,
    /// Options ajoutées quand le mode Bypass est actif.
    pub bypass_args: Vec<String>,
    /// Marquer les projets ouverts dans IDEuh comme dossiers de confiance pour Claude Code
    /// (sans quoi chaque nouveau projet demande « Do you trust this folder? »).
    pub trust_projects: bool,
    /// Délai maximal (minutes) de la passation (bouton « Passation ») avant abandon.
    pub handoff_timeout_min: u32,
    /// Fenêtre de contexte des conversations Claude, pour la jauge (voir context.rs).
    pub context_window: ContextWindow,
}

/// Fenêtre de contexte des conversations Claude : déduite (`auto`), ou fixée à 200k ou 1M.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ContextWindow {
    /// Déduite du transcript : suffixe `[1m]`, contexte déjà au-delà de 200k.
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "200k")]
    K200,
    #[serde(rename = "1m")]
    M1,
}

impl ContextWindow {
    /// Fenêtre fixée par le réglage, en tokens ; `None` en automatique.
    pub fn fixed(self) -> Option<i64> {
        match self {
            Self::Auto => None,
            Self::K200 => Some(crate::context::WINDOW),
            Self::M1 => Some(crate::context::WINDOW_1M),
        }
    }
}

impl std::fmt::Display for ContextWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Auto => "auto",
            Self::K200 => "200k",
            Self::M1 => "1m",
        })
    }
}

/// Délai de passation par défaut (minutes).
pub const DEFAULT_HANDOFF_TIMEOUT_MIN: u32 = 15;
/// Bornes du délai de passation (minutes), appliquées côté Rust.
pub const HANDOFF_TIMEOUT_MIN: u32 = 1;
pub const HANDOFF_TIMEOUT_MAX: u32 = 120;

/// Options du mode Bypass par défaut.
pub const DEFAULT_BYPASS_ARGS: [&str; 2] = [
    "--permission-mode bypassPermissions",
    "--allow-dangerously-skip-permissions",
];

impl Default for Claude {
    fn default() -> Self {
        Self {
            binary: String::new(),
            args: Vec::new(),
            bypass_args: DEFAULT_BYPASS_ARGS.map(String::from).to_vec(),
            trust_projects: true,
            handoff_timeout_min: DEFAULT_HANDOFF_TIMEOUT_MIN,
            context_window: ContextWindow::Auto,
        }
    }
}

/// Options gérées par IDEuh lui-même : les accepter casserait la reprise des conversations
/// ou le suivi de leur état.
const RESERVED_ARGS: [&str; 9] = [
    "--session-id",
    "--resume",
    "-r",
    "--continue",
    "-c",
    "--fork-session",
    "--print",
    "-p",
    "--settings",
];

impl Claude {
    /// Ramène le délai de passation dans ses bornes ; renvoie un message si la valeur a changé.
    pub fn normalize_handoff_timeout(&mut self) -> Option<String> {
        let v = self.handoff_timeout_min;
        let c = v.clamp(HANDOFF_TIMEOUT_MIN, HANDOFF_TIMEOUT_MAX);
        (c != v).then(|| {
            self.handoff_timeout_min = c;
            format!("délai de passation {v} min hors bornes ({HANDOFF_TIMEOUT_MIN} à {HANDOFF_TIMEOUT_MAX} min) : ramené à {c} min")
        })
    }

    /// Options à ajouter au lancement d'une session, découpées et vérifiées.
    pub fn launch_args(&self, bypass: bool) -> Result<Vec<String>> {
        let lines = self
            .args
            .iter()
            .chain(if bypass { self.bypass_args.iter() } else { [].iter() });
        let mut out = Vec::new();
        for line in lines {
            let words =
                shell_words::split(line).map_err(|e| Error::msg(format!("option de Claude « {line} » : {e}")))?;
            for w in &words {
                let flag = w.split('=').next().unwrap_or(w);
                if RESERVED_ARGS.contains(&flag) {
                    return Err(Error::msg(format!(
                        "option de Claude « {flag} » : gérée par IDEuh, à retirer des réglages"
                    )));
                }
            }
            out.extend(words);
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Security {
    /// Lève toutes les restrictions : accès fichiers hors projet et Claude lancé
    /// avec les options `claude.bypass_args`.
    pub bypass_permissions: bool,
}

/// Quand les serveurs de langage tournent.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisMode {
    /// Dès qu'un fichier du langage est ouvert (y compris par restauration de session).
    Auto,
    /// Seulement quand l'utilisateur interagit avec un fichier (clic, frappe).
    #[default]
    OnDemand,
    /// Jamais.
    Off,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Analysis {
    pub mode: AnalysisMode,
    /// Arrêt d'un serveur sans interaction depuis ce délai ; 0 = jamais.
    pub idle_stop_minutes: u32,
    /// Index de projet (index/) ; false = désactivé.
    pub index: bool,
    /// Au-delà, seuls les premiers fichiers sont indexés (garde-fou mémoire).
    pub index_max_files: u32,
}

impl Default for Analysis {
    fn default() -> Self {
        Self {
            mode: AnalysisMode::OnDemand,
            idle_stop_minutes: 15,
            index: true,
            index_max_files: 20_000,
        }
    }
}

/// Génération des messages de commit par Claude (`claude -p`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Git {
    /// Alias (`haiku`, `sonnet`, `opus`) ou identifiant complet du modèle.
    pub commit_model: String,
    /// Consignes données à Claude ; IDEuh y ajoute les commits récents et le diff.
    pub commit_prompt: String,
    /// Récupération (`git fetch`) en arrière-plan toutes les N minutes ; 0 = jamais.
    pub auto_fetch_minutes: u32,
}

pub const DEFAULT_COMMIT_PROMPT: &str = "Rédige le message de commit Git des modifications ci-dessous.
- Première ligne : résumé de 72 caractères au plus, sans point final.
- Si utile, une ligne vide puis une liste à tirets des changements notables (le pourquoi plutôt que le comment).
- Même langue et même style que les commits récents du dépôt.
- Réponds uniquement avec le message, sans bloc de code ni commentaire.";

impl Default for Git {
    fn default() -> Self {
        Self {
            commit_model: "sonnet".into(),
            commit_prompt: DEFAULT_COMMIT_PROMPT.into(),
            auto_fetch_minutes: 10,
        }
    }
}

/// Relecture des tâches par un second Claude, en lecture seule.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ReviewMode {
    /// Jamais.
    Off,
    /// À la demande seulement.
    Manual,
    /// Après chaque vérification réussie ; la revue informe sans bloquer.
    #[default]
    Advisory,
    /// Après chaque vérification réussie ; les points bloquants ou majeurs repartent à
    /// l'agent (dans la limite des tentatives) et empêchent l'intégration.
    Blocking,
}

/// Tâches parallèles : vérification et réparation, relecture.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Tasks {
    /// Lancer les gates quand l'agent d'une tâche termine son tour.
    pub auto_verify: bool,
    /// En cas d'échec, transmettre le rapport à l'agent pour qu'il corrige.
    pub auto_repair: bool,
    /// Tentatives de réparation automatiques avant de rendre la main.
    pub max_attempts: u32,
    /// Vérifications simultanées (builds et tests sont lourds).
    pub parallel_gates: u32,
    /// Tests un par un : toutes les vérifications (tâches, jalons, nœuds de test) passent par
    /// une seule file, et les agents des graphes ne lancent pas eux-mêmes les suites de tests.
    pub serial_tests: bool,
    /// Outils MCP permis d'office aux agents des tâches (aucune permission à accorder).
    pub allow_mcp: bool,
    /// Nouveaux graphes : modèle des agents (alias ou identifiant complet).
    pub agent_model: String,
    /// Nouveaux graphes : modèle du Planner.
    pub planner_model: String,
    /// Nouveaux graphes : autonomie des agents.
    pub autonomy: crate::tasks::Autonomy,
    pub review: ReviewMode,
    /// Modèle du relecteur.
    pub review_model: String,
    /// Builds Rust des tâches dans un dossier commun (`.ideuh/worktrees/.target`) plutôt
    /// qu'un `target/` par worktree. Risqué : Cargo peut y prendre le code compilé par un autre
    /// worktree, et une vérification valider le mauvais. Sans effet sous Windows.
    pub shared_build_dir: bool,
    /// Taille au-delà de laquelle ce dossier est vidé (Gio, 0 = jamais).
    pub build_dir_max_gb: u32,
    /// Budget disque de `.ideuh/` par projet (Gio, 0 = aucun), contrôlé pendant les graphes :
    /// au-delà, les builds des tâches terminées sont supprimés, puis une alerte part.
    pub disk_budget_gb: u32,
    /// Chemin de Codex CLI, pour les agents sous Codex ou un modèle local ; vide = détection.
    pub codex_binary: String,
    /// Projets Cargo : compilations des agents et des vérifications sans informations de débogage
    /// ni compilation incrémentale (worktrees bien plus petits, artefacts communs aux deux).
    pub slim_rust_profile: bool,
    /// Projets Cargo : `target/` d'un nouveau worktree amorcé, par liens physiques, avec les
    /// dépendances externes déjà compilées d'une base du projet (`.ideuh/target-base/`).
    pub rust_target_base: bool,
    /// `CARGO_BUILD_JOBS` des agents et des vérifications ; 0 = automatique (la moitié des
    /// cœurs, au plus 8).
    pub cargo_build_jobs: u32,
    /// Vérifications Rust qui compilent en même temps sur la machine (0 = sans limite).
    pub rust_builds: u32,
    /// Limite de mémoire par nœud (« 8G ») : agent et vérifications dans un scope systemd
    /// (Linux, `systemd-run --user`). Vide = automatique pour les agents (un quart de la mémoire,
    /// au moins 4 Go) et aucune pour les vérifications ; « none » ou « 0 » = aucune.
    pub memory_max: String,
    /// Swap permis au-delà de la mémoire, dans la limite de `memory_max`.
    pub memory_swap: bool,
    /// Tours consécutifs sans changement du worktree et avec la même réponse de l'agent avant
    /// de bloquer le nœud (0 = pas de détection).
    pub loop_threshold: u32,
}

impl Tasks {
    /// Budget disque en octets (0 = aucun).
    pub fn disk_budget(&self) -> u64 {
        u64::from(self.disk_budget_gb) << 30
    }

    /// Vérifications qui tournent en même temps.
    pub fn test_slots(&self) -> usize {
        if self.serial_tests {
            1
        } else {
            self.parallel_gates.max(1) as usize
        }
    }
}

impl Default for Tasks {
    fn default() -> Self {
        Self {
            auto_verify: true,
            auto_repair: true,
            max_attempts: 3,
            parallel_gates: 2,
            serial_tests: true,
            allow_mcp: true,
            agent_model: "sonnet".into(),
            planner_model: "opus".into(),
            autonomy: crate::tasks::Autonomy::Auto,
            review: ReviewMode::Advisory,
            review_model: "sonnet".into(),
            shared_build_dir: false,
            build_dir_max_gb: 20,
            disk_budget_gb: 0,
            codex_binary: String::new(),
            slim_rust_profile: true,
            rust_target_base: true,
            cargo_build_jobs: 0,
            rust_builds: 2,
            memory_max: String::new(),
            memory_swap: false,
            loop_threshold: 3,
        }
    }
}

/// Assistant de chaque rôle : Claude Code, Codex CLI, ou un modèle local servi par Ollama et
/// piloté par Codex CLI.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Assistants {
    /// Conversations du panneau.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub conversations: AssistantId,
    /// Sessions des tâches créées à la main.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub tasks: AssistantId,
    /// Planner des nouveaux graphes.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub planner: AssistantId,
    /// Agents et nœuds (relecture, exploration) des nouveaux graphes ; chaque graphe et chaque
    /// nœud peut en changer.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub agents: AssistantId,
    /// Relecture des tâches.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub review: AssistantId,
    /// Messages de commit générés.
    #[serde(deserialize_with = "crate::assistants::stored_id")]
    pub commit: AssistantId,
    /// Modèle de Codex (sessions et appels ponctuels) ; vide = celui de ~/.codex/config.toml.
    pub codex_model: String,
    /// Escalade des agents des graphes : un nœud qui bute monte d'un palier (nouveau nœud
    /// greffé, même tâche, modèle plus fort).
    pub escalation: bool,
    /// Réparations sur un même palier avant de monter.
    pub repairs_per_rung: u32,
    /// Palier de départ de chaque correction successive d'un même nœud (indice dans l'échelle) ;
    /// la dernière valeur vaut pour les suivantes. Borné au palier avant le dernier.
    pub correction_rungs: Vec<u32>,
    /// Paliers des agents sous Claude, du plus économique au plus puissant.
    pub claude_ladder: Vec<Rung>,
    /// Paliers des agents sous Codex.
    pub codex_ladder: Vec<Rung>,
    /// Assistants déclarés (`[[assistants.custom]]`).
    pub custom: Vec<Declaration>,
}

/// Palier d'escalade : modèle et effort de raisonnement ; `confirm` : la montée vers ce palier
/// attend votre accord.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Rung {
    pub model: String,
    /// Vide = celui par défaut de l'outil.
    pub effort: String,
    pub confirm: bool,
}

fn rung(model: &str, effort: &str, confirm: bool) -> Rung {
    Rung {
        model: model.into(),
        effort: effort.into(),
        confirm,
    }
}

impl Default for Assistants {
    fn default() -> Self {
        Self {
            conversations: AssistantId::CLAUDE,
            tasks: AssistantId::CLAUDE,
            planner: AssistantId::CLAUDE,
            agents: AssistantId::CLAUDE,
            review: AssistantId::CLAUDE,
            commit: AssistantId::CLAUDE,
            codex_model: String::new(),
            escalation: true,
            repairs_per_rung: 1,
            correction_rungs: vec![0, 1, 2],
            claude_ladder: vec![
                rung("haiku", "", false),
                rung("sonnet", "", false),
                rung("opus", "", false),
                rung("fable", "", true),
            ],
            codex_ladder: vec![
                rung("gpt-6-luna", "low", false),
                rung("gpt-6-luna", "medium", false),
                rung("gpt-6.1-sol", "medium", false),
                rung("gpt-6.1-sol", "high", false),
                rung("gpt-6-astra", "high", true),
            ],
            custom: Vec::new(),
        }
    }
}

/// Alertes de bureau.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Notifications {
    pub desktop: bool,
    /// Travail terminé : graphe intégré, tour de Claude fini.
    pub on_done: bool,
    /// Échecs : vérifications, agents, commandes.
    pub on_error: bool,
    /// Action attendue : validation, décision, Claude qui attend une réponse.
    pub on_action: bool,
    /// Seulement quand IDEuh n'a pas le focus.
    pub only_unfocused: bool,
    /// Son joué avec l'alerte (version native).
    pub sound: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            desktop: true,
            on_done: true,
            on_error: true,
            on_action: true,
            only_unfocused: true,
            sound: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Files {
    /// Dossiers ignorés par le watcher quand le projet n'est pas un dépôt Git
    /// (dans un dépôt, le .gitignore fait foi).
    pub watch_exclude: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub appearance: Appearance,
    pub editor: Editor,
    pub terminal: Terminal,
    pub claude: Claude,
    pub assistants: Assistants,
    pub security: Security,
    pub git: Git,
    pub tasks: Tasks,
    pub notifications: Notifications,
    pub files: Files,
    /// Analyse du code : quand les serveurs de langage tournent.
    pub analysis: Analysis,
    /// Serveurs de langage, par langage (`php`, `csharp`…).
    pub lsp: LspSettings,
    /// Raccourcis personnalisés : identifiant de commande → combinaison (`""` = désactivé).
    pub keys: std::collections::BTreeMap<String, String>,
    pub plugins: Plugins,
}

/// Extensions (`~/.config/ideuh/plugins/`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Plugins {
    /// Extensions désactivées (identifiants : dossier, ou extension intégrée).
    pub disabled: Vec<String>,
    /// Plugin Claude Code intégré d'IDEuh (`--plugin-dir`, commandes `/ideuh:*`) ; lu au
    /// lancement des sessions.
    pub claude_enabled: bool,
}

impl Default for Plugins {
    fn default() -> Self {
        Self {
            disabled: Vec::new(),
            claude_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct LspLanguage {
    /// Utiliser le serveur installé sur le système plutôt que celui géré par IDEuh.
    pub use_system: bool,
    /// Chemin du serveur du système ; vide = recherche dans le PATH.
    pub system_path: String,
}

/// Réglages LSP de chaque langage du catalogue (tous présents par défaut).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(transparent)]
pub struct LspSettings(pub std::collections::BTreeMap<String, LspLanguage>);

impl Default for LspSettings {
    fn default() -> Self {
        Self(
            crate::toolchain::LANGUAGES
                .iter()
                .map(|l| (l.id.to_string(), LspLanguage::default()))
                .collect(),
        )
    }
}

impl LspSettings {
    pub fn get(&self, id: &str) -> Option<&LspLanguage> {
        self.0.get(id)
    }
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: Theme::Dark,
            ui_font_size: 13,
            language: Language::Auto,
            show_costs: true,
            show_system: true,
        }
    }
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            font_family: "JetBrains Mono Variable".into(),
            font_size: 13,
            line_height: 20,
            tab_size: 4,
            word_wrap: false,
            minimap: false,
        }
    }
}

impl Default for Terminal {
    fn default() -> Self {
        Self {
            font_size: 13,
            shell: String::new(),
            webgl_renderer: false,
            scrollback: 10_000,
        }
    }
}

impl Default for Files {
    fn default() -> Self {
        Self {
            watch_exclude: [
                "node_modules",
                "target",
                "dist",
                "build",
                "vendor",
                ".venv",
                "__pycache__",
            ]
            .map(String::from)
            .to_vec(),
        }
    }
}

// ---------------------------------------------------------------------------
// Fichier TOML
// ---------------------------------------------------------------------------

pub fn settings_path() -> Result<PathBuf> {
    let dir = dirs::config_dir().ok_or_else(|| Error::msg("dossier de configuration introuvable"))?;
    Ok(dir.join("ideuh").join("settings.toml"))
}

/// Le TOML utilise des clés snake_case (convention TOML), le frontend du camelCase :
/// on passe par une représentation intermédiaire pour ne pas dupliquer les structures.
/// Les valeurs hors bornes sont ramenées ; le message de chaque correction est renvoyé.
fn parse_checked(text: &str) -> Result<(Settings, Vec<String>)> {
    let value: toml::Value = toml::from_str(text).map_err(|e| Error::msg(format!("settings.toml : {e}")))?;
    let json = serde_json::to_value(value)?;
    let settings: Settings = serde_json::from_value(camel_keys(json))?;
    Ok(checked(settings))
}

/// Valide les réglages (bornes) ; renvoie les réglages corrigés et les messages de correction.
fn checked(mut settings: Settings) -> (Settings, Vec<String>) {
    let mut warnings: Vec<String> = settings.claude.normalize_handoff_timeout().into_iter().collect();
    warnings.extend(check_assistants(&settings.assistants));
    (settings, warnings)
}

/// Déclarations refusées et rôles sans assistant : signalés, jamais effacés.
fn check_assistants(a: &Assistants) -> Vec<String> {
    let mut warnings = Vec::new();
    for (i, refused) in crate::assistants::refusals(&a.custom).into_iter().enumerate() {
        if let Some(e) = refused {
            warnings.push(format!("assistants.custom n° {} refusé : {e}", i + 1));
        }
    }
    let builtin = [AssistantId::CLAUDE, AssistantId::CODEX, AssistantId::LOCAL];
    let roles = [
        ("conversations", a.conversations),
        ("tasks", a.tasks),
        ("planner", a.planner),
        ("agents", a.agents),
        ("review", a.review),
        ("commit", a.commit),
    ];
    for (role, id) in roles {
        if builtin.contains(&id) {
            continue;
        }
        match a.custom.iter().find(|d| d.id == id.as_str()) {
            None => warnings.push(format!("assistants.{role} : « {id} » n'est pas déclaré")),
            Some(d) if (role == "conversations" || role == "tasks") && d.interactive_command.is_empty() => {
                warnings.push(format!("assistants.{role} : « {id} » n'a pas d'interactive_command"));
            }
            Some(_) => {}
        }
    }
    warnings
}

/// Assistants déclarés par les réglages, mis au registre.
fn declare(settings: &Settings) {
    AssistantRegistry::shared().declare(&settings.assistants.custom);
}

/// Pour un processus sans contexte (`ideuh --mcp`) : ses schémas listent les assistants déclarés.
pub(crate) fn load_declarations() {
    let text = settings_path().ok().and_then(|p| std::fs::read_to_string(p).ok());
    if let Some(s) = text.and_then(|t| parse_checked(&t).ok()) {
        declare(&s.0);
    }
}

#[cfg(test)]
fn parse(text: &str) -> Result<Settings> {
    parse_checked(text).map(|(s, _)| s)
}

fn camel_keys(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (snake_to_camel(&k), camel_keys(v)))
                .collect(),
        ),
        other => other,
    }
}

fn snake_to_camel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut upper = false;
    for c in s.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn q(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

/// Chaîne sur plusieurs lignes : littérale `'''…'''` (lisible) quand c'est possible.
fn q_multiline(s: &str) -> String {
    if s.contains('\n') && !s.contains("'''") && !s.ends_with('\'') && !s.contains('\r') {
        format!("'''\n{s}'''")
    } else {
        q(s)
    }
}

/// Exemples d'assistants déclarés, écrits en commentaire dans le fichier.
const CUSTOM_EXAMPLES: &str = r#"# Un agent en ligne de commande quelconque, sortie en texte brut.
[[assistants.custom]]
id = "mon-agent"
name = "Mon agent"
binary = "mon-agent"
stream = "text"
command = ["run", "--model", "{model}", "--dir", "{cwd}", "{autonomy}", "{prompt}"]
oneshot_command = ["ask", "--read-only", "--model", "{model}"]
interactive_command = ["chat", "--model", "{model}", "{prompt}"]
bypass_args = ["--yes"]
models = ["rapide", "precis"]
ladder = [{ model = "rapide", effort = "", confirm = false }, { model = "precis", effort = "", confirm = true }]

# Un modèle Ollama servi par Aider, qui parle à l'API compatible OpenAI d'Ollama.
[[assistants.custom]]
id = "aider-ollama"
name = "Aider (Ollama)"
binary = "aider"
stream = "text"
model = "openai/qwen3-coder"
command = ["--model", "{model}", "--yes-always", "--no-auto-commits", "--no-gitignore", "--map-tokens", "0", "--chat-history-file", "/dev/null", "--input-history-file", "/dev/null", "--message", "{prompt}"]
oneshot_command = ["--model", "{model}", "--chat-mode", "ask", "--no-gitignore", "--map-tokens", "0", "--chat-history-file", "/dev/null", "--input-history-file", "/dev/null", "--message", "{prompt}"]
env = ["OPENAI_API_BASE=http://127.0.0.1:11434/v1", "OPENAI_API_KEY=ollama"]"#;

/// Rendu du fichier, documenté clé par clé.
pub fn render(s: &Settings) -> String {
    let theme = match s.appearance.theme {
        Theme::Dark => "dark",
        Theme::Light => "light",
        Theme::System => "system",
    };
    let excludes = s
        .files
        .watch_exclude
        .iter()
        .map(|e| q(e))
        .collect::<Vec<_>>()
        .join(", ");
    let list = |v: &[String]| v.iter().map(|e| q(e)).collect::<Vec<_>>().join(", ");
    let ladder = |v: &[Rung]| {
        let rungs: Vec<String> = v
            .iter()
            .map(|r| {
                format!(
                    "\n  {{ model = {}, effort = {}, confirm = {} }}",
                    q(&r.model),
                    q(&r.effort),
                    r.confirm
                )
            })
            .collect();
        if rungs.is_empty() {
            String::new()
        } else {
            format!("{},\n", rungs.join(","))
        }
    };
    let custom: String = s
        .assistants
        .custom
        .iter()
        .map(|d| {
            let mut out = format!(
                "\n[[assistants.custom]]\nid = {}\nname = {}\nbinary = {}\nstream = {}\n",
                q(&d.id),
                q(&d.name),
                q(&d.binary),
                q(&d.stream)
            );
            if !d.model.is_empty() {
                out += &format!("model = {}\n", q(&d.model));
            }
            for (key, values) in [
                ("command", &d.command),
                ("resume_command", &d.resume_command),
                ("oneshot_command", &d.oneshot_command),
                ("interactive_command", &d.interactive_command),
                ("interactive_resume_command", &d.interactive_resume_command),
                ("auto_args", &d.auto_args),
                ("edits_args", &d.edits_args),
                ("bypass_args", &d.bypass_args),
                ("env", &d.env),
                ("models", &d.models),
                ("capabilities", &d.capabilities),
            ] {
                if !values.is_empty() {
                    out += &format!("{key} = [{}]\n", list(values));
                }
            }
            if !d.ladder.is_empty() {
                out += &format!("ladder = [{}]\n", ladder(&d.ladder));
            }
            out
        })
        .collect();
    let examples: String = CUSTOM_EXAMPLES
        .lines()
        .map(|l| if l.is_empty() { "#\n".into() } else { format!("# {l}\n") })
        .collect();
    let keys: String = s
        .keys
        .iter()
        .map(|(command, combo)| format!("{} = {}\n", q(command), q(combo)))
        .collect();
    let default_lsp = LspLanguage::default();
    let lsp = crate::toolchain::LANGUAGES
        .iter()
        .map(|l| {
            let c = s.lsp.get(l.id).unwrap_or(&default_lsp);
            format!(
                "[lsp.{}]\n# {} : true = serveur du système ({}) au lieu de celui géré par IDEuh\nuse_system = {}\nsystem_path = {}\n",
                l.id,
                l.name,
                l.system_command,
                c.use_system,
                q(&c.system_path)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        r#"# Réglages d'IDEuh. Modifiable à la main : les changements sont pris en compte à l'enregistrement.
# Aussi éditable depuis l'écran Préférences (Ctrl+,).

[appearance]
# "dark", "light" ou "system" (suit le thème du système)
theme = "{theme}"
# Taille du texte de l'interface, en pixels
ui_font_size = {ui_font_size}
# Langue de l'interface : "auto" (celle du système), "fr" ou "en"
language = "{language}"
# Coûts (équivalent API) et nombres de jetons dans l'interface ; false les masque partout
show_costs = {show_costs}
# Processeur et mémoire de la machine dans la barre de titre (et part des nœuds des graphes)
show_system = {show_system}

[editor]
font_family = {font_family}
font_size = {editor_font_size}
line_height = {line_height}
tab_size = {tab_size}
word_wrap = {word_wrap}
minimap = {minimap}

[terminal]
font_size = {term_font_size}
# Shell des terminaux ; vide = $SHELL
shell = {shell}
# Rendu WebGL des terminaux : sous WebKitGTK, il fige l'affichage jusqu'à une demi-seconde
# pendant la frappe ; le rendu par défaut (DOM) reste réactif
webgl_renderer = {webgl}
scrollback = {scrollback}

[claude]
# Chemin du binaire claude ; vide = détection automatique
binary = {binary}
# Options ajoutées à chaque lancement de Claude, une option (et sa valeur) par entrée.
# Ex. : args = ["--model sonnet", "--effort high", "--add-dir ../commun"]
args = [{args}]
# Options ajoutées en mode Bypass (switch de la barre de titre)
bypass_args = [{bypass_args}]
# true = les projets ouverts dans IDEuh sont marqués comme dossiers de confiance pour Claude
# Code (~/.claude.json), comme en répondant « Yes, I trust this folder » : la question ne
# revient plus, ni pour les worktrees des tâches. Jamais pour / ni le dossier personnel.
trust_projects = {trust_projects}
# Délai maximal (minutes) de la passation (bouton « Passation ») avant abandon ; entre 1 et 120,
# hors bornes ramené à la borne la plus proche
handoff_timeout_min = {handoff_timeout_min}
# Fenêtre de contexte des conversations pour la jauge : "auto" (déduite du transcript), "200k"
# ou "1m". Un contexte plus grand que la fenêtre réglée est signalé.
context_window = "{context_window}"

[assistants]
# Assistant de chaque rôle : "claude" (Claude Code), "codex" (Codex CLI) ou "local" (modèle
# servi par Ollama, piloté par Codex CLI). conversations = panneau de conversations ;
# tasks = tâches créées à la main ; planner = Planner des graphes ; agents = agents et nœuds
# des nouveaux graphes (modifiable par graphe et par nœud) ; review = relecture des tâches ;
# commit = messages de commit générés
conversations = "{as_conversations}"
tasks = "{as_tasks}"
planner = "{as_planner}"
agents = "{as_agents}"
review = "{as_review}"
commit = "{as_commit}"
# Modèle de Codex (gpt-6.1-sol…) ; vide = celui de ~/.codex/config.toml
codex_model = {codex_model}
# Escalade des agents des graphes : un nœud qui bute (vérifications, relecture ou intégration
# toujours en échec après repairs_per_rung réparation(s)) monte d'un palier : un nœud est
# greffé au graphe, il reprend la même session avec le modèle suivant. Un palier
# confirm = true attend votre accord.
escalation = {escalation}
repairs_per_rung = {repairs_per_rung}
# Palier de départ des corrections successives d'un même nœud (0 = premier palier de
# l'échelle) : la 1re correction au palier 0, la 2e au 1, la 3e au 2 ; la dernière valeur
# vaut pour les suivantes. Jamais le dernier palier, qui attend votre accord.
correction_rungs = [{correction_rungs}]
# Paliers, du plus économique au plus puissant : modèle, effort de raisonnement ("" = défaut
# de l'outil ; Claude : low, medium, high, xhigh, max ; Codex : low, medium, high, xhigh…)
claude_ladder = [{claude_ladder}]
codex_ladder = [{codex_ladder}]
# Assistants ajoutés à claude, codex et local : une table [[assistants.custom]] chacun, utilisable
# comme exécuteur d'un graphe ou d'un nœud (et comme planner, agents, review ou commit).
#   stream : sortie de la commande, "claude" (flux JSON de `claude -p --output-format stream-json`),
#   "codex" (flux de `codex exec --json`) ou "text" (texte brut, code de sortie 0 = réussite).
#   Variables des arguments et de env : {{prompt}}, {{model}}, {{effort}}, {{session}}, {{cwd}},
#   {{mcp_config}} (fichier du serveur MCP d'IDEuh) et {{autonomy}} (seule dans son argument, remplacée
#   par auto_args, edits_args ou bypass_args). Une variable vide retire son argument et l'option
#   qui le précède. command doit contenir {{prompt}}.
#   capabilities : "resume" (avec resume_command et interactive_resume_command ; stream claude ou
#   codex), "mcp", "effort".
#   oneshot_command : appel en lecture seule (Planner, relecture, exploration, message de commit) ;
#   sans {{prompt}}, la consigne arrive sur l'entrée standard. Sans lui, ces rôles sont refusés.
# Attention : IDEuh ne met aucun bac à sable autour de ces commandes et n'y impose ni les verrous
# de fichiers ni la lecture seule ; ce sont leurs options qui les limitent.
# Deux exemples (à vérifier avec la version installée) :
#
{examples}{custom}
[security]
# true = aucune restriction : accès aux fichiers hors du projet, et Claude lancé avec
# les options claude.bypass_args
bypass_permissions = {bypass}

[git]
# Messages de commit générés par Claude (bouton « Générer » du panneau Changes) :
# modèle (haiku, sonnet, opus ou identifiant complet) et consignes. IDEuh y ajoute
# les derniers commits du dépôt et le diff des fichiers cochés.
commit_model = {commit_model}
commit_prompt = {commit_prompt}
# Récupération des branches distantes (git fetch) en arrière-plan toutes les N minutes, sans
# demande de mot de passe ; le nombre de commits à récupérer s'affiche à côté de la branche.
# 0 = jamais.
auto_fetch_minutes = {auto_fetch}

[tasks]
# Tâches parallèles : vérifications (gates de .ideuh/gates.toml) lancées quand l'agent
# termine son tour, et rapport transmis à l'agent en cas d'échec, au plus max_attempts
# fois avant de vous rendre la main.
auto_verify = {auto_verify}
auto_repair = {auto_repair}
max_attempts = {max_attempts}
# Vérifications simultanées, toutes tâches confondues
parallel_gates = {parallel_gates}
# Tests un par un : toutes les vérifications passent dans une seule file (parallel_gates est
# alors ignoré), et les agents des graphes ne lancent pas eux-mêmes les suites de tests
serial_tests = {serial_tests}
# Outils MCP (Blender, navigateur…) permis d'office aux agents des tâches
allow_mcp = {allow_mcp}
# Nouveaux graphes : modèle des agents et du Planner (alias ou identifiant complet), et
# autonomie des agents ("auto" : bac à sable bubblewrap ; "edits" ; "bypass" : aucune restriction)
agent_model = {agent_model}
planner_model = {planner_model}
autonomy = "{autonomy}"
# Relecture par un second Claude en lecture seule, après des vérifications réussies :
#   "off" = jamais, "manual" = à la demande, "advisory" = automatique, pour information,
#   "blocking" = automatique, les points bloquants ou majeurs repartent à l'agent
review = "{review}"
review_model = {review_model}
# Builds Rust des tâches dans un dossier commun (.ideuh/worktrees/.target) au lieu d'un
# target/ par worktree, vidé à l'ouverture du projet au-delà de build_dir_max_gb Gio (0 = jamais).
# ATTENTION : avec true, une vérification peut valider le code compilé par un autre worktree
# (Cargo compare des dates, et relâche son verrou avant de lancer les tests). Sans effet sous Windows.
shared_build_dir = {shared_build_dir}
build_dir_max_gb = {build_dir_max_gb}
# Budget disque de .ideuh/ par projet, en Gio (0 = aucun), vérifié à l'ouverture et pendant les
# graphes : au-delà, les builds des tâches terminées sont supprimés, puis une alerte vous prévient.
# Les nœuds actifs ne sont jamais touchés.
disk_budget_gb = {disk_budget_gb}
# Projets Cargo : environnement commun aux agents et aux vérifications, sauf variable déjà fixée
# dans .ideuh/worktree.toml. slim_rust_profile : ni débogage ni compilation incrémentale
# (CARGO_INCREMENTAL, CARGO_PROFILE_DEV_DEBUG et CARGO_PROFILE_TEST_DEBUG à 0).
# cargo_build_jobs : CARGO_BUILD_JOBS, 0 = la moitié des cœurs, au plus 8.
slim_rust_profile = {slim_rust_profile}
# Projets Cargo : les dépendances externes sont compilées une fois dans .ideuh/target-base/, puis
# reprises par liens physiques dans le target/ de chaque nouveau worktree (sans effet avec
# shared_build_dir). Refait quand Cargo.lock, rustc ou le profil changent ; false = supprimé.
rust_target_base = {rust_target_base}
cargo_build_jobs = {cargo_build_jobs}
# Vérifications Rust qui compilent en même temps, toutes instances et tous projets confondus
# (0 = sans limite)
rust_builds = {rust_builds}
# Chemin de Codex CLI (assistants "codex" et "local"), vide = détection automatique
codex_binary = {codex_binary}
# Limite de mémoire par nœud, par exemple "8G" : l'agent (session comprise) et les vérifications
# tournent chacun dans un scope `systemd-run --user` (Linux ; sans systemd, sans effet). Vide =
# automatique pour les agents (un quart de la mémoire, au moins 4 Go), aucune pour les
# vérifications ; "none" ou "0" = aucune limite. memory_swap = true : swap permis dans ces scopes.
memory_max = {memory_max}
memory_swap = {memory_swap}
# Agent qui tourne en rond : après ce nombre de tours consécutifs sans aucun changement du
# worktree et avec la même réponse, le nœud est bloqué en attente de votre décision (0 = jamais)
loop_threshold = {loop_threshold}

[notifications]
# Alertes de bureau : graphe terminé (on_done), échec (on_error), action attendue de votre
# part : validation, décision, Claude qui attend une réponse (on_action)
desktop = {notif_desktop}
on_done = {notif_done}
on_error = {notif_error}
on_action = {notif_action}
# Seulement quand IDEuh n'a pas le focus
only_unfocused = {notif_unfocused}
# Son joué avec chaque alerte (version native)
sound = {notif_sound}

[analysis]
# Serveurs de langage (diagnostics, complétion, indexation) :
#   "on-demand" = démarrés seulement quand vous cliquez ou tapez dans un fichier
#   "auto"      = démarrés dès qu'un fichier du langage est ouvert
#   "off"       = jamais
mode = "{analysis_mode}"
# Arrêt d'un serveur après ce nombre de minutes sans interaction (0 = jamais)
idle_stop_minutes = {idle_stop}
# Index de projet d'IDEuh (recherche de symboles, relais des serveurs) : construit à
# l'ouverture, puis tenu à jour fichier par fichier. false = désactivé.
index = {index}
# Au-delà de ce nombre de fichiers, seuls les premiers sont indexés
index_max_files = {index_max}

[files]
# Dossiers ignorés par le watcher quand le projet n'est pas un dépôt Git
watch_exclude = [{excludes}]

[plugins]
# Extensions de ~/.config/ideuh/plugins/ (Préférences > Extensions) : celles à ne pas charger
disabled = [{plugins_disabled}]
# Plugin Claude Code intégré d'IDEuh (/ideuh:handoff, /ideuh:reprise) : false = non passé aux
# nouvelles sessions (Préférences > Extensions)
claude_enabled = {plugins_claude}

[keys]
# Raccourcis personnalisés, modifiables dans Préférences > Raccourcis (liste des commandes) :
# identifiant de commande = combinaison(s) séparées par des espaces, ex. "file.save" = "Ctrl+S" ;
# "" désactive.
{keys}
# Serveurs de langage : par défaut, IDEuh utilise ses propres copies (installées dans sa
# boîte à outils, runtimes compris). Le serveur du système ne sert que sur option.
{lsp}"#,
        ui_font_size = s.appearance.ui_font_size,
        show_costs = s.appearance.show_costs,
        show_system = s.appearance.show_system,
        serial_tests = s.tasks.serial_tests,
        allow_mcp = s.tasks.allow_mcp,
        agent_model = q(&s.tasks.agent_model),
        planner_model = q(&s.tasks.planner_model),
        autonomy = s.tasks.autonomy.as_str(),
        language = match s.appearance.language {
            Language::Auto => "auto",
            Language::Fr => "fr",
            Language::En => "en",
        },
        font_family = q(&s.editor.font_family),
        editor_font_size = s.editor.font_size,
        line_height = s.editor.line_height,
        tab_size = s.editor.tab_size,
        word_wrap = s.editor.word_wrap,
        minimap = s.editor.minimap,
        term_font_size = s.terminal.font_size,
        shell = q(&s.terminal.shell),
        webgl = s.terminal.webgl_renderer,
        scrollback = s.terminal.scrollback,
        binary = q(&s.claude.binary),
        args = list(&s.claude.args),
        bypass_args = list(&s.claude.bypass_args),
        trust_projects = s.claude.trust_projects,
        handoff_timeout_min = s.claude.handoff_timeout_min,
        context_window = s.claude.context_window,
        as_conversations = s.assistants.conversations,
        as_tasks = s.assistants.tasks,
        as_planner = s.assistants.planner,
        as_agents = s.assistants.agents,
        as_review = s.assistants.review,
        as_commit = s.assistants.commit,
        codex_model = q(&s.assistants.codex_model),
        escalation = s.assistants.escalation,
        repairs_per_rung = s.assistants.repairs_per_rung,
        correction_rungs = s
            .assistants
            .correction_rungs
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", "),
        claude_ladder = ladder(&s.assistants.claude_ladder),
        codex_ladder = ladder(&s.assistants.codex_ladder),
        examples = examples,
        custom = custom,
        bypass = s.security.bypass_permissions,
        commit_model = q(&s.git.commit_model),
        commit_prompt = q_multiline(&s.git.commit_prompt),
        auto_fetch = s.git.auto_fetch_minutes,
        notif_desktop = s.notifications.desktop,
        notif_done = s.notifications.on_done,
        notif_error = s.notifications.on_error,
        notif_action = s.notifications.on_action,
        notif_unfocused = s.notifications.only_unfocused,
        notif_sound = s.notifications.sound,
        auto_verify = s.tasks.auto_verify,
        auto_repair = s.tasks.auto_repair,
        max_attempts = s.tasks.max_attempts,
        parallel_gates = s.tasks.parallel_gates,
        review = match s.tasks.review {
            ReviewMode::Off => "off",
            ReviewMode::Manual => "manual",
            ReviewMode::Advisory => "advisory",
            ReviewMode::Blocking => "blocking",
        },
        review_model = q(&s.tasks.review_model),
        shared_build_dir = s.tasks.shared_build_dir,
        build_dir_max_gb = s.tasks.build_dir_max_gb,
        disk_budget_gb = s.tasks.disk_budget_gb,
        codex_binary = q(&s.tasks.codex_binary),
        slim_rust_profile = s.tasks.slim_rust_profile,
        rust_target_base = s.tasks.rust_target_base,
        cargo_build_jobs = s.tasks.cargo_build_jobs,
        rust_builds = s.tasks.rust_builds,
        memory_max = q(&s.tasks.memory_max),
        memory_swap = s.tasks.memory_swap,
        loop_threshold = s.tasks.loop_threshold,
        plugins_disabled = list(&s.plugins.disabled),
        plugins_claude = s.plugins.claude_enabled,
        analysis_mode = match s.analysis.mode {
            AnalysisMode::Auto => "auto",
            AnalysisMode::OnDemand => "on-demand",
            AnalysisMode::Off => "off",
        },
        idle_stop = s.analysis.idle_stop_minutes,
        index = s.analysis.index,
        index_max = s.analysis.index_max_files,
    )
}

pub(crate) fn load_or_create() -> Result<Settings> {
    let path = settings_path()?;
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            let (s, warnings) = parse_checked(&text)?;
            declare(&s);
            for w in warnings {
                eprintln!("[ideuh] settings.toml : {w}");
            }
            Ok(s)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let s = Settings::default();
            write(&path, &s)?;
            Ok(s)
        }
        Err(e) => Err(e.into()),
    }
}

fn write(path: &Path, s: &Settings) -> Result<()> {
    std::fs::create_dir_all(path.parent().unwrap())?;
    let text = match std::fs::read_to_string(path) {
        Ok(old) => render_keeping(&old, s).map_or_else(|| set_aside(path).map(|()| render(s)), Ok)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => render(s),
        // Pas du texte : il est gardé de côté, comme un TOML invalide.
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            set_aside(path)?;
            render(s)
        }
        Err(e) => return Err(e.into()),
    };
    std::fs::write(path, text)?;
    Ok(())
}

/// Copie un fichier illisible sous un nom libre (`settings.toml.invalide`, puis `.invalide-2`…).
fn set_aside(path: &Path) -> Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let copy = (1..)
        .map(|n| match n {
            1 => path.with_file_name(format!("{name}.invalide")),
            n => path.with_file_name(format!("{name}.invalide-{n}")),
        })
        .find(|p| !p.exists())
        .expect("suite infinie de noms");
    std::fs::copy(path, copy)?;
    Ok(())
}

/// Rendu de `s` complété par ce que l'ancien fichier `old` contient et qu'IDEuh ne reconnaît pas.
/// `None` : l'ancien fichier est illisible.
///
/// « Inconnu » : présent dans l'ancien fichier, mais absent de ce qu'IDEuh réécrirait sans rien
/// changer. Une entrée que l'utilisateur retire (raccourci, assistant, palier) n'en est donc pas.
fn render_keeping(old: &str, s: &Settings) -> Option<String> {
    let (previous, _) = parse_checked(old).ok()?;
    let old: DocumentMut = old.parse().ok()?;
    let known: DocumentMut = render(&previous).parse().ok()?;
    let mut new: DocumentMut = render(s).parse().ok()?;
    keep_unknown(old.as_table(), known.as_table(), new.as_table_mut());
    Some(new.to_string())
}

/// Clé de `table` désignant le même réglage que `key` (`font_size` et `fontSize` sont lus de même).
fn same_key(table: &dyn TableLike, key: &str) -> Option<String> {
    let camel = snake_to_camel(key);
    table
        .iter()
        .map(|(k, _)| k)
        .find(|k| snake_to_camel(k) == camel)
        .map(String::from)
}

fn keep_unknown(old: &dyn TableLike, known: &dyn TableLike, new: &mut dyn TableLike) {
    for (key, item) in old.iter() {
        let Some(known_key) = same_key(known, key) else {
            if same_key(new, key).is_none() {
                let mut item = item.clone();
                move_to_end(&mut item);
                // Avec sa clé d'origine, qui porte les commentaires écrits au-dessus d'elle.
                match old.get_key_value(key) {
                    Some((key, _)) => new.entry_format(key).or_insert(item),
                    None => new.entry(key).or_insert(item),
                };
            }
            continue;
        };
        let Some(known) = known.get(&known_key) else { continue };
        let Some(new) = same_key(new, key).and_then(|k| new.get_mut(&k)) else {
            continue;
        };
        if let (Some(old), Some(known)) = (item.as_table_like(), known.as_table_like()) {
            if let Some(new) = new.as_table_like_mut() {
                keep_unknown(old, known, new);
            }
        } else {
            keep_unknown_in_lists(item, known, new);
        }
    }
}

/// Les tables reprises vont à la fin du fichier : leur place d'origine n'a pas de sens dans le
/// nouveau, et en dépendre le ferait changer d'une écriture à l'autre.
fn move_to_end(item: &mut Item) {
    let tables: Vec<&mut toml_edit::Table> = match item {
        Item::Table(table) => vec![table],
        Item::ArrayOfTables(array) => array.iter_mut().collect(),
        _ => return,
    };
    for table in tables {
        table.set_position(Some(isize::MAX));
        for (_, child) in table.iter_mut() {
            move_to_end(child);
        }
    }
}

/// Éléments d'une liste de tables (`[[…]]` ou tables en ligne), chacun avec ce qui l'identifie :
/// son `id` (assistant déclaré), sinon son modèle et son effort (palier), sinon son rang.
fn elements(list: &Item) -> Vec<(String, &dyn TableLike)> {
    let tables: Vec<&dyn TableLike> = match list {
        Item::ArrayOfTables(a) => a.iter().map(|t| t as &dyn TableLike).collect(),
        Item::Value(Value::Array(a)) => a
            .iter()
            .filter_map(|v| v.as_inline_table().map(|t| t as &dyn TableLike))
            .collect(),
        _ => Vec::new(),
    };
    tables
        .into_iter()
        .enumerate()
        .map(|(i, t)| (identity(i, t), t))
        .collect()
}

fn identity(index: usize, table: &dyn TableLike) -> String {
    let text = |key| table.get(key).and_then(Item::as_str);
    match (text("id"), text("model")) {
        (Some(id), _) => format!("id {id}"),
        (None, Some(model)) => format!("modèle {model} {}", text("effort").unwrap_or_default()),
        (None, None) => format!("rang {index}"),
    }
}

fn keep_unknown_in_lists(old: &Item, known: &Item, new: &mut Item) {
    let old = elements(old);
    let known = elements(known);
    if old.is_empty() || known.is_empty() {
        return;
    }
    let tables: Vec<&mut dyn TableLike> = match new {
        Item::ArrayOfTables(a) => a.iter_mut().map(|t| t as &mut dyn TableLike).collect(),
        Item::Value(Value::Array(a)) => a
            .iter_mut()
            .filter_map(|v| v.as_inline_table_mut().map(|t| t as &mut dyn TableLike))
            .collect(),
        _ => return,
    };
    let mut used = vec![false; old.len()];
    for (index, new) in tables.into_iter().enumerate() {
        let id = identity(index, new);
        // Deux éléments identiques : chacun reprend le sien, dans l'ordre.
        let Some(i) = (0..old.len()).find(|&i| !used[i] && old[i].0 == id) else {
            continue;
        };
        used[i] = true;
        if let Some((_, known)) = known.iter().find(|(k, _)| *k == id) {
            keep_unknown(old[i].1, *known, new);
        }
    }
}

// ---------------------------------------------------------------------------
// État partagé
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct SettingsState {
    current: Arc<RwLock<Settings>>,
    watcher: Arc<Mutex<Option<Watcher>>>,
}

impl SettingsState {
    pub fn new(settings: Settings) -> Self {
        Self {
            current: Arc::new(RwLock::new(settings)),
            watcher: Default::default(),
        }
    }

    /// Charge les réglages. Un fichier invalide n'empêche pas le démarrage : on garde les
    /// valeurs par défaut.
    pub fn load() -> Self {
        let settings = load_or_create().unwrap_or_else(|e| {
            eprintln!("{e}");
            Settings::default()
        });
        crate::platform::set_memory_limits(&settings.tasks.memory_max, settings.tasks.memory_swap);
        Self::new(settings)
    }

    pub fn get(&self) -> Settings {
        self.current.read().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn replace(&self, settings: Settings) {
        *self.current.write().unwrap() = settings;
    }
}

/// Surveille le fichier des réglages, une fois le contexte du cœur en place.
pub fn start_watch(core: &Core) {
    let watcher = settings_path().ok().and_then(|path| watch(core, path).ok());
    *core.settings.watcher.lock().unwrap() = watcher;
}

fn watch(core: &Core, path: PathBuf) -> Result<Watcher> {
    let core = core.clone();
    let file = path.clone();
    // On surveille le dossier : les éditeurs remplacent souvent le fichier (écriture atomique).
    crate::watch::watch(
        path.parent().unwrap(),
        RecursiveMode::NonRecursive,
        Duration::from_millis(200),
        move |paths| {
            if paths.contains(&file) {
                reload(&core, &file);
            }
        },
    )
}

/// Fichier modifié à la main : ses réglages remplacent ceux en mémoire.
fn reload(core: &Core, file: &Path) {
    let Ok(text) = std::fs::read_to_string(file) else {
        return;
    };
    match parse_checked(&text) {
        Ok((new, warnings)) => {
            for w in warnings {
                core.emit(CoreEvent::SettingsError(w));
            }
            let old = core.settings.get();
            if old != new {
                declare(&new);
                crate::platform::set_memory_limits(&new.tasks.memory_max, new.tasks.memory_swap);
                *core.settings.current.write().unwrap() = new.clone();
                crate::index::settings_changed(core, &old, &new);
                core.emit(CoreEvent::SettingsChanged(Box::new(new)));
            }
        }
        Err(e) => {
            core.emit(CoreEvent::SettingsError(e.to_string()));
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPayload {
    settings: Settings,
    path: String,
}

pub fn settings_get(core: &Core) -> Result<SettingsPayload> {
    Ok(SettingsPayload {
        settings: core.settings.get(),
        path: settings_path()?.slash(),
    })
}

/// Polices à chasse fixe installées (`fc-list`), pour le choix de la police de l'éditeur.
pub async fn monospace_fonts() -> Vec<String> {
    let out = std::process::Command::new("fc-list")
        .args([":spacing=mono", "family"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    monospace_families(&out)
}

/// Une famille par ligne (la première des alias séparés par des virgules), sans les
/// polices de symboles ; triées, sans doublon.
fn monospace_families(fc_list: &str) -> Vec<String> {
    let mut fonts: Vec<String> = fc_list
        .lines()
        .filter_map(|l| l.split(',').next())
        .map(|f| f.trim().replace('\\', ""))
        .filter(|f| !f.is_empty() && !f.contains("Emoji") && !f.starts_with("MathJax"))
        .collect();
    fonts.sort_by_key(|f| f.to_lowercase());
    fonts.dedup();
    fonts
}

pub fn settings_save(core: &Core, settings: Settings) -> Result<()> {
    settings_save_to(core, &settings_path()?, settings)
}

/// [`settings_save`] vers un autre fichier que celui de l'utilisateur (essais, tests).
pub fn settings_save_to(core: &Core, path: &Path, settings: Settings) -> Result<()> {
    let (settings, warnings) = checked(settings);
    write(path, &settings)?;
    declare(&settings);
    crate::platform::set_memory_limits(&settings.tasks.memory_max, settings.tasks.memory_swap);
    let old = core.settings.get();
    *core.settings.current.write().unwrap() = settings.clone();
    crate::index::settings_changed(core, &old, &settings);
    // Le watcher verra le même contenu et n'émettra rien : on prévient nous-mêmes.
    core.emit(CoreEvent::SettingsChanged(Box::new(settings)));
    // Valeur ramenée dans ses bornes : on le signale à l'interface.
    for w in warnings {
        core.emit(CoreEvent::SettingsError(w));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Disposition des panneaux : ~/.config/ideuh/layout.json
// ---------------------------------------------------------------------------

/// Fichier plutôt que stockage du navigateur : partagé entre version de développement et
/// version installée, et conservé si le cache de l'application est vidé. Le contenu
/// appartient au frontend (positions, tailles, panneaux masqués) ; on ne fait que le ranger.
fn layout_path() -> Result<PathBuf> {
    Ok(settings_path()?.with_file_name("layout.json"))
}

pub fn layout_load() -> Result<Option<serde_json::Value>> {
    match std::fs::read_to_string(layout_path()?) {
        // Fichier abîmé : disposition par défaut plutôt qu'une erreur au démarrage.
        Ok(text) => Ok(serde_json::from_str(&text).ok()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn layout_save(layout: serde_json::Value) -> Result<()> {
    let path = layout_path()?;
    std::fs::create_dir_all(path.parent().unwrap())?;
    // Écriture atomique : un arrêt brutal ne laisse pas un fichier à moitié écrit.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&layout)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {

    #[test]
    fn monospace_families_from_fc_list() {
        let out = "Noto Mono\nDejaVu Sans Mono,DejaVu Sans Mono Book\nMathJax_Vector\\-Bold\nNoto Color Emoji\nNoto Mono\nandale Mono\n";
        assert_eq!(
            monospace_families(out),
            ["andale Mono", "DejaVu Sans Mono", "Noto Mono"]
        );
    }

    use super::*;

    #[test]
    fn render_roundtrips() {
        let mut s = Settings::default();
        s.appearance.theme = Theme::Light;
        s.appearance.language = Language::En;
        s.terminal.shell = "/bin/zsh \"quoted\"".into();
        s.security.bypass_permissions = true;
        s.files.watch_exclude = vec!["a".into(), "b c".into()];
        s.lsp.0.get_mut("rust").unwrap().use_system = true;
        s.analysis.mode = AnalysisMode::Off;
        s.analysis.idle_stop_minutes = 0;
        s.lsp.0.get_mut("php").unwrap().system_path = "/opt/intelephense".into();
        s.keys.insert("file.save".into(), "Ctrl+Alt+S".into());
        s.keys.insert("palette".into(), String::new());
        s.plugins.disabled = vec!["exemple".into()];
        s.plugins.claude_enabled = false;
        s.claude.handoff_timeout_min = 30;
        s.appearance.show_system = false;
        s.assistants.correction_rungs = vec![0, 2];
        s.tasks.serial_tests = false;
        s.tasks.disk_budget_gb = 40;
        s.tasks.allow_mcp = false;
        s.tasks.agent_model = "claude-opus-5-5".into();
        s.tasks.planner_model = "sonnet".into();
        s.tasks.autonomy = crate::tasks::Autonomy::Bypass;
        assert_eq!(parse(&render(&s)).unwrap(), s);
        for prompt in [
            "Une ligne",
            "Deux\nlignes",
            "Fin par apostrophe\nl'",
            "Avec ''' dedans\nici",
            "\nCommence par un saut",
        ] {
            s.git.commit_prompt = prompt.into();
            assert_eq!(parse(&render(&s)).unwrap().git.commit_prompt, prompt, "{prompt:?}");
        }
    }

    #[test]
    fn default_settings_roundtrip() {
        let s = Settings::default();
        assert_eq!(s.analysis.mode, AnalysisMode::OnDemand);
        assert!(render(&s).contains("mode = \"on-demand\""));
        assert_eq!(parse(&render(&s)).unwrap(), s);
        assert_eq!(
            parse("[analysis]\nmode = \"auto\"\n").unwrap().analysis.mode,
            AnalysisMode::Auto
        );
    }

    #[test]
    fn keeps_declared_assistants() {
        // Les deux exemples du gabarit sont valides.
        let examples = parse(CUSTOM_EXAMPLES).unwrap().assistants.custom;
        assert_eq!(examples.len(), 2);
        for d in &examples {
            assert_eq!(d.validate(), Ok(()), "{}", d.id);
        }
        let mut s = Settings::default();
        s.assistants.custom = examples;
        s.assistants.custom[0].capabilities = vec!["effort".into(), "mcp".into()];
        s.assistants.agents = AssistantId::stored("mon-agent").unwrap();
        let (read, warnings) = parse_checked(&render(&s)).unwrap();
        assert_eq!(read, s);
        assert!(warnings.is_empty(), "{warnings:?}");
        // Déclaration invalide ou rôle sans assistant : signalés, rien n'est perdu.
        s.assistants.custom[0].stream = "xml".into();
        s.assistants.review = AssistantId::stored("absent").unwrap();
        let (read, warnings) = parse_checked(&render(&s)).unwrap();
        assert_eq!(read, s);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("n° 1 refusé : stream « xml »"), "{warnings:?}");
        assert!(warnings[1].contains("absent"), "{warnings:?}");
        // Identifiant intégré ou en double : signalé aussi.
        let mut s = Settings::default();
        s.assistants.custom = parse(CUSTOM_EXAMPLES).unwrap().assistants.custom;
        s.assistants.custom[0].id = "codex".into();
        s.assistants.custom.push(s.assistants.custom[1].clone());
        let (_, warnings) = parse_checked(&render(&s)).unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].contains("n° 1 refusé") && warnings[0].contains("réservé"),
            "{warnings:?}"
        );
        assert!(
            warnings[1].contains("n° 3 refusé") && warnings[1].contains("déjà déclaré"),
            "{warnings:?}"
        );
    }

    #[test]
    fn reads_existing_assistant_settings() {
        let s = parse(
            "[claude]\nbinary = \"/opt/claude\"\n[assistants]\nagents = \"codex\"\ncodex_model = \"gpt-6.1-sol\"\n\
             claude_ladder = [{ model = \"opus\", effort = \"high\", confirm = true }]\ncodex_ladder = []\n",
        )
        .unwrap();
        assert_eq!(s.claude.binary, "/opt/claude");
        assert_eq!(s.assistants.agents, AssistantId::CODEX);
        assert_eq!(s.assistants.codex_model, "gpt-6.1-sol");
        assert_eq!(s.assistants.claude_ladder, [rung("opus", "high", true)]);
        assert!(s.assistants.codex_ladder.is_empty() && s.assistants.custom.is_empty());
    }

    #[test]
    fn claude_launch_args() {
        let mut c = Claude::default();
        assert!(c.launch_args(false).unwrap().is_empty());
        assert_eq!(
            c.launch_args(true).unwrap(),
            [
                "--permission-mode",
                "bypassPermissions",
                "--allow-dangerously-skip-permissions"
            ]
        );
        c.args = vec![
            "--model sonnet".into(),
            r#"--append-system-prompt "Réponds en français""#.into(),
        ];
        assert_eq!(
            c.launch_args(false).unwrap(),
            ["--model", "sonnet", "--append-system-prompt", "Réponds en français"]
        );
        let s = Settings {
            claude: c.clone(),
            ..Default::default()
        };
        assert_eq!(parse(&render(&s)).unwrap(), s);
        c.args = vec!["--resume abc".into()];
        assert!(c.launch_args(false).is_err());
        c.args = vec!["--settings=x.json".into()];
        assert!(c.launch_args(false).is_err());
        c.args = vec![r#"--model "sonnet"#.into()];
        assert!(c.launch_args(false).is_err());
    }

    #[test]
    fn partial_file_uses_defaults() {
        let s = parse("[editor]\nfont_size = 16\n").unwrap();
        assert_eq!(s.editor.font_size, 16);
        assert_eq!(s.editor.line_height, Editor::default().line_height);
        assert_eq!(s.appearance, Appearance::default());
    }

    #[test]
    fn context_window_preference_reads_auto_200k_1m() {
        let (s, w) = parse_checked("[claude]\ncontext_window = \"1m\"\n").unwrap();
        assert_eq!((s.claude.context_window, w.is_empty()), (ContextWindow::M1, true));
        let (s, _) = parse_checked("[claude]\ncontext_window = \"200k\"\n").unwrap();
        assert_eq!(s.claude.context_window, ContextWindow::K200);
        let (s, _) = parse_checked("[claude]\n").unwrap();
        assert_eq!(s.claude.context_window, ContextWindow::Auto);
        assert_eq!(ContextWindow::M1.to_string(), "1m");
        assert!(parse_checked("[claude]\ncontext_window = \"2m\"\n").is_err());
    }

    #[test]
    fn handoff_timeout_is_bounded_and_reported() {
        let (s, w) = parse_checked("[claude]\nhandoff_timeout_min = 0\n").unwrap();
        assert_eq!(s.claude.handoff_timeout_min, HANDOFF_TIMEOUT_MIN);
        assert_eq!(w.len(), 1, "{w:?}");
        let (s, w) = parse_checked("[claude]\nhandoff_timeout_min = 500\n").unwrap();
        assert_eq!(s.claude.handoff_timeout_min, HANDOFF_TIMEOUT_MAX);
        assert_eq!(w.len(), 1, "{w:?}");
        let (s, w) = parse_checked("[claude]\nhandoff_timeout_min = 45\n").unwrap();
        assert_eq!((s.claude.handoff_timeout_min, w.is_empty()), (45, true));
        // À l'enregistrement, même règle que pour le chargement.
        let mut s = Settings::default();
        s.claude.handoff_timeout_min = 121;
        let (s, w) = checked(s);
        assert_eq!(s.claude.handoff_timeout_min, HANDOFF_TIMEOUT_MAX);
        assert_eq!(w.len(), 1);
        // Le gabarit par défaut est dans les bornes et ne produit aucun avertissement.
        let (s, w) = parse_checked(&render(&Settings::default())).unwrap();
        assert_eq!(
            (s.claude.handoff_timeout_min, w.is_empty()),
            (DEFAULT_HANDOFF_TIMEOUT_MIN, true)
        );
    }

    /// Enregistrement puis relecture à chaud par le cœur seul, sans interface Tauri.
    #[test]
    fn saves_and_reloads_without_tauri() {
        let _registry = crate::assistants::registry_lock();
        let base = std::env::temp_dir().join(format!("ideuh-settings-{}", uuid::Uuid::new_v4()));
        let (core, recorder) = crate::core::testing::core_in(&base);
        let path = base.join("config").join("settings.toml");

        let mut s = Settings::default();
        s.claude.handoff_timeout_min = 500;
        settings_save_to(&core, &path, s).unwrap();
        assert_eq!(core.settings.get().claude.handoff_timeout_min, HANDOFF_TIMEOUT_MAX);
        assert_eq!(
            parse(&std::fs::read_to_string(&path).unwrap()).unwrap(),
            core.settings.get()
        );
        let names: Vec<_> = recorder.take_events().iter().map(CoreEvent::name).collect();
        assert_eq!(names, ["settings:changed", "settings:error"]);

        // Fichier inchangé : rien à annoncer.
        reload(&core, &path);
        assert!(recorder.take_events().is_empty());
        std::fs::write(&path, "[editor]\nfont_size = 18\n").unwrap();
        reload(&core, &path);
        assert_eq!(settings_get(&core).unwrap().settings.editor.font_size, 18);
        let names: Vec<_> = recorder.take_events().iter().map(CoreEvent::name).collect();
        assert_eq!(names, ["settings:changed"]);
        // Fichier invalide : signalé, les réglages restent.
        std::fs::write(&path, "[editor\n").unwrap();
        reload(&core, &path);
        assert_eq!(core.settings.get().editor.font_size, 18);
        let names: Vec<_> = recorder.take_events().iter().map(CoreEvent::name).collect();
        assert_eq!(names, ["settings:error"]);
        crate::test_util::remove_dir(base);
    }

    /// Un fichier d'avant ces réglages garde ses valeurs ; les nouveaux prennent leur défaut.
    #[test]
    fn existing_task_settings_are_kept() {
        let s = parse("[tasks]\nshared_build_dir = true\nmemory_max = \"8G\"\n").unwrap();
        assert!(s.tasks.shared_build_dir);
        assert_eq!(s.tasks.memory_max, "8G");
        assert!(s.tasks.slim_rust_profile && s.tasks.rust_target_base && !s.tasks.memory_swap);
        assert_eq!((s.tasks.cargo_build_jobs, s.tasks.rust_builds), (0, 2));
        assert_eq!(parse(&render(&s)).unwrap(), s);
        // Dossier commun : jamais par défaut, et le fichier dit le risque.
        assert!(!parse("").unwrap().tasks.shared_build_dir);
        assert!(render(&s).contains("valider le code compilé par un autre worktree"));
    }

    #[test]
    fn unknown_settings_survive_a_save() {
        let _registry = crate::assistants::registry_lock();
        let base = std::env::temp_dir().join(format!("ideuh-settings-{}", uuid::Uuid::new_v4()));
        let (core, _recorder) = crate::core::testing::core_in(&base);
        let path = base.join("settings.toml");
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(
            &path,
            r#"futur = 1
[appearance]
theme = "light"
# gardé avec sa clé
densite = "compacte"
[lsp.zig]
use_system = true
[keys]
"file.save" = "Ctrl+S"
[assistants]
claude_ladder = [{ model = "opus", effort = "", confirm = false, budget = 3 }, { model = "haiku" }]
[[assistants.custom]]
id = "a"
binary = "a"
couleur = "bleu"
[nouvelle_section]
liste = [1, 2]
"#,
        )
        .unwrap();
        let mut s = load_from(&path);
        s.appearance.theme = Theme::Dark;
        s.keys.clear();
        s.assistants.claude_ladder.reverse();
        settings_save_to(&core, &path, s.clone()).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        // Une seconde écriture ne change plus rien.
        settings_save_to(&core, &path, s.clone()).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), written);
        assert_eq!(render(&parse(&written).unwrap()), render(&s), "{written}");
        assert!(written.contains("# gardé avec sa clé"), "{written}");
        let t: toml::Table = toml::from_str(&written).unwrap();
        assert_eq!(t["futur"].as_integer(), Some(1));
        assert_eq!(t["appearance"]["densite"].as_str(), Some("compacte"));
        assert_eq!(t["lsp"]["zig"]["use_system"].as_bool(), Some(true));
        assert_eq!(t["assistants"]["custom"][0]["couleur"].as_str(), Some("bleu"));
        assert_eq!(t["assistants"]["claude_ladder"][1]["budget"].as_integer(), Some(3));
        assert!(t["assistants"]["claude_ladder"][0].get("budget").is_none());
        assert_eq!(t["nouvelle_section"]["liste"].as_array().unwrap().len(), 2);
        // Ce que l'utilisateur retire ne revient pas.
        assert!(t["keys"].as_table().unwrap().is_empty(), "{written}");

        // Fichier illisible : remplacé, mais copié à côté.
        for broken in ["[editor\n", "[appearance]\ntheme = \"solarisé\"\n"] {
            std::fs::write(&path, broken).unwrap();
            settings_save_to(&core, &path, s.clone()).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(base.join("settings.toml.invalide")).unwrap(),
            "[editor\n"
        );
        assert!(base.join("settings.toml.invalide-2").exists());
        AssistantRegistry::shared().declare(&[]);
        crate::test_util::remove_dir(base);
    }

    fn load_from(path: &Path) -> Settings {
        parse(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn invalid_file_is_an_error() {
        assert!(parse("[editor\nfont_size = ").is_err());
        assert!(parse("[editor]\nfont_size = \"gros\"").is_err());
    }
}
