//! Préréglages livrés avec les plugins, trouvés par l'extension « preset discovery ».
//!
//! Comme la recherche de plugins, elle exécute le code du fichier : elle se fait dans
//! un second processus. Elle peut lire des milliers de fichiers : elle n'a lieu qu'à la
//! première ouverture d'une liste, et n'est gardée que jusqu'à la fermeture.

use daw_core::tr;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::{CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use clap_sys::factory::preset_discovery::*;
use clap_sys::timestamp::clap_timestamp;
use clap_sys::universal_plugin_id::clap_universal_plugin_id;
use clap_sys::version::CLAP_VERSION;
use serde::{Deserialize, Serialize};

use crate::library::{Loaded, c_path, text};

/// Au-delà, on montre ce qui a été trouvé.
const SEARCH_TIME: Duration = Duration::from_secs(15);
const MAX_PRESETS: usize = 20_000;
const MAX_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    /// Plugins qui savent le charger. Vide : tous ceux du fichier.
    pub plugins: Vec<String>,
    pub name: String,
    /// Banque ou dossier.
    pub group: String,
    pub creator: String,
    /// Fichier du préréglage ; `None` s'il est dans le plugin.
    pub file: Option<PathBuf>,
    /// Désigne un préréglage parmi ceux du même endroit.
    pub load_key: Option<String>,
}

impl Preset {
    pub fn suits(&self, plugin: &str) -> bool {
        self.plugins.is_empty() || self.plugins.iter().any(|known| known == plugin)
    }
}

/// Trouve les préréglages d'un fichier de plugins.
pub type PresetSearch = Arc<dyn Fn(&Path) -> Result<Vec<Preset>, String> + Send + Sync>;

struct Location {
    name: String,
    file: Option<PathBuf>,
}

/// Ce qu'un fournisseur de préréglages déclare.
#[derive(Default)]
struct Declared {
    /// Sans le point. Une extension vide accepte tout.
    extensions: RefCell<Vec<String>>,
    locations: RefCell<Vec<Location>>,
    packs: RefCell<HashMap<String, String>>,
}

/// Ce que contient un endroit.
struct Contents<'a> {
    declared: &'a Declared,
    location: &'a Location,
    file: Option<&'a Path>,
    found: RefCell<Vec<Preset>>,
    /// Le plugin accepte encore d'en décrire un : `begin_preset` a été appelé.
    started: Cell<bool>,
}

/// Préréglages d'un fichier de plugins. Exécute son code : voir
/// [`crate::presets_in_child`].
pub fn describe_presets(path: &Path) -> Result<Vec<Preset>, String> {
    let library = Loaded::open(path)?;
    let factory = [
        CLAP_PRESET_DISCOVERY_FACTORY_ID,
        CLAP_PRESET_DISCOVERY_FACTORY_ID_COMPAT,
    ]
    .into_iter()
    .map(|id| {
        library
            .other_factory(id)
            .cast::<clap_preset_discovery_factory>()
    })
    .find(|factory| !factory.is_null());
    let Some(factory) = factory else {
        return Ok(Vec::new());
    };
    let deadline = Instant::now() + SEARCH_TIME;
    let mut presets = Vec::new();
    // SAFETY: la fabrique est valide tant que `library` existe.
    unsafe {
        let functions = &*factory;
        let count = functions.count.map_or(0, |count| count(factory));
        for index in 0..count {
            let descriptor = functions
                .get_descriptor
                .and_then(|get| get(factory, index).as_ref());
            if let Some(descriptor) = descriptor {
                search(factory, descriptor.id, deadline, &mut presets);
            }
        }
    }
    presets.sort_by_cached_key(|preset| (preset.group.to_lowercase(), preset.name.to_lowercase()));
    Ok(presets)
}

