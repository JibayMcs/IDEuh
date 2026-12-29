//! Fichiers proposés au presse-papiers sous Linux, dans tous les formats que lisent les
//! gestionnaires de fichiers. `arboard` n'écrit que `text/uri-list` : Nemo, Caja et Thunar ne le
//! lisent pas toujours, et rien n'y dit que les fichiers sont coupés.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use x11rb::CURRENT_TIME;
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, SELECTION_NOTIFY_EVENT,
    SelectionNotifyEvent, SelectionRequestEvent, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::error::{Error, Result};

/// Nautilus et ses dérivés : `copy` ou `cut`, puis une adresse par ligne.
pub const GNOME: &str = "x-special/gnome-copied-files";
pub const URI_LIST: &str = "text/uri-list";
/// Dolphin : `1` si les fichiers de `text/uri-list` sont coupés.
pub const KDE_CUT: &str = "application/x-kde-cutselection";

/// Un format proposé, et ses données.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub format: &'static str,
    pub data: String,
}

/// Les fichiers dans chaque format ; leurs chemins en texte pour le reste (éditeurs, terminaux).
pub fn offers(paths: &[String], cut: bool) -> Vec<Offer> {
    let uris: Vec<String> = paths.iter().map(|p| crate::fs::file_uri(p.as_ref())).collect();
    let action = if cut { "cut" } else { "copy" };
    let mut offers = vec![
        Offer {
            format: GNOME,
            data: format!("{action}\n{}", uris.join("\n")),
        },
        Offer {
            format: URI_LIST,
            data: uris.iter().map(|uri| format!("{uri}\r\n")).collect(),
        },
    ];
    if cut {
        offers.push(Offer {
            format: KDE_CUT,
            data: "1".into(),
        });
    }
    for format in ["UTF8_STRING", "text/plain;charset=utf-8", "text/plain"] {
        offers.push(Offer {
            format,
            data: paths.join("\n"),
        });
    }
    offers
}

/// Fichiers que ce processus propose en ce moment sous X11 : inutile de se les demander.
struct Owned {
    id: u64,
    paths: Vec<String>,
    cut: bool,
}

static OWNED: Mutex<Option<Owned>> = Mutex::new(None);

fn owned() -> std::sync::MutexGuard<'static, Option<Owned>> {
    OWNED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Les fichiers copiés ou coupés ici, tant que personne d'autre n'a pris le presse-papiers.
pub fn own_files() -> Option<(Vec<String>, bool)> {
    owned().as_ref().map(|o| (o.paths.clone(), o.cut))
}

pub fn forget() {
    *owned() = None;
}

/// Prend le presse-papiers et y propose les fichiers.
pub fn set_files(paths: &[String], cut: bool) -> Result<()> {
    let offers = offers(paths, cut);
    if std::env::var_os("WAYLAND_DISPLAY").is_some() && set_wayland(&offers).is_ok() {
        forget();
        return Ok(());
    }
    // Sans protocole de contrôle du presse-papiers, Wayland passe par XWayland, comme `arboard`.
    set_x11(offers, paths.to_vec(), cut).map_err(|e| Error::msg(format!("presse-papiers : {e}")))
}

fn set_wayland(offers: &[Offer]) -> std::result::Result<(), wl_clipboard_rs::copy::Error> {
    use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};
    let sources = offers.iter().map(|offer| MimeSource {
        source: Source::Bytes(offer.data.clone().into_bytes().into()),
        mime_type: MimeType::Specific(offer.format.into()),
    });
    // Servi par un fil de la bibliothèque jusqu'à la copie suivante.
    Options::new().copy_multi(sources.collect())
}

/// Contenu du presse-papiers de Wayland dans un format, ou la liste des formats (`None`).
/// `None` : le compositeur ne laisse pas le lire ainsi, ou rien n'a répondu à temps ;
/// `Some(None)` : rien dans ce format.
pub fn get_wayland(target: Option<&str>) -> Option<Option<String>> {
    use wl_clipboard_rs::paste::{ClipboardType, Error, MimeType, Seat, get_contents, get_mime_types};
    let target = target.map(str::to_owned);
    let (sender, answer) = std::sync::mpsc::channel();
    // À part : le propriétaire du presse-papiers peut ne pas répondre.
    std::thread::spawn(move || {
        let (clipboard, seat) = (ClipboardType::Regular, Seat::Unspecified);
        let read = match &target {
            None => {
                get_mime_types(clipboard, seat).map(|formats| Some(formats.into_iter().collect::<Vec<_>>().join("\n")))
            }
            Some(format) => get_contents(clipboard, seat, MimeType::Specific(format)).map(|(mut pipe, _)| {
                let mut data = Vec::new();
                let read = std::io::Read::read_to_end(&mut pipe, &mut data).ok();
                read.map(|_| String::from_utf8_lossy(&data).into_owned())
            }),
        };
        let _ = sender.send(match read {
            Ok(read) => Some(read),
            Err(Error::ClipboardEmpty | Error::NoMimeType | Error::NoSeats) => Some(None),
            Err(_) => None,
        });
    });
    within(&answer, std::time::Duration::from_secs(1))
}

