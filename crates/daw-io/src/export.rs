//! Export du projet en fichier WAV. Bloquant : à appeler depuis un thread de
//! travail.

use std::fmt;
use std::path::Path;

use daw_core::{Command, render_offline};
use hound::{SampleFormat, WavSpec, WavWriter};

const BITS: u16 = 24;
const FULL_SCALE: f32 = ((1 << (BITS - 1)) - 1) as f32;

#[derive(Debug)]
pub struct ExportError(hound::Error);

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "export impossible : {}", self.0)
    }
}

impl std::error::Error for ExportError {}

/// Rend le projet dans `path`, en WAV stéréo 24 bits, et renvoie la crête avant
/// écrêtage : au-delà de 1.0, l'export est saturé.
///
/// Le fichier n'apparaît sous son nom qu'une fois complet : un échec laisse
/// intacte une éventuelle version précédente.
pub fn export_wav(
    path: &Path,
    sample_rate: u32,
    setup: Vec<Command>,
    master_gain: f32,
) -> Result<f32, ExportError> {
    export(path, sample_rate, setup, master_gain, false)
}

/// Comme [`export_wav`], en virgule flottante et sans jamais écrêter : pour rejouer
/// le rendu à la place de ce qui l'a produit.
pub fn bounce_wav(path: &Path, sample_rate: u32, setup: Vec<Command>) -> Result<(), ExportError> {
    export(path, sample_rate, setup, 1.0, true).map(|_| ())
}

fn export(
    path: &Path,
    sample_rate: u32,
    setup: Vec<Command>,
    master_gain: f32,
    float: bool,
) -> Result<f32, ExportError> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partiel");
    let partial = Path::new(&partial);
    let result = write(partial, sample_rate, setup, master_gain, float).and_then(|peak| {
        std::fs::rename(partial, path)?;
        Ok(peak)
    });
    if result.is_err() {
        // Peut ne pas exister si la création a échoué.
        let _ = std::fs::remove_file(partial);
    }
    result.map_err(ExportError)
}

fn write(
    path: &Path,
    sample_rate: u32,
    setup: Vec<Command>,
    master_gain: f32,
    float: bool,
) -> Result<f32, hound::Error> {
    let (bits_per_sample, sample_format) = if float {
        (32, SampleFormat::Float)
    } else {
        (BITS, SampleFormat::Int)
    };
    let spec = WavSpec {
        channels: 2,
        sample_rate,
        bits_per_sample,
        sample_format,
    };
    let mut writer = WavWriter::create(path, spec)?;
    let mut peak = 0.0_f32;
    render_offline(sample_rate, setup, master_gain, |left, right| {
        for sample in left
            .iter()
            .zip(right)
            .flat_map(|(left, right)| [left, right])
        {
            peak = peak.max(sample.abs());
            if float {
                writer.write_sample(*sample)?;
            } else {
                writer.write_sample((sample.clamp(-1.0, 1.0) * FULL_SCALE).round() as i32)?;
            }
        }
        Ok::<(), hound::Error>(())
    })?;
    writer.finalize()?;
    Ok(peak)
}
