//! Réglages détaillés du créateur de sons : sources, filtres, mouvements et liaisons.

use daw_core::{lang::Text, tr, trf};
use std::path::PathBuf;

use daw_core::sound::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoShape, Motion, Param, Play, SOURCES, Shape, SoundSettings, SourceKind, SourceParam,
    TableKind, extract_waves, picture,
};
use eframe::egui::{
    Color32, ComboBox, Pos2, Rect, Sense, Shape as Drawing, Stroke, Ui, Vec2, pos2, vec2,
};

use crate::app::{AUDIO_EXTENSIONS, has_extension};
use crate::browser::Dragged;
use crate::kit::key_control;
use crate::knob::{Knobs, LINK_COLOR, amount, handle};
use crate::media::{Media, file_name};
use crate::names::{Says, region};
use crate::sound_params::{
    BEATS, FILTER_KINDS, Family, LFO_SHAPES, SHAPES, TABLES, WARPS, envelope_name, full_name,
    motion_name, name_in, of_source,
};
use crate::sounds::{SoundSlot, play_choice};

const BLOCK_WIDTH: f32 = 258.0;
const SMALL_WIDTH: f32 = 194.0;
/// Points d'une onde dessinée à la souris.
const DRAWN_POINTS: usize = 256;
const PICTURE_POINTS: usize = 96;

/// Ce qu'il faut garder d'une image à l'autre.
#[derive(Default)]
pub struct Detail {
    /// Ondes de chaque source, et les réglages dont elles viennent.
    pictures: [Option<(SoundSettings, Vec<Vec<f32>>)>; SOURCES],
    /// Fichier dont une source attend les ondes.
    waves_of: Option<(usize, PathBuf)>,
    /// Dernier point du trait en cours.
    pen: Option<Pos2>,
    pub error: Option<String>,
}

