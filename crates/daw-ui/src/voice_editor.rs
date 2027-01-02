//! Éditeur de voix : les notes d'un clip audio, leur hauteur chantée et leur correction.

use daw_core::lang::percent_sign;
use daw_core::{tr, trf};
use std::collections::BTreeSet;
use std::path::PathBuf;

use daw_core::{LineKind, TempoMap};
use daw_io::{MAX_TUNING, TunedNote};
use eframe::egui::{
    Align2, Button, Color32, CornerRadius, CursorIcon, DragValue, FontId, Key, Modifiers,
    PointerButton, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::kit::key_name;
use crate::media::Media;
use crate::names::{Says, region};
use crate::piano::scale_choice;
use crate::project::{Clip, Project};
use crate::voice::{Listening, Voice, corrected, nearest};

const ROW_HEIGHT: f32 = 16.0;
const RULER_HEIGHT: f32 = 16.0;
const KEYS_WIDTH: f32 = 44.0;
const MIN_SCALE: f64 = 5.0;
const MAX_SCALE: f64 = 2_000.0;
/// Écart entre deux mesures dessinées, en pixels.
const CURVE_STEP: f64 = 1.5;
const INTACT: Color32 = Color32::from_rgb(95, 130, 170);
const TUNED: Color32 = Color32::from_rgb(110, 180, 110);
const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);

struct Drag {
    /// Hauteur de la souris au départ.
    from: f32,
    /// Notes choisies, avant le geste ; la première est celle attrapée.
    notes: Vec<TunedNote>,
}

/// Fichier écouté, ou en train de l'être.
enum Heard {
    Listening(Listening),
    Ready(PathBuf, u32, Voice),
}

pub struct VoiceEditor {
    clip: Option<u64>,
    /// Le dernier clic était dans l'éditeur.
    active: bool,
    heard: Option<Heard>,
    /// Coupes faites entre des notes encore intactes, dans le fichier.
    cuts: Vec<f64>,
    /// Débuts des notes choisies, en microsecondes dans le fichier.
    selected: BTreeSet<u64>,
    drag: Option<Drag>,
    marquee: Option<Pos2>,
    strength: f32,
    /// Instant au bord gauche, et pixels par seconde.
    origin: f64,
    scale: f64,
    /// Hauteur au bord du haut, en demi-tons.
    top: f32,
    fit: bool,
}

/// Identité d'une note, qui survit à sa correction.
fn key(note: &TunedNote) -> u64 {
    (note.start * 1.0e6).round() as u64
}

/// Flèches : un demi-ton. Avec Alt : cinq centièmes.
fn arrows(ui: &Ui) -> f32 {
    ui.input_mut(|input| {
        let mut moved = 0.0;
        for (modifiers, step) in [(Modifiers::ALT, 0.05), (Modifiers::NONE, 1.0)] {
            for (key, sign) in [(Key::ArrowUp, 1.0), (Key::ArrowDown, -1.0)] {
                moved += step * sign * input.count_and_consume_key(modifiers, key) as f32;
            }
        }
        moved
    })
}

impl VoiceEditor {
    pub fn new() -> Self {
        Self {
            clip: None,
            active: false,
            heard: None,
            cuts: Vec::new(),
            selected: BTreeSet::new(),
            drag: None,
            marquee: None,
            strength: 1.0,
            origin: 0.0,
            scale: 100.0,
            top: 72.0,
            fit: false,
        }
    }

    pub fn open(&mut self, clip: u64) {
        if self.clip != Some(clip) {
            self.close();
            self.fit = true;
        }
        self.clip = Some(clip);
        self.active = true;
    }

