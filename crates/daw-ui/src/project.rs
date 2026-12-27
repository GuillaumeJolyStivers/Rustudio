//! Modèle du projet : source de vérité de l'interface, enregistrée telle quelle.
//! Toutes les durées sont en secondes, indépendantes du périphérique audio.

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};

use daw_core::effects::EffectSettings;
use daw_core::{
    DEFAULT_TEMPO, MAX_BUSES, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Region, dsp, fade_curve,
};
use serde::{Deserialize, Serialize};

use crate::media::LoadedAudio;

/// En bas de course, un curseur de volume coupe complètement le son.
pub const GAIN_FLOOR_DB: f32 = -60.0;
pub const GAIN_CEILING_DB: f32 = 6.0;
/// Durée minimale d'un clip après rognage ou découpe.
pub const MIN_CLIP_SECONDS: f64 = 0.01;
/// Durée minimale d'une boucle, au-dessus de ce qu'exige le moteur.
pub const MIN_LOOP_SECONDS: f64 = 0.05;
/// Position maximale acceptée à l'ouverture d'un projet : une journée.
const MAX_START_SECONDS: f64 = 86_400.0;

/// 2 : fondus des clips. 3 : effets et bus.
const FILE_VERSION: u32 = 3;

/// Identifiants des clips choisis.
pub type Selection = BTreeSet<u64>;

pub fn fader_gain(db: f32) -> f32 {
    if db <= GAIN_FLOOR_DB {
        0.0
    } else {
        dsp::db_to_gain(db)
    }
}

/// Portion d'un fichier audio placée sur une piste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    #[serde(skip)]
    pub id: u64,
    pub source: PathBuf,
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
    pub clips: Vec<Clip>,
}

impl Track {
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
            && target < self.tracks.len()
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

    /// Colle à `time`, chaque clip sur la piste de même rang que l'original.
    /// Crée les pistes manquantes. Renvoie les nouveaux clips.
    pub fn paste(&mut self, clipboard: &Clipboard, time: f64) -> Selection {
        let mut pasted = Selection::new();
        for (track, clip) in &clipboard.clips {
            while self.tracks.len() <= *track {
                self.add_track();
            }
            let id = self.next_id();
            self.tracks[*track].clips.push(Clip {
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

        // Écrit à côté puis renomme : un échec laisse l'ancien projet intact.
        let mut partial = path.as_os_str().to_owned();
        partial.push(".partiel");
        let partial = Path::new(&partial);
        std::fs::write(partial, json)
            .and_then(|()| std::fs::rename(partial, path))
            .map_err(|error| {
                let _ = std::fs::remove_file(partial);
                error.to_string()
            })
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let json = std::fs::read(path).map_err(|error| error.to_string())?;
        let file: ProjectFile = serde_json::from_slice(&json)
            .map_err(|error| format!("ce n'est pas un projet valide ({error})"))?;
        if file.version > FILE_VERSION {
            return Err("projet créé par une version plus récente de Rustudio".to_owned());
        }
        let folder = path.parent().unwrap_or(Path::new(""));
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
            track.output = track.output.filter(|bus| *bus < bus_count);
            track.sends.truncate(bus_count);
            for db in &mut track.sends {
                *db = db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            }
            track.trim_sends();
            for clip in &mut track.clips {
                id += 1;
                clip.id = id;
                clip.source = folder.join(&clip.source);
                clip.start = clip.start.clamp(0.0, MAX_START_SECONDS);
                clip.offset = clip.offset.max(0.0);
                clip.length = clip.length.max(MIN_CLIP_SECONDS);
                clip.limit_fades();
            }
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
