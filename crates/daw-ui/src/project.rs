//! Modèle du projet : source de vérité de l'interface, enregistrée telle quelle.
//! Toutes les durées sont en secondes, indépendantes du périphérique audio.

use std::path::{Path, PathBuf};

use daw_core::{DEFAULT_TEMPO, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Region, dsp};
use serde::{Deserialize, Serialize};

use crate::media::LoadedAudio;

/// En bas de course, un curseur de volume coupe complètement le son.
pub const GAIN_FLOOR_DB: f32 = -60.0;
pub const GAIN_CEILING_DB: f32 = 6.0;
/// Durée minimale d'un clip après rognage ou découpe.
pub const MIN_CLIP_SECONDS: f64 = 0.01;
/// Position maximale acceptée à l'ouverture d'un projet : une journée.
const MAX_START_SECONDS: f64 = 86_400.0;

const FILE_VERSION: u32 = 1;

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
}

impl Clip {
    pub fn end(&self) -> f64 {
        self.start + self.length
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
    pub clips: Vec<Clip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub tempo: f32,
    pub master_db: f32,
    pub tracks: Vec<Track>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            tempo: DEFAULT_TEMPO,
            master_db: 0.0,
            tracks: Vec::new(),
        }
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

    pub fn remove_clip(&mut self, id: u64) {
        if let Some((track, clip)) = self.find(id) {
            self.tracks[track].clips.remove(clip);
        }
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

    /// Copie le clip juste après lui-même et renvoie l'identifiant de la copie.
    pub fn duplicate_clip(&mut self, id: u64) -> Option<u64> {
        let (track, clip) = self.find(id)?;
        let original = &self.tracks[track].clips[clip];
        let copy = Clip {
            id: self.next_id(),
            start: original.end(),
            ..original.clone()
        };
        let id = copy.id;
        self.tracks[track].clips.push(copy);
        Some(id)
    }

    /// Coupe en deux le clip `selected` s'il passe sous `time`, sinon tous les
    /// clips qui y passent. La partie gauche garde l'identifiant.
    pub fn split_at(&mut self, time: f64, selected: Option<u64>) {
        let crosses = |clip: &Clip| {
            time - clip.start >= MIN_CLIP_SECONDS && clip.end() - time >= MIN_CLIP_SECONDS
        };
        let only = selected.filter(|id| self.clips().any(|clip| clip.id == *id && crosses(clip)));
        let mut next_id = self.next_id();
        for track in &mut self.tracks {
            let mut created = Vec::new();
            for clip in &mut track.clips {
                if !crosses(clip) || only.is_some_and(|id| id != clip.id) {
                    continue;
                }
                let left = time - clip.start;
                created.push(Clip {
                    id: next_id,
                    source: clip.source.clone(),
                    start: time,
                    offset: clip.offset + left,
                    length: clip.length - left,
                });
                next_id += 1;
                clip.length = left;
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
        let mut id = 0;
        for track in &mut self.tracks {
            track.gain_db = track.gain_db.clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB);
            track.pan = track.pan.clamp(-1.0, 1.0);
            for clip in &mut track.clips {
                id += 1;
                clip.id = id;
                clip.source = folder.join(&clip.source);
                clip.start = clip.start.clamp(0.0, MAX_START_SECONDS);
                clip.offset = clip.offset.max(0.0);
                clip.length = clip.length.max(MIN_CLIP_SECONDS);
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
        one.split_at(3.0, Some(2));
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
        all.split_at(3.0, None);
        assert_eq!(all.clips().count(), 4);

        let mut none = base.clone();
        none.split_at(0.0, None);
        assert_eq!(none, base);
    }

    #[test]
    fn duplicate_follows_the_original() {
        let mut project = project(vec![vec![clip(7, 1.0, 2.0)]]);
        assert_eq!(project.duplicate_clip(7), Some(8));
        assert_eq!(project.clip_mut(8).unwrap().start, 3.0);
        project.remove_clip(7);
        assert_eq!(project.clips().count(), 1);
        assert_eq!(project.duplicate_clip(7), None);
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
        broken.tracks[0].gain_db = 500.0;
        broken.normalize(Path::new("dossier"));
        assert_eq!(broken.tracks.len(), MAX_TRACKS);
        assert_eq!(broken.tempo, MIN_TEMPO);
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
