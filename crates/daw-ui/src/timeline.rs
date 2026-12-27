//! Timeline multipiste : règle, couloirs, clips, tête de lecture. Modifie
//! directement le projet ; l'annulation et le moteur suivent d'eux-mêmes.

use eframe::egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Mesh, Painter, Rect, ScrollArea, Sense,
    Shape, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};

use crate::media::{LoadedAudio, Media, file_name};
use crate::peak_meter::PeakMeter;
use crate::project::{Clip, MIN_CLIP_SECONDS, Project};
use crate::strip;

const STRIP_WIDTH: f32 = 230.0;
const RULER_HEIGHT: f32 = 24.0;
const LANE_HEIGHT: f32 = 96.0;
const CLIP_HEADER: f32 = 16.0;
/// Largeur de la zone de rognage à chaque bord d'un clip.
const EDGE_WIDTH: f32 = 7.0;

const BEATS_PER_BAR: f64 = 4.0;
/// Écart minimal entre deux traits de la règle, en pixels.
const MIN_BEAT_SPACING: f64 = 14.0;
const MIN_LABEL_SPACING: f64 = 56.0;

const MIN_SCALE: f64 = 1.0;
const MAX_SCALE: f64 = 20_000.0;
const MIN_FIT_SECONDS: f64 = 8.0;

const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);
const CLIP_COLORS: [Color32; 6] = [
    Color32::from_rgb(70, 130, 180),
    Color32::from_rgb(95, 150, 95),
    Color32::from_rgb(170, 115, 70),
    Color32::from_rgb(140, 100, 165),
    Color32::from_rgb(60, 145, 145),
    Color32::from_rgb(175, 90, 115),
];

/// Transport tel que la timeline doit le montrer.
#[derive(Clone, Copy)]
pub struct Playback {
    pub playing: bool,
    /// En secondes.
    pub playhead: f64,
}

#[derive(Clone, Copy, PartialEq)]
enum DragKind {
    Move,
    TrimStart,
    TrimEnd,
}

struct ClipDrag {
    kind: DragKind,
    /// Le clip avant le geste : tout est recalculé depuis lui.
    original: Clip,
    /// Instant attrapé par la souris.
    grabbed: f64,
}

/// Zoom, défilement et geste en cours.
pub struct Timeline {
    /// Pixels par seconde.
    scale: f64,
    /// Instant au bord gauche, en secondes.
    origin: f64,
    /// Largeur des couloirs à l'image précédente.
    width: f64,
    playhead_was_visible: bool,
    drag: Option<ClipDrag>,
    /// Haut de la première piste à l'image précédente, défilement compris.
    rows_top: f32,
    pub selected: Option<u64>,
}

impl Timeline {
    pub fn new() -> Self {
        Self {
            scale: 60.0,
            origin: 0.0,
            width: 600.0,
            playhead_was_visible: true,
            drag: None,
            rows_top: 0.0,
            selected: None,
        }
    }

    /// Cadre la vue sur `duration` secondes.
    pub fn fit(&mut self, duration: f64) {
        self.origin = 0.0;
        self.scale =
            (self.width * 0.95 / duration.max(MIN_FIT_SECONDS)).clamp(MIN_SCALE, MAX_SCALE);
    }

    /// Zoome autour du centre de la vue.
    pub fn zoom(&mut self, factor: f64) {
        self.zoom_around(factor, self.width / 2.0);
    }

    /// Zoome en gardant immobile l'instant situé à `anchor` pixels du bord.
    fn zoom_around(&mut self, factor: f64, anchor: f64) {
        let time = self.origin + anchor / self.scale;
        self.scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        self.origin = (time - anchor / self.scale).max(0.0);
    }

    fn pan(&mut self, pixels: f64) {
        self.origin = (self.origin - pixels / self.scale).max(0.0);
    }

    fn x(&self, lane: Rect, time: f64) -> f32 {
        lane.left() + ((time - self.origin) * self.scale) as f32
    }

    /// Peut être négatif à gauche du début.
    fn raw_time(&self, lane: Rect, x: f32) -> f64 {
        self.origin + f64::from(x - lane.left()) / self.scale
    }

    fn time(&self, lane: Rect, x: f32) -> f64 {
        self.raw_time(lane, x).max(0.0)
    }

