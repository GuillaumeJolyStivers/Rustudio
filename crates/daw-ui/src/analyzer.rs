//! Analyse de ce qui sort : spectre, largeur stéréo, et comparaison à un morceau de
//! référence.

use daw_core::{tr, trf};
use std::path::PathBuf;

use eframe::egui::{
    Align2, Color32, Context, FontId, Rect, RichText, Sense, Slider, Stroke, Ui, Window, pos2, vec2,
};

use crate::equalizer::{Spectrum, frequency_grid};
use crate::media::file_name;
use crate::reference::{Measured, Reference};

const HEIGHT: f32 = 200.0;
/// Durée sur laquelle la corrélation se mesure.
const MEMORY_SECONDS: f64 = 0.3;
/// Puissance moyenne sous laquelle il n'y a rien à comparer : -80 dB.
const SILENCE: f64 = 1.0e-8;
const MIDDLE: Color32 = Color32::from_rgb(90, 160, 235);
const SIDES: Color32 = Color32::from_rgb(240, 160, 70);
const OPPOSED: Color32 = Color32::from_rgb(225, 75, 65);

/// Ressemblance des deux canaux : 1 identiques, 0 sans rapport, -1 opposés.
#[derive(Default)]
struct Correlation {
    left: f64,
    right: f64,
    both: f64,
}

impl Correlation {
    fn feed(&mut self, samples: &[[f32; 2]], sample_rate: u32) {
        let keep = (-1.0 / (MEMORY_SECONDS * f64::from(sample_rate))).exp();
        for [left, right] in samples.iter().map(|pair| pair.map(f64::from)) {
            self.left = self.left * keep + left * left * (1.0 - keep);
            self.right = self.right * keep + right * right * (1.0 - keep);
            self.both = self.both * keep + left * right * (1.0 - keep);
        }
    }

    /// `None` : un canal est muet.
    fn value(&self) -> Option<f32> {
        let heard = self.left > SILENCE && self.right > SILENCE;
        heard.then(|| (self.both / (self.left * self.right).sqrt()).clamp(-1.0, 1.0) as f32)
    }
}

/// Ce que la fenêtre demande.
#[derive(Debug, PartialEq)]
pub enum Request {
    /// Choisir un morceau de référence.
    Choose,
    Remove,
    /// Aller à cet instant du morceau.
    Seek(f64),
}

/// Morceau de référence du projet, et ce qu'il faut pour le montrer.
pub struct Compared<'a> {
    pub path: Option<&'a PathBuf>,
    pub reference: &'a mut Reference,
    /// Niveau du mixage, en LUFS.
    pub mix: Option<f64>,
    /// Où en est son écoute, en secondes.
    pub position: f64,
    pub enabled: bool,
}

#[derive(Default)]
pub struct Analyzer {
    pub open: bool,
    /// Somme et différence des canaux.
    middle: Spectrum,
    sides: Spectrum,
    correlation: Correlation,
    /// Instant tiré sur la barre, tant qu'elle est tenue.
    held: Option<f64>,
}

impl Analyzer {
    pub fn feed(&mut self, samples: &[[f32; 2]], sample_rate: u32) {
        let half = |sign: f32| samples.iter().map(move |[l, r]| (l + sign * r) * 0.5);
        self.middle.feed(half(1.0));
        self.sides.feed(half(-1.0));
        self.correlation.feed(samples, sample_rate);
    }

    pub fn clear(&mut self) {
        self.middle.clear();
        self.sides.clear();
        self.correlation = Correlation::default();
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        compared: Compared<'_>,
        sample_rate: u32,
    ) -> Option<Request> {
        let mut open = self.open;
        let mut request = None;
        Window::new(tr!("Analyse", "Analysis"))
            .open(&mut open)
            .default_width(460.0)
            // Sans cacher les boutons de lecture ni les pistes.
            .default_pos([420.0, 200.0])
            .show(ctx, |ui| {
                self.canvas(ui, sample_rate);
                self.show_correlation(ui);
                ui.separator();
                request = self.show_reference(ui, compared);
            });
        self.open = open;
        request
    }

