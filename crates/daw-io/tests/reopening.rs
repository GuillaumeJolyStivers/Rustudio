//! La sortie du système se rouvre même si un autre composant a changé l'état des threads de
//! service de Windows : c'est arrivé après une demi-heure d'essai continu.
#![cfg(windows)]

use std::ffi::c_void;
use std::ptr::null;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use daw_io::AudioOutput;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows_sys::Win32::System::Threading::{QueueUserWorkItem, WT_EXECUTEDEFAULT};

static CHANGED: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn change(_: *mut c_void) -> u32 {
    // SAFETY: le premier paramètre est réservé, et nul.
    if unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) } >= 0 {
        CHANGED.fetch_add(1, Ordering::Relaxed);
    }
    // Occupé : le système prend un autre thread pour la demande suivante.
    std::thread::sleep(Duration::from_millis(300));
    0
}

#[test]
#[ignore = "ouvre la sortie audio de l'ordinateur"]
fn the_system_output_reopens_whatever_the_other_threads_did() {
    drop(AudioOutput::open(None, None).unwrap());
    for _ in 0..64 {
        // SAFETY: `change` a la forme voulue et n'utilise pas son contexte.
        unsafe { QueueUserWorkItem(Some(change), null(), WT_EXECUTEDEFAULT) };
    }
    std::thread::sleep(Duration::from_secs(3));
    assert!(CHANGED.load(Ordering::Relaxed) > 0);
    for _ in 0..5 {
        let (output, _engine) = AudioOutput::open(None, None).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(output.fault().is_none());
    }
}
