//! L'application : tout ce qui n'est pas une vue.
//!
//! - [`run`] : démarrage et arrêt ;
//! - [`alerts`] : alerte de quota proche et son des alertes ;
//! - [`asks`] : questions du cœur en attente (confirmations MCP) ;
//! - [`closing`] : fermeture protégée tant que quelque chose tourne ;
//! - [`commands`] : registre des commandes, raccourcis et recherche floue ;
//! - [`instance`] : instance unique ;
//! - [`home`] : projets récents, leur poids et leur nettoyage ;
//! - [`host`] : ce que le cœur demande à l'interface, et le canal vers le fil principal ;
//! - [`layout`] : disposition des panneaux enregistrée ;
//! - [`saver`] : écritures hors du fil principal, la plus récente en dernier ;
//! - [`state`] : projets ouverts, onglet actif, distribution des événements du cœur ;
//! - [`updates`] : mises à jour, de la recherche au redémarrage.

pub mod alerts;
pub mod asks;
pub mod closing;
pub mod commands;
pub mod home;
pub mod host;
pub mod instance;
pub mod layout;
pub mod saver;
pub mod state;
pub mod terminals;
#[cfg(test)]
mod test_slot;
#[cfg(test)]
mod tests;
pub mod updates;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, Entity};
use ideuh_core::core::{APP_ID, AppPaths, Core, CoreEvent, CoreParts};
use ideuh_core::settings::SettingsState;
use ideuh_core::updater::{self, Restart};
use ideuh_core::{hooks, lease, mcp, power, resources, settings, tabs};

use crate::ui;
pub use asks::{AsksChanged, AutoAccepted, PendingAsk};
pub use closing::{ClosePhase, CloseTarget, Closing};
pub use home::{Category, CleanupPlan, Home, HomeEvent, RecentProject, Sort};
use host::{GpuiHost, Requests};
use instance::{Claim, Instance};
pub use state::{AppState, CommandFailed, Status, Workspace};
pub use updates::UpdatePhase;

/// Délai laissé à l'instance déjà lancée pour recevoir la demande (elle peut démarrer encore).
const FORWARD_TIMEOUT: Duration = Duration::from_secs(10);

/// Lance l'application ; `args` est la ligne de commande, exécutable compris.
pub fn run(args: &[String]) -> ExitCode {
    let paths = AppPaths::system();
    let instance = match claim(&paths, args) {
        Ok(Claim::Owner(instance)) => Some(instance),
        Ok(Claim::Forwarded) => return ExitCode::SUCCESS,
        Ok(Claim::Unreachable) => {
            eprintln!("[ideuh] IDEuh natif est déjà lancé mais ne répond pas");
            return ExitCode::FAILURE;
        }
        // Pas de dossier de configuration, ou pas de verrou sur ce système de fichiers : mieux
        // vaut une application sans instance unique que pas d'application.
        Err(e) => {
            eprintln!("[ideuh] instance unique indisponible : {e}");
            None
        }
    };
    // Gardée ici : verrou et socket de l'instance unique ne sont rendus qu'à la toute fin.
    let instance = Rc::new(RefCell::new(instance));
    let next = NextLaunch::default();
    let (serving, asked) = (instance.clone(), next.clone());
    gpui_platform::application()
        .with_assets(ui::icons::Assets)
        .run(move |cx| start(paths, serving.borrow().as_ref(), asked, cx));
    // L'application est fermée et ses services arrêtés (`shutdown`).
    let Some(next) = next.take() else {
        return ExitCode::SUCCESS;
    };
    if let Some(instance) = instance.take() {
        instance.retire();
    }
    match next.launch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[ideuh] redémarrage après la mise à jour : {e}");
            ExitCode::FAILURE
        }
    }
}

/// Ce que [`run`] lance une fois l'application fermée ; vide : simple sortie.
pub type NextLaunch = Rc<RefCell<Option<Restart>>>;

fn claim(paths: &AppPaths, args: &[String]) -> ideuh_core::error::Result<Claim> {
    let dir = paths.config_dir()?;
    let cwd = std::env::current_dir()?;
    Ok(instance::claim(dir, args, &cwd, FORWARD_TIMEOUT)?)
}