    fn canvas(&mut self, ui: &mut Ui, sample_rate: u32) {
        let size = vec2(ui.available_width(), HEIGHT);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3, ui.visuals().extreme_bg_color);
        let seconds = ui.input(|input| input.stable_dt).min(0.1);
        let mut moving = false;
        for (spectrum, color) in [(&mut self.middle, MIDDLE), (&mut self.sides, SIDES)] {
            if spectrum.update(seconds, sample_rate) {
                spectrum.draw(ui, rect, color.gamma_multiply(0.5));
                moving = true;
            }
        }
        if moving {
            ui.ctx().request_repaint();
        }
        frequency_grid(ui, rect);
        ui.horizontal(|ui| {
            ui.colored_label(MIDDLE, tr!("Centre", "Mid"))
                .on_hover_text(tr!(
                    "Ce que les deux canaux ont en commun : ce qui reste en mono.",
                    "What both channels share: what is left in mono."
                ));
            ui.colored_label(SIDES, tr!("Côtés", "Side"))
                .on_hover_text(tr!(
                    "Ce qui diffère entre les canaux : disparaît en mono.",
                    "What differs between the channels: disappears in mono."
                ));
            ui.weak(tr!(
                "La pente habituelle de la musique est compensée.",
                "The usual slope of music is compensated."
            ));
        });
    }

    fn show_correlation(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(tr!("Corrélation", "Correlation")).on_hover_text(
                tr!("+1 : les deux canaux sont identiques. 0 : très large. Sous 0 : ils \
                     s'opposent, et une partie du son disparaît en mono.", "+1: both channels are identical. 0: very \
                                                                            wide. Below 0: they oppose each other, \
                                                                            and part of the sound disappears in \
                                                                            mono."),
            );
            let size = vec2((ui.available_width() - 50.0).max(60.0), 14.0);
            let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
            let painter = ui.painter_at(bar);
            painter.rect_filled(bar, 2, ui.visuals().extreme_bg_color);
            let x = |value: f32| bar.center().x + bar.width() / 2.0 * value;
            let value = self.correlation.value();
            if let Some(value) = value {
                let color = if value < 0.0 { OPPOSED } else { MIDDLE };
                let (a, b) = (x(value.min(0.0)), x(value.max(0.0)));
                let filled = Rect::from_min_max(pos2(a, bar.top()), pos2(b, bar.bottom()));
                painter.rect_filled(filled, 0, color);
            }
            let line = Stroke::new(1.0, ui.visuals().weak_text_color());
            painter.vline(bar.center().x, bar.y_range(), line);
            for (value, align, text) in [
                (-1.0, Align2::LEFT_CENTER, " -1"),
                (1.0, Align2::RIGHT_CENTER, "+1 "),
            ] {
                let place = pos2(x(value), bar.center().y);
                let color = ui.visuals().weak_text_color();
                painter.text(place, align, text, FontId::proportional(9.0), color);
            }
            ui.monospace(value.map_or("  —".to_owned(), |value| format!("{value:+.2}")));
        });
    }

    fn show_reference(&mut self, ui: &mut Ui, compared: Compared<'_>) -> Option<Request> {
        let mut request = None;
        let Compared {
            path,
            reference,
            mix,
            position,
            enabled,
        } = compared;
        ui.horizontal(|ui| {
            ui.strong(tr!("Morceau de référence", "Reference track"));
            if ui.button(tr!("Choisir…", "Choose…")).clicked() {
                request = Some(Request::Choose);
            }
            if path.is_some() && ui.button(tr!("Retirer", "Remove")).clicked() {
                request = Some(Request::Remove);
            }
        });
        let Some(path) = path else {
            ui.weak(tr!(
                "Un morceau à comparer au vôtre, écouté au même niveau. Il ne s'exporte pas.",
                "A song to compare with yours, played at the same level. It is never exported."
            ));
            return request;
        };
        ui.label(file_name(path))
            .on_hover_text(path.display().to_string());
        let Some(measured) = reference.measured() else {
            if reference.is_loading() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr!("Lecture et mesure…", "Reading and measuring…"));
                });
            } else {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    tr!(
                        "Fichier illisible ou introuvable.",
                        "File unreadable or not found."
                    ),
                );
            }
            return request;
        };
        ui.add_enabled_ui(enabled, |ui| listen_button(ui, reference));
        let mut at = self.held.unwrap_or(position).min(measured.seconds);
        ui.spacing_mut().slider_width = (ui.available_width() - 90.0).max(80.0);
        let slider = Slider::new(&mut at, 0.0..=measured.seconds)
            .custom_formatter(|at, _| format!("{:02}:{:02}", at as u64 / 60, at as u64 % 60));
        let bar = ui.add(slider);
        if bar.is_pointer_button_down_on() || bar.dragged() {
            self.held = Some(at);
        } else if self.held.take().is_some() || bar.changed() {
            request = Some(Request::Seek(at));
        }
        if !measured.whole {
            ui.weak(tr!(
                "Seules les dix premières minutes s'écoutent.",
                "Only the first ten minutes can be heard."
            ));
        }
        ui.label(level_text(&measured, mix));
        request
    }
}

