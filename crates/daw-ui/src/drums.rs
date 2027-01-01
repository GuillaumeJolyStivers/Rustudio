//! Boîte à rythme : un même motif montré en grille ou en cercle.

use daw_core::lang::percent_sign;
use daw_core::{lang::Text, tr, trf};
use std::f32::consts::{FRAC_PI_2, TAU};

use daw_core::synth::MAX_PITCH;
use eframe::egui::{
    Align, Align2, Button, Color32, ComboBox, CornerRadius, DragValue, FontId, Key, Layout,
    Painter, Pos2, Rect, ScrollArea, Sense, Slider, Stroke, StrokeKind, TextEdit, Ui, UiBuilder,
    pos2, vec2,
};

use crate::folders::rank_color;
use crate::kit::{Kit, key_control, key_name};
use crate::names::{Says, keep_arrows, named, region};
use crate::project::Project;
use crate::rhythm::{
    DIVISIONS, Hit, Line, MAX_LINES, MAX_PATTERNS, MAX_ROLLS, MAX_STEPS, MAX_SWING, MIN_STRENGTH,
    Pattern,
};

pub const HELP: Text = Text(
    "Clic ou glisser : poser ou retirer des frappes. Clic droit : \
     effacer. Force, Chance, Roulement : glisser vers le haut ou le bas \
     sur une frappe. Tourner : glisser pour décaler toute la ligne. \
     Allonger le clip sur la timeline répète le motif.",
    "Click or drag: add or remove hits. Right-click: erase. Strength, \
     Chance, Roll: drag up or down on a hit. Rotate: drag to shift the \
     whole line. Making the clip longer on the timeline repeats the \
     pattern.",
);

const LIST_WIDTH: f32 = 284.0;
const NAME_WIDTH: f32 = 126.0;
const HEADER_HEIGHT: f32 = 16.0;
const ROW_HEIGHT: f32 = 24.0;
const MAX_CELL_WIDTH: f32 = 56.0;
const MAX_RING: f32 = 30.0;
/// Trou au centre du cercle, en part du rayon.
const HOLE: f32 = 0.24;
/// Glissé qui fait passer une force ou une chance de 0 à 1.
const VALUE_TRAVEL: f32 = 120.0;
const ROLL_TRAVEL: f32 = 14.0;
/// Un geste rapide saute des pixels : on repasse par tous les pas.
const PAINT_STRIDE: f32 = 3.0;
const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Place,
    Strength,
    Chance,
    Roll,
    Turn,
}

impl Tool {
    const ALL: [(Self, Text, Text); 5] = [
        (
            Self::Place,
            Text("Frappes", "Hits"),
            Text("Poser ou retirer des frappes", "Add or remove hits"),
        ),
        (
            Self::Strength,
            Text("Force", "Strength"),
            Text("Glisser sur une frappe", "Drag on a hit"),
        ),
        (
            Self::Chance,
            Text::same("Chance"),
            Text(
                "Probabilité qu'une frappe soit jouée",
                "Probability that a hit is played",
            ),
        ),
        (
            Self::Roll,
            Text("Roulement", "Roll"),
            Text("Coups répartis dans un pas", "Hits spread within one step"),
        ),
        (
            Self::Turn,
            Text("Tourner", "Rotate"),
            Text(
                "Décaler toute la ligne ou l'anneau",
                "Shift the whole line or ring",
            ),
        ),
    ];
}

enum Gesture {
    /// Donne cet état aux pas traversés de la ligne.
    Paint(usize, Option<Hit>),
    /// Règle une frappe : ligne, pas, hauteur de la souris et frappe au départ.
    Value(Tool, usize, usize, f32, Hit),
    /// Décale une ligne depuis ce pas ; recalculé depuis la ligne d'avant.
    Turn(usize, f32, Line),
}

/// Où se dessine chaque pas.
#[derive(Clone, Copy)]
enum View {
    Grid {
        origin: Pos2,
        cell: f32,
        columns: usize,
    },
    Circle {
        center: Pos2,
        /// Bord de l'anneau de la première ligne.
        radius: f32,
        ring: f32,
    },
}

impl View {
    fn grid(area: Rect, lines: &[Line]) -> Self {
        let columns = lines.iter().map(Line::len).max().unwrap_or(1);
        Self::Grid {
            origin: area.min,
            cell: (area.width() / columns as f32).clamp(4.0, MAX_CELL_WIDTH),
            columns,
        }
    }

    fn circle(area: Rect, count: usize) -> Self {
        let radius = (area.size().min_elem() / 2.0 - 6.0).max(10.0);
        let ring = (radius * (1.0 - HOLE) / count.max(1) as f32).min(MAX_RING);
        Self::Circle {
            // Près des noms, même dans une large fenêtre.
            center: pos2(area.left() + radius + 6.0, area.center().y),
            radius,
            ring,
        }
    }

    /// Ligne sous ce point.
    fn line_at(self, at: Pos2, count: usize) -> Option<usize> {
        let place = match self {
            Self::Grid {
                origin,
                cell,
                columns,
            } => {
                let across = (at.x - origin.x) / cell;
                if !(0.0..columns as f32).contains(&across) {
                    return None;
                }
                (at.y - origin.y) / ROW_HEIGHT
            }
            Self::Circle {
                center,
                radius,
                ring,
            } => (radius - center.distance(at)) / ring,
        };
        (place >= 0.0)
            .then_some(place as usize)
            .filter(|line| *line < count)
    }

