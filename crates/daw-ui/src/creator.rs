//! Créateur de sons : choisir un son, le façonner avec des mots simples ou en détail, le
//! mélanger, le garder et le partager.

use std::collections::BTreeSet;
use std::path::PathBuf;

use daw_core::sound::Param;
use daw_core::synth::MAX_PITCH;
use daw_core::{Command, Strip};
use eframe::egui::{
    Align, Button, Color32, ComboBox, Context, Id, Key, Label, Layout, Rect, RichText, ScrollArea,
    Sense, Shape, Slider, Stroke, StrokeKind, TextEdit, Ui, Window, pos2, vec2,
};

use crate::automation::Automation;
use crate::creator_detail::Detail;
use crate::equalizer::Spectrum;
use crate::kit::{Kit, key_control, key_name};
use crate::media::{Media, file_name, safe_name};
use crate::plugins::{open_menu, plain, star};
use crate::project::{Project, Track};
use crate::sound_library::SoundLibrary;
use crate::sound_tools::{SIMPLE, Simple, blend, blend_effects, variation};
use crate::sounds::{Dress, FAMILIES, Preset, SoundSlot, is_driven, of_family};
use crate::strip::DRIVEN;

const LIST_WIDTH: f32 = 235.0;
const KEYBOARD: std::ops::RangeInclusive<u8> = 36..=84;
/// Durée d'une note d'essai.
const AUDITION: f64 = 0.7;
const VELOCITY: f32 = 0.8;

/// Partie de la liste affichée.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shelf {
    All,
    Favorites,
    Mine,
    Family(&'static str),
}

impl Shelf {
    fn name(self) -> &'static str {
        match self {
            Self::All => "Tous les sons",
            Self::Favorites => "Favoris",
            Self::Mine => "Mes sons",
            Self::Family(name) => name,
        }
    }
}

/// Un son et les effets de sa piste.
type Whole = (SoundSlot, Dress);

struct Mixing {
    base: Whole,
    other: Preset,
    part: f32,
    /// Dernier mélange posé : si le son n'est plus celui-là, le mélange repart de lui.
    result: SoundSlot,
}

/// Note que l'on fait entendre.
#[derive(Clone, Copy, PartialEq)]
enum Playing {
    Silent,
    /// Un son vient d'être choisi : le moteur le reçoit d'abord.
    Soon(u8),
    /// Jusqu'à cet instant, fixé quand la note part.
    Brief(u8, Option<f64>),
    /// Tant que la souris tient la touche.
    Held(u8),
}

/// Son à rendre en fichier pour une boîte à rythme.
pub struct Sending {
    pub slot: SoundSlot,
    pub effects: Option<Dress>,
    pub pitch: u8,
    pub seconds: f64,
    /// Piste à échantillonneur, ou une nouvelle boîte à rythme.
    pub track: Option<usize>,
    /// Touche du kit, ou la première libre.
    pub key: Option<u8>,
}

/// Ce que la fenêtre demande à l'application.
#[derive(Default)]
pub struct Asked {
    pub commands: Vec<Command>,
    /// Réglage dont la courbe est à montrer.
    pub curve: Option<Param>,
    pub told: Option<Result<String, String>>,
    pub sending: Option<Sending>,
    /// Les favoris ont changé.
    pub favorites: bool,
}

pub struct Creator {
    /// Rang et nom de la piste : le rang change quand on range les pistes.
    open: Option<(usize, String)>,
    /// Place de la fenêtre à la dernière image.
    area: Option<Rect>,
    library: SoundLibrary,
    pub favorites: BTreeSet<String>,
    shelf: Shelf,
    search: String,
    detailed: bool,
    /// Choisir un son pose aussi ses effets.
    dressed: bool,
    detail: Detail,
    /// L'autre côté de la comparaison.
    before: Option<Whole>,
    showing_before: bool,
    dose: f32,
    seed: u64,
    /// Son de départ des surprises, et la dernière proposée.
    surprise: Option<(Whole, SoundSlot)>,
    mixing: Option<Mixing>,
    typed: String,
    family: &'static str,
    /// Nom dont la suppression attend un second clic.
    doomed: Option<String>,
    playing: Playing,
    /// Piste et touche que le moteur fait sonner.
    sounding: Option<(usize, u8)>,
    pub spectrum: Spectrum,
    pitch: u8,
    seconds: f64,
    with_effects: bool,
    target: Option<usize>,
    key: Option<u8>,
}