impl Detail {
    /// Tire les ondes du fichier attendu dès qu'il est lu.
    pub fn poll(&mut self, slot: &mut SoundSlot, media: &mut Media) {
        let Some((rank, path)) = self.waves_of.take() else {
            return;
        };
        let name = file_name(&path);
        if media.has_failed(&path) {
            self.error = Some(trf!(
                "{name} est illisible ou introuvable.",
                "{name} is unreadable or not found."
            ));
            return;
        }
        let Some(audio) = media.get(&path) else {
            self.waves_of = Some((rank, path));
            return;
        };
        let Some((left, right)) = audio.clip.samples() else {
            self.error = Some(trf!(
                "{name} est trop long : 30 secondes au plus.",
                "{name} is too long: 30 seconds at most."
            ));
            return;
        };
        let mono: Vec<f32> = left.iter().zip(right).map(|(l, r)| (l + r) / 2.0).collect();
        match extract_waves(&mono, audio.sample_rate) {
            Some(waves) => {
                slot.settings.imported = waves;
                slot.settings.sources[rank] = SourceKind::Table {
                    table: TableKind::Imported,
                    warp: daw_core::sound::Warp::None,
                };
            }
            None => {
                self.error = Some(trf!(
                    "{name} : aucune onde à en tirer.",
                    "{name}: no wave to get from it."
                ))
            }
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.waves_of.is_some()
    }

    fn waves(&mut self, sound: &SoundSettings, rank: usize) -> &[Vec<f32>] {
        // Seulement ce qui change le dessin.
        let mut wanted = SoundSettings::default();
        wanted.sources[rank] = sound.sources[rank];
        for param in [SourceParam::PulseWidth, SourceParam::Warp] {
            let param = Param::Source(rank as u8, param);
            wanted.set(param, sound.get(param));
        }
        if let SourceKind::Table { table, .. } = sound.sources[rank] {
            match table {
                TableKind::Drawn => wanted.drawn.clone_from(&sound.drawn),
                TableKind::Imported => wanted.imported.clone_from(&sound.imported),
                _ => {}
            }
        }
        let known = &mut self.pictures[rank];
        if known.as_ref().is_none_or(|(from, _)| *from != wanted) {
            let waves = picture(&wanted, rank, PICTURE_POINTS);
            *known = Some((wanted, waves));
        }
        known.as_ref().map_or(&[], |(_, waves)| waves)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        slot: &mut SoundSlot,
        knobs: (&[crate::automation::Automation], &mut Option<Param>),
        media: &mut Media,
    ) {
        let (curves, curve) = knobs;
        ui.horizontal(|ui| {
            ui.weak(tr!(
                "Mouvements à tirer vers un réglage :",
                "Movements to drag onto a setting:"
            ));
            for motion in Motion::all() {
                if !matches!(motion, Motion::Envelope(_) | Motion::Lfo(_)) {
                    handle(ui, motion);
                }
            }
        });
        ui.horizontal_top(|ui| {
            for rank in 0..SOURCES {
                block(ui, BLOCK_WIDTH, |ui| {
                    self.source(ui, slot, rank, media);
                    let kind = slot.settings.sources[rank];
                    let params = of_source(kind).into_iter();
                    let params = params.map(|param| Param::Source(rank as u8, param));
                    let sound = &mut slot.settings;
                    grid(
                        ui,
                        Knobs {
                            sound,
                            curves,
                            curve,
                        },
                        params,
                    );
                });
            }
        });
        let sound = &mut slot.settings;
        ui.horizontal_top(|ui| {
            for rank in 0..FILTERS {
                block(ui, SMALL_WIDTH, |ui| {
                    ui.horizontal(|ui| {
                        ui.strong(trf!("Filtre {}", "Filter {}"; rank + 1));
                        let kind = &mut sound.filters[rank];
                        choice(ui, ("filtre", rank), &FILTER_KINDS, kind);
                    });
                    if sound.filters[rank] != FilterKind::Off {
                        let params = FilterParam::ALL.iter();
                        let params = params.map(|param| Param::Filter(rank as u8, *param));
                        grid(
                            ui,
                            Knobs {
                                sound,
                                curves,
                                curve,
                            },
                            params,
                        );
                    }
                });
            }
            block(ui, BLOCK_WIDTH + 124.0, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(tr!("Son", "Sound"));
                    play_choice(ui, &mut sound.play);
                    ui.checkbox(
                        &mut sound.parallel,
                        tr!("Filtres côte à côte", "Filters side by side"),
                    )
                    .on_hover_text(tr!(
                        "Au lieu de l'un après l'autre",
                        "Instead of one after the other"
                    ));
                });
                let params = GlobalParam::ALL.iter().copied();
                let (play, parallel) = (sound.play, sound.parallel);
                let params = params.filter(|param| match param {
                    GlobalParam::Glide => play != Play::Chords,
                    GlobalParam::Balance => parallel,
                    _ => true,
                });
                grid(
                    ui,
                    Knobs {
                        sound,
                        curves,
                        curve,
                    },
                    params.map(Param::Global),
                );
            });
        });
        ui.horizontal_top(|ui| {
            for rank in 0..ENVELOPES as u8 {
                block(ui, SMALL_WIDTH, |ui| {
                    ui.horizontal(|ui| {
                        if rank == 0 {
                            ui.strong(envelope_name(rank));
                        }
                        handle(ui, Motion::Envelope(rank));
                    });
                    envelope_picture(ui, sound, rank);
                    let whole = &mut sound.one_shot[usize::from(rank)];
                    ui.checkbox(whole, tr!("Va à son terme", "Runs to its end"))
                        .on_hover_text(tr!(
                            "Même si la touche est relâchée, comme une percussion",
                            "Even if the key is released, like a percussion"
                        ));
                    let params = EnvelopeParam::ALL.iter();
                    let params = params.map(|param| Param::Envelope(rank, *param));
                    grid(
                        ui,
                        Knobs {
                            sound,
                            curves,
                            curve,
                        },
                        params,
                    );
                });
            }
        });
        ui.horizontal_top(|ui| {
            for rank in 0..LFOS as u8 {
                block(ui, SMALL_WIDTH, |ui| {
                    handle(ui, Motion::Lfo(rank));
                    let lfo = &mut sound.lfos[usize::from(rank)];
                    choice(ui, ("forme", rank), &LFO_SHAPES, &mut lfo.shape);
                    shape_picture(ui, lfo.shape);
                    let current = lfo
                        .beats
                        .map_or(tr!("Vitesse libre", "Free speed"), |beats| {
                            let near = |known: &&(f32, Text)| (known.0 - beats).abs() < 1.0e-3;
                            BEATS
                                .iter()
                                .find(near)
                                .map_or(tr!("Autre durée", "Other length"), |(_, name)| name.get())
                        });
                    ComboBox::from_id_salt(("cycle", rank))
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut lfo.beats,
                                None,
                                tr!("Vitesse libre", "Free speed"),
                            );
                            for (beats, name) in BEATS {
                                ui.selectable_value(&mut lfo.beats, Some(beats), name.get());
                            }
                        })
                        .response
                        .on_hover_text(tr!(
                            "Durée d'un cycle, calée sur le tempo ou non",
                            "Length of a cycle, locked to the tempo or not"
                        ));
                    ui.checkbox(
                        &mut lfo.free,
                        tr!("Continue entre les notes", "Continues between notes"),
                    )
                    .on_hover_text(tr!(
                        "Sinon, chaque note la fait repartir du début",
                        "Otherwise, each note restarts it from the beginning"
                    ));
                    let synced = lfo.beats.is_some();
                    let params = LfoParam::ALL.iter();
                    let params = params.filter(|param| !(synced && **param == LfoParam::Rate));
                    let params = params.map(|param| Param::Lfo(rank, *param));
                    grid(
                        ui,
                        Knobs {
                            sound,
                            curves,
                            curve,
                        },
                        params,
                    );
                });
            }
        });
        links(ui, sound);
    }

    fn source(&mut self, ui: &mut Ui, slot: &mut SoundSlot, rank: usize, media: &mut Media) {
        let id = rank as u8;
        let kind = &mut slot.settings.sources[rank];
        ui.horizontal(|ui| {
            ui.strong(format!("Source {}", rank + 1));
            let family = Family::of(*kind);
            let mut chosen = family;
            ComboBox::from_id_salt(("genre", id))
                .selected_text(family.name())
                .show_ui(ui, |ui| {
                    for family in Family::ALL {
                        ui.selectable_value(&mut chosen, family, family.name());
                    }
                });
            if chosen != family {
                *kind = chosen.kind();
            }
        });
        match kind {
            SourceKind::Off | SourceKind::String | SourceKind::Noise => {}
            SourceKind::Wave(shape) => choice(ui, ("onde", id), &SHAPES, shape),
            SourceKind::Table { table, warp } => {
                ui.horizontal(|ui| {
                    choice(ui, ("table", id), &TABLES, table);
                    choice(ui, ("torsion", id), &WARPS, warp);
                });
            }
            SourceKind::Fm { algorithm } => {
                let name = |rank: u8| trf!("Montage {}", "Layout {}"; rank + 1);
                ComboBox::from_id_salt(("montage", id))
                    .selected_text(name(*algorithm))
                    .show_ui(ui, |ui| {
                        for each in 0..8 {
                            ui.selectable_value(algorithm, each, name(each));
                        }
                    })
                    .response
                    .on_hover_text(tr!(
                        "Façon dont les quatre opérateurs se modulent",
                        "How the four operators modulate each other"
                    ));
            }
            SourceKind::Sample {
                grains,
                looped,
                root,
            } => {
                ui.horizontal(|ui| {
                    ui.checkbox(grains, "Grains").on_hover_text(tr!(
                        "Découpe le son en grains, joués en nuage",
                        "Cuts the sound into grains, played as a cloud"
                    ));
                    ui.checkbox(looped, tr!("En boucle", "Looped"));
                    ui.add(key_control(root, 0..=127)).on_hover_text(tr!(
                        "Touche où le son garde sa hauteur",
                        "Key at which the sound keeps its pitch"
                    ));
                });
            }
        }
        match slot.settings.sources[rank] {
            SourceKind::Sample { .. } => self.file(ui, slot, rank, media),
            SourceKind::Wave(_) | SourceKind::Table { .. } => self.wave(ui, slot, rank, media),
            _ => {}
        }
    }

    fn file(&mut self, ui: &mut Ui, slot: &mut SoundSlot, rank: usize, media: &mut Media) {
        let (text, hint) = match &slot.files[rank] {
            Some(path) => (file_name(path), path.display().to_string()),
            None => (
                tr!("Choisir un fichier audio…", "Choose an audio file…").to_owned(),
                tr!(
                    "Ou tirez-le ici depuis le volet de fichiers",
                    "Or drag it here from the file panel"
                )
                .to_owned(),
            ),
        };
        let button = eframe::egui::Button::new(text).truncate();
        let button = ui.add(button.min_size(vec2(ui.available_width(), 34.0)));
        let dropped = button.dnd_release_payload::<Dragged>();
        let dropped = dropped.map(|dragged| dragged.0.clone());
        let audio = dropped.filter(|path| has_extension(path, &AUDIO_EXTENSIONS));
        let picked = if button.on_hover_text(hint).clicked() {
            pick_audio()
        } else {
            audio
        };
        if let Some(path) = picked {
            media.request(&path);
            slot.files[rank] = Some(path);
        }
        if let Some(path) = &slot.files[rank] {
            let problem = if media.has_failed(path) {
                Some(tr!("Illisible ou introuvable", "Unreadable or not found"))
            } else {
                let audio = media.get(path);
                let long = audio.is_some_and(|audio| audio.clip.samples().is_none());
                long.then_some(tr!(
                    "Trop long : 30 secondes au plus",
                    "Too long: 30 seconds at most"
                ))
            };
            if let Some(problem) = problem {
                ui.colored_label(ui.visuals().error_fg_color, problem);
            }
        }
    }

    /// Dessin d'une onde ou d'une table, où l'on trace la sienne.
    fn wave(&mut self, ui: &mut Ui, slot: &mut SoundSlot, rank: usize, media: &mut Media) {
        let kind = slot.settings.sources[rank];
        let drawn = matches!(
            kind,
            SourceKind::Table {
                table: TableKind::Drawn,
                ..
            }
        );
        let size = vec2(BLOCK_WIDTH, 84.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::drag());
        region(&response, tr!("Forme de l'onde", "Shape of the wave"), "");
        let place = Param::Source(rank as u8, SourceParam::Position);
        let position = slot.settings.get(place);
        let accent = ui.visuals().selection.bg_fill;
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
        let waves = self.waves(&slot.settings, rank).to_vec();
        let inside = rect.shrink(6.0);
        if drawn {
            // À plat, à la place exacte où la souris trace.
            let heard = (position * waves.len().saturating_sub(1) as f32).round() as usize;
            let quiet = ui.visuals().weak_text_color().gamma_multiply(0.6);
            let own = &slot.settings.drawn;
            let own = if own.is_empty() {
                waves.last().map(Vec::as_slice)
            } else {
                Some(own.as_slice())
            };
            let heard = waves.get(heard).map(Vec::as_slice);
            for (wave, stroke) in [
                (heard, Stroke::new(1.0, quiet)),
                (own, Stroke::new(2.0, accent)),
            ] {
                flat(ui, inside, wave.unwrap_or_default(), stroke);
            }
        } else {
            relief(ui, inside, &waves, position, accent);
        }
        if drawn {
            let at = response.interact_pointer_pos();
            if let Some(at) = at.filter(|_| response.dragged() || response.drag_started()) {
                if slot.settings.drawn.len() != DRAWN_POINTS {
                    let first = waves.first().map_or(&[] as &[f32], Vec::as_slice);
                    slot.settings.drawn = resampled(first, DRAWN_POINTS);
                }
                let from = self.pen.unwrap_or(at);
                stroke(&mut slot.settings.drawn, inside, from, at);
                self.pen = Some(at);
            } else if response.drag_stopped() {
                self.pen = None;
            }
            let mut traced = response.drag_started();
            if !response.dragged() {
                response.on_hover_text(tr!(
                    "Dessinez l'onde à la souris. En gris, ce que « Position » en laisse \
                     entendre.",
                    "Draw the wave with the mouse. In grey, what “Position” lets you hear of it."
                ));
            }
            ui.horizontal(|ui| {
                ui.menu_button(tr!("Partir de…", "Start from…"), |ui| {
                    for shape in [Shape::Sine, Shape::Triangle, Shape::Saw, Shape::Pulse] {
                        if ui.button(name_in(&SHAPES, &shape)).clicked() {
                            slot.settings.drawn = plain(shape);
                            traced = true;
                        }
                    }
                });
                if ui
                    .button(tr!("Adoucir", "Smooth"))
                    .on_hover_text(tr!(
                        "Arrondit les angles : le son perd des aigus",
                        "Rounds the corners: the sound loses highs"
                    ))
                    .clicked()
                {
                    smooth(&mut slot.settings.drawn);
                }
            });
            // À zéro, cette table n'est qu'un sinus : le dessin ne s'entendrait pas.
            if traced && position == 0.0 {
                slot.settings.set(place, 1.0);
            }
        }
        if matches!(kind, SourceKind::Table { .. }) {
            let waiting = matches!(&self.waves_of, Some((known, _)) if *known == rank);
            let label = if waiting {
                tr!("Lecture du fichier…", "Reading the file…")
            } else {
                tr!("Tirer d'un fichier audio…", "Get from an audio file…")
            };
            let button = ui.small_button(label).on_hover_text(tr!(
                "Une note tenue devient une table d'ondes : voix, violon, moteur",
                "A held note becomes a wavetable: voice, violin, engine"
            ));
            let dropped = button.dnd_release_payload::<Dragged>();
            let picked = match dropped {
                Some(dragged) => Some(dragged.0.clone()),
                None if button.clicked() => pick_audio(),
                None => None,
            };
            if let Some(path) = picked.filter(|path| has_extension(path, &AUDIO_EXTENSIONS)) {
                media.request(&path);
                self.waves_of = Some((rank, path));
            }
        }
    }
}

