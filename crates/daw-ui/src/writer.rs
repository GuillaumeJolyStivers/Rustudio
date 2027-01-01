//! Automation écrite pendant la lecture.
//!
//! Le temps d'une image, chaque réglage conduit par une courbe prend la valeur de sa
//! courbe ; ce que l'utilisateur a changé à la fin de l'image devient des points, datés
//! par la position qu'il entendait. Un réglage touché tient sa valeur jusqu'à l'arrêt.

use std::cell::Cell;

use daw_core::Strip;
use daw_core::effects::{EffectKind, EffectParam};

use crate::automation::{self, Key, Scale, Shown, Target};
use crate::curve::Point;
use crate::links;
use crate::project::Project;

/// Au-delà, le réglage était immobile : sa valeur tient jusqu'au geste suivant.
const STILL: f64 = 0.06;
/// Durée d'un geste qui reprend après une pause.
const ONSET: f64 = 0.01;
/// Écart permis, en part de la course, en retirant les points inutiles.
const TOLERANCE: f32 = 0.001;
/// Recul qui n'est pas dû à la gigue.
const BACK: f64 = 0.02;
/// Avance trop grande pour être une image lente : la lecture a sauté.
const AHEAD: f64 = 1.0;

thread_local! {
    /// Vrai le temps d'une image où l'automation s'écrit : les réglages conduits par une
    /// courbe restent alors libres. Seul le thread de l'interface s'en sert.
    static WRITING: Cell<bool> = const { Cell::new(false) };
}

pub fn is_writing() -> bool {
    WRITING.get()
}

/// Réglage touché pendant cette lecture.
struct Pass {
    strip: Strip,
    shown: Shown,
    /// Points d'avant.
    original: Vec<Point>,
    /// Valeur juste avant le premier geste.
    before: f32,
    recorded: Vec<Point>,
}

impl Pass {
    fn last(&self) -> Option<Point> {
        self.recorded.last().copied()
    }

    fn add(&mut self, time: f64, value: f32) {
        let value = self.shown.scale.limit(value);
        let last = self.last();
        let held = last.map_or(self.before, |last| last.value);
        // Un geste daté un peu avant le précédent ne remonte pas le temps.
        let time = last.map_or(time, |last| time.max(last.time));
        if last.is_none() {
            self.recorded.push(Point { time, value: held });
        } else if last.is_some_and(|last| time - last.time > STILL) {
            self.recorded.push(Point {
                time: time - ONSET,
                value: held,
            });
        }
        self.recorded.push(Point { time, value });
    }

    /// Courbe entière ; `end` : position de l'arrêt, d'où l'ancienne reprend.
    fn points(&self, end: Option<f64>) -> Vec<Point> {
        let (Some(first), Some(last)) = (self.recorded.first(), self.last()) else {
            return self.original.clone();
        };
        let kept = self.original.iter().filter(|point| point.time < first.time);
        let mut points: Vec<Point> = kept.copied().collect();
        match end {
            None => points.extend(&self.recorded),
            Some(end) => {
                points.extend(simplify(&self.recorded, self.shown.scale));
                let end = end.max(last.time);
                if let Some(value) = self.shown.scale.at(&self.original, end) {
                    points.push(Point {
                        time: end,
                        value: last.value,
                    });
                    points.push(Point { time: end, value });
                    points.extend(self.original.iter().filter(|point| point.time > end));
                }
            }
        }
        points
    }
}

/// Retire les points que les autres suffisent à retrouver.
fn simplify(points: &[Point], scale: Scale) -> Vec<Point> {
    let mut kept = vec![false; points.len()];
    let Some(last) = points.len().checked_sub(1) else {
        return Vec::new();
    };
    (kept[0], kept[last]) = (true, true);
    let mut parts = vec![(0, last)];
    while let Some((from, to)) = parts.pop() {
        let (a, b) = (points[from], points[to]);
        let (low, high) = (scale.height(a.value), scale.height(b.value));
        let mut worst = (TOLERANCE, None);
        for (index, point) in points.iter().enumerate().take(to).skip(from + 1) {
            let span = b.time - a.time;
            let course = if span > 0.0 {
                ((point.time - a.time) / span) as f32
            } else {
                0.0
            };
            let gap = (scale.height(point.value) - (low + (high - low) * course)).abs();
            if gap > worst.0 {
                worst = (gap, Some(index));
            }
        }
        if let (_, Some(index)) = worst {
            kept[index] = true;
            parts.extend([(from, index), (index, to)]);
        }
    }
    let points = points.iter().zip(kept);
    points
        .filter_map(|(point, kept)| kept.then_some(*point))
        .collect()
}

