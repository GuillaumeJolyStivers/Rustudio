//! Ce que Rustudio offre aux plugins : les fonctions qu'ils appellent.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_host_gui};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency};
use clap_sys::ext::log::{CLAP_EXT_LOG, clap_host_log, clap_log_severity};
use clap_sys::ext::params::{CLAP_EXT_PARAMS, clap_host_params};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_host_state};
use clap_sys::ext::thread_check::{CLAP_EXT_THREAD_CHECK, clap_host_thread_check};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::version::CLAP_VERSION;

/// Réveille l'interface. Jamais appelé depuis le thread audio.
pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

/// Lien entre un plugin et l'hôte. Tout y est atomique : un plugin peut appeler
/// depuis n'importe quel thread, y compris le thread audio.
pub(crate) struct Host {
    raw: clap_host,
    waker: Waker,
    main_thread: usize,
    /// Thread en train de traiter le son, 0 sinon.
    audio_thread: AtomicUsize,
    /// Une moitié audio existe : ne pas désactiver le plugin.
    pub in_use: AtomicBool,
    pub callback: AtomicBool,
    pub restart: AtomicBool,
    pub flush: AtomicBool,
    /// Les réglages ont changé depuis la dernière sauvegarde de l'état.
    pub dirty: AtomicBool,
    pub gui_closed: AtomicBool,
    /// Taille demandée : largeur sur 32 bits, puis hauteur. 0 : aucune.
    pub gui_size: AtomicU64,
}

// SAFETY: les pointeurs de `raw` visent des chaînes statiques et `Host` lui-même ;
// le reste est atomique ou `Send + Sync`.
unsafe impl Send for Host {}
// SAFETY: comme ci-dessus ; `raw` n'est plus modifié après la création.
unsafe impl Sync for Host {}

impl Host {
    /// À créer sur le thread de l'interface.
    pub fn new(waker: Waker) -> Arc<Self> {
        Arc::new_cyclic(|this: &std::sync::Weak<Self>| Self {
            raw: clap_host {
                clap_version: CLAP_VERSION,
                host_data: this.as_ptr().cast_mut().cast(),
                name: c"Rustudio".as_ptr(),
                vendor: c"Rustudio".as_ptr(),
                url: c"".as_ptr(),
                version: c"0.1.0".as_ptr(),
                get_extension: Some(get_extension),
                request_restart: Some(request_restart),
                request_process: Some(request_process),
                request_callback: Some(request_callback),
            },
            waker,
            main_thread: thread_key(),
            audio_thread: AtomicUsize::new(0),
            in_use: AtomicBool::new(false),
            callback: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            flush: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            gui_closed: AtomicBool::new(false),
            gui_size: AtomicU64::new(0),
        })
    }

    pub fn raw(&self) -> *const clap_host {
        &self.raw
    }

    /// Désigne le thread courant comme thread audio pendant `work`.
    pub fn on_audio_thread<T>(&self, work: impl FnOnce() -> T) -> T {
        self.audio_thread.store(thread_key(), Ordering::Relaxed);
        let result = work();
        self.audio_thread.store(0, Ordering::Relaxed);
        result
    }

    fn is_audio_thread(&self) -> bool {
        self.audio_thread.load(Ordering::Relaxed) == thread_key()
    }

    fn raise(&self, flag: &AtomicBool) {
        flag.store(true, Ordering::Release);
        // Depuis le thread audio, l'interface le verra à sa prochaine image.
        if !self.is_audio_thread() {
            (self.waker)();
        }
    }
}

/// Identifie le thread courant sans allouer, donc aussi sur le thread audio.
#[cfg(windows)]
fn thread_key() -> usize {
    // SAFETY: sans condition d'appel.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() as usize }
}

#[cfg(not(windows))]
fn thread_key() -> usize {
    // L'adresse d'une variable propre au thread ; pas d'allocation, car sa valeur
    // est constante et sans destructeur.
    thread_local!(static KEY: u8 = const { 0 });
    KEY.with(|key| std::ptr::from_ref(key) as usize)
}

/// # Safety
/// `host` doit venir de `Host::raw`, et le `Host` exister encore.
unsafe fn host<'a>(host: *const clap_host) -> &'a Host {
    // SAFETY: garanti par l'appelant : un plugin est détruit avant son hôte.
    unsafe { &*(*host).host_data.cast::<Host>() }
}