/// La réponse du fil de lecture ; `None` (repli sur `wl-paste`) passé le délai.
fn within(answer: &Receiver<Option<Option<String>>>, timeout: Duration) -> Option<Option<String>> {
    answer.recv_timeout(timeout).ok().flatten()
}

type X11Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Sous X11, le propriétaire du presse-papiers répond lui-même à chaque demande : une fenêtre
/// invisible et un fil, jusqu'à ce qu'un autre programme copie quelque chose.
struct Server {
    connection: RustConnection,
    window: u32,
    clipboard: Atom,
    targets: Atom,
    timestamp: Atom,
    /// Date de la prise du presse-papiers.
    since: u32,
    offers: Vec<(Atom, String)>,
}

fn set_x11(offers: Vec<Offer>, paths: Vec<String>, cut: bool) -> X11Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let server = Server::start(offers)?;
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    *owned() = Some(Owned { id, paths, cut });
    std::thread::Builder::new()
        .name("presse-papiers".into())
        .spawn(move || {
            if let Err(e) = server.serve() {
                eprintln!("[ideuh] presse-papiers : {e}");
            }
            let mut owned = owned();
            if owned.as_ref().is_some_and(|o| o.id == id) {
                *owned = None;
            }
        })
        .inspect_err(|_| forget())?;
    Ok(())
}

impl Server {
    fn start(offers: Vec<Offer>) -> X11Result<Self> {
        let (connection, screen) = RustConnection::connect(None)?;
        let atom =
            |name: &str| -> X11Result<Atom> { Ok(connection.intern_atom(false, name.as_bytes())?.reply()?.atom) };
        let clipboard = atom("CLIPBOARD")?;
        let targets = atom("TARGETS")?;
        let timestamp = atom("TIMESTAMP")?;
        let offers = offers
            .into_iter()
            .map(|offer| Ok((atom(offer.format)?, offer.data)))
            .collect::<X11Result<Vec<_>>>()?;
        let window = connection.generate_id()?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                connection.setup().roots[screen].root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )?
            .check()?;
        // La date du serveur, que la norme demande pour prendre une sélection : celle d'un
        // changement sans effet.
        connection.change_property8(PropMode::APPEND, window, timestamp, AtomEnum::STRING, &[])?;
        connection.flush()?;
        let since = loop {
            if let Event::PropertyNotify(event) = connection.wait_for_event()? {
                break event.time;
            }
        };
        connection.set_selection_owner(window, clipboard, since)?.check()?;
        if connection.get_selection_owner(clipboard)?.reply()?.owner != window {
            return Err("pris par un autre programme".into());
        }
        Ok(Self {
            connection,
            window,
            clipboard,
            targets,
            timestamp,
            since,
            offers,
        })
    }

    fn serve(&self) -> X11Result<()> {
        loop {
            match self.connection.wait_for_event()? {
                Event::SelectionClear(event) if event.selection == self.clipboard => return Ok(()),
                Event::SelectionRequest(request) => {
                    // Un demandeur déjà parti ne prive pas les suivants.
                    if let Err(e) = self.answer(&request) {
                        eprintln!("[ideuh] presse-papiers : {e}");
                    }
                }
                _ => {}
            }
        }
    }

    fn answer(&self, request: &SelectionRequestEvent) -> X11Result<()> {
        // Anciens programmes : la propriété porte le nom du format.
        let property = match request.property {
            0 => request.target,
            property => property,
        };
        let (to, target) = (request.requestor, request.target);
        let c = &self.connection;
        let written = if request.selection != self.clipboard {
            false
        } else if target == self.targets {
            let formats = self.offers.iter().map(|(format, _)| *format);
            let all: Vec<Atom> = [self.targets, self.timestamp].into_iter().chain(formats).collect();
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::ATOM, &all)?
                .check()?;
            true
        } else if target == self.timestamp {
            c.change_property32(PropMode::REPLACE, to, property, AtomEnum::INTEGER, &[self.since])?
                .check()?;
            true
        } else if let Some((_, data)) = self.offers.iter().find(|(format, _)| *format == target) {
            c.change_property8(PropMode::REPLACE, to, property, target, data.as_bytes())?
                .check()?;
            true
        } else {
            false
        };
        let reply = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: if request.time == CURRENT_TIME {
                self.since
            } else {
                request.time
            },
            requestor: to,
            selection: request.selection,
            target,
            property: if written { property } else { 0 },
        };
        c.send_event(false, to, EventMask::NO_EVENT, reply)?.check()?;
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.connection.destroy_window(self.window);
        let _ = self.connection.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_wayland_owner_falls_back_instead_of_reading_empty() {
        let (sender, answer) = std::sync::mpsc::channel();
        assert_eq!(within(&answer, Duration::from_millis(10)), None);
        sender.send(Some(None)).unwrap();
        assert_eq!(within(&answer, Duration::from_millis(10)), Some(None));
    }
}
