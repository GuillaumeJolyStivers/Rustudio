//! Fenêtre Windows qui accueille l'interface d'un plugin. Les messages sont
//! distribués par la boucle de Rustudio, sur le même thread.

use daw_core::tr;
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

use crate::gui::Gui;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Vu par la procédure de fenêtre.
struct Shared {
    gui: Gui,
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
        let gui = Gui::create(plugin, gui, CLAP_WINDOW_API_WIN32)?;
        let mut style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        if gui.resizable {
            style |= WS_THICKFRAME | WS_MAXIMIZEBOX;
        }
        let shared = Box::new(Shared {
            gui,
            closed: Cell::new(false),
            follows: Cell::new(false),
        });
        // SAFETY: arguments valides ; en cas d'échec, `Drop` détruit l'interface puis la
        // fenêtre.
        unsafe {
            let handle = CreateWindowExW(
                0,
                wide(CLASS).as_ptr(),
                wide(title).as_ptr(),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                // La fenêtre de Rustudio, où l'on vient de cliquer : celle du plugin
                // reste au-dessus.
                GetActiveWindow(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            let window = Self { handle, shared };
            if handle.is_null() {
                return Err(
                    tr!("Windows a refusé la fenêtre", "Windows refused the window").to_owned(),
                );
            }
            SetWindowLongPtrW(
                handle,
                GWLP_USERDATA,
                std::ptr::from_ref::<Shared>(&window.shared) as isize,
            );
            let gui = &window.shared.gui;
            gui.set_scale(f64::from(GetDpiForWindow(handle)) / 96.0);
            let (width, height) = gui.size();
            window.resize(width, height);
            gui.attach(&clap_window {
                api: CLAP_WINDOW_API_WIN32.as_ptr(),
                specific: clap_window_handle { win32: handle },
            })?;
            window.shared.follows.set(gui.resizable);
            ShowWindow(handle, SW_SHOW);
            Ok(window)
        }
    }

    /// Tout arrive par la procédure de fenêtre.
    pub fn poll(&self) {}

    pub const NEEDS_POLLING: bool = false;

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
        self.shared.gui.close();
        // SAFETY: la fenêtre est à nous. La procédure ne doit plus toucher à `shared`
        // après.
        unsafe {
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
                    let (width, height) = ((long & 0xffff) as u32, (long >> 16 & 0xffff) as u32);
                    shared.gui.follow(width, height);
                    return 0;
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wide, long)
    }
}
