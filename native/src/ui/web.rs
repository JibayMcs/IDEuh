//! Ouvrir une adresse web dans le navigateur du système : IDEuh natif n'affiche pas de page web.

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription,
    Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::{ActiveTheme, WindowExt, h_flex, v_flex};
use ideuh_core::core::{Core, executor};
use ideuh_core::web_page::parse_url;

use super::i18n::{t, t_with};
use crate::app;

/// Ce qui suit l'hôte dans une adresse saisie sans schéma.
const AFTER_HOST: [char; 4] = [':', '/', '?', '#'];

/// Adresse http(s) à ouvrir, ou `None` si la saisie n'en est pas une. Sans schéma, https est
/// supposé (http pour la machine locale). Équivalent de `normalizeWebUrl` (`src/lib/webUrl.ts`).
fn normalize(typed: &str) -> Option<String> {
    let text = typed.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    let address = if text.contains("://") {
        text.to_string()
    } else {
        let host = match text.strip_prefix("[::1]") {
            Some(_) => "[::1]",
            None => text.split(AFTER_HOST).next().unwrap_or_default(),
        };
        // `mailto:x`, `javascript:…` : après un hôte, les deux-points annoncent un port.
        let port = text[host.len()..].strip_prefix(':');
        if port.is_some_and(|port| !port.starts_with(|c: char| c.is_ascii_digit())) {
            return None;
        }
        let local = host.eq_ignore_ascii_case("localhost")
            || ["[::1]", "0.0.0.0"].contains(&host)
            || host.starts_with("127.");
        format!("{}://{text}", if local { "http" } else { "https" })
    };
    parse_url(&address).ok().map(String::from)
}

/// Ouvre une adresse dans le navigateur du système ; un échec est notifié.
pub fn open(core: Core, url: String, window: &mut Window, cx: &mut App) {
    let opening = executor::spawn_blocking(move || core.host.open_url(&url));
    window
        .spawn(cx, async move |cx| {
            if let Ok(Err(e)) = opening.await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(e.to_string()), cx);
                });
            }
        })
        .detach();
}

/// Demande l'adresse, puis l'ouvre.
pub fn ask(window: &mut Window, cx: &mut App) {
    // Déjà demandée, ou une autre question attend.
    if window.has_active_dialog(cx) {
        return;
    }
    let prompt = cx.new(|cx| Prompt::new(window, cx));
    let input = prompt.read(cx).input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(t("native.web.open"))
            .w(px(520.))
            .child(prompt.clone())
            // Entrée : la boîte reste ouverte tant que l'adresse est refusée.
            .on_ok({
                let prompt = prompt.clone();
                move |_, window, cx| prompt.update(cx, |prompt, cx| prompt.accept(window, cx))
            })
    });
    // Une fois la boîte affichée, qui prend d'abord le focus.
    window.defer(cx, move |window, cx| {
        input.update(cx, |input, cx| input.focus(window, cx));
    });
}

struct Prompt {
    input: Entity<InputState>,
    /// Saisie refusée, jusqu'à la frappe suivante.
    refused: Option<String>,
    _input: Subscription,
}

impl Prompt {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t("web.prompt")));
        let events = cx.subscribe(&input, |this: &mut Self, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.refused = None;
                cx.notify();
            }
        });
        Self {
            input,
            refused: None,
            _input: events,
        }
    }

    /// Ouvre l'adresse saisie ; faux si elle est refusée.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let typed = self.input.read(cx).value().to_string();
        let Some(url) = normalize(&typed) else {
            self.refused = Some(typed);
            cx.notify();
            return false;
        };
        let core = app::state(cx).read(cx).core().clone();
        open(core, url, window, cx);
        true
    }
}

impl Render for Prompt {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let refused = self.refused.as_ref().map(|url| {
            div()
                .text_sm()
                .text_color(cx.theme().danger)
                .child(t_with("web.invalidUrl", &[("url", url)]))
        });
        v_flex()
            .gap_3()
            .child(Input::new(&self.input))
            .children(refused)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("annuler-adresse")
                            .label(t("common.actions.cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("ouvrir-adresse")
                            .primary()
                            .label(t("native.web.accept"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.accept(window, cx) {
                                    window.close_dialog(cx);
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cas de `src/lib/webUrl.test.ts`.
    #[test]
    fn addresses_are_completed_or_refused() {
        for (typed, url) in [
            ("exemple.fr", "https://exemple.fr/"),
            (" https://exemple.fr/a?b=1#c ", "https://exemple.fr/a?b=1#c"),
            ("http://exemple.fr", "http://exemple.fr/"),
            ("localhost:5173", "http://localhost:5173/"),
            ("127.0.0.1:80/x", "http://127.0.0.1/x"),
            ("[::1]:3000", "http://[::1]:3000/"),
            ("exemple.fr:8443/a", "https://exemple.fr:8443/a"),
        ] {
            assert_eq!(normalize(typed).as_deref(), Some(url), "{typed}");
        }
        for typed in [
            "",
            "deux mots",
            "javascript:alert(1)",
            "data:text/html,x",
            "mailto:a@b.fr",
            "file:///etc/passwd",
            "ftp://exemple.fr",
            "https://",
            "https://moi:secret@exemple.fr",
            "about:blank",
        ] {
            assert_eq!(normalize(typed), None, "{typed}");
        }
    }
}
