//! Éditeur de notes d'un clip MIDI, et réglages de l'instrument de sa piste.

use daw_core::lang::percent_sign;
use daw_core::{lang::Text, tr, trf};
use std::collections::BTreeSet;
use std::path::PathBuf;

use daw_core::synth::{CUTOFF_RANGE, ENVELOPE_RANGE, MAX_PITCH, SynthSettings, Wave};
use daw_core::{Command, Controller, LineKind, TempoMap};
use eframe::egui::{
    Align2, Button, Color32, ComboBox, Context, CornerRadius, CursorIcon, DragValue, Event, FontId,
    Grid, Id, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Sense, Slider, Stroke,
    StrokeKind, Ui, pos2, vec2,
};

use crate::arpeggiator;
use crate::curve::{Point, controller_name};
use crate::drums::{Drums, swing_slider};
use crate::harmony::{
    self, Chord, Human, MAX_TIMING_MS, MAX_VELOCITY_SPREAD, Mode, NOTE_NAMES, Random, Scale, Shift,
};
use crate::kit::{self, key_name};
use crate::media::Media;
use crate::names::{Says, keep_arrows, named, region};
use crate::plugins::Plugins;
use crate::project::{Clip, MIN_NOTE_SECONDS, Note, Project, Track};
use crate::rhythm::{MAX_PATTERNS, Pattern, can_swing};
use crate::sounds;
use crate::steps::{Entry, Source, Steps, piano_key};

const CONTROLS_WIDTH: f32 = 230.0;
const KEYS_WIDTH: f32 = 44.0;
const RULER_HEIGHT: f32 = 16.0;
const ROW_HEIGHT: f32 = 12.0;
const CURVE_HEIGHT: f32 = 70.0;
/// Marge au-dessus et au-dessous d'une courbe.
const CURVE_MARGIN: f32 = 5.0;
/// Contrôleurs proposés, en plus de ceux du clip.
const CONTROLLERS: [Controller; 7] = [
    Controller::PITCH_BEND,
    Controller::MODULATION,
    Controller::EXPRESSION,
    Controller::VOLUME,
    Controller::PAN,
    Controller::BRIGHTNESS,
    Controller::PRESSURE,
];
/// Zone d'étirement au bout d'une note.
const EDGE_WIDTH: f32 = 6.0;
const MIN_LINE_SPACING: f64 = 8.0;
const MIN_SCALE: f64 = 5.0;
const MAX_SCALE: f64 = 5_000.0;
/// Pas de la grille, en temps.
pub const GRIDS: [(f64, Text); 8] = [
    (4.0, Text::same("1/1")),
    (2.0, Text::same("1/2")),
    (1.0, Text::same("1/4")),
    (0.5, Text::same("1/8")),
    (0.25, Text::same("1/16")),
    (0.125, Text::same("1/32")),
    (1.0 / 3.0, Text("1/8 triolet", "1/8 triplet")),
    (1.0 / 6.0, Text("1/16 triolet", "1/16 triplet")),
];
const HELP: Text = Text(
    "Clic : poser ou déplacer une note. Bord droit : durée. Clic droit : \
     effacer. Maj + glisser : choisir. Alt : sans grille. Flèches haut et \
     bas : transposer les notes choisies, d'une octave avec Maj. Courbe : \
     glisser pour tracer, clic droit pour remettre au repos.",
    "Click: add or move a note. Right edge: length. Right-click: erase. \
     Shift + drag: select. Alt: no grid. Up and down arrows: transpose \
     the selected notes, by an octave with Shift. Curve: drag to draw, \
     right-click to put back to rest.",
);
const STEP_HELP: Text = Text(
    "Jouez une note ou un accord : il se pose au curseur quand tout est \
     relâché. Clavier MIDI, touches à gauche de la grille, ou les deux \
     rangées de lettres disposées comme un piano. Flèche droite : \
     silence, ou note plus longue si elle est tenue. Flèche gauche : \
     reculer. Retour arrière : effacer le dernier pas. Page haut et bas : \
     octave des lettres.",
    "Play a note or a chord: it lands at the cursor once everything is \
     released. MIDI keyboard, keys left of the grid, or the two rows of \
     letters laid out like a piano. Right arrow: rest, or longer note if \
     it is held. Left arrow: go back. Backspace: erase the last step. \
     Page up and down: octave of the letters.",
);
const NOTE_COLOR: Color32 = Color32::from_rgb(70, 130, 180);
const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);
const CURSOR: Color32 = Color32::from_rgb(60, 160, 90);

/// Clips montrés derrière celui qui est ouvert.
#[derive(Clone, Copy, PartialEq)]
enum Around {
    Nothing,
    Track,
    Everything,
}

impl Around {
    const ALL: [Self; 3] = [Self::Nothing, Self::Track, Self::Everything];

    fn name(self) -> &'static str {
        match self {
            Self::Nothing => tr!("Rien", "Nothing"),
            Self::Track => tr!("Cette piste", "This track"),
            Self::Everything => tr!("Tout le projet", "Whole project"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Move,
    Resize,
}

struct NoteDrag {
    kind: DragKind,
    /// Notes touchées, avant le geste : tout est recalculé depuis elles.
    originals: Vec<(usize, Note)>,
    /// Rang de la note attrapée.
    grabbed: usize,
    /// Où la souris l'a attrapée, en secondes et en hauteur.
    from: (f64, i32),
    /// Le geste vient de poser ces notes.
    placed: bool,
}

impl NoteDrag {
    /// Note attrapée, avant le geste.
    fn original(&self) -> Option<&Note> {
        let mut originals = self.originals.iter();
        originals
            .find(|(index, _)| *index == self.grabbed)
            .map(|(_, note)| note)
    }
}

struct Marquee {
    /// Coin d'origine : instant, et hauteur comptée depuis la note la plus haute.
    time: f64,
    y: f32,
    before: BTreeSet<usize>,
}

/// Ce que l'éditeur demande à l'application.
#[derive(Default)]
pub struct Request {
    pub commands: Vec<Command>,
    pub seek: Option<f64>,
}

pub struct PianoRoll {
    /// Place de l'éditeur, puis des rangées de notes, à la dernière image.
    area: Option<Rect>,
    rows: Option<Rect>,
    /// Son choisi dans le kit.
    pad: usize,
    /// Choisir un son pose aussi ses effets sur la piste.
    dressed: bool,
    /// Le créateur de sons est demandé pour cette piste.
    pub create: Option<usize>,
    /// Clip ouvert.
    clip: Option<u64>,
    /// Ses notes n'ont pas pu devenir un motif.
    unfit: bool,
    selected: BTreeSet<usize>,
    /// La dernière pression était dans l'éditeur : les raccourcis d'édition le
    /// visent.
    active: bool,
    grid: f64,
    /// Retard d'un pas sur deux à la quantification, en pas.
    swing: f32,
    /// Pixels par seconde.
    scale: f64,
    /// Instant du projet au bord gauche.
    origin: f64,
    /// Pixels entre la note la plus haute et le haut de la vue.
    scroll: f32,
    /// Tempos de l'image précédente.
    map: Option<TempoMap>,
    /// Cadrer le clip à la prochaine image.
    fit: bool,
    /// Durée, en temps, et vélocité de la prochaine note.
    length: f64,
    velocity: f32,
    drag: Option<NoteDrag>,
    marquee: Option<Marquee>,
    /// Notes écoutées à la souris : piste et hauteurs.
    sounding: Option<(usize, Vec<u8>)>,
    /// Notes copiées : places et durées en noires, depuis la première.
    clipboard: Vec<Note>,
    /// Contrôleur affiché sous les notes.
    curve: Option<Controller>,
    /// Dernier point du tracé en cours, et vrai s'il remet au repos.
    stroke: Option<(Point, bool)>,
    around: Around,
    /// Accord posé à la place d'une note seule.
    chord: Option<Chord>,
    /// Les notes posées ou déplacées restent dans la gamme.
    locked: bool,
    human: Human,
    random: Random,
    /// Saisie pas à pas, si elle est en cours.
    steps: Option<Steps>,
    /// Hauteurs à garder visibles à la prochaine image, avec le curseur.
    reveal: Option<(u8, u8)>,
    /// La grille prendra le focus dès qu'elle sera dessinée.
    focus: bool,
    grid_id: Option<Id>,
    /// À la place des notes, quand le clip suit un motif.
    drums: Drums,
}

impl PianoRoll {
    pub fn new() -> Self {
        Self {
            clip: None,
            unfit: false,
            selected: BTreeSet::new(),
            active: false,
            grid: 0.25,
            swing: 0.0,
            scale: 100.0,
            origin: 0.0,
            scroll: 0.0,
            map: None,
            fit: false,
            length: 1.0,
            velocity: 0.8,
            drag: None,
            marquee: None,
            sounding: None,
            clipboard: Vec::new(),
            curve: None,
            stroke: None,
            around: Around::Everything,
            chord: None,
            locked: true,
            human: Human {
                timing_ms: 8.0,
                velocity: 0.08,
            },
            random: Random::new(0),
            steps: None,
            reveal: None,
            focus: false,
            grid_id: None,
            drums: Drums::default(),
            area: None,
            rows: None,
            pad: 0,
            dressed: true,
            create: None,
        }
    }

    pub fn open(&mut self, clip: u64) {
        if self.clip != Some(clip) {
            self.enter(clip);
            self.fit = true;
            self.pad = 0;
        }
        self.focus = true;
        self.drums.focus = true;
        self.active = true;
    }

    /// Passe à un autre clip sans déplacer la vue.
    fn enter(&mut self, clip: u64) {
        self.clip = Some(clip);
        self.unfit = false;
        self.selected.clear();
        self.drag = None;
        self.marquee = None;
        self.stroke = None;
    }

    pub fn close(&mut self) {
        self.clip = None;
        self.selected.clear();
        self.active = false;
        self.drag = None;
        self.marquee = None;
        self.stroke = None;
        self.steps = None;
    }

    /// Vrai pendant la saisie pas à pas.
    pub fn is_stepping(&self) -> bool {
        self.is_open() && self.steps.is_some()
    }

    pub fn is_open(&self) -> bool {
        self.clip.is_some()
    }

    /// Se ferme si son clip n'existe plus.
    pub fn check(&mut self, project: &Project) {
        if self.clip.is_some_and(|clip| project.find(clip).is_none()) {
            self.close();
        }
    }

    /// Piste du clip ouvert, si c'est un clip de notes.
    pub fn track(&self, project: &Project) -> Option<usize> {
        let (track, _) = project.find(self.clip?)?;
        project.tracks[track].is_midi().then_some(track)
    }

    /// Vrai si copier, supprimer, etc. visent les notes plutôt que les clips.
    pub fn is_active(&self) -> bool {
        self.active && self.is_open()
    }

    /// Clip ouvert, si ses notes se retouchent : un motif récrit les siennes.
    fn clip_mut<'a>(&self, project: &'a mut Project) -> Option<&'a mut Clip> {
        let clip = project.clip_mut(self.clip?)?;
        clip.pattern.is_none().then_some(clip)
    }