impl Creator {
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self {
            open: None,
            area: None,
            library: SoundLibrary::new(folder),
            favorites: BTreeSet::new(),
            shelf: Shelf::All,
            search: String::new(),
            detailed: false,
            dressed: true,
            detail: Detail::default(),
            before: None,
            showing_before: false,
            dose: 0.35,
            seed: 0,
            surprise: None,
            mixing: None,
            typed: String::new(),
            family: FAMILIES[0],
            doomed: None,
            playing: Playing::Silent,
            sounding: None,
            spectrum: Spectrum::default(),
            pitch: 60,
            seconds: 0.5,
            with_effects: false,
            target: None,
            key: None,
        }
    }

    /// Ouvre la fenêtre sur une piste MIDI, qui joue alors le moteur de sons.
    pub fn open(&mut self, project: &mut Project, track: usize) {
        let Some(content) = project.tracks.get_mut(track).filter(|t| t.is_midi()) else {
            return;
        };
        let slot = content.sound.get_or_insert_default();
        self.typed.clone_from(&slot.name);
        self.before = Some((slot.clone(), Dress::of(&content.effects)));
        self.showing_before = false;
        self.open = Some((track, content.name.clone()));
        self.library.refresh();
        self.spectrum.clear();
    }

    /// Piste dont le son est ouvert.
    pub fn track(&self, project: &Project) -> Option<usize> {
        let (rank, name) = self.open.as_ref()?;
        let plays = |track: &Track| {
            track.sound.is_some() && track.kit.is_none() && track.instrument_plugin.is_none()
        };
        let here = project.tracks.get(*rank).filter(|track| plays(track));
        if here.is_some_and(|track| track.name == *name) {
            return Some(*rank);
        }
        let mut tracks = project.tracks.iter();
        tracks
            .position(|track| track.name == *name && plays(track))
            // Renommée sur place.
            .or(here.map(|_| *rank))
    }

    pub fn strip(&self, project: &Project) -> Option<Strip> {
        self.track(project).map(Strip::Track)
    }

    /// Vrai si la fenêtre couvre ce point.
    pub fn covers(&self, at: eframe::egui::Pos2) -> bool {
        self.open.is_some() && self.area.is_some_and(|area| area.contains(at))
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        project: &mut Project,
        media: &mut Media,
        (enabled, sample_rate): (bool, u32),
    ) -> Asked {
        let mut asked = Asked::default();
        let Some(rank) = self.track(project) else {
            self.open = None;
            self.silence(&mut asked);
            return asked;
        };
        let name = project.tracks[rank].name.clone();
        let mut open = true;
        let kits = kits(project);
        let screen = ctx.content_rect();
        let shown = Window::new(format!("Créateur de sons : {name}"))
            .id(Id::unique("createur"))
            .open(&mut open)
            .resizable(true)
            .default_size(vec2(1_110.0, 700.0).min(screen.size() - vec2(40.0, 60.0)))
            .min_size(vec2(640.0, 360.0))
            .max_size(screen.size() - vec2(10.0, 40.0))
            .default_pos(pos2(40.0, 50.0))
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                let track = &mut project.tracks[rank];
                self.content(ui, track, media, &kits, sample_rate, &mut asked);
            });
        self.open = open.then_some((rank, name));
        self.area = shown.map(|shown| shown.response.rect);
        if !enabled || !open {
            self.playing = Playing::Silent;
        }
        self.play(ctx, rank, &mut asked);
        if let Some(error) = self.detail.error.take() {
            asked.told = Some(Err(error));
        }
        if self.detail.is_waiting() {
            ctx.request_repaint();
        }
        asked
    }

    /// Envoie les notes au moteur, une seule à la fois.
    fn play(&mut self, ctx: &Context, track: usize, asked: &mut Asked) {
        let now = ctx.input(|input| input.time);
        let wanted = match self.playing {
            Playing::Silent => None,
            Playing::Soon(pitch) => {
                self.playing = Playing::Brief(pitch, None);
                ctx.request_repaint();
                // La note d'avant se tait, celle-ci part à la prochaine image.
                None
            }
            Playing::Brief(_, Some(until)) if now >= until => {
                self.playing = Playing::Silent;
                None
            }
            Playing::Brief(pitch, until) => {
                let until = until.unwrap_or(now + AUDITION);
                self.playing = Playing::Brief(pitch, Some(until));
                let left = std::time::Duration::from_secs_f64(until - now);
                ctx.request_repaint_after(left);
                Some((track, pitch))
            }
            Playing::Held(pitch) => Some((track, pitch)),
        };
        if wanted != self.sounding {
            self.silence(asked);
            if let Some((track, pitch)) = wanted {
                asked.commands.push(Command::PlayNote {
                    track,
                    pitch,
                    velocity: VELOCITY,
                });
            }
            self.sounding = wanted;
        }
    }

    fn silence(&mut self, asked: &mut Asked) {
        if let Some((track, pitch)) = self.sounding.take() {
            asked.commands.push(Command::StopNote { track, pitch });
        }
    }

    fn content(
        &mut self,
        ui: &mut Ui,
        track: &mut Track,
        media: &mut Media,
        kits: &[KitChoice],
        sample_rate: u32,
        asked: &mut Asked,
    ) {
        let Track {
            sound: Some(slot),
            effects,
            automation,
            ..
        } = track
        else {
            return;
        };
        self.detail.poll(slot, media);
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            let mut whole = (slot.clone(), Dress::of(effects));
            let start = whole.clone();
            ui.allocate_ui_with_layout(
                vec2(LIST_WIDTH, height),
                Layout::top_down(Align::Min),
                |ui| self.list(ui, &mut whole, asked),
            );
            ui.separator();
            ui.vertical(|ui| {
                self.header(ui, &mut whole, asked);
                self.tools(ui, &mut whole, media, kits, asked);
                ui.separator();
                self.live(ui, sample_rate);
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.detailed, false, "Réglages simples");
                    ui.selectable_value(&mut self.detailed, true, "Détail");
                });
                let below = 64.0;
                let height = (ui.available_height() - below).max(120.0);
                ScrollArea::both()
                    .id_salt("reglages")
                    .max_height(height)
                    .min_scrolled_height(height)
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        if self.detailed {
                            let knobs = (automation.as_slice(), &mut asked.curve);
                            self.detail.show(ui, &mut whole.0, knobs, media);
                        } else {
                            simple(ui, &mut whole.0, automation);
                        }
                    });
                self.keyboard(ui);
            });
            if whole.0 != start.0 {
                *slot = whole.0;
            }
            if whole.1 != start.1 {
                whole.1.apply(effects);
            }
        });
    }

    fn list(&mut self, ui: &mut Ui, whole: &mut Whole, asked: &mut Asked) {
        let search = TextEdit::singleline(&mut self.search).hint_text("Chercher un son");
        ui.add(search.desired_width(f32::INFINITY));
        ComboBox::from_id_salt("famille")
            .selected_text(self.shelf.name())
            .width(LIST_WIDTH - 10.0)
            .height(420.0)
            .show_ui(ui, |ui| {
                let families = FAMILIES.map(Shelf::Family);
                let shelves = [Shelf::All, Shelf::Favorites, Shelf::Mine];
                for shelf in shelves.into_iter().chain(families) {
                    ui.selectable_value(&mut self.shelf, shelf, shelf.name());
                }
            });
        ui.checkbox(&mut self.dressed, "Avec ses effets")
            .on_hover_text(
                "Choisir un son règle aussi le chorus, l'écho et la réverbération de la piste.",
            );
        let rows = self.rows();
        let mut chosen = None;
        let mut deleted = None;
        if rows.is_empty() {
            ui.weak(match self.shelf {
                Shelf::Mine if self.search.is_empty() => {
                    "Enregistrez un son, ou importez-en : il apparaîtra ici."
                }
                Shelf::Favorites if self.search.is_empty() => "Cliquez l'étoile d'un son.",
                _ => "Aucun son de ce nom.",
            });
        }
        let height = ui.available_height();
        let row_height = ui.spacing().interact_size.y;
        ScrollArea::vertical()
            .id_salt("sons")
            .max_height(height)
            .auto_shrink(false)
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for (sound, mine) in &rows[range] {
                    ui.horizontal(|ui| {
                        let key = favorite_key(&sound.name, *mine);
                        let favorite = self.favorites.contains(&key);
                        if star(ui, favorite).clicked() {
                            asked.favorites = true;
                            if !self.favorites.remove(&key) {
                                self.favorites.insert(key);
                            }
                        }
                        let current = sound.name == whole.0.name;
                        let label = Button::selectable(current, &sound.name).truncate();
                        let left = if *mine { 34.0 } else { 0.0 };
                        let width = (ui.available_width() - left).max(20.0);
                        let layout = Layout::top_down_justified(Align::LEFT);
                        let row = ui
                            .allocate_ui_with_layout(vec2(width, row_height), layout, |ui| {
                                ui.add(label)
                            })
                            .inner;
                        if row.on_hover_text(&sound.group).clicked() {
                            chosen = Some(sound.clone());
                        }
                        if *mine {
                            let doomed = self.doomed.as_ref() == Some(&sound.name);
                            let (label, hint) = if doomed {
                                ("oui ?", "Supprimer pour de bon")
                            } else {
                                ("×", "Supprimer ce son")
                            };
                            if ui.small_button(label).on_hover_text(hint).clicked() {
                                if doomed {
                                    deleted = Some(sound.name.clone());
                                } else {
                                    self.doomed = Some(sound.name.clone());
                                }
                            }
                        }
                    });
                }
            });
        if let Some(sound) = chosen {
            self.choose(&sound, whole);
        }
        if let Some(name) = deleted {
            self.doomed = None;
            if let Err(error) = self.library.delete(&name) {
                asked.told = Some(Err(format!("{name} : {error}.")));
            }
        }
    }

    /// Sons de la liste, avec vrai pour ceux de l'utilisateur.
    fn rows(&self) -> Vec<(Preset, bool)> {
        let words: Vec<_> = plain(&self.search)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        let mine = self.library.sounds().iter().map(|sound| (sound, true));
        let families = FAMILIES.iter().flat_map(|family| of_family(family));
        let provided = families.map(|sound| (sound, false));
        mine.chain(provided)
            .filter(|(sound, mine)| match self.shelf {
                Shelf::All => true,
                Shelf::Mine => *mine,
                Shelf::Favorites => self.favorites.contains(&favorite_key(&sound.name, *mine)),
                Shelf::Family(family) => sound.group == family,
            })
            .filter(|(sound, _)| {
                let text = plain(&format!("{} {}", sound.name, sound.group));
                words.iter().all(|word| text.contains(word))
            })
            .map(|(sound, mine)| (sound.clone(), mine))
            .collect()
    }

    fn choose(&mut self, sound: &Preset, whole: &mut Whole) {
        whole.0 = sound.slot();
        if self.dressed {
            whole.1 = sound.effects;
        }
        self.typed.clone_from(&sound.name);
        if let Some(family) = FAMILIES.iter().find(|family| **family == sound.group) {
            self.family = family;
        }
        // La comparaison repart du modèle choisi.
        self.compare_with(whole.clone());
        (self.surprise, self.mixing) = (None, None);
        self.pitch = usual_pitch(&sound.group);
        self.playing = Playing::Soon(self.pitch);
    }

    fn compare_with(&mut self, whole: Whole) {
        self.before = Some(whole);
        self.showing_before = false;
    }

    fn header(&mut self, ui: &mut Ui, whole: &mut Whole, asked: &mut Asked) {
        ui.horizontal(|ui| {
            ui.add(Label::new(RichText::new(&whole.0.name).heading()).truncate());
        });
        ui.horizontal_wrapped(|ui| {
            let differs = self.before.as_ref().is_some_and(|before| before != whole);
            let hint = "Passe d'une version à l'autre. Chacune garde ses réglages.";
            for (label, side) in [("Avant", true), ("Après", false)] {
                let button = Button::selectable(self.showing_before == side, label);
                let useful = differs || self.showing_before;
                let clicked = ui
                    .add_enabled(useful, button)
                    .on_hover_text(hint)
                    .on_disabled_hover_text("Rien n'a changé depuis le départ")
                    .clicked();
                if clicked
                    && self.showing_before != side
                    && let Some(before) = &mut self.before
                {
                    std::mem::swap(before, whole);
                    self.showing_before = side;
                    self.playing = Playing::Soon(self.pitch);
                }
            }
            ui.separator();
            open_menu(ui, "Enregistrer…", |ui| self.saving(ui, whole, asked));
            ui.menu_button("Partager", |ui| self.sharing(ui, whole, asked));
        });
    }

    fn saving(&mut self, ui: &mut Ui, whole: &mut Whole, asked: &mut Asked) {
        ui.set_width(230.0);
        let field = TextEdit::singleline(&mut self.typed).hint_text("Nom du son");
        ui.add(field);
        ComboBox::from_id_salt("famille-son")
            .selected_text(self.family)
            .show_ui(ui, |ui| {
                for family in FAMILIES {
                    ui.selectable_value(&mut self.family, family, family);
                }
            });
        let name = safe_name(&self.typed);
        let replaces = self.library.has(&name);
        let label = if replaces {
            "Remplacer dans mes sons"
        } else {
            "Garder dans mes sons"
        };
        let button = ui.add_enabled(!name.is_empty(), Button::new(label));
        let entered = !replaces && !name.is_empty() && ui.input(|i| i.key_pressed(Key::Enter));
        if button.clicked() || entered {
            let sound = self.preset(name.clone(), whole);
            asked.told = Some(match self.library.save(&sound) {
                Ok(()) => {
                    whole.0.name.clone_from(&name);
                    Ok(format!("« {name} » est dans vos sons."))
                }
                Err(error) => Err(format!("Son non enregistré : {error}.")),
            });
            ui.close();
        }
    }

    fn preset(&self, name: String, whole: &Whole) -> Preset {
        Preset {
            group: self.family.to_owned(),
            name,
            settings: whole.0.settings.clone(),
            files: whole.0.files.clone(),
            effects: whole.1,
        }
    }

    fn sharing(&mut self, ui: &mut Ui, whole: &Whole, asked: &mut Asked) {
        let mut shared = None;
        if ui
            .button("Ce son dans un fichier…")
            .on_hover_text("Un seul fichier, avec ses enregistrements et ses effets")
            .clicked()
        {
            shared = Some(vec![self.preset(whole.0.name.clone(), whole)]);
        }
        let mine = self.library.sounds();
        let all = Button::new("Tous mes sons dans un fichier…");
        if ui.add_enabled(!mine.is_empty(), all).clicked() {
            shared = Some(mine.to_vec());
        }
        if let Some(sounds) = shared {
            ui.close();
            let name = match &sounds[..] {
                [sound] => safe_name(&sound.name),
                _ => "Mes sons".to_owned(),
            };
            let picked = rfd::FileDialog::new()
                .add_filter("Sons de Rustudio", &["json"])
                .set_file_name(format!("{name}.json"))
                .save_file();
            if let Some(path) = picked {
                asked.told = Some(match SoundLibrary::share(&sounds, &path) {
                    Ok(()) => Ok(format!("Écrit : {}.", file_name(&path))),
                    Err(error) => Err(format!("Partage impossible : {error}.")),
                });
            }
        }
        ui.separator();
        if ui
            .button("Importer des sons…")
            .on_hover_text("Un fichier de Rustudio, ou de Piano Rythme")
            .clicked()
        {
            ui.close();
            let picked = rfd::FileDialog::new()
                .add_filter("Sons", &["json"])
                .pick_file();
            if let Some(path) = picked {
                asked.told = Some(self.import(&path));
            }
        }
    }

    fn import(&mut self, path: &std::path::Path) -> Result<String, String> {
        let name = file_name(path);
        let (added, left) = self
            .library
            .import(path)
            .map_err(|error| format!("{name} : {error}."))?;
        if !added.is_empty() {
            (self.shelf, self.search) = (Shelf::Mine, String::new());
        }
        let left = match left {
            0 => String::new(),
            left => format!(" {left} déjà là ou illisibles."),
        };
        Ok(format!("{} sons ajoutés.{left}", added.len()))
    }

    fn tools(
        &mut self,
        ui: &mut Ui,
        whole: &mut Whole,
        media: &Media,
        kits: &[KitChoice],
        asked: &mut Asked,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().slider_width = 90.0;
            if ui
                .button("Surprise !")
                .on_hover_text("Une variation au hasard du même son de départ, à chaque clic")
                .clicked()
            {
                self.surprise(ui.input(|input| input.time), whole, media);
            }
            let dose = Slider::new(&mut self.dose, 0.05..=1.0)
                .custom_formatter(|dose, _| format!("{:.0} %", dose * 100.0))
                .custom_parser(|text| {
                    let text = text.trim().trim_end_matches('%').trim();
                    Some(text.parse::<f64>().ok()? / 100.0)
                });
            ui.add(dose)
                .on_hover_text("De presque pareil à méconnaissable");
            ui.separator();
            self.mixer(ui, whole);
            ui.separator();
            open_menu(ui, "Vers la boîte à rythme…", |ui| {
                self.sender(ui, whole, kits, asked);
            });
        });
    }

    fn surprise(&mut self, now: f64, whole: &mut Whole, media: &Media) {
        // Un clic de plus propose autre chose du même départ ; un son retouché, lui,
        // devient le nouveau départ.
        let known = self.surprise.take();
        let base = match known {
            Some((base, proposed)) if proposed == whole.0 => base,
            _ => {
                self.compare_with(whole.clone());
                self.seed = now.to_bits();
                whole.clone()
            }
        };
        self.seed = self.seed.wrapping_add(1);
        let clips = media.clips_of(&base.0);
        whole.0 = SoundSlot {
            settings: variation(&base.0.settings, &clips, self.dose, self.seed),
            ..base.0.clone()
        };
        self.surprise = Some((base, whole.0.clone()));
        self.mixing = None;
        self.playing = Playing::Soon(self.pitch);
    }

    fn mixer(&mut self, ui: &mut Ui, whole: &mut Whole) {
        let current = self.mixing.as_ref();
        let current = current.map_or("Mélanger avec…", |mixing| mixing.other.name.as_str());
        let mut chosen = None;
        ComboBox::from_id_salt("second")
            .selected_text(current)
            .width(170.0)
            .height(420.0)
            .truncate()
            .show_ui(ui, |ui| {
                if !self.library.sounds().is_empty() {
                    ui.weak("Mes sons");
                    for sound in self.library.sounds() {
                        if ui.selectable_label(false, &sound.name).clicked() {
                            chosen = Some(sound.clone());
                        }
                    }
                }
                for family in FAMILIES {
                    ui.weak(family);
                    for sound in of_family(family) {
                        let same = sound.name == current;
                        if ui.selectable_label(same, &sound.name).clicked() {
                            chosen = Some(sound.clone());
                        }
                    }
                }
            });
        if let Some(other) = chosen {
            let base = match self.mixing.take() {
                Some(mixing) if mixing.result == whole.0 => mixing.base,
                _ => {
                    self.compare_with(whole.clone());
                    whole.clone()
                }
            };
            self.mixing = Some(Mixing {
                base,
                other,
                part: 0.5,
                result: whole.0.clone(),
            });
            self.mix(whole);
            self.playing = Playing::Soon(self.pitch);
        }
        let Some(mixing) = &mut self.mixing else {
            return;
        };
        if mixing.result != whole.0 {
            // Retouché ou annulé : ce qu'on entend devient le premier son.
            mixing.base = whole.clone();
            mixing.result = whole.0.clone();
            mixing.part = 0.0;
        }
        let slider = Slider::new(&mut mixing.part, 0.0..=1.0)
            .custom_formatter(|part, _| format!("{:.0} %", part * 100.0));
        let slider = ui
            .add(slider)
            .on_hover_text("Part du second son dans le mélange");
        let ended = ui.small_button("×").on_hover_text("Garder ce mélange");
        if slider.changed() {
            self.mix(whole);
        }
        if slider.drag_stopped() {
            self.playing = Playing::Soon(self.pitch);
        }
        if ended.clicked() {
            self.mixing = None;
        }
    }

    fn mix(&mut self, whole: &mut Whole) {
        let Some(mixing) = &mut self.mixing else {
            return;
        };
        let part = mixing.part;
        whole.0 = blend(&mixing.base.0, &mixing.other.slot(), part);
        if self.dressed {
            whole.1 = blend_effects(&mixing.base.1, &mixing.other.effects, part);
        }
        mixing.result = whole.0.clone();
    }

    fn sender(&mut self, ui: &mut Ui, whole: &Whole, kits: &[KitChoice], asked: &mut Asked) {
        ui.set_width(300.0);
        ui.label("Une note de ce son devient un échantillon, rangé avec le projet.");
        let known = |kit: &&KitChoice| Some(kit.track) == self.target;
        let kit = kits.iter().find(known);
        if kit.is_none() {
            self.target = None;
        }
        eframe::egui::Grid::new("envoi")
            .num_columns(2)
            .show(ui, |ui| {
                ui.label("Note jouée");
                ui.add(key_control(&mut self.pitch, 0..=MAX_PITCH));
                ui.end_row();
                ui.label("Touche tenue");
                ui.add(
                    Slider::new(&mut self.seconds, 0.05..=8.0)
                        .logarithmic(true)
                        .custom_formatter(|seconds, _| format!("{seconds:.2} s")),
                );
                ui.end_row();
                ui.label("Sur");
                const NEW: &str = "Une nouvelle boîte à rythme";
                let before = self.target;
                ComboBox::from_id_salt("piste")
                    .selected_text(kit.map_or(NEW, |kit| &kit.name))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.target, None, NEW);
                        for kit in kits {
                            ui.selectable_value(&mut self.target, Some(kit.track), &kit.name);
                        }
                    });
                if self.target != before {
                    self.key = None;
                }
                ui.end_row();
                ui.label("Case");
                let drums;
                let pads = match kit {
                    Some(kit) => &kit.pads,
                    None => {
                        drums = pads(&Kit::drums());
                        &drums
                    }
                };
                const FREE: &str = "La première libre";
                let name = |key: u8| {
                    let pad = pads.iter().find(|(known, _)| *known == key);
                    let pad = pad.map_or("libre", |(_, name)| name);
                    format!("{} · {pad}", key_name(key))
                };
                ComboBox::from_id_salt("case")
                    .selected_text(self.key.map_or(FREE.to_owned(), name))
                    .height(320.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.key, None, FREE);
                        for (key, _) in pads {
                            ui.selectable_value(&mut self.key, Some(*key), name(*key));
                        }
                    })
                    .response
                    .on_hover_text("Une case occupée change de son et garde ses réglages");
                ui.end_row();
            });
        ui.checkbox(&mut self.with_effects, "Avec les effets du son")
            .on_hover_text("Chorus, écho et réverbération font alors partie de l'échantillon");
        if ui.button("Envoyer").clicked() {
            asked.sending = Some(Sending {
                slot: whole.0.clone(),
                effects: self.with_effects.then_some(whole.1),
                pitch: self.pitch,
                seconds: self.seconds,
                track: self.target,
                key: self.key,
            });
            ui.close();
        }
    }

    /// Onde et spectre de ce que joue la piste.
    fn live(&mut self, ui: &mut Ui, sample_rate: u32) {
        let seconds = ui.input(|input| input.stable_dt).min(0.1);
        if self.spectrum.update(seconds, sample_rate) {
            ui.ctx().request_repaint();
        }
        let width = (ui.available_width() - 8.0) / 2.0;
        ui.horizontal(|ui| {
            let size = vec2(width, 70.0);
            let back = ui.visuals().extreme_bg_color;
            let color = ui.visuals().selection.bg_fill;
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(rect, 3.0, back);
            let recent = self.spectrum.recent();
            let wave = steady(&recent, (sample_rate / 40) as usize);
            let peak = wave.iter().fold(0.05_f32, |peak, s| peak.max(s.abs()));
            let inside = rect.shrink(4.0);
            let step = (wave.len() / width.max(1.0) as usize).max(1);
            let points = wave.iter().enumerate().step_by(step).map(|(index, value)| {
                let x = index as f32 / wave.len() as f32;
                let y = inside.center().y - value / peak * inside.height() / 2.0;
                pos2(inside.left() + inside.width() * x, y)
            });
            let line = Shape::line(points.collect(), Stroke::new(1.5, color));
            ui.painter().add(line);
            response.on_hover_text("Forme du son, en direct");
            let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
            ui.painter().rect_filled(rect, 3.0, back);
            self.spectrum.draw(ui, rect, color.gamma_multiply(0.6));
            response.on_hover_text("Spectre : grave à gauche, aigu à droite");
        });
    }

    /// Petit clavier à la souris.
    fn keyboard(&mut self, ui: &mut Ui) {
        let size = vec2(ui.available_width(), 50.0);
        let (rect, response) = ui.allocate_exact_size(size, Sense::drag());
        let keys = keys(rect);
        let at = response.interact_pointer_pos();
        let down = response.is_pointer_button_down_on() || response.dragged();
        // Les noires, posées dessus, passent devant.
        let under = at.filter(|_| down).and_then(|at| {
            let mut keys = keys.iter().rev();
            keys.find(|(_, key)| key.contains(at)).map(|(key, _)| *key)
        });
        match under {
            Some(key) => {
                self.playing = Playing::Held(key);
                self.pitch = key;
            }
            None if matches!(self.playing, Playing::Held(_)) => self.playing = Playing::Silent,
            None => {}
        }
        let sounding = self.sounding.map(|(_, key)| key);
        let painter = ui.painter_at(rect);
        for (key, place) in &keys {
            let color = if sounding == Some(*key) {
                ui.visuals().selection.bg_fill
            } else if is_black(*key) {
                Color32::from_gray(35)
            } else {
                Color32::from_gray(225)
            };
            painter.rect_filled(*place, 2.0, color);
            let edge = Stroke::new(1.0, Color32::from_gray(90));
            painter.rect_stroke(*place, 2.0, edge, StrokeKind::Inside);
        }
        if !response.is_pointer_button_down_on() {
            response.on_hover_text("Jouez à la souris, ou sur votre clavier MIDI");
        }
    }
}

