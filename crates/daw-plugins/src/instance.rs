//! Moitié « interface » d'un plugin : création, réglages, état et fenêtre. Ne
//! quitte jamais le thread de l'interface.

use daw_core::{tr, trf};
use std::ffi::{CStr, CString, c_void};
use std::ptr::null;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clap_sys::ext::audio_ports::{
    CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, clap_plugin_audio_ports,
};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_plugin_gui};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_plugin_latency};
use clap_sys::ext::note_ports::{
    CLAP_EXT_NOTE_PORTS, CLAP_NOTE_DIALECT_CLAP, CLAP_NOTE_DIALECT_MIDI, clap_plugin_note_ports,
};
use clap_sys::ext::params::*;
use clap_sys::ext::preset_load::{
    CLAP_EXT_PRESET_LOAD, CLAP_EXT_PRESET_LOAD_COMPAT, clap_plugin_preset_load,
};
use clap_sys::ext::render::{CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, clap_plugin_render};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_plugin_state};
use clap_sys::ext::timer_support::{CLAP_EXT_TIMER_SUPPORT, clap_plugin_timer_support};
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use clap_sys::stream::{clap_istream, clap_ostream};
use daw_core::{MAX_BLOCK, MAX_PLUGIN_LATENCY};
use rtrb::{Producer, RingBuffer};

use crate::crash::Watch;
use crate::events::FASTEST;
use crate::host::{Host, Waker};
use crate::library::{Loaded, text};
use crate::presets::{Preset, Target};
use crate::processor::{Layout, Processor, input_events, output_events, param_event};
use crate::state::PluginState;
use crate::window::PluginWindow;

const PARAM_QUEUE: usize = 1024;
/// Le temps qu'un réglage envoyé au thread audio revienne.
const EDIT_DELAY: Duration = Duration::from_millis(250);
/// Au-delà, un port est tenu pour une erreur du plugin.
const MAX_CHANNELS: u32 = 64;

/// Réglage d'un plugin, pour une liste générique.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub id: u32,
    pub name: String,
    pub module: String,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub value: f64,
    /// Valeur écrite par le plugin, avec son unité.
    pub text: String,
    pub stepped: bool,
    pub read_only: bool,
}

pub(crate) struct Instance {
    plugin: *const clap_plugin,
    pub host: Arc<Host>,
    /// Libérée après le plugin.
    _library: Rc<Loaded>,
    params: *const clap_plugin_params,
    state: *const clap_plugin_state,
    gui: *const clap_plugin_gui,
    /// Taux d'échantillonnage, une fois activé.
    active: Option<u32>,
    queue: Option<Producer<(clap_id, f64)>>,
    edited: Option<(clap_id, f64, Instant)>,
    preset_load: *const clap_plugin_preset_load,
    /// Noms des sorties en plus de la principale.
    extra_outputs: Vec<String>,
    window: Option<PluginWindow>,
}

impl Instance {
    pub fn create(library: &Rc<Loaded>, id: &str, waker: Waker) -> Result<Self, String> {
        let watch = Watch::of(&library.key(id));
        let _attempt = watch.attempt();
        let host = Host::new(waker, watch);
        let id = CString::new(id).map_err(|error| error.to_string())?;
        // SAFETY: la fabrique est valide tant que `library` existe, et `host` vit
        // au moins aussi longtemps que le plugin (voir `Drop`).
        unsafe {
            let factory = library.factory();
            let plugin = (*factory)
                .create_plugin
                .map_or(null(), |create| create(factory, host.raw(), id.as_ptr()));
            if plugin.is_null() {
                return Err(tr!("absent de ce fichier", "missing from this file").to_owned());
            }
            let mut this = Self {
                plugin,
                host,
                _library: Rc::clone(library),
                params: null(),
                state: null(),
                gui: null(),
                active: None,
                queue: None,
                edited: None,
                preset_load: null(),
                extra_outputs: Vec::new(),
                window: None,
            };
            // En cas d'échec, `Drop` détruit le plugin, comme CLAP le demande.
            if !(*plugin).init.is_some_and(|init| init(plugin)) {
                return Err(tr!("initialisation refusée", "initialisation refused").to_owned());
            }
            this.params = this.extension(CLAP_EXT_PARAMS);
            this.state = this.extension(CLAP_EXT_STATE);
            this.gui = this.extension(CLAP_EXT_GUI);
            this.preset_load = this.extension(CLAP_EXT_PRESET_LOAD);
            if this.preset_load.is_null() {
                this.preset_load = this.extension(CLAP_EXT_PRESET_LOAD_COMPAT);
            }
            Ok(this)
        }
    }

