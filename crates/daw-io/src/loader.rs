//! Chargement d'un fichier audio, en mémoire ou sur le disque selon sa durée.
//! Bloquant : à appeler depuis un thread de travail, jamais depuis l'audio.

use daw_core::{tr, trf};
use std::fmt;
use std::fs::File;
use std::io::{self, ErrorKind as IoErrorKind};
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;

use daw_core::{AudioClip, SampleSource};
use rubato::audioadapter_buffers::direct::SequentialSliceOfVecs;
use rubato::{
    Async, Fft, FixedAsync, FixedSync, Indexing, Resampler, SincInterpolationParameters,
    WindowFunction,
};
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::source::{CacheWriter, WavSource};
use crate::stretch::{Shape, Stretcher};
use crate::tuning::Corrector;

const RESAMPLER_CHUNK: usize = 1024;
/// Longueur du filtre qui change la hauteur.
const PITCH_FILTER: usize = 128;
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
            Self::Open(error) => write!(
                f,
                "{}",
                trf!("ouverture impossible : {error}", "cannot open: {error}")
            ),
            Self::Decode(error) => write!(
                f,
                "{}",
                trf!("décodage impossible : {error}", "cannot decode: {error}")
            ),
            Self::NoAudio => f.write_str(tr!(
                "le fichier ne contient aucun audio exploitable",
                "the file contains no usable audio"
            )),
            Self::VariableRate => f.write_str(tr!(
                "le taux d'échantillonnage change en cours de fichier",
                "the sample rate changes partway through the file"
            )),
            Self::Resample(error) => write!(
                f,
                "{}",
                trf!(
                    "rééchantillonnage impossible : {error}",
                    "cannot resample: {error}"
                )
            ),
            Self::Read(error) => write!(
                f,
                "{}",
                trf!("lecture impossible : {error}", "cannot read: {error}")
            ),
            Self::Cache(error) => write!(
                f,
                "{}",
                trf!(
                    "fichier temporaire impossible à écrire : {error}",
                    "cannot write the temporary file: {error}"
                )
            ),
            Self::Cancelled => f.write_str(tr!("chargement abandonné", "loading cancelled")),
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
    load_shaped(path, target_rate, Shape::default(), observe)
}

/// Comme [`load_clip`], avec une autre durée ou une autre hauteur. Le fichier d'origine
/// n'est jamais modifié.
pub fn load_shaped(
    path: &Path,
    target_rate: u32,
    shape: Shape,
    observe: Observer,
) -> Result<AudioClip, LoadError> {
    let limit = target_rate as usize * MEMORY_SECONDS;
    if shape.is_plain()
        && let Some(wav) = WavSource::open(path).map_err(LoadError::Open)?
        && wav.sample_rate == target_rate
        && wav.frames > limit
    {
        return scan(wav, observe);
    }
    let mut converter = Converter::new(target_rate, &shape, limit, observe);
    decode(path, |channels, sample_rate| {
        converter.push(channels, sample_rate)
    })?;
    converter.finish()
}

/// Début d'un fichier, gardé en mémoire.
pub struct Excerpt {
    pub clip: AudioClip,
    /// Le fichier tient tout entier dans l'extrait.
    pub whole: bool,
}

/// Prépare au plus les `seconds` premières secondes de `path`, à la durée et à la
/// hauteur demandées.
pub fn load_excerpt(
    path: &Path,
    target_rate: u32,
    shape: Shape,
    seconds: f64,
    observe: Observer,
) -> Result<Excerpt, LoadError> {
    let mut converter = Converter::new(target_rate, &shape, usize::MAX, observe);
    let (mut received, mut whole) = (0, true);
    let decoded = decode(path, |channels, sample_rate| {
        let left = (seconds * f64::from(sample_rate)) as usize - received;
        let count = channels.first().map_or(0, |channel| channel.len());
        whole = count <= left;
        received += count.min(left);
        let kept: Vec<_> = channels.iter().map(|c| &c[..count.min(left)]).collect();
        converter.push(&kept, sample_rate)?;
        // Arrête le décodage : la suite ne sert pas.
        if whole {
            Ok(())
        } else {
            Err(LoadError::Cancelled)
        }
    });
    if whole {
        decoded?;
    }
    let clip = converter.finish()?;
    Ok(Excerpt { clip, whole })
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

/// Étape du traitement : reçoit un ou deux canaux de même longueur.
trait Stage {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError>;
}

/// Son gardé en mémoire, puis sur le disque s'il est long.
struct Store {
    limit: usize,
    memory: Vec<Vec<f32>>,
    disk: Option<CacheWriter>,
    frames: usize,
}

impl Store {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            memory: Vec::new(),
            disk: None,
            frames: 0,
        }
    }

    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        self.frames += channels.first().map_or(0, |channel| channel.len());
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

/// Destination du décodage.
struct Sink<'a> {
    store: Store,
    observe: Observer<'a>,
}

impl Stage for Sink<'_> {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        let (Some(left), Some(right)) = (channels.first(), channels.last()) else {
            return Ok(());
        };
        if (self.observe)(left, right).is_break() {
            return Err(LoadError::Cancelled);
        }
        self.store.push(channels)
    }
}

