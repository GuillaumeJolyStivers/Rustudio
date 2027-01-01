//! Frontière avec le monde extérieur : périphérique audio et fichiers.

mod attacks;
mod calibrate;
mod compressed;
mod devices;
mod export;
mod flac;
mod input;
mod keys;
mod loader;
mod m4a;
mod midi;
mod output;
mod pitch;
mod smf;
mod source;
mod stream;
mod stretch;
mod take;
mod tuning;
mod voice;
mod warp;

pub use attacks::{Attack, AttackFinder};
pub use calibrate::measure_latency;
pub use devices::{AudioChoice, DeviceEntry, DeviceRef, Devices, InputChannels, list_devices};
pub use export::{
    Encoding, ExportError, ExportJob, ExportProgress, Exported, KBPS, bounce_wav, export,
};
pub use input::AudioInput;
pub use loader::{Excerpt, LoadError, Observer, load_clip, load_excerpt, load_shaped};
pub use midi::{MidiInputs, NoteTake, Performance, PlayedKey, RecordedControl, RecordedNote};
pub use output::AudioOutput;
pub use pitch::{PitchFinder, PitchReader, PitchTrack, frequency_of, semitones_of};
pub use smf::{MidiControl, MidiFile, MidiFileError, MidiNote, MidiTrack, load_midi, save_midi};
pub use stream::{StreamError, StreamFault, StreamInfo};
pub use stretch::{MAX_SEMITONES, MAX_STRETCH, MIN_STRETCH, Shape};
pub use take::{RecordedTake, Take};
pub use tuning::{MAX_TUNING, TunedNote, Tuning};
pub use voice::{SungNote, sung_notes};
pub use warp::{MIN_WARP_GAP, Warp, WarpPoint};
