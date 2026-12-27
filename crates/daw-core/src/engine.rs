use std::fmt;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::dsp::{DenormalGuard, Smoother, sanitize};
use crate::meter::{MeterFrame, MeterTap};
use crate::metronome::Metronome;
use crate::playlist::Playlist;
use crate::streaming::Streamer;
use crate::track::{GAIN_SMOOTHING_SECONDS, Track};
use crate::transport::{DEFAULT_TEMPO, LoopSeam, Transport};

/// Nombre de pistes du moteur, toutes pré-allouées.
pub const MAX_TRACKS: usize = 16;

/// Granularité interne : les commandes sont prises en compte à chaque sous-bloc,
/// même si le pilote demande de grands tampons.
pub(crate) const INTERNAL_BLOCK: usize = 128;
/// Plus courte boucle acceptée : au plus deux tours par sous-bloc.
pub const MIN_LOOP_FRAMES: u64 = INTERNAL_BLOCK as u64;
const COMMAND_CAPACITY: usize = 256;
const GARBAGE_CAPACITY: usize = 64;
const METER_CAPACITY: usize = 64;
const METER_RATE_HZ: usize = 120;
const FADE_SECONDS: f32 = 0.005;
/// Avance exigée du disque avant un départ, en fraction de seconde : sans elle, la
/// lecture pourrait démarrer puis s'interrompre aussitôt.
const HEAD_START_DIVISOR: usize = 4;

/// Ordres discrets, transmis dans l'ordre par la file SPSC.
#[derive(Debug)]
pub enum Command {
    Play,
    Pause,
    Seek(u64),
    SetTempo(f32),
    /// Région répétée, en échantillons. Ignorée sous [`MIN_LOOP_FRAMES`]. La
    /// lecture y entre par le début ou le milieu, jamais par la fin.
    SetLoop(Option<Range<u64>>),
    /// Pendant un enregistrement, la lecture ignore la boucle et continue après
    /// la fin du contenu.
    SetRecording(bool),
    /// Remplace tout le contenu d'une piste.
    SetPlaylist {
        track: usize,
        playlist: Option<Arc<Playlist>>,
    },
    SetTrackGain {
        track: usize,
        gain: f32,
    },
    SetTrackPan {
        track: usize,
        pan: f32,
    },
    SetTrackMute {
        track: usize,
        muted: bool,
    },
    /// Tant qu'une piste est en solo, les pistes sans solo sont muettes.
    SetTrackSolo {
        track: usize,
        soloed: bool,
    },
}

impl Command {
    /// Vrai si l'exécuter pendant que le son sort produirait un clic.
    fn breaks_continuity(&self) -> bool {
        matches!(self, Command::Seek(_) | Command::SetPlaylist { .. })
    }
}

/// Valeurs « dernier écrit gagne », où l'historique n'a pas d'intérêt.
///
/// `Relaxed` suffit : chaque atomique est indépendant et ne protège aucune autre
/// donnée. Les objets partagés passent par les files, qui synchronisent.
pub(crate) struct Shared {
    // UI -> audio
    master_gain: AtomicU32,
    metronome: AtomicBool,
    // audio -> UI
    pub(crate) playing: AtomicBool,
    pub(crate) playhead: AtomicU64,
    end: AtomicU64,
    tempo: AtomicU32,
    disk_waits: AtomicU32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportSnapshot {
    pub playing: bool,
    pub playhead: u64,
    /// Fin du contenu ou de la boucle ; 0 : rien à lire.
    pub end: u64,
    pub tempo: f32,
}

/// La file de commandes est saturée : le thread audio ne tourne probablement plus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandQueueFull;

impl fmt::Display for CommandQueueFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("le moteur audio ne répond plus (file de commandes pleine)")
    }
}

impl std::error::Error for CommandQueueFull {}

pub fn create_engine(sample_rate: u32) -> (EngineHandle, AudioProcessor) {
    let fade_frames = (sample_rate as f32 * FADE_SECONDS) as usize;
    build(
        sample_rate,
        fade_frames,
        sample_rate as usize / HEAD_START_DIVISOR,
    )
}

