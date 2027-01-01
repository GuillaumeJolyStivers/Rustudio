//! Écriture d'une prise sur disque et calcul de sa place sur la timeline.
//!
//! L'entrée et la sortie ont chacune leur latence et parfois leur propre horloge.
//! Les pilotes datent les deux flux sur une horloge commune : on en déduit quelle
//! position du projet était *entendue* quand chaque échantillon a été capté.

use daw_core::tr;
use std::fs::{File, OpenOptions};
use std::io::BufWriter;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use rtrb::Consumer;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

use crate::input::Feed;
use crate::stream::frames_to_nanos;

const BITS: u16 = 24;
const FULL_SCALE: f32 = ((1 << (BITS - 1)) - 1) as f32;
/// Un fichier WAV ne peut pas dépasser 4 Go.
const MAX_BYTES: u64 = 4_000_000_000;
const POLL: Duration = Duration::from_millis(10);
/// Ce qui sonnait à l'arrêt est encore dans les tampons du pilote.
const TAIL: Duration = Duration::from_millis(100);
/// L'en-tête est remis à jour régulièrement : après un plantage, le fichier
/// reste lisible jusqu'à cet instant.
const HEADER_INTERVAL: Duration = Duration::from_secs(2);
/// Écart de date à partir duquel des échantillons ont été perdus.
const GAP_NANOS: f64 = 8.0e6;

/// Tampons moyennés pour estimer le décalage à chaque bout de la prise.
const ALIGNMENT_WINDOW: usize = 100;
/// Dérive corrigée : entre 2 ms, limite de l'audible, et 0,1 %, au-delà de quoi
/// la mesure est fausse. Sous 30 s, elle est négligeable.
const MIN_DRIFT_SECONDS: f64 = 0.002;
const MAX_DRIFT_RATE: f64 = 0.001;
const MIN_DRIFT_SPAN: f64 = 30.0;
const RESAMPLER_CHUNK: usize = 1024;
const SINC_LENGTH: usize = 128;
/// Retard réel du filtre, mesuré : `output_delay()` se trompe d'un échantillon.
const SINC_DELAY: usize = SINC_LENGTH / 2 - 1;

/// Repère de lecture : `position` est entendue à la date `heard`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Anchor {
    pub heard: u64,
    pub position: u64,
}

/// Déplie les repères d'une boucle de `looped` échantillons : chaque passage suit
/// le précédent, au lieu de revenir en arrière.
pub(crate) fn unroll(anchors: &mut [Anchor], looped: Option<u64>, sample_rate: u32) {
    let Some(length) = looped.filter(|length| *length > 0) else {
        return;
    };
    let mut turns = 0;
    let mut last: Option<Anchor> = None;
    for anchor in anchors {
        if let Some(last) = last {
            let elapsed = (anchor.heard as f64 - last.heard as f64) / 1.0e9;
            let expected = last.position as f64 + elapsed * f64::from(sample_rate);
            // Le nombre de tours qui rend l'avance la plus plausible.
            let passed = (expected - anchor.position as f64) / length as f64;
            turns = turns.max(passed.round() as u64);
        }
        anchor.position += turns * length;
        last = Some(*anchor);
    }
}

pub(crate) struct TakeSource {
    pub feed: Arc<Mutex<Feed>>,
    pub capturing: Arc<AtomicBool>,
    pub anchors: Arc<Mutex<Consumer<Anchor>>>,
    /// Canaux entrelacés dans `feed`.
    pub channels: usize,
    pub input_rate: u32,
    pub output_rate: u32,
    /// Durée de la boucle lue pendant la prise, en échantillons de la sortie.
    pub looped: Option<u64>,
}

/// Prise terminée.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedTake {
    /// Un fichier par piste, dans l'ordre demandé. Tous ont la même place et la
    /// même durée, à l'échantillon près.
    pub paths: Vec<PathBuf>,
    /// Position sur la timeline du premier échantillon, en secondes ; négative
    /// si la capture a commencé avant le projet. `None` si les pilotes n'ont pas
    /// donné de quoi la calculer. Dans une boucle, les passages se suivent dans le
    /// fichier comme si la lecture n'était jamais revenue.
    pub start: Option<f64>,
    pub duration: f64,
    /// Durée perdue par le pilote ou le disque, remplacée par du silence.
    pub missing: f64,
    /// La prise a été interrompue par cette erreur ; ce qui précède est intact.
    pub interrupted: Option<String>,
}

