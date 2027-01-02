#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod analyzer;
mod app;
mod arpeggiator;
mod arrange;
mod audio_panel;
mod audition;
mod automation;
mod browser;
mod charge;
mod collect;
mod compare;
mod creator;
mod creator_detail;
mod cursor;
mod curve;
mod detail;
mod digest;
mod document;
mod drums;
mod effect_presets;
mod effects;
mod equalizer;
mod export;
mod folders;
mod harmony;
mod help;
mod hits;
mod installation;
mod joints;
mod kit;
mod knob;
mod links;
mod loudness_meter;
mod media;
mod midi_panel;
mod missing;
mod mixer;
mod names;
#[cfg(target_os = "macos")]
mod opened;
mod pad_loop;
mod peak_meter;
mod piano;
mod piano_rythme;
mod plugins;
mod preferences;
mod project;
mod recovery;
mod reference;
mod rhythm;
mod sample_names;
mod settings;
mod shortcuts;
#[cfg(test)]
mod snapshot;
mod sound_library;
mod sound_params;
mod sound_tools;
mod sounds;
mod steps;
mod stretch;
mod strip;
mod sync;
mod takes;
mod taps;
mod templates;
mod tempo;
mod timeline;
mod tuner;
mod updates;
mod versions;
mod voice;
mod voice_editor;
mod volume;
mod waveform;
mod writer;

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
    if daw_plugins::probe_main(std::env::args_os()) {
        return Ok(());
    }
    // `rustudio agent …` : ligne de commande des agents. Sous Windows, qui ne donne pas de
    // console à ce programme, `rustudio-agent` la remplace.
    let mut arguments = std::env::args_os().skip(1);
    if arguments.next().is_some_and(|first| first == "agent") {
        let arguments = arguments.map(|argument| argument.to_string_lossy().into_owned());
        let done = daw_agent::command_line(arguments.collect());
        std::process::exit(i32::from(!done));
    }
    // `rustudio a.wav b.mp3` crée une piste par fichier ; un fichier `.rustudio`
    // est ouvert comme projet.
    let initial_files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    #[cfg(target_os = "macos")]
    opened::listen();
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
