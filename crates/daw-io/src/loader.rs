//! Chargement d'un fichier audio, en mémoire ou sur le disque selon sa durée.
//! Bloquant : à appeler depuis un thread de travail, jamais depuis l'audio.

use std::fmt;
use std::fs::File;
use std::io::ErrorKind as IoErrorKind;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use daw_core::{AudioClip, SampleSource};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{Fft, FixedSync, Indexing, Resampler};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::source::{CacheWriter, WavSource};

const RESAMPLER_CHUNK: usize = 1024;
const SCAN_FRAMES: usize = 65_536;
/// Au-delà, l'audio reste sur le disque.
const MEMORY_SECONDS: usize = 30;

#[derive(Debug)]
pub enum LoadError {
    Open(std::io::Error),
    Decode(SymphoniaError),
    NoAudio,
    /// Le taux d'échantillonnage change en cours de fichier.
    VariableRate,
    Resample(String),
    /// Lecture du fichier d'origine.
    Read(std::io::Error),
    /// Écriture du fichier temporaire.
    Cache(std::io::Error),
    Cancelled,
}

impl LoadError {
    fn resample(error: impl fmt::Display) -> Self {
        Self::Resample(error.to_string())
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open(error) => write!(f, "ouverture impossible : {error}"),
            Self::Decode(error) => write!(f, "décodage impossible : {error}"),
            Self::NoAudio => f.write_str("le fichier ne contient aucun audio exploitable"),
            Self::VariableRate => {
                f.write_str("le taux d'échantillonnage change en cours de fichier")
            }
            Self::Resample(error) => write!(f, "rééchantillonnage impossible : {error}"),
            Self::Read(error) => write!(f, "lecture impossible : {error}"),
            Self::Cache(error) => write!(f, "fichier temporaire impossible à écrire : {error}"),
            Self::Cancelled => f.write_str("chargement abandonné"),
        }
    }
}

impl std::error::Error for LoadError {}

impl From<SymphoniaError> for LoadError {
    fn from(error: SymphoniaError) -> Self {
        Self::Decode(error)
    }
}

/// Reçoit tout l'audio dans l'ordre, au taux du moteur : gauche et droite. Répondre
/// `Break` abandonne le chargement.
pub type Observer<'a> = &'a mut dyn FnMut(&[f32], &[f32]) -> ControlFlow<()>;

/// Prépare `path` au taux du moteur.
///
/// Un fichier court est gardé en mémoire. Un long reste sur le disque : tel quel
/// si c'est un WAV au bon taux, sinon décodé dans un fichier temporaire. Au-delà de
/// deux canaux, seuls les deux premiers (avant gauche et avant droit) sont
/// conservés.
pub fn load_clip(path: &Path, target_rate: u32, observe: Observer) -> Result<AudioClip, LoadError> {
    let limit = target_rate as usize * MEMORY_SECONDS;
    if let Some(wav) = WavSource::open(path).map_err(LoadError::Open)?
        && wav.sample_rate == target_rate
        && wav.frames > limit
    {
        return scan(wav, observe);
    }
    let mut converter = Converter {
        target_rate,
        resampler: None,
        sink: Sink {
            limit,
            memory: Vec::new(),
            disk: None,
            frames: 0,
            observe,
        },
    };
    decode(path, |channels, sample_rate| {
        converter.push(channels, sample_rate)
    })?;
    converter.finish()
}

/// Parcourt une fois un WAV qui restera à sa place.
fn scan(wav: WavSource, observe: Observer) -> Result<AudioClip, LoadError> {
    let (frames, channels) = (wav.frames, wav.channels);
    let mut samples = vec![0.0; SCAN_FRAMES * channels];
    let mut planes = vec![Vec::with_capacity(SCAN_FRAMES); channels];
    for from in (0..frames).step_by(SCAN_FRAMES) {
        let count = SCAN_FRAMES.min(frames - from);
        let samples = &mut samples[..count * channels];
        wav.read(from as u64, samples).map_err(LoadError::Read)?;
        for (index, plane) in planes.iter_mut().enumerate() {
            plane.clear();
            plane.extend(samples.iter().skip(index).step_by(channels));
        }
        if observe(&planes[0], &planes[channels - 1]).is_break() {
            return Err(LoadError::Cancelled);
        }
    }
    Ok(AudioClip::from_disk(Arc::new(wav), frames, channels))
}