/// Prise en cours. La détruire l'arrête.
pub struct Take {
    stop: Arc<AtomicBool>,
    receiving: Arc<AtomicBool>,
    result: Receiver<Result<RecordedTake, String>>,
}

impl Take {
    /// `files` : fichiers à créer et canaux que chacun garde.
    pub(crate) fn start(
        files: Vec<(PathBuf, Range<usize>)>,
        source: TakeSource,
        on_finished: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        {
            // Vide ce qui reste de la prise précédente.
            let busy = tr!(
                "la prise précédente n'est pas terminée",
                "the previous take is not finished"
            );
            let mut feed = source.feed.try_lock().map_err(|_| busy)?;
            let mut anchors = source.anchors.try_lock().map_err(|_| busy)?;
            while feed.packets.pop().is_ok() {}
            while feed.samples.pop().is_ok() {}
            while anchors.pop().is_ok() {}
        }
        let writer = TakeWriter::create(files, source.channels, source.input_rate)?;
        source.capturing.store(true, Ordering::Release);
        let stop = Arc::new(AtomicBool::new(false));
        let (sender, result) = channel();
        let receiving = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let receiving_flag = Arc::clone(&receiving);
        std::thread::spawn(move || {
            let take = record(writer, &source, &stop_flag, &receiving_flag);
            source.capturing.store(false, Ordering::Release);
            // Rend les files avant d'annoncer la fin.
            drop(source);
            let _ = sender.send(take);
            on_finished();
        });
        Ok(Self {
            stop,
            receiving,
            result,
        })
    }

    /// Vrai dès que le micro livre du son : un micro tout juste ouvert met un
    /// moment à démarrer, et la lecture doit l'attendre.
    pub fn is_receiving(&self) -> bool {
        self.receiving.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Résultat, une seule fois, quand le fichier est complet.
    pub fn poll(&self) -> Option<Result<RecordedTake, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(tr!(
                "l'écriture de la prise s'est arrêtée",
                "writing the take has stopped"
            )
            .to_owned())),
        }
    }
}

impl Drop for Take {
    fn drop(&mut self) {
        self.stop();
    }
}

fn record(
    mut writer: TakeWriter,
    source: &TakeSource,
    stop: &AtomicBool,
    receiving: &AtomicBool,
) -> Result<RecordedTake, String> {
    // Un verrou empoisonné ne protège ici que des files encore valides.
    let mut feed = source.feed.lock().unwrap_or_else(PoisonError::into_inner);
    let mut anchor_feed = source
        .anchors
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut anchors = Vec::new();
    let mut stopped_at: Option<Instant> = None;
    let mut last_header = Instant::now();
    let mut interrupted = None;
    loop {
        let finished = stopped_at.is_some_and(|instant| instant.elapsed() >= TAIL);
        if finished {
            source.capturing.store(false, Ordering::Release);
            // Laisse finir un callback déjà commencé.
            std::thread::sleep(POLL);
        }
        while let Ok(anchor) = anchor_feed.pop() {
            anchors.push(anchor);
        }
        if let Err(error) = writer.drain(&mut feed) {
            interrupted = Some(error);
        } else if last_header.elapsed() >= HEADER_INTERVAL {
            last_header = Instant::now();
            interrupted = writer.flush().err();
        }
        receiving.store(writer.frames > 0, Ordering::Relaxed);
        if finished || interrupted.is_some() {
            break;
        }
        if stopped_at.is_none() && stop.load(Ordering::Relaxed) {
            stopped_at = Some(Instant::now());
        }
        std::thread::sleep(POLL);
    }

    let frames = writer.frames;
    let missing = writer.missing as f64 / f64::from(source.input_rate);
    unroll(&mut anchors, source.looped, source.output_rate);
    let alignment = align(
        &writer.packets,
        &anchors,
        source.input_rate,
        source.output_rate,
    );
    let paths = writer.finalize()?;
    if frames == 0 {
        for path in &paths {
            let _ = std::fs::remove_file(path);
        }
        return Err(interrupted.unwrap_or_else(|| {
            tr!(
                "aucun son reçu de l'entrée audio",
                "no sound received from the audio input"
            )
            .to_owned()
        }));
    }
    let mut duration = frames as f64 / f64::from(source.input_rate);
    if let Some(alignment) = alignment
        && alignment.stretch != 1.0
    {
        for path in &paths {
            stretch_file(path, alignment.stretch)?;
        }
        duration *= alignment.stretch;
    }
    Ok(RecordedTake {
        paths,
        start: alignment.map(|alignment| alignment.start),
        duration,
        missing,
        interrupted,
    })
}

