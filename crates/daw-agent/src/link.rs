//! Où joindre Rustudio, et la clé qui le permet : un petit fichier, lisible par la seule
//! personne qui l'a ouvert.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Absent quand Rustudio est fermé, ou l'accès coupé.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    pub token: String,
}

/// Une clé impossible à deviner.
pub fn fresh_token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Fichier de liaison, dans le dossier des réglages.
pub fn link_file() -> Option<PathBuf> {
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    let folder = if cfg!(windows) {
        variable("APPDATA")
    } else if cfg!(target_os = "macos") {
        variable("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        variable("XDG_CONFIG_HOME").or_else(|| variable("HOME").map(|home| home.join(".config")))
    };
    Some(folder?.join("Rustudio").join("agent.json"))
}

impl Link {
    pub fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(path).ok()?).ok()
    }

    /// Le fichier n'est jamais lisible par d'autres, même un instant.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        let text = |error: std::io::Error| error.to_string();
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(text)?;
        }
        let partial = path.with_extension(format!("{}.partiel", std::process::id()));
        // Un reste d'une écriture interrompue garderait ses anciens droits.
        let _ = std::fs::remove_file(&partial);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let json = serde_json::to_vec(self).map_err(|error| error.to_string())?;
        let mut file = options.open(&partial).map_err(text)?;
        let written = file.write_all(&json).and_then(|()| file.sync_all());
        drop(file);
        let moved = written.and_then(|()| std::fs::rename(&partial, path));
        if moved.is_err() {
            let _ = std::fs::remove_file(&partial);
        }
        moved.map_err(text)
    }

    /// Vrai si `given` est la clé. Le temps pris ne dit pas où elle diffère.
    pub fn accepts(&self, given: &str) -> bool {
        let (known, given) = (self.token.as_bytes(), given.as_bytes());
        let pairs = known.iter().zip(given);
        let gap = pairs.fold(0, |gap, (a, b)| gap | (a ^ b));
        !known.is_empty() && known.len() == given.len() && gap == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_long_different_and_compared_whole() {
        let [a, b] = [fresh_token().unwrap(), fresh_token().unwrap()];
        assert!(a.len() == 64 && a != b);
        let link = Link {
            port: None,
            token: a.clone(),
        };
        assert!(link.accepts(&a));
        assert!(!link.accepts(&b) && !link.accepts(&a[1..]) && !link.accepts(""));
        let empty = Link {
            port: None,
            token: String::new(),
        };
        assert!(!empty.accepts(""));
    }

    #[test]
    fn the_file_is_read_back_and_private() {
        let folder = std::env::temp_dir().join(format!("rustudio-lien-{}", std::process::id()));
        let path = folder.join("agent.json");
        let link = Link {
            port: Some(4_000),
            token: "abc".to_owned(),
        };
        link.write(&path).unwrap();
        link.write(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let read = Link::read(&path);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(read, Some(link));
    }
}
