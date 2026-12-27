//! Hôte de plugins CLAP.
//!
//! Un plugin a deux moitiés, comme le moteur : [`Rack`] garde les instances sur le
//! thread de l'interface (chargement, réglages, fenêtre, état) ; le traitement du
//! son part dans le moteur sous la forme d'un [`daw_core::Plugin`], et revient ici
//! avant toute désactivation.

mod catalog;
mod host;
mod instance;
mod library;
mod processor;
mod rack;
mod state;
#[cfg(windows)]
mod window;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use catalog::{Catalog, PROBE_ARGUMENT, Probe, default_folders, probe_in_child, probe_main};
pub use instance::Parameter;
pub use library::describe;
pub use rack::{Place, Rack, Wanted};
pub use state::PluginState;

/// Ce qui désigne un plugin dans un projet.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PluginKey {
    /// Fichier `.clap`, qui peut contenir plusieurs plugins.
    pub path: PathBuf,
    /// Identifiant CLAP.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub key: PluginKey,
    pub name: String,
    pub vendor: String,
    /// Produit un son à partir de notes ; sinon, transforme un son.
    pub instrument: bool,
}
