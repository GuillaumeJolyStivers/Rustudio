//! Timeline multipiste : règle, couloirs, clips, tête de lecture. Modifie
//! directement le projet ; l'annulation et le moteur suivent d'eux-mêmes.

use daw_core::{tr, trf};
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::ops::Range;

use daw_core::{GridLine, LineKind, Strip, TempoMap};
use eframe::egui::{
    Align2, Button, Color32, CornerRadius, CursorIcon, DragValue, FontId, Id, InputState, Mesh,
    Painter, PointerButton, Popup, PopupCloseBehavior, Pos2, Rect, Response, Role, ScrollArea,
    Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use crate::arrange::{self, Arrange};
use crate::automation::{self, Curves, Shown};
use crate::curve::Point;
use crate::folders::Spot;
use crate::hits::{self, HitEdit, HitSettings};
use crate::joints::Crossed;
use crate::media::Media;
use crate::names::{Says, keep_arrows, region};
use crate::peak_meter::PeakMeter;
use crate::plugins::Plugins;
use crate::project::{
    CLIP_GAIN_DB, Clip, LevelEdit, LoopRange, MIN_CLIP_SECONDS, MIN_LOOP_SECONDS, Project,
    Selection,
};
use crate::stretch::{self, StretchEdit};
use crate::strip::{self, Panel, TrackAction};
use crate::tempo;
use crate::volume;

const STRIP_WIDTH: f32 = 230.0;
/// Bande de la boucle, au-dessus des graduations.
const LOOP_HEIGHT: f32 = 14.0;
const RULER_HEIGHT: f32 = LOOP_HEIGHT + 24.0;
const MARKER_HEIGHT: f32 = 17.0;
/// Place d'un nom de repère, si le suivant est loin.
const MARKER_WIDTH: f32 = 160.0;
const MARKER: Color32 = Color32::from_rgb(80, 150, 200);
const LANE_HEIGHT: f32 = 96.0;
/// Ligne d'une prise, sous sa piste.
const TAKE_HEIGHT: f32 = 34.0;
const FROZEN: Color32 = Color32::from_rgb(120, 190, 235);
const CLIP_HEADER: f32 = 16.0;
/// Largeur de la zone de rognage à chaque bord d'un clip.
const EDGE_WIDTH: f32 = 7.0;
/// Coin en bas à droite d'un clip, à tirer pour le répéter.
const REPEAT_SIZE: f32 = 16.0;
/// Marge au-dessus et au-dessous d'une courbe.
const CURVE_MARGIN: f32 = 10.0;
/// Distance à laquelle la souris attrape un point.
const POINT_REACH: f32 = 9.0;

/// Repère d'un point d'ancrage, en bas d'un clip.
const ANCHOR_HEIGHT: f32 = 9.0;

const MARK: Color32 = Color32::from_rgb(214, 158, 46);
/// Distance, en pixels, où un clic droit vise un changement de tempo.
const MARK_REACH: f32 = 8.0;
/// Écart minimal entre deux traits de la règle, en pixels.
const MIN_BEAT_SPACING: f64 = 14.0;
const MIN_LABEL_SPACING: f64 = 56.0;

/// Un projet de dix heures tient dans la fenêtre.
const MIN_SCALE: f64 = 0.02;
const MAX_SCALE: f64 = 20_000.0;
const MIN_FIT_SECONDS: f64 = 8.0;

const CURVE: Color32 = Color32::from_rgb(150, 85, 200);
const LOOP: Color32 = Color32::from_rgb(90, 160, 90);
const RECORDING: Color32 = Color32::from_rgb(220, 60, 60);
const PLAYHEAD: Color32 = Color32::from_rgb(235, 90, 70);
const MUTED: Color32 = Color32::from_gray(110);
/// Ligne d'un dossier, au-dessus de ses pistes ou à leur place.
const FOLDER_HEIGHT: f32 = 30.0;
/// Décalage des pistes d'un dossier.
const INDENT: f32 = 8.0;
/// Trait de couleur au bord d'une piste.
const BAND: f32 = 4.0;

/// Transport tel que la timeline doit le montrer.
#[derive(Clone, Copy)]
pub struct Playback {
    pub playing: bool,
    /// En secondes.
    pub playhead: f64,
    /// Partie que l'enregistrement en cours couvre, vide tant qu'il n'a rien gardé.
    pub recording: Option<(f64, f64)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum DragKind {
    /// Déplace toute la sélection ; les autres gestes ne touchent qu'un clip.
    Move,
    TrimStart,
    TrimEnd,
    /// Étire tout le clip au lieu de le rogner.
    Stretch,
    /// Ajoute des copies à la suite.
    Repeat,
    FadeIn,
    FadeOut,
    /// Point d'ancrage de ce rang.
    Anchor(usize),
}

/// Courbe dont un point est tenu.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Held {
    Strip(Strip),
    /// Volume dessiné sur ce clip.
    Clip(u64),
}

struct ClipDrag {
    kind: DragKind,
    /// Le clip attrapé, avant le geste : tout est recalculé depuis lui.
    original: Clip,
    /// Toute la sélection avant le geste, avec le rang des pistes.
    group: Vec<(usize, Clip)>,
    /// Instant attrapé par la souris.
    grabbed: f64,
    /// Fondu enchaîné au bord tenu.
    crossed: Option<Crossed>,
    /// Copies faites par ce geste.
    copies: Vec<u64>,
}

impl ClipDrag {
    /// Décale la sélection en bloc, sans la déformer aux limites du projet.
    /// `row` : piste visée par le clip attrapé ; `None` : la sienne.
    fn move_clips(&self, project: &mut Project, map: &TempoMap, shift: f64, row: Option<usize>) {
        let mut first = f64::INFINITY;
        let (mut top, mut bottom, mut grabbed_row) = (usize::MAX, 0, 0);
        for (track, clip) in &self.group {
            first = first.min(clip.start);
            top = top.min(*track);
            bottom = bottom.max(*track);
            if clip.id == self.original.id {
                grabbed_row = *track as isize;
            }
        }
        let highest = -(top as isize);
        let lowest = project.tracks.len() as isize - 1 - bottom as isize;
        if self.group.is_empty() || lowest < highest {
            return;
        }
        let shift = shift.max(-first);
        let row = row.map_or(grabbed_row, |row| row as isize);
        let rows = (row - grabbed_row).clamp(highest, lowest);
        // Un clip MIDI garde sa durée en temps, même sous un autre tempo.
        let from = map.quarters(self.original.start);
        let ahead = (map.quarters(self.original.start + shift) - from).max(-map.quarters(first));
        for (track, original) in &self.group {
            if let Some(clip) = project.clip_mut(original.id) {
                *clip = original.clone();
                if clip.is_midi() && !map.is_steady() {
                    clip.remap(|time| map.seconds(map.quarters(time) + ahead));
                } else {
                    clip.follow(original.start + shift, map);
                }
            }
            project.move_to_track(original.id, track.saturating_add_signed(rows));
        }
    }

    /// Rogne le clip attrapé ou règle un de ses fondus. `available` : durée du
    /// fichier après le début du clip, si elle est connue.
    fn reshape(
        &self,
        clip: &mut Clip,
        moved: f64,
        place: impl Fn(f64) -> f64,
        available: Option<f64>,
    ) {
        let original = &self.original;
        *clip = original.clone();
        match self.kind {
            DragKind::Move | DragKind::Repeat => {}
            DragKind::Anchor(rank) => clip.move_anchor(rank, place(self.grabbed + moved)),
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
                let end = place(original.end() + moved);
                clip.length = (end - original.start)
                    .min(available.unwrap_or(original.length))
                    .max(MIN_CLIP_SECONDS);
            }
            DragKind::Stretch => {
                let end = place(original.end() + moved);
                let length = (end - original.start).max(MIN_CLIP_SECONDS);
                clip.scale(length / original.length);
            }
            // Un fondu s'arrête là où commence l'autre.
            DragKind::FadeIn => {
                clip.fade_in = (original.fade_in + moved)
                    .min(original.length - original.fade_out)
                    .max(0.0);
            }
            DragKind::FadeOut => clip.fade_out = original.fade_out - moved,
        }
        clip.limit_fades();
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum LoopDragKind {
    Create,
    Move,
    Start,
    End,
}

struct LoopDrag {
    kind: LoopDragKind,
    original: LoopRange,
    grabbed: f64,
}

impl LoopDrag {
    fn apply(&self, time: f64, place: impl Fn(f64) -> f64) -> LoopRange {
        let LoopRange { start, end, .. } = self.original;
        let moved = time - self.grabbed;
        match self.kind {
            LoopDragKind::Create => {
                // Un geste plus court qu'un temps garde l'ancienne boucle.
                let range = LoopRange::between(place(self.grabbed), place(time));
                let punch = self.original.punch;
                range.map_or(self.original, |range| LoopRange {
                    punch,
                    // Tracer la région où enregistrer ne lance pas de boucle.
                    enabled: !punch || self.original.enabled,
                    ..range
                })
            }
            LoopDragKind::Move => {
                let shift = (place(start + moved) - start).max(-start);
                LoopRange {
                    start: start + shift,
                    end: end + shift,
                    ..self.original
                }
            }
            LoopDragKind::Start => LoopRange {
                start: place(start + moved).min(end - MIN_LOOP_SECONDS).max(0.0),
                ..self.original
            },
            LoopDragKind::End => LoopRange {
                end: place(end + moved).max(start + MIN_LOOP_SECONDS),
                ..self.original
            },
        }
    }
}

/// Geste sur la ligne d'une prise, pour la choisir à cet endroit.
struct Swipe {
    track: usize,
    take: usize,
    from: f64,
}

/// Ce que le menu d'un clip demande pour ses prises.
#[derive(Debug, Clone, Copy, PartialEq)]
enum TakeEdit {
    Choose(usize),
    /// Montre ou masque toutes les prises de la piste.
    Unfold,
    /// Ne garde que les prises choisies.
    Flatten,
}

/// Rectangle de sélection en cours, ancré au contenu et non à l'écran.
struct Marquee {
    time: f64,
    /// Depuis le haut de la première piste.
    y: f32,
    /// Sélection conservée (Ctrl ou Maj).
    before: Selection,
}

/// Ce que montre une ligne de la timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
enum RowKind {
    Track(usize),
    Folder(u64),
}

#[derive(Debug, Clone, Copy)]
struct Row {
    kind: RowKind,
    /// Sous `rows_top`.
    top: f32,
    height: f32,
}

impl Row {
    fn bottom(&self) -> f32 {
        self.top + self.height
    }
}

/// Où tomberait ce qu'on tire par son nom, et comment le montrer.
struct Landing {
    spot: Spot,
    /// Haut et bas de ce qu'il faut marquer ; égaux pour un trait.
    mark: (f32, f32),
}

/// Endroit de la timeline où déposer un son.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub start: f64,
    /// Piste visée ; `None` : une nouvelle.
    pub track: Option<usize>,
}

/// Zoom, défilement et geste en cours.
/// Piste ou clip choisi au clavier.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wanted {
    Track(usize),
    Clip(u64),
}

pub struct Timeline {
    /// Pixels par seconde.
    scale: f64,
    /// Instant au bord gauche, en secondes.
    origin: f64,
    /// Largeur des couloirs à l'image précédente.
    width: f64,
    playhead_was_visible: bool,
    last_playhead: f64,
    drag: Option<ClipDrag>,
    marquee: Option<Marquee>,
    loop_drag: Option<LoopDrag>,
    /// Position musicale que règle le menu de la règle, en noires.
    mark: f64,
    /// Point de courbe tenu : tranche et rang.
    point_drag: Option<(Held, usize)>,
    /// Le volume se dessine sur les clips audio.
    draws_volume: bool,
    volume_edit: Option<(u64, Vec<Point>)>,
    /// Courbe montrée sur chaque tranche.
    pub curves: Curves,
    /// Haut de la première piste à l'image précédente, défilement compris.
    rows_top: f32,
    /// Lignes visibles, dans l'ordre : sans les pistes des dossiers repliés.
    rows: Vec<Row>,
    pub selected: Selection,
    /// Piste sur laquelle agit le clavier.
    track: Option<usize>,
    /// Noms de pistes et clips dessinés, qui laissent les flèches aux raccourcis.
    owned: Vec<Id>,
    /// Ce qui doit prendre le focus dès qu'il est dessiné.
    wanted: Option<Wanted>,
    /// Pistes qui recevront la prochaine prise, dans l'ordre où elles ont été armées.
    /// Une seule piste MIDI à la fois : les claviers n'en jouent qu'une.
    pub armed: Vec<usize>,
    /// Pistes dont les prises sont montrées.
    pub unfolded: BTreeSet<usize>,
    /// Canaux de la dernière entrée ouverte ; 0 si aucune.
    pub inputs: u16,
    swipe: Option<Swipe>,
    /// Prise à jouer : piste, place et rang.
    picked: Option<(usize, Range<f64>, usize)>,
    /// Clip et réglage demandé dans son menu.
    take_edit: Option<(u64, TakeEdit)>,
    /// Clip MIDI à ouvrir dans l'éditeur de notes.
    pub opened: Option<u64>,
    /// Clip audio dont on veut voir les notes chantées.
    pub sung: Option<u64>,
    /// Double-clic dans le vide : piste et instant.
    blank: Option<(usize, f64)>,
    /// Piste ou dossier tiré par son nom.
    moving: Option<RowKind>,
    /// Repère tiré, et l'écart entre la souris et lui.
    marker_drag: Option<(usize, f64)>,
    level_edit: Option<LevelEdit>,
    stretch_edit: Option<StretchEdit>,
    hit_edit: Option<(u64, HitEdit)>,
    hit_settings: HitSettings,
    /// Instant visé par le clic droit qui a ouvert le menu d'un clip.
    menu_time: f64,
    /// Clip dont faire un kit.
    pub slice: Option<u64>,
    /// Piste à geler ou à dégeler.
    pub freeze: Option<(usize, bool)>,
    pub duplicate: Option<usize>,
    /// Piste dont faire un modèle.
    pub template: Option<usize>,
    /// Opération demandée sur tout le morceau.
    pub arrange: Option<Arrange>,
    /// Nombre de mesures, dans le menu de la règle.
    bars: usize,
    /// Fondre les clips choisis avec leurs voisins.
    pub crossfade: bool,
    /// Couloirs sous la règle, à l'image précédente.
    lanes: Rect,
}

impl Timeline {
    pub fn new() -> Self {
        Self {
            scale: 60.0,
            origin: 0.0,
            width: 600.0,
            playhead_was_visible: true,
            last_playhead: 0.0,
            drag: None,
            marquee: None,
            loop_drag: None,
            mark: 0.0,
            point_drag: None,
            draws_volume: false,
            volume_edit: None,
            curves: Curves::new(),
            rows_top: 0.0,
            rows: Vec::new(),
            selected: Selection::new(),
            track: None,
            owned: Vec::new(),
            wanted: None,
            armed: Vec::new(),
            unfolded: BTreeSet::new(),
            inputs: 0,
            swipe: None,
            picked: None,
            take_edit: None,
            opened: None,
            sung: None,
            blank: None,
            moving: None,
            marker_drag: None,
            level_edit: None,
            stretch_edit: None,
            hit_edit: None,
            hit_settings: HitSettings::default(),
            menu_time: 0.0,
            slice: None,
            freeze: None,
            duplicate: None,
            template: None,
            arrange: None,
            bars: 1,
            crossfade: false,
            lanes: Rect::NOTHING,
        }
    }

    /// Vrai si ce qui a le focus est une piste ou un clip.
    pub fn owns(&self, id: Id) -> bool {
        self.owned.contains(&id)
    }

    /// Piste sur laquelle agit le clavier : la dernière touchée, ou la première.
    pub fn current(&self, project: &Project) -> Option<usize> {
        let last = project.tracks.len().checked_sub(1)?;
        Some(self.track.unwrap_or(0).min(last))
    }

    /// Passe à la piste voisine, sans entrer dans les dossiers repliés.
    pub fn step_track(&mut self, project: &Project, down: bool) {
        let shown = self.rows.iter().filter_map(|row| match row.kind {
            RowKind::Track(index) => Some(index),
            RowKind::Folder(_) => None,
        });
        let shown: Vec<_> = shown
            .filter(|index| *index < project.tracks.len())
            .collect();
        let place = self
            .track
            .and_then(|track| shown.iter().position(|shown| *shown == track));
        let place = match place {
            Some(place) if down => (place + 1).min(shown.len() - 1),
            Some(place) => place.saturating_sub(1),
            None => 0,
        };
        if let Some(track) = shown.get(place) {
            self.track = Some(*track);
            self.wanted = Some(Wanted::Track(*track));
        }
    }