/// # Safety
/// `factory` et `id` viennent du plugin et sont valides.
unsafe fn search(
    factory: *const clap_preset_discovery_factory,
    id: *const c_char,
    deadline: Instant,
    presets: &mut Vec<Preset>,
) {
    let declared = Declared::default();
    let indexer = clap_preset_discovery_indexer {
        clap_version: CLAP_VERSION,
        name: c"Rustudio".as_ptr(),
        vendor: c"Rustudio".as_ptr(),
        url: c"".as_ptr(),
        version: crate::host::VERSION.as_ptr(),
        indexer_data: (&raw const declared).cast_mut().cast(),
        declare_filetype: Some(declare_filetype),
        declare_location: Some(declare_location),
        declare_soundpack: Some(declare_soundpack),
        get_extension: Some(no_extension),
    };
    // SAFETY: `indexer` et `declared` survivent au fournisseur, détruit plus bas.
    unsafe {
        let provider = (*factory)
            .create
            .map_or(null(), |create| create(factory, &indexer, id));
        if provider.is_null() {
            return;
        }
        if (*provider).init.is_some_and(|init| init(provider)) {
            for location in declared.locations.borrow().iter() {
                let mut read = |file: Option<&Path>| {
                    let room = MAX_PRESETS.saturating_sub(presets.len());
                    if room == 0 || Instant::now() >= deadline {
                        return false;
                    }
                    let found = contents(provider, &declared, location, file);
                    presets.extend(found.into_iter().take(room));
                    true
                };
                match &location.file {
                    Some(file) => {
                        let extensions = declared.extensions.borrow();
                        walk(file, &extensions, MAX_DEPTH, deadline, &mut read);
                    }
                    None => {
                        read(None);
                    }
                }
            }
        }
        if let Some(destroy) = (*provider).destroy {
            destroy(provider);
        }
    }
}

/// Donne à `read` chaque fichier voulu. Renvoie faux dès que `read` veut s'arrêter, ou
/// après `deadline`.
fn walk(
    path: &Path,
    extensions: &[String],
    depth: usize,
    deadline: Instant,
    read: &mut impl FnMut(Option<&Path>) -> bool,
) -> bool {
    if !path.is_dir() {
        let extension = path.extension().unwrap_or_default();
        let wanted = |known: &String| known.is_empty() || extension.eq_ignore_ascii_case(known);
        let ignored = !extensions.is_empty() && !extensions.iter().any(wanted);
        return ignored || read(Some(path));
    }
    if Instant::now() >= deadline {
        return false;
    }
    // Un dossier absent ou illisible n'a rien à montrer.
    let Ok(content) = std::fs::read_dir(path) else {
        return true;
    };
    let mut content: Vec<_> = content.flatten().map(|entry| entry.path()).collect();
    content.sort();
    depth == 0
        || content
            .iter()
            .all(|path| walk(path, extensions, depth - 1, deadline, read))
}

/// # Safety
/// `provider` doit être initialisé.
unsafe fn contents(
    provider: *const clap_preset_discovery_provider,
    declared: &Declared,
    location: &Location,
    file: Option<&Path>,
) -> Vec<Preset> {
    let contents = Contents {
        declared,
        location,
        file,
        found: RefCell::default(),
        started: Cell::new(false),
    };
    let receiver = clap_preset_discovery_metadata_receiver {
        receiver_data: (&raw const contents).cast_mut().cast(),
        on_error: Some(on_error),
        begin_preset: Some(begin_preset),
        add_plugin_id: Some(add_plugin_id),
        set_soundpack_id: Some(set_soundpack_id),
        set_flags: Some(set_flags),
        add_creator: Some(add_creator),
        set_description: Some(ignore_text),
        set_timestamps: Some(set_timestamps),
        add_feature: Some(ignore_text),
        add_extra_info: Some(add_extra_info),
    };
    let (kind, target) = match file.map(c_path) {
        None => (CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN, None),
        Some(Ok(file)) => (CLAP_PRESET_DISCOVERY_LOCATION_FILE, Some(file)),
        Some(Err(_)) => return Vec::new(),
    };
    let target = target.as_ref().map_or(null(), |file| file.as_ptr());
    // SAFETY: `receiver` et `target` vivent pendant l'appel.
    let read = unsafe {
        (*provider)
            .get_metadata
            .is_some_and(|get| get(provider, kind, target, &receiver))
    };
    // Un fichier abîmé est ignoré, pas les autres.
    if read {
        contents.found.into_inner()
    } else {
        Vec::new()
    }
}

/// # Safety
/// L'appel vient d'un fournisseur créé par `search`.
unsafe fn declared<'a>(indexer: *const clap_preset_discovery_indexer) -> &'a Declared {
    // SAFETY: garanti par l'appelant.
    unsafe { &*(*indexer).indexer_data.cast::<Declared>() }
}

