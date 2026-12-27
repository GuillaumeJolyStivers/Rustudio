use std::io;
use std::sync::Arc;

use crate::engine::{Command, build};

const BLOCK_FRAMES: usize = 1024;

/// Rend tout le projet aussi vite que possible, avec le même code que la lecture.
///
/// `setup` décrit les pistes. `sink` reçoit les blocs gauche/droite dans l'ordre,
/// sans écrêtage ; une erreur de sa part interrompt le rendu. Contrairement à la
/// lecture, aucun fondu n'adoucit le début : l'attaque du premier son est intacte.
/// Les clips sur disque sont attendus, et une erreur de lecture interrompt aussi le
/// rendu.
pub fn render_offline<E: From<io::Error>>(
    sample_rate: u32,
    setup: impl IntoIterator<Item = Command>,
    master_gain: f32,
    mut sink: impl FnMut(&[f32], &[f32]) -> Result<(), E>,
) -> Result<(), E> {
    let (handle, mut processor) = build(sample_rate, 1, 0);
    handle.set_master_gain(master_gain);
    for mut command in setup {
        if let Command::SetPlaylist {
            playlist: Some(playlist),
            ..
        } = &mut command
            && playlist.reads_disk()
        {
            *playlist = Arc::new(playlist.detached());
        }
        processor.execute(command);
    }
    processor.execute(Command::Play);

    let (mut left, mut right) = ([0.0; BLOCK_FRAMES], [0.0; BLOCK_FRAMES]);
    let mut remaining = processor.content_end();
    while remaining > 0 {
        let frames = remaining.min(BLOCK_FRAMES as u64) as usize;
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        processor.load(frames)?;
        processor.process(left, right);
        sink(left, right)?;
        remaining -= frames as u64;
    }
    Ok(())
}