    fn extension<T>(&self, id: &CStr) -> *const T {
        // SAFETY: le plugin est initialisé.
        unsafe {
            (*self.plugin)
                .get_extension
                .map_or(null(), |get| get(self.plugin, id.as_ptr()))
                .cast()
        }
    }

    /// Canaux et nom de chaque port, et rang du port principal.
    fn ports(&self, is_input: bool) -> (Vec<(u32, String)>, Option<usize>) {
        let extension: *const clap_plugin_audio_ports = self.extension(CLAP_EXT_AUDIO_PORTS);
        if extension.is_null() {
            return (Vec::new(), None);
        }
        let mut counts = Vec::new();
        let mut main = None;
        // SAFETY: extension fournie par le plugin ; `info` est rempli s'il
        // renvoie vrai.
        unsafe {
            let count = (*extension).count.map_or(0, |f| f(self.plugin, is_input));
            for index in 0..count {
                let mut info = std::mem::zeroed();
                let known = (*extension)
                    .get
                    .is_some_and(|get| get(self.plugin, index, is_input, &mut info));
                if known && info.flags & CLAP_AUDIO_PORT_IS_MAIN != 0 {
                    main.get_or_insert(index as usize);
                }
                let name = text(info.name.as_ptr()).filter(|_| known);
                counts.push((
                    if known { info.channel_count } else { 0 },
                    name.unwrap_or_else(|| trf!("Sortie {}", "Output {}"; index + 1)),
                ));
            }
        }
        let main = main.or((!counts.is_empty()).then_some(0));
        (counts, main)
    }

    /// Façons de recevoir des notes : CLAP, puis MIDI. Les deux si le plugin ne dit
    /// rien.
    fn dialects(&self) -> (bool, bool) {
        let extension: *const clap_plugin_note_ports = self.extension(CLAP_EXT_NOTE_PORTS);
        if extension.is_null() {
            return (true, true);
        }
        // SAFETY: comme pour `ports`.
        unsafe {
            let mut info = std::mem::zeroed();
            let known = (*extension)
                .get
                .is_some_and(|get| get(self.plugin, 0, true, &mut info));
            let accepts = |dialect| !known || info.supported_dialects & dialect != 0;
            (
                accepts(CLAP_NOTE_DIALECT_CLAP),
                accepts(CLAP_NOTE_DIALECT_MIDI),
            )
        }
    }

    /// Prépare le traitement et renvoie sa moitié audio. À n'appeler que si
    /// l'ancienne a été rendue.
    pub fn processor(&mut self, sample_rate: u32, instrument: bool) -> Result<Processor, String> {
        assert!(!self.in_use());
        let _attempt = self.host.watch.attempt();
        if self.active != Some(sample_rate) {
            self.deactivate();
            // SAFETY: le plugin est initialisé et inactif.
            let active = unsafe {
                (*self.plugin).activate.is_some_and(|activate| {
                    activate(self.plugin, sample_rate.into(), 1, MAX_BLOCK as u32)
                })
            };
            if !active {
                return Err(tr!("activation refusée", "activation refused").to_owned());
            }
            self.active = Some(sample_rate);
            // Annoncer sa latence pendant l'activation est normal : elle est lue plus
            // bas.
            self.host.restart.store(false, Ordering::Release);
        }
        let (inputs, main_input) = self.ports(true);
        let (outputs, main_output) = self.ports(false);
        let has_sound = |ports: &[(u32, String)], main: Option<usize>| {
            main.is_some_and(|main| ports[main].0 > 0)
                && ports.iter().all(|(count, _)| *count <= MAX_CHANNELS)
        };
        if !has_sound(&outputs, main_output) {
            return Err(tr!("aucune sortie audio", "no audio output").to_owned());
        }
        if !instrument && !has_sound(&inputs, main_input) {
            return Err(tr!("aucune entrée audio", "no audio input").to_owned());
        }
        let latency = self.latency();
        if latency > MAX_PLUGIN_LATENCY {
            return Err(trf!(
                "retard trop grand ({latency} échantillons)",
                "delay too long ({latency} samples)"
            ));
        }
        let (clap, midi) = self.dialects();
        let counts = |ports: &[(u32, String)]| ports.iter().map(|(count, _)| *count).collect();
        let others = outputs.iter().enumerate();
        let others = others.filter(|(index, _)| Some(*index) != main_output);
        self.extra_outputs = others.map(|(_, (_, name))| name.clone()).collect();
        let layout = Layout {
            inputs: counts(&inputs),
            main_input,
            outputs: counts(&outputs),
            main_output,
            // Les notes CLAP portent un identifiant, que le MIDI n'a pas ; les
            // molettes, elles, sont plus souvent comprises en MIDI.
            midi_notes: midi && !clap,
            midi_controls: midi,
            latency,
            sample_rate,
        };
        let (sender, receiver) = RingBuffer::new(PARAM_QUEUE);
        self.queue = Some(sender);
        let host = Arc::clone(&self.host);
        Ok(Processor::new(self.plugin, host, layout, receiver))
    }

