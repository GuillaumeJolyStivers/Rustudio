//! Sortie audio par défaut du système, via cpal.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use assert_no_alloc::assert_no_alloc;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, I24, SampleFormat, SizedSample, Stream, StreamConfig};
use daw_core::{AudioProcessor, EngineHandle, create_engine};

/// Taille des tampons intermédiaires. Un callback plus grand est traité en
/// plusieurs passes : le pilote peut demander n'importe quelle taille.
const SCRATCH_FRAMES: usize = 1024;

#[derive(Debug)]
pub enum OutputError {
    NoDevice,
    UnsupportedFormat(SampleFormat),
    Backend(cpal::Error),
}

impl fmt::Display for OutputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDevice => f.write_str("aucun périphérique de sortie audio"),
            Self::UnsupportedFormat(format) => {
                write!(f, "format d'échantillon non pris en charge : {format}")
            }
            Self::Backend(error) => write!(f, "erreur du pilote audio : {error}"),
        }
    }
}

impl std::error::Error for OutputError {}

impl From<cpal::Error> for OutputError {
    fn from(error: cpal::Error) -> Self {
        Self::Backend(error)
    }
}

#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub format: String,
}

/// Panne après laquelle le flux doit être recréé.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum OutputFault {
    DeviceLost = 1,
    Failed = 2,
}

impl fmt::Display for OutputFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceLost => "le périphérique audio a été déconnecté ou reconfiguré",
            Self::Failed => "le flux audio s'est interrompu",
        })
    }
}

/// État du flux. cpal peut signaler ses erreurs depuis le thread audio : elles
/// sont donc réduites à des atomiques, sans formatage ni journalisation.
#[derive(Default)]
struct Status {
    fault: AtomicU8,
    xruns: AtomicU32,
}

impl Status {
    fn record(&self, kind: ErrorKind) {
        let fault = match kind {
            ErrorKind::Xrun => {
                self.xruns.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // Le flux continue : nouveau périphérique suivi, ou priorité refusée.
            ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => return,
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => OutputFault::DeviceLost,
            _ => OutputFault::Failed,
        };
        self.fault.store(fault as u8, Ordering::Relaxed);
    }
}

/// Flux de sortie actif. Le détruire arrête le son.
pub struct AudioOutput {
    _stream: Stream,
    info: OutputInfo,
    status: Arc<Status>,
}

impl AudioOutput {
    /// Ouvre le périphérique par défaut et démarre un moteur à son taux natif.
    pub fn open_default() -> Result<(Self, EngineHandle), OutputError> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or(OutputError::NoDevice)?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let info = OutputInfo {
            device: device
                .description()
                .map_or_else(|_| "Sortie audio".into(), |d| d.name().to_owned()),
            sample_rate: config.sample_rate,
            channels: config.channels,
            format: format.to_string(),
        };

        let (handle, processor) = create_engine(config.sample_rate);
        let status = Arc::new(Status::default());
        let build = match format {
            SampleFormat::I8 => build_stream::<i8>,
            SampleFormat::I16 => build_stream::<i16>,
            SampleFormat::I24 => build_stream::<I24>,
            SampleFormat::I32 => build_stream::<i32>,
            SampleFormat::I64 => build_stream::<i64>,
            SampleFormat::U8 => build_stream::<u8>,
            SampleFormat::U16 => build_stream::<u16>,
            SampleFormat::U32 => build_stream::<u32>,
            SampleFormat::U64 => build_stream::<u64>,
            SampleFormat::F32 => build_stream::<f32>,
            SampleFormat::F64 => build_stream::<f64>,
            other => return Err(OutputError::UnsupportedFormat(other)),
        };
        let stream = build(&device, config, processor, Arc::clone(&status))?;
        stream.play()?;

        Ok((
            Self {
                _stream: stream,
                info,
                status,
            },
            handle,
        ))
    }

    pub fn info(&self) -> &OutputInfo {
        &self.info
    }

    pub fn fault(&self) -> Option<OutputFault> {
        match self.status.fault.load(Ordering::Relaxed) {
            0 => None,
            code if code == OutputFault::DeviceLost as u8 => Some(OutputFault::DeviceLost),
            _ => Some(OutputFault::Failed),
        }
    }

