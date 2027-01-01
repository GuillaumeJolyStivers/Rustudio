//! Kit de l'échantillonneur : les sons d'une piste et les touches qui les jouent.

use daw_core::lang::percent_sign;
use daw_core::tr;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use daw_core::synth::{ENVELOPE_RANGE, MAX_PITCH};
use daw_core::{Bank, Drum, Envelope, Zone};
use eframe::egui::{
    Button, Checkbox, Color32, ComboBox, DragValue, Grid, RichText, ScrollArea, Slider, Ui, vec2,
};
use serde::{Deserialize, Serialize};

use crate::harmony::NOTE_NAMES;
use crate::media::{Media, file_name};
use crate::names::Says;
use crate::pad_loop::{self, PadLoop};
use crate::project::{GAIN_CEILING_DB, GAIN_FLOOR_DB, fader_gain};
use crate::sample_names;

const MAX_PADS: usize = 512;
/// Sons affichés sans défilement propre.
const SHOWN_PADS: usize = 24;
/// Extinction d'un instrument chargé en une fois : celle d'un piano.
const INSTRUMENT_RELEASE_MS: f32 = 250.0;
/// Touche du premier son ajouté : la grosse caisse des batteries MIDI.
const FIRST_KEY: u8 = 36;
/// Touche d'origine d'un son étendu à tout le clavier : le do central.
const MIDDLE_KEY: u8 = 60;
const CHOKE_GROUPS: RangeInclusive<u8> = 0..=8;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Sound {
    /// De la batterie intégrée.
    Drum(Drum),
    File(PathBuf),
}

impl Sound {
    pub fn name(&self) -> String {
        match self {
            Self::Drum(drum) => drum_name(*drum).to_owned(),
            Self::File(path) => file_name(path),
        }
    }
}

fn drum_name(drum: Drum) -> &'static str {
    match drum {
        Drum::Kick => tr!("Grosse caisse", "Kick drum"),
        Drum::Snare => tr!("Caisse claire", "Snare"),
        Drum::Rim => tr!("Bord de caisse", "Rim"),
        Drum::Clap => tr!("Claquement", "Clap"),
        Drum::ClosedHat => tr!("Charleston fermé", "Closed hi-hat"),
        Drum::OpenHat => tr!("Charleston ouvert", "Open hi-hat"),
        Drum::Tom => "Tom",
        Drum::Crash => "Crash",
        Drum::Ride => "Ride",
        Drum::Cowbell => tr!("Cloche", "Cowbell"),
    }
}

/// Volume d'un son dans le temps, à la place de l'extinction commune.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PadEnvelope {
    pub attack_ms: f32,
    pub decay_ms: f32,
    /// De 0 à 1.
    pub sustain: f32,
    pub release_ms: f32,
}

impl Default for PadEnvelope {
    fn default() -> Self {
        Self {
            attack_ms: 1.0,
            decay_ms: 500.0,
            sustain: 1.0,
            release_ms: 250.0,
        }
    }
}

const ANY_VELOCITY: [f32; 2] = [0.0, 1.0];

fn any_velocity() -> [f32; 2] {
    ANY_VELOCITY
}

fn full() -> f32 {
    1.0
}

/// Son, et étendue de touches et de forces.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pad {
    pub sound: Sound,
    pub low: u8,
    pub high: u8,
    /// Touche où le son garde sa hauteur.
    pub root: u8,
    pub gain_db: f32,
    pub pan: f32,
    /// Joue le son en entier, même si la touche est relâchée.
    pub one_shot: bool,
    /// Deux sons du même groupe se coupent ; 0 : aucun.
    pub choke: u8,
    /// Forces qui jouent ce son, bornes comprises, de 0 à 1.
    #[serde(default = "any_velocity")]
    pub velocities: [f32; 2],
    /// Part de la force dans le volume.
    #[serde(default = "full")]
    pub dynamics: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub looped: Option<PadLoop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelope: Option<PadEnvelope>,
}

impl Pad {
    fn new(sound: Sound, key: u8) -> Self {
        Self {
            sound,
            low: key,
            high: key,
            root: key,
            gain_db: 0.0,
            pan: 0.0,
            one_shot: true,
            choke: 0,
            velocities: ANY_VELOCITY,
            dynamics: 1.0,
            looped: None,
            envelope: None,
        }
    }

    /// Force la plus proche qui joue ce son et non la couche du dessous.
    pub fn audible(&self, velocity: f32) -> f32 {
        let [soft, loud] = self.velocities;
        let soft = if soft > 0.0 { soft + 0.005 } else { soft };
        velocity.max(soft).min(loud)
    }

    fn same_keys(&self, other: &Self) -> bool {
        (self.low, self.high) == (other.low, other.high)
    }

    pub fn holds(&self, key: u8) -> bool {
        (self.low..=self.high).contains(&key)
    }

