//! Réglages propres à cet ordinateur, hors des projets.

use daw_core::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use daw_io::AudioChoice;
use daw_plugins::PluginKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgentChoice;
use crate::export::ExportChoice;
use crate::preferences::Look;
use crate::project::write_atomic;
use crate::shortcuts::Changes;
use crate::updates::UpdateChoice;

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Latence mesurée, en secondes, par couple entrée et sortie, et par taille de
    /// tampon si elle est imposée.
    #[serde(default)]
    latencies: BTreeMap<String, f64>,
    /// Dossiers de plugins ajoutés à ceux du système.
    #[serde(default)]
    pub plugin_folders: Vec<PathBuf>,
    /// Identifiants des plugins favoris.
    #[serde(default)]
    pub favorite_plugins: BTreeSet<String>,
    /// Plugins qui ont fait planter Rustudio, laissés de côté. Un identifiant vide vise tout
    /// le fichier.
    #[serde(default)]
    pub held_plugins: Vec<PluginKey>,
    /// Sons favoris du créateur de sons.
    #[serde(default)]
    pub favorite_sounds: BTreeSet<String>,
    /// Dossiers favoris du volet de fichiers.
    #[serde(default)]
    pub sound_folders: Vec<PathBuf>,
    #[serde(default)]
    pub audio: AudioChoice,
    #[serde(default)]
    pub export: ExportChoice,
    #[serde(default)]
    pub updates: UpdateChoice,
    /// Langue, thème et taille.
    #[serde(default)]
    pub look: Look,
    /// Raccourcis changés.
    #[serde(default)]
    pub shortcuts: Changes,
    /// Ce que les agents peuvent faire.
    #[serde(default)]
    pub agent: AgentChoice,
    /// Sorties MIDI qui reçoivent l'horloge.
    #[serde(default)]
    pub midi_clocks: Vec<String>,
    /// Projets ouverts ou enregistrés, du plus récent au plus ancien.
    #[serde(default)]
    pub recent: Vec<PathBuf>,
}

const MAX_RECENT: usize = 10;

impl Settings {
    /// Réglages enregistrés, ou ceux par défaut s'ils manquent ou sont illisibles.
    pub fn load() -> Self {
        file().map_or_else(Self::default, |path| Self::read(&path))
    }

    pub fn save(&self) -> Result<(), String> {
        let path = file().ok_or(tr!(
            "dossier des réglages introuvable",
            "settings folder not found"
        ))?;
        self.write(&path)
    }

    /// Met un projet en tête des récents.
    pub fn remember(&mut self, path: &Path) {
        self.recent.retain(|known| known != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(MAX_RECENT);
    }

    fn read(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|json| Self::recover(serde_json::from_slice(&json).ok()?))
            .unwrap_or_default()
    }

    /// Une autre version de Rustudio a pu écrire ces réglages : ce qui n'est pas compris
    /// revient au défaut, et le reste est gardé.
    fn recover(json: Map<String, Value>) -> Option<Self> {
        let mut kept = Map::new();
        for (name, value) in json {
            let alone = Map::from_iter([(name.clone(), value.clone())]);
            if serde_json::from_value::<Self>(alone.into()).is_ok() {
                kept.insert(name, value);
            }
        }
        serde_json::from_value(kept.into()).ok()
    }

    fn write(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        write_atomic(path, &json)
    }

    /// À défaut de mesure avec ce tampon, celle du tampon automatique : les pilotes
    /// datent leurs tampons, elle en dépend peu.
    pub fn latency(&self, input: &str, output: &str, buffer: Option<u32>) -> Option<f64> {
        let exact = self.latencies.get(&key(input, output, buffer));
        exact
            .or_else(|| self.latencies.get(&key(input, output, None)))
            .copied()
    }

    pub fn set_latency(&mut self, input: &str, output: &str, buffer: Option<u32>, seconds: f64) {
        self.latencies.insert(key(input, output, buffer), seconds);
    }
}

fn key(input: &str, output: &str, buffer: Option<u32>) -> String {
    let buffer = buffer.map_or(String::new(), |frames| format!(" @ {frames}"));
    format!("{input} > {output}{buffer}")
}

fn file() -> Option<PathBuf> {
    Some(folder()?.join("reglages.json"))
}