fn pick_audio() -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().add_filter("Audio", &AUDIO_EXTENSIONS);
    dialog.pick_file()
}

fn block(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui)) {
    ui.group(|ui| {
        ui.vertical(|ui| {
            ui.set_width(width);
            content(ui);
        });
    });
}

fn grid(ui: &mut Ui, mut knobs: Knobs, params: impl Iterator<Item = Param>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(3.0, 4.0);
        for param in params {
            knobs.show(ui, param);
        }
    });
}

fn choice<T: PartialEq + Copy>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    list: &[(T, Text)],
    value: &mut T,
) {
    ComboBox::from_id_salt(salt)
        .selected_text(name_in(list, value))
        .width(120.0)
        .height(420.0)
        .show_ui(ui, |ui| {
            for (each, name) in list {
                ui.selectable_value(value, *each, name.get());
            }
        });
}

/// Une onde sur toute la place.
fn flat(ui: &Ui, rect: Rect, wave: &[f32], stroke: Stroke) {
    let last = wave.len().saturating_sub(1).max(1) as f32;
    let points = wave.iter().enumerate().map(|(index, value)| {
        let x = rect.left() + rect.width() * index as f32 / last;
        pos2(
            x,
            rect.center().y - value.clamp(-1.0, 1.0) * rect.height() / 2.0,
        )
    });
    ui.painter().add(Drawing::line(points.collect(), stroke));
}

