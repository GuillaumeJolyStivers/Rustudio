//! Moitié audio d'un plugin. Tout est alloué à la création.

use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use daw_core::{MAX_BLOCK, NoteEvent, PlayState, Plugin};
use rtrb::Consumer;

use crate::host::Host;

/// Réglages transmis par bloc ; le reste attend le suivant.
const PARAMS_PER_BLOCK: usize = 64;
const EVENT_CAPACITY: usize = 512;
const BEATS_PER_BAR: f64 = 4.0;

#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) union Event {
    header: clap_event_header,
    note: clap_event_note,
    midi: clap_event_midi,
    param: clap_event_param_value,
}

fn header<T>(time: u32, type_: u16) -> clap_event_header {
    clap_event_header {
        size: size_of::<T>() as u32,
        time,
        space_id: CLAP_CORE_EVENT_SPACE_ID,
        type_,
        flags: 0,
    }
}

pub(crate) fn param_event(id: clap_id, value: f64) -> Event {
    Event {
        param: clap_event_param_value {
            header: header::<clap_event_param_value>(0, CLAP_EVENT_PARAM_VALUE),
            param_id: id,
            cookie: null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value,
        },
    }
}

fn note_event(note: &NoteEvent, midi: bool) -> Event {
    if midi {
        let (status, velocity) = match note.velocity {
            Some(velocity) => (0x90, (velocity * 127.0).round().clamp(1.0, 127.0) as u8),
            None => (0x80, 0),
        };
        return Event {
            midi: clap_event_midi {
                header: header::<clap_event_midi>(note.time, CLAP_EVENT_MIDI),
                port_index: 0,
                data: [status, note.pitch, velocity],
            },
        };
    }
    let type_ = match note.velocity {
        Some(_) => CLAP_EVENT_NOTE_ON,
        None => CLAP_EVENT_NOTE_OFF,
    };
    Event {
        note: clap_event_note {
            header: header::<clap_event_note>(note.time, type_),
            note_id: note.id,
            port_index: 0,
            channel: 0,
            key: i16::from(note.pitch),
            velocity: f64::from(note.velocity.unwrap_or(0.0)),
        },
    }
}

/// Listes d'événements vues par le plugin.
pub(crate) fn input_events(events: &Vec<Event>) -> clap_input_events {
    unsafe extern "C" fn size(list: *const clap_input_events) -> u32 {
        // SAFETY: `ctx` vise le vecteur, emprunté pendant l'appel au plugin.
        unsafe { (*(*list).ctx.cast::<Vec<Event>>()).len() as u32 }
    }
    unsafe extern "C" fn get(
        list: *const clap_input_events,
        index: u32,
    ) -> *const clap_event_header {
        // SAFETY: comme ci-dessus ; tout événement commence par son en-tête.
        unsafe {
            let events = &*(*list).ctx.cast::<Vec<Event>>();
            events
                .get(index as usize)
                .map_or(std::ptr::null(), |event| std::ptr::from_ref(event).cast())
        }
    }
    clap_input_events {
        ctx: std::ptr::from_ref(events).cast_mut().cast(),
        size: Some(size),
        get: Some(get),
    }
}

/// Un réglage changé par le plugin marque seulement l'état comme modifié.
pub(crate) fn output_events(host: &Host) -> clap_output_events {
    unsafe extern "C" fn push(
        list: *const clap_output_events,
        event: *const clap_event_header,
    ) -> bool {
        // SAFETY: `ctx` vise l'hôte, qui survit à l'appel ; l'événement est valide.
        unsafe {
            if (*event).space_id == CLAP_CORE_EVENT_SPACE_ID
                && matches!(
                    (*event).type_,
                    CLAP_EVENT_PARAM_VALUE | CLAP_EVENT_PARAM_GESTURE_END
                )
            {
                (*(*list).ctx.cast::<Host>())
                    .dirty
                    .store(true, Ordering::Release);
            }
        }
        true
    }
    clap_output_events {
        ctx: std::ptr::from_ref(host).cast_mut().cast(),
        try_push: Some(push),
    }
}

/// Tampons de tous les ports d'un côté. Seul le port principal porte du son.
struct Ports {
    /// Début des échantillons, `MAX_BLOCK` par canal. Alloué par un `Box<[f32]>`.
    samples: *mut [f32],
    /// Un pointeur par canal ; visé par `buffers`.
    _channels: Box<[*mut f32]>,
    buffers: Vec<clap_audio_buffer>,
    /// Canaux du port principal, dans `samples`.
    main: Option<(usize, usize)>,
}

