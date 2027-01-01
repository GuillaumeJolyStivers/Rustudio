//! Montage du morceau entier : ajouter ou retirer des mesures, répéter ou déplacer une
//! partie. Tout suit à la fois : clips, courbes, changements de tempo, repères et boucle.
//!
//! Chaque opération découpe l'ancien morceau en tranches et les remet bout à bout. Une
//! tranche garde son tempo et sa mesure, donc sa durée : rien ne s'y étire.

use daw_core::{TempoMap, TempoMark};
use daw_core::{tr, trf};
use eframe::egui::{DragValue, Ui};

use crate::automation::Scale;
use crate::curve::Point;
use crate::project::{Clip, LoopRange, MAX_START_SECONDS, MIN_CLIP_SECONDS, Marker, Project};

/// Écart sous lequel deux instants, ou deux positions, se confondent.
const SAME: f64 = 1.0e-6;
/// Juste avant une coupure, pour ne pas lire la valeur qui la suit.
const BEFORE: f64 = 1.0e-7;
/// Nombre de mesures proposé au plus dans les menus.
pub const MAX_BARS: usize = 999;

/// Opération sur le morceau. Positions en noires, sur des débuts de mesure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Arrange {
    /// Ajoute des mesures vides avant `at`.
    Insert { at: f64, bars: usize },
    /// Retire ce qui est entre les deux et rapproche la suite.
    Remove { from: f64, to: f64 },
    /// Répète une partie avant `at`.
    Copy { from: f64, to: f64, at: f64 },
    /// Déplace une partie avant `at`.
    Move { from: f64, to: f64, at: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Kept,
    /// Se trouve aussi ailleurs : ses clips sont des copies.
    Copied,
    /// Vide, au tempo de ce qui précède.
    Blank,
}

/// Tranche de l'ancien morceau, en noires.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Slice {
    from: f64,
    to: f64,
    kind: Kind,
}

/// Tranche à sa nouvelle place, en secondes.
struct Placed {
    from: f64,
    to: f64,
    /// Nouveau début.
    start: f64,
    kind: Kind,
}

impl Placed {
    /// Nouvelle place d'un instant de la tranche.
    fn moved(&self, time: f64) -> f64 {
        (time - self.from + self.start).max(0.0)
    }

    /// Ce que la tranche garde d'un clip, à sa nouvelle place.
    fn cut(&self, clip: &Clip) -> Option<Clip> {
        let starts_inside = clip.start >= self.from - SAME;
        let ends_inside = clip.end() <= self.to + SAME;
        let start = if starts_inside { clip.start } else { self.from };
        let end = if ends_inside { clip.end() } else { self.to };
        if !(starts_inside && ends_inside) && end - start < MIN_CLIP_SECONDS {
            return None;
        }
        let mut piece = clip.clone();
        piece.start = self.moved(start);
        piece.offset += start - clip.start;
        piece.length = end - start;
        if !starts_inside {
            piece.fade_in = 0.0;
        }
        if !ends_inside {
            piece.fade_out = 0.0;
        }
        piece.limit_fades();
        Some(piece)
    }

    fn holds(&self, time: f64) -> bool {
        time >= self.from - SAME && time < self.to - SAME
    }
}

/// Assemble des tranches, sans celles qui sont vides. Deux morceaux qui se suivaient déjà
/// n'en font qu'un : aucun clip n'y est coupé.
fn joined(parts: impl IntoIterator<Item = (f64, f64, Kind)>) -> Vec<Slice> {
    let mut slices: Vec<Slice> = Vec::new();
    for (from, to, kind) in parts {
        if to - from < SAME {
            continue;
        }
        match slices.last_mut() {
            Some(last) if last.kind == Kind::Kept && kind == Kind::Kept && last.to == from => {
                last.to = to;
            }
            _ => slices.push(Slice { from, to, kind }),
        }
    }
    slices
}