    /// Place de ce point le long d'une ligne de `length` pas, comptée en pas.
    fn along(self, at: Pos2, length: usize) -> f32 {
        match self {
            Self::Grid {
                origin,
                cell,
                columns,
            } => ((at.x - origin.x) / cell).clamp(0.0, columns as f32 - 0.01),
            Self::Circle { center, .. } => {
                let turn = ((at - center).angle() + FRAC_PI_2).rem_euclid(TAU) / TAU;
                turn * length as f32
            }
        }
    }

    fn step_at(self, at: Pos2, length: usize) -> usize {
        // La grille répète en pâle les lignes courtes : leurs copies agissent aussi.
        self.along(at, length) as usize % length
    }

    /// Remplit une part de ligne, de `from` à `to` pas, sur `height` de son épaisseur.
    fn fill(self, painter: &Painter, line: &Span, height: f32, color: Color32) {
        match self {
            Self::Grid { origin, cell, .. } => {
                let bottom = origin.y + (line.index + 1) as f32 * ROW_HEIGHT - 1.5;
                let rect = Rect::from_min_max(
                    pos2(
                        origin.x + line.from * cell + 1.0,
                        bottom - height * (ROW_HEIGHT - 3.0),
                    ),
                    pos2(origin.x + line.to * cell - 1.0, bottom),
                );
                painter.rect_filled(rect, CornerRadius::same(2), color);
            }
            Self::Circle {
                center,
                radius,
                ring,
            } => {
                let middle = radius - (line.index as f32 + 0.5) * ring;
                let gap = 1.0 / middle;
                let angle = |step: f32| step / line.length as f32 * TAU - FRAC_PI_2;
                let (from, to) = (angle(line.from) + gap, angle(line.to) - gap);
                let count = ((to - from) * middle / 4.0).ceil().max(1.0) as usize;
                let points = (0..=count).map(|index| {
                    let angle = from + (to - from) * index as f32 / count as f32;
                    center + vec2(angle.cos(), angle.sin()) * middle
                });
                let stroke = Stroke::new((ring - 2.0).max(1.0) * height, color);
                painter.line(points.collect(), stroke);
            }
        }
    }

    /// Aiguille d'une ligne : `at` en pas depuis son début.
    fn needle(self, painter: &Painter, index: usize, at: f32, length: usize) {
        match self {
            Self::Grid { origin, cell, .. } => {
                let corner = pos2(
                    origin.x + at.floor() * cell,
                    origin.y + index as f32 * ROW_HEIGHT,
                );
                painter.rect_stroke(
                    Rect::from_min_size(corner, vec2(cell, ROW_HEIGHT)).shrink(0.5),
                    CornerRadius::same(3),
                    Stroke::new(1.5, PLAYHEAD),
                    StrokeKind::Inside,
                );
            }
            Self::Circle {
                center,
                radius,
                ring,
            } => {
                let angle = at / length as f32 * TAU - FRAC_PI_2;
                let direction = vec2(angle.cos(), angle.sin());
                let outer = radius - index as f32 * ring;
                painter.line_segment(
                    [
                        center + direction * outer,
                        center + direction * (outer - ring),
                    ],
                    Stroke::new(2.5, PLAYHEAD),
                );
            }
        }
    }
}

/// Part d'une ligne, en pas.
struct Span {
    index: usize,
    length: usize,
    from: f32,
    to: f32,
}

pub struct Drums {
    circle: bool,
    tool: Tool,
    /// Ligne choisie.
    line: usize,
    /// Pas choisi au clavier.
    step: usize,
    /// Les pas prendront le focus dès qu'ils seront dessinés.
    pub focus: bool,
    gesture: Option<Gesture>,
    /// Souris à l'image précédente, pendant un geste.
    last: Pos2,
    /// Lignes de la dernière image, et leur touche.
    rows: Vec<(Rect, u8)>,
}

impl Default for Drums {
    fn default() -> Self {
        Self {
            circle: false,
            tool: Tool::Place,
            line: 0,
            step: 0,
            focus: false,
            gesture: None,
            last: Pos2::ZERO,
            rows: Vec::new(),
        }
    }
}

impl Drums {
    /// Touche de la ligne sous ce point.
    pub fn key_at(&self, at: Pos2) -> Option<u8> {
        let mut rows = self.rows.iter();
        rows.find(|(rect, _)| rect.contains(at))
            .map(|(_, key)| *key)
    }

