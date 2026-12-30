//! Modèle du graphe pour l'interface : les algorithmes purs de l'éditeur.
//!
//! - [`edit`] : édition des nœuds et des dépendances, positions choisies à la main ;
//! - [`layout`] : disposition en couches et tracé des liens ;
//! - [`selection`] : sélection multiple et déplacement groupé ;
//! - [`tab_status`] : état de l'icône d'un onglet de graphe.
//!
//! Rien ici ne lit ni n'écrit : l'enregistrement reste dans [`crate::orchestrator::store`].
//! Les résultats sont figés sur les graphes de `tests/fixtures/graph/`, produits à l'origine par
//! la version Tauri.

pub mod edit;
pub mod layout;
pub mod selection;
pub mod tab_status;

#[cfg(test)]
mod parity_tests;
