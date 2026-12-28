//! Fenêtre de l'effet d'essai : un aplat qui suit la taille de son parent et bat avec
//! une minuterie de l'hôte.

use super::*;
use clap_sys::ext::gui::*;
use clap_sys::ext::timer_support::*;

const SIZE: (u32, u32) = (320, 120);
const PERIOD_MS: u32 = 30;

#[cfg(windows)]
mod system {
    use super::*;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub const API: &CStr = CLAP_WINDOW_API_WIN32;

    pub struct View(HWND);

    impl View {
        /// # Safety
        /// `parent` est une fenêtre valide de l'hôte.
        pub unsafe fn new(
            _host: *const clap_host,
            parent: &clap_window,
            (width, height): (u32, u32),
        ) -> Option<Self> {
            let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
            let text: Vec<u16> = "Fenêtre du plugin d'essai\0".encode_utf16().collect();
            // SAFETY: garanti par l'appelant.
            let child = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    text.as_ptr(),
                    WS_CHILD | WS_VISIBLE,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    parent.specific.win32,
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            (!child.is_null()).then_some(Self(child))
        }

        pub fn resize(&self, width: u32, height: u32) {
            // SAFETY: la fenêtre existe jusqu'à `drop`.
            unsafe { MoveWindow(self.0, 0, 0, width as i32, height as i32, 1) };
        }

        pub fn is_drawn(&self) -> bool {
            // SAFETY: la fenêtre existe jusqu'à `drop`.
            unsafe { IsWindowVisible(self.0) != 0 }
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            // SAFETY: la fenêtre est à nous.
            unsafe { DestroyWindow(self.0) };
        }
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSTextField, NSView};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    pub const API: &CStr = CLAP_WINDOW_API_COCOA;

    pub struct View(Retained<NSTextField>);

    fn frame(width: u32, height: u32) -> NSRect {
        NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(width.into(), height.into()),
        )
    }

    impl View {
        /// # Safety
        /// `parent` contient une vue valide de l'hôte.
        pub unsafe fn new(
            _host: *const clap_host,
            parent: &clap_window,
            (width, height): (u32, u32),
        ) -> Option<Self> {
            let main = MainThreadMarker::new()?;
            // SAFETY: garanti par l'appelant.
            let parent = unsafe { parent.specific.cocoa.cast::<NSView>().as_ref() }?;
            let text = NSString::from_str("Fenêtre du plugin d'essai");
            let label = NSTextField::labelWithString(&text, main);
            label.setFrame(frame(width, height));
            parent.addSubview(&label);
            Some(Self(label))
        }

        pub fn resize(&self, width: u32, height: u32) {
            self.0.setFrame(frame(width, height));
        }

        pub fn is_drawn(&self) -> bool {
            self.0.window().is_some_and(|window| window.isVisible())
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            self.0.removeFromSuperview();
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod system {
    use super::*;
    use clap_sys::ext::posix_fd_support::*;
    use std::os::fd::AsRawFd;
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::*;
    use x11rb::rust_connection::RustConnection;

    pub const API: &CStr = CLAP_WINDOW_API_X11;

    /// Fenêtre fille, avec sa propre connexion dont l'hôte surveille le descripteur.
    pub struct View {
        connection: RustConnection,
        window: Window,
        host: *const clap_host,
        drawn: std::cell::Cell<bool>,
    }

    /// # Safety
    /// `host` doit être valide.
    unsafe fn files(host: *const clap_host) -> Option<&'static clap_host_posix_fd_support> {
        // SAFETY: garanti par l'appelant ; l'extension est statique.
        unsafe {
            (*host).get_extension?(host, CLAP_EXT_POSIX_FD_SUPPORT.as_ptr())
                .cast::<clap_host_posix_fd_support>()
                .as_ref()
        }
    }

    impl View {
        /// # Safety
        /// `parent` est une fenêtre valide de l'hôte, valide lui aussi.
        pub unsafe fn new(
            host: *const clap_host,
            parent: &clap_window,
            (width, height): (u32, u32),
        ) -> Option<Self> {
            let (connection, screen) = x11rb::connect(None).ok()?;
            let color = connection.setup().roots[screen].white_pixel;
            let window = connection.generate_id().ok()?;
            let options = CreateWindowAux::new()
                .background_pixel(color)
                .event_mask(EventMask::EXPOSURE);
            // SAFETY: l'hôte annonce une fenêtre X11.
            let parent = unsafe { parent.specific.x11 } as u32;
            let (width, height) = (width as u16, height as u16);
            connection
                .create_window(
                    x11rb::COPY_DEPTH_FROM_PARENT,
                    window,
                    parent,
                    0,
                    0,
                    width,
                    height,
                    0,
                    WindowClass::INPUT_OUTPUT,
                    x11rb::COPY_FROM_PARENT,
                    &options,
                )
                .ok()?
                .check()
                .ok()?;
            connection.map_window(window).ok()?;
            connection.flush().ok()?;
            let file = connection.stream().as_raw_fd();
            // SAFETY: garanti par l'appelant.
            let watched = unsafe {
                files(host)?
                    .register_fd
                    .is_some_and(|register| register(host, file, CLAP_POSIX_FD_READ))
            };
            watched.then_some(Self {
                connection,
                window,
                host,
                drawn: std::cell::Cell::new(false),
            })
        }

        /// L'hôte annonce de quoi lire.
        pub fn read(&self) {
            while let Ok(Some(event)) = self.connection.poll_for_event() {
                if matches!(event, Event::Expose(_)) {
                    self.drawn.set(true);
                }
            }
        }

        pub fn resize(&self, width: u32, height: u32) {
            let options = ConfigureWindowAux::new().width(width).height(height);
            let _ = self.connection.configure_window(self.window, &options);
            let _ = self.connection.flush();
        }

        pub fn is_drawn(&self) -> bool {
            self.drawn.get()
        }
    }

    impl Drop for View {
        fn drop(&mut self) {
            let file = self.connection.stream().as_raw_fd();
            // SAFETY: l'hôte vit plus longtemps que l'interface.
            unsafe {
                if let Some(unregister) = files(self.host).and_then(|files| files.unregister_fd) {
                    unregister(self.host, file);
                }
            }
            let _ = self.connection.destroy_window(self.window);
            let _ = self.connection.flush();
        }
    }

    unsafe extern "C" fn on_file(plugin: *const clap_plugin, _file: i32, _flags: u32) {
        // SAFETY: appelé par l'hôte avec notre plugin.
        let this = unsafe { essai(plugin) };
        this.on_thread(false);
        let view = this.view.borrow();
        this.check(view.is_some());
        if let Some(view) = &*view {
            view.read();
        }
    }

    pub static FILES: clap_plugin_posix_fd_support = clap_plugin_posix_fd_support {
        on_fd: Some(on_file),
    };
}

pub use system::View;

#[cfg(not(any(windows, target_os = "macos")))]
pub use system::FILES;

/// # Safety
/// `host` doit être valide.
unsafe fn timers(host: *const clap_host) -> Option<&'static clap_host_timer_support> {
    // SAFETY: garanti par l'appelant ; l'extension est statique.
    unsafe {
        (*host).get_extension?(host, CLAP_EXT_TIMER_SUPPORT.as_ptr())
            .cast::<clap_host_timer_support>()
            .as_ref()
    }
}