impl Arrange {
    fn slices(self, map: &TempoMap) -> Vec<Slice> {
        use Kind::{Blank, Copied, Kept};
        const END: f64 = f64::INFINITY;
        match self {
            Self::Insert { at, bars } => {
                let before = map.section((at - 10.0 * SAME).max(0.0));
                let length = before.signature.bar() * bars as f64;
                joined([(0.0, at, Kept), (0.0, length, Blank), (at, END, Kept)])
            }
            Self::Remove { from, to } => joined([(0.0, from, Kept), (to, END, Kept)]),
            Self::Copy { from, to, at } => {
                joined([(0.0, at, Kept), (from, to, Copied), (at, END, Kept)])
            }
            Self::Move { from, to, at } if at >= to => joined([
                (0.0, from, Kept),
                (to, at, Kept),
                (from, to, Kept),
                (at, END, Kept),
            ]),
            Self::Move { from, to, at } => joined([
                (0.0, at, Kept),
                (from, to, Kept),
                (at, from, Kept),
                (to, END, Kept),
            ]),
        }
    }

    /// Faux si l'opération ne changerait rien ou n'a pas de sens.
    fn is_useful(self) -> bool {
        match self {
            Self::Insert { bars, .. } => bars > 0,
            Self::Remove { from, to } | Self::Copy { from, to, .. } => to - from > SAME,
            Self::Move { from, to, at } => {
                to - from > SAME && !(from - SAME..=to + SAME).contains(&at)
            }
        }
    }

    /// Ce qui vient d'être fait, pour l'utilisateur.
    fn told(self, map: &TempoMap) -> String {
        let number = |at: f64| map.position(map.seconds(at)).bar;
        match self {
            Self::Insert { at, bars: 1 } => {
                trf!("Une mesure ajoutée avant la mesure {}.", "One bar added before bar {}."; number(at))
            }
            Self::Insert { at, bars } => {
                trf!("{bars} mesures ajoutées avant la mesure {}.", "{bars} bars added before bar {}."; number(at))
            }
            Self::Remove { from, to } => trf!("Retiré : {}.", "Removed: {}."; bars(map, from, to)),
            Self::Copy { from, to, .. } => {
                trf!("Répété : {}.", "Repeated: {}."; bars(map, from, to))
            }
            Self::Move { from, to, .. } => trf!("Déplacé : {}.", "Moved: {}."; bars(map, from, to)),
        }
    }
}

/// « mesures 5 à 8 »
pub fn bars(map: &TempoMap, from: f64, to: f64) -> String {
    let first = map.position(map.seconds(from)).bar;
    let last = map.position(map.seconds(to)).bar.max(first + 1) - 1;
    if first == last {
        trf!("mesure {first}", "bar {first}")
    } else {
        trf!("mesures {first} à {last}", "bars {first} to {last}")
    }
}

/// Début de la mesure la plus proche, en noires.
fn nearest_bar(map: &TempoMap, seconds: f64) -> f64 {
    map.nearest(map.quarters(seconds.max(0.0)), Some(f64::INFINITY))
}

/// Mesures entre deux instants, au moins une, en noires.
pub fn whole_bars(map: &TempoMap, start: f64, end: f64) -> (f64, f64) {
    let from = nearest_bar(map, start);
    let to = nearest_bar(map, end);
    if to - from > SAME {
        (from, to)
    } else {
        (from, map.bar(from + SAME).1)
    }
}

