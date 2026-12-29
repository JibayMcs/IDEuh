//! Édition des configurations enregistrées (`.ideuh/run.toml`), comme `RunConfigsDialog` de
//! `RunToolbar.tsx` : ajouter, modifier, supprimer, copier un programme détecté. Rien n'est écrit
//! avant « Enregistrer ».

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    App, AppContext, Context, Entity, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_component::menu::{DropdownMenu, PopupMenuItem};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, Disableable, Sizable, WindowExt, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::run::{RunConfig, run_configs_save};

use super::DebugView;
use crate::ui::graph::flatten;
use crate::ui::i18n::{t, t_with};
use crate::ui::icons::IconName;

/// Une configuration en cours d'édition. Les variables restent en texte jusqu'à
/// l'enregistrement : une ligne à moitié tapée ne disparaît pas.
#[derive(Debug, Clone, Default, PartialEq)]
struct Draft {
    id: String,
    name: String,
    command: String,
    cwd: String,
    env: String,
}

impl From<&RunConfig> for Draft {
    fn from(config: &RunConfig) -> Self {
        let env = config.env.iter();
        let env: Vec<String> = env
            .map(|(k, v)| format!("{k}={}", escape_value(v)))
            .collect();
        Self {
            id: config.id.clone(),
            name: config.name.clone(),
            command: config.command.clone(),
            cwd: config.cwd.clone(),
            env: env.join("\n"),
        }
    }
}

/// Texte d'un champ d'une ligne, rendu dans l'éditeur : `stored` s'il n'a pas été modifié (même
/// affichage), sinon ce qui a été tapé, désaffiché. Un champ non modifié n'est jamais réécrit.
fn shown_value(stored: &str, shown: &str) -> String {
    if escape_value(stored) == shown {
        stored.to_string()
    } else {
        unescape_value(shown)
    }
}

/// Valeur telle que l'éditeur la montre, sur une ligne : `$'…'` avec `\n`, `\r` et `\\` si elle en
/// tient plusieurs (ou ressemble déjà à cette forme), sinon telle quelle.
fn escape_value(value: &str) -> String {
    if !value.contains(['\n', '\r']) && quoted(value).is_none() {
        return value.to_string();
    }
    let escaped = value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("$'{escaped}'")
}

/// Contenu d'une valeur écrite `$'…'`.
fn quoted(value: &str) -> Option<&str> {
    value.strip_prefix("$'")?.strip_suffix('\'')
}

/// L'inverse de [`escape_value`] ; une barre oblique suivie d'autre chose reste telle quelle.
fn unescape_value(value: &str) -> String {
    let Some(inner) = quoted(value) else {
        return value.to_string();
    };
    let mut chars = inner.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        let escaped = match (c, chars.peek()) {
            ('\\', Some('n')) => '\n',
            ('\\', Some('r')) => '\r',
            ('\\', Some('\\')) => '\\',
            _ => {
                out.push(c);
                continue;
            }
        };
        chars.next();
        out.push(escaped);
    }
    out
}

/// Variables « NOM=valeur », une par ligne ; la ligne fautive en erreur.
fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    lines
        .map(|line| match line.trim_start().split_once('=') {
            Some((name, value)) if !name.trim().is_empty() => {
                Ok((name.trim().to_string(), unescape_value(value)))
            }
            _ => Err(line.trim().to_string()),
        })
        .collect()
}

/// Ce qui sera écrit, ou pourquoi ce n'est pas possible et à quelle configuration.
fn configs(drafts: &[Draft]) -> Result<Vec<RunConfig>, (usize, SharedString)> {
    let config = |(index, draft): (usize, &Draft)| {
        let name = draft.name.trim();
        let shown = match name {
            "" => t("run.newName"),
            name => name.to_string().into(),
        };
        if name.is_empty() || draft.command.trim().is_empty() {
            return Err((index, t_with("run.incomplete", &[("name", &shown)])));
        }
        let env = parse_env(&draft.env).map_err(|line| {
            let values = [("name", shown.as_ref()), ("line", &line)];
            (index, t_with("run.badEnv", &values))
        })?;
        Ok(RunConfig {
            id: draft.id.clone(),
            name: name.to_string(),
            command: draft.command.trim().to_string(),
            cwd: draft.cwd.trim().to_string(),
            env,
            kind: "saved".into(),
        })
    };
    drafts.iter().enumerate().map(config).collect()
}

