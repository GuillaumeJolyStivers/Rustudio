//! Motifs de la boîte à rythme, et leurs notes. Un clip lié à un motif reste un clip de
//! notes ordinaire : ses notes sont récrites dès que le motif, le tempo ou la place du
//! clip changent.

use daw_core::{lang::Text, trf};
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;

use daw_core::TempoMap;
use daw_core::synth::MAX_PITCH;
use serde::{Deserialize, Serialize};

use crate::kit::{Kit, Sound};
use crate::project::{Clip, MIN_NOTE_SECONDS, Note, Project, Track};

pub const MAX_LINES: usize = 32;
pub const MAX_STEPS: usize = 64;
pub const MAX_ROLLS: u8 = 8;
pub const MAX_PATTERNS: usize = 64;
pub const MIN_STRENGTH: f32 = 0.05;
/// Retard extrême d'un pas sur deux, en pas : le second devient un sixième du couple.
pub const MAX_SWING: f32 = 0.5;

/// Vrai si un pas de `step` noires va par deux : ni triolet, ni plus d'une mesure.
pub fn can_swing(step: f64) -> bool {
    step.log2().fract() == 0.0
}

/// Pas de grille les plus proches d'une position en noires, le meilleur d'abord. Dans
/// chaque mesure, un pas sur deux est en retard de `swing` pas.
pub fn swung_steps(map: &TempoMap, quarters: f64, step: f64, swing: f32) -> Vec<f64> {
    let swing = if can_swing(step) {
        f64::from(swing)
    } else {
        0.0
    };
    let (start, end) = map.bar(quarters);
    let first = ((quarters - start) / step).floor().max(1.0) - 1.0;
    let mut steps: Vec<f64> = (0..4)
        .map(|rank| {
            let rank = first + f64::from(rank);
            let late = if rank % 2.0 == 1.0 { swing } else { 0.0 };
            let place = start + (rank + late) * step;
            // La mesure suivante repart sur un pas droit.
            if end - (start + rank * step) < SAME {
                end
            } else {
                place.min(end)
            }
        })
        .collect();
    // À égale distance, le plus tardif, comme sans swing.
    steps.sort_by(|a, b| {
        let gap = |place: &f64| (place - quarters).abs();
        gap(a).total_cmp(&gap(b)).then(b.total_cmp(a))
    });
    steps.dedup();
    steps
}
/// Pas par noire, et nom de la valeur d'un pas.
pub const DIVISIONS: [(u8, Text); 5] = [
    (2, Text::same("1/8")),
    (3, Text("1/8 triolet", "1/8 triplet")),
    (4, Text::same("1/16")),
    (6, Text("1/16 triolet", "1/16 triplet")),
    (8, Text::same("1/32")),
];
/// Longueur d'un cycle au-delà de laquelle il n'est plus proposé en entier.
pub const MAX_CYCLE_BARS: usize = 64;

/// Pas d'une ligne neuve.
const NEW_STEPS: usize = 16;
/// Touches des lignes d'un motif neuf : grosse caisse, caisse claire, claquement,
/// charlestons, toms et cloche de la norme General MIDI.
const NEW_KEYS: [u8; 8] = [36, 38, 39, 42, 46, 45, 48, 56];
/// Divisions d'une noire où se tire la chance, communes à tous les pas proposés.
const TICKS: f64 = 960.0;
/// Écart entre deux instants confondus, en secondes.
const SAME: f64 = 1.0e-6;
/// Garde-fou pour un clip de plusieurs heures.
const MAX_NOTES: usize = 50_000;

/// Frappe d'un pas.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Hit {
    pub strength: f32,
    /// Probabilité d'être jouée.
    #[serde(default = "always", skip_serializing_if = "is_always")]
    pub chance: f32,
    /// Coups répartis dans le pas.
    #[serde(default = "once", skip_serializing_if = "is_once")]
    pub rolls: u8,
}

