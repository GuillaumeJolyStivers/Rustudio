//! Modèle du projet : source de vérité de l'interface, enregistrée telle quelle.
//! Toutes les durées sont en secondes, indépendantes du périphérique audio.

use daw_core::{tr, trf};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use daw_core::effects::EffectSettings;
use daw_core::synth::{self, SynthSettings};
use daw_core::{
    ArpNote, ArpSettings, ControlPoint, Controller, DEFAULT_TEMPO, LimiterSettings, MAX_BUSES,
    MAX_PLUGINS, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Region, Signature, Strip, TempoMap, TempoMark,
    arpeggiate, bus_links_fit, fade_curve,
};
use daw_io::{InputChannels, MidiControl, MidiFile, MidiNote, MidiTrack, Performance, Shape};
use daw_plugins::{Place, PluginKey, PluginState, Wanted};
use serde::{Deserialize, Serialize};

use crate::automation::{self, Automation, PluginAutomation, Target};
use crate::curve::{Curve, Point};
use crate::folders::Folder;
use crate::harmony::Scale;
use crate::kit::Kit;
use crate::links::{self, Link, PluginLink};
use crate::media::{LoadedAudio, Media, file_name};
use crate::rhythm::{MAX_PATTERNS, Pattern, swung_steps};
use crate::sounds::SoundSlot;
use crate::stretch::Stretch;
use crate::takes::ClipTake;
use crate::versions;
use crate::volume;

pub use daw_core::dsp::{GAIN_FLOOR_DB, fader_gain};
use daw_core::dsp::{db_to_gain, gain_to_db};

pub const GAIN_CEILING_DB: f32 = 6.0;
/// Gain extrême d'un clip, dans les deux sens.
pub const CLIP_GAIN_DB: f32 = 40.0;
/// Crête visée par la normalisation d'un clip.
const NORMAL_PEAK_DB: f32 = -1.0;
/// Durée minimale d'un clip après rognage ou découpe.
pub const MIN_CLIP_SECONDS: f64 = 0.01;
/// Durée minimale d'une boucle, au-dessus de ce qu'exige le moteur.
pub const MIN_LOOP_SECONDS: f64 = 0.05;
/// Durée minimale d'une note.
pub const MIN_NOTE_SECONDS: f64 = 0.01;
/// Position maximale acceptée à l'ouverture d'un projet : une journée.
pub const MAX_START_SECONDS: f64 = 86_400.0;

/// 2 : fondus des clips. 3 : effets et bus. 4 : pistes MIDI. 5 : plugins.
/// 6 : contrôleurs MIDI. 7 : automation.
/// 8 : écho, réverbération et limiteur. 9 : mesures et changements de tempo.
/// 10 : échantillonneur. 11 : pistes gelées, jusqu'à 128 pistes et 16 bus.
/// 12 : gain des clips et repères. 13 : prises, région d'enregistrement, entrée par piste.
/// 14 : durée et hauteur des clips. 15 : effets du mixage général, pilotes, porte de bruit
/// et saturation. 16 : gamme. 17 : sorties séparées des instruments. 18 : motifs.
/// 19 : couleurs et dossiers de pistes. 20 : ordre des effets, égaliseur à huit bandes et
/// modulations. 21 : moteur de sons. 22 : ses fichiers audio et ses courbes.
/// 23 : couches, boucles et enveloppes de l'échantillonneur, arpégiateur. 24 : bus envoyés
/// dans d'autres bus, limiteur en crête vraie et morceau de référence. 25 : clips à l'envers et
/// points d'ancrage. 26 : notes d'une voix corrigées et volume dessiné sur un clip.
/// 27 : boutons d'un contrôleur liés à des réglages, pistes vers un appareil extérieur.
const FILE_VERSION: u32 = 27;

/// Identifiants des clips choisis.
pub type Selection = BTreeSet<u64>;

/// Appareil qui joue les notes d'une piste.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outside {
    /// Nom de la sortie MIDI.
    pub port: String,
    /// De 0 à 15.
    pub channel: u8,
}

/// Plugin placé sur une tranche.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSlot {
    /// Unique parmi les plugins du projet. Refait à l'ouverture.
    #[serde(skip)]
    pub id: u64,
    pub key: PluginKey,
    pub name: String,
    pub enabled: bool,
    /// Absent tant que rien n'a changé depuis l'ajout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PluginState>,
    /// Réglages conduits par une courbe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<PluginAutomation>,
    /// Boutons d'un contrôleur liés à ses réglages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<PluginLink>,
    /// Bus qui reçoit chaque sortie séparée d'un instrument, par rang sans compter la
    /// principale. Les autres restent avec la piste.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<usize, usize>,
}

/// Note d'un clip MIDI. Instants en secondes, comme le reste du projet : changer
/// le tempo les recalcule (voir `Project::retime`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Depuis le début du contenu, avant rognage.
    pub start: f64,
    pub length: f64,
    pub pitch: u8,
    /// De 0 à 1.
    pub velocity: f32,
}

impl Note {
    pub fn end(&self) -> f64 {
        self.start + self.length
    }
}

/// Portion d'un fichier audio, ou suite de notes, placée sur une piste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    #[serde(skip)]
    pub id: u64,
    /// Vide pour un clip MIDI.
    #[serde(default)]
    pub source: PathBuf,
    /// Présent seulement pour un clip MIDI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<Note>>,
    /// Molettes et contrôleurs d'un clip MIDI, un par contrôleur.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub curves: Vec<Curve>,
    /// Motif de la piste qui écrit les notes de ce clip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<u64>,
    /// Position sur la timeline.
    pub start: f64,
    /// Début de la portion dans le fichier. Négatif si la prise choisie commence après
    /// le clip : du silence d'abord.
    pub offset: f64,
    pub length: f64,
    /// Durée des fondus.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
    /// Avant l'instrument, les effets et le volume de la piste.
    #[serde(default)]
    pub gain_db: f32,
    /// Signal retourné, pour remettre deux micros en phase.
    #[serde(default)]
    pub inverted: bool,
    /// Volume dessiné, en dB, à des instants comptés comme `offset`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub volume: Vec<Point>,
    /// Durée et hauteur données au fichier. `offset` et `length` se comptent après.
    #[serde(default, skip_serializing_if = "Stretch::is_default")]
    pub stretch: Stretch,
    /// Versions du même passage, s'il y en a plusieurs. Celle de rang `take` est
    /// jouée : le contenu du clip en est une copie, seule à jour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub takes: Vec<ClipTake>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub take: usize,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Réglage du niveau des clips audio choisis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LevelEdit {
    /// Ajoute des dB.
    Shift(f32),
    Reset,
    Normalize,
    Invert,
}

/// Endroit nommé sur la règle.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub time: f64,
}

impl Clip {
    pub fn end(&self) -> f64 {
        self.start + self.length
    }

    pub fn is_midi(&self) -> bool {
        self.notes.is_some()
    }

    pub fn label(&self) -> String {
        if self.is_midi() {
            "Notes".to_owned()
        } else {
            file_name(&self.source)
        }
    }

    /// Notes à jouer : celles qui commencent dans la partie gardée du clip,
    /// raccourcies à sa fin.
    pub fn placed_notes(&self, sample_rate: u32) -> impl Iterator<Item = synth::Note> {
        let frames = move |seconds: f64| (seconds * f64::from(sample_rate)).round() as u64;
        let shift = self.start - self.offset;
        let end = self.end();
        // Une coupe calée sur une note ne doit pas la perdre par un arrondi.
        let from = self.offset - 1.0e-6;
        let to = self.offset + self.length - 1.0e-6;
        let notes = self.notes.iter().flatten();
        notes
            .filter(move |note| note.start >= from && note.start < to)
            .map(move |note| {
                let start = frames((note.start + shift).max(0.0));
                let stop = frames((note.end() + shift).min(end));
                synth::Note {
                    start,
                    length: stop.saturating_sub(start).max(1),
                    pitch: note.pitch,
                    velocity: note.velocity,
                }
            })
    }

    /// Le même clip, ses notes égrenées. Celles que le rognage cache restent telles
    /// quelles.
    fn arpeggiated(&self, arp: &ArpSettings, map: &TempoMap) -> Self {
        let shift = self.start - self.offset;
        let from = self.offset - 1.0e-6;
        let to = self.offset + self.length - 1.0e-6;
        let notes = self.notes.iter().flatten();
        let (heard, mut kept): (Vec<_>, Vec<_>) =
            notes.partition(|note| note.start >= from && note.start < to);
        let end = map.quarters(self.end());
        let heard: Vec<_> = heard
            .into_iter()
            .map(|note: Note| ArpNote {
                start: map.quarters(note.start + shift),
                end: map.quarters(note.end() + shift).min(end),
                pitch: note.pitch,
                velocity: note.velocity,
            })
            .collect();
        kept.extend(arpeggiate(&heard, arp, map).iter().map(|note| {
            let start = map.seconds(note.start);
            Note {
                start: start - shift,
                length: (map.seconds(note.end) - start).max(MIN_NOTE_SECONDS),
                pitch: note.pitch,
                velocity: note.velocity,
            }
        }));
        kept.sort_by(|a, b| a.start.total_cmp(&b.start));
        Self {
            notes: Some(kept),
            ..self.clone()
        }
    }

    /// Clip MIDI vide, de longueur nulle.
    fn midi(id: u64, start: f64) -> Self {
        Self {
            notes: Some(Vec::new()),
            ..Self::audio(id, PathBuf::new(), start)
        }
    }

    /// Fichiers audio du clip, prises comprises.
    pub fn sources(&self) -> impl Iterator<Item = &Path> {
        self.sounds().map(|(path, _)| path)
    }

    /// Les mêmes, avec la durée et la hauteur à leur donner.
    pub fn sounds(&self) -> impl Iterator<Item = (&Path, Shape)> {
        let takes = self.takes.iter().map(|take| (&take.source, &take.stretch));
        let sounds = std::iter::once((&self.source, &self.stretch)).chain(takes);
        sounds
            .filter(|_| !self.is_midi())
            .map(|(path, stretch)| (path.as_path(), stretch.shape()))
    }

    /// Vrai si une coupe laisse de quoi faire deux clips.
    pub fn can_split(&self, time: f64) -> bool {
        time - self.start >= MIN_CLIP_SECONDS && self.end() - time >= MIN_CLIP_SECONDS
    }

    /// Garde ce qui précède `time` et renvoie la suite.
    pub fn split(&mut self, time: f64, id: u64) -> Self {
        let left = time - self.start;
        let mut right = Self {
            id,
            start: time,
            offset: self.offset + left,
            // Un arrondi peut passer sous le minimum.
            length: (self.length - left).max(MIN_CLIP_SECONDS),
            fade_in: 0.0,
            ..self.clone()
        };
        right.limit_fades();
        self.length = left;
        self.fade_out = 0.0;
        self.limit_fades();
        right
    }

    /// Début d'un fichier, de longueur nulle.
    pub fn audio(id: u64, source: PathBuf, start: f64) -> Self {
        Self {
            id,
            source,
            notes: None,
            curves: Vec::new(),
            pattern: None,
            start,
            offset: 0.0,
            length: 0.0,
            fade_in: 0.0,
            fade_out: 0.0,
            gain_db: 0.0,
            inverted: false,
            volume: Vec::new(),
            stretch: Stretch::default(),
            takes: Vec::new(),
            take: 0,
        }
    }

    pub fn curve(&self, controller: Controller) -> Option<&Curve> {
        let mut curves = self.curves.iter();
        curves.find(|curve| curve.controller == controller)
    }

    /// Courbe d'un contrôleur, créée vide au besoin.
    pub fn curve_mut(&mut self, controller: Controller) -> &mut Curve {
        let found = self
            .curves
            .iter()
            .position(|curve| curve.controller == controller);
        let index = found.unwrap_or_else(|| {
            self.curves.push(Curve::new(controller));
            self.curves.len() - 1
        });
        &mut self.curves[index]
    }

    /// Déplace tout le contenu : `moved` donne la nouvelle place de chaque instant du
    /// projet. Sert à garder en mesure un clip MIDI quand le tempo diffère.
    pub fn remap(&mut self, moved: impl Fn(f64) -> f64) {
        let shift = self.start - self.offset;
        let origin = moved(shift);
        let (start, end) = (moved(self.start), moved(self.end()));
        let takes = self.takes.iter_mut();
        let takes = takes.map(|take| (&mut take.notes, &mut take.curves));
        for (notes, curves) in takes.chain([(&mut self.notes, &mut self.curves)]) {
            for note in notes.iter_mut().flatten() {
                let (from, to) = (moved(note.start + shift), moved(note.end() + shift));
                note.start = from - origin;
                note.length = (to - from).max(MIN_NOTE_SECONDS);
            }
            for point in curves.iter_mut().flat_map(|curve| &mut curve.points) {
                point.time = moved(point.time + shift) - origin;
            }
        }
        self.start = start;
        self.offset = start - origin;
        self.length = (end - start).max(MIN_CLIP_SECONDS);
    }

    /// Cale le début des notes sur la grille du projet, de pas `step` en noires.
    /// Un pas sur deux est en retard de `swing` pas, comme dans la boîte à rythme. Leur
    /// durée ne change pas. `chosen` : rangs des notes, ou toutes.
    pub fn quantize(
        &mut self,
        map: &TempoMap,
        step: f64,
        swing: f32,
        chosen: impl Fn(usize) -> bool,
    ) {
        let shift = self.start - self.offset;
        let heard = self.start - 1.0e-6..self.end() - 1.0e-6;
        for (index, note) in self.notes.iter_mut().flatten().enumerate() {
            if chosen(index) {
                let old = note.start + shift;
                let quarters = map.quarters(old);
                let steps = swung_steps(map, quarters, step, swing);
                let mut times = steps.iter().map(|step| map.seconds(*step));
                // Une note audible ne doit pas sortir du clip.
                let inside = heard.contains(&old);
                let time = times.find(|time| !inside || heard.contains(time));
                let time = time.unwrap_or(old);
                note.start = (time - shift).max(0.0);
            }
        }
    }

    /// Allonge un clip MIDI jusqu'à la mesure qui contient `end`, compté depuis le
    /// début du contenu.
    pub fn cover(&mut self, end: f64, map: &TempoMap) {
        if end > self.offset + self.length + 1.0e-6 {
            let end = end - self.offset + self.start;
            self.length = map.bar_after(end) - self.start;
        }
    }

    /// Garde les fondus dans le clip, sans qu'ils se chevauchent.
    pub fn limit_fades(&mut self) {
        self.fade_in = self.fade_in.clamp(0.0, self.length);
        self.fade_out = self.fade_out.clamp(0.0, self.length - self.fade_in);
    }

    /// Gain des fondus à `time` secondes du début du clip.
    pub fn fade_gain(&self, time: f64) -> f32 {
        let edge = |distance: f64, fade: f64| {
            if fade > 0.0 {
                fade_curve((distance / fade) as f32)
            } else {
                1.0
            }
        };
        edge(time, self.fade_in) * edge(self.length - time, self.fade_out)
    }

    /// Gain du clip, hors fondus ; négatif s'il est inversé.
    pub fn gain(&self) -> f32 {
        let gain = db_to_gain(self.gain_db);
        if self.inverted { -gain } else { gain }
    }