    fn notes_mut<'a>(&self, project: &'a mut Project) -> Option<&'a mut Vec<Note>> {
        self.clip_mut(project)?.notes.as_mut()
    }

    pub fn select_all(&mut self, project: &mut Project) {
        let count = self.notes_mut(project).map_or(0, |notes| notes.len());
        self.selected = (0..count).collect();
    }

    pub fn delete(&mut self, project: &mut Project) {
        if let Some(notes) = self.notes_mut(project) {
            let mut index = 0;
            notes.retain(|_| {
                index += 1;
                !self.selected.contains(&(index - 1))
            });
        }
        self.selected.clear();
    }

    /// Pas de la grille, en noires.
    pub fn step(&self) -> f64 {
        self.grid
    }

    pub fn swing(&self) -> f32 {
        self.swing
    }

    /// Cale sur la grille les notes choisies, ou toutes.
    pub fn quantize(&mut self, project: &mut Project) {
        let map = project.tempo_map();
        if let Some(clip) = self.clip_mut(project) {
            clip.quantize(&map, self.grid, self.swing, |index| {
                self.selected.is_empty() || self.selected.contains(&index)
            });
        }
    }

    /// Rangs des notes choisies, ou de toutes si aucune ne l'est.
    fn targets(&self, count: usize) -> Vec<usize> {
        if self.selected.is_empty() {
            (0..count).collect()
        } else {
            self.selected
                .iter()
                .copied()
                .filter(|i| *i < count)
                .collect()
        }
    }

    /// Gamme à respecter.
    fn kept_scale(&self, project: &Project) -> Option<Scale> {
        project.scale.filter(|_| self.locked)
    }

    /// Un pas vers le haut ou le bas : un degré de la gamme à respecter, sinon un
    /// demi-ton ; ou une octave.
    fn shift(&self, project: &Project, up: bool, octave: bool) -> Shift {
        let sign = if up { 1 } else { -1 };
        match self.kept_scale(project) {
            _ if octave => Shift::Semitones(12 * sign),
            Some(scale) => Shift::Degrees(sign, scale),
            None => Shift::Semitones(sign),
        }
    }

    /// Flèches gauche et droite : note voisine ; avec Maj, la déplace ; avec Alt, change sa
    /// durée. Entrée en ajoute une.
    fn note_keys(&mut self, ctx: &Context, project: &mut Project) {
        if self
            .clip_mut(project)
            .is_none_or(|clip| clip.pattern.is_some())
        {
            return;
        }
        for (key, forward) in [(Key::ArrowLeft, false), (Key::ArrowRight, true)] {
            let asked = |modifiers| ctx.input_mut(|input| input.consume_key(modifiers, key));
            if asked(Modifiers::SHIFT) {
                self.reshape(project, |quarters, grid| {
                    (quarters.0 + if forward { grid } else { -grid }, quarters.1)
                });
            } else if asked(Modifiers::ALT) {
                self.reshape(project, |quarters, grid| {
                    let length = quarters.1 + if forward { grid } else { -grid };
                    (quarters.0, length.max(grid))
                });
            } else if asked(Modifiers::NONE) {
                self.step_note(project, forward);
            }
        }
        if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
            self.add_note(project);
        }
    }

    fn step_note(&mut self, project: &mut Project, forward: bool) {
        let Some(notes) = self.notes_mut(project) else {
            return;
        };
        let mut order: Vec<_> = (0..notes.len()).collect();
        order.sort_by(|a, b| {
            let (a, b) = (&notes[*a], &notes[*b]);
            a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch))
        });
        let held = order.iter().position(|index| self.selected.contains(index));
        let place = match held {
            Some(held) if forward => (held + 1).min(order.len() - 1),
            Some(held) => held.saturating_sub(1),
            None => 0,
        };
        if let Some(index) = order.get(place) {
            let pitch = notes[*index].pitch;
            self.selected = [*index].into();
            self.reveal = Some((pitch, pitch));
        }
    }

    /// Change la place et la durée des notes choisies, en noires depuis le début du projet.
    fn reshape(&mut self, project: &mut Project, change: impl Fn((f64, f64), f64) -> (f64, f64)) {
        let map = project.tempo_map();
        let (grid, selected) = (self.grid, &self.selected);
        let Some(clip) = self.clip_mut(project) else {
            return;
        };
        let shift = clip.start - clip.offset;
        let first = map.quarters(clip.start);
        let mut end = 0.0_f64;
        for index in selected {
            let notes = clip.notes.as_mut();
            let Some(note) = notes.and_then(|notes| notes.get_mut(*index)) else {
                continue;
            };
            let start = map.quarters(note.start + shift);
            let length = map.quarters(note.end() + shift) - start;
            let (start, length) = change((start, length), grid);
            let start = start.max(first);
            note.start = map.seconds(start) - shift;
            note.length = map.seconds(start + length) - shift - note.start;
            end = end.max(note.end());
        }
        clip.cover(end, &map);
    }

    /// Après la note choisie et à la même hauteur ; sinon, au début du clip.
    fn add_note(&mut self, project: &mut Project) {
        let map = project.tempo_map();
        let after = self.chosen(project).into_iter();
        let after = after.max_by(|a, b| a.end().total_cmp(&b.end()));
        let (grid, velocity) = (self.grid, self.velocity);
        let Some(clip) = self.clip_mut(project) else {
            return;
        };
        let shift = clip.start - clip.offset;
        let (pitch, start) = after.map_or((60, clip.offset), |note| (note.pitch, note.end()));
        let end = map.quarters(start + shift) + grid;
        let note = Note {
            start,
            length: map.seconds(end) - shift - start,
            pitch,
            velocity,
        };
        let Some(notes) = &mut clip.notes else {
            return;
        };
        notes.push(note);
        let index = notes.len() - 1;
        clip.cover(note.end(), &map);
        self.selected = [index].into();
        self.reveal = Some((pitch, pitch));
    }

    /// Ce qu'un lecteur d'écran dit des notes choisies.
    fn spoken(&self, clip: &Clip, map: &TempoMap) -> String {
        let notes = clip.notes.as_deref().unwrap_or_default();
        let mut chosen = self.selected.iter().filter_map(|index| notes.get(*index));
        match (chosen.next(), self.selected.len()) {
            (Some(note), 1) => {
                let place = map.position(note.start + clip.start - clip.offset);
                let (name, bar, beat) = (key_name(note.pitch), place.bar, place.beat);
                trf!(
                    "{name}, mesure {bar}, temps {beat}",
                    "{name}, bar {bar}, beat {beat}"
                )
            }
            (Some(_), count) => trf!("{count} notes choisies", "{count} notes selected"),
            _ => trf!("{} notes", "{} notes"; notes.len()),
        }
    }

    fn transpose(&self, project: &mut Project, shift: Shift) {
        if let Some(notes) = self.notes_mut(project) {
            let chosen = self.targets(notes.len());
            harmony::transpose(notes, &chosen, shift);
        }
    }

    fn invert(&self, project: &mut Project, up: bool) {
        if let Some(notes) = self.notes_mut(project) {
            let chosen = self.targets(notes.len());
            harmony::invert(notes, &chosen, up);
        }
    }

    fn fit_scale(&mut self, project: &mut Project, scale: Scale) {
        if let Some(notes) = self.notes_mut(project) {
            let chosen = self.targets(notes.len());
            let count = notes.len();
            harmony::fit_scale(notes, &chosen, scale);
            if notes.len() != count {
                // Les rangs ont changé.
                self.selected.clear();
            }
        }
    }

    fn humanize(&mut self, project: &mut Project) {
        if let Some(clip) = self.clip_mut(project) {
            let heard = clip.offset..clip.offset + clip.length;
            if let Some(notes) = &mut clip.notes {
                let chosen = self.targets(notes.len());
                harmony::humanize(notes, &chosen, self.human, heard, &mut self.random);
            }
        }
    }

    /// Notes choisies, dans l'ordre de leur rang.
    fn chosen(&self, project: &mut Project) -> Vec<Note> {
        let Some(notes) = self.notes_mut(project) else {
            return Vec::new();
        };
        let chosen = self.selected.iter().filter_map(|index| notes.get(*index));
        chosen.copied().collect()
    }

    /// Notes choisies, avec places et durées en noires depuis le début du projet, et
    /// départ de la première.
    fn chosen_quarters(&self, project: &mut Project) -> (Vec<Note>, f64) {
        let map = project.tempo_map();
        let mut notes = self.chosen(project);
        let shift = self
            .clip_mut(project)
            .map_or(0.0, |clip| clip.start - clip.offset);
        for note in &mut notes {
            let end = map.quarters(note.end() + shift);
            note.start = map.quarters(note.start + shift);
            note.length = end - note.start;
        }
        let first = first_start(&notes);
        (notes, first)
    }

    /// Faux si rien n'est choisi.
    pub fn copy(&mut self, project: &mut Project) -> bool {
        let (mut notes, first) = self.chosen_quarters(project);
        for note in &mut notes {
            note.start -= first;
        }
        let copied = !notes.is_empty();
        if copied {
            self.clipboard = notes;
        }
        copied
    }

    /// Colle à `time`, un instant du projet, ramené dans le clip.
    pub fn paste(&mut self, project: &mut Project, time: f64) {
        let map = project.tempo_map();
        let Some(clip) = self.clip_mut(project) else {
            return;
        };
        let time = map
            .snap(time, Some(self.grid))
            .clamp(clip.start, clip.end());
        let shift = map.quarters(time);
        let mut copies = self.clipboard.clone();
        for note in &mut copies {
            note.start += shift;
        }
        self.insert(project, &map, copies);
    }

    /// Recopie les notes choisies juste après elles-mêmes.
    pub fn duplicate(&mut self, project: &mut Project) {
        let map = project.tempo_map();
        let (mut notes, first) = self.chosen_quarters(project);
        let end = notes.iter().map(Note::end).fold(0.0, f64::max);
        // Un nombre entier de pas, pour garder le rythme.
        let shift = ((end - first) / self.grid - 1.0e-6).ceil() * self.grid;
        for note in &mut notes {
            note.start += shift;
        }
        if !notes.is_empty() {
            self.insert(project, &map, notes);
        }
    }

    /// Ajoute des notes, données en noires depuis le début du projet, et les choisit.
    fn insert(&mut self, project: &mut Project, map: &TempoMap, mut added: Vec<Note>) {
        if let Some(clip) = self.clip_mut(project)
            && let Some(notes) = &mut clip.notes
        {
            let shift = clip.start - clip.offset;
            for note in &mut added {
                let end = map.seconds(note.end());
                let start = map.seconds(note.start);
                note.start = start - shift;
                note.length = end - start;
            }
            let first = notes.len();
            notes.extend(added);
            self.selected = (first..notes.len()).collect();
            let end = notes[first..].iter().map(Note::end).fold(0.0, f64::max);
            clip.cover(end, map);
        }
    }

    /// Commence la saisie à la tête de lecture, si elle est dans le clip, ou la finit.
    fn toggle_steps(&mut self, project: &Project, playhead: f64, request: &mut Request) {
        self.release_steps(|_| true, request);
        if self.steps.take().is_some() {
            return;
        }
        let map = project.tempo_map();
        let found = self.clip.and_then(|id| project.find(id));
        if let Some((track, clip)) = found {
            let clip = &project.tracks[track].clips[clip];
            let inside = (clip.start..clip.end()).contains(&playhead);
            let from = if inside { playhead } else { clip.start };
            let cursor = map.around(map.quarters(from) + 1.0e-6, self.grid).0;
            self.steps = Some(Steps::new(cursor.max(map.quarters(clip.start))));
            self.active = true;
        }
    }

    /// Touche d'un clavier MIDI, pendant la saisie pas à pas.
    pub fn play_step(
        &mut self,
        project: &mut Project,
        (pitch, velocity): (u8, Option<f32>),
    ) -> Request {
        let mut request = Request::default();
        let source = Source::Midi(pitch);
        match velocity {
            Some(velocity) => self.press_step(project, source, pitch, velocity, &mut request),
            None => {
                self.release_steps(|released| released == source, &mut request);
                self.finish_step(project);
            }
        }
        request
    }

    fn press_step(
        &mut self,
        project: &Project,
        source: Source,
        pitch: u8,
        velocity: f32,
        request: &mut Request,
    ) {
        let pitches = self.chord_on(project.scale, pitch.min(MAX_PITCH));
        let (Some(track), Some(steps)) = (self.track(project), &mut self.steps) else {
            return;
        };
        if let (Some(low), Some(high)) = (pitches.iter().min(), pitches.iter().max()) {
            self.reveal = Some((*low, *high));
        }
        if !steps.is_held() {
            steps.track = track;
        }
        for pitch in steps.press(source, pitches, velocity) {
            request.commands.push(Command::PlayNote {
                track,
                pitch,
                velocity,
            });
        }
    }

    fn release_steps(&mut self, released: impl Fn(Source) -> bool, request: &mut Request) {
        if let Some(steps) = &mut self.steps {
            let track = steps.track;
            let silenced = steps.release(released).into_iter();
            let stops = silenced.map(|pitch| Command::StopNote { track, pitch });
            request.commands.extend(stops);
        }
    }

    /// Pose l'accord dont toutes les touches sont relâchées, et avance.
    fn finish_step(&mut self, project: &mut Project) {
        let (Some(id), Some(steps)) = (self.clip, &mut self.steps) else {
            return;
        };
        let Some((chord, count)) = steps.finish() else {
            return;
        };
        let map = project.tempo_map();
        let Some(clip) = project.clip_mut(id) else {
            return;
        };
        let start = steps.cursor.max(map.quarters(clip.start));
        let length = self.grid * f64::from(count);
        steps.cursor = start + length;
        steps.entries.push(Entry {
            clip: id,
            start,
            end: steps.cursor,
            pitches: chord.iter().map(|(pitch, _)| *pitch).collect(),
        });
        let notes = chord.into_iter().map(|(pitch, velocity)| Note {
            start,
            length,
            pitch,
            velocity,
        });
        let notes = notes.collect();
        self.insert(project, &map, notes);
    }

    /// Efface le dernier pas posé, si le curseur est juste après, ou recule.
    fn step_back(&mut self, project: &mut Project, erase: bool) {
        let map = project.tempo_map();
        let grid = self.grid;
        let (Some(id), Some(steps)) = (self.clip, &mut self.steps) else {
            return;
        };
        let Some(clip) = project.clip_mut(id) else {
            return;
        };
        let cursor = steps.cursor;
        let last = |entry: &mut Entry| entry.clip == id && (entry.end - cursor).abs() < 1.0e-6;
        if erase && let Some(entry) = steps.entries.pop_if(last) {
            let shift = clip.start - clip.offset;
            let mut left = entry.pitches;
            if let Some(notes) = &mut clip.notes {
                // Une note déplacée depuis n'est plus celle du pas.
                notes.retain(|note| {
                    let same = (map.quarters(note.start + shift) - entry.start).abs() < 1.0e-6;
                    let found = left.iter().position(|pitch| same && *pitch == note.pitch);
                    found.map(|index| left.remove(index)).is_none()
                });
            }
            self.selected.clear();
            steps.cursor = entry.start;
        } else {
            let before = map.around(cursor - 1.0e-6, grid).0;
            steps.cursor = before.max(map.quarters(clip.start));
        }
        self.reveal.get_or_insert((MAX_PITCH, 0));
    }

    /// Touches du clavier de l'ordinateur, à relever avant les raccourcis de
    /// l'application. `allowed` : faux si un texte ou une question les attend.
    pub fn keys(&mut self, ctx: &Context, project: &mut Project, allowed: bool) -> Request {
        let mut request = Request::default();
        if !self.is_open() {
            return request;
        }
        if !allowed || !self.active || !ctx.input(|input| input.focused) {
            // Le relâchement d'une touche pourrait ne jamais arriver.
            let lost = |source| match source {
                Source::Midi(_) => !allowed,
                Source::Computer(_) => true,
                Source::Mouse => false,
            };
            self.release_steps(lost, &mut request);
            self.finish_step(project);
            return request;
        }
        // Un bouton ou un curseur qui a le focus garde ses flèches.
        let focused = ctx.memory(|memory| memory.focused());
        if focused.is_some() && focused != self.grid_id {
            return request;
        }
        if self.steps.is_none() {
            self.note_keys(ctx, project);
        }
        if !self.selected.is_empty() {
            for (modifiers, octave) in [(Modifiers::SHIFT, true), (Modifiers::NONE, false)] {
                for (key, up) in [(Key::ArrowUp, true), (Key::ArrowDown, false)] {
                    if ctx.input_mut(|input| input.consume_key(modifiers, key)) {
                        self.transpose(project, self.shift(project, up, octave));
                    }
                }
            }
        }
        if self.steps.is_none() {
            return request;
        }
        // Dans l'ordre où elles ont été tapées : prolonger suppose une touche tenue.
        let mut typed = Vec::new();
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                let Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat,
                    modifiers,
                } = event
                else {
                    return true;
                };
                if *pressed && (modifiers.command || modifiers.ctrl || modifiers.alt) {
                    return true;
                }
                // La place de la touche compte, pas la lettre écrite dessus.
                let place = physical_key.unwrap_or(*key);
                if piano_key(place).is_some() {
                    if !repeat {
                        typed.push((place, *pressed));
                    }
                    return false;
                }
                let moves_cursor = matches!(
                    key,
                    Key::ArrowLeft | Key::ArrowRight | Key::Backspace | Key::PageUp | Key::PageDown
                );
                if moves_cursor && *pressed {
                    typed.push((*key, true));
                }
                !moves_cursor
            });
        });
        for (key, pressed) in typed {
            let source = Source::Computer(key);
            if piano_key(key).is_none() {
                self.move_cursor(project, key);
            } else if !pressed {
                self.release_steps(|released| released == source, &mut request);
                self.finish_step(project);
            } else if let (Some(steps), Some(above)) = (&self.steps, piano_key(key)) {
                let pitch = steps.octave + above;
                self.press_step(project, source, pitch, self.velocity, &mut request);
            }
        }
        request
    }

    fn move_cursor(&mut self, project: &mut Project, key: Key) {
        let Some(steps) = &mut self.steps else {
            return;
        };
        match key {
            Key::ArrowRight if steps.is_held() => steps.count += 1,
            Key::ArrowRight => {
                steps.cursor += self.grid;
                self.reveal.get_or_insert((MAX_PITCH, 0));
            }
            // Tenir un accord : sa durée change, rien d'autre.
            Key::ArrowLeft if steps.is_held() => steps.count = (steps.count - 1).max(1),
            Key::Backspace if steps.is_held() => {}
            Key::ArrowLeft => self.step_back(project, false),
            Key::Backspace => self.step_back(project, true),
            Key::PageUp => steps.move_octave(true),
            Key::PageDown => steps.move_octave(false),
            _ => {}
        }
    }

    /// Notes que pose `pitch` : l'accord choisi, ou elle seule.
    fn chord_on(&self, scale: Option<Scale>, pitch: u8) -> Vec<u8> {
        self.chord
            .map_or_else(|| vec![pitch], |chord| chord.pitches(pitch, scale))
    }

    /// Dessine l'éditeur. `playhead` en secondes.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        plugins: &mut Plugins,
        media: &Media,
        playhead: f64,
    ) -> Request {
        let mut request = Request::default();
        let found = self.clip.and_then(|id| project.find(id));
        let is_midi = |(track, clip): (usize, usize)| project.tracks[track].clips[clip].is_midi();
        let Some((track, clip)) = found.filter(|found| is_midi(*found)) else {
            // Supprimé, ou annulé.
            self.silence(&mut request);
            self.release_steps(|_| true, &mut request);
            self.close();
            return request;
        };
        let shown = &project.tracks[track].clips[clip];
        let mut count = shown.notes.as_ref().map_or(0, Vec::len);
        if shown.pattern.is_some() {
            self.release_steps(|_| true, &mut request);
            self.steps = None;
            self.rows = None;
            count = 0;
        }
        // Annuler a pu faire disparaître des notes.
        self.selected.retain(|index| *index < count);

        let area = ui.available_rect_before_wrap();
        self.area = Some(area);
        let mut heard = None;
        let (controls, roll) = area.split_left_right_at_x(area.left() + CONTROLS_WIDTH);
        ui.scope_builder(
            eframe::egui::UiBuilder::new().max_rect(controls.shrink2(vec2(6.0, 2.0))),
            |ui| {
                eframe::egui::ScrollArea::vertical()
                    .id_salt("instrument")
                    .show(ui, |ui| {
                        heard = self.controls(ui, project, plugins, media, playhead, &mut request);
                    });
            },
        );
        if let Some(pitch) = heard {
            // La couche choisie, et non celle de la force réglée.
            let kit = project.tracks[track].kit.as_ref();
            let pad = kit.and_then(|kit| kit.pads.get(self.pad));
            let velocity = pad.map_or(self.velocity, |pad| pad.audible(self.velocity));
            self.sound_at(track, vec![pitch], velocity, &mut request);
        }
        ui.allocate_rect(area, Sense::hover());
        // Un autre clip a pu être choisi dans la liste.
        let found = self.clip.and_then(|id| project.find(id));
        if let Some((track, clip)) = found.filter(|_| roll.width() > KEYS_WIDTH + 40.0) {
            if project.tracks[track].clips[clip].pattern.is_some() {
                let heard = self.drums.show(ui, roll, project, (track, clip), playhead);
                if let Some(key) = heard {
                    self.show_key(&project.tracks[track], key);
                    self.sound(track, vec![key], &mut request);
                }
            } else {
                self.roll(ui, roll, project, (track, clip), playhead, &mut request);
            }
        }
        let (pressed, pointer, down) = ui.input(|input| {
            (
                input.pointer.any_pressed(),
                input.pointer.latest_pos(),
                input.pointer.any_down(),
            )
        });
        if pressed && let Some(pointer) = pointer {
            self.active = area.contains(pointer);
        }
        if !down {
            self.silence(&mut request);
            self.release_steps(|s| s == Source::Mouse, &mut request);
            self.finish_step(project);
        }
        request
    }

    /// Renvoie la touche à faire entendre.
    fn controls(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        plugins: &mut Plugins,
        media: &Media,
        playhead: f64,
        request: &mut Request,
    ) -> Option<u8> {
        let (track, clip) = self.clip.and_then(|id| project.find(id))?;
        ui.horizontal(|ui| {
            self.clip_choice(ui, project, (track, clip));
            if ui
                .small_button("×")
                .says(tr!("Fermer l'éditeur de notes", "Close the note editor"))
                .clicked()
            {
                self.release_steps(|_| true, request);
                self.close();
            }
        });
        // Fermé, ou passé à un autre clip : dessiné à la prochaine image.
        if self.clip != Some(project.tracks[track].clips[clip].id) {
            ui.ctx().request_repaint();
            return None;
        }
        if project.tracks[track].clips[clip].pattern.is_some() {
            if let Some(next) = self.drums.controls(ui, project, (track, clip)) {
                self.enter(next);
            }
        } else {
            self.note_controls(ui, project, (track, clip), playhead, request);
        }
        ui.separator();
        self.instrument_controls(ui, project, plugins, media, track)
    }

    fn note_controls(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        (track, clip): (usize, usize),
        playhead: f64,
        request: &mut Request,
    ) {
        ui.horizontal(|ui| {
            ui.label(tr!("Autour", "Around"));
            ComboBox::from_id_salt("around")
                .selected_text(self.around.name())
                .width(110.0)
                .show_ui(ui, |ui| {
                    for around in Around::ALL {
                        ui.selectable_value(&mut self.around, around, around.name());
                    }
                });
        });
        ui.horizontal(|ui| {
            ui.label(tr!("Grille", "Grid"));
            let name = GRIDS
                .iter()
                .find(|(grid, _)| *grid == self.grid)
                .map_or("", |(_, name)| name.get());
            ComboBox::from_id_salt("grid")
                .selected_text(name)
                .width(80.0)
                .show_ui(ui, |ui| {
                    for (grid, name) in GRIDS {
                        ui.selectable_value(&mut self.grid, grid, name.get());
                    }
                });
            if ui
                .small_button(tr!("Quantifier", "Quantize"))
                .on_hover_text(tr!(
                    "Cale les notes choisies, ou toutes, sur la grille",
                    "Snaps the selected notes, or all of them, to the grid"
                ))
                .clicked()
            {
                self.quantize(project);
            }
        });
        ui.horizontal(|ui| {
            swing_slider(ui, &mut self.swing, can_swing(self.grid));
        });
        self.step_control(ui, project, playhead, request);
        self.velocity_control(ui, project, track, clip);
        scale_choice(ui, project);
        if project.scale.is_some() {
            ui.checkbox(
                &mut self.locked,
                tr!("Rester dans la gamme", "Stay in the scale"),
            )
            .on_hover_text(tr!(
                "Pose et déplace les notes sur la gamme ; Alt pour en sortir",
                "Adds and moves notes on the scale; Alt to leave it"
            ));
        }
        self.chord_control(ui, project.scale);
        self.edit_control(ui, project);
        self.curve_control(ui, &mut project.tracks[track].clips[clip]);
        self.pattern_control(ui, project, (track, clip));
    }

    /// Fait un motif des notes du clip.
    fn pattern_control(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        (track, clip): (usize, usize),
    ) {
        let has_room = project.tracks[track].patterns.len() < MAX_PATTERNS;
        let single = project.tracks[track].clips[clip].takes.is_empty();
        let button = ui
            .add_enabled(
                has_room && single,
                Button::new(tr!("En boîte à rythme", "To drum machine")),
            )
            .on_hover_text(tr!(
                "Fait de ces notes un motif, calées sur les doubles croches : une \
                 ligne par hauteur",
                "Turns these notes into a pattern, snapped to sixteenths: one line per pitch"
            ));
        if button.clicked() {
            let map = project.tempo_map();
            let track = &mut project.tracks[track];
            let name = track.pattern_name();
            let kit = track.kit.as_ref();
            match Pattern::from_clip(name, &track.clips[clip], &map, kit) {
                Some(pattern) => {
                    track.clips[clip].pattern = Some(pattern.id);
                    track.patterns.push(pattern);
                    self.unfit = false;
                }
                None => self.unfit = true,
            }
        }
        if self.unfit {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                tr!(
                    "Trop long pour un motif : 64 pas et 32 hauteurs au plus. Scindez le clip.",
                    "Too long for a pattern: 64 steps and 32 pitches at most. Split the clip."
                ),
            );
        }
    }

    /// Réglages de l'instrument. Renvoie la touche à faire entendre.
    fn instrument_controls(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        plugins: &mut Plugins,
        media: &Media,
        track: usize,
    ) -> Option<u8> {
        let rhythm = self.shows_pattern(project);
        plugins.instrument(ui, project, track);
        let map = project.tempo_map();
        let rank = track;
        let track = &mut project.tracks[track];
        let mut heard = None;
        if track.outside.is_some() {
            return heard;
        }
        match (&track.instrument_plugin, &mut track.kit, &mut track.sound) {
            (Some(_), _, _) => {}
            (None, Some(kit), _) => heard = kit::editor(ui, kit, &mut self.pad, media),
            (None, None, Some(slot)) => {
                let (effects, curves) = (&mut track.effects, &track.automation);
                if sounds::editor(ui, slot, effects, &mut self.dressed, curves) {
                    self.create = Some(rank);
                }
            }
            (None, None, None) => {
                let settings = track.instrument.get_or_insert_with(Default::default);
                instrument(ui, settings);
            }
        }
        ui.separator();
        // Un motif se joue tel quel ; le clavier de la piste, lui, peut être égrené.
        if !rhythm || track.arp.enabled {
            let writable = track.written_arp().is_some();
            if arpeggiator::editor(ui, &mut track.arp, writable) {
                track.write_arp(&map);
                self.selected.clear();
            }
            ui.separator();
        }
        if self.steps.is_some() {
            ui.weak(STEP_HELP.get());
            ui.add_space(6.0);
        }
        ui.weak(if rhythm { crate::drums::HELP } else { HELP }.get());
        heard
    }

    /// Liste de tous les clips de notes.
    fn clip_choice(&mut self, ui: &mut Ui, project: &Project, (track, clip): (usize, usize)) {
        let map = project.tempo_map();
        let name = |track: usize, clip: &Clip| {
            let bar = map.position(clip.start).bar;
            trf!("{} · mesure {bar}", "{} · bar {bar}"; project.tracks[track].name)
        };
        let shown = &project.tracks[track].clips[clip];
        let mut chosen = shown.id;
        let list = ComboBox::from_id_salt("clip")
            .selected_text(name(track, shown))
            .width(170.0)
            .truncate()
            .show_ui(ui, |ui| {
                for (index, content) in project.tracks.iter().enumerate() {
                    let mut clips: Vec<_> = content.clips.iter().filter(|c| c.is_midi()).collect();
                    clips.sort_by(|a, b| a.start.total_cmp(&b.start));
                    for clip in clips {
                        ui.selectable_value(&mut chosen, clip.id, name(index, clip));
                    }
                }
            });
        named(&list.response, tr!("Clip montré", "Clip shown"));
        if chosen != shown.id {
            self.open(chosen);
        }
    }

    fn step_control(
        &mut self,
        ui: &mut Ui,
        project: &Project,
        playhead: f64,
        request: &mut Request,
    ) {
        ui.horizontal(|ui| {
            let button = ui
                .selectable_label(self.steps.is_some(), tr!("Pas à pas", "Step by step"))
                .on_hover_text(STEP_HELP.get());
            if button.clicked() {
                self.toggle_steps(project, playhead, request);
            }
            if let Some(steps) = &self.steps {
                let map = project.tempo_map();
                let place = map.position(map.seconds(steps.cursor));
                let octave = key_name(steps.octave);
                ui.weak(format!("{}.{} · {octave}", place.bar, place.beat))
                    .on_hover_text(tr!(
                        "Mesure et temps du curseur, et do de gauche des lettres",
                        "Bar and beat of the cursor, and leftmost C of the letters"
                    ));
            }
        });
    }

    fn chord_control(&mut self, ui: &mut Ui, scale: Option<Scale>) {
        if scale.is_none() {
            self.chord = self.chord.filter(|chord| !chord.follows_scale());
        }
        ui.horizontal(|ui| {
            ui.label(tr!("Accord", "Chord"));
            ComboBox::from_id_salt("chord")
                .selected_text(
                    self.chord
                        .map_or(tr!("Note seule", "Single note"), Chord::name),
                )
                .width(130.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.chord, None, tr!("Note seule", "Single note"));
                    for chord in Chord::ALL {
                        if scale.is_some() || !chord.follows_scale() {
                            ui.selectable_value(&mut self.chord, Some(chord), chord.name());
                        }
                    }
                });
        });
    }

    /// Transformations des notes choisies, ou de toutes.
    fn edit_control(&mut self, ui: &mut Ui, project: &mut Project) {
        ui.menu_button(tr!("Transformer", "Transform"), |ui| {
            ui.weak(tr!(
                "Les notes choisies, ou toutes",
                "The selected notes, or all of them"
            ));
            let step = if self.kept_scale(project).is_some() {
                tr!("d'un degré", "by one degree")
            } else {
                tr!("d'un demi-ton", "by a semitone")
            };
            for (octave, by, keys) in [
                (false, step, [tr!("Haut", "Up"), tr!("Bas", "Down")]),
                (
                    true,
                    tr!("d'une octave", "by an octave"),
                    [tr!("Maj+Haut", "Shift+Up"), tr!("Maj+Bas", "Shift+Down")],
                ),
            ] {
                for (up, verb, keys) in [
                    (true, tr!("Monter", "Move up"), keys[0]),
                    (false, tr!("Descendre", "Move down"), keys[1]),
                ] {
                    let button = Button::new(format!("{verb} {by}")).shortcut_text(keys);
                    if ui.add(button).clicked() {
                        self.transpose(project, self.shift(project, up, octave));
                    }
                }
            }
            ui.separator();
            for (up, name) in [
                (
                    true,
                    tr!(
                        "Renverser les accords vers le haut",
                        "Invert chords upwards"
                    ),
                ),
                (
                    false,
                    tr!(
                        "Renverser les accords vers le bas",
                        "Invert chords downwards"
                    ),
                ),
            ] {
                if ui.button(name).clicked() {
                    self.invert(project, up);
                }
            }
            if let Some(scale) = project.scale
                && ui
                    .button(tr!("Ramener dans la gamme", "Bring back into the scale"))
                    .clicked()
            {
                self.fit_scale(project, scale);
            }
        });
        ui.horizontal(|ui| {
            if ui
                .button(tr!("Humaniser", "Humanize"))
                .on_hover_text(tr!(
                    "Décale un peu les notes choisies, ou toutes, et varie leur force",
                    "Shifts the selected notes, or all of them, slightly and varies their \
                     velocity"
                ))
                .clicked()
            {
                self.humanize(project);
            }
            let timing = ui.add(
                DragValue::new(&mut self.human.timing_ms)
                    .range(0.0..=MAX_TIMING_MS)
                    .speed(0.2)
                    .max_decimals(0)
                    .prefix("±")
                    .suffix(" ms"),
            );
            named(&timing, tr!("Écart dans le temps", "Shift in time"));
            let mut percent = self.human.velocity * 100.0;
            let control = DragValue::new(&mut percent)
                .range(0.0..=MAX_VELOCITY_SPREAD * 100.0)
                .speed(0.2)
                .max_decimals(0)
                .prefix("±")
                .suffix(percent_sign());
            let control = ui.add(control);
            named(&control, tr!("Écart de force", "Shift in velocity"));
            if control.changed() {
                self.human.velocity = percent / 100.0;
            }
        });
    }

    /// Où ranger des fichiers audio lâchés en `at` : la piste et, au-dessus du
    /// clavier ou de la grille, la touche. `None` si le kit n'est pas visé. Sans
    /// position connue, le kit ouvert est toujours visé.
    pub fn drop_target(&self, project: &Project, at: Option<Pos2>) -> Option<(usize, Option<u8>)> {
        let track = self.track(project)?;
        let shown = &project.tracks[track];
        if shown.kit.is_none() || shown.is_external() {
            return None;
        }
        let Some(at) = at else {
            return Some((track, None));
        };
        if !self.area?.contains(at) {
            return None;
        }
        if self.shows_pattern(project) {
            return Some((track, self.drums.key_at(at)));
        }
        let key = self
            .rows
            .filter(|rows| rows.contains(at))
            .and_then(|rows| u8::try_from(self.pitch(rows, at.y)).ok());
        Some((track, key.map(|key| key.min(MAX_PITCH))))
    }

    /// Montre le premier des sons ajoutés au kit, et leur donne une ligne du motif.
    pub fn dropped(
        &mut self,
        project: &mut Project,
        track: usize,
        first: usize,
        files: &[PathBuf],
    ) {
        self.pad = first;
        let track = &mut project.tracks[track];
        let clip = track.clips.iter().find(|clip| Some(clip.id) == self.clip);
        let link = clip.and_then(|clip| clip.pattern);
        let mut patterns = track.patterns.iter_mut();
        if let Some(pattern) = patterns.find(|pattern| Some(pattern.id) == link)
            && let Some(kit) = &track.kit
        {
            pattern.adopt(kit, files);
        }
    }

    fn shows_pattern(&self, project: &Project) -> bool {
        let found = self.clip.and_then(|id| project.find(id));
        found.is_some_and(|(track, clip)| project.tracks[track].clips[clip].pattern.is_some())
    }

    /// Montre le son du kit que joue cette touche.
    fn show_key(&mut self, track: &Track, key: u8) {
        if let Some(pad) = track.kit.as_ref().and_then(|kit| kit.pad_at(key)) {
            self.pad = pad;
        }
    }

    /// Noms des sons au début des rangées.
    fn paint_pads(&self, ui: &Ui, grid: Rect, track: &Track) {
        let Some(kit) = track.kit.as_ref().filter(|_| !track.is_external()) else {
            return;
        };
        let painter = ui.painter_at(grid);
        for pitch in self.visible_pitches(grid) {
            let Some(pad) = kit.pad_at(pitch).map(|index| &kit.pads[index]) else {
                continue;
            };
            // Une seule fois sur une étendue de touches.
            if pad.low == pad.high || pad.root == pitch {
                painter.text(
                    pos2(
                        grid.left() + 4.0,
                        self.row_top(grid, pitch) + ROW_HEIGHT * 0.5,
                    ),
                    Align2::LEFT_CENTER,
                    pad.sound.name(),
                    FontId::proportional(9.0),
                    kit::name_color(ui),
                );
            }
        }
    }

    /// Vélocité des notes choisies, ou de la prochaine note.
    fn velocity_control(&mut self, ui: &mut Ui, project: &mut Project, track: usize, clip: usize) {
        let Some(notes) = &mut project.tracks[track].clips[clip].notes else {
            return;
        };
        let first = self.selected.first().and_then(|index| notes.get(*index));
        let before = first.map_or(self.velocity, |note| note.velocity);
        let mut percent = before * 100.0;
        ui.horizontal(|ui| {
            ui.label(tr!("Vélocité", "Velocity"));
            let control = DragValue::new(&mut percent)
                .range(1.0..=100.0)
                .max_decimals(0)
                .suffix(percent_sign());
            if ui.add(control).changed() {
                self.velocity = percent / 100.0;
                let shift = self.velocity - before;
                for index in &self.selected {
                    if let Some(note) = notes.get_mut(*index) {
                        note.velocity = (note.velocity + shift).clamp(0.01, 1.0);
                    }
                }
            }
        });
    }

    /// Choix du contrôleur affiché.
    fn curve_control(&mut self, ui: &mut Ui, clip: &mut Clip) {
        ui.horizontal(|ui| {
            ui.label(tr!("Courbe", "Curve"));
            let name = self
                .curve
                .map_or(tr!("Aucune", "None").to_owned(), controller_name);
            ComboBox::from_id_salt("curve")
                .selected_text(name)
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.curve, None, tr!("Aucune", "None"));
                    let others = clip.curves.iter().map(|curve| curve.controller);
                    let others = others.filter(|other| !CONTROLLERS.contains(other));
                    for controller in CONTROLLERS.into_iter().chain(others) {
                        let mut name = controller_name(controller);
                        if clip.curve(controller).is_some() {
                            name.push_str(" *");
                        }
                        ui.selectable_value(&mut self.curve, Some(controller), name);
                    }
                });
            let drawn = self.curve.is_some_and(|shown| clip.curve(shown).is_some());
            if ui
                .add_enabled(drawn, Button::new("×").small())
                .says(tr!("Efface toute cette courbe", "Clears this whole curve"))
                .clicked()
            {
                clip.curves
                    .retain(|curve| Some(curve.controller) != self.curve);
            }
        });
    }

    fn roll(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        project: &mut Project,
        (track, mut clip): (usize, usize),
        playhead: f64,
        request: &mut Request,
    ) {
        let (keys, right) = area.split_left_right_at_x(area.left() + KEYS_WIDTH);
        let (ruler, grid) = right.split_top_bottom_at_y(right.top() + RULER_HEIGHT);
        if std::mem::take(&mut self.fit) {
            let clip = &project.tracks[track].clips[clip];
            if self.curve.is_none_or(|shown| clip.curve(shown).is_none()) {
                // Une courbe cachée surprendrait à l'écoute.
                self.curve = clip.curves.first().map(|curve| curve.controller);
            }
            let height = self.curve_height(grid);
            self.fit_clip(grid.with_max_y(grid.bottom() - height), clip);
        }
        let (grid, lane) = grid.split_top_bottom_at_y(grid.bottom() - self.curve_height(grid));
        let keys = keys.with_min_y(grid.top()).with_max_y(grid.bottom());
        self.rows = Some(grid.union(keys));
        let map = project.tempo_map();
        if let Some(old) = self.map.take_if(|old| *old != map) {
            // Les notes gardent leur place en mesures : la vue aussi.
            let moved = |time: f64| map.seconds(old.quarters(time));
            let width = f64::from(grid.width()) / self.scale;
            let (left, right) = (moved(self.origin), moved(self.origin + width));
            self.origin = left;
            self.scale = (f64::from(grid.width()) / (right - left)).clamp(MIN_SCALE, MAX_SCALE);
        }
        self.map.get_or_insert_with(|| map.clone());
        self.navigate(ui, grid.union(keys), grid);

        let response = ui.interact(grid, ui.scope_id().with("notes"), Sense::click_and_drag());
        region(
            &response,
            "Notes",
            &self.spoken(&project.tracks[track].clips[clip], &map),
        );
        self.grid_id = Some(response.id);
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        if response.has_focus() {
            keep_arrows(&response);
        }
        if response.dragged_by(PointerButton::Middle) {
            let delta = response.drag_delta();
            self.origin = (self.origin - f64::from(delta.x) / self.scale).max(0.0);
            self.scroll -= delta.y;
        }
        self.follow_cursor(grid, &map);
        self.scroll = self.scroll.clamp(0.0, max_scroll(grid));

        let scale = self.kept_scale(project);
        let chord_scale = project.scale;
        let input = ui.input(|input| Pointer {
            at: input.pointer.latest_pos(),
            primary: input.pointer.primary_pressed(),
            primary_down: input.pointer.primary_down(),
            // Un clic bref commence et finit dans la même image.
            erasing: input.pointer.secondary_down() || input.pointer.secondary_pressed(),
            free: input.modifiers.alt,
            extend: input.modifiers.command || input.modifiers.shift,
        });
        if input.primary
            && !input.extend
            && response.contains_pointer()
            && let Some(at) = input.at
            && let Some(other) = self.neighbour(grid, &project.tracks[track], clip, at)
        {
            self.enter(project.tracks[track].clips[other].id);
            clip = other;
        }
        let content = &mut project.tracks[track].clips[clip];
        if let Some(at) = input.at {
            if response.contains_pointer() {
                if input.primary {
                    let tones = Tones {
                        kept: scale.filter(|_| !input.free),
                        scale: chord_scale,
                    };
                    self.press(grid, content, at, &input, &map, tones);
                } else if input.erasing {
                    self.erase(grid, content, at);
                }
                let hovered = self.hit(grid, content, at);
                let kind = self.drag.as_ref().map(|drag| drag.kind);
                let kind = kind.or(hovered.map(|(_, kind)| kind));
                ui.ctx().set_cursor_icon(match kind {
                    Some(DragKind::Move) => CursorIcon::Grab,
                    Some(DragKind::Resize) => CursorIcon::ResizeHorizontal,
                    None => CursorIcon::Crosshair,
                });
            }
            self.apply_drag(grid, content, at, &input, &map, scale);
            if let Some(pitches) = self.dragged_pitches(content) {
                self.sound(track, pitches, request);
            }
        }
        if !input.primary_down
            && let Some(drag) = self.drag.take()
        {
            let notes = content.notes.as_deref().unwrap_or_default();
            if !drag.placed && notes.get(drag.grabbed) == drag.original() {
                // Simple clic : ne garde que cette note d'un groupe.
                self.selected = [drag.grabbed].into();
            }
            // Le clip s'agrandit pour garder audible ce qui vient d'être posé.
            let touched = self.selected.iter().filter_map(|index| notes.get(*index));
            let end = touched.map(Note::end).fold(0.0, f64::max);
            content.cover(end, &map);
        }

        let content = &project.tracks[track].clips[clip];
        self.paint_grid(ui, grid, ruler, content, &map, project.scale);
        self.paint_pads(ui, grid, &project.tracks[track]);
        self.paint_neighbours(ui, grid, ruler, project, (track, clip));
        self.paint_steps(ui, grid, &map);
        let content = &mut project.tracks[track].clips[clip];
        self.paint_notes(ui, grid, content);
        self.marquee(ui, grid, content, &input);
        self.keyboard(ui, keys, project, track, request);
        let content = &mut project.tracks[track].clips[clip];
        if let Some(controller) = self.curve {
            self.curve_lane(ui, lane, content, controller, &input);
        }
        let ruler_response = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click());
        region(&ruler_response, tr!("Règle", "Ruler"), "");
        if ruler_response.clicked()
            && let Some(pointer) = ruler_response.interact_pointer_pos()
        {
            let time = self.time(grid, pointer.x).max(0.0);
            request.seek = Some(time);
            if let Some(steps) = self.steps.as_mut().filter(|steps| !steps.is_held()) {
                steps.cursor = map.around(map.quarters(time) + 1.0e-6, self.grid).0;
            }
        }
        ui.painter_at(right).vline(
            self.x(grid, playhead),
            right.y_range(),
            Stroke::new(1.5, PLAYHEAD),
        );
    }

    /// Autre clip de notes de la piste, là où celui qui est ouvert n'est pas.
    fn neighbour(&self, grid: Rect, track: &Track, open: usize, at: Pos2) -> Option<usize> {
        let time = self.time(grid, at.x);
        let covers = |clip: &Clip| (clip.start..clip.end()).contains(&time);
        let current = &track.clips[open];
        if self.around == Around::Nothing
            || covers(current)
            || self.hit(grid, current, at).is_some()
        {
            return None;
        }
        let mut clips = track.clips.iter();
        clips.position(|clip| clip.is_midi() && covers(clip))
    }

    /// Garde visibles le curseur et les notes qu'il vient de poser.
    fn follow_cursor(&mut self, grid: Rect, map: &TempoMap) {
        let Some(((low, high), steps)) = self.reveal.take().zip(self.steps.as_ref()) else {
            return;
        };
        let cursor = map.seconds(steps.cursor);
        let next = map.seconds(steps.cursor + self.grid);
        let width = f64::from(grid.width()) / self.scale;
        if cursor < self.origin || next > self.origin + width {
            self.origin = (cursor - width * 0.2).max(0.0);
        }
        if low <= high {
            let top = f32::from(MAX_PITCH - high) * ROW_HEIGHT;
            let bottom = f32::from(MAX_PITCH - low + 1) * ROW_HEIGHT;
            self.scroll = self.scroll.max(bottom - grid.height()).min(top);
        }
    }

    /// Place prise par la courbe sous les notes.
    fn curve_height(&self, area: Rect) -> f32 {
        if self.curve.is_some() {
            CURVE_HEIGHT.min(area.height() * 0.4)
        } else {
            0.0
        }
    }

    /// Dessine une courbe et la modifie à la souris.
    fn curve_lane(
        &mut self,
        ui: &Ui,
        lane: Rect,
        clip: &mut Clip,
        controller: Controller,
        input: &Pointer,
    ) {
        let inner = lane.shrink2(vec2(0.0, CURVE_MARGIN));
        let (low, high) = controller.range().into_inner();
        let shift = clip.start - clip.offset;
        let response = ui.interact(lane, ui.scope_id().with("curve"), Sense::click_and_drag());
        region(
            &response,
            tr!("Courbe du contrôleur", "Controller curve"),
            "",
        );
        let hovered = response.contains_pointer();
        if hovered {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        let held = input.primary_down || input.erasing;
        let starting = self.stroke.is_none() && hovered && (input.primary || input.erasing);
        if let Some(at) = input
            .at
            .filter(|_| held && (starting || self.stroke.is_some()))
        {
            let resting = self.stroke.map_or(!input.primary, |(_, resting)| resting);
            let height = ((inner.bottom() - at.y) / inner.height()).clamp(0.0, 1.0);
            let mut value = low + (high - low) * height;
            // La molette retrouve facilement son centre.
            if resting || (controller == Controller::PITCH_BEND && value.abs() < 0.05) {
                value = controller.rest();
            }
            let time =
                (self.time(lane, at.x) - shift).clamp(clip.offset, clip.offset + clip.length);
            let point = Point { time, value };
            let from = self.stroke.map_or(point, |(last, _)| last);
            if starting || from != point {
                clip.curve_mut(controller).draw(from, point);
                // Une courbe toute au repos ne dit rien.
                clip.curves.retain(|curve| !curve.points.is_empty());
            }
            self.stroke = Some((point, resting));
        }
        if !held {
            self.stroke = None;
        }

        let painter = ui.painter_at(lane);
        let visuals = ui.visuals();
        let line = visuals.widgets.noninteractive.bg_stroke.color;
        painter.rect_filled(lane, CornerRadius::ZERO, visuals.faint_bg_color);
        painter.hline(lane.x_range(), lane.top(), (1.0, line));
        let y = |value: f32| inner.bottom() - (value - low) / (high - low) * inner.height();
        painter.hline(lane.x_range(), y(controller.rest()), (1.0, line));
        if let Some(curve) = clip.curve(controller) {
            let left = (self.time(lane, lane.left()) - shift).max(clip.offset);
            let right = (self.time(lane, lane.right()) - shift).min(clip.offset + clip.length);
            let mut value = curve.value_at(left);
            let mut steps = vec![pos2(self.x(lane, left + shift), y(value))];
            let first = curve.points.partition_point(|point| point.time <= left);
            let shown = curve.points[first..].iter();
            for point in shown.take_while(|point| point.time < right) {
                let x = self.x(lane, point.time + shift);
                steps.push(pos2(x, y(value)));
                value = point.value;
                steps.push(pos2(x, y(value)));
            }
            steps.push(pos2(self.x(lane, right + shift), y(value)));
            if left < right {
                painter.line(steps, Stroke::new(1.5, NOTE_COLOR));
            }
        }
        painter.text(
            lane.left_top() + vec2(4.0, 2.0),
            Align2::LEFT_TOP,
            controller_name(controller),
            FontId::proportional(11.0),
            visuals.weak_text_color(),
        );
    }

    fn fit_clip(&mut self, grid: Rect, clip: &Clip) {
        self.origin = clip.start;
        self.scale =
            (f64::from(grid.width()) * 0.95 / clip.length.max(0.5)).clamp(MIN_SCALE, MAX_SCALE);
        // Centré sur les notes, sinon sur le do central.
        let notes = clip.notes.as_deref().unwrap_or_default();
        let lowest = notes.iter().map(|note| note.pitch).min().unwrap_or(60);
        let highest = notes.iter().map(|note| note.pitch).max().unwrap_or(60);
        let middle = (f32::from(lowest) + f32::from(highest)) / 2.0;
        self.scroll = (f32::from(MAX_PITCH) - middle + 0.5) * ROW_HEIGHT - grid.height() / 2.0;
    }

    /// Molette : hauteur. Maj + molette : temps. Ctrl + molette : zoom.
    fn navigate(&mut self, ui: &Ui, area: Rect, grid: Rect) {
        if !ui.rect_contains_pointer(area) {
            return;
        }
        let (pointer, zoom, scroll) = ui.input(|input| {
            (
                input.pointer.hover_pos(),
                input.zoom_delta(),
                input.smooth_scroll_delta(),
            )
        });
        if zoom != 1.0
            && let Some(pointer) = pointer
        {
            let time = self.time(grid, pointer.x);
            self.scale = (self.scale * f64::from(zoom)).clamp(MIN_SCALE, MAX_SCALE);
            self.origin = (time - f64::from(pointer.x - grid.left()) / self.scale).max(0.0);
        }
        self.origin = (self.origin - f64::from(scroll.x) / self.scale).max(0.0);
        self.scroll -= scroll.y;
    }

    fn x(&self, grid: Rect, time: f64) -> f32 {
        grid.left() + ((time - self.origin) * self.scale) as f32
    }

    fn time(&self, grid: Rect, x: f32) -> f64 {
        self.origin + f64::from(x - grid.left()) / self.scale
    }

    fn row_top(&self, grid: Rect, pitch: u8) -> f32 {
        grid.top() + f32::from(MAX_PITCH - pitch) * ROW_HEIGHT - self.scroll
    }

    /// Peut sortir de la plage MIDI.
    fn pitch(&self, grid: Rect, y: f32) -> i32 {
        i32::from(MAX_PITCH) - ((y - grid.top() + self.scroll) / ROW_HEIGHT).floor() as i32
    }

    fn note_rect(&self, grid: Rect, clip: &Clip, note: &Note) -> Rect {
        let shift = clip.start - clip.offset;
        let top = self.row_top(grid, note.pitch);
        let left = self.x(grid, note.start + shift);
        let right = self.x(grid, note.end() + shift).max(left + 3.0);
        Rect::from_x_y_ranges(left..=right, top..=top + ROW_HEIGHT)
    }

    /// Note sous la souris, et ce qu'on y attrape. La dernière dessinée gagne.
    fn hit(&self, grid: Rect, clip: &Clip, at: Pos2) -> Option<(usize, DragKind)> {
        let notes = clip.notes.as_ref()?;
        let mut notes = notes.iter().enumerate().rev();
        notes.find_map(|(index, note)| {
            let rect = self.note_rect(grid, clip, note);
            rect.contains(at).then(|| {
                let edge = EDGE_WIDTH.min(rect.width() / 3.0);
                if rect.right() - at.x <= edge {
                    (index, DragKind::Resize)
                } else {
                    (index, DragKind::Move)
                }
            })
        })
    }

    /// Bouton gauche : attrape une note, ou en pose une. Avec Ctrl ou Maj, change
    /// la sélection.
    fn press(
        &mut self,
        grid: Rect,
        clip: &mut Clip,
        at: Pos2,
        input: &Pointer,
        map: &TempoMap,
        tones: Tones,
    ) {
        let time = self.time(grid, at.x);
        let pitch = self.pitch(grid, at.y);
        let hit = self.hit(grid, clip, at);
        let shift = clip.start - clip.offset;
        let Some(notes) = &mut clip.notes else {
            return;
        };
        let mut placed = false;
        let (grabbed, kind) = match hit {
            Some((index, _)) if input.extend => {
                if !self.selected.remove(&index) {
                    self.selected.insert(index);
                }
                return;
            }
            Some(hit) => hit,
            None if input.extend => {
                self.marquee = Some(Marquee {
                    time,
                    y: at.y - grid.top() + self.scroll,
                    before: self.selected.clone(),
                });
                return;
            }
            None => {
                let Ok(pitch) = u8::try_from(pitch) else {
                    return;
                };
                // Dans la case cliquée, pas à la ligne la plus proche.
                let mut start = map.quarters(time);
                if !input.free {
                    start = map.around(start + 1.0e-6, self.grid).0;
                }
                let end = map.seconds(start + self.length);
                let start = map.seconds(start);
                let pitch = pitch.min(MAX_PITCH);
                let pitch = tones.kept.map_or(pitch, |scale| scale.nearest(pitch));
                let first = notes.len();
                let chord = self.chord_on(tones.scale, pitch).into_iter();
                notes.extend(chord.map(|pitch| Note {
                    start: (start - shift).max(0.0),
                    length: end - start,
                    pitch,
                    velocity: self.velocity,
                }));
                self.selected = (first..notes.len()).collect();
                placed = true;
                (first, DragKind::Move)
            }
        };
        // Attraper une note déjà choisie garde toute la sélection.
        if !self.selected.contains(&grabbed) {
            self.selected = [grabbed].into();
        }
        self.velocity = notes[grabbed].velocity;
        let originals = self.selected.iter().filter_map(|index| {
            let note = notes.get(*index)?;
            Some((*index, *note))
        });
        self.drag = Some(NoteDrag {
            kind,
            originals: originals.collect(),
            grabbed,
            from: (time, pitch),
            placed,
        });
    }

    /// Bouton droit : efface les notes survolées.
    fn erase(&mut self, grid: Rect, clip: &mut Clip, at: Pos2) {
        if self.drag.is_none()
            && let Some((index, _)) = self.hit(grid, clip, at)
            && let Some(notes) = &mut clip.notes
        {
            notes.remove(index);
            self.selected.clear();
        }
    }

    fn apply_drag(
        &mut self,
        grid: Rect,
        clip: &mut Clip,
        at: Pos2,
        input: &Pointer,
        map: &TempoMap,
        scale: Option<Scale>,
    ) {
        let free = input.free;
        let Some(drag) = &self.drag else {
            return;
        };
        let shift = clip.start - clip.offset;
        let (Some(notes), Some(grabbed)) = (&mut clip.notes, drag.original()) else {
            return;
        };
        let quarters = |time: f64| map.quarters(time + shift);
        let seconds = |quarters: f64| map.seconds(quarters) - shift;
        // La grille est celle du projet, pas celle du clip.
        let place = |time: f64| {
            if free {
                time
            } else {
                map.snap(time + shift, Some(self.grid)) - shift
            }
        };
        let steady = map.is_steady();
        let moved = self.time(grid, at.x) - drag.from.0;
        match drag.kind {
            DragKind::Move => {
                // Un simple clic ne recale pas une note hors de la grille.
                let still = moved.abs() * self.scale < 3.0;
                let ahead = if still {
                    0.0
                } else {
                    quarters(place(grabbed.start + moved)) - quarters(grabbed.start)
                };
                let group = || drag.originals.iter().map(|(_, note)| note);
                let first = group().map(|note| note.start).fold(f64::INFINITY, f64::min);
                let lowest = group().map(|note| i32::from(note.pitch)).min();
                let highest = group().map(|note| i32::from(note.pitch)).max();
                let ahead = ahead.max(quarters(0.0) - quarters(first));
                let rows = (self.pitch(grid, at.y) - drag.from.1).clamp(
                    -lowest.unwrap_or(0),
                    i32::from(MAX_PITCH) - highest.unwrap_or(0),
                );
                let shift = match scale.filter(|_| !free && rows != 0) {
                    None => Shift::Semitones(rows),
                    Some(scale) => {
                        // Borné juste au-dessus.
                        let target = scale.nearest((i32::from(grabbed.pitch) + rows) as u8);
                        let mut degrees = scale.degrees(grabbed.pitch, target);
                        // Tout le groupe reste sur le clavier.
                        let fits =
                            |degrees| group().all(|note| scale.step(note.pitch, degrees).is_some());
                        while degrees != 0 && !fits(degrees) {
                            degrees -= degrees.signum();
                        }
                        Shift::Degrees(degrees, scale)
                    }
                };
                for (index, original) in &drag.originals {
                    if let Some(note) = notes.get_mut(*index) {
                        *note = *original;
                        if ahead != 0.0 {
                            note.start = seconds(quarters(original.start) + ahead);
                            if !steady {
                                // Même durée en temps, sous un autre tempo.
                                let end = seconds(quarters(original.end()) + ahead);
                                note.length = end - note.start;
                            }
                        }
                        note.pitch = shift.apply(original.pitch).unwrap_or(original.pitch);
                    }
                }
            }
            DragKind::Resize => {
                let change = quarters(place(grabbed.end() + moved)) - quarters(grabbed.end());
                for (index, original) in &drag.originals {
                    if let Some(note) = notes.get_mut(*index) {
                        let shortest = if free {
                            MIN_NOTE_SECONDS
                        } else {
                            seconds(quarters(original.start) + self.grid) - original.start
                        };
                        let end = seconds(quarters(original.end()) + change);
                        note.length = (end - original.start).max(shortest.min(original.length));
                    }
                }
                let note = &notes[drag.grabbed];
                self.length = quarters(note.end()) - quarters(note.start);
            }
        }
    }

    /// Hauteurs à faire entendre pendant un déplacement : la note attrapée et celles
    /// de son accord.
    fn dragged_pitches(&self, clip: &Clip) -> Option<Vec<u8>> {
        let drag = self.drag.as_ref()?;
        let notes = clip.notes.as_ref()?;
        let grabbed = notes.get(drag.grabbed)?;
        let moved = drag.originals.iter();
        let moved = moved.filter_map(|(index, _)| notes.get(*index));
        let together = moved.filter(|note| (note.start - grabbed.start).abs() < 1.0e-6);
        let pitches: BTreeSet<u8> = together.map(|note| note.pitch).collect();
        (drag.kind == DragKind::Move).then(|| pitches.into_iter().collect())
    }

    fn sound(&mut self, track: usize, pitches: Vec<u8>, request: &mut Request) {
        self.sound_at(track, pitches, self.velocity, request);
    }

    fn sound_at(&mut self, track: usize, pitches: Vec<u8>, velocity: f32, request: &mut Request) {
        let sounding = Some((track, pitches));
        if self.sounding == sounding {
            return;
        }
        self.silence(request);
        self.sounding = sounding;
        if let Some((track, pitches)) = &self.sounding {
            let notes = pitches.iter().map(|pitch| Command::PlayNote {
                track: *track,
                pitch: *pitch,
                velocity,
            });
            request.commands.extend(notes);
        }
    }

    fn silence(&mut self, request: &mut Request) {
        if let Some((track, pitches)) = self.sounding.take() {
            let stops = pitches.into_iter();
            let stops = stops.map(|pitch| Command::StopNote { track, pitch });
            request.commands.extend(stops);
        }
    }

    fn marquee(&mut self, ui: &Ui, grid: Rect, clip: &Clip, input: &Pointer) {
        let Some(marquee) = &self.marquee else {
            return;
        };
        if let Some(at) = input.at {
            let origin = pos2(
                self.x(grid, marquee.time),
                marquee.y + grid.top() - self.scroll,
            );
            let area = Rect::from_two_pos(origin, at);
            self.selected = marquee.before.clone();
            let notes = clip.notes.as_deref().unwrap_or_default();
            for (index, note) in notes.iter().enumerate() {
                if self.note_rect(grid, clip, note).intersects(area) {
                    self.selected.insert(index);
                }
            }
            let color = ui.visuals().selection.bg_fill;
            ui.painter_at(grid).rect(
                area,
                CornerRadius::ZERO,
                color.gamma_multiply(0.25),
                Stroke::new(1.0, color),
                StrokeKind::Inside,
            );
        }
        if !input.primary_down {
            self.marquee = None;
        }
    }

    fn visible_pitches(&self, grid: Rect) -> impl Iterator<Item = u8> + use<> {
        let lowest = self.pitch(grid, grid.bottom()).clamp(0, 127) as u8;
        let highest = self.pitch(grid, grid.top()).clamp(0, 127) as u8;
        lowest..=highest
    }

    fn paint_grid(
        &self,
        ui: &Ui,
        grid: Rect,
        ruler: Rect,
        clip: &Clip,
        map: &TempoMap,
        scale: Option<Scale>,
    ) {
        let painter = ui.painter_at(grid);
        let visuals = ui.visuals();
        painter.rect_filled(grid, CornerRadius::ZERO, visuals.extreme_bg_color);
        let line = visuals.widgets.noninteractive.bg_stroke.color;
        for pitch in self.visible_pitches(grid) {
            let top = self.row_top(grid, pitch);
            // Avec une gamme : foncé hors d'elle, coloré sur la tonique.
            let color = match scale {
                Some(scale) if scale.is_root(pitch) => Some(CURSOR.gamma_multiply(0.18)),
                Some(scale) if !scale.contains(pitch) => Some(line.gamma_multiply(0.45)),
                None if is_black(pitch) => Some(line.gamma_multiply(0.3)),
                _ => None,
            };
            if let Some(color) = color {
                let row = grid.with_min_y(top).with_max_y(top + ROW_HEIGHT);
                painter.rect_filled(row, CornerRadius::ZERO, color);
            }
            if pitch.is_multiple_of(12) {
                painter.hline(grid.x_range(), top + ROW_HEIGHT, (1.0, line));
            }
        }

        let ruler_painter = ui.painter_at(ruler);
        ruler_painter.rect_filled(ruler, CornerRadius::ZERO, visuals.faint_bg_color);
        let (from, to) = (self.origin, self.time(grid, grid.right()));
        for grid_line in map.grid(from, to, Some(self.grid), MIN_LINE_SPACING / self.scale) {
            let x = self.x(grid, grid_line.seconds);
            let strength = match grid_line.kind {
                LineKind::Bar => 1.0,
                LineKind::Beat => 0.6,
                LineKind::Step => 0.25,
            };
            painter.vline(x, grid.y_range(), (1.0, line.gamma_multiply(strength)));
            if grid_line.kind == LineKind::Bar {
                ruler_painter.text(
                    pos2(x + 3.0, ruler.top() + 1.0),
                    Align2::LEFT_TOP,
                    grid_line.bar,
                    FontId::proportional(11.0),
                    visuals.text_color(),
                );
            }
        }
        // Hors du clip, rien ne s'entend.
        let shade = Color32::from_black_alpha(28);
        for outside in [
            grid.with_max_x(self.x(grid, clip.start)),
            grid.with_min_x(self.x(grid, clip.end())),
        ] {
            if outside.is_positive() {
                painter.rect_filled(outside, CornerRadius::ZERO, shade);
            }
        }
    }

    /// Notes des autres clips, en transparence, et places des clips de la piste.
    fn paint_neighbours(
        &self,
        ui: &Ui,
        grid: Rect,
        ruler: Rect,
        project: &Project,
        (track, clip): (usize, usize),
    ) {
        let painter = ui.painter_at(grid);
        let (from, to) = (self.origin, self.time(grid, grid.right()));
        for (index, shown) in project.tracks.iter().enumerate() {
            let color = match self.around {
                _ if index == track => NOTE_COLOR,
                Around::Everything => project.track_color(index),
                _ => continue,
            };
            for (rank, other) in shown.clips.iter().enumerate() {
                let current = (index, rank) == (track, clip);
                if !other.is_midi() || other.end() < from || other.start > to {
                    continue;
                }
                if index == track {
                    let bar = Rect::from_x_y_ranges(
                        self.x(grid, other.start) + 1.0..=self.x(grid, other.end()) - 1.0,
                        ruler.bottom() - 3.0..=ruler.bottom(),
                    );
                    let strength = if current { 1.0 } else { 0.35 };
                    ui.painter_at(ruler).rect_filled(
                        bar,
                        CornerRadius::ZERO,
                        color.gamma_multiply(strength),
                    );
                }
                if current || self.around == Around::Nothing {
                    continue;
                }
                let heard = other.offset..other.offset + other.length;
                let end = self.x(grid, other.end());
                for note in other.notes.iter().flatten() {
                    let rect = self.note_rect(grid, other, note);
                    if heard.contains(&note.start) && rect.intersects(grid) {
                        painter.rect_filled(
                            rect.with_max_x(rect.right().min(end))
                                .shrink2(vec2(0.0, 2.0)),
                            CornerRadius::same(2),
                            color.gamma_multiply(0.35),
                        );
                    }
                }
            }
        }
    }

    /// Curseur de la saisie pas à pas, et accord tenu.
    fn paint_steps(&self, ui: &Ui, grid: Rect, map: &TempoMap) {
        let Some(steps) = &self.steps else {
            return;
        };
        let painter = ui.painter_at(grid);
        let end = steps.cursor + self.grid * f64::from(steps.count);
        let x = |quarters: f64| self.x(grid, map.seconds(quarters));
        let columns = x(steps.cursor)..=x(end);
        let cell = Rect::from_x_y_ranges(columns.clone(), grid.y_range());
        painter.rect_filled(cell, CornerRadius::ZERO, CURSOR.gamma_multiply(0.15));
        painter.vline(cell.left(), grid.y_range(), Stroke::new(2.0, CURSOR));
        for (pitch, _) in &steps.chord {
            let top = self.row_top(grid, *pitch);
            let note = Rect::from_x_y_ranges(columns.clone(), top..=top + ROW_HEIGHT);
            painter.rect_filled(note, CornerRadius::same(2), CURSOR.gamma_multiply(0.7));
        }
    }

    fn paint_notes(&self, ui: &Ui, grid: Rect, clip: &Clip) {
        let painter = ui.painter_at(grid);
        let notes = clip.notes.as_deref().unwrap_or_default();
        for (index, note) in notes.iter().enumerate() {
            let rect = self.note_rect(grid, clip, note);
            if !rect.intersects(grid) {
                continue;
            }
            let outline = if self.selected.contains(&index) {
                Stroke::new(2.0, ui.visuals().strong_text_color())
            } else {
                Stroke::new(1.0, NOTE_COLOR)
            };
            // Plus la note est forte, plus elle est foncée.
            let color = NOTE_COLOR.gamma_multiply(0.25 + 0.75 * note.velocity);
            painter.rect(
                rect.shrink2(vec2(0.0, 0.5)),
                CornerRadius::same(2),
                color,
                outline,
                StrokeKind::Inside,
            );
        }
    }

    /// Clavier à gauche : appuyer fait entendre la note.
    fn keyboard(
        &mut self,
        ui: &Ui,
        keys: Rect,
        project: &Project,
        track: usize,
        request: &mut Request,
    ) {
        let painter = ui.painter_at(keys);
        for pitch in self.visible_pitches(keys) {
            let top = self.row_top(keys, pitch);
            let key = keys.with_min_y(top).with_max_y(top + ROW_HEIGHT);
            let sounding = self.sounding.iter();
            let mut sounding = sounding.flat_map(|(_, pitches)| pitches);
            let chord = self.steps.iter().flat_map(|steps| &steps.chord);
            let pressed = sounding.any(|sounding| *sounding == pitch)
                || chord.into_iter().any(|(held, _)| *held == pitch);
            self.paint_key(&painter, key, pitch, pressed);
        }
        let response = ui.interact(keys, ui.scope_id().with("keys"), Sense::click_and_drag());
        region(&response, tr!("Clavier", "Keyboard"), "");
        if response.is_pointer_button_down_on()
            && ui.input(|input| input.pointer.primary_down())
            && let Some(at) = response.interact_pointer_pos()
            && let Ok(pitch) = u8::try_from(self.pitch(keys, at.y))
        {
            let pitch = pitch.min(MAX_PITCH);
            if self.steps.is_none() {
                self.sound(track, vec![pitch], request);
            }
        }
        // Un clic bref commence et finit dans la même image.
        if self.steps.is_some()
            && response.contains_pointer()
            && ui.input(|input| input.pointer.primary_pressed())
            && let Some(at) = ui.input(|input| input.pointer.latest_pos())
            && let Ok(pitch) = u8::try_from(self.pitch(keys, at.y))
        {
            self.press_step(project, Source::Mouse, pitch, self.velocity, request);
        }
    }

    fn paint_key(&self, painter: &Painter, key: Rect, pitch: u8, pressed: bool) {
        let color = if pressed {
            NOTE_COLOR
        } else if is_black(pitch) {
            Color32::from_gray(50)
        } else {
            Color32::from_gray(240)
        };
        painter.rect_filled(key.shrink2(vec2(0.0, 0.5)), CornerRadius::ZERO, color);
        if pitch.is_multiple_of(12) {
            painter.text(
                key.right_center() - vec2(3.0, 0.0),
                Align2::RIGHT_CENTER,
                key_name(pitch),
                FontId::proportional(9.0),
                Color32::BLACK,
            );
        }
    }
}