/// Résultat de la dernière recherche de plugins.
pub fn plugin_cache() -> Option<PathBuf> {
    Some(folder()?.join("plugins.json"))
}

/// Modèles de projet et de piste.
pub fn template_folder() -> Option<PathBuf> {
    Some(folder()?.join("Modeles"))
}

/// Préréglages des effets intégrés.
pub fn preset_folder() -> Option<PathBuf> {
    Some(folder()?.join("Effets"))
}

/// Sons de l'utilisateur.
pub fn sound_folder() -> Option<PathBuf> {
    Some(folder()?.join("Sons"))
}

/// Copies de secours des projets ouverts.
pub fn recovery_folder() -> Option<PathBuf> {
    Some(folder()?.join("Secours"))
}

/// Où les agents trouvent Rustudio, et leur clé.
pub fn agent_file() -> Option<PathBuf> {
    Some(folder()?.join("agent.json"))
}

/// Nouvelle version en cours de téléchargement.
pub fn update_folder() -> Option<PathBuf> {
    Some(folder()?.join("Mise a jour"))
}

fn folder() -> Option<PathBuf> {
    // Les essais ne lisent ni n'écrivent les réglages de l'utilisateur.
    if cfg!(test) {
        let name = format!("rustudio-essais-{}", std::process::id());
        return Some(std::env::temp_dir().join(name));
    }
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    let folder = if cfg!(windows) {
        variable("APPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        variable("XDG_CONFIG_HOME").or_else(|| variable("HOME").map(|home| home.join(".config")))
    };
    Some(folder?.join("Rustudio"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_are_listed_once() {
        let mut settings = Settings::default();
        for number in 0..12 {
            settings.remember(Path::new(&format!("{number}.rustudio")));
        }
        settings.remember(Path::new("5.rustudio"));
        let names: Vec<_> = settings.recent.iter().map(|path| path.to_str()).collect();
        assert_eq!(names.len(), MAX_RECENT);
        assert_eq!(names[..2], [Some("5.rustudio"), Some("11.rustudio")]);
        assert_eq!(names.iter().filter(|name| **name == names[0]).count(), 1);
    }

    /// Mettre à jour Rustudio, ou revenir en arrière, ne perd pas les réglages.
    #[test]
    fn settings_of_another_version_are_kept() {
        // Écrits par la 0.3.0, plus un réglage d'une version future et un autre changé.
        let json = r#"{
            "latencies": {"Micro > Casque": 0.08},
            "plugin_folders": ["D:/Plugins"],
            "audio": {"input": null, "output": null, "buffer": 256},
            "export": {"span": "Galaxie"},
            "recent": ["a.rustudio", "b.rustudio"],
            "hologram": {"depth": 3}
        }"#;
        let settings = Settings::recover(serde_json::from_str(json).unwrap()).unwrap();
        assert_eq!(settings.latency("Micro", "Casque", None), Some(0.08));
        assert_eq!(settings.plugin_folders, [PathBuf::from("D:/Plugins")]);
        assert_eq!(settings.audio.buffer, Some(256));
        assert_eq!(settings.recent.len(), 2);
        assert_eq!(settings.export, ExportChoice::default());
        assert!(settings.updates.automatic);
    }

    #[test]
    fn latencies_are_kept_per_device_pair() {
        let folder = std::env::temp_dir().join(format!("rustudio-reglages-{}", std::process::id()));
        let path = folder.join("sous-dossier").join("reglages.json");
        assert_eq!(Settings::read(&path), Settings::default());
        let mut settings = Settings::default();
        settings.set_latency("Micro", "Casque", None, 0.08);
        settings.set_latency("Micro", "Casque", Some(256), 0.05);
        settings.audio.buffer = Some(256);
        settings.write(&path).unwrap();
        let loaded = Settings::read(&path);
        std::fs::write(&path, "abîmé").unwrap();
        let broken = Settings::read(&path);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.latency("Micro", "Casque", None), Some(0.08));
        assert_eq!(loaded.latency("Micro", "Casque", Some(256)), Some(0.05));
        assert_eq!(loaded.latency("Micro", "Casque", Some(512)), Some(0.08));
        assert_eq!(loaded.latency("Micro", "Enceintes", None), None);
        assert_eq!(broken, Settings::default());
    }
}