    fn keys(&self) -> String {
        if self.low == self.high {
            key_name(self.low)
        } else {
            format!("{}-{}", key_name(self.low), key_name(self.high))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Kit {
    pub pads: Vec<Pad>,
    /// Extinction d'une touche relâchée.
    pub release_ms: f32,
}

impl Default for Kit {
    fn default() -> Self {
        Self {
            pads: Vec::new(),
            release_ms: 80.0,
        }
    }
}

impl Kit {
    /// Vrai si le kit joue des sons de la batterie intégrée.
    pub fn has_drums(&self) -> bool {
        let mut sounds = self.pads.iter().map(|pad| &pad.sound);
        sounds.any(|sound| matches!(sound, Sound::Drum(_)))
    }

    /// Batterie intégrée, aux touches de la norme General MIDI. Les percussions que
    /// ses dix sons n'imitent pas prennent le plus proche.
    pub fn drums() -> Self {
        use Drum::*;
        // Touche, son, transposition, volume, panoramique, groupe.
        const PADS: [(u8, Drum, i8, f32, f32, u8); 41] = [
            (35, Kick, -2, 0.0, 0.0, 0),
            (36, Kick, 0, 0.0, 0.0, 0),
            (37, Rim, 0, -6.0, 0.0, 0),
            (38, Snare, 0, -2.0, 0.0, 0),
            (39, Clap, 0, -5.0, 0.0, 0),
            (40, Snare, 2, -2.0, 0.0, 0),
            (41, Tom, -7, -3.0, 0.4, 0),
            (42, ClosedHat, 0, -10.0, -0.3, 1),
            (43, Tom, -5, -3.0, 0.3, 0),
            (44, ClosedHat, -3, -13.0, -0.3, 1),
            (45, Tom, -2, -3.0, 0.15, 0),
            (46, OpenHat, 0, -11.0, -0.3, 1),
            (47, Tom, 0, -3.0, 0.0, 0),
            (48, Tom, 3, -3.0, -0.15, 0),
            (49, Crash, 0, -9.0, -0.4, 0),
            (50, Tom, 6, -3.0, -0.3, 0),
            (51, Ride, 0, -12.0, 0.4, 0),
            (52, Crash, -4, -9.0, 0.4, 0),
            (53, Ride, 5, -12.0, 0.4, 0),
            (54, ClosedHat, 4, -10.0, 0.2, 0),
            (55, Crash, 6, -10.0, -0.2, 0),
            (56, Cowbell, 0, -10.0, 0.2, 0),
            (57, Crash, 2, -9.0, 0.4, 0),
            (59, Ride, -2, -12.0, 0.4, 0),
            (60, Tom, 14, -6.0, 0.3, 0),
            (61, Tom, 10, -6.0, 0.3, 0),
            (62, Tom, 9, -8.0, -0.3, 0),
            (63, Tom, 7, -6.0, -0.3, 0),
            (64, Tom, 2, -6.0, -0.3, 0),
            (65, Snare, 7, -7.0, 0.3, 0),
            (66, Snare, 3, -7.0, 0.3, 0),
            (67, Cowbell, 7, -12.0, -0.3, 0),
            (68, Cowbell, 3, -12.0, -0.3, 0),
            (69, ClosedHat, 2, -12.0, 0.3, 0),
            (70, ClosedHat, 7, -12.0, 0.3, 0),
            (75, Rim, 5, -8.0, 0.2, 0),
            (76, Rim, 2, -8.0, 0.2, 0),
            (77, Rim, -3, -8.0, 0.2, 0),
            (80, Ride, 12, -16.0, -0.3, 2),
            (81, Ride, 10, -14.0, -0.3, 2),
            (82, ClosedHat, 5, -12.0, 0.3, 0),
        ];
        let pads = PADS.map(|(key, drum, shift, gain_db, pan, choke)| Pad {
            root: key.saturating_add_signed(-shift),
            gain_db,
            pan,
            choke,
            ..Pad::new(Sound::Drum(drum), key)
        });
        Self {
            pads: pads.into(),
            ..Default::default()
        }
    }

    /// Fichiers utilisés.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.pads.iter().filter_map(|pad| match &pad.sound {
            Sound::File(path) => Some(path.as_path()),
            Sound::Drum(_) => None,
        })
    }

