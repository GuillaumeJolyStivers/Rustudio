//! Fenêtre des appareils MIDI : boutons liés et horloge envoyée.

use daw_core::tr;
use eframe::egui::{Context, Ui, Window};

use crate::links;
use crate::project::Project;

#[derive(Default)]
pub struct MidiPanel {
    pub open: bool,
}

impl MidiPanel {
    /// `outputs` : sorties branchées. `opened` : celles que Rustudio utilise ; faux si une
    /// autre application les garde. Renvoie vrai si `clocks` a changé.
    pub fn show(
        &mut self,
        ctx: &Context,
        project: &mut Project,
        outputs: &[String],
        opened: &[(String, bool)],
        clocks: &mut Vec<String>,
    ) -> bool {
        let before = clocks.clone();
        Window::new(tr!("Appareils MIDI", "MIDI devices"))
            .open(&mut self.open)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.strong(tr!("Boutons liés", "Linked knobs"));
                links::list(ui, project);
                ui.separator();
                ui.strong(tr!("Horloge MIDI envoyée", "MIDI clock sent"));
                ui.weak(tr!(
                    "Les appareils cochés suivent le tempo, le départ et l'arrêt de la lecture.",
                    "The checked devices follow the tempo, start and stop of playback."
                ));
                clock_choice(ui, outputs, opened, clocks);
                ui.separator();
                ui.strong(tr!("Synthétiseurs extérieurs", "External synthesizers"));
                ui.weak(tr!(
                    "Dans l'éditeur de notes d'une piste MIDI, choisissez « Appareil \
                     extérieur » à la place de l'instrument. Pour garder son audio, \
                     enregistrez-le ensuite sur une piste audio.",
                    "In the note editor of a MIDI track, choose “External device” instead \
                     of the instrument. To keep its audio, then record it on an audio \
                     track."
                ));
            });
        *clocks != before
    }
}

fn clock_choice(
    ui: &mut Ui,
    outputs: &[String],
    opened: &[(String, bool)],
    clocks: &mut Vec<String>,
) {
    if outputs.is_empty() && clocks.is_empty() {
        ui.label(tr!(
            "Aucune sortie MIDI branchée.",
            "No MIDI output plugged in."
        ));
    }
    let absent = clocks.iter().filter(|name| !outputs.contains(name));
    let names: Vec<String> = outputs.iter().chain(absent).cloned().collect();
    for name in names {
        let mut checked = clocks.contains(&name);
        ui.horizontal(|ui| {
            if ui.checkbox(&mut checked, &name).changed() {
                if checked {
                    clocks.push(name.clone());
                } else {
                    clocks.retain(|known| *known != name);
                }
            }
            state(ui, &name, outputs, opened);
        });
    }
}

/// Dit pourquoi un appareil demandé ne reçoit rien.
pub fn state(ui: &mut Ui, name: &str, outputs: &[String], opened: &[(String, bool)]) {
    let color = ui.visuals().warn_fg_color;
    if !outputs.iter().any(|known| known == name) {
        ui.colored_label(color, tr!("débranché", "unplugged"));
    } else if opened.iter().any(|(known, open)| known == name && !open) {
        ui.colored_label(
            color,
            tr!("occupé par un autre logiciel", "used by another program"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::Snapshot;
    use daw_core::Strip;
    use eframe::egui::{Pos2, RawInput, Rect, vec2};

    #[test]
    fn the_window_lists_links_and_devices() {
        let mut project = Project::default();
        project.add_track();
        let shown = links::shown(&project, Strip::Track(0), crate::automation::Target::Volume);
        project.link(links::tests::knob(21), Strip::Track(0), &shown);
        let ctx = Context::default();
        let mut panel = MidiPanel { open: true };
        let mut clocks = vec!["Ancienne boîte".to_owned()];
        let outputs = ["Minilogue".to_owned(), "Boîte à rythme".to_owned()];
        let opened = [("Boîte à rythme".to_owned(), false)];
        let mut image = Snapshot::new();
        for frame in 0..4 {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520.0, 360.0))),
                time: Some(f64::from(frame)),
                ..RawInput::default()
            };
            let output = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                assert!(!panel.show(&ctx, &mut project, &outputs, &opened, &mut clocks));
            });
            image.take(&ctx, output, (frame == 3).then_some("appareils-midi"));
        }
        assert_eq!(project.links().len(), 1);
    }
}
