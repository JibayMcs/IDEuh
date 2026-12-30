//! Les réglages que montre la fenêtre des réglages : une ligne de [`FIELDS`] par réglage, avec ses
//! textes (ceux des préférences de la version Tauri) et comment le lire et l'écrire. La vue ne
//! connaît que les types de champ.

use ideuh_core::platform::memory_max_valid;
use ideuh_core::settings::Settings;

use crate::ui::icons::IconName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    General,
    Appearance,
    Editor,
    Terminal,
    Assistants,
    Claude,
    ClaudePlugin,
    Git,
    Tasks,
    Files,
    Keys,
    Languages,
}

impl Section {
    pub const ALL: [Section; 12] = [
        Section::General,
        Section::Appearance,
        Section::Editor,
        Section::Terminal,
        Section::Assistants,
        Section::Claude,
        Section::ClaudePlugin,
        Section::Git,
        Section::Tasks,
        Section::Files,
        Section::Keys,
        Section::Languages,
    ];

    /// Icône de la section dans la navigation.
    pub fn icon(self) -> IconName {
        match self {
            Section::General => IconName::Settings,
            Section::Appearance => IconName::Palette,
            Section::Editor => IconName::CodeXml,
            Section::Terminal => IconName::SquareTerminal,
            Section::Assistants => IconName::Bot,
            Section::Claude => IconName::Sparkles,
            Section::ClaudePlugin => IconName::Puzzle,
            Section::Git => IconName::GitBranch,
            Section::Tasks => IconName::ListChecks,
            Section::Files => IconName::Files,
            Section::Keys => IconName::Keyboard,
            Section::Languages => IconName::Braces,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "prefs.sections.general",
            Section::Appearance => "prefs.sections.appearance",
            Section::Editor => "prefs.sections.editor",
            Section::Terminal => "prefs.sections.terminal",
            Section::Assistants => "prefs.sections.assistants",
            Section::Claude => "prefs.sections.claude",
            Section::ClaudePlugin => "native.settings.claudePlugin",
            Section::Git => "prefs.sections.git",
            Section::Tasks => "prefs.sections.tasks",
            Section::Files => "prefs.sections.files",
            Section::Keys => "prefs.sections.keys",
            Section::Languages => "prefs.sections.languages",
        }
    }
}

/// Sous-titres d'une section : (réglage qui ouvre le groupe, clé du sous-titre).
pub const GROUPS: [(&str, &str); 4] = [
    (
        "security.bypass_permissions",
        "native.settings.group.permissions",
    ),
    (
        "notifications.desktop",
        "native.settings.group.notifications",
    ),
    ("appearance.theme", "native.settings.group.interface"),
    ("appearance.show_costs", "native.settings.group.statusBar"),
];

/// Sous-titre à montrer au-dessus de ce réglage.
pub fn group(id: &str) -> Option<&'static str> {
    GROUPS.iter().find(|(first, _)| *first == id).map(|g| g.1)
}

pub enum Kind {
    Toggle(fn(&Settings) -> bool, fn(&mut Settings, bool)),
    /// Une valeur parmi quelques-unes, chacune (valeur enregistrée, clé de son texte).
    Choice {
        options: &'static [(&'static str, &'static str)],
        get: fn(&Settings) -> String,
        set: fn(&mut Settings, &str),
    },
    /// Un assistant du registre ; `interactive` : qui ouvre des sessions dans un terminal.
    Assistant {
        interactive: bool,
        get: fn(&Settings) -> String,
        set: fn(&mut Settings, &str),
    },
    Number {
        min: u32,
        max: u32,
        get: fn(&Settings) -> u32,
        set: fn(&mut Settings, u32),
    },
    Text {
        get: fn(&Settings) -> String,
        set: fn(&mut Settings, String),
        /// Clé du message si la valeur est refusée.
        check: fn(&str) -> Option<&'static str>,
    },
    /// Texte sur plusieurs lignes.
    Area {
        rows: u16,
        placeholder: &'static str,
        get: fn(&Settings) -> String,
        set: fn(&mut Settings, String),
        /// Clé du bouton qui remet la valeur par défaut, s'il y en a un.
        reset: Option<&'static str>,
    },
}