    pub fn files_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        self.pads.iter_mut().filter_map(|pad| match &mut pad.sound {
            Sound::File(path) => Some(path),
            Sound::Drum(_) => None,
        })
    }

    /// Premier son de cette touche : celui qui sera joué.
    pub fn pad_at(&self, key: u8) -> Option<usize> {
        self.pads.iter().position(|pad| pad.holds(key))
    }

    /// Ajoute des fichiers, un par touche à partir de `key` ; sans touche donnée, sur
    /// les premières libres. Un son seul sur sa touche est remplacé et garde ses
    /// réglages. Renvoie le rang du premier ajouté.
    pub fn add(&mut self, files: Vec<PathBuf>, key: Option<u8>) -> Option<usize> {
        let mut first = None;
        let mut next = key;
        for path in files {
            let free = || (FIRST_KEY..=MAX_PITCH).find(|key| self.pad_at(*key).is_none());
            let Some(key) = next.or_else(free) else {
                break;
            };
            let sound = Sound::File(path);
            let alone = self
                .pads
                .iter()
                .position(|pad| pad.low == key && pad.high == key);
            let index = if let Some(index) = alone {
                // Les autres couches de cette touche partent avec l'ancien son.
                let is_layer =
                    |rank: usize, pad: &Pad| rank > index && (pad.low, pad.high) == (key, key);
                let ranks = self.pads.iter().enumerate();
                let gone = ranks.filter(|(rank, pad)| {
                    is_layer(*rank, pad) && first.is_some_and(|first| *rank < first)
                });
                let gone = gone.count();
                first = first.map(|first| first - gone);
                let mut rank = 0;
                self.pads.retain(|pad| {
                    rank += 1;
                    !is_layer(rank - 1, pad)
                });
                let pad = &mut self.pads[index];
                (pad.sound, pad.root) = (sound, key);
                (pad.velocities, pad.looped) = (ANY_VELOCITY, None);
                index
            } else if self.pads.len() < MAX_PADS {
                // Devant : l'emporte sur une étendue qui contient cette touche.
                self.pads.insert(0, Pad::new(sound, key));
                first = first.map(|index| index + 1);
                0
            } else {
                break;
            };
            first.get_or_insert(index);
            next = match next {
                Some(MAX_PITCH) => break,
                Some(key) => Some(key + 1),
                None => None,
            };
        }
        first
    }

    /// Instrument dont les fichiers disent la note et la force. `None` si leurs noms ne
    /// disent rien.
    pub fn instrument(files: &[PathBuf]) -> Option<Self> {
        let notes = sample_names::arrange(files);
        let mut kit = Self {
            pads: Vec::new(),
            release_ms: INSTRUMENT_RELEASE_MS,
        };
        for (rank, note) in notes.iter().enumerate() {
            // Chaque son couvre la moitié du chemin vers ses voisins.
            let low = match rank.checked_sub(1) {
                Some(before) => u8::midpoint(notes[before].key, note.key) + 1,
                None => 0,
            };
            let next = notes.get(rank + 1);
            let high = next.map_or(MAX_PITCH, |next| u8::midpoint(note.key, next.key));
            let count = note.files.len();
            for (layer, path) in note.files.iter().enumerate() {
                kit.pads.push(Pad {
                    low,
                    high,
                    one_shot: false,
                    velocities: layer_range(layer, count),
                    // Le son porte déjà une partie de la force.
                    dynamics: if count > 1 { 0.5 } else { 1.0 },
                    ..Pad::new(Sound::File(path.clone()), note.key)
                });
            }
        }
        (!kit.pads.is_empty() && kit.pads.len() <= MAX_PADS).then_some(kit)
    }

    /// Ajoute des fichiers posés sans touche précise. Une série de notes devient un
    /// instrument, si rien n'est à perdre.
    pub fn receive(&mut self, files: Vec<PathBuf>, key: Option<u8>) -> Option<usize> {
        let is_free = self.files().next().is_none();
        if key.is_none()
            && is_free
            && sample_names::is_instrument(&files)
            && let Some(kit) = Self::instrument(&files)
        {
            *self = kit;
            return Some(0);
        }
        self.add(files, key)
    }

    /// Ajoute des couches aux touches d'un son, des plus douces aux plus fortes, et
    /// partage les forces entre toutes. Renvoie le rang de la première.
    pub fn add_layers(&mut self, index: usize, files: Vec<PathBuf>) -> Option<usize> {
        let model = self.pads.get(index)?.clone();
        let room = MAX_PADS.saturating_sub(self.pads.len());
        let place = self.pads.iter().rposition(|pad| pad.same_keys(&model))? + 1;
        let added: Vec<_> = files
            .into_iter()
            .take(room)
            .map(|path| Pad {
                sound: Sound::File(path),
                looped: None,
                ..model.clone()
            })
            .collect();
        let first = (!added.is_empty()).then_some(place)?;
        self.pads.splice(place..place, added);
        let mut layers: Vec<_> = self
            .pads
            .iter_mut()
            .filter(|pad| pad.same_keys(&model))
            .collect();
        let count = layers.len();
        for (rank, pad) in layers.iter_mut().enumerate() {
            pad.velocities = layer_range(rank, count);
        }
        Some(first)
    }

    /// Vrai si le kit peut monter ou descendre d'autant de demi-tons.
    fn can_shift(&self, shift: i8) -> bool {
        let mut roots = self.pads.iter().map(|pad| pad.root);
        !self.pads.is_empty()
            && roots.all(|root| {
                root.checked_add_signed(shift)
                    .is_some_and(|root| root <= MAX_PITCH)
            })
    }

    /// Change de touches tous les sons. Le premier et le dernier couvrent toujours le
    /// bout du clavier.
    fn shift(&mut self, shift: i8) {
        for pad in &mut self.pads {
            let moved = |key: u8| key.saturating_add_signed(shift).min(MAX_PITCH);
            pad.root = moved(pad.root);
            if pad.low > 0 {
                pad.low = moved(pad.low);
            }
            if pad.high < MAX_PITCH {
                pad.high = moved(pad.high);
            }
        }
    }

    pub fn sanitize(&mut self) {
        self.pads.truncate(MAX_PADS);
        self.release_ms = clamp(self.release_ms, ENVELOPE_RANGE);
        for pad in &mut self.pads {
            pad.high = pad.high.min(MAX_PITCH);
            pad.low = pad.low.min(pad.high);
            pad.root = pad.root.min(MAX_PITCH);
            pad.gain_db = clamp(pad.gain_db, GAIN_FLOOR_DB..=GAIN_CEILING_DB);
            pad.pan = clamp(pad.pan, -1.0..=1.0);
            pad.choke = pad.choke.min(*CHOKE_GROUPS.end());
            pad.dynamics = clamp(pad.dynamics, 0.0..=1.0);
            let [soft, loud] = pad.velocities.map(|velocity| clamp(velocity, 0.0..=1.0));
            pad.velocities = [soft, loud.max(soft)];
            pad.looped = pad.looped.and_then(PadLoop::sanitized);
            if let Some(envelope) = &mut pad.envelope {
                for time in [
                    &mut envelope.attack_ms,
                    &mut envelope.decay_ms,
                    &mut envelope.release_ms,
                ] {
                    *time = clamp(*time, ENVELOPE_RANGE);
                }
                envelope.sustain = clamp(envelope.sustain, 0.0..=1.0);
            }
        }
    }

    /// Ce que joue le moteur. Les sons encore absents sont laissés de côté.
    pub fn bank(&self, media: &Media) -> Arc<Bank> {
        let zones = self.pads.iter().filter_map(|pad| {
            Some(Zone {
                clip: media.sound(&pad.sound)?,
                low: pad.low,
                high: pad.high,
                root: pad.root,
                gain: fader_gain(pad.gain_db),
                pan: pad.pan,
                one_shot: pad.one_shot,
                choke: pad.choke,
                velocities: pad.velocities,
                dynamics: pad.dynamics,
                looped: pad.looped.map(|looped| looped.frames(media.sample_rate())),
                envelope: pad.envelope.map(|envelope| Envelope {
                    attack: envelope.attack_ms / 1_000.0,
                    decay: envelope.decay_ms / 1_000.0,
                    sustain: envelope.sustain,
                    release: envelope.release_ms / 1_000.0,
                }),
            })
        });
        Arc::new(Bank::new(zones.collect(), self.release_ms / 1_000.0))
    }
}