fn is_black(key: u8) -> bool {
    matches!(key % 12, 1 | 3 | 6 | 8 | 10)
}

/// Place des touches, les blanches d'abord.
fn keys(rect: Rect) -> Vec<(u8, Rect)> {
    let whites = KEYBOARD.filter(|key| !is_black(*key)).count();
    let width = rect.width() / whites as f32;
    let mut white = 0.0;
    let mut keys = Vec::new();
    let mut black = Vec::new();
    for key in KEYBOARD {
        let left = rect.left() + white * width;
        if is_black(key) {
            let corner = pos2(left - width * 0.3, rect.top());
            let size = vec2(width * 0.6, rect.height() * 0.6);
            black.push((key, Rect::from_min_size(corner, size)));
        } else {
            let corner = pos2(left, rect.top());
            let size = vec2(width, rect.height());
            keys.push((key, Rect::from_min_size(corner, size)));
            white += 1.0;
        }
    }
    keys.append(&mut black);
    keys
}

/// Derniers échantillons, pris à un même point de l'onde : le dessin ne défile pas.
fn steady(recent: &[f32], count: usize) -> &[f32] {
    let count = count.min(recent.len());
    let latest = recent.len() - count;
    let rising = |at: &usize| *at > 0 && recent[at - 1] < 0.0 && recent[*at] >= 0.0;
    let start = (latest / 2..=latest).rev().find(rising).unwrap_or(latest);
    &recent[start..start + count]
}