    /// Réglages du motif et de son clip. Renvoie le clip à ouvrir, s'il change.
    pub fn controls(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        (track, clip): (usize, usize),
    ) -> Option<u64> {
        let shown = &project.tracks[track].clips[clip];
        let (clip_id, link) = (shown.id, shown.pattern?);
        let start = shown.start;
        self.pattern_choice(ui, project, (track, clip));
        let content = &mut project.tracks[track];
        let kit = content.kit.as_ref().filter(|_| !content.is_external());
        let mut patterns = content.patterns.iter_mut();
        // Un motif supprimé ne se règle plus.
        let pattern = patterns.find(|pattern| pattern.id == link)?;
        ui.horizontal(|ui| {
            ui.label(tr!("Vue", "View"));
            ui.selectable_value(&mut self.circle, false, tr!("Grille", "Grid"));
            ui.selectable_value(&mut self.circle, true, tr!("Cercle", "Circle"));
        });
        ui.horizontal_wrapped(|ui| {
            for (tool, name, help) in Tool::ALL {
                ui.selectable_value(&mut self.tool, tool, name.get())
                    .on_hover_text(help.get());
            }
        });
        ui.horizontal(|ui| {
            ui.label(tr!("Pas", "Step"));
            let mut names = DIVISIONS.iter();
            let name = names.find(|(division, _)| *division == pattern.division);
            ComboBox::from_id_salt("division")
                .selected_text(name.map_or("", |(_, name)| name.get()))
                .width(90.0)
                .show_ui(ui, |ui| {
                    for (division, name) in DIVISIONS {
                        ui.selectable_value(&mut pattern.division, division, name.get());
                    }
                });
        });
        ui.horizontal(|ui| {
            let swings = pattern.swings();
            swing_slider(ui, &mut pattern.swing, swings);
        });
        if pattern.has_chance()
            && ui
                .button(tr!("Autre tirage", "Another draw"))
                .on_hover_text(tr!(
                    "Rejoue les dés des frappes incertaines, partout où passe ce motif",
                    "Rolls the dice again for uncertain hits, everywhere this pattern plays"
                ))
                .clicked()
        {
            pattern.seed = pattern.seed.wrapping_add(1);
        }
        if let Some(line) = pattern.lines.get_mut(self.line) {
            line_sound(ui, line, kit);
        }
        ui.separator();
        let bar = {
            let map = project.tempo_map();
            map.section(map.quarters(start)).signature.bar()
        };
        let pattern = project.tracks[track].pattern(link)?;
        let cycle = pattern.cycle_bars(bar);
        self.clip_controls(ui, project, clip_id, cycle)
    }

    /// Longueur du clip, et clip suivant.
    fn clip_controls(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        clip: u64,
        cycle: Option<usize>,
    ) -> Option<u64> {
        let (track, index) = project.find(clip)?;
        let shown = &project.tracks[track].clips[index];
        let (end, length, link) = (shown.end(), shown.length, shown.pattern?);
        let bars = project.bars(shown);
        ui.horizontal(|ui| {
            ui.label("Clip");
            let mut wanted = bars;
            let drag = DragValue::new(&mut wanted).range(1..=999).speed(0.05);
            let changed = ui
                .add(drag.suffix(if bars > 1 {
                    tr!(" mesures", " bars")
                } else {
                    tr!(" mesure", " bar")
                }))
                .on_hover_text(tr!(
                    "Longueur du clip : le motif s'y répète",
                    "Length of the clip: the pattern repeats in it"
                ))
                .changed();
            if changed && wanted != bars {
                project.set_bars(clip, wanted);
            }
            match cycle {
                Some(cycle) => {
                    if ui
                        .add_enabled(
                            cycle != bars,
                            Button::new(trf!("Cycle : {cycle}", "Cycle: {cycle}")).small(),
                        )
                        .on_hover_text(tr!(
                            "Mesures avant que toutes les lignes repartent ensemble : donne cette \
                             longueur au clip",
                            "Bars before all the lines start together again: gives the clip this \
                             length"
                        ))
                        .clicked()
                    {
                        project.set_bars(clip, cycle);
                    }
                }
                None => {
                    ui.weak(tr!("Cycle très long", "Very long cycle"))
                        .on_hover_text(tr!(
                            "Les lignes ne repartent pas ensemble avant 64 mesures : le motif \
                             s'arrête où finit le clip",
                            "The lines do not start together again before 64 bars: the pattern \
                             stops where the clip ends"
                        ));
                }
            }
        });
        let mut opened = None;
        ui.horizontal(|ui| {
            let free = project.is_free_after(clip);
            if ui
                .add_enabled(free, Button::new(tr!("Poser à la suite", "Add after")))
                .on_hover_text(tr!(
                    "Un autre clip de ce motif, juste après celui-ci",
                    "Another clip of this pattern, right after this one"
                ))
                .on_disabled_hover_text(tr!(
                    "Un clip occupe déjà la suite",
                    "A clip is already there"
                ))
                .clicked()
            {
                opened = project.add_pattern_clip(track, link, end, length);
            }
            if ui
                .button(tr!("En notes", "To notes"))
                .on_hover_text(tr!(
                    "Détache ce clip du motif, pour retoucher ses notes une à une",
                    "Detaches this clip from the pattern, to edit its notes one by one"
                ))
                .clicked()
                && let Some(clip) = project.clip_mut(clip)
            {
                clip.pattern = None;
            }
        });
        opened
    }

