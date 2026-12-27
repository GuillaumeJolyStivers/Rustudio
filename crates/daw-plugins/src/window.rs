//! Fenêtre Windows qui accueille l'interface d'un plugin. Les messages sont
//! distribués par la boucle de Rustudio, sur le même thread.

use std::cell::Cell;
use std::ptr::{null, null_mut};
use std::sync::Once;

use clap_sys::ext::gui::{CLAP_WINDOW_API_WIN32, clap_plugin_gui, clap_window, clap_window_handle};
use clap_sys::plugin::clap_plugin;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const DEFAULT_SIZE: (u32, u32) = (640, 480);

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Vu par la procédure de fenêtre.
struct Shared {
    plugin: *const clap_plugin,
    gui: *const clap_plugin_gui,
    closed: Cell<bool>,
    /// L'interface est en place et suit la taille de la fenêtre.
    follows: Cell<bool>,
}

pub(crate) struct PluginWindow {
    handle: HWND,
    shared: Box<Shared>,
}

impl PluginWindow {
    /// `gui` doit être l'extension de `plugin`, qui doit survivre à la fenêtre.
    pub fn open(
        plugin: *const clap_plugin,
        gui: *const clap_plugin_gui,
        title: &str,
    ) -> Result<Self, String> {
        register();
        let api = CLAP_WINDOW_API_WIN32.as_ptr();
        // SAFETY: l'ordre des appels est celui que CLAP impose ; en cas d'échec,
        // `Drop` détruit l'interface puis la fenêtre.
        unsafe {
            let functions = &*gui;
            if !functions
                .is_api_supported
                .is_some_and(|supported| supported(plugin, api, false))
            {
                return Err("ce plugin n'a pas de fenêtre pour Windows".to_owned());
            }
            if !functions
                .create
                .is_some_and(|create| create(plugin, api, false))
            {
                return Err("le plugin n'a pas pu créer sa fenêtre".to_owned());
            }
            let resizable = functions.can_resize.is_some_and(|can| can(plugin));
            let mut style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
            if resizable {
                style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
            }
            let shared = Box::new(Shared {
                plugin,
                gui,
                closed: Cell::new(false),
                follows: Cell::new(false),
            });
            let handle = CreateWindowExW(
                0,
                wide(CLASS).as_ptr(),
                wide(title).as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                DEFAULT_SIZE.0 as i32,
                DEFAULT_SIZE.1 as i32,
                // La fenêtre de Rustudio, où l'on vient de cliquer : celle du plugin
                // reste au-dessus.
                GetActiveWindow(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            let window = Self { handle, shared };
            if handle.is_null() {
                return Err("Windows a refusé la fenêtre".to_owned());
            }
            SetWindowLongPtrW(
                handle,
                GWLP_USERDATA,
                std::ptr::from_ref::<Shared>(&window.shared) as isize,
            );
            if let Some(set_scale) = functions.set_scale {
                set_scale(plugin, f64::from(GetDpiForWindow(handle)) / 96.0);
            }
            let (mut width, mut height) = DEFAULT_SIZE;
            if let Some(get_size) = functions.get_size {
                get_size(plugin, &mut width, &mut height);
            }
            window.resize(width, height);
            let parent = clap_window {
                api,
                specific: clap_window_handle { win32: handle },
            };
            if !functions
                .set_parent
                .is_some_and(|set_parent| set_parent(plugin, &parent))
            {
                return Err("le plugin n'a pas pu s'afficher".to_owned());
            }
            if let Some(show) = functions.show {
                show(plugin);
            }
            window.shared.follows.set(resizable);
            ShowWindow(handle, SW_SHOW);
            Ok(window)
        }
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.get()
    }

    pub fn focus(&self) {
        // SAFETY: la fenêtre existe jusqu'à `drop`.
        unsafe {
            ShowWindow(self.handle, SW_SHOWNORMAL);
            SetForegroundWindow(self.handle);
        }
    }

    /// Donne à l'intérieur de la fenêtre la taille voulue par le plugin.
    pub fn resize(&self, width: u32, height: u32) {
        // Le plugin connaît déjà cette taille.
        let follows = self.shared.follows.replace(false);
        // SAFETY: la fenêtre existe jusqu'à `drop`.
        unsafe {
            let mut frame = RECT {
                left: 0,
                top: 0,
                right: width.min(16_384) as i32,
                bottom: height.min(16_384) as i32,
            };
            let style = GetWindowLongPtrW(self.handle, GWL_STYLE) as u32;
            AdjustWindowRectExForDpi(&mut frame, style, 0, 0, GetDpiForWindow(self.handle));
            SetWindowPos(
                self.handle,
                null_mut(),
                0,
                0,
                frame.right - frame.left,
                frame.bottom - frame.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.shared.follows.set(follows);
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        // SAFETY: l'interface a été créée par `open` et le plugin existe encore. La
        // procédure ne doit plus toucher à `shared` après.
        unsafe {
            if let Some(hide) = (*self.shared.gui).hide
                && !self.handle.is_null()
            {
                hide(self.shared.plugin);
            }
            if let Some(destroy) = (*self.shared.gui).destroy {
                destroy(self.shared.plugin);
            }
            if !self.handle.is_null() {
                SetWindowLongPtrW(self.handle, GWLP_USERDATA, 0);
                DestroyWindow(self.handle);
            }
        }
    }
}

const CLASS: &str = "RustudioPlugin";

fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let name = wide(CLASS);
        // SAFETY: la structure et le nom vivent pendant l'appel, qui les copie.
        unsafe {
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(procedure),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: GetModuleHandleW(null()),
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: (COLOR_WINDOW + 1) as usize as HBRUSH,
                lpszMenuName: null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&class);
        }
    });
}

unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    // SAFETY: Windows appelle avec une fenêtre valide ; le pointeur est nul ou vise
    // le `Shared` d'une `PluginWindow` vivante.
    unsafe {
        let shared = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Shared;
        if let Some(shared) = shared.as_ref() {
            match message {
                WM_CLOSE => {
                    // Détruite à la prochaine image, hors de cet appel.
                    ShowWindow(window, SW_HIDE);
                    shared.closed.set(true);
                    return 0;
                }
                WM_SIZE if shared.follows.get() && wide as u32 != SIZE_MINIMIZED => {
                    let (mut width, mut height) =
                        ((long & 0xffff) as u32, (long >> 16 & 0xffff) as u32);
                    if let Some(adjust) = (*shared.gui).adjust_size {
                        adjust(shared.plugin, &mut width, &mut height);
                    }
                    if let Some(set_size) = (*shared.gui).set_size {
                        set_size(shared.plugin, width, height);
                    }
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wide, long)
    }
}
