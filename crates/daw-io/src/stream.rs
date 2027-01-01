//! Ce que les flux d'entrée et de sortie ont en commun.

use daw_core::{tr, trf};
use std::fmt;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use cpal::traits::DeviceTrait;
use cpal::{Device, ErrorKind, SampleFormat, StreamConfig, StreamInstant};

#[derive(Debug)]
pub enum StreamError {
    NoOutput,
    NoInput,
    /// Le périphérique choisi, nommé ici, n'est pas branché.
    Missing(String),
    UnsupportedFormat(SampleFormat),
    Backend(cpal::Error),
}

impl fmt::Display for StreamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoOutput => f.write_str(tr!(
                "aucun périphérique de sortie audio",
                "no audio output device"
            )),
            Self::NoInput => f.write_str(tr!(
                "aucune entrée audio (micro ou interface)",
                "no audio input (microphone or interface)"
            )),
            Self::Missing(name) => write!(
                f,
                "{}",
                trf!("« {name} » n'est pas branché", "“{name}” is not plugged in")
            ),
            Self::UnsupportedFormat(format) => {
                write!(
                    f,
                    "{}",
                    trf!(
                        "format d'échantillon non pris en charge : {format}",
                        "unsupported sample format: {format}"
                    )
                )
            }
            Self::Backend(error) => write!(
                f,
                "{}",
                trf!(
                    "erreur du pilote audio : {error}",
                    "audio driver error: {error}"
                )
            ),
        }
    }
}

impl std::error::Error for StreamError {}

impl From<cpal::Error> for StreamError {
    fn from(error: cpal::Error) -> Self {
        Self::Backend(error)
    }
}

#[derive(Debug, Clone)]
pub struct StreamInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: String,
}

/// Panne après laquelle le flux doit être recréé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum StreamFault {
    DeviceLost = 1,
    Failed = 2,
}

impl fmt::Display for StreamFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceLost => tr!(
                "le périphérique audio a été déconnecté ou reconfiguré",
                "the audio device was unplugged or reconfigured"
            ),
            Self::Failed => tr!("le flux audio s'est interrompu", "the audio stream stopped"),
        })
    }
}

/// État du flux. cpal peut signaler ses erreurs depuis le thread audio : elles
/// sont donc réduites à des atomiques, sans formatage ni journalisation.
#[derive(Default)]
pub(crate) struct Status {
    fault: AtomicU8,
    xruns: AtomicU32,
}

impl Status {
    pub fn record(&self, kind: ErrorKind) {
        let fault = match kind {
            ErrorKind::Xrun => {
                self.xruns.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // Le flux continue : nouveau périphérique suivi, ou priorité refusée.
            ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => return,
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => StreamFault::DeviceLost,
            _ => StreamFault::Failed,
        };
        self.fault.store(fault as u8, Ordering::Relaxed);
    }

    pub fn fault(&self) -> Option<StreamFault> {
        match self.fault.load(Ordering::Relaxed) {
            0 => None,
            code if code == StreamFault::DeviceLost as u8 => Some(StreamFault::DeviceLost),
            _ => Some(StreamFault::Failed),
        }
    }

    pub fn xruns(&self) -> u32 {
        self.xruns.load(Ordering::Relaxed)
    }
}

impl StreamInfo {
    pub(crate) fn new(device: &Device, config: &StreamConfig, format: SampleFormat) -> Self {
        Self {
            device: device.description().map_or_else(
                |_| tr!("Périphérique audio", "Audio device").into(),
                |d| d.name().to_owned(),
            ),
            sample_rate: config.sample_rate,
            channels: config.channels,
            format: format.to_string(),
        }
    }
}

/// Date en nanosecondes, sur l'horloge commune à tous les flux.
pub(crate) fn nanos(instant: StreamInstant) -> u64 {
    instant.as_nanos() as u64
}

/// Durée de `frames` échantillons, en nanosecondes.
pub(crate) fn frames_to_nanos(frames: u64, sample_rate: u32) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(sample_rate.max(1))) as u64
}

/// Appelle `$build::<T>` pour le type correspondant au format.
macro_rules! for_format {
    ($format:expr, $build:ident) => {
        match $format {
            cpal::SampleFormat::I8 => $build::<i8>,
            cpal::SampleFormat::I16 => $build::<i16>,
            cpal::SampleFormat::I24 => $build::<cpal::I24>,
            cpal::SampleFormat::I32 => $build::<i32>,
            cpal::SampleFormat::I64 => $build::<i64>,
            cpal::SampleFormat::U8 => $build::<u8>,
            cpal::SampleFormat::U16 => $build::<u16>,
            cpal::SampleFormat::U32 => $build::<u32>,
            cpal::SampleFormat::U64 => $build::<u64>,
            cpal::SampleFormat::F32 => $build::<f32>,
            cpal::SampleFormat::F64 => $build::<f64>,
            other => return Err(crate::stream::StreamError::UnsupportedFormat(other)),
        }
    };
}
pub(crate) use for_format;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_separates_glitches_from_faults() {
        let status = Status::default();
        status.record(ErrorKind::Xrun);
        status.record(ErrorKind::DeviceChanged);
        assert_eq!((status.xruns(), status.fault()), (1, None));
        status.record(ErrorKind::DeviceNotAvailable);
        assert_eq!(status.fault(), Some(StreamFault::DeviceLost));
    }
}