unsafe extern "C" fn request_restart(raw: *const clap_host) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.restart);
}

/// Les plugins tournent en permanence.
unsafe extern "C" fn request_process(_raw: *const clap_host) {}

unsafe extern "C" fn request_callback(raw: *const clap_host) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.callback);
}

unsafe extern "C" fn get_extension(_raw: *const clap_host, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    // SAFETY: le plugin fournit une chaîne C.
    let id = unsafe { CStr::from_ptr(id) };
    if id == CLAP_EXT_THREAD_CHECK {
        (&raw const THREAD_CHECK).cast()
    } else if id == CLAP_EXT_PARAMS {
        (&raw const PARAMS).cast()
    } else if id == CLAP_EXT_STATE {
        (&raw const STATE).cast()
    } else if id == CLAP_EXT_LATENCY {
        (&raw const LATENCY).cast()
    } else if id == CLAP_EXT_GUI {
        (&raw const GUI).cast()
    } else if id == CLAP_EXT_LOG {
        (&raw const LOG).cast()
    } else {
        null()
    }
}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check {
    is_main_thread: Some(is_main_thread),
    is_audio_thread: Some(is_audio_thread),
};

unsafe extern "C" fn is_main_thread(raw: *const clap_host) -> bool {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    // L'arrêt du traitement se fait sur le thread de l'interface, qui tient alors
    // le rôle du thread audio.
    thread_key() == host.main_thread && !host.is_audio_thread()
}

unsafe extern "C" fn is_audio_thread(raw: *const clap_host) -> bool {
    // SAFETY: appelé par le plugin avec notre hôte.
    unsafe { host(raw) }.is_audio_thread()
}

static PARAMS: clap_host_params = clap_host_params {
    rescan: Some(params_rescan),
    clear: Some(params_clear),
    request_flush: Some(request_flush),
};

unsafe extern "C" fn params_rescan(raw: *const clap_host, _flags: u32) {
    // SAFETY: appelé par le plugin avec notre hôte. La liste est relue à chaque
    // image : seul l'état est à reprendre.
    let host = unsafe { host(raw) };
    host.raise(&host.dirty);
}

/// Il n'y a pas d'automation à oublier.
unsafe extern "C" fn params_clear(_raw: *const clap_host, _id: clap_id, _flags: u32) {}

unsafe extern "C" fn request_flush(raw: *const clap_host) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.flush);
}

static STATE: clap_host_state = clap_host_state {
    mark_dirty: Some(mark_dirty),
};

unsafe extern "C" fn mark_dirty(raw: *const clap_host) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.dirty);
}

static LATENCY: clap_host_latency = clap_host_latency {
    changed: Some(latency_changed),
};

/// La latence est relue à chaque activation : on en refait une.
unsafe extern "C" fn latency_changed(raw: *const clap_host) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.restart);
}

static GUI: clap_host_gui = clap_host_gui {
    resize_hints_changed: Some(resize_hints_changed),
    request_resize: Some(request_resize),
    request_show: Some(refuse),
    request_hide: Some(refuse),
    closed: Some(gui_closed),
};

unsafe extern "C" fn resize_hints_changed(_raw: *const clap_host) {}

unsafe extern "C" fn request_resize(raw: *const clap_host, width: u32, height: u32) -> bool {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    let size = u64::from(width) << 32 | u64::from(height);
    host.gui_size.store(size, Ordering::Release);
    (host.waker)();
    true
}

unsafe extern "C" fn refuse(_raw: *const clap_host) -> bool {
    false
}

unsafe extern "C" fn gui_closed(raw: *const clap_host, _was_destroyed: bool) {
    // SAFETY: appelé par le plugin avec notre hôte.
    let host = unsafe { host(raw) };
    host.raise(&host.gui_closed);
}

static LOG: clap_host_log = clap_host_log { log: Some(log) };

/// Peut être appelé sur le thread audio, où écrire est interdit : rien n'est gardé.
unsafe extern "C" fn log(
    _raw: *const clap_host,
    _severity: clap_log_severity,
    _message: *const c_char,
) {
}
