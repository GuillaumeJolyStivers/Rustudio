//! Kit de l'échantillonneur : les sons d'une piste et les touches qui les jouent.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use daw_core::synth::{ENVELOPE_RANGE, MAX_PITCH};
use daw_core::{Bank, Drum, Zone};
use eframe::egui::{
    Button, Checkbox, Color32, ComboBox, DragValue, Grid, RichText, Slider, Ui, vec2,
};
use serde::{Deserialize, Serialize};

use crate::media::{Media, file_name};
use crate::project::{GAIN_CEILING_DB, GAIN_FLOOR_DB, fader_gain};

const MAX_PADS: usize = 128;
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
        Drum::Kick => "Grosse caisse",
        Drum::Snare => "Caisse claire",
        Drum::Rim => "Bord de caisse",
        Drum::Clap => "Claquement",
        Drum::ClosedHat => "Charleston fermé",
        Drum::OpenHat => "Charleston ouvert",
        Drum::Tom => "Tom",
        Drum::Crash => "Crash",
        Drum::Ride => "Ride",
        Drum::Cowbell => "Cloche",
    }
}

/// Son et étendue de touches.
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
        }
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
                self.pads[index].sound = sound;
                self.pads[index].root = key;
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
            })
        });
        Arc::new(Bank::new(zones.collect(), self.release_ms / 1_000.0))
    }
}

fn clamp(value: f32, range: RangeInclusive<f32>) -> f32 {
    value.clamp(*range.start(), *range.end())
}

/// Nom français d'une touche : 60 est le do 3.
pub fn key_name(key: u8) -> String {
    const NAMES: [&str; 12] = [
        "Do", "Do#", "Ré", "Ré#", "Mi", "Fa", "Fa#", "Sol", "Sol#", "La", "La#", "Si",
    ];
    let name = NAMES[usize::from(key % 12)];
    format!("{name}{}", i32::from(key) / 12 - 2)
}

fn key_control(value: &mut u8, range: RangeInclusive<u8>) -> DragValue<'_> {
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
    let mut heard = None;
    ui.horizontal(|ui| {
        if ui
            .button("Ajouter…")
            .on_hover_text("Un fichier audio par touche")
            .clicked()
            && let Some(paths) = rfd::FileDialog::new()
                .add_filter("Audio", &crate::app::AUDIO_EXTENSIONS)
                .pick_files()
            && let Some(first) = kit.add(paths, None)
        {
            *selected = first;
        }
        if ui
            .button("Batterie")
            .on_hover_text("Remplace tout par la batterie intégrée")
            .clicked()
        {
            *kit = Kit::drums();
        }
    });
    ui.weak("Ou déposez ici des fichiers audio, sur une touche ou sur cette liste.");
    let mut removed = false;
    if let Some(pad) = kit.pads.get_mut(*selected) {
        ui.group(|ui| removed = pad_editor(ui, pad, media));
    }
    if removed {
        kit.pads.remove(*selected);
    }
    if kit.pads.iter().any(|pad| !pad.one_shot) {
        ui.horizontal(|ui| {
            ui.spacing_mut().slider_width = 70.0;
            ui.label("Extinction");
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
    for index in order {
        let pad = &kit.pads[index];
        let mut text = RichText::new(format!("{}  {}", pad.keys(), pad.sound.name()));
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
        return Some("Fichier illisible ou introuvable");
    }
    let audio = media.get(path)?;
    audio
        .clip
        .samples()
        .is_none()
        .then_some("Trop long : 30 secondes au plus")
}

/// Vrai si le son est à retirer.
fn pad_editor(ui: &mut Ui, pad: &mut Pad, media: &Media) -> bool {
    let mut removed = false;
    ui.horizontal(|ui| {
        removed = ui
            .small_button("×")
            .on_hover_text("Retirer ce son")
            .clicked();
        let name = eframe::egui::Label::new(RichText::new(pad.sound.name()).strong());
        ui.add(name.truncate());
    });
    if let Some(problem) = problem(pad, media) {
        ui.colored_label(ui.visuals().error_fg_color, problem);
    }
    Grid::new("pad").num_columns(2).show(ui, |ui| {
        ui.label("Touches");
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
            ui.label("à");
            ui.add(key_control(&mut pad.high, pad.low..=MAX_PITCH));
        });
        ui.end_row();
        ui.label("Origine");
        ui.horizontal(|ui| {
            ui.add(key_control(&mut pad.root, 0..=MAX_PITCH))
                .on_hover_text("Touche où le son garde sa hauteur");
        });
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
        ui.label("Panoramique");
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
        ui.label("Groupe");
        let name = |group: u8| match group {
            0 => "Aucun".to_owned(),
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
            .on_hover_text("Deux sons du même groupe se coupent, comme un charleston");
        ui.end_row();
    });
    if ui
        .small_button("Tout le clavier")
        .on_hover_text("Transpose le son sur tout le clavier, tant que la touche est tenue")
        .clicked()
    {
        (pad.low, pad.high, pad.root) = (0, MAX_PITCH, MIDDLE_KEY);
        pad.one_shot = false;
    }
    ui.add(Checkbox::new(&mut pad.one_shot, "Jouer en entier"))
        .on_hover_text("Même si la touche est relâchée");
    removed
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
