//! Trois plugins CLAP minimaux : un instrument, un effet, et le même instrument qui
//! comprend aussi le MIDI. Ils vérifient que
//! l'hôte respecte les règles de CLAP et comptent ses fautes dans un paramètre en
//! lecture seule.

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::*;
use clap_sys::ext::audio_ports::*;
#[cfg(windows)]
use clap_sys::ext::gui::*;
use clap_sys::ext::latency::*;
use clap_sys::ext::note_ports::*;
use clap_sys::ext::params::*;
use clap_sys::ext::state::*;
use clap_sys::ext::thread_check::*;
use clap_sys::factory::plugin_factory::*;
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::process::*;
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::CLAP_VERSION;

const VOICES: usize = 32;
const MAX_LATENCY: usize = 4_096;

const LEVEL: clap_id = 1;
/// Retard ajouté par l'effet, en échantillons.
const DELAY: clap_id = 2;
/// Fautes de l'hôte, en lecture seule.
const FAULTS: clap_id = 99;

#[repr(transparent)]
#[allow(dead_code, reason = "lu à travers un pointeur C")]
struct Text(*const c_char);
// SAFETY: pointe vers une chaîne statique constante.
unsafe impl Sync for Text {}

static SYNTH_FEATURES: [Text; 3] = [
    Text(c"instrument".as_ptr()),
    Text(c"stereo".as_ptr()),
    Text(null()),
];
static GAIN_FEATURES: [Text; 3] = [
    Text(c"audio-effect".as_ptr()),
    Text(c"stereo".as_ptr()),
    Text(null()),
];

const fn descriptor(
    id: &CStr,
    name: &CStr,
    features: &'static [Text; 3],
) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"Rustudio".as_ptr(),
        url: c"".as_ptr(),
        manual_url: c"".as_ptr(),
        support_url: c"".as_ptr(),
        version: c"1.0".as_ptr(),
        description: c"Plugin d'essai".as_ptr(),
        features: features.as_ptr().cast(),
    }
}

/// Rang de l'effet et de l'instrument MIDI parmi les descripteurs.
const GAIN: usize = 1;
const MIDI: usize = 2;

static DESCRIPTORS: [clap_plugin_descriptor; 3] = [
    descriptor(c"rustudio.essai.synthe", c"Synthé d'essai", &SYNTH_FEATURES),
    descriptor(c"rustudio.essai.gain", c"Gain d'essai", &GAIN_FEATURES),
    descriptor(
        c"rustudio.essai.midi",
        c"Synthé MIDI d'essai",
        &SYNTH_FEATURES,
    ),
];

#[derive(Clone, Copy, Default)]
struct Voice {
    active: bool,
    id: i32,
    key: i16,
    phase: f64,
    velocity: f32,
    /// Demi-tons ajoutés à cette note seule.
    tuning: f64,
}

/// Réservé au thread audio.
struct Audio {
    voices: [Voice; VOICES],
    /// Molette de hauteur reçue en MIDI, en demi-tons.
    bend: f64,
    delay: Vec<[f32; 2]>,
    position: usize,
}

struct Essai {
    plugin: clap_plugin,
    host: *const clap_host,
    instrument: bool,
    /// Accepte les messages MIDI.
    midi: bool,
    level: AtomicU64,
    delay: AtomicU32,
    /// Retard annoncé, fixé à l'activation.
    latency: AtomicU32,
    faults: AtomicU32,
    rate: AtomicU32,
    active: AtomicBool,
    processing: AtomicBool,
    /// Le paramètre de retard a changé pendant le traitement.
    restart: AtomicBool,
    audio: UnsafeCell<Audio>,
    #[cfg(windows)]
    window: std::cell::Cell<windows_sys::Win32::Foundation::HWND>,
}

