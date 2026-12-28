//! Entrée audio : niveau et écoute en continu, et capture vers une file sans
//! verrou pendant une prise.

use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use assert_no_alloc::assert_no_alloc;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, FromSample, SizedSample, Stream, StreamConfig};
use daw_core::{MonitorInput, MonitorSource, monitor};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::devices::{AudioChoice, buffer_size, channel_range, input_device};
use crate::output::AudioOutput;
use crate::stream::{Status, StreamError, StreamFault, StreamInfo, for_format, nanos};
use crate::take::{Take, TakeSource};

/// Réserve si le disque se bloque.
const BUFFER_SECONDS: usize = 5;
const PACKET_CAPACITY: usize = 16_384;

/// Tampon reçu du pilote.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Packet {
    /// Date de capture du premier échantillon, en nanosecondes.
    pub captured: u64,
    pub frames: usize,
}

/// Côté disque de la capture.
pub(crate) struct Feed {
    pub packets: Consumer<Packet>,
    /// Échantillons entrelacés.
    pub samples: Consumer<f32>,
}

#[derive(Default)]
struct Shared {
    /// Une prise est en cours : le callback remplit les files.
    capturing: Arc<AtomicBool>,
    /// Crêtes depuis le dernier relevé.
    peaks: [AtomicU32; 2],
}

/// Flux d'entrée actif. Le détruire libère le micro.
pub struct AudioInput {
    _stream: Stream,
    info: StreamInfo,
    status: Arc<Status>,
    shared: Arc<Shared>,
    /// Jamais verrouillé par le callback, qui n'a que l'autre bout des files.
    feed: Arc<Mutex<Feed>>,
    /// Canaux gardés parmi ceux du périphérique.
    channels: Range<usize>,
}

impl AudioInput {
    /// Ouvre l'entrée choisie à son format natif. Renvoie aussi de quoi l'écouter,
    /// à installer dans un moteur qui tourne à `engine_rate`.
    pub fn open(
        choice: &AudioChoice,
        engine_rate: u32,
    ) -> Result<(Self, Box<MonitorSource>), StreamError> {
        let device = input_device(choice.input.as_ref())?;
        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config = StreamConfig {
            buffer_size: buffer_size(choice.buffer, supported.buffer_size()),
            ..supported.config()
        };
        let info = StreamInfo::new(&device, &config, format);
        let channels = channel_range(choice.channels, config.channels);
        let status = Arc::new(Status::default());
        let shared = Arc::new(Shared::default());
        let (listener, source) = monitor(config.sample_rate, engine_rate);
        let (capture, feed) =
            Capture::new(&config, channels.clone(), listener, Arc::clone(&shared));
        let build = for_format!(format, build_stream);
        let stream = build(&device, config, capture, Arc::clone(&status))?;
        stream.play()?;
        let input = Self {
            _stream: stream,
            info,
            status,
            shared,
            feed: Arc::new(Mutex::new(feed)),
            channels,
        };
        Ok((input, source))
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Canaux gardés, à partir de 0.
    pub fn channels(&self) -> Range<usize> {
        self.channels.clone()
    }

    pub fn fault(&self) -> Option<StreamFault> {
        self.status.fault()
    }

    /// Crêtes gauche/droite depuis le dernier appel.
    pub fn take_peak(&self) -> [f32; 2] {
        let take = |peak: &AtomicU32| f32::from_bits(peak.swap(0, Ordering::Relaxed));
        [take(&self.shared.peaks[0]), take(&self.shared.peaks[1])]
    }

    /// Commence une prise dans un nouveau fichier WAV. `output` date la lecture,
    /// pour savoir où la prise retombe. `on_finished` est appelé quand le
    /// résultat est prêt.
    pub fn start_take(
        &self,
        output: &AudioOutput,
        path: &Path,
        on_finished: impl FnOnce() + Send + 'static,
    ) -> Result<Take, String> {
        Take::start(
            path,
            TakeSource {
                feed: Arc::clone(&self.feed),
                capturing: Arc::clone(&self.shared.capturing),
                anchors: Arc::clone(&output.anchors),
                channels: self.channels.len(),
                input_rate: self.info.sample_rate,
                output_rate: output.info().sample_rate,
            },
            on_finished,
        )
    }
}

fn build_stream<T>(
    device: &Device,
    config: StreamConfig,
    mut capture: Capture,
    status: Arc<Status>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            assert_no_alloc(|| capture.receive(data, nanos(info.timestamp().capture)));
        },
        move |error: cpal::Error| status.record(error.kind()),
        None,
    )
}

/// Côté temps réel de la capture.
struct Capture {
    packets: Producer<Packet>,
    samples: Producer<f32>,
    listener: MonitorInput,
    shared: Arc<Shared>,
    device_channels: usize,
    channels: Range<usize>,
}