impl Ports {
    /// `counts` : canaux de chaque port ; `main` : rang du port principal.
    fn new(counts: &[u32], main: Option<usize>) -> Self {
        let total: usize = counts.iter().map(|count| *count as usize).sum();
        let samples = Box::into_raw(vec![0.0_f32; total * MAX_BLOCK].into_boxed_slice());
        // SAFETY: `index * MAX_BLOCK` reste dans l'allocation.
        let mut channels: Box<[*mut f32]> = (0..total)
            .map(|index| unsafe { samples.cast::<f32>().add(index * MAX_BLOCK) })
            .collect();
        let pointers = channels.as_mut_ptr();
        let mut first = 0;
        let mut found = None;
        let mut buffers = Vec::with_capacity(counts.len());
        for (index, count) in counts.iter().enumerate() {
            if main == Some(index) && *count > 0 {
                found = Some((first, *count as usize));
            }
            buffers.push(clap_audio_buffer {
                // SAFETY: `first` ne dépasse pas la fin du tableau.
                data32: unsafe { pointers.add(first) },
                data64: null_mut(),
                channel_count: *count,
                latency: 0,
                constant_mask: 0,
            });
            first += *count as usize;
        }
        Self {
            samples,
            _channels: channels,
            buffers,
            main: found,
        }
    }

    fn clear(&mut self) {
        // SAFETY: allocation à nous seuls hors des appels au plugin.
        unsafe { (*self.samples).fill(0.0) };
    }

    fn channel(&mut self, index: usize) -> &mut [f32] {
        // SAFETY: comme ci-dessus ; l'emprunt de `self` évite deux accès à la fois.
        unsafe { &mut (&mut *self.samples)[index * MAX_BLOCK..][..MAX_BLOCK] }
    }
}

impl Drop for Ports {
    fn drop(&mut self) {
        // SAFETY: vient de `Box::into_raw`, libéré une seule fois.
        drop(unsafe { Box::from_raw(self.samples) });
    }
}

/// Description fixe d'un plugin activé.
pub(crate) struct Layout {
    pub inputs: Vec<u32>,
    pub main_input: Option<usize>,
    pub outputs: Vec<u32>,
    pub main_output: Option<usize>,
    /// Le plugin ne comprend les notes qu'en MIDI.
    pub midi: bool,
    pub latency: usize,
    pub sample_rate: u32,
}

pub(crate) struct Processor {
    plugin: *const clap_plugin,
    host: Arc<Host>,
    layout: Layout,
    inputs: Ports,
    outputs: Ports,
    events: Vec<Event>,
    params: Consumer<(clap_id, f64)>,
    steady_time: i64,
    started: bool,
    /// Refus de démarrer : le son passe sans changement.
    failed: bool,
}

// SAFETY: CLAP permet d'appeler `process` depuis n'importe quel thread, un seul à la
// fois, ce que `&mut self` garantit. Les tampons n'appartiennent qu'à cet objet.
unsafe impl Send for Processor {}

impl Processor {
    /// `plugin` doit être activé, et le rester tant que `host.in_use` est vrai.
    pub fn new(
        plugin: *const clap_plugin,
        host: Arc<Host>,
        layout: Layout,
        params: Consumer<(clap_id, f64)>,
    ) -> Self {
        host.in_use.store(true, Ordering::Release);
        Self {
            plugin,
            host,
            inputs: Ports::new(&layout.inputs, layout.main_input),
            outputs: Ports::new(&layout.outputs, layout.main_output),
            layout,
            events: Vec::with_capacity(EVENT_CAPACITY),
            params,
            steady_time: 0,
            started: false,
            failed: false,
        }
    }

    fn start(&mut self) {
        self.started = true;
        // SAFETY: le plugin est activé et nous tenons le rôle du thread audio.
        let started = unsafe {
            (*self.plugin)
                .start_processing
                .is_none_or(|start| start(self.plugin))
        };
        self.failed = !started;
    }

    fn fill_inputs(&mut self, left: &[f32], right: &[f32]) {
        self.inputs.clear();
        let frames = left.len();
        match self.inputs.main {
            Some((first, 1)) => {
                let mono = self.inputs.channel(first).iter_mut();
                for (mono, (left, right)) in mono.zip(left.iter().zip(right)) {
                    *mono = (left + right) * 0.5;
                }
            }
            Some((first, _)) => {
                self.inputs.channel(first)[..frames].copy_from_slice(left);
                self.inputs.channel(first + 1)[..frames].copy_from_slice(right);
            }
            None => {}
        }
    }