/// Ondes d'une table l'une derrière l'autre ; celle qu'on entend est colorée.
fn relief(ui: &Ui, rect: Rect, waves: &[Vec<f32>], position: f32, accent: Color32) {
    let painter = ui.painter_at(rect.expand(3.0));
    let count = waves.len();
    let last = count.saturating_sub(1).max(1) as f32;
    let depth = if count > 1 {
        vec2(0.24, 0.5)
    } else {
        Vec2::ZERO
    };
    let near = (position * last).round() as usize;
    let size = vec2(
        rect.width() * (1.0 - depth.x),
        rect.height() * (1.0 - depth.y),
    );
    let line = |rank: usize, stroke: Stroke| {
        let Some(wave) = waves.get(rank) else {
            return;
        };
        let away = rank as f32 / last;
        let origin = rect.left_bottom()
            + vec2(
                rect.width() * depth.x * away,
                -rect.height() * depth.y * away,
            );
        let points = wave.iter().enumerate().map(|(index, value)| {
            let x = index as f32 / (wave.len() - 1).max(1) as f32;
            origin + vec2(x * size.x, -(value.clamp(-1.0, 1.0) + 1.0) / 2.0 * size.y)
        });
        painter.add(Drawing::line(points.collect(), stroke));
    };
    let quiet = ui.visuals().weak_text_color().gamma_multiply(0.6);
    // Du fond vers l'avant.
    for rank in (0..count).rev() {
        line(rank, Stroke::new(1.0, quiet));
    }
    line(near, Stroke::new(2.0, accent));
}