/// Part des forces d'une couche.
fn layer_range(rank: usize, count: usize) -> [f32; 2] {
    [rank, rank + 1].map(|edge| edge as f32 / count as f32)
}

fn clamp(value: f32, range: RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

/// Nom d'une touche : 60 est le do 3.
pub fn key_name(key: u8) -> String {
    let name = NOTE_NAMES[usize::from(key % 12)].get();
    format!("{name}{}", i32::from(key) / 12 - 2)
}

pub fn key_control(value: &mut u8, range: RangeInclusive<u8>) -> DragValue<'_> {
    DragValue::new(value)
        .range(range)
        .speed(0.1)
        .custom_formatter(|key, _| key_name(key as u8))
        .custom_parser(parse_key)
}

/// « Do3 », « sol#2 », ou un numéro.
fn parse_key(text: &str) -> Option<f64> {
    let text = text.trim();
    if let Ok(number) = text.parse() {
        return Some(number);
    }
    let named = |key: &u8| key_name(*key).to_lowercase() == text.to_lowercase();
    (0..=MAX_PITCH).find(named).map(f64::from)
}

/// Réglages du kit. `selected` : rang du son choisi. Renvoie la touche à faire
/// entendre tant que le bouton de la souris est tenu.
pub fn editor(ui: &mut Ui, kit: &mut Kit, selected: &mut usize, media: &Media) -> Option<u8> {
    let unnamed = ui.scope_id().with("unnamed");
    ui.horizontal_wrapped(|ui| {
        if ui
            .button(tr!("Ajouter…", "Add…"))
            .on_hover_text(tr!("Un fichier audio par touche", "One audio file per key"))
            .clicked()
            && let Some(paths) = pick_sounds()
            && let Some(first) = kit.receive(paths, None)
        {
            *selected = first;
        }
        if ui
            .button("Instrument…")
            .on_hover_text(tr!(
                "Remplace tout par un instrument échantillonné. Le nom des fichiers \
                 donne la note et la force : « Piano C4 mf », « A0v12 », « sol#2 fort \
                 »",
                "Replaces everything with a sampled instrument. File names give the \
                 note and the velocity: “Piano C4 mf”, “A0v12”, “G#2 loud”"
            ))
            .clicked()
            && let Some(paths) = pick_sounds()
        {
            let loaded = Kit::instrument(&paths);
            ui.data_mut(|data| data.insert_temp(unnamed, loaded.is_none()));
            if let Some(loaded) = loaded {
                (*kit, *selected) = (loaded, 0);
            }
        }
        if ui
            .button(tr!("Batterie", "Drums"))
            .on_hover_text(tr!(
                "Remplace tout par la batterie intégrée",
                "Replaces everything with the built-in drums"
            ))
            .clicked()
        {
            *kit = Kit::drums();
        }
    });
    if ui.data(|data| data.get_temp(unnamed).unwrap_or(false)) {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            tr!(
                "Aucune note lue dans ces noms : utilisez « Ajouter… ».",
                "No notes read from these names: use “Add…”."
            ),
        );
    }
    ui.weak(tr!(
        "Ou déposez ici des fichiers audio, sur une touche ou sur cette liste.",
        "Or drop audio files here, on a key or on this list."
    ));
    let mut asked = None;
    if let Some(pad) = kit.pads.get_mut(*selected) {
        ui.group(|ui| asked = pad_editor(ui, pad, media));
    }
    match asked {
        Some(Asked::Remove) => {
            kit.pads.remove(*selected);
        }
        Some(Asked::Layers) => {
            if let Some(paths) = pick_sounds()
                && let Some(first) = kit.add_layers(*selected, paths)
            {
                *selected = first;
            }
        }
        None => {}
    }
    if kit.pads.len() > 1 {
        ui.horizontal(|ui| {
            ui.label(tr!("Octave du kit", "Octave of the kit"));
            for (shift, name, hint) in [
                (-12, "−", tr!("Octave plus bas", "Octave down")),
                (12, "+", tr!("Octave plus haut", "Octave up")),
            ] {
                let button = ui
                    .add_enabled(kit.can_shift(shift), Button::new(name).small())
                    .says(hint);
                if button.clicked() {
                    kit.shift(shift);
                }
            }
        });
    }
    if kit
        .pads
        .iter()
        .any(|pad| !pad.one_shot && pad.envelope.is_none())
    {
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 70.0;
            ui.label(tr!("Extinction", "Release"));
            ui.add(
                Slider::new(&mut kit.release_ms, ENVELOPE_RANGE)
                    .logarithmic(true)
                    .fixed_decimals(0)
                    .suffix(" ms"),
            );
        });
    }
    // Dans l'ordre des touches ; le rang, lui, dit qui l'emporte.
    let mut order: Vec<usize> = (0..kit.pads.len()).collect();
    order.sort_by_key(|index| (kit.pads[*index].low, *index));
    if order.len() > SHOWN_PADS {
        let height = ui.spacing().interact_size.y;
        let shown = SHOWN_PADS as f32 / 2.0 * height;
        ScrollArea::vertical()
            .id_salt("pads")
            // Dans un volet qui défile déjà, la hauteur serait sinon presque nulle.
            .min_scrolled_height(shown)
            .max_height(shown)
            .max_width(ui.available_width() - ui.spacing().scroll.allocated_width())
            .show_rows(ui, height, order.len(), |ui, rows| {
                pad_list(ui, kit, &order[rows], selected, media)
            })
            .inner
    } else {
        pad_list(ui, kit, &order, selected, media)
    }
}