    /// Motif joué par le clip, et motifs de la piste.
    fn pattern_choice(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        (track, clip): (usize, usize),
    ) {
        let track = &mut project.tracks[track];
        let Some(mut link) = track.clips[clip].pattern else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label(tr!("Motif", "Pattern"));
            let shown = track.pattern(link).map_or("", |p| p.name.as_str());
            let list = ComboBox::from_id_salt("pattern")
                .selected_text(shown)
                .width(60.0)
                .truncate()
                .show_ui(ui, |ui| {
                    for pattern in &track.patterns {
                        ui.selectable_value(&mut link, pattern.id, &pattern.name);
                    }
                });
            named(&list.response, tr!("Motif", "Pattern"));
            if let Some(pattern) = track.patterns.iter_mut().find(|p| p.id == link) {
                ui.add(TextEdit::singleline(&mut pattern.name).desired_width(80.0))
                    .on_hover_text(tr!("Nom du motif", "Name of the pattern"));
            }
        });
        let mut added = None;
        ui.horizontal(|ui| {
            let has_room = track.patterns.len() < MAX_PATTERNS;
            if ui
                .add_enabled(has_room, Button::new(tr!("Nouveau", "New")).small())
                .on_hover_text(tr!(
                    "Un motif vide pour ce clip ; les autres clips gardent le leur",
                    "An empty pattern for this clip; the other clips keep theirs"
                ))
                .clicked()
            {
                let mut pattern = Pattern::new(track.pattern_name(), track.kit.as_ref());
                if let Some(known) = track.pattern(link) {
                    // Mêmes sons, sans les frappes.
                    pattern.division = known.division;
                    pattern.swing = known.swing;
                    pattern.lines.clone_from(&known.lines);
                    pattern.lines.iter_mut().for_each(Line::clear);
                }
                added = Some(pattern);
            }
            if ui
                .add_enabled(has_room, Button::new(tr!("Variante", "Variation")).small())
                .on_hover_text(tr!(
                    "Une copie du motif pour ce clip, à changer sans toucher l'autre",
                    "A copy of the pattern for this clip, to change without touching the other"
                ))
                .clicked()
            {
                let name = track.pattern_name();
                added = track.pattern(link).map(|pattern| pattern.copied(name));
            }
            if ui
                .small_button(tr!("Supprimer", "Delete"))
                .on_hover_text(tr!(
                    "Les clips de ce motif gardent leurs notes",
                    "Clips of this pattern keep their notes"
                ))
                .clicked()
            {
                track.patterns.retain(|pattern| pattern.id != link);
            }
        });
        if let Some(pattern) = added {
            link = pattern.id;
            track.patterns.push(pattern);
        }
        track.clips[clip].pattern = Some(link);
    }

    /// Dessine le motif du clip. Renvoie la touche à faire entendre tant que le bouton
    /// de la souris est tenu.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        project: &mut Project,
        (track, clip): (usize, usize),
        playhead: f64,
    ) -> Option<u8> {
        self.rows.clear();
        let map = project.tempo_map();
        let track = &mut project.tracks[track];
        let clip = &track.clips[clip];
        let kit = track.kit.as_ref().filter(|_| !track.is_external());
        let mut patterns = track.patterns.iter_mut();
        let pattern = patterns.find(|pattern| Some(pattern.id) == clip.pattern)?;
        // Pas joués depuis le début du motif, si la tête de lecture est dans le clip.
        let elapsed = (clip.start..clip.end()).contains(&playhead).then(|| {
            let origin = map.quarters(clip.start - clip.offset);
            (map.quarters(playhead) - origin).max(0.0) * f64::from(pattern.division)
        });
        let area = area.shrink2(vec2(6.0, 2.0));
        let circle = self.circle;
        let height = HEADER_HEIGHT + (pattern.lines.len() + 1) as f32 * ROW_HEIGHT;
        let mut heard = None;
        let scrolled = if circle {
            area.with_max_x(area.left() + LIST_WIDTH)
        } else {
            area
        };
        ui.scope_builder(UiBuilder::new().max_rect(scrolled), |ui| {
            ScrollArea::vertical().id_salt("lines").show(ui, |ui| {
                let size = vec2(ui.available_width(), height);
                let (content, _) = ui.allocate_exact_size(size, Sense::hover());
                heard = self.list(ui, content, pattern, kit);
                if !circle {
                    let cells = content
                        .with_min_x(content.left() + LIST_WIDTH)
                        .with_min_y(content.top() + HEADER_HEIGHT);
                    let view = View::grid(cells, &pattern.lines);
                    heard = self.steps(ui, cells, view, pattern, elapsed).or(heard);
                }
            });
        });
        if circle {
            let area = area.with_min_x(area.left() + LIST_WIDTH);
            let view = View::circle(area, pattern.lines.len());
            heard = self.steps(ui, area, view, pattern, elapsed).or(heard);
        }
        heard
    }

    /// Noms des sons, nombres de pas et de frappes. Renvoie la touche écoutée.
    fn list(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        pattern: &mut Pattern,
        kit: Option<&Kit>,
    ) -> Option<u8> {
        let mut heard = None;
        let mut removed = None;
        let title = |x: f32, text: &str| {
            ui.painter().text(
                area.min + vec2(x, 0.0),
                Align2::LEFT_TOP,
                text,
                FontId::proportional(10.0),
                ui.visuals().weak_text_color(),
            );
        };
        title(14.0, tr!("Son", "Sound"));
        title(NAME_WIDTH + 24.0, tr!("Pas", "Steps"));
        title(NAME_WIDTH + 64.0, tr!("Frappes", "Hits"));
        let row = |index: usize| {
            let top = area.top() + HEADER_HEIGHT + index as f32 * ROW_HEIGHT;
            let corner = pos2(area.left(), top);
            Rect::from_min_size(corner, vec2(LIST_WIDTH - 8.0, ROW_HEIGHT))
        };
        let in_row = |rect: Rect| {
            let layout = Layout::left_to_right(Align::Center);
            UiBuilder::new()
                .id_salt(rect.top() as i32 - area.top() as i32)
                .max_rect(rect)
                .layout(layout)
        };
        let names = line_names(&pattern.lines, kit);
        for ((index, line), name) in pattern.lines.iter_mut().enumerate().zip(names) {
            let rect = row(index);
            self.rows.push((rect.with_max_x(area.right()), line.key));
            ui.scope_builder(in_row(rect), |ui| {
                let (chip, _) = ui.allocate_exact_size(vec2(6.0, 14.0), Sense::hover());
                ui.painter()
                    .rect_filled(chip, CornerRadius::same(2), line_color(index));
                let name = Button::selectable(self.line == index, name);
                let size = vec2(NAME_WIDTH, ROW_HEIGHT - 6.0);
                let name = ui
                    .add_sized(size, name.truncate())
                    .on_hover_text(key_name(line.key));
                if name.is_pointer_button_down_on() {
                    self.line = index;
                    heard = Some(line.key);
                }
                let mut length = line.len();
                let drag = DragValue::new(&mut length).range(1..=MAX_STEPS).speed(0.1);
                if ui
                    .add_sized(vec2(34.0, 18.0), drag)
                    .on_hover_text(tr!(
                        "Pas avant que cette ligne recommence",
                        "Steps before this line starts again"
                    ))
                    .changed()
                {
                    line.resize(length);
                }
                let mut count = line.count();
                let drag = DragValue::new(&mut count).range(0..=line.len()).speed(0.05);
                if ui
                    .add_sized(vec2(34.0, 18.0), drag)
                    .on_hover_text(tr!(
                        "Répartit ce nombre de frappes le plus régulièrement possible",
                        "Spreads this number of hits as evenly as possible"
                    ))
                    .changed()
                {
                    line.spread(count);
                }
                if ui
                    .small_button("×")
                    .says(tr!("Retirer cette ligne", "Remove this line"))
                    .clicked()
                {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            pattern.lines.remove(index);
            self.gesture = None;
        }
        ui.scope_builder(in_row(row(pattern.lines.len())), |ui| {
            ui.add_enabled_ui(pattern.lines.len() < MAX_LINES, |ui| match kit {
                Some(kit) => {
                    ui.menu_button(tr!("Ajouter un son", "Add a sound"), |ui| {
                        ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            if let Some(key) = sound_menu(ui, kit, None) {
                                pattern.lines.push(Line::new(key));
                                ui.close();
                            }
                        });
                    });
                }
                None => {
                    if ui.button(tr!("Ajouter une ligne", "Add a line")).clicked() {
                        let last = pattern.lines.last().map_or(36, |line| line.key + 1);
                        pattern.lines.push(Line::new(last.min(MAX_PITCH)));
                    }
                }
            });
        });
        self.line = self.line.min(pattern.lines.len().saturating_sub(1));
        heard
    }

    /// Pas du motif : gestes, puis dessin.
    fn steps(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        view: View,
        pattern: &mut Pattern,
        elapsed: Option<f64>,
    ) -> Option<u8> {
        let response = ui.interact(area, ui.scope_id().with("steps"), Sense::click_and_drag());
        let count = pattern.lines.len();
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        let typing = response.has_focus() && ui.is_enabled() && count > 0;
        let mut heard = None;
        if typing {
            keep_arrows(&response);
            heard = self.step_keys(ui, &mut pattern.lines);
        }
        region(
            &response,
            tr!("Pas du motif", "Steps of the pattern"),
            &self.spoken(pattern),
        );
        let (at, origin, primary, secondary, down) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.latest_pos(),
                pointer.press_origin(),
                pointer.primary_pressed(),
                pointer.secondary_pressed(),
                pointer.any_down(),
            )
        });
        if (primary || secondary) && ui.is_enabled() && response.contains_pointer() {
            // Un geste vif a pu déjà quitter le pas où il commence.
            let start = origin.or(at);
            if let Some(start) = start
                && let Some(index) = view.line_at(start, count)
            {
                self.line = index;
                self.last = start;
                self.gesture = self.begin(view, start, &pattern.lines[index], secondary);
            }
        }
        if let (Some(gesture), Some(at)) = (&self.gesture, at) {
            heard = follow(gesture, view, (self.last, at), &mut pattern.lines);
            self.last = at;
        }
        let painter = ui.painter_at(area);
        self.paint(ui, &painter, view, pattern);
        if typing && let Some(line) = pattern.lines.get(self.line) {
            let from = self.step as f32;
            let place = Span {
                index: self.line,
                length: line.len(),
                from,
                to: from + 1.0,
            };
            let color = ui.visuals().strong_text_color();
            view.fill(&painter, &place, 0.15, color);
        }
        if let Some(elapsed) = elapsed {
            for (index, line) in pattern.lines.iter().enumerate() {
                let place = (elapsed % line.len() as f64) as f32;
                view.needle(&painter, index, place, line.len());
            }
        }
        self.paint_value(ui, view, &pattern.lines, at.filter(|_| response.hovered()));
        if !down {
            self.gesture = None;
        }
        heard
    }

    /// Flèches : pas et ligne. Entrée pose ou retire une frappe.
    fn step_keys(&mut self, ui: &Ui, lines: &mut [Line]) -> Option<u8> {
        let (across, down, enter) = ui.input(|input| {
            let pressed = |key| input.num_presses(key) as isize;
            (
                pressed(Key::ArrowRight) - pressed(Key::ArrowLeft),
                pressed(Key::ArrowDown) - pressed(Key::ArrowUp),
                input.key_pressed(Key::Enter),
            )
        });
        self.line = self.line.saturating_add_signed(down).min(lines.len() - 1);
        let line = &mut lines[self.line];
        self.step = self.step.saturating_add_signed(across).min(line.len() - 1);
        if !enter {
            return None;
        }
        let empty = line.steps()[self.step].is_none();
        line.steps_mut()[self.step] = empty.then(Hit::default);
        empty.then_some(line.key)
    }

    fn spoken(&self, pattern: &Pattern) -> String {
        let Some(line) = pattern.lines.get(self.line) else {
            return String::new();
        };
        let (rank, step, count) = (self.line + 1, self.step + 1, line.len());
        let played = match line.steps().get(self.step) {
            Some(Some(_)) => tr!("joué", "played"),
            _ => tr!("vide", "empty"),
        };
        trf!(
            "Ligne {rank}, pas {step} sur {count}, {played}",
            "Line {rank}, step {step} of {count}, {played}"
        )
    }

    fn begin(&self, view: View, at: Pos2, line: &Line, erase: bool) -> Option<Gesture> {
        let index = self.line;
        let step = view.step_at(at, line.len());
        let hit = line.steps()[step];
        Some(match self.tool {
            _ if erase => Gesture::Paint(index, None),
            Tool::Place if hit.is_some() => Gesture::Paint(index, None),
            Tool::Place => Gesture::Paint(index, Some(Hit::default())),
            Tool::Turn => Gesture::Turn(index, view.along(at, line.len()), line.clone()),
            tool => Gesture::Value(tool, index, step, at.y, hit?),
        })
    }

    fn paint(&self, ui: &Ui, painter: &Painter, view: View, pattern: &Pattern) {
        let visuals = ui.visuals();
        let empty = visuals.widgets.noninteractive.bg_stroke.color;
        let columns = match view {
            View::Grid { columns, .. } => Some(columns),
            View::Circle { .. } => None,
        };
        for (index, line) in pattern.lines.iter().enumerate() {
            let length = line.len();
            let color = line_color(index);
            for place in 0..columns.unwrap_or(length) {
                // Au-delà de sa longueur, la ligne recommence.
                let faded = if place >= length { 0.35 } else { 1.0 };
                let on_beat = (place % length).is_multiple_of(usize::from(pattern.division));
                let shade = if on_beat { 0.9 } else { 0.5 };
                let span = |from: f32, to: f32| Span {
                    index,
                    length,
                    from: place as f32 + from,
                    to: place as f32 + to,
                };
                view.fill(
                    painter,
                    &span(0.0, 1.0),
                    1.0,
                    empty.gamma_multiply(shade * faded),
                );
                if let Some(hit) = line.steps()[place % length] {
                    let color = color.gamma_multiply((0.3 + 0.7 * hit.chance) * faded);
                    let rolls = f32::from(hit.rolls);
                    for roll in 0..hit.rolls {
                        let from = f32::from(roll) / rolls;
                        let part = span(from, from + 1.0 / rolls);
                        view.fill(painter, &part, 0.2 + 0.8 * hit.strength, color);
                    }
                }
            }
        }
    }

    /// Valeur de la frappe réglée, ou survolée, près de la souris.
    fn paint_value(&self, ui: &Ui, view: View, lines: &[Line], at: Option<Pos2>) {
        let target = match (&self.gesture, at) {
            (Some(Gesture::Value(_, line, step, ..)), _) => Some((*line, *step)),
            (None, Some(at)) => view.line_at(at, lines.len()).map(|line| {
                let length = lines[line].len();
                (line, view.step_at(at, length))
            }),
            _ => None,
        };
        let hit = target.and_then(|(line, step)| *lines.get(line)?.steps().get(step)?);
        let (Some(hit), Some(at)) = (hit, ui.input(|input| input.pointer.latest_pos())) else {
            return;
        };
        let text = match self.tool {
            Tool::Strength => trf!("Force {:.0} %", "Strength {:.0}%"; hit.strength * 100.0),
            Tool::Chance => trf!("Chance {:.0} %", "Chance {:.0}%"; hit.chance * 100.0),
            Tool::Roll => trf!("{} coup(s)", "{} hit(s)"; hit.rolls),
            Tool::Place | Tool::Turn => return,
        };
        let visuals = ui.visuals();
        let painter = ui.ctx().debug_painter();
        let font = FontId::proportional(12.0);
        let text = painter.layout_no_wrap(text, font, visuals.strong_text_color());
        let corner = at + vec2(14.0, -8.0 - text.size().y);
        let frame = Rect::from_min_size(corner, text.size()).expand(4.0);
        painter.rect_filled(frame, CornerRadius::same(3), visuals.window_fill);
        painter.galley(corner, text, visuals.strong_text_color());
    }
}

