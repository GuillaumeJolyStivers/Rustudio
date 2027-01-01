//! Recherche des plugins installés.
//!
//! Lire un `.clap` exécute son code : un fichier défectueux peut planter ou se
//! bloquer. Chacun est donc examiné par un second processus de Rustudio, et le
//! résultat est gardé tant que le fichier ne change pas.

use daw_core::tr;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::PluginInfo;
use crate::library::describe;
use crate::presets::{Preset, describe_presets};

/// Arguments qui transforment Rustudio en examinateur d'un fichier.
const PRESET_ARGUMENT: &str = "--examiner-prereglages";
const PROBE_ARGUMENT: &str = "--examiner-plugin";
/// Repère notre ligne parmi ce qu'un plugin peut écrire.
const MARK: &str = "RUSTUDIO-PLUGINS:";
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Au-delà du temps que la recherche se donne elle-même.
const PRESET_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DEPTH: usize = 6;

type Found = Result<Vec<PluginInfo>, String>;
/// Examine un fichier.
pub type Probe = Arc<dyn Fn(&Path) -> Found + Send + Sync>;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    modified: u64,
    size: u64,
    found: Found,
}

type Entries = BTreeMap<PathBuf, Entry>;

/// Plugins connus.
#[derive(Default)]
pub struct Catalog {
    entries: Entries,
    /// Triés par nom.
    plugins: Vec<PluginInfo>,
    search: Option<Receiver<Entries>>,
}

impl Catalog {
    /// Reprend la dernière recherche, si `cache` est lisible.
    pub fn load(cache: Option<&Path>) -> Self {
        let entries = cache
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_default();
        let mut catalog = Self::default();
        catalog.set(entries);
        catalog
    }

    fn set(&mut self, entries: Entries) {
        self.plugins = entries
            .values()
            .filter_map(|entry| entry.found.as_ref().ok())
            .flatten()
            .cloned()
            .collect();
        self.plugins
            .sort_by_key(|plugin| (plugin.name.to_lowercase(), plugin.vendor.clone()));
        self.entries = entries;
    }

    pub fn plugins(&self) -> &[PluginInfo] {
        &self.plugins
    }

    /// Fichiers inutilisables, avec leur raison.
    pub fn failures(&self) -> impl Iterator<Item = (&Path, &str)> {
        self.entries.iter().filter_map(|(path, entry)| {
            let error = entry.found.as_ref().err()?;
            Some((path.as_path(), error.as_str()))
        })
    }

    pub fn is_searching(&self) -> bool {
        self.search.is_some()
    }

    /// Lance une recherche sur un thread à part. `retry` : examine aussi ce qui
    /// avait échoué. `done` est appelé à la fin.
    pub fn search(
        &mut self,
        folders: Vec<PathBuf>,
        cache: Option<PathBuf>,
        retry: bool,
        probe: Probe,
        done: impl FnOnce() + Send + 'static,
    ) {
        if self.is_searching() {
            return;
        }
        let known = self.entries.clone();
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let entries = search(&folders, &known, retry, &probe);
            if entries != known
                && let Some(cache) = cache
                && let Ok(json) = serde_json::to_vec_pretty(&entries)
            {
                // Sans ce fichier, la prochaine recherche sera seulement plus lente.
                let _ = cache.parent().map(std::fs::create_dir_all);
                let _ = std::fs::write(cache, json);
            }
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(entries);
            done();
        });
        self.search = Some(receiver);
    }

    /// Vrai quand une recherche vient de finir.
    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.search else {
            return false;
        };
        match receiver.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Ok(entries) => self.set(entries),
            Err(TryRecvError::Disconnected) => {}
        }
        self.search = None;
        true
    }
}

fn search(folders: &[PathBuf], known: &Entries, retry: bool, probe: &Probe) -> Entries {
    let mut files = Vec::new();
    for folder in folders {
        collect(folder, MAX_DEPTH, &mut files);
    }
    let mut entries = Entries::new();
    for path in files {
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let modified = metadata.modified().ok();
        let modified = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        let (modified, size) = (modified.map_or(0, |time| time.as_secs()), metadata.len());
        let current = known.get(&path).filter(|entry| {
            (entry.modified, entry.size) == (modified, size) && (entry.found.is_ok() || !retry)
        });
        let entry = current.cloned().unwrap_or_else(|| Entry {
            modified,
            size,
            found: probe(&path),
        });
        entries.insert(path, entry);
    }
    entries
}

