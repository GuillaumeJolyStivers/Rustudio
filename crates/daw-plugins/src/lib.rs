//! Hôte de plugins CLAP.
//!
//! Un plugin a deux moitiés, comme le moteur : [`Rack`] garde les instances sur le
//! thread de l'interface (chargement, réglages, fenêtre, état) ; le traitement du
//! son part dans le moteur sous la forme d'un [`daw_core::Plugin`], et revient ici
//! avant toute désactivation.

mod catalog;
mod crash;
mod events;
mod gui;
mod host;
mod instance;
mod library;
mod presets;
mod processor;
mod rack;
mod state;
#[cfg(windows)]
#[path = "window_windows.rs"]
mod window;
#[cfg(target_os = "macos")]
#[path = "window_macos.rs"]
mod window;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "window_x11.rs"]
mod window;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use catalog::{Catalog, Probe, default_folders, presets_in_child, probe_in_child, probe_main};
pub use crash::{ATTEMPT_EXTENSION, note_crashes, take_note};
pub use instance::Parameter;
pub use library::describe;
pub use presets::{Preset, PresetLibrary, PresetSearch, describe_presets};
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
