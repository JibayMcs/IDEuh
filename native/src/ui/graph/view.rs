//! Présentation d'un graphe, gardée d'une session à l'autre : caméra, disposition, tailles et
//! dépliage des cartes. Un fichier par graphe, dans la configuration de l'application (la version
//! Tauri les garde dans `ideuh.graphView`, hors d'atteinte d'ici).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ideuh_core::error::Result;
use ideuh_core::fs;
use ideuh_core::graph_model::layout::{Dir, EdgeStyle, Spacing};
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
