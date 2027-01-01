//! Courbes des contrôleurs d'un clip MIDI. Une valeur tient jusqu'à la suivante.

use daw_core::{tr, trf};
use std::ops::Range;

use daw_core::Controller;
use serde::{Deserialize, Serialize};

/// Écart entre les points d'un tracé à la souris, en secondes.
const DRAWN_STEP: f64 = 0.01;
/// Sous cet écart, deux instants se confondent.
const SAME: f64 = 1.0e-6;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// En secondes depuis le début du contenu du clip, comme les notes.
    pub time: f64,
    pub value: f32,
}

/// Mouvements d'un contrôleur, triés par temps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub controller: Controller,
    pub points: Vec<Point>,
}

impl Curve {
    pub fn new(controller: Controller) -> Self {
        Self {
            controller,
            points: Vec::new(),
        }
    }

    /// Valeur à cet instant : celle du dernier point passé, sinon le repos.
    pub fn value_at(&self, time: f64) -> f32 {
        let next = self
            .points
            .partition_point(|point| point.time <= time + SAME);
        next.checked_sub(1)
            .map_or(self.controller.rest(), |last| self.points[last].value)
    }

    /// Remplace tout ce qui se trouve entre le premier et le dernier de ces points,
    /// donnés triés.
    pub fn replace(&mut self, points: Vec<Point>) {
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            return;
        };
        let start = first.time - SAME;
        let end = last.time + SAME;
        let from = self.points.partition_point(|point| point.time < start);
        let to = self.points.partition_point(|point| point.time <= end);
        self.points.splice(from..to, points);
    }

    /// Trace une ligne d'un point à l'autre, dans un ordre quelconque. Ce qui suit
    /// garde sa valeur.
    pub fn draw(&mut self, a: Point, b: Point) {
        let (first, last) = if a.time <= b.time { (a, b) } else { (b, a) };
        let after = self.value_at(last.time);
        let length = last.time - first.time;
        let steps = (length / DRAWN_STEP).ceil().max(1.0) as usize;
        let mut points: Vec<Point> = Vec::with_capacity(steps + 2);
        for step in 0..=steps {
            let progress = step as f64 / steps as f64;
            points.push(Point {
                time: first.time + length * progress,
                value: self
                    .controller
                    .clamp(first.value + (last.value - first.value) * progress as f32),
            });
        }
        // Le dernier point tracé doit s'entendre avant de rendre la main.
        points.push(Point {
            time: last.time + DRAWN_STEP,
            value: after,
        });
        let before = self.value_at(first.time - 2.0 * SAME);
        // Un point qui répète la valeur en cours ne sert à rien, sauf le dernier, qui
        // borne la zone remplacée.
        let mut current = before;
        let end = points.len() - 1;
        let mut index = 0;
        let (start, stop) = (points[0].time, points[end].time);
        points.retain(|point| {
            index += 1;
            let kept = point.value != current;
            current = point.value;
            kept
        });
        self.clear(start..stop + SAME);
        let at = self.points.partition_point(|point| point.time < start);
        self.points.splice(at..at, points);
    }

    fn clear(&mut self, range: Range<f64>) {
        self.points.retain(|point| !range.contains(&point.time));
    }

    /// Rend sûre une courbe lue sur disque.
    pub fn sanitize(&mut self, longest: f64) {
        self.points.retain(|point| point.time.is_finite());
        for point in &mut self.points {
            point.time = point.time.clamp(0.0, longest);
            point.value = self.controller.clamp(point.value);
        }
        self.points.sort_by(|a, b| a.time.total_cmp(&b.time));
    }
}

/// Nom affiché.
pub fn controller_name(controller: Controller) -> String {
    match controller {
        Controller::PITCH_BEND => tr!("Molette de hauteur", "Pitch wheel").to_owned(),
        Controller::MODULATION => "Modulation".to_owned(),
        Controller::VOLUME => "Volume".to_owned(),
        Controller::PAN => tr!("Panoramique", "Pan").to_owned(),
        Controller::EXPRESSION => "Expression".to_owned(),
        Controller::PRESSURE => tr!("Pression", "Pressure").to_owned(),
        Controller::BRIGHTNESS => tr!("Brillance", "Brightness").to_owned(),
        other => trf!("Contrôleur {}", "Controller {}"; other.number().unwrap_or_default()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(time: f64, value: f32) -> Point {
        Point { time, value }
    }

    #[test]
    fn drawing_changes_only_what_it_covers() {
        let mut curve = Curve::new(Controller::MODULATION);
        curve.draw(point(1.0, 0.0), point(2.0, 1.0));
        assert_eq!(curve.value_at(0.5), 0.0);
        assert!((curve.value_at(1.5) - 0.5).abs() < 0.011);
        assert_eq!(curve.value_at(2.005), 1.0);
        assert_eq!(curve.value_at(2.02), 0.0);
        // Vers la gauche, et une ligne plate n'ajoute que ses deux bords.
        curve.draw(point(1.8, 0.25), point(1.2, 0.25));
        assert_eq!(curve.value_at(1.5), 0.25);
        assert!(curve.value_at(1.19) < 0.2);
        assert!(curve.value_at(1.85) > 0.8);
        let inside = |time: &&Point| (1.21..1.79).contains(&time.time);
        assert_eq!(curve.points.iter().filter(inside).count(), 0);
        assert!(curve.points.is_sorted_by(|a, b| a.time <= b.time));
        // Un geste en plusieurs morceaux, comme avec la souris.
        let mut slow = Curve::new(Controller::PITCH_BEND);
        for step in 0..10 {
            let at = |step: i32| point(f64::from(step) * 0.1, step as f32 * 0.1);
            slow.draw(at(step), at(step + 1));
        }
        assert!((slow.value_at(0.55) - 0.55).abs() < 0.011);
        assert_eq!(slow.value_at(1.1), 0.0);
        assert!(slow.points.is_sorted_by(|a, b| a.time < b.time));
    }

    #[test]
    fn a_new_take_replaces_the_old_one_where_it_was_played() {
        let mut curve = Curve::new(Controller::PITCH_BEND);
        curve.replace((0..10).map(|time| point(f64::from(time), 0.5)).collect());
        curve.replace(vec![point(2.0, -1.0), point(4.5, 0.0)]);
        let times: Vec<_> = curve.points.iter().map(|point| point.time).collect();
        assert_eq!(times, [0.0, 1.0, 2.0, 4.5, 5.0, 6.0, 7.0, 8.0, 9.0]);
        curve.replace(Vec::new());
        assert_eq!(curve.points.len(), 9);
    }
}