/// Remet une courbe bout à bout. Un point est ajouté de chaque côté des coupures, sauf
/// là où la courbe est plate.
fn rebuild(points: &mut Vec<Point>, scale: &Scale, slices: &[Placed]) {
    if points.is_empty() {
        return;
    }
    // Le second terme : ajouté ici.
    let mut fresh: Vec<(Point, bool)> = Vec::new();
    for (rank, slice) in slices.iter().enumerate() {
        if slice.kind == Kind::Blank {
            continue;
        }
        let edge = |time: f64, place: f64| {
            scale
                .at(points, time)
                .map(|value| (Point { time: place, value }, true))
        };
        if rank > 0 {
            fresh.extend(edge(slice.from, slice.start));
        }
        let inside = points.iter().filter(|point| slice.holds(point.time));
        fresh.extend(inside.map(|point| {
            let time = slice.moved(point.time);
            (Point { time, ..*point }, false)
        }));
        if slice.to.is_finite() {
            fresh.extend(edge(slice.to - BEFORE, slice.moved(slice.to)));
        }
    }
    let mut rank = 0;
    while rank < fresh.len() {
        let (point, added) = fresh[rank];
        let like = |other: &(Point, bool)| (other.0.value - point.value).abs() <= 1.0e-6;
        let twin = |other: &(Point, bool)| like(other) && (other.0.time - point.time).abs() < SAME;
        let before = rank.checked_sub(1).map(|before| &fresh[before]);
        let after = fresh.get(rank + 1);
        let flat = (before.is_some() || after.is_some())
            && before.is_none_or(like)
            && after.is_none_or(like);
        if added && (flat || before.is_some_and(twin) || after.is_some_and(twin)) {
            fresh.remove(rank);
            // Le précédent peut être devenu inutile à son tour.
            rank = rank.saturating_sub(1);
        } else {
            rank += 1;
        }
    }
    *points = fresh.into_iter().map(|(point, _)| point).collect();
}

impl Project {
    /// Fait l'opération et dit ce qui a changé, ou pourquoi elle est impossible.
    pub fn arrange(&mut self, edit: Arrange) -> Result<String, String> {
        if !edit.is_useful() {
            return Err(tr!(
                "Cette partie est déjà à cette place.",
                "This section is already in that place."
            )
            .to_owned());
        }
        let old = self.tempo_map();
        let slices = edit.slices(&old);
        let mut project = self.clone();
        project.arrange_tempo(&old, &slices);
        let new = project.tempo_map();
        let mut start = 0.0;
        let mut placed = Vec::with_capacity(slices.len());
        for slice in &slices {
            placed.push(Placed {
                from: old.seconds(slice.from),
                to: if slice.to.is_finite() {
                    old.seconds(slice.to)
                } else {
                    f64::INFINITY
                },
                start: new.seconds(start),
                kind: slice.kind,
            });
            start += slice.to - slice.from;
        }
        project.arrange_clips(&placed);
        project.arrange_curves(&placed);
        project.arrange_marks(&placed);
        if project.end() > MAX_START_SECONDS {
            return Err(tr!(
                "Le morceau dépasserait la durée permise.",
                "The song would be longer than allowed."
            )
            .to_owned());
        }
        *self = project;
        Ok(edit.told(&old))
    }

    /// Chaque tranche emporte ses changements, et commence avec le tempo et la mesure
    /// qu'elle avait.
    fn arrange_tempo(&mut self, old: &TempoMap, slices: &[Slice]) {
        let marks = std::mem::take(&mut self.changes);
        let mut current = (self.tempo, self.signature);
        let mut start = 0.0;
        for slice in slices {
            if slice.kind != Kind::Blank {
                let section = old.section(slice.from);
                let wanted = (section.tempo, section.signature);
                if start == 0.0 {
                    (self.tempo, self.signature) = wanted;
                } else if wanted != current {
                    self.changes.push(TempoMark {
                        position: start,
                        tempo: (wanted.0 != current.0).then_some(wanted.0),
                        signature: (wanted.1 != current.1).then_some(wanted.1),
                    });
                }
                current = wanted;
                let inside = marks.iter().filter(|mark| {
                    mark.position > slice.from + SAME && mark.position < slice.to - SAME
                });
                for mark in inside {
                    current.0 = mark.tempo.unwrap_or(current.0);
                    current.1 = mark.signature.unwrap_or(current.1);
                    self.changes.push(TempoMark {
                        position: mark.position - slice.from + start,
                        ..*mark
                    });
                }
            }
            start += slice.to - slice.from;
        }
        TempoMark::normalize(&mut self.changes);
    }

    fn arrange_clips(&mut self, slices: &[Placed]) {
        let mut next_id = self.next_id();
        for track in &mut self.tracks {
            for clip in std::mem::take(&mut track.clips) {
                // Le premier morceau gardé reste le même clip.
                let mut known = false;
                for slice in slices.iter().filter(|slice| slice.kind != Kind::Blank) {
                    let Some(mut piece) = slice.cut(&clip) else {
                        continue;
                    };
                    if known || slice.kind == Kind::Copied {
                        piece.id = next_id;
                        next_id += 1;
                    } else {
                        known = true;
                    }
                    track.clips.push(piece);
                }
            }
        }
    }

