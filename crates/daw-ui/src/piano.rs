//! Éditeur de notes d'un clip MIDI, et réglages de l'instrument de sa piste.

use std::collections::BTreeSet;

use daw_core::synth::{CUTOFF_RANGE, ENVELOPE_RANGE, MAX_PITCH, SynthSettings, Wave};
use daw_core::{Command, Controller, LineKind, TempoMap};
use eframe::egui::{
    Align2, Button, Color32, ComboBox, CornerRadius, CursorIcon, DragValue, FontId, Grid, Painter,
    PointerButton, Pos2, Rect, Sense, Slider, Stroke, StrokeKind, Ui, pos2, vec2,
};

use crate::curve::{Point, controller_name};
use crate::kit::{self, key_name};
use crate::media::Media;
use crate::plugins::Plugins;
use crate::project::{Clip, MIN_NOTE_SECONDS, Note, Project, Track};

const CONTROLS_WIDTH: f32 = 230.0;
const KEYS_WIDTH: f32 = 44.0;
const RULER_HEIGHT: f32 = 16.0;
const ROW_HEIGHT: f32 = 12.0;
const CURVE_HEIGHT: f32 = 70.0;
/// Marge au-dessus et au-dessous d'une courbe.
const CURVE_MARGIN: f32 = 5.0;
/// Contrôleurs proposés, en plus de ceux du clip.
const CONTROLLERS: [Controller; 6] = [
    Controller::PITCH_BEND,
    Controller::MODULATION,
    Controller::EXPRESSION,
    Controller::VOLUME,
    Controller::PAN,
    Controller::BRIGHTNESS,
];
/// Zone d'étirement au bout d'une note.
const EDGE_WIDTH: f32 = 6.0;
const MIN_LINE_SPACING: f64 = 8.0;
const MIN_SCALE: f64 = 5.0;
const MAX_SCALE: f64 = 5_000.0;
/// Pas de la grille, en temps.
const GRIDS: [(f64, &str); 5] = [
    (1.0, "1/4"),
    (0.5, "1/8"),
    (0.25, "1/16"),
    (0.125, "1/32"),
    (1.0 / 3.0, "1/8 triolet"),
];
const HELP: &str = "Clic : poser ou déplacer une note. Bord droit : durée. \
                    Clic droit : effacer. Maj + glisser : choisir. Alt : sans grille. \
                    Courbe : glisser pour tracer, clic droit pour remettre au repos.";
const NOTE_COLOR: Color32 = Color32::from_rgb(70, 130, 180);
const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);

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
    /// Clip ouvert.
    clip: Option<u64>,
    selected: BTreeSet<usize>,
    /// La dernière pression était dans l'éditeur : les raccourcis d'édition le
    /// visent.
    active: bool,
    grid: f64,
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
    /// Note écoutée : piste et hauteur.
    sounding: Option<(usize, u8)>,
    /// Notes copiées : places et durées en noires, depuis la première.
    clipboard: Vec<Note>,
    /// Contrôleur affiché sous les notes.
    curve: Option<Controller>,
    /// Dernier point du tracé en cours, et vrai s'il remet au repos.
    stroke: Option<(Point, bool)>,
}

impl PianoRoll {
    pub fn new() -> Self {
        Self {
            clip: None,
            selected: BTreeSet::new(),
            active: false,
            grid: 0.25,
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
            area: None,
            rows: None,
            pad: 0,
        }
    }

    pub fn open(&mut self, clip: u64) {
        if self.clip != Some(clip) {
            self.clip = Some(clip);
            self.selected.clear();
            self.fit = true;
            self.pad = 0;
        }
        self.active = true;
    }

    pub fn close(&mut self) {
        self.clip = None;
        self.selected.clear();
        self.active = false;
        self.drag = None;
        self.marquee = None;
        self.stroke = None;
    }

