//! Frontière avec le monde extérieur : périphérique audio et fichiers.

mod export;
mod loader;
mod output;

pub use export::{ExportError, export_wav};
pub use loader::{LoadError, load_clip};
pub use output::{AudioOutput, OutputError, OutputFault, OutputInfo};
