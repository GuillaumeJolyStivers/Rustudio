//! Niveau perçu de la sortie, en LUFS.

use crate::names::region;
use daw_core::LoudnessHistory;
use daw_core::dsp::gain_to_db;
use daw_core::tr;
use eframe::egui::{Sense, Ui, Widget};

#[derive(Default)]
pub struct LoudnessMeter {
    /// Trois dernières secondes, même à l'arrêt.
    recent: LoudnessHistory,
    /// Tout ce qui a été joué depuis le dernier départ.
    programme: LoudnessHistory,
    integrated: Option<f64>,
    /// Crête vraie, depuis le même départ.
    true_peak: f32,
    /// Niveau du morceau pour le comparer à un autre : ne suit pas les premiers instants
    /// d'une lecture.
    settled: Option<f64>,
    playing: bool,
}

impl LoudnessMeter {
    /// `energies` : mesures arrivées depuis la dernière image. Chaque départ de la
    /// lecture recommence la mesure du morceau ; l'arrêt la conserve.
    pub fn update(&mut self, energies: impl Iterator<Item = f64>, true_peak: f32, playing: bool) {
        if playing && !self.playing {
            self.restart();
        }
        self.true_peak = self.true_peak.max(true_peak);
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
            if self.programme.short_term().is_some() {
                self.settled = self.integrated.or(self.settled);
            }
        }
    }

    pub fn restart(&mut self) {
        self.programme.clear();
        self.integrated = None;
        self.true_peak = 0.0;
    }

    /// Niveau du mixage, en LUFS, mesuré sur trois secondes au moins.
    pub fn settled(&self) -> Option<f64> {
        self.settled
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.weak("LUFS").on_hover_text(tr!(
                "Niveau perçu à la sortie, métronome compris. L'export mesure de la \
                 même façon.",
                "Perceived level at the output, metronome included. Exports are \
                 measured the same way."
            ));
            for (label, level, hint) in [
                (
                    tr!("instant", "now"),
                    self.recent.momentary(),
                    tr!("0,4 dernière seconde", "last 0.4 seconds"),
                ),
                (
                    tr!("court", "short"),
                    self.recent.short_term(),
                    tr!("3 dernières secondes", "last 3 seconds"),
                ),
            ] {
                ui.weak(label).on_hover_text(hint);
                ui.monospace(text(level)).on_hover_text(hint);
            }
            ui.weak(tr!("morceau", "song"));
            let reading = eframe::egui::Label::new(
                eframe::egui::RichText::new(text(self.integrated))
                    .monospace()
                    .strong(),
            );
            let hint = tr!(
                "Depuis le dernier départ, passages silencieux exclus. Clic : recommencer",
                "Since playback last started, silent passages excluded. Click: start again"
            );
            let reading = reading.sense(Sense::click()).ui(ui).on_hover_text(hint);
            let value = self
                .integrated
                .map_or(String::new(), |level| format!("{level:.1}"));
            region(
                &reading,
                tr!("Niveau du morceau", "Loudness of the song"),
                &value,
            );
            if reading.clicked() {
                self.restart();
            }
            let peak = gain_to_db(self.true_peak);
            let hint = tr!(
                "Crête entre les échantillons, depuis le dernier départ. Au-dessus de \
                 -1 dB, un fichier compressé peut saturer à l'écoute.",
                "Peak between samples, since playback last started. Above -1 dB, a \
                 compressed file may clip when played."
            );
            ui.weak(tr!("crête vraie", "true peak")).on_hover_text(hint);
            let shown = (self.true_peak > 0.0).then_some(f64::from(peak));
            let reading = eframe::egui::RichText::new(text(shown)).monospace();
            ui.label(if peak > 0.0 {
                reading.color(ui.visuals().error_fg_color)
            } else {
                reading
            })
            .on_hover_text(hint);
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
        meter.update([SOFT; 40].into_iter(), 0.5, true);
        assert_eq!(read(&meter), "-30.0");
        assert_eq!(text(meter.recent.short_term()), "-30.0");
        meter.update([0.0; 40].into_iter(), 0.0, false);
        assert_eq!(read(&meter), "-30.0");
        assert_eq!(meter.recent.momentary(), None);
        meter.update([LOUD; 10].into_iter(), 0.25, true);
        assert_eq!(read(&meter), "-20.0");
        assert_eq!(meter.true_peak, 0.25);
        // Trop court pour changer le niveau de comparaison.
        assert_eq!(text(meter.settled()), "-30.0");
        meter.restart();
        meter.update(std::iter::empty(), 0.0, true);
        assert_eq!(read(&meter), "    —");
    }
}