fn envelope_picture(ui: &mut Ui, sound: &SoundSettings, rank: u8) {
    let size = vec2(ui.available_width().min(SMALL_WIDTH), 40.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let points = envelope_points(sound, rank);
    let inside = rect.shrink(4.0);
    let points = points.into_iter().map(|[x, y]| {
        pos2(
            inside.left() + inside.width() * x,
            inside.bottom() - inside.height() * y,
        )
    });
    let stroke = Stroke::new(1.5, LINK_COLOR);
    ui.painter().add(Drawing::line(points.collect(), stroke));
}

/// Allure d'une enveloppe, dans un carré d'un de côté. Chaque durée prend une place qui
/// grandit moins vite qu'elle : les brèves restent visibles.
fn envelope_points(sound: &SoundSettings, rank: u8) -> Vec<[f32; 2]> {
    use EnvelopeParam::{Attack, AttackCurve, Curve, Decay, Delay, Hold, Release, Sustain};
    let value = |param| sound.get(Param::Envelope(rank, param));
    let place = |param| (value(param) / 1_000.0).cbrt();
    let sustain = value(Sustain);
    // Durée, hauteur atteinte et courbe de chaque temps.
    let stages = [
        (place(Delay), 0.0, 0.0),
        (place(Attack), 1.0, value(AttackCurve)),
        (place(Hold), 1.0, 0.0),
        (place(Decay), sustain, value(Curve)),
        (0.4, sustain, 0.0),
        (place(Release), 0.0, value(Curve)),
    ];
    let whole: f32 = stages.iter().map(|(length, ..)| length).sum();
    let mut points = vec![[0.0, 0.0]];
    let (mut x, mut y) = (0.0, 0.0);
    for (length, target, curve) in stages {
        const STEPS: usize = 12;
        for step in 1..=STEPS {
            let part = step as f32 / STEPS as f32;
            let bent = 1.0 - (1.0 - part).powf((curve * 2.0).exp2());
            points.push([(x + length * part) / whole, y + (target - y) * bent]);
        }
        (x, y) = (x + length, target);
    }
    points
}

fn shape_picture(ui: &mut Ui, shape: LfoShape) {
    let size = vec2(ui.available_width().min(SMALL_WIDTH), 28.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter()
        .rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    let inside = rect.shrink(4.0);
    // Des hasards d'exemple : les vrais sont tirés en jouant.
    const STEPS: [f32; 5] = [0.4, -0.7, 0.9, -0.2, 0.4];
    let value = |x: f32| {
        let turn = (x * 2.0).fract();
        let place = x * 4.0;
        let step = (place as usize).min(3);
        match shape {
            LfoShape::Sine => (turn * std::f32::consts::TAU).sin(),
            LfoShape::Triangle => 1.0 - 4.0 * ((turn + 0.25).fract() - 0.5).abs(),
            LfoShape::RampUp => 2.0 * turn - 1.0,
            LfoShape::RampDown => 1.0 - 2.0 * turn,
            LfoShape::Square => (0.5 - turn).signum(),
            LfoShape::Steps => STEPS[step],
            LfoShape::Drift => {
                let part = place - step as f32;
                let part = part * part * (3.0 - 2.0 * part);
                STEPS[step] + (STEPS[step + 1] - STEPS[step]) * part
            }
        }
    };
    let points = (0..=120).map(|index| {
        let x = index as f32 / 120.0;
        let y = inside.center().y - value(x) * inside.height() / 2.0;
        pos2(inside.left() + inside.width() * x, y)
    });
    let stroke = Stroke::new(1.5, LINK_COLOR);
    ui.painter().add(Drawing::line(points.collect(), stroke));
}

fn links(ui: &mut Ui, sound: &mut SoundSettings) {
    ui.group(|ui| {
        ui.strong(tr!("Liaisons", "Links"));
        if sound.links.is_empty() {
            ui.weak(tr!(
                "Aucune. Tirez un mouvement jusqu'à un réglage pour qu'il le conduise.",
                "None. Drag a movement onto a setting to have it driven."
            ));
            return;
        }
        let mut removed = None;
        eframe::egui::Grid::new("liaisons")
            .num_columns(5)
            .show(ui, |ui| {
                for (rank, link) in sound.links.iter_mut().enumerate() {
                    ComboBox::from_id_salt(("origine", rank))
                        .selected_text(motion_name(link.from))
                        .width(150.0)
                        .show_ui(ui, |ui| {
                            for motion in Motion::all() {
                                let name = motion_name(motion);
                                ui.selectable_value(&mut link.from, motion, name);
                            }
                        });
                    ui.label(full_name(link.to));
                    amount(ui, &mut link.amount);
                    let dose = link.via.map_or(
                        tr!("Toujours", "Always").to_owned(),
                        |motion| trf!("Dosée par : {}", "Scaled by: {}"; motion_name(motion)),
                    );
                    ComboBox::from_id_salt(("dose", rank))
                        .selected_text(dose)
                        .width(190.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut link.via, None, tr!("Toujours", "Always"));
                            for motion in Motion::all() {
                                let name = motion_name(motion);
                                ui.selectable_value(&mut link.via, Some(motion), name);
                            }
                        });
                    if ui.small_button("×").says(tr!("Délier", "Unlink")).clicked() {
                        removed = Some(rank);
                    }
                    ui.end_row();
                }
            });
        if let Some(rank) = removed {
            sound.links.remove(rank);
        }
    });
}

