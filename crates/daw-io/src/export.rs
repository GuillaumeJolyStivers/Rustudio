//! Rendu du projet dans un fichier. Bloquant : à appeler depuis un thread de travail.

use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use daw_core::dsp::{db_to_gain, gain_to_db};
use daw_core::{Command, Limiter, LimiterSettings, Loudness, render_range};
use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use serde::{Deserialize, Serialize};

use crate::flac::FlacWriter;

/// Crête à ne pas dépasser quand on vise un niveau.
const CEILING_DB: f32 = -1.0;
/// Écart accepté avec le niveau visé.
const CLOSE_ENOUGH_LU: f64 = 0.1;
/// Le limiteur fait perdre du niveau : il faut quelques essais pour le rattraper.
const MAX_TRIES: usize = 4;
const CHUNK_FRAMES: usize = 1024;

#[derive(Debug)]
pub enum ExportError {
    Cancelled,
    Failed(io::Error),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("export abandonné"),
            Self::Failed(error) => write!(f, "export impossible : {error}"),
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
}

impl Encoding {
    pub const ALL: [Self; 5] = [
        Self::Wav16,
        Self::Wav24,
        Self::Wav32,
        Self::Flac16,
        Self::Flac24,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Wav16 => "WAV 16 bits",
            Self::Wav24 => "WAV 24 bits",
            Self::Wav32 => "WAV 32 bits flottants",
            Self::Flac16 => "FLAC 16 bits",
            Self::Flac24 => "FLAC 24 bits",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Wav16 | Self::Wav24 | Self::Wav32 => "wav",
            Self::Flac16 | Self::Flac24 => "flac",
        }
    }

    /// Valeur de la pleine échelle ; `None` en virgule flottante.
    fn full_scale(self) -> Option<f32> {
        match self {
            Self::Wav16 | Self::Flac16 => Some(32_767.0),
            Self::Wav24 | Self::Flac24 => Some(8_388_607.0),
            Self::Wav32 => None,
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
    /// Niveau à atteindre, en LUFS, sans dépasser -1 dB en crête.
    pub target_lufs: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exported {
    /// Avant écrêtage : au-delà de 1.0, un fichier d'entiers est saturé.
    pub peak: f32,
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
    let (partial, draft) = (Path::new(&partial), Path::new(&draft));
    let (sample_rate, encoding, target) = (job.sample_rate, job.encoding, job.target_lufs);
    let result = match target {
        None => render(partial, job, progress),
        Some(target) => {
            let job = ExportJob {
                encoding: Encoding::Wav32,
                ..job
            };
            render(draft, job, progress).and_then(|drafted| {
                let mut leveler = Leveler::find(draft, drafted, target, progress)?;
                let mut encoder = Encoder::create(partial, sample_rate, encoding)?;
                leveler.run(progress, |left, right| encoder.write(left, right))?;
                encoder.finish()
            })
        }
    };
    let result = result.and_then(|exported| {
        std::fs::rename(partial, path)?;
        Ok(exported)
    });
    // Peuvent ne pas exister.
    let _ = std::fs::remove_file(draft);
    if result.is_err() {
        let _ = std::fs::remove_file(partial);
    }
    result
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
        target_lufs: None,
    };
    export(path, job, &ExportProgress::default()).map(|_| ())
}

fn render(path: &Path, job: ExportJob, progress: &ExportProgress) -> Result<Exported, ExportError> {
    let mut encoder = Encoder::create(path, job.sample_rate, job.encoding)?;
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
}

/// Fichier en cours d'écriture, mesuré au passage.
struct Encoder {
    writer: Writer,
    encoding: Encoding,
    noise: Noise,
    peak: f32,
    loudness: Loudness,
}

impl Encoder {
    fn create(path: &Path, sample_rate: u32, encoding: Encoding) -> Result<Self, ExportError> {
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
            },
            encoding,
            noise: Noise(1),
            peak: 0.0,
            loudness: Loudness::new(sample_rate),
        })
    }

    fn write(&mut self, left: &[f32], right: &[f32]) -> Result<(), ExportError> {
        self.loudness.push(left, right);
        let full_scale = self.encoding.full_scale();
        let dithered = matches!(self.encoding, Encoding::Wav16 | Encoding::Flac16);
        for (&left, &right) in left.iter().zip(right) {
            self.peak = self.peak.max(left.abs()).max(right.abs());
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
            match &mut self.writer {
                Writer::Wav(writer) => {
                    writer.write_sample(samples[0])?;
                    writer.write_sample(samples[1])?;
                }
                Writer::Flac(writer) => writer.push(samples[0], samples[1])?,
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Exported, ExportError> {
        match self.writer {
            Writer::Wav(writer) => writer.finalize()?,
            Writer::Flac(writer) => writer.finish()?,
        }
        Ok(Exported {
            peak: self.peak,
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
    /// Inutile si le gain laisse les crêtes sous le plafond.
    limited: bool,
}

impl<'a> Leveler<'a> {
    fn find(
        draft: &'a Path,
        drafted: Exported,
        target: f32,
        progress: &ExportProgress,
    ) -> Result<Self, ExportError> {
        let target = f64::from(target);
        let mut leveler = Self {
            draft,
            gain_db: drafted.loudness.map_or(0.0, |loudness| target - loudness),
            limited: false,
        };
        let peak_db = f64::from(gain_to_db(drafted.peak)) + leveler.gain_db;
        leveler.limited = peak_db > f64::from(CEILING_DB);
        if leveler.limited {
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
            ceiling_db: CEILING_DB,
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