    pub fn region(&self, audio: &LoadedAudio) -> Region {
        let frames = |seconds: f64| (seconds * f64::from(audio.sample_rate)).round() as u64;
        // Du silence jusqu'au début du fichier.
        let silence = (-self.offset).max(0.0);
        let start = frames(self.start + silence);
        Region {
            clip: audio.clip.clone(),
            start,
            offset: frames(self.offset.max(0.0)) as usize,
            // Calculée depuis la fin : deux clips jointifs le restent.
            length: frames(self.end()).saturating_sub(start) as usize,
            fade_in: frames((self.fade_in - silence).max(0.0)) as usize,
            fade_out: frames(self.fade_out) as usize,
            gain: self.gain(),
            volume: self.volume_line(audio.sample_rate),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Track {
    pub name: String,
    /// Rang dans la palette ; sinon, celle du dossier ou du rang de la piste.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    /// Dossier qui la contient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<u64>,
    pub gain_db: f32,
    pub pan: f32,
    pub muted: bool,
    pub soloed: bool,
    #[serde(default)]
    pub effects: EffectSettings,
    /// Rang du bus qui reçoit la piste ; sinon, le mixage général.
    #[serde(default)]
    pub output: Option<usize>,
    /// Niveau de départ vers chaque bus, en dB. Absent : aucun départ.
    #[serde(default)]
    pub sends: Vec<f32>,
    /// Présent seulement pour une piste MIDI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<SynthSettings>,
    /// Échantillonneur, à la place du synthétiseur intégré.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kit: Option<Kit>,
    /// Moteur de sons, à la place du synthétiseur intégré.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<SoundSlot>,
    /// Appareil MIDI qui joue les notes, à la place de tout instrument.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside: Option<Outside>,
    /// Égrène les notes jouées et celles des clips, sauf les motifs.
    #[serde(default, skip_serializing_if = "is_plain_arp")]
    pub arp: ArpSettings,
    /// Motifs de la boîte à rythme, posés ou non.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patterns: Vec<Pattern>,
    /// Joue les notes à la place des instruments intégrés.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_plugin: Option<PluginSlot>,
    /// Avant les effets intégrés, dans l'ordre.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSlot>,
    /// Réglages conduits par une courbe.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<Automation>,
    /// Boutons d'un contrôleur liés à ses réglages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// Rendu audio joué à la place des clips, de l'instrument et des effets. Volume,
    /// panoramique, sortie et départs agissent toujours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frozen: Option<PathBuf>,
    /// Canaux de l'entrée à enregistrer ; sinon, ceux des réglages audio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<InputChannels>,
    pub clips: Vec<Clip>,
}

fn is_plain_arp(arp: &ArpSettings) -> bool {
    *arp == ArpSettings::default()
}

/// Réglages qui agissent après le rendu d'une piste gelée.
fn without_key(mut effects: EffectSettings) -> EffectSettings {
    effects.compressor.key = None;
    effects
}

/// Vrai si ces clips donnent le même son, même copiés sur une autre piste.
fn same_clips(a: &[Clip], b: &[Clip]) -> bool {
    let same = |(a, b): (&Clip, &Clip)| {
        a == b
            || *a
                == Clip {
                    id: a.id,
                    pattern: a.pattern,
                    ..b.clone()
                }
    };
    a.len() == b.len() && a.iter().zip(b).all(same)
}

fn is_after_freeze(curve: &Automation) -> bool {
    match curve.target {
        Target::Volume | Target::Pan | Target::Send(_) => true,
        Target::Effect(_) | Target::Sound(_) => false,
    }
}

/// Rang d'une piste après qu'une autre est passée de `from` à `to`.
pub fn moved_rank(track: usize, from: usize, to: usize) -> usize {
    if track == from {
        to
    } else if from < track && track <= to {
        track - 1
    } else if to <= track && track < from {
        track + 1
    } else {
        track
    }
}

impl Track {
    /// Chemins des sorties séparées de l'instrument : rang de la sortie et bus.
    pub fn side_outputs(&self) -> impl Iterator<Item = (usize, usize)> {
        let slot = self.instrument_plugin.iter();
        slot.flat_map(|slot| slot.outputs.iter().map(|(output, bus)| (*output, *bus)))
    }

    /// Ce que le moteur doit jouer : la piste, ou son rendu si elle est gelée.
    /// L'instrument intégré reste, pour le clavier.
    pub fn played(&self, media: &Media) -> Cow<'_, Self> {
        let Some(path) = &self.frozen else {
            return Cow::Borrowed(self);
        };
        let curves = self
            .automation
            .iter()
            .filter(|curve| is_after_freeze(curve));
        let audio = Clip {
            length: media.get(path).map_or(0.0, LoadedAudio::duration),
            ..Clip::audio(0, path.clone(), 0.0)
        };
        Cow::Owned(Self {
            name: String::new(),
            color: None,
            folder: None,
            gain_db: self.gain_db,
            pan: self.pan,
            muted: self.muted,
            soloed: self.soloed,
            effects: EffectSettings::default(),
            output: self.output,
            sends: self.sends.clone(),
            instrument: self.instrument,
            kit: self.kit.clone(),
            sound: self.sound.clone(),
            outside: self.outside.clone(),
            arp: self.arp,
            patterns: Vec::new(),
            instrument_plugin: self.instrument_plugin.as_ref().map(|slot| PluginSlot {
                automation: Vec::new(),
                links: Vec::new(),
                state: None,
                outputs: BTreeMap::new(),
                ..slot.clone()
            }),
            plugins: Vec::new(),
            automation: curves.cloned().collect(),
            links: Vec::new(),
            frozen: None,
            input: None,
            clips: vec![audio],
        })
    }

    /// Arpège que les clips doivent suivre. Garder les notes ne vaut qu'en direct.
    pub fn written_arp(&self) -> Option<ArpSettings> {
        let has_notes = |clip: &Clip| clip.is_midi() && clip.pattern.is_none();
        let used = self.arp.enabled && self.clips.iter().any(has_notes);
        used.then_some(ArpSettings {
            hold: false,
            ..self.arp
        })
    }

    /// Notes à jouer, arpège compris.
    pub fn placed_notes(&self, map: &TempoMap, sample_rate: u32) -> Vec<synth::Note> {
        let arp = self.written_arp();
        let mut notes = Vec::new();
        for clip in &self.clips {
            match arp.filter(|_| clip.is_midi() && clip.pattern.is_none()) {
                Some(arp) => notes.extend(clip.arpeggiated(&arp, map).placed_notes(sample_rate)),
                None => notes.extend(clip.placed_notes(sample_rate)),
            }
        }
        notes
    }

    /// Remplace les notes des clips par leur arpège, et éteint l'arpégiateur.
    pub fn write_arp(&mut self, map: &TempoMap) {
        let Some(arp) = self.written_arp() else {
            return;
        };
        for clip in &mut self.clips {
            if clip.is_midi() && clip.pattern.is_none() {
                *clip = clip.arpeggiated(&arp, map);
            }
        }
        self.arp.enabled = false;
    }

    /// La piste telle qu'il faut la rendre pour la geler : sans rien de ce qui agira
    /// encore après.
    fn before_freeze(&self) -> Self {
        let mut track = Self {
            gain_db: 0.0,
            pan: 0.0,
            muted: false,
            soloed: false,
            folder: None,
            output: None,
            sends: Vec::new(),
            frozen: None,
            ..self.clone()
        };
        track.automation.retain(|curve| !is_after_freeze(curve));
        track
    }

    /// Vrai si un même rendu vaut pour les deux pistes, à tempo égal et à pilotes égaux.
    /// Vrai si le moteur ne joue pas les notes lui-même.
    pub fn is_external(&self) -> bool {
        self.instrument_plugin.is_some() || self.outside.is_some()
    }

    fn renders_like(&self, other: &Self) -> bool {
        fn same_slot(a: &PluginSlot, b: &PluginSlot) -> bool {
            // Le fichier d'un plugin peut changer de place.
            (&a.key.id, a.enabled, &a.state, &a.automation, &a.outputs)
                == (&b.key.id, b.enabled, &b.state, &b.automation, &b.outputs)
        }
        fn effects(track: &Track) -> impl Iterator<Item = &Automation> {
            let curves = track.automation.iter();
            curves.filter(|curve| !is_after_freeze(curve))
        }
        let instruments = match (&self.instrument_plugin, &other.instrument_plugin) {
            (Some(a), Some(b)) => same_slot(a, b),
            (None, None) => {
                (self.instrument, &self.kit, &self.sound)
                    == (other.instrument, &other.kit, &other.sound)
            }
            _ => false,
        };
        instruments
            && self.outside == other.outside
            && self.written_arp() == other.written_arp()
            && same_clips(&self.clips, &other.clips)
            && without_key(self.effects) == without_key(other.effects)
            && self.plugins.len() == other.plugins.len()
            && (self.plugins.iter().zip(&other.plugins)).all(|(a, b)| same_slot(a, b))
            && effects(self).eq(effects(other))
    }

    /// Courbes des contrôleurs, telles que l'instrument doit les suivre. Chaque clip
    /// ne règne que sur sa durée : à sa fin, ses contrôleurs reviennent au repos.
    pub fn placed_controls(&self, sample_rate: u32) -> Vec<ControlPoint> {
        let frames = |seconds: f64| (seconds * f64::from(sample_rate)).round() as u64;
        let clips = || self.clips.iter().filter(|clip| clip.is_midi());
        let mut placed = Vec::new();
        // D'abord les retours au repos : à instant égal, un clip qui commence gagne.
        for clip in clips() {
            for curve in &clip.curves {
                let end = clip.end();
                let continued = clips().any(|other| {
                    other.start <= end
                        && end < other.end()
                        && other.id != clip.id
                        && other.curve(curve.controller).is_some()
                });
                if !continued && !curve.points.is_empty() {
                    placed.push(ControlPoint {
                        time: frames(end),
                        controller: curve.controller,
                        value: curve.controller.rest(),
                    });
                }
            }
        }
        for clip in clips() {
            let shift = clip.start - clip.offset;
            let to = clip.offset + clip.length - 1.0e-6;
            for curve in clip.curves.iter().filter(|curve| !curve.points.is_empty()) {
                let controller = curve.controller;
                placed.push(ControlPoint {
                    time: frames(clip.start),
                    controller,
                    value: curve.value_at(clip.offset),
                });
                let inside = curve.points.iter();
                let inside = inside.filter(|point| point.time > clip.offset && point.time < to);
                placed.extend(inside.map(|point| ControlPoint {
                    time: frames(point.time + shift),
                    controller,
                    value: point.value,
                }));
            }
        }
        placed
    }

    pub fn is_midi(&self) -> bool {
        self.instrument.is_some()
    }

    /// Une piste ne porte qu'un genre de clip.
    pub fn accepts(&self, clip: &Clip) -> bool {
        self.is_midi() == clip.is_midi()
    }

    pub fn send_db(&self, bus: usize) -> f32 {
        send_db(&self.sends, bus)
    }

    pub fn set_send(&mut self, bus: usize, db: f32) {
        set_send(&mut self.sends, bus, db);
    }
}

fn send_db(sends: &[f32], bus: usize) -> f32 {
    sends.get(bus).copied().unwrap_or(GAIN_FLOOR_DB)
}

fn set_send(sends: &mut Vec<f32>, bus: usize, db: f32) {
    if sends.len() <= bus {
        sends.resize(bus + 1, GAIN_FLOOR_DB);
    }
    sends[bus] = db;
    trim_sends(sends);
}

/// Une seule écriture pour « aucun départ » : comparer deux projets reste juste.
fn trim_sends(sends: &mut Vec<f32>) {
    while sends.last().is_some_and(|db| *db <= GAIN_FLOOR_DB) {
        sends.pop();
    }
}

/// Le bus `removed` disparaît : les suivants changent de rang.
fn forget_bus(output: &mut Option<usize>, sends: &mut Vec<f32>, removed: usize) {
    *output = match *output {
        Some(output) if output == removed => None,
        Some(output) if output > removed => Some(output - 1),
        output => output,
    };
    if removed < sends.len() {
        sends.remove(removed);
        trim_sends(sends);
    }
}

fn sanitize_routes(output: &mut Option<usize>, sends: &mut Vec<f32>, buses: usize) {
    *output = output.filter(|bus| *bus < buses);
    sends.truncate(buses);
    for db in sends.iter_mut() {
        *db = db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
    }
    trim_sends(sends);
}

/// Bus : reçoit des pistes, d'autres bus ou leurs départs, et va au mixage général ou dans
/// un autre bus.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Bus {
    pub name: String,
    pub gain_db: f32,
    pub pan: f32,
    pub muted: bool,
    #[serde(default)]
    pub effects: EffectSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSlot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<Automation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
    /// Bus de sortie ; `None` : le mixage général.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<usize>,
    /// Départs vers d'autres bus, en dB.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sends: Vec<f32>,
}

impl Bus {
    pub fn send_db(&self, bus: usize) -> f32 {
        send_db(&self.sends, bus)
    }

    pub fn set_send(&mut self, bus: usize, db: f32) {
        set_send(&mut self.sends, bus, db);
    }

    /// Vrai si ce bus envoie du son à cet autre.
    pub fn feeds(&self, bus: usize) -> bool {
        self.output == Some(bus) || self.send_db(bus) > GAIN_FLOOR_DB
    }
}

/// Traitement du mixage général, avant son volume et le limiteur.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MasterStrip {
    pub effects: EffectSettings,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSlot>,
    /// Seulement des réglages d'effets.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub automation: Vec<Automation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<Link>,
}

impl MasterStrip {
    fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// Région répétée, ou seule enregistrée. Garde sa place quand elle est désactivée.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LoopRange {
    pub enabled: bool,
    /// N'enregistre que dans la région.
    #[serde(default)]
    pub punch: bool,
    pub start: f64,
    pub end: f64,
}

impl LoopRange {
    /// Active une boucle entre deux instants, dans un ordre quelconque. Rien si
    /// elle serait trop courte.
    pub fn between(a: f64, b: f64) -> Option<Self> {
        let range = Self {
            enabled: true,
            punch: false,
            start: a.min(b).max(0.0),
            end: a.max(b),
        };
        range.is_set().then_some(range)
    }

    pub fn is_set(&self) -> bool {
        self.end - self.start >= MIN_LOOP_SECONDS
    }

    /// En échantillons, si elle est active.
    pub fn frames(&self, sample_rate: u32) -> Option<Range<u64>> {
        let frame = |seconds: f64| (seconds * f64::from(sample_rate)).round() as u64;
        (self.enabled && self.is_set()).then(|| frame(self.start)..frame(self.end))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    /// Tempo et mesure au début ; `changes` donne la suite.
    pub tempo: f32,
    #[serde(default)]
    pub signature: Signature,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<TempoMark>,
    #[serde(default)]
    pub loop_range: LoopRange,
    /// Dans l'ordre de leur création.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<Marker>,
    /// Gamme montrée par l'éditeur de notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<Scale>,
    pub master_db: f32,
    /// Un fichier d'avant l'étape 19 n'en a pas : son mixage reste tel quel.
    #[serde(default)]
    pub limiter: LimiterSettings,
    #[serde(default, skip_serializing_if = "MasterStrip::is_empty")]
    pub master: MasterStrip,
    /// Morceau à comparer au mixage. Le projet joue sans lui.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<PathBuf>,
    pub tracks: Vec<Track>,
    /// Dans n'importe quel ordre : leurs pistes donnent leur place.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
    #[serde(default)]
    pub buses: Vec<Bus>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            tempo: DEFAULT_TEMPO,
            signature: Signature::default(),
            changes: Vec::new(),
            loop_range: LoopRange::default(),
            markers: Vec::new(),
            scale: None,
            master_db: 0.0,
            limiter: LimiterSettings {
                enabled: true,
                ..Default::default()
            },
            master: MasterStrip::default(),
            reference: None,
            tracks: Vec::new(),
            folders: Vec::new(),
            buses: Vec::new(),
        }
    }
}

/// Clips copiés, indépendants du projet d'où ils viennent.
#[derive(Default)]
pub struct Clipboard {
    /// Rang de la piste et clip, tel qu'il était.
    clips: Vec<(usize, Clip)>,
    /// Leurs motifs, pour un autre projet.
    patterns: Vec<Pattern>,
    /// Du début du premier clip à la fin du dernier.
    start: f64,
    length: f64,
    /// Tempo du projet d'origine.
    map: TempoMap,
}

impl Clipboard {
    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.clips.iter().map(|(_, clip)| clip)
    }
}

#[derive(Serialize, Deserialize)]
struct ProjectFile {
    version: u32,
    project: Project,
}

/// Écrit à côté puis renomme : un échec ou une coupure de courant laisse l'ancien
/// fichier intact.
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".partiel");
    let partial = Path::new(&partial);
    let write = || {
        let mut file = File::create(partial)?;
        file.write_all(content)?;
        // Le renommage pourrait sinon atteindre le disque avant le contenu.
        file.sync_all()?;
        drop(file);
        std::fs::rename(partial, path)
    };
    write().map_err(|error: std::io::Error| {
        let _ = std::fs::remove_file(partial);
        error.to_string()
    })
}

/// Range ce qui est joué dans les clips d'une piste.
struct Placement<'a> {
    next_id: u64,
    map: &'a TempoMap,
    /// Clip créé pour cette prise : il s'allonge jusqu'au clip suivant.
    created: Option<usize>,
}

