//! Présentation d'un graphe, gardée d'une session à l'autre : caméra, disposition, tailles et
//! dépliage des cartes. Un fichier par graphe, dans la configuration de l'application. Tant qu'un
//! graphe n'a pas le sien, sa présentation dans la version Tauri (`ideuh.graphView`) est reprise.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ideuh_core::error::Result;
use ideuh_core::fs;
use ideuh_core::graph_model::layout::{Dir, EdgeStyle, Spacing};
use ideuh_core::local_store::GraphView as Former;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::state::{At, Camera};

/// Disposition d'un graphe : sens, forme des liens, espacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// De haut en bas, au lieu de gauche à droite.
    pub vertical: bool,
    /// Liens à angles droits, au lieu de courbes.
    pub step: bool,
    pub wide: bool,
    /// Liens entre les nœuds qui partagent des fichiers.
    pub files: bool,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            vertical: false,
            step: false,
            wide: false,
            files: true,
        }
    }
}

impl Look {
    pub fn dir(self) -> Dir {
        if self.vertical { Dir::Tb } else { Dir::Lr }
    }

    pub fn style(self) -> EdgeStyle {
        if self.step {
            EdgeStyle::Step
        } else {
            EdgeStyle::Curve
        }
    }

    pub fn spacing(self) -> Spacing {
        if self.wide {
            Spacing::Wide
        } else {
            Spacing::Normal
        }
    }
}

/// Ce que l'utilisateur a choisi pour une carte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CardView {
    /// Place de l'objectif ou de la fusion : celle d'un nœud est dans le graphe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub w: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub h: Option<f64>,
    pub open: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedView {
    /// Date de création du graphe : un numéro repris par un autre graphe ne lui donne pas cette vue.
    pub created_at: i64,
    pub camera: Option<Camera>,
    /// Taille du canevas où cette caméra valait : dans un autre, son milieu reste au milieu.
    pub size: Option<At>,
    pub look: Look,
    pub cards: BTreeMap<String, CardView>,
}

/// Panneau du nœud, commun à tous les graphes.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelPrefs {
    /// À côté du nœud, au lieu d'être ancré à droite.
    pub floating: bool,
    pub w: f32,
    pub h: f32,
}

impl Default for PanelPrefs {
    fn default() -> Self {
        Self {
            floating: false,
            w: 440.,
            h: 480.,
        }
    }
}

impl PanelPrefs {
    pub fn resized(self, w: f32, h: f32) -> Self {
        Self {
            w: w.clamp(320., 1100.),
            h: h.clamp(200., 1400.),
            ..self
        }
    }
}

/// Présentation d'un graphe dans la version Tauri ; `None` si elle n'en a rien gardé.
pub fn former_view(former: &Former, root: &str, graph: i64, created_at: i64) -> Option<SavedView> {
    let key = format!("{root}#{graph}");
    let nodes = format!("{key}#");
    let mut cards: BTreeMap<String, CardView> = former
        .cards
        .iter()
        .filter_map(|(id, card)| {
            let card = CardView {
                w: card.w,
                h: card.h,
                open: card.open.unwrap_or(false),
                ..CardView::default()
            };
            Some((id.strip_prefix(&nodes)?.to_string(), card))
        })
        .collect();
    let state = former.graphs.get(&key);
    for (id, place) in state.iter().flat_map(|state| &state.endpoints) {
        let card = cards.entry(id.clone()).or_default();
        (card.x, card.y) = (place.x, place.y);
        card.w = place.w.or(card.w);
        card.h = place.h.or(card.h);
    }
    if state.is_none() && cards.is_empty() {
        return None;
    }
    let camera = state.and_then(|state| state.view.as_ref());
    let look = state.and_then(|state| state.look.as_ref());
    let is = |value: Option<&String>, word: &str| value.is_some_and(|value| value == word);
    Some(SavedView {
        created_at,
        // Un zoom nul ne vient pas de l'interface.
        camera: camera.filter(|at| at.z > 0.).map(|at| Camera {
            x: at.x,
            y: at.y,
            zoom: at.z,
        }),
        size: None,
        look: look.map_or_else(Look::default, |look| Look {
            vertical: is(look.dir.as_ref(), "tb"),
            step: is(look.edges.as_ref(), "step"),
            wide: is(look.spacing.as_ref(), "wide"),
            files: look.files.unwrap_or(true),
        }),
        cards,
    })
}

