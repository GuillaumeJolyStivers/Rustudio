//! Sons de l'utilisateur, rangés dans le dossier des réglages, et partage en un seul
//! fichier qui contient aussi leurs enregistrements.

use daw_core::tr;
use std::path::{Path, PathBuf};

use daw_core::sound::{SOURCES, SoundSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::{AUDIO_EXTENSIONS, has_extension};
use crate::media::safe_name;
use crate::piano_rythme;
use crate::project::write_atomic;
use crate::sounds::{Dress, FAMILIES, Preset};

const EXTENSION: &str = "json";
const AUDIO_FOLDER: &str = "Audio";
/// Format des fichiers partagés.
const SHARED: &str = "rustudio-sons";
const VERSION: u32 = 1;
/// Un fichier partagé plus gros n'est pas lu.
const MAX_SHARED: u64 = 256 * 1024 * 1024;
const MAX_SOUNDS: usize = 500;

#[derive(Serialize, Deserialize)]
struct SharedFile {
    format: String,
    version: u32,
    sounds: Vec<SharedSound>,
}

#[derive(Serialize, Deserialize)]
struct SharedSound {
    name: String,
    #[serde(default)]
    group: String,
    settings: SoundSettings,
    #[serde(default)]
    effects: Dress,
    #[serde(default)]
    audio: [Option<SharedAudio>; SOURCES],
}

#[derive(Serialize, Deserialize)]
struct SharedAudio {
    name: String,
    /// Contenu du fichier, en base 64.
    data: String,
}

pub struct SoundLibrary {
    /// `None` : aucun dossier où écrire.
    folder: Option<PathBuf>,
    sounds: Vec<Preset>,
}

impl SoundLibrary {
    pub fn new(folder: Option<PathBuf>) -> Self {
        let mut library = Self {
            folder,
            sounds: Vec::new(),
        };
        library.refresh();
        library
    }

    /// Par ordre alphabétique.
    pub fn sounds(&self) -> &[Preset] {
        &self.sounds
    }

    pub fn has(&self, name: &str) -> bool {
        // Windows et macOS ne distinguent pas la casse.
        let name = name.to_lowercase();
        let mut sounds = self.sounds.iter();
        sounds.any(|sound| sound.name.to_lowercase() == name)
    }

    fn folder(&self) -> Result<&Path, String> {
        let folder = self.folder.as_deref();
        folder.ok_or_else(|| {
            tr!(
                "dossier des réglages introuvable",
                "settings folder not found"
            )
            .to_owned()
        })
    }

    pub fn refresh(&mut self) {
        let Some(folder) = &self.folder else {
            return;
        };
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let read = |path: PathBuf| {
            if !has_extension(&path, &[EXTENSION]) {
                return None;
            }
            let mut sound: Preset = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            // Le nom du fichier fait foi : il a pu être renommé.
            sound.name = path.file_stem()?.to_str()?.to_owned();
            sound.settings = sound.settings.sanitized();
            for file in sound.files.iter_mut().flatten() {
                *file = folder.join(&*file);
            }
            Some(sound)
        };
        self.sounds = entries.filter_map(|entry| read(entry.path())).collect();
        self.sounds.sort_by_key(|sound| sound.name.to_lowercase());
    }

    /// Enregistre un son, à la place de celui du même nom. Ses fichiers audio sont copiés :
    /// il reste entier si le projet disparaît.
    pub fn save(&mut self, sound: &Preset) -> Result<(), String> {
        let mut saved = sound.clone();
        for file in saved.files.iter_mut().flatten() {
            let content = std::fs::read(&*file)
                .map_err(|error| format!("{} : {error}", crate::media::file_name(file)))?;
            *file = self.keep_audio(file, &content)?;
        }
        self.write(saved)
    }

    fn write(&mut self, mut sound: Preset) -> Result<(), String> {
        let folder = self.folder()?.to_owned();
        let name = safe_name(&sound.name);
        if name.is_empty() {
            return Err(tr!("il faut un nom", "a name is needed").to_owned());
        }
        for file in sound.files.iter_mut().flatten() {
            if let Ok(inside) = file.strip_prefix(&folder) {
                *file = inside.to_owned();
            }
        }
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let content = serde_json::to_vec_pretty(&sound).map_err(|error| error.to_string())?;
        write_atomic(&folder.join(format!("{name}.{EXTENSION}")), &content)?;
        self.refresh();
        Ok(())
    }

    /// Range un enregistrement parmi les sons, ou retrouve le même déjà rangé.
    fn keep_audio(&self, original: &Path, content: &[u8]) -> Result<PathBuf, String> {
        let folder = self.folder()?.join(AUDIO_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let part = |part: Option<&std::ffi::OsStr>| {
            let part = part.map(|part| part.to_string_lossy());
            safe_name(&part.unwrap_or_default())
        };
        let (mut stem, extension) = (part(original.file_stem()), part(original.extension()));
        if stem.is_empty() {
            tr!("Son", "Sound").clone_into(&mut stem);
        }
        for number in 1.. {
            let name = numbered(&stem, number);
            let path = folder.join(format!("{name}.{extension}"));
            match std::fs::read(&path) {
                Ok(known) if known == content => return Ok(path),
                Ok(_) => {}
                Err(_) if path.exists() => {}
                Err(_) => {
                    write_atomic(&path, content)?;
                    return Ok(path);
                }
            }
        }
        Err(tr!("plus aucun nom libre", "no free name left").to_owned())
    }

    /// Efface un son. Ses enregistrements restent : un projet peut s'en servir.
    pub fn delete(&mut self, name: &str) -> Result<(), String> {
        let path = self.folder()?.join(format!("{name}.{EXTENSION}"));
        std::fs::remove_file(path).map_err(|error| error.to_string())?;
        self.refresh();
        Ok(())
    }

    /// Écrit des sons dans un seul fichier, à donner à quelqu'un.
    pub fn share(sounds: &[Preset], path: &Path) -> Result<(), String> {
        let mut shared = Vec::new();
        for sound in sounds {
            let mut audio: [Option<SharedAudio>; SOURCES] = Default::default();
            for (audio, file) in audio.iter_mut().zip(&sound.files) {
                let Some(file) = file else {
                    continue;
                };
                let name = crate::media::file_name(file);
                let content = std::fs::read(file).map_err(|error| format!("{name} : {error}"))?;
                let data = encode(&content);
                *audio = Some(SharedAudio { name, data });
            }
            shared.push(SharedSound {
                name: sound.name.clone(),
                group: sound.group.clone(),
                settings: sound.settings.clone(),
                effects: sound.effects,
                audio,
            });
        }
        let file = SharedFile {
            format: SHARED.to_owned(),
            version: VERSION,
            sounds: shared,
        };
        let content = serde_json::to_vec(&file).map_err(|error| error.to_string())?;
        write_atomic(path, &content)
    }

    /// Ajoute les sons d'un fichier de Rustudio ou de Piano Rythme, sans rien remplacer.
    /// Renvoie les noms ajoutés, et combien de sons étaient déjà là ou illisibles.
    pub fn import(&mut self, path: &Path) -> Result<(Vec<String>, usize), String> {
        let size = std::fs::metadata(path).map_err(|error| error.to_string())?;
        if size.len() > MAX_SHARED {
            return Err(tr!("fichier trop gros", "file too large").to_owned());
        }
        let content = std::fs::read(path).map_err(|error| error.to_string())?;
        let file: Value = serde_json::from_slice(&content).map_err(|_| {
            tr!(
                "ce n'est pas un fichier de sons",
                "this is not a sound file"
            )
            .to_owned()
        })?;
        let (sounds, mut left) = if let Some(sounds) = piano_rythme::shared(&file) {
            (sounds, 0)
        } else {
            self.read_shared(file)?
        };
        let mut added = Vec::new();
        for mut sound in sounds {
            if !FAMILIES.iter().any(|family| family.0 == sound.group) {
                sound.group.clear();
            }
            let mut name = safe_name(&sound.name);
            if name.is_empty() {
                tr!("Son", "Sound").clone_into(&mut name);
            }
            // Le premier nom libre, sauf si ce son est déjà là sous l'un d'eux.
            let mut number = 1;
            let known = loop {
                sound.name = numbered(&name, number);
                let same = sound.name.to_lowercase();
                let mut known = self.sounds.iter();
                let Some(known) = known.find(|known| known.name.to_lowercase() == same) else {
                    break false;
                };
                if known.settings == sound.settings && known.files == sound.files {
                    break true;
                }
                number += 1;
            };
            if known {
                left += 1;
                continue;
            }
            added.push(sound.name.clone());
            self.write(sound)?;
        }
        Ok((added, left))
    }

    fn read_shared(&self, mut file: Value) -> Result<(Vec<Preset>, usize), String> {
        let format = file.get("format").and_then(Value::as_str);
        if format != Some(SHARED) {
            return Err(tr!(
                "ce n'est pas un fichier de sons",
                "this is not a sound file"
            )
            .to_owned());
        }
        let sounds = file.get_mut("sounds").map(Value::take);
        let Some(Value::Array(sounds)) = sounds else {
            return Err(tr!("aucun son dans ce fichier", "no sound in this file").to_owned());
        };
        let mut read = Vec::new();
        let whole = sounds.len();
        for sound in sounds.into_iter().take(MAX_SOUNDS) {
            // Un son illisible, venu d'une version à venir, n'empêche pas les autres.
            let Ok(sound) = serde_json::from_value::<SharedSound>(sound) else {
                continue;
            };
            let mut files: [Option<PathBuf>; SOURCES] = Default::default();
            for (file, audio) in files.iter_mut().zip(sound.audio) {
                let Some(audio) = audio else {
                    continue;
                };
                // Le nom vient d'ailleurs : ni dossier, ni programme.
                let name = PathBuf::from(safe_name(&audio.name));
                let content = decode(&audio.data);
                let (true, Some(content)) = (has_extension(&name, &AUDIO_EXTENSIONS), content)
                else {
                    continue;
                };
                *file = Some(self.keep_audio(&name, &content)?);
            }
            read.push(Preset {
                group: sound.group,
                name: sound.name,
                settings: sound.settings.sanitized(),
                files,
                effects: sound.effects,
            });
        }
        let left = whole - read.len();
        Ok((read, left))
    }
}

fn numbered(name: &str, number: u32) -> String {
    if number == 1 {
        name.to_owned()
    } else {
        format!("{name} ({number})")
    }
}

const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode(content: &[u8]) -> String {
    let mut text = String::with_capacity(content.len().div_ceil(3) * 4);
    for group in content.chunks(3) {
        let byte = |index: usize| u32::from(group.get(index).copied().unwrap_or(0));
        let bits = byte(0) << 16 | byte(1) << 8 | byte(2);
        for place in 0..4 {
            text.push(if place <= group.len() {
                char::from(DIGITS[(bits >> (18 - 6 * place) & 63) as usize])
            } else {
                '='
            });
        }
    }
    text
}

fn decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim_end_matches('=');
    let mut content = Vec::with_capacity(text.len() / 4 * 3 + 2);
    for group in text.as_bytes().chunks(4) {
        if group.len() == 1 {
            return None;
        }
        let mut bits = 0;
        for place in 0..4 {
            let digit = match group.get(place) {
                Some(digit) => match digit {
                    b'A'..=b'Z' => digit - b'A',
                    b'a'..=b'z' => digit - b'a' + 26,
                    b'0'..=b'9' => digit - b'0' + 52,
                    b'+' => 62,
                    b'/' => 63,
                    _ => return None,
                },
                None => 0,
            };
            bits = bits << 6 | u32::from(digit);
        }
        let bytes = [(bits >> 16) as u8, (bits >> 8) as u8, bits as u8];
        content.extend(&bytes[..group.len() - 1]);
    }
    Some(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sound_params::Family;
    use crate::sounds::bank;

    #[test]
    fn base_64_goes_both_ways() {
        assert_eq!(encode(b"Rustudio"), "UnVzdHVkaW8=");
        let content: Vec<u8> = (0..=255).collect();
        for length in 0..content.len() {
            let content = &content[..length];
            assert_eq!(decode(&encode(content)).unwrap(), content);
        }
        assert!(decode("AB!C").is_none() && decode("ABCDE").is_none());
    }

    #[test]
    fn a_sound_is_kept_shared_and_received_with_its_audio() {
        let root = std::env::temp_dir().join(format!("rustudio-sons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let recording = root.join("prise.wav");
        std::fs::write(&recording, b"du son").unwrap();

        let mut mine = bank()[0].clone();
        mine.name = "À moi / 1".to_owned();
        mine.settings.sources[1] = Family::Sample.kind();
        mine.files[1] = Some(recording.clone());
        let mut library = SoundLibrary::new(Some(root.join("a")));
        library.save(&mine).unwrap();
        library.save(&mine).unwrap();
        // L'original peut disparaître.
        std::fs::remove_file(&recording).unwrap();
        let mut library = SoundLibrary::new(Some(root.join("a")));
        let [kept] = library.sounds() else {
            panic!("{} sons", library.sounds().len());
        };
        assert_eq!(kept.name, "À moi _ 1");
        assert!(library.has("à MOI _ 1"));
        assert_eq!(kept.settings, mine.settings);
        let copy = kept.files[1].clone().unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"du son");

        let shared = root.join("partage.json");
        SoundLibrary::share(library.sounds(), &shared).unwrap();
        let mut other = SoundLibrary::new(Some(root.join("b")));
        assert_eq!(other.import(&shared).unwrap().0.len(), 1);
        let received = other.sounds()[0].clone();
        assert!(
            received.files[1]
                .as_ref()
                .unwrap()
                .starts_with(root.join("b"))
        );
        let audio = std::fs::read(received.files[1].as_ref().unwrap()).unwrap();
        assert_eq!(audio, b"du son");
        // Une seconde fois : rien de neuf. Un autre son du même nom : les deux restent.
        assert_eq!(other.import(&shared).unwrap(), (Vec::new(), 1));
        let mut changed = received;
        changed.settings.parallel ^= true;
        SoundLibrary::share(&[changed], &shared).unwrap();
        assert_eq!(other.import(&shared).unwrap().0, ["À moi _ 1 (2)"]);

        library.delete("À moi _ 1").unwrap();
        assert!(library.sounds().is_empty() && copy.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_foreign_file_writes_nothing_outside() {
        let root = std::env::temp_dir().join(format!("rustudio-recus-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("recu.json");
        let mut library = SoundLibrary::new(Some(root.join("sons")));
        for refused in ["", "[]", "{\"format\":\"autre\",\"sounds\":[]}"] {
            std::fs::write(&file, refused).unwrap();
            assert!(library.import(&file).is_err());
        }
        let content = serde_json::json!({"format": SHARED, "version": 9, "sounds": [
            {"name": "../../piège", "settings": {}, "audio": [
                {"name": "../../virus.exe", "data": "AAAA"},
                {"name": "../../dehors.wav", "data": "AAAA"},
                {"name": "abîmé.wav", "data": "?"},
            ]},
            {"name": "Futur", "settings": {"sources": ["Quantique", "Off", "Off"]}},
        ]});
        std::fs::write(&file, content.to_string()).unwrap();
        let (added, left) = library.import(&file).unwrap();
        assert_eq!((added.len(), left), (1, 1));
        let sound = &library.sounds()[0];
        assert!(sound.files[0].is_none() && sound.files[2].is_none());
        let audio = sound.files[1].as_ref().unwrap();
        assert!(audio.starts_with(root.join("sons").join(AUDIO_FOLDER)));
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
