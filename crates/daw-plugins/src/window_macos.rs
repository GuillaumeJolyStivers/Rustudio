//! Fenêtre macOS qui accueille l'interface d'un plugin. La boucle d'événements de
//! Rustudio, sur le même thread, la fait vivre.

use daw_core::tr;
use std::cell::Cell;

use clap_sys::ext::gui::{CLAP_WINDOW_API_COCOA, clap_plugin_gui, clap_window, clap_window_handle};
use clap_sys::plugin::clap_plugin;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBackingStoreType, NSFloatingWindowLevel, NSView, NSWindow, NSWindowDelegate,
    NSWindowStyleMask,
};
use objc2_foundation::{
    NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};

use crate::gui::Gui;

define_class!(
    // SAFETY: `NSObject` n'impose rien à ses sous-classes, et `Delegate` n'a pas de
    // `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "RustudioPluginWindowDelegate"]
    // La fenêtre a été fermée.
    #[ivars = Cell<bool>]
    struct Delegate;

    // SAFETY: `NSObjectProtocol` n'impose rien.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: la signature est celle du protocole.
    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.ivars().set(true);
        }
    }
);

impl Delegate {
    fn new(main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(Cell::new(false));
        // SAFETY: `init` de `NSObject` a cette signature.
        unsafe { msg_send![super(this), init] }
    }
}

pub(crate) struct PluginWindow {
    gui: Gui,
    window: Retained<NSWindow>,
    view: Retained<NSView>,
    /// La fenêtre ne le retient pas.
    delegate: Retained<Delegate>,
    /// Taille connue du plugin, en points.
    size: Cell<(u32, u32)>,
}

fn cocoa_size((width, height): (u32, u32)) -> NSSize {
    NSSize::new(width.into(), height.into())
}

impl PluginWindow {
    /// `gui` doit être l'extension de `plugin`, qui doit survivre à la fenêtre.
    pub fn open(
        plugin: *const clap_plugin,
        gui: *const clap_plugin_gui,
        title: &str,
    ) -> Result<Self, String> {
        let main = MainThreadMarker::new().ok_or(tr!(
            "fenêtre demandée hors du thread principal",
            "window requested outside the main thread"
        ))?;
        let gui = Gui::create(plugin, gui, CLAP_WINDOW_API_COCOA)?;
        let size = gui.size();
        let mut style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
        if gui.resizable {
            style |= NSWindowStyleMask::Resizable;
        }
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), cocoa_size(size));
        // SAFETY: arguments valides ; la fenêtre n'est libérée que par nous, ce que dit
        // `setReleasedWhenClosed`.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main),
                frame,
                style,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(&NSString::from_str(title));
        // Au-dessus de Rustudio, mais pas des autres applications.
        window.setLevel(NSFloatingWindowLevel);
        window.setHidesOnDeactivate(true);
        window.center();
        let delegate = Delegate::new(main);
        window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        let view = window
            .contentView()
            .ok_or(tr!("macOS a refusé la fenêtre", "macOS refused the window"))?;
        let this = Self {
            gui,
            window,
            view,
            delegate,
            size: Cell::new(size),
        };
        let parent = clap_window {
            api: CLAP_WINDOW_API_COCOA.as_ptr(),
            specific: clap_window_handle {
                cocoa: Retained::as_ptr(&this.view).cast_mut().cast(),
            },
        };
        this.gui.attach(&parent)?;
        this.window.makeKeyAndOrderFront(None);
        Ok(this)
    }

    /// Relève ce qui est arrivé à la fenêtre. À appeler à chaque image.
    pub fn poll(&self) {
        let current = self.view.frame().size;
        let current = (current.width.round() as u32, current.height.round() as u32);
        if self.size.replace(current) != current && self.gui.resizable && !self.is_closed() {
            self.gui.follow(current.0, current.1);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.delegate.ivars().get()
    }

    /// La taille est relevée sans arrêt.
    pub const NEEDS_POLLING: bool = true;

    pub fn focus(&self) {
        self.window.makeKeyAndOrderFront(None);
    }

    /// Donne à l'intérieur de la fenêtre la taille voulue par le plugin.
    pub fn resize(&self, width: u32, height: u32) {
        let size = (width.clamp(1, 16_384), height.clamp(1, 16_384));
        // Le plugin connaît déjà cette taille.
        self.size.set(size);
        self.window.setContentSize(cocoa_size(size));
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        self.gui.close();
        self.window.setDelegate(None);
        self.window.close();
    }
}