/// Applique un geste, de la place précédente de la souris à la nouvelle. Renvoie la
/// touche à faire entendre.
fn follow(
    gesture: &Gesture,
    view: View,
    (from, at): (Pos2, Pos2),
    lines: &mut [Line],
) -> Option<u8> {
    match gesture {
        Gesture::Paint(index, hit) => {
            let line = lines.get_mut(*index)?;
            let length = line.len();
            let count = (from.distance(at) / PAINT_STRIDE).ceil().max(1.0) as usize;
            for part in 0..=count {
                let point = from.lerp(at, part as f32 / count as f32);
                let step = &mut line.steps_mut()[view.step_at(point, length)];
                // Une frappe déjà là garde ses réglages.
                if hit.is_none() || step.is_none() {
                    *step = *hit;
                }
            }
            hit.map(|_| line.key)
        }
        Gesture::Value(tool, index, step, y, original) => {
            let line = lines.get_mut(*index)?;
            let hit = line.steps_mut().get_mut(*step)?.as_mut()?;
            let up = y - at.y;
            let share = |value: f32| (value + up / VALUE_TRAVEL).clamp(MIN_STRENGTH, 1.0);
            match tool {
                Tool::Chance => hit.chance = share(original.chance),
                Tool::Roll => {
                    let rolls = f32::from(original.rolls) + (up / ROLL_TRAVEL).round();
                    hit.rolls = rolls.clamp(1.0, f32::from(MAX_ROLLS)) as u8;
                }
                _ => hit.strength = share(original.strength),
            }
            Some(line.key)
        }
        Gesture::Turn(index, start, original) => {
            let line = lines.get_mut(*index)?;
            let moved = view.along(at, original.len()) - start;
            line.clone_from(original);
            line.turn(moved.round() as isize);
            None
        }
    }
}