impl Essai {
    /// Compte une faute si `right` est faux.
    fn check(&self, right: bool) {
        if !right {
            self.faults.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn on_thread(&self, audio: bool) {
        // SAFETY: l'hôte reste valide tant que le plugin existe.
        let right = unsafe {
            let extension = (*self.host)
                .get_extension
                .map_or(null(), |get| get(self.host, CLAP_EXT_THREAD_CHECK.as_ptr()))
                .cast::<clap_host_thread_check>();
            if extension.is_null() {
                false
            } else if audio {
                (*extension).is_audio_thread.is_some_and(|f| f(self.host))
            } else {
                (*extension).is_main_thread.is_some_and(|f| f(self.host))
            }
        };
        self.check(right);
    }

    fn level(&self) -> f64 {
        f64::from_bits(self.level.load(Ordering::Relaxed))
    }

    fn set(&self, id: clap_id, value: f64) {
        match id {
            LEVEL => self.level.store(value.to_bits(), Ordering::Relaxed),
            DELAY => {
                let delay = (value as u32).min(MAX_LATENCY as u32);
                if self.delay.swap(delay, Ordering::Relaxed) != delay
                    && self.active.load(Ordering::Relaxed)
                {
                    self.restart.store(true, Ordering::Relaxed);
                    // SAFETY: appels permis depuis tout thread.
                    unsafe {
                        if let Some(request) = (*self.host).request_restart {
                            request(self.host);
                        }
                    }
                }
            }
            _ => self.check(false),
        }
    }

    /// # Safety
    /// `events` doit être une liste valide.
    unsafe fn read_params(&self, events: *const clap_input_events) {
        // SAFETY: garanti par l'appelant.
        unsafe {
            let count = (*events).size.map_or(0, |size| size(events));
            for index in 0..count {
                let Some(get) = (*events).get else { return };
                let header = get(events, index);
                if !header.is_null()
                    && (*header).space_id == CLAP_CORE_EVENT_SPACE_ID
                    && (*header).type_ == CLAP_EVENT_PARAM_VALUE
                {
                    let event = &*header.cast::<clap_event_param_value>();
                    self.set(event.param_id, event.value);
                }
            }
        }
    }
}

/// # Safety
/// `plugin` doit venir de `create`.
unsafe fn essai<'a>(plugin: *const clap_plugin) -> &'a Essai {
    // SAFETY: `plugin_data` pointe vers l'objet jusqu'à `destroy`.
    unsafe { &*(*plugin).plugin_data.cast::<Essai>() }
}

unsafe extern "C" fn init(plugin: *const clap_plugin) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe { essai(plugin) }.on_thread(false);
    true
}

unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    // SAFETY: dernier appel ; l'objet vient de `Box::into_raw`.
    unsafe {
        essai(plugin).on_thread(false);
        assert!(
            !essai(plugin).active.load(Ordering::Relaxed),
            "détruit avant d'être désactivé"
        );
        drop(Box::from_raw((*plugin).plugin_data.cast::<Essai>()));
    }
}

unsafe extern "C" fn activate(plugin: *const clap_plugin, rate: f64, min: u32, max: u32) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(false);
    this.check(!this.active.swap(true, Ordering::Relaxed) && min >= 1 && min <= max);
    this.rate.store(rate as u32, Ordering::Relaxed);
    let delay = this.delay.load(Ordering::Relaxed);
    this.latency.store(delay, Ordering::Relaxed);
    this.restart.store(false, Ordering::Relaxed);
    // SAFETY: inactif, aucun traitement n'est en cours.
    let audio = unsafe { &mut *this.audio.get() };
    audio.voices = Default::default();
    audio.bend = 0.0;
    audio.delay = vec![[0.0; 2]; delay as usize];
    audio.position = 0;
    true
}

unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(false);
    this.check(
        this.active.swap(false, Ordering::Relaxed) && !this.processing.load(Ordering::Relaxed),
    );
}