impl Capture {
    fn new(
        config: &StreamConfig,
        channels: Range<usize>,
        listener: MonitorInput,
        shared: Arc<Shared>,
    ) -> (Self, Feed) {
        let capacity = config.sample_rate as usize * channels.len() * BUFFER_SECONDS;
        let (sample_tx, sample_rx) = RingBuffer::new(capacity);
        let (packet_tx, packet_rx) = RingBuffer::new(PACKET_CAPACITY);
        let capture = Self {
            packets: packet_tx,
            samples: sample_tx,
            listener,
            shared,
            device_channels: usize::from(config.channels.max(1)),
            channels,
        };
        let feed = Feed {
            packets: packet_rx,
            samples: sample_rx,
        };
        (capture, feed)
    }

    /// Corps du callback audio.
    fn receive<T: SizedSample>(&mut self, data: &[T], captured: u64)
    where
        f32: FromSample<T>,
    {
        let channels = self.channels.clone();
        let frames = data.len() / self.device_channels;
        let mut peaks = [0.0_f32; 2];
        for frame in data.chunks_exact(self.device_channels) {
            for (peak, sample) in peaks.iter_mut().zip(&frame[channels.clone()]) {
                *peak = peak.max(f32::from_sample_(*sample).abs());
            }
        }
        if channels.len() == 1 {
            peaks[1] = peaks[0];
        }
        for (shared, peak) in self.shared.peaks.iter().zip(peaks) {
            // Entre flottants positifs, l'ordre des bits est celui des valeurs.
            shared.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }

        self.listener
            .push(data.chunks_exact(self.device_channels).map(|frame| {
                // Un seul canal s'écoute au centre.
                [channels.start, channels.end - 1].map(|index| f32::from_sample_(frame[index]))
            }));

        if !self.shared.capturing.load(Ordering::Acquire) || self.packets.is_full() {
            return;
        }
        // Tout le tampon ou rien : s'il manque de la place, la date du tampon
        // suivant révélera le trou.
        if let Ok(chunk) = self.samples.write_chunk_uninit(frames * channels.len()) {
            chunk.fill_from_iter(
                data.chunks_exact(self.device_channels)
                    .flat_map(|frame| &frame[channels.clone()])
                    .map(|sample| f32::from_sample_(*sample)),
            );
            let _ = self.packets.push(Packet { captured, frames });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(device_channels: u16, channels: Range<usize>) -> (Capture, Feed, Arc<Shared>) {
        let config = StreamConfig {
            channels: device_channels,
            sample_rate: 100,
            buffer_size: cpal::BufferSize::Default,
        };
        let shared = Arc::new(Shared::default());
        let (listener, _) = monitor(100, 100);
        let (capture, feed) = Capture::new(&config, channels, listener, Arc::clone(&shared));
        (capture, feed, shared)
    }

    #[test]
    fn keeps_two_channels_and_only_while_capturing() {
        let (mut capture, mut feed, shared) = capture(4, 0..2);
        let data = [16_384_i16, -8_192, 30_000, 30_000, 0, 0, 30_000, 30_000];
        capture.receive(&data, 5);
        assert!(feed.packets.pop().is_err());
        assert_eq!(f32::from_bits(shared.peaks[0].load(Ordering::Relaxed)), 0.5);
        assert_eq!(
            f32::from_bits(shared.peaks[1].load(Ordering::Relaxed)),
            0.25
        );

        shared.capturing.store(true, Ordering::Release);
        capture.receive(&data, 7);
        let packet = feed.packets.pop().unwrap();
        assert_eq!((packet.captured, packet.frames), (7, 2));
        let samples: Vec<f32> = std::iter::from_fn(|| feed.samples.pop().ok()).collect();
        assert_eq!(samples, [0.5, -0.25, 0.0, 0.0]);
    }

    #[test]
    fn records_only_the_chosen_channels() {
        let data = [0.1_f32, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        for (channels, expected) in [(2..4, &[0.3, 0.4, 0.7, 0.8][..]), (3..4, &[0.4, 0.8])] {
            let (mut capture, mut feed, shared) = capture(4, channels);
            shared.capturing.store(true, Ordering::Release);
            capture.receive(&data, 0);
            let samples: Vec<f32> = std::iter::from_fn(|| feed.samples.pop().ok()).collect();
            assert_eq!(samples, expected);
            assert_eq!(f32::from_bits(shared.peaks[1].load(Ordering::Relaxed)), 0.8);
        }
    }

    #[test]
    fn a_stalled_disk_drops_whole_buffers() {
        let (mut capture, mut feed, shared) = capture(1, 0..1);
        shared.capturing.store(true, Ordering::Release);
        // 500 échantillons de réserve : 4 tampons de 120 tiennent, pas le 5e.
        for index in 0..6 {
            capture.receive(&[0.1_f32; 120], index);
        }
        assert_eq!((feed.packets.slots(), feed.samples.slots()), (4, 480));
        assert!(feed.packets.pop().is_ok());
    }
}
