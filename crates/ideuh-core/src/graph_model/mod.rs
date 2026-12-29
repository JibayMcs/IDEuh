//! Modèle du graphe pour l'interface : les algorithmes purs de l'éditeur, portés du TypeScript
//! (`src/lib/graph*.ts` et l'édition de `orchestrator.ts`) avec des résultats identiques.
//!
//! - [`edit`] : édition des nœuds et des dépendances, positions choisies à la main ;
//! - [`layout`] : disposition en couches et tracé des liens ;
//! - [`selection`] : sélection multiple et déplacement groupé ;
//! - [`tab_status`] : état de l'icône d'un onglet de graphe.
//!
//! Rien ici ne lit ni n'écrit : l'enregistrement reste dans [`crate::orchestrator::store`].
//! La parité avec le TypeScript est vérifiée sur les graphes de `tests/fixtures/graph/`,
//! produits par `src/lib/graphParity.test.ts`.

pub mod edit;
pub mod layout;
pub mod selection;
pub mod tab_status;

#[cfg(test)]
mod parity_tests;