/// Fichier d'une piste.
struct TrackFile {
    path: PathBuf,
    wav: WavWriter<BufWriter<File>>,
    /// Canaux gardés parmi ceux de l'entrée.
    channels: Range<usize>,
}

impl TrackFile {
    fn create(path: PathBuf, channels: Range<usize>, sample_rate: u32) -> Result<Self, String> {
        // `create_new` : n'écrase jamais une prise existante.
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|error| error.to_string())?;
        let spec = wav_spec(channels.len(), sample_rate);
        let wav = WavWriter::new(BufWriter::new(file), spec).map_err(|error| error.to_string())?;
        Ok(Self {
            path,
            wav,
            channels,
        })
    }
}

/// Répartit l'entrée entre les fichiers des pistes, tous de même longueur.
struct TakeWriter {
    files: Vec<TrackFile>,
    /// Canaux de l'entrée.
    channels: usize,
    /// Tampon en cours de répartition.
    buffer: Vec<f32>,
    sample_rate: u32,
    frames: u64,
    missing: u64,
    /// Échantillon du fichier et date de capture de chaque tampon.
    packets: Vec<(u64, u64)>,
    /// Écart habituel entre la date annoncée et la date attendue, qui suit
    /// lentement la dérive de l'horloge.
    lateness: f64,
}