/// Réglages d'une image à l'autre.
struct Frame {
    position: f64,
    /// Valeurs montrées au début de l'image.
    values: Vec<(Strip, Target, f32)>,
    /// Valeurs propres des réglages conduits par une courbe.
    rests: Vec<(Strip, Target, f32)>,
}

#[derive(Default)]
pub struct Writer {
    /// Mode choisi par l'utilisateur.
    pub enabled: bool,
    passes: Vec<Pass>,
    frame: Option<Frame>,
    last: f64,
    /// Noms des tranches : si elles changent, les rangs ne valent plus rien.
    strips: Vec<String>,
}

fn strips(project: &Project) -> impl Iterator<Item = Strip> {
    let tracks = (0..project.tracks.len()).map(Strip::Track);
    let buses = (0..project.buses.len()).map(Strip::Bus);
    tracks.chain(buses).chain([Strip::Master])
}

/// Réglages d'une tranche que peut suivre une courbe, hors plugins.
fn targets(project: &Project, strip: Strip) -> Vec<Target> {
    let mut targets = Vec::new();
    // Le volume général reste un réglage d'écoute et d'export, sans courbe.
    if strip != Strip::Master {
        targets.extend([Target::Volume, Target::Pan]);
    }
    if matches!(strip, Strip::Track(_)) {
        targets.extend((0..project.buses.len()).map(Target::Send));
    }
    let effects = project.effects(strip);
    let enabled: Vec<EffectKind> = EffectKind::ALL
        .into_iter()
        .filter(|kind| effects.is_enabled(*kind))
        .collect();
    let params = EffectParam::all().filter(|param| enabled.contains(&param.kind()));
    targets.extend(params.map(Target::Effect));
    if project.sound(strip).is_some() {
        targets.extend(daw_core::sound::Param::all().map(Target::Sound));
    }
    targets
}

fn names(project: &Project) -> Vec<String> {
    let names = strips(project).map(|strip| project.strip_name(strip).unwrap_or("").to_owned());
    names.collect()
}

impl Writer {
    /// Vrai si un geste est écrit : l'annulation attend la fin.
    pub fn is_active(&self) -> bool {
        !self.passes.is_empty()
    }

    /// Vrai si les gestes de cette image s'écrivent.
    pub fn is_recording(&self) -> bool {
        self.frame.is_some()
    }

    /// Début d'une image. `position` : ce qui s'entend, ou rien à l'arrêt.
    pub fn begin(&mut self, project: &mut Project, position: Option<f64>) {
        let position = position.filter(|_| self.enabled);
        let jumped = position.is_none_or(|now| now < self.last - BACK || now > self.last + AHEAD);
        if self.is_active() && (jumped || names(project) != self.strips) {
            self.finish(project);
        }
        let Some(position) = position else {
            return;
        };
        self.last = position;
        if self.strips.is_empty() || !self.is_active() {
            self.strips = names(project);
        }
        let mut frame = Frame {
            position,
            values: Vec::new(),
            rests: Vec::new(),
        };
        for strip in strips(project) {
            for curve in project.automation(strip) {
                if let Some(value) = curve.target.scale().at(&curve.points, position) {
                    let rest = project.setting(strip, curve.target);
                    frame.rests.push((strip, curve.target, rest));
                    frame.values.push((strip, curve.target, value));
                }
            }
        }
        for (strip, target, value) in std::mem::take(&mut frame.values) {
            project.set_setting(strip, target, value);
        }
        for strip in strips(project) {
            let targets = targets(project, strip).into_iter();
            let values = targets.map(|target| (strip, target, project.setting(strip, target)));
            frame.values.extend(values);
        }
        self.frame = Some(frame);
        WRITING.set(true);
    }