/// Hauteurs permises à une note posée.
struct Tones {
    /// Gamme à respecter.
    kept: Option<Scale>,
    /// Gamme du projet, pour ses accords.
    scale: Option<Scale>,
}

struct Pointer {
    at: Option<Pos2>,
    primary: bool,
    primary_down: bool,
    erasing: bool,
    /// Alt : ignore la grille.
    free: bool,
    /// Ctrl ou Maj : ajoute à la sélection.
    extend: bool,
}

fn first_start(notes: &[Note]) -> f64 {
    let starts = notes.iter().map(|note| note.start);
    starts.fold(f64::INFINITY, f64::min)
}

fn max_scroll(grid: Rect) -> f32 {
    ((f32::from(MAX_PITCH) + 1.0) * ROW_HEIGHT - grid.height()).max(0.0)
}

/// Choix de la gamme du projet.
pub fn scale_choice(ui: &mut Ui, project: &mut Project) {
    ui.horizontal(|ui| {
        ui.label(tr!("Gamme", "Scale"));
        let mut root = project.scale.map(|scale| scale.root);
        let mut mode = project.scale.map_or(Mode::Major, |scale| scale.mode);
        ComboBox::from_id_salt("root")
            .selected_text(root.map_or(tr!("Aucune", "None"), |root| {
                NOTE_NAMES[usize::from(root)].get()
            }))
            .width(60.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut root, None, tr!("Aucune", "None"));
                for (index, name) in (0..).zip(NOTE_NAMES) {
                    ui.selectable_value(&mut root, Some(index), name.get());
                }
            });
        if root.is_some() {
            ComboBox::from_id_salt("mode")
                .selected_text(mode.name())
                .width(90.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for choice in Mode::ALL {
                        ui.selectable_value(&mut mode, choice, choice.name());
                    }
                });
        }
        project.scale = root.map(|root| Scale { root, mode });
    });
}

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