/// Passe du mixage à la référence.
pub fn listen_button(ui: &mut Ui, reference: &mut Reference) {
    let mut text = RichText::new(tr!("Écouter la référence", "Listen to the reference"));
    if reference.listening {
        text = text.strong();
    }
    ui.toggle_value(&mut reference.listening, text)
        .on_hover_text(tr!(
            "Remplace le mixage, qui continue d'avancer en silence.",
            "Replaces the mix, which keeps moving on silently."
        ));
}

fn level_text(measured: &Measured, mix: Option<f64>) -> String {
    let Some(own) = measured.loudness else {
        return tr!("Ce morceau est silencieux.", "This song is silent.").to_owned();
    };
    let Some(mix) = mix else {
        return trf!(
            "Référence : {own:.1} LUFS. Lisez votre morceau quelques secondes \
             pour les mettre au même niveau.",
            "Reference: {own:.1} LUFS. Play your song for a few seconds to match their levels."
        );
    };
    let (gain, held) = measured.level(Some(mix));
    let mut text = trf!(
        "Référence : {own:.1} LUFS ; mixage : {mix:.1} LUFS ; gain : {gain:+.1} dB.",
        "Reference: {own:.1} LUFS; mix: {mix:.1} LUFS; gain: {gain:+.1} dB."
    );
    if held > 0.1 {
        text += &trf!(
            " Elle reste {held:.1} dB plus bas que le mixage, sinon ses crêtes satureraient.",
            " It stays {held:.1} dB below the mix, otherwise its peaks would clip."
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn correlation(right: impl Fn(f32) -> f32) -> Option<f32> {
        let mut correlation = Correlation::default();
        let samples: Vec<_> = (0..96_000)
            .map(|i| i as f32 * 0.05)
            .map(|phase| [phase.sin() * 0.3, right(phase)])
            .collect();
        correlation.feed(&samples, 48_000);
        correlation.value()
    }

    #[test]
    fn correlation_tells_mono_wide_and_opposed_sounds_apart() {
        let close = |value: Option<f32>, wanted: f32| (value.unwrap() - wanted).abs() < 0.01;
        // Le volume de chaque canal ne compte pas.
        assert!(close(correlation(|phase| phase.sin() * 0.1), 1.0));
        assert!(close(correlation(f32::cos), 0.0));
        assert!(close(correlation(|phase| -phase.sin()), -1.0));
        assert_eq!(correlation(|_| 0.0), None);
    }

    #[test]
    fn the_level_line_says_what_was_held_back() {
        let measured = Measured {
            seconds: 10.0,
            whole: true,
            loudness: Some(-9.0),
            peak_db: -0.5,
        };
        assert!(level_text(&measured, None).contains("quelques secondes"));
        assert!(level_text(&measured, Some(-14.0)).ends_with("gain : -5.0 dB."));
        assert!(level_text(&measured, Some(-7.0)).contains("1.5 dB plus bas"));
    }
}