impl Placement<'_> {
    /// Rang du clip qui reçoit ce qui dure de `start` à `end`, allongé pour le
    /// contenir. En crée un s'il le faut.
    fn clip_for(&mut self, clips: &mut Vec<Clip>, start: f64, end: f64) -> usize {
        let holds = |clip: &Clip| start >= clip.start - 1.0e-6 && start < clip.end() - 1.0e-6;
        let earlier = clips.iter().map(|clip| clip.start);
        let latest = earlier.filter(|other| *other <= start).fold(0.0, f64::max);
        let index = clips
            .iter()
            .position(holds)
            .or_else(|| self.created.filter(|index| clips[*index].start >= latest))
            .unwrap_or_else(|| {
                let ends = clips.iter().map(Clip::end);
                let free = ends
                    .filter(|end| *end <= start + 1.0e-6)
                    .fold(0.0, f64::max);
                let first_bar = self.map.bar_before(start);
                clips.push(Clip::midi(self.next_id, first_bar.max(free)));
                self.next_id += 1;
                self.created = Some(clips.len() - 1);
                clips.len() - 1
            });
        // Un geste sans durée doit quand même tomber dans le clip.
        let end = end.max(start + MIN_CLIP_SECONDS);
        let starts = clips.iter().map(|clip| clip.start);
        let clip_end = clips[index].end();
        let next = starts
            .filter(|start| *start > clips[index].start && *start >= clip_end - 1.0e-6)
            .fold(f64::INFINITY, f64::min);
        let clip = &mut clips[index];
        // Ce qui s'ajoute ne vient pas du motif.
        clip.pattern = None;
        if end > clip_end + 1.0e-6 {
            // Mesure entière, sans mordre sur le clip suivant plus que la note.
            let rounded = self.map.bar_after(end);
            clip.length = rounded.min(next).max(end) - clip.start;
        }
        index
    }
}