fn pick_sounds() -> Option<Vec<PathBuf>> {
    rfd::FileDialog::new()
        .add_filter("Audio", &crate::app::AUDIO_EXTENSIONS)
        .pick_files()
}

/// Renvoie la touche à faire entendre.
fn pad_list(
    ui: &mut Ui,
    kit: &Kit,
    order: &[usize],
    selected: &mut usize,
    media: &Media,
) -> Option<u8> {
    let mut heard = None;
    for index in order.iter().copied() {
        let pad = &kit.pads[index];
        let mut text = format!("{}  {}", pad.keys(), pad.sound.name());
        if pad.velocities != ANY_VELOCITY {
            let [soft, loud] = pad.velocities.map(|velocity| velocity * 100.0);
            text = format!(
                "{}  {soft:.0}-{loud:.0} %  {}",
                pad.keys(),
                pad.sound.name()
            );
        }
        let mut text = RichText::new(text);
        if problem(pad, media).is_some() {
            text = text.color(ui.visuals().error_fg_color);
        }
        let row = Button::selectable(*selected == index, text).truncate();
        let row = ui.add(row.min_size(vec2(ui.available_width(), 0.0)));
        if row.is_pointer_button_down_on() {
            *selected = index;
            heard = Some(pad.root.clamp(pad.low, pad.high));
        }
    }
    heard
}

/// Pourquoi un son restera muet.
fn problem(pad: &Pad, media: &Media) -> Option<&'static str> {
    let Sound::File(path) = &pad.sound else {
        return None;
    };
    if media.has_failed(path) {
        return Some(tr!(
            "Fichier illisible ou introuvable",
            "File unreadable or not found"
        ));
    }
    let audio = media.get(path)?;
    audio.clip.samples().is_none().then_some(tr!(
        "Trop long : 30 secondes au plus",
        "Too long: 30 seconds at most"
    ))
}

/// Ce que l'éditeur d'un son demande au kit.
enum Asked {
    Remove,
    Layers,
}

fn percent(value: &mut f32, range: RangeInclusive<f32>) -> DragValue<'_> {
    DragValue::new(value)
        .range(range)
        .speed(0.005)
        .custom_formatter(|value, _| format!("{:.0}{}", value * 100.0, percent_sign()))
        .custom_parser(|text| {
            let number = text.trim().trim_end_matches('%').trim_end();
            Some(number.parse::<f64>().ok()? / 100.0)
        })
}

