//! Le terminal : un programme dans un pseudo-terminal, émulé par alacritty_terminal et dessiné par
//! gpui. Le volet de l'application (`ui/terminal`) et le prototype s'en servent ; ce fichier porte
//! les options et le volet du prototype (`--term-cmd`, par exemple Claude Code). Mesures :
//! `results/terminal.md`.

mod bench;
mod colors;
mod element;
pub mod hosted;
mod keys;
pub mod links;
mod local;
mod mouse;
mod search;
mod session;
mod view;

use std::sync::OnceLock;

use gpui::{App, AppContext, KeyBinding, NoAction, Window};
use portable_pty::CommandBuilder;

use crate::shell::Pane;
pub use session::{Ended, Prepared};
pub use view::{Style, TerminalEvent, TerminalView};

/// Contexte clavier d'un terminal : les raccourcis qui n'y valent pas le cherchent.
pub const CONTEXT: &str = "Terminal";

/// Options de ligne de commande du volet.
#[derive(Debug, Default)]
struct Options {
    command: Option<String>,
    bench: bool,
}

static OPTIONS: OnceLock<Options> = OnceLock::new();
static REQUESTED: OnceLock<bool> = OnceLock::new();

pub const USAGE: &str = "[--term-cmd <commande>] [--bench-terminal]";

/// Consomme les options du volet ; rend les arguments restants. À appeler une fois, au début.
pub fn take_options(args: impl Iterator<Item = String>) -> Result<Vec<String>, String> {
    let mut options = Options::default();
    let mut rest = Vec::new();
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--term-cmd" => {
                options.command = Some(args.next().ok_or("--term-cmd attend une commande")?);
            }
            "--bench-terminal" => options.bench = true,
            // Programme lancé dans le terminal pendant la mesure : émet et s'arrête.
            bench::EMIT_OPTION => std::process::exit(i32::from(bench::emit().is_err())),
            _ => rest.push(arg),
        }
    }
    let _ = REQUESTED.set(options.bench || options.command.is_some());
    let _ = OPTIONS.set(options);
    Ok(rest)
}

/// Vrai si les options demandent d'ouvrir directement sur le terminal.
pub fn requested() -> bool {
    REQUESTED.get().copied().unwrap_or(false)
}

fn options() -> &'static Options {
    OPTIONS.get_or_init(Options::default)
}

/// Commande à lancer dans le pseudo-terminal.
fn command() -> anyhow::Result<CommandBuilder> {
    let options = options();
    if options.bench {
        let mut command = CommandBuilder::new(std::env::current_exe()?);
        command.arg(bench::EMIT_OPTION);
        return Ok(command);
    }
    let Some(line) = &options.command else {
        return Ok(CommandBuilder::new_default_prog());
    };
    // Lancée par le shell de l'utilisateur, avec son PATH.
    #[cfg(unix)]
    let mut command = {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let mut command = CommandBuilder::new(shell);
        command.args(["-ic", line]);
        command
    };
    #[cfg(windows)]
    let mut command = {
        let shell = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".into());
        let mut command = CommandBuilder::new(shell);
        command.args(["/C", line]);
        command
    };
    // Le prototype ne doit jamais mettre à jour l'installation de Claude Code.
    command.env("DISABLE_AUTOUPDATER", "1");
    Ok(command)
}

/// Touches que les raccourcis de la fenêtre voleraient au programme. À appeler une fois.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(
        ["tab", "shift-tab", "ctrl-c"].map(|keys| KeyBinding::new(keys, NoAction, Some(CONTEXT))),
    );
}

/// Construit le volet. Signature stable : la coquille n'appelle que cette fonction.
pub fn build(_window: &mut Window, cx: &mut App) -> Pane {
    bind_keys(cx);
    let view = cx.new(|cx| {
        let start = Box::new(|setup| local::spawn(command()?, setup));
        let mut view = TerminalView::new(start, Style::default(), cx);
        view.bench = options().bench.then(bench::Bench::default);
        view
    });
    Pane {
        focus: view.read(cx).focus().clone(),
        view: view.into(),
    }
}