fn start(paths: AppPaths, instance: Option<&Instance>, next: NextLaunch, cx: &mut App) {
    gpui_component::init(cx);
    crate::fonts::register(cx);
    // Nom des notifications, et identité de l'application dans la barre des tâches de Windows.
    // Sous Windows, l'identité des raccourcis de la version Tauri, que cette application remplace.
    let identity = if cfg!(windows) {
        APP_ID.to_string()
    } else {
        format!("{APP_ID}.native")
    };
    cx.set_app_identity(&identity, "IDEuh");
    cx.on_window_closed(|cx, _| {
        if cx.windows().is_empty() {
            cx.quit();
        }
    })
    .detach();

    let (core, requests) = core(paths, SettingsState::load());
    start_services(&core);
    if let Some(instance) = instance {
        open_second_launches(instance, core.clone());
    }
    let on_quit = core.clone();
    cx.on_app_quit(move |cx| {
        if let Some(current) = cx.try_global::<state::Current>() {
            let state = current.0.read(cx);
            state.flush_settings();
            state.flush_layout();
        }
        // Avant `shutdown`, qui tue les adaptateurs : le programme débogué reçoit d'abord son arrêt.
        on_quit.projects.run_before_close(None);
        shutdown(&on_quit);
        std::future::ready(())
    })
    .detach();

    // Onglets enregistrés et dossier de la ligne de commande : les demandes de vues attendent
    // dans le canal que l'état les lise.
    if let Err(e) = tabs::restore(&core) {
        eprintln!("[ideuh] onglets non restaurés : {e}");
    }
    let state = AppState::start(core.clone(), requests, cx);
    let found = state.update(cx, |state, _| {
        state.next = next;
        state.updates.found.clone()
    });
    // Après l'état, qui reçoit l'annonce. Sans clé d'accès ou hors AppImage, aucune recherche.
    updater::spawn_checks(core, found);
    ui::init(&state, cx);
    ui::open_main_window(state, ui::main_window_options(cx), cx);
}

/// Contexte du cœur sur une interface gpui, et les demandes qu'il lui adressera (à donner à
/// [`AppState::start`]).
pub fn core(paths: AppPaths, settings: SettingsState) -> (Core, Requests) {
    let (host, requests) = GpuiHost::new();
    let host = Arc::new(host);
    let core = Core::new(CoreParts {
        paths,
        host: host.clone(),
        events: host,
        settings,
    });
    (core, requests)
}

/// Ouvre ici le dossier de chaque second lancement, fenêtre au premier plan.
fn open_second_launches(instance: &Instance, core: Core) {
    let served = instance.serve(move |second| {
        tabs::handle_second_instance(&core, &second.args, &second.cwd);
    });
    if let Err(e) = served {
        eprintln!("[ideuh] les seconds lancements ne seront pas reçus : {e}");
    }
}

/// Services de fond du cœur, dans leur ordre de démarrage. La recherche de mises à jour
/// démarre avec l'état de l'application ([`start`]).
fn start_services(core: &Core) {
    updates::configure(core);
    settings::start_watch(core);
    let mcp_core = core.clone();
    let answer = move |call, stream| mcp::answer(&mcp_core, call, stream);
    if let Some(socket) = hooks::start(core, answer) {
        core.set_hook_socket(socket);
    }
    // Gates laissées en cours par une instance disparue (plantage).
    let events = core.clone();
    std::thread::spawn(move || {
        resources::recover_orphans(move |hold, held| {
            let hold = hold.clone();
            events.emit(CoreEvent::GatesOrphan { hold, held });
        })
    });
    // Reprise d'un bail libéré par une autre instance, version Tauri comprise.
    lease::watch(core.clone());
    // Extinctions demandées par les graphes des projets ouverts.
    power::watch(core.clone());
}

/// Fermeture : ne laisse aucun shell ni session d'agent orphelin.
fn shutdown(core: &Core) {
    mcp::withdraw();
    core.pty.kill_all();
    core.lsp.kill_all();
    core.dap.kill_all();
    ideuh_core::index::shutdown(core);
    ideuh_core::scheduler::shutdown();
    if let Some(socket) = core.hook_socket() {
        let _ = std::fs::remove_file(&socket.0);
    }
}

/// État de l'application, depuis n'importe quelle vue.
pub fn state(cx: &App) -> Entity<AppState> {
    cx.global::<state::Current>().0.clone()
}