fn pad_editor(ui: &mut Ui, pad: &mut Pad, media: &Media) -> Option<Asked> {
    let mut asked = None;
    ui.horizontal(|ui| {
        if ui
            .small_button("×")
            .says(tr!("Retirer ce son", "Remove this sound"))
            .clicked()
        {
            asked = Some(Asked::Remove);
        }
        let name = eframe::egui::Label::new(RichText::new(pad.sound.name()).strong());
        ui.add(name.truncate());
    });
    if let Some(problem) = problem(pad, media) {
        ui.colored_label(ui.visuals().error_fg_color, problem);
    }
    let spacing = vec2(4.0, ui.spacing().item_spacing.y);
    Grid::new("pad")
        .num_columns(2)
        .spacing(spacing)
        .show(ui, |ui| {
            ui.label(tr!("Touches", "Keys"));
            ui.horizontal(|ui| {
                let single = pad.low == pad.high;
                let before = pad.low;
                if ui.add(key_control(&mut pad.low, 0..=MAX_PITCH)).changed() {
                    if single {
                        // Déplace le son, sans changer sa hauteur.
                        let shift = pad.low as i8 - before as i8;
                        pad.root = pad.root.saturating_add_signed(shift).min(MAX_PITCH);
                        pad.high = pad.low;
                    }
                    pad.high = pad.high.max(pad.low);
                }
                ui.label(tr!("à", "to"));
                ui.add(key_control(&mut pad.high, pad.low..=MAX_PITCH));
            });
            ui.end_row();
            ui.label(tr!("Origine", "Root"));
            ui.horizontal(|ui| {
                ui.add(key_control(&mut pad.root, 0..=MAX_PITCH))
                    .on_hover_text(tr!("Touche où le son garde sa hauteur", "Key at which the sound keeps its pitch"));
            });
            ui.end_row();
            ui.label(tr!("Forces", "Velocities"));
            ui.horizontal(|ui| {
                let loud = pad.velocities[1];
                ui.add(percent(&mut pad.velocities[0], 0.0..=loud))
                    .on_hover_text(tr!("Force à partir de laquelle ce son est joué", "Velocity from which this sound is played"));
                ui.label(tr!("à", "to"));
                let soft = pad.velocities[0];
                ui.add(percent(&mut pad.velocities[1], soft..=1.0));
            });
            ui.end_row();
            ui.label(tr!("Nuance", "Dynamics"));
            ui.add(percent(&mut pad.dynamics, 0.0..=1.0)).on_hover_text(
                tr!("Part de la force dans le volume : à 0 %, le son garde toujours le \
                     même niveau", "Share of the velocity in the volume: at 0%, the sound always \
                                    keeps the same level"),
            );
            ui.end_row();
            ui.label("Volume");
            ui.add(
                DragValue::new(&mut pad.gain_db)
                    .range(GAIN_FLOOR_DB..=GAIN_CEILING_DB)
                    .speed(0.1)
                    .fixed_decimals(1)
                    .suffix(" dB"),
            );
            ui.end_row();
            ui.label(tr!("Panoramique", "Pan"));
            let mut pan = pad.pan * 100.0;
            if ui
                .add(
                    DragValue::new(&mut pan)
                        .range(-100.0..=100.0)
                        .fixed_decimals(0),
                )
                .changed()
            {
                pad.pan = pan / 100.0;
            }
            ui.end_row();
            ui.label(tr!("Groupe", "Group"));
            let name = |group: u8| match group {
                0 => tr!("Aucun", "None").to_owned(),
                group => group.to_string(),
            };
            ComboBox::from_id_salt("choke")
                .selected_text(name(pad.choke))
                .width(60.0)
                .show_ui(ui, |ui| {
                    for group in CHOKE_GROUPS {
                        ui.selectable_value(&mut pad.choke, group, name(group));
                    }
                })
                .response
                .on_hover_text(tr!("Deux sons du même groupe se coupent, comme un charleston", "Two sounds of the same group cut each \
                                                                                                other off, like a hi-hat"));
            ui.end_row();
        });
    if ui
        .small_button(tr!("Ajouter une couche…", "Add a layer…"))
        .on_hover_text(tr!(
            "D'autres sons pour ces touches, du plus doux au plus fort. Les \
             forces sont partagées entre eux",
            "Other sounds for these keys, from softest to loudest. Velocities are \
             shared between them"
        ))
        .clicked()
    {
        asked = Some(Asked::Layers);
    }
    if ui
        .small_button(tr!("Tout le clavier", "Whole keyboard"))
        .on_hover_text(tr!(
            "Transpose le son sur tout le clavier, tant que la touche est tenue",
            "Transposes the sound over the whole keyboard, as long as the key is held"
        ))
        .clicked()
    {
        (pad.low, pad.high, pad.root) = (0, MAX_PITCH, MIDDLE_KEY);
        pad.one_shot = false;
    }
    ui.add_enabled(
        pad.looped.is_none(),
        Checkbox::new(&mut pad.one_shot, tr!("Jouer en entier", "Play in full")),
    )
    .on_hover_text(tr!(
        "Même si la touche est relâchée",
        "Even if the key is released"
    ));
    loop_editor(ui, pad, media);
    envelope_editor(ui, pad);
    asked
}

