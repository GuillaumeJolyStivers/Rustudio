//! Quel plugin a fait planter Rustudio, noté dans un fichier que lira la session suivante.
//!
//! Un plugin partage notre mémoire : rien ne rattrape sa faute. Chaque appel dit donc quel
//! plugin tourne sur ce thread, et le système nous donne un dernier instant pour l'écrire.
//! Les appels qui chargent un plugin laissent en plus une note tant qu'ils durent : elle
//! survit aussi à un blocage, ou à un arrêt que le système ne nous annonce pas.

use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use crate::PluginKey;
use crate::host::thread_key;

/// Threads suivis à la fois pour un même plugin. Au-delà, l'appel a lieu sans être noté.
const THREADS: usize = 32;

/// Suivi d'un plugin, ou d'un fichier entier si l'identifiant est vide. Jamais libéré : il
/// y en a un par plugin rencontré, et le gestionnaire de plantage peut le lire à tout moment.
pub(crate) struct Watch {
    key: PluginKey,
    /// Prête d'avance : en plein plantage, il ne faut plus rien allouer.
    note: Vec<u8>,
    /// Threads qui exécutent ce plugin ; 0 : place libre.
    threads: [AtomicUsize; THREADS],
    /// Adresse de la bibliothèque, pour un fichier ; 0 sinon.
    module: AtomicUsize,
    next: Option<&'static Self>,
}

static FIRST: AtomicPtr<Watch> = AtomicPtr::new(null_mut());
static NOTE: OnceLock<Note> = OnceLock::new();
static WRITING: AtomicBool = AtomicBool::new(false);
static WRITTEN: AtomicBool = AtomicBool::new(false);

struct Note {
    /// Chargement en cours. À part : un plugin peut planter sur son propre thread pendant que
    /// le nôtre en charge un autre, et l'un effacerait la note de l'autre.
    attempt: PathBuf,
    raw: system::RawPath,
}

fn first() -> Option<&'static Watch> {
    // SAFETY: nul, ou issu de `Box::leak`.
    unsafe { FIRST.load(Ordering::Acquire).as_ref() }
}

fn all() -> impl Iterator<Item = &'static Watch> {
    std::iter::successors(first(), |watch| watch.next)
}

/// Note dans `path` le plugin en cause si le programme s'arrête brutalement. Seul le premier
/// appel compte.
pub fn note_crashes(path: &Path) {
    let raw = system::raw_path(path);
    if let Some(raw) = raw {
        let attempt = attempt_path(path);
        if NOTE.set(Note { attempt, raw }).is_ok() {
            system::arm();
        }
    }
}

/// Extension de la note d'un chargement en cours, à la place de celle donnée à
/// [`note_crashes`].
pub const ATTEMPT_EXTENSION: &str = "chargement";

fn attempt_path(path: &Path) -> PathBuf {
    path.with_extension(ATTEMPT_EXTENSION)
}

/// Plugin nommé par une session finie, dont les notes sont effacées. Un identifiant vide
/// désigne tout le fichier.
pub fn take_note(path: &Path) -> Option<PluginKey> {
    // Un plantage constaté en dit plus qu'un chargement resté en suspens.
    let [crash, attempt] = [path.to_owned(), attempt_path(path)].map(|path| {
        let key = serde_json::from_slice(&std::fs::read(&path).ok()?).ok();
        // Restée là, elle sera relue : sans conséquence.
        let _ = std::fs::remove_file(path);
        key
    });
    crash.or(attempt)
}

/// À refaire après chaque chargement : un plugin peut avoir posé son propre gestionnaire.
pub(crate) fn arm() {
    if NOTE.get().is_some() {
        system::arm();
    }
}

impl Watch {
    /// Alloue : réservé au thread de l'interface.
    pub fn of(key: &PluginKey) -> &'static Self {
        static ADDING: Mutex<()> = Mutex::new(());
        let _adding = ADDING.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = all().find(|watch| watch.key == *key) {
            return known;
        }
        let watch = Box::leak(Box::new(Self {
            key: key.clone(),
            note: serde_json::to_vec(key).unwrap_or_default(),
            threads: [const { AtomicUsize::new(0) }; THREADS],
            module: AtomicUsize::new(0),
            next: first(),
        }));
        FIRST.store(watch, Ordering::Release);
        watch
    }

    pub fn file(path: &Path) -> &'static Self {
        Self::of(&PluginKey {
            path: path.to_owned(),
            id: String::new(),
        })
    }

    /// `address` : n'importe où dans la bibliothèque.
    pub fn set_module(&self, address: usize) {
        self.module
            .store(system::module_of(address), Ordering::Release);
    }

    /// À garder pendant un appel au plugin. Sans attente ni allocation.
    pub fn enter(&'static self) -> Running {
        let thread = thread_key();
        let place = self.threads.iter().find(|place| {
            place
                .compare_exchange(0, thread, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        });
        Running(place)
    }

    /// De même pour un appel qui charge ou ouvre quelque chose : la note est écrite tout de
    /// suite, et effacée s'il se termine.
    pub fn attempt(&'static self) -> Attempt {
        if let Some(note) = NOTE.get() {
            // Sans elle, il reste ce que le système voudra bien nous dire.
            let _ = std::fs::write(&note.attempt, &self.note);
        }
        Attempt(self.enter())
    }
}

