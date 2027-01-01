//! Boucle d'un son de l'échantillonneur : son dessin et la recherche d'un raccord.

use daw_core::tr;
use std::ops::Range;

use crate::names::region;
use daw_core::{AudioClip, SampleLoop};
use eframe::egui::{Color32, Id, PointerButton, Sense, Stroke, Ui, pos2, vec2};
use serde::{Deserialize, Serialize};

const HEIGHT: f32 = 56.0;
/// Fondu proposé, en secondes.
const FADE: f64 = 0.05;
/// Distance explorée autour de la fin pour trouver un raccord : une période du son le
/// plus grave d'un piano.
const REACH: f64 = 0.02;
/// Échantillons comparés de chaque côté du raccord.
const WINDOW: usize = 512;

/// En secondes depuis le début du son.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PadLoop {
    pub start: f64,
    pub end: f64,
    pub fade: f64,
}

impl PadLoop {
    /// Boucle proposée : la seconde moitié du son, sans son extinction.
    pub fn suggested(clip: &AudioClip, sample_rate: u32) -> Self {
        let seconds = clip.frames() as f64 / f64::from(sample_rate.max(1));
        let mut looped = Self {
            start: seconds * 0.4,
            end: seconds * 0.8,
            fade: (seconds * 0.1).min(FADE),
        };
        looped.fit(clip, sample_rate);
        looped
    }

    pub fn sanitized(self) -> Option<Self> {
        let known = [self.start, self.end, self.fade]
            .iter()
            .all(|v| v.is_finite());
        let start = self.start.max(0.0);
        (known && self.end > start).then(|| Self {
            start,
            fade: self.fade.clamp(0.0, start.min(self.end - start)),
            ..self
        })
    }

    pub fn frames(&self, sample_rate: u32) -> SampleLoop {
        let frames = |seconds: f64| (seconds * f64::from(sample_rate)).round() as usize;
        SampleLoop {
            start: frames(self.start),
            end: frames(self.end),
            fade: frames(self.fade),
        }
    }

    /// Déplace un peu la fin, là où le son ressemble le plus à son début.
    pub fn fit(&mut self, clip: &AudioClip, sample_rate: u32) {
        let Some((left, _)) = clip.samples() else {
            return;
        };
        let place = self.frames(sample_rate);
        let reach = (REACH * f64::from(sample_rate)) as usize;
        let first = (place.end.saturating_sub(reach)).max(place.start + reach);
        if let Some(end) = best_match(left, place.start, first..place.end + reach) {
            self.end = end as f64 / f64::from(sample_rate);
        }
    }
}

/// Endroit de `ends` dont les alentours ressemblent le plus à ceux de `start`.
fn best_match(sound: &[f32], start: usize, ends: Range<usize>) -> Option<usize> {
    let around = |at: usize| sound.get(at.checked_sub(WINDOW / 2)?..at + WINDOW / 2);
    let model = around(start)?;
    let alike = |end: usize| {
        let (mut product, mut a, mut b) = (0.0, 1.0e-9, 1.0e-9);
        for (x, y) in model.iter().zip(around(end)?) {
            product += x * y;
            a += x * x;
            b += y * y;
        }
        // Un niveau différent s'entend aussi.
        let level = f32::sqrt(f32::min(a, b) / f32::max(a, b));
        Some((end, product / f32::sqrt(a * b) * level))
    };
    let best = ends.filter_map(alike).max_by(|x, y| x.1.total_cmp(&y.1));
    best.map(|(end, _)| end)
}

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Start,
    End,
}

