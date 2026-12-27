//! Modèle du projet : source de vérité de l'interface, enregistrée telle quelle.
//! Toutes les durées sont en secondes, indépendantes du périphérique audio.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use daw_core::effects::EffectSettings;
use daw_core::synth::{self, SynthSettings};
use daw_core::{
    DEFAULT_TEMPO, MAX_BUSES, MAX_PLUGINS, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Region, Strip, dsp,
    fade_curve,
};
use daw_io::MidiFile;
use daw_plugins::{Place, PluginKey, PluginState, Wanted};
use serde::{Deserialize, Serialize};

use crate::media::{LoadedAudio, file_name};

/// En bas de course, un curseur de volume coupe complètement le son.
pub const GAIN_FLOOR_DB: f32 = -60.0;
pub const GAIN_CEILING_DB: f32 = 6.0;
/// Durée minimale d'un clip après rognage ou découpe.
pub const MIN_CLIP_SECONDS: f64 = 0.01;
/// Durée minimale d'une boucle, au-dessus de ce qu'exige le moteur.
pub const MIN_LOOP_SECONDS: f64 = 0.05;
/// Durée minimale d'une note.
pub const MIN_NOTE_SECONDS: f64 = 0.01;
/// Position maximale acceptée à l'ouverture d'un projet : une journée.
const MAX_START_SECONDS: f64 = 86_400.0;

/// 2 : fondus des clips. 3 : effets et bus. 4 : pistes MIDI. 5 : plugins.
const FILE_VERSION: u32 = 5;

/// Identifiants des clips choisis.
pub type Selection = BTreeSet<u64>;

pub fn fader_gain(db: f32) -> f32 {
    if db <= GAIN_FLOOR_DB {
        0.0
    } else {
        dsp::db_to_gain(db)
    }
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
}

