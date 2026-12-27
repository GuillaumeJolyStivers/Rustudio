use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::Arc;

use daw_core::{AudioClip, Command, Playlist};
use daw_io::{export_wav, load_clip};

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

#[test]
fn exported_file_reads_back_identically() {
    let dir = TempDir::new("export");
    let path = dir.0.join("mix.wav");
    let peak = export_wav(&path, 48_000, setup(0.5), 1.0).unwrap();
    assert_eq!(peak, 0.5);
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
    assert_eq!(export_wav(&path, 48_000, setup(0.9), 2.0).unwrap(), 1.8);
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
    assert!(export_wav(&path, 48_000, setup(0.5), 1.0).is_err());
    assert!(path.join("ancien").exists());
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
}
