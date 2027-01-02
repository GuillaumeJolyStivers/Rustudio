//! Écoute sans haut-parleurs : rend un passage, le mesure, et peut le rendre en MP3.

use super::*;

/// Débit de l'extrait : assez pour juger un mixage, et léger à transmettre.
const EXCERPT_KBPS: u32 = 128;
/// Limites entre graves, médiums et aigus, en Hz.
const SPLITS: [f32; 2] = [250.0, 4_000.0];

#[derive(Debug, Clone, PartialEq)]
pub struct Heard {
    pub measured: Exported,
    /// Part de l'énergie dans les graves, les médiums et les aigus. Nulles pour du silence.
    pub bands: [f32; 3],
    pub mp3: Option<Vec<u8>>,
}

/// Passe-bas du premier ordre, juste jusque dans l'aigu.
#[derive(Clone, Copy, Default)]
struct Slow(f32);

impl Slow {
    fn next(&mut self, sample: f32, amount: f32) -> f32 {
        let step = (sample - self.0) * amount;
        let low = self.0 + step;
        self.0 = low + step;
        low
    }
}

/// Rend `job`, dont le format et le niveau ne comptent pas. `draft` nomme des fichiers
/// temporaires, supprimés à la fin. Bloquant.
pub fn listen(
    draft: &Path,
    job: ExportJob,
    sound: bool,
    progress: &ExportProgress,
) -> Result<Heard, ExportError> {
    let files = ["rendu", "taux", "mp3"].map(|extension| draft.with_extension(extension));
    let heard = listen_through(&files, job, sound, progress);
    for file in &files {
        // Peut ne pas exister.
        let _ = std::fs::remove_file(file);
    }
    heard
}

fn listen_through(
    [draft, converted, mp3]: &[std::path::PathBuf; 3],
    job: ExportJob,
    sound: bool,
    progress: &ExportProgress,
) -> Result<Heard, ExportError> {
    let sample_rate = job.sample_rate;
    let job = ExportJob {
        encoding: Encoding::Wav32,
        ..job
    };
    let measured = render(draft, job, progress)?;
    let bands = bands(draft, sample_rate)?;
    let mp3 = if sound {
        let rate = Encoding::Mp3.rate(sample_rate);
        let (source, drafted) = if rate == sample_rate {
            (draft, measured)
        } else {
            (converted, convert(draft, converted, rate, progress)?)
        };
        let create = || Encoder::create(mp3, rate, Encoding::Mp3, EXCERPT_KBPS);
        encode_under_ceiling(source, drafted, (None, true), create, progress)?;
        Some(std::fs::read(mp3)?)
    } else {
        None
    };
    Ok(Heard {
        measured,
        bands,
        mp3,
    })
}

fn bands(path: &Path, sample_rate: u32) -> Result<[f32; 3], ExportError> {
    let mut reader = WavReader::open(path)?;
    let amounts = SPLITS.map(|hz| {
        let turn = (std::f32::consts::PI * hz / sample_rate as f32).tan();
        turn / (1.0 + turn)
    });
    // Deux fois chaque filtre, sur chaque canal.
    let mut filters = [[[Slow::default(); 2]; 2]; 2];
    let (mut energies, mut whole) = ([0.0_f64; 3], 0.0);
    for (rank, sample) in reader.samples::<f32>().enumerate() {
        let sample = sample?;
        let [low, high] = &mut filters[rank % 2];
        let low = low
            .iter_mut()
            .fold(sample, |sample, filter| filter.next(sample, amounts[0]));
        let high = high.iter_mut().fold(sample, |sample, filter| {
            sample - filter.next(sample, amounts[1])
        });
        let energy = |sample: f32| f64::from(sample) * f64::from(sample);
        energies[0] += energy(low);
        energies[2] += energy(high);
        whole += energy(sample);
    }
    // Les filtres décalent le signal : ce sont les énergies qui se retranchent, pas les sons.
    energies[1] = (whole - energies[0] - energies[2]).max(0.0);
    let total: f64 = energies.iter().sum();
    Ok(energies.map(|energy| {
        if total > 0.0 {
            (energy / total) as f32
        } else {
            0.0
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_follow_the_pitch() {
        let path = std::env::temp_dir().join(format!("rustudio-bandes-{}.wav", std::process::id()));
        for (rank, hz) in [60.0, 1_000.0, 12_000.0].into_iter().enumerate() {
            let mut encoder = Encoder::create(&path, 48_000, Encoding::Wav32, 0).unwrap();
            let sine: Vec<f32> = (0..48_000)
                .map(|frame| (frame as f32 / 48_000.0 * hz * std::f32::consts::TAU).sin() * 0.5)
                .collect();
            encoder.write(&sine, &sine).unwrap();
            encoder.finish().unwrap();
            let shares = bands(&path, 48_000).unwrap();
            assert!(shares[rank] > 0.7, "{hz} Hz : {shares:?}");
            assert!((shares.iter().sum::<f32>() - 1.0).abs() < 1.0e-3);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn silence_is_heard_as_silence_and_leaves_no_file() {
        let draft = std::env::temp_dir().join(format!("rustudio-ecoute-{}", std::process::id()));
        let job = ExportJob {
            sample_rate: 96_000,
            setup: Vec::new(),
            master_gain: 1.0,
            start: 0,
            end: Some(96_000),
            encoding: Encoding::Wav16,
            kbps: 0,
            target_lufs: None,
            capped: false,
        };
        let heard = listen(&draft, job, true, &ExportProgress::default()).unwrap();
        assert_eq!((heard.measured.loudness, heard.bands), (None, [0.0; 3]));
        assert!(heard.mp3.is_some_and(|mp3| !mp3.is_empty()));
        for extension in ["rendu", "taux", "mp3"] {
            assert!(!draft.with_extension(extension).exists());
        }
    }
}