fn wave_name(wave: Wave) -> &'static str {
    match wave {
        Wave::Sine => tr!("Sinus", "Sine"),
        Wave::Triangle => "Triangle",
        Wave::Saw => tr!("Dents de scie", "Sawtooth"),
        Wave::Square => tr!("Carré", "Square"),
    }
}

fn instrument(ui: &mut Ui, settings: &mut SynthSettings) {
    ui.spacing_mut().slider_width = 70.0;
    Grid::new("synth").num_columns(2).show(ui, |ui| {
        ui.label(tr!("Onde", "Wave"));
        ComboBox::from_id_salt("wave")
            .selected_text(wave_name(settings.wave))
            .show_ui(ui, |ui| {
                for wave in [Wave::Sine, Wave::Triangle, Wave::Saw, Wave::Square] {
                    ui.selectable_value(&mut settings.wave, wave, wave_name(wave));
                }
            });
        ui.end_row();
        let percent = |value| {
            Slider::new(value, 0.0..=1.0)
                .custom_formatter(|value, _| format!("{:.0}{}", value * 100.0, percent_sign()))
                .custom_parser(|text| {
                    let number = text.trim().trim_end_matches('%').trim_end();
                    Some(number.parse::<f64>().ok()? / 100.0)
                })
        };
        let time = |value| {
            Slider::new(value, ENVELOPE_RANGE)
                .logarithmic(true)
                .fixed_decimals(0)
                .suffix(" ms")
        };
        ui.label(tr!("Coupure", "Cutoff"));
        ui.add(
            Slider::new(&mut settings.cutoff_hz, CUTOFF_RANGE)
                .logarithmic(true)
                .fixed_decimals(0)
                .suffix(" Hz"),
        );
        ui.end_row();
        ui.label(tr!("Résonance", "Resonance"));
        ui.add(percent(&mut settings.resonance));
        ui.end_row();
        ui.label(tr!("Attaque", "Attack"));
        ui.add(time(&mut settings.attack_ms));
        ui.end_row();
        ui.label(tr!("Déclin", "Decay"));
        ui.add(time(&mut settings.decay_ms));
        ui.end_row();
        ui.label(tr!("Maintien", "Sustain"));
        ui.add(percent(&mut settings.sustain));
        ui.end_row();
        ui.label(tr!("Extinction", "Release"));
        ui.add(time(&mut settings.release_ms));
        ui.end_row();
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Event, Modifiers, RawInput};

    /// Vrai éditeur dans un contexte egui sans fenêtre : 100 px/s, 120 BPM (une
    /// double croche = 0,125 s), un clip vide de deux secondes placé à une seconde.
    struct Harness {
        ctx: Context,
        roll: PianoRoll,
        project: Project,
        plugins: Plugins,
        clock: f64,
        commands: Vec<Command>,
    }

    const GRID: Rect = Rect {
        min: pos2(CONTROLS_WIDTH + KEYS_WIDTH, RULER_HEIGHT),
        max: pos2(1_000.0, 300.0),
    };

    impl Harness {
        fn new() -> Self {
            let mut project = Project::default();
            project.add_midi_track();
            let id = project.add_midi_clip(0, 1.0, 2.0).unwrap();
            let mut roll = PianoRoll::new();
            roll.open(id);
            let ctx = Context::default();
            let mut harness = Self {
                plugins: Plugins::new(&ctx),
                ctx,
                roll,
                project,
                clock: 0.0,
                commands: Vec::new(),
            };
            harness.frame(Vec::new(), Modifiers::NONE);
            harness.roll.scale = 100.0;
            harness.roll.origin = 1.0;
            harness.roll.length = 0.5;
            harness
        }

        fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
            events.insert(0, Event::ModifiersChanged(modifiers));
            self.clock += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1_000.0, 300.0))),
                time: Some(self.clock),
                events,
                ..Default::default()
            };
            let mut commands = Vec::new();
            self.ctx
                .run_ui(input, |ui| {
                    let request = self.roll.keys(ui.ctx(), &mut self.project, true);
                    commands.extend(request.commands);
                    let request = self.roll.show(
                        ui,
                        &mut self.project,
                        &mut self.plugins,
                        &Media::default(),
                        0.0,
                    );
                    commands.extend(request.commands);
                })
                .drop_without_applying_deltas();
            self.commands.extend(commands);
        }

        /// Glisse d'un point à l'autre, donnés en secondes du projet et hauteur.
        fn gesture(
            &mut self,
            button: PointerButton,
            from: (f64, u8),
            to: (f64, u8),
            modifiers: Modifiers,
        ) {
            let at = |(time, pitch): (f64, u8)| {
                let y = self.roll.row_top(GRID, pitch) + ROW_HEIGHT / 2.0;
                pos2(self.roll.x(GRID, time), y)
            };
            let (from, to) = (at(from), at(to));
            self.stroke(button, from, to, modifiers);
        }

        fn stroke(&mut self, button: PointerButton, from: Pos2, to: Pos2, modifiers: Modifiers) {
            let press = |pos, pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers,
            };
            self.frame(vec![Event::PointerMoved(from)], modifiers);
            self.frame(vec![press(from, true)], modifiers);
            for step in 1..=5 {
                let position = from + (to - from) * (step as f32 / 5.0);
                self.frame(vec![Event::PointerMoved(position)], modifiers);
            }
            self.frame(vec![press(to, false)], modifiers);
        }

        fn click(&mut self, at: (f64, u8), modifiers: Modifiers) {
            self.gesture(PointerButton::Primary, at, at, modifiers);
        }

        fn drag(&mut self, from: (f64, u8), to: (f64, u8), modifiers: Modifiers) {
            self.gesture(PointerButton::Primary, from, to, modifiers);
        }

        fn notes(&self) -> Vec<(f64, f64, u8)> {
            let notes = self.project.tracks[0].clips[0].notes.as_ref().unwrap();
            let round = |value: f64| (value * 1.0e4).round() / 1.0e4;
            notes
                .iter()
                .map(|note| (round(note.start), round(note.length), note.pitch))
                .collect()
        }
    }

    impl Harness {
        fn key(&mut self, key: Key, pressed: bool, modifiers: Modifiers) {
            let event = Event::Key {
                key,
                physical_key: Some(key),
                pressed,
                repeat: false,
                modifiers,
            };
            self.frame(vec![event], modifiers);
        }

        fn tap(&mut self, key: Key) {
            self.key(key, true, Modifiers::NONE);
            self.key(key, false, Modifiers::NONE);
        }

        /// Commence la saisie au début du clip.
        fn step(&mut self) {
            let mut request = Request::default();
            self.roll.toggle_steps(&self.project, 0.0, &mut request);
            self.roll.grid = 0.5;
        }

        /// Joue sur un clavier MIDI.
        fn midi(&mut self, pitch: u8, velocity: Option<f32>) {
            let request = self.roll.play_step(&mut self.project, (pitch, velocity));
            self.commands.extend(request.commands);
        }

        /// Touches encore entendues.
        fn sounding(&self) -> Vec<u8> {
            let mut sounding = Vec::new();
            for command in &self.commands {
                match command {
                    Command::PlayNote { pitch, .. } => sounding.push(*pitch),
                    Command::StopNote { pitch, .. } => sounding.retain(|known| known != pitch),
                    _ => {}
                }
            }
            sounding
        }
    }

    #[test]
    fn chords_are_entered_step_by_step_from_the_letters() {
        let mut harness = Harness::new();
        harness.step();
        // Do et mi ensemble : posés au relâchement de la dernière touche.
        harness.key(Key::A, true, Modifiers::NONE);
        harness.key(Key::D, true, Modifiers::NONE);
        assert_eq!(harness.sounding(), [60, 64]);
        harness.key(Key::A, false, Modifiers::NONE);
        assert_eq!((harness.notes().len(), harness.sounding()), (0, vec![64]));
        harness.key(Key::D, false, Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.0, 0.25, 60), (0.0, 0.25, 64)]);
        assert!(harness.sounding().is_empty());

        // Un silence, puis un sol tenu trois pas.
        harness.tap(Key::ArrowRight);
        harness.key(Key::G, true, Modifiers::NONE);
        harness.tap(Key::ArrowRight);
        harness.tap(Key::ArrowRight);
        harness.key(Key::G, false, Modifiers::NONE);
        assert_eq!(harness.notes()[2..], [(0.5, 0.75, 67)]);

        // Effacer le dernier pas revient à son début ; reculer n'efface rien.
        harness.tap(Key::Backspace);
        assert_eq!(harness.notes().len(), 2);
        harness.tap(Key::ArrowLeft);
        harness.tap(Key::PageUp);
        harness.tap(Key::S);
        assert_eq!(harness.notes()[2..], [(0.25, 0.25, 74)]);
        harness.tap(Key::Backspace);
        harness.tap(Key::Backspace);
        assert_eq!(harness.notes(), [], "deux pas effacés");
        harness.tap(Key::Backspace);
        harness.tap(Key::S);
        assert_eq!(harness.notes(), [(0.0, 0.25, 74)], "bord du clip");
    }

    #[test]
    fn a_short_click_on_the_keyboard_enters_a_step() {
        let mut harness = Harness::new();
        harness.step();
        let y = harness.roll.row_top(GRID, 62) + ROW_HEIGHT / 2.0;
        let pos = pos2(GRID.left() - 5.0, y);
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        harness.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
        harness.frame(vec![button(true), button(false)], Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.0, 0.25, 62)]);
        // Et un clic long n'en fait qu'un.
        harness.stroke(PointerButton::Primary, pos, pos, Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.0, 0.25, 62), (0.25, 0.25, 62)]);
        assert!(harness.sounding().is_empty());
    }

    #[test]
    fn step_entry_leaves_shortcuts_and_lost_keys_alone() {
        let mut harness = Harness::new();
        harness.step();
        harness.key(Key::A, true, Modifiers::COMMAND);
        harness.key(Key::A, false, Modifiers::COMMAND);
        assert_eq!(harness.notes(), []);
        // Un texte prend la main : la touche n'est plus tenue.
        harness.key(Key::A, true, Modifiers::NONE);
        let ctx = harness.ctx.clone();
        let request = harness.roll.keys(&ctx, &mut harness.project, false);
        harness.commands.extend(request.commands);
        assert_eq!((harness.sounding(), harness.notes().len()), (vec![], 1));
        // Hors de la saisie, les lettres ne jouent plus.
        let mut request = Request::default();
        harness
            .roll
            .toggle_steps(&harness.project, 0.0, &mut request);
        harness.tap(Key::S);
        assert_eq!(harness.notes().len(), 1);
    }

    #[test]
    fn a_midi_keyboard_enters_its_velocity_and_whole_chords() {
        let mut harness = Harness::new();
        harness.step();
        harness.project.scale = Some(C_MAJOR);
        harness.roll.chord = Some(Chord::Triad);
        harness.midi(62, Some(0.4));
        // Le moteur joue déjà la touche enfoncée ; pas le reste de l'accord.
        assert_eq!(harness.sounding(), [65, 69]);
        harness.midi(62, None);
        assert!(harness.sounding().is_empty());
        let notes = harness.project.tracks[0].clips[0].notes.clone().unwrap();
        let played: Vec<_> = notes.iter().map(|n| (n.pitch, n.velocity)).collect();
        assert_eq!(played, [(62, 0.4), (65, 0.4), (69, 0.4)]);
        // Vingt pas plus loin, le clip s'est allongé et la vue a suivi.
        harness.roll.chord = None;
        for _ in 0..20 {
            harness.midi(20, Some(0.5));
            harness.midi(20, None);
        }
        harness.frame(Vec::new(), Modifiers::NONE);
        let clip = &harness.project.tracks[0].clips[0];
        assert_eq!(clip.end(), 8.0);
        let cursor = harness.roll.x(GRID, 1.0 + 21.0 * 0.25);
        assert!(GRID.x_range().contains(cursor), "{cursor}");
        let top = harness.roll.row_top(GRID, 20);
        assert!(top >= GRID.top() && top + ROW_HEIGHT <= GRID.bottom());
    }

    const C_MAJOR: Scale = Scale {
        root: 0,
        mode: Mode::Major,
    };

    #[test]
    fn notes_stay_in_the_scale_unless_alt_frees_them() {
        let mut harness = Harness::new();
        harness.project.scale = Some(C_MAJOR);
        harness.click((1.6, 61), Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.5, 0.25, 60)]);
        // Un accord entier : ré fa la, puis d'un degré plus haut.
        harness.roll.chord = Some(Chord::Triad);
        harness.click((2.1, 62), Modifiers::NONE);
        assert_eq!(harness.roll.selected.len(), 3);
        harness.drag((2.1, 65), (2.1, 67), Modifiers::NONE);
        let pitches = |harness: &Harness| -> Vec<u8> {
            harness.notes().iter().map(|(_, _, pitch)| *pitch).collect()
        };
        assert_eq!(pitches(&harness), [60, 64, 67, 71]);
        harness.key(Key::ArrowDown, true, Modifiers::NONE);
        assert_eq!(pitches(&harness), [60, 62, 65, 69]);
        harness.key(Key::ArrowUp, true, Modifiers::SHIFT);
        assert_eq!(pitches(&harness), [60, 74, 77, 81]);

        harness.roll.chord = None;
        harness.click((1.1, 61), Modifiers::ALT);
        assert_eq!(pitches(&harness).last(), Some(&61));
        harness.roll.locked = false;
        harness.key(Key::ArrowUp, true, Modifiers::NONE);
        harness.key(Key::ArrowUp, true, Modifiers::NONE);
        assert_eq!(pitches(&harness).last(), Some(&63));
        harness.roll.selected.clear();
        harness.roll.fit_scale(&mut harness.project, C_MAJOR);
        assert_eq!(pitches(&harness), [60, 74, 77, 81, 62]);
    }

    #[test]
    fn clicking_the_next_clip_of_the_track_opens_it_in_place() {
        let mut harness = Harness::new();
        harness.click((1.6, 60), Modifiers::NONE);
        let second = harness.project.add_midi_clip(0, 4.0, 2.0).unwrap();
        let first = harness.roll.clip.unwrap();
        harness.roll.around = Around::Nothing;
        harness.frame(Vec::new(), Modifiers::NONE);
        harness.roll.around = Around::Track;
        let origin = harness.roll.origin;
        harness.click((4.6, 62), Modifiers::NONE);
        assert_eq!(harness.roll.clip, Some(second));
        assert_eq!(harness.roll.origin, origin, "la vue ne bouge pas");
        let clips = &harness.project.tracks[0].clips;
        let count = |clip: &Clip| clip.notes.as_ref().unwrap().len();
        assert_eq!((count(&clips[0]), count(&clips[1])), (1, 1));
        assert_eq!(
            (clips[0].length, clips[1].notes.as_ref().unwrap()[0].start),
            (2.0, 0.5)
        );
        // Retour au premier, dont la note se laisse attraper aussitôt.
        harness.drag((1.6, 60), (1.6, 65), Modifiers::NONE);
        assert_eq!(harness.roll.clip, Some(first));
        assert_eq!(harness.notes(), [(0.5, 0.25, 65)]);
    }

    #[test]
    fn files_are_dropped_on_the_key_under_the_pointer() {
        let mut harness = Harness::new();
        harness.frame(Vec::new(), Modifiers::NONE);
        let y = harness.roll.row_top(GRID, 62) + ROW_HEIGHT / 2.0;
        let on_key = Some(pos2(GRID.left() - 5.0, y));
        assert_eq!(
            harness.roll.drop_target(&harness.project, on_key),
            None,
            "synthétiseur"
        );
        harness.project.tracks[0].kit = Some(Default::default());
        let target = |at| harness.roll.drop_target(&harness.project, at);
        assert_eq!(target(on_key), Some((0, Some(62))));
        assert_eq!(target(Some(pos2(20.0, 100.0))), Some((0, None)));
        assert_eq!(target(Some(pos2(20.0, -50.0))), None);
        assert_eq!(target(None), Some((0, None)));
    }

    #[test]
    fn a_curve_is_drawn_and_rested_without_touching_the_notes() {
        let mut harness = Harness::new();
        harness.click((1.6, 60), Modifiers::NONE);
        let notes = harness.notes();
        harness.roll.curve = Some(Controller::MODULATION);
        harness.frame(Vec::new(), Modifiers::NONE);
        let lane = GRID.with_min_y(GRID.bottom() - CURVE_HEIGHT);
        let stroke = |harness: &mut Harness, button, from: (f64, f32), to: (f64, f32)| {
            let at = |(time, height): (f64, f32)| {
                let inner = lane.shrink2(vec2(0.0, CURVE_MARGIN));
                pos2(
                    harness.roll.x(GRID, time),
                    inner.bottom() - height * inner.height(),
                )
            };
            let (from, to) = (at(from), at(to));
            harness.stroke(button, from, to, Modifiers::NONE);
        };
        // Montée d'une seconde, à une demi-seconde du début du clip.
        stroke(&mut harness, PointerButton::Primary, (1.5, 0.0), (2.5, 1.0));
        let curve = |harness: &Harness| {
            let clip = &harness.project.tracks[0].clips[0];
            clip.curve(Controller::MODULATION).cloned()
        };
        let drawn = curve(&harness).unwrap();
        assert!((drawn.value_at(1.0) - 0.5).abs() < 0.03, "{drawn:?}");
        assert_eq!((drawn.value_at(0.4), drawn.value_at(1.6)), (0.0, 0.0));
        stroke(
            &mut harness,
            PointerButton::Secondary,
            (1.9, 0.5),
            (2.1, 0.5),
        );
        let rested = curve(&harness).unwrap();
        assert_eq!(rested.value_at(1.0), 0.0);
        assert!(rested.value_at(1.3) > 0.7);
        stroke(
            &mut harness,
            PointerButton::Secondary,
            (1.0, 0.5),
            (3.0, 0.5),
        );
        assert_eq!(curve(&harness), None);
        assert_eq!(harness.notes(), notes);
    }

    #[test]
    fn quantizing_spares_the_notes_left_out() {
        let mut harness = Harness::new();
        for (time, pitch) in [(1.52, 60), (1.77, 62)] {
            harness.click((time, pitch), Modifiers::ALT);
        }
        // La dernière posée est choisie.
        harness.roll.quantize(&mut harness.project);
        assert_eq!(harness.notes(), [(0.52, 0.25, 60), (0.75, 0.25, 62)]);
        harness.roll.selected.clear();
        harness.roll.quantize(&mut harness.project);
        assert_eq!(harness.notes(), [(0.5, 0.25, 60), (0.75, 0.25, 62)]);
    }

    #[test]
    fn clicking_places_a_note_in_the_cell_and_plays_it() {
        let mut harness = Harness::new();
        harness.click((1.6, 60), Modifiers::NONE);
        // La case de 1,5 à 1,625 s ; compté depuis le début du clip.
        assert_eq!(harness.notes(), [(0.5, 0.25, 60)]);
        assert!(matches!(
            harness.commands[..],
            [
                Command::PlayNote {
                    track: 0,
                    pitch: 60,
                    ..
                },
                Command::StopNote {
                    track: 0,
                    pitch: 60
                }
            ]
        ));
        // Cliquer dessus la choisit sans la changer.
        harness.click((1.6, 60), Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.5, 0.25, 60)]);
        assert!(harness.roll.is_active());
    }

    #[test]
    fn notes_move_stretch_and_are_erased() {
        let mut harness = Harness::new();
        harness.click((1.5, 60), Modifiers::NONE);
        harness.drag((1.55, 60), (1.83, 64), Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.75, 0.25, 64)]);
        harness.drag((1.99, 64), (2.23, 64), Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.75, 0.5, 64)]);
        // La prochaine note garde cette durée.
        harness.click((1.0, 55), Modifiers::NONE);
        assert_eq!(harness.notes()[1], (0.0, 0.5, 55));
        // Impossible de sortir par la gauche.
        harness.drag((1.1, 55), (0.9, 55), Modifiers::ALT);
        assert_eq!(harness.notes()[1].0, 0.0);
        let right = PointerButton::Secondary;
        harness.gesture(right, (1.9, 64), (1.9, 64), Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.0, 0.5, 55)]);
    }

    #[test]
    fn a_selection_is_edited_as_one() {
        let mut harness = Harness::new();
        harness.click((1.0, 60), Modifiers::NONE);
        harness.click((1.25, 64), Modifiers::NONE);
        harness.click((2.0, 68), Modifiers::NONE);
        harness.drag((1.01, 66), (1.4, 59), Modifiers::SHIFT);
        // La note 2 était encore choisie : Maj ajoute.
        harness.click((2.05, 68), Modifiers::COMMAND);
        assert_eq!(harness.roll.selected, BTreeSet::from([0, 1]));

        harness.roll.duplicate(&mut harness.project);
        assert_eq!(
            harness.notes()[3..],
            [(0.5, 0.25, 60), (0.75, 0.25, 64)],
            "juste après"
        );
        harness.drag((1.55, 60), (1.55, 58), Modifiers::NONE);
        assert_eq!(harness.notes()[3..], [(0.5, 0.25, 58), (0.75, 0.25, 62)]);

        assert!(harness.roll.copy(&mut harness.project));
        harness.roll.delete(&mut harness.project);
        assert_eq!(harness.notes().len(), 3);
        harness.roll.paste(&mut harness.project, 2.51);
        assert_eq!(harness.notes()[3..], [(1.5, 0.25, 58), (1.75, 0.25, 62)]);
    }

    #[test]
    fn a_click_picks_one_note_of_a_group_and_a_short_right_click_erases() {
        let mut harness = Harness::new();
        harness.click((1.0, 60), Modifiers::NONE);
        harness.click((1.5, 64), Modifiers::NONE);
        harness.roll.select_all(&mut harness.project);
        harness.click((1.1, 60), Modifiers::NONE);
        assert_eq!(harness.roll.selected, BTreeSet::from([0]));

        // Appui et relâchement dans la même image.
        let pos = pos2(
            harness.roll.x(GRID, 1.6),
            harness.roll.row_top(GRID, 64) + 3.0,
        );
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        harness.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
        harness.frame(vec![button(true), button(false)], Modifiers::NONE);
        assert_eq!(harness.notes(), [(0.0, 0.25, 60)]);
    }

    #[test]
    fn the_view_follows_the_clip_when_the_tempo_changes() {
        let mut harness = Harness::new();
        let left = |harness: &Harness| {
            let clip = &harness.project.tracks[0].clips[0];
            (
                harness.roll.x(GRID, clip.start),
                harness.roll.x(GRID, clip.end()),
            )
        };
        let before = left(&harness);
        harness.project.set_tempo_at(0.0, 60.0);
        harness.frame(Vec::new(), Modifiers::NONE);
        assert_eq!(left(&harness), before);
    }

    #[test]
    fn placing_a_note_past_the_end_extends_the_clip_to_the_bar() {
        let mut harness = Harness::new();
        // Le clip finit à 3 s ; la mesure suivante commence à 4 s.
        harness.click((3.2, 60), Modifiers::NONE);
        let clip = &harness.project.tracks[0].clips[0];
        assert_eq!((clip.start, clip.length), (1.0, 3.0));
    }

    #[test]
    fn the_editor_closes_with_its_clip() {
        let mut harness = Harness::new();
        harness.project.tracks.clear();
        harness.frame(Vec::new(), Modifiers::NONE);
        assert!(!harness.roll.is_open());
    }
}