/// Taille du panneau du nœud dans la version Tauri, qui en avait une par mode : celle du mode en cours.
pub fn former_panel(former: &Former) -> Option<PanelPrefs> {
    let expanded = former.sections.get("panel:expanded") == Some(&true);
    let mode = if expanded { "expanded" } else { "compact" };
    let size = former.panels.get(mode)?;
    let usable = size.w > 0. && size.h > 0.;
    usable.then(|| PanelPrefs::default().resized(size.w as f32, size.h as f32))
}

/// Dossier des vues, dans la configuration de l'application.
fn dir(config: &Path) -> PathBuf {
    config.join("graph-views")
}

/// Fichier de la vue d'un graphe. Le projet y est par une empreinte stable (FNV-1a).
pub fn view_file(config: &Path, root: &str, graph: i64) -> PathBuf {
    let hash = root.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    dir(config).join(format!("{hash:016x}-{graph}.json"))
}

pub fn panel_file(config: &Path) -> PathBuf {
    dir(config).join("panel.json")
}

/// Un fichier absent ou illisible ne vaut rien : l'affichage part de ses valeurs par défaut.
pub fn read<T: DeserializeOwned>(file: &Path) -> Option<T> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(&text)
        .inspect_err(|e| eprintln!("[ideuh] {} illisible : {e}", file.display()))
        .ok()
}

pub fn write<T: Serialize>(file: &Path, value: &T) -> Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Remplacé d'un coup, par un fichier temporaire propre à cette écriture.
    fs::write_text_atomic(file, &serde_json::to_string(value)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Au format de `ideuh.graphView` de la version Tauri.
    #[test]
    fn the_view_of_the_tauri_version_is_converted() {
        let former: Former = serde_json::from_str(
            r#"{"cards":{"/p#3#a":{"w":320,"h":120,"open":true},"/p#31#a":{"open":true},"/q#3#b":{}},
                "sections":{"panel:expanded":true},
                "panels":{"compact":{"w":400,"h":300},"expanded":{"w":700,"h":9000}},
                "graphs":{"/p#3":{"view":{"x":10,"y":-4,"z":0.5},"endpoints":{"__merge":{"x":900,"y":40}},
                "output":true,"look":{"dir":"tb","edges":"step","spacing":"wide","files":false}}}}"#,
        )
        .unwrap();
        let view = former_view(&former, "/p", 3, 7).unwrap();
        let camera = Camera {
            x: 10.,
            y: -4.,
            zoom: 0.5,
        };
        assert_eq!((view.created_at, view.camera), (7, Some(camera)));
        let look = Look {
            vertical: true,
            step: true,
            wide: true,
            files: false,
        };
        assert_eq!(view.look, look);
        assert_eq!(view.cards.keys().collect::<Vec<_>>(), ["__merge", "a"]);
        assert_eq!(view.cards["a"].w, Some(320.));
        assert!(view.cards["a"].open);
        assert_eq!(view.cards["__merge"].x, Some(900.));
        assert_eq!(former_view(&former, "/p", 4, 7), None);
        let panel = former_panel(&former).unwrap();
        assert_eq!((panel.w, panel.h, panel.floating), (700., 1400., false));
        assert_eq!(former_panel(&Former::default()), None);
    }

    #[test]
    fn a_view_is_written_and_read_back() {
        let base = tempfile::tempdir().unwrap();
        let file = view_file(base.path(), "/projets/a", 3);
        assert_ne!(file, view_file(base.path(), "/projets/b", 3));
        assert_eq!(read::<SavedView>(&file), None);
        let card = CardView {
            w: Some(320.),
            open: true,
            ..Default::default()
        };
        let view = SavedView {
            created_at: 7,
            camera: Some(Camera {
                x: 1.,
                y: -2.5,
                zoom: 0.8,
            }),
            size: Some((800., 600.)),
            look: Look {
                vertical: true,
                ..Default::default()
            },
            cards: BTreeMap::from([("a".to_string(), card)]),
        };
        for _ in 0..2 {
            write(&file, &view).unwrap();
            assert_eq!(read(&file).as_ref(), Some(&view));
        }
        // Champs absents (version antérieure) : valeurs par défaut.
        std::fs::write(&file, r#"{"look":{"step":true}}"#).unwrap();
        let old: SavedView = read(&file).unwrap();
        assert!(old.look.step && old.look.files && old.camera.is_none());
        std::fs::write(&file, "{").unwrap();
        assert_eq!(read::<SavedView>(&file), None);
    }
}