    pub fn close(&mut self) {
        self.clip = None;
        self.active = false;
        self.drag = None;
        self.marquee = None;
        self.selected.clear();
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

    /// Vrai si supprimer et tout choisir visent les notes de la voix.
    pub fn is_active(&self) -> bool {
        self.active && self.is_open()
    }

    /// Notes montrées, dans l'ordre.
    fn notes(&self, clip: &Clip) -> Vec<TunedNote> {
        match &self.heard {
            Some(Heard::Ready(path, _, voice)) if *path == clip.source => {
                voice.notes(&clip.stretch.tuning, &self.cuts, clip.heard_range())
            }
            _ => Vec::new(),
        }
    }

    /// Change les notes choisies, ou toutes s'il n'y en a pas.
    fn change(&self, project: &mut Project, change: impl Fn(&TunedNote) -> TunedNote) {
        let Some(clip) = self.clip.and_then(|id| project.clip_mut(id)) else {
            return;
        };
        let mut notes = self.notes(clip);
        if !self.selected.is_empty() {
            notes.retain(|note| self.selected.contains(&key(note)));
        }
        let notes: Vec<_> = notes.iter().map(change).collect();
        clip.tune(&notes);
    }

    /// Rend leur hauteur aux notes choisies.
    pub fn reset(&self, project: &mut Project) {
        self.change(project, |note| TunedNote {
            shift: 0.0,
            steady: 0.0,
            ..*note
        });
    }

    /// Ajoute des demi-tons aux notes choisies.
    fn shift(&self, project: &mut Project, semitones: f32) {
        if semitones != 0.0 && !self.selected.is_empty() {
            self.change(project, |note| TunedNote {
                shift: (note.shift + semitones).clamp(-MAX_TUNING, MAX_TUNING),
                ..*note
            });
        }
    }

    pub fn select_all(&mut self, project: &Project) {
        if let Some((track, clip)) = self.clip.and_then(|id| project.find(id)) {
            let notes = self.notes(&project.tracks[track].clips[clip]);
            self.selected = notes.iter().map(key).collect();
        }
    }

    /// Coupe la note sous cet instant du projet.
    fn split(&mut self, project: &mut Project, time: f64) {
        let Some(clip) = self.clip.and_then(|id| project.clip_mut(id)) else {
            return;
        };
        let cut = (clip.source_at(time) * 1.0e6).round() / 1.0e6;
        let notes = self.notes(clip);
        let Some(note) = notes.iter().find(|n| n.start < cut && cut < n.end) else {
            return;
        };
        self.cuts.push(cut);
        if note.shift != 0.0 || note.steady != 0.0 {
            let (left, right) = (
                TunedNote { end: cut, ..*note },
                TunedNote {
                    start: cut,
                    ..*note
                },
            );
            clip.tune(&[left, right]);
        }
        self.selected = BTreeSet::from([(cut * 1.0e6).round() as u64]);
    }

    /// Écoute le fichier du clip, s'il a changé.
    fn listen(&mut self, ui: &Ui, clip: &Clip, media: &Media) {
        if let Some(Heard::Listening(listening)) = &self.heard
            && let Some(voice) = listening.poll()
        {
            self.fit = true;
            self.heard = Some(Heard::Ready(
                listening.path.clone(),
                listening.sample_rate,
                voice,
            ));
        }
        let known = match &self.heard {
            Some(Heard::Listening(listening)) => Some((&listening.path, listening.sample_rate)),
            Some(Heard::Ready(path, rate, _)) => Some((path, *rate)),
            None => None,
        };
        if let Some(audio) = media.get(&clip.source)
            && known != Some((&clip.source, audio.sample_rate))
        {
            if known.is_none_or(|(path, _)| *path != clip.source) {
                self.cuts.clear();
                self.selected.clear();
            }
            let listening = Listening::start(clip.source.clone(), audio, ui.ctx());
            self.heard = Some(Heard::Listening(listening));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, project: &mut Project, media: &Media, playhead: f64) {
        let found = self.clip.and_then(|id| project.find(id));
        let Some((track, clip)) = found else {
            self.close();
            return;
        };
        let area = ui.available_rect_before_wrap();
        self.listen(ui, &project.tracks[track].clips[clip], media);
        self.toolbar(ui, project, (track, clip), playhead);
        let rest = ui.available_rect_before_wrap();
        ui.allocate_rect(rest, Sense::hover());
        if self.is_open() && rest.width() > 120.0 && rest.height() > 50.0 {
            self.roll(ui, rest, project, (track, clip), playhead);
        }
        let (pressed, pointer) =
            ui.input(|input| (input.pointer.any_pressed(), input.pointer.latest_pos()));
        if pressed && let Some(pointer) = pointer {
            self.active = area.contains(pointer);
        }
        if self.is_active() && ui.ctx().memory(|memory| memory.focused().is_none()) {
            self.shift(project, arrows(ui));
        }
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        (track, clip): (usize, usize),
        playhead: f64,
    ) {
        ui.horizontal_wrapped(|ui| {
            let clip = &project.tracks[track].clips[clip];
            ui.strong(trf!("Voix : {}", "Voice: {}"; clip.label()));
            let notes = self.notes(clip);
            let chosen = notes.iter().filter(|n| self.selected.contains(&key(n)));
            let chosen: Vec<_> = chosen.copied().collect();
            let shown = if chosen.is_empty() { &notes } else { &chosen };
            let steady = shown.first().map_or(0.0, |note| note.steady);
            let tuned = shown.iter().any(|n| n.shift != 0.0 || n.steady != 0.0);
            ui.add_enabled_ui(!notes.is_empty(), |ui| {
                scale_choice(ui, project);
                let scale = project.scale;
                let label = if scale.is_some() {
                    tr!("Corriger vers la gamme", "Correct to the scale")
                } else {
                    tr!("Corriger au demi-ton", "Correct to the semitone")
                };
                let hint = tr!("Amène chaque note choisie, ou toutes, à la hauteur juste la plus \
                                proche", "Brings each selected note, or all of them, to the \
                                          nearest correct pitch");
                if ui.button(label).on_hover_text(hint).clicked() {
                    let strength = self.strength;
                    self.change(project, |note| corrected(note, scale, strength));
                }
                let mut percent = self.strength * 100.0;
                let value = DragValue::new(&mut percent).range(0.0..=100.0).suffix(percent_sign());
                if ui
                    .add(value.fixed_decimals(0))
                    .on_hover_text(tr!("Force : à 100 %, la note arrive exactement à sa place", "Strength: at 100%, the note lands \
                                                                                                 exactly in place"))
                    .changed()
                {
                    self.strength = percent / 100.0;
                }
                ui.label(tr!("Stabilité", "Stability"));
                let mut percent = steady * 100.0;
                let value = DragValue::new(&mut percent).range(0.0..=100.0).suffix(percent_sign());
                if ui
                    .add(value.fixed_decimals(0))
                    .on_hover_text(tr!("Efface les mouvements de la voix autour de la note. À 0 \
                                        %, le vibrato reste entier", "Removes the movements of the voice \
                                                                      around the note. At 0%, the vibrato \
                                                                      stays whole"))
                    .changed()
                {
                    self.change(project, |note| TunedNote {
                        steady: percent / 100.0,
                        ..*note
                    });
                }
                if ui
                    .button(tr!("Scinder", "Split"))
                    .on_hover_text(tr!("Coupe la note sous la tête de lecture en deux notes", "Cuts the note under the playhead into \
                                                                                               two notes"))
                    .clicked()
                {
                    self.split(project, playhead);
                }
                if ui
                    .add_enabled(tuned, Button::new(tr!("Remettre d'origine", "Back to original")))
                    .on_hover_text(tr!("Rend leur hauteur aux notes choisies, ou à toutes", "Gives the selected notes, or all of \
                                                                                             them, their pitch back"))
                    .clicked()
                {
                    self.reset(project);
                }
            });
            if ui
                .small_button("×")
                .says(tr!("Fermer l'éditeur de voix", "Close the voice editor"))
                .clicked()
            {
                self.close();
            }
        });
    }

    fn x(&self, grid: Rect, time: f64) -> f32 {
        grid.left() + ((time - self.origin) * self.scale) as f32
    }

    fn time(&self, grid: Rect, x: f32) -> f64 {
        self.origin + f64::from(x - grid.left()) / self.scale
    }

    /// Milieu de la ligne de cette hauteur.
    fn y(&self, grid: Rect, pitch: f32) -> f32 {
        grid.top() + (self.top - pitch) * ROW_HEIGHT
    }

    fn note_rect(&self, grid: Rect, clip: &Clip, note: &TunedNote) -> Rect {
        let edges = [note.start, note.end].map(|time| self.x(grid, clip.heard_at(time)));
        let pitch = note.pitch + note.shift + clip.stretch.semitones as f32;
        let center = self.y(grid, pitch);
        Rect::from_x_y_ranges(
            edges[0].min(edges[1])..=edges[0].max(edges[1]),
            center - ROW_HEIGHT / 2.0..=center + ROW_HEIGHT / 2.0,
        )
    }

    fn fit_notes(&mut self, grid: Rect, clip: &Clip, notes: &[TunedNote]) {
        self.origin = clip.start;
        let width = f64::from(grid.width()) * 0.95;
        self.scale = (width / clip.length.max(0.5)).clamp(MIN_SCALE, MAX_SCALE);
        let pitches = || {
            notes
                .iter()
                .map(|n| n.pitch + n.shift + clip.stretch.semitones as f32)
        };
        let lowest = pitches().fold(f32::INFINITY, f32::min);
        let highest = pitches().fold(f32::NEG_INFINITY, f32::max);
        if lowest <= highest {
            self.top = (lowest + highest) / 2.0 + grid.height() / ROW_HEIGHT / 2.0;
        }
    }

    /// Molette : hauteur. Maj + molette : temps. Ctrl + molette : zoom.
    fn navigate(&mut self, ui: &Ui, grid: Rect, response: &Response) {
        if response.dragged_by(PointerButton::Middle) {
            let moved = response.drag_delta();
            self.origin = (self.origin - f64::from(moved.x) / self.scale).max(0.0);
            self.top += moved.y / ROW_HEIGHT;
        }
        let Some(pointer) = response.hover_pos() else {
            return;
        };
        let (zoom, scroll) = ui.input(|input| (input.zoom_delta(), input.smooth_scroll_delta()));
        if zoom != 1.0 {
            let time = self.time(grid, pointer.x);
            self.scale = (self.scale * f64::from(zoom)).clamp(MIN_SCALE, MAX_SCALE);
            self.origin = (time - f64::from(pointer.x - grid.left()) / self.scale).max(0.0);
        }
        self.origin = (self.origin - f64::from(scroll.x) / self.scale).max(0.0);
        self.top = (self.top + scroll.y / ROW_HEIGHT).clamp(10.0, 130.0);
    }

    fn roll(
        &mut self,
        ui: &Ui,
        area: Rect,
        project: &mut Project,
        (track, index): (usize, usize),
        playhead: f64,
    ) {
        let grid = area
            .with_min_y(area.top() + RULER_HEIGHT)
            .with_min_x(area.left() + KEYS_WIDTH);
        let clip = project.tracks[track].clips[index].clone();
        let notes = self.notes(&clip);
        if std::mem::take(&mut self.fit) {
            self.fit_notes(grid, &clip, &notes);
        }
        let id = ui.scope_id().with("voice");
        let response = ui.interact(grid, id, Sense::click_and_drag());
        region(&response, tr!("Notes chantées", "Sung notes"), "");
        self.navigate(ui, grid, &response);
        self.edit(ui, grid, &response, project, &clip, &notes);

        let map = project.tempo_map();
        let clip = &project.tracks[track].clips[index];
        let notes = self.notes(clip);
        self.paint_grid(ui, area, grid, project, &map);
        self.paint_voice(ui, grid, clip, &notes);
        let painter = ui.painter_at(grid);
        painter.vline(
            self.x(grid, playhead),
            grid.y_range(),
            Stroke::new(1.0, PLAYHEAD),
        );
        if let (Some(from), Some(to)) = (self.marquee, response.interact_pointer_pos()) {
            let color = ui.visuals().selection.bg_fill;
            painter.rect(
                Rect::from_two_pos(from, to),
                CornerRadius::ZERO,
                color.gamma_multiply(0.25),
                Stroke::new(1.0, color),
                StrokeKind::Inside,
            );
        }
        let listening = matches!(self.heard, Some(Heard::Listening(_)) | None);
        if listening || notes.is_empty() {
            let text = if listening {
                tr!("Écoute de la voix…", "Listening to the voice…")
            } else {
                tr!(
                    "Aucune note ici. Il faut une voix, ou un instrument qui joue une \
                     note à la fois.",
                    "No notes here. It takes a voice, or an instrument that plays one \
                     note at a time."
                )
            };
            painter.text(
                grid.center(),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(14.0),
                ui.visuals().text_color(),
            );
        }
    }

    /// Choix et déplacement des notes.
    fn edit(
        &mut self,
        ui: &Ui,
        grid: Rect,
        response: &Response,
        project: &mut Project,
        clip: &Clip,
        notes: &[TunedNote],
    ) {
        let (pointer, pressed, down, extend, free) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.modifiers.shift || input.modifiers.command,
                input.modifiers.alt,
            )
        });
        let Some(at) = pointer else {
            return;
        };
        let under = |at: Pos2| {
            let hit = |note: &&TunedNote| self.note_rect(grid, clip, note).contains(at);
            notes.iter().find(hit).copied()
        };
        let hovered = under(at).filter(|_| response.contains_pointer());
        if hovered.is_some() || self.drag.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }
        if pressed && response.contains_pointer() {
            match hovered {
                Some(note) => {
                    let chosen = self.selected.contains(&key(&note));
                    if extend && chosen {
                        self.selected.remove(&key(&note));
                        return;
                    }
                    if !extend && !chosen {
                        self.selected.clear();
                    }
                    self.selected.insert(key(&note));
                    let others = notes.iter().filter(|other| {
                        key(other) != key(&note) && self.selected.contains(&key(other))
                    });
                    self.drag = Some(Drag {
                        from: at.y,
                        notes: std::iter::once(note).chain(others.copied()).collect(),
                    });
                }
                None => {
                    if !extend {
                        self.selected.clear();
                    }
                    self.marquee = Some(at);
                }
            }
            return;
        }
        if response.double_clicked()
            && let Some(note) = hovered
        {
            self.drag = None;
            let right = corrected(&note, project.scale, 1.0);
            if let Some(clip) = project.clip_mut(clip.id) {
                clip.tune(&[right]);
            }
            return;
        }
        if let Some(from) = self.marquee {
            let swept = Rect::from_two_pos(from, at);
            let inside = notes.iter();
            let inside = inside.filter(|n| self.note_rect(grid, clip, n).intersects(swept));
            if swept.size().length() > 3.0 {
                let inside: Vec<_> = inside.map(key).collect();
                self.selected.extend(inside);
            }
        }
        if let Some(drag) = &self.drag
            && (at.y - drag.from).abs() > 2.0
            && let Some(clip) = project.clip_mut(clip.id)
        {
            let grabbed = drag.notes[0];
            let place = grabbed.pitch + grabbed.shift;
            let wanted = place + (drag.from - at.y) / ROW_HEIGHT;
            let wanted = if free { wanted } else { nearest(wanted, None) };
            let moved: Vec<_> = drag
                .notes
                .iter()
                .map(|note| TunedNote {
                    shift: (note.shift + wanted - place).clamp(-MAX_TUNING, MAX_TUNING),
                    ..*note
                })
                .collect();
            clip.tune(&moved);
        }
        if !down {
            self.drag = None;
            self.marquee = None;
        }
    }

    fn paint_grid(&self, ui: &Ui, area: Rect, grid: Rect, project: &Project, map: &TempoMap) {
        let painter = ui.painter_at(grid);
        let visuals = ui.visuals();
        let line = visuals.widgets.noninteractive.bg_stroke.color;
        painter.rect_filled(grid, CornerRadius::ZERO, visuals.extreme_bg_color);
        let keys = ui.painter_at(area.with_min_y(grid.top()).with_max_x(grid.left()));
        let lowest = self.top - grid.height() / ROW_HEIGHT;
        for pitch in lowest.floor().max(0.0) as u8..=self.top.ceil().clamp(0.0, 127.0) as u8 {
            let center = self.y(grid, f32::from(pitch));
            let row = Rect::from_x_y_ranges(
                grid.x_range(),
                center - ROW_HEIGHT / 2.0..=center + ROW_HEIGHT / 2.0,
            );
            let outside = match project.scale {
                Some(scale) => !scale.contains(pitch),
                None => [1, 3, 6, 8, 10].contains(&(pitch % 12)),
            };
            if outside {
                painter.rect_filled(row, CornerRadius::ZERO, line.gamma_multiply(0.35));
            }
            painter.hline(
                grid.x_range(),
                row.bottom(),
                (1.0, line.gamma_multiply(0.3)),
            );
            keys.text(
                pos2(grid.left() - 6.0, center),
                Align2::RIGHT_CENTER,
                key_name(pitch),
                FontId::proportional(11.0),
                if outside {
                    visuals.weak_text_color()
                } else {
                    visuals.text_color()
                },
            );
        }
        let ruler = area.with_max_y(grid.top()).with_min_x(grid.left());
        let ruler_painter = ui.painter_at(ruler);
        ruler_painter.rect_filled(ruler, CornerRadius::ZERO, visuals.faint_bg_color);
        let (from, to) = (self.origin, self.time(grid, grid.right()));
        for mark in map.grid(from, to, None, 14.0 / self.scale) {
            let x = self.x(grid, mark.seconds);
            let bar = mark.kind == LineKind::Bar;
            let strength = if bar { 1.0 } else { 0.4 };
            painter.vline(x, grid.y_range(), (1.0, line.gamma_multiply(strength)));
            if bar {
                ruler_painter.text(
                    pos2(x + 3.0, ruler.top() + 1.0),
                    Align2::LEFT_TOP,
                    mark.bar,
                    FontId::proportional(11.0),
                    visuals.text_color(),
                );
            }
        }
    }

    fn paint_voice(&self, ui: &Ui, grid: Rect, clip: &Clip, notes: &[TunedNote]) {
        let painter = ui.painter_at(grid);
        let visuals = ui.visuals();
        for note in notes {
            let rect = self.note_rect(grid, clip, note).shrink2(vec2(0.5, 1.0));
            if !rect.intersects(grid) {
                continue;
            }
            let tuned = note.shift != 0.0 || note.steady != 0.0;
            let color = if tuned { TUNED } else { INTACT };
            let outline = if self.selected.contains(&key(note)) {
                Stroke::new(2.0, visuals.strong_text_color())
            } else {
                Stroke::new(1.0, color)
            };
            painter.rect(
                rect,
                CornerRadius::same(3),
                color.gamma_multiply(0.45),
                outline,
                StrokeKind::Inside,
            );
            let target = note.pitch + note.shift + clip.stretch.semitones as f32;
            let cents = ((target - target.round()) * 100.0).round();
            let mut label = key_name(target.round().clamp(0.0, 127.0) as u8);
            if cents != 0.0 {
                label.push_str(&format!(" {cents:+}"));
            }
            if rect.width() > 46.0 {
                painter.text(
                    rect.left_top() + vec2(3.0, -2.0),
                    Align2::LEFT_BOTTOM,
                    label,
                    FontId::proportional(11.0),
                    visuals.text_color(),
                );
            }
        }
        let Some(Heard::Ready(_, _, voice)) = &self.heard else {
            return;
        };
        let values = &voice.track.values;
        let step = voice.track.step.max(1.0e-3);
        let skipped = ((CURVE_STEP / self.scale / step) as usize).max(1);
        let transposed = clip.stretch.semitones as f32;
        for note in notes {
            let range = (note.start / step).round() as usize..(note.end / step).round() as usize;
            let sung = range.step_by(skipped).filter_map(|index| {
                let pitch = (*values.get(index)?)?;
                Some((self.x(grid, clip.heard_at(index as f64 * step)), pitch))
            });
            let sung: Vec<_> = sung.collect();
            let curve = |change: &dyn Fn(f32) -> f32| {
                let points = sung
                    .iter()
                    .map(|(x, pitch)| pos2(*x, self.y(grid, change(*pitch) + transposed)));
                points.collect::<Vec<_>>()
            };
            if note.shift != 0.0 || note.steady != 0.0 {
                let before = Stroke::new(1.0, visuals.weak_text_color());
                painter.line(curve(&|pitch| pitch), before);
            }
            let after = |pitch: f32| pitch + note.shift + note.steady * (note.pitch - pitch);
            painter.line(curve(&after), Stroke::new(1.5, visuals.strong_text_color()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harmony::{Mode, Scale};
    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use crate::snapshot::Snapshot;
    use crate::voice::tests::singing;
    use daw_core::AudioClip;
    use eframe::egui::{CentralPanel, Context, Event, RawInput, Shape};
    use std::path::Path;

    struct Harness {
        ctx: Context,
        editor: VoiceEditor,
        project: Project,
        media: Media,
        snapshot: Snapshot,
        clock: f64,
        texts: Vec<(String, Pos2)>,
    }

    impl Harness {
        /// Trois notes : juste, 30 centièmes trop bas, entre do dièse et ré.
        fn new() -> Self {
            let mut media = Media::default();
            let sound = singing(&[(0.6, 60.0), (0.6, 63.7), (0.6, 61.4)]);
            let audio = LoadedAudio::in_memory(AudioClip::mono(sound), 48_000);
            media.insert(Path::new("clip.wav"), audio);
            let mut editor = VoiceEditor::new();
            editor.open(1);
            let mut harness = Self {
                ctx: Context::default(),
                editor,
                project: project(vec![vec![clip(1, 0.0, 1.8)]]),
                media,
                snapshot: Snapshot::new(),
                clock: 0.0,
                texts: Vec::new(),
            };
            while !matches!(harness.editor.heard, Some(Heard::Ready(..))) {
                harness.frame(Vec::new(), None);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            harness.frame(Vec::new(), None);
            harness
        }

        fn frame(&mut self, events: Vec<Event>, name: Option<&str>) {
            self.clock += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1_000.0, 320.0))),
                time: Some(self.clock),
                events,
                ..Default::default()
            };
            let output = self.ctx.run_ui(input, |ui| {
                CentralPanel::default().show(ui, |ui| {
                    self.editor.show(ui, &mut self.project, &self.media, 0.9);
                });
            });
            let texts = output.shapes.iter().filter_map(|clipped| {
                let Shape::Text(text) = &clipped.shape else {
                    return None;
                };
                let middle = text.pos + text.galley.size() / 2.0;
                Some((text.galley.text().to_owned(), middle))
            });
            self.texts = texts.collect();
            self.snapshot.take(&self.ctx, output, name);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let path = [
                vec![Event::PointerMoved(from)],
                vec![button(from, true)],
                vec![Event::PointerMoved(to)],
                vec![button(to, false)],
            ];
            for events in path {
                self.frame(events, None);
            }
        }

        fn press(&mut self, name: &str) {
            let found = self.texts.iter().find(|(text, _)| text == name);
            let at = found
                .unwrap_or_else(|| panic!("{name} absent de {:?}", self.texts))
                .1;
            self.drag(at, at);
            self.frame(Vec::new(), None);
        }

        /// Milieu d'une note : celui de son nom, un peu plus bas.
        fn note(&self, name: &str) -> Pos2 {
            let found = self.texts.iter().filter(|(text, _)| text == name);
            found.max_by(|a, b| a.1.x.total_cmp(&b.1.x)).unwrap().1 + vec2(0.0, 14.0)
        }

        fn targets(&self) -> Vec<f32> {
            let notes = self.editor.notes(&self.project.tracks[0].clips[0]);
            let round = |note: &TunedNote| ((note.pitch + note.shift) * 10.0).round() / 10.0;
            notes.iter().map(round).collect()
        }

        fn tuned(&self) -> usize {
            self.project.tracks[0].clips[0]
                .stretch
                .tuning
                .notes()
                .count()
        }
    }

    #[test]
    fn notes_are_shown_then_corrected_by_hand_or_to_the_scale() {
        let mut harness = Harness::new();
        assert_eq!(harness.targets(), [60.0, 63.7, 61.4]);
        // Tirée d'une ligne vers le haut, la note s'arrête sur un demi-ton.
        let low = harness.note("Do#3 +40");
        harness.drag(low, low - vec2(0.0, ROW_HEIGHT));
        assert_eq!(harness.targets(), [60.0, 63.7, 62.0]);
        assert_eq!(harness.tuned(), 1);
        harness.frame(Vec::new(), Some("voix"));
        harness.press("Remettre d'origine");
        assert_eq!((harness.targets()[2], harness.tuned()), (61.4, 0));

        // Rien de choisi : toutes les notes vont sur la gamme.
        harness.editor.selected.clear();
        harness.project.scale = Some(Scale {
            root: 0,
            mode: Mode::Major,
        });
        harness.frame(Vec::new(), None);
        harness.press("Corriger vers la gamme");
        assert_eq!(harness.targets(), [60.0, 64.0, 62.0]);
        harness.frame(Vec::new(), Some("gamme"));
    }

    #[test]
    fn a_note_is_cut_and_moved_with_the_keyboard() {
        let mut harness = Harness::new();
        harness.press("Scinder");
        assert_eq!(harness.targets(), [60.0, 63.7, 63.7, 61.4]);
        let key = Event::Key {
            key: Key::ArrowUp,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        harness.frame(vec![key], None);
        assert_eq!(harness.targets(), [60.0, 63.7, 64.7, 61.4]);
        harness.editor.select_all(&harness.project);
        harness.editor.reset(&mut harness.project);
        assert_eq!(harness.tuned(), 0);
    }
}
