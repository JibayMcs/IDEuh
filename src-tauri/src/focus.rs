//! Activation de la fenêtre sous Linux X11 (GNOME/mutter).
//!
//! Constat : une fenêtre IDEuh inactive reçoit bien le clic, mais mutter ne l'active pas
//! toujours (aucun FocusIn, le clavier reste ailleurs) ; le défaut dure tout un lancement et
//! varie d'un lancement à l'autre. Deux causes, de natures différentes :
//!
//! - Activation demandée par IDEuh (`Window::set_focus`, instance unique) : tao 0.37 la fait par
//!   `gtk_window_present_with_time(GDK_CURRENT_TIME)`. Sous X11, GTK 3 remplace ce temps nul
//!   par le dernier horodatage d'action de l'utilisateur vu par IDEuh, antérieur à l'activité
//!   dans la fenêtre qui a le focus : l'anti-vol de focus de mutter refuse la demande.
//! - Clic dans la fenêtre inactive : mutter active une fenêtre au clic grâce à une capture
//!   passive du bouton posée sur sa fenêtre de premier niveau (le cadre s'il y en a un). tao
//!   montre la fenêtre (`set_visible`) avant de retirer ses décorations (`set_decorated`) : la
//!   demande d'affichage et les indications Motif partent ensemble, et selon l'ordre où mutter
//!   les lit, la fenêtre est gérée sans cadre ou encadrée puis décadrée. Ce second chemin, une
//!   course propre au lancement, est le suspect de la capture perdue (le clic va alors droit à
//!   l'application, mutter ne le voit pas et n'active rien). Non prouvé faute de reproduction
//!   ici : on crée la fenêtre masquée et on ne la montre qu'ensuite (`tabs::create_window`).
//!
//! Correctifs : à chaque appui d'un bouton de la souris dans une fenêtre inactive, IDEuh
//! demande lui-même son activation avec l'horodatage de ce clic, une action de l'utilisateur
//! que mutter accepte (`install`) ; l'événement continue vers GTK et WebKit sans changement.
//! Les activations demandées par IDEuh passent l'heure courante du serveur X (`raise`).
//! Sous Windows et macOS, rien ne change.

/// Faut-il demander l'activation d'une fenêtre où un bouton vient d'être pressé ? Seulement
/// une fenêtre ordinaire (pas un menu ni une bulle), qui accepte le focus et ne l'a pas.
#[cfg(any(target_os = "linux", test))]
fn wants_activation(ordinary: bool, accepts_focus: bool, active: bool) -> bool {
    ordinary && accepts_focus && !active
}

/// Branche le relais des clics (Linux X11) : à appeler une fois, sur le fil principal, GTK
/// initialisé. Ailleurs, rien à faire.
pub fn install() {
    #[cfg(target_os = "linux")]
    x11::install();
}

/// Met la fenêtre au premier plan avec le focus clavier, depuis n'importe quel fil.
pub fn raise(window: &tauri::Window) {
    #[cfg(target_os = "linux")]
    {
        let w = window.clone();
        // Au repos de la boucle GTK : après les demandes de tao déjà en attente (`show`).
        let deferred = move || {
            gtk::glib::idle_add_local_once(move || x11::present(&w));
        };
        if window.run_on_main_thread(deferred).is_err() {
            let _ = window.set_focus();
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window.set_focus();
}

#[cfg(target_os = "linux")]
mod x11 {
    use gtk::gdk;
    use gtk::prelude::*;

    /// Gestionnaire des événements GDK : regarde les appuis de bouton, puis rend chaque
    /// événement à GTK (`gtk_main_do_event`, le gestionnaire par défaut), intact.
    pub fn install() {
        gdk::Event::set_handler(Some(|event: &mut gdk::Event| {
            if event.event_type() == gdk::EventType::ButtonPress {
                on_press(event);
            }
            gtk::main_do_event(event);
        }));
    }

    fn on_press(event: &gdk::Event) {
        let Some(top) = event.window().map(|w| w.toplevel()) else {
            return;
        };
        // Seulement sous X11 : sous Wayland, le compositeur active au clic de lui-même.
        if !top.is::<gdkx11::X11Window>() {
            return;
        }
        let Some(window) = gtk::Window::list_toplevels()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Window>().ok())
            .find(|w| w.window().as_ref() == Some(&top))
        else {
            return;
        };
        let ordinary = window.window_type() == gtk::WindowType::Toplevel;
        if super::wants_activation(ordinary, window.accepts_focus(), window.is_active()) {
            // Horodatage du clic : celui d'une action de l'utilisateur, que mutter accepte.
            window.present_with_time(event.time());
        }
    }

    /// Activation demandée par IDEuh : avec l'heure courante du serveur X, postérieure à
    /// toute action de l'utilisateur (un temps nul vaudrait le dernier clic dans IDEuh, refusé).
    pub fn present(window: &tauri::Window) {
        let Ok(gtk_window) = window.gtk_window() else {
            let _ = window.set_focus();
            return;
        };
        match gtk_window.window().and_then(|w| w.downcast::<gdkx11::X11Window>().ok()) {
            Some(x) => gtk_window.present_with_time(gdkx11::functions::x11_get_server_time(&x)),
            None => gtk_window.present(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activates_only_inactive_ordinary_windows() {
        assert!(wants_activation(true, true, false));
        // Déjà active : rien à demander.
        assert!(!wants_activation(true, true, true));
        // Menu ou bulle (fenêtre surgissante) : ne pas lui donner le focus.
        assert!(!wants_activation(false, true, false));
        // Fenêtre qui refuse le focus.
        assert!(!wants_activation(true, false, false));
    }
}