    /// Choisit le clip voisin sur la piste du clavier. Renvoie son début.
    pub fn step_clip(&mut self, project: &Project, forward: bool) -> Option<f64> {
        let held = self.selected.iter().find_map(|id| project.find(*id));
        let held = held.filter(|(track, _)| self.track.is_none_or(|current| current == *track));
        let track = held.map(|(track, _)| track).or(self.current(project))?;
        let clips = &project.tracks[track].clips;
        let mut order: Vec<_> = clips.iter().map(|clip| (clip.start, clip.id)).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let held = held.map(|(track, rank)| project.tracks[track].clips[rank].id);
        let place = held.and_then(|held| order.iter().position(|(_, id)| *id == held));
        let place = match place {
            Some(place) if forward => place + 1,
            Some(place) => place.checked_sub(1)?,
            None => 0,
        };
        let (start, id) = *order.get(place)?;
        self.track = Some(track);
        self.select(id, false);
        self.wanted = Some(Wanted::Clip(id));
        self.reveal(start);
        Some(start)
    }

    /// Ramène cet instant dans la vue s'il en est sorti.
    fn reveal(&mut self, time: f64) {
        let shown = self.width / self.scale;
        if !(self.origin..self.origin + shown * 0.95).contains(&time) {
            self.origin = (time - shown * 0.1).max(0.0);
        }
    }

    /// Ouvre le clip choisi dans son éditeur.
    pub fn open_selected(&mut self, project: &Project) {
        let first = self.selected.iter().find_map(|id| project.find(*id));
        let Some((track, rank)) = first else {
            return;
        };
        let clip = &project.tracks[track].clips[rank];
        if clip.is_midi() {
            self.opened = Some(clip.id);
        } else {
            self.sung = Some(clip.id);
        }
    }

    /// Décale les clips choisis de tant de temps.
    pub fn nudge(&mut self, project: &mut Project, beats: i32) {
        let map = project.tempo_map();
        self.shift(
            project,
            |first| {
                let quarters = map.quarters(first);
                let beat = map.section(quarters).signature.beat() * f64::from(beats);
                map.seconds((quarters + beat).max(0.0)) - first
            },
            0,
        );
    }

    /// Passe les clips choisis sur la piste voisine qui les accepte.
    pub fn change_track(&mut self, project: &mut Project, down: bool) {
        self.shift(project, |_| 0.0, if down { 1 } else { -1 });
    }

    /// Comme si l'on tirait le premier clip choisi.
    fn shift(&mut self, project: &mut Project, by: impl Fn(f64) -> f64, rows: isize) {
        let group = project.selected_clips(&self.selected);
        let first = group.iter().min_by(|a, b| a.1.start.total_cmp(&b.1.start));
        let Some((track, original)) = first.cloned() else {
            return;
        };
        let id = original.id;
        let drag = ClipDrag {
            kind: DragKind::Move,
            crossed: None,
            copies: Vec::new(),
            grabbed: original.start,
            original,
            group,
        };
        let moved = by(drag.original.start);
        let row = track.checked_add_signed(rows).unwrap_or(0);
        drag.move_clips(project, &project.tempo_map(), moved, Some(row));
        if let Some((track, rank)) = project.find(id) {
            self.track = Some(track);
            self.wanted = Some(Wanted::Clip(id));
            self.reveal(project.tracks[track].clips[rank].start);
        }
    }

    /// Une piste ou un clip garde les flèches, et prend le focus si le clavier l'a choisi.
    /// Vrai s'il vient de le recevoir autrement que par la souris.
    fn take_focus(&mut self, response: &Response, kind: Wanted) -> bool {
        self.owned.push(response.id);
        if self.wanted == Some(kind) {
            self.wanted = None;
            response.request_focus();
        }
        if response.has_focus() {
            keep_arrows(response);
        }
        let clicking = response.ctx.input(|input| input.pointer.any_down());
        response.gained_focus() && !clicking
    }