/// Réglages simples, par blocs.
fn simple(ui: &mut Ui, slot: &mut SoundSlot, curves: &[Automation]) {
    let sound = &mut slot.settings;
    ui.horizontal_top(|ui| {
        for column in SIMPLE.chunks(2) {
            ui.vertical(|ui| {
                for (title, controls) in column {
                    ui.group(|ui| {
                        ui.set_width(380.0);
                        ui.strong(*title);
                        eframe::egui::Grid::new(*title)
                            .num_columns(4)
                            .min_row_height(24.0)
                            .show(ui, |ui| {
                                for control in *controls {
                                    simple_row(ui, *control, sound, curves);
                                }
                            });
                    });
                }
            });
        }
    });
}

fn simple_row(
    ui: &mut Ui,
    control: Simple,
    sound: &mut daw_core::sound::SoundSettings,
    curves: &[Automation],
) {
    let target = control.target(sound);
    let Some((target, course)) = target.zip(control.get(sound)) else {
        return;
    };
    let [low, high] = control.ends();
    ui.label(control.name());
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.set_width(75.0);
        ui.weak(low);
    });
    let mut chosen = course;
    ui.spacing_mut().slider_width = 130.0;
    let slider = Slider::new(&mut chosen, 0.0..=1.0).show_value(false);
    let written = control.text(sound);
    let slider = ui.add_enabled(!is_driven(curves, target), slider);
    slider.on_hover_text(written).on_disabled_hover_text(DRIVEN);
    ui.weak(high);
    ui.end_row();
    if chosen != course {
        control.set(sound, chosen);
    }
}

