//! Ouverture des fichiers `.clap`.

use daw_core::{tr, trf};
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null};
use std::rc::Rc;

use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::plugin::clap_plugin_descriptor;
use clap_sys::plugin_features::CLAP_PLUGIN_FEATURE_INSTRUMENT;
use clap_sys::version::clap_version_is_compatible;
use libloading::Library;

use crate::crash::{self, Watch};
use crate::{PluginInfo, PluginKey};

/// Bibliothèque initialisée. Elle reste chargée jusqu'à la fin du programme : un
/// plugin peut avoir lancé des threads qui en exécutent encore le code.
pub(crate) struct Loaded {
    entry: NonNull<clap_plugin_entry>,
    factory: NonNull<clap_plugin_factory>,
    path: PathBuf,
}

impl Loaded {
    pub fn open(path: &Path) -> Result<Rc<Self>, String> {
        let path = std::path::absolute(path).map_err(|error| error.to_string())?;
        let watch = Watch::file(&path);
        let _attempt = watch.attempt();
        let library = open_library(&binary(&path))
            .map_err(|error| trf!("illisible ({error})", "unreadable ({error})"))?;
        // Voir la note de la structure.
        let library = std::mem::ManuallyDrop::new(library);
        // SAFETY: CLAP impose le type de ce symbole.
        let entry =
            unsafe { library.get::<*const clap_plugin_entry>(b"clap_entry\0") }.map_err(|_| {
                tr!("ce n'est pas un plugin CLAP", "this is not a CLAP plugin").to_owned()
            })?;
        let entry = NonNull::new((*entry).cast_mut()).ok_or(tr!(
            "ce n'est pas un plugin CLAP",
            "this is not a CLAP plugin"
        ))?;
        watch.set_module(entry.as_ptr() as usize);
        let file = c_path(&path)?;
        // SAFETY: `entry` pointe vers une donnée statique de la bibliothèque, jamais
        // déchargée. Les fonctions sont appelées comme CLAP le demande.
        unsafe {
            let functions = entry.as_ref();
            if !clap_version_is_compatible(functions.clap_version) {
                return Err(tr!("version de CLAP trop ancienne", "CLAP version too old").to_owned());
            }
            if !functions.init.is_some_and(|init| init(file.as_ptr())) {
                return Err(tr!("initialisation refusée", "initialisation refused").to_owned());
            }
            crash::arm();
            let factory = functions
                .get_factory
                .map(|get| get(CLAP_PLUGIN_FACTORY_ID.as_ptr()))
                .and_then(|factory| NonNull::new(factory.cast_mut().cast()));
            let Some(factory) = factory else {
                if let Some(deinit) = functions.deinit {
                    deinit();
                }
                return Err(
                    tr!("aucun plugin dans ce fichier", "no plugin in this file").to_owned(),
                );
            };
            Ok(Rc::new(Self {
                entry,
                factory,
                path,
            }))
        }
    }

    /// Fabrique d'un autre genre que les plugins, ou un pointeur nul.
    pub fn other_factory(&self, id: &CStr) -> *const c_void {
        // SAFETY: la bibliothèque est initialisée ; `id` finit par un zéro.
        unsafe {
            let get = self.entry.as_ref().get_factory;
            get.map_or(null(), |get| get(id.as_ptr()))
        }
    }

    pub fn factory(&self) -> *const clap_plugin_factory {
        self.factory.as_ptr()
    }

    pub fn key(&self, id: &str) -> PluginKey {
        PluginKey {
            path: self.path.clone(),
            id: id.to_owned(),
        }
    }

    fn describe(&self) -> Vec<PluginInfo> {
        // SAFETY: la fabrique et ses descripteurs sont valides tant que la
        // bibliothèque est initialisée.
        unsafe {
            let factory = self.factory.as_ref();
            let count = factory
                .get_plugin_count
                .map_or(0, |count| count(self.factory()));
            (0..count)
                .filter_map(|index| {
                    let descriptor = factory.get_plugin_descriptor?(self.factory(), index);
                    self.info(descriptor.as_ref()?)
                })
                .collect()
        }
    }

    /// # Safety
    /// Les chaînes du descripteur doivent être valides ou nulles.
    unsafe fn info(&self, descriptor: &clap_plugin_descriptor) -> Option<PluginInfo> {
        // SAFETY: garanti par l'appelant ; la liste finit par un pointeur nul.
        unsafe {
            let id = text(descriptor.id)?;
            let mut instrument = false;
            let mut feature = descriptor.features;
            while !feature.is_null() && !(*feature).is_null() {
                instrument |= CStr::from_ptr(*feature) == CLAP_PLUGIN_FEATURE_INSTRUMENT;
                feature = feature.add(1);
            }
            Some(PluginInfo {
                name: text(descriptor.name).unwrap_or_else(|| id.clone()),
                vendor: text(descriptor.vendor).unwrap_or_default(),
                key: PluginKey {
                    path: self.path.clone(),
                    id,
                },
                instrument,
            })
        }
    }
}

impl Drop for Loaded {
    fn drop(&mut self) {
        // SAFETY: plus aucun plugin de ce fichier n'existe : chacun garde un `Rc`.
        unsafe {
            if let Some(deinit) = self.entry.as_ref().deinit {
                deinit();
            }
        }
    }
}

/// Plugins contenus dans un fichier. Exécute du code du fichier : voir
/// [`crate::probe_in_child`].
pub fn describe(path: &Path) -> Result<Vec<PluginInfo>, String> {
    Ok(Loaded::open(path)?.describe())
}

/// # Safety
/// `pointer` doit être nul ou pointer vers une chaîne C.
pub(crate) unsafe fn text(pointer: *const c_char) -> Option<String> {
    // SAFETY: garanti par l'appelant.
    let text = (!pointer.is_null()).then(|| unsafe { CStr::from_ptr(pointer) })?;
    let text = text.to_string_lossy().trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Sous macOS, un `.clap` est un dossier ; ailleurs, la bibliothèque elle-même.
fn binary(path: &Path) -> PathBuf {
    match path.file_stem() {
        Some(name) if cfg!(target_os = "macos") && path.is_dir() => {
            path.join("Contents/MacOS").join(name)
        }
        _ => path.to_owned(),
    }
}

#[cfg(windows)]
fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows as os;
    // Les bibliothèques livrées à côté du plugin doivent être trouvées aussi.
    let flags = os::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | os::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    // SAFETY: exécute le code d'initialisation du plugin, choisi par l'utilisateur.
    unsafe { os::Library::load_with_flags(path, flags) }.map(Library::from)
}

#[cfg(not(windows))]
fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: exécute le code d'initialisation du plugin, choisi par l'utilisateur.
    unsafe { Library::new(path) }
}

pub(crate) fn c_path(path: &Path) -> Result<CString, String> {
    let text = path.to_str().ok_or(tr!(
        "nom de fichier non pris en charge",
        "unsupported file name"
    ))?;
    CString::new(text).map_err(|error| error.to_string())
}