unsafe extern "C" fn start_processing(plugin: *const clap_plugin) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(true);
    this.check(this.active.load(Ordering::Relaxed));
    this.check(!this.processing.swap(true, Ordering::Relaxed));
    true
}

unsafe extern "C" fn stop_processing(plugin: *const clap_plugin) {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let this = unsafe { essai(plugin) };
    this.on_thread(true);
    this.check(this.processing.swap(false, Ordering::Relaxed));
}

unsafe extern "C" fn reset(_plugin: *const clap_plugin) {}

unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin) {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe { essai(plugin) }.on_thread(false);
}

impl Audio {
    fn note(&mut self, event: &clap_event_note, on: bool) -> bool {
        if on {
            let Some(voice) = self.voices.iter_mut().find(|voice| !voice.active) else {
                return true;
            };
            *voice = Voice {
                active: true,
                id: event.note_id,
                key: event.key,
                phase: 0.0,
                velocity: event.velocity as f32,
                tuning: 0.0,
            };
            return true;
        }
        let mut voices = self.voices.iter_mut();
        let found = voices.find(|v| v.active && v.id == event.note_id && v.key == event.key);
        found.map(|voice| voice.active = false).is_some()
    }

    /// Faux si l'événement vise une note qui ne sonne pas.
    fn expression(&mut self, event: &clap_event_note_expression) -> bool {
        if event.expression_id != CLAP_NOTE_EXPRESSION_TUNING {
            return true;
        }
        let all = event.note_id == -1 && event.key == -1;
        let mut found = all;
        for voice in self.voices.iter_mut().filter(|voice| voice.active) {
            if all || (voice.id == event.note_id && voice.key == event.key) {
                voice.tuning = event.value;
                found = true;
            }
        }
        found
    }

    /// Faux si le message est malformé.
    fn midi(&mut self, [status, first, second]: [u8; 3]) -> bool {
        if status == 0xe0 {
            let bend = f64::from(u16::from(second) << 7 | u16::from(first));
            self.bend = (bend - 8_192.0) / 8_192.0 * 2.0;
        }
        matches!(status, 0xb0 | 0xe0) && first < 128 && second < 128
    }
}