fn line_color(index: usize) -> Color32 {
    rank_color(index)
}

fn line_name(key: u8, kit: Option<&Kit>) -> String {
    let pad = kit.and_then(|kit| Some(&kit.pads[kit.pad_at(key)?]));
    pad.map_or_else(|| key_name(key), |pad| pad.sound.name())
}

/// Noms de toutes les lignes ; la touche distingue deux sons du même nom.
fn line_names(lines: &[Line], kit: Option<&Kit>) -> Vec<String> {
    let names: Vec<_> = lines.iter().map(|line| line_name(line.key, kit)).collect();
    let shared = |name: &String| names.iter().filter(|other| *other == name).count() > 1;
    let named = lines.iter().zip(&names);
    named
        .map(|(line, name)| match kit {
            Some(_) if shared(name) => format!("{name} {}", key_name(line.key)),
            _ => name.clone(),
        })
        .collect()
}

/// Sons du kit, dans l'ordre des touches. Renvoie la touche cliquée.
fn sound_menu(ui: &mut Ui, kit: &Kit, shown: Option<u8>) -> Option<u8> {
    let mut pads: Vec<_> = kit.pads.iter().collect();
    pads.sort_by_key(|pad| pad.low);
    let mut chosen = None;
    for pad in pads {
        let name = format!("{}  {}", key_name(pad.low), pad.sound.name());
        let current = shown.is_some_and(|key| pad.holds(key));
        if ui.selectable_label(current, name).clicked() {
            chosen = Some(pad.low);
        }
    }
    chosen
}