/// Une valeur par ligne, lignes vides ignorées.
fn lines(text: &str) -> Vec<String> {
    let lines = text.lines().map(str::trim);
    lines.filter(|l| !l.is_empty()).map(String::from).collect()
}

pub struct Field {
    /// Chemin du réglage, unique.
    pub id: &'static str,
    pub section: Section,
    pub label: &'static str,
    pub hint: Option<&'static str>,
    pub kind: Kind,
}

macro_rules! field {
    ($section:ident, $label:literal, $hint:expr, $id:expr, $kind:expr) => {
        Field {
            id: $id,
            section: Section::$section,
            label: $label,
            hint: $hint,
            kind: $kind,
        }
    };
}

macro_rules! toggle {
    ($section:ident, $($f:ident).+, $label:literal, $hint:expr) => {
        field!($section, $label, $hint, stringify!($($f).+),
            Kind::Toggle(|s| s$(.$f)+, |s, v| s$(.$f)+ = v))
    };
}

macro_rules! number {
    ($section:ident, $($f:ident).+, $min:literal..=$max:literal, $label:literal, $hint:expr) => {
        field!($section, $label, $hint, stringify!($($f).+), Kind::Number {
            min: $min,
            max: $max,
            get: |s| s$(.$f)+,
            set: |s, v| s$(.$f)+ = v,
        })
    };
}

macro_rules! text {
    ($section:ident, $($f:ident).+, $label:literal, $hint:expr) => {
        text!($section, $($f).+, $label, $hint, |_| None)
    };
    ($section:ident, $($f:ident).+, $label:literal, $hint:expr, $check:expr) => {
        field!($section, $label, $hint, stringify!($($f).+), Kind::Text {
            get: |s| s$(.$f)+.clone(),
            set: |s, v| s$(.$f)+ = v,
            check: $check,
        })
    };
}

/// Liste éditée une entrée par ligne.
macro_rules! lines {
    ($section:ident, $($f:ident).+, $rows:literal, $placeholder:literal, $label:literal, $hint:expr, $reset:expr) => {
        field!($section, $label, $hint, stringify!($($f).+), Kind::Area {
            rows: $rows,
            placeholder: $placeholder,
            get: |s| s$(.$f)+.join("\n"),
            set: |s, v| s$(.$f)+ = lines(&v),
            reset: $reset,
        })
    };
}

/// Énumération des réglages, écrite et relue par serde comme dans le fichier.
macro_rules! choice {
    ($section:ident, $($f:ident).+, $label:literal, $hint:expr, $options:expr) => {
        field!($section, $label, $hint, stringify!($($f).+), Kind::Choice {
            options: $options,
            get: |s| serde_json::to_value(s$(.$f)+)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default(),
            set: |s, v| {
                if let Ok(v) = serde_json::from_value(v.into()) {
                    s$(.$f)+ = v;
                }
            },
        })
    };
}

macro_rules! assistant {
    ($($f:ident).+, $interactive:literal, $label:literal, $hint:expr) => {
        field!(Assistants, $label, $hint, stringify!($($f).+), Kind::Assistant {
            interactive: $interactive,
            get: |s| s$(.$f)+.to_string(),
            set: |s, v| {
                if let Some(id) = ideuh_core::assistants::AssistantId::stored(v) {
                    s$(.$f)+ = id;
                }
            },
        })
    };
}

/// Comme `validMemoryMax` de la version web : vide (automatique), « none » ou « 0 » (aucune), ou
/// une limite au format de systemd.
fn check_memory_max(value: &str) -> Option<&'static str> {
    let valid = matches!(value, "" | "none" | "0") || memory_max_valid(value);
    (!valid).then_some("prefs.tasks.memoryMaxInvalid")
}