    fn latency(&self) -> usize {
        let extension: *const clap_plugin_latency = self.extension(CLAP_EXT_LATENCY);
        if extension.is_null() {
            return 0;
        }
        // SAFETY: extension fournie par le plugin, qui est activé.
        unsafe { (*extension).get.map_or(0, |get| get(self.plugin) as usize) }
    }

    pub fn in_use(&self) -> bool {
        self.host.in_use.load(Ordering::Acquire)
    }

    pub fn deactivate(&mut self) {
        let _running = self.host.watch.enter();
        if self.active.take().is_some() {
            // SAFETY: actif, et sa moitié audio a été rendue.
            unsafe {
                if let Some(deactivate) = (*self.plugin).deactivate {
                    deactivate(self.plugin);
                }
            }
        }
    }

    /// Prévient le plugin que le rendu n'est pas en temps réel.
    pub fn set_offline(&self) {
        let _running = self.host.watch.enter();
        let extension: *const clap_plugin_render = self.extension(CLAP_EXT_RENDER);
        if !extension.is_null() {
            // SAFETY: extension fournie par le plugin.
            unsafe {
                if let Some(set) = (*extension).set {
                    set(self.plugin, CLAP_RENDER_OFFLINE);
                }
            }
        }
    }

    /// Répond aux demandes du plugin. À appeler à chaque image.
    pub fn pump(&mut self) {
        let _running = self.host.watch.enter();
        if self.host.callback.swap(false, Ordering::AcqRel) {
            // SAFETY: nous sommes sur le thread de l'interface.
            unsafe {
                if let Some(call) = (*self.plugin).on_main_thread {
                    call(self.plugin);
                }
            }
        }
        // En service, les réglages passent avec le son.
        if self.host.flush.swap(false, Ordering::AcqRel) && !self.in_use() {
            self.flush(Vec::new());
        }
        self.serve_events();
        if let Some(window) = &self.window {
            window.poll();
            let size = self.host.gui_size.swap(0, Ordering::AcqRel);
            if size != 0 {
                window.resize((size >> 32) as u32, size as u32);
            }
            if window.is_closed() || self.host.gui_closed.swap(false, Ordering::AcqRel) {
                self.window = None;
            }
        }
    }

    /// Appelle le plugin pour ses minuteries échues et ses fichiers prêts.
    fn serve_events(&self) {
        let due = self.host.registered().due(Instant::now());
        if !due.is_empty() {
            let timers: *const clap_plugin_timer_support = self.extension(CLAP_EXT_TIMER_SUPPORT);
            // SAFETY: extension fournie par le plugin, ou pointeur nul.
            let call = unsafe { timers.as_ref() }.and_then(|timers| timers.on_timer);
            for id in due {
                // Une minuterie a pu en arrêter une autre.
                if let Some(call) = call
                    && self.host.registered().has_timer(id)
                {
                    // SAFETY: nous sommes sur le thread de l'interface.
                    unsafe { call(self.plugin, id) };
                }
            }
        }
        #[cfg(unix)]
        {
            use clap_sys::ext::posix_fd_support::*;
            let ready = self.host.registered().ready();
            if !ready.is_empty() {
                let files: *const clap_plugin_posix_fd_support =
                    self.extension(CLAP_EXT_POSIX_FD_SUPPORT);
                // SAFETY: extension fournie par le plugin, ou pointeur nul.
                let call = unsafe { files.as_ref() }.and_then(|files| files.on_fd);
                for (file, flags) in ready {
                    if let Some(call) = call
                        && self.host.registered().has_file(file)
                    {
                        // SAFETY: nous sommes sur le thread de l'interface.
                        unsafe { call(self.plugin, file, flags) };
                    }
                }
            }
        }
    }

