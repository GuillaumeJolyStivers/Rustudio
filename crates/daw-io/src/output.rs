//! Sortie audio, via cpal.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use assert_no_alloc::assert_no_alloc;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{FromSample, SizedSample, Stream, StreamConfig};
use daw_core::{AudioProcessor, EngineHandle, Helpers, create_engine_with};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::devices::{DeviceRef, buffer_size, output_device};
use crate::midi_out::Hearing;
use crate::play_clock::{PlayClock, Tick};
use crate::stream::{
    Status, StreamError, StreamFault, StreamInfo, for_format, frames_to_nanos, nanos,
};
use crate::take::Anchor;

/// Taille des tampons intermédiaires. Un callback plus grand est traité en
/// plusieurs passes : le pilote peut demander n'importe quelle taille.
const SCRATCH_FRAMES: usize = 1024;
/// Plusieurs secondes de callbacks, le temps qu'un disque lent réponde.
const ANCHOR_CAPACITY: usize = 8192;

/// Travail d'un thread qui aide celui du son, à la même priorité que lui.
fn help(work: &mut dyn FnMut()) {
    // Durée habituelle d'un tampon ; elle règle la priorité sous macOS et Linux.
    let priority = audio_thread_priority::promote_current_thread_to_real_time(480, 48_000);
    assert_no_alloc(work);
    if let Ok(priority) = priority {
        // Le thread se termine : un échec est sans effet.
        let _ = audio_thread_priority::demote_current_thread_from_real_time(priority);
    }
}

/// Flux de sortie actif. Le détruire arrête le son.
pub struct AudioOutput {
    stream: Stream,
    info: StreamInfo,
    status: Arc<Status>,
    /// Lu seulement par le thread d'écriture d'une prise. Le callback n'a que
    /// l'autre bout de la file : il ne touche jamais ce verrou.
    pub(crate) anchors: Arc<Mutex<Consumer<Anchor>>>,
    /// Les mêmes repères, pour les claviers : les deux peuvent enregistrer ensemble.
    pub(crate) note_anchors: Arc<Mutex<Consumer<Anchor>>>,
    /// Pour les sorties MIDI et l'automation enregistrée.
    hearings: Vec<PlayClock>,
}

impl AudioOutput {
    /// Ouvre ce périphérique, ou celui du système, et démarre un moteur à son taux
    /// natif. `buffer` : taille de tampon souhaitée, en échantillons.
    pub fn open(
        device: Option<&DeviceRef>,
        buffer: Option<u32>,
    ) -> Result<(Self, EngineHandle), StreamError> {
        let device = output_device(device)?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = StreamConfig {
            buffer_size: buffer_size(buffer, supported.buffer_size()),
            ..supported.config()
        };
        let info = StreamInfo::new(&device, &config, format);

        let (handle, processor) = create_engine_with(config.sample_rate, Helpers::available(help));
        let status = Arc::new(Status::default());
        let (anchor_tx, anchor_rx) = RingBuffer::new(ANCHOR_CAPACITY);
        let (note_tx, note_rx) = RingBuffer::new(ANCHOR_CAPACITY);
        let (ticks, hearings) = (0..2)
            .map(|_| {
                let (feed, ticks) = RingBuffer::new(ANCHOR_CAPACITY);
                (feed, PlayClock::new(ticks, config.sample_rate))
            })
            .unzip::<_, _, Vec<_>, Vec<_>>();
        let feeds = Feeds {
            anchors: [anchor_tx, note_tx],
            ticks: ticks.into_boxed_slice(),
        };
        let build = for_format!(format, build_stream);
        let stream = build(&device, config, processor, feeds, Arc::clone(&status))?;
        stream.play()?;

        Ok((
            Self {
                stream,
                info,
                status,
                anchors: Arc::new(Mutex::new(anchor_rx)),
                note_anchors: Arc::new(Mutex::new(note_rx)),
                hearings,
            },
            handle,
        ))
    }

    pub fn info(&self) -> &StreamInfo {
        &self.info
    }

    /// Date actuelle sur l'horloge des repères de lecture.
    pub(crate) fn now(&self) -> u64 {
        nanos(self.stream.now())
    }

    /// De quoi savoir quelle position s'entend. Il y en a deux.
    pub fn take_hearing(&mut self) -> Option<Hearing> {
        let clock = (Instant::now(), self.now());
        self.hearings.pop().map(|play| Hearing::new(play, clock))
    }

    pub fn fault(&self) -> Option<StreamFault> {
        self.status.fault()
    }

    /// Nombre de coupures (tampon livré trop tard) signalées par le pilote.
    pub fn xruns(&self) -> u32 {
        self.status.xruns()
    }
}

/// Files où le callback date ses tampons.
struct Feeds {
    anchors: [Producer<Anchor>; 2],
    ticks: Box<[Producer<Tick>]>,
}

fn build_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    processor: AudioProcessor,
    mut feeds: Feeds,
    status: Arc<Status>,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels.max(1));
    let sample_rate = config.sample_rate;
    let mut renderer = Renderer::new(processor, channels);
    device.build_output_stream(
        config,
        // En debug, toute allocation ou libération ici abandonne le processus.
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            assert_no_alloc(|| {
                renderer.render(data);
                if let Some(position) = renderer.processor.playing_position() {
                    let frames = (data.len() / channels) as u64;
                    let heard =
                        nanos(info.timestamp().playback) + frames_to_nanos(frames, sample_rate);
                    // File pleine : aucune prise en cours ne la lit.
                    for feed in &mut feeds.anchors {
                        let _ = feed.push(Anchor { heard, position });
                    }
                    for feed in &mut feeds.ticks {
                        let _ = feed.push(Tick {
                            heard,
                            position,
                            frames,
                        });
                    }
                }
            });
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
    use daw_core::create_engine;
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
}