unsafe extern "C" fn declare_filetype(
    indexer: *const clap_preset_discovery_indexer,
    kind: *const clap_preset_discovery_filetype,
) -> bool {
    // SAFETY: appelé par le plugin avec notre objet et une description valide.
    unsafe {
        let extension = text((*kind).file_extension).unwrap_or_default();
        let extension = extension.trim_start_matches('.').to_owned();
        declared(indexer).extensions.borrow_mut().push(extension);
    }
    true
}

unsafe extern "C" fn declare_location(
    indexer: *const clap_preset_discovery_indexer,
    location: *const clap_preset_discovery_location,
) -> bool {
    // SAFETY: appelé par le plugin avec notre objet et une description valide.
    unsafe {
        let name = text((*location).name).unwrap_or_default();
        let file = match (*location).kind {
            CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN => None,
            CLAP_PRESET_DISCOVERY_LOCATION_FILE => match text((*location).location) {
                Some(path) => Some(PathBuf::from(path)),
                None => return false,
            },
            _ => return false,
        };
        let mut locations = declared(indexer).locations.borrow_mut();
        locations.push(Location { name, file });
    }
    true
}

unsafe extern "C" fn declare_soundpack(
    indexer: *const clap_preset_discovery_indexer,
    pack: *const clap_preset_discovery_soundpack,
) -> bool {
    // SAFETY: appelé par le plugin avec notre objet et une description valide.
    unsafe {
        let (Some(id), Some(name)) = (text((*pack).id), text((*pack).name)) else {
            return false;
        };
        declared(indexer).packs.borrow_mut().insert(id, name);
    }
    true
}

unsafe extern "C" fn no_extension(
    _indexer: *const clap_preset_discovery_indexer,
    _id: *const c_char,
) -> *const c_void {
    null()
}

type Receiving = *const clap_preset_discovery_metadata_receiver;

/// # Safety
/// L'appel vient de `get_metadata`, lancé par `contents`.
unsafe fn receiving<'a>(receiver: Receiving) -> &'a Contents<'a> {
    // SAFETY: garanti par l'appelant.
    unsafe { &*(*receiver).receiver_data.cast::<Contents>() }
}

/// Change le préréglage en cours de description.
///
/// # Safety
/// Comme [`receiving`].
unsafe fn change(receiver: Receiving, change: impl FnOnce(&Contents, &mut Preset)) {
    // SAFETY: garanti par l'appelant.
    let contents = unsafe { receiving(receiver) };
    if contents.started.get()
        && let Some(preset) = contents.found.borrow_mut().last_mut()
    {
        change(contents, preset);
    }
}

unsafe extern "C" fn on_error(_receiver: Receiving, _error: i32, _message: *const c_char) {}

unsafe extern "C" fn begin_preset(
    receiver: Receiving,
    name: *const c_char,
    load_key: *const c_char,
) -> bool {
    // SAFETY: appelé par le plugin avec notre objet et des chaînes valides ou nulles.
    let (contents, name, load_key) = unsafe { (receiving(receiver), text(name), text(load_key)) };
    let mut found = contents.found.borrow_mut();
    let room = found.len() < MAX_PRESETS;
    contents.started.set(room);
    if room {
        let stem = contents.file.and_then(Path::file_stem);
        let stem = || stem.map(|stem| stem.to_string_lossy().into_owned());
        // Le dossier du fichier dit souvent mieux que l'endroit déclaré de quoi il s'agit.
        let root = contents.location.file.as_deref();
        let folder = contents.file.and_then(Path::parent);
        let folder = folder.filter(|folder| Some(*folder) != root);
        let folder = folder.and_then(Path::file_name);
        let group = folder.map(|name| name.to_string_lossy().into_owned());
        found.push(Preset {
            plugins: Vec::new(),
            name: name
                .or_else(stem)
                .unwrap_or_else(|| tr!("Sans nom", "Untitled").to_owned()),
            group: group.unwrap_or_else(|| contents.location.name.clone()),
            creator: String::new(),
            file: contents.file.map(Path::to_owned),
            load_key,
        });
    }
    room
}