    /// Temps avant que [`Self::pump`] ait à faire, si le plugin a besoin d'être réveillé.
    pub fn wait(&self) -> Option<Duration> {
        let window = (self.window.is_some() && PluginWindow::NEEDS_POLLING).then_some(FASTEST);
        let events = self.host.registered().wait(Instant::now());
        window.into_iter().chain(events).min()
    }

    pub fn extra_outputs(&self) -> &[String] {
        &self.extra_outputs
    }

    pub fn has_presets(&self) -> bool {
        !self.preset_load.is_null()
    }

    pub fn load_preset(&mut self, preset: &Preset) -> Result<(), String> {
        if self.preset_load.is_null() {
            return Err(tr!(
                "ce plugin ne charge pas de préréglage",
                "this plugin does not load presets"
            )
            .to_owned());
        }
        let target = Target::new(preset)?;
        self.edited = None;
        self.host.take_preset_error();
        let _attempt = self.host.watch.attempt();
        // SAFETY: extension fournie par le plugin ; les textes vivent pendant l'appel.
        let loaded = unsafe {
            (*self.preset_load).from_location.is_some_and(|load| {
                load(self.plugin, target.kind, target.file(), target.load_key())
            })
        };
        if loaded {
            return Ok(());
        }
        let reason = self.host.take_preset_error();
        Err(reason.unwrap_or_else(|| tr!("préréglage refusé", "preset refused").to_owned()))
    }

    fn flush(&mut self, events: Vec<crate::processor::Event>) {
        if self.params.is_null() {
            return;
        }
        let _running = self.host.watch.enter();
        let input = input_events(&events);
        let output = output_events(&self.host);
        let flush = || {
            // SAFETY: extension fournie par le plugin ; les listes vivent pendant
            // l'appel, et aucun traitement n'est en cours.
            unsafe {
                if let Some(flush) = (*self.params).flush {
                    flush(self.plugin, &input, &output);
                }
            }
        };
        // Actif, `flush` appartient au thread audio, dont nous tenons le rôle.
        if self.active.is_some() {
            self.host.on_audio_thread(flush);
        } else {
            flush();
        }
    }

    pub fn save(&self) -> Option<PluginState> {
        unsafe extern "C" fn write(
            stream: *const clap_ostream,
            buffer: *const c_void,
            size: u64,
        ) -> i64 {
            // SAFETY: `ctx` vise le vecteur ci-dessous ; le plugin fournit `size`
            // octets.
            unsafe {
                let bytes = std::slice::from_raw_parts(buffer.cast::<u8>(), size as usize);
                (*(*stream).ctx.cast::<Vec<u8>>()).extend_from_slice(bytes);
            }
            size as i64
        }
        if self.state.is_null() {
            return None;
        }
        let _running = self.host.watch.enter();
        let mut bytes = Vec::<u8>::new();
        let stream = clap_ostream {
            ctx: (&raw mut bytes).cast(),
            write: Some(write),
        };
        // SAFETY: extension fournie par le plugin.
        let saved = unsafe {
            (*self.state)
                .save
                .is_some_and(|save| save(self.plugin, &stream))
        };
        saved.then(|| PluginState::new(bytes))
    }

