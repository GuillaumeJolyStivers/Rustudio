#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod audio_panel;
mod automation;
mod collect;
mod cursor;
mod curve;
mod detail;
mod document;
mod export;
mod harmony;
mod kit;
mod loudness_meter;
mod media;
mod mixer;
mod peak_meter;
mod piano;
mod plugins;
mod project;
mod recovery;
mod settings;
mod steps;
mod stretch;
mod strip;
mod sync;
mod takes;
mod tempo;
mod timeline;
mod waveform;

use std::path::PathBuf;

use app::App;
use eframe::egui;

/// En debug, `assert_no_alloc` surveille le vrai callback audio : une allocation
/// y abandonne immédiatement le processus.
#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

fn main() -> eframe::Result {
    // Second processus chargé d'examiner un plugin, qui peut planter.
    let mut arguments = std::env::args_os().skip(1);
    if arguments
        .next()
        .is_some_and(|first| first == daw_plugins::PROBE_ARGUMENT)
    {
        if let Some(path) = arguments.next() {
            daw_plugins::probe_main(path.as_ref());
        }
        return Ok(());
    }
    // `rustudio a.wav b.mp3` crée une piste par fichier ; un fichier `.rustudio`
    // est ouvert comme projet.
    let initial_files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/rustudio.png"))
        .expect("l'icône est un PNG valide");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            // Nom du fichier `.desktop` : c'est ainsi que Linux trouve l'icône.
            .with_app_id("rustudio")
            .with_inner_size([1100.0, 640.0])
            .with_min_inner_size([720.0, 360.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Rustudio",
        options,
        Box::new(move |context| Ok(Box::new(App::new(&context.egui_ctx, initial_files)))),
    )
}
