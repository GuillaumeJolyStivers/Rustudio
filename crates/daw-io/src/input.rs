//! Entrée audio : niveau et écoute en continu, et capture vers une file sans
//! verrou pendant une prise.

use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use assert_no_alloc::assert_no_alloc;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{Device, FromSample, SizedSample, Stream, StreamConfig};
use daw_core::{MonitorInput, MonitorSource, monitor};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::devices::{AudioChoice, InputChannels, buffer_size, channel_range, input_device};
use crate::output::AudioOutput;
use crate::stream::{Status, StreamError, StreamFault, StreamInfo, for_format, nanos};
use crate::take::{Take, TakeSource};

/// Réserve si le disque se bloque.
const BUFFER_SECONDS: usize = 5;
const PACKET_CAPACITY: usize = 16_384;

/// Son gardé pour l'accordeur. Pleine, la file en perd : il mesurera la suite.
const TUNER_SAMPLES: usize = 16_384;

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
    /// Tous les canaux du périphérique, entrelacés.
    pub samples: Consumer<f32>,
}

struct Shared {
    /// Une prise est en cours : le callback remplit les files.
    capturing: Arc<AtomicBool>,
    /// Crête de chaque canal depuis le dernier relevé.
    peaks: Box<[AtomicU32]>,
    /// Canaux écoutés : le premier, et le dernier dans les 16 bits du haut.
    monitored: AtomicU32,
    /// L'accordeur est ouvert.
    tuning: AtomicBool,
}

impl Shared {
    fn new(channels: u16) -> Self {
        Self {
            capturing: Arc::default(),
            peaks: (0..channels).map(|_| AtomicU32::new(0)).collect(),
            monitored: AtomicU32::new(0),
            tuning: AtomicBool::new(false),
        }
    }

    fn monitor(&self, channels: Range<usize>) {
        let packed = channels.start | (channels.end - 1) << 16;
        self.monitored.store(packed as u32, Ordering::Relaxed);
    }

    /// Gauche et droite ; le même canal deux fois s'écoute au centre.
    fn monitored(&self) -> [usize; 2] {
        let packed = self.monitored.load(Ordering::Relaxed);
        [packed & 0xffff, packed >> 16].map(|channel| channel as usize)
    }
}

/// Flux d'entrée actif. Le détruire libère le micro.
pub struct AudioInput {
    _stream: Stream,
    info: StreamInfo,
    status: Arc<Status>,
    shared: Arc<Shared>,
    /// Jamais verrouillé par le callback, qui n'a que l'autre bout des files.
    feed: Arc<Mutex<Feed>>,
    /// Ce que l'accordeur écoute.
    tuned: Consumer<f32>,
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
        let status = Arc::new(Status::default());
        let shared = Arc::new(Shared::new(config.channels.max(1)));
        shared.monitor(channel_range(choice.channels, config.channels));
        let (listener, source) = monitor(config.sample_rate, engine_rate);
        let (capture, feed, tuned) = Capture::new(&config, listener, Arc::clone(&shared));
        let build = for_format!(format, build_stream);
        let stream = build(&device, config, capture, Arc::clone(&status))?;
        stream.play()?;
        let input = Self {
            _stream: stream,
            info,
            status,
            shared,
            feed: Arc::new(Mutex::new(feed)),
            tuned,
        };
        Ok((input, source))
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Canaux que ce choix désigne sur ce périphérique, à partir de 0.
    pub fn channels(&self, choice: Option<InputChannels>) -> Range<usize> {
        channel_range(choice, self.info.channels)
    }

    /// Canaux à faire entendre.
    pub fn monitor(&self, choice: Option<InputChannels>) {
        self.shared.monitor(self.channels(choice));
    }

    /// Son des canaux écoutés, réunis, depuis le dernier appel. Le premier appel met
    /// l'accordeur en marche, `listen` à faux l'arrête.
    pub fn tuned(&mut self, listen: bool) -> impl Iterator<Item = f32> {
        self.shared.tuning.store(listen, Ordering::Relaxed);
        std::iter::from_fn(|| self.tuned.pop().ok())
    }

    pub fn fault(&self) -> Option<StreamFault> {
        self.status.fault()
    }

    /// Crête de chaque canal depuis le dernier appel.
    pub fn take_peaks(&self) -> Vec<f32> {
        let peaks = self.shared.peaks.iter();
        peaks
            .map(|peak| f32::from_bits(peak.swap(0, Ordering::Relaxed)))
            .collect()
    }