fn loop_editor(ui: &mut Ui, pad: &mut Pad, media: &Media) {
    let clip = media.sound(&pad.sound);
    let rate = media.sample_rate();
    let mut on = pad.looped.is_some();
    let toggle = ui
        .add_enabled(
            on || clip.is_some(),
            Checkbox::new(&mut on, tr!("En boucle", "Looped")),
        )
        .on_hover_text(tr!(
            "Répète une partie du son tant que la touche est tenue",
            "Repeats part of the sound as long as the key is held"
        ));
    if toggle.changed() {
        let suggested = clip.as_ref().map(|clip| PadLoop::suggested(clip, rate));
        pad.looped = suggested.filter(|_| on);
        // Sans fin, la boucle doit s'arrêter avec la touche.
        pad.one_shot &= pad.looped.is_none();
    }
    let (Some(looped), Some(clip)) = (&mut pad.looped, clip) else {
        return;
    };
    pad_loop::show(ui, looped, &clip, rate);
    let seconds = clip.frames() as f64 / f64::from(rate.max(1));
    ui.horizontal(|ui| {
        fn time(value: &mut f64, range: RangeInclusive<f64>) -> DragValue<'_> {
            DragValue::new(value)
                .range(range)
                .speed(0.001)
                .fixed_decimals(3)
                .suffix(" s")
        }
        let end = looped.end;
        ui.add(time(&mut looped.start, 0.0..=(end - 0.005).max(0.0)));
        ui.label(tr!("à", "to"));
        let start = looped.start;
        ui.add(time(
            &mut looped.end,
            start + 0.005..=seconds.max(start + 0.005),
        ));
        if ui
            .small_button(tr!("Caler", "Adjust"))
            .on_hover_text(tr!(
                "Déplace un peu la fin, là où le raccord s'entend le moins",
                "Moves the end slightly, where the join is least audible"
            ))
            .clicked()
        {
            looped.fit(&clip, rate);
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr!("Fondu", "Fade"));
        let mut fade = looped.fade * 1_000.0;
        let most = looped.start.min(looped.end - looped.start) * 1_000.0;
        let drag = DragValue::new(&mut fade)
            .range(0.0..=most)
            .fixed_decimals(0)
            .suffix(" ms");
        if ui
            .add(drag)
            .on_hover_text(tr!(
                "De la fin de la boucle vers son début",
                "From the end of the loop towards its start"
            ))
            .changed()
        {
            looped.fade = fade / 1_000.0;
        }
    });
}

fn envelope_editor(ui: &mut Ui, pad: &mut Pad) {
    let mut on = pad.envelope.is_some();
    if ui
        .checkbox(&mut on, tr!("Enveloppe propre", "Own envelope"))
        .on_hover_text(tr!(
            "Volume de ce son dans le temps, à la place de l'extinction du kit",
            "Volume of this sound over time, instead of the kit's release"
        ))
        .changed()
    {
        pad.envelope = on.then(PadEnvelope::default);
    }
    let Some(envelope) = &mut pad.envelope else {
        return;
    };
    Grid::new("pad envelope").num_columns(2).show(ui, |ui| {
        ui.spacing_mut().slider_width = 52.0;
        let time = |value| {
            Slider::new(value, ENVELOPE_RANGE)
                .logarithmic(true)
                .fixed_decimals(0)
                .suffix(" ms")
        };
        ui.label(tr!("Attaque", "Attack"));
        ui.add(time(&mut envelope.attack_ms));
        ui.end_row();
        ui.label(tr!("Déclin", "Decay"));
        ui.add(time(&mut envelope.decay_ms));
        ui.end_row();
        ui.label(tr!("Maintien", "Sustain"));
        ui.add(percent(&mut envelope.sustain, 0.0..=1.0));
        ui.end_row();
        ui.label(tr!("Extinction", "Release"));
        ui.add(time(&mut envelope.release_ms));
        ui.end_row();
    });
}