    fn arrange_curves(&mut self, slices: &[Placed]) {
        for slot in self.plugins_mut() {
            for curve in &mut slot.automation {
                let scale = curve.scale();
                rebuild(&mut curve.points, &scale, slices);
            }
        }
        let tracks = self.tracks.iter_mut().map(|track| &mut track.automation);
        let buses = self.buses.iter_mut().map(|bus| &mut bus.automation);
        let master = std::iter::once(&mut self.master.automation);
        for curve in tracks.chain(buses).chain(master).flatten() {
            rebuild(&mut curve.points, &curve.target.scale(), slices);
        }
    }

    fn arrange_marks(&mut self, slices: &[Placed]) {
        let markers = std::mem::take(&mut self.markers);
        for slice in slices.iter().filter(|slice| slice.kind != Kind::Blank) {
            let inside = markers.iter().filter(|marker| slice.holds(marker.time));
            self.markers.extend(inside.map(|marker| Marker {
                name: marker.name.clone(),
                time: slice.moved(marker.time),
            }));
        }
        let range = self.loop_range;
        if !range.is_set() {
            return;
        }
        // Ce qui reste de la région : elle s'allonge avec ce qu'on y ajoute.
        let kept = || slices.iter().filter(|slice| slice.kind == Kind::Kept);
        // Tout entière dans une tranche, elle la suit, même déplacée.
        let whole = kept().find(|slice| slice.holds(range.start) && range.end <= slice.to + SAME);
        let start = whole.or_else(|| kept().find(|slice| slice.to > range.start + SAME));
        let end = whole.or_else(|| kept().rfind(|slice| slice.from < range.end - SAME));
        let place = start.zip(end).map(|(first, last)| {
            let start = first.moved(range.start.max(first.from));
            (start, last.moved(range.end.min(last.to)))
        });
        let place = place.and_then(|(start, end)| {
            (start < end)
                .then(|| LoopRange::between(start, end))
                .flatten()
        });
        self.loop_range = place.map_or_else(LoopRange::default, |place| LoopRange {
            start: place.start,
            end: place.end,
            ..range
        });
    }

    /// Partie qui commence à ce repère et va jusqu'au suivant, ou à la fin du morceau.
    pub fn part_at(&self, marker: f64) -> (f64, f64) {
        let map = self.tempo_map();
        let end = self.marker_after(marker + SAME);
        let end = end.unwrap_or_else(|| map.bar_after(self.end()));
        whole_bars(&map, marker, end.max(marker))
    }

    /// Endroits où poser une partie, avec leur nom, dans l'ordre du morceau.
    fn destinations(&self, map: &TempoMap) -> Vec<(String, f64)> {
        let markers = self.markers.iter();
        let mut places: Vec<_> = markers
            .map(|marker| {
                let at = nearest_bar(map, marker.time);
                let bar = map.position(map.seconds(at)).bar;
                (
                    trf!("Avant « {} », mesure {bar}", "Before “{}”, bar {bar}"; marker.name),
                    at,
                )
            })
            .collect();
        if places.iter().all(|(_, at)| *at > SAME) {
            places.push((tr!("Au début", "At the start").to_owned(), 0.0));
        }
        let end = map.quarters(map.bar_after(self.end()));
        places.push((tr!("À la fin", "At the end").to_owned(), end));
        places.sort_by(|a, b| a.1.total_cmp(&b.1));
        places
    }
}