    /// Attaques retenues dans les clips, de 0 à 1.
    pub fn sensitivity(&self) -> f32 {
        self.hit_settings.sensitivity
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

    /// Tourne la page quand la tête de lecture sort à droite ou revient au début
    /// d'une boucle, mais laisse l'utilisateur regarder ailleurs s'il a défilé.
    fn follow(&mut self, playback: Playback) {
        let position = (playback.playhead - self.origin) * self.scale;
        let jumped_back = playback.playhead < self.last_playhead && position < 0.0;
        self.last_playhead = playback.playhead;
        if playback.playing && self.playhead_was_visible && (position > self.width || jumped_back) {
            self.origin = (playback.playhead - self.width * 0.05 / self.scale).max(0.0);
        }
        let position = (playback.playhead - self.origin) * self.scale;
        self.playhead_was_visible = (0.0..=self.width).contains(&position);
    }

    /// Hauteur d'une piste, avec ses prises si elles sont dépliées.
    fn track_height(&self, project: &Project, index: usize) -> f32 {
        let takes = if self.unfolded.contains(&index) {
            project.tracks[index].take_count()
        } else {
            0
        };
        LANE_HEIGHT + takes as f32 * TAKE_HEIGHT
    }

    fn measure_rows(&mut self, project: &Project) {
        self.unfolded.retain(|index| {
            let track = project.tracks.get(*index);
            track.is_some_and(|track| track.has_takes())
        });
        self.rows.clear();
        let mut top = 0.0;
        let mut add = |rows: &mut Vec<Row>, kind, height| {
            rows.push(Row { kind, top, height });
            top += height;
        };
        let mut folder = None;
        for index in 0..project.tracks.len() {
            let own = project.folder_of(index);
            if let Some(own) = own.filter(|own| folder != Some(own.id)) {
                add(&mut self.rows, RowKind::Folder(own.id), FOLDER_HEIGHT);
            }
            folder = own.map(|own| own.id);
            if !own.is_some_and(|own| own.folded) {
                let height = self.track_height(project, index);
                add(&mut self.rows, RowKind::Track(index), height);
            }
        }
    }

    /// Haut d'une piste sous `rows_top` ; rien si elle est cachée.
    fn track_top(&self, index: usize) -> Option<f32> {
        let mut rows = self.rows.iter();
        let row = rows.find(|row| row.kind == RowKind::Track(index))?;
        Some(row.top)
    }

    /// Rang de la piste visible à cette hauteur, ou de la plus proche au-dessus.
    fn row_at(rows: &[Row], y: f32) -> Option<usize> {
        let place = rows.partition_point(|row| row.top <= y).max(1);
        let track = |row: &Row| match row.kind {
            RowKind::Track(index) => Some(index),
            RowKind::Folder(_) => None,
        };
        let (above, below) = rows.split_at(place.min(rows.len()));
        let above = above.iter().rev().find_map(track);
        above.or_else(|| below.iter().find_map(track))
    }

    /// Où tomberait un son lâché en `at`, au temps le plus proche sauf si `free`. `None` :
    /// hors de la timeline.
    pub fn place_at(&self, project: &Project, at: Pos2, free: bool) -> Option<Place> {
        // Le nom des pistes compte aussi : le son tombe alors au bord gauche.
        let area = self.lanes.with_min_x(self.lanes.left() - STRIP_WIDTH);
        if !area.contains(at) {
            return None;
        }
        let time = self.time(self.lanes, at.x.max(self.lanes.left()));
        let start = if free {
            time
        } else {
            project.tempo_map().snap(time, None)
        };
        let y = at.y - self.rows_top;
        let mut rows = self.rows.iter();
        let row = rows.find(|row| (row.top..row.bottom()).contains(&y));
        let track = match row.map(|row| row.kind) {
            Some(RowKind::Track(index)) => Some(index),
            _ => None,
        };
        let track = track.filter(|index| {
            let track = project.tracks.get(*index);
            track.is_some_and(|track| !track.is_midi())
        });
        Some(Place { start, track })
    }

    /// Montre où tomberait un son de `seconds`.
    pub fn paint_place(&self, ui: &Ui, place: Place, seconds: Option<f64>) {
        let painter = ui.painter_at(self.lanes);
        let row = place.track.and_then(|index| self.track_top(index));
        let end = self.rows.last().map_or(0.0, Row::bottom);
        let top = self.rows_top + row.unwrap_or(end);
        let left = self.x(self.lanes, place.start);
        let width = (seconds.unwrap_or(0.0) * self.scale) as f32;
        let size = vec2(width, LANE_HEIGHT);
        let rect = Rect::from_min_size(pos2(left, top), size).shrink2(vec2(0.0, 4.0));
        let color = ui.visuals().selection.bg_fill;
        painter.rect_filled(rect, 4, color.gamma_multiply(0.4));
        painter.vline(left, self.lanes.y_range(), Stroke::new(1.0, color));
        painter.vline(left, rect.y_range(), Stroke::new(3.0, color));
    }

    /// Arme ou désarme une piste.
    pub fn arm(&mut self, project: &Project, index: usize, armed: bool) {
        let midi = |index: &usize| project.tracks.get(*index).is_some_and(|t| t.is_midi());
        let replaced = armed && midi(&index);
        self.armed
            .retain(|other| *other != index && !(replaced && midi(other)));
        if armed {
            self.armed.push(index);
        }
    }

    /// Dessine la timeline et renvoie la position demandée pour la lecture.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut Ui,
        project: &mut Project,
        media: &Media,
        meters: &[PeakMeter],
        plugins: &Plugins,
        editing: &mut Option<Strip>,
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
        self.measure_rows(project);
        self.apply_drag(ui, lanes, project, media);
        // Annuler ou supprimer une piste a pu faire disparaître des clips.
        self.selected.retain(|id| project.find(*id).is_some());
        automation::forget_missing(&mut self.curves, project);

        if !project.markers.is_empty() {
            let size = vec2(area.width(), MARKER_HEIGHT);
            let (row, _) = ui.allocate_exact_size(size, Sense::hover());
            let bar = row.with_min_x(lanes.left());
            seek = self.edit_markers(ui, bar, project);
        }
        let (row, _) = ui.allocate_exact_size(vec2(area.width(), RULER_HEIGHT), Sense::hover());
        let header = row.with_min_x(lanes.left());
        let (loop_bar, ruler) = header.split_top_bottom_at_y(header.top() + LOOP_HEIGHT);
        self.edit_loop(ui, loop_bar, project);
        let ruler_response =
            ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
        region(&ruler_response, tr!("Règle", "Ruler"), "");
        // Au clic ou au relâchement : un seul saut par geste.
        if (ruler_response.clicked() || ruler_response.drag_stopped())
            && let Some(pointer) = ruler_response.interact_pointer_pos()
        {
            seek = Some(self.time(ruler, pointer.x));
        }
        if playback.recording.is_none() {
            if ruler_response.secondary_clicked()
                && let Some(pointer) = ruler_response.interact_pointer_pos()
            {
                self.mark = self.mark_near(ruler, pointer.x, project);
            }
            // Un clic dans le menu ne le ferme pas : on y règle des valeurs.
            Popup::context_menu(&ruler_response)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    let edit = tempo::mark_menu(ui, project, self.mark, &mut self.bars);
                    self.arrange = edit.or(self.arrange);
                });
        }
        let map = project.tempo_map();
        let beats = self.visible_beats(&map);
        self.paint_ruler(ui, ruler, &beats, project);
        self.paint_loop_bar(ui, loop_bar, project.loop_range);

        let mut chosen = None;
        let mut moved = None;
        self.owned.clear();
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.rows_top = ui.cursor().top();
                for row in self.rows.clone() {
                    let index = match row.kind {
                        RowKind::Track(index) => index,
                        RowKind::Folder(id) => {
                            seek = self.folder_row(ui, id, project, &beats).or(seek);
                            continue;
                        }
                    };
                    let Some(meter) = meters.get(index) else {
                        continue;
                    };
                    let size = vec2(ui.available_width(), row.height);
                    let (whole, _) = ui.allocate_exact_size(size, Sense::hover());
                    let aimed = match self.wanted {
                        Some(Wanted::Track(track)) => track == index,
                        Some(Wanted::Clip(id)) => project.find(id).is_some_and(|f| f.0 == index),
                        None => false,
                    };
                    if aimed {
                        ui.scroll_to_rect(whole, None);
                    }
                    if !ui.is_rect_visible(whole) {
                        continue;
                    }
                    let row = whole.with_max_y(whole.top() + LANE_HEIGHT);
                    let split = row.left() + STRIP_WIDTH;
                    let mut left = whole.left();
                    if let Some(folder) = project.folder_of(index) {
                        let band = whole.with_max_x(left + BAND);
                        ui.painter().rect_filled(band, 0, folder.color());
                        left += INDENT;
                    }
                    let band = whole.with_min_x(left).with_max_x(left + BAND);
                    ui.painter()
                        .rect_filled(band, 0, project.track_color(index));
                    let place = row.with_max_x(split).with_min_x(left + BAND);
                    let builder = UiBuilder::new()
                        .id_salt(("strip", index))
                        .max_rect(place.shrink2(vec2(6.0, 5.0)));
                    // `new_child` n'alloue rien : la place est déjà réservée.
                    let mut armed = self.armed.contains(&index);
                    let was_armed = armed;
                    let strip_ui = &mut ui.new_child(builder);
                    let mut panel = Panel {
                        plugins,
                        curves: &mut self.curves,
                        editing: &mut *editing,
                        playhead: playback.playhead,
                        inputs: self.inputs,
                        takes: project.tracks[index]
                            .has_takes()
                            .then(|| self.unfolded.contains(&index)),
                    };
                    let action =
                        strip::show(strip_ui, project, index, meter, &mut armed, &mut panel);
                    let (action, name) = action;
                    chosen = action.map(|action| (index, action)).or(chosen);
                    if let Some(name) = name {
                        if name.clicked() {
                            self.track = Some(index);
                        }
                        if self.take_focus(&name, Wanted::Track(index)) {
                            self.track = Some(index);
                        }
                    }
                    if self.track == Some(index) {
                        let line = Stroke::new(1.5, ui.visuals().selection.stroke.color);
                        ui.painter().rect_stroke(place, 3, line, StrokeKind::Inside);
                    }
                    if armed != was_armed {
                        self.arm(project, index, armed);
                    }
                    let lane = row.with_min_x(split);
                    seek = self.lane(ui, lane, index, project, media, &beats).or(seek);
                    self.curve(ui, lane, project, Strip::Track(index));
                    self.take_lanes(
                        ui,
                        whole.with_min_y(row.bottom()),
                        index,
                        project,
                        media,
                        &beats,
                    );
                    if let Some((from, to)) = playback.recording
                        && self.armed.contains(&index)
                    {
                        let take = lane
                            .shrink2(vec2(0.0, 4.0))
                            .with_min_x(self.x(lane, from))
                            .with_max_x(self.x(lane, to));
                        if take.is_positive() {
                            ui.painter_at(lane)
                                .rect_filled(take, 4, RECORDING.gamma_multiply(0.4));
                        }
                    }
                    let line = ui.visuals().widgets.noninteractive.bg_stroke;
                    ui.painter().hline(whole.x_range(), whole.bottom(), line);
                }
                moved = self.drag_row(ui, project);
                for index in 0..project.buses.len() {
                    self.mix_row(ui, project, Strip::Bus(index), &beats);
                }
                self.mix_row(ui, project, Strip::Master, &beats);
                // Le vide sous la dernière piste réagit comme un couloir.
                let below = lanes.with_min_y(ui.cursor().top());
                if below.is_positive() {
                    seek = self
                        .background(ui, below, ui.scope_id().with("below"))
                        .or(seek);
                }
            });
        let rows = lanes.with_min_y(ruler.bottom());
        self.lanes = rows;
        self.apply_marquee(ui, rows, project);
        self.apply_swipe(ui, rows, &map);
        if let Some((track, place, take)) = self.picked.take() {
            project.choose_take(track, place, take);
        }
        self.paint_loop_region(ui, rows, project.loop_range);
        for marker in &project.markers {
            let line = Stroke::new(1.0, MARKER.gamma_multiply(0.6));
            ui.painter_at(rows)
                .vline(self.x(rows, marker.time), rows.y_range(), line);
        }
        if let Some(edit) = self.level_edit.take() {
            project.edit_levels(&self.selected, edit, media);
        }
        if let Some(edit) = self.stretch_edit.take() {
            project.edit_stretch(&self.selected, edit);
        }
        if let Some((id, points)) = self.volume_edit.take()
            && let Some(clip) = project.clip_mut(id)
        {
            clip.set_volume_points(&points);
        }
        match self.hit_edit.take() {
            Some((id, HitEdit::Slice)) => self.slice = Some(id),
            Some(edit) => project.edit_hits(edit, &self.selected, self.hit_settings, media),
            None => {}
        }
        if let Some((id, edit)) = self.take_edit.take()
            && let Some((track, index)) = project.find(id)
        {
            match edit {
                TakeEdit::Choose(take) => {
                    let clip = &project.tracks[track].clips[index];
                    project.choose_take(track, clip.start..clip.end(), take);
                }
                TakeEdit::Unfold => self.toggle_takes(track),
                TakeEdit::Flatten => {
                    let clips = project.tracks.iter_mut().flat_map(|track| &mut track.clips);
                    for clip in clips.filter(|clip| self.selected.contains(&clip.id)) {
                        clip.flatten();
                    }
                }
            }
        }
        if let Some((track, time)) = self.blank.take() {
            // Une mesure, celle où l'on a cliqué.
            let start = map.bar_before(time);
            let length = map.bars_later(start, 1) - start;
            // Dans la marge d'un clip, c'est lui qu'on visait.
            let mut clips = project.tracks[track].clips.iter();
            let aimed = clips.find(|clip| (clip.start..clip.end()).contains(&time));
            self.opened = match aimed.map(|clip| clip.id) {
                Some(clip) => Some(clip),
                None => project.add_midi_clip(track, start, length).or(self.opened),
            };
        }
        match chosen {
            Some((index, TrackAction::Remove)) => {
                project.remove_track(index);
                self.renumber(editing, |track| match track.cmp(&index) {
                    Ordering::Less => Some(track),
                    Ordering::Equal => None,
                    Ordering::Greater => Some(track - 1),
                });
            }
            Some((index, TrackAction::Grab)) => self.moving = Some(RowKind::Track(index)),
            Some((index, action @ (TrackAction::MoveUp | TrackAction::MoveDown))) => {
                let spot = project.next_spot(index, action == TrackAction::MoveUp);
                moved = spot.map(|spot| (RowKind::Track(index), spot));
            }
            Some((index, TrackAction::Duplicate)) => self.duplicate = Some(index),
            Some((index, TrackAction::Template)) => self.template = Some(index),
            Some((index, TrackAction::Color(color))) => project.tracks[index].color = color,
            Some((index, TrackAction::NewFolder)) => {
                let tracks = project.tracks.iter().enumerate();
                let chosen = tracks.filter(|(_, track)| {
                    let mut clips = track.clips.iter();
                    clips.any(|clip| self.selected.contains(&clip.id))
                });
                let mut chosen: Vec<_> = chosen.map(|(index, _)| index).collect();
                if !chosen.contains(&index) {
                    chosen = vec![index];
                }
                let name = trf!("Dossier {}", "Folder {}"; project.folders.len() + 1);
                let (_, moves) = project.add_folder(name, &chosen);
                self.renumber(editing, |track| Some(moves.rank(track)));
            }
            Some((index, TrackAction::IntoFolder(id))) => {
                let before = project.members(id).end;
                let folder = Some(id);
                moved = Some((RowKind::Track(index), Spot { before, folder }));
            }
            Some((index, TrackAction::LeaveFolder)) => {
                let folder = project.folder_of(index).map(|folder| folder.id);
                let before = folder.map_or(index, |id| project.members(id).end);
                let folder = None;
                moved = Some((RowKind::Track(index), Spot { before, folder }));
            }
            Some((index, TrackAction::Freeze)) => self.freeze = Some((index, true)),
            Some((index, TrackAction::Thaw)) => self.freeze = Some((index, false)),
            Some((index, TrackAction::Takes)) => self.toggle_takes(index),
            None => {}
        }
        if let Some((kind, spot)) = moved {
            let moves = match kind {
                RowKind::Track(index) => project.place_track(index, spot),
                RowKind::Folder(id) => project.place_folder(id, spot.before),
            };
            self.renumber(editing, |track| Some(moves.rank(track)));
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

    /// À appeler après l'ajout d'une piste avant d'autres.
    pub fn track_added(&mut self, editing: &mut Option<Strip>, index: usize) {
        self.renumber(editing, |track| Some(track + usize::from(track >= index)));
    }

    /// Garde sur la même piste ce qui la désigne par son rang, après un changement.
    pub fn renumber(&mut self, editing: &mut Option<Strip>, new: impl Fn(usize) -> Option<usize>) {
        let strip = |strip| match strip {
            Strip::Track(track) => new(track).map(Strip::Track),
            other @ (Strip::Bus(_) | Strip::Master) => Some(other),
        };
        let curves = std::mem::take(&mut self.curves);
        let curves = curves.into_iter();
        self.curves = curves
            .filter_map(|(old, shown)| Some((strip(old)?, shown)))
            .collect();
        *editing = editing.and_then(strip);
        self.armed = self.armed.iter().copied().filter_map(&new).collect();
        self.unfolded = self.unfolded.iter().copied().filter_map(&new).collect();
        self.track = self.track.and_then(&new);
    }

    fn toggle_takes(&mut self, track: usize) {
        if !self.unfolded.remove(&track) {
            self.unfolded.insert(track);
        }
    }

    /// Ligne d'un dossier : son nom, son muet, son solo, et ses clips en réduction.
    fn folder_row(
        &mut self,
        ui: &mut Ui,
        id: u64,
        project: &mut Project,
        beats: &[GridLine],
    ) -> Option<f64> {
        let size = vec2(ui.available_width(), FOLDER_HEIGHT);
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        let members = project.members(id);
        if !ui.is_rect_visible(row) {
            return None;
        }
        let split = row.left() + STRIP_WIDTH;
        let folder = project.folder_mut(id)?;
        let color = folder.color();
        let (folded, muted) = (folder.folded, folder.muted);
        let head = row.with_max_x(split);
        ui.painter()
            .rect_filled(head, 0, color.gamma_multiply(0.25));
        ui.painter()
            .rect_filled(row.with_max_x(row.left() + BAND), 0, color);

        let arrow = head
            .with_min_x(head.left() + BAND)
            .with_max_x(head.left() + 24.0);
        let response = ui.interact(arrow, ui.scope_id().with(("fold", id)), Sense::click());
        response.widget_info(|| {
            let what = if folded {
                tr!("Déplier le dossier", "Unfold the folder")
            } else {
                tr!("Replier le dossier", "Fold the folder")
            };
            WidgetInfo::labeled(Role::Button, true, what)
        });
        let center = arrow.center();
        let corner = |x: f32, y: f32| center + if folded { vec2(y, x) } else { vec2(x, y) };
        let shape = vec![corner(-5.0, -3.0), corner(5.0, -3.0), corner(0.0, 4.0)];
        let ink = ui.style().interact(&response).text_color();
        ui.painter()
            .add(Shape::convex_polygon(shape, ink, Stroke::NONE));
        let hint = if folded {
            tr!("Montrer ses pistes", "Show its tracks")
        } else {
            tr!("Cacher ses pistes", "Hide its tracks")
        };
        if response.on_hover_text(hint).clicked() {
            folder.folded = !folded;
        }

        let mut dissolved = false;
        let mut fold_all = None;
        let place = head.with_min_x(arrow.right()).shrink2(vec2(6.0, 5.0));
        let builder = UiBuilder::new().id_salt(("folder", id)).max_rect(place);
        let header = &mut ui.new_child(builder);
        header.horizontal(|ui| {
            let name_width = ui.available_width() - 84.0;
            ui.scope(|ui| {
                ui.set_width(name_width);
                let hint = tr!(
                    "Glisser pour déplacer le dossier, clic droit pour sa couleur",
                    "Drag to move the folder, right-click for its colour"
                );
                if let Some(response) = strip::name(ui, &mut folder.name, hint) {
                    if response.drag_started_by(PointerButton::Primary) {
                        self.moving = Some(RowKind::Folder(id));
                    }
                    Popup::context_menu(&response).show(|ui| {
                        ui.menu_button(tr!("Couleur", "Colour"), |ui| {
                            if let Some(color) = strip::color_menu(ui, folder.color) {
                                folder.color = color;
                            }
                        });
                        if ui
                            .button(tr!("Replier tous les dossiers", "Fold all folders"))
                            .clicked()
                        {
                            fold_all = Some(true);
                        }
                        if ui
                            .button(tr!("Déplier tous les dossiers", "Unfold all folders"))
                            .clicked()
                        {
                            fold_all = Some(false);
                        }
                        dissolved = ui
                            .button(tr!("Défaire le dossier", "Undo the folder"))
                            .on_hover_text(tr!("Ses pistes restent", "Its tracks stay"))
                            .clicked();
                    });
                }
            });
            ui.weak(format!("{:>2}", members.len()));
            strip::mute_button(ui, &mut folder.muted);
            strip::toggle(ui, &mut folder.soloed, "S", "Solo", strip::SOLO_COLOR);
        });

        let lane = row.with_min_x(split);
        let seek = self.background(ui, lane, ui.scope_id().with(("folder lane", id)));
        let painter = self.grid(ui, lane, beats);
        if folded {
            let height = ((lane.height() - 6.0) / members.len().max(1) as f32).min(8.0);
            for (rank, index) in members.enumerate() {
                let color = if muted || project.tracks[index].muted {
                    MUTED
                } else {
                    project.track_color(index)
                };
                let top = lane.top() + 3.0 + rank as f32 * height;
                for clip in &project.tracks[index].clips {
                    let bar = Rect::from_x_y_ranges(
                        self.x(lane, clip.start)..=self.x(lane, clip.end()),
                        top..=top + (height - 1.0).max(1.0),
                    );
                    painter.rect_filled(bar, 1, color);
                }
            }
        }
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().hline(row.x_range(), row.bottom(), line);
        if let Some(folded) = fold_all {
            for folder in &mut project.folders {
                folder.folded = folded;
            }
        }
        if dissolved {
            project.remove_folder(id);
        }
        seek
    }

    /// Où tomberait, à cette hauteur sous `rows_top`, ce qui est tiré.
    fn landing(&self, project: &Project, moving: RowKind, y: f32) -> Landing {
        let bottom = self.rows.last().map_or(0.0, Row::bottom);
        let line = |before, folder, y| Landing {
            spot: Spot { before, folder },
            mark: (y, y),
        };
        let Some(row) = self.rows.iter().find(|row| y < row.bottom()) else {
            return line(project.tracks.len(), None, bottom);
        };
        let upper = y < row.top + row.height / 2.0;
        let own = match row.kind {
            RowKind::Track(index) => project.tracks[index].folder,
            RowKind::Folder(id) => Some(id),
        };
        if let RowKind::Folder(_) = moving
            && let Some(id) = own
        {
            // Un dossier ne se pose pas dans un autre : avant ou après.
            let members = project.members(id);
            let inside = |row: &&Row| match row.kind {
                RowKind::Track(index) => members.contains(&index),
                RowKind::Folder(other) => other == id,
            };
            let rows = || self.rows.iter().filter(inside);
            let top = rows().next().map_or(0.0, |row| row.top);
            let bottom = rows().next_back().map_or(0.0, Row::bottom);
            return if y < (top + bottom) / 2.0 {
                line(members.start, None, top)
            } else {
                line(members.end, None, bottom)
            };
        }
        match row.kind {
            RowKind::Track(index) if upper => line(index, own, row.top),
            RowKind::Track(index) => line(index + 1, own, row.bottom()),
            RowKind::Folder(id) => {
                let members = project.members(id);
                let folded = project.folder(id).is_some_and(|folder| folder.folded);
                if folded && y >= row.top + row.height / 4.0 {
                    return Landing {
                        spot: Spot {
                            before: members.end,
                            folder: own,
                        },
                        mark: (row.top, row.bottom()),
                    };
                }
                if upper {
                    line(members.start, None, row.top)
                } else {
                    line(members.start, own, row.bottom())
                }
            }
        }
    }

    /// Montre où irait la piste ou le dossier tiré. Au relâchement, renvoie sa place.
    fn drag_row(&mut self, ui: &mut Ui, project: &Project) -> Option<(RowKind, Spot)> {
        let moving = self.moving.filter(|moving| match moving {
            RowKind::Track(index) => *index < project.tracks.len(),
            RowKind::Folder(id) => project.folder(*id).is_some(),
        })?;
        let (pointer, down) =
            ui.input(|input| (input.pointer.latest_pos(), input.pointer.primary_down()));
        let pointer = pointer?;
        let landing = self.landing(project, moving, pointer.y - self.rows_top);
        if !down {
            self.moving = None;
            return Some((moving, landing.spot));
        }
        let view = ui.clip_rect();
        // Près d'un bord, la liste défile.
        let edge = LANE_HEIGHT * 0.4;
        let hidden =
            (view.top() + edge - pointer.y).max(0.0) - (pointer.y + edge - view.bottom()).max(0.0);
        if hidden != 0.0 {
            ui.scroll_with_delta(vec2(0.0, hidden * 0.4));
            ui.ctx().request_repaint();
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let color = ui.visuals().selection.bg_fill;
        // Le trait est en retrait quand on entre dans un dossier.
        let indent = landing.spot.folder.map_or(0.0, |_| 2.0 * INDENT);
        let left = view.left() + indent;
        let (top, bottom) = landing.mark;
        let mark = Rect::from_x_y_ranges(
            left..=view.right(),
            self.rows_top + top..=self.rows_top + bottom,
        );
        if top == bottom {
            ui.painter()
                .hline(mark.x_range(), mark.top(), Stroke::new(3.0, color));
        } else {
            ui.painter().rect_filled(mark, 3, color.gamma_multiply(0.4));
        }
        None
    }

    /// Applique le geste en cours. Aimanté aux temps, sauf avec Alt.
    fn apply_drag(&mut self, ui: &Ui, lanes: Rect, project: &mut Project, media: &Media) {
        let Some(drag) = &mut self.drag else {
            return;
        };
        let (pointer, free, down) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.modifiers.alt,
                input.pointer.primary_down(),
            )
        });
        if let Some(pointer) = pointer {
            let time = self.origin + f64::from(pointer.x - lanes.left()) / self.scale;
            let moved = time - drag.grabbed;
            let map = project.tempo_map();
            // Un point d'ancrage suit la grille où l'on cale les attaques.
            let anchored = matches!(drag.kind, DragKind::Anchor(_));
            let step = anchored.then_some(self.hit_settings.grid);
            let place = |time: f64| if free { time } else { map.snap(time, step) };
            if drag.kind == DragKind::Move {
                let shift = place(drag.original.start + moved) - drag.original.start;
                let row = Self::row_at(&self.rows, pointer.y - self.rows_top);
                drag.move_clips(project, &map, shift, row);
            } else if drag.kind == DragKind::Repeat {
                // Refaites à chaque image : la souris a pu revenir en arrière.
                project.remove_clips(&drag.copies.iter().copied().collect());
                let end = place(drag.original.end() + moved);
                drag.copies = project.repeat(drag.original.id, end, &map);
            } else if let Some(crossed) = &drag.crossed
                && matches!(drag.kind, DragKind::FadeIn | DragKind::FadeOut)
            {
                crossed.resize(project, moved, |clip| media.sound_of(clip));
            } else if let Some(clip) = project.clip_mut(drag.original.id) {
                let available = if clip.is_midi() {
                    Some(f64::INFINITY)
                } else {
                    let original = &drag.original;
                    let sound = media.sound_of(original);
                    sound.map(|sound| sound - original.offset)
                };
                drag.reshape(clip, moved, place, available);
                if let Some(crossed) = &drag.crossed {
                    let trimmed = clip.clone();
                    crossed.trimmed(project, trimmed);
                }
            }
        }
        if !down {
            self.drag = None;
        }
    }

    /// Bande des repères : cliquer y saute, glisser déplace, double-cliquer renomme.
    fn edit_markers(&mut self, ui: &mut Ui, bar: Rect, project: &mut Project) -> Option<f64> {
        ui.painter()
            .rect_filled(bar, CornerRadius::ZERO, ui.visuals().faint_bg_color);
        let (pointer, free, down) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.modifiers.alt,
                input.pointer.primary_down(),
            )
        });
        if let (Some((index, offset)), Some(pointer)) = (self.marker_drag, pointer) {
            let map = project.tempo_map();
            let time = self.raw_time(bar, pointer.x) - offset;
            if let Some(marker) = project.markers.get_mut(index) {
                marker.time = if free { time } else { map.snap(time, None) }.max(0.0);
            }
        }
        if !down {
            self.marker_drag = None;
        }
        let times: Vec<_> = project.markers.iter().map(|marker| marker.time).collect();
        let mut seek = None;
        let mut removed = None;
        for (index, time) in times.iter().copied().enumerate() {
            // Le nom s'arrête au repère suivant.
            let later = times.iter().filter(|later| **later > time);
            let next = later.map(|time| self.x(bar, *time));
            let left = self.x(bar, time);
            let right = next.fold(left + MARKER_WIDTH, f32::min);
            if right < bar.left() || left > bar.right() {
                continue;
            }
            let place = bar.with_min_x(left).with_max_x(right);
            let painter = ui.painter_at(bar);
            painter.rect_filled(
                place.with_max_x(right - 1.0),
                2,
                MARKER.gamma_multiply(0.35),
            );
            painter.vline(left, bar.y_range(), Stroke::new(2.0, MARKER));
            let builder = UiBuilder::new()
                .id_salt(("marker", index))
                .max_rect(place.with_min_x((left + 4.0).min(right)));
            let inner = &mut ui.new_child(builder);
            inner.set_clip_rect(bar.intersect(ui.clip_rect()));
            let hint = tr!(
                "Clic pour y aller, glisser pour déplacer, clic droit pour répéter ou \
                 déplacer la partie",
                "Click to go there, drag to move, right-click to repeat or move the section"
            );
            let Some(response) = strip::name(inner, &mut project.markers[index].name, hint) else {
                continue;
            };
            if response.clicked() {
                seek = Some(time);
            }
            if response.drag_started_by(PointerButton::Primary)
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            {
                self.marker_drag = Some((index, self.raw_time(bar, origin.x) - time));
            }
            Popup::context_menu(&response).show(|ui| {
                let part = project.part_at(time);
                self.arrange = arrange::part_menu(ui, project, part).or(self.arrange);
                ui.separator();
                if ui
                    .button(tr!("Supprimer le repère", "Delete the marker"))
                    .clicked()
                {
                    removed = Some(index);
                }
            });
        }
        if let Some(index) = removed {
            project.markers.remove(index);
        }
        seek
    }

    /// Bande de la boucle : glisser dans le vide la trace, glisser la région la
    /// déplace ou l'étire, cliquer dessus l'active ou la coupe.
    fn edit_loop(&mut self, ui: &Ui, bar: Rect, project: &mut Project) {
        let response = ui.interact(bar, ui.scope_id().with("loop"), Sense::click_and_drag());
        region(&response, tr!("Région de la boucle", "Loop region"), "");
        let range = project.loop_range;
        let (left, right) = (self.x(bar, range.start), self.x(bar, range.end));
        let kind_at = |x: f32| {
            let on_edge = |edge: f32| (x - edge).abs() <= EDGE_WIDTH;
            if !range.is_set() {
                LoopDragKind::Create
            } else if right - left >= 3.0 * EDGE_WIDTH && on_edge(left) {
                LoopDragKind::Start
            } else if right - left >= 3.0 * EDGE_WIDTH && on_edge(right) {
                LoopDragKind::End
            } else if (left..=right).contains(&x) {
                LoopDragKind::Move
            } else {
                LoopDragKind::Create
            }
        };
        let (origin, pointer, free, down) = ui.input(|input| {
            (
                input.pointer.press_origin(),
                input.pointer.latest_pos(),
                input.modifiers.alt,
                input.pointer.primary_down(),
            )
        });
        if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = origin
        {
            self.loop_drag = Some(LoopDrag {
                kind: kind_at(origin.x),
                original: range,
                grabbed: self.raw_time(bar, origin.x),
            });
        }
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
            && kind_at(pointer.x) != LoopDragKind::Create
        {
            project.loop_range.enabled = !range.enabled;
        }
        if range.is_set() {
            Popup::context_menu(&response).show(|ui| {
                self.arrange = region_menu(ui, project).or(self.arrange);
            });
        }
        if let Some(pointer) = response.hover_pos() {
            let hint = tr!(
                "Glisser pour définir la boucle, cliquer dessus pour l'activer, clic \
                 droit pour en répéter les mesures",
                "Drag to set the loop, click it to turn it on, right-click to repeat its bars"
            );
            let cursor = match kind_at(pointer.x) {
                LoopDragKind::Create => CursorIcon::Crosshair,
                LoopDragKind::Move => CursorIcon::Grab,
                LoopDragKind::Start | LoopDragKind::End => CursorIcon::ResizeHorizontal,
            };
            response.on_hover_cursor(cursor).on_hover_text(hint);
        }
        if let (Some(drag), Some(pointer)) = (&self.loop_drag, pointer) {
            let map = project.tempo_map();
            project.loop_range = drag.apply(self.raw_time(bar, pointer.x), |time| {
                if free { time } else { map.snap(time, None) }
            });
        }
        if !down {
            self.loop_drag = None;
        }
    }

    fn paint_loop_bar(&self, ui: &Ui, bar: Rect, range: LoopRange) {
        let painter = ui.painter_at(bar);
        painter.rect_filled(bar, CornerRadius::ZERO, ui.visuals().extreme_bg_color);
        if range.is_set() {
            let region = bar
                .with_min_x(self.x(bar, range.start))
                .with_max_x(self.x(bar, range.end));
            let region = region.shrink2(vec2(0.0, 2.0));
            painter.rect_filled(region, 3, loop_color(range));
            if range.punch {
                let strip = region.with_min_y(region.center().y);
                painter.rect_filled(strip, 3, RECORDING);
            }
        }
    }

    /// Assombrit ce qui est hors de la boucle active.
    fn paint_loop_region(&self, ui: &Ui, rows: Rect, range: LoopRange) {
        if !range.is_set() || !(range.enabled || range.punch) {
            return;
        }
        let painter = ui.painter_at(rows);
        let (left, right) = (self.x(rows, range.start), self.x(rows, range.end));
        if !range.enabled {
            for x in [left, right] {
                painter.vline(x, rows.y_range(), Stroke::new(1.0, RECORDING));
            }
            return;
        }
        let shade = Color32::from_black_alpha(28);
        for outside in [rows.with_max_x(left), rows.with_min_x(right)] {
            if outside.is_positive() {
                painter.rect_filled(outside, CornerRadius::ZERO, shade);
            }
        }
        for x in [left, right] {
            painter.vline(x, rows.y_range(), Stroke::new(1.0, LOOP));
        }
    }

    /// Fond des couloirs : clic pour placer la lecture et vider la sélection,
    /// glisser pour tracer un rectangle, bouton du milieu pour défiler.
    fn background(&mut self, ui: &Ui, rect: Rect, id: Id) -> Option<f64> {
        let response = ui.interact(rect, id, Sense::click_and_drag());
        region(
            &response,
            tr!("Fond des pistes", "Background of the tracks"),
            "",
        );
        if response.dragged_by(PointerButton::Middle) {
            self.pan(f64::from(response.drag_delta().x));
        }
        let (origin, extend) =
            ui.input(|input| (input.pointer.press_origin(), extends_selection(input)));
        if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = origin
        {
            if !extend {
                self.selected.clear();
            }
            self.marquee = Some(Marquee {
                time: self.raw_time(rect, origin.x),
                y: origin.y - self.rows_top,
                before: self.selected.clone(),
            });
        }
        if response.clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            if !extend {
                self.selected.clear();
            }
            return Some(self.time(rect, pointer.x));
        }
        None
    }

    /// Choisit les clips touchés par le rectangle et le dessine.
    fn apply_marquee(&mut self, ui: &Ui, lanes: Rect, project: &Project) {
        let Some(marquee) = &self.marquee else {
            return;
        };
        let (pointer, down) =
            ui.input(|input| (input.pointer.latest_pos(), input.pointer.primary_down()));
        if let Some(pointer) = pointer {
            let origin = pos2(self.x(lanes, marquee.time), self.rows_top + marquee.y);
            let area = Rect::from_two_pos(origin, pointer);
            self.selected = marquee.before.clone();
            for (index, track) in project.tracks.iter().enumerate() {
                // Ce qui est caché ne se choisit pas au hasard.
                let Some(top) = self.track_top(index) else {
                    continue;
                };
                let top = self.rows_top + top;
                let row = lanes.with_min_y(top).with_max_y(top + LANE_HEIGHT);
                for clip in &track.clips {
                    if self.clip_rect(row, clip).intersects(area) {
                        self.selected.insert(clip.id);
                    }
                }
            }
            let color = ui.visuals().selection.bg_fill;
            ui.painter_at(lanes).rect(
                area,
                CornerRadius::ZERO,
                color.gamma_multiply(0.25),
                Stroke::new(1.0, color),
                StrokeKind::Inside,
            );
        }
        if !down {
            self.marquee = None;
        }
    }

    fn clip_rect(&self, lane: Rect, clip: &Clip) -> Rect {
        Rect::from_x_y_ranges(
            self.x(lane, clip.start)..=self.x(lane, clip.end()),
            lane.top() + 4.0..=lane.bottom() - 4.0,
        )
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

    /// Fond d'un couloir et ses temps.
    fn grid(&self, ui: &Ui, lane: Rect, beats: &[GridLine]) -> Painter {
        let painter = ui.painter_at(lane);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        painter.rect_filled(lane, CornerRadius::ZERO, ui.visuals().extreme_bg_color);
        for beat in beats {
            let color = if beat.kind == LineKind::Bar {
                line.color
            } else {
                line.color.gamma_multiply(0.4)
            };
            painter.vline(self.x(lane, beat.seconds), lane.y_range(), (1.0, color));
        }
        painter
    }

    /// Couloir d'un bus ou du mixage général, présent seulement quand on montre une de
    /// ses courbes.
    fn mix_row(&mut self, ui: &mut Ui, project: &mut Project, strip: Strip, beats: &[GridLine]) {
        let Some(shown) = self.curves.get(&strip) else {
            return;
        };
        let title = shown.name.clone();
        let size = vec2(ui.available_width(), LANE_HEIGHT);
        let (row, _) = ui.allocate_exact_size(size, Sense::hover());
        let split = row.left() + STRIP_WIDTH;
        let builder = UiBuilder::new()
            .id_salt(("mix strip", strip))
            .max_rect(row.with_max_x(split).shrink2(vec2(6.0, 5.0)));
        let header = &mut ui.new_child(builder);
        header.horizontal(|ui| {
            ui.strong(project.strip_name(strip).unwrap_or_default());
            if ui
                .small_button("×")
                .says(tr!("Masquer la courbe", "Hide the curve"))
                .clicked()
            {
                self.curves.remove(&strip);
            }
        });
        header.weak(title);
        let lane = row.with_min_x(split);
        self.grid(ui, lane, beats);
        self.curve(ui, lane, project, strip);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        ui.painter().hline(row.x_range(), row.bottom(), line);
    }

    /// Dessine la courbe montrée sur cette tranche et la modifie à la souris. Elle
    /// passe devant les clips, qui ne réagissent plus.
    fn curve(&mut self, ui: &Ui, lane: Rect, project: &mut Project, strip: Strip) {
        let Some(shown) = self.curves.get(&strip).cloned() else {
            return;
        };
        let id = ui.scope_id().with(("curve", strip));
        let response = ui.interact(lane, id, Sense::click_and_drag());
        region(
            &response,
            tr!("Courbe d'automation", "Automation curve"),
            "",
        );
        if response.dragged_by(PointerButton::Middle) {
            self.pan(f64::from(response.drag_delta().x));
        }
        let before = automation::points(project, strip, shown.key);
        let mut points = before.to_vec();
        self.edit_curve(
            ui,
            lane,
            &response,
            Held::Strip(strip),
            &shown,
            &mut points,
            &project.tempo_map(),
        );
        let changed = points != before;

        let painter = ui.painter_at(lane);
        let veil = ui.visuals().extreme_bg_color.gamma_multiply(0.6);
        painter.rect_filled(lane, CornerRadius::ZERO, veil);
        let place = |point: &Point| self.place(lane, &shown, point);
        if points.is_empty() {
            // Pas encore de courbe : la valeur du réglage, en pointillé.
            let y = place(&Point {
                time: 0.0,
                value: shown.rest,
            })
            .y;
            let line = [pos2(lane.left(), y), pos2(lane.right(), y)];
            painter.extend(Shape::dashed_line(&line, Stroke::new(1.5, CURVE), 6.0, 4.0));
        } else {
            let first = place(&points[0]);
            let last = place(&points[points.len() - 1]);
            let mut line = vec![pos2(lane.left().min(first.x), first.y)];
            line.extend(points.iter().map(place));
            line.push(pos2(lane.right().max(last.x), last.y));
            painter.line(line, Stroke::new(2.0, CURVE));
        }
        let near = self.near(lane, &response, Held::Strip(strip), &shown, &points);
        for (rank, point) in points.iter().enumerate() {
            let center = place(point);
            if (lane.left() - 6.0..=lane.right() + 6.0).contains(&center.x) {
                let radius = if near == Some(rank) { 5.0 } else { 3.5 };
                painter.circle_filled(center, radius, CURVE);
            }
        }
        painter.text(
            lane.left_top() + vec2(6.0, 2.0),
            Align2::LEFT_TOP,
            &shown.name,
            FontId::proportional(12.0),
            ui.visuals().strong_text_color(),
        );
        if let Some(point) = near.and_then(|rank| points.get(rank)) {
            self.paint_value(ui, &painter, lane, &shown, point);
        } else if response.hovered() {
            response
                .on_hover_cursor(CursorIcon::Crosshair)
                .on_hover_text(tr!(
                    "Cliquer : poser un point. Glisser : le déplacer. Clic droit : \
                     l'effacer. Alt : sans grille.",
                    "Click: add a point. Drag: move it. Right-click: erase it. Alt: no grid."
                ));
        }
        if changed {
            automation::set_points(project, strip, &shown, points);
        }
    }

    /// Rang du point tenu, sinon du point sous la souris.
    fn near(
        &self,
        lane: Rect,
        response: &Response,
        held: Held,
        shown: &Shown,
        points: &[Point],
    ) -> Option<usize> {
        let dragged = self.point_drag.filter(|(other, _)| *other == held);
        dragged
            .map(|(_, rank)| rank)
            .or_else(|| self.point_at(lane, shown, points, response.hover_pos()?))
    }

    /// Valeur d'un point, écrite à côté de lui sans sortir du couloir.
    fn paint_value(&self, ui: &Ui, painter: &Painter, lane: Rect, shown: &Shown, point: &Point) {
        let at = self.place(lane, shown, point);
        let (offset, anchor) = if at.y < lane.top() + 24.0 {
            (8.0, Align2::LEFT_TOP)
        } else {
            (-6.0, Align2::LEFT_BOTTOM)
        };
        painter.text(
            at + vec2(8.0, offset),
            anchor,
            automation::format(shown, point.value),
            FontId::proportional(12.0),
            ui.visuals().strong_text_color(),
        );
    }

    /// Dessine le volume d'un clip audio, et le modifie à la souris si on l'a demandé.
    fn clip_volume(&mut self, ui: &Ui, lane: Rect, rect: Rect, clip: &Clip, project: &Project) {
        if clip.is_midi() || !(self.draws_volume || !clip.volume.is_empty()) {
            return;
        }
        let shown = volume::shown();
        let body = rect.with_min_y(rect.top() + CLIP_HEADER);
        // Mêmes instants que le couloir, à la hauteur du clip.
        let space = Rect::from_x_y_ranges(lane.x_range(), body.y_range());
        let painter = ui.painter_at(body.intersect(lane));
        let mut points = clip.volume_points();
        let mut near = None;
        if self.draws_volume {
            // Les bords du clip restent attrapables.
            let hit = body.shrink2(vec2(EDGE_WIDTH, 0.0)).intersect(lane);
            if !hit.is_positive() {
                return;
            }
            let id = ui.scope_id().with(("volume", clip.id));
            let response = ui.interact(hit, id, Sense::click_and_drag());
            region(
                &response,
                tr!("Courbe de volume du clip", "Volume curve of the clip"),
                "",
            );
            if response.dragged_by(PointerButton::Middle) {
                self.pan(f64::from(response.drag_delta().x));
            }
            let held = Held::Clip(clip.id);
            let before = points.clone();
            self.edit_curve(
                ui,
                space,
                &response,
                held,
                &shown,
                &mut points,
                &project.tempo_map(),
            );
            near = self.near(space, &response, held, &shown, &points);
            if points != before {
                self.volume_edit = Some((clip.id, points.clone()));
            } else if near.is_none() {
                response
                    .on_hover_cursor(CursorIcon::Crosshair)
                    .on_hover_text(tr!(
                        "Cliquer : poser un point. Glisser : le déplacer. Clic droit sur un \
                         point : l'effacer. Alt : sans grille. Le clip se déplace par son \
                         nom.",
                        "Click: add a point. Drag: move it. Right-click a point: erase it. \
                         Alt: no grid. The clip moves by its name."
                    ));
            }
        }
        let strength = if self.draws_volume { 1.0 } else { 0.7 };
        let stroke = Stroke::new(1.5, CURVE.gamma_multiply(strength));
        let place = |point: &Point| self.place(space, &shown, point);
        let (Some(first), Some(last)) = (points.first(), points.last()) else {
            let point = Point {
                time: clip.start,
                value: shown.rest,
            };
            let line = [place(&point), pos2(rect.right(), place(&point).y)];
            painter.extend(Shape::dashed_line(&line, stroke, 6.0, 4.0));
            return;
        };
        let (first, last) = (place(first), place(last));
        let mut line = vec![pos2(rect.left().min(first.x), first.y)];
        line.extend(points.iter().map(place));
        line.push(pos2(rect.right().max(last.x), last.y));
        painter.line(line, stroke);
        if self.draws_volume {
            for (rank, point) in points.iter().enumerate() {
                let radius = if near == Some(rank) { 5.0 } else { 3.5 };
                painter.circle_filled(place(point), radius, CURVE);
            }
            if let Some(point) = near.and_then(|rank| points.get(rank)) {
                self.paint_value(ui, &ui.painter_at(lane), space, &shown, point);
            }
        }
    }

    fn place(&self, lane: Rect, shown: &Shown, point: &Point) -> Pos2 {
        let inner = lane.shrink2(vec2(0.0, CURVE_MARGIN));
        let y = inner.bottom() - shown.scale.height(point.value) * inner.height();
        pos2(self.x(lane, point.time), y)
    }

    /// Rang du point sous la souris.
    fn point_at(&self, lane: Rect, shown: &Shown, points: &[Point], at: Pos2) -> Option<usize> {
        let distance = |point: &Point| self.place(lane, shown, point).distance(at);
        let nearest = points
            .iter()
            .enumerate()
            .map(|(rank, point)| (rank, distance(point)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        nearest
            .filter(|(_, distance)| *distance <= POINT_REACH)
            .map(|(rank, _)| rank)
    }

    #[allow(clippy::too_many_arguments)]
    fn edit_curve(
        &mut self,
        ui: &Ui,
        lane: Rect,
        response: &Response,
        held: Held,
        shown: &Shown,
        points: &mut Vec<Point>,
        map: &TempoMap,
    ) {
        let (pointer, pressed, erased, down, free) = ui.input(|input| {
            (
                input.pointer.latest_pos(),
                input.pointer.primary_pressed(),
                input.pointer.secondary_pressed(),
                input.pointer.primary_down(),
                input.modifiers.alt,
            )
        });
        let Some(at) = pointer else {
            return;
        };
        let inner = lane.shrink2(vec2(0.0, CURVE_MARGIN));
        let time = self.time(lane, at.x);
        let target = Point {
            time: if free { time } else { map.snap(time, None) },
            value: shown.scale.value((inner.bottom() - at.y) / inner.height()),
        };
        if response.contains_pointer() {
            let near = self.point_at(lane, shown, points, at);
            if erased && let Some(rank) = near {
                points.remove(rank);
                self.point_drag = None;
                return;
            }
            if pressed {
                let rank = near.unwrap_or_else(|| {
                    let rank = points.partition_point(|point| point.time <= target.time);
                    points.insert(rank, target);
                    rank
                });
                // Un point attrapé ne bouge que si la souris bouge.
                self.point_drag = Some((held, rank));
                return;
            }
        }
        if let Some((other, rank)) = self.point_drag
            && other == held
        {
            let moved = ui.input(|input| input.pointer.delta() != vec2(0.0, 0.0));
            if down && moved && rank < points.len() {
                // Entre ses voisins : l'ordre des points ne change jamais.
                let earliest = rank
                    .checked_sub(1)
                    .map_or(0.0, |before| points[before].time);
                let latest = points
                    .get(rank + 1)
                    .map_or(f64::INFINITY, |after| after.time);
                points[rank] = Point {
                    time: target.time.clamp(earliest, latest),
                    ..target
                };
            }
            if !down {
                self.point_drag = None;
            }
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
        beats: &[GridLine],
    ) -> Option<f64> {
        // Le fond avant les clips : egui donne la priorité au dernier déclaré.
        let id = ui.scope_id().with(("lane", index));
        let mut seek = self.background(ui, lane, id);
        if project.tracks[index].is_midi()
            && let Some(response) = ui.ctx().read_response(id)
            && response.double_clicked()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            self.blank = Some((index, self.time(lane, pointer.x)));
        }

        let painter = self.grid(ui, lane, beats);
        let track = &project.tracks[index];
        let color = if project.heard(index).0 {
            MUTED
        } else {
            project.track_color(index)
        };
        for clip in &track.clips {
            let rect = self.clip_rect(lane, clip);
            if rect.intersects(lane) {
                seek = self.interact_clip(ui, lane, rect, clip, project).or(seek);
                let name = clip.pattern.and_then(|id| track.pattern(id));
                let name = name.map(|pattern| pattern.name.as_str());
                self.paint_clip(ui, &painter, lane, rect, (clip, name), media, color);
                self.clip_volume(ui, lane, rect, clip, project);
            }
        }
        if track.frozen.is_some() {
            painter.rect_filled(lane, 0, FROZEN.gamma_multiply(0.25));
            painter.text(
                lane.right_top() + vec2(-8.0, 6.0),
                Align2::RIGHT_TOP,
                tr!("Gelée", "Frozen"),
                FontId::proportional(12.0),
                ui.visuals().strong_text_color(),
            );
        }
        seek
    }

    /// Une ligne par prise sous la piste. Glisser sur une ligne fait jouer cette prise
    /// à cet endroit, cliquer la fait jouer dans tout le morceau.
    fn take_lanes(
        &mut self,
        ui: &Ui,
        area: Rect,
        index: usize,
        project: &Project,
        media: &Media,
        beats: &[GridLine],
    ) {
        let track = &project.tracks[index];
        let count = (area.height() / TAKE_HEIGHT).round() as usize;
        let color = project.track_color(index);
        for take in 0..count {
            let top = area.top() + take as f32 * TAKE_HEIGHT;
            let row = area.with_min_y(top).with_max_y(top + TAKE_HEIGHT);
            if !ui.is_rect_visible(row) {
                continue;
            }
            ui.painter().text(
                row.left_center() + vec2(16.0, 0.0),
                Align2::LEFT_CENTER,
                trf!("Prise {}", "Take {}"; take + 1),
                FontId::proportional(12.0),
                ui.visuals().text_color(),
            );
            let lane = row.with_min_x(row.left() + STRIP_WIDTH);
            let id = ui.scope_id().with(("take", index, take));
            let mut response = ui.interact(lane, id, Sense::click_and_drag());
            region(&response, &trf!("Prise {}", "Take {}"; take + 1), "");
            if response.dragged_by(PointerButton::Middle) {
                self.pan(f64::from(response.drag_delta().x));
            }
            if response.drag_started_by(PointerButton::Primary)
                && let Some(origin) = ui.input(|input| input.pointer.press_origin())
            {
                self.swipe = Some(Swipe {
                    track: index,
                    take,
                    from: self.raw_time(lane, origin.x),
                });
            }
            let pointer = response.interact_pointer_pos().or(response.hover_pos());
            let under = pointer.map(|pointer| self.raw_time(lane, pointer.x));
            let has_take = |clip: &&Clip| take < clip.takes.len();
            let here =
                track.clips.iter().filter(has_take).find(|clip| {
                    under.is_some_and(|time| (clip.start..clip.end()).contains(&time))
                });
            if let Some(clip) = here {
                if response.clicked() {
                    self.picked = Some((index, clip.start..clip.end(), take));
                }
                response = response
                    .on_hover_cursor(CursorIcon::Text)
                    .on_hover_text(tr!(
                        "Glisser : jouer cette prise à cet endroit. Cliquer : dans tout le \
                         morceau. Alt : sans grille.",
                        "Drag: play this take there. Click: in the whole song. Alt: no grid."
                    ));
            }
            let painter = self.grid(ui, lane, beats);
            for clip in track.clips.iter().filter(has_take) {
                let rect = Rect::from_x_y_ranges(
                    self.x(lane, clip.start)..=self.x(lane, clip.end()),
                    lane.top() + 2.0..=lane.bottom() - 2.0,
                );
                if !rect.intersects(lane) {
                    continue;
                }
                let color = if clip.take == take {
                    color
                } else {
                    Color32::from_gray(130)
                };
                let shown = clip.with_take(take);
                let fill = color.gamma_multiply(if clip.take == take { 0.45 } else { 0.12 });
                painter.rect_filled(rect, 3, fill);
                // Pas de bandeau de titre ici.
                let body = rect.with_min_y(rect.top() - CLIP_HEADER);
                if media.get(&shown.source).is_some() {
                    self.paint_waveform(&painter, lane, body, media, &shown, color);
                } else if shown.is_midi() {
                    self.paint_notes(&painter, lane, body, &shown, color);
                }
            }
            if let Some(swipe) = &self.swipe
                && (swipe.track, swipe.take) == (index, take)
                && let Some(place) = self.swiped(ui, lane, &project.tempo_map())
            {
                let marked = lane
                    .with_min_x(self.x(lane, place.start))
                    .with_max_x(self.x(lane, place.end));
                let selection = ui.visuals().selection.bg_fill;
                painter.rect_filled(marked, 0, selection.gamma_multiply(0.45));
            }
        }
    }

    /// Passage parcouru par le geste en cours sur une prise, aimanté aux temps.
    fn swiped(&self, ui: &Ui, lane: Rect, map: &TempoMap) -> Option<Range<f64>> {
        let (pointer, free) = ui.input(|input| (input.pointer.latest_pos(), input.modifiers.alt));
        let from = self.swipe.as_ref()?.from;
        let to = self.raw_time(lane, pointer?.x);
        let place = |time: f64| if free { time } else { map.snap(time, None) }.max(0.0);
        let place = place(from.min(to))..place(from.max(to));
        (place.end - place.start >= MIN_CLIP_SECONDS).then_some(place)
    }

    /// Choisit la prise parcourue, au relâchement.
    fn apply_swipe(&mut self, ui: &Ui, lanes: Rect, map: &TempoMap) {
        if self.swipe.is_none() || ui.input(|input| input.pointer.primary_down()) {
            return;
        }
        let place = self.swiped(ui, lanes, map);
        if let (Some(swipe), Some(place)) = (self.swipe.take(), place) {
            self.picked = Some((swipe.track, place, swipe.take));
        }
    }

    /// Bouts des fondus, en haut du clip. Aucun si le clip est trop étroit.
    fn fade_handles(&self, rect: Rect, clip: &Clip) -> Option<[Pos2; 2]> {
        let inset = EDGE_WIDTH;
        (!clip.is_midi() && rect.width() >= 6.0 * EDGE_WIDTH).then(|| {
            let x = |time: f64| {
                let x = rect.left() + (time * self.scale) as f32;
                pos2(
                    x.clamp(rect.left() + inset, rect.right() - inset),
                    rect.top() + CLIP_HEADER / 2.0,
                )
            };
            [x(clip.fade_in), x(clip.length - clip.fade_out)]
        })
    }

    fn pixels(&self, seconds: f64) -> f32 {
        (seconds * self.scale) as f32
    }

    /// Ce que la souris attrape à cet endroit du clip.
    fn grab_at(&self, rect: Rect, clip: &Clip, pointer: Pos2) -> DragKind {
        if let Some([fade_in, fade_out]) = self.fade_handles(rect, clip) {
            let distance = |handle: Pos2| (pointer.x - handle.x).abs();
            let (to_in, to_out) = (distance(fade_in), distance(fade_out));
            if pointer.y <= rect.top() + CLIP_HEADER && to_in.min(to_out) <= EDGE_WIDTH {
                return if to_in < to_out {
                    DragKind::FadeIn
                } else {
                    DragKind::FadeOut
                };
            }
        }
        if pointer.y > rect.bottom() - ANCHOR_HEIGHT - 4.0 {
            let gap = |time: f64| (rect.left() + self.pixels(time - clip.start) - pointer.x).abs();
            let near = clip.anchors().map(|(rank, time)| (rank, gap(time)));
            let near = near.min_by(|a, b| a.1.total_cmp(&b.1));
            if let Some((rank, _)) = near.filter(|(_, gap)| *gap <= EDGE_WIDTH) {
                return DragKind::Anchor(rank);
            }
        }
        if repeat_corner(rect).is_some_and(|corner| corner.contains(pointer)) {
            DragKind::Repeat
        } else if rect.width() < 3.0 * EDGE_WIDTH {
            DragKind::Move
        } else if pointer.x - rect.left() <= EDGE_WIDTH {
            DragKind::TrimStart
        } else if rect.right() - pointer.x <= EDGE_WIDTH {
            DragKind::TrimEnd
        } else {
            DragKind::Move
        }
    }

    /// Sélection, saut et début d'un geste sur un clip.
    fn interact_clip(
        &mut self,
        ui: &Ui,
        lane: Rect,
        rect: Rect,
        clip: &Clip,
        project: &Project,
    ) -> Option<f64> {
        let mut hit = rect.intersect(lane);
        // Un clip très court reste attrapable.
        hit.set_width(hit.width().max(6.0));
        let mut response = ui.interact(
            hit,
            ui.scope_id().with(("clip", clip.id)),
            Sense::click_and_drag(),
        );
        if let Some(pointer) = response.hover_pos() {
            let kind = self.grab_at(rect, clip, pointer);
            if kind == DragKind::Repeat {
                response = response
                    .on_hover_text(tr!("Tirer pour répéter le clip", "Drag to repeat the clip"));
            }
            response = response.on_hover_cursor(match self.drag_kind(ui, kind, clip) {
                DragKind::Move => CursorIcon::Grab,
                DragKind::TrimStart | DragKind::TrimEnd => CursorIcon::ResizeHorizontal,
                DragKind::Stretch | DragKind::Anchor(_) => CursorIcon::ResizeColumn,
                DragKind::Repeat => CursorIcon::Copy,
                DragKind::FadeIn | DragKind::FadeOut => CursorIcon::PointingHand,
            });
        }
        if !(clip.is_midi() && clip.takes.is_empty()) {
            if response.secondary_clicked() && !self.selected.contains(&clip.id) {
                self.select(clip.id, false);
            }
            if response.secondary_clicked()
                && let Some(pointer) = response.interact_pointer_pos()
            {
                self.menu_time = self.raw_time(lane, pointer.x);
            }
            // Un réglage du gain ne ferme pas le menu.
            Popup::context_menu(&response)
                .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    if !clip.is_midi() {
                        self.level_edit = level_menu(ui, clip).or(self.level_edit);
                        self.stretch_edit = stretch::menu(ui, clip).or(self.stretch_edit);
                        ui.separator();
                        if ui
                            .button(tr!("Corriger la voix…", "Correct the voice…"))
                            .on_hover_text(tr!(
                                "Double-clic - montre les notes chantées et leur hauteur",
                                "Double-click - shows the sung notes and their pitch"
                            ))
                            .clicked()
                        {
                            self.sung = Some(clip.id);
                            ui.close();
                        }
                        ui.checkbox(
                            &mut self.draws_volume,
                            tr!(
                                "Dessiner le volume sur les clips",
                                "Draw the volume on clips"
                            ),
                        )
                        .on_hover_text(tr!(
                            "Cliquer sur un clip y pose un point du volume",
                            "Clicking a clip adds a volume point there"
                        ));
                        ui.menu_button(
                            tr!("Attaques, ancrage, à l'envers", "Attacks, anchors, reverse"),
                            |ui| {
                                let settings = &mut self.hit_settings;
                                let edit = hits::menu(ui, clip, self.menu_time, settings);
                                self.hit_edit = edit.map(|edit| (clip.id, edit)).or(self.hit_edit);
                            },
                        );
                        let button =
                            Button::new(tr!("Fondu enchaîné", "Crossfade")).shortcut_text("X");
                        let hint = tr!(
                            "Avec les clips voisins, s'ils se touchent. Sa durée se règle ensuite \
                             en tirant un des fondus",
                            "With neighbouring clips, if they touch. Then drag one of the fades \
                             to set its length"
                        );
                        if ui.add(button).on_hover_text(hint).clicked() {
                            self.crossfade = true;
                            ui.close();
                        }
                    }
                    if !clip.takes.is_empty() {
                        let edit = take_menu(ui, clip).map(|edit| (clip.id, edit));
                        self.take_edit = edit.or(self.take_edit);
                    }
                });
        }
        if response.dragged_by(PointerButton::Middle) {
            self.pan(f64::from(response.drag_delta().x));
        }
        let (origin, extend) =
            ui.input(|input| (input.pointer.press_origin(), extends_selection(input)));
        if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = origin
        {
            // Attraper un clip déjà choisi garde toute la sélection.
            if !self.selected.contains(&clip.id) {
                self.select(clip.id, extend);
            }
            let kind = self.drag_kind(ui, self.grab_at(rect, clip, origin), clip);
            let crossed = match kind {
                DragKind::FadeIn | DragKind::TrimStart => Crossed::find(project, clip.id, true),
                DragKind::FadeOut | DragKind::TrimEnd => Crossed::find(project, clip.id, false),
                DragKind::Move | DragKind::Stretch | DragKind::Repeat | DragKind::Anchor(_) => None,
            };
            self.drag = Some(ClipDrag {
                kind,
                crossed,
                copies: Vec::new(),
                original: clip.clone(),
                group: project.selected_clips(&self.selected),
                // Un point d'ancrage va sous la souris, sans garder l'écart.
                grabbed: self.raw_time(lane, origin.x),
            });
        }
        let chosen = self.selected.contains(&clip.id);
        response.widget_info(|| {
            WidgetInfo::selected(Role::Button, true, chosen, clip_description(clip, project))
        });
        if self.take_focus(&response, Wanted::Clip(clip.id)) && !chosen {
            self.select(clip.id, false);
            self.track = project.find(clip.id).map(|(track, _)| track);
        }
        if response.double_clicked() {
            let editor = if clip.is_midi() {
                &mut self.opened
            } else {
                &mut self.sung
            };
            *editor = Some(clip.id);
        }
        if response.clicked() {
            if extend && self.selected.remove(&clip.id) {
                return None;
            }
            self.select(clip.id, extend);
            if !extend {
                return response
                    .interact_pointer_pos()
                    .map(|pointer| self.time(lane, pointer.x));
            }
        }
        None
    }

    /// Avec Ctrl, tirer la fin d'un clip audio l'étire.
    fn drag_kind(&self, ui: &Ui, kind: DragKind, clip: &Clip) -> DragKind {
        let stretches = ui.input(|input| input.modifiers.command) && !clip.is_midi();
        if kind == DragKind::TrimEnd && stretches {
            DragKind::Stretch
        } else {
            kind
        }
    }

    fn select(&mut self, id: u64, extend: bool) {
        if !extend {
            self.selected.clear();
        }
        self.selected.insert(id);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_clip(
        &self,
        ui: &Ui,
        painter: &Painter,
        lane: Rect,
        rect: Rect,
        (clip, pattern): (&Clip, Option<&str>),
        media: &Media,
        color: Color32,
    ) {
        let outline = if self.selected.contains(&clip.id) {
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
        let mut label = pattern.map_or_else(|| clip.label(), str::to_owned);
        if clip.gain_db != 0.0 {
            label.push_str(&format!("  {:+.1} dB", clip.gain_db));
        }
        if clip.inverted {
            label.push_str(tr!("  phase inversée", "  phase inverted"));
        }
        label.push_str(&clip.stretch_label());
        if !clip.takes.is_empty() {
            label.push_str(&trf!("  prise {}/{}", "  take {}/{}"; clip.take + 1, clip.takes.len()));
        }
        let mut label_color = ui.visuals().strong_text_color();
        let known = media.get(&clip.source).is_some();
        if media.is_stretching(clip) {
            label.push_str(tr!(" (calcul…)", " (computing…)"));
        } else if media.of_clip(clip).is_none() && !clip.is_midi() {
            if media.has_failed(&clip.source) {
                label.push_str(tr!(
                    " (illisible ou introuvable)",
                    " (unreadable or not found)"
                ));
                label_color = ui.visuals().error_fg_color;
            } else {
                label.push_str(tr!(" (chargement…)", " (loading…)"));
            }
        }
        painter
            .with_clip_rect(rect.intersect(lane).shrink(2.0))
            .text(
                pos2(rect.left().max(lane.left()) + 16.0, rect.top() + 2.0),
                Align2::LEFT_TOP,
                label,
                FontId::proportional(11.0),
                label_color,
            );
        if known {
            self.paint_waveform(painter, lane, rect, media, clip, color);
        }
        if clip.is_midi() {
            self.paint_notes(painter, lane, rect, clip, color);
        } else {
            self.paint_hits(ui, painter, lane, rect, (clip, media));
            self.paint_fades(ui, painter, lane, rect, clip);
        }
        if ui.rect_contains_pointer(rect.intersect(lane))
            && let Some(corner) = repeat_corner(rect)
        {
            paint_repeat(painter, corner, ui.visuals().strong_text_color());
        }
    }

    /// Aperçu des notes : un trait chacune, cadré sur leur étendue.
    fn paint_notes(&self, painter: &Painter, lane: Rect, rect: Rect, clip: &Clip, color: Color32) {
        let body = rect.with_min_y(rect.top() + CLIP_HEADER).shrink(3.0);
        let notes = clip.notes.as_deref().unwrap_or_default();
        let pitches = || notes.iter().map(|note| f32::from(note.pitch));
        // Au moins une octave, pour qu'une note seule reste au milieu.
        let lowest = pitches().fold(127.0, f32::min);
        let highest = pitches().fold(0.0, f32::max);
        let middle = (lowest + highest) / 2.0;
        let half = ((highest - lowest) / 2.0).max(6.0);
        let painter = painter.with_clip_rect(body.intersect(lane));
        let mut mesh = Mesh::default();
        for note in notes {
            let left = self.x(lane, clip.start + note.start - clip.offset);
            let width = ((note.length * self.scale) as f32).max(1.5);
            let y = body.center().y
                - (f32::from(note.pitch) - middle) / half * (body.height() / 2.0 - 2.0);
            if left < lane.right() && left + width > lane.left() {
                let bar = Rect::from_min_size(pos2(left, y - 1.5), vec2(width, 3.0));
                mesh.add_colored_rect(bar, color);
            }
        }
        painter.add(Shape::mesh(mesh));
    }

    /// Attaques du son, si on les demande, et points d'ancrage.
    fn paint_hits(
        &self,
        ui: &Ui,
        painter: &Painter,
        lane: Rect,
        rect: Rect,
        (clip, media): (&Clip, &Media),
    ) {
        let body = rect.with_min_y(rect.top() + CLIP_HEADER);
        let painter = painter.with_clip_rect(body.intersect(lane));
        if self.hit_settings.shown && self.selected.contains(&clip.id) {
            let line = Stroke::new(1.0, ui.visuals().warn_fg_color.gamma_multiply(0.8));
            for hit in clip.hits(media, self.hit_settings.sensitivity) {
                painter.vline(self.x(lane, hit.time), body.y_range(), line);
            }
        }
        let color = ui.visuals().strong_text_color();
        for (_, time) in clip.anchors() {
            let (x, bottom) = (self.x(lane, time), body.bottom());
            painter.vline(
                x,
                body.y_range(),
                Stroke::new(1.0, color.gamma_multiply(0.5)),
            );
            let half = ANCHOR_HEIGHT * 0.6;
            let tip = pos2(x, bottom - ANCHOR_HEIGHT);
            let base = [pos2(x + half, bottom - 1.0), pos2(x - half, bottom - 1.0)];
            let triangle = vec![tip, base[0], base[1]];
            painter.add(Shape::convex_polygon(triangle, color, Stroke::NONE));
        }
    }

    /// Courbe des fondus, et poignées si la souris est sur le clip.
    fn paint_fades(&self, ui: &Ui, painter: &Painter, lane: Rect, rect: Rect, clip: &Clip) {
        let color = ui.visuals().strong_text_color();
        let body = rect.with_min_y(rect.top() + CLIP_HEADER);
        let fades = [
            (0.0, clip.fade_in),
            (clip.length - clip.fade_out, clip.fade_out),
        ];
        for (from, duration) in fades {
            if duration > 0.0 {
                const STEPS: usize = 24;
                let points = (0..=STEPS).map(|step| {
                    let time = from + duration * step as f64 / STEPS as f64;
                    let gain = clip.fade_gain(time);
                    let x = self.x(lane, clip.start + time);
                    pos2(x, body.bottom() - gain * body.height())
                });
                painter.line(points.collect(), Stroke::new(1.0, color));
            }
        }
        let hovered = ui.rect_contains_pointer(rect.intersect(lane));
        if (hovered || self.selected.contains(&clip.id))
            && let Some(handles) = self.fade_handles(rect, clip)
        {
            for handle in handles {
                painter.circle_filled(handle, 4.0, color);
            }
        }
    }

    /// Une barre par pixel visible, dans un seul maillage.
    fn paint_waveform(
        &self,
        painter: &Painter,
        lane: Rect,
        rect: Rect,
        media: &Media,
        clip: &Clip,
        color: Color32,
    ) {
        // Tant que le son étiré n'est pas prêt, on dessine celui d'origine à sa place.
        let ready = media.of_clip(clip);
        let Some(audio) = ready.or_else(|| media.get(&clip.source)) else {
            return;
        };
        let body = rect.with_min_y(rect.top() + CLIP_HEADER).shrink(2.0);
        let visible = body.intersect(lane);
        if !visible.is_positive() {
            return;
        }
        let rate = f64::from(audio.sample_rate);
        let time_at = |x: f32| self.raw_time(lane, x) - clip.start;
        let frame_at = |x: f32| {
            let time = time_at(x) + clip.offset;
            let time = match ready {
                Some(_) => time,
                None => clip.stretch.origin(time),
            };
            (time * rate) as usize
        };
        // À l'envers, la fin du fichier vient d'abord.
        let frames = |from: f32, to: f32| {
            let (from, to) = (frame_at(from), frame_at(to));
            from.min(to)..from.max(to)
        };
        let y = |sample: f32| body.center().y - sample.clamp(-1.0, 1.0) * body.height() / 2.0;

        let shown = frames(visible.left().floor(), visible.right().ceil() + 1.0);
        let shown = shown.start..shown.end + 1;
        let view = audio.view(shown, rate / self.scale, painter.ctx());
        let mut mesh = Mesh::default();
        for column in visible.left().floor() as i32..visible.right().ceil() as i32 {
            let x = column as f32;
            if time_at(x) + clip.offset < 0.0 {
                // La prise n'a pas encore commencé.
                continue;
            }
            let column = frames(x, x + 1.0);
            let column = column.start..column.end.max(column.start + 1);
            if let Some(extent) = view.extent(column) {
                let time = time_at(x + 0.5);
                let gain = clip.fade_gain(time) * clip.volume_gain(time) * clip.gain();
                let (high, low) = (y(extent.max * gain), y(extent.min * gain));
                let (top, bottom) = (high.min(low), high.max(low));
                let bar = Rect::from_x_y_ranges(x..=x + 1.0, top..=bottom.max(top + 1.0));
                mesh.add_colored_rect(bar, color);
            }
        }
        painter.with_clip_rect(visible).add(Shape::mesh(mesh));
    }

    fn visible_beats(&self, map: &TempoMap) -> Vec<GridLine> {
        // Un numéro commencé hors du cadre reste lisible.
        let from = self.origin - MIN_LABEL_SPACING / self.scale;
        let to = self.origin + self.width / self.scale;
        map.grid(from, to, None, MIN_BEAT_SPACING / self.scale)
    }

    fn paint_ruler(&self, ui: &Ui, ruler: Rect, beats: &[GridLine], project: &Project) {
        let painter = ui.painter_at(ruler);
        let line = ui.visuals().widgets.noninteractive.bg_stroke;
        let font = FontId::proportional(11.0);
        painter.rect_filled(ruler, CornerRadius::ZERO, ui.visuals().faint_bg_color);
        let map = project.tempo_map();
        let marks = project.changes.iter();
        // De droite à gauche : un nom laisse la place à celui qui le suit.
        let mut free = f32::INFINITY;
        let mut names = Vec::new();
        for mark in marks.rev() {
            let x = self.x(ruler, map.seconds(mark.position));
            if x > ruler.right() || x < ruler.left() - 120.0 {
                continue;
            }
            painter.vline(x, ruler.y_range(), Stroke::new(1.5, MARK));
            let color = ui.visuals().strong_text_color();
            let name = painter.layout_no_wrap(tempo::mark_name(mark), font.clone(), color);
            let place = Rect::from_min_size(pos2(x + 3.0, ruler.top() + 1.0), name.size());
            if place.right() + 4.0 < free {
                painter.rect_filled(place.expand2(vec2(2.0, 0.0)), 2, MARK.gamma_multiply(0.35));
                painter.galley(place.min, name, color);
                free = x;
                names.push(place);
            }
        }
        let mut next_label = f32::NEG_INFINITY;
        for beat in beats {
            let x = self.x(ruler, beat.seconds);
            let is_bar = beat.kind == LineKind::Bar;
            let height = if is_bar { 10.0 } else { 5.0 };
            painter.vline(x, ruler.bottom() - height..=ruler.bottom(), line);
            if is_bar && x >= next_label {
                // Après le nom du changement, s'il y en a un là.
                let name = names
                    .iter()
                    .find(|name| (name.left() - 3.0 - x).abs() < 1.0);
                let left = name.map_or(x + 3.0, |name| name.right() + 5.0);
                let number = painter.layout_no_wrap(
                    beat.bar.to_string(),
                    font.clone(),
                    ui.visuals().text_color(),
                );
                let place = Rect::from_min_size(pos2(left, ruler.top() + 2.0), number.size());
                if names.iter().any(|name| name.intersects(place)) {
                    continue;
                }
                next_label = (x + MIN_LABEL_SPACING as f32).max(place.right() + 6.0);
                painter.galley(place.min, number, ui.visuals().text_color());
            }
        }
        ui.painter().hline(ruler.x_range(), ruler.bottom(), line);
    }

    /// Position musicale visée par un clic droit sur la règle : un changement tout
    /// proche, sinon le début de mesure le plus proche.
    fn mark_near(&self, ruler: Rect, x: f32, project: &Project) -> f64 {
        let map = project.tempo_map();
        let distance = |position: f64| (self.x(ruler, map.seconds(position)) - x).abs();
        let marks = project.changes.iter().map(|mark| mark.position);
        marks
            .filter(|position| distance(*position) <= MARK_REACH)
            .min_by(|a, b| distance(*a).total_cmp(&distance(*b)))
            .unwrap_or_else(|| tempo::nearest_bar(&map, self.raw_time(ruler, x)))
    }
}

/// Niveau d'un clip audio. Le réglage vaut pour tous les clips choisis.
fn level_menu(ui: &mut Ui, clip: &Clip) -> Option<LevelEdit> {
    let mut edit = None;
    ui.horizontal(|ui| {
        ui.label("Gain");
        let mut db = clip.gain_db;
        let value = DragValue::new(&mut db)
            .range(-CLIP_GAIN_DB..=CLIP_GAIN_DB)
            .speed(0.1)
            .fixed_decimals(1)
            .suffix(" dB");
        if ui.add(value).changed() {
            edit = Some(LevelEdit::Shift(db - clip.gain_db));
        }
        if ui.button("0 dB").clicked() {
            edit = Some(LevelEdit::Reset);
        }
    });
    if ui
        .button(tr!("Normaliser", "Normalise"))
        .on_hover_text(tr!(
            "Amène la crête du clip à -1 dB",
            "Brings the peak of the clip to -1 dB"
        ))
        .clicked()
    {
        edit = Some(LevelEdit::Normalize);
    }
    let mut inverted = clip.inverted;
    if ui
        .checkbox(&mut inverted, tr!("Inverser la phase", "Invert the phase"))
        .on_hover_text(tr!(
            "Pour deux micros qui s'annulent",
            "For two microphones that cancel each other out"
        ))
        .clicked()
    {
        edit = Some(LevelEdit::Invert);
    }
    edit
}

/// Prises d'un clip. Le choix vaut pour ce seul morceau.
fn take_menu(ui: &mut Ui, clip: &Clip) -> Option<TakeEdit> {
    let mut edit = None;
    ui.separator();
    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(260.0);
        ui.label(tr!("Prise", "Take"));
        for take in 0..clip.takes.len() {
            let chosen = take == clip.take;
            if ui
                .selectable_label(chosen, (take + 1).to_string())
                .clicked()
            {
                edit = Some(TakeEdit::Choose(take));
            }
        }
    });
    if ui
        .button(tr!("Montrer ou masquer les prises", "Show or hide takes"))
        .on_hover_text(tr!(
            "Une ligne par prise, sous la piste",
            "One line per take, below the track"
        ))
        .clicked()
    {
        edit = Some(TakeEdit::Unfold);
        ui.close();
    }
    if ui
        .button(tr!("Oublier les autres prises", "Forget the other takes"))
        .on_hover_text(tr!(
            "Garde ce qui est joué. Les fichiers restent dans le dossier des enregistrements.",
            "Keeps what is played. The files stay in the recordings folder."
        ))
        .clicked()
    {
        edit = Some(TakeEdit::Flatten);
        ui.close();
    }
    edit
}