/// Couleur des noms de sons sur la grille.
pub fn name_color(ui: &Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(kit: &Kit) -> Vec<(u8, String)> {
        let mut keys: Vec<_> = kit
            .pads
            .iter()
            .map(|pad| (pad.low, pad.sound.name()))
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn dropped_files_take_one_key_each() {
        let mut kit = Kit::default();
        assert_eq!(kit.add(vec!["a.wav".into(), "b.wav".into()], None), Some(1));
        assert_eq!(kit.add(vec!["c.wav".into()], None), Some(0));
        // Sur une touche prise : remplace, sans toucher aux réglages.
        let index = kit.pad_at(37).unwrap();
        kit.pads[index].gain_db = -6.0;
        kit.add(
            vec!["d.wav".into(), "e.wav".into(), "f.wav".into()],
            Some(37),
        );
        assert_eq!(
            keys(&kit),
            [(36, "a.wav"), (37, "d.wav"), (38, "e.wav"), (39, "f.wav")]
                .map(|(key, name)| (key, name.to_owned()))
        );
        assert_eq!(kit.pads[kit.pad_at(37).unwrap()].gain_db, -6.0);
        // Au milieu d'une étendue, le nouveau l'emporte.
        let mut kit = Kit::default();
        kit.add(vec!["piano.wav".into()], Some(60));
        (kit.pads[0].low, kit.pads[0].high) = (0, 127);
        kit.add(vec!["g.wav".into()], Some(64));
        assert_eq!(kit.pads[kit.pad_at(64).unwrap()].sound.name(), "g.wav");
        assert_eq!(kit.pads[kit.pad_at(65).unwrap()].sound.name(), "piano.wav");
        assert_eq!(kit.add(vec!["h.wav".into()], None), None, "clavier plein");
        kit.add(vec!["i.wav".into(), "j.wav".into()], Some(127));
        assert_eq!(kit.pads.len(), 3);
    }

    #[test]
    fn a_folder_of_notes_becomes_a_layered_instrument() {
        let mut files: Vec<PathBuf> = Vec::new();
        for key in ["C3", "C4", "F4"] {
            for layer in ["pp", "mf", "ff"] {
                files.push(format!("piano {key} {layer}.wav").into());
            }
        }
        let mut kit = Kit::drums();
        assert_eq!(kit.receive(files.clone(), None), Some(0));
        assert_eq!(kit.pads.len(), 9);
        let ranges: Vec<_> = kit
            .pads
            .iter()
            .step_by(3)
            .map(|p| (p.low, p.high))
            .collect();
        assert_eq!(ranges, [(0, 54), (55, 62), (63, 127)]);
        assert_eq!(kit.pads[1].sound.name(), "piano C3 mf.wav");
        assert_eq!(kit.pads[2].velocities, [2.0 / 3.0, 1.0]);
        assert!(kit.pads[2].audible(0.2) > 2.0 / 3.0);
        let mut same = kit.clone();
        same.sanitize();
        assert_eq!(same, kit);
        // D'une octave à l'autre et retour ; les bouts du clavier restent couverts.
        assert!(kit.can_shift(12) && kit.can_shift(-12));
        kit.shift(12);
        assert_eq!((kit.pads[0].low, kit.pads[0].root), (0, 60));
        kit.shift(-12);
        assert_eq!(kit, same);
        // Le kit a des fichiers : la suite s'ajoute, sans rien effacer.
        kit.receive(files, None);
        assert_eq!(kit.pads.len(), 9, "clavier plein");
        assert_eq!(Kit::instrument(&["boum.wav".into()]), None);
    }

    #[test]
    fn layers_share_the_strengths_and_leave_together() {
        let mut kit = Kit::default();
        kit.add(vec!["a.wav".into(), "z.wav".into()], Some(40));
        let index = kit.pad_at(40).unwrap();
        let first = kit.add_layers(index, vec!["b.wav".into(), "c.wav".into()]);
        assert_eq!(first, Some(index + 1));
        let layers: Vec<_> = kit.pads.iter().filter(|pad| pad.holds(40)).collect();
        assert_eq!(layers.len(), 3);
        assert_eq!(layers[1].velocities, [1.0 / 3.0, 2.0 / 3.0]);
        assert_eq!(layers[2].sound.name(), "c.wav");
        kit.add(vec!["d.wav".into()], Some(40));
        assert_eq!(kit.pads.len(), 2);
        assert_eq!(kit.pads[kit.pad_at(40).unwrap()].velocities, ANY_VELOCITY);
    }

    #[test]
    fn an_older_kit_is_read_unchanged() {
        let json = r#"{"sound":{"File":"a.wav"},"low":1,"high":2,"root":1,"gain_db":0.0,
            "pan":0.0,"one_shot":true,"choke":0}"#;
        let pad: Pad = serde_json::from_str(json).unwrap();
        assert_eq!((pad.velocities, pad.dynamics), (ANY_VELOCITY, 1.0));
        assert!(pad.looped.is_none() && pad.envelope.is_none());
    }

    #[test]
    fn the_editor_shows_every_part_of_a_sound() {
        use eframe::egui::{Context, RawInput};
        let mut media = Media::default();
        media.set_sample_rate(48_000);
        let clip = daw_core::AudioClip::mono(vec![0.5; 48_000]);
        let audio = crate::media::LoadedAudio::in_memory(clip, 48_000);
        media.insert(Path::new("a.wav"), audio);
        let ctx = Context::default();
        let mut kit = Kit::default();
        kit.add(vec!["a.wav".into(); 40], None);
        kit.pads[0].envelope = Some(PadEnvelope::default());
        let clip = media.sound(&kit.pads[0].sound).unwrap();
        kit.pads[0].looped = Some(PadLoop::suggested(&clip, 48_000));
        let before = kit.clone();
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                ui.set_max_width(212.0);
                assert_eq!(editor(ui, &mut kit, &mut 0, &media), None);
                let width = ui.min_rect().width();
                assert!(width <= 212.0, "déborde : {width}");
            });
            output.textures_delta.clear();
        }
        assert_eq!(kit, before, "afficher ne change rien");
    }

    #[test]
    fn the_built_in_drums_cover_the_usual_keys() {
        let kit = Kit::drums();
        let mut same = kit.clone();
        same.sanitize();
        assert_eq!(same, kit);
        assert!((35..=57).all(|key| kit.pad_at(key).is_some()));
        let choke = |key| kit.pads[kit.pad_at(key).unwrap()].choke;
        assert!(choke(42) == choke(46) && choke(42) != 0 && choke(36) == 0);
    }

    #[test]
    fn keys_are_read_as_they_are_written() {
        for key in 0..=MAX_PITCH {
            assert_eq!(parse_key(&key_name(key)), Some(f64::from(key)));
        }
        assert_eq!(key_name(60), "Do3");
        assert_eq!(parse_key(" sol#2 "), Some(56.0));
        assert_eq!(parse_key("64"), Some(64.0));
        assert_eq!(parse_key("x"), None);
    }
}
