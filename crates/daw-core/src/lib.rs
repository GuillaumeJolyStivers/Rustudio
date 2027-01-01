//! Moteur audio temps réel, indépendant de toute I/O et de toute interface.
//!
//! [`create_engine`] renvoie deux moitiés :
//! - [`EngineHandle`], côté contrôle (UI) : envoie des commandes, lit les vumètres ;
//! - [`AudioProcessor`], côté audio : déplacé dans le callback, il n'alloue jamais,
//!   ne prend aucun verrou et ne libère aucune mémoire.
//!
//! Un clip peut rester sur le disque ([`SampleSource`]) : un thread à part charge
//! d'avance ce que la lecture va demander.

mod arp;
mod automation;
mod buses;
mod channel;
mod clip;
mod control;
mod disk;
mod drums;
pub mod dsp;
pub mod effects;
mod engine;
mod equalizer;
mod gate;
pub mod lang;
mod limiter;
mod live;
mod load;
mod loudness;
mod meter;
mod metronome;
mod modulation;
mod monitor;
mod offline;
mod order;
mod playlist;
mod plugin;
mod preview;
mod reference;
mod sampler;
mod saturation;
mod scope;
mod side;
mod sidechain;
pub mod sound;
mod space;
mod streaming;
pub mod synth;
mod team;
mod tempo;
mod track;
mod transport;
mod true_peak;
mod volume;

pub use arp::{
    ARP_STEPS, ArpNote, ArpOrder, ArpRate, ArpSettings, MAX_ARP_OCTAVES, MAX_ARP_SWING, arpeggiate,
};
pub use automation::{Automation, AutomationLane, Param, ParamEvent, interpolate};
pub use buses::{MAX_BUS_CHAIN, bus_links_fit};
pub use clip::AudioClip;
pub use control::{
    BEND_SEMITONES, ControlEvent, ControlPoint, ControlValues, Controller, controls_at_rest,
};
pub use disk::SampleSource;
pub use drums::Drum;
pub use engine::{
    AudioProcessor, Command, CommandQueueFull, EngineHandle, MAX_BUSES, MAX_TRACKS,
    MIN_LOOP_FRAMES, Strip, TransportSnapshot, create_engine, create_engine_with,
};
pub use limiter::{CEILING_RANGE, Limiter, LimiterSettings};
pub use live::LiveInput;
pub use loudness::{Loudness, LoudnessHistory};
pub use meter::{MeterFrame, StereoPeak};
pub use monitor::{MonitorInput, MonitorSource, monitor};
pub use offline::{render_offline, render_range};
pub use playlist::{Playlist, Region, fade_curve};
pub use plugin::{
    Events, MAX_BLOCK, MAX_PLUGIN_LATENCY, MAX_PLUGINS, NoteEvent, PlayState, Plugin,
};
pub use preview::Preview;
pub use sampler::{Bank, Envelope, SampleLoop, Zone};
pub use side::SideOutputs;
pub use space::Space;
pub use team::Helpers;
pub use tempo::{
    DEFAULT_TEMPO, GridLine, LineKind, MAX_TEMPO, MAX_TEMPO_MARKS, MIN_TEMPO, MusicalPosition,
    Section, Signature, TempoMap, TempoMark,
};
pub use true_peak::TruePeakMeter;
pub use volume::VolumeLine;