    pub fn is_open(&self) -> bool {
        self.clip.is_some()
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

    fn clip_mut<'a>(&self, project: &'a mut Project) -> Option<&'a mut Clip> {
        project.clip_mut(self.clip?)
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

    /// Cale sur la grille les notes choisies, ou toutes.
    pub fn quantize(&mut self, project: &mut Project) {
        let map = project.tempo_map();
        if let Some(clip) = self.clip_mut(project) {
            clip.quantize(&map, self.grid, |index| {
                self.selected.is_empty() || self.selected.contains(&index)
            });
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
            self.close();
            return request;
        };
        let count = |clip: &Clip| clip.notes.as_ref().map_or(0, Vec::len);
        let count = count(&project.tracks[track].clips[clip]);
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
                        heard = self.controls(ui, project, plugins, media, (track, clip));
                    });
            },
        );
        if let Some(pitch) = heard {
            self.sound(track, pitch, &mut request);
        }
        ui.allocate_rect(area, Sense::hover());
        if self.is_open() && roll.width() > KEYS_WIDTH + 40.0 {
            self.roll(ui, roll, project, (track, clip), playhead, &mut request);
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
        (track, clip): (usize, usize),
    ) -> Option<u8> {
        ui.horizontal(|ui| {
            ui.strong(&project.tracks[track].name);
            if ui
                .small_button("×")
                .on_hover_text("Fermer l'éditeur de notes")
                .clicked()
            {
                self.close();
            }
        });
        ui.horizontal(|ui| {
            ui.label("Grille");
            let name = GRIDS
                .iter()
                .find(|(grid, _)| *grid == self.grid)
                .map_or("", |(_, name)| *name);
            ComboBox::from_id_salt("grid")
                .selected_text(name)
                .width(80.0)
                .show_ui(ui, |ui| {
                    for (grid, name) in GRIDS {
                        ui.selectable_value(&mut self.grid, grid, name);
                    }
                });
            if ui
                .small_button("Quantifier")
                .on_hover_text("Q - cale les notes choisies, ou toutes, sur la grille")
                .clicked()
            {
                self.quantize(project);
            }
        });
        self.velocity_control(ui, project, track, clip);
        self.curve_control(ui, &mut project.tracks[track].clips[clip]);
        ui.separator();
        let next_id = project.next_plugin_id();
        let track = &mut project.tracks[track];
        plugins.instrument(ui, &mut track.instrument_plugin, &mut track.kit, next_id);
        let mut heard = None;
        match (&track.instrument_plugin, &mut track.kit) {
            (Some(_), _) => {}
            (None, Some(kit)) => heard = kit::editor(ui, kit, &mut self.pad, media),
            (None, None) => {
                let settings = track.instrument.get_or_insert_with(Default::default);
                instrument(ui, settings);
            }
        }
        ui.separator();
        ui.weak(HELP);
        heard
    }

    /// Où ranger des fichiers audio lâchés en `at` : la piste et, au-dessus du
    /// clavier ou de la grille, la touche. `None` si le kit n'est pas visé. Sans
    /// position connue, le kit ouvert est toujours visé.
    pub fn drop_target(&self, project: &Project, at: Option<Pos2>) -> Option<(usize, Option<u8>)> {
        let track = self.track(project)?;
        let shown = &project.tracks[track];
        if shown.kit.is_none() || shown.instrument_plugin.is_some() {
            return None;
        }
        let Some(at) = at else {
            return Some((track, None));
        };
        if !self.area?.contains(at) {
            return None;
        }
        let key = self
            .rows
            .filter(|rows| rows.contains(at))
            .and_then(|rows| u8::try_from(self.pitch(rows, at.y)).ok());
        Some((track, key.map(|key| key.min(MAX_PITCH))))
    }

    /// Montre un son du kit.
    pub fn show_pad(&mut self, pad: usize) {
        self.pad = pad;
    }

    /// Noms des sons au début des rangées.
    fn paint_pads(&self, ui: &Ui, grid: Rect, track: &Track) {
        let Some(kit) = track
            .kit
            .as_ref()
            .filter(|_| track.instrument_plugin.is_none())
        else {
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
            ui.label("Vélocité");
            let control = DragValue::new(&mut percent)
                .range(1.0..=100.0)
                .max_decimals(0)
                .suffix(" %");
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
            ui.label("Courbe");
            let name = self.curve.map_or("Aucune".to_owned(), controller_name);
            ComboBox::from_id_salt("curve")
                .selected_text(name)
                .width(110.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.curve, None, "Aucune");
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
                .on_hover_text("Efface toute cette courbe")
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
        (track, clip): (usize, usize),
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
        if response.dragged_by(PointerButton::Middle) {
            let delta = response.drag_delta();
            self.origin = (self.origin - f64::from(delta.x) / self.scale).max(0.0);
            self.scroll -= delta.y;
        }
        self.scroll = self.scroll.clamp(0.0, max_scroll(grid));

        let content = &mut project.tracks[track].clips[clip];
        let input = ui.input(|input| Pointer {
            at: input.pointer.latest_pos(),
            primary: input.pointer.primary_pressed(),
            primary_down: input.pointer.primary_down(),
            // Un clic bref commence et finit dans la même image.
            erasing: input.pointer.secondary_down() || input.pointer.secondary_pressed(),
            free: input.modifiers.alt,
            extend: input.modifiers.command || input.modifiers.shift,
        });
        if let Some(at) = input.at {
            if response.contains_pointer() {
                if input.primary {
                    self.press(grid, content, at, &input, &map);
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
            self.apply_drag(grid, content, at, input.free, &map);
            if let Some(pitch) = self.dragged_pitch(content) {
                self.sound(track, pitch, request);
            }
        }
        if !input.primary_down
            && let Some(drag) = self.drag.take()
        {
            let notes = content.notes.as_deref().unwrap_or_default();
            if notes.get(drag.grabbed) == drag.original() {
                // Simple clic : ne garde que cette note d'un groupe.
                self.selected = [drag.grabbed].into();
            }
            // Le clip s'agrandit pour garder audible ce qui vient d'être posé.
            let touched = self.selected.iter().filter_map(|index| notes.get(*index));
            let end = touched.map(Note::end).fold(0.0, f64::max);
            content.cover(end, &map);
        }

        self.paint_grid(ui, grid, ruler, content, &map);
        self.paint_pads(ui, grid, &project.tracks[track]);
        let content = &mut project.tracks[track].clips[clip];
        self.paint_notes(ui, grid, content);
        self.marquee(ui, grid, content, &input);
        self.keyboard(ui, keys, track, request);
        if let Some(controller) = self.curve {
            self.curve_lane(ui, lane, content, controller, &input);
        }
        let ruler_response = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click());
        if ruler_response.clicked()
            && let Some(pointer) = ruler_response.interact_pointer_pos()
        {
            request.seek = Some(self.time(grid, pointer.x).max(0.0));
        }
        ui.painter_at(right).vline(
            self.x(grid, playhead),
            right.y_range(),
            Stroke::new(1.5, PLAYHEAD),
        );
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
    fn press(&mut self, grid: Rect, clip: &mut Clip, at: Pos2, input: &Pointer, map: &TempoMap) {
        let time = self.time(grid, at.x);
        let pitch = self.pitch(grid, at.y);
        let hit = self.hit(grid, clip, at);
        let shift = clip.start - clip.offset;
        let Some(notes) = &mut clip.notes else {
            return;
        };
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
                notes.push(Note {
                    start: (start - shift).max(0.0),
                    length: end - start,
                    pitch: pitch.min(MAX_PITCH),
                    velocity: self.velocity,
                });
                (notes.len() - 1, DragKind::Move)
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

    fn apply_drag(&mut self, grid: Rect, clip: &mut Clip, at: Pos2, free: bool, map: &TempoMap) {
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
                        // Borné juste au-dessus.
                        note.pitch = (i32::from(original.pitch) + rows) as u8;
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

    /// Hauteur à faire entendre pendant un déplacement.
    fn dragged_pitch(&self, clip: &Clip) -> Option<u8> {
        let drag = self.drag.as_ref()?;
        let note = clip.notes.as_ref()?.get(drag.grabbed)?;
        (drag.kind == DragKind::Move).then_some(note.pitch)
    }

    fn sound(&mut self, track: usize, pitch: u8, request: &mut Request) {
        if self.sounding == Some((track, pitch)) {
            return;
        }
        self.silence(request);
        self.sounding = Some((track, pitch));
        request.commands.push(Command::PlayNote {
            track,
            pitch,
            velocity: self.velocity,
        });
    }

    fn silence(&mut self, request: &mut Request) {
        if let Some((track, pitch)) = self.sounding.take() {
            request.commands.push(Command::StopNote { track, pitch });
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

    fn paint_grid(&self, ui: &Ui, grid: Rect, ruler: Rect, clip: &Clip, map: &TempoMap) {
        let painter = ui.painter_at(grid);
        let visuals = ui.visuals();
        painter.rect_filled(grid, CornerRadius::ZERO, visuals.extreme_bg_color);
        let line = visuals.widgets.noninteractive.bg_stroke.color;
        for pitch in self.visible_pitches(grid) {
            let top = self.row_top(grid, pitch);
            if is_black(pitch) {
                let row = grid.with_min_y(top).with_max_y(top + ROW_HEIGHT);
                painter.rect_filled(row, CornerRadius::ZERO, line.gamma_multiply(0.3));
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
    fn keyboard(&mut self, ui: &Ui, keys: Rect, track: usize, request: &mut Request) {
        let painter = ui.painter_at(keys);
        for pitch in self.visible_pitches(keys) {
            let top = self.row_top(keys, pitch);
            let key = keys.with_min_y(top).with_max_y(top + ROW_HEIGHT);
            let pressed = self.sounding == Some((track, pitch));
            self.paint_key(&painter, key, pitch, pressed);
        }
        let response = ui.interact(keys, ui.scope_id().with("keys"), Sense::click_and_drag());
        if response.is_pointer_button_down_on()
            && ui.input(|input| input.pointer.primary_down())
            && let Some(at) = response.interact_pointer_pos()
            && let Ok(pitch) = u8::try_from(self.pitch(keys, at.y))
        {
            self.sound(track, pitch.min(MAX_PITCH), request);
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

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

fn wave_name(wave: Wave) -> &'static str {
    match wave {
        Wave::Sine => "Sinus",
        Wave::Triangle => "Triangle",
        Wave::Saw => "Dents de scie",
        Wave::Square => "Carré",
    }
}

fn instrument(ui: &mut Ui, settings: &mut SynthSettings) {
    ui.spacing_mut().slider_width = 70.0;
    Grid::new("synth").num_columns(2).show(ui, |ui| {
        ui.label("Onde");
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
                .custom_formatter(|value, _| format!("{:.0} %", value * 100.0))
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
        ui.label("Coupure");
        ui.add(
            Slider::new(&mut settings.cutoff_hz, CUTOFF_RANGE)
                .logarithmic(true)
                .fixed_decimals(0)
                .suffix(" Hz"),
        );
        ui.end_row();
        ui.label("Résonance");
        ui.add(percent(&mut settings.resonance));
        ui.end_row();
        ui.label("Attaque");
        ui.add(time(&mut settings.attack_ms));
        ui.end_row();
        ui.label("Déclin");
        ui.add(time(&mut settings.decay_ms));
        ui.end_row();
        ui.label("Maintien");
        ui.add(percent(&mut settings.sustain));
        ui.end_row();
        ui.label("Extinction");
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
