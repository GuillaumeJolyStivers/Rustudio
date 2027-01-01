//! Fenêtre X11 qui accueille l'interface d'un plugin. Sous Wayland, elle passe par
//! XWayland : les plugins CLAP ne savent s'intégrer que dans une fenêtre X11.
//!
//! Elle a sa propre connexion au serveur, relevée à chaque image par `poll`.

use daw_core::{tr, trf};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

use clap_sys::ext::gui::{CLAP_WINDOW_API_X11, clap_plugin_gui, clap_window, clap_window_handle};
use clap_sys::plugin::clap_plugin;
use x11rb::connection::Connection;
use x11rb::properties::WmSizeHints;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _, CreateWindowAux,
    EventMask, PropMode, StackMode, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::gui::Gui;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_ACTIVE_WINDOW,
        _NET_WM_NAME,
        _NET_WM_PID,
    }
}

pub(crate) struct PluginWindow {
    gui: Gui,
    connection: RustConnection,
    atoms: Atoms,
    root: Window,
    window: Window,
    /// Taille connue du plugin.
    size: Cell<(u32, u32)>,
    closed: Cell<bool>,
}

/// Numéro de fenêtre qui n'a pas servi récemment. Le serveur rend à une nouvelle connexion
/// les numéros de la précédente : un gestionnaire de fenêtres en retard appliquerait à la
/// fenêtre rouverte la fermeture de l'ancienne.
fn fresh_id(connection: &RustConnection) -> Result<Window, x11rb::errors::ReplyOrIdError> {
    static OPENED: AtomicU32 = AtomicU32::new(0);
    let opened = OPENED.fetch_add(1, Ordering::Relaxed);
    // Le numéro du processus éloigne aussi de la session d'avant.
    for _ in 0..(std::process::id() % 1_000 + opened % 1_000) {
        connection.generate_id()?;
    }
    connection.generate_id()
}

fn refused(error: impl std::fmt::Display) -> String {
    trf!(
        "fenêtre refusée par le serveur X11 ({error})",
        "window refused by the X11 server ({error})"
    )
}

impl PluginWindow {
    /// `gui` doit être l'extension de `plugin`, qui doit survivre à la fenêtre.
    pub fn open(
        plugin: *const clap_plugin,
        gui: *const clap_plugin_gui,
        title: &str,
    ) -> Result<Self, String> {
        let (connection, screen) = x11rb::connect(None).map_err(|_| {
            tr!(
                "aucun affichage X11 : sous Wayland, les plugins ont besoin de XWayland",
                "no X11 display: under Wayland, plugins need XWayland"
            )
            .to_owned()
        })?;
        let screen = &connection.setup().roots[screen];
        let (root, background) = (screen.root, screen.black_pixel);
        let atoms = Atoms::new(&connection).map_err(refused)?;
        let atoms = atoms.reply().map_err(refused)?;
        let window = fresh_id(&connection).map_err(refused)?;

        let gui = Gui::create(plugin, gui, CLAP_WINDOW_API_X11)?;
        gui.set_scale(scale(&connection));
        let size = gui.size();
        // En cas d'échec, la connexion se ferme et emporte la fenêtre, une fois
        // l'interface détruite : les champs sont libérés dans l'ordre.
        let this = Self {
            gui,
            connection,
            atoms,
            root,
            window,
            size: Cell::new(size),
            closed: Cell::new(false),
        };
        this.create(title, background).map_err(refused)?;
        let parent = clap_window {
            api: CLAP_WINDOW_API_X11.as_ptr(),
            specific: clap_window_handle { x11: window.into() },
        };
        this.gui.attach(&parent)?;
        this.connection.map_window(window).map_err(refused)?;
        this.connection.flush().map_err(refused)?;
        Ok(this)
    }

