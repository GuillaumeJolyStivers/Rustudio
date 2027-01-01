use std::io;
use std::sync::Arc;

use crate::engine::{AudioProcessor, Command, build};
use crate::team::Helpers;

const BLOCK_FRAMES: usize = 1024;
/// Prolongement maximal après le contenu, pour la fin d'une réverbération. Un écho
/// lent et très répété en demande beaucoup.
const MAX_TAIL_SECONDS: u32 = 120;
/// De même pour un plugin, qui peut jouer sans fin.
const MAX_PLUGIN_TAIL_SECONDS: u32 = 10;
/// Un plugin muet aussi longtemps a fini.
const QUIET_SECONDS: u32 = 1;
/// -80 dB.
const QUIET: f32 = 1.0e-4;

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
    sink: impl FnMut(&[f32], &[f32]) -> Result<(), E>,
) -> Result<(), E> {
    render_range(sample_rate, setup, master_gain, (0, None), sink)
}

/// Comme [`render_offline`], pour ne garder qu'un passage : son début, et sa fin s'il
/// doit être coupé net ou complété par du silence. Tout ce qui précède est rendu quand
/// même, puis jeté : l'état des notes et des effets est celui de la lecture. `sink`
/// reçoit alors des blocs vides, pour pouvoir interrompre.
pub fn render_range<E: From<io::Error>>(
    sample_rate: u32,
    setup: impl IntoIterator<Item = Command>,
    master_gain: f32,
    (start, end): (u64, Option<u64>),
    mut sink: impl FnMut(&[f32], &[f32]) -> Result<(), E>,
) -> Result<(), E> {
    let (handle, mut processor) = build(sample_rate, 1, 0, Helpers::available(|work| work()));
    handle.set_master_gain(master_gain);
    // Sans quoi le début glisserait de 0 dB vers le volume voulu.
    processor.settle_master_gain();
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
    // Le retard des effets est rendu en plus, puis retiré du début.
    let latency = processor.latency() as u64;
    let mut skip = start + latency;
    let mut remaining = end.unwrap_or(processor.content_end());
    if remaining > 0 {
        remaining += latency;
    }
    while remaining > 0 {
        let frames = remaining.min(BLOCK_FRAMES as u64) as usize;
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        processor.load(frames)?;
        processor.process(left, right);
        let late = skip.min(frames as u64) as usize;
        skip -= late as u64;
        sink(&left[late..], &right[late..])?;
        remaining -= frames as u64;
    }
    if end.is_none() && processor.content_end() > 0 && processor.is_ringing() {
        render_tail(&mut processor, sample_rate, &mut sink)?;
    }
    Ok(())
}

/// Laisse les effets et les plugins s'éteindre. Le silence final n'est pas écrit.
fn render_tail<E>(
    processor: &mut AudioProcessor,
    sample_rate: u32,
    sink: &mut impl FnMut(&[f32], &[f32]) -> Result<(), E>,
) -> Result<(), E> {
    let blocks = |seconds: u32| (seconds * sample_rate) as usize / BLOCK_FRAMES;
    let silence = [0.0; BLOCK_FRAMES];
    let mut quiet = 0;
    for block in 0..blocks(MAX_TAIL_SECONDS) {
        let echoing = processor.has_echo();
        if !echoing && (!processor.is_ringing() || block >= blocks(MAX_PLUGIN_TAIL_SECONDS)) {
            break;
        }
        let (mut left, mut right) = ([0.0; BLOCK_FRAMES], [0.0; BLOCK_FRAMES]);
        processor.process(&mut left, &mut right);
        if left.iter().chain(&right).all(|sample| sample.abs() < QUIET) {
            quiet += 1;
            if !echoing && quiet >= blocks(QUIET_SECONDS) {
                break;
            }
            continue;
        }
        // Un écho peut suivre un silence.
        for _ in 0..std::mem::take(&mut quiet) {
            sink(&silence, &silence)?;
        }
        sink(&left, &right)?;
    }
    Ok(())
}