impl TakeWriter {
    /// Tous les fichiers, ou aucun.
    fn create(
        wanted: Vec<(PathBuf, Range<usize>)>,
        channels: usize,
        sample_rate: u32,
    ) -> Result<Self, String> {
        let mut files: Vec<TrackFile> = Vec::with_capacity(wanted.len());
        for (path, kept) in wanted {
            match TrackFile::create(path, kept, sample_rate) {
                Ok(file) => files.push(file),
                Err(error) => {
                    for TrackFile { path, wav, .. } in files {
                        drop(wav);
                        let _ = std::fs::remove_file(path);
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self {
            files,
            channels,
            buffer: Vec::new(),
            sample_rate,
            frames: 0,
            missing: 0,
            packets: Vec::new(),
            lateness: 0.0,
        })
    }

    fn drain(&mut self, feed: &mut Feed) -> Result<(), String> {
        while let Ok(packet) = feed.packets.pop() {
            self.fill_gap(packet.captured)?;
            self.packets.push((self.frames, packet.captured));
            let count = packet.frames * self.channels;
            let chunk = feed.samples.read_chunk(count).map_err(|_| {
                tr!("file de capture incohérente", "inconsistent recording file").to_owned()
            })?;
            let mut buffer = std::mem::take(&mut self.buffer);
            buffer.clear();
            buffer.extend(chunk);
            let written = self.write(&buffer);
            self.buffer = buffer;
            written?;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), String> {
        let mut files = self.files.iter_mut();
        files
            .try_for_each(|file| file.wav.flush())
            .map_err(|error| error.to_string())
    }

    /// Termine tous les fichiers et renvoie leurs chemins.
    fn finalize(self) -> Result<Vec<PathBuf>, String> {
        let files = self.files.into_iter().map(|file| {
            let finalized = file.wav.finalize();
            finalized.map_err(|error| error.to_string())?;
            Ok(file.path)
        });
        // Un échec n'empêche pas de terminer les autres.
        let files: Vec<Result<_, String>> = files.collect();
        files.into_iter().collect()
    }

    /// Comble par du silence ce que le pilote ou une file pleine a perdu, pour
    /// que la suite reste en place.
    fn fill_gap(&mut self, captured: u64) -> Result<(), String> {
        let Some(&(_, first)) = self.packets.first() else {
            return Ok(());
        };
        let expected = first + frames_to_nanos(self.frames, self.sample_rate);
        let lateness = captured as f64 - expected as f64;
        let gap = lateness - self.lateness;
        if gap < GAP_NANOS {
            self.lateness += gap * 0.02;
            return Ok(());
        }
        let lost = (gap / 1.0e9 * f64::from(self.sample_rate)).round() as u64;
        self.missing += lost;
        self.make_room(lost)?;
        for file in &mut self.files {
            for _ in 0..lost * file.channels.len() as u64 {
                write_sample(&mut file.wav, 0.0).map_err(|error| error.to_string())?;
            }
        }
        self.frames += lost;
        Ok(())
    }

    /// Vérifie que `frames` de plus tiennent dans chaque fichier.
    fn make_room(&self, frames: u64) -> Result<(), String> {
        let widest = self.files.iter().map(|file| file.channels.len()).max();
        let frame_bytes = widest.unwrap_or(0) as u64 * u64::from(BITS / 8);
        if (self.frames + frames) * frame_bytes > MAX_BYTES {
            return Err(tr!(
                "taille maximale d'un fichier WAV atteinte (4 Go)",
                "maximum size of a WAV file reached (4 GB)"
            )
            .to_owned());
        }
        Ok(())
    }

    /// `samples` : tous les canaux de l'entrée, entrelacés.
    fn write(&mut self, samples: &[f32]) -> Result<(), String> {
        let frames = (samples.len() / self.channels) as u64;
        self.make_room(frames)?;
        for file in &mut self.files {
            for frame in samples.chunks_exact(self.channels) {
                for sample in &frame[file.channels.clone()] {
                    write_sample(&mut file.wav, *sample).map_err(|error| error.to_string())?;
                }
            }
        }
        self.frames += frames;
        Ok(())
    }
}

fn wav_spec(channels: usize, sample_rate: u32) -> WavSpec {
    WavSpec {
        channels: channels as u16,
        sample_rate,
        bits_per_sample: BITS,
        sample_format: SampleFormat::Int,
    }
}

fn write_sample(wav: &mut WavWriter<BufWriter<File>>, sample: f32) -> Result<(), hound::Error> {
    // Un NaN devient 0 à la conversion.
    wav.write_sample((sample.clamp(-1.0, 1.0) * FULL_SCALE).round() as i32)
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Alignment {
    start: f64,
    /// Durée sur la timeline d'une seconde de fichier ; 1 sans dérive.
    stretch: f64,
}

/// Compare, pour chaque tampon capté, la position entendue au même instant et la
/// position dans le fichier.
fn align(
    packets: &[(u64, u64)],
    anchors: &[Anchor],
    input_rate: u32,
    output_rate: u32,
) -> Option<Alignment> {
    /// Un repère décrit la fin d'un tampon de sortie : il vaut aussi un peu avant.
    const REACH: f64 = 0.1;
    let mut offsets = Vec::with_capacity(packets.len());
    let mut next = 0;
    for &(frame, captured) in packets {
        while anchors.get(next).is_some_and(|a| a.heard <= captured) {
            next += 1;
        }
        let distance = |anchor: &Anchor| (captured as f64 - anchor.heard as f64) / 1.0e9;
        let around = [next.checked_sub(1), Some(next)];
        let nearest = around
            .into_iter()
            .flatten()
            .filter_map(|index| anchors.get(index))
            .min_by(|a, b| distance(a).abs().total_cmp(&distance(b).abs()));
        if let Some(anchor) = nearest.filter(|anchor| distance(anchor).abs() < REACH) {
            let heard = anchor.position as f64 / f64::from(output_rate) + distance(anchor);
            let time = frame as f64 / f64::from(input_rate);
            offsets.push((time, heard - time));
        }
    }

    let window = offsets.len().min(ALIGNMENT_WINDOW);
    let (head_time, head) = median(offsets.get(..window)?)?;
    let (tail_time, tail) = median(&offsets[offsets.len() - window..])?;
    let (span, drift) = (tail_time - head_time, tail - head);
    let plausible = drift.abs() >= MIN_DRIFT_SECONDS && drift.abs() < span * MAX_DRIFT_RATE;
    if span < MIN_DRIFT_SPAN || !plausible {
        return Some(Alignment {
            start: head,
            stretch: 1.0,
        });
    }
    let rate = drift / span;
    Some(Alignment {
        start: head - rate * head_time,
        stretch: 1.0 + rate,
    })
}

/// Date et décalage médians : une date aberrante du pilote ne pèse rien.
fn median(offsets: &[(f64, f64)]) -> Option<(f64, f64)> {
    let time = offsets.get(offsets.len() / 2)?.0;
    let mut values: Vec<f64> = offsets.iter().map(|(_, offset)| *offset).collect();
    values.sort_by(f64::total_cmp);
    Some((time, values[values.len() / 2]))
}

/// Étire très légèrement un fichier pour annuler la dérive entre les horloges.
/// Travaille à côté puis remplace : un échec laisse la prise brute intacte.
fn stretch_file(path: &Path, stretch: f64) -> Result<(), String> {
    let corrected = path.with_extension("corrige");
    let result = write_stretched(path, &corrected, stretch)
        .and_then(|()| std::fs::rename(&corrected, path).map_err(|error| error.to_string()));
    if result.is_err() {
        let _ = std::fs::remove_file(&corrected);
    }
    result
}

fn write_stretched(from: &Path, to: &Path, stretch: f64) -> Result<(), String> {
    fn text(error: impl std::fmt::Display) -> String {
        error.to_string()
    }
    let mut reader = WavReader::open(from).map_err(text)?;
    let spec = reader.spec();
    let channels = usize::from(spec.channels);
    let total = (f64::from(reader.duration()) * stretch).round() as usize;
    let mut writer = WavWriter::create(to, spec).map_err(text)?;
    let parameters = SincInterpolationParameters {
        sinc_len: SINC_LENGTH,
        f_cutoff: None,
        oversampling_factor: 256,
        interpolation: SincInterpolationType::Linear,
        window: WindowFunction::BlackmanHarris2,
    };
    let mut resampler = Async::<f32>::new_sinc(
        stretch,
        1.0,
        &parameters,
        RESAMPLER_CHUNK,
        channels,
        FixedAsync::Input,
    )
    .map_err(text)?;

    let capacity = resampler.output_frames_max();
    let mut input = vec![0.0_f32; RESAMPLER_CHUNK * channels];
    let mut output = vec![0.0_f32; capacity * channels];
    let mut skip = SINC_DELAY;
    let mut written = 0;
    let mut samples = reader.samples::<i32>();
    while written < total {
        // Après la fin du fichier, du silence pousse dehors la fin du filtre.
        for slot in &mut input {
            *slot = samples.next().transpose().map_err(text)?.unwrap_or(0) as f32 / FULL_SCALE;
        }
        let source = InterleavedSlice::new(&input, channels, RESAMPLER_CHUNK).map_err(text)?;
        let mut target =
            InterleavedSlice::new_mut(&mut output, channels, capacity).map_err(text)?;
        let (_, produced) = resampler
            .process_into_buffer(&source, &mut target, None)
            .map_err(text)?;
        let from = skip.min(produced);
        skip -= from;
        let to = produced.min(from + total - written);
        for sample in &output[from * channels..to * channels] {
            write_sample(&mut writer, *sample).map_err(text)?;
        }
        written += to - from;
    }
    writer.finalize().map_err(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::Packet;
    use rtrb::{Producer, RingBuffer};

    const RATE: u32 = 48_000;
    const SECOND: u64 = 1_000_000_000;

    fn temp(name: &str) -> PathBuf {
        let name = format!("rustudio-{}-{name}.wav", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    fn read(path: &Path) -> Vec<f32> {
        let mut reader = WavReader::open(path).unwrap();
        let samples = reader.samples::<i32>();
        samples.map(|s| s.unwrap() as f32 / FULL_SCALE).collect()
    }

    /// Sortie qui joue depuis 3 s à la date 10 s, un repère toutes les 10 ms.
    fn anchors(seconds: u64, output_rate: f64) -> Vec<Anchor> {
        (1..=seconds * 100)
            .map(|index| Anchor {
                heard: 10 * SECOND + index * SECOND / 100,
                position: ((3.0 + index as f64 / 100.0) * output_rate) as u64,
            })
            .collect()
    }

    /// Micro ouvert `lead` secondes plus tôt, dont l'horloge va `speed` fois
    /// trop vite, avec une gigue de ±0,5 ms sur les dates.
    fn packets(seconds: f64, lead: f64, speed: f64) -> Vec<(u64, u64)> {
        let count = (seconds * 100.0) as u64;
        (0..count)
            .map(|index| {
                let jitter = ((index * 7_919) % 1_000) as f64 / 1.0e6 - 0.0005;
                let time = 10.0 - lead + index as f64 / 100.0 / speed + jitter;
                (index * 480, (time * SECOND as f64) as u64)
            })
            .collect()
    }

    #[test]
    fn a_take_lands_where_it_was_heard() {
        let packets = packets(5.0, 0.2, 1.0);
        let found = align(&packets, &anchors(10, 48_000.0), RATE, RATE).unwrap();
        assert!((found.start - 2.8).abs() < 0.0005, "{found:?}");
        assert_eq!(found.stretch, 1.0);
        // Micro et sortie peuvent avoir des taux différents.
        let found = align(&packets, &anchors(10, 44_100.0), RATE, 44_100).unwrap();
        assert!((found.start - 2.8).abs() < 0.0005, "{found:?}");
        assert_eq!(align(&packets, &[], RATE, RATE), None);
        assert_eq!(align(&[], &anchors(1, 48_000.0), RATE, RATE), None);
    }

    #[test]
    fn the_passes_of_a_loop_follow_each_other_in_the_file() {
        // Départ à 3 s, puis boucle de 0,7 s entre 3,1 et 3,8 s.
        let (start, length) = (148_800, 33_600);
        let mut looped = anchors(10, 48_000.0);
        let straight = looped.clone();
        for anchor in &mut looped {
            if anchor.position >= start + length {
                anchor.position = start + (anchor.position - start) % length;
            }
        }
        unroll(&mut looped, Some(length), RATE);
        for (found, expected) in looped.iter().zip(&straight) {
            assert_eq!(found.position, expected.position);
        }
        let found = align(&packets(9.0, 0.2, 1.0), &looped, RATE, RATE).unwrap();
        assert!((found.start - 2.8).abs() < 0.0005, "{found:?}");
        assert_eq!(found.stretch, 1.0);
        // Sans boucle, rien ne bouge.
        unroll(&mut looped, None, RATE);
        assert_eq!(looped[0].position, straight[0].position);
    }

    #[test]
    fn an_hour_with_two_clocks_stays_in_place() {
        // 80 millionièmes d'écart : 0,29 s de décalage en une heure sans correction.
        let speed = 1.000_08;
        let packets = packets(3_600.0, 0.1, speed);
        let found = align(&packets, &anchors(3_700, 48_000.0), RATE, RATE).unwrap();
        assert!((found.start - 2.9).abs() < 0.001, "{found:?}");
        // La dernière seconde retombe à moins de 1 ms.
        let end = found.start + 3_600.0 * found.stretch;
        let expected = 2.9 + 3_600.0 / speed;
        assert!((end - expected).abs() < 0.001, "{end} {expected}");
    }

    #[test]
    fn stretching_keeps_the_sound_and_moves_the_end() {
        let path = temp("etirement");
        let wave = |time: f64| (time * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.5;
        for (stretch, length) in [(1.000_5, 200_100), (0.999_5, 199_900)] {
            let mut writer = TakeWriter::create(vec![(path.clone(), 0..2)], 2, RATE).unwrap();
            let samples: Vec<f32> = (0..200_000)
                .flat_map(|i| [wave(f64::from(i) / 48_000.0), 0.25])
                .collect();
            writer.write(&samples).unwrap();
            writer.finalize().unwrap();
            stretch_file(&path, stretch).unwrap();
            let output = read(&path);
            std::fs::remove_file(&path).unwrap();
            assert_eq!(output.len(), length * 2);
            for frame in (1_000..199_000).step_by(37) {
                let expected = wave(frame as f64 / 48_000.0 / stretch);
                assert!((output[frame * 2] - expected).abs() < 2.0e-3, "{frame}");
                assert!((output[frame * 2 + 1] - 0.25).abs() < 1.0e-3);
            }
        }
    }

    struct Driver {
        packets: Producer<Packet>,
        samples: Producer<f32>,
        anchors: Producer<Anchor>,
        capturing: Arc<AtomicBool>,
    }

    fn source(channels: usize) -> (Driver, TakeSource) {
        let (packet_tx, packets) = RingBuffer::new(1_000);
        let (sample_tx, samples) = RingBuffer::new(500_000);
        let (anchor_tx, anchor_rx) = RingBuffer::new(1_000);
        let capturing = Arc::new(AtomicBool::new(false));
        let driver = Driver {
            packets: packet_tx,
            samples: sample_tx,
            anchors: anchor_tx,
            capturing: Arc::clone(&capturing),
        };
        let source = TakeSource {
            feed: Arc::new(Mutex::new(Feed { packets, samples })),
            capturing,
            anchors: Arc::new(Mutex::new(anchor_rx)),
            channels,
            input_rate: RATE,
            output_rate: RATE,
            looped: None,
        };
        (driver, source)
    }

    #[test]
    fn a_whole_take_is_written_and_lost_buffers_become_silence() {
        // Trois canaux : le deuxième sur une piste, les deux autres sur deux autres.
        let (mut driver, source) = source(3);
        let path = temp("prise");
        let others = [temp("prise-2"), temp("prise-3")];
        let files = vec![
            (path.clone(), 1..2),
            (others[0].clone(), 0..1),
            (others[1].clone(), 1..3),
        ];
        // Reste d'une prise précédente : ignoré.
        driver.samples.push(0.9).unwrap();
        let (sender, finished) = channel();
        let take = Take::start(files, source, move || sender.send(()).unwrap()).unwrap();
        assert!(driver.capturing.load(Ordering::Acquire));
        for anchor in anchors(2, 48_000.0) {
            driver.anchors.push(anchor).unwrap();
        }
        // 100 tampons, dont trois perdus.
        for (index, (_, captured)) in packets(1.0, 0.0, 1.0).into_iter().enumerate() {
            if (50..53).contains(&index) {
                continue;
            }
            for _ in 0..480 {
                for sample in [0.1, 0.5, 0.3] {
                    driver.samples.push(sample).unwrap();
                }
            }
            let packet = Packet {
                captured,
                frames: 480,
            };
            driver.packets.push(packet).unwrap();
        }
        take.stop();
        finished.recv_timeout(Duration::from_secs(5)).unwrap();
        let recorded = take.poll().unwrap().unwrap();
        let samples = read(&path);
        let [first, pair] = [read(&others[0]), read(&others[1])];
        for path in [&path, &others[0], &others[1]] {
            std::fs::remove_file(path).unwrap();
        }
        // Les pistes sont calées entre elles à l'échantillon près.
        assert_eq!(
            (first.len(), pair.len()),
            (samples.len(), samples.len() * 2)
        );
        assert_eq!(recorded.paths, [path, others[0].clone(), others[1].clone()]);
        assert!((first[23_999] - 0.1).abs() < 1.0e-6);
        assert!((pair[47_998] - 0.5).abs() < 1.0e-6);
        assert!((pair[47_999] - 0.3).abs() < 1.0e-6);

        assert!(take.is_receiving());
        assert!(!driver.capturing.load(Ordering::Acquire));
        assert!(
            (recorded.start.unwrap() - 3.0).abs() < 0.001,
            "{recorded:?}"
        );
        assert!((recorded.missing - 0.03).abs() < 0.0015, "{recorded:?}");
        assert!((recorded.duration - 1.0).abs() < 0.0015);
        assert_eq!(recorded.interrupted, None);
        assert!((samples[23_999] - 0.5).abs() < 1.0e-6);
        assert_eq!(samples[24_700], 0.0);
        assert!((samples[25_600] - 0.5).abs() < 1.0e-6);
    }

    #[test]
    fn takes_never_overwrite_and_empty_ones_vanish() {
        let path = temp("vide");
        let files = || vec![(path.clone(), 0..1)];
        let (_driver, first) = source(1);
        let take = Take::start(files(), first, || {}).unwrap();
        let (_driver, second) = source(1);
        // Un seul nom pris, et aucun fichier n'est créé.
        let free = temp("libre");
        let mut both = files();
        both.insert(0, (free.clone(), 0..1));
        assert!(Take::start(both, second, || {}).is_err());
        assert!(!free.exists() && path.exists());
        take.stop();
        let result = loop {
            if let Some(result) = take.poll() {
                break result;
            }
            std::thread::sleep(POLL);
        };
        assert!(result.is_err());
        assert!(!path.exists());
    }
}