pub static FIELDS: &[Field] = &[
    // Général
    choice!(
        General,
        appearance.language,
        "prefs.appearance.language",
        Some("prefs.appearance.languageHint"),
        &[
            ("auto", "common.languages.auto"),
            ("fr", "common.languages.fr"),
            ("en", "common.languages.en"),
        ]
    ),
    toggle!(
        General,
        security.bypass_permissions,
        "prefs.security.bypass",
        Some("prefs.security.bypassHint")
    ),
    toggle!(
        General,
        notifications.desktop,
        "prefs.notifications.desktop",
        Some("prefs.notifications.desktopHint")
    ),
    toggle!(
        General,
        notifications.on_done,
        "prefs.notifications.onDone",
        Some("prefs.notifications.onDoneHint")
    ),
    toggle!(
        General,
        notifications.on_error,
        "prefs.notifications.onError",
        Some("prefs.notifications.onErrorHint")
    ),
    toggle!(
        General,
        notifications.on_action,
        "prefs.notifications.onAction",
        Some("prefs.notifications.onActionHint")
    ),
    toggle!(
        General,
        notifications.only_unfocused,
        "prefs.notifications.onlyUnfocused",
        Some("prefs.notifications.onlyUnfocusedHint")
    ),
    toggle!(
        General,
        notifications.sound,
        "native.notifications.sound",
        Some("native.notifications.sound_hint")
    ),
    // Apparence
    choice!(
        Appearance,
        appearance.theme,
        "prefs.appearance.theme",
        None,
        &[
            ("dark", "prefs.appearance.themeDark"),
            ("light", "prefs.appearance.themeLight"),
            ("system", "prefs.appearance.themeSystem"),
        ]
    ),
    number!(
        Appearance,
        appearance.ui_font_size,
        10..=20,
        "prefs.appearance.uiFontSize",
        None
    ),
    toggle!(
        Appearance,
        appearance.show_costs,
        "prefs.appearance.showCosts",
        Some("prefs.appearance.showCostsHint")
    ),
    toggle!(
        Appearance,
        appearance.show_system,
        "prefs.appearance.showSystem",
        Some("prefs.appearance.showSystemHint")
    ),
    // Éditeur
    text!(Editor, editor.font_family, "prefs.editor.fontFamily", None),
    number!(
        Editor,
        editor.font_size,
        8..=32,
        "prefs.editor.fontSize",
        None
    ),
    number!(
        Editor,
        editor.line_height,
        10..=48,
        "prefs.editor.lineHeight",
        Some("prefs.editor.lineHeightHint")
    ),
    number!(
        Editor,
        editor.tab_size,
        1..=8,
        "prefs.editor.tabSize",
        Some("prefs.editor.tabSizeHint")
    ),
    toggle!(Editor, editor.word_wrap, "prefs.editor.wordWrap", None),
    // Terminal
    number!(
        Terminal,
        terminal.font_size,
        8..=32,
        "prefs.terminal.fontSize",
        None
    ),
    text!(
        Terminal,
        terminal.shell,
        "prefs.terminal.shell",
        Some("prefs.terminal.shellHint")
    ),
    number!(
        Terminal,
        terminal.scrollback,
        1000..=1000000,
        "prefs.terminal.scrollback",
        Some("prefs.terminal.scrollbackHint")
    ),
    // Assistants
    assistant!(
        assistants.conversations,
        true,
        "prefs.assistants.conversations",
        Some("prefs.assistants.conversationsHint")
    ),
    assistant!(
        assistants.tasks,
        true,
        "prefs.assistants.tasks",
        Some("prefs.assistants.tasksHint")
    ),
    assistant!(
        assistants.planner,
        false,
        "prefs.assistants.planner",
        Some("prefs.assistants.plannerHint")
    ),
    assistant!(
        assistants.agents,
        false,
        "prefs.assistants.agents",
        Some("prefs.assistants.agentsHint")
    ),
    assistant!(
        assistants.review,
        false,
        "prefs.assistants.review",
        Some("prefs.assistants.reviewHint")
    ),
    assistant!(
        assistants.commit,
        false,
        "prefs.assistants.commit",
        Some("prefs.assistants.commitHint")
    ),
    toggle!(
        Assistants,
        assistants.escalation,
        "prefs.assistants.escalation",
        Some("prefs.assistants.escalationHint")
    ),
    number!(
        Assistants,
        assistants.repairs_per_rung,
        0..=5,
        "prefs.assistants.repairsPerRung",
        Some("prefs.assistants.repairsPerRungHint")
    ),
    text!(
        Assistants,
        assistants.codex_model,
        "prefs.assistants.codexModel",
        Some("prefs.assistants.codexModelHint")
    ),
    text!(
        Assistants,
        tasks.codex_binary,
        "prefs.tasks.codexBinary",
        Some("prefs.tasks.codexBinaryHint")
    ),
    // Claude
    toggle!(
        Claude,
        claude.trust_projects,
        "prefs.claude.trustProjects",
        Some("prefs.claude.trustProjectsHint")
    ),
    text!(
        Claude,
        claude.binary,
        "prefs.claude.binary",
        Some("prefs.claude.binaryHint")
    ),
    lines!(
        Claude,
        claude.args,
        4,
        "--model sonnet\n--effort high",
        "prefs.claude.args",
        Some("prefs.claude.argsHint"),
        None
    ),
    lines!(
        Claude,
        claude.bypass_args,
        3,
        "",
        "prefs.claude.bypassArgs",
        Some("prefs.claude.bypassArgsHint"),
        Some("prefs.claude.resetBypass")
    ),
    choice!(
        Claude,
        claude.context_window,
        "prefs.claude.contextWindow",
        Some("prefs.claude.contextWindowHint"),
        &[
            ("auto", "prefs.claude.contextWindowAuto"),
            ("200k", "native.settings.context200k"),
            ("1m", "native.settings.context1m"),
        ]
    ),
    number!(
        Claude,
        claude.handoff_timeout_min,
        1..=120,
        "prefs.claude.handoffTimeout",
        Some("prefs.claude.handoffTimeoutHint")
    ),
    // Extension Claude d'IDEuh ; ses commandes et ses documents sont dans `claude_plugin.rs`
    toggle!(
        ClaudePlugin,
        plugins.claude_enabled,
        "native.settings.claudePluginEnabled",
        Some("plugins.claude.newSessions")
    ),
    // Git
    number!(
        Git,
        git.auto_fetch_minutes,
        0..=1440,
        "prefs.git.autoFetch",
        Some("prefs.git.autoFetchHint")
    ),
    text!(
        Git,
        git.commit_model,
        "prefs.git.commitModel",
        Some("prefs.git.commitModelHint")
    ),
    field!(
        Git,
        "prefs.git.prompt",
        Some("prefs.git.promptHint"),
        "git.commit_prompt",
        Kind::Area {
            rows: 10,
            placeholder: "",
            get: |s| s.git.commit_prompt.clone(),
            set: |s, v| s.git.commit_prompt = v,
            reset: Some("prefs.git.resetPrompt"),
        }
    ),
    // Fichiers
    lines!(
        Files,
        files.watch_exclude,
        8,
        "",
        "prefs.files.watchExclude",
        Some("prefs.files.watchExcludeHint"),
        None
    ),
    // Langages ; la liste des serveurs est dans `languages.rs`
    choice!(
        Languages,
        analysis.mode,
        "prefs.languages.analysis",
        Some("prefs.languages.analysisHint"),
        &[
            ("on-demand", "prefs.languages.modeOnDemand"),
            ("auto", "prefs.languages.modeAuto"),
            ("off", "prefs.languages.modeOff"),
        ]
    ),
    number!(
        Languages,
        analysis.idle_stop_minutes,
        0..=1440,
        "prefs.languages.idleStop",
        Some("prefs.languages.idleStopHint")
    ),
    toggle!(
        Languages,
        analysis.index,
        "prefs.languages.index",
        Some("prefs.languages.indexHint")
    ),
    number!(
        Languages,
        analysis.index_max_files,
        100..=10000000,
        "prefs.languages.indexMax",
        Some("prefs.languages.indexMaxHint")
    ),
    // Tâches
    toggle!(
        Tasks,
        tasks.auto_verify,
        "prefs.tasks.autoVerify",
        Some("prefs.tasks.autoVerifyHint")
    ),
    toggle!(
        Tasks,
        tasks.auto_repair,
        "prefs.tasks.autoRepair",
        Some("prefs.tasks.autoRepairHint")
    ),
    number!(
        Tasks,
        tasks.max_attempts,
        1..=10,
        "prefs.tasks.maxAttempts",
        Some("prefs.tasks.maxAttemptsHint")
    ),
    toggle!(
        Tasks,
        tasks.serial_tests,
        "prefs.tasks.serialTests",
        Some("prefs.tasks.serialTestsHint")
    ),
    number!(
        Tasks,
        tasks.parallel_gates,
        1..=8,
        "prefs.tasks.parallelGates",
        Some("prefs.tasks.parallelGatesHint")
    ),
    toggle!(
        Tasks,
        tasks.allow_mcp,
        "prefs.tasks.allowMcp",
        Some("prefs.tasks.allowMcpHint")
    ),
    choice!(
        Tasks,
        tasks.review,
        "prefs.tasks.review",
        Some("prefs.tasks.reviewHint"),
        &[
            ("off", "prefs.tasks.reviewModes.off"),
            ("manual", "prefs.tasks.reviewModes.manual"),
            ("advisory", "prefs.tasks.reviewModes.advisory"),
            ("blocking", "prefs.tasks.reviewModes.blocking"),
        ]
    ),
    text!(
        Tasks,
        tasks.review_model,
        "prefs.tasks.reviewModel",
        Some("prefs.tasks.reviewModelHint")
    ),
    text!(
        Tasks,
        tasks.agent_model,
        "prefs.tasks.agentModel",
        Some("prefs.tasks.agentModelHint")
    ),
    text!(
        Tasks,
        tasks.planner_model,
        "prefs.tasks.plannerModel",
        Some("prefs.tasks.plannerModelHint")
    ),
    choice!(
        Tasks,
        tasks.autonomy,
        "prefs.tasks.autonomy",
        Some("prefs.tasks.autonomyHint"),
        &[
            ("auto", "tasks.autonomy.auto"),
            ("edits", "tasks.autonomy.edits"),
            ("bypass", "tasks.autonomy.bypass"),
        ]
    ),
    toggle!(
        Tasks,
        tasks.shared_build_dir,
        "prefs.tasks.sharedBuildDir",
        Some("prefs.tasks.sharedBuildDirHint")
    ),
    number!(
        Tasks,
        tasks.build_dir_max_gb,
        0..=500,
        "prefs.tasks.buildDirMaxGb",
        Some("prefs.tasks.buildDirMaxGbHint")
    ),
    toggle!(
        Tasks,
        tasks.slim_rust_profile,
        "prefs.tasks.slimRustProfile",
        Some("prefs.tasks.slimRustProfileHint")
    ),
    number!(
        Tasks,
        tasks.cargo_build_jobs,
        0..=256,
        "prefs.tasks.cargoBuildJobs",
        Some("prefs.tasks.cargoBuildJobsHint")
    ),
    number!(
        Tasks,
        tasks.rust_builds,
        0..=64,
        "prefs.tasks.rustBuilds",
        Some("prefs.tasks.rustBuildsHint")
    ),
    number!(
        Tasks,
        tasks.loop_threshold,
        0..=20,
        "prefs.tasks.loopThreshold",
        Some("prefs.tasks.loopThresholdHint")
    ),
    text!(
        Tasks,
        tasks.memory_max,
        "prefs.tasks.memoryMax",
        Some("prefs.tasks.memoryMaxHint"),
        check_memory_max
    ),
    toggle!(
        Tasks,
        tasks.memory_swap,
        "prefs.tasks.memorySwap",
        Some("prefs.tasks.memorySwapHint")
    ),
];