    /// Commence une prise dans de nouveaux fichiers WAV, chacun avec les canaux qu'il
    /// garde. `output` date la lecture, pour savoir où la prise retombe. `looped` :
    /// durée de la boucle lue pendant la prise, en échantillons de la sortie.
    /// `on_finished` est appelé quand le résultat est prêt.
    pub fn start_take(
        &self,
        output: &AudioOutput,
        files: Vec<(PathBuf, Range<usize>)>,
        looped: Option<u64>,
        on_finished: impl FnOnce() + Send + 'static,
    ) -> Result<Take, String> {
        Take::start(
            files,
            TakeSource {
                feed: Arc::clone(&self.feed),
                capturing: Arc::clone(&self.shared.capturing),
                anchors: Arc::clone(&output.anchors),
                channels: usize::from(self.info.channels.max(1)),
                input_rate: self.info.sample_rate,
                output_rate: output.info().sample_rate,
                looped,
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
    tuned: Producer<f32>,
    listener: MonitorInput,
    shared: Arc<Shared>,
    channels: usize,
}

impl Capture {
    fn new(
        config: &StreamConfig,
        listener: MonitorInput,
        shared: Arc<Shared>,
    ) -> (Self, Feed, Consumer<f32>) {
        let channels = usize::from(config.channels.max(1));
        let capacity = config.sample_rate as usize * channels * BUFFER_SECONDS;
        let (sample_tx, sample_rx) = RingBuffer::new(capacity);
        let (packet_tx, packet_rx) = RingBuffer::new(PACKET_CAPACITY);
        let (tuned_tx, tuned_rx) = RingBuffer::new(TUNER_SAMPLES);
        let capture = Self {
            packets: packet_tx,
            samples: sample_tx,
            tuned: tuned_tx,
            listener,
            shared,
            channels,
        };
        let feed = Feed {
            packets: packet_rx,
            samples: sample_rx,
        };
        (capture, feed, tuned_rx)
    }

    /// Corps du callback audio.
    fn receive<T: SizedSample>(&mut self, data: &[T], captured: u64)
    where
        f32: FromSample<T>,
    {
        let frames = data.len() / self.channels;
        for (channel, shared) in self.shared.peaks.iter().enumerate() {
            let samples = data.iter().skip(channel).step_by(self.channels);
            let peak = samples.fold(0.0_f32, |peak, sample| {
                peak.max(f32::from_sample_(*sample).abs())
            });
            // Entre flottants positifs, l'ordre des bits est celui des valeurs.
            shared.fetch_max(peak.to_bits(), Ordering::Relaxed);
        }

        let monitored = self.shared.monitored();
        self.listener
            .push(data.chunks_exact(self.channels).map(|frame| {
                monitored.map(|index| {
                    let sample = frame.get(index);
                    sample.map_or(0.0, |sample| f32::from_sample_(*sample))
                })
            }));

        if self.shared.tuning.load(Ordering::Relaxed) {
            for frame in data.chunks_exact(self.channels) {
                let heard = monitored.map(|index| {
                    let sample = frame.get(index);
                    sample.map_or(0.0, |sample| f32::from_sample_(*sample))
                });
                if self.tuned.push(0.5 * (heard[0] + heard[1])).is_err() {
                    break;
                }
            }
        }

        if !self.shared.capturing.load(Ordering::Acquire) || self.packets.is_full() {
            return;
        }
        // Tout le tampon ou rien : s'il manque de la place, la date du tampon
        // suivant révélera le trou.
        if let Ok(chunk) = self.samples.write_chunk_uninit(frames * self.channels) {
            chunk.fill_from_iter(data.iter().map(|sample| f32::from_sample_(*sample)));
            let _ = self.packets.push(Packet { captured, frames });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capture(channels: u16) -> (Capture, Feed, Arc<Shared>) {
        let config = StreamConfig {
            channels,
            sample_rate: 100,
            buffer_size: cpal::BufferSize::Default,
        };
        let shared = Arc::new(Shared::new(channels));
        let (listener, _) = monitor(100, 100);
        let (capture, feed, _) = Capture::new(&config, listener, Arc::clone(&shared));
        (capture, feed, shared)
    }

    #[test]
    fn keeps_every_channel_but_only_while_capturing() {
        let (mut capture, mut feed, shared) = capture(3);
        let data = [16_384_i16, -8_192, 0, 0, 0, -16_384];
        capture.receive(&data, 5);
        assert!(feed.packets.pop().is_err());
        let peaks: Vec<f32> = shared
            .peaks
            .iter()
            .map(|peak| f32::from_bits(peak.load(Ordering::Relaxed)))
            .collect();
        assert_eq!(peaks, [0.5, 0.25, 0.5]);

        shared.capturing.store(true, Ordering::Release);
        capture.receive(&data, 7);
        let packet = feed.packets.pop().unwrap();
        assert_eq!((packet.captured, packet.frames), (7, 2));
        let samples: Vec<f32> = std::iter::from_fn(|| feed.samples.pop().ok()).collect();
        assert_eq!(samples, [0.5, -0.25, 0.0, 0.0, 0.0, -0.5]);
    }

    #[test]
    fn listens_to_one_channel_in_the_middle_or_to_a_pair() {
        let shared = Shared::new(32);
        assert_eq!(shared.monitored(), [0, 0]);
        shared.monitor(3..4);
        assert_eq!(shared.monitored(), [3, 3]);
        shared.monitor(30..32);
        assert_eq!(shared.monitored(), [30, 31]);
    }

    #[test]
    fn the_tuner_hears_the_listened_channels_only_when_open() {
        let (mut capture, _feed, shared) = capture(3);
        let (tuned, mut heard) = RingBuffer::new(3);
        capture.tuned = tuned;
        shared.monitor(1..3);
        let data = [0.9_f32, 0.5, 0.25, 0.9, -0.5, 0.5];
        capture.receive(&data, 0);
        assert!(heard.pop().is_err());
        shared.tuning.store(true, Ordering::Relaxed);
        // File pleine : le reste est perdu, sans attente.
        capture.receive(&data, 1);
        capture.receive(&data, 2);
        let heard: Vec<f32> = std::iter::from_fn(|| heard.pop().ok()).collect();
        assert_eq!(heard, [0.375, 0.0, 0.375]);
    }

    #[test]
    fn a_stalled_disk_drops_whole_buffers() {
        let (mut capture, mut feed, shared) = capture(1);
        shared.capturing.store(true, Ordering::Release);
        // 500 échantillons de réserve : 4 tampons de 120 tiennent, pas le 5e.
        for index in 0..6 {
            capture.receive(&[0.1_f32; 120], index);
        }
        assert_eq!((feed.packets.slots(), feed.samples.slots()), (4, 480));
        assert!(feed.packets.pop().is_ok());
    }
}