pub(crate) struct Running(Option<&'static AtomicUsize>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(place) = self.0 {
            place.store(0, Ordering::Relaxed);
        }
    }
}

pub(crate) struct Attempt(#[allow(dead_code)] Running);

impl Drop for Attempt {
    fn drop(&mut self) {
        if let Some(note) = NOTE.get() {
            let _ = std::fs::remove_file(&note.attempt);
        }
    }
}

/// Le programme s'arrête, sur le thread courant, alors qu'il exécutait `address`.
fn crashed(address: usize) {
    let thread = thread_key();
    let calling = all().find(|watch| {
        let mut threads = watch.threads.iter();
        threads.any(|place| place.load(Ordering::Relaxed) == thread)
    });
    // Un plugin a aussi ses propres threads, et le système appelle sa fenêtre sans nous.
    let culprit = calling.or_else(|| {
        let module = system::module_of(address);
        all().find(|watch| module != 0 && watch.module.load(Ordering::Acquire) == module)
    });
    let (Some(culprit), Some(note)) = (culprit, NOTE.get()) else {
        return;
    };
    // Deux threads peuvent tomber ensemble. Le premier écrit ; l'autre attend, car son
    // retour arrêterait le programme au milieu de la note.
    if WRITING.swap(true, Ordering::AcqRel) {
        for _ in 0..100 {
            if WRITTEN.load(Ordering::Acquire) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }
    system::write(&note.raw, &culprit.note);
    WRITTEN.store(true, Ordering::Release);
}

#[cfg(windows)]
mod system {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, WriteFile,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER, SetUnhandledExceptionFilter,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleHandleExW,
    };

    const CONTINUE_SEARCH: i32 = 0;

    pub type RawPath = Vec<u16>;

    /// Gestionnaire en place avant le nôtre ; 0 : aucun.
    static PREVIOUS: AtomicUsize = AtomicUsize::new(0);

    pub fn raw_path(path: &Path) -> Option<RawPath> {
        Some(path.as_os_str().encode_wide().chain([0]).collect())
    }

    pub fn arm() {
        // SAFETY: `filter` a la forme voulue et existe autant que le programme.
        let previous = unsafe { SetUnhandledExceptionFilter(Some(filter)) };
        let ours = filter as *const () as usize;
        let previous = previous.map_or(0, |previous| previous as *const () as usize);
        if previous != ours {
            PREVIOUS.store(previous, Ordering::Release);
        }
    }

    unsafe extern "system" fn filter(info: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: rempli par le système ; `PREVIOUS` vient de `arm`, et `Option` d'une
        // fonction vaut 0 pour `None`.
        unsafe {
            let record = info.as_ref().and_then(|info| info.ExceptionRecord.as_ref());
            super::crashed(record.map_or(0, |record| record.ExceptionAddress as usize));
            let previous = PREVIOUS.load(Ordering::Acquire);
            let previous = std::mem::transmute::<usize, LPTOP_LEVEL_EXCEPTION_FILTER>(previous);
            previous.map_or(CONTINUE_SEARCH, |previous| previous(info))
        }
    }

    pub fn module_of(address: usize) -> usize {
        let mut module = null_mut();
        let flags =
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
        // SAFETY: l'adresse n'est pas lue, seulement cherchée.
        unsafe { GetModuleHandleExW(flags, address as *const u16, &mut module) };
        module as usize
    }

    pub fn write(path: &RawPath, content: &[u8]) {
        // SAFETY: le chemin finit par un zéro et `content` vit pendant l'appel.
        unsafe {
            let file = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                0,
                null(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if file != INVALID_HANDLE_VALUE {
                let mut written = 0;
                let length = content.len() as u32;
                WriteFile(file, content.as_ptr(), length, &mut written, null_mut());
                CloseHandle(file);
            }
        }
    }
}

#[cfg(unix)]
mod system {
    use std::cell::UnsafeCell;
    use std::ffi::CString;
    use std::mem::{MaybeUninit, zeroed};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicBool, Ordering};

    use libc::{c_int, c_void, siginfo_t};

    pub type RawPath = CString;

    const SIGNALS: [c_int; 6] = [
        libc::SIGSEGV,
        libc::SIGBUS,
        libc::SIGILL,
        libc::SIGFPE,
        libc::SIGABRT,
        libc::SIGTRAP,
    ];

    /// Ce qui était en place avant nous pour un signal.
    struct Previous {
        known: AtomicBool,
        action: UnsafeCell<MaybeUninit<libc::sigaction>>,
    }

    // SAFETY: écrit par `arm`, sur le thread de l'interface ; lu une fois `known` posé.
    unsafe impl Sync for Previous {}

    static PREVIOUS: [Previous; SIGNALS.len()] = [const {
        Previous {
            known: AtomicBool::new(false),
            action: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }; SIGNALS.len()];

    pub fn raw_path(path: &Path) -> Option<RawPath> {
        CString::new(path.as_os_str().as_bytes()).ok()
    }

    pub fn arm() {
        let ours = handler as *const () as usize;
        for (signal, place) in SIGNALS.into_iter().zip(&PREVIOUS) {
            // SAFETY: les structures sont à nous, et `handler` a la forme que `SA_SIGINFO`
            // demande. `place` n'est relu qu'en plein plantage, par un gestionnaire que l'on
            // ne pose qu'ensuite.
            unsafe {
                let mut current: libc::sigaction = zeroed();
                if libc::sigaction(signal, null_mut(), &mut current) != 0
                    || current.sa_sigaction == ours
                {
                    continue;
                }
                place.known.store(false, Ordering::Release);
                (*place.action.get()).write(current);
                place.known.store(true, Ordering::Release);
                let mut action: libc::sigaction = zeroed();
                action.sa_sigaction = ours;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                libc::sigaction(signal, &action, null_mut());
            }
        }
    }

    unsafe extern "C" fn handler(signal: c_int, _info: *mut siginfo_t, context: *mut c_void) {
        // SAFETY: contexte fourni par le système. Seules des fonctions permises dans un
        // gestionnaire de signal sont appelées, `dladdr` mis à part : le programme est de
        // toute façon perdu.
        unsafe {
            super::crashed(address(context));
            // Rendu à l'ancien gestionnaire, que la même faute appellera au retour.
            let rank = SIGNALS.iter().position(|known| *known == signal);
            let place = rank.map(|rank| &PREVIOUS[rank]);
            match place.filter(|place| place.known.load(Ordering::Acquire)) {
                Some(place) => {
                    libc::sigaction(signal, (*place.action.get()).as_ptr(), null_mut());
                }
                None => {
                    libc::signal(signal, libc::SIG_DFL);
                }
            }
        }
    }

    /// Instruction en cours ; 0 si cette machine n'est pas connue.
    ///
    /// # Safety
    /// `context` vient du système.
    unsafe fn address(context: *mut c_void) -> usize {
        let context = context.cast::<libc::ucontext_t>();
        if context.is_null() {
            return 0;
        }
        // SAFETY: garanti par l'appelant.
        unsafe {
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            return (*context).uc_mcontext.gregs[libc::REG_RIP as usize] as usize;
            #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
            return (*context).uc_mcontext.pc as usize;
            #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
            return (*(*context).uc_mcontext).__ss.__rip as usize;
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            return (*(*context).uc_mcontext).__ss.__pc as usize;
            #[allow(unreachable_code)]
            0
        }
    }

    pub fn module_of(address: usize) -> usize {
        // SAFETY: `dladdr` ne lit pas l'adresse, et remplit une structure à nous.
        unsafe {
            let mut info: libc::Dl_info = zeroed();
            let found = libc::dladdr(address as *const c_void, &mut info);
            if found == 0 {
                0
            } else {
                info.dli_fbase as usize
            }
        }
    }

    pub fn write(path: &RawPath, content: &[u8]) {
        // SAFETY: le chemin finit par un zéro et `content` vit pendant l'appel.
        unsafe {
            let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC;
            let file = libc::open(path.as_ptr(), flags, 0o600);
            if file >= 0 {
                libc::write(file, content.as_ptr().cast(), content.len());
                libc::close(file);
            }
        }
    }
}
