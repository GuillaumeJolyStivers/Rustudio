//! Préréglages de l'effet d'essai : deux dans le plugin, et ceux du dossier que donne
//! `CLAP_ESSAI_PREREGLAGES`, des fichiers `.essai` au format de l'état.

use super::*;
use clap_sys::ext::preset_load::*;
use clap_sys::factory::preset_discovery::*;
use clap_sys::universal_plugin_id::clap_universal_plugin_id;
use std::ffi::CString;

static PROVIDER: clap_preset_discovery_provider_descriptor =
    clap_preset_discovery_provider_descriptor {
        clap_version: CLAP_VERSION,
        id: c"rustudio.essai.prereglages".as_ptr(),
        name: c"Préréglages d'essai".as_ptr(),
        vendor: c"Rustudio".as_ptr(),
    };

/// Nom et niveau, qui sert aussi de clé.
const BUILT_IN: [(&CStr, &CStr); 2] = [(c"Moitié", c"0.5"), (c"Double", c"2")];

unsafe extern "C" fn count(_factory: *const clap_preset_discovery_factory) -> u32 {
    1
}

unsafe extern "C" fn descriptor(
    _factory: *const clap_preset_discovery_factory,
    index: u32,
) -> *const clap_preset_discovery_provider_descriptor {
    if index == 0 { &PROVIDER } else { null() }
}

unsafe extern "C" fn create(
    _factory: *const clap_preset_discovery_factory,
    indexer: *const clap_preset_discovery_indexer,
    id: *const c_char,
) -> *const clap_preset_discovery_provider {
    // SAFETY: l'hôte fournit une chaîne valide.
    if unsafe { CStr::from_ptr(id) != CStr::from_ptr(PROVIDER.id) } {
        return null();
    }
    Box::into_raw(Box::new(clap_preset_discovery_provider {
        desc: &PROVIDER,
        provider_data: indexer.cast_mut().cast(),
        init: Some(init),
        destroy: Some(destroy),
        get_metadata: Some(metadata),
        get_extension: None,
    }))
}

unsafe extern "C" fn init(provider: *const clap_preset_discovery_provider) -> bool {
    let folder = std::env::var("CLAP_ESSAI_PREREGLAGES").ok();
    let folder = folder.and_then(|folder| CString::new(folder).ok());
    // SAFETY: l'hôte garde l'indexeur jusqu'à `destroy` ; il copie ce qu'on déclare.
    unsafe {
        let indexer = (*provider)
            .provider_data
            .cast::<clap_preset_discovery_indexer>();
        let (Some(filetype), Some(location), Some(pack)) = (
            (*indexer).declare_filetype,
            (*indexer).declare_location,
            (*indexer).declare_soundpack,
        ) else {
            return false;
        };
        let kind = clap_preset_discovery_filetype {
            name: c"Essai".as_ptr(),
            description: null(),
            file_extension: c"essai".as_ptr(),
        };
        let inside = clap_preset_discovery_location {
            flags: CLAP_PRESET_DISCOVERY_IS_FACTORY_CONTENT,
            name: c"Intégrés".as_ptr(),
            kind: CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN,
            location: null(),
        };
        let factory = clap_preset_discovery_soundpack {
            flags: 0,
            id: c"usine".as_ptr(),
            name: c"Usine".as_ptr(),
            description: null(),
            homepage_url: null(),
            vendor: null(),
            image_path: null(),
            release_timestamp: 0,
        };
        let mut accepted =
            filetype(indexer, &kind) && location(indexer, &inside) && pack(indexer, &factory);
        if let Some(folder) = &folder {
            let files = clap_preset_discovery_location {
                flags: CLAP_PRESET_DISCOVERY_IS_USER_CONTENT,
                name: c"Dossier".as_ptr(),
                kind: CLAP_PRESET_DISCOVERY_LOCATION_FILE,
                location: folder.as_ptr(),
            };
            accepted &= location(indexer, &files);
        }
        accepted
    }
}

unsafe extern "C" fn destroy(provider: *const clap_preset_discovery_provider) {
    // SAFETY: dernier appel ; l'objet vient de `create`.
    drop(unsafe { Box::from_raw(provider.cast_mut()) });
}

unsafe extern "C" fn metadata(
    _provider: *const clap_preset_discovery_provider,
    kind: clap_preset_discovery_location_kind,
    location: *const c_char,
    receiver: *const clap_preset_discovery_metadata_receiver,
) -> bool {
    let gain = clap_universal_plugin_id {
        abi: c"clap".as_ptr(),
        id: DESCRIPTORS[GAIN].id,
    };
    // SAFETY: l'hôte fournit un receveur et, pour un fichier, une chaîne valides.
    unsafe {
        let (Some(begin), Some(plugin), Some(pack), Some(creator)) = (
            (*receiver).begin_preset,
            (*receiver).add_plugin_id,
            (*receiver).set_soundpack_id,
            (*receiver).add_creator,
        ) else {
            return false;
        };
        if kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN {
            for (name, key) in BUILT_IN {
                if !begin(receiver, name.as_ptr(), key.as_ptr()) {
                    break;
                }
                plugin(receiver, &gain);
                pack(receiver, c"usine".as_ptr());
                creator(receiver, c"Rustudio".as_ptr());
            }
            return true;
        }
        if read(location).is_none() {
            return false;
        }
        if begin(receiver, null(), null()) {
            plugin(receiver, &gain);
        }
        true
    }
}

/// Niveau et retard que contient un fichier.
///
/// # Safety
/// `path` doit être une chaîne valide.
unsafe fn read(path: *const c_char) -> Option<(f64, f64)> {
    // SAFETY: garanti par l'appelant.
    let path = unsafe { CStr::from_ptr(path) }.to_str().ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    let (level, delay) = text.trim().split_once(' ')?;
    Some((level.parse().ok()?, delay.parse().ok()?))
}

unsafe extern "C" fn load(
    plugin: *const clap_plugin,
    kind: clap_preset_discovery_location_kind,
    location: *const c_char,
    key: *const c_char,
) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin et des chaînes valides ou nulles.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        let settings = if kind == CLAP_PRESET_DISCOVERY_LOCATION_PLUGIN {
            this.check(location.is_null() && !key.is_null());
            let key = CStr::from_ptr(key).to_str().ok();
            key.and_then(|key| Some((key.parse().ok()?, 0.0)))
        } else {
            read(location)
        };
        let host = (*this.host)
            .get_extension
            .map_or(null(), |get| get(this.host, CLAP_EXT_PRESET_LOAD.as_ptr()))
            .cast::<clap_host_preset_load>();
        this.check(!host.is_null());
        let Some((level, delay)) = settings else {
            if let Some(failed) = (*host).on_error {
                let message = c"fichier illisible";
                failed(this.host, kind, location, key, 0, message.as_ptr());
            }
            return false;
        };
        this.set(LEVEL, level);
        this.set(DELAY, delay);
        if let Some(loaded) = (*host).loaded {
            loaded(this.host, kind, location, key);
        }
        true
    }
}

pub static LOAD: clap_plugin_preset_load = clap_plugin_preset_load {
    from_location: Some(load),
};

pub static FACTORY: clap_preset_discovery_factory = clap_preset_discovery_factory {
    count: Some(count),
    get_descriptor: Some(descriptor),
    create: Some(create),
};
