use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use daw_core::{AudioClip, Command, Playlist};
use std::path::Path;

use daw_core::Loudness;
use daw_io::{Encoding, ExportError, ExportJob, ExportProgress, Exported, export, load_clip};

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("rustudio-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn setup(level: f32) -> Vec<Command> {
    let clip = AudioClip::stereo(vec![level; 3_000], vec![-level / 2.0; 3_000]);
    vec![Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(Playlist::single(Arc::new(clip), 1_000))),
    }]
}

fn job(setup: Vec<Command>, master_gain: f32, encoding: Encoding) -> ExportJob {
    ExportJob {
        sample_rate: 48_000,
        setup,
        master_gain,
        start: 0,
        end: None,
        encoding,
        target_lufs: None,
    }
}

fn run(path: &Path, job: ExportJob) -> Result<Exported, ExportError> {
    export(path, job, &ExportProgress::default())
}

fn read(path: &Path) -> AudioClip {
    load_clip(path, 48_000, &mut |_, _| ControlFlow::Continue(())).unwrap()
}

/// Un peu de tout : silence, son pur, bruit, puis saturation.
fn varied() -> Vec<Command> {
    let mut seed = 1_u32;
    let samples = (0..50_001_u32).map(|frame| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let noise = (seed >> 8) as f32 / (1 << 23) as f32 - 1.0;
        match frame / 10_000 {
            0 => 0.0,
            1 => (frame as f32 * 0.05).sin() * 0.7,
            2 => noise,
            3 => noise * 0.001,
            _ => (frame as f32 * 0.5).sin() * 3.0,
        }
    });
    let left: Vec<f32> = samples.collect();
    let right = left.iter().rev().map(|sample| sample * 0.8).collect();
    let clip = Arc::new(AudioClip::stereo(left, right));
    vec![Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }]
}

/// Un vrai décodeur relit chaque échantillon de la version WAV.
#[test]
fn flac_holds_exactly_what_wav_holds() {
    let dir = TempDir::new("flac");
    for (wav, flac) in [
        (Encoding::Wav16, Encoding::Flac16),
        (Encoding::Wav24, Encoding::Flac24),
    ] {
        let paths = [dir.0.join("a.wav"), dir.0.join("a.flac")];
        let results = [wav, flac].map(|encoding| {
            let path = &paths[usize::from(encoding == flac)];
            run(path, job(varied(), 1.0, encoding)).unwrap()
        });
        assert_eq!(results[0], results[1]);
        let [wav, flac] = [read(&paths[0]), read(&paths[1])];
        assert_eq!(flac.frames(), 50_001);
        assert!(wav.samples() == flac.samples());
        let [wav, flac] = paths.map(|path| std::fs::metadata(path).unwrap().len());
        assert!(flac * 100 < wav * 85, "{flac} octets contre {wav}");
    }
}

#[test]
fn a_float_file_never_clips() {
    let dir = TempDir::new("flottant");
    let path = dir.0.join("mix.wav");
    run(&path, job(setup(0.9), 2.0, Encoding::Wav32)).unwrap();
    assert_eq!(read(&path).samples().unwrap().0[2_000], 1.8);
}

#[test]
fn the_first_sample_is_already_at_the_master_volume() {
    let dir = TempDir::new("debut");
    let path = dir.0.join("mix.wav");
    let clip = Arc::new(AudioClip::mono(vec![0.5; 4_000]));
    let setup = vec![Command::SetPlaylist {
        track: 0,
        playlist: Some(Arc::new(Playlist::single(clip, 0))),
    }];
    run(&path, job(setup, 2.0, Encoding::Wav32)).unwrap();
    assert_eq!(read(&path).samples().unwrap().0[0], 1.0);
}