/// Destination du décodage : la mémoire, puis le disque si le fichier est long.
struct Sink<'a> {
    limit: usize,
    memory: Vec<Vec<f32>>,
    disk: Option<CacheWriter>,
    frames: usize,
    observe: Observer<'a>,
}

impl Sink<'_> {
    /// Un ou deux canaux de même longueur.
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        let (Some(left), Some(right)) = (channels.first(), channels.last()) else {
            return Ok(());
        };
        if (self.observe)(left, right).is_break() {
            return Err(LoadError::Cancelled);
        }
        self.frames += left.len();
        if let Some(disk) = &mut self.disk {
            return disk.write(channels).map_err(LoadError::Cache);
        }
        self.memory.resize(channels.len(), Vec::new());
        for (memory, channel) in self.memory.iter_mut().zip(channels) {
            memory.extend_from_slice(channel);
        }
        if self.frames > self.limit {
            let mut disk = CacheWriter::create().map_err(LoadError::Cache)?;
            let memory: Vec<&[f32]> = self.memory.iter().map(Vec::as_slice).collect();
            disk.write(&memory).map_err(LoadError::Cache)?;
            self.disk = Some(disk);
            self.memory.iter_mut().for_each(|channel| {
                *channel = Vec::new();
            });
        }
        Ok(())
    }

    fn finish(self) -> Result<AudioClip, LoadError> {
        let count = self.memory.len();
        if let Some(disk) = self.disk {
            let source = disk.finish(count).map_err(LoadError::Cache)?;
            return Ok(AudioClip::from_disk(Arc::new(source), self.frames, count));
        }
        let mut channels = self.memory.into_iter();
        match (channels.next(), channels.next()) {
            (Some(left), Some(right)) => Ok(AudioClip::stereo(left, right)),
            (Some(mono), None) => Ok(AudioClip::mono(mono)),
            _ => Err(LoadError::NoAudio),
        }
    }
}

/// Amène l'audio décodé au taux du moteur, au fur et à mesure.
struct Converter<'a> {
    target_rate: u32,
    /// `None` : pas encore d'audio, ou déjà au bon taux.
    resampler: Option<StreamResampler>,
    sink: Sink<'a>,
}

impl Converter<'_> {
    fn push(&mut self, channels: &[&[f32]], sample_rate: u32) -> Result<(), LoadError> {
        if sample_rate == self.target_rate {
            return self.sink.push(channels);
        }
        let resampler = match &mut self.resampler {
            Some(resampler) => resampler,
            None => self.resampler.insert(StreamResampler::new(
                sample_rate,
                self.target_rate,
                channels.len(),
            )?),
        };
        resampler.push(channels, &mut self.sink)
    }

    fn finish(mut self) -> Result<AudioClip, LoadError> {
        if let Some(resampler) = self.resampler {
            resampler.finish(&mut self.sink)?;
        }
        self.sink.finish()
    }
}

struct StreamResampler {
    resampler: Fft<f32>,
    /// Taux d'entrée et de sortie.
    rates: (u32, u32),
    /// Entrée en attente d'un bloc complet.
    pending: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
    /// Retard du filtre restant à jeter : l'attaque du son reste à sa place.
    skip: usize,
    received: usize,
    written: usize,
}

impl StreamResampler {
    fn new(from: u32, to: u32, channels: usize) -> Result<Self, LoadError> {
        let resampler = Fft::<f32>::new(
            from as usize,
            to as usize,
            RESAMPLER_CHUNK,
            channels,
            FixedSync::Input,
        )
        .map_err(LoadError::resample)?;
        Ok(Self {
            pending: vec![Vec::new(); channels],
            output: vec![vec![0.0; resampler.output_frames_max()]; channels],
            skip: resampler.output_delay(),
            rates: (from, to),
            received: 0,
            written: 0,
            resampler,
        })
    }