impl Sink<'_> {
    /// Un long calcul sans résultat doit pouvoir être abandonné aussi.
    fn check(&mut self) -> Result<(), LoadError> {
        if (self.observe)(&[], &[]).is_break() {
            return Err(LoadError::Cancelled);
        }
        Ok(())
    }
}

/// Retourne le son, si c'est demandé : il faut alors l'avoir reçu en entier.
struct Turner<'a> {
    store: Option<Store>,
    sink: Sink<'a>,
}

impl Stage for Turner<'_> {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        let Some(store) = &mut self.store else {
            return self.sink.push(channels);
        };
        self.sink.check()?;
        store.push(channels)
    }
}

impl<'a> Turner<'a> {
    fn finish(mut self) -> Result<Sink<'a>, LoadError> {
        if let Some(store) = self.store {
            let channels = store.memory.len();
            let clip = store.finish()?;
            let mut end = clip.frames();
            while end > 0 {
                let from = end.saturating_sub(SCAN_FRAMES);
                let (mut left, mut right) = match (clip.samples(), clip.read_disk(from..end)) {
                    (Some((left, right)), _) => {
                        (left[from..end].to_vec(), right[from..end].to_vec())
                    }
                    (None, Some(read)) => read.map_err(LoadError::Read)?,
                    (None, None) => return Err(LoadError::NoAudio),
                };
                left.reverse();
                right.reverse();
                self.sink.push(&[&left[..], &right[..]][..channels])?;
                end = from;
            }
        }
        Ok(self.sink)
    }
}

/// Donne au son sa durée et sa hauteur. Pour monter d'une octave, il est étiré du double
/// puis relu deux fois plus vite.
struct Shaper<'a> {
    shape: Shape,
    sample_rate: u32,
    /// Créés avec le premier bloc : il faut le nombre de canaux.
    tools: Option<(Stretcher, Option<StreamResampler>)>,
    /// Son étiré, à transmettre.
    ready: Vec<Vec<f32>>,
    received: usize,
    turner: Turner<'a>,
}

impl Stage for Shaper<'_> {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        if self.shape.keeps_time() {
            return self.turner.push(channels);
        }
        if self.tools.is_none() {
            let (count, pitch) = (channels.len(), self.shape.pitch());
            let changed = pitch != 1.0;
            let resampler = changed.then(|| StreamResampler::pitch(pitch, count));
            self.ready = vec![Vec::new(); count];
            self.tools = Some((
                Stretcher::of_shape(&self.shape, self.sample_rate, count),
                resampler.transpose()?,
            ));
        }
        if let Some((stretcher, _)) = &mut self.tools {
            stretcher.push(channels, &mut self.ready);
        }
        self.received += channels.first().map_or(0, |channel| channel.len());
        self.pass_on()
    }
}

impl<'a> Shaper<'a> {
    /// Transmet le son étiré, à la bonne hauteur.
    fn pass_on(&mut self) -> Result<(), LoadError> {
        let ready: Vec<&[f32]> = self.ready.iter().map(Vec::as_slice).collect();
        match &mut self.tools {
            _ if ready.first().is_none_or(|ready| ready.is_empty()) => {
                self.turner.sink.check()?;
            }
            Some((_, Some(resampler))) => resampler.push(&ready, &mut self.turner)?,
            _ => self.turner.push(&ready)?,
        }
        self.ready.iter_mut().for_each(Vec::clear);
        Ok(())
    }

    fn finish(mut self) -> Result<Turner<'a>, LoadError> {
        if let Some((stretcher, _)) = &mut self.tools {
            stretcher.finish(&mut self.ready);
            self.pass_on()?;
        }
        if let Some((_, Some(resampler))) = self.tools {
            let rate = f64::from(self.sample_rate);
            let total = (self.shape.lasting(self.received as f64 / rate) * rate).round() as usize;
            resampler.finish(total, &mut self.turner)?;
        }
        Ok(self.turner)
    }
}

/// Corrige les notes d'une voix, si c'est demandé.
struct Tuner<'a> {
    sample_rate: u32,
    /// Créé avec le premier bloc : il faut le nombre de canaux.
    corrector: Option<Corrector>,
    ready: Vec<Vec<f32>>,
    shaper: Shaper<'a>,
}

impl Stage for Tuner<'_> {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        let tuning = self.shaper.shape.tuning();
        if tuning.is_empty() {
            return self.shaper.push(channels);
        }
        let (rate, count) = (self.sample_rate, channels.len());
        let corrector = self
            .corrector
            .get_or_insert_with(|| Corrector::new(tuning, rate, count));
        self.ready.resize(count, Vec::new());
        corrector.push(channels, &mut self.ready);
        self.pass_on()
    }
}

impl<'a> Tuner<'a> {
    fn pass_on(&mut self) -> Result<(), LoadError> {
        let ready: Vec<&[f32]> = self.ready.iter().map(Vec::as_slice).collect();
        if ready.first().is_none_or(|ready| ready.is_empty()) {
            return self.shaper.turner.sink.check();
        }
        self.shaper.push(&ready)?;
        self.ready.iter_mut().for_each(Vec::clear);
        Ok(())
    }