/// Ce qu'on peut faire d'une partie, en noires.
pub fn part_menu(ui: &mut Ui, project: &Project, (from, to): (f64, f64)) -> Option<Arrange> {
    let map = project.tempo_map();
    let mut edit = None;
    let name = bars(&map, from, to);
    ui.strong(format!("{}{}", name[..1].to_uppercase(), &name[1..]));
    if ui
        .button(tr!("Répéter juste après", "Repeat right after"))
        .on_hover_text(tr!(
            "Clips, courbes, tempo et repères ; la suite se décale",
            "Clips, curves, tempo and markers; what follows is shifted"
        ))
        .clicked()
    {
        edit = Some(Arrange::Copy { from, to, at: to });
    }
    let places = project.destinations(&map);
    ui.menu_button(tr!("Copier", "Copy"), |ui| {
        for (name, at) in &places {
            if ui.button(name).clicked() {
                edit = Some(Arrange::Copy { from, to, at: *at });
            }
        }
    });
    let elsewhere = |at: f64| Arrange::Move { from, to, at }.is_useful();
    let can_move = places.iter().any(|(_, at)| elsewhere(*at));
    ui.add_enabled_ui(can_move, |ui| {
        ui.menu_button(tr!("Déplacer", "Move"), |ui| {
            for (name, at) in places.iter().filter(|(_, at)| elsewhere(*at)) {
                if ui.button(name).clicked() {
                    edit = Some(Arrange::Move { from, to, at: *at });
                }
            }
        });
    });
    if ui
        .button(tr!("Retirer ces mesures", "Remove these bars"))
        .on_hover_text(tr!("La suite se rapproche", "What follows moves closer"))
        .clicked()
    {
        edit = Some(Arrange::Remove { from, to });
    }
    if edit.is_some() {
        ui.close();
    }
    edit
}