unsafe extern "C" fn process(
    plugin: *const clap_plugin,
    process: *const clap_process,
) -> clap_process_status {
    // SAFETY: l'hôte fournit des tampons et des listes valides pour cet appel, et
    // un seul thread traite à la fois.
    unsafe {
        let this = essai(plugin);
        this.on_thread(true);
        this.check(this.processing.load(Ordering::Relaxed));
        let process = &*process;
        let audio = &mut *this.audio.get();
        let frames = process.frames_count as usize;
        let expected_inputs = u32::from(!this.instrument);
        this.check(
            process.audio_inputs_count == expected_inputs && process.audio_outputs_count == 1,
        );
        this.read_params(process.in_events);
        let output = &*process.audio_outputs;
        let left = std::slice::from_raw_parts_mut(*output.data32, frames);
        let right = std::slice::from_raw_parts_mut(*output.data32.add(1), frames);

        if !this.instrument {
            let input = &*process.audio_inputs;
            let in_left = std::slice::from_raw_parts(*input.data32, frames);
            let in_right = std::slice::from_raw_parts(*input.data32.add(1), frames);
            let level = this.level() as f32;
            for index in 0..frames {
                let mut sample = [in_left[index] * level, in_right[index] * level];
                if !audio.delay.is_empty() {
                    std::mem::swap(&mut sample, &mut audio.delay[audio.position]);
                    audio.position = (audio.position + 1) % audio.delay.len();
                }
                [left[index], right[index]] = sample;
            }
            return CLAP_PROCESS_CONTINUE_IF_NOT_QUIET;
        }

        let events = process.in_events;
        let count = (*events).size.map_or(0, |size| size(events));
        let mut next = 0;
        let mut last = 0;
        let rate = f64::from(this.rate.load(Ordering::Relaxed));
        let level = this.level() as f32 * 0.25;
        for index in 0..frames {
            while next < count {
                let Some(get) = (*events).get else { break };
                let header = &*get(events, next);
                if header.time as usize > index {
                    break;
                }
                this.check(header.time >= last && (header.time as usize) < frames);
                last = header.time;
                next += 1;
                if matches!(header.type_, CLAP_EVENT_NOTE_ON | CLAP_EVENT_NOTE_OFF) {
                    let event = &*std::ptr::from_ref(header).cast::<clap_event_note>();
                    this.check(audio.note(event, header.type_ == CLAP_EVENT_NOTE_ON));
                } else if header.type_ == CLAP_EVENT_NOTE_EXPRESSION {
                    let event = &*std::ptr::from_ref(header).cast::<clap_event_note_expression>();
                    this.check(!this.midi && audio.expression(event));
                } else if header.type_ == CLAP_EVENT_MIDI {
                    let event = &*std::ptr::from_ref(header).cast::<clap_event_midi>();
                    this.check(this.midi && audio.midi(event.data));
                }
            }
            let bend = audio.bend;
            let mut sample = 0.0;
            for voice in audio.voices.iter_mut().filter(|voice| voice.active) {
                // Un cosinus : la note s'entend dès son premier échantillon.
                sample += (voice.phase * std::f64::consts::TAU).cos() as f32 * voice.velocity;
                let pitch = f64::from(voice.key) + voice.tuning + bend;
                let hz = 440.0 * ((pitch - 69.0) / 12.0).exp2();
                voice.phase = (voice.phase + hz / rate).fract();
            }
            [left[index], right[index]] = [sample * level; 2];
        }
        this.check(next == count);
        CLAP_PROCESS_CONTINUE
    }
}

fn write_text<const N: usize>(target: &mut [c_char; N], text: &str) {
    target.fill(0);
    for (target, byte) in target[..N - 1].iter_mut().zip(text.bytes()) {
        *target = byte as c_char;
    }
}

unsafe extern "C" fn port_count(plugin: *const clap_plugin, is_input: bool) -> u32 {
    // SAFETY: appelé par l'hôte avec notre plugin.
    let instrument = unsafe { essai(plugin) }.instrument;
    u32::from(!(is_input && instrument))
}

unsafe extern "C" fn port_get(
    _plugin: *const clap_plugin,
    index: u32,
    _is_input: bool,
    info: *mut clap_audio_port_info,
) -> bool {
    if index != 0 {
        return false;
    }
    let mut port = clap_audio_port_info {
        id: 0,
        name: [0; _],
        flags: CLAP_AUDIO_PORT_IS_MAIN,
        channel_count: 2,
        port_type: CLAP_PORT_STEREO.as_ptr(),
        in_place_pair: clap_sys::id::CLAP_INVALID_ID,
    };
    write_text(&mut port.name, "Principal");
    // SAFETY: l'hôte fournit la place.
    unsafe { info.write(port) };
    true
}

unsafe extern "C" fn note_port_count(plugin: *const clap_plugin, is_input: bool) -> u32 {
    // SAFETY: appelé par l'hôte avec notre plugin.
    u32::from(is_input && unsafe { essai(plugin) }.instrument)
}

unsafe extern "C" fn note_port_get(
    plugin: *const clap_plugin,
    index: u32,
    _is_input: bool,
    info: *mut clap_note_port_info,
) -> bool {
    if index != 0 {
        return false;
    }
    // SAFETY: appelé par l'hôte avec notre plugin.
    let midi = unsafe { essai(plugin) }.midi;
    let mut port = clap_note_port_info {
        id: 0,
        supported_dialects: CLAP_NOTE_DIALECT_CLAP | if midi { CLAP_NOTE_DIALECT_MIDI } else { 0 },
        preferred_dialect: CLAP_NOTE_DIALECT_CLAP,
        name: [0; _],
    };
    write_text(&mut port.name, "Notes");
    // SAFETY: l'hôte fournit la place.
    unsafe { info.write(port) };
    true
}