    fn finish(mut self) -> Result<Shaper<'a>, LoadError> {
        if let Some(mut corrector) = self.corrector.take() {
            corrector.finish(&mut self.ready);
            self.pass_on()?;
        }
        Ok(self.shaper)
    }
}

/// Amène l'audio décodé au taux du moteur, au fur et à mesure.
struct Converter<'a> {
    target_rate: u32,
    /// `None` : pas encore d'audio, ou déjà au bon taux.
    resampler: Option<StreamResampler>,
    tuner: Tuner<'a>,
}

impl<'a> Converter<'a> {
    /// Au-delà de `limit` échantillons, le résultat va sur le disque.
    fn new(target_rate: u32, shape: &Shape, limit: usize, observe: Observer<'a>) -> Self {
        Self {
            target_rate,
            resampler: None,
            tuner: Tuner {
                sample_rate: target_rate,
                corrector: None,
                ready: Vec::new(),
                shaper: Shaper {
                    shape: shape.clone(),
                    sample_rate: target_rate,
                    tools: None,
                    ready: Vec::new(),
                    received: 0,
                    turner: Turner {
                        store: shape.is_reversed().then(|| Store::new(limit)),
                        sink: Sink {
                            store: Store::new(limit),
                            observe,
                        },
                    },
                },
            },
        }
    }

    fn push(&mut self, channels: &[&[f32]], sample_rate: u32) -> Result<(), LoadError> {
        if sample_rate == self.target_rate {
            return self.tuner.push(channels);
        }
        let resampler = match &mut self.resampler {
            Some(resampler) => resampler,
            None => self.resampler.insert(StreamResampler::new(
                sample_rate,
                self.target_rate,
                channels.len(),
            )?),
        };
        resampler.push(channels, &mut self.tuner)
    }

    fn finish(mut self) -> Result<AudioClip, LoadError> {
        if let Some(resampler) = self.resampler {
            let total = resampler.expected();
            resampler.finish(total, &mut self.tuner)?;
        }
        let shaper = self.tuner.finish()?;
        shaper.finish()?.finish()?.store.finish()
    }
}

struct StreamResampler {
    resampler: Box<dyn Resampler<f32>>,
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
        Ok(Self::with(Box::new(resampler), (from, to), channels))
    }

    /// Relit le son `pitch` fois plus vite, au même taux.
    fn pitch(pitch: f64, channels: usize) -> Result<Self, LoadError> {
        let filter =
            SincInterpolationParameters::new(PITCH_FILTER, WindowFunction::BlackmanHarris2);
        let resampler = Async::<f32>::new_sinc(
            1.0 / pitch,
            1.0,
            &filter,
            RESAMPLER_CHUNK,
            channels,
            FixedAsync::Input,
        )
        .map_err(LoadError::resample)?;
        Ok(Self::with(Box::new(resampler), (1, 1), channels))
    }

    fn with(resampler: Box<dyn Resampler<f32>>, rates: (u32, u32), channels: usize) -> Self {
        Self {
            pending: vec![Vec::new(); channels],
            output: vec![vec![0.0; resampler.output_frames_max()]; channels],
            skip: resampler.output_delay(),
            rates,
            received: 0,
            written: 0,
            resampler,
        }
    }

    fn push(&mut self, channels: &[&[f32]], sink: &mut dyn Stage) -> Result<(), LoadError> {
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

    /// Termine un résultat de `total` échantillons.
    fn finish(mut self, total: usize, sink: &mut dyn Stage) -> Result<(), LoadError> {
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
    fn process(&mut self, sink: &mut dyn Stage, total: usize) -> Result<(), LoadError> {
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

/// Transmet chaque morceau à une fonction.
struct Each<F>(F);

impl<F: FnMut(&[f32], &[f32]) -> io::Result<()>> Stage for Each<F> {
    fn push(&mut self, channels: &[&[f32]]) -> Result<(), LoadError> {
        match channels {
            [left, right] => (self.0)(left, right).map_err(LoadError::Cache),
            _ => Ok(()),
        }
    }
}

/// Change le taux d'un son stéréo. `read` ajoute un morceau aux deux canaux ; rien
/// d'ajouté : le son est fini.
pub(crate) fn resample(
    (from, to): (u32, u32),
    mut read: impl FnMut(&mut [Vec<f32>; 2]) -> Result<(), LoadError>,
    write: impl FnMut(&[f32], &[f32]) -> io::Result<()>,
) -> Result<(), LoadError> {
    let mut resampler = StreamResampler::new(from, to, 2)?;
    let mut sink = Each(write);
    let mut chunk = [Vec::new(), Vec::new()];
    loop {
        chunk.iter_mut().for_each(Vec::clear);
        read(&mut chunk)?;
        if chunk[0].is_empty() {
            break;
        }
        resampler.push(&[&chunk[0], &chunk[1]], &mut sink)?;
    }
    let total = resampler.expected();
    resampler.finish(total, &mut sink)
}

/// Décode `path` paquet par paquet. `push` reçoit un ou deux canaux et leur taux.
pub(crate) fn decode(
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