/// Ajout ou retrait de `count` mesures à partir de celle qui commence à `at`.
pub fn bars_menu(ui: &mut Ui, map: &TempoMap, at: f64, count: &mut usize) -> Option<Arrange> {
    let mut edit = None;
    ui.horizontal(|ui| {
        let unit = if *count == 1 { tr!(" mesure", " bar") } else { tr!(" mesures", " bars") };
        let value = DragValue::new(count).range(1..=MAX_BARS);
        ui.add(value.speed(0.1).suffix(unit));
        let hint = tr!(
            "Des mesures vides, sur toutes les pistes ; la suite se décale",
            "Empty bars, on every track; what follows is shifted"
        );
        if ui.button(tr!("Insérer ici", "Insert here")).on_hover_text(hint).clicked() {
            edit = Some(Arrange::Insert { at, bars: *count });
        }
        let to = map.quarters(map.bars_later(map.seconds(at), *count));
        let hint = trf!("Retire : {}. La suite se rapproche", "Removes: {}. What follows moves closer"; bars(map, at, to));
        if ui.button(tr!("Retirer", "Remove")).on_hover_text(hint).clicked() {
            edit = Some(Arrange::Remove { from: at, to });
        }
    });
    if edit.is_some() {
        ui.close();
    }
    edit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{Automation, Target};
    use crate::project::Note;
    use crate::project::tests::{clip, project};
    use daw_core::Signature;

    /// 120 BPM en 4/4 : une mesure dure 2 s, et vaut 4 noires.
    fn song() -> Project {
        let mut midi = clip(3, 4.0, 4.0);
        midi.notes = Some(
            (0..8)
                .map(|beat| Note {
                    start: f64::from(beat) * 0.5,
                    length: 0.4,
                    pitch: 60 + beat as u8,
                    velocity: 1.0,
                })
                .collect(),
        );
        // Un clip audio à cheval sur les mesures 2 à 5, un clip MIDI sur 3 et 4.
        let mut project = project(vec![vec![clip(1, 2.0, 8.0)], vec![midi]]);
        for (name, time) in [("Couplet", 0.0), ("Refrain", 4.0), ("Fin", 8.0)] {
            project.markers.push(Marker {
                name: name.to_owned(),
                time,
            });
        }
        project
    }

    fn places(project: &Project, track: usize) -> Vec<(f64, f64, f64)> {
        let round = |value: f64| (value * 1.0e6).round() / 1.0e6;
        let clips = project.tracks[track].clips.iter();
        let mut places: Vec<_> = clips
            .map(|clip| (round(clip.start), round(clip.offset), round(clip.length)))
            .collect();
        places.sort_by(|a, b| a.0.total_cmp(&b.0));
        places
    }

    fn markers(project: &Project) -> Vec<(&str, f64)> {
        let markers = project.markers.iter();
        markers
            .map(|marker| (marker.name.as_str(), marker.time))
            .collect()
    }

    fn at(project: &Project, time: f64) -> f32 {
        let curve = &project.tracks[0].automation[0];
        curve.target.scale().at(&curve.points, time).unwrap()
    }

    #[test]
    fn repeating_a_chorus_moves_everything_after_it() {
        let mut project = song();
        project.set_tempo_at(16.0, 60.0);
        project.tracks[0].automation.push(Automation {
            target: Target::Volume,
            points: vec![
                Point {
                    time: 0.0,
                    value: -20.0,
                },
                Point {
                    time: 10.0,
                    value: 0.0,
                },
            ],
        });
        let (from, to) = project.part_at(4.0);
        assert_eq!((from, to), (8.0, 16.0));
        project.arrange(Arrange::Copy { from, to, at: to }).unwrap();
        // L'audio est coupé à la fin du refrain, reprend au début, puis continue.
        assert_eq!(
            places(&project, 0),
            [(2.0, 0.0, 6.0), (8.0, 2.0, 4.0), (12.0, 6.0, 2.0)]
        );
        assert_eq!(places(&project, 1), [(4.0, 0.0, 4.0), (8.0, 0.0, 4.0)]);
        let ids: std::collections::BTreeSet<_> = project.clips().map(|clip| clip.id).collect();
        assert_eq!(ids.len(), 5);
        assert_eq!(
            markers(&project),
            [
                ("Couplet", 0.0),
                ("Refrain", 4.0),
                ("Refrain", 8.0),
                ("Fin", 12.0)
            ]
        );
        // Le tempo change toujours après le refrain.
        assert_eq!(project.changes.len(), 1);
        assert_eq!(project.changes[0].position, 24.0);
        // La courbe : la même pente deux fois, avec une marche entre les deux.
        for (time, value) in [
            (2.0, -16.0),
            (6.0, -8.0),
            (8.0 - 1.0e-6, -4.0),
            (8.0, -12.0),
            (10.0, -8.0),
            (12.0, -4.0),
            (13.0, -2.0),
        ] {
            assert!((at(&project, time) - value).abs() < 1.0e-3, "à {time}");
        }
    }

    #[test]
    fn inserting_then_removing_gives_the_same_song_back() {
        let mut project = song();
        project.set_tempo_at(8.0, 90.0);
        project.set_signature_at(16.0, Signature { beats: 3, unit: 4 });
        project.loop_range = LoopRange::between(2.0, 6.0).unwrap();
        project.tracks[0].automation.push(Automation {
            target: Target::Volume,
            points: vec![
                Point {
                    time: 1.0,
                    value: -20.0,
                },
                Point {
                    time: 9.0,
                    value: 0.0,
                },
            ],
        });
        let before = project.clone();
        let sounds = |project: &Project| -> Vec<_> {
            let clips = project.clips();
            clips.flat_map(|clip| clip.placed_notes(48_000)).collect()
        };
        for bar in [0.0, 4.0, 8.0, 12.0, 16.0] {
            let mut edited = before.clone();
            edited
                .arrange(Arrange::Insert { at: bar, bars: 3 })
                .unwrap();
            assert_ne!(edited, before);
            let to = bar + 12.0;
            edited.arrange(Arrange::Remove { from: bar, to }).unwrap();
            assert_eq!(edited.tempo_map(), before.tempo_map(), "mesure {bar}");
            assert_eq!(markers(&edited).len(), 3);
            assert_eq!(sounds(&edited), sounds(&before));
            for (a, b) in edited.markers.iter().zip(&before.markers) {
                assert!((a.time - b.time).abs() < 1.0e-9);
            }
            assert!((edited.loop_range.start - before.loop_range.start).abs() < 1.0e-9);
            assert!((edited.loop_range.end - before.loop_range.end).abs() < 1.0e-9);
            for time in [0.0, 2.0, 5.0, 8.9, 20.0] {
                assert!((at(&edited, time) - at(&before, time)).abs() < 1.0e-3);
            }
        }
    }

    #[test]
    fn a_part_keeps_its_tempo_and_signature_where_it_goes() {
        let mut project = song();
        // Le refrain seul est à 60 BPM et en 3/4 : deux mesures de 3 s.
        project.set_tempo_at(8.0, 60.0);
        project.set_signature_at(8.0, Signature { beats: 3, unit: 4 });
        project.set_tempo_at(14.0, 120.0);
        project.set_signature_at(14.0, Signature::default());
        project.markers[2].time = project.tempo_map().seconds(14.0);
        let (from, to) = project.part_at(4.0);
        assert_eq!((from, to), (8.0, 14.0));
        project.loop_range = LoopRange::between(4.0, 10.0).unwrap();
        project
            .arrange(Arrange::Move { from, to, at: 0.0 })
            .unwrap();
        assert_eq!((project.tempo, project.signature.beats), (60.0, 3));
        // La région suit la partie qu'elle couvrait.
        assert_eq!(
            (project.loop_range.start, project.loop_range.end),
            (0.0, 6.0)
        );
        let map = project.tempo_map();
        assert_eq!(map.section(6.0).tempo, 120.0);
        assert_eq!(map.section(6.0).signature, Signature::default());
        assert_eq!(project.changes.len(), 1);
        assert_eq!(
            markers(&project),
            [("Refrain", 0.0), ("Couplet", 6.0), ("Fin", 10.0)]
        );
        // Et retour à sa place.
        project
            .arrange(Arrange::Move {
                from: 0.0,
                to: 6.0,
                at: 14.0,
            })
            .unwrap();
        assert_eq!(project.tempo, 120.0);
        assert_eq!(project.tempo_map().section(8.0).tempo, 60.0);
        assert_eq!(project.tempo_map().section(14.0).tempo, 120.0);
        assert_eq!(markers(&project)[1], ("Refrain", 4.0));
    }

    #[test]
    fn removing_bars_closes_the_gap() {
        let mut project = song();
        project.loop_range = LoopRange::between(4.0, 8.0).unwrap();
        project
            .arrange(Arrange::Remove {
                from: 8.0,
                to: 16.0,
            })
            .unwrap();
        assert_eq!(places(&project, 0), [(2.0, 0.0, 2.0), (4.0, 6.0, 2.0)]);
        assert!(places(&project, 1).is_empty());
        assert_eq!(markers(&project), [("Couplet", 0.0), ("Fin", 4.0)]);
        assert!(!project.loop_range.is_set());
    }

    #[test]
    fn blank_bars_hold_the_value_of_a_curve() {
        let mut project = song();
        project.tracks[0].automation.push(Automation {
            target: Target::Volume,
            points: vec![
                Point {
                    time: 0.0,
                    value: -10.0,
                },
                Point {
                    time: 4.0,
                    value: 0.0,
                },
            ],
        });
        project
            .arrange(Arrange::Insert { at: 4.0, bars: 2 })
            .unwrap();
        for (time, value) in [
            (1.0, -7.5),
            (2.0, -5.0),
            (4.0, -5.0),
            (6.0, -5.0),
            (8.0, 0.0),
        ] {
            assert!((at(&project, time) - value).abs() < 1.0e-3, "à {time}");
        }
        // Une courbe plate ne gagne aucun point, même si tous les siens disparaissent.
        project.tracks[0].automation[0].points = vec![Point {
            time: 5.0,
            value: -3.0,
        }];
        project
            .arrange(Arrange::Remove {
                from: 8.0,
                to: 12.0,
            })
            .unwrap();
        assert_eq!(project.tracks[0].automation[0].points.len(), 1);
        assert_eq!(at(&project, 0.0), -3.0);
    }

    #[test]
    fn useless_or_endless_changes_are_refused() {
        let mut project = song();
        let before = project.clone();
        let (from, to) = (4.0, 8.0);
        assert!(
            project
                .arrange(Arrange::Move { from, to, at: 8.0 })
                .is_err()
        );
        assert!(project.arrange(Arrange::Remove { from, to: from }).is_err());
        let (at, bars) = (0.0, 50_000);
        assert!(project.arrange(Arrange::Insert { at, bars }).is_err());
        assert_eq!(project, before);
    }
}
