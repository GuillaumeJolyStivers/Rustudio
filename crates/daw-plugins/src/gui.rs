//! Interface d'un plugin, sans rien de propre à un système : l'ordre des appels que
//! CLAP impose. Chaque système apporte ensuite sa `PluginWindow`.

use daw_core::tr;
use std::cell::Cell;
use std::ffi::CStr;

use clap_sys::ext::gui::{clap_plugin_gui, clap_window};
use clap_sys::plugin::clap_plugin;

const DEFAULT_SIZE: (u32, u32) = (640, 480);
/// Au-delà, la taille est tenue pour une erreur du plugin.
const MAX_SIDE: u32 = 16_384;

/// Interface créée par le plugin, détruite avec cet objet au plus tard.
pub(crate) struct Gui {
    plugin: *const clap_plugin,
    functions: *const clap_plugin_gui,
    alive: Cell<bool>,
    pub resizable: bool,
}

impl Gui {
    /// `functions` doit être l'extension de `plugin`, qui doit survivre à cet objet.
    pub fn create(
        plugin: *const clap_plugin,
        functions: *const clap_plugin_gui,
        api: &CStr,
    ) -> Result<Self, String> {
        // SAFETY: garanti par l'appelant ; `api` finit par un zéro.
        unsafe {
            let gui = &*functions;
            if !gui
                .is_api_supported
                .is_some_and(|supported| supported(plugin, api.as_ptr(), false))
            {
                return Err(tr!(
                    "ce plugin n'a pas de fenêtre pour ce système",
                    "this plugin has no window for this system"
                )
                .to_owned());
            }
            if !gui
                .create
                .is_some_and(|create| create(plugin, api.as_ptr(), false))
            {
                return Err(tr!(
                    "le plugin n'a pas pu créer sa fenêtre",
                    "the plugin could not create its window"
                )
                .to_owned());
            }
            Ok(Self {
                plugin,
                functions,
                alive: Cell::new(true),
                resizable: gui.can_resize.is_some_and(|can| can(plugin)),
            })
        }
    }

    fn functions(&self) -> &clap_plugin_gui {
        // SAFETY: l'extension vit autant que le plugin.
        unsafe { &*self.functions }
    }

    /// Pixels par point. Sans objet sous macOS, où tout se compte en points.
    #[cfg(not(target_os = "macos"))]
    pub fn set_scale(&self, scale: f64) {
        if let Some(set_scale) = self.functions().set_scale {
            // SAFETY: l'interface existe et n'est pas encore affichée.
            unsafe { set_scale(self.plugin, scale) };
        }
    }

    pub fn size(&self) -> (u32, u32) {
        let (mut width, mut height) = DEFAULT_SIZE;
        // SAFETY: l'interface existe ; le plugin écrit dans deux variables à nous.
        let known = self
            .functions()
            .get_size
            .is_some_and(|get| unsafe { get(self.plugin, &mut width, &mut height) });
        if known && width > 0 && height > 0 {
            (width.min(MAX_SIDE), height.min(MAX_SIDE))
        } else {
            DEFAULT_SIZE
        }
    }

    /// Place l'interface dans notre fenêtre, puis l'affiche.
    pub fn attach(&self, parent: &clap_window) -> Result<(), String> {
        let functions = self.functions();
        // SAFETY: l'interface existe, et `parent` désigne une fenêtre qui lui survit.
        unsafe {
            if !functions
                .set_parent
                .is_some_and(|set_parent| set_parent(self.plugin, parent))
            {
                return Err(tr!(
                    "le plugin n'a pas pu s'afficher",
                    "the plugin could not be shown"
                )
                .to_owned());
            }
            if let Some(show) = functions.show {
                show(self.plugin);
            }
        }
        Ok(())
    }

    /// L'utilisateur a changé la taille de la fenêtre.
    pub fn follow(&self, mut width: u32, mut height: u32) {
        if !self.alive.get() {
            return;
        }
        let functions = self.functions();
        // SAFETY: l'interface existe.
        unsafe {
            if let Some(adjust) = functions.adjust_size {
                adjust(self.plugin, &mut width, &mut height);
            }
            if let Some(set_size) = functions.set_size {
                set_size(self.plugin, width, height);
            }
        }
    }

    /// Détruit l'interface, avant la fenêtre qui la contient.
    pub fn close(&self) {
        if !self.alive.replace(false) {
            return;
        }
        let functions = self.functions();
        // SAFETY: l'interface existe encore, le plugin aussi.
        unsafe {
            if let Some(hide) = functions.hide {
                hide(self.plugin);
            }
            if let Some(destroy) = functions.destroy {
                destroy(self.plugin);
            }
        }
    }
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.close();
    }
}