    /// Tourne la page quand la tête de lecture sort à droite, mais laisse
    /// l'utilisateur regarder ailleurs s'il a défilé.
    fn follow(&mut self, playback: Playback) {
        let position = (playback.playhead - self.origin) * self.scale;
        if playback.playing && self.playhead_was_visible && position > self.width {
            self.origin = (playback.playhead - self.width * 0.05 / self.scale).max(0.0);
        }
        let position = (playback.playhead - self.origin) * self.scale;
        self.playhead_was_visible = (0.0..=self.width).contains(&position);
    }

    /// Dessine la timeline et renvoie la position demandée pour la lecture.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        media: &Media,
        meters: &[PeakMeter],
        playback: Playback,
    ) -> Option<f64> {
        let mut seek = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        let area = ui.available_rect_before_wrap();
        let mut lanes = area;
        lanes.set_left(area.left() + STRIP_WIDTH);
        self.width = f64::from(lanes.width().max(1.0));
        self.navigate(ui, lanes);
        self.follow(playback);
        self.apply_drag(ui, lanes, project, media);

        let (row, _) = ui.allocate_exact_size(vec2(area.width(), RULER_HEIGHT), Sense::hover());
        let ruler = row.with_min_x(lanes.left());
        let ruler_response =
            ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        // Au clic ou au relâchement : un seul saut par geste.
        if (ruler_response.clicked() || ruler_response.drag_stopped())
            && let Some(pointer) = ruler_response.interact_pointer_pos()
        {
            seek = Some(self.time(ruler, pointer.x));
        }
        let beats = self.visible_beats(project.tempo);
        self.paint_ruler(ui, ruler, &beats);

        let mut removed = None;
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.rows_top = ui.cursor().top();
                for index in 0..project.tracks.len() {
                    let (row, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), LANE_HEIGHT),
                        Sense::hover(),
                    );
                    let split = row.left() + STRIP_WIDTH;
                    let builder = UiBuilder::new()
                        .id_salt(("strip", index))
                        .max_rect(row.with_max_x(split).shrink2(vec2(6.0, 5.0)));
                    // `new_child` n'alloue rien : la place est déjà réservée.
                    let track = &mut project.tracks[index];
                    if strip::show(&mut ui.new_child(builder), track, &meters[index]) {
                        removed = Some(index);
                    }
                    let lane = row.with_min_x(split);
                    seek = self.lane(ui, lane, index, project, media, &beats).or(seek);
                    let line = ui.visuals().widgets.noninteractive.bg_stroke;
                    ui.painter().hline(row.x_range(), row.bottom(), line);
                }
            });
        if let Some(index) = removed {
            project.tracks.remove(index);
        }

        // Au-dessus de tout le reste.
        let playhead = if ruler_response.dragged() {
            ruler_response
                .interact_pointer_pos()
                .map_or(playback.playhead, |pointer| self.time(ruler, pointer.x))
        } else {
            playback.playhead
        };
        let visible = area.with_min_x(lanes.left());
        ui.painter_at(visible).vline(
            self.x(lanes, playhead),
            visible.y_range(),
            Stroke::new(1.5, PLAYHEAD),
        );
        seek
    }

    /// Applique le geste en cours. Aimanté aux temps, sauf avec Alt.
    fn apply_drag(&mut self, ui: &Ui, lanes: Rect, project: &mut Project, media: &Media) {
        let Some(drag) = &self.drag else {
            return;
        };
        let (pointer, free, down) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.modifiers.alt,
                input.pointer.primary_down(),
            )
        });
        let original = &drag.original;
        let tempo = project.tempo;
        if let (Some(pointer), Some(clip)) = (pointer, project.clip_mut(original.id)) {
            let moved = self.raw_time(lanes, pointer.x) - drag.grabbed;
            let place = |time: f64| {
                if free {
                    time
                } else {
                    snap_to_beat(time, tempo)
                }
            };
            match drag.kind {
                DragKind::Move => {
                    clip.start = place(original.start + moved).max(0.0);
                    let row = ((pointer.y - self.rows_top) / LANE_HEIGHT).max(0.0) as usize;
                    let row = row.min(project.tracks.len() - 1);
                    project.move_to_track(original.id, row);
                }
                DragKind::TrimStart => {
                    // Sans dépasser le début du fichier ni celui de la timeline.
                    let earliest = (original.start - original.offset).max(0.0);
                    let latest = original.end() - MIN_CLIP_SECONDS;
                    let start = place(original.start + moved).max(earliest).min(latest);
                    clip.start = start;
                    clip.offset = original.offset + (start - original.start);
                    clip.length = original.end() - start;
                }
                DragKind::TrimEnd => {
                    let available = media
                        .get(&original.source)
                        .map_or(original.length, |audio| audio.duration() - original.offset);
                    let end = place(original.end() + moved);
                    clip.length = (end - original.start).min(available).max(MIN_CLIP_SECONDS);
                }
            }
        }
        if !down {
            self.drag = None;
        }
    }

    /// Ctrl + molette : zoom. Maj + molette ou pavé tactile : défilement.
    fn navigate(&mut self, ui: &Ui, lanes: Rect) {
        let (pointer, zoom, scroll) = ui.input(|input| {
            (
                input.pointer.hover_pos(),
                input.zoom_delta(),
                input.smooth_scroll_delta().x,
            )
        });
        let Some(pointer) = pointer.filter(|pointer| lanes.contains(*pointer)) else {
            return;
        };
        if zoom != 1.0 {
            self.zoom_around(f64::from(zoom), f64::from(pointer.x - lanes.left()));
        }
        if scroll != 0.0 {
            self.pan(f64::from(scroll));
        }
    }

    /// Dessine un couloir et ses clips.
    fn lane(
        &mut self,
        ui: &Ui,
        lane: Rect,
        index: usize,
        project: &Project,
        media: &Media,
        beats: &[Beat],
    ) -> Option<f64> {
        let mut seek = None;
        // Le fond avant les clips : egui donne la priorité au dernier déclaré.
        let background = ui.interact(
            lane,
            ui.scope_id().with(("lane", index)),
            Sense::click_and_drag(),
        );
        if background.dragged() {
            self.pan(f64::from(background.drag_delta().x));
        }
        if background.clicked()
            && let Some(pointer) = background.interact_pointer_pos()
        {
            self.selected = None;
            seek = Some(self.time(lane, pointer.x));
        }

        let painter = ui.painter_at(lane);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.rect_filled(lane, CornerRadius::ZERO, ui.visuals().extreme_bg_color);
        for beat in beats {
            let color = if beat.is_bar {
                line.color
            } else {
                line.color.gamma_multiply(0.4)
            };
            painter.vline(self.x(lane, beat.time), lane.y_range(), (1.0, color));
        }

        let track = &project.tracks[index];
        let color = if track.muted {
            Color32::from_gray(110)
        } else {
            CLIP_COLORS[index % CLIP_COLORS.len()]
        };
        for clip in &track.clips {
            let rect = Rect::from_x_y_ranges(
                self.x(lane, clip.start)..=self.x(lane, clip.end()),
                lane.top() + 4.0..=lane.bottom() - 4.0,
            );
            if rect.intersects(lane) {
                seek = self.interact_clip(ui, lane, rect, clip).or(seek);
                self.paint_clip(ui, &painter, lane, rect, clip, media, color);
            }
        }
        seek
    }

    /// Sélection, saut et début de déplacement ou de rognage.
    fn interact_clip(&mut self, ui: &Ui, lane: Rect, rect: Rect, clip: &Clip) -> Option<f64> {
        let mut hit = rect.intersect(lane);
        // Un clip très court reste attrapable.
        hit.set_width(hit.width().max(6.0));
        let mut response = ui.interact(
            hit,
            ui.scope_id().with(("clip", clip.id)),
            Sense::click_and_drag(),
        );
        let kind_at = |x: f32| {
            if rect.width() < 3.0 * EDGE_WIDTH {
                DragKind::Move
            } else if x - rect.left() <= EDGE_WIDTH {
                DragKind::TrimStart
            } else if rect.right() - x <= EDGE_WIDTH {
                DragKind::TrimEnd
            } else {
                DragKind::Move
            }
        };
        if let Some(pointer) = response.hover_pos() {
            response = response.on_hover_cursor(match kind_at(pointer.x) {
                DragKind::Move => CursorIcon::Grab,
                _ => CursorIcon::ResizeHorizontal,
            });
        }
        if response.drag_started()
            && let Some(origin) = ui.input(|input| input.pointer.press_origin())
        {
            self.selected = Some(clip.id);
            self.drag = Some(ClipDrag {
                kind: kind_at(origin.x),
                original: clip.clone(),
                grabbed: self.raw_time(lane, origin.x),
            });
        }
        if response.clicked() {
            self.selected = Some(clip.id);
            return response
                .interact_pointer_pos()
                .map(|pointer| self.time(lane, pointer.x));
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_clip(
        &self,
        ui: &Ui,
        painter: &Painter,
        lane: Rect,
        rect: Rect,
        clip: &Clip,
        media: &Media,
        color: Color32,
    ) {
        let outline = if self.selected == Some(clip.id) {
            Stroke::new(2.0, ui.visuals().strong_text_color())
        } else {
            Stroke::new(1.0, color)
        };
        painter.rect(
            rect,
            CornerRadius::same(4),
            color.gamma_multiply(0.35),
            outline,
            StrokeKind::Inside,
        );
        let mut label = file_name(&clip.source);
        let mut label_color = ui.visuals().strong_text_color();
        let audio = media.get(&clip.source);
        if audio.is_none() {
            if media.has_failed(&clip.source) {
                label.push_str(" (illisible ou introuvable)");
                label_color = ui.visuals().error_fg_color;
            } else {
                label.push_str(" (chargement…)");
            }
        }
        painter
            .with_clip_rect(rect.intersect(lane).shrink(2.0))
            .text(
                pos2(rect.left().max(lane.left()) + 6.0, rect.top() + 2.0),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(11.0),
                label_color,
            );
        if let Some(audio) = audio {
            // Où commencerait le fichier s'il n'était pas rogné.
            let file_start = clip.start - clip.offset;
            self.paint_waveform(painter, lane, rect, audio, file_start, color);
        }
    }

    /// Une barre par pixel visible, dans un seul maillage.
    fn paint_waveform(
        &self,
        painter: &Painter,
        lane: Rect,
        clip: Rect,
        audio: &LoadedAudio,
        start: f64,
        color: Color32,
    ) {
        let body = clip.with_min_y(clip.top() + CLIP_HEADER).shrink(2.0);
        let visible = body.intersect(lane);
        if !visible.is_positive() {
            return;
        }
        let rate = f64::from(audio.sample_rate);
        let frame_at = |x: f32| {
            ((self.origin + f64::from(x - lane.left()) / self.scale - start) * rate) as usize
        };
        let y = |sample: f32| body.center().y - sample.clamp(-1.0, 1.0) * body.height() / 2.0;

        let mut mesh = Mesh::default();
        for column in visible.left().floor() as i32..visible.right().ceil() as i32 {
            let x = column as f32;
            let from = frame_at(x);
            let to = frame_at(x + 1.0).max(from + 1);
            if let Some(extent) = audio.waveform.extent(&audio.clip, from..to) {
                let (top, bottom) = (y(extent.max), y(extent.min));
                let bar = Rect::from_x_y_ranges(x..=x + 1.0, top..=bottom.max(top + 1.0));
                mesh.add_colored_rect(bar, color);
            }
        }
        painter.with_clip_rect(visible).add(Shape::mesh(mesh));
    }

    fn visible_beats(&self, tempo: f32) -> Vec<Beat> {
        let beat = 60.0 / f64::from(tempo);
        let mut step = 1.0;
        while step * beat * self.scale < MIN_BEAT_SPACING {
            // 1 temps, 1 mesure, puis 2, 4, 8 mesures…
            step *= if step < BEATS_PER_BAR {
                BEATS_PER_BAR
            } else {
                2.0
            };
        }
        let first = (self.origin / beat / step).floor() as u64;
        let last = ((self.origin + self.width / self.scale) / beat / step).ceil() as u64;
        (first..=last)
            .map(|index| {
                let position = index as f64 * step;
                Beat {
                    time: position * beat,
                    is_bar: position % BEATS_PER_BAR == 0.0,
                    bar: (position / BEATS_PER_BAR) as u64 + 1,
                }
            })
            .collect()
    }

    fn paint_ruler(&self, ui: &Ui, ruler: Rect, beats: &[Beat]) {
        let painter = ui.painter_at(ruler);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.rect_filled(ruler, CornerRadius::ZERO, ui.visuals().faint_bg_color);
        let mut next_label = f32::NEG_INFINITY;
        for beat in beats {
            let x = self.x(ruler, beat.time);
            let height = if beat.is_bar { 10.0 } else { 5.0 };
            painter.vline(x, ruler.bottom() - height..=ruler.bottom(), line);
            if beat.is_bar && x >= next_label {
                painter.text(
                    pos2(x + 3.0, ruler.top() + 2.0),
                    Align2::LEFT_TOP,
                    beat.bar,
                    FontId::proportional(11.0),
                    ui.visuals().text_color(),
                );
                next_label = x + MIN_LABEL_SPACING as f32;
            }
        }
        ui.painter().hline(ruler.x_range(), ruler.bottom(), line);
    }
}

struct Beat {
    time: f64,
    is_bar: bool,
    bar: u64,
}

fn snap_to_beat(time: f64, tempo: f32) -> f64 {
    let beat = 60.0 / f64::from(tempo);
    ((time / beat).round() * beat).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    use crate::project::tests::{clip, project};
    use daw_core::AudioClip;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    const STOPPED: Playback = Playback {
        playing: false,
        playhead: 0.0,
    };

    /// Vraie timeline dans un contexte egui sans fenêtre : 100 px/s, 120 BPM (un
    /// temps = 0,5 s), deux pistes avec chacune un clip couvrant ses 2 s d'audio.
    struct Harness {
        ctx: Context,
        timeline: Timeline,
        project: Project,
        media: Media,
        meters: Vec<PeakMeter>,
        lanes: Rect,
        clock: f64,
    }

    impl Harness {
        fn new() -> Self {
            let mut media = Media::default();
            let audio = LoadedAudio::new(AudioClip::mono(vec![0.5; 96_000]), 48_000);
            media.insert(Path::new("clip.wav"), audio);
            let mut harness = Self {
                ctx: Context::default(),
                timeline: Timeline::new(),
                project: project(vec![vec![clip(1, 0.0, 2.0)], vec![clip(2, 0.0, 2.0)]]),
                media,
                meters: vec![
                    PeakMeter::new(Instant::now()),
                    PeakMeter::new(Instant::now()),
                ],
                lanes: Rect::NOTHING,
                clock: 0.0,
            };
            harness.timeline.scale = 100.0;
            harness.frame(Vec::new(), Modifiers::NONE);
            harness.frame(Vec::new(), Modifiers::NONE);
            harness
        }

        fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) -> Option<f64> {
            events.insert(0, Event::ModifiersChanged(modifiers));
            self.clock += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1_000.0, 500.0))),
                time: Some(self.clock),
                events,
                ..Default::default()
            };
            let mut seek = None;
            let output = self.ctx.run_ui(input, |ui| {
                self.lanes = ui.available_rect_before_wrap();
                self.lanes.min += vec2(STRIP_WIDTH, RULER_HEIGHT);
                let shown =
                    self.timeline
                        .show(ui, &mut self.project, &self.media, &self.meters, STOPPED);
                seek = shown.or(seek);
            });
            output.drop_without_applying_deltas();
            seek
        }

        /// Appuie en `from`, glisse jusqu'à `to` en plusieurs images, relâche.
        /// Points en secondes et en pixels depuis le haut des pistes. Renvoie les
        /// sauts demandés.
        fn gesture(&mut self, from: (f32, f32), to: (f32, f32), modifiers: Modifiers) -> Vec<f64> {
            let at = |(seconds, y): (f32, f32)| self.lanes.min + vec2(seconds * 100.0, y);
            let (from, to) = (at(from), at(to));
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            };
            let mut frames = vec![vec![Event::PointerMoved(from)], vec![button(from, true)]];
            if from != to {
                frames.extend((1..=10).map(|step| {
                    let position = from + (to - from) * (step as f32 / 10.0);
                    vec![Event::PointerMoved(position)]
                }));
            }
            frames.extend([vec![button(to, false)], Vec::new()]);
            frames
                .into_iter()
                .filter_map(|events| self.frame(events, modifiers))
                .collect()
        }

        fn clip(&self, id: u64) -> (usize, &Clip) {
            let (track, index) = self.project.find(id).unwrap();
            (track, &self.project.tracks[track].clips[index])
        }
    }

    fn close(value: f64, expected: f64) {
        assert!((value - expected).abs() < 1.0e-3, "{value} != {expected}");
    }

    #[test]
    fn the_ruler_seeks_once_per_gesture() {
        let mut harness = Harness::new();
        let seeks = harness.gesture((3.0, -10.0), (3.0, -10.0), Modifiers::NONE);
        assert_eq!(seeks.len(), 1);
        close(seeks[0], 3.0);
        let seeks = harness.gesture((3.0, -10.0), (5.0, -10.0), Modifiers::NONE);
        assert_eq!(seeks.len(), 1);
        close(seeks[0], 5.0);
    }

    #[test]
    fn clicking_selects_and_seeks_without_editing() {
        let mut harness = Harness::new();
        let before = harness.project.clone();
        let seeks = harness.gesture((1.2, 50.0), (1.2, 50.0), Modifiers::NONE);
        close(seeks[0], 1.2);
        assert_eq!(harness.timeline.selected, Some(1));
        harness.gesture((4.0, 50.0), (4.0, 50.0), Modifiers::NONE);
        assert_eq!(harness.timeline.selected, None);
        assert_eq!(harness.project, before);
    }

    #[test]
    fn dragging_snaps_to_beats_unless_alt_is_held() {
        let mut harness = Harness::new();
        // Tout en bas du deuxième clip : échoue si les couloirs se chevauchent.
        let y = LANE_HEIGHT * 2.0 - 6.0;
        assert!(
            harness
                .gesture((1.0, y), (2.4, y), Modifiers::NONE)
                .is_empty()
        );
        close(harness.clip(2).1.start, 1.5);
        assert_eq!(harness.clip(1).1.start, 0.0);
        assert_eq!(harness.timeline.selected, Some(2));

        harness.gesture((2.0, y), (2.23, y), Modifiers::ALT);
        close(harness.clip(2).1.start, 1.73);
        harness.gesture((2.0, y), (0.0, y), Modifiers::NONE);
        assert_eq!(harness.clip(2).1.start, 0.0);
    }

    #[test]
    fn a_clip_can_change_track() {
        let mut harness = Harness::new();
        harness.gesture((1.0, 50.0), (3.0, 150.0), Modifiers::NONE);
        let (track, moved) = harness.clip(1);
        assert_eq!(track, 1);
        close(moved.start, 2.0);
        // Sous la dernière piste : reste sur la dernière.
        harness.gesture((3.0, 150.0), (3.0, 400.0), Modifiers::NONE);
        assert_eq!(harness.clip(1).0, 1);
    }

    #[test]
    fn edges_trim_within_the_limits_of_the_file() {
        let mut harness = Harness::new();
        let y = 50.0;
        harness.gesture((0.02, y), (0.52, y), Modifiers::NONE);
        let trimmed = harness.clip(1).1.clone();
        close(trimmed.start, 0.5);
        close(trimmed.offset, 0.5);
        close(trimmed.length, 1.5);

        harness.gesture((1.98, y), (1.48, y), Modifiers::NONE);
        close(harness.clip(1).1.length, 1.0);
        // On retrouve le son rogné, mais rien au-delà de la fin du fichier.
        harness.gesture((1.48, y), (6.0, y), Modifiers::NONE);
        close(harness.clip(1).1.length, 1.5);
        // Le rognage du début ne peut pas inverser le clip.
        harness.gesture((0.52, y), (6.0, y), Modifiers::NONE);
        let shortest = harness.clip(1).1;
        close(shortest.length, MIN_CLIP_SECONDS);
        close(shortest.end(), 2.0);
    }

    #[test]
    fn zoom_keeps_the_anchor_in_place() {
        let mut timeline = Timeline::new();
        timeline.origin = 10.0;
        let before = timeline.origin + 200.0 / timeline.scale;
        timeline.zoom_around(3.0, 200.0);
        let after = timeline.origin + 200.0 / timeline.scale;
        assert!((before - after).abs() < 1.0e-9);
    }

    #[test]
    fn follow_turns_the_page_unless_the_user_looked_away() {
        let mut timeline = Timeline::new();
        let at = |playhead| Playback {
            playing: true,
            playhead,
        };
        timeline.follow(at(9.9));
        timeline.follow(at(10.1));
        assert!(timeline.origin > 9.0, "la vue avance");

        timeline.origin = 100.0;
        timeline.follow(at(10.2));
        timeline.follow(at(10.3));
        assert_eq!(timeline.origin, 100.0);
    }

    #[test]
    fn grid_density_stays_readable() {
        let mut timeline = Timeline::new();
        for scale in [MIN_SCALE, 10.0, 100.0, MAX_SCALE] {
            timeline.scale = scale;
            let beats = timeline.visible_beats(400.0);
            assert!(beats.len() < 100, "{} traits à {scale}", beats.len());
            let gap = (beats[1].time - beats[0].time) * scale;
            assert!(gap >= MIN_BEAT_SPACING);
        }
    }
}