unsafe extern "C" fn latency_get(plugin: *const clap_plugin) -> u32 {
    // SAFETY: appelé par l'hôte avec notre plugin.
    unsafe { essai(plugin) }.latency.load(Ordering::Relaxed)
}

unsafe extern "C" fn param_count(_plugin: *const clap_plugin) -> u32 {
    3
}

unsafe extern "C" fn param_info(
    _plugin: *const clap_plugin,
    index: u32,
    info: *mut clap_param_info,
) -> bool {
    let (id, name, flags, max, default) = match index {
        0 => (LEVEL, "Niveau", CLAP_PARAM_IS_AUTOMATABLE, 2.0, 1.0),
        1 => (
            DELAY,
            "Retard",
            CLAP_PARAM_IS_STEPPED,
            MAX_LATENCY as f64,
            0.0,
        ),
        2 => (
            FAULTS,
            "Fautes de l'hôte",
            CLAP_PARAM_IS_STEPPED | CLAP_PARAM_IS_READONLY,
            1.0e6,
            0.0,
        ),
        _ => return false,
    };
    let mut param = clap_param_info {
        id,
        flags,
        cookie: null_mut(),
        name: [0; _],
        module: [0; _],
        min_value: 0.0,
        max_value: max,
        default_value: default,
    };
    write_text(&mut param.name, name);
    // SAFETY: l'hôte fournit la place.
    unsafe { info.write(param) };
    true
}

unsafe extern "C" fn param_value(plugin: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin et la place du résultat.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        out.write(match id {
            LEVEL => this.level(),
            DELAY => f64::from(this.delay.load(Ordering::Relaxed)),
            FAULTS => f64::from(this.faults.load(Ordering::Relaxed)),
            _ => return false,
        });
    }
    true
}

unsafe extern "C" fn param_text(
    _plugin: *const clap_plugin,
    id: clap_id,
    value: f64,
    out: *mut c_char,
    capacity: u32,
) -> bool {
    let text = match id {
        LEVEL => format!("{:.0} %", value * 100.0),
        DELAY => format!("{value:.0} éch."),
        _ => format!("{value:.0}"),
    };
    let Some(room) = (capacity as usize).checked_sub(1) else {
        return false;
    };
    let length = text.len().min(room);
    // SAFETY: l'hôte annonce `capacity` octets.
    unsafe {
        out.copy_from_nonoverlapping(text.as_ptr().cast(), length);
        out.add(length).write(0);
    }
    true
}

unsafe extern "C" fn param_flush(
    plugin: *const clap_plugin,
    input: *const clap_input_events,
    _output: *const clap_output_events,
) {
    // SAFETY: appelé par l'hôte avec notre plugin et une liste valide.
    unsafe {
        let this = essai(plugin);
        this.on_thread(this.active.load(Ordering::Relaxed));
        this.read_params(input);
    }
}

unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    // SAFETY: appelé par l'hôte avec notre plugin et un flux valide.
    unsafe {
        let this = essai(plugin);
        this.on_thread(false);
        let delay = this.delay.load(Ordering::Relaxed);
        let text = format!("{} {delay}", this.level());
        let mut rest = text.as_bytes();
        while !rest.is_empty() {
            let Some(write) = (*stream).write else {
                return false;
            };
            let written = write(stream, rest.as_ptr().cast(), rest.len() as u64);
            if written <= 0 {
                return false;
            }
            rest = &rest[written as usize..];
        }
    }
    true
}

unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    let mut bytes = Vec::new();
    // SAFETY: appelé par l'hôte avec notre plugin et un flux valide.
    unsafe {
        essai(plugin).on_thread(false);
        loop {
            let mut buffer = [0_u8; 7];
            let Some(read) = (*stream).read else {
                return false;
            };
            match read(stream, buffer.as_mut_ptr().cast(), buffer.len() as u64) {
                0 => break,
                count @ 1.. => bytes.extend_from_slice(&buffer[..count as usize]),
                _ => return false,
            }
        }
        let Some((level, delay)) = std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.split_once(' '))
            .and_then(|(level, delay)| Some((level.parse().ok()?, delay.parse().ok()?)))
        else {
            return false;
        };
        let this = essai(plugin);
        this.set(LEVEL, level);
        this.set(DELAY, delay);
    }
    true
}

#[cfg(windows)]
mod gui {
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WIDTH: u32 = 320;
    const HEIGHT: u32 = 120;

    unsafe extern "C" fn supported(
        _plugin: *const clap_plugin,
        api: *const c_char,
        floating: bool,
    ) -> bool {
        // SAFETY: l'hôte fournit une chaîne valide.
        !floating && unsafe { CStr::from_ptr(api) } == CLAP_WINDOW_API_WIN32
    }

    unsafe extern "C" fn create(
        plugin: *const clap_plugin,
        api: *const c_char,
        floating: bool,
    ) -> bool {
        // SAFETY: appelé par l'hôte avec notre plugin.
        unsafe {
            essai(plugin).on_thread(false);
            supported(plugin, api, floating)
        }
    }

    unsafe extern "C" fn close(plugin: *const clap_plugin) {
        // SAFETY: appelé par l'hôte avec notre plugin.
        unsafe {
            let window = essai(plugin).window.replace(null_mut());
            if !window.is_null() {
                DestroyWindow(window);
            }
        }
    }

    unsafe extern "C" fn set_scale(_plugin: *const clap_plugin, _scale: f64) -> bool {
        false
    }

    unsafe extern "C" fn get_size(
        _plugin: *const clap_plugin,
        width: *mut u32,
        height: *mut u32,
    ) -> bool {
        // SAFETY: l'hôte fournit la place.
        unsafe {
            width.write(WIDTH);
            height.write(HEIGHT);
        }
        true
    }

    unsafe extern "C" fn can_resize(_plugin: *const clap_plugin) -> bool {
        false
    }

    unsafe extern "C" fn set_parent(
        plugin: *const clap_plugin,
        window: *const clap_window,
    ) -> bool {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let text: Vec<u16> = "Fenêtre du plugin d'essai\0".encode_utf16().collect();
        // SAFETY: le parent est une fenêtre valide fournie par l'hôte.
        unsafe {
            let child = CreateWindowExW(
                0,
                class.as_ptr(),
                text.as_ptr(),
                WS_CHILD | WS_VISIBLE,
                0,
                0,
                WIDTH as i32,
                HEIGHT as i32,
                (*window).specific.win32,
                null_mut(),
                null_mut(),
                null(),
            );
            essai(plugin).window.set(child);
            !child.is_null()
        }
    }

    unsafe extern "C" fn show(plugin: *const clap_plugin) -> bool {
        // SAFETY: appelé par l'hôte avec notre plugin.
        !unsafe { essai(plugin) }.window.get().is_null()
    }

    unsafe extern "C" fn hide(_plugin: *const clap_plugin) -> bool {
        true
    }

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
        set_size: None,
        set_parent: Some(set_parent),
        set_transient: None,
        suggest_title: None,
        show: Some(show),
        hide: Some(hide),
    };
}

static AUDIO_PORTS: clap_plugin_audio_ports = clap_plugin_audio_ports {
    count: Some(port_count),
    get: Some(port_get),
};
static NOTE_PORTS: clap_plugin_note_ports = clap_plugin_note_ports {
    count: Some(note_port_count),
    get: Some(note_port_get),
};
static LATENCY: clap_plugin_latency = clap_plugin_latency {
    get: Some(latency_get),
};
static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(param_count),
    get_info: Some(param_info),
    get_value: Some(param_value),
    value_to_text: Some(param_text),
    text_to_value: None,
    flush: Some(param_flush),
};
static STATE: clap_plugin_state = clap_plugin_state {
    save: Some(state_save),
    load: Some(state_load),
};

