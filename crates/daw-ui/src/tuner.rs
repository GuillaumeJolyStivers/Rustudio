//! Accordeur : note la plus proche de ce que l'entrée reçoit, et son écart.

use daw_core::{tr, trf};
use daw_io::{PitchFinder, frequency_of};
use eframe::egui::{Align2, Color32, Context, FontId, Sense, Stroke, Window, pos2, vec2};

/// D'une basse à cinq cordes au haut d'une guitare ou d'une voix.
const LOWEST: f64 = 27.0;
const HIGHEST: f64 = 1_500.0;
/// Écart, en centièmes de demi-ton, qui passe pour juste.
const TUNED_CENTS: f64 = 3.0;
/// Part d'une mesure dans la valeur affichée : l'aiguille ne tremble pas.
const WEIGHT: f64 = 0.35;
/// Mesures manquées avant d'effacer la note : une corde qui s'éteint reste lisible.
const PATIENCE: u32 = 20;
const GOOD: Color32 = Color32::from_rgb(90, 180, 90);
const WRONG: Color32 = Color32::from_rgb(230, 150, 60);

#[derive(Default)]
pub struct Tuner {
    pub open: bool,
    finder: Option<(u32, PitchFinder)>,
    /// Derniers échantillons reçus.
    recent: Vec<f32>,
    /// Hauteur affichée, en demi-tons.
    pitch: Option<f64>,
    missed: u32,
}

/// Note la plus proche, et écart en centièmes de demi-ton.
fn nearest(pitch: f64) -> (u8, f64) {
    let note = pitch.round().clamp(0.0, 127.0);
    (note as u8, (pitch - note) * 100.0)
}

impl Tuner {
    /// Reçoit le son de l'entrée depuis la dernière image.
    pub fn listen(&mut self, sample_rate: u32, samples: impl Iterator<Item = f32>) {
        if self
            .finder
            .as_ref()
            .is_none_or(|(rate, _)| *rate != sample_rate)
        {
            self.finder = Some((sample_rate, PitchFinder::new(sample_rate, LOWEST..HIGHEST)));
            self.recent.clear();
        }
        let Some((_, finder)) = &mut self.finder else {
            return;
        };
        let count = self.recent.len();
        self.recent.extend(samples);
        let span = finder.span();
        if self.recent.len() == count || self.recent.len() < span {
            return;
        }
        self.recent.drain(..self.recent.len() - span);
        match finder.pitch(&self.recent) {
            Some(heard) => {
                self.missed = 0;
                // Une autre note s'affiche aussitôt.
                let last = self.pitch.filter(|last| (last - heard).abs() < 0.7);
                self.pitch = Some(last.map_or(heard, |last| last + (heard - last) * WEIGHT));
            }
            None => {
                self.missed += 1;
                if self.missed > PATIENCE {
                    self.pitch = None;
                }
            }
        }
    }

    pub fn silence(&mut self) {
        self.recent.clear();
        self.pitch = None;
    }

    /// `input` : nom de l'entrée écoutée, si elle est ouverte.
    pub fn show(&mut self, ctx: &Context, input: Option<&str>) {
        let mut open = self.open;
        Window::new(tr!("Accordeur", "Tuner"))
            .open(&mut open)
            .resizable(false)
            .collapsible(false)
            .show(ctx, |ui| {
                let (rect, response) = ui.allocate_exact_size(vec2(260.0, 130.0), Sense::hover());
                let painter = ui.painter_at(rect);
                let visuals = ui.visuals();
                let weak = visuals.weak_text_color();
                let scale = rect
                    .shrink2(vec2(20.0, 0.0))
                    .with_min_y(rect.bottom() - 44.0);
                let x = |cents: f64| scale.center().x + (cents / 50.0) as f32 * scale.width() / 2.0;
                for cents in [-50, -25, 0, 25, 50] {
                    let height = if cents == 0 { 20.0 } else { 10.0 };
                    let top = scale.top() + 20.0 - height;
                    painter.vline(
                        x(f64::from(cents)),
                        top..=scale.top() + 20.0,
                        Stroke::new(1.0, weak),
                    );
                }
                let Some(pitch) = self.pitch else {
                    let text = if input.is_some() {
                        tr!("Jouez une note", "Play a note")
                    } else {
                        tr!("Entrée fermée", "Input closed")
                    };
                    painter.text(
                        rect.center_top() + vec2(0.0, 34.0),
                        Align2::CENTER_CENTER,
                        text,
                        FontId::proportional(18.0),
                        weak,
                    );
                    return;
                };
                let (note, cents) = nearest(pitch);
                let color = if cents.abs() <= TUNED_CENTS {
                    GOOD
                } else {
                    WRONG
                };
                let name = crate::kit::key_name(note);
                painter.text(
                    rect.center_top() + vec2(0.0, 30.0),
                    Align2::CENTER_CENTER,
                    &name,
                    FontId::proportional(44.0),
                    color,
                );
                let needle = x(cents);
                painter.vline(
                    needle,
                    scale.top() - 4.0..=scale.top() + 20.0,
                    Stroke::new(3.0, color),
                );
                let reading = trf!("{cents:+.0} centièmes · {:.1} Hz", "{cents:+.0} cents · {:.1} Hz"; frequency_of(pitch));
                painter.text(
                    pos2(rect.center().x, rect.bottom() - 2.0),
                    Align2::CENTER_BOTTOM,
                    &reading,
                    FontId::proportional(13.0),
                    visuals.text_color(),
                );
                response.widget_info(|| {
                    eframe::egui::WidgetInfo::labeled(
                        eframe::egui::Role::Label,
                        true,
                        format!("{name}, {reading}"),
                    )
                });
                if let Some(input) = input {
                    ui.weak(input);
                }
            });
        self.open = open;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(frequency: f64, seconds: f64) -> Vec<f32> {
        let samples = (0..(seconds * 48_000.0) as usize).map(|index| {
            let phase = std::f64::consts::TAU * frequency * index as f64 / 48_000.0;
            (0.2 * phase.sin() + 0.15 * (2.0 * phase).sin() + 0.1 * (3.0 * phase).sin()) as f32
        });
        samples.collect()
    }

    #[test]
    fn strings_are_named_with_their_gap() {
        // Les six cordes d'une guitare et le si grave d'une basse, 12 centièmes trop bas.
        for note in [23_u8, 40, 45, 50, 55, 59, 64] {
            let mut tuner = Tuner::default();
            let sound = string(frequency_of(f64::from(note) - 0.12), 0.5);
            for block in sound.chunks(800) {
                tuner.listen(48_000, block.iter().copied());
            }
            let (found, cents) = nearest(tuner.pitch.unwrap());
            assert_eq!(found, note);
            assert!((cents + 12.0).abs() < 2.0, "{cents}");
        }
    }

    #[test]
    fn a_note_stays_a_moment_then_leaves() {
        let mut tuner = Tuner::default();
        tuner.listen(48_000, string(110.0, 0.3).into_iter());
        for _ in 0..PATIENCE {
            tuner.listen(48_000, [0.0; 4_800].into_iter());
        }
        assert!(tuner.pitch.is_some());
        tuner.listen(48_000, [0.0; 4_800].into_iter());
        assert_eq!(tuner.pitch, None);
    }
}