fn loop_color(range: LoopRange) -> Color32 {
    if range.enabled {
        LOOP
    } else {
        Color32::from_gray(150)
    }
}

/// Coin à tirer pour répéter un clip. Aucun si le clip est trop étroit.
fn repeat_corner(rect: Rect) -> Option<Rect> {
    let size = vec2(REPEAT_SIZE, REPEAT_SIZE);
    (rect.width() >= 6.0 * EDGE_WIDTH)
        .then(|| Rect::from_min_size(rect.right_bottom() - size, size))
}

/// Flèche en boucle.
fn paint_repeat(painter: &Painter, corner: Rect, color: Color32) {
    const STEPS: usize = 14;
    let center = corner.center();
    let radius = 4.5;
    let on_circle = |turn: f32| {
        let angle = turn * std::f32::consts::TAU;
        center + radius * vec2(angle.cos(), angle.sin())
    };
    let points = (0..=STEPS).map(|step| on_circle(0.8 * step as f32 / STEPS as f32));
    painter.line(points.collect(), Stroke::new(1.5, color));
    let tip = on_circle(0.0);
    painter.add(Shape::convex_polygon(
        vec![
            tip + vec2(-3.0, 0.5),
            tip + vec2(3.0, 0.5),
            tip + vec2(0.0, -4.0),
        ],
        color,
        Stroke::NONE,
    ));
}

