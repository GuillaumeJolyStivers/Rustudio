//! Charge de calcul : en bas de la fenêtre, et le détail par piste dans la sienne.

use daw_core::{EngineHandle, Strip};
use eframe::egui::{Context, Grid, ProgressBar, ScrollArea, Ui, Window};

use crate::project::Project;

/// Au-delà, le son risque de se couper.
const HIGH: f32 = 0.8;
/// En dessous, une tranche ne vaut pas une ligne.
const SMALLEST: f32 = 0.001;

#[derive(Default)]
pub struct LoadPanel {
    open: bool,
}

fn percent(load: f32) -> String {
    if load < 0.095 {
        format!("{:.1} %", load * 100.0).replace('.', ",")
    } else {
        format!("{:.0} %", load * 100.0)
    }
}

/// Tranches qui calculent, les plus lourdes d'abord.
fn busiest(project: &Project, load: impl Fn(Strip) -> f32) -> Vec<(String, f32)> {
    let tracks = project.tracks.iter().enumerate();
    let tracks = tracks.map(|(index, track)| (track.name.clone(), Strip::Track(index)));
    let buses = project.buses.iter().enumerate();
    let buses = buses.map(|(index, bus)| (bus.name.clone(), Strip::Bus(index)));
    let master = ("Mixage général".to_owned(), Strip::Master);
    let strips = tracks.chain(buses).chain([master]);
    let mut loads: Vec<_> = strips.map(|(name, strip)| (name, load(strip))).collect();
    loads.retain(|(_, load)| *load >= SMALLEST);
    loads.sort_by(|a, b| b.1.total_cmp(&a.1));
    loads
}

impl LoadPanel {
    pub fn status(&mut self, ui: &mut Ui, total: f32) {
        let mut text = eframe::egui::RichText::new(format!("Charge : {}", percent(total))).weak();
        if total > HIGH {
            text = text.color(ui.visuals().warn_fg_color);
        }
        ui.toggle_value(&mut self.open, text).on_hover_text(
            "Part du temps disponible que prend le calcul du son. À 100 %, le son se coupe. \
             Cliquez pour voir ce que demande chaque piste.",
        );
    }

    pub fn show(&mut self, ctx: &Context, project: &Project, engine: &EngineHandle) {
        let loads = |strip| engine.strip_load(strip);
        Window::new("Charge par piste")
            .open(&mut self.open)
            .default_width(320.0)
            .show(ctx, |ui| table(ui, &busiest(project, loads)));
    }
}

fn table(ui: &mut Ui, loads: &[(String, f32)]) {
    ui.weak("Part d'un cœur du processeur. Les pistes se répartissent entre plusieurs.");
    if loads.is_empty() {
        ui.label("Rien ne calcule pour l'instant : lancez la lecture.");
        return;
    }
    let highest = loads[0].1;
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        Grid::new("charge")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (name, load) in loads {
                    ui.label(name);
                    ui.add(
                        ProgressBar::new(load / highest)
                            .desired_width(160.0)
                            .text(percent(*load)),
                    );
                    ui.end_row();
                }
            });
    });
    ui.weak("Une piste trop lourde ? Clic droit sur son nom, « Geler ».");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;

    #[test]
    fn the_heaviest_strips_come_first() {
        let mut project = project(vec![Vec::new(), Vec::new(), Vec::new()]);
        project.tracks[1].name = "Basse".to_owned();
        let load = |strip| match strip {
            Strip::Track(1) => 0.25,
            Strip::Track(2) => 0.000_1,
            Strip::Master => 0.03,
            _ => 0.0,
        };
        let busy = busiest(&project, load);
        let names: Vec<_> = busy.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Basse", "Mixage général"]);
        assert_eq!([0.25, 0.031].map(percent), ["25 %", "3,1 %"]);
    }
}