/// Identifiant d'une nouvelle configuration, comme la version Tauri (`saved-<millisecondes>`),
/// différent de ceux de la liste.
fn new_id(drafts: &[Draft]) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut stamp = now.map_or(0, |since| since.as_millis());
    loop {
        let id = format!("saved-{stamp}");
        if !drafts.iter().any(|draft| draft.id == id) {
            return id;
        }
        stamp += 1;
    }
}

pub(super) struct RunEditor {
    core: Core,
    root: String,
    debug: WeakEntity<DebugView>,
    drafts: Vec<Draft>,
    /// Celle que le formulaire montre.
    current: usize,
    pub(super) detected: Vec<RunConfig>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    cwd: Entity<InputState>,
    pub(super) env: Entity<TextareaState>,
    pub(super) error: Option<SharedString>,
    saving: bool,
}

/// Ouvre la boîte sur les configurations `saved` ; `detected` peuvent y être copiées.
pub(super) fn open(
    core: Core,
    root: String,
    saved: Vec<RunConfig>,
    detected: Vec<RunConfig>,
    window: &mut Window,
    cx: &mut Context<DebugView>,
) -> Option<Entity<RunEditor>> {
    // Déjà ouverte, ou une autre question attend.
    if window.has_active_dialog(cx) {
        return None;
    }
    let debug = cx.weak_entity();
    let editor = cx.new(|cx| RunEditor::new(core, root, debug, &saved, detected, window, cx));
    let opened = editor.clone();
    let width = (window.viewport_size().width * 0.8).min(px(760.));
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(t("run.dialogTitle"))
            .w(width)
            // Un clic à côté, ou Entrée, ne doit pas perdre la saisie.
            .overlay_closable(false)
            .on_ok(|_, _, _| false)
            .child(editor.clone())
    });
    Some(opened)
}

