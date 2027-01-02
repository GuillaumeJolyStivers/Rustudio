//! Rendu du projet dans un fichier. Bloquant : à appeler depuis un thread de travail.

use daw_core::{tr, trf};
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use daw_core::dsp::{db_to_gain, gain_to_db};
use daw_core::{Command, Limiter, LimiterSettings, Loudness, TruePeakMeter, render_range};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use serde::{Deserialize, Serialize};

use crate::compressed::{Aac, Compressor, Mp3, Opus, Vorbis, usual_rate};
use crate::flac::FlacWriter;
use crate::loader::{LoadError, resample};

mod listen;
pub use listen::{Heard, listen};

/// Crête vraie à ne pas dépasser.
const CEILING_DB: f32 = -1.0;
/// Écart accepté avec le niveau visé.
const CLOSE_ENOUGH_LU: f64 = 0.1;
/// Le limiteur fait perdre du niveau : il faut quelques essais pour le rattraper.
const MAX_TRIES: usize = 4;
/// Un encodeur avec perte déplace les crêtes : le plafond descend jusqu'à ce que le son
/// décodé tienne dessous.
const MAX_ENCODINGS: usize = 6;
const STEP_DB: f32 = 0.05;
/// Débits proposés pour les formats avec perte.
pub const KBPS: [u32; 6] = [96, 128, 160, 192, 256, 320];
const CHUNK_FRAMES: usize = 1024;

#[derive(Debug)]
pub enum ExportError {
    Cancelled,
    Failed(io::Error),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str(tr!("export abandonné", "export cancelled")),
            Self::Failed(error) => write!(
                f,
                "{}",
                trf!("export impossible : {error}", "cannot export: {error}")
            ),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<io::Error> for ExportError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error)
    }
}