    /// Fin d'une image : ce qui a changé s'écrit. Sans effet hors d'une image.
    pub fn end(&mut self, project: &mut Project) {
        WRITING.set(false);
        let Some(frame) = self.frame.take() else {
            return;
        };
        let same = names(project) == self.strips;
        for (strip, target, before) in frame.values.into_iter().filter(|_| same) {
            let value = project.setting(strip, target);
            let scale = target.scale();
            if (scale.height(value) - scale.height(before)).abs() > 1.0e-5 {
                let shown = links::shown(project, strip, target);
                self.write(project, strip, &shown, before, (frame.position, value));
                if !frame
                    .rests
                    .iter()
                    .any(|rest| (rest.0, rest.1) == (strip, target))
                {
                    project.set_setting(strip, target, before);
                }
            }
        }
        for (strip, target, rest) in frame.rests.into_iter().filter(|_| same) {
            project.set_setting(strip, target, rest);
        }
    }

    /// Un contrôleur a bougé ce réglage pendant l'image en cours.
    pub fn turn(
        &mut self,
        project: &mut Project,
        strip: Strip,
        shown: &Shown,
        before: f32,
        (time, value): (f64, f32),
    ) {
        self.write(project, strip, shown, before, (time, value));
        if let (Key::Strip(target), Some(frame)) = (shown.key, &mut self.frame) {
            let same = |known: &&mut (Strip, Target, f32)| (known.0, known.1) == (strip, target);
            if let Some(known) = frame.values.iter_mut().find(same) {
                known.2 = value;
            }
            if frame.rests.iter_mut().find(same).is_none() {
                frame.rests.push((strip, target, before));
            }
            project.set_setting(strip, target, value);
        }
    }

    /// Écrit une valeur, datée en secondes. `before` : valeur d'avant le premier geste.
    fn write(
        &mut self,
        project: &mut Project,
        strip: Strip,
        shown: &Shown,
        before: f32,
        (time, value): (f64, f32),
    ) {
        let same = |pass: &Pass| pass.strip == strip && pass.shown.key == shown.key;
        let index = self.passes.iter().position(same).unwrap_or_else(|| {
            let original = automation::points(project, strip, shown.key).to_vec();
            self.passes.push(Pass {
                strip,
                shown: shown.clone(),
                before: shown.scale.at(&original, time).unwrap_or(before),
                original,
                recorded: Vec::new(),
            });
            self.passes.len() - 1
        });
        let pass = &mut self.passes[index];
        pass.add(time.max(0.0), value);
        let points = pass.points(None);
        automation::set_points(project, strip, shown, points);
    }