    fn create(&self, title: &str, background: u32) -> Result<(), x11rb::errors::ReplyError> {
        let (connection, atoms) = (&self.connection, &self.atoms);
        let (width, height) = self.size.get();
        let options = CreateWindowAux::new()
            .background_pixel(background)
            .event_mask(EventMask::STRUCTURE_NOTIFY);
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                self.window,
                self.root,
                0,
                0,
                width as u16,
                height as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &options,
            )?
            .check()?;
        let owner = self.owner();
        let window = self.window;
        connection.change_property32(
            PropMode::REPLACE,
            window,
            atoms.WM_PROTOCOLS,
            AtomEnum::ATOM,
            &[atoms.WM_DELETE_WINDOW],
        )?;
        for (name, kind) in [
            (atoms._NET_WM_NAME, atoms.UTF8_STRING),
            (AtomEnum::WM_NAME.into(), atoms.UTF8_STRING),
        ] {
            connection.change_property8(PropMode::REPLACE, window, name, kind, title.as_bytes())?;
        }
        connection.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_CLASS,
            AtomEnum::STRING,
            b"rustudio\0Rustudio\0",
        )?;
        connection.change_property32(
            PropMode::REPLACE,
            window,
            atoms._NET_WM_PID,
            AtomEnum::CARDINAL,
            &[std::process::id()],
        )?;
        if let Some(owner) = owner {
            // Reste au-dessus de la fenêtre de Rustudio.
            connection.change_property32(
                PropMode::REPLACE,
                window,
                AtomEnum::WM_TRANSIENT_FOR,
                AtomEnum::WINDOW,
                &[owner],
            )?;
        }
        self.fix_size()?;
        // Le plugin a sa propre connexion : la fenêtre doit déjà exister pour elle.
        connection.sync()
    }

    /// Fenêtre active, si elle est à nous : celle où l'on vient de cliquer.
    fn owner(&self) -> Option<Window> {
        let read = |window, property| {
            let request =
                self.connection
                    .get_property(false, window, property, AtomEnum::ANY, 0, 1);
            request.ok()?.reply().ok()?.value32()?.next()
        };
        let active = read(self.root, self.atoms._NET_ACTIVE_WINDOW).filter(|id| *id != 0)?;
        (read(active, self.atoms._NET_WM_PID)? == std::process::id()).then_some(active)
    }

    /// Une interface de taille fixe interdit au gestionnaire de fenêtres d'en changer.
    fn fix_size(&self) -> Result<(), x11rb::errors::ConnectionError> {
        if !self.gui.resizable {
            let (width, height) = self.size.get();
            let size = Some((width as i32, height as i32));
            let hints = WmSizeHints {
                min_size: size,
                max_size: size,
                ..WmSizeHints::default()
            };
            hints.set_normal_hints(&self.connection, self.window)?;
        }
        Ok(())
    }

    /// Relève ce qui est arrivé à la fenêtre. À appeler à chaque image.
    pub fn poll(&self) {
        let mut size = None;
        loop {
            match self.connection.poll_for_event() {
                Ok(Some(Event::ConfigureNotify(event))) if event.window == self.window => {
                    size = Some((u32::from(event.width), u32::from(event.height)));
                }
                Ok(Some(Event::ClientMessage(event)))
                    if event.data.as_data32()[0] == self.atoms.WM_DELETE_WINDOW =>
                {
                    self.closed.set(true);
                }
                Ok(Some(Event::DestroyNotify(event))) if event.window == self.window => {
                    self.closed.set(true);
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => {
                    // Serveur parti.
                    self.closed.set(true);
                    break;
                }
            }
        }
        if let Some((width, height)) = size
            && self.size.replace((width, height)) != (width, height)
            && self.gui.resizable
            && !self.closed.get()
        {
            self.gui.follow(width, height);
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.get()
    }

    /// Une fenêtre que rien ne réveille : elle est relevée sans arrêt.
    pub const NEEDS_POLLING: bool = true;

    pub fn focus(&self) {
        let options = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        // 2 : demande faite par l'utilisateur.
        let request = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_ACTIVE_WINDOW,
            [2, x11rb::CURRENT_TIME, 0, 0, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        // Un échec laisse la fenêtre où elle est ; `poll` verra un serveur parti.
        let _ = self.connection.map_window(self.window);
        let _ = self.connection.configure_window(self.window, &options);
        let _ = self.connection.send_event(false, self.root, mask, request);
        let _ = self.connection.flush();
    }

    /// Donne à l'intérieur de la fenêtre la taille voulue par le plugin.
    pub fn resize(&self, width: u32, height: u32) {
        let (width, height) = (width.clamp(1, 16_384), height.clamp(1, 16_384));
        // Le plugin connaît déjà cette taille.
        self.size.set((width, height));
        let options = ConfigureWindowAux::new().width(width).height(height);
        let _ = self.fix_size();
        let _ = self.connection.configure_window(self.window, &options);
        let _ = self.connection.flush();
    }
}

impl Drop for PluginWindow {
    fn drop(&mut self) {
        self.gui.close();
        let _ = self.connection.destroy_window(self.window);
        let _ = self.connection.flush();
    }
}

/// Échelle de l'affichage, d'après la résolution choisie pour les textes.
fn scale(connection: &RustConnection) -> f64 {
    x11rb::resource_manager::new_from_default(connection)
        .ok()
        .and_then(|database| database.get_value::<f64>("Xft.dpi", "").ok().flatten())
        .filter(|dpi| (48.0..=960.0).contains(dpi))
        .map_or(1.0, |dpi| dpi / 96.0)
}
