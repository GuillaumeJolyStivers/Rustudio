//! Frontière avec le monde extérieur : périphérique audio et fichiers.

mod calibrate;
mod export;
mod input;
mod loader;
mod output;
mod source;
mod stream;
mod take;

pub use calibrate::measure_latency;
pub use export::{ExportError, export_wav};
pub use input::AudioInput;
pub use loader::{LoadError, Observer, load_clip};
pub use output::AudioOutput;
pub use stream::{StreamError, StreamFault, StreamInfo};
pub use take::{RecordedTake, Take};