impl RunEditor {
    fn new(
        core: Core,
        root: String,
        debug: WeakEntity<DebugView>,
        saved: &[RunConfig],
        detected: Vec<RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |placeholder: SharedString, window: &mut Window, cx: &mut Context<Self>| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            cx.subscribe(&input, |this: &mut Self, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.edited(cx);
                }
            })
            .detach();
            input
        };
        let name = field(t("run.newName"), window, cx);
        let command = field("npm run dev -- --port 4000".into(), window, cx);
        let cwd = field(t("run.fields.cwdPlaceholder"), window, cx);
        let env = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(5)
                .placeholder("RUST_LOG=debug")
        });
        cx.subscribe(&env, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.edited(cx);
            }
        })
        .detach();
        let mut this = Self {
            core,
            root,
            debug,
            drafts: saved.iter().map(Draft::from).collect(),
            current: 0,
            detected,
            name,
            command,
            cwd,
            env,
            error: None,
            saving: false,
        };
        this.fill(window, cx);
        this
    }

    /// Met dans le formulaire la configuration choisie.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.drafts.get(self.current).cloned().unwrap_or_default();
        // Champs d'une ligne : un retour à la ligne y est montré échappé, comme une variable.
        let fields = [
            (&self.name, escape_value(&draft.name)),
            (&self.command, escape_value(&draft.command)),
            (&self.cwd, escape_value(&draft.cwd)),
        ];
        for (input, value) in fields {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.env
            .update(cx, |input, cx| input.set_value(draft.env, window, cx));
        cx.notify();
    }

    /// Reporte le formulaire dans la configuration choisie.
    fn edited(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.drafts.get_mut(self.current) else {
            return;
        };
        draft.name = shown_value(&draft.name, &self.name.read(cx).value());
        draft.command = shown_value(&draft.command, &self.command.read(cx).value());
        draft.cwd = shown_value(&draft.cwd, &self.cwd.read(cx).value());
        draft.env = self.env.read(cx).value().to_string();
        self.error = None;
        cx.notify();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edited(cx);
        self.current = index;
        self.fill(window, cx);
    }

    /// Ajoute une configuration vide, ou la copie d'un programme détecté.
    pub(super) fn add(
        &mut self,
        from: Option<&RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edited(cx);
        let mut draft = from.map(Draft::from).unwrap_or_default();
        draft.id = new_id(&self.drafts);
        if draft.name.is_empty() {
            draft.name = t("run.newName").to_string();
        }
        self.drafts.push(draft);
        self.current = self.drafts.len() - 1;
        self.error = None;
        self.fill(window, cx);
        self.name.update(cx, |input, cx| input.focus(window, cx));
    }

    pub(super) fn remove(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.drafts.len() {
            return;
        }
        self.edited(cx);
        self.drafts.remove(index);
        // La même reste choisie ; supprimée, sa voisine du dessus.
        if self.current >= index {
            self.current = self.current.saturating_sub(1);
        }
        self.error = None;
        self.fill(window, cx);
    }

    pub(super) fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.edited(cx);
        let list = match configs(&self.drafts) {
            Ok(list) => list,
            Err((index, error)) => {
                self.select(index, window, cx);
                self.error = Some(error);
                return;
            }
        };
        self.saving = true;
        let (core, root) = (self.core.clone(), self.root.clone());
        let writing = executor::spawn(async move { run_configs_save(&core, &root, list).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = flatten(writing.await);
            let _ = this.update_in(cx, |this, window, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        window.close_dialog(cx);
                        let _ = this.debug.update(cx, |debug, cx| {
                            debug.reload_configs(window, cx);
                        });
                    }
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn list(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (hover, chosen) = (theme.list_hover, theme.list_active);
        let rows: Vec<_> = self
            .drafts
            .iter()
            .enumerate()
            .map(|(index, draft)| {
                let name = match draft.name.trim() {
                    "" => t("run.newName"),
                    name => name.to_string().into(),
                };
                let row = h_flex()
                    .id(("configuration-enregistree", index))
                    .px_2()
                    .gap_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |row| row.bg(hover))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(
                        Button::new(("supprimer-configuration", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Trash)
                            .tooltip(t("common.actions.delete"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // Sans cela, le clic choisirait aussi la ligne.
                                cx.stop_propagation();
                                this.remove(index, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select(index, window, cx);
                    }));
                match index == self.current {
                    true => row.bg(chosen),
                    false => row,
                }
            })
            .collect();
        let view = cx.weak_entity();
        let detected = self.detected.clone();
        let copy = Button::new("copier-detectee")
            .small()
            .outline()
            .icon(IconName::Copy)
            .label(t("run.copyDetected"))
            .disabled(detected.is_empty())
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.scrollable(true);
                for config in &detected {
                    let (view, config) = (view.clone(), config.clone());
                    let item = PopupMenuItem::new(config.name.clone());
                    menu = menu.item(item.on_click(move |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.add(Some(&config), window, cx));
                    }));
                }
                menu
            });
        v_flex()
            .flex_none()
            .w(px(240.))
            .gap_2()
            .child(
                v_flex()
                    .id("configurations-enregistrees")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .child(
                Button::new("ajouter-configuration")
                    .small()
                    .outline()
                    .icon(IconName::Plus)
                    .label(t("run.add"))
                    .on_click(cx.listener(|this, _, window, cx| this.add(None, window, cx))),
            )
            .child(copy)
    }

    fn form(&self, cx: &App) -> gpui::Div {
        let muted = cx.theme().muted_foreground;
        let column = v_flex().flex_1().min_w_0().gap_2();
        if self.drafts.is_empty() {
            return column.child(div().text_color(muted).child(t("run.emptyHint")));
        }
        let field = |label: &str| {
            v_flex()
                .gap_1()
                .child(div().text_xs().text_color(muted).child(t(label)))
        };
        let mono = cx.theme().mono_font_family.clone();
        let code = || div().font_family(mono.clone());
        column
            .child(field("run.fields.name").child(Input::new(&self.name).small()))
            .child(
                field("run.fields.command").child(code().child(Input::new(&self.command).small())),
            )
            .child(field("run.fields.cwd").child(code().child(Input::new(&self.cwd).small())))
            .child(
                field("run.fields.env")
                    .child(code().child(Textarea::new(&self.env)))
                    .child(div().text_xs().text_color(muted).child(t("run.envHint"))),
            )
    }
}