    fn read_outputs(&mut self, left: &mut [f32], right: &mut [f32]) {
        let frames = left.len();
        let Some((first, count)) = self.outputs.main else {
            return;
        };
        left.copy_from_slice(&self.outputs.channel(first)[..frames]);
        let second = if count > 1 { first + 1 } else { first };
        right.copy_from_slice(&self.outputs.channel(second)[..frames]);
        // Un nombre invalide resterait dans la mémoire des effets suivants.
        for sample in left.iter_mut().chain(right) {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
    }

    fn run(&mut self, state: &PlayState, notes: &[NoteEvent], left: &mut [f32], right: &mut [f32]) {
        if !self.started {
            self.start();
        }
        if self.failed {
            return;
        }
        self.events.clear();
        for _ in 0..PARAMS_PER_BLOCK {
            let Ok((id, value)) = self.params.pop() else {
                break;
            };
            self.events.push(param_event(id, value));
        }
        let room = EVENT_CAPACITY - self.events.len();
        let midi = self.layout.midi;
        let notes = notes.iter().take(room);
        self.events.extend(notes.map(|note| note_event(note, midi)));

        self.fill_inputs(left, right);
        self.outputs.clear();
        let transport = transport(state, self.layout.sample_rate);
        let in_events = input_events(&self.events);
        let out_events = output_events(&self.host);
        let process = clap_process {
            steady_time: self.steady_time,
            frames_count: left.len() as u32,
            transport: &transport,
            audio_inputs: self.inputs.buffers.as_ptr(),
            audio_outputs: self.outputs.buffers.as_mut_ptr(),
            audio_inputs_count: self.inputs.buffers.len() as u32,
            audio_outputs_count: self.outputs.buffers.len() as u32,
            in_events: &in_events,
            out_events: &out_events,
        };
        self.steady_time += left.len() as i64;
        // SAFETY: tout ce que `process` désigne vit jusqu'à la fin de l'appel.
        let status = unsafe {
            (*self.plugin)
                .process
                .map_or(CLAP_PROCESS_ERROR, |call| call(self.plugin, &process))
        };
        if status != CLAP_PROCESS_ERROR {
            self.read_outputs(left, right);
        }
    }
}

impl Plugin for Processor {
    fn latency(&self) -> usize {
        self.layout.latency
    }

    fn process(
        &mut self,
        state: &PlayState,
        notes: &[NoteEvent],
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len().min(right.len()).min(MAX_BLOCK);
        if frames > 0 {
            let host = Arc::as_ptr(&self.host);
            // SAFETY: `self.host` garde l'hôte en vie pendant l'appel.
            unsafe { &*host }.on_audio_thread(|| {
                self.run(state, notes, &mut left[..frames], &mut right[..frames])
            });
        }
    }
}

impl Drop for Processor {
    fn drop(&mut self) {
        if self.started && !self.failed {
            // SAFETY: le plugin est encore activé. Le moteur ne s'en sert plus : ce
            // thread tient le rôle du thread audio.
            self.host.on_audio_thread(|| unsafe {
                if let Some(stop) = (*self.plugin).stop_processing {
                    stop(self.plugin);
                }
            });
        }
        self.host.in_use.store(false, Ordering::Release);
    }
}

fn transport(state: &PlayState, sample_rate: u32) -> clap_event_transport {
    let seconds = state.position as f64 / f64::from(sample_rate);
    let beats = seconds * f64::from(state.tempo) / 60.0;
    let bar = (beats / BEATS_PER_BAR).floor();
    let mut flags = CLAP_TRANSPORT_HAS_TEMPO
        | CLAP_TRANSPORT_HAS_BEATS_TIMELINE
        | CLAP_TRANSPORT_HAS_SECONDS_TIMELINE
        | CLAP_TRANSPORT_HAS_TIME_SIGNATURE;
    if state.playing {
        flags |= CLAP_TRANSPORT_IS_PLAYING;
    }
    clap_event_transport {
        header: header::<clap_event_transport>(0, CLAP_EVENT_TRANSPORT),
        flags,
        song_pos_beats: (beats * CLAP_BEATTIME_FACTOR as f64) as i64,
        song_pos_seconds: (seconds * CLAP_SECTIME_FACTOR as f64) as i64,
        tempo: f64::from(state.tempo),
        tempo_inc: 0.0,
        loop_start_beats: 0,
        loop_end_beats: 0,
        loop_start_seconds: 0,
        loop_end_seconds: 0,
        bar_start: (bar * BEATS_PER_BAR * CLAP_BEATTIME_FACTOR as f64) as i64,
        bar_number: bar as i32,
        tsig_num: 4,
        tsig_denom: 4,
    }
}
