//! Réglage du tempo et de la mesure, au début du projet ou en cours de route.

use daw_core::{MAX_TEMPO, MIN_TEMPO, Signature, TempoMap};
use daw_core::{tr, trf};
use eframe::egui::{Button, DragValue, Grid, Ui};

use crate::arrange::{self, Arrange};
use crate::project::Project;

const UNITS: [u8; 4] = [2, 4, 8, 16];

pub fn tempo_value(tempo: &mut f32) -> DragValue<'_> {
    DragValue::new(tempo)
        .range(MIN_TEMPO..=MAX_TEMPO)
        .speed(0.5)
        .max_decimals(1)
        .suffix(" BPM")
}

pub fn signature_name(signature: Signature) -> String {
    format!("{}/{}", signature.beats, signature.unit)
}

/// Renvoie vrai si la mesure change.
pub fn signature_picker(ui: &mut Ui, signature: &mut Signature) -> bool {
    let before = *signature;
    ui.horizontal(|ui| {
        ui.add(
            DragValue::new(&mut signature.beats)
                .range(1..=32)
                .speed(0.1),
        )
        .on_hover_text(tr!("Temps par mesure", "Beats per bar"));
        ui.label("/");
        for unit in UNITS {
            let chosen = signature.unit == unit;
            if ui
                .add(Button::selectable(chosen, unit.to_string()))
                .clicked()
            {
                signature.unit = unit;
            }
        }
    });
    *signature != before
}

/// Menu de la règle, à la position musicale `at`. `bars` : nombre de mesures à ajouter
/// ou à retirer.
pub fn mark_menu(ui: &mut Ui, project: &mut Project, at: f64, bars: &mut usize) -> Option<Arrange> {
    let map = project.tempo_map();
    let section = map.section(at);
    let (mut tempo, mut signature) = (section.tempo, section.signature);
    let place = map.position(map.seconds(at));
    ui.strong(if place.beat == 1 {
        trf!("À partir de la mesure {}", "From bar {}"; place.bar)
    } else {
        trf!("À partir de {}.{}", "From {}.{}"; place.bar, place.beat)
    });
    Grid::new("tempo mark").num_columns(2).show(ui, |ui| {
        ui.label("Tempo");
        if ui.add(tempo_value(&mut tempo)).changed() {
            project.set_tempo_at(at, tempo);
        }
        ui.end_row();
        ui.label(tr!("Mesure", "Time signature"));
        if signature_picker(ui, &mut signature) {
            project.set_signature_at(at, signature);
        }
        ui.end_row();
    });
    if ui
        .button(tr!("Poser un repère ici", "Add a marker here"))
        .clicked()
    {
        project.add_marker(map.seconds(at));
        ui.close();
    }
    if project.changes.iter().any(|mark| mark.is_at(at))
        && ui
            .button(tr!("Supprimer ce changement", "Delete this change"))
            .clicked()
    {
        project.remove_mark(at);
        ui.close();
    }
    ui.separator();
    arrange::bars_menu(ui, &map, nearest_bar(&map, map.seconds(at)), bars)
}

/// Ce qu'un changement montre sur la règle.
pub fn mark_name(mark: &daw_core::TempoMark) -> String {
    let tempo = mark.tempo.map(|tempo| {
        let rounded = (tempo * 10.0).round() / 10.0;
        format!("{rounded} BPM")
    });
    let parts = [mark.signature.map(signature_name), tempo];
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(" ")
}

/// Début de la mesure la plus proche, en noires.
pub fn nearest_bar(map: &TempoMap, seconds: f64) -> f64 {
    map.nearest(map.quarters(seconds.max(0.0)), Some(f64::INFINITY))
}