fn collect(folder: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    // Un dossier absent est normal : aucun plugin n'y est installé.
    let Ok(content) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in content.flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("clap"))
        {
            files.push(path);
        } else if depth > 0 && path.is_dir() {
            collect(&path, depth - 1, files);
        }
    }
}

/// Dossiers prévus par CLAP pour ce système, puis ceux de `CLAP_PATH`.
pub fn default_folders() -> Vec<PathBuf> {
    let variable = |name: &str, rest: &str| Some(PathBuf::from(std::env::var_os(name)?).join(rest));
    let mut folders: Vec<_> = if cfg!(windows) {
        vec![
            variable("COMMONPROGRAMFILES", "CLAP"),
            variable("LOCALAPPDATA", "Programs/Common/CLAP"),
        ]
    } else if cfg!(target_os = "macos") {
        vec![
            Some("/Library/Audio/Plug-Ins/CLAP".into()),
            variable("HOME", "Library/Audio/Plug-Ins/CLAP"),
        ]
    } else {
        vec![Some("/usr/lib/clap".into()), variable("HOME", ".clap")]
    }
    .into_iter()
    .flatten()
    .collect();
    if let Some(more) = std::env::var_os("CLAP_PATH") {
        folders.extend(std::env::split_paths(&more).filter(|path| !path.as_os_str().is_empty()));
    }
    folders
}

/// Corps du processus examinateur : écrit le résultat sur sa sortie. Renvoie faux, sans
/// rien faire, si `arguments` ne demande pas d'examen. À appeler au tout début du
/// programme.
pub fn probe_main(arguments: impl IntoIterator<Item = OsString>) -> bool {
    let mut arguments = arguments.into_iter().skip(1);
    let (Some(argument), Some(path)) = (arguments.next(), arguments.next()) else {
        return false;
    };
    let path = Path::new(&path);
    if argument == PROBE_ARGUMENT {
        answer(|| describe(path));
    } else if argument == PRESET_ARGUMENT {
        answer(|| describe_presets(path));
    } else {
        return false;
    }
    true
}

fn answer<T: Serialize>(describe: impl FnOnce() -> Result<T, String>) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug as debug;
        // Un plugin qui plante ne doit pas afficher de fenêtre d'erreur.
        // SAFETY: sans condition d'appel.
        unsafe {
            debug::SetErrorMode(debug::SEM_FAILCRITICALERRORS | debug::SEM_NOGPFAULTERRORBOX)
        };
    }
    match serde_json::to_string(&describe()) {
        Ok(json) => println!("\n{MARK}{json}"),
        Err(error) => eprintln!("{error}"),
    }
}

/// Examine `path` avec une seconde copie de ce programme, qui doit commencer par
/// [`probe_main`].
pub fn probe_in_child(path: &Path) -> Found {
    ask(PROBE_ARGUMENT, path, PROBE_TIMEOUT)
}

/// De même pour les préréglages du fichier.
pub fn presets_in_child(path: &Path) -> Result<Vec<Preset>, String> {
    ask(PRESET_ARGUMENT, path, PRESET_TIMEOUT)
}

fn ask<T: DeserializeOwned>(argument: &str, path: &Path, timeout: Duration) -> Result<T, String> {
    let program = if cfg!(target_os = "linux") {
        // Reste valable quand une mise à jour a remplacé le fichier.
        PathBuf::from("/proc/self/exe")
    } else {
        std::env::current_exe().map_err(|error| error.to_string())?
    };
    let mut child = Command::new(program)
        .arg(argument)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| error.to_string())?;
    // Lue à part : un tube plein bloquerait le processus.
    let output = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut output) = output {
            // Une lecture coupée donne un résultat absent, signalé plus bas.
            let _ = output.read_to_end(&mut bytes);
        }
        bytes
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(10));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(tr!("ne répond pas", "does not respond").to_owned());
            }
        }
    }
    let output = reader.join().unwrap_or_default();
    let output = String::from_utf8_lossy(&output);
    let line = output.lines().find_map(|line| line.strip_prefix(MARK));
    line.and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_else(|| {
            Err(tr!(
                "le plugin plante à l'ouverture",
                "the plugin crashes when opened"
            )
            .to_owned())
        })
}