/// Une période de l'une des ondes classiques.
fn plain(shape: Shape) -> Vec<f32> {
    let point = |index: usize| {
        let x = index as f32 / DRAWN_POINTS as f32;
        match shape {
            Shape::Sine => (x * std::f32::consts::TAU).sin(),
            Shape::HalfSine => (x * std::f32::consts::TAU).sin().max(0.0),
            Shape::Triangle => 1.0 - 4.0 * ((x + 0.25).fract() - 0.5).abs(),
            Shape::Saw => 2.0 * (x + 0.5).fract() - 1.0,
            Shape::Pulse => {
                if x < 0.5 {
                    1.0
                } else {
                    -1.0
                }
            }
        }
    };
    (0..DRAWN_POINTS).map(point).collect()
}

fn resampled(wave: &[f32], count: usize) -> Vec<f32> {
    if wave.is_empty() {
        return plain(Shape::Sine);
    }
    let point = |index: usize| wave[index * wave.len() / count].clamp(-1.0, 1.0);
    (0..count).map(point).collect()
}

/// Trace un trait d'un point à l'autre de l'écran dans une onde.
fn stroke(wave: &mut [f32], rect: Rect, from: Pos2, to: Pos2) {
    let last = wave.len() - 1;
    let column = |at: Pos2| {
        let x = ((at.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        (x * last as f32).round() as usize
    };
    let height = |at: Pos2| (1.0 - 2.0 * (at.y - rect.top()) / rect.height()).clamp(-1.0, 1.0);
    let (mut a, mut b) = ((column(from), height(from)), (column(to), height(to)));
    let single = a.0 == b.0;
    if single {
        a.1 = b.1;
    }
    if a.0 > b.0 {
        std::mem::swap(&mut a, &mut b);
    }
    for (index, point) in wave.iter_mut().enumerate().take(b.0 + 1).skip(a.0) {
        let part = (index - a.0) as f32 / (b.0 - a.0).max(1) as f32;
        *point = a.1 + (b.1 - a.1) * part;
    }
}

fn smooth(wave: &mut [f32]) {
    let count = wave.len();
    if count < 3 {
        return;
    }
    for _ in 0..4 {
        let before = wave.to_vec();
        for (index, point) in wave.iter_mut().enumerate() {
            // La période se referme sur elle-même.
            let around = before[(index + count - 1) % count] + before[(index + 1) % count];
            *point = before[index] / 2.0 + around / 4.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stroke_follows_the_mouse_both_ways() {
        let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(100.0, 50.0));
        let mut wave = vec![0.0; 101];
        stroke(&mut wave, rect, pos2(10.0, 60.0), pos2(110.0, 10.0));
        assert_eq!((wave[0], wave[50], wave[100]), (-1.0, 0.0, 1.0));
        // À l'envers, et bien au-delà du cadre.
        stroke(&mut wave, rect, pos2(900.0, 900.0), pos2(60.0, -900.0));
        assert!((wave[49] + 0.02).abs() < 1.0e-6);
        assert_eq!((wave[50], wave[100]), (1.0, -1.0));
    }

    #[test]
    fn smoothing_rounds_without_moving_the_wave() {
        let mut wave = plain(Shape::Pulse);
        smooth(&mut wave);
        assert!(wave[0] < 1.0 && wave[60] == 1.0);
        assert!(wave.iter().sum::<f32>().abs() < 1.0e-3);
    }

    #[test]
    fn an_envelope_is_drawn_inside_its_frame() {
        for preset in crate::sounds::bank() {
            for rank in 0..ENVELOPES as u8 {
                let points = envelope_points(&preset.settings, rank);
                assert!(points.windows(2).all(|pair| pair[0][0] <= pair[1][0]));
                let inside = |v: &f32| (-1.0e-4..=1.0001).contains(v);
                assert!(points.iter().flatten().all(inside), "{}", preset.name);
            }
        }
    }

    #[test]
    fn a_recording_becomes_a_table_when_it_is_read() {
        let mut media = Media::default();
        let mut detail = Detail::default();
        let mut slot = SoundSlot::default();
        let path = PathBuf::from("voix.wav");
        detail.waves_of = Some((1, path.clone()));
        detail.poll(&mut slot, &mut media);
        assert!(detail.is_waiting());
        let note = (0..48_000).map(|i| (i as f32 * 0.03).sin()).collect();
        let clip = daw_core::AudioClip::mono(note);
        media.insert(&path, crate::media::LoadedAudio::in_memory(clip, 48_000));
        detail.poll(&mut slot, &mut media);
        assert!(!detail.is_waiting() && detail.error.is_none());
        let table = TableKind::Imported;
        assert!(
            matches!(slot.settings.sources[1], SourceKind::Table { table: t, .. } if t == table)
        );
        assert!(!detail.waves(&slot.settings, 1).is_empty());
        let silence = daw_core::AudioClip::mono(vec![0.0; 9_000]);
        media.insert(&path, crate::media::LoadedAudio::in_memory(silence, 48_000));
        detail.waves_of = Some((0, path));
        let before = slot.clone();
        detail.poll(&mut slot, &mut media);
        assert!(slot == before && detail.error.is_some());
    }
}