unsafe extern "C" fn get_extension(plugin: *const clap_plugin, id: *const c_char) -> *const c_void {
    // SAFETY: l'hôte fournit une chaîne valide et notre plugin.
    let (id, instrument) = unsafe { (CStr::from_ptr(id), essai(plugin).instrument) };
    #[cfg(windows)]
    if id == CLAP_EXT_GUI && !instrument {
        return (&raw const gui::GUI).cast();
    }
    if id == CLAP_EXT_AUDIO_PORTS {
        (&raw const AUDIO_PORTS).cast()
    } else if id == CLAP_EXT_NOTE_PORTS && instrument {
        (&raw const NOTE_PORTS).cast()
    } else if id == CLAP_EXT_LATENCY {
        (&raw const LATENCY).cast()
    } else if id == CLAP_EXT_PARAMS {
        (&raw const PARAMS).cast()
    } else if id == CLAP_EXT_STATE {
        (&raw const STATE).cast()
    } else {
        null()
    }
}

unsafe extern "C" fn factory_count(_factory: *const clap_plugin_factory) -> u32 {
    DESCRIPTORS.len() as u32
}

unsafe extern "C" fn factory_descriptor(
    _factory: *const clap_plugin_factory,
    index: u32,
) -> *const clap_plugin_descriptor {
    DESCRIPTORS
        .get(index as usize)
        .map_or(null(), std::ptr::from_ref)
}

unsafe extern "C" fn factory_create(
    _factory: *const clap_plugin_factory,
    host: *const clap_host,
    id: *const c_char,
) -> *const clap_plugin {
    // SAFETY: l'hôte fournit une chaîne valide ; les descripteurs sont statiques.
    let found = DESCRIPTORS
        .iter()
        .position(|known| unsafe { CStr::from_ptr(known.id) == CStr::from_ptr(id) });
    let Some(index) = found else {
        return null();
    };
    let this = Box::into_raw(Box::new(Essai {
        plugin: clap_plugin {
            desc: &DESCRIPTORS[index],
            plugin_data: null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        host,
        instrument: index != GAIN,
        midi: index == MIDI,
        level: AtomicU64::new(1.0_f64.to_bits()),
        delay: AtomicU32::new(0),
        latency: AtomicU32::new(0),
        faults: AtomicU32::new(0),
        rate: AtomicU32::new(48_000),
        active: AtomicBool::new(false),
        processing: AtomicBool::new(false),
        restart: AtomicBool::new(false),
        audio: UnsafeCell::new(Audio {
            voices: Default::default(),
            bend: 0.0,
            delay: Vec::new(),
            position: 0,
        }),
        #[cfg(windows)]
        window: std::cell::Cell::new(null_mut()),
    }));
    // SAFETY: `this` vient d'être alloué et n'est pas encore partagé.
    unsafe {
        (*this).plugin.plugin_data = this.cast();
        &raw const (*this).plugin
    }
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};

unsafe extern "C" fn entry_init(_path: *const c_char) -> bool {
    true
}

unsafe extern "C" fn entry_deinit() {}

unsafe extern "C" fn entry_factory(id: *const c_char) -> *const c_void {
    // SAFETY: l'hôte fournit une chaîne valide.
    if unsafe { CStr::from_ptr(id) } == CLAP_PLUGIN_FACTORY_ID {
        (&raw const FACTORY).cast()
    } else {
        null()
    }
}

// SAFETY: nom imposé par CLAP, unique dans cette bibliothèque.
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(entry_init),
    deinit: Some(entry_deinit),
    get_factory: Some(entry_factory),
};
