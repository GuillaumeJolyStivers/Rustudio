//! Réglages propres à cet ordinateur, hors des projets.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Latence mesurée, en secondes, par couple entrée et sortie.
    #[serde(default)]
    latencies: BTreeMap<String, f64>,
    /// Dossiers de plugins ajoutés à ceux du système.
    #[serde(default)]
    pub plugin_folders: Vec<PathBuf>,
}

impl Settings {
    /// Réglages enregistrés, ou ceux par défaut s'ils manquent ou sont illisibles.
    pub fn load() -> Self {
        file().map_or_else(Self::default, |path| Self::read(&path))
    }

    pub fn save(&self) -> Result<(), String> {
        let path = file().ok_or("dossier des réglages introuvable")?;
        self.write(&path)
    }

    fn read(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default()
    }

    fn write(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|error| error.to_string())?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        }
        std::fs::write(path, json).map_err(|error| error.to_string())
    }

    pub fn latency(&self, input: &str, output: &str) -> Option<f64> {
        self.latencies.get(&key(input, output)).copied()
    }

    pub fn set_latency(&mut self, input: &str, output: &str, seconds: f64) {
        self.latencies.insert(key(input, output), seconds);
    }
}

fn key(input: &str, output: &str) -> String {
    format!("{input} > {output}")
}

fn file() -> Option<PathBuf> {
    Some(folder()?.join("reglages.json"))
}

/// Résultat de la dernière recherche de plugins.
pub fn plugin_cache() -> Option<PathBuf> {
    Some(folder()?.join("plugins.json"))
}

/// Copies de secours des projets ouverts.
pub fn recovery_folder() -> Option<PathBuf> {
    Some(folder()?.join("Secours"))
}

fn folder() -> Option<PathBuf> {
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
    fn latencies_are_kept_per_device_pair() {
        let folder = std::env::temp_dir().join(format!("rustudio-reglages-{}", std::process::id()));
        let path = folder.join("sous-dossier").join("reglages.json");
        assert_eq!(Settings::read(&path), Settings::default());
        let mut settings = Settings::default();
        settings.set_latency("Micro", "Casque", 0.08);
        settings.write(&path).unwrap();
        let loaded = Settings::read(&path);
        std::fs::write(&path, "abîmé").unwrap();
        let broken = Settings::read(&path);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(loaded.latency("Micro", "Casque"), Some(0.08));
        assert_eq!(loaded.latency("Micro", "Enceintes"), None);
        assert_eq!(broken, Settings::default());
    }
}