fn always() -> f32 {
    1.0
}

fn is_always(chance: &f32) -> bool {
    *chance >= 1.0
}

fn once() -> u8 {
    1
}

fn is_once(rolls: &u8) -> bool {
    *rolls == 1
}

impl Default for Hit {
    fn default() -> Self {
        Self {
            strength: 0.8,
            chance: always(),
            rolls: once(),
        }
    }
}

/// Un son du motif : une rangée de la grille, un anneau du cercle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub key: u8,
    /// Pas joués avant de recommencer.
    length: usize,
    /// Au moins `length` : raccourcir une ligne garde ses derniers pas pour plus tard.
    steps: Vec<Option<Hit>>,
}

impl Line {
    pub fn new(key: u8) -> Self {
        Self {
            key,
            length: NEW_STEPS,
            steps: vec![None; NEW_STEPS],
        }
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn steps(&self) -> &[Option<Hit>] {
        &self.steps[..self.length]
    }

    pub fn steps_mut(&mut self) -> &mut [Option<Hit>] {
        &mut self.steps[..self.length]
    }

    pub fn resize(&mut self, length: usize) {
        self.length = length.clamp(1, MAX_STEPS);
        if self.steps.len() < self.length {
            self.steps.resize(self.length, None);
        }
    }

    /// Retire toutes les frappes, même au-delà de la longueur.
    pub fn clear(&mut self) {
        self.steps.fill(None);
    }

    pub fn count(&self) -> usize {
        self.steps().iter().flatten().count()
    }

    /// Répartit `count` frappes le plus régulièrement possible, à partir de la
    /// première déjà là. Les frappes gardent leurs réglages, dans l'ordre.
    pub fn spread(&mut self, count: usize) {
        let length = self.length;
        let count = count.min(length);
        let first = self.steps().iter().position(Option::is_some).unwrap_or(0);
        let mut old: Vec<Hit> = self.steps().iter().copied().flatten().collect();
        old.resize(count, Hit::default());
        let mut hits = old.into_iter();
        for place in 0..length {
            // Rythme euclidien : 3 frappes sur 8 pas donnent x..x..x.
            let step = (first + place) % length;
            self.steps[step] = if place * count % length < count {
                hits.next()
            } else {
                None
            };
        }
    }

    /// Retarde toutes les frappes de `by` pas ; ce qui sort à la fin revient au début.
    pub fn turn(&mut self, by: isize) {
        let shift = by.rem_euclid(self.length as isize) as usize;
        self.steps_mut().rotate_right(shift);
    }

    fn sanitize(&mut self) {
        self.key = self.key.min(MAX_PITCH);
        self.steps.truncate(MAX_STEPS);
        self.resize(self.length);
        for hit in self.steps.iter_mut().flatten() {
            hit.strength = hit.strength.clamp(MIN_STRENGTH, 1.0);
            hit.chance = hit.chance.clamp(0.0, 1.0);
            hit.rolls = hit.rolls.clamp(1, MAX_ROLLS);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pattern {
    /// Tiré au hasard : un clip collé dans un autre projet n'y trouve pas par erreur un
    /// motif étranger.
    pub id: u64,
    pub name: String,
    /// Pas par noire.
    pub division: u8,
    /// Retard d'un pas sur deux, en pas.
    #[serde(default)]
    pub swing: f32,
    /// Change le tirage des frappes incertaines.
    #[serde(default)]
    pub seed: u32,
    pub lines: Vec<Line>,
}

impl Pattern {
    /// Motif sans frappe. Avec un kit, seulement les sons qu'il contient.
    pub fn new(name: String, kit: Option<&Kit>) -> Self {
        let played = |key: &u8| kit.is_none_or(|kit| kit.pad_at(*key).is_some());
        let mut keys: Vec<u8> = NEW_KEYS.into_iter().filter(played).collect();
        if keys.is_empty() {
            let pads = kit.iter().flat_map(|kit| &kit.pads);
            keys = pads.map(|pad| pad.low).take(NEW_KEYS.len()).collect();
            keys.sort_unstable();
            keys.dedup();
        }
        Self {
            id: fresh_id(),
            name,
            division: 4,
            swing: 0.0,
            seed: 0,
            lines: keys.into_iter().map(Line::new).collect(),
        }
    }

    /// Même motif sous une autre identité.
    pub fn copied(&self, name: String) -> Self {
        Self {
            id: fresh_id(),
            name,
            ..self.clone()
        }
    }

    /// Motif tiré des notes d'un clip, calées au pas le plus proche. Rien si elles ne
    /// tiennent pas dans les plus longues lignes.
    pub fn from_clip(name: String, clip: &Clip, map: &TempoMap, kit: Option<&Kit>) -> Option<Self> {
        let mut pattern = Self::new(name, kit);
        let shift = clip.start - clip.offset;
        let origin = map.quarters(shift);
        let step = |time: f64| {
            let steps = (map.quarters(time) - origin) * f64::from(pattern.division);
            steps.round().max(0.0) as usize
        };
        let inside = clip.offset - SAME..clip.offset + clip.length - SAME;
        let notes = clip.notes.iter().flatten();
        let placed: Vec<_> = notes
            .filter(|note| inside.contains(&note.start))
            .map(|note| (step(note.start + shift), note))
            .collect();
        if placed.is_empty() {
            return Some(pattern);
        }
        let last = placed.iter().map(|(step, _)| *step).max().unwrap_or(0);
        // Une mesure entière de doubles croches, sauf si le clip n'en a pas tant.
        let length = step(clip.end()).max(last + 1);
        let length = if length > MAX_STEPS {
            (last + 1).next_multiple_of(NEW_STEPS)
        } else {
            length
        };
        if length > MAX_STEPS {
            return None;
        }
        let mut lines: Vec<Line> = Vec::new();
        for (step, note) in placed {
            let known = lines.iter().position(|line| line.key == note.pitch);
            let index = known.unwrap_or_else(|| {
                let mut line = Line::new(note.pitch);
                line.resize(length);
                lines.push(line);
                lines.len() - 1
            });
            lines[index].steps_mut()[step] = Some(Hit {
                strength: note.velocity.clamp(MIN_STRENGTH, 1.0),
                ..Default::default()
            });
        }
        lines.sort_by_key(|line| line.key);
        if lines.len() > MAX_LINES {
            return None;
        }
        pattern.lines = lines;
        Some(pattern)
    }

    /// Vrai si un pas sur deux peut être retardé.
    pub fn swings(&self) -> bool {
        self.division.is_power_of_two()
    }

    pub fn has_chance(&self) -> bool {
        let steps = self.lines.iter().flat_map(Line::steps);
        steps.flatten().any(|hit| hit.chance < 1.0)
    }

    /// Pas au bout desquels toutes les lignes repartent ensemble.
    fn cycle(&self) -> u64 {
        let lengths = self.lines.iter().map(|line| line.len() as u64);
        lengths.fold(1, lcm)
    }

    /// Mesures au bout desquelles le motif et la mesure repartent ensemble. Rien s'il
    /// en faut trop, ou si la mesure ne contient pas un nombre entier de pas.
    pub fn cycle_bars(&self, bar_quarters: f64) -> Option<usize> {
        let steps = bar_quarters * f64::from(self.division);
        let bar = steps.round();
        if bar < 1.0 || (steps - bar).abs() > SAME {
            return None;
        }
        let bars = lcm(self.cycle(), bar as u64) / bar as u64;
        usize::try_from(bars)
            .ok()
            .filter(|bars| *bars <= MAX_CYCLE_BARS)
    }

    /// Notes du motif répété dans la partie gardée du clip, comptées comme les
    /// siennes. Le premier pas tombe au début de son contenu : scinder ou rogner le
    /// clip ne décale rien.
    fn notes(&self, clip: &Clip, map: &TempoMap) -> Vec<Note> {
        let mut notes = Vec::new();
        let shift = clip.start - clip.offset;
        let origin = map.quarters(shift);
        let division = f64::from(self.division);
        let swing = if self.swings() {
            f64::from(self.swing)
        } else {
            0.0
        };
        let place = |step: u64| {
            let late = if step % 2 == 1 { swing } else { 0.0 };
            origin + (step as f64 + late) / division
        };
        let time = |quarters: f64| map.seconds(quarters) - shift;
        let (from, to) = (clip.offset - SAME, clip.offset + clip.length - SAME);
        // Un pas plus tôt : ses derniers coups peuvent tomber dans le clip.
        let first = (map.quarters(clip.start) - origin) * division - 1.0;
        let mut step = first.floor().max(0.0) as u64;
        while !self.lines.is_empty() && notes.len() < MAX_NOTES {
            let (start, end) = (place(step), place(step + 1));
            if time(start) >= to {
                break;
            }
            let tick = ((origin + step as f64 / division) * TICKS).round() as i64;
            for line in &self.lines {
                let Some(hit) = line.steps()[(step % line.len() as u64) as usize] else {
                    continue;
                };
                if hit.chance < 1.0 && self.draw(line.key, tick) >= hit.chance {
                    continue;
                }
                let rolls = f64::from(hit.rolls.max(1));
                for roll in 0..hit.rolls.max(1) {
                    let part = (end - start) / rolls;
                    let start = start + f64::from(roll) * part;
                    let begin = time(start);
                    if begin >= from && begin < to {
                        notes.push(Note {
                            start: begin.max(0.0),
                            length: (time(start + part) - begin).max(MIN_NOTE_SECONDS),
                            pitch: line.key,
                            velocity: hit.strength,
                        });
                    }
                }
            }
            step += 1;
        }
        notes
    }

    /// Nombre de 0 à 1 qui ne dépend que de la touche et de l'endroit du morceau :
    /// la lecture et l'export entendent le même tirage.
    fn draw(&self, key: u8, tick: i64) -> f32 {
        let mut state = (tick as u64) ^ (u64::from(key) << 48) ^ (u64::from(self.seed) << 56);
        // SplitMix64, trois tours : des entrées voisines donnent des tirages sans lien.
        for _ in 0..3 {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15 ^ u64::from(self.seed));
            state = (state ^ (state >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            state = (state ^ (state >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            state ^= state >> 31;
        }
        (state >> 40) as f32 / (1_u64 << 24) as f32
    }

    /// Ajoute une ligne pour chacun de ces fichiers du kit qui n'en a pas.
    pub fn adopt(&mut self, kit: &Kit, files: &[PathBuf]) {
        for pad in &kit.pads {
            let added = matches!(&pad.sound, Sound::File(path) if files.contains(path));
            let known = self.lines.iter().any(|line| pad.holds(line.key));
            if added && !known && self.lines.len() < MAX_LINES {
                self.lines.push(Line::new(pad.low));
            }
        }
    }

    fn sanitize(&mut self) {
        if !DIVISIONS
            .iter()
            .any(|(division, _)| *division == self.division)
        {
            self.division = 4;
        }
        self.swing = self.swing.clamp(0.0, MAX_SWING);
        self.lines.truncate(MAX_LINES);
        self.lines.iter_mut().for_each(Line::sanitize);
    }
}

fn fresh_id() -> u64 {
    RandomState::new().hash_one(0)
}

fn lcm(a: u64, b: u64) -> u64 {
    let (mut x, mut y) = (a, b);
    while y > 0 {
        (x, y) = (y, x % y);
    }
    (a / x).saturating_mul(b)
}

/// Des nombres relus dans un fichier peuvent différer d'un cheveu.
fn same_notes(a: &[Note], b: &[Note]) -> bool {
    let same = |a: &Note, b: &Note| {
        a.pitch == b.pitch
            && (a.start - b.start).abs() < SAME
            && (a.length - b.length).abs() < SAME
            && (a.velocity - b.velocity).abs() < 1.0e-4
    };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
}

impl Track {
    pub fn pattern(&self, id: u64) -> Option<&Pattern> {
        self.patterns.iter().find(|pattern| pattern.id == id)
    }

    /// Premier nom libre : « A », « B »… puis « Motif 27 ».
    pub fn pattern_name(&self) -> String {
        let letters = ('A'..='Z').map(String::from);
        let numbers = (27..).map(|number| trf!("Motif {number}", "Pattern {number}"));
        let taken = |name: &String| self.patterns.iter().any(|pattern| pattern.name == *name);
        letters
            .chain(numbers)
            .find(|name| !taken(name))
            .unwrap_or_default()
    }

    pub fn sanitize_patterns(&mut self) {
        self.patterns.truncate(MAX_PATTERNS);
        self.patterns.iter_mut().for_each(Pattern::sanitize);
    }
}

impl Project {
    /// Récrit les notes des clips liés à un motif. Un clip passé sur une autre piste y
    /// apporte son motif ; sans motif, il garde ses notes et redevient ordinaire.
    pub fn follow_patterns(&mut self) {
        if self.clips().all(|clip| clip.pattern.is_none()) {
            return;
        }
        for track in 0..self.tracks.len() {
            let links = self.tracks[track].clips.iter();
            let links: Vec<u64> = links.filter_map(|clip| clip.pattern).collect();
            for id in links {
                if self.tracks[track].pattern(id).is_none()
                    && self.tracks[track].patterns.len() < MAX_PATTERNS
                    && let Some(found) = self.tracks.iter().find_map(|track| track.pattern(id))
                {
                    let found = found.clone();
                    self.tracks[track].patterns.push(found);
                }
            }
        }
        let map = self.tempo_map();
        for track in &mut self.tracks {
            let patterns = &track.patterns;
            for clip in &mut track.clips {
                let Some(id) = clip.pattern else {
                    continue;
                };
                let pattern = patterns.iter().find(|pattern| pattern.id == id);
                match pattern.filter(|_| clip.is_midi() && clip.takes.is_empty()) {
                    Some(pattern) => {
                        let notes = pattern.notes(clip, &map);
                        if !same_notes(clip.notes.as_deref().unwrap_or_default(), &notes) {
                            clip.notes = Some(notes);
                        }
                    }
                    None => clip.pattern = None,
                }
            }
        }
    }

    /// Ajoute une piste de batterie, un motif vide et son clip de quatre mesures à
    /// partir de celle qui contient `time`. Renvoie le clip.
    pub fn add_rhythm_track(&mut self, time: f64) -> Option<u64> {
        let count = self.tracks.len();
        self.add_midi_track();
        let track = self.tracks.get_mut(count)?;
        track.name = trf!("Rythme {}", "Rhythm {}"; count + 1);
        let kit = track.kit.insert(Kit::drums());
        let pattern = Pattern::new("A".to_owned(), Some(kit));
        let id = pattern.id;
        track.patterns.push(pattern);
        let map = self.tempo_map();
        let start = map.bar_before(time);
        self.add_pattern_clip(count, id, start, map.bars_later(start, 4) - start)
    }

    /// Pose un motif, raccourci au clip suivant.
    pub fn add_pattern_clip(
        &mut self,
        track: usize,
        pattern: u64,
        start: f64,
        length: f64,
    ) -> Option<u64> {
        let id = self.add_midi_clip(track, start, length)?;
        self.clip_mut(id)?.pattern = Some(pattern);
        self.follow_patterns();
        Some(id)
    }

    /// Mesures que touche un clip.
    pub fn bars(&self, clip: &Clip) -> usize {
        let map = self.tempo_map();
        let last = map.position(clip.end() - 1.0e-3).bar;
        (last + 1).saturating_sub(map.position(clip.start).bar) as usize
    }

    /// Donne à un clip une longueur en mesures, sans toucher au clip suivant.
    pub fn set_bars(&mut self, id: u64, bars: usize) {
        let map = self.tempo_map();
        let Some((track, clip)) = self.find(id) else {
            return;
        };
        let clips = &mut self.tracks[track].clips;
        let start = clips[clip].start;
        let next = clips.iter().map(|clip| clip.start);
        let next = next
            .filter(|other| *other > start + SAME)
            .fold(f64::INFINITY, f64::min);
        // Des clips qui se chevauchaient déjà le restent.
        let limit = next.max(clips[clip].end());
        clips[clip].length = map.bars_later(start, bars.max(1)).min(limit) - start;
        self.follow_patterns();
    }

    /// Vrai si rien n'occupe la piste juste après ce clip.
    pub fn is_free_after(&self, id: u64) -> bool {
        self.find(id).is_some_and(|(track, clip)| {
            let clips = &self.tracks[track].clips;
            let end = clips[clip].end();
            clips
                .iter()
                .all(|clip| clip.end() <= end + SAME || clip.start > end + SAME)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(line: &Line) -> String {
        let steps = line.steps().iter();
        steps.map(|s| if s.is_some() { 'x' } else { '.' }).collect()
    }

    fn line(steps: &str) -> Line {
        let mut line = Line::new(36);
        line.resize(steps.len());
        for (step, c) in line.steps_mut().iter_mut().zip(steps.chars()) {
            *step = (c == 'x').then(Hit::default);
        }
        line
    }

    /// 120 BPM : un pas dure 0,125 s. Clip d'une mesure à deux secondes.
    fn project(lines: Vec<Line>) -> (Project, u64) {
        let mut project = Project::default();
        let id = project.add_rhythm_track(2.0).unwrap();
        project.tracks[0].patterns[0].lines = lines;
        project.set_bars(id, 1);
        (project, id)
    }

    fn steps(project: &Project) -> Vec<(f64, u8)> {
        let mut played: Vec<_> = project
            .clips()
            .flat_map(|clip| clip.placed_notes(1_000))
            .map(|note| (note.start as f64 / 125.0, note.pitch))
            .collect();
        played.sort_by(|a, b| a.partial_cmp(b).unwrap());
        played
    }

    #[test]
    fn hits_are_spread_evenly_and_keep_their_settings() {
        let mut line = line("........");
        for (count, expected) in [
            (1, "x......."),
            (3, "x..x..x."),
            (5, "x.x.xx.x"),
            (8, "xxxxxxxx"),
            (2, "x...x..."),
            (0, "........"),
        ] {
            line.spread(count);
            assert_eq!(line.count(), count);
            assert_eq!(drawn(&line), expected, "{count} frappes");
        }
        line.spread(2);
        line.turn(3);
        assert_eq!(drawn(&line), "...x...x");
        line.steps_mut()[7].as_mut().unwrap().strength = 0.3;
        line.spread(3);
        let strengths: Vec<_> = line.steps().iter().flatten().map(|h| h.strength).collect();
        assert!(line.steps()[3].is_some(), "la première frappe ne bouge pas");
        assert_eq!(strengths.iter().filter(|s| **s == 0.3).count(), 1);
        line.turn(-3);
        assert_eq!(drawn(&line), "x..x..x.");
        let before = line.clone();
        line.turn(8);
        assert_eq!(line, before, "un tour complet ne change rien");
    }

    #[test]
    fn shortening_a_line_loses_nothing() {
        let mut line = line("x...x..x");
        let before = line.clone();
        line.resize(3);
        assert_eq!((drawn(&line).as_str(), line.count()), ("x..", 1));
        line.resize(8);
        assert_eq!(line, before);
        line.resize(0);
        assert_eq!(line.len(), 1);
    }

    #[test]
    fn rings_of_different_lengths_turn_on_their_own() {
        let mut short = line("x....");
        short.key = 42;
        let (project, id) = project(vec![line("x..............."), short]);
        assert_eq!(
            steps(&project),
            [(16.0, 36), (16.0, 42), (21.0, 42), (26.0, 42), (31.0, 42)]
        );
        let pattern = &project.tracks[0].patterns[0];
        assert_eq!(pattern.cycle_bars(4.0), Some(5), "80 pas");
        assert_eq!(pattern.cycle_bars(3.0), Some(20), "240 pas de 12");
        assert_eq!(pattern.cycle_bars(3.1), None);
        // Allongé au cycle, le clip finit juste avant que tout reparte ensemble.
        let mut project = project;
        project.set_bars(id, 5);
        let played = steps(&project);
        let both = played.iter().filter(|(at, _)| (at - 16.0) % 80.0 == 0.0);
        assert_eq!((both.count(), played.len()), (2, 5 + 16));
        assert_eq!(project.bars(project.clips().next().unwrap()), 5);
    }

    #[test]
    fn swing_and_rolls_fall_where_expected() {
        let mut rolled = line("xx..");
        rolled.steps_mut()[0].as_mut().unwrap().rolls = 2;
        let (mut project, id) = project(vec![rolled]);
        project.tracks[0].patterns[0].swing = 0.5;
        project.clip_mut(id).unwrap().length = 0.5;
        project.follow_patterns();
        // Le roulement remplit le pas allongé.
        let starts: Vec<f64> = steps(&project).iter().map(|(at, _)| *at).collect();
        assert_eq!(starts, [16.0, 16.752, 17.504]);
        let pattern = &mut project.tracks[0].patterns[0];
        pattern.division = 3;
        assert!(!pattern.swings());
    }

    #[test]
    fn chance_is_drawn_from_the_place_in_the_song() {
        let mut sure = line("x");
        sure.steps_mut()[0].as_mut().unwrap().chance = 0.5;
        let (mut project, id) = project(vec![sure]);
        project.set_bars(id, 32);
        let all = steps(&project);
        assert!((200..=312).contains(&all.len()), "{} sur 512", all.len());
        // Scindé ailleurs que sur un pas, il joue les mêmes frappes.
        project.split_at(9.03, &Default::default());
        project.follow_patterns();
        assert_eq!(steps(&project), all);
        assert_eq!(project.tracks[0].clips.len(), 2);
        // Un autre tirage diffère, et revient tel quel.
        project.tracks[0].patterns[0].seed = 1;
        project.follow_patterns();
        let other = steps(&project);
        assert!(other != all && (200..=312).contains(&other.len()));
        project.tracks[0].patterns[0].seed = 0;
        project.follow_patterns();
        assert_eq!(steps(&project), all);
    }

    #[test]
    fn linked_clips_follow_tempo_and_changes_of_track() {
        let (mut project, id) = project(vec![line("x...")]);
        project.set_tempo_at(0.0, 60.0);
        project.follow_patterns();
        let clip = project.clips().next().unwrap();
        assert_eq!((clip.start, clip.length), (4.0, 4.0));
        let starts: Vec<f64> = clip.notes.iter().flatten().map(|note| note.start).collect();
        assert_eq!(starts, [0.0, 1.0, 2.0, 3.0]);
        // Déplacé sur une autre piste, le clip y apporte son motif.
        project.add_midi_track();
        project.move_to_track(id, 1);
        project.follow_patterns();
        assert_eq!(project.tracks[1].patterns, project.tracks[0].patterns);
        // Sans motif, il garde ses notes.
        project.tracks[0].patterns.clear();
        project.tracks[1].patterns.clear();
        project.follow_patterns();
        let clip = project.clip_mut(id).unwrap();
        assert_eq!(
            (clip.pattern, clip.notes.as_ref().unwrap().len()),
            (None, 4)
        );
    }

    #[test]
    fn a_saved_pattern_comes_back_the_same() {
        let mut uneven = line("x..x.x.");
        *uneven.steps_mut()[3].as_mut().unwrap() = Hit {
            strength: 0.37,
            chance: 0.61,
            rolls: 3,
        };
        let (mut project, id) = project(vec![uneven, line("x....")]);
        project.tracks[0].patterns[0].swing = 0.31;
        project.set_tempo_at(0.0, 97.3);
        project.set_bars(id, 7);
        let read = Project::from_json(project.to_json().unwrap()).unwrap();
        assert_eq!(read.tracks[0].patterns, project.tracks[0].patterns);
        assert_eq!(steps(&read), steps(&project));
        // Rien à récrire : le projet ouvert ne paraît pas modifié.
        let mut followed = read.clone();
        followed.follow_patterns();
        assert_eq!(followed, read);
    }

    #[test]
    fn hand_edited_patterns_are_made_safe() {
        let (mut project, _) = project(vec![line("x")]);
        let pattern = &mut project.tracks[0].patterns[0];
        (pattern.division, pattern.swing) = (0, 9.0);
        pattern.lines[0].length = 0;
        pattern.lines[0].steps = vec![
            Some(Hit {
                strength: 5.0,
                chance: -1.0,
                rolls: 0,
            });
            200
        ];
        let mut long = line("x");
        long.length = 9_999;
        pattern.lines.push(long);
        let read = Project::from_json(project.to_json().unwrap()).unwrap();
        let pattern = &read.tracks[0].patterns[0];
        assert_eq!((pattern.division, pattern.swing), (4, MAX_SWING));
        assert_eq!(pattern.lines[0].len(), 1);
        assert_eq!(pattern.lines[1].len(), MAX_STEPS);
        let hit = pattern.lines[0].steps()[0].unwrap();
        assert_eq!((hit.strength, hit.chance, hit.rolls), (1.0, 0.0, 1));
    }

    #[test]
    fn notes_become_a_pattern_and_play_the_same() {
        let mut hat = line("x.x.x.x.x.x.x.x.");
        hat.key = 42;
        let (mut project, id) = project(vec![line("x.....x...x....."), hat]);
        let before = steps(&project);
        let map = project.tempo_map();
        project.clip_mut(id).unwrap().pattern = None;
        let clip = project.clips().next().unwrap();
        let found = Pattern::from_clip("B".to_owned(), clip, &map, None).unwrap();
        assert_eq!(drawn(&found.lines[0]), "x.....x...x.....");
        project.clip_mut(id).unwrap().pattern = Some(found.id);
        project.tracks[0].patterns = vec![found];
        project.follow_patterns();
        assert_eq!(steps(&project), before);
        // Cinq mesures de notes ne tiennent pas dans une ligne.
        project.set_bars(id, 5);
        project.clip_mut(id).unwrap().pattern = None;
        let clip = project.clips().next().unwrap();
        assert!(Pattern::from_clip("C".to_owned(), clip, &map, None).is_none());
    }

    #[test]
    fn recording_over_a_pattern_keeps_what_was_played() {
        let (mut project, id) = project(vec![line("x...")]);
        let played = daw_io::Performance {
            notes: vec![daw_io::RecordedNote {
                start: 2.3,
                length: 0.1,
                pitch: 50,
                velocity: 0.5,
            }],
            ..Default::default()
        };
        project.record(0, &played);
        project.follow_patterns();
        let clip = project.clip_mut(id).unwrap();
        assert_eq!(
            (clip.pattern, clip.notes.as_ref().unwrap().len()),
            (None, 5)
        );
    }
}