impl Render for RunEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let error = self.error.clone();
        v_flex()
            .gap_3()
            .text_sm()
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(self.list(cx))
                    .child(self.form(cx)),
            )
            .children(error.map(|error| div().text_color(danger).child(error)))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(muted)
                            .child(t("run.fileHint")),
                    )
                    .child(
                        Button::new("annuler-configurations")
                            .label(t("common.actions.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("enregistrer-configurations")
                            .primary()
                            .label(t("common.actions.save"))
                            .loading(self.saving)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(name: &str, command: &str, env: &str) -> Draft {
        Draft {
            id: name.into(),
            name: name.into(),
            command: command.into(),
            cwd: " web ".into(),
            env: env.into(),
        }
    }

    #[test]
    fn drafts_become_configurations() {
        let written = configs(&[draft(" Serveur ", "npm run dev", "A=1\n\n B = x=y ")]).unwrap();
        assert_eq!(written[0].name, "Serveur");
        assert_eq!(written[0].cwd, "web");
        // Le nom est taillé, la valeur gardée telle quelle.
        let env: Vec<_> = written[0].env.iter().collect();
        assert_eq!(
            env,
            [(&"A".into(), &"1".into()), (&"B".into(), &" x=y ".into())]
        );
        // Et l'aller-retour ne change rien.
        assert_eq!(
            parse_env(&Draft::from(&written[0]).env),
            Ok(written[0].env.clone())
        );
    }

    #[test]
    fn multiline_values_survive_the_editor() {
        let values = [
            "-----BEGIN-----\nabc\n-----END-----\n",
            "a\r\nb",
            "C:\\new\\n\nfin",
            "$'littéral\\n'",
            "C:\\new\\repo",
            "\"entre guillemets\"",
            "",
        ];
        let env = values.iter().enumerate();
        let config = RunConfig {
            id: "a".into(),
            name: "a".into(),
            command: "true".into(),
            cwd: String::new(),
            env: env.map(|(i, v)| (format!("V{i}"), v.to_string())).collect(),
            kind: "saved".into(),
        };
        let draft = Draft::from(&config);
        assert_eq!(draft.env.lines().count(), values.len());
        assert_eq!(configs(&[draft]).unwrap(), [config]);
        // Sans retour à la ligne, rien n'est transformé.
        assert_eq!(escape_value("C:\\new"), "C:\\new");
    }

    #[test]
    fn multiline_command_name_and_cwd_survive_an_untouched_round_trip() {
        let config = RunConfig {
            id: "a".into(),
            name: "Deux\nlignes".into(),
            command: "npm ci\nnpm start".into(),
            cwd: "web\nsous".into(),
            env: [("A".to_string(), "1".to_string())].into(),
            kind: "saved".into(),
        };
        let draft = Draft::from(&config);
        // Ce que montre l'éditeur, puis relu sans que l'utilisateur ne touche à rien.
        let mut shown = draft.clone();
        for (stored, field) in [
            (&draft.name, &mut shown.name),
            (&draft.command, &mut shown.command),
            (&draft.cwd, &mut shown.cwd),
        ] {
            let on_screen = escape_value(stored);
            assert!(!on_screen.contains('\n'));
            *field = shown_value(field, &on_screen);
        }
        assert_eq!(configs(&[shown]).unwrap(), std::slice::from_ref(&config));
        // Un champ modifié à l'écran est pris tel qu'il est tapé.
        assert_eq!(shown_value("npm ci\nnpm start", "npm ci"), "npm ci");
        assert_eq!(configs(&[draft]).unwrap(), [config]);
    }

    #[test]
    fn incomplete_drafts_are_refused_rather_than_dropped() {
        let good = draft("a", "true", "");
        for bad in [
            draft("", "true", ""),
            draft("b", "  ", ""),
            draft("b", "true", "SANS_VALEUR"),
            draft("b", "true", "=x"),
        ] {
            let refused = configs(&[good.clone(), bad]).unwrap_err();
            assert_eq!(refused.0, 1);
            assert!(!refused.1.contains('{'), "{}", refused.1);
        }
    }

    #[test]
    fn new_identifiers_are_distinct() {
        let mut drafts = Vec::new();
        for _ in 0..3 {
            let id = new_id(&drafts);
            assert!(!drafts.iter().any(|d: &Draft| d.id == id));
            drafts.push(Draft {
                id,
                ..Draft::default()
            });
        }
    }
}