impl From<hound::Error> for ExportError {
    fn from(error: hound::Error) -> Self {
        Self::Failed(match error {
            hound::Error::IoError(error) => error,
            error => io::Error::other(error),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Encoding {
    Wav16,
    #[default]
    Wav24,
    /// Virgule flottante : rien n'est jamais écrêté.
    Wav32,
    Flac16,
    Flac24,
    Mp3,
    Vorbis,
    Opus,
    Aac,
}

impl Encoding {
    pub const ALL: [Self; 9] = [
        Self::Wav16,
        Self::Wav24,
        Self::Wav32,
        Self::Flac16,
        Self::Flac24,
        Self::Mp3,
        Self::Aac,
        Self::Vorbis,
        Self::Opus,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wav16 => tr!("WAV 16 bits", "WAV 16-bit"),
            Self::Wav24 => tr!("WAV 24 bits", "WAV 24-bit"),
            Self::Wav32 => tr!("WAV 32 bits flottants", "WAV 32-bit float"),
            Self::Flac16 => tr!("FLAC 16 bits", "FLAC 16-bit"),
            Self::Flac24 => tr!("FLAC 24 bits", "FLAC 24-bit"),
            Self::Mp3 => "MP3",
            Self::Vorbis => "Ogg Vorbis",
            Self::Opus => "Opus",
            Self::Aac => "AAC (M4A)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav16 | Self::Wav24 | Self::Wav32 => "wav",
            Self::Flac16 | Self::Flac24 => "flac",
            Self::Mp3 => "mp3",
            Self::Vorbis => "ogg",
            Self::Opus => "opus",
            Self::Aac => "m4a",
        }
    }

    /// Compressé avec perte : son débit se choisit.
    pub fn is_lossy(self) -> bool {
        matches!(self, Self::Mp3 | Self::Vorbis | Self::Opus | Self::Aac)
    }

    /// Taux du fichier pour un projet à ce taux.
    fn rate(self, sample_rate: u32) -> u32 {
        match self {
            Self::Opus => 48_000,
            _ if self.is_lossy() => usual_rate(sample_rate),
            _ => sample_rate,
        }
    }

    /// Valeur de la pleine échelle ; `None` hors des nombres entiers.
    fn full_scale(self) -> Option<f32> {
        match self {
            Self::Wav16 | Self::Flac16 => Some(32_767.0),
            Self::Wav24 | Self::Flac24 => Some(8_388_607.0),
            _ => None,
        }
    }
}

/// Avancement, partagé avec l'interface.
#[derive(Debug, Default)]
pub struct ExportProgress {
    frames: AtomicU64,
    cancelled: AtomicBool,
}

impl ExportProgress {
    /// Échantillons déjà rendus.
    pub fn frames(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    fn check(&self) -> Result<(), ExportError> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err(ExportError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Ce qu'il faut rendre.
pub struct ExportJob {
    pub sample_rate: u32,
    pub setup: Vec<Command>,
    pub master_gain: f32,
    /// Premier échantillon gardé. Le projet est toujours rendu depuis son début : les
    /// notes tenues et les échos d'avant s'entendent.
    pub start: u64,
    /// Coupe nette ici ; sinon, jusqu'à la fin des effets.
    pub end: Option<u64>,
    pub encoding: Encoding,
    /// Débit d'un format avec perte.
    pub kbps: u32,
    /// Niveau à atteindre, en LUFS, sans dépasser -1 dB en crête vraie.
    pub target_lufs: Option<f32>,
    /// Garde la crête vraie du fichier, une fois décodé, sous -1 dB. Un son qui n'y monte
    /// pas n'est pas modifié.
    pub capped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exported {
    /// Avant écrêtage : au-delà de 1.0, un fichier d'entiers est saturé.
    pub peak: f32,
    /// Crête vraie du fichier, une fois décodé.
    pub true_peak: f32,
    /// En LUFS ; `None` pour du silence.
    pub loudness: Option<f64>,
}

/// Rend le projet dans `path`. Le fichier n'apparaît sous son nom qu'une fois
/// complet : un échec laisse intacte une éventuelle version précédente.
pub fn export(
    path: &Path,
    job: ExportJob,
    progress: &ExportProgress,
) -> Result<Exported, ExportError> {
    let beside = |suffix: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        name
    };
    let (partial, draft) = (beside(".partiel"), beside(".rendu"));
    let converted = beside(".taux");
    let (partial, draft) = (Path::new(&partial), Path::new(&draft));
    let converted = Path::new(&converted);
    let (sample_rate, target, kbps) = (job.sample_rate, job.target_lufs, job.kbps);
    let (encoding, rate) = (job.encoding, job.encoding.rate(sample_rate));
    let capped = job.capped || target.is_some();
    let result = if !capped && rate == sample_rate {
        render(partial, job, progress)
    } else {
        let job = ExportJob {
            encoding: Encoding::Wav32,
            ..job
        };
        render(draft, job, progress).and_then(|drafted| {
            let (source, drafted) = if rate == sample_rate {
                (draft, drafted)
            } else {
                (converted, convert(draft, converted, rate, progress)?)
            };
            let create = || Encoder::create(partial, rate, encoding, kbps);
            encode_under_ceiling(source, drafted, (target, capped), create, progress)
        })
    };
    let result = result.and_then(|exported| {
        std::fs::rename(partial, path)?;
        Ok(exported)
    });
    // Peuvent ne pas exister.
    let _ = std::fs::remove_file(draft);
    let _ = std::fs::remove_file(converted);
    if result.is_err() {
        let _ = std::fs::remove_file(partial);
    }
    result
}

/// Encode le rendu, au niveau voulu. Recommence plus bas tant que ses crêtes dépassent,
/// ce que seuls les formats avec perte peuvent provoquer.
fn encode_under_ceiling(
    source: &Path,
    drafted: Exported,
    (target, capped): (Option<f32>, bool),
    create: impl Fn() -> Result<Encoder, ExportError>,
    progress: &ExportProgress,
) -> Result<Exported, ExportError> {
    let mut ceiling_db = capped.then_some(CEILING_DB);
    let mut tries = 0;
    loop {
        let mut leveler = Leveler::find(source, drafted, target, ceiling_db, progress)?;
        let mut encoder = create()?;
        leveler.run(progress, |left, right| encoder.write(left, right))?;
        let exported = encoder.finish()?;
        tries += 1;
        let over = gain_to_db(exported.true_peak) - CEILING_DB;
        let Some(ceiling) = &mut ceiling_db else {
            return Ok(exported);
        };
        if over <= 0.0 || tries == MAX_ENCODINGS {
            return Ok(exported);
        }
        let reached = ceiling.min(gain_to_db(drafted.true_peak) + leveler.gain_db as f32);
        *ceiling = reached - over - STEP_DB;
    }
}

/// Recopie un rendu à un autre taux.
fn convert(
    from: &Path,
    to: &Path,
    rate: u32,
    progress: &ExportProgress,
) -> Result<Exported, ExportError> {
    let mut reader = WavReader::open(from)?;
    let from_rate = reader.spec().sample_rate;
    let mut samples = reader.samples::<f32>();
    let mut writer = Encoder::create(to, rate, Encoding::Wav32, 0)?;
    let failed = |error: hound::Error| LoadError::Read(io::Error::other(error));
    resample(
        (from_rate, rate),
        |[left, right]| {
            progress.check().map_err(|_| LoadError::Cancelled)?;
            for _ in 0..CHUNK_FRAMES {
                let (Some(l), Some(r)) = (samples.next(), samples.next()) else {
                    break;
                };
                left.push(l.map_err(failed)?);
                right.push(r.map_err(failed)?);
            }
            Ok(())
        },
        |left, right| writer.write(left, right).map_err(io::Error::other),
    )
    .map_err(|error| match error {
        LoadError::Cancelled => ExportError::Cancelled,
        error => ExportError::Failed(io::Error::other(error)),
    })?;
    writer.finish()
}

/// Rend tout, en virgule flottante : pour rejouer le rendu à la place de ce qui l'a
/// produit.
pub fn bounce_wav(path: &Path, sample_rate: u32, setup: Vec<Command>) -> Result<(), ExportError> {
    let job = ExportJob {
        sample_rate,
        setup,
        master_gain: 1.0,
        start: 0,
        end: None,
        encoding: Encoding::Wav32,
        kbps: 0,
        target_lufs: None,
        capped: false,
    };
    export(path, job, &ExportProgress::default()).map(|_| ())
}

fn render(path: &Path, job: ExportJob, progress: &ExportProgress) -> Result<Exported, ExportError> {
    let mut encoder = Encoder::create(path, job.sample_rate, job.encoding, job.kbps)?;
    let range = (job.start, job.end);
    render_range(
        job.sample_rate,
        job.setup,
        job.master_gain,
        range,
        |left, right| {
            progress.check()?;
            encoder.write(left, right)?;
            let frames = left.len() as u64;
            progress.frames.fetch_add(frames, Ordering::Relaxed);
            Ok::<(), ExportError>(())
        },
    )?;
    encoder.finish()
}

enum Writer {
    Wav(WavWriter<BufWriter<File>>),
    Flac(FlacWriter<BufWriter<File>>),
    Lossy(Box<dyn Compressor>),
}

/// Fichier en cours d'écriture, mesuré au passage.
struct Encoder {
    writer: Writer,
    encoding: Encoding,
    noise: Noise,
    peak: f32,
    true_peak: TruePeakMeter,
    loudness: Loudness,
}

impl Encoder {
    fn create(
        path: &Path,
        sample_rate: u32,
        encoding: Encoding,
        kbps: u32,
    ) -> Result<Self, ExportError> {
        let wav = |bits_per_sample, sample_format| {
            let spec = WavSpec {
                channels: 2,
                sample_rate,
                bits_per_sample,
                sample_format,
            };
            WavWriter::create(path, spec).map(Writer::Wav)
        };
        let flac = |bits| {
            let file = BufWriter::new(File::create(path)?);
            FlacWriter::new(file, sample_rate, bits).map(Writer::Flac)
        };
        Ok(Self {
            writer: match encoding {
                Encoding::Wav16 => wav(16, SampleFormat::Int)?,
                Encoding::Wav24 => wav(24, SampleFormat::Int)?,
                Encoding::Wav32 => wav(32, SampleFormat::Float)?,
                Encoding::Flac16 => flac(16)?,
                Encoding::Flac24 => flac(24)?,
                Encoding::Mp3 => Writer::Lossy(Box::new(Mp3::new(path, sample_rate, kbps)?)),
                Encoding::Vorbis => Writer::Lossy(Box::new(Vorbis::new(path, sample_rate, kbps)?)),
                Encoding::Opus => Writer::Lossy(Box::new(Opus::new(path, kbps)?)),
                Encoding::Aac => Writer::Lossy(Box::new(Aac::new(path, sample_rate, kbps)?)),
            },
            encoding,
            noise: Noise(1),
            peak: 0.0,
            true_peak: TruePeakMeter::default(),
            loudness: Loudness::new(sample_rate),
        })
    }

    fn write(&mut self, left: &[f32], right: &[f32]) -> Result<(), ExportError> {
        self.loudness.push(left, right);
        let samples = left.iter().chain(right);
        self.peak = samples.fold(self.peak, |peak, sample| peak.max(sample.abs()));
        if let Writer::Lossy(writer) = &mut self.writer {
            // Mesuré une fois décodé.
            return Ok(writer.write(left, right)?);
        }
        let full_scale = self.encoding.full_scale();
        if full_scale.is_none() {
            self.true_peak.push(left, right);
        }
        let dithered = matches!(self.encoding, Encoding::Wav16 | Encoding::Flac16);
        for (&left, &right) in left.iter().zip(right) {
            let Some(scale) = full_scale else {
                if let Writer::Wav(writer) = &mut self.writer {
                    writer.write_sample(left)?;
                    writer.write_sample(right)?;
                }
                continue;
            };
            // Un vrai silence reste un silence.
            let dithered = dithered && (left != 0.0 || right != 0.0);
            let samples = [left, right].map(|sample| {
                let noise = if dithered { self.noise.next() } else { 0.0 };
                let sample = sample.clamp(-1.0, 1.0) * scale + noise;
                sample.round().clamp(-scale, scale) as i32
            });
            // Ce que le fichier rendra, arrondi compris.
            let [heard_left, heard_right] = samples.map(|sample| sample as f32 / scale);
            self.true_peak.push(&[heard_left], &[heard_right]);
            match &mut self.writer {
                Writer::Wav(writer) => {
                    writer.write_sample(samples[0])?;
                    writer.write_sample(samples[1])?;
                }
                Writer::Flac(writer) => writer.push(samples[0], samples[1])?,
                Writer::Lossy(_) => {}
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Exported, ExportError> {
        let measured = self.true_peak.finish();
        let true_peak = match self.writer {
            Writer::Wav(writer) => {
                writer.finalize()?;
                measured
            }
            Writer::Flac(writer) => {
                writer.finish()?;
                measured
            }
            Writer::Lossy(writer) => writer.finish()?,
        };
        Ok(Exported {
            peak: self.peak,
            true_peak,
            loudness: self.loudness.integrated(),
        })
    }
}

/// Bruit triangulaire d'un pas de 16 bits : il remplace par un souffle inaudible la
/// distorsion des sons très faibles.
struct Noise(u32);

impl Noise {
    fn next(&mut self) -> f32 {
        let mut uniform = || {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            (self.0 >> 8) as f32 / (1 << 24) as f32
        };
        uniform() - uniform()
    }
}

/// Amène un rendu au niveau voulu.
struct Leveler<'a> {
    draft: &'a Path,
    gain_db: f64,
    ceiling_db: f32,
    /// Inutile si le gain laisse les crêtes sous le plafond.
    limited: bool,
}

impl<'a> Leveler<'a> {
    fn find(
        draft: &'a Path,
        drafted: Exported,
        target: Option<f32>,
        ceiling_db: Option<f32>,
        progress: &ExportProgress,
    ) -> Result<Self, ExportError> {
        // Sans niveau à atteindre, le volume ne change pas.
        let wanted = target.map(f64::from).zip(drafted.loudness);
        let mut leveler = Self {
            draft,
            gain_db: wanted.map_or(0.0, |(target, loudness)| target - loudness),
            ceiling_db: ceiling_db.unwrap_or(CEILING_DB),
            limited: false,
        };
        let peak_db = gain_to_db(drafted.true_peak) + leveler.gain_db as f32;
        leveler.limited = ceiling_db.is_some_and(|ceiling| peak_db > ceiling);
        if let (true, Some((target, _))) = (leveler.limited, wanted) {
            for _ in 0..MAX_TRIES {
                let rate = WavReader::open(draft)?.spec().sample_rate;
                let mut loudness = Loudness::new(rate);
                leveler.run(progress, |left, right| {
                    loudness.push(left, right);
                    Ok(())
                })?;
                let missing = loudness.integrated().map_or(0.0, |found| target - found);
                if missing.abs() < CLOSE_ENOUGH_LU {
                    break;
                }
                leveler.gain_db += missing;
            }
        }
        Ok(leveler)
    }

    fn run(
        &mut self,
        progress: &ExportProgress,
        mut sink: impl FnMut(&[f32], &[f32]) -> Result<(), ExportError>,
    ) -> Result<(), ExportError> {
        let mut reader = WavReader::open(self.draft)?;
        let mut limiter = Limiter::new(reader.spec().sample_rate as f32);
        limiter.configure(LimiterSettings {
            enabled: self.limited,
            ceiling_db: self.ceiling_db,
            true_peak: true,
        });
        let gain = db_to_gain(self.gain_db as f32);
        let mut skip = limiter.latency();
        // Le retard du limiteur est rendu en plus, puis retiré du début.
        let mut remaining = reader.duration() as usize + skip;
        let mut samples = reader.samples::<f32>();
        let (mut left, mut right) = ([0.0; CHUNK_FRAMES], [0.0; CHUNK_FRAMES]);
        while remaining > 0 {
            progress.check()?;
            let frames = remaining.min(CHUNK_FRAMES);
            remaining -= frames;
            let (left, right) = (&mut left[..frames], &mut right[..frames]);
            for (left, right) in left.iter_mut().zip(right.iter_mut()) {
                *left = samples.next().transpose()?.unwrap_or(0.0) * gain;
                *right = samples.next().transpose()?.unwrap_or(0.0) * gain;
            }
            limiter.process(left, right);
            let late = skip.min(frames);
            skip -= late;
            sink(&left[late..], &right[late..])?;
        }
        Ok(())
    }
}