impl Project {
    pub fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|track| &track.clips)
    }

    /// Fichiers audio du projet, avec répétitions.
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        let clips = self.clips().filter(|clip| !clip.is_midi());
        let kits = self.tracks.iter().filter_map(|track| track.kit.as_ref());
        let sounds = self.tracks.iter().filter_map(|track| track.sound.as_ref());
        let frozen = self
            .tracks
            .iter()
            .filter_map(|track| track.frozen.as_deref());
        clips
            .flat_map(Clip::sources)
            .chain(kits.flat_map(Kit::files))
            .chain(sounds.flat_map(SoundSlot::files))
            .chain(frozen)
    }

    fn files_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        self.tracks.iter_mut().flat_map(|track| {
            let clips = track.clips.iter_mut().filter(|clip| !clip.is_midi());
            let kit = track.kit.iter_mut().flat_map(Kit::files_mut);
            let sound = track.sound.iter_mut().flat_map(SoundSlot::files_mut);
            let frozen = track.frozen.iter_mut();
            let sources = clips.flat_map(|clip| {
                let takes = clip.takes.iter_mut().map(|take| &mut take.source);
                std::iter::once(&mut clip.source).chain(takes)
            });
            sources.chain(kit).chain(sound).chain(frozen)
        })
    }

    /// Remplace des fichiers par leur copie.
    pub fn relocate(&mut self, copies: &[(PathBuf, PathBuf)]) {
        let mut reference = self.reference.take();
        for file in self.files_mut().chain(&mut reference) {
            if let Some((_, copy)) = copies.iter().find(|(original, _)| original == file) {
                file.clone_from(copy);
            }
        }
        self.reference = reference;
    }

    /// Règle le niveau des clips audio choisis. Normaliser laisse tel quel un clip
    /// muet ou pas encore chargé.
    pub fn edit_levels(&mut self, selection: &Selection, edit: LevelEdit, media: &Media) {
        let clips = self.tracks.iter_mut().flat_map(|track| &mut track.clips);
        for clip in clips.filter(|clip| selection.contains(&clip.id) && !clip.is_midi()) {
            match edit {
                LevelEdit::Shift(db) => clip.gain_db += db,
                LevelEdit::Reset => clip.gain_db = 0.0,
                LevelEdit::Invert => clip.inverted = !clip.inverted,
                LevelEdit::Normalize => {
                    let heard = media.of_clip(clip).map_or(0.0, |audio| {
                        let region = clip.region(audio);
                        audio.peak(region.offset..region.offset + region.length)
                    });
                    if heard > 1.0e-4 {
                        clip.gain_db = NORMAL_PEAK_DB - gain_to_db(heard);
                    }
                }
            }
            clip.gain_db = clip.gain_db.clamp(-CLIP_GAIN_DB, CLIP_GAIN_DB);
        }
    }

    /// Pose un repère, sauf s'il y en a déjà un là.
    pub fn add_marker(&mut self, time: f64) {
        let known = |marker: &Marker| (marker.time - time).abs() < 1.0e-3;
        if !self.markers.iter().any(known) {
            let name = trf!("Repère {}", "Marker {}"; self.markers.len() + 1);
            self.markers.push(Marker { name, time });
        }
    }

    /// Dernier repère avant `time`, sinon le début.
    pub fn marker_before(&self, time: f64) -> f64 {
        let times = self.markers.iter().map(|marker| marker.time);
        times.filter(|other| *other < time).fold(0.0, f64::max)
    }

    pub fn marker_after(&self, time: f64) -> Option<f64> {
        let times = self.markers.iter().map(|marker| marker.time);
        let next = times.filter(|other| *other > time);
        next.min_by(f64::total_cmp)
    }

    /// Déplace une piste ; `to` est son rang d'arrivée.
    pub fn move_track(&mut self, from: usize, to: usize) {
        if from < self.tracks.len() && to < self.tracks.len() {
            let track = self.tracks.remove(from);
            self.tracks.insert(to, track);
            self.renumber_drivers(|track| Some(moved_rank(track, from, to)));
        }
    }

    /// Insère une piste ; celles d'après se décalent.
    pub fn insert_track(&mut self, index: usize, track: Track) {
        self.renumber_drivers(|other| Some(other + usize::from(other >= index)));
        self.tracks.insert(index, track);
    }

    /// Supprime une piste. Ce qu'elle pilotait suit de nouveau son propre son.
    pub fn remove_track(&mut self, index: usize) {
        self.tracks.remove(index);
        self.renumber_drivers(|track| match track.cmp(&index) {
            Ordering::Less => Some(track),
            Ordering::Equal => None,
            Ordering::Greater => Some(track - 1),
        });
        self.drop_empty_folders();
    }

    fn renumber_drivers(&mut self, new: impl Fn(usize) -> Option<usize>) {
        let tracks = self.tracks.iter_mut().map(|track| &mut track.effects);
        let buses = self.buses.iter_mut().map(|bus| &mut bus.effects);
        let all = tracks.chain(buses).chain([&mut self.master.effects]);
        for effects in all {
            effects.compressor.key = effects.compressor.key.and_then(&new);
        }
    }

    /// Vrai si `track` suit `other`, directement ou de proche en proche, ou est elle.
    fn follows(&self, track: usize, other: usize) -> bool {
        let mut at = Some(track);
        // Un cercle ne fait pas tourner sans fin.
        for _ in 0..=self.tracks.len() {
            match at {
                Some(track) if track == other => return true,
                Some(track) => {
                    let track = self.tracks.get(track);
                    at = track.and_then(|track| track.effects.compressor.key);
                }
                None => return false,
            }
        }
        false
    }

    /// Pistes qui peuvent piloter le compresseur de cette tranche. Celles qui la
    /// suivent déjà en sont exclues : chacune attendrait l'autre.
    pub fn possible_drivers(&self, strip: Strip) -> Vec<(usize, String)> {
        let tracks = self.tracks.iter().enumerate();
        let allowed = tracks.filter(|(index, _)| match strip {
            Strip::Track(track) => !self.follows(*index, track),
            Strip::Bus(_) | Strip::Master => true,
        });
        allowed
            .map(|(index, track)| (index, track.name.clone()))
            .collect()
    }

    /// Ne garde que ces pistes, dans cet ordre. Celles qui les pilotent, ou qui
    /// pilotent un bus ou le mixage général, viennent ensuite, muettes.
    pub fn keep_tracks(&mut self, kept: &[usize]) {
        // Un dossier en solo rendrait audible ce qui ne fait que piloter.
        self.dissolve_folders();
        let mut chosen = kept.to_vec();
        let buses = self.buses.iter().map(|bus| &bus.effects);
        let mut drivers: Vec<_> = buses
            .chain([&self.master.effects])
            .filter_map(EffectSettings::driver)
            .collect();
        let mut seen = 0;
        loop {
            for driver in drivers.drain(..) {
                if !chosen.contains(&driver) && driver < self.tracks.len() {
                    chosen.push(driver);
                }
            }
            let Some(track) = chosen.get(seen) else {
                break;
            };
            let track = &self.tracks[*track];
            // Le rendu d'une piste gelée contient déjà l'effet de son pilote.
            drivers.extend(track.effects.driver().filter(|_| track.frozen.is_none()));
            seen += 1;
        }
        let tracks = chosen.iter().enumerate().map(|(rank, index)| {
            let mut track = self.tracks[*index].clone();
            if rank >= kept.len() {
                (track.muted, track.soloed) = (true, false);
            }
            track
        });
        self.tracks = tracks.collect();
        self.renumber_drivers(|track| chosen.iter().position(|chosen| *chosen == track));
    }

    /// Projet réduit à une piste et à ce qui la pilote, à rendre pour la geler.
    pub fn to_freeze(&self, track: usize) -> Option<Self> {
        let mut source = self.clone();
        *source.tracks.get_mut(track)? = self.tracks[track].before_freeze();
        source.buses.clear();
        source.master = MasterStrip::default();
        source.keep_tracks(&[track]);
        Some(Self {
            master_db: 0.0,
            limiter: LimiterSettings {
                enabled: false,
                ..self.limiter
            },
            ..source
        })
    }

    /// Projet qui ne joue qu'une note d'un son, au tempo de celui-ci.
    pub fn to_sample(&self, slot: SoundSlot, effects: EffectSettings, note: Note) -> Self {
        let mut source = Self {
            tracks: Vec::new(),
            buses: Vec::new(),
            master: MasterStrip::default(),
            master_db: 0.0,
            limiter: LimiterSettings {
                enabled: false,
                ..self.limiter
            },
            ..self.clone()
        };
        source.add_midi_track();
        if let Some(clip) = source.add_midi_clip(0, 0.0, note.end().max(1.0)) {
            source.tracks[0].sound = Some(slot);
            source.tracks[0].effects = effects;
            if let Some(clip) = source.clip_mut(clip) {
                clip.notes = Some(vec![note]);
            }
        }
        source
    }

    /// Adopte le rendu `path` de `source`, venu de `to_freeze`. Renvoie faux si la
    /// piste a changé depuis.
    pub fn freeze(&mut self, source: &Self, path: PathBuf) -> bool {
        let same_tempo = self.same_tempo(source);
        let Some(rendered) = source.tracks.first().filter(|_| same_tempo) else {
            return false;
        };
        let alike = (0..self.tracks.len()).find(|index| {
            let track = &self.tracks[*index];
            track.frozen.is_none()
                && track.name == rendered.name
                && self.renders_same(*index, source, 0)
        });
        if let Some(index) = alike {
            self.tracks[index].frozen = Some(path);
        }
        alike.is_some()
    }

    /// Vrai si ces deux pistes et celles qui les pilotent donnent le même rendu.
    fn renders_same(&self, track: usize, other: &Self, other_track: usize) -> bool {
        let mut pair = (track, other_track);
        for _ in 0..=self.tracks.len() {
            let (Some(a), Some(b)) = (self.tracks.get(pair.0), other.tracks.get(pair.1)) else {
                return false;
            };
            if !a.renders_like(b) {
                return false;
            }
            pair = match (a.effects.driver(), b.effects.driver()) {
                (Some(a), Some(b)) => (a, b),
                (None, None) => return true,
                _ => return false,
            };
        }
        false
    }

    fn same_tempo(&self, other: &Self) -> bool {
        (self.tempo, self.signature, &self.changes)
            == (other.tempo, other.signature, &other.changes)
    }

    /// Dégèle les pistes dont le rendu ne vaut plus, comparées à l'état `before`.
    /// Renvoie leurs noms.
    pub fn thaw_changed(&mut self, before: &Self) -> Vec<String> {
        let same_tempo = self.same_tempo(before);
        let stale = |index: &usize| {
            let frozen = &self.tracks[*index].frozen;
            let mut olds = before.tracks.iter();
            let old = olds.position(|old| frozen.is_some() && old.frozen == *frozen);
            old.is_some_and(|old| !same_tempo || !self.renders_same(*index, before, old))
        };
        let stale: Vec<_> = (0..self.tracks.len()).filter(stale).collect();
        let thaw = |index: usize| {
            let track = &mut self.tracks[index];
            track.frozen = None;
            track.name.clone()
        };
        stale.into_iter().map(thaw).collect()
    }

    pub fn end(&self) -> f64 {
        self.clips().map(Clip::end).fold(0.0, f64::max)
    }

    /// Boucle sur les clips choisis. Rien si la sélection est vide.
    pub fn loop_selection(&mut self, selection: &Selection) {
        let clips = || self.clips().filter(|clip| selection.contains(&clip.id));
        let start = clips().map(|clip| clip.start).fold(f64::INFINITY, f64::min);
        let end = clips().map(Clip::end).fold(0.0, f64::max);
        if let Some(range) = LoopRange::between(start, end).filter(|_| start.is_finite()) {
            self.loop_range = LoopRange {
                punch: self.loop_range.punch,
                ..range
            };
        }
    }

    /// Limite l'enregistrement à la région, ou lève cette limite. Sans région définie,
    /// en trace une comme `toggle_loop`, sans la répéter.
    pub fn toggle_punch(&mut self, selection: &Selection) {
        if !self.loop_range.is_set() {
            self.toggle_loop(selection);
            self.loop_range.enabled = false;
            self.loop_range.punch = false;
        }
        self.loop_range.punch = !self.loop_range.punch;
    }

    /// Active ou coupe la boucle ; sans région définie, prend la sélection, sinon
    /// les quatre premières mesures.
    pub fn toggle_loop(&mut self, selection: &Selection) {
        if self.loop_range.is_set() {
            self.loop_range.enabled = !self.loop_range.enabled;
            return;
        }
        self.loop_selection(selection);
        if !self.loop_range.is_set() {
            self.loop_range = LoopRange {
                enabled: true,
                punch: self.loop_range.punch,
                start: 0.0,
                end: self.tempo_map().bars_later(0.0, 4),
            };
        }
    }

    pub fn next_id(&self) -> u64 {
        self.clips().map(|clip| clip.id).max().unwrap_or(0) + 1
    }

    pub fn plugins(&self) -> impl Iterator<Item = &PluginSlot> {
        let tracks = self.tracks.iter();
        let buses = self.buses.iter().flat_map(|bus| &bus.plugins);
        tracks
            .flat_map(|track| track.instrument_plugin.iter().chain(&track.plugins))
            .chain(buses)
            .chain(&self.master.plugins)
    }

    pub fn plugins_mut(&mut self) -> impl Iterator<Item = &mut PluginSlot> {
        let tracks = self.tracks.iter_mut();
        let buses = self.buses.iter_mut().flat_map(|bus| &mut bus.plugins);
        tracks
            .flat_map(|track| track.instrument_plugin.iter_mut().chain(&mut track.plugins))
            .chain(buses)
            .chain(&mut self.master.plugins)
    }

    pub fn has_strip(&self, strip: Strip) -> bool {
        match strip {
            Strip::Track(index) => index < self.tracks.len(),
            Strip::Bus(index) => index < self.buses.len(),
            Strip::Master => true,
        }
    }

    pub fn strip_name(&self, strip: Strip) -> Option<&str> {
        match strip {
            Strip::Track(index) => self.tracks.get(index).map(|track| track.name.as_str()),
            Strip::Bus(index) => self.buses.get(index).map(|bus| bus.name.as_str()),
            Strip::Master => Some(tr!("Mixage général", "Master")),
        }
    }

    /// Plugins d'une tranche, instrument compris.
    pub fn strip_plugins(&self, strip: Strip) -> impl Iterator<Item = &PluginSlot> {
        let (instrument, plugins) = match strip {
            Strip::Track(index) => self.tracks.get(index).map_or((None, &[][..]), |track| {
                (track.instrument_plugin.as_ref(), &track.plugins)
            }),
            Strip::Bus(index) => {
                let bus = self.buses.get(index);
                (None, bus.map_or(&[][..], |bus| &bus.plugins))
            }
            Strip::Master => (None, &self.master.plugins[..]),
        };
        instrument.into_iter().chain(plugins)
    }

    /// Courbes d'une tranche, hors plugins.
    pub fn automation(&self, strip: Strip) -> &[Automation] {
        match strip {
            Strip::Track(index) => self.tracks.get(index).map(|track| &track.automation),
            Strip::Bus(index) => self.buses.get(index).map(|bus| &bus.automation),
            Strip::Master => Some(&self.master.automation),
        }
        .map_or(&[], Vec::as_slice)
    }

    pub fn automation_mut(&mut self, strip: Strip) -> Option<&mut Vec<Automation>> {
        match strip {
            Strip::Track(index) => self
                .tracks
                .get_mut(index)
                .map(|track| &mut track.automation),
            Strip::Bus(index) => self.buses.get_mut(index).map(|bus| &mut bus.automation),
            Strip::Master => Some(&mut self.master.automation),
        }
    }

    /// Vrai si un réglage de la tranche suit une courbe.
    pub fn has_automation(&self, strip: Strip) -> bool {
        !self.automation(strip).is_empty()
            || self
                .strip_plugins(strip)
                .any(|slot| !slot.automation.is_empty())
    }

    pub fn effects(&self, strip: Strip) -> EffectSettings {
        match strip {
            Strip::Track(index) => self.tracks.get(index).map(|track| track.effects),
            Strip::Bus(index) => self.buses.get(index).map(|bus| bus.effects),
            Strip::Master => Some(self.master.effects),
        }
        .unwrap_or_default()
    }

    /// Son du moteur de sons d'une piste, s'il est son instrument.
    pub fn sound(&self, strip: Strip) -> Option<&SoundSlot> {
        let Strip::Track(index) = strip else {
            return None;
        };
        let track = self.tracks.get(index)?;
        let slot = track.sound.as_ref();
        slot.filter(|_| !track.is_external() && track.kit.is_none())
    }

    /// Valeur d'un réglage quand aucune courbe ne le conduit.
    pub fn setting(&self, strip: Strip, target: Target) -> f32 {
        let (gain_db, pan) = match strip {
            Strip::Track(index) => self
                .tracks
                .get(index)
                .map_or((0.0, 0.0), |track| (track.gain_db, track.pan)),
            Strip::Bus(index) => self
                .buses
                .get(index)
                .map_or((0.0, 0.0), |bus| (bus.gain_db, bus.pan)),
            Strip::Master => (self.master_db, 0.0),
        };
        match target {
            Target::Volume => gain_db,
            Target::Pan => pan,
            Target::Send(bus) => match strip {
                Strip::Track(index) => self
                    .tracks
                    .get(index)
                    .map_or(GAIN_FLOOR_DB, |track| track.send_db(bus)),
                Strip::Bus(_) | Strip::Master => GAIN_FLOOR_DB,
            },
            Target::Effect(param) => param.get(&self.effects(strip)),
            Target::Sound(param) => self
                .sound(strip)
                .map_or(param.spec().default, |slot| slot.settings.get(param)),
        }
    }

    /// Change la valeur propre d'un réglage. Sans effet s'il n'existe pas.
    pub fn set_setting(&mut self, strip: Strip, target: Target, value: f32) {
        let value = target.scale().limit(value);
        if let Target::Sound(param) = target {
            if self.sound(strip).is_some()
                && let Strip::Track(index) = strip
                && let Some(slot) = &mut self.tracks[index].sound
            {
                slot.settings.set(param, value);
            }
            return;
        }
        let (gain_db, pan, effects) = match strip {
            Strip::Track(index) => {
                let Some(track) = self.tracks.get_mut(index) else {
                    return;
                };
                if let Target::Send(bus) = target {
                    return track.set_send(bus, value);
                }
                (&mut track.gain_db, Some(&mut track.pan), &mut track.effects)
            }
            Strip::Bus(index) => {
                let Some(bus) = self.buses.get_mut(index) else {
                    return;
                };
                (&mut bus.gain_db, Some(&mut bus.pan), &mut bus.effects)
            }
            Strip::Master => (&mut self.master_db, None, &mut self.master.effects),
        };
        match (target, pan) {
            (Target::Volume, _) => *gain_db = value,
            (Target::Pan, Some(pan)) => *pan = value,
            (Target::Effect(param), _) => param.set(effects, value),
            _ => {}
        }
    }

    pub fn next_plugin_id(&self) -> u64 {
        self.plugins().map(|slot| slot.id).max().unwrap_or(0) + 1
    }

    /// Plugins et leur place dans le moteur.
    pub fn wanted_plugins(&self) -> Vec<Wanted<'_>> {
        fn chain(strip: Strip, slots: &[PluginSlot]) -> impl Iterator<Item = (Place, &PluginSlot)> {
            let slots = slots.iter().enumerate();
            slots.map(move |(index, slot)| (Place::Effect(strip, index), slot))
        }
        // Une piste gelée se passe des siens.
        let tracks = self.tracks.iter().enumerate();
        let tracks = tracks.filter(|(_, track)| track.frozen.is_none());
        let tracks = tracks.flat_map(|(index, track)| {
            let instrument = track.instrument_plugin.iter();
            instrument
                .map(move |slot| (Place::Instrument(index), slot))
                .chain(chain(Strip::Track(index), &track.plugins))
        });
        let buses = self.buses.iter().enumerate();
        let buses = buses.flat_map(|(index, bus)| chain(Strip::Bus(index), &bus.plugins));
        tracks
            .chain(buses)
            .chain(chain(Strip::Master, &self.master.plugins))
            .map(|(place, slot)| Wanted {
                id: slot.id,
                key: &slot.key,
                name: &slot.name,
                state: slot.state.as_ref(),
                place,
                enabled: slot.enabled,
            })
            .collect()
    }

    /// Rang de la piste et du clip.
    pub fn find(&self, id: u64) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(track, content)| {
            let clip = content.clips.iter().position(|clip| clip.id == id)?;
            Some((track, clip))
        })
    }

    pub fn clip_mut(&mut self, id: u64) -> Option<&mut Clip> {
        let (track, clip) = self.find(id)?;
        Some(&mut self.tracks[track].clips[clip])
    }

    pub fn remove_clips(&mut self, selection: &Selection) {
        for track in &mut self.tracks {
            track.clips.retain(|clip| !selection.contains(&clip.id));
        }
    }

    /// Clips choisis, avec le rang de leur piste.
    pub fn selected_clips(&self, selection: &Selection) -> Vec<(usize, Clip)> {
        let tracks = self.tracks.iter().enumerate();
        tracks
            .flat_map(|(index, track)| track.clips.iter().map(move |clip| (index, clip)))
            .filter(|(_, clip)| selection.contains(&clip.id))
            .map(|(index, clip)| (index, clip.clone()))
            .collect()
    }

    pub fn move_to_track(&mut self, id: u64, target: usize) {
        if let Some((track, clip)) = self.find(id)
            && track != target
            && self
                .tracks
                .get(target)
                .is_some_and(|target| target.accepts(&self.tracks[track].clips[clip]))
        {
            let clip = self.tracks[track].clips.remove(clip);
            self.tracks[target].clips.push(clip);
        }
    }

    pub fn copy(&self, selection: &Selection) -> Clipboard {
        let clips = self.selected_clips(selection);
        let linked = clips.iter().filter_map(|(track, clip)| {
            let pattern = self.tracks[*track].pattern(clip.pattern?)?;
            Some(pattern.clone())
        });
        let patterns = linked.collect();
        let starts = clips.iter().map(|(_, clip)| clip.start);
        let start = starts.fold(f64::INFINITY, f64::min);
        let ends = clips.iter().map(|(_, clip)| clip.end());
        Clipboard {
            start,
            length: ends.fold(0.0, f64::max) - start,
            clips,
            patterns,
            map: self.tempo_map(),
        }
    }

    /// Colle à `time`, chaque clip sur la piste de même rang que l'original, ou la
    /// suivante du même genre. Crée les pistes manquantes. Un clip MIDI garde sa durée
    /// en temps. Renvoie les nouveaux clips.
    pub fn paste(&mut self, clipboard: &Clipboard, time: f64) -> Selection {
        let map = self.tempo_map();
        let same = map.is_steady() && map == clipboard.map;
        let ahead = map.quarters(time) - clipboard.map.quarters(clipboard.start);
        let mut pasted = Selection::new();
        for (track, clip) in &clipboard.clips {
            let suitable = |tracks: &[Track]| {
                let mut later = tracks.iter().enumerate().skip(*track);
                later
                    .find(|(_, track)| track.accepts(clip))
                    .map(|(index, _)| index)
            };
            while suitable(&self.tracks).is_none() && self.tracks.len() < MAX_TRACKS {
                if clip.is_midi() {
                    self.add_midi_track();
                } else {
                    self.add_track();
                }
            }
            let Some(target) = suitable(&self.tracks) else {
                continue;
            };
            let id = self.next_id();
            let mut copy = Clip { id, ..clip.clone() };
            if clip.is_midi() && !same {
                copy.remap(|time| map.seconds(clipboard.map.quarters(time) + ahead));
            } else {
                copy.follow(time + (clip.start - clipboard.start), &map);
            }
            let target = &mut self.tracks[target];
            if let Some(link) = clip.pattern
                && target.pattern(link).is_none()
                && target.patterns.len() < MAX_PATTERNS
            {
                let mut known = clipboard.patterns.iter();
                target
                    .patterns
                    .extend(known.find(|pattern| pattern.id == link).cloned());
            }
            target.clips.push(copy);
            pasted.insert(id);
        }
        pasted
    }

    /// Copie les clips choisis juste après eux-mêmes et renvoie les copies.
    pub fn duplicate(&mut self, selection: &Selection) -> Selection {
        let copy = self.copy(selection);
        let originals = self.clips().filter(|clip| selection.contains(&clip.id));
        let start = originals
            .map(|clip| clip.start)
            .fold(f64::INFINITY, f64::min);
        self.paste(&copy, start + copy.length)
    }

    /// Ajoute une piste vide, dans la limite permise.
    pub fn add_track(&mut self) {
        if self.tracks.len() < MAX_TRACKS {
            self.tracks.push(Track {
                name: trf!("Piste {}", "Track {}"; self.tracks.len() + 1),
                ..Default::default()
            });
        }
    }

    /// Ajoute une piste MIDI vide, dans la limite permise.
    pub fn add_midi_track(&mut self) {
        if self.tracks.len() < MAX_TRACKS {
            self.tracks.push(Track {
                name: format!("MIDI {}", self.tracks.len() + 1),
                instrument: Some(SynthSettings::default()),
                ..Default::default()
            });
        }
    }

    /// Pose un clip MIDI vide, sans empiéter sur le suivant. Rien si la piste n'est
    /// pas MIDI ou s'il n'y a pas de place.
    pub fn add_midi_clip(&mut self, track: usize, start: f64, length: f64) -> Option<u64> {
        let id = self.next_id();
        let track = self.tracks.get_mut(track).filter(|track| track.is_midi())?;
        let later = track.clips.iter().map(|clip| clip.start);
        let next = later
            .filter(|other| *other > start)
            .fold(f64::INFINITY, f64::min);
        let length = length.min(next - start);
        if length < MIN_CLIP_SECONDS {
            return None;
        }
        track.clips.push(Clip {
            length,
            ..Clip::midi(id, start)
        });
        Some(id)
    }

    /// Ajoute ce qui vient d'être joué, daté depuis le début du projet, au clip qui se
    /// trouve là, sinon à un nouveau. Une molette rejouée remplace son ancien
    /// mouvement. Renvoie les clips touchés.
    pub fn record(&mut self, track: usize, played: &Performance) -> Selection {
        let mut touched = Selection::new();
        let next_id = self.next_id();
        let map = self.tempo_map();
        let Some(track) = self.tracks.get_mut(track).filter(|track| track.is_midi()) else {
            return touched;
        };
        let clips = &mut track.clips;
        let mut place = Placement {
            next_id,
            map: &map,
            created: None,
        };
        let mut notes = played.notes.iter().peekable();
        let mut controls = played.controls.iter().peekable();
        let mut gestures: Vec<(usize, Curve)> = Vec::new();
        loop {
            // Dans l'ordre du temps, pour que les clips créés se suivent.
            let next_note = notes.peek().map(|note| note.start);
            let next_control = controls.peek().map(|control| control.time);
            let index = if let Some(time) = next_control
                && next_note.is_none_or(|start| time < start)
            {
                let Some(control) = controls.next() else {
                    break;
                };
                let index = place.clip_for(clips, time, time);
                let known = gestures.iter().position(|(clip, curve)| {
                    *clip == index && curve.controller == control.controller
                });
                let gesture = known.unwrap_or_else(|| {
                    gestures.push((index, Curve::new(control.controller)));
                    gestures.len() - 1
                });
                gestures[gesture].1.points.push(Point {
                    time: (time - clips[index].start).max(0.0) + clips[index].offset,
                    value: control.value,
                });
                index
            } else if let Some(note) = notes.next() {
                let length = note.length.max(MIN_NOTE_SECONDS);
                let index = place.clip_for(clips, note.start, note.start + length);
                let clip = &mut clips[index];
                let start = (note.start - clip.start).max(0.0) + clip.offset;
                clip.notes.get_or_insert_default().push(Note {
                    start,
                    length,
                    pitch: note.pitch,
                    velocity: note.velocity,
                });
                index
            } else {
                break;
            };
            touched.insert(clips[index].id);
        }
        for (index, gesture) in gestures {
            let curve = clips[index].curve_mut(gesture.controller);
            curve.replace(gesture.points);
        }
        touched
    }

    /// Ajoute une piste par piste du fichier, au début du projet, et renvoie leur
    /// nombre. Un projet sans clip prend les tempos et les mesures du fichier ; sinon
    /// les notes suivent ceux du projet.
    pub fn import_midi(&mut self, file: &MidiFile, name: &str) -> usize {
        let given = file.tempo.is_some() || file.signature.is_some();
        if given && self.clips().next().is_none() {
            self.retime(|project| {
                project.tempo = file.tempo.unwrap_or(project.tempo);
                project.signature = file.signature.unwrap_or(project.signature);
                project.changes.clone_from(&file.changes);
            });
        }
        let map = self.tempo_map();
        let mut added = 0;
        for source in &file.tracks {
            if self.tracks.len() >= MAX_TRACKS {
                break;
            }
            let notes = source.notes.iter().map(|note| {
                let start = map.seconds(note.start);
                let length = map.seconds(note.start + note.length) - start;
                Note {
                    start,
                    length: length.clamp(MIN_NOTE_SECONDS, MAX_START_SECONDS),
                    pitch: note.pitch,
                    velocity: note.velocity,
                }
            });
            let notes: Vec<_> = notes
                .filter(|note| note.start <= MAX_START_SECONDS)
                .collect();
            let end = notes.iter().map(Note::end).fold(0.0, f64::max);
            let mut clip = Clip {
                notes: Some(notes),
                ..Clip::midi(self.next_id(), 0.0)
            };
            for control in &source.controls {
                let time = map.seconds(control.time);
                if time <= MAX_START_SECONDS {
                    clip.curve_mut(control.controller).points.push(Point {
                        time,
                        value: control.value,
                    });
                }
            }
            clip.cover(end, &map);
            self.add_midi_track();
            if let Some(track) = self.tracks.last_mut() {
                track.name = source.name.clone().unwrap_or_else(|| name.to_owned());
                if source.drums {
                    track.name.push_str(tr!(" (percussions)", " (percussion)"));
                    track.kit = Some(Kit::drums());
                }
                track.clips.push(clip);
            }
            added += 1;
        }
        added
    }

    /// Pistes MIDI du projet, coupées ou non, avec leurs tempos et leurs mesures.
    pub fn to_midi(&self) -> MidiFile {
        // Assez fin pour qu'un arrondi ne change jamais de place une note.
        const MICROSECONDS: u32 = 1_000_000;
        let map = self.tempo_map();
        let quarters = |time: u64| map.quarters(time as f64 / f64::from(MICROSECONDS));
        let tracks = self.tracks.iter().filter(|track| track.is_midi());
        let tracks = tracks.map(|track| {
            let notes = track.clips.iter();
            let notes = notes.flat_map(|clip| clip.placed_notes(MICROSECONDS));
            let notes = notes.map(|note| {
                let start = quarters(note.start);
                MidiNote {
                    start,
                    length: quarters(note.start + note.length) - start,
                    pitch: note.pitch,
                    velocity: note.velocity,
                }
            });
            let controls = track.placed_controls(MICROSECONDS).into_iter();
            MidiTrack {
                name: Some(track.name.clone()),
                drums: track.kit.as_ref().is_some_and(Kit::has_drums),
                notes: notes.collect(),
                controls: controls
                    .map(|control| MidiControl {
                        time: quarters(control.time),
                        controller: control.controller,
                        value: control.value,
                    })
                    .collect(),
            }
        });
        MidiFile {
            tempo: Some(self.tempo),
            signature: Some(self.signature),
            changes: self.changes.clone(),
            tracks: tracks.filter(|track| !track.notes.is_empty()).collect(),
        }
    }

    pub fn tempo_map(&self) -> TempoMap {
        TempoMap::new(self.tempo, self.signature, &self.changes)
    }

    /// Change les tempos. Les clips MIDI gardent leur place en mesures, donc bougent
    /// en secondes, avec les courbes de leur piste et les repères. L'audio reste où il
    /// est, sauf les clips qui suivent le tempo.
    fn retime(&mut self, change: impl FnOnce(&mut Self)) {
        let old = self.tempo_map();
        change(self);
        let new = self.tempo_map();
        if old == new {
            return;
        }
        let moved = |time: f64| new.seconds(old.quarters(time));
        for marker in &mut self.markers {
            marker.time = moved(marker.time);
        }
        for track in self.tracks.iter_mut().filter(|track| track.is_midi()) {
            let own = track.automation.iter_mut().map(|curve| &mut curve.points);
            let slots = track.instrument_plugin.iter_mut().chain(&mut track.plugins);
            let slots = slots.flat_map(|slot| &mut slot.automation);
            for points in own.chain(slots.map(|curve| &mut curve.points)) {
                for point in points {
                    point.time = moved(point.time);
                }
            }
        }
        let clips = self.tracks.iter_mut().flat_map(|track| &mut track.clips);
        for clip in clips {
            if clip.is_midi() {
                clip.remap(moved);
            } else if clip.follows_tempo() {
                clip.follow(moved(clip.start), &new);
            }
        }
    }

    /// Changement placé à `position`, en noires, créé au besoin.
    fn mark(&mut self, position: f64) -> &mut TempoMark {
        let found = self.changes.iter().position(|mark| mark.is_at(position));
        let index = found.unwrap_or_else(|| {
            let index = self
                .changes
                .partition_point(|mark| mark.position < position);
            let mark = TempoMark {
                position,
                tempo: None,
                signature: None,
            };
            self.changes.insert(index, mark);
            index
        });
        &mut self.changes[index]
    }

    /// Tempo à partir de `position`, en noires, jusqu'au changement suivant.
    pub fn set_tempo_at(&mut self, position: f64, tempo: f32) {
        self.retime(|project| {
            if position <= 0.0 {
                project.tempo = tempo;
            } else {
                project.mark(position).tempo = Some(tempo);
            }
        });
    }

    /// Mesure à partir de `position`, en noires, jusqu'au changement suivant.
    pub fn set_signature_at(&mut self, position: f64, signature: Signature) {
        self.retime(|project| {
            if position <= 0.0 {
                project.signature = signature;
            } else {
                project.mark(position).signature = Some(signature);
            }
        });
    }

    pub fn remove_mark(&mut self, position: f64) {
        self.retime(|project| project.changes.retain(|mark| !mark.is_at(position)));
    }

    /// Où commence, en noires, ce qui vaut à `position` : tempo, puis mesure.
    pub fn mark_starts(&self, position: f64) -> [f64; 2] {
        let last = |given: fn(&TempoMark) -> bool| {
            let marks = self.changes.iter().rev().filter(|mark| given(mark));
            let mut started =
                marks.filter(|mark| mark.position <= position || mark.is_at(position));
            started.next().map_or(0.0, |mark| mark.position)
        };
        [
            last(|mark| mark.tempo.is_some()),
            last(|mark| mark.signature.is_some()),
        ]
    }

    /// Ajoute un bus, dans la limite permise.
    pub fn add_bus(&mut self) {
        if self.buses.len() < MAX_BUSES {
            self.buses.push(Bus {
                name: format!("Bus {}", self.buses.len() + 1),
                ..Default::default()
            });
        }
    }

    /// Vrai si `from` peut envoyer du son à `to` : sans cercle, ni chaîne trop longue.
    pub fn can_link_buses(&self, from: usize, to: usize) -> bool {
        bus_links_fit(|a, b| {
            (a, b) == (from, to) || self.buses.get(a).is_some_and(|bus| bus.feeds(b))
        })
    }

    /// Coupe les chemins entre bus que le moteur refuserait.
    pub fn cut_bus_circles(&mut self) {
        let wanted = self.buses.clone();
        for bus in &mut self.buses {
            bus.output = None;
            bus.sends.clear();
        }
        for (from, wanted) in wanted.iter().enumerate() {
            let output = wanted.output;
            if output.is_some_and(|to| self.can_link_buses(from, to)) {
                self.buses[from].output = output;
            }
            for (to, db) in wanted.sends.iter().enumerate() {
                if *db > GAIN_FLOOR_DB && self.can_link_buses(from, to) {
                    self.buses[from].set_send(to, *db);
                }
            }
        }
    }

    /// Bus que le son atteint en partant de ceux-ci, eux compris.
    pub fn buses_after(&self, starts: impl Fn(usize) -> bool) -> Vec<bool> {
        self.spread(starts, |from, to| self.buses[from].feeds(to))
    }

    /// Bus dont le son atteint celui-ci, lui compris.
    pub fn buses_before(&self, bus: usize) -> Vec<bool> {
        self.spread(|start| start == bus, |to, from| self.buses[from].feeds(to))
    }

    fn spread(
        &self,
        starts: impl Fn(usize) -> bool,
        linked: impl Fn(usize, usize) -> bool,
    ) -> Vec<bool> {
        let count = self.buses.len();
        let mut reached: Vec<bool> = (0..count).map(starts).collect();
        // Chaque passage avance d'un bus au moins.
        for _ in 0..count {
            for at in 0..count {
                if reached[at] {
                    for (next, reached) in reached.iter_mut().enumerate() {
                        *reached |= linked(at, next);
                    }
                }
            }
        }
        reached
    }

    /// Supprime un bus. Ce qui y allait revient au mixage général, et les bus suivants
    /// gardent leurs pistes.
    pub fn remove_bus(&mut self, index: usize) {
        self.buses.remove(index);
        for bus in &mut self.buses {
            forget_bus(&mut bus.output, &mut bus.sends, index);
        }
        for track in &mut self.tracks {
            forget_bus(&mut track.output, &mut track.sends, index);
            automation::remove_bus(&mut track.automation, index);
            links::remove_bus(&mut track.links, index);
            if let Some(slot) = &mut track.instrument_plugin {
                slot.outputs.retain(|_, bus| *bus != index);
                for bus in slot.outputs.values_mut().filter(|bus| **bus > index) {
                    *bus -= 1;
                }
            }
        }
    }

    /// Scinde les clips choisis qui passent sous `time` ; s'il n'y en a aucun,
    /// tous les clips qui y passent. La partie gauche garde l'identifiant.
    pub fn split_at(&mut self, time: f64, selection: &Selection) {
        let crosses = |clip: &Clip| clip.can_split(time);
        let restricted = self
            .clips()
            .any(|clip| selection.contains(&clip.id) && crosses(clip));
        let mut next_id = self.next_id();
        for track in &mut self.tracks {
            let mut created = Vec::new();
            for clip in &mut track.clips {
                if !crosses(clip) || (restricted && !selection.contains(&clip.id)) {
                    continue;
                }
                created.push(clip.split(time, next_id));
                next_id += 1;
            }
            track.clips.append(&mut created);
        }
    }

    /// Enregistre dans `path`. Les fichiers audio situés à côté du projet sont
    /// notés en chemin relatif, pour que le dossier reste déplaçable.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let folder = path.parent().unwrap_or(Path::new(""));
        let mut project = self.clone();
        let reference = project.reference.take();
        let mut reference = reference.into_iter().collect::<Vec<_>>();
        for source in project.files_mut().chain(&mut reference) {
            if let Ok(relative) = source.strip_prefix(folder)
                && let Some(relative) = relative.to_str()
            {
                *source = relative.replace('\\', "/").into();
            }
        }
        project.reference = reference.pop();
        let file = ProjectFile {
            version: FILE_VERSION,
            project,
        };
        let json = serde_json::to_vec_pretty(&file).map_err(|error| error.to_string())?;

        write_atomic(path, &json)
    }

    /// Contenu complet, avec les chemins tels quels.
    pub fn to_json(&self) -> Result<serde_json::Value, String> {
        let file = ProjectFile {
            version: FILE_VERSION,
            project: self.clone(),
        };
        serde_json::to_value(file).map_err(|error| error.to_string())
    }

    pub fn from_json(json: serde_json::Value) -> Result<Self, String> {
        let file = serde_json::from_value(json).map_err(|error| error.to_string());
        Self::from_file(file?, Path::new(""))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let json = std::fs::read(path).map_err(|error| error.to_string())?;
        let file: ProjectFile = serde_json::from_slice(&json).map_err(|error| {
            trf!(
                "ce n'est pas un projet valide ({error})",
                "this is not a valid project ({error})"
            )
        })?;
        Self::from_file(file, versions::base(path))
    }

    fn from_file(file: ProjectFile, folder: &Path) -> Result<Self, String> {
        if file.version > FILE_VERSION {
            return Err(tr!(
                "projet créé par une version plus récente de Rustudio",
                "project created by a newer version of Rustudio"
            )
            .to_owned());
        }
        let mut project = file.project;
        project.normalize(folder);
        Ok(project)
    }

    /// Rend sûr un projet lu sur disque, qui a pu être modifié à la main.
    fn normalize(&mut self, folder: &Path) {
        self.tempo = self.tempo.clamp(MIN_TEMPO, MAX_TEMPO);
        if !self.signature.is_valid() {
            self.signature = Signature::default();
        }
        TempoMark::normalize(&mut self.changes);
        if let Some(reference) = &mut self.reference {
            *reference = folder.join(&*reference);
        }
        self.master_db = self.master_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
        self.limiter = self.limiter.sanitized();
        self.tracks.truncate(MAX_TRACKS);
        self.buses.truncate(MAX_BUSES);
        for bus in &mut self.buses {
            bus.gain_db = bus.gain_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            bus.pan = bus.pan.clamp(-1.0, 1.0);
            bus.effects = bus.effects.sanitized();
            bus.plugins.truncate(MAX_PLUGINS);
            automation::sanitize(&mut bus.automation, 0, MAX_START_SECONDS);
        }
        let master = &mut self.master;
        master.effects = master.effects.sanitized();
        master.plugins.truncate(MAX_PLUGINS);
        automation::sanitize(&mut master.automation, 0, MAX_START_SECONDS);
        let on_effect = |curve: &Automation| matches!(curve.target, Target::Effect(_));
        master.automation.retain(on_effect);
        if let Some(scale) = &mut self.scale {
            scale.root %= 12;
        }
        self.sanitize_folders();
        let track_count = self.tracks.len();
        self.renumber_drivers(|track| (track < track_count).then_some(track));
        for index in 0..track_count {
            let driver = self.tracks[index].effects.compressor.key;
            if driver.is_some_and(|driver| self.follows(driver, index)) {
                self.tracks[index].effects.compressor.key = None;
            }
        }
        let bus_count = self.buses.len();
        let range = &mut self.loop_range;
        range.start = range.start.clamp(0.0, MAX_START_SECONDS);
        range.end = range.end.clamp(0.0, MAX_START_SECONDS);
        if !range.is_set() {
            *range = LoopRange::default();
        }
        for marker in &mut self.markers {
            marker.time = marker.time.clamp(0.0, MAX_START_SECONDS);
        }
        for bus in &mut self.buses {
            sanitize_routes(&mut bus.output, &mut bus.sends, bus_count);
        }
        self.cut_bus_circles();
        let mut id = 0;
        for track in &mut self.tracks {
            track.gain_db = track.gain_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            track.pan = track.pan.clamp(-1.0, 1.0);
            track.effects = track.effects.sanitized();
            track.instrument = track.instrument.map(SynthSettings::sanitized);
            if track.instrument.is_none() {
                track.instrument_plugin = None;
                track.outside = None;
                track.kit = None;
                track.sound = None;
                track.patterns.clear();
            }
            track.sanitize_patterns();
            track.arp = track.arp.sanitized();
            if let Some(slot) = &mut track.sound {
                slot.settings = std::mem::take(&mut slot.settings).sanitized();
                for path in slot.files_mut() {
                    *path = folder.join(&*path);
                }
            }
            if let Some(path) = &mut track.frozen {
                *path = folder.join(&*path);
            }
            if let Some(kit) = &mut track.kit {
                kit.sanitize();
                for path in kit.files_mut() {
                    *path = folder.join(&*path);
                }
            }
            track.plugins.truncate(MAX_PLUGINS);
            if let Some(slot) = &mut track.instrument_plugin {
                slot.outputs.retain(|_, bus| *bus < bus_count);
            }
            sanitize_routes(&mut track.output, &mut track.sends, bus_count);
            automation::sanitize(&mut track.automation, bus_count, MAX_START_SECONDS);
            let exists =
                |link: &Link| !matches!(link.target, Target::Send(bus) if bus >= bus_count);
            track.links.retain(exists);
            if let Some(outside) = &mut track.outside {
                outside.channel &= 0x0f;
            }
            for clip in &mut track.clips {
                id += 1;
                clip.id = id;
                if clip.is_midi() {
                    clip.source = PathBuf::new();
                    (clip.fade_in, clip.fade_out) = (0.0, 0.0);
                    (clip.gain_db, clip.inverted) = (0.0, false);
                    clip.volume.clear();
                    clip.stretch = Stretch::default();
                } else {
                    clip.source = folder.join(&clip.source);
                    clip.curves.clear();
                }
                sanitize_notes(&mut clip.notes, &mut clip.curves);
                clip.sanitize_takes(folder);
                clip.start = clip.start.clamp(0.0, MAX_START_SECONDS);
                // Seule une prise audio peut commencer après son clip.
                let silent = !clip.takes.is_empty() && !clip.is_midi();
                let earliest = if silent { -MAX_START_SECONDS } else { 0.0 };
                clip.offset = clip.offset.max(earliest);
                clip.gain_db = clip.gain_db.clamp(-CLIP_GAIN_DB, CLIP_GAIN_DB);
                volume::sanitize(&mut clip.volume);
                clip.stretch = std::mem::take(&mut clip.stretch).sanitized();
                clip.length = clip.length.max(MIN_CLIP_SECONDS);
                clip.limit_fades();
            }
        }
        for (slot, id) in self.plugins_mut().zip(1..) {
            slot.id = id;
            automation::sanitize_plugin(&mut slot.automation, MAX_START_SECONDS);
            slot.links.retain(PluginLink::is_valid);
        }
        self.follow_patterns();
    }
}

