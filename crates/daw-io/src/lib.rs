//! Frontière avec le monde extérieur : périphérique audio et fichiers.

mod calibrate;
mod devices;
mod export;
mod input;
mod keys;
mod loader;
mod midi;
mod output;
mod smf;
mod source;
mod stream;
mod take;

pub use calibrate::measure_latency;
pub use devices::{AudioChoice, DeviceEntry, DeviceRef, Devices, InputChannels, list_devices};
pub use export::{ExportError, bounce_wav, export_wav};
pub use input::AudioInput;
pub use loader::{LoadError, Observer, load_clip};
pub use midi::{MidiInputs, NoteTake, Performance, RecordedControl, RecordedNote};
pub use output::AudioOutput;
pub use smf::{MidiControl, MidiFile, MidiFileError, MidiNote, MidiTrack, load_midi};
pub use stream::{StreamError, StreamFault, StreamInfo};
pub use take::{RecordedTake, Take};