/// Note d'un clip MIDI. Instants en secondes, comme le reste du projet : changer
/// le tempo les recalcule (voir `Project::set_tempo`).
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
    /// Position sur la timeline.
    pub start: f64,
    /// Début de la portion dans le fichier.
    pub offset: f64,
    pub length: f64,
    /// Durée des fondus.
    #[serde(default)]
    pub fade_in: f64,
    #[serde(default)]
    pub fade_out: f64,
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

    /// Allonge un clip MIDI jusqu'à la mesure qui contient `end`, compté depuis le
    /// début du contenu.
    pub fn cover(&mut self, end: f64, tempo: f32) {
        if end > self.offset + self.length + 1.0e-6 {
            let bar = 240.0 / f64::from(tempo);
            let end = end - self.offset + self.start;
            self.length = (end / bar - 1.0e-6).ceil() * bar - self.start;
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

    pub fn region(&self, audio: &LoadedAudio) -> Region {
        let frames = |seconds: f64| (seconds * f64::from(audio.sample_rate)).round() as u64;
        let start = frames(self.start);
        Region {
            clip: audio.clip.clone(),
            start,
            offset: frames(self.offset) as usize,
            // Calculée depuis la fin : deux clips jointifs le restent.
            length: (frames(self.end()) - start) as usize,
            fade_in: frames(self.fade_in) as usize,
            fade_out: frames(self.fade_out) as usize,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Track {
    pub name: String,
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
    /// Joue les notes à la place du synthétiseur intégré.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument_plugin: Option<PluginSlot>,
    /// Avant les effets intégrés, dans l'ordre.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<PluginSlot>,
    pub clips: Vec<Clip>,
}

impl Track {
    pub fn is_midi(&self) -> bool {
        self.instrument.is_some()
    }

    /// Une piste ne porte qu'un genre de clip.
    pub fn accepts(&self, clip: &Clip) -> bool {
        self.is_midi() == clip.is_midi()
    }

    pub fn send_db(&self, bus: usize) -> f32 {
        self.sends.get(bus).copied().unwrap_or(GAIN_FLOOR_DB)
    }

    pub fn set_send(&mut self, bus: usize, db: f32) {
        if self.sends.len() <= bus {
            self.sends.resize(bus + 1, GAIN_FLOOR_DB);
        }
        self.sends[bus] = db;
        self.trim_sends();
    }

    /// Une seule écriture pour « aucun départ » : comparer deux projets reste juste.
    fn trim_sends(&mut self) {
        while self.sends.last().is_some_and(|db| *db <= GAIN_FLOOR_DB) {
            self.sends.pop();
        }
    }
}

/// Bus : reçoit des pistes ou leurs départs, et va au mixage général.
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
}

/// Région répétée. Garde sa place quand elle est désactivée.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct LoopRange {
    pub enabled: bool,
    pub start: f64,
    pub end: f64,
}

impl LoopRange {
    /// Active une boucle entre deux instants, dans un ordre quelconque. Rien si
    /// elle serait trop courte.
    pub fn between(a: f64, b: f64) -> Option<Self> {
        let range = Self {
            enabled: true,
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
    pub tempo: f32,
    #[serde(default)]
    pub loop_range: LoopRange,
    pub master_db: f32,
    pub tracks: Vec<Track>,
    #[serde(default)]
    pub buses: Vec<Bus>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            tempo: DEFAULT_TEMPO,
            loop_range: LoopRange::default(),
            master_db: 0.0,
            tracks: Vec::new(),
            buses: Vec::new(),
        }
    }
}

/// Clips copiés, indépendants du projet d'où ils viennent.
#[derive(Default)]
pub struct Clipboard {
    /// Rang de la piste et clip, placé par rapport au premier.
    clips: Vec<(usize, Clip)>,
    /// Du début du premier clip à la fin du dernier.
    length: f64,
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

impl Project {
    pub fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|track| &track.clips)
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
            self.loop_range = range;
        }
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
                start: 0.0,
                end: 16.0 * 60.0 / f64::from(self.tempo),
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
    }

    pub fn plugins_mut(&mut self) -> impl Iterator<Item = &mut PluginSlot> {
        let tracks = self.tracks.iter_mut();
        let buses = self.buses.iter_mut().flat_map(|bus| &mut bus.plugins);
        tracks
            .flat_map(|track| track.instrument_plugin.iter_mut().chain(&mut track.plugins))
            .chain(buses)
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
        let tracks = self.tracks.iter().enumerate().flat_map(|(index, track)| {
            let instrument = track.instrument_plugin.iter();
            instrument
                .map(move |slot| (Place::Instrument(index), slot))
                .chain(chain(Strip::Track(index), &track.plugins))
        });
        let buses = self.buses.iter().enumerate();
        let buses = buses.flat_map(|(index, bus)| chain(Strip::Bus(index), &bus.plugins));
        tracks
            .chain(buses)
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
        let mut clips = self.selected_clips(selection);
        let starts = clips.iter().map(|(_, clip)| clip.start);
        let start = starts.fold(f64::INFINITY, f64::min);
        for (_, clip) in &mut clips {
            clip.start -= start;
        }
        let length = clips.iter().map(|(_, clip)| clip.end());
        Clipboard {
            length: length.fold(0.0, f64::max),
            clips,
        }
    }

    /// Colle à `time`, chaque clip sur la piste de même rang que l'original, ou la
    /// suivante du même genre. Crée les pistes manquantes. Renvoie les nouveaux clips.
    pub fn paste(&mut self, clipboard: &Clipboard, time: f64) -> Selection {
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
            self.tracks[target].clips.push(Clip {
                id,
                start: time + clip.start,
                ..clip.clone()
            });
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
                name: format!("Piste {}", self.tracks.len() + 1),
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
            id,
            source: PathBuf::new(),
            notes: Some(Vec::new()),
            start,
            offset: 0.0,
            length,
            fade_in: 0.0,
            fade_out: 0.0,
        });
        Some(id)
    }

    /// Ajoute des notes jouées, triées, datées depuis le début du projet. Elles vont
    /// dans le clip qui se trouve là, sinon dans un nouveau. Renvoie les clips touchés.
    pub fn record_notes(
        &mut self,
        track: usize,
        notes: impl IntoIterator<Item = Note>,
    ) -> Selection {
        let mut touched = Selection::new();
        let mut next_id = self.next_id();
        let bar = 240.0 / f64::from(self.tempo);
        let Some(track) = self.tracks.get_mut(track).filter(|track| track.is_midi()) else {
            return touched;
        };
        // Clip créé pour cette prise : il s'allonge jusqu'au clip suivant.
        let mut created: Option<usize> = None;
        for note in notes {
            let clips = &mut track.clips;
            let holds =
                |clip: &Clip| note.start >= clip.start - 1.0e-6 && note.start < clip.end() - 1.0e-6;
            let earlier = clips.iter().map(|clip| clip.start);
            let latest = earlier
                .filter(|start| *start <= note.start)
                .fold(0.0, f64::max);
            let index = clips
                .iter()
                .position(holds)
                .or_else(|| created.filter(|index| clips[*index].start >= latest))
                .unwrap_or_else(|| {
                    let ends = clips.iter().map(Clip::end);
                    let free = ends
                        .filter(|end| *end <= note.start + 1.0e-6)
                        .fold(0.0, f64::max);
                    let first_bar = (note.start / bar + 1.0e-6).floor() * bar;
                    clips.push(Clip {
                        id: next_id,
                        source: PathBuf::new(),
                        notes: Some(Vec::new()),
                        start: first_bar.max(free),
                        offset: 0.0,
                        length: 0.0,
                        fade_in: 0.0,
                        fade_out: 0.0,
                    });
                    next_id += 1;
                    created = Some(clips.len() - 1);
                    clips.len() - 1
                });
            let length = note.length.max(MIN_NOTE_SECONDS);
            let end = note.start + length;
            let starts = clips.iter().map(|clip| clip.start);
            let clip_end = clips[index].end();
            let next = starts
                .filter(|start| *start > clips[index].start && *start >= clip_end - 1.0e-6)
                .fold(f64::INFINITY, f64::min);
            let clip = &mut clips[index];
            if end > clip_end + 1.0e-6 {
                // Mesure entière, sans mordre sur le clip suivant plus que la note.
                let rounded = (end / bar - 1.0e-6).ceil() * bar;
                clip.length = rounded.min(next).max(end) - clip.start;
            }
            let start = (note.start - clip.start).max(0.0) + clip.offset;
            clip.notes.get_or_insert_default().push(Note {
                start,
                length,
                ..note
            });
            touched.insert(clip.id);
        }
        touched
    }

    /// Ajoute une piste par piste du fichier, au début du projet, et renvoie leur
    /// nombre. Un projet sans clip prend le tempo du fichier ; sinon les notes
    /// suivent celui du projet.
    pub fn import_midi(&mut self, file: &MidiFile, name: &str) -> usize {
        if self.clips().next().is_none()
            && let Some(tempo) = file.tempo
        {
            self.set_tempo(tempo);
        }
        let beat = 60.0 / f64::from(self.tempo);
        let mut added = 0;
        for source in &file.tracks {
            if self.tracks.len() >= MAX_TRACKS {
                break;
            }
            let notes = source.notes.iter().map(|note| Note {
                start: note.start * beat,
                length: (note.length * beat).clamp(MIN_NOTE_SECONDS, MAX_START_SECONDS),
                pitch: note.pitch,
                velocity: note.velocity,
            });
            let notes: Vec<_> = notes
                .filter(|note| note.start <= MAX_START_SECONDS)
                .collect();
            let end = notes.iter().map(Note::end).fold(0.0, f64::max);
            let mut clip = Clip {
                id: self.next_id(),
                source: PathBuf::new(),
                notes: Some(notes),
                start: 0.0,
                offset: 0.0,
                length: 0.0,
                fade_in: 0.0,
                fade_out: 0.0,
            };
            clip.cover(end, self.tempo);
            self.add_midi_track();
            if let Some(track) = self.tracks.last_mut() {
                track.name = source.name.clone().unwrap_or_else(|| name.to_owned());
                if source.drums {
                    track.name.push_str(" (percussions)");
                }
                track.clips.push(clip);
            }
            added += 1;
        }
        added
    }

    /// Change le tempo. Les clips MIDI gardent leur place en mesures, donc bougent
    /// en secondes ; l'audio reste où il est.
    pub fn set_tempo(&mut self, tempo: f32) {
        let ratio = f64::from(self.tempo) / f64::from(tempo);
        self.tempo = tempo;
        let clips = self.tracks.iter_mut().flat_map(|track| &mut track.clips);
        for clip in clips.filter(|clip| clip.is_midi()) {
            for value in [&mut clip.start, &mut clip.offset, &mut clip.length] {
                *value *= ratio;
            }
            for note in clip.notes.iter_mut().flatten() {
                note.start *= ratio;
                note.length *= ratio;
            }
        }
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

    /// Supprime un bus. Ses pistes reviennent au mixage général, et les bus suivants
    /// gardent les leurs.
    pub fn remove_bus(&mut self, index: usize) {
        self.buses.remove(index);
        for track in &mut self.tracks {
            track.output = match track.output {
                Some(output) if output == index => None,
                Some(output) if output > index => Some(output - 1),
                output => output,
            };
            if index < track.sends.len() {
                track.sends.remove(index);
                track.trim_sends();
            }
        }
    }

    /// Scinde les clips choisis qui passent sous `time` ; s'il n'y en a aucun,
    /// tous les clips qui y passent. La partie gauche garde l'identifiant.
    pub fn split_at(&mut self, time: f64, selection: &Selection) {
        let crosses = |clip: &Clip| {
            time - clip.start >= MIN_CLIP_SECONDS && clip.end() - time >= MIN_CLIP_SECONDS
        };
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
                let left = time - clip.start;
                let mut right = Clip {
                    id: next_id,
                    start: time,
                    offset: clip.offset + left,
                    length: clip.length - left,
                    fade_in: 0.0,
                    ..clip.clone()
                };
                right.limit_fades();
                created.push(right);
                next_id += 1;
                clip.length = left;
                clip.fade_out = 0.0;
                clip.limit_fades();
            }
            track.clips.append(&mut created);
        }
    }

    /// Enregistre dans `path`. Les fichiers audio situés à côté du projet sont
    /// notés en chemin relatif, pour que le dossier reste déplaçable.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let folder = path.parent().unwrap_or(Path::new(""));
        let mut project = self.clone();
        for clip in project.tracks.iter_mut().flat_map(|track| &mut track.clips) {
            if let Ok(relative) = clip.source.strip_prefix(folder)
                && let Some(relative) = relative.to_str()
            {
                clip.source = relative.replace('\\', "/").into();
            }
        }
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
        let file: ProjectFile = serde_json::from_slice(&json)
            .map_err(|error| format!("ce n'est pas un projet valide ({error})"))?;
        Self::from_file(file, path.parent().unwrap_or(Path::new("")))
    }

    fn from_file(file: ProjectFile, folder: &Path) -> Result<Self, String> {
        if file.version > FILE_VERSION {
            return Err("projet créé par une version plus récente de Rustudio".to_owned());
        }
        let mut project = file.project;
        project.normalize(folder);
        Ok(project)
    }

    /// Rend sûr un projet lu sur disque, qui a pu être modifié à la main.
    fn normalize(&mut self, folder: &Path) {
        self.tempo = self.tempo.clamp(MIN_TEMPO, MAX_TEMPO);
        self.master_db = self.master_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
        self.tracks.truncate(MAX_TRACKS);
        self.buses.truncate(MAX_BUSES);
        for bus in &mut self.buses {
            bus.gain_db = bus.gain_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            bus.pan = bus.pan.clamp(-1.0, 1.0);
            bus.effects = bus.effects.sanitized();
            bus.plugins.truncate(MAX_PLUGINS);
        }
        let bus_count = self.buses.len();
        let range = &mut self.loop_range;
        range.start = range.start.clamp(0.0, MAX_START_SECONDS);
        range.end = range.end.clamp(0.0, MAX_START_SECONDS);
        if !range.is_set() {
            *range = LoopRange::default();
        }
        let mut id = 0;
        for track in &mut self.tracks {
            track.gain_db = track.gain_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            track.pan = track.pan.clamp(-1.0, 1.0);
            track.effects = track.effects.sanitized();
            track.instrument = track.instrument.map(SynthSettings::sanitized);
            if track.instrument.is_none() {
                track.instrument_plugin = None;
            }
            track.plugins.truncate(MAX_PLUGINS);
            track.output = track.output.filter(|bus| *bus < bus_count);
            track.sends.truncate(bus_count);
            for db in &mut track.sends {
                *db = db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            }
            track.trim_sends();
            for clip in &mut track.clips {
                id += 1;
                clip.id = id;
                if clip.is_midi() {
                    clip.source = PathBuf::new();
                    (clip.fade_in, clip.fade_out) = (0.0, 0.0);
                } else {
                    clip.source = folder.join(&clip.source);
                }
                for note in clip.notes.iter_mut().flatten() {
                    note.start = note.start.clamp(0.0, MAX_START_SECONDS);
                    note.length = note.length.clamp(MIN_NOTE_SECONDS, MAX_START_SECONDS);
                    note.pitch = note.pitch.min(synth::MAX_PITCH);
                    note.velocity = note.velocity.clamp(0.01, 1.0);
                }
                clip.start = clip.start.clamp(0.0, MAX_START_SECONDS);
                clip.offset = clip.offset.max(0.0);
                clip.length = clip.length.max(MIN_CLIP_SECONDS);
                clip.limit_fades();
            }
        }
        for (slot, id) in self.plugins_mut().zip(1..) {
            slot.id = id;
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn clip(id: u64, start: f64, length: f64) -> Clip {
        Clip {
            id,
            source: PathBuf::from("clip.wav"),
            notes: None,
            start,
            offset: 0.0,
            length,
            fade_in: 0.0,
            fade_out: 0.0,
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
        saved.tracks[1].instrument_plugin = Some(slot(3));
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
        let touched = project.record_notes(0, phrase);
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
        let touched = project.record_notes(0, phrase);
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
        assert!(project.record_notes(1, phrase).is_empty());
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
        };
        let mut file = MidiFile {
            tempo: Some(60.0),
            tempo_changes: false,
            tracks: vec![source(Some("Piano"), false), source(None, true)],
        };
        let mut project = Project::default();
        assert_eq!(project.import_midi(&file, "chanson"), 2);
        assert_eq!(project.tempo, 60.0);
        let names = project.tracks.iter().map(|track| track.name.as_str());
        assert!(names.eq(["Piano", "chanson (percussions)"]));
        assert_eq!(clips(&project), [(0.0, 8.0, 1)]);
        assert_eq!(played(&project), [(192_000, 96_000, 60)]);

        // Ajouté à un projet qui a déjà son tempo : les notes le suivent.
        file.tempo = Some(120.0);
        file.tracks = vec![source(None, false); MAX_TRACKS];
        assert_eq!(project.import_midi(&file, "suite"), MAX_TRACKS - 2);
        assert_eq!(project.tempo, 60.0);
        let notes = project.tracks[2].clips[0].notes.as_ref().unwrap();
        assert_eq!((notes[0].start, notes[0].length), (4.0, 2.0));
    }

    #[test]
    fn midi_clips_follow_the_tempo_and_audio_does_not() {
        let mut project = midi_project();
        let before = project.clone();
        project.set_tempo(60.0);
        assert_eq!(project.tracks[0], before.tracks[0]);
        let clip = &project.tracks[1].clips[0];
        assert_eq!((clip.start, clip.length), (4.0, 4.0));
        assert_eq!(clip.notes.as_ref().unwrap()[1].start, 1.0);
        project.set_tempo(120.0);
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
    fn effects_and_buses_survive_a_save_and_bad_links_are_dropped() {
        let path = std::env::temp_dir().join(format!("rustudio-bus-{}", std::process::id()));
        let mut saved = project(vec![vec![], vec![]]);
        saved.add_bus();
        saved.buses[0].effects.compressor.lookahead = true;
        saved.tracks[0].output = Some(0);
        saved.tracks[0].effects.eq.mid_db = -4.0;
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
        assert_eq!((loaded.tempo, loaded.tracks[0].pan), (98.5, -0.25));
    }

    #[test]
    fn hand_edited_files_are_made_safe() {
        let mut broken = project(vec![vec![clip(1, -5.0, -1.0), clip(1, 0.0, 1.0)]; 40]);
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