pub fn field(id: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|f| f.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ideuh_core::i18n::{Lang, catalog};
    use ideuh_core::settings::render;
    use std::collections::BTreeSet;

    #[test]
    fn every_text_exists_in_both_languages() {
        let keys = FIELDS.iter().flat_map(|f| {
            let options = match f.kind {
                Kind::Choice { options, .. } => options,
                _ => &[],
            };
            let labels = options.iter().map(|(_, label)| *label);
            let reset = match f.kind {
                Kind::Area { reset, .. } => reset,
                _ => None,
            };
            let texts = [Some(f.label), f.hint, reset];
            texts.into_iter().flatten().chain(labels)
        });
        for key in keys.chain(Section::ALL.map(Section::title)) {
            for lang in [Lang::Fr, Lang::En] {
                assert!(catalog().has(lang, key), "{key} ({lang:?})");
            }
        }
    }

    #[test]
    fn groups_open_on_a_field_and_have_a_title() {
        for (id, title) in GROUPS {
            assert!(field(id).is_some(), "{id}");
            for lang in [Lang::Fr, Lang::En] {
                assert!(catalog().has(lang, title), "{title} ({lang:?})");
            }
        }
    }

    #[test]
    fn lists_ignore_blank_lines() {
        let args = field("claude.args").unwrap();
        let Kind::Area { set, .. } = args.kind else {
            panic!("claude.args sur plusieurs lignes");
        };
        let mut s = Settings::default();
        set(&mut s, "--model sonnet\n\n  --effort high \n".into());
        assert_eq!(s.claude.args, ["--model sonnet", "--effort high"]);
        set(&mut s, " \n".into());
        assert!(s.claude.args.is_empty());
    }

    #[test]
    fn every_field_reads_back_what_it_writes() {
        let ids: BTreeSet<_> = FIELDS.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), FIELDS.len(), "champ en double");
        for f in FIELDS {
            let mut s = Settings::default();
            let before = render(&s);
            match f.kind {
                Kind::Toggle(get, set) => {
                    let value = !get(&s);
                    set(&mut s, value);
                    assert_eq!(get(&s), value, "{}", f.id);
                }
                Kind::Choice { options, get, set } => {
                    for (value, _) in options {
                        set(&mut s, value);
                        assert_eq!(get(&s), *value, "{}", f.id);
                    }
                    set(&mut s, options[1].0);
                }
                Kind::Assistant { get, set, .. } => {
                    set(&mut s, "codex");
                    assert_eq!(get(&s), "codex", "{}", f.id);
                }
                Kind::Number { min, max, get, set } => {
                    let default = get(&s);
                    assert!(
                        (min..=max).contains(&default),
                        "{} : {default} hors bornes",
                        f.id
                    );
                    let value = if default == max { min } else { max };
                    set(&mut s, value);
                    assert_eq!(get(&s), value, "{}", f.id);
                }
                Kind::Text { get, set, check } => {
                    assert_eq!(check(&get(&s)), None, "{}", f.id);
                    set(&mut s, "8G".into());
                    assert_eq!(get(&s), "8G", "{}", f.id);
                }
                Kind::Area { get, set, .. } => {
                    set(&mut s, "--un\n--deux 2".into());
                    assert_eq!(get(&s), "--un\n--deux 2", "{}", f.id);
                }
            }
            // Chaque champ a sa ligne dans le fichier : sinon il serait perdu au redémarrage.
            assert_ne!(render(&s), before, "{}", f.id);
        }
    }
}