pub(crate) fn build(
    sample_rate: u32,
    fade_frames: usize,
    head_start: usize,
) -> (EngineHandle, AudioProcessor) {
    let (command_tx, command_rx) = RingBuffer::new(COMMAND_CAPACITY);
    let (garbage_tx, garbage_rx) = RingBuffer::new(GARBAGE_CAPACITY);
    let (meter_tx, meter_rx) = RingBuffer::new(METER_CAPACITY);
    let shared = Arc::new(Shared {
        master_gain: AtomicU32::new(1.0_f32.to_bits()),
        metronome: AtomicBool::new(false),
        playing: AtomicBool::new(false),
        playhead: AtomicU64::new(0),
        end: AtomicU64::new(0),
        tempo: AtomicU32::new(DEFAULT_TEMPO.to_bits()),
        disk_waits: AtomicU32::new(0),
    });
    let rate = sample_rate as f32;

    let handle = EngineHandle {
        sample_rate,
        commands: command_tx,
        garbage: garbage_rx,
        meters: meter_rx,
        shared: Arc::clone(&shared),
        streamer: Streamer::new(),
    };
    let processor = AudioProcessor {
        commands: command_rx,
        garbage: garbage_tx,
        shared,
        transport: Transport::new(fade_frames),
        tracks: std::array::from_fn(|_| Track::new(rate)),
        content_end: 0,
        head_start,
        lacking: false,
        master_gain: Smoother::new(1.0, GAIN_SMOOTHING_SECONDS, rate),
        metronome: Metronome::new(sample_rate),
        meter: MeterTap::new(meter_tx, sample_rate as usize / METER_RATE_HZ),
    };
    (handle, processor)
}

/// Moitié contrôle du moteur, à garder sur le thread UI.
pub struct EngineHandle {
    sample_rate: u32,
    commands: Producer<Command>,
    garbage: Consumer<Arc<Playlist>>,
    meters: Consumer<MeterFrame>,
    shared: Arc<Shared>,
    streamer: Streamer,
}

impl EngineHandle {
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn send(&mut self, command: Command) -> Result<(), CommandQueueFull> {
        self.collect_garbage();
        self.streamer
            .observe(&command, &self.shared, self.sample_rate);
        self.commands.push(command).map_err(|_| CommandQueueFull)
    }

    /// Gain linéaire du bus maître, lissé côté audio.
    pub fn set_master_gain(&self, gain: f32) {
        if gain.is_finite() {
            self.shared
                .master_gain
                .store(gain.max(0.0).to_bits(), Ordering::Relaxed);
        }
    }

    /// Clic sur chaque temps pendant la lecture, indépendant du volume général.
    pub fn set_metronome(&self, enabled: bool) {
        self.shared.metronome.store(enabled, Ordering::Relaxed);
    }

    pub fn transport(&self) -> TransportSnapshot {
        TransportSnapshot {
            playing: self.shared.playing.load(Ordering::Relaxed),
            playhead: self.shared.playhead.load(Ordering::Relaxed),
            end: self.shared.end.load(Ordering::Relaxed),
            tempo: f32::from_bits(self.shared.tempo.load(Ordering::Relaxed)),
        }
    }

    /// Nombre de fois où le disque n'a pas suivi la lecture.
    pub fn disk_waits(&self) -> u32 {
        self.shared.disk_waits.load(Ordering::Relaxed)
    }

    /// Dernière erreur de lecture d'un clip sur disque, remplacé par du silence.
    pub fn take_disk_error(&self) -> Option<String> {
        self.streamer.take_error()
    }

    /// Vide la file des vumètres et renvoie la crête maximale reçue.
    pub fn drain_meters(&mut self) -> MeterFrame {
        let mut merged = MeterFrame::default();
        // Borné à ce qui est déjà arrivé, pour ne pas courir après le producteur.
        for _ in 0..self.meters.slots() {
            if let Ok(frame) = self.meters.pop() {
                merged.merge(frame);
            }
        }
        merged
    }

    /// Détruit ici, hors temps réel, les contenus que le thread audio a rendus.
    pub fn collect_garbage(&mut self) {
        while self.garbage.pop().is_ok() {}
    }
}

