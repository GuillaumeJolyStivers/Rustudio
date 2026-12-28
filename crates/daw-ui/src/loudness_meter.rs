//! Niveau perçu de la sortie, en LUFS.

use daw_core::LoudnessHistory;
use eframe::egui::{Sense, Ui, Widget};

#[derive(Default)]
pub struct LoudnessMeter {
    /// Trois dernières secondes, même à l'arrêt.
    recent: LoudnessHistory,
    /// Tout ce qui a été joué depuis le dernier départ.
    programme: LoudnessHistory,
    integrated: Option<f64>,
    playing: bool,
}

impl LoudnessMeter {
    /// `energies` : mesures arrivées depuis la dernière image. Chaque départ de la
    /// lecture recommence la mesure du morceau ; l'arrêt la conserve.
    pub fn update(&mut self, energies: impl Iterator<Item = f64>, playing: bool) {
        if playing && !self.playing {
            self.restart();
        }
        self.playing = playing;
        let mut changed = false;
        for energy in energies {
            self.recent.push(energy);
            if playing {
                self.programme.push(energy);
                changed = true;
            }
        }
        self.recent.forget_old();
        if changed {
            self.integrated = self.programme.integrated();
        }
    }

    pub fn restart(&mut self) {
        self.programme.clear();
        self.integrated = None;
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.weak("LUFS").on_hover_text(
                "Niveau perçu à la sortie, métronome compris. L'export mesure de la même façon.",
            );
            for (label, level, hint) in [
                ("instant", self.recent.momentary(), "0,4 dernière seconde"),
                ("court", self.recent.short_term(), "3 dernières secondes"),
            ] {
                ui.weak(label).on_hover_text(hint);
                ui.monospace(text(level)).on_hover_text(hint);
            }
            ui.weak("morceau");
            let reading = eframe::egui::Label::new(
                eframe::egui::RichText::new(text(self.integrated))
                    .monospace()
                    .strong(),
            );
            let hint = "Depuis le dernier départ, passages silencieux exclus. Clic : recommencer";
            if reading
                .sense(Sense::click())
                .ui(ui)
                .on_hover_text(hint)
                .clicked()
            {
                self.restart();
            }
        });
    }
}

/// Toujours de la même largeur : les chiffres ne dansent pas.
fn text(level: Option<f64>) -> String {
    level.map_or_else(|| "    —".to_owned(), |level| format!("{level:5.1}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Énergie d'un signal à -20 LUFS, puis dix fois plus faible.
    const LOUD: f64 = 0.011_724;
    const SOFT: f64 = LOUD / 10.0;

    #[test]
    fn a_new_start_measures_again_and_a_stop_keeps_the_result() {
        let mut meter = LoudnessMeter::default();
        let read = |meter: &LoudnessMeter| text(meter.integrated);
        meter.update([SOFT; 40].into_iter(), true);
        assert_eq!(read(&meter), "-30.0");
        assert_eq!(text(meter.recent.short_term()), "-30.0");
        meter.update([0.0; 40].into_iter(), false);
        assert_eq!(read(&meter), "-30.0");
        assert_eq!(meter.recent.momentary(), None);
        meter.update([LOUD; 10].into_iter(), true);
        assert_eq!(read(&meter), "-20.0");
        meter.restart();
        meter.update(std::iter::empty(), true);
        assert_eq!(read(&meter), "    —");
    }
}