    fn push(&mut self, channels: &[&[f32]], sink: &mut Sink) -> Result<(), LoadError> {
        for (pending, channel) in self.pending.iter_mut().zip(channels) {
            pending.extend_from_slice(channel);
        }
        self.received += channels.first().map_or(0, |channel| channel.len());
        self.process(sink, usize::MAX)
    }

    /// Longueur exacte du résultat, arrondie au-dessus.
    fn expected(&self) -> usize {
        let (from, to) = self.rates;
        (self.received as u64 * u64::from(to)).div_ceil(u64::from(from)) as usize
    }

    fn finish(mut self, sink: &mut Sink) -> Result<(), LoadError> {
        let total = self.expected();
        while self.written < total {
            // Du silence pousse dehors la fin du filtre.
            let chunk = self.resampler.input_frames_next();
            for pending in &mut self.pending {
                pending.resize(pending.len().max(1).next_multiple_of(chunk), 0.0);
            }
            self.process(sink, total)?;
        }
        Ok(())
    }

    /// Convertit les blocs complets, sans écrire au-delà de `total`.
    fn process(&mut self, sink: &mut Sink, total: usize) -> Result<(), LoadError> {
        let count = self.pending.len();
        let mut used = 0;
        loop {
            let chunk = self.resampler.input_frames_next();
            if self.pending[0].len() - used < chunk {
                break;
            }
            let indexing = Indexing {
                input_offset: used,
                output_offset: 0,
                active_channels_mask: None,
                partial_len: None,
            };
            let input = SequentialSliceOfVecs::new(&self.pending, count, self.pending[0].len())
                .map_err(LoadError::resample)?;
            let capacity = self.output[0].len();
            let mut output = SequentialSliceOfVecs::new_mut(&mut self.output, count, capacity)
                .map_err(LoadError::resample)?;
            let (_, produced) = self
                .resampler
                .process_into_buffer(&input, &mut output, Some(&indexing))
                .map_err(LoadError::resample)?;
            used += chunk;

            let from = self.skip.min(produced);
            self.skip -= from;
            let to = produced.min(from.saturating_add(total - self.written));
            let ready: Vec<&[f32]> = self.output.iter().map(|c| &c[from..to]).collect();
            sink.push(&ready)?;
            self.written += to - from;
        }
        for pending in &mut self.pending {
            pending.drain(..used);
        }
        Ok(())
    }
}

/// Décode `path` paquet par paquet. `push` reçoit un ou deux canaux et leur taux.
fn decode(
    path: &Path,
    mut push: impl FnMut(&[&[f32]], u32) -> Result<(), LoadError>,
) -> Result<(), LoadError> {
    let file = File::open(path).map_err(LoadError::Open)?;
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }

    let mut format = symphonia::default::get_probe().probe(
        &hint,
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(LoadError::NoAudio)?;
    let track_id = track.id;
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|parameters| parameters.audio())
        .ok_or(LoadError::NoAudio)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &AudioDecoderOptions::default())?;

    let (mut channels, mut sample_rate) = (0, 0);
    let mut planes: Vec<Vec<f32>> = Vec::new();

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // Fichier tronqué : on garde ce qui a été décodé.
            Err(SymphoniaError::IoError(error)) if error.kind() == IoErrorKind::UnexpectedEof => {
                break;
            }
            Err(error) => return Err(error.into()),
        };
        if packet.track_id != track_id {
            continue;
        }
        let buffer = match decoder.decode(&packet) {
            Ok(buffer) => buffer,
            // Paquet corrompu : le suivant peut être sain.
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(error) => return Err(error.into()),
        };
        if buffer.frames() == 0 {
            continue;
        }

        buffer.copy_to_vecs_planar(&mut planes);
        let Some(first) = planes.first() else {
            continue;
        };
        if channels == 0 {
            sample_rate = buffer.spec().rate();
            channels = planes.len().min(2);
        } else if sample_rate != buffer.spec().rate() {
            return Err(LoadError::VariableRate);
        }
        // Un MP3 peut contenir des trames mono dans un flux stéréo.
        let second = planes.get(1).unwrap_or(first);
        push(&[first.as_slice(), second][..channels], sample_rate)?;
    }

    if channels == 0 || sample_rate == 0 {
        return Err(LoadError::NoAudio);
    }
    Ok(())
}
