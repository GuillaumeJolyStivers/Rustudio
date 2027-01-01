//! Volume dessiné sur un clip audio. Les points se comptent dans le contenu du clip, comme
//! son début : rogner, couper ou répéter un clip les laisse à leur place.

use daw_core::tr;
use std::sync::Arc;

use daw_core::VolumeLine;
use daw_core::dsp::fader_gain;

use crate::automation::{Key, Scale, Shown, Target};
use crate::curve::Point;
use crate::project::{Clip, MAX_START_SECONDS};

/// Écart entre deux points ramenés au même bord d'un clip.
const SAME: f64 = 1.0e-9;

/// La courbe, telle que la timeline la montre et la modifie.
pub fn shown() -> Shown {
    Shown {
        key: Key::Strip(Target::Volume),
        name: tr!("Volume du clip", "Clip volume").to_owned(),
        scale: scale(),
        rest: 0.0,
    }
}

fn scale() -> Scale {
    Target::Volume.scale()
}

/// Rend sûrs les points lus sur disque.
pub fn sanitize(points: &mut Vec<Point>) {
    points.retain(|point| point.time.is_finite() && point.value.is_finite());
    for point in points.iter_mut() {
        point.time = point.time.clamp(-MAX_START_SECONDS, MAX_START_SECONDS);
        point.value = scale().limit(point.value);
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
}

impl Clip {
    /// Points du volume, datés dans le projet.
    pub fn volume_points(&self) -> Vec<Point> {
        let shift = self.start - self.offset;
        let points = self.volume.iter().map(|point| Point {
            time: point.time + shift,
            value: point.value,
        });
        points.collect()
    }

    /// Remplace les points. Un point posé ou tiré hors du clip s'arrête à son bord.
    pub fn set_volume_points(&mut self, points: &[Point]) {
        let old = self.volume_points();
        let (start, end) = (self.start, self.end());
        let shift = self.start - self.offset;
        let points = points.iter().map(|point| {
            let known = old
                .iter()
                .any(|old| (old.time - point.time).abs() < SAME && old.value == point.value);
            let time = if known {
                point.time
            } else {
                point.time.clamp(start, end)
            };
            Point {
                time: time - shift,
                value: point.value,
            }
        });
        self.volume = points.collect();
        self.volume.sort_by(|a, b| a.time.total_cmp(&b.time));
    }

    /// Gain dessiné à `time` secondes du début du clip.
    pub fn volume_gain(&self, time: f64) -> f32 {
        let db = scale().at(&self.volume, time + self.offset);
        db.map_or(1.0, fader_gain)
    }

    /// La courbe, pour le moteur.
    pub fn volume_line(&self, sample_rate: u32) -> Option<Arc<VolumeLine>> {
        let rate = f64::from(sample_rate);
        let points = self.volume.iter();
        let points = points.map(|point| (point.time * rate, point.value));
        (!self.volume.is_empty()).then(|| Arc::new(VolumeLine::new(points.collect())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{LoadedAudio, Media};
    use crate::project::Project;
    use crate::project::tests::{clip, project};
    use daw_core::AudioClip;
    use std::path::Path;

    fn point(time: f64, value: f32) -> Point {
        Point { time, value }
    }

    fn drawn() -> Project {
        // Un clip de 1 à 3 s, dont le contenu commence à 0,5 s.
        let mut project = project(vec![vec![clip(1, 1.0, 2.0)]]);
        let clip = &mut project.tracks[0].clips[0];
        clip.offset = 0.5;
        clip.set_volume_points(&[point(1.5, 0.0), point(2.5, -20.0)]);
        project
    }

    fn close(value: f32, expected: f32) {
        assert!((value - expected).abs() < 1.0e-3, "{value} != {expected}");
    }

    #[test]
    fn points_stay_on_the_sound_when_the_clip_is_cut() {
        let mut project = drawn();
        let clip = &mut project.tracks[0].clips[0];
        assert_eq!(clip.volume, [point(1.0, 0.0), point(2.0, -20.0)]);
        close(clip.volume_gain(1.0), 10.0_f32.powf(-0.5));
        let right = clip.split(2.0, 9);
        close(right.volume_gain(0.0), 10.0_f32.powf(-0.5));
        close(right.volume_gain(0.9), 0.1);
        // Un point de l'autre moitié ne bouge pas ; un nouveau s'arrête au bord.
        let mut points = right.volume_points();
        points.push(point(9.0, 3.0));
        let mut right = right;
        right.set_volume_points(&points);
        assert_eq!(
            right.volume_points(),
            [point(1.5, 0.0), point(2.5, -20.0), point(3.0, 3.0)]
        );
    }

    #[test]
    fn a_longer_or_reversed_clip_keeps_its_drawing() {
        let mut project = drawn();
        let clip = &mut project.tracks[0].clips[0];
        clip.scale(2.0);
        close(clip.volume_gain(2.0), 10.0_f32.powf(-0.5));
        clip.reverse(4.0);
        close(clip.volume_gain(2.0), 10.0_f32.powf(-0.5));
        close(clip.volume_gain(0.5), 0.1);
        close(clip.volume_gain(3.9), 1.0);
        clip.reverse(4.0);
        clip.scale(0.5);
        close(clip.volume_gain(0.4), 1.0);
        close(clip.volume_gain(1.6), 0.1);
    }

    #[test]
    fn the_engine_hears_what_is_drawn() {
        let project = drawn();
        let clip = &project.tracks[0].clips[0];
        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 96_000]), 24_000);
        media.insert(Path::new("clip.wav"), audio);
        let region = clip.region(media.of_clip(clip).unwrap());
        let line = region.volume.unwrap();
        for time in [0.0, 0.75, 1.0, 1.9] {
            let frame = region.offset as f64 + time * 24_000.0;
            close(line.gain_at(frame), clip.volume_gain(time));
        }
    }
}