/// Son joué par la ligne choisie.
fn line_sound(ui: &mut Ui, line: &mut Line, kit: Option<&Kit>) {
    ui.horizontal(|ui| {
        ui.label(tr!("Ligne", "Line"));
        let Some(kit) = kit else {
            ui.add(key_control(&mut line.key, 0..=MAX_PITCH))
                .on_hover_text(tr!(
                    "Touche jouée par la ligne choisie",
                    "Key played by the selected line"
                ));
            return;
        };
        let list = ComboBox::from_id_salt("sound")
            .selected_text(line_name(line.key, Some(kit)))
            .width(140.0)
            .truncate()
            .show_ui(ui, |ui| {
                if let Some(key) = sound_menu(ui, kit, Some(line.key)) {
                    line.key = key;
                }
            })
            .response
            .on_hover_text(tr!(
                "Son joué par la ligne choisie",
                "Sound played by the selected line"
            ));
        named(&list, tr!("Son de la ligne", "Sound of the line"));
    });
}

/// Swing d'un motif ou de la quantification, en pas de retard.
pub fn swing_slider(ui: &mut Ui, swing: &mut f32, enabled: bool) {
    ui.spacing_mut().slider_width = 80.0;
    ui.label("Swing");
    // Comme sur les machines : part du couple donnée au premier pas.
    let mut percent = 50.0 + *swing * 50.0;
    let slider = Slider::new(&mut percent, 50.0..=50.0 + MAX_SWING * 50.0)
        .fixed_decimals(0)
        .suffix(percent_sign());
    let slider = ui.add_enabled(enabled, slider).on_hover_text(tr!(
        "Retarde un pas sur deux : 50 % droit, 67 % ternaire",
        "Delays every other step: 50% straight, 67% triplet feel"
    ));
    if slider.changed() {
        *swing = (percent - 50.0) / 50.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput};

    const AREA: Rect = Rect {
        min: pos2(0.0, 0.0),
        max: pos2(900.0, 320.0),
    };

    /// Vraie boîte à rythme dans un contexte egui sans fenêtre : le motif neuf d'une
    /// piste de batterie, huit lignes de seize pas.
    struct Harness {
        ctx: Context,
        drums: Drums,
        project: Project,
        clock: f64,
        heard: Vec<u8>,
    }

    impl Harness {
        fn new(circle: bool) -> Self {
            let mut project = Project::default();
            project.add_rhythm_track(0.0).unwrap();
            let mut harness = Self {
                ctx: Context::default(),
                drums: Drums {
                    circle,
                    ..Default::default()
                },
                project,
                clock: 0.0,
                heard: Vec::new(),
            };
            harness.frame(Vec::new());
            harness
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.clock += 0.1;
            let input = RawInput {
                screen_rect: Some(AREA),
                time: Some(self.clock),
                events,
                ..Default::default()
            };
            let mut heard = None;
            self.ctx
                .run_ui(input, |ui| {
                    let project = &mut self.project;
                    heard = self.drums.show(ui, AREA, project, (0, 0), 0.3).or(heard);
                })
                .drop_without_applying_deltas();
            self.heard.extend(heard);
        }

        fn lines(&self) -> &[Line] {
            &self.project.tracks[0].patterns[0].lines
        }

        /// Milieu d'un pas à l'écran.
        fn at(&self, line: usize, step: usize) -> Pos2 {
            let area = AREA.shrink2(vec2(6.0, 2.0));
            let area = area.with_min_x(area.left() + LIST_WIDTH);
            let length = self.lines()[line].len() as f32;
            let place = step as f32 + 0.5;
            if self.drums.circle {
                let View::Circle {
                    center,
                    radius,
                    ring,
                } = View::circle(area, self.lines().len())
                else {
                    unreachable!();
                };
                let angle = place / length * TAU - FRAC_PI_2;
                let away = radius - (line as f32 + 0.5) * ring;
                center + vec2(angle.cos(), angle.sin()) * away
            } else {
                let rect = self.drums.rows[line].0;
                let cells = area.with_min_y(self.drums.rows[0].0.top());
                let View::Grid { cell, .. } = View::grid(cells, self.lines()) else {
                    unreachable!();
                };
                pos2(area.left() + place * cell, rect.center().y)
            }
        }

        fn stroke(&mut self, button: PointerButton, from: Pos2, to: Pos2) {
            let press = |pos, pressed| Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![press(from, true)]);
            for step in 1..=4 {
                let at = from.lerp(to, step as f32 / 4.0);
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.frame(vec![press(to, false)]);
        }

        fn click(&mut self, line: usize, step: usize) {
            let at = self.at(line, step);
            self.stroke(PointerButton::Primary, at, at);
        }

        fn hits(&self, line: usize) -> Vec<usize> {
            let steps = self.lines()[line].steps().iter().enumerate();
            steps.filter(|(_, s)| s.is_some()).map(|(i, _)| i).collect()
        }
    }

    #[test]
    fn both_views_edit_the_same_steps() {
        for circle in [false, true] {
            let mut harness = Harness::new(circle);
            for step in [0, 4, 8, 12] {
                harness.click(0, step);
            }
            harness.click(7, 15);
            assert_eq!(harness.hits(0), [0, 4, 8, 12], "cercle : {circle}");
            assert_eq!(harness.hits(7), [15]);
            assert!(harness.heard.contains(&36) && harness.heard.contains(&56));
            // L'autre vue montre les mêmes : un second clic les y retire.
            harness.drums.circle = !circle;
            harness.frame(Vec::new());
            harness.click(0, 4);
            assert_eq!(harness.hits(0), [0, 8, 12]);
            // D'un geste, sur toute une ligne et rien que sur elle.
            let (from, to) = (harness.at(3, 2), harness.at(3, 5));
            harness.stroke(PointerButton::Primary, from, to);
            assert_eq!(harness.hits(3), [2, 3, 4, 5]);
            harness.stroke(PointerButton::Secondary, to, harness.at(3, 4));
            assert_eq!(harness.hits(3), [2, 3]);
            assert_eq!(harness.hits(4), [0_usize; 0]);
        }
    }

    #[test]
    fn values_are_dragged_and_lines_turn() {
        for circle in [false, true] {
            let mut harness = Harness::new(circle);
            harness.click(1, 4);
            harness.click(1, 12);
            let at = harness.at(1, 4);
            for (tool, by) in [
                (Tool::Strength, 60.0),
                (Tool::Chance, 30.0),
                (Tool::Roll, -28.0),
            ] {
                harness.drums.tool = tool;
                harness.stroke(PointerButton::Primary, at, at + vec2(0.0, by));
            }
            let hit = harness.lines()[1].steps()[4].unwrap();
            assert!((hit.strength - 0.3).abs() < 1.0e-3, "{hit:?}");
            assert!((hit.chance - 0.75).abs() < 1.0e-3, "{hit:?}");
            assert_eq!(hit.rolls, 3);
            // Régler un pas vide n'y pose rien.
            harness.click(1, 6);
            assert_eq!(harness.hits(1), [4, 12]);
            harness.drums.tool = Tool::Turn;
            let (from, to) = (harness.at(1, 14), harness.at(1, 1));
            harness.stroke(PointerButton::Primary, from, to);
            // Le cercle passe par le haut ; la grille revient en arrière.
            assert_eq!(harness.hits(1), [7, 15], "cercle : {circle}");
            assert_eq!(harness.lines()[1].steps()[7], Some(hit));
        }
    }

    #[test]
    fn lines_with_the_same_sound_show_their_key() {
        let lines = [36, 45, 48].map(Line::new);
        let names = line_names(&lines, Some(&Kit::drums()));
        assert_eq!(names, ["Grosse caisse", "Tom La1", "Tom Do2"]);
    }

    #[test]
    fn copies_of_a_short_line_edit_the_line() {
        let mut harness = Harness::new(false);
        harness.project.tracks[0].patterns[0].lines[2].resize(5);
        harness.frame(Vec::new());
        harness.click(2, 11);
        assert_eq!(harness.hits(2), [1]);
        assert_eq!(harness.drums.key_at(harness.at(2, 0)), Some(39));
    }
}