    /// Renvoie faux si le plugin refuse cet état.
    pub fn load(&mut self, state: &PluginState) -> bool {
        unsafe extern "C" fn read(
            stream: *const clap_istream,
            buffer: *mut c_void,
            size: u64,
        ) -> i64 {
            // SAFETY: `ctx` vise la tranche ci-dessous ; le plugin offre `size`
            // octets.
            unsafe {
                let rest = &mut *(*stream).ctx.cast::<&[u8]>();
                let count = rest.len().min(size as usize);
                buffer
                    .cast::<u8>()
                    .copy_from_nonoverlapping(rest.as_ptr(), count);
                *rest = &rest[count..];
                count as i64
            }
        }
        if self.state.is_null() {
            return false;
        }
        self.edited = None;
        let _attempt = self.host.watch.attempt();
        let mut rest = state.bytes();
        let stream = clap_istream {
            ctx: (&raw mut rest).cast(),
            read: Some(read),
        };
        // SAFETY: extension fournie par le plugin.
        unsafe {
            (*self.state)
                .load
                .is_some_and(|load| load(self.plugin, &stream))
        }
    }

    pub fn parameter_count(&self) -> usize {
        if self.params.is_null() {
            return 0;
        }
        let _running = self.host.watch.enter();
        // SAFETY: extension fournie par le plugin.
        unsafe {
            (*self.params)
                .count
                .map_or(0, |count| count(self.plugin) as usize)
        }
    }

    /// `None` si le plugin cache ce réglage.
    pub fn parameter(&self, index: usize) -> Option<Parameter> {
        if self.params.is_null() {
            return None;
        }
        let _running = self.host.watch.enter();
        // SAFETY: extension fournie par le plugin ; les structures sont remplies
        // s'il renvoie vrai, et les textes finissent par un zéro.
        unsafe {
            let functions = &*self.params;
            let mut info: clap_param_info = std::mem::zeroed();
            if !functions.get_info?(self.plugin, index as u32, &mut info)
                || info.flags & CLAP_PARAM_IS_HIDDEN != 0
            {
                return None;
            }
            let mut value = info.default_value;
            functions.get_value?(self.plugin, info.id, &mut value);
            if let Some((id, edited, when)) = self.edited
                && id == info.id
                && when.elapsed() < EDIT_DELAY
            {
                value = edited;
            }
            let mut buffer = [0; 256];
            let written = functions.value_to_text.is_some_and(|convert| {
                let capacity = buffer.len() as u32;
                convert(self.plugin, info.id, value, buffer.as_mut_ptr(), capacity)
            });
            let shown = written.then(|| text(buffer.as_ptr())).flatten();
            Some(Parameter {
                id: info.id,
                name: text(info.name.as_ptr()).unwrap_or_default(),
                module: text(info.module.as_ptr()).unwrap_or_default(),
                min: info.min_value,
                max: info.max_value,
                default: info.default_value,
                value,
                text: shown.unwrap_or_else(|| format!("{value:.2}")),
                stepped: info.flags & CLAP_PARAM_IS_STEPPED != 0,
                read_only: info.flags & CLAP_PARAM_IS_READONLY != 0,
            })
        }
    }

    pub fn set_parameter(&mut self, id: u32, value: f64) {
        self.edited = Some((id, value, Instant::now()));
        if !self.in_use() {
            self.flush(vec![param_event(id, value)]);
        } else if let Some(queue) = &mut self.queue {
            // File pleine : le prochain geste enverra une valeur plus récente.
            let _ = queue.push((id, value));
        }
    }

    pub fn has_window(&self) -> bool {
        !self.gui.is_null()
    }

    pub fn is_window_open(&self) -> bool {
        self.window.is_some()
    }

    pub fn close_window(&mut self) {
        let _running = self.host.watch.enter();
        self.window = None;
    }

    pub fn open_window(&mut self, title: &str) -> Result<(), String> {
        if let Some(window) = &self.window {
            window.focus();
            return Ok(());
        }
        let _attempt = self.host.watch.attempt();
        self.host.gui_closed.store(false, Ordering::Relaxed);
        self.host.gui_size.store(0, Ordering::Relaxed);
        self.window = Some(PluginWindow::open(self.plugin, self.gui, title)?);
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.close_window();
        if self.in_use() {
            // Le thread audio s'en sert encore : mieux vaut une fuite qu'un accès à
            // un objet détruit.
            std::mem::forget(Arc::clone(&self.host));
            std::mem::forget(Rc::clone(&self._library));
            return;
        }
        self.deactivate();
        let _running = self.host.watch.enter();
        // SAFETY: dernier appel, sur le thread de l'interface.
        unsafe {
            if let Some(destroy) = (*self.plugin).destroy {
                destroy(self.plugin);
            }
        }
    }
}