/// Piste dont le kit peut recevoir un son.
struct KitChoice {
    track: usize,
    name: String,
    pads: Vec<(u8, String)>,
}

fn kits(project: &Project) -> Vec<KitChoice> {
    let tracks = project.tracks.iter().enumerate();
    let kits = tracks.filter(|(_, track)| track.instrument_plugin.is_none());
    kits.filter_map(|(track, content)| {
        Some(KitChoice {
            track,
            name: content.name.clone(),
            pads: pads(content.kit.as_ref()?),
        })
    })
    .collect()
}

/// Touches d'un kit qui ont leur propre son.
fn pads(kit: &Kit) -> Vec<(u8, String)> {
    let single = kit.pads.iter().filter(|pad| pad.low == pad.high);
    let mut pads: Vec<_> = single.map(|pad| (pad.low, pad.sound.name())).collect();
    pads.sort_by_key(|(key, _)| *key);
    pads.dedup_by_key(|(key, _)| *key);
    pads
}

/// Nom d'un favori dans les réglages : un son à soi peut porter celui d'un son fourni.
fn favorite_key(name: &str, mine: bool) -> String {
    if mine {
        format!("à moi/{name}")
    } else {
        name.to_owned()
    }
}

/// Note où un son de cette famille se reconnaît.
fn usual_pitch(family: &str) -> u8 {
    match family {
        "Basses" => 40,
        _ => 60,
    }
}