unsafe extern "C" fn supported(
    _plugin: *const clap_plugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    // SAFETY: l'hôte fournit une chaîne valide.
    !floating && unsafe { CStr::from_ptr(api) } == system::API
}

unsafe extern "C" fn create(
    plugin: *const clap_plugin,
    api: *const c_char,
    floating: bool,
) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        this.size.set(SIZE);
        let mut timer = 0;
        let registered = timers(this.host)
            .and_then(|timers| timers.register_timer)
            .is_some_and(|register| register(this.host, PERIOD_MS, &mut timer));
        this.check(registered && this.timer.replace(Some(timer)).is_none());
        supported(plugin, api, floating)
    }
}

unsafe extern "C" fn close(plugin: *const clap_plugin) {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        let stopped = this.timer.take().is_some_and(|timer| {
            timers(this.host)
                .and_then(|timers| timers.unregister_timer)
                .is_some_and(|unregister| unregister(this.host, timer))
        });
        this.check(stopped);
        let view = this.view.take();
        drop(view);
    }
}

unsafe extern "C" fn set_scale(_plugin: *const clap_plugin, _scale: f64) -> bool {
    false
}

unsafe extern "C" fn get_size(
    plugin: *const clap_plugin,
    width: *mut u32,
    height: *mut u32,
) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin et la place du résultat.
    unsafe {
        let size = essai(plugin).size.get();
        width.write(size.0);
        height.write(size.1);
    }
    true
}

unsafe extern "C" fn can_resize(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn set_size(plugin: *const clap_plugin, width: u32, height: u32) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(false);
    this.size.set((width, height));
    if let Some(view) = &*this.view.borrow() {
        view.resize(width, height);
    }
    true
}

unsafe extern "C" fn set_parent(plugin: *const clap_plugin, window: *const clap_window) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin et une fenêtre valide.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        let view = View::new(this.host, &*window, this.size.get());
        let created = view.is_some();
        this.check(this.view.replace(view).is_none());
        created
    }
}

unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe { essai(plugin) }.view.borrow().is_some()
}

unsafe extern "C" fn hide(_plugin: *const clap_plugin) -> bool {
    true
}

unsafe extern "C" fn on_timer(plugin: *const clap_plugin, id: clap_id) {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(false);
    this.check(this.timer.get() == Some(id));
    this.beats.set(this.beats.get() + 1);
}

pub static TIMER: clap_plugin_timer_support = clap_plugin_timer_support {
    on_timer: Some(on_timer),
};

pub static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(supported),
    get_preferred_api: None,
    create: Some(create),
    destroy: Some(close),
    set_scale: Some(set_scale),
    get_size: Some(get_size),
    can_resize: Some(can_resize),
    get_resize_hints: None,
    adjust_size: None,
    set_size: Some(set_size),
    set_parent: Some(set_parent),
    set_transient: None,
    suggest_title: None,
    show: Some(show),
    hide: Some(hide),
};