/// Rend sûrs les notes et les contrôleurs d'un clip lu sur disque.
fn sanitize_notes(notes: &mut Option<Vec<Note>>, curves: &mut Vec<Curve>) {
    curves.retain(|curve| curve.controller.is_valid());
    curves.sort_by_key(|curve| curve.controller);
    curves.dedup_by_key(|curve| curve.controller);
    for curve in curves {
        curve.sanitize(MAX_START_SECONDS);
    }
    for note in notes.iter_mut().flatten() {
        note.start = note.start.clamp(0.0, MAX_START_SECONDS);
        note.length = note.length.clamp(MIN_NOTE_SECONDS, MAX_START_SECONDS);
        note.pitch = note.pitch.min(synth::MAX_PITCH);
        note.velocity = note.velocity.clamp(0.01, 1.0);
    }
}

impl Clip {
    fn sanitize_takes(&mut self, folder: &Path) {
        let midi = self.is_midi();
        let mixed = self.takes.iter().any(|take| take.notes.is_some() != midi);
        if mixed || self.take >= self.takes.len() {
            self.flatten();
        }
        for take in &mut self.takes {
            if midi {
                take.source = PathBuf::new();
                (take.gain_db, take.inverted, take.origin) = (0.0, false, 0.0);
                take.volume.clear();
                take.stretch = Stretch::default();
            } else {
                take.source = folder.join(&take.source);
                take.curves.clear();
            }
            take.gain_db = take.gain_db.clamp(-CLIP_GAIN_DB, CLIP_GAIN_DB);
            volume::sanitize(&mut take.volume);
            take.stretch = std::mem::take(&mut take.stretch).sanitized();
            take.origin = take.origin.clamp(-MAX_START_SECONDS, MAX_START_SECONDS);
            sanitize_notes(&mut take.notes, &mut take.curves);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn clip(id: u64, start: f64, length: f64) -> Clip {
        Clip {
            length,
            ..Clip::audio(id, PathBuf::from("clip.wav"), start)
        }
    }

    /// Une piste par liste de clips.
    pub fn project(tracks: Vec<Vec<Clip>>) -> Project {
        Project {
            tracks: tracks
                .into_iter()
                .map(|clips| Track {
                    name: "Piste".to_owned(),
                    clips,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn split_only_touches_the_selection_when_it_is_under_the_playhead() {
        let base = project(vec![vec![clip(1, 0.0, 4.0)], vec![clip(2, 1.0, 4.0)]]);

        let mut one = base.clone();
        one.split_at(3.0, &Selection::from([2]));
        assert_eq!(one.tracks[0].clips.len(), 1);
        let [left, right] = &one.tracks[1].clips[..] else {
            panic!("{one:?}");
        };
        assert_eq!((left.id, left.start, left.length), (2, 1.0, 2.0));
        assert_eq!(
            (right.id, right.start, right.offset, right.length),
            (3, 3.0, 2.0, 2.0)
        );

        let mut all = base.clone();
        all.split_at(3.0, &Selection::new());
        assert_eq!(all.clips().count(), 4);

        let mut none = base.clone();
        none.split_at(0.0, &Selection::new());
        assert_eq!(none, base);
    }

    #[test]
    fn duplicates_follow_the_whole_selection() {
        let mut project = project(vec![vec![clip(7, 1.0, 2.0)], vec![clip(3, 2.0, 4.0)]]);
        // La sélection va de 1 à 6 s : les copies sont décalées de 5 s.
        let copies = project.duplicate(&Selection::from([3, 7]));
        assert_eq!(copies, Selection::from([8, 9]));
        assert_eq!(project.tracks[0].clips[1].start, 6.0);
        assert_eq!(project.tracks[1].clips[1].start, 7.0);
        project.remove_clips(&Selection::from([3, 7]));
        assert_eq!(project.clips().count(), 2);
        assert!(project.duplicate(&Selection::new()).is_empty());
        assert_eq!(project.clips().count(), 2);
    }

    #[test]
    fn pasting_keeps_the_layout_and_adds_missing_tracks() {
        let mut source = project(vec![
            vec![clip(1, 5.0, 1.0)],
            vec![],
            vec![clip(2, 6.0, 1.0)],
        ]);
        source.tracks[0].clips[0].fade_in = 0.5;
        let clipboard = source.copy(&Selection::from([1, 2]));

        let mut target = project(vec![vec![clip(1, 0.0, 1.0)]]);
        let pasted = target.paste(&clipboard, 10.0);
        assert_eq!(pasted, Selection::from([2, 3]));
        assert_eq!(target.tracks.len(), 3);
        let first = &target.tracks[0].clips[1];
        assert_eq!((first.start, first.fade_in), (10.0, 0.5));
        assert_eq!(target.tracks[2].clips[0].start, 11.0);
        assert_eq!(target.paste(&clipboard, 20.0).len(), 2);
    }

    #[test]
    fn splitting_keeps_each_fade_on_its_side() {
        let mut project = project(vec![vec![clip(1, 0.0, 4.0)]]);
        project.tracks[0].clips[0].fade_in = 3.0;
        project.tracks[0].clips[0].fade_out = 1.0;
        project.split_at(2.0, &Selection::new());
        let [left, right] = &project.tracks[0].clips[..] else {
            panic!("{project:?}");
        };
        assert_eq!((left.fade_in, left.fade_out), (2.0, 0.0));
        assert_eq!((right.fade_in, right.fade_out), (0.0, 1.0));
    }

    #[test]
    fn the_recorded_region_is_separate_from_the_loop() {
        let mut project = project(vec![vec![clip(1, 1.0, 2.0)]]);
        let selection = Selection::from([1]);
        project.toggle_punch(&selection);
        let range = project.loop_range;
        assert_eq!((range.start, range.end), (1.0, 3.0));
        assert!(range.punch && !range.enabled);
        project.toggle_loop(&selection);
        project.loop_selection(&selection);
        assert!(project.loop_range.punch && project.loop_range.enabled);
        project.toggle_punch(&selection);
        assert!(!project.loop_range.punch && project.loop_range.enabled);
    }

    #[test]
    fn toggling_the_loop_finds_a_region() {
        let mut project = project(vec![vec![clip(1, 1.0, 2.0), clip(2, 5.0, 1.0)]]);
        project.toggle_loop(&Selection::new());
        // Quatre mesures à 120 BPM.
        assert_eq!(project.loop_range.frames(1_000), Some(0..8_000));
        project.toggle_loop(&Selection::new());
        assert_eq!(project.loop_range.frames(1_000), None);
        assert!(project.loop_range.is_set(), "la région est gardée");

        project.loop_selection(&Selection::new());
        assert!(!project.loop_range.enabled);
        project.loop_selection(&Selection::from([1, 2]));
        assert_eq!(project.loop_range.frames(1_000), Some(1_000..6_000));
        assert_eq!(LoopRange::between(2.0, 2.01), None);
    }

    #[test]
    fn projects_without_fades_still_open() {
        let json = r#"{"version":1,"project":{"tempo":120,"master_db":0,"tracks":[{"name":"A",
            "gain_db":0,"pan":0,"muted":false,"soloed":false,
            "clips":[{"source":"a.wav","start":0,"offset":0,"length":2}]}]}}"#;
        let file: ProjectFile = serde_json::from_str(json).unwrap();
        assert_eq!(file.project.clips().next().unwrap().fade_in, 0.0);
        assert!(!file.project.loop_range.is_set());
    }

    #[test]
    fn plugins_survive_a_save_and_know_their_place() {
        let mut saved = midi_project();
        saved.add_bus();
        let slot = |id: u64| PluginSlot {
            name: format!("Plugin {id}"),
            state: Some(PluginState::new(vec![id as u8; 5])),
            ..crate::plugins::missing(id)
        };
        saved.tracks[0].plugins = vec![slot(1), slot(2)];
        saved.tracks[1].instrument_plugin = Some(PluginSlot {
            outputs: BTreeMap::from([(1, 0), (4, 0)]),
            ..slot(3)
        });
        saved.buses[0].plugins = vec![slot(4)];
        let places: Vec<_> = saved
            .wanted_plugins()
            .iter()
            .map(|wanted| (wanted.id, wanted.place))
            .collect();
        assert_eq!(
            places,
            [
                (1, Place::Effect(Strip::Track(0), 0)),
                (2, Place::Effect(Strip::Track(0), 1)),
                (3, Place::Instrument(1)),
                (4, Place::Effect(Strip::Bus(0), 0)),
            ]
        );
        assert_eq!(saved.next_plugin_id(), 5);
        let path = std::env::temp_dir().join(format!("rustudio-plugins-{}", std::process::id()));
        saved.save(&path).unwrap();
        let loaded = Project::load(&path);
        std::fs::remove_file(&path).unwrap();
        let loaded = loaded.unwrap();
        assert!(loaded.plugins().eq(saved.plugins()));
    }

    fn midi_project() -> Project {
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        project.add_midi_track();
        let id = project.add_midi_clip(1, 2.0, 2.0).unwrap();
        project.clip_mut(id).unwrap().notes = Some(vec![
            Note {
                start: 0.0,
                length: 0.5,
                pitch: 60,
                velocity: 0.8,
            },
            Note {
                start: 0.5,
                length: 1.0,
                pitch: 64,
                velocity: 0.8,
            },
        ]);
        project
    }

    fn note(start: f64, length: f64, pitch: u8) -> Note {
        Note {
            start,
            length,
            pitch,
            velocity: 0.5,
        }
    }

    /// Notes de la première piste telles que le moteur les jouera à 48 kHz.
    fn played(project: &Project) -> Vec<(u64, u64, u8)> {
        let clips = project.tracks[0].clips.iter();
        let mut notes: Vec<_> = clips
            .flat_map(|clip| clip.placed_notes(48_000))
            .map(|note| (note.start, note.length, note.pitch))
            .collect();
        notes.sort_unstable();
        notes
    }

    /// (début, fin, nombre de notes) des clips de la première piste.
    fn clips(project: &Project) -> Vec<(f64, f64, usize)> {
        let clips = project.tracks[0].clips.iter();
        clips
            .map(|clip| {
                let notes = clip.notes.as_ref().map_or(0, Vec::len);
                (clip.start, clip.end(), notes)
            })
            .collect()
    }

    fn performed(notes: &[Note]) -> Performance {
        let notes = notes.iter().map(|note| daw_io::RecordedNote {
            start: note.start,
            length: note.length,
            pitch: note.pitch,
            velocity: note.velocity,
        });
        Performance {
            end: 0.0,
            notes: notes.collect(),
            controls: Vec::new(),
        }
    }

    /// (échantillon, valeur) de la molette de hauteur de la première piste.
    fn bends(project: &Project) -> Vec<(u64, f32)> {
        let playlist = project.tracks[0].placed_controls(48_000);
        let mut points: Vec<_> = playlist
            .iter()
            .filter(|point| point.controller == Controller::PITCH_BEND)
            .map(|point| (point.time, point.value))
            .collect();
        points.sort_by_key(|point| point.0);
        points
    }

    #[test]
    fn a_recorded_gesture_follows_its_clip() {
        let mut project = Project::default();
        project.add_midi_track();
        let mut played = performed(&[note(2.5, 0.25, 60)]);
        played.controls = [(2.25, 0.5), (3.0, 1.0), (4.5, -1.0)]
            .map(|(time, value)| daw_io::RecordedControl {
                time,
                controller: Controller::PITCH_BEND,
                value,
            })
            .to_vec();
        assert_eq!(project.record(0, &played).len(), 1);
        assert_eq!(clips(&project), [(2.0, 6.0, 1)]);
        let expected = [
            (96_000, 0.0),
            (108_000, 0.5),
            (144_000, 1.0),
            (216_000, -1.0),
            (288_000, 0.0),
        ];
        assert_eq!(bends(&project), expected);

        // Coupé en plein geste : la suite garde la valeur atteinte, sans retour au
        // repos entre les deux.
        project.split_at(3.5, &Selection::new());
        let split = bends(&project);
        assert_eq!(split.len(), 6);
        assert!(split.contains(&(168_000, 1.0)));

        // Rejoué par-dessus : seul ce passage change.
        played.notes.clear();
        played.controls.truncate(1);
        played.controls[0].time = 3.0;
        played.controls[0].value = -0.5;
        project.record(0, &played);
        assert!(bends(&project).contains(&(144_000, -0.5)));
        assert!(!bends(&project).contains(&(144_000, 1.0)));

        // Au double du tempo, tout arrive deux fois plus tôt.
        project.set_tempo_at(0.0, 240.0);
        assert!(bends(&project).contains(&(54_000, 0.5)));

        let saved = project.to_json().unwrap();
        let mut reopened = Project::from_json(saved).unwrap();
        for (clip, original) in reopened.tracks[0]
            .clips
            .iter_mut()
            .zip(&project.tracks[0].clips)
        {
            clip.id = original.id;
        }
        assert_eq!(reopened, project);
    }

    #[test]
    fn quantizing_moves_starts_to_the_project_grid() {
        let mut project = Project::default();
        project.add_midi_track();
        project.record(
            0,
            &performed(&[note(2.13, 0.2, 60), note(2.49, 0.2, 62), note(2.9, 0.2, 64)]),
        );
        let clip = &mut project.tracks[0].clips[0];
        // Un clip rogné ne décale pas la grille.
        clip.start += 0.1;
        clip.offset += 0.1;
        let map = TempoMap::default();
        clip.quantize(&map, 0.5, 0.0, |index| index != 2);
        let starts: Vec<_> = played(&project).iter().map(|note| note.0).collect();
        assert_eq!(starts, [108_000, 120_000, 139_200]);
        // Près de la fin du clip, vers l'intérieur plutôt que dehors.
        let clip = &mut project.tracks[0].clips[0];
        clip.length = 0.85;
        clip.quantize(&map, 0.5, 0.0, |_| true);
        let starts: Vec<_> = played(&project).iter().map(|note| note.0).collect();
        assert_eq!(starts, [108_000, 120_000, 132_000]);
    }

    /// Le swing tombe aux mêmes instants que celui de la boîte à rythme.
    #[test]
    fn quantizing_can_swing() {
        let mut project = Project::default();
        project.add_midi_track();
        // À 120, une double croche dure 0,125 s.
        let notes = [
            note(2.01, 0.1, 60),
            note(2.15, 0.1, 62),
            note(2.24, 0.1, 64),
            note(3.96, 0.1, 65),
        ];
        project.record(0, &performed(&notes));
        let map = TempoMap::default();
        let clip = &mut project.tracks[0].clips[0];
        let mut straight = clip.clone();
        clip.quantize(&map, 0.25, 0.5, |_| true);
        let starts: Vec<_> = played(&project).iter().map(|note| note.0).collect();
        // Le deuxième et le dernier pas sont en retard d'une moitié ; le premier de la
        // mesure suivante reste droit.
        assert_eq!(starts, [96_000, 105_000, 108_000, 189_000]);
        // Sur des triolets, rien à balancer.
        let mut ternary = straight.clone();
        ternary.quantize(&map, 1.0 / 3.0, 0.5, |_| true);
        straight.quantize(&map, 1.0 / 3.0, 0.0, |_| true);
        assert_eq!(ternary, straight);
    }

    #[test]
    fn a_recorded_phrase_is_played_back_as_it_was() {
        // Une mesure dure 2 s.
        let mut project = Project::default();
        project.add_midi_track();
        let phrase = [
            note(2.5, 0.25, 60),
            note(3.9, 0.5, 64),
            note(3.9, 0.001, 67),
            note(9.0, 3.5, 72),
        ];
        let touched = project.record(0, &performed(&phrase));
        assert_eq!(touched.len(), 1);
        assert_eq!(clips(&project), [(2.0, 14.0, 4)]);
        assert_eq!(
            played(&project),
            [
                (120_000, 12_000, 60),
                (187_200, 480, 67),
                (187_200, 24_000, 64),
                (432_000, 168_000, 72)
            ]
        );
    }

    #[test]
    fn recorded_notes_join_the_clips_already_there() {
        let mut project = Project::default();
        project.add_midi_track();
        project.add_midi_clip(0, 2.0, 2.0);
        project.add_midi_clip(0, 7.0, 1.0);
        // Rogné : son contenu commence une demi-seconde plus tôt.
        project.tracks[0].clips[0].offset = 0.5;
        let phrase = [
            note(1.0, 0.5, 50),
            note(2.0, 0.5, 51),
            // Dépasse du premier clip.
            note(3.5, 1.0, 52),
            note(6.5, 0.2, 53),
            note(7.5, 0.2, 54),
            note(8.5, 0.2, 55),
        ];
        let touched = project.record(0, &performed(&phrase));
        assert_eq!(touched.len(), 5);
        assert_eq!(
            clips(&project),
            [
                (2.0, 6.0, 2),
                (7.0, 8.0, 1),
                (0.0, 2.0, 1),
                (6.0, 7.0, 1),
                (8.0, 10.0, 1)
            ]
        );
        let expected = phrase.map(|note| {
            let frames = |seconds: f64| (seconds * 48_000.0).round() as u64;
            (frames(note.start), note.pitch)
        });
        let placed = played(&project).into_iter();
        assert!(placed.map(|(start, _, pitch)| (start, pitch)).eq(expected));
        // Une piste audio refuse les notes.
        project.add_track();
        assert!(project.record(1, &performed(&phrase)).is_empty());
    }

    #[test]
    fn midi_files_become_tracks_in_time_with_the_project() {
        let source = |name: Option<&str>, drums| daw_io::MidiTrack {
            name: name.map(str::to_owned),
            drums,
            notes: vec![daw_io::MidiNote {
                start: 4.0,
                length: 2.0,
                pitch: 60,
                velocity: 1.0,
            }],
            controls: vec![daw_io::MidiControl {
                time: 5.0,
                controller: Controller::PITCH_BEND,
                value: 0.25,
            }],
        };
        let mut file = MidiFile {
            tempo: Some(60.0),
            signature: None,
            changes: Vec::new(),
            tracks: vec![source(Some("Piano"), false), source(None, true)],
        };
        let mut project = Project::default();
        assert_eq!(project.import_midi(&file, "chanson"), 2);
        assert_eq!(project.tempo, 60.0);
        let names = project.tracks.iter().map(|track| track.name.as_str());
        assert!(names.eq(["Piano", "chanson (percussions)"]));
        assert_eq!(clips(&project), [(0.0, 8.0, 1)]);
        assert_eq!(played(&project), [(192_000, 96_000, 60)]);
        assert!(bends(&project).contains(&(240_000, 0.25)));

        // Ajouté à un projet qui a déjà son tempo : les notes le suivent.
        file.tempo = Some(120.0);
        file.tracks = vec![source(None, false); MAX_TRACKS];
        assert_eq!(project.import_midi(&file, "suite"), MAX_TRACKS - 2);
        assert_eq!(project.tempo, 60.0);
        let notes = project.tracks[2].clips[0].notes.as_ref().unwrap();
        assert_eq!((notes[0].start, notes[0].length), (4.0, 2.0));
    }

    /// Fichier de deux mesures à 4/4, puis de mesures à 3/4, qui ralentit au
    /// milieu : une note par temps.
    fn slowing_file() -> MidiFile {
        let mark = |position, tempo, signature| TempoMark {
            position,
            tempo,
            signature,
        };
        let notes = (0..20).map(|beat| daw_io::MidiNote {
            start: f64::from(beat),
            length: 0.5,
            pitch: 60,
            velocity: 1.0,
        });
        MidiFile {
            tempo: Some(100.0),
            signature: Some(Signature::default()),
            changes: vec![
                mark(6.0, Some(80.0), None),
                mark(8.0, Some(150.0), Some(Signature { beats: 3, unit: 4 })),
            ],
            tracks: vec![daw_io::MidiTrack {
                name: None,
                drums: false,
                notes: notes.collect(),
                controls: Vec::new(),
            }],
        }
    }

    #[test]
    fn a_file_with_several_tempos_stays_on_the_grid() {
        let mut project = Project::default();
        project.import_midi(&slowing_file(), "ralenti");
        let on_the_grid = |project: &Project| {
            let map = project.tempo_map();
            let lines = map.grid(0.0, 60.0, None, 0.0);
            let frame = |line: &daw_core::GridLine| (line.seconds * 48_000.0).round() as u64;
            let frames: Vec<_> = lines.iter().map(frame).collect();
            played(project)
                .iter()
                .all(|(start, _, _)| frames.contains(start))
        };
        assert!(on_the_grid(&project));
        // 6 temps à 100, 2 à 80, puis 12 à 150 : quatre mesures de 3.
        let end = 3.6 + 1.5 + 12.0 * 0.4;
        assert!((project.tracks[0].clips[0].end() - end).abs() < 1.0e-9);

        // Tout suit un changement, et l'annuler remet tout en place.
        let before = played(&project);
        project.set_tempo_at(6.0, 50.0);
        project.set_signature_at(14.0, Signature { beats: 5, unit: 8 });
        assert!(on_the_grid(&project));
        assert_ne!(played(&project), before);
        assert_eq!(project.mark_starts(7.0), [6.0, 0.0]);
        assert_eq!(project.mark_starts(14.0), [8.0, 14.0]);
        let saved = project.to_json().unwrap();
        let reopened = Project::from_json(saved).unwrap();
        assert_eq!(reopened.tempo_map(), project.tempo_map());
        project.remove_mark(14.0);
        project.set_tempo_at(6.0, 80.0);
        assert_eq!(played(&project), before);

        // Copié sous un autre tempo : les notes restent sur les temps.
        let mut project = Project::default();
        project.import_midi(&slowing_file(), "ralenti");
        let id = project.tracks[0].clips[0].id;
        let clip = &mut project.tracks[0].clips[0];
        clip.length = 2.4;
        let pasted = project.copy(&Selection::from([id]));
        project.tracks[0].clips.clear();
        project.paste(&pasted, project.tempo_map().seconds(5.0));
        assert_eq!(played(&project).len(), 4);
        assert!(on_the_grid(&project));
    }

    #[test]
    fn a_faster_tempo_keeps_the_shortest_clips_and_notes_readable() {
        let mut project = Project::default();
        project.add_midi_track();
        project.add_midi_clip(0, 1.0, MIN_CLIP_SECONDS).unwrap();
        let note = Note {
            start: 0.0,
            length: MIN_NOTE_SECONDS,
            pitch: 60,
            velocity: 1.0,
        };
        project.tracks[0].clips[0].notes = Some(vec![note]);
        project.set_tempo_at(0.0, 200.0);
        // L'ouverture n'a donc rien à y corriger.
        let clip = &project.tracks[0].clips[0];
        assert!(clip.length >= MIN_CLIP_SECONDS);
        assert!(clip.notes.as_ref().unwrap()[0].length >= MIN_NOTE_SECONDS);
    }

    #[test]
    fn curves_survive_a_save_and_follow_buses_and_tempo() {
        let point = |time, value| Point { time, value };
        let curve = |target, points: &[Point]| Automation {
            target,
            points: points.to_vec(),
        };
        let mut project = midi_project();
        project.add_bus();
        project.add_bus();
        let ramp = [point(0.0, -10.0), point(2.0, 0.0)];
        project.tracks[0].automation = vec![curve(Target::Volume, &ramp)];
        project.buses[1].automation = vec![curve(Target::Pan, &[point(1.0, 0.5)])];
        let midi = project.tracks.iter().position(Track::is_midi).unwrap();
        project.tracks[midi].automation =
            vec![curve(Target::Send(0), &ramp), curve(Target::Send(1), &ramp)];
        project.tracks[midi].plugins = vec![PluginSlot {
            automation: vec![PluginAutomation {
                id: 4,
                name: "Niveau".to_owned(),
                min: 0.0,
                max: 1.0,
                stepped: false,
                points: vec![point(2.0, 0.5)],
            }],
            ..crate::plugins::missing(1)
        }];

        let text = serde_json::to_string(&project).unwrap();
        let mut read: Project = serde_json::from_str(&text).unwrap();
        read.normalize(Path::new(""));
        assert_eq!(read.tracks[0].automation, project.tracks[0].automation);
        assert_eq!(read.tracks[midi], project.tracks[midi]);
        assert_eq!(read.buses, project.buses);

        // Deux fois plus vite : la piste MIDI bouge, pas l'audio ni les bus.
        project.set_tempo_at(0.0, project.tempo * 2.0);
        let track = &project.tracks[midi];
        assert_eq!(track.automation[0].points[1].time, 1.0);
        assert_eq!(track.plugins[0].automation[0].points[0].time, 1.0);
        assert_eq!(project.buses[1].automation[0].points[0].time, 1.0);
        project.remove_bus(0);
        let curves = &project.tracks[midi].automation;
        assert_eq!(curves.len(), 1);
        assert_eq!(curves[0].target, Target::Send(0));
    }

    #[test]
    fn separate_outputs_follow_their_bus() {
        let mut project = midi_project();
        for _ in 0..3 {
            project.add_bus();
        }
        project.tracks[1].instrument_plugin = Some(PluginSlot {
            outputs: BTreeMap::from([(0, 0), (1, 1), (2, 2), (3, 9)]),
            ..crate::plugins::missing(1)
        });
        let routes = |project: &Project| project.tracks[1].side_outputs().collect::<Vec<_>>();
        project.normalize(Path::new(""));
        assert_eq!(routes(&project), [(0, 0), (1, 1), (2, 2)]);
        project.remove_bus(1);
        assert_eq!(routes(&project), [(0, 0), (2, 1)]);
        // Une sortie déplacée ne donne plus le même rendu.
        let mut moved = project.tracks[1].clone();
        assert!(moved.renders_like(&project.tracks[1]));
        moved.instrument_plugin.as_mut().unwrap().outputs.clear();
        assert!(!moved.renders_like(&project.tracks[1]));
    }

    #[test]
    fn midi_clips_follow_the_tempo_and_audio_does_not() {
        let mut project = midi_project();
        let before = project.clone();
        project.set_tempo_at(0.0, 60.0);
        assert_eq!(project.tracks[0], before.tracks[0]);
        let clip = &project.tracks[1].clips[0];
        assert_eq!((clip.start, clip.length), (4.0, 4.0));
        assert_eq!(clip.notes.as_ref().unwrap()[1].start, 1.0);
        project.set_tempo_at(0.0, 120.0);
        assert_eq!(project, before);
    }

    #[test]
    fn splitting_and_trimming_midi_keeps_only_the_notes_inside() {
        let mut project = midi_project();
        let placed = |project: &Project| {
            let clips = project.tracks[1].clips.iter();
            clips
                .map(|clip| {
                    let notes = clip.placed_notes(1_000);
                    notes.map(|note| (note.start, note.length)).collect()
                })
                .collect::<Vec<Vec<_>>>()
        };
        assert_eq!(placed(&project), [[(2_000, 500), (2_500, 1_000)]]);
        project.split_at(2.5, &Selection::new());
        assert_eq!(placed(&project), [[(2_000, 500)], [(2_500, 1_000)]]);
        project.tracks[1].clips[1].length = 0.25;
        project.tracks[1].clips[1].start = 5.0;
        assert_eq!(placed(&project)[1], [(5_000, 250)]);
    }

    #[test]
    fn midi_and_audio_clips_stay_on_their_own_tracks() {
        let mut project = midi_project();
        let (audio, midi) = (1, project.tracks[1].clips[0].id);
        project.move_to_track(audio, 1);
        project.move_to_track(midi, 0);
        assert_eq!(
            (project.find(audio), project.find(midi)),
            (Some((0, 0)), Some((1, 0)))
        );
        assert_eq!(project.add_midi_clip(0, 0.0, 1.0), None);

        // Collé dans un projet dont les pistes sont inversées.
        let copied = project.copy(&[audio, midi].into());
        let mut other = Project::default();
        other.add_midi_track();
        other.add_track();
        other.paste(&copied, 0.0);
        let kinds: Vec<_> = other
            .tracks
            .iter()
            .map(|track| (track.is_midi(), track.clips.len()))
            .collect();
        assert_eq!(kinds, [(true, 0), (false, 1), (true, 1)]);
    }

    #[test]
    fn the_scale_is_saved_with_a_valid_root() {
        use crate::harmony::Mode;
        let mut project = Project {
            scale: Some(Scale {
                root: 9,
                mode: Mode::Dorian,
            }),
            ..Default::default()
        };
        let reopened = Project::from_json(project.to_json().unwrap()).unwrap();
        assert_eq!(reopened, project);
        project.scale = Some(Scale {
            root: 200,
            mode: Mode::Dorian,
        });
        let reopened = Project::from_json(project.to_json().unwrap()).unwrap();
        assert_eq!(reopened.scale.unwrap().root, 200 % 12);
    }

    #[test]
    fn midi_tracks_survive_a_save() {
        let path = std::env::temp_dir().join(format!("rustudio-midi-{}", std::process::id()));
        let mut saved = midi_project();
        saved.tracks.remove(0);
        saved.save(&path).unwrap();
        let loaded = Project::load(&path);
        std::fs::remove_file(&path).unwrap();
        let mut loaded = loaded.unwrap();
        // L'identifiant n'est pas enregistré.
        loaded.tracks[0].clips[0].id = saved.tracks[0].clips[0].id;
        assert_eq!(loaded, saved);
    }

    #[test]
    fn removing_a_bus_keeps_the_others_connected() {
        let mut project = project(vec![vec![], vec![], vec![]]);
        for _ in 0..3 {
            project.add_bus();
        }
        project.tracks[0].output = Some(1);
        project.tracks[1].output = Some(2);
        project.tracks[2].set_send(1, -6.0);
        project.tracks[2].set_send(2, -12.0);
        project.remove_bus(1);
        let outputs: Vec<_> = project.tracks.iter().map(|track| track.output).collect();
        assert_eq!(outputs, [None, Some(1), None]);
        assert_eq!(project.tracks[2].send_db(1), -12.0);
        assert_eq!(project.tracks[2].send_db(0), GAIN_FLOOR_DB);

        // Couper un départ équivaut à ne jamais l'avoir ouvert.
        project.tracks[2].set_send(1, GAIN_FLOOR_DB);
        assert!(project.tracks[2].sends.is_empty());
    }

    #[test]
    fn the_reference_follows_the_project_but_is_not_one_of_its_files() {
        let folder = std::env::temp_dir().join(format!("rustudio-ref-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let project = Project {
            reference: Some(folder.join("modèle.mp3")),
            ..Project::default()
        };
        assert_eq!(project.files().count(), 0);
        let path = folder.join("essai.rustudio");
        project.save(&path).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        let loaded = Project::load(&path);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(json.contains("\"reference\": \"modèle.mp3\""));
        assert_eq!(loaded.unwrap(), project);
    }

    #[test]
    fn buses_feed_each_other_without_circles() {
        let mut project = project(vec![vec![]]);
        for _ in 0..6 {
            project.add_bus();
        }
        // 0 → 1 → 2, et 0 → 2 par un départ.
        project.buses[0].output = Some(1);
        project.buses[1].output = Some(2);
        project.buses[0].set_send(2, -6.0);
        assert!(!project.can_link_buses(2, 0) && !project.can_link_buses(1, 1));
        assert!(project.can_link_buses(2, 3));
        project.buses[2].output = Some(3);
        // Quatre bus à la suite, pas cinq.
        assert!(!project.can_link_buses(3, 4) && !project.can_link_buses(4, 0));
        assert!(project.can_link_buses(4, 3));
        assert_eq!(
            project.buses_after(|bus| bus == 1),
            [false, true, true, true, false, false]
        );
        assert_eq!(
            project.buses_before(2),
            [true, true, true, false, false, false]
        );

        let path = std::env::temp_dir().join(format!("rustudio-chaine-{}", std::process::id()));
        project.save(&path).unwrap();
        assert_eq!(Project::load(&path).unwrap().buses, project.buses);
        // Un fichier abîmé : le chemin de trop est coupé, les autres restent.
        let mut wrong = project.clone();
        wrong.buses[3].output = Some(0);
        wrong.buses[4].output = Some(40);
        wrong.save(&path).unwrap();
        let loaded = Project::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(loaded.buses, project.buses);

        project.remove_bus(1);
        assert_eq!(project.buses[0].output, None);
        assert_eq!(project.buses[0].send_db(1), -6.0);
        assert_eq!(project.buses[1].output, Some(2));
    }

    #[test]
    fn effects_and_buses_survive_a_save_and_bad_links_are_dropped() {
        let path = std::env::temp_dir().join(format!("rustudio-bus-{}", std::process::id()));
        let mut saved = project(vec![vec![], vec![]]);
        saved.add_bus();
        saved.buses[0].effects.compressor.lookahead = true;
        saved.tracks[0].output = Some(0);
        saved.tracks[0].effects.eq.bands[3].db = -4.0;
        saved.tracks[1].set_send(0, -10.0);
        saved.save(&path).unwrap();
        let loaded = Project::load(&path);
        assert_eq!(loaded.unwrap(), saved);

        saved.tracks[0].output = Some(7);
        saved.tracks[0].effects.compressor.ratio = 900.0;
        saved.save(&path).unwrap();
        let loaded = Project::load(&path);
        std::fs::remove_file(&path).unwrap();
        let loaded = loaded.unwrap();
        assert_eq!(loaded.tracks[0].output, None);
        assert_eq!(loaded.tracks[0].effects.compressor.ratio, 20.0);
    }

    #[test]
    fn a_saved_folder_can_be_moved() {
        let root = std::env::temp_dir().join(format!("rustudio-projet-{}", std::process::id()));
        let (before, after) = (root.join("avant"), root.join("après"));
        std::fs::create_dir_all(&before).unwrap();

        let mut original = project(vec![vec![clip(1, 0.5, 2.0), clip(2, 3.0, 1.0)]]);
        original.tempo = 98.5;
        original.tracks[0].pan = -0.25;
        original.tracks[0].clips[0].source = before.join("audio").join("voix.wav");
        let elsewhere = std::env::temp_dir().join("ailleurs.wav");
        original.tracks[0].clips[1].source = elsewhere.clone();
        original.add_midi_track();
        let mut kit = Kit::drums();
        kit.add(vec![before.join("audio").join("kick.wav")], Some(36));
        original.tracks[1].kit = Some(kit);
        original.save(&before.join("a.rustudio")).unwrap();
        // Une seconde sauvegarde remplace la première.
        original.save(&before.join("a.rustudio")).unwrap();
        std::fs::rename(&before, &after).unwrap();
        let loaded = Project::load(&after.join("a.rustudio"));
        let files = std::fs::read_dir(&after).unwrap().count();
        std::fs::remove_dir_all(&root).unwrap();

        let loaded = loaded.unwrap();
        assert_eq!(files, 1, "aucun fichier partiel");
        let sources: Vec<_> = loaded.clips().map(|clip| clip.source.clone()).collect();
        assert_eq!(sources, [after.join("audio/voix.wav"), elsewhere]);
        let kit = loaded.tracks[1].kit.as_ref().unwrap();
        assert!(kit.files().eq([after.join("audio/kick.wav")]));
        assert_eq!(kit.pads.len(), Kit::drums().pads.len());
        assert_eq!((loaded.tempo, loaded.tracks[0].pan), (98.5, -0.25));
    }

    #[test]
    fn a_frozen_track_plays_its_render_until_it_changes() {
        let mut project = project(vec![vec![clip(1, 1.0, 1.0)], vec![clip(2, 0.0, 1.0)]]);
        let volume = |target| Automation {
            target,
            points: vec![Point {
                time: 0.0,
                value: 0.0,
            }],
        };
        project.tracks[1].name = "Basse".to_owned();
        project.tracks[1].gain_db = -6.0;
        project.tracks[1].effects.eq.enabled = true;
        project.tracks[1].automation = vec![volume(Target::Volume)];
        let source = project.to_freeze(1).unwrap();
        assert_eq!(source.tracks.len(), 1);
        assert_eq!(
            (source.tracks[0].gain_db, source.tracks[0].automation.len()),
            (0.0, 0)
        );
        assert!(source.tracks[0].effects.eq.enabled);
        // Déplacer la piste ou baisser son volume ne change pas le rendu.
        project.move_track(1, 0);
        project.tracks[0].gain_db = -3.0;
        assert!(project.freeze(&source, "gel.wav".into()));
        assert!(!project.freeze(&source, "encore.wav".into()));

        let mut media = Media::default();
        let audio = LoadedAudio::in_memory(daw_core::AudioClip::mono(vec![0.0; 96_000]), 48_000);
        media.insert(Path::new("gel.wav"), audio);
        let played = project.tracks[0].played(&media);
        assert_eq!((played.gain_db, played.clips.len()), (-3.0, 1));
        assert_eq!(played.clips[0].length, 2.0);
        assert!(!played.effects.eq.enabled && played.automation.len() == 1);
        assert!(project.files().any(|path| path == "gel.wav"));

        let before = project.clone();
        project.tracks[0].pan = 0.5;
        project.tracks[1].clips.clear();
        assert!(project.thaw_changed(&before).is_empty());
        project.tracks[0].effects.eq.bands[3].db = 2.0;
        assert_eq!(project.thaw_changed(&before), ["Basse"]);
        assert_eq!(project.tracks[0].frozen, None);
        let mut project = before.clone();
        project.tempo += 1.0;
        assert_eq!(project.thaw_changed(&before), ["Basse"]);
        // Un rendu arrivé trop tard est refusé.
        assert!(!project.freeze(&source, "gel.wav".into()));
    }

    /// La piste 0 suit la 2, qui suit la 1.
    fn driven() -> Project {
        let clips = |id| vec![clip(id, 0.0, 1.0)];
        let mut project = project(vec![clips(1), clips(2), clips(3), clips(4)]);
        for (index, name) in ["Basse", "Caisse", "Nappe", "Voix"].into_iter().enumerate() {
            project.tracks[index].name = name.to_owned();
        }
        project.add_bus();
        for (index, driver) in [(0, 2), (2, 1)] {
            let compressor = &mut project.tracks[index].effects.compressor;
            (compressor.enabled, compressor.key) = (true, Some(driver));
        }
        let bus = &mut project.buses[0].effects.compressor;
        (bus.enabled, bus.key) = (true, Some(1));
        project
    }

    fn driver(project: &Project, name: &str) -> Option<String> {
        let track = project.tracks.iter().find(|track| track.name == name)?;
        let driver = track.effects.compressor.key?;
        Some(project.tracks[driver].name.clone())
    }

    #[test]
    fn drivers_follow_their_track_and_never_form_a_circle() {
        let mut project = driven();
        project.master.effects.compressor.key = Some(3);
        let names = |project: &Project, strip| {
            let drivers = project.possible_drivers(strip).into_iter();
            drivers.map(|(_, name)| name).collect::<Vec<_>>()
        };
        assert_eq!(names(&project, Strip::Track(1)), ["Voix"]);
        assert_eq!(names(&project, Strip::Track(2)), ["Caisse", "Voix"]);
        assert_eq!(names(&project, Strip::Track(0)).len(), 3);
        assert_eq!(names(&project, Strip::Master).len(), 4);

        for (from, to) in [(0, 3), (3, 1), (2, 0)] {
            project.move_track(from, to);
            assert_eq!(driver(&project, "Basse").unwrap(), "Nappe");
            assert_eq!(driver(&project, "Nappe").unwrap(), "Caisse");
            let bus = project.buses[0].effects.compressor.key.unwrap();
            assert_eq!(project.tracks[bus].name, "Caisse");
        }
        let gone = project
            .tracks
            .iter()
            .position(|track| track.name == "Nappe");
        project.remove_track(gone.unwrap());
        assert_eq!(driver(&project, "Basse"), None);
        let master = project.master.effects.compressor.key.unwrap();
        assert_eq!(project.tracks[master].name, "Voix");
    }

    #[test]
    fn an_arpeggio_is_saved_and_can_be_written_into_the_clips() {
        let mut project = Project::default();
        project.add_midi_track();
        let id = project.add_midi_clip(0, 1.0, 4.0).unwrap();
        let held = |start, pitch| Note {
            start,
            length: 2.0,
            pitch,
            velocity: 0.8,
        };
        let (_, clip) = project.find(id).unwrap();
        // La dernière dépasse du clip rogné, la première est cachée.
        let clip = &mut project.tracks[0].clips[clip];
        clip.notes = Some(vec![
            held(0.0, 40),
            held(0.5, 60),
            held(0.5, 64),
            held(3.0, 67),
        ]);
        (clip.offset, clip.length) = (0.5, 3.0);
        let map = project.tempo_map();
        let plain = project.tracks[0].clone();
        assert!(plain.written_arp().is_none());
        project.tracks[0].arp.enabled = true;
        project.tracks[0].arp.length = 200;
        assert!(!project.tracks[0].renders_like(&plain));

        let json = serde_json::to_string(&project).unwrap();
        let mut read: Project = serde_json::from_str(&json).unwrap();
        read.normalize(Path::new(""));
        assert_eq!(read.tracks[0].arp.length, 16);
        assert!(read.tracks[0].arp.enabled);
        // Un ancien projet n'en a pas.
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("arp"));

        let heard = project.tracks[0].placed_notes(&map, 48_000);
        assert!(heard.len() > 15 && heard[0].start == 48_000);
        let track = &mut project.tracks[0];
        track.write_arp(&map);
        assert!(!track.arp.enabled);
        let written = track.placed_notes(&map, 48_000);
        assert_eq!(written, heard);
        let notes = track.clips[0].notes.as_ref().unwrap();
        assert_eq!((notes[0].pitch, notes[0].length), (40, 2.0));
    }

    #[test]
    fn the_master_strip_is_saved_and_bad_drivers_are_dropped() {
        let mut saved = driven();
        saved.master.effects.saturation.enabled = true;
        saved.master.effects.compressor.key = Some(1);
        saved.master.automation = vec![Automation {
            target: Target::Effect(daw_core::effects::EffectParam::Drive),
            points: vec![Point {
                time: 1.0,
                value: 12.0,
            }],
        }];
        let reopened = Project::from_json(saved.to_json().unwrap()).unwrap();
        assert_eq!(reopened.master, saved.master);
        assert_eq!(reopened.buses, saved.buses);
        assert_eq!(driver(&reopened, "Basse").unwrap(), "Nappe");
        let plain = project(vec![]).to_json().unwrap().to_string();
        assert!(!plain.contains("\"master\"") && !plain.contains("\"key\""));

        saved.tracks[1].effects.compressor.key = Some(0);
        saved.tracks[3].effects.compressor.key = Some(3);
        saved.buses[0].effects.compressor.key = Some(99);
        saved.master.automation[0].target = Target::Volume;
        let safe = Project::from_json(saved.to_json().unwrap()).unwrap();
        for track in 0..4 {
            let key = safe.tracks[track].effects.compressor.key;
            assert!(key.is_none_or(|key| !safe.follows(key, track)));
        }
        // Le cercle n'est ouvert qu'à un endroit.
        let keys = safe.tracks.iter().map(|t| t.effects.compressor.key);
        assert_eq!(keys.flatten().count(), 2);
        assert_eq!(safe.buses[0].effects.compressor.key, None);
        assert!(safe.master.automation.is_empty());
    }

    #[test]
    fn a_frozen_track_thaws_when_its_driver_changes() {
        let mut project = driven();
        let source = project.to_freeze(0).unwrap();
        let names: Vec<_> = source.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Basse", "Nappe", "Caisse"]);
        let muted: Vec<_> = source.tracks.iter().map(|track| track.muted).collect();
        assert_eq!(muted, [false, true, true]);
        assert_eq!(driver(&source, "Basse").unwrap(), "Nappe");
        project.move_track(1, 3);
        assert!(project.freeze(&source, "gel.wav".into()));

        let before = project.clone();
        let caisse = 3;
        project.move_track(0, 1);
        project.tracks[caisse].gain_db = -20.0;
        project.tracks[caisse].muted = true;
        assert!(project.thaw_changed(&before).is_empty());
        // Même de loin, le son du pilote compte.
        project.tracks[caisse].clips[0].start = 0.5;
        assert_eq!(project.thaw_changed(&before), ["Basse"]);
        let mut project = before.clone();
        project.remove_track(caisse);
        assert_eq!(project.thaw_changed(&before), ["Basse"]);
    }

    #[test]
    fn levels_apply_to_the_audio_of_the_selection() {
        let mut media = Media::default();
        // La partie forte est rognée : elle ne compte pas.
        let mut samples = vec![0.25; 96_000];
        samples[80_000] = 1.0;
        let audio = LoadedAudio::in_memory(daw_core::AudioClip::mono(samples), 48_000);
        media.insert(Path::new("clip.wav"), audio);
        let mut project = project(vec![vec![clip(1, 0.0, 1.0), clip(2, 3.0, 2.0)]]);
        let mut absent = clip(3, 6.0, 1.0);
        absent.source = "absent.wav".into();
        project.tracks[0].clips.push(absent);

        let all = Selection::from([1, 2, 3]);
        project.edit_levels(&all, LevelEdit::Shift(2.0), &media);
        project.edit_levels(&all, LevelEdit::Normalize, &media);
        let gains: Vec<_> = project.clips().map(|clip| clip.gain_db).collect();
        assert!((gains[0] - 11.04).abs() < 0.01, "{gains:?}");
        assert!(
            (gains[1] + 1.0).abs() < 0.01 && gains[2] == 2.0,
            "{gains:?}"
        );

        project.edit_levels(&Selection::from([2]), LevelEdit::Invert, &media);
        project.edit_levels(&Selection::from([2]), LevelEdit::Reset, &media);
        let clip = &project.tracks[0].clips[1];
        let region = clip.region(media.get(&clip.source).unwrap());
        assert_eq!(region.gain, -1.0);
        project.edit_levels(&all, LevelEdit::Shift(100.0), &media);
        assert_eq!(project.tracks[0].clips[0].gain_db, CLIP_GAIN_DB);
    }

    #[test]
    fn a_midi_export_imports_back_the_same() {
        let mut project = Project::default();
        project.set_tempo_at(0.0, 96.0);
        project.set_tempo_at(4.0, 150.0);
        project.set_signature_at(4.0, Signature { beats: 3, unit: 4 });
        project.add_midi_track();
        let id = project.add_midi_clip(0, 1.0, 8.0).unwrap();
        let clip = project.clip_mut(id).unwrap();
        clip.offset = 0.5;
        for (start, pitch) in [(0.0, 50), (0.5, 60), (3.0, 64)] {
            clip.notes.as_mut().unwrap().push(Note {
                start,
                length: 0.4,
                pitch,
                velocity: 100.0 / 127.0,
            });
        }
        project.tracks[0].kit = Some(Kit::drums());
        project.add_track();

        let path = std::env::temp_dir().join(format!("rustudio-{}.mid", std::process::id()));
        daw_io::save_midi(&path, &project.to_midi()).unwrap();
        let file = daw_io::load_midi(&path);
        std::fs::remove_file(&path).unwrap();
        let file = file.unwrap();
        assert!(file.tracks[0].drums);
        let mut read = Project::default();
        assert_eq!(read.import_midi(&file, "essai"), 1);
        assert_eq!((read.tempo, &read.changes), (96.0, &project.changes));
        let heard = |project: &Project| -> Vec<_> {
            let notes = project.clips().flat_map(|clip| clip.placed_notes(1_000));
            notes.map(|note| (note.start, note.pitch)).collect()
        };
        // La note cachée avant le début du clip n'est pas exportée.
        assert_eq!(heard(&project).len(), 2);
        for (found, expected) in heard(&read).iter().zip(heard(&project)) {
            assert!(found.0.abs_diff(expected.0) <= 1 && found.1 == expected.1);
        }
    }

    #[test]
    fn markers_follow_the_bars_and_guide_the_playhead() {
        let mut project = Project::default();
        for time in [8.0, 2.0, 8.0] {
            project.add_marker(time);
        }
        assert_eq!(project.markers.len(), 2);
        assert_eq!(project.markers[1].name, "Repère 2");
        assert_eq!(project.marker_after(2.0), Some(8.0));
        assert_eq!(project.marker_after(8.0), None);
        assert_eq!(
            (project.marker_before(8.0), project.marker_before(2.0)),
            (2.0, 0.0)
        );
        project.set_tempo_at(0.0, 60.0);
        assert_eq!(project.markers[0].time, 16.0);
        let json = project.to_json().unwrap();
        assert_eq!(Project::from_json(json).unwrap(), project);
    }

    #[test]
    fn hand_edited_files_are_made_safe() {
        let mut broken = project(vec![
            vec![clip(1, -5.0, -1.0), clip(1, 0.0, 1.0)];
            MAX_TRACKS + 8
        ]);
        broken.tempo = 0.0;
        broken.loop_range.enabled = true;
        broken.loop_range.start = -3.0;
        broken.tracks[0].gain_db = 500.0;
        broken.normalize(Path::new("dossier"));
        assert_eq!(broken.tracks.len(), MAX_TRACKS);
        assert_eq!(broken.tempo, MIN_TEMPO);
        assert_eq!(broken.loop_range, LoopRange::default());
        assert_eq!(broken.tracks[0].gain_db, GAIN_CEILING_DB);
        let first = &broken.tracks[0].clips[0];
        assert_eq!((first.start, first.length), (0.0, MIN_CLIP_SECONDS));
        assert_ne!(first.id, broken.tracks[0].clips[1].id);
    }

    #[test]
    fn fader_floor_is_silence() {
        assert_eq!(fader_gain(GAIN_FLOOR_DB), 0.0);
        assert_eq!(fader_gain(0.0), 1.0);
    }
}