#[cfg(test)]
mod tests {
    use daw_core::sound::{FilterParam, SourceKind};
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput};

    use super::*;
    use crate::sounds::bank;

    struct Bench {
        ctx: Context,
        creator: Creator,
        project: Project,
        media: Media,
        time: f64,
        shapes: Vec<eframe::egui::epaint::ClippedShape>,
        asked: Vec<Asked>,
    }

    impl Bench {
        fn new(folder: Option<PathBuf>) -> Self {
            let mut project = Project::default();
            project.add_midi_track();
            let mut creator = Creator::new(folder);
            creator.open(&mut project, 0);
            let mut bench = Self {
                ctx: Context::default(),
                creator,
                project,
                media: Media::default(),
                time: 0.0,
                shapes: Vec::new(),
                asked: Vec::new(),
            };
            bench.settle();
            bench
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1_400.0, 900.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let mut output = ctx.run_ui(input, |ui| {
                let around = (true, 48_000);
                let ctx = ui.ctx().clone();
                let (project, media) = (&mut self.project, &mut self.media);
                self.asked
                    .push(self.creator.show(&ctx, project, media, around));
            });
            output.textures_delta.clear();
            self.shapes = output.shapes;
        }

        fn settle(&mut self) {
            for _ in 0..3 {
                self.frame(Vec::new());
            }
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }

        fn place(&self, name: &str) -> Option<Pos2> {
            self.shapes.iter().rev().find_map(|clipped| {
                let Shape::Text(text) = &clipped.shape else {
                    return None;
                };
                let center = text.visual_bounding_rect().center();
                let seen = clipped.clip_rect.contains(center);
                (seen && text.galley.text() == name).then_some(center)
            })
        }

        fn click(&mut self, name: &str) {
            let place = self.place(name);
            let place = place.unwrap_or_else(|| panic!("« {name} » n'est pas affiché"));
            self.frame(vec![Event::PointerMoved(place)]);
            self.button(place, true);
            self.button(place, false);
            self.time += 1.0;
            self.settle();
        }

        fn sound(&self) -> &SoundSlot {
            self.project.tracks[0].sound.as_ref().unwrap()
        }

        /// Notes parties et arrêtées depuis le dernier appel.
        fn notes(&mut self) -> (usize, usize) {
            let commands = self.asked.drain(..).flat_map(|asked| asked.commands);
            commands.fold((0, 0), |(played, stopped), command| match command {
                Command::PlayNote { .. } => (played + 1, stopped),
                Command::StopNote { .. } => (played, stopped + 1),
                _ => panic!("commande inattendue"),
            })
        }
    }

    #[test]
    fn a_sound_is_found_chosen_and_heard() {
        let mut bench = Bench::new(None);
        bench.notes();
        bench.creator.search = "REVERBERE eglise cloche".to_owned();
        bench.settle();
        assert!(bench.place("Aucun son de ce nom.").is_some());
        bench.creator.search = "ÉGLISE cloche".to_owned();
        bench.settle();
        bench.click("Cloche d'église");
        assert_eq!(bench.sound().name, "Cloche d'église");
        assert!(bench.project.tracks[0].effects.reverb.enabled);
        bench.time += 2.0;
        bench.settle();
        assert_eq!(bench.notes(), (1, 1));
        // L'étoile, puis l'étagère des favoris.
        let left = bench.creator.area.unwrap().left();
        let row = bench
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                Shape::Text(text) if text.galley.text() == "Cloche d'église" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            });
        let star = pos2(left + 16.0, row.unwrap().y);
        bench.button(star, true);
        bench.button(star, false);
        assert!(bench.creator.favorites.contains("Cloche d'église"));
        assert!(bench.asked.iter().any(|asked| asked.favorites));
        (bench.creator.shelf, bench.creator.search) = (Shelf::Favorites, String::new());
        assert_eq!(bench.creator.rows().len(), 1);
    }

    #[test]
    fn looking_at_a_sound_changes_nothing() {
        for detailed in [false, true] {
            let mut bench = Bench::new(None);
            bench.creator.detailed = detailed;
            for sound in bank().iter().step_by(if detailed { 4 } else { 1 }) {
                let track = &mut bench.project.tracks[0];
                track.sound = Some(sound.slot());
                bench.settle();
                assert!(*bench.sound() == sound.slot(), "{}", sound.name);
            }
        }
    }

    #[test]
    fn before_and_after_swap_without_losing_anything() {
        let mut bench = Bench::new(None);
        let model = bench.sound().clone();
        bench.click("Surprise !");
        let first = bench.sound().clone();
        assert!(first.settings != model.settings);
        bench.click("Surprise !");
        let second = bench.sound().clone();
        assert!(second != first && second.settings != model.settings);
        bench.click("Avant");
        assert!(*bench.sound() == model);
        bench.click("Après");
        assert!(*bench.sound() == second);
        // Chaque surprise vient du départ, pas de la précédente.
        let (base, _) = bench.creator.surprise.as_ref().unwrap();
        assert!(base.0 == model);
    }

    #[test]
    fn a_mix_restarts_from_a_retouched_sound() {
        let mut bench = Bench::new(None);
        let model = bench.sound().clone();
        let mut whole = (model.clone(), Dress::default());
        let find = |name: &str| bank().iter().find(|s| s.name == name).unwrap().clone();
        bench.creator.mixing = Some(Mixing {
            base: whole.clone(),
            other: find("Nappe polaire"),
            part: 1.0,
            result: model.clone(),
        });
        bench.creator.mix(&mut whole);
        assert!(whole.0 == find("Nappe polaire").slot());
        bench.creator.mixing.as_mut().unwrap().part = 0.0;
        bench.creator.mix(&mut whole);
        assert!(whole.0 == model);
        // Le son change par ailleurs : il devient le premier du mélange.
        bench.project.tracks[0].sound = Some(find("Gong").slot());
        bench.settle();
        let mixing = bench.creator.mixing.as_ref().unwrap();
        assert!(mixing.base.0 == find("Gong").slot() && mixing.part == 0.0);
        assert!(*bench.sound() == find("Gong").slot());
    }

    #[test]
    fn the_keyboard_plays_one_note_while_held() {
        let mut bench = Bench::new(None);
        bench.notes();
        let area = bench.creator.area.unwrap();
        let key = pos2(area.center().x + 100.0, area.bottom() - 30.0);
        bench.frame(vec![Event::PointerMoved(key)]);
        bench.button(key, true);
        bench.settle();
        assert_eq!(bench.notes(), (1, 0));
        bench.frame(vec![Event::PointerMoved(key + vec2(90.0, 0.0))]);
        bench.settle();
        assert_eq!(bench.notes(), (1, 1));
        bench.button(key + vec2(90.0, 0.0), false);
        bench.settle();
        assert_eq!(bench.notes(), (0, 1));
    }

    #[test]
    fn the_window_follows_its_track_and_closes_with_it() {
        let mut bench = Bench::new(None);
        bench.project.add_midi_track();
        bench.project.tracks.swap(0, 1);
        bench.settle();
        assert_eq!(bench.creator.track(&bench.project), Some(1));
        bench.creator.playing = Playing::Brief(60, None);
        bench.settle();
        bench.notes();
        bench.project.tracks.pop();
        bench.settle();
        assert_eq!(bench.notes(), (0, 1));
        assert!(bench.creator.open.is_none());
    }

    #[test]
    fn a_saved_sound_joins_mine() {
        let folder = std::env::temp_dir().join(format!("rustudio-crea-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let mut bench = Bench::new(Some(folder.clone()));
        let cutoff = Param::Filter(0, FilterParam::Cutoff);
        let slot = bench.project.tracks[0].sound.as_mut().unwrap();
        slot.settings.set(cutoff, 777.0);
        bench.settle();
        bench.click("Enregistrer…");
        bench.creator.typed = "À moi".to_owned();
        bench.settle();
        bench.click("Garder dans mes sons");
        bench.creator.shelf = Shelf::Mine;
        let rows = bench.creator.rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.settings.get(cutoff), 777.0);
        assert_eq!(bench.sound().name, "À moi");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_sound_becomes_a_heard_sample() {
        let kick = bank().iter().find(|s| s.name == "Kick house").unwrap();
        let mut project = Project::default();
        project.add_midi_track();
        let note = crate::project::Note {
            start: 0.0,
            length: 0.2,
            pitch: 60,
            velocity: 1.0,
        };
        let source = project.to_sample(kick.slot(), Default::default(), note);
        let setup = crate::sync::full_setup(&source, &Media::default(), 48_000);
        let mut peak = 0.0_f32;
        let mut frames = 0;
        daw_core::render_offline::<std::io::Error>(48_000, setup, 1.0, |left, _| {
            frames += left.len();
            peak = left.iter().fold(peak, |peak, s| peak.max(s.abs()));
            Ok(())
        })
        .unwrap();
        assert!((0.2..1.0).contains(&peak), "{peak}");
        assert!(frames < 48_000 * 2, "{frames}");
        assert!(source.tracks.len() == 1 && kick.settings.sources[0] != SourceKind::Off);
    }

    #[test]
    fn the_drawing_of_a_steady_sound_stands_still() {
        let wave = |late: usize| -> Vec<f32> {
            let point = |i: usize| ((i + late) as f32 * 0.05).sin();
            (0..4_096).map(point).collect()
        };
        for late in [0, 31, 77] {
            assert!(steady(&wave(late), 1_200)[0].abs() < 0.05);
        }
        assert_eq!(steady(&[0.0; 100], 400).len(), 100);
    }
}