/// Dessine le son et sa boucle, dont les bords se tirent.
pub fn show(ui: &mut Ui, looped: &mut PadLoop, clip: &AudioClip, sample_rate: u32) {
    let size = vec2(ui.available_width(), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::drag());
    region(
        &response,
        tr!("Boucle dans le son", "Loop inside the sound"),
        "",
    );
    let Some((left, _)) = clip.samples().filter(|(left, _)| !left.is_empty()) else {
        return;
    };
    let seconds = left.len() as f64 / f64::from(sample_rate.max(1));
    let x = |time: f64| rect.left() + (time / seconds) as f32 * rect.width();
    let held: Id = response.id.with("edge");
    if response.drag_started_by(PointerButton::Primary)
        && let Some(at) = ui.input(|input| input.pointer.press_origin())
    {
        let distance = |time: f64| (x(time) - at.x).abs();
        let edge = if distance(looped.start) < distance(looped.end) {
            Edge::Start
        } else {
            Edge::End
        };
        ui.data_mut(|data| data.insert_temp(held, edge));
    }
    if response.dragged_by(PointerButton::Primary)
        && let Some(at) = response.interact_pointer_pos()
        && let Some(edge) = ui.data(|data| data.get_temp::<Edge>(held))
    {
        let part = ((at.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let time = f64::from(part) * seconds;
        let least = 0.005_f64.min(seconds);
        match edge {
            Edge::Start => looped.start = time.min(looped.end - least).max(0.0),
            Edge::End => looped.end = time.max(looped.start + least),
        }
        looped.fade = looped.fade.min(looped.start).min(looped.end - looped.start);
    }
    let response = response.on_hover_text(tr!(
        "Tirez le début ou la fin de la boucle",
        "Drag the start or the end of the loop"
    ));
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    let color = ui.visuals().selection.bg_fill;
    let inside = rect
        .with_min_x(x(looped.start))
        .with_max_x(x(looped.end.min(seconds)));
    painter.rect_filled(inside, 0.0, color.gamma_multiply(0.35));
    let fade = inside.with_min_x(x((looped.end - looped.fade).max(looped.start)));
    painter.rect_filled(fade, 0.0, color.gamma_multiply(0.35));
    let wave = Stroke::new(1.0, ui.visuals().weak_text_color());
    let columns = rect.width() as usize;
    // Un son doux remplit le dessin comme un son fort.
    let sparse = left.iter().step_by(left.len() / 4_096 + 1);
    let loudest = sparse.fold(1.0e-3_f32, |peak, sample| peak.max(sample.abs()));
    for column in 0..columns {
        let from = left.len() * column / columns;
        let to = (left.len() * (column + 1) / columns).max(from + 1);
        let part = &left[from.min(left.len() - 1)..to.min(left.len())];
        // Assez pour un dessin de cette taille, même d'un son de trente secondes.
        let step = part.len() / 48 + 1;
        let peak = part
            .iter()
            .step_by(step)
            .fold(0.0_f32, |p, s| p.max(s.abs()));
        let half = ((peak / loudest).min(1.0) * HEIGHT / 2.0).max(0.5);
        let at = rect.left() + column as f32 + 0.5;
        let y = rect.center().y;
        painter.line_segment([pos2(at, y - half), pos2(at, y + half)], wave);
    }
    let edge = if response.hovered() || response.dragged() {
        ui.visuals().strong_text_color()
    } else {
        Color32::from_gray(160)
    };
    for time in [looped.start, looped.end] {
        painter.vline(x(time), rect.y_range(), Stroke::new(1.5, edge));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_moves_to_a_matching_place() {
        let wave = |i: usize| (i as f32 / 218.0 * std::f32::consts::TAU).sin() * 0.5;
        let clip = AudioClip::mono((0..48_000).map(wave).collect());
        let looped = PadLoop::suggested(&clip, 48_000);
        let place = looped.frames(48_000);
        assert_eq!((place.end - place.start) % 218, 0, "{place:?}");
        assert_eq!(looped.sanitized(), Some(looped));
        // Un son très court garde une boucle permise.
        let short = AudioClip::mono(vec![0.5; 100]);
        assert!(PadLoop::suggested(&short, 48_000).sanitized().is_some());
        let wrong = PadLoop {
            start: 1.0,
            end: 0.5,
            fade: 0.0,
        };
        assert_eq!(wrong.sanitized(), None);
        let endless = PadLoop {
            end: f64::NAN,
            ..looped
        };
        assert_eq!(endless.sanitized(), None);
    }
}