#[test]
fn a_range_is_cut_or_completed_exactly() {
    let dir = TempDir::new("etendue");
    let path = dir.0.join("mix.wav");
    let ranged = |start, end| ExportJob {
        start,
        end,
        ..job(setup(0.5), 1.0, Encoding::Wav32)
    };
    run(&path, ranged(990, Some(1_010))).unwrap();
    let clip = read(&path);
    let left = clip.samples().unwrap().0;
    assert_eq!(left.len(), 20);
    assert_eq!((left[9], left[10]), (0.0, 0.5));
    // Le son va de 1 000 à 4 000.
    run(&path, ranged(3_000, Some(9_000))).unwrap();
    let clip = read(&path);
    let left = clip.samples().unwrap().0;
    assert_eq!(left.len(), 6_000);
    assert_eq!((left[999], left[1_000]), (0.5, 0.0));
    run(&path, ranged(3_500, None)).unwrap();
    assert_eq!(read(&path).frames(), 500);
}

#[test]
fn a_target_level_is_reached_under_the_ceiling() {
    let dir = TempDir::new("niveau");
    let path = dir.0.join("mix.wav");
    let ceiling = 10_f32.powf(-1.0 / 20.0);
    // Un son régulier, puis un autre dont les crêtes gênent.
    for (peak_every, target) in [(1, -20.0), (40, -14.0)] {
        let samples = (0..192_000).map(|frame| {
            let strong = frame / 1_200 % peak_every == 0;
            (frame as f32 * 0.13).sin() * if strong { 0.5 } else { 0.05 }
        });
        let clip = Arc::new(AudioClip::mono(samples.collect()));
        let setup = vec![Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(Playlist::single(clip, 0))),
        }];
        let job = ExportJob {
            target_lufs: Some(target),
            ..job(setup, 1.0, Encoding::Wav24)
        };
        let result = run(&path, job).unwrap();
        let clip = read(&path);
        assert_eq!(clip.frames(), 192_000);
        let (left, right) = clip.samples().unwrap();
        let mut meter = Loudness::new(48_000);
        meter.push(left, right);
        let found = meter.integrated().unwrap();
        assert!((found - f64::from(target)).abs() < 0.2, "{found}");
        assert!((found - result.loudness.unwrap()).abs() < 0.01);
        assert!(left.iter().all(|sample| sample.abs() <= ceiling + 1.0e-6));
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
    }
}

#[test]
fn a_cancelled_export_leaves_nothing() {
    let dir = TempDir::new("abandon");
    let progress = ExportProgress::default();
    progress.cancel();
    let path = dir.0.join("mix.wav");
    let result = export(&path, job(setup(0.5), 1.0, Encoding::Flac24), &progress);
    assert!(matches!(result, Err(ExportError::Cancelled)));
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
}

#[test]
fn exported_file_reads_back_identically() {
    let dir = TempDir::new("export");
    let path = dir.0.join("mix.wav");
    let result = run(&path, job(setup(0.5), 1.0, Encoding::Wav24)).unwrap();
    assert_eq!(result.peak, 0.5);
    let clip = load_clip(&path, 48_000, &mut |_, _| ControlFlow::Continue(())).unwrap();
    assert_eq!(clip.frames(), 4_000);
    assert_eq!(clip.samples().unwrap().0[999], 0.0);
    assert!((clip.samples().unwrap().0[1_000] - 0.5).abs() < 1.0e-6);
    assert!((clip.samples().unwrap().1[3_999] + 0.25).abs() < 1.0e-6);
}

#[test]
fn clipping_is_reported_and_limited() {
    let dir = TempDir::new("sature");
    let path = dir.0.join("mix.wav");
    let result = run(&path, job(setup(0.9), 2.0, Encoding::Wav24)).unwrap();
    assert_eq!(result.peak, 1.8);
    let clip = load_clip(&path, 48_000, &mut |_, _| ControlFlow::Continue(())).unwrap();
    assert!((clip.samples().unwrap().0[2_000] - 1.0).abs() < 1.0e-6);
}

#[test]
fn failure_keeps_the_previous_file() {
    let dir = TempDir::new("echec");
    // Un dossier occupe le nom demandé : le renommage final échoue.
    let path = dir.0.join("mix.wav");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("ancien"), b"x").unwrap();
    assert!(run(&path, job(setup(0.5), 1.0, Encoding::Wav24)).is_err());
    assert!(path.join("ancien").exists());
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
}