unsafe extern "C" fn add_plugin_id(receiver: Receiving, id: *const clap_universal_plugin_id) {
    // SAFETY: appelé par le plugin avec notre objet et un identifiant valide.
    unsafe {
        let (Some(abi), Some(id)) = (text((*id).abi), text((*id).id)) else {
            return;
        };
        // Un préréglage pour un autre format garde son identifiant : il ne conviendra à
        // aucun plugin CLAP.
        let id = if abi == "clap" {
            id
        } else {
            format!("{abi}:{id}")
        };
        change(receiver, |_, preset| preset.plugins.push(id));
    }
}

unsafe extern "C" fn set_soundpack_id(receiver: Receiving, id: *const c_char) {
    // SAFETY: appelé par le plugin avec notre objet et une chaîne valide.
    unsafe {
        let id = text(id).unwrap_or_default();
        change(receiver, |contents, preset| {
            if let Some(name) = contents.declared.packs.borrow().get(&id) {
                preset.group.clone_from(name);
            }
        });
    }
}

unsafe extern "C" fn add_creator(receiver: Receiving, creator: *const c_char) {
    // SAFETY: appelé par le plugin avec notre objet et une chaîne valide.
    unsafe {
        let Some(creator) = text(creator) else {
            return;
        };
        change(receiver, |_, preset| {
            if !preset.creator.is_empty() {
                preset.creator.push_str(", ");
            }
            preset.creator.push_str(&creator);
        });
    }
}

unsafe extern "C" fn set_flags(_receiver: Receiving, _flags: u32) {}

unsafe extern "C" fn ignore_text(_receiver: Receiving, _text: *const c_char) {}

unsafe extern "C" fn set_timestamps(
    _receiver: Receiving,
    _creation: clap_timestamp,
    _modification: clap_timestamp,
) {
}

unsafe extern "C" fn add_extra_info(
    _receiver: Receiving,
    _key: *const c_char,
    _value: *const c_char,
) {
}

/// Endroit d'un préréglage, tel que le plugin l'attend pour le charger.
pub(crate) struct Target {
    pub kind: clap_preset_discovery_location_kind,
    file: Option<CString>,
    load_key: Option<CString>,
}

impl Target {
    pub fn new(preset: &Preset) -> Result<Self, String> {
        let load_key = preset.load_key.as_deref().map(CString::new).transpose();
        Ok(Self {
            kind: match preset.file {
                Some(_) => CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                None => CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            },
            file: preset.file.as_deref().map(c_path).transpose()?,
            load_key: load_key.map_err(|error| error.to_string())?,
        })
    }

    pub fn file(&self) -> *const c_char {
        self.file.as_ref().map_or(null(), |file| file.as_ptr())
    }

    pub fn load_key(&self) -> *const c_char {
        self.load_key.as_ref().map_or(null(), |key| key.as_ptr())
    }
}

enum Shelf {
    Searching(Receiver<Result<Vec<Preset>, String>>),
    Found(Result<Vec<Preset>, String>),
}

/// Préréglages déjà cherchés, par fichier de plugins.
#[derive(Default)]
pub struct PresetLibrary {
    shelves: HashMap<PathBuf, Shelf>,
}

impl PresetLibrary {
    /// Préréglages du fichier `path`, ou `None` tant qu'ils sont cherchés. Le premier
    /// appel lance la recherche ; `done` est appelé à la fin.
    pub fn of(
        &mut self,
        path: &Path,
        search: &PresetSearch,
        done: impl FnOnce() + Send + 'static,
    ) -> Option<Result<&[Preset], &str>> {
        let shelf = self.shelves.entry(path.to_owned()).or_insert_with(|| {
            let (sender, receiver) = channel();
            let (path, search) = (path.to_owned(), Arc::clone(search));
            std::thread::spawn(move || {
                // Le récepteur a disparu si l'application se ferme.
                let _ = sender.send(search(&path));
                done();
            });
            Shelf::Searching(receiver)
        });
        if let Shelf::Searching(receiver) = shelf {
            let found = match receiver.try_recv() {
                Ok(found) => found,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    Err(tr!("recherche interrompue", "search interrupted").to_owned())
                }
            };
            *shelf = Shelf::Found(found);
        }
        match shelf {
            Shelf::Found(Ok(presets)) => Some(Ok(presets)),
            Shelf::Found(Err(error)) => Some(Err(error)),
            Shelf::Searching(_) => None,
        }
    }

    /// Oublie tout : la prochaine liste sera cherchée à nouveau.
    pub fn clear(&mut self) {
        self.shelves.clear();
    }
}