/// Moitié temps réel du moteur, à déplacer dans le callback audio.
pub struct AudioProcessor {
    commands: Consumer<Command>,
    garbage: Producer<Arc<Playlist>>,
    shared: Arc<Shared>,
    transport: Transport,
    tracks: [Track; MAX_TRACKS],
    content_end: u64,
    /// Échantillons à avoir en mémoire pour démarrer.
    head_start: usize,
    /// Des données manquaient au dernier bloc.
    lacking: bool,
    master_gain: Smoother,
    metronome: Metronome,
    meter: MeterTap,
}

impl AudioProcessor {
    pub(crate) fn content_end(&self) -> u64 {
        self.content_end
    }

    /// Charge ce que les `frames` prochains échantillons demandent. Bloquant : pour
    /// le rendu hors ligne seulement.
    pub(crate) fn load(&self, frames: usize) -> io::Result<()> {
        for range in self.transport.needed(frames + INTERNAL_BLOCK) {
            for playlist in self.tracks.iter().filter_map(Track::playlist) {
                playlist.load(&range)?;
            }
        }
        Ok(())
    }

    /// Position atteinte à la fin du dernier bloc rendu, si la lecture avance.
    pub fn playing_position(&self) -> Option<u64> {
        (self.transport.is_playing() && !self.transport.is_starved())
            .then(|| self.transport.playhead())
    }

    fn end(&self) -> u64 {
        self.content_end.max(self.transport.loop_end())
    }