    /// Nombre de coupures (tampon livré trop tard) signalées par le pilote.
    pub fn xruns(&self) -> u32 {
        self.status.xruns.load(Ordering::Relaxed)
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    processor: AudioProcessor,
    status: Arc<Status>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let mut renderer = Renderer::new(processor, usize::from(config.channels));
    device.build_output_stream(
        config,
        // En debug, toute allocation ou libération ici abandonne le processus.
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            assert_no_alloc(|| renderer.render(data));
        },
        move |error: cpal::Error| status.record(error.kind()),
        None,
    )
}

/// Adapte le moteur stéréo au nombre de canaux et au format du périphérique.
struct Renderer {
    processor: AudioProcessor,
    channels: usize,
    left: Box<[f32]>,
    right: Box<[f32]>,
}

impl Renderer {
    fn new(processor: AudioProcessor, channels: usize) -> Self {
        Self {
            processor,
            channels: channels.max(1),
            left: vec![0.0; SCRATCH_FRAMES].into_boxed_slice(),
            right: vec![0.0; SCRATCH_FRAMES].into_boxed_slice(),
        }
    }

    /// Corps du callback audio.
    fn render<T: SizedSample + FromSample<f32>>(&mut self, data: &mut [T]) {
        for chunk in data.chunks_mut(SCRATCH_FRAMES * self.channels) {
            let frames = chunk.len() / self.channels;
            let left = &mut self.left[..frames];
            let right = &mut self.right[..frames];
            self.processor.process(left, right);

            let stereo = left.iter().zip(right.iter());
            for (frame, (left, right)) in chunk.chunks_mut(self.channels).zip(stereo) {
                match frame {
                    [mono] => *mono = to_device((left + right) * 0.5),
                    [out_left, out_right, others @ ..] => {
                        *out_left = to_device(*left);
                        *out_right = to_device(*right);
                        others.fill(T::EQUILIBRIUM);
                    }
                    [] => {}
                }
            }
        }
    }
}

/// Écrête à la pleine échelle puis convertit au format du périphérique.
#[inline]
fn to_device<T: FromSample<f32>>(sample: f32) -> T {
    T::from_sample_(sample.clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::{AudioClip, Command, Playlist};

    fn playing_renderer(channels: usize) -> (EngineHandle, Renderer) {
        let (mut handle, processor) = create_engine(48_000);
        let clip = AudioClip::stereo(vec![2.0; 100_000], vec![-0.5; 100_000]);
        handle
            .send(Command::SetPlaylist {
                track: 0,
                playlist: Some(Arc::new(Playlist::single(Arc::new(clip), 0))),
            })
            .unwrap();
        handle.send(Command::Play).unwrap();
        (handle, Renderer::new(processor, channels))
    }

    #[test]
    fn surround_keeps_front_channels_and_clips() {
        let (_handle, mut renderer) = playing_renderer(6);
        // Plus grand que les tampons intermédiaires.
        let mut data = vec![7_i16; 6 * 5_000];
        renderer.render(&mut data);
        let last = &data[data.len() - 6..];
        assert_eq!(last[0], i16::MAX);
        assert!((i32::from(last[1]) + 16_384).abs() < 8);
        assert_eq!(last[2..], [0; 4]);
    }

    #[test]
    fn mono_is_the_average_of_both_sides() {
        let (_handle, mut renderer) = playing_renderer(1);
        let mut data = vec![0.0_f32; 5_000];
        renderer.render(&mut data);
        assert!((data[4_999] - 0.75).abs() < 1.0e-3);
    }

    #[test]
    fn unsigned_silence_is_mid_scale() {
        let (_handle, processor) = create_engine(48_000);
        let mut data = vec![0_u16; 64];
        Renderer::new(processor, 2).render(&mut data);
        assert!(data.iter().all(|sample| *sample == 32_768));
    }

    #[test]
    fn status_separates_glitches_from_faults() {
        let status = Status::default();
        status.record(ErrorKind::Xrun);
        status.record(ErrorKind::DeviceChanged);
        assert_eq!(status.xruns.load(Ordering::Relaxed), 1);
        assert_eq!(status.fault.load(Ordering::Relaxed), 0);
        status.record(ErrorKind::DeviceNotAvailable);
        assert_eq!(
            status.fault.load(Ordering::Relaxed),
            OutputFault::DeviceLost as u8
        );
    }
}
