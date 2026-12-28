//! Ouvre la vraie fenêtre d'un plugin. Sans le cadre de test habituel : macOS réserve
//! les fenêtres au thread principal. Sans affichage, l'essai est sauté.

mod common;

use std::time::{Duration, Instant};

use daw_core::{Strip, create_engine};
use daw_plugins::{Place, Rack, Wanted};

const TITLE: &str = "Essai de fenêtre Rustudio";
/// Rang des réglages où le plugin d'essai raconte la vie de sa fenêtre.
const FAULTS: usize = 2;
const BEATS: usize = 3;
const WIDTH: usize = 4;
const DRAWN: usize = 5;

#[cfg(windows)]
mod system {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub fn has_display() -> bool {
        true
    }

    /// Distribue les messages, comme la boucle de l'application.
    pub fn pump() {
        // SAFETY: `message` est à nous, et nous sommes sur le thread des fenêtres.
        unsafe {
            let mut message = std::mem::zeroed();
            while PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    fn window(title: &str) -> HWND {
        let title: Vec<u16> = title.encode_utf16().chain([0]).collect();
        // SAFETY: le titre finit par un zéro.
        let window = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
        assert!(!window.is_null(), "fenêtre introuvable");
        window
    }

    pub fn widen(title: &str) {
        let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
        // SAFETY: la fenêtre existe.
        unsafe { SetWindowPos(window(title), std::ptr::null_mut(), 0, 0, 600, 300, flags) };
    }

    pub fn click_close(title: &str) {
        // SAFETY: la fenêtre existe.
        unsafe { PostMessageW(window(title), WM_CLOSE, 0, 0) };
    }
}

#[cfg(target_os = "macos")]
mod system {
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSWindow};
    use objc2_foundation::{NSDate, NSRunLoop, NSSize};

    fn application() -> Retained<NSApplication> {
        NSApplication::sharedApplication(MainThreadMarker::new().expect("thread principal"))
    }

    pub fn has_display() -> bool {
        application();
        true
    }

    pub fn pump() {
        let now = NSDate::dateWithTimeIntervalSinceNow(0.001);
        NSRunLoop::currentRunLoop().runUntilDate(&now);
    }

    fn window(title: &str) -> Retained<NSWindow> {
        let windows = application().windows();
        for window in &windows {
            let size = window.frame().size;
            println!(
                "  {} : {} × {}, visible : {}",
                window.title(),
                size.width,
                size.height,
                window.isVisible()
            );
        }
        // macOS garde un moment dans cette liste une fenêtre fermée.
        let found = windows
            .iter()
            .find(|window| window.isVisible() && window.title().to_string() == title);
        found.expect("fenêtre introuvable")
    }

    pub fn widen(title: &str) {
        window(title).setContentSize(NSSize::new(600.0, 300.0));
    }

    pub fn click_close(title: &str) {
        window(title).performClose(None);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    pub fn has_display() -> bool {
        x11rb::connect(None).is_ok()
    }

    pub fn pump() {}

    /// Un gestionnaire de fenêtres peut avoir mis la nôtre dans la sienne.
    fn find(connection: &RustConnection, from: Window, title: &str) -> Option<Window> {
        let name = connection
            .get_property(false, from, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 1_000)
            .ok()?
            .reply()
            .ok()?;
        if name.value == title.as_bytes() {
            return Some(from);
        }
        let tree = connection.query_tree(from).ok()?.reply().ok()?;
        let mut children = tree.children.into_iter();
        children.find_map(|child| find(connection, child, title))
    }

    fn with_window(title: &str, act: impl FnOnce(&RustConnection, Window)) {
        let (connection, screen) = x11rb::connect(None).unwrap();
        let root = connection.setup().roots[screen].root;
        let window = find(&connection, root, title).expect("fenêtre introuvable");
        act(&connection, window);
        connection.sync().unwrap();
    }

    pub fn widen(title: &str) {
        with_window(title, |connection, window| {
            let size = ConfigureWindowAux::new().width(600).height(300);
            connection.configure_window(window, &size).unwrap();
        });
    }

    pub fn click_close(title: &str) {
        with_window(title, |connection, window| {
            let atom = |name: &[u8]| {
                let atom = connection.intern_atom(false, name).unwrap();
                atom.reply().unwrap().atom
            };
            let data = [atom(b"WM_DELETE_WINDOW"), 0, 0, 0, 0];
            let event = ClientMessageEvent::new(32, window, atom(b"WM_PROTOCOLS"), data);
            connection
                .send_event(false, window, EventMask::NO_EVENT, event)
                .unwrap();
        });
    }
}

fn main() {
    if !system::has_display() {
        println!("Aucun affichage : essai de fenêtre sauté.");
        return;
    }
    let (mut handle, _processor) = create_engine(48_000);
    let mut rack = Rack::new(|| {});
    let key = common::key("rustudio.essai.gain");
    let wanted = [Wanted {
        id: 1,
        key: &key,
        name: "Essai",
        state: None,
        place: Place::Effect(Strip::Track(0), 0),
        enabled: true,
    }];
    // Fait vivre l'interface jusqu'à ce que `done` soit vrai.
    let mut wait = |rack: &mut Rack, what: &str, done: &dyn Fn(&Rack) -> bool| {
        let started = Instant::now();
        loop {
            system::pump();
            let errors = rack.update(&wanted, None, true, |command| handle.send(command));
            assert_eq!(errors, Vec::<String>::new());
            if done(rack) {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "{what}");
            let pause = rack.wait().unwrap_or(Duration::from_millis(16));
            std::thread::sleep(pause.min(Duration::from_millis(16)));
        }
    };
    let value = |rack: &Rack, index| rack.parameter(1, index).unwrap().value;

    wait(&mut rack, "chargement", &|rack| rack.has_window(1));
    assert_eq!(rack.wait(), None, "rien à faire sans fenêtre");
    for pass in 1..=2 {
        println!("Ouverture {pass}");
        rack.open_window(1, TITLE).unwrap();
        assert!(rack.is_window_open(1));
        assert!(
            rack.wait()
                .is_some_and(|wait| wait <= Duration::from_millis(30))
        );
        assert_eq!(value(&rack, WIDTH), 320.0);
        wait(&mut rack, "affichage", &|rack| value(rack, DRAWN) == 1.0);
        let beats = value(&rack, BEATS);
        wait(&mut rack, "minuterie", &|rack| {
            value(rack, BEATS) >= beats + 3.0
        });
        system::widen(TITLE);
        wait(&mut rack, "taille", &|rack| value(rack, WIDTH) > 500.0);
        system::click_close(TITLE);
        wait(&mut rack, "fermeture", &|rack| !rack.is_window_open(1));
        assert_eq!(rack.wait(), None, "la minuterie est arrêtée");
    }
    rack.open_window(1, TITLE).unwrap();
    rack.close_window(1);
    assert!(!rack.is_window_open(1));
    assert_eq!(value(&rack, FAULTS), 0.0, "règles de CLAP enfreintes");
    // Fermer Rustudio, une fenêtre ouverte.
    rack.open_window(1, TITLE).unwrap();
    drop(rack);
    println!("Fenêtre du plugin : essai réussi.");
}