/// Mesures de la région tracée au-dessus de la règle : les répéter, les retirer…
pub fn region_menu(ui: &mut Ui, project: &Project) -> Option<Arrange> {
    let range = project.loop_range;
    let bars = arrange::whole_bars(&project.tempo_map(), range.start, range.end);
    arrange::part_menu(ui, project, bars)
}

/// Ctrl ou Maj : ajoute à la sélection au lieu de la remplacer.
fn extends_selection(input: &InputState) -> bool {
    input.modifiers.command || input.modifiers.shift
}

/// Ce qu'un lecteur d'écran dit d'un clip.
fn clip_description(clip: &Clip, project: &Project) -> String {
    let map = project.tempo_map();
    let place = map.position(clip.start);
    let track = project
        .find(clip.id)
        .map_or("", |(track, _)| &project.tracks[track].name);
    let (bar, beat, seconds) = (place.bar, place.beat, clip.length);
    let name = clip.label();
    trf!(
        "Clip {name}, piste {track}, mesure {bar}, temps {beat}, {seconds:.1} secondes",
        "Clip {name}, track {track}, bar {bar}, beat {beat}, {seconds:.1} seconds"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Instant;

    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use crate::snapshot::Snapshot;
    use crate::takes::Version;
    use daw_core::AudioClip;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput};

    const STOPPED: Playback = Playback {
        playing: false,
        playhead: 0.0,
        recording: None,
    };

    /// Vraie timeline dans un contexte egui sans fenêtre : 100 px/s, 120 BPM (un
    /// temps = 0,5 s), deux pistes avec chacune un clip couvrant ses 2 s d'audio.
    struct Harness {
        ctx: Context,
        timeline: Timeline,
        project: Project,
        media: Media,
        meters: Vec<PeakMeter>,
        plugins: Plugins,
        lanes: Rect,
        clock: f64,
        snapshot: Snapshot,
        /// Textes de la dernière image, et leur place.
        texts: Vec<(String, Pos2)>,
    }

    impl Harness {
        fn new() -> Self {
            let mut media = Media::default();
            let audio = LoadedAudio::in_memory(AudioClip::mono(vec![0.5; 96_000]), 48_000);
            media.insert(Path::new("clip.wav"), audio);
            let ctx = Context::default();
            let mut harness = Self {
                plugins: Plugins::new(&ctx),
                ctx,
                timeline: Timeline::new(),
                project: project(vec![vec![clip(1, 0.0, 2.0)], vec![clip(2, 0.0, 2.0)]]),
                media,
                meters: vec![
                    PeakMeter::new(Instant::now()),
                    PeakMeter::new(Instant::now()),
                ],
                lanes: Rect::NOTHING,
                clock: 0.0,
                snapshot: Snapshot::new(),
                texts: Vec::new(),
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
                let shown = self.timeline.show(
                    ui,
                    &mut self.project,
                    &self.media,
                    &self.meters,
                    &self.plugins,
                    &mut None,
                    STOPPED,
                );
                seek = shown.or(seek);
            });
            let texts = output.shapes.iter().filter_map(|clipped| {
                let Shape::Text(text) = &clipped.shape else {
                    return None;
                };
                let middle = text.pos + text.galley.size() / 2.0;
                Some((text.galley.text().to_owned(), middle))
            });
            self.texts = texts.collect();
            self.snapshot.take(&self.ctx, output, None);
            seek
        }

        /// Écrit la prochaine image, si on l'a demandé.
        fn picture(&mut self, name: &str) {
            let ctx = self.ctx.clone();
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1_000.0, 500.0))),
                time: Some(self.clock),
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                self.timeline.show(
                    ui,
                    &mut self.project,
                    &self.media,
                    &self.meters,
                    &self.plugins,
                    &mut None,
                    STOPPED,
                );
            });
            self.snapshot.take(&self.ctx, output, Some(name));
        }

        fn click(&mut self, pos: Pos2, button: PointerButton) {
            for pressed in [true, false] {
                let event = Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                self.frame(vec![Event::PointerMoved(pos), event], Modifiers::NONE);
            }
            for _ in 0..4 {
                self.frame(Vec::new(), Modifiers::NONE);
            }
        }

        /// Clique sur un texte affiché.
        fn press(&mut self, name: &str) {
            let found = self.texts.iter().find(|(text, _)| text.starts_with(name));
            let at = found
                .unwrap_or_else(|| panic!("{name} absent de {:?}", self.texts))
                .1;
            self.click(at, PointerButton::Primary);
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
    fn moving_a_track_keeps_what_is_attached_to_it() {
        let mut timeline = Timeline::new();
        let mut editing = Some(Strip::Track(3));
        timeline.armed = vec![1, 0];
        // La piste 1 va à la place 3.
        let new = |track| Some([0, 3, 1, 2][track]);
        timeline.renumber(&mut editing, new);
        assert_eq!(timeline.armed, [3, 0]);
        assert_eq!(editing, Some(Strip::Track(2)));
        timeline.renumber(&mut editing, |track| (track != 3).then_some(track));
        assert_eq!(timeline.armed, [0]);
    }

    #[test]
    fn several_audio_tracks_are_armed_but_one_midi_track() {
        let mut project = project(vec![Vec::new(), Vec::new()]);
        project.add_midi_track();
        project.add_midi_track();
        let mut timeline = Timeline::new();
        for index in [1, 2, 0, 3] {
            timeline.arm(&project, index, true);
        }
        assert_eq!(timeline.armed, [1, 0, 3]);
        timeline.arm(&project, 1, false);
        assert_eq!(timeline.armed, [0, 3]);
    }

    #[test]
    fn a_take_is_swiped_over_a_part_of_the_clip() {
        let mut harness = Harness::new();
        for start in [0.0, 1.0] {
            let version = [Version::audio("clip.wav".into(), start)];
            harness.project.add_takes(0, 0.0..2.0, &version, 0);
        }
        assert_eq!(harness.project.tracks[0].clips.len(), 1);
        assert_eq!(harness.project.tracks[0].clips[0].takes.len(), 3);
        harness.timeline.unfolded.insert(0);
        harness.frame(Vec::new(), Modifiers::NONE);
        // La ligne de la première prise, sous la piste. Aimanté au demi-seconde.
        let y = LANE_HEIGHT + TAKE_HEIGHT * 0.5;
        harness.gesture((0.45, y), (1.05, y), Modifiers::NONE);
        let mut pieces: Vec<_> = harness.project.tracks[0].clips.iter().collect();
        pieces.sort_by(|a, b| a.start.total_cmp(&b.start));
        let pieces: Vec<_> = pieces.iter().map(|c| (c.start, c.length, c.take)).collect();
        assert_eq!(pieces, [(0.0, 0.5, 2), (0.5, 0.5, 0), (1.0, 1.0, 2)]);
        // Un clic sur la deuxième : tout le morceau sous la souris.
        let y = y + TAKE_HEIGHT;
        assert!(
            harness
                .gesture((1.5, y), (1.5, y), Modifiers::NONE)
                .is_empty()
        );
        let last = harness.project.tracks[0]
            .clips
            .iter()
            .find(|c| c.start == 1.0);
        assert_eq!(last.unwrap().take, 1);

        // La piste suivante est plus bas d'autant : son clip s'y attrape.
        let y = LANE_HEIGHT * 1.5 + 3.0 * TAKE_HEIGHT;
        harness.gesture((1.0, y), (2.0, y), Modifiers::NONE);
        close(harness.clip(2).1.start, 1.0);
        assert_eq!(harness.clip(2).0, 1);
        harness.gesture((2.0, y), (2.0, LANE_HEIGHT / 2.0), Modifiers::NONE);
        assert_eq!(harness.clip(2).0, 0);
    }

    #[test]
    fn the_end_of_a_clip_stretches_it_with_ctrl() {
        let mut harness = Harness::new();
        let y = LANE_HEIGHT / 2.0;
        harness.gesture((1.98, y), (2.98, y), Modifiers::COMMAND);
        let clip = harness.clip(1).1;
        close(clip.length, 3.0);
        close(clip.stretch.ratio, 1.5);
        // Sans Ctrl, on le rogne, et il ne dépasse pas son fichier étiré.
        harness.gesture((2.98, y), (1.98, y), Modifiers::NONE);
        close(harness.clip(1).1.length, 2.0);
        harness.gesture((1.98, y), (5.0, y), Modifiers::NONE);
        let clip = harness.clip(1).1;
        close(clip.length, 3.0);
        close(clip.stretch.ratio, 1.5);
    }

    #[test]
    fn the_hits_of_a_clip_are_set_on_the_grid_from_its_menu() {
        let mut harness = Harness::new();
        // Deux coups joués en retard, à 0,54 et 1,05 s.
        let mut sound = vec![0.0; 96_000];
        for start in [25_920, 50_400] {
            for index in 0..6_000 {
                let wave = (index as f32 * 0.3).sin();
                sound[start + index] = 0.8 * wave * (-(index as f32) / 1_500.0).exp();
            }
        }
        let audio = LoadedAudio::in_memory(AudioClip::mono(sound), 48_000);
        harness.media.insert(Path::new("clip.wav"), audio);
        harness.frame(Vec::new(), Modifiers::NONE);
        let on_clip = harness.lanes.min + vec2(54.0, 60.0);
        harness.click(on_clip, PointerButton::Secondary);
        harness.press("Attaques, ancrage");
        harness.press("Montrer les attaques");
        harness.picture("attaques");
        harness.press("Caler sur la grille");
        let anchors: Vec<_> = harness.clip(1).1.anchors().map(|(_, time)| time).collect();
        assert_eq!(anchors.len(), 2, "{anchors:?}");
        close(anchors[0], 0.5);
        close(anchors[1], 1.0);
        // L'autre clip, non choisi, n'a pas bougé.
        assert!(harness.clip(2).1.stretch.is_default());

        // Le repère se tire, en bas du clip.
        harness.click(pos2(600.0, 450.0), PointerButton::Primary);
        let height = harness.timeline.rows[0].height;
        let low = height - 10.0;
        harness.gesture((0.5, low), (0.75, low), Modifiers::NONE);
        harness.picture("ancrage");
        let (_, clip) = harness.clip(1);
        close(clip.anchors().next().unwrap().1, 0.75);
        assert_eq!((clip.start, clip.length), (0.0, 2.0));
    }

    #[test]
    fn a_volume_is_drawn_on_a_clip() {
        let mut harness = Harness::new();
        harness.timeline.draws_volume = true;
        harness.frame(Vec::new(), Modifiers::NONE);
        let free = Modifiers::ALT;
        harness.gesture((0.5, 40.0), (0.5, 40.0), free);
        harness.gesture((1.0, 40.0), (1.5, 80.0), free);
        harness.picture("volume");
        let (_, clip) = harness.clip(1);
        // Le clip n'a pas bougé, et le premier point non plus.
        assert_eq!((clip.start, clip.length, clip.volume.len()), (0.0, 2.0, 2));
        close(clip.volume[0].time, 0.5);
        close(clip.volume[1].time, 1.5);
        assert!(clip.volume[1].value < clip.volume[0].value - 10.0);
        let at = harness.lanes.min + vec2(150.0, 80.0);
        harness.click(at, PointerButton::Secondary);
        assert_eq!(harness.clip(1).1.volume.len(), 1);
        // Par son nom, le clip se déplace toujours.
        harness.gesture((1.0, 8.0), (2.0, 8.0), Modifiers::NONE);
        assert_eq!(harness.clip(1).1.start, 1.0);
        close(harness.clip(1).1.volume_points()[0].time, 1.5);
    }

    #[test]
    fn markers_are_clicked_and_dragged() {
        let mut harness = Harness::new();
        harness.project.add_marker(2.0);
        harness.frame(Vec::new(), Modifiers::NONE);
        // La bande des repères passe au-dessus de la règle.
        let y = 8.0 - RULER_HEIGHT;
        assert_eq!(harness.gesture((2.1, y), (2.1, y), Modifiers::NONE), [2.0]);
        assert!(
            harness
                .gesture((2.1, y), (4.2, y), Modifiers::NONE)
                .is_empty()
        );
        close(harness.project.markers[0].time, 4.0);
        harness.gesture((4.1, y), (4.22, y), Modifiers::ALT);
        close(harness.project.markers[0].time, 4.12);
        assert!(harness.timeline.marker_drag.is_none());
    }

    #[test]
    fn a_track_is_dragged_by_its_name() {
        let mut harness = Harness::new();
        let count = harness.project.tracks.len();
        for (index, track) in harness.project.tracks.iter_mut().enumerate() {
            track.name = format!("Piste {index}");
        }
        harness.timeline.armed = vec![0];
        // Le nom est à gauche des couloirs.
        let name = 10.0 - STRIP_WIDTH;
        let (from, to) = (
            (name / 100.0, 14.0),
            (name / 100.0, LANE_HEIGHT * count as f32),
        );
        harness.gesture(from, to, Modifiers::NONE);
        assert_eq!(harness.project.tracks[count - 1].name, "Piste 0");
        assert_eq!(harness.project.tracks[0].name, "Piste 1");
        assert_eq!(harness.timeline.armed, [count - 1]);
    }

    /// Quatre pistes, de « a » à « d ». Leur nom est assez long pour être attrapé.
    fn four_tracks() -> Harness {
        let mut harness = Harness::new();
        while harness.project.tracks.len() < 4 {
            harness.project.add_track();
            harness.meters.push(PeakMeter::new(Instant::now()));
        }
        for (track, name) in harness.project.tracks.iter_mut().zip(["a", "b", "c", "d"]) {
            track.name = format!("{name} longue");
        }
        harness
    }

    fn names(harness: &Harness) -> String {
        let tracks = harness.project.tracks.iter();
        tracks.map(|track| &track.name[..1]).collect()
    }

    /// Abscisse du nom d'une piste, à gauche des couloirs.
    const NAME: f32 = (30.0 - STRIP_WIDTH) / 100.0;

    #[test]
    fn tracks_are_dragged_in_and_out_of_a_folder() {
        let mut harness = four_tracks();
        harness.project.add_folder("Dossier".to_owned(), &[1, 2]);
        harness.timeline.armed = vec![3];
        harness.frame(Vec::new(), Modifiers::NONE);
        // a, dossier, b, c, d.
        let below = |rows: f32| rows * LANE_HEIGHT + FOLDER_HEIGHT;
        let name = |rows: f32| (NAME, below(rows) + 14.0);
        // Sur le bas de la dernière du dossier : dedans, à la fin.
        harness.gesture(name(3.0), (NAME, below(2.9)), Modifiers::NONE);
        assert_eq!(names(&harness), "abcd");
        let folder = harness.project.tracks[1].folder;
        assert_eq!(harness.project.tracks[3].folder, folder);
        // Sous tout : dehors, sans changer de rang.
        harness.gesture(name(3.0), (NAME, below(4.2)), Modifiers::NONE);
        assert_eq!(harness.project.tracks[3].folder, None);
        // « d » au-dessus de « c », dedans.
        harness.gesture(name(3.0), (NAME, below(2.2)), Modifiers::NONE);
        assert_eq!(names(&harness), "abdc");
        assert_eq!(harness.project.members(folder.unwrap()), 1..4);
        assert_eq!(harness.timeline.armed, [2]);
        // Le dossier, par son nom, au-dessus de « a ».
        let header = (NAME, LANE_HEIGHT + 14.0);
        harness.gesture(header, (NAME, 10.0), Modifiers::NONE);
        assert_eq!(names(&harness), "bdca");
        assert_eq!(harness.timeline.armed, [1]);
    }

    #[test]
    fn a_folded_folder_hides_its_tracks() {
        let mut harness = four_tracks();
        let id = harness.project.add_folder("Dossier".to_owned(), &[1, 2]).0;
        harness.frame(Vec::new(), Modifiers::NONE);
        let arrow = ((14.0 - STRIP_WIDTH) / 100.0, LANE_HEIGHT + 14.0);
        harness.gesture(arrow, arrow, Modifiers::NONE);
        assert!(harness.project.folders[0].folded);
        assert_eq!(harness.timeline.rows.len(), 3);
        // Un clip tiré par-dessus arrive sur la première piste visible.
        let y = LANE_HEIGHT / 2.0;
        harness.gesture(
            (1.0, y),
            (1.0, y + LANE_HEIGHT + FOLDER_HEIGHT),
            Modifiers::NONE,
        );
        assert_eq!(harness.clip(1).0, 3);
        // Le rectangle de sélection ne prend rien de caché.
        harness.gesture((5.0, 5.0), (0.5, 2.0 * LANE_HEIGHT), Modifiers::NONE);
        assert!(harness.timeline.selected.contains(&1));
        assert!(!harness.timeline.selected.contains(&2));
        // Une piste lâchée sur le dossier y entre.
        let name = (NAME, LANE_HEIGHT + FOLDER_HEIGHT + 14.0);
        harness.gesture(name, (NAME, LANE_HEIGHT + 20.0), Modifiers::NONE);
        assert_eq!(harness.project.members(id.unwrap()), 1..4);
        assert_eq!(harness.timeline.rows.len(), 2);
    }

    #[test]
    fn forty_tracks_fit_once_folded() {
        let mut harness = Harness::new();
        while harness.project.tracks.len() < 40 {
            harness.project.add_track();
        }
        for group in 0..6 {
            let tracks: Vec<_> = (group * 7..(group * 7 + 7).min(40)).collect();
            harness.project.add_folder(group.to_string(), &tracks);
            harness.project.folders[group].folded = true;
        }
        harness.frame(Vec::new(), Modifiers::NONE);
        let bottom = harness.timeline.rows.last().unwrap().bottom();
        assert!(bottom < 300.0, "{bottom}");
    }

    #[test]
    fn a_curve_is_drawn_moved_and_erased_without_touching_the_clips() {
        let mut harness = Harness::new();
        let strip = Strip::Track(0);
        let target = automation::Target::Volume;
        let shown = Shown {
            key: automation::Key::Strip(target),
            name: "Volume".to_owned(),
            scale: target.scale(),
            rest: 0.0,
        };
        harness.timeline.curves.insert(strip, shown);
        let clips = harness.project.tracks[0].clips.clone();
        let points = |harness: &Harness| {
            let curves = harness.project.tracks[0].automation.first();
            curves.map_or(Vec::new(), |curve| curve.points.clone())
        };
        let (top, bottom) = (CURVE_MARGIN, LANE_HEIGHT - CURVE_MARGIN);

        // Posé sur la grille, puis glissé ; un clic, sans grille, n'en bouge aucun.
        let seeks = harness.gesture((0.98, top), (0.98, top), Modifiers::NONE);
        assert!(seeks.is_empty());
        harness.gesture((3.1, top), (2.02, bottom), Modifiers::NONE);
        harness.gesture((3.17, top), (3.17, top), Modifiers::ALT);
        let drawn = points(&harness);
        assert_eq!(drawn.len(), 3);
        close(drawn[0].time, 1.0);
        close(drawn[1].time, 2.0);
        close(drawn[2].time, 3.17);
        assert_eq!(drawn[1].value, crate::project::GAIN_FLOOR_DB);
        assert_eq!(drawn[2].value, crate::project::GAIN_CEILING_DB);

        // Un point ne dépasse jamais ses voisins.
        harness.gesture((2.0, bottom), (6.0, top), Modifiers::NONE);
        close(points(&harness)[1].time, 3.17);
        assert_eq!(harness.project.tracks[0].clips, clips);
        assert!(harness.timeline.selected.is_empty());

        for remaining in (0..3).rev() {
            let last = *points(&harness).last().unwrap();
            let shown = harness.timeline.curves[&strip].clone();
            let lane = Rect::from_min_size(harness.lanes.min, vec2(700.0, LANE_HEIGHT));
            let pos = harness.timeline.place(lane, &shown, &last);
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            harness.frame(vec![Event::PointerMoved(pos)], Modifiers::NONE);
            harness.frame(vec![button(true)], Modifiers::NONE);
            harness.frame(vec![button(false)], Modifiers::NONE);
            assert_eq!(points(&harness).len(), remaining);
        }
        assert!(harness.project.tracks[0].automation.is_empty());
    }

    #[test]
    fn a_bus_curve_gets_its_own_row() {
        let mut harness = Harness::new();
        harness.project.add_bus();
        let target = automation::Target::Pan;
        let shown = Shown {
            key: automation::Key::Strip(target),
            name: "Panoramique".to_owned(),
            scale: target.scale(),
            rest: 0.0,
        };
        harness.timeline.curves.insert(Strip::Bus(0), shown);
        let y = 2.0 * LANE_HEIGHT + CURVE_MARGIN;
        harness.gesture((1.0, y), (1.0, y), Modifiers::NONE);
        let points = &harness.project.buses[0].automation[0].points;
        close(points[0].time, 1.0);
        assert_eq!(points[0].value, 1.0);
        harness.project.remove_bus(0);
        harness.frame(Vec::new(), Modifiers::NONE);
        assert!(harness.timeline.curves.is_empty());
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
        assert_eq!(harness.timeline.selected, Selection::from([1]));
        harness.gesture((4.0, 50.0), (4.0, 50.0), Modifiers::NONE);
        assert!(harness.timeline.selected.is_empty());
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
        assert_eq!(harness.timeline.selected, Selection::from([2]));

        harness.gesture((2.0, y), (2.23, y), Modifiers::ALT);
        close(harness.clip(2).1.start, 1.73);
        harness.gesture((2.0, y), (0.0, y), Modifiers::NONE);
        assert_eq!(harness.clip(2).1.start, 0.0);
    }

    #[test]
    fn a_dragged_sound_finds_its_place() {
        let mut harness = Harness::new();
        harness.project.add_midi_track();
        harness.meters.push(PeakMeter::new(Instant::now()));
        harness.frame(Vec::new(), Modifiers::NONE);
        let place = |seconds: f32, y: f32, free| {
            let at = harness.lanes.min + vec2(seconds * 100.0, y);
            harness.timeline.place_at(&harness.project, at, free)
        };
        let found = place(1.1, LANE_HEIGHT * 1.5, false).unwrap();
        close(found.start, 1.0);
        assert_eq!(found.track, Some(1));
        close(place(1.1, 5.0, true).unwrap().start, 1.1);
        // Une piste MIDI, ou le vide : une nouvelle piste.
        assert_eq!(place(1.0, LANE_HEIGHT * 2.5, false).unwrap().track, None);
        assert_eq!(
            place(1.0, LANE_HEIGHT * 3.0 + 9.0, false).unwrap().track,
            None
        );
        // Sur le nom d'une piste : à gauche. Au-dessus de la règle : nulle part.
        assert_eq!(
            place(-0.3, 5.0, false).unwrap(),
            Place {
                start: 0.0,
                track: Some(0)
            }
        );
        assert_eq!(place(1.0, -30.0, false), None);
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
    fn the_corner_of_a_clip_repeats_it() {
        let mut harness = Harness::new();
        // Le coin en bas à droite, tiré de 2 s à 5 s.
        harness.gesture((1.95, 86.0), (4.95, 86.0), Modifiers::NONE);
        let mut places: Vec<_> = harness.project.tracks[0]
            .clips
            .iter()
            .map(|clip| (clip.start, clip.length))
            .collect();
        places.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert_eq!(places, [(0.0, 2.0), (2.0, 2.0), (4.0, 1.0)]);
        assert!(harness.timeline.drag.is_none());
    }

    #[test]
    fn a_crossfade_widens_when_one_of_its_fades_is_dragged() {
        let mut harness = Harness::new();
        let clips = &mut harness.project.tracks[0].clips;
        clips[0].length = 1.0;
        let mut second = clip(3, 1.0, 1.0);
        second.offset = 0.7;
        second.inverted = true;
        clips.push(second);
        let selection = [1, 3].into();
        assert_eq!(harness.project.crossfade(&selection, |_| Some(2.0)), 1);
        let shared = |harness: &Harness| harness.clip(1).1.end() - harness.clip(3).1.start;
        close(shared(&harness), 0.25);
        // Poignée du fondu d'entrée du second, à la fin du chevauchement.
        harness.gesture((1.125, 12.0), (1.225, 12.0), Modifiers::NONE);
        close(shared(&harness), 0.45);
        close(harness.clip(1).1.fade_out, 0.45);
        close(harness.clip(3).1.fade_in, 0.45);
    }

    #[test]
    fn ctrl_click_builds_a_selection_that_moves_as_one() {
        let mut harness = Harness::new();
        harness.gesture((1.0, 50.0), (1.0, 50.0), Modifiers::NONE);
        let seeks = harness.gesture((1.0, 150.0), (1.0, 150.0), Modifiers::COMMAND);
        assert!(seeks.is_empty());
        assert_eq!(harness.timeline.selected, Selection::from([1, 2]));

        harness.gesture((1.0, 50.0), (2.0, 50.0), Modifiers::NONE);
        close(harness.clip(1).1.start, 1.0);
        close(harness.clip(2).1.start, 1.0);
        // Le bloc occupe déjà les deux pistes : il ne peut que glisser, et
        // s'arrête ensemble au début.
        harness.project.clip_mut(2).unwrap().start = 1.5;
        harness.gesture((2.0, 50.0), (0.0, 150.0), Modifiers::NONE);
        assert_eq!((harness.clip(1).0, harness.clip(2).0), (0, 1));
        close(harness.clip(1).1.start, 0.0);
        close(harness.clip(2).1.start, 0.5);

        harness.gesture((1.0, 50.0), (1.0, 50.0), Modifiers::COMMAND);
        assert_eq!(harness.timeline.selected, Selection::from([2]));
    }

    #[test]
    fn a_rectangle_selects_what_it_touches() {
        let mut harness = Harness::new();
        let before = harness.project.clone();
        let origin = harness.timeline.origin;
        harness.gesture((3.0, 50.0), (1.5, 60.0), Modifiers::NONE);
        assert_eq!(harness.timeline.selected, Selection::from([1]));
        // Depuis le vide sous les pistes, en ajoutant.
        harness.gesture((3.0, 250.0), (1.5, 150.0), Modifiers::SHIFT);
        assert_eq!(harness.timeline.selected, Selection::from([1, 2]));
        harness.gesture((3.0, 250.0), (4.0, 50.0), Modifiers::NONE);
        assert!(harness.timeline.selected.is_empty());
        assert_eq!(harness.project, before);
        assert_eq!(harness.timeline.origin, origin);
    }

    #[test]
    fn fade_handles_stop_at_each_other() {
        let mut harness = Harness::new();
        let y = 4.0 + CLIP_HEADER / 2.0;
        harness.gesture((0.07, y), (0.67, y), Modifiers::NONE);
        close(harness.clip(1).1.fade_in, 0.6);
        harness.gesture((1.93, y), (1.43, y), Modifiers::NONE);
        close(harness.clip(1).1.fade_out, 0.5);
        harness.gesture((0.6, y), (6.0, y), Modifiers::NONE);
        close(harness.clip(1).1.fade_in, 1.5);
        // Le clip n'a ni bougé ni changé de longueur.
        assert_eq!(harness.clip(1).1.start, 0.0);
        assert_eq!(harness.clip(1).1.length, 2.0);
        // Rogner par la fin, sous la poignée, raccourcit les fondus.
        harness.gesture((1.98, 50.0), (0.98, 50.0), Modifiers::NONE);
        let clip = harness.clip(1).1;
        close(clip.length, 1.0);
        close(clip.fade_in + clip.fade_out, 1.0);
    }

    #[test]
    fn the_loop_bar_creates_moves_resizes_and_toggles() {
        let mut harness = Harness::new();
        let y = LOOP_HEIGHT / 2.0 - RULER_HEIGHT;
        let mut drag = |from: f32, to: f32| {
            let seeks = harness.gesture((from, y), (to, y), Modifiers::NONE);
            assert!(seeks.is_empty());
            harness.project.loop_range
        };
        let check = |range: LoopRange, enabled: bool, start: f64, end: f64| {
            assert_eq!(range.enabled, enabled);
            close(range.start, start);
            close(range.end, end);
        };
        check(drag(3.1, 1.1), true, 1.0, 3.0);
        check(drag(2.0, 3.1), true, 2.0, 4.0);
        check(drag(2.0, 0.6), true, 0.5, 4.0);
        check(drag(4.0, 2.6), true, 0.5, 2.5);
        check(drag(2.5, 0.0), true, 0.5, 0.5 + MIN_LOOP_SECONDS);
        // Un nouveau tracé remplace l'ancien ; trop court, il ne fait rien.
        check(drag(4.0, 6.0), true, 4.0, 6.0);
        check(drag(1.0, 1.1), true, 4.0, 6.0);
        check(drag(5.0, 5.0), false, 4.0, 6.0);
        check(drag(5.0, 1.0), false, 0.0, 2.0);
        check(drag(1.0, 1.0), true, 0.0, 2.0);
        check(drag(3.0, 3.0), true, 0.0, 2.0);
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
            recording: None,
        };
        timeline.follow(at(9.9));
        timeline.follow(at(10.1));
        assert!(timeline.origin > 9.0, "la vue avance");

        // Retour au début d'une boucle, puis simple défilement vers la droite.
        timeline.follow(at(1.0));
        assert!(timeline.origin <= 1.0, "la vue revient");
        timeline.origin = 3.0;
        timeline.follow(at(1.1));
        assert_eq!(timeline.origin, 3.0);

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
            let beats = timeline.visible_beats(&TempoMap::constant(400.0));
            assert!(beats.len() < 100, "{} traits à {scale}", beats.len());
            for pair in beats.windows(2) {
                let gap = (pair[1].seconds - pair[0].seconds) * scale;
                assert!(gap >= MIN_BEAT_SPACING - 1.0e-6, "{gap}");
            }
        }
    }
}