    /// Remplit les deux canaux. Temps réel : ni allocation, ni libération, ni
    /// verrou, ni appel système. Traite la longueur du canal le plus court.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let _denormals = DenormalGuard::new();
        let frames = left.len().min(right.len());
        let blocks = left[..frames]
            .chunks_mut(INTERNAL_BLOCK)
            .zip(right[..frames].chunks_mut(INTERNAL_BLOCK));
        for (left, right) in blocks {
            self.process_block(left, right);
        }
        self.publish_transport();
    }

    /// Suspend la lecture si le disque n'a pas encore livré la suite.
    fn check_disk(&mut self) {
        let silent = self.transport.is_silent();
        let ahead = INTERNAL_BLOCK + if silent { self.head_start } else { 0 };
        let lacking = self.transport.is_playing()
            && self.transport.needed(ahead).iter().any(|range| {
                self.tracks
                    .iter()
                    .filter_map(Track::playlist)
                    .any(|playlist| !playlist.is_ready(range))
            });
        if lacking && !self.lacking && !silent {
            self.shared.disk_waits.fetch_add(1, Ordering::Relaxed);
        }
        self.lacking = lacking;
        // Une prise en cours ne s'arrête pas : le passage manquant est muet.
        self.transport
            .set_starved(lacking && (silent || !self.transport.is_recording()));
    }

    fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.run_commands();
        self.check_disk();
        self.master_gain.set_target(f32::from_bits(
            self.shared.master_gain.load(Ordering::Relaxed),
        ));
        if self.transport.is_silent() {
            // Rien n'est audible : les réglages s'appliquent sans transition.
            self.master_gain.snap();
            self.tracks.iter_mut().for_each(Track::snap_gains);
            self.metronome.silence();
        }
        left.fill(0.0);
        right.fill(0.0);

        // Une boucle peut couper le bloc en plusieurs morceaux.
        let mut rest = (&mut left[..], &mut right[..]);
        let mut audible = self.transport.audible_frames(rest.0.len());
        while audible > 0 {
            let (frames, seam) = self.transport.next_segment(audible);
            let (left, next_left) = rest.0.split_at_mut(frames);
            let (right, next_right) = rest.1.split_at_mut(frames);
            self.render_segment(seam, left, right);
            self.transport.advance(frames, self.content_end);
            rest = (next_left, next_right);
            // Vaut 0 si la fin du projet vient d'être atteinte.
            audible = self.transport.audible_frames(audible - frames);
        }

        self.meter.observe_master(left, right);
    }

    /// Rend un morceau d'un seul tenant à la position courante.
    fn render_segment(&mut self, seam: Option<LoopSeam>, left: &mut [f32], right: &mut [f32]) {
        let position = self.transport.playhead();
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let peak = track.mix_into(position, seam, left, right);
            self.meter.observe_track(index, peak);
        }
        let clicking = self.shared.metronome.load(Ordering::Relaxed);
        self.metronome.locate(position, self.transport.tempo());
        for (position, (left, right)) in (position..).zip(left.iter_mut().zip(right.iter_mut())) {
            let fade = self.transport.next_fade_gain();
            let gain = self.master_gain.next_value() * fade;
            let click = self.metronome.next_sample(position, clicking) * fade;
            *left = sanitize(*left * gain) + click;
            *right = sanitize(*right * gain) + click;
        }
    }

    /// Exécute les commandes en attente, dans l'ordre. Travail borné par la
    /// capacité de la file.
    fn run_commands(&mut self) {
        for _ in 0..COMMAND_CAPACITY {
            let Ok(next) = self.commands.peek() else {
                break;
            };
            if next.breaks_continuity() && !self.transport.is_silent() {
                // La commande reste en tête de file ; on la reprendra au premier
                // sous-bloc qui suit la fin du fondu.
                self.transport.set_ducked(true);
                return;
            }
            if matches!(next, Command::SetLoop(_) | Command::SetRecording(_))
                && self.transport.is_in_seam()
                && !self.transport.is_silent()
            {
                // Changer la boucle au milieu de son raccord ferait un clic : on
                // attend qu'il soit passé, au plus 5 ms.
                return;
            }
            if matches!(next, Command::SetPlaylist { .. }) && self.garbage.is_full() {
                // Pas de place pour rendre l'ancien contenu : on attend que l'UI vide.
                return;
            }
            if let Ok(command) = self.commands.pop() {
                self.execute(command);
            }
        }
        self.transport.set_ducked(false);
    }

    pub(crate) fn execute(&mut self, command: Command) {
        match command {
            Command::Play => {
                let recording = self.transport.is_recording();
                if self.transport.is_silent()
                    && !recording
                    && self.transport.playhead() >= self.end()
                {
                    self.transport.seek(0);
                }
                if self.end() > 0 || recording {
                    self.transport.play();
                }
            }
            Command::Pause => self.transport.pause(),
            Command::Seek(frame) => self.transport.seek(frame.min(self.end())),
            Command::SetTempo(tempo) => self.transport.set_tempo(tempo),
            Command::SetLoop(range) => self.transport.set_loop(
                range.filter(|range| range.end.saturating_sub(range.start) >= MIN_LOOP_FRAMES),
            ),
            Command::SetRecording(recording) => self.transport.set_recording(recording),
            Command::SetPlaylist { track, playlist } => {
                let retired = match self.tracks.get_mut(track) {
                    Some(track) => track.replace_playlist(playlist),
                    None => playlist,
                };
                self.retire(retired);
                self.content_end = self.tracks.iter().map(Track::end).max().unwrap_or(0);
            }
            Command::SetTrackGain { track, gain } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_gain(gain);
                }
            }
            Command::SetTrackPan { track, pan } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_pan(pan);
                }
            }
            Command::SetTrackMute { track, muted } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_muted(muted);
                }
            }
            Command::SetTrackSolo { track, soloed } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_soloed(soloed);
                }
                let any_solo = self.tracks.iter().any(Track::is_soloed);
                for track in &mut self.tracks {
                    track.apply_solo(any_solo);
                }
            }
        }
    }

    /// Renvoie un contenu à l'UI pour destruction.
    fn retire(&mut self, playlist: Option<Arc<Playlist>>) {
        if let Some(playlist) = playlist
            && let Err(PushError::Full(playlist)) = self.garbage.push(playlist)
        {
            // Inatteignable : `run_commands` a vérifié la place. Une fuite reste
            // préférable à une libération sur le thread audio.
            std::mem::forget(playlist);
        }
    }

    fn publish_transport(&self) {
        let shared = &self.shared;
        shared
            .playing
            .store(self.transport.is_playing(), Ordering::Relaxed);
        shared
            .playhead
            .store(self.transport.playhead(), Ordering::Relaxed);
        shared.end.store(self.end(), Ordering::Relaxed);
        shared
            .tempo
            .store(self.transport.tempo().to_bits(), Ordering::Relaxed);
    }
}