    /// Fin de la lecture : l'ancienne courbe reprend après l'arrêt.
    pub fn finish(&mut self, project: &mut Project) {
        let same = names(project) == self.strips;
        for pass in self.passes.drain(..).filter(|_| same) {
            // Une tranche ou un plugin a pu disparaître.
            let exists = match pass.shown.key {
                Key::Strip(_) => true,
                Key::Plugin(slot, _) => project.plugins().any(|known| known.id == slot),
            };
            if exists {
                let points = pass.points(Some(self.last));
                automation::set_points(project, pass.strip, &pass.shown, points);
            }
        }
        self.strips.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STRIP: Strip = Strip::Track(0);

    fn project() -> Project {
        let mut project = Project::default();
        project.add_track();
        project
    }

    fn writer() -> Writer {
        Writer {
            enabled: true,
            ..Writer::default()
        }
    }

    fn volume(project: &Project, time: f64) -> Option<f32> {
        let points = automation::points(project, STRIP, Key::Strip(Target::Volume));
        Target::Volume.scale().at(points, time)
    }

    /// Lit soixante images par seconde ; `touch` rend la valeur du curseur, s'il est tenu.
    fn play(
        writer: &mut Writer,
        project: &mut Project,
        from: f64,
        to: f64,
        touch: impl Fn(f64) -> Option<f32>,
    ) {
        for frame in 0..((to - from) * 60.0) as usize {
            let now = from + frame as f64 / 60.0;
            writer.begin(project, Some(now));
            if let Some(value) = touch(now) {
                project.tracks[0].gain_db = value;
            }
            writer.end(project);
        }
        writer.begin(project, None);
        writer.end(project);
    }

    fn gesture(time: f64) -> f32 {
        -12.0 + 10.0 * (time * 2.0).sin() as f32
    }

    #[test]
    fn a_volume_take_replays_as_it_was_made() {
        let scale = Target::Volume.scale();
        // À la souris, puis avec un contrôleur, qui n'a que 128 positions. Immobile entre 3
        // et 5 secondes.
        for (positions, allowed) in [(100_000.0, 0.15), (127.0, 66.0 / 127.0)] {
            let mut project = project();
            let mut writer = writer();
            let at = |time: f64| {
                let time = if (3.0..5.0).contains(&time) {
                    3.0
                } else {
                    time
                };
                scale.value((scale.height(gesture(time)) * positions).round() / positions)
            };
            play(&mut writer, &mut project, 0.0, 10.0, |now| {
                (now > 1.0).then(|| at(now))
            });
            // Rien avant le premier geste, et le réglage propre de la piste reste.
            assert_eq!(volume(&project, 0.5), Some(0.0));
            assert!(project.tracks[0].gain_db.abs() < 1.0e-6);
            let mut worst = 0.0_f32;
            for frame in 62..600 {
                let now = f64::from(frame) / 60.0;
                let read = volume(&project, now + 1.0e-6).unwrap();
                worst = worst.max((read - at(now)).abs());
            }
            assert!(worst < allowed, "écart de {worst} dB");
            // Une deuxième lecture sans rien toucher ne change rien.
            let first = project.clone();
            play(&mut writer, &mut project, 0.0, 10.0, |_| None);
            assert!(first == project);
        }
    }

    #[test]
    fn a_take_replaces_only_what_it_covers() {
        let mut project = project();
        let point = |time, value| Point { time, value };
        let shown = links::shown(&project, STRIP, Target::Volume);
        let old = vec![point(0.0, -20.0), point(10.0, 0.0)];
        automation::set_points(&mut project, STRIP, &shown, old);
        play(&mut writer(), &mut project, 2.0, 6.0, |now| {
            (now >= 4.0).then_some(-40.0)
        });
        let read = |time| volume(&project, time).unwrap();
        for (time, value) in [(1.0, -18.0), (3.9, -12.2), (4.1, -40.0), (5.9, -40.0)] {
            assert!((read(time) - value).abs() < 0.1, "{} à {time}", read(time));
        }
        assert!((read(6.1) - -7.8).abs() < 0.1, "{}", read(6.1));
        assert_eq!(read(20.0), 0.0);
    }

    #[test]
    fn nothing_is_written_when_stopped_or_switched_off() {
        for (enabled, position) in [(true, None), (false, Some(1.0))] {
            let mut project = project();
            let mut writer = Writer {
                enabled,
                ..Writer::default()
            };
            writer.begin(&mut project, position);
            assert!(!is_writing());
            project.tracks[0].gain_db = -5.0;
            writer.end(&mut project);
            assert!(!project.has_automation(STRIP) && !writer.is_active());
            assert_eq!(project.tracks[0].gain_db, -5.0);
        }
    }

    #[test]
    fn a_loop_keeps_what_the_last_turn_wrote() {
        let mut project = project();
        let mut writer = writer();
        for now in [1.0, 1.5, 1.9] {
            writer.begin(&mut project, Some(now));
            assert!(is_writing());
            project.tracks[0].gain_db = -10.0 * now as f32;
            writer.end(&mut project);
        }
        // La boucle revient : le geste est fini, et rien ne l'efface.
        for now in [1.0, 1.2, 1.4] {
            writer.begin(&mut project, Some(now));
            writer.end(&mut project);
        }
        assert!(!writer.is_active());
        assert!((volume(&project, 1.9).unwrap() - -19.0).abs() < 0.1);
    }

    #[test]
    fn a_removed_track_ends_the_take() {
        let mut project = project();
        project.add_track();
        let mut writer = writer();
        writer.begin(&mut project, Some(1.0));
        project.tracks[1].pan = 0.5;
        writer.end(&mut project);
        assert!(writer.is_active());
        project.tracks.remove(0);
        writer.begin(&mut project, Some(1.1));
        writer.end(&mut project);
        assert!(!writer.is_active());
        assert_eq!(project.tracks[0].automation.len(), 1);
    }
}
