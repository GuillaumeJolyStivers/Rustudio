use crate::tr;
use std::fmt;
use std::io;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::Instant;

use rtrb::{Consumer, Producer, PushError, RingBuffer};

use crate::arp::ArpSettings;
use crate::automation::{Automation, Clock, TICK_FRAMES};
use crate::buses::{BusRoutes, MAX_BUS_CHAIN, Plan};
use crate::channel::{Channel, GAIN_SMOOTHING_SECONDS, Timing};
use crate::clip::AudioClip;
use crate::control::controls_at_rest;
use crate::dsp::{DenormalGuard, Smoother, sanitize};
use crate::effects::{Delay, EffectSettings, lookahead_frames};
use crate::limiter::{Limiter, LimiterSettings};
use crate::live::{LiveEvent, LiveInput, LiveOutput, live};
use crate::load::{Loads, Stopwatch};
use crate::loudness::Weighting;
use crate::meter::{MeterFrame, MeterTap};
use crate::metronome::Metronome;
use crate::monitor::MonitorSource;
use crate::playlist::Playlist;
use crate::plugin::{MAX_PLUGIN_LATENCY, PlayState, Plugin, is_audible};
use crate::preview::{Beat, Preview, PreviewVoice};
use crate::reference::ReferenceVoice;
use crate::sampler::Bank;
use crate::scope::{OutputScope, Scope, output_scope, scope};
use crate::side::SideOutputs;
use crate::sidechain::{MASTER, Sidechains};
use crate::sound::{Sound, SoundPlayer};
use crate::space::Space;
use crate::streaming::Streamer;
use crate::synth::SynthSettings;
use crate::team::{Cells, Helpers, Team};
use crate::tempo::{DEFAULT_TEMPO, TempoMap};
use crate::track::{Mix, Outputs, Source, Track};
use crate::transport::Transport;

/// Nombre de pistes du moteur, toutes pré-allouées.
pub const MAX_TRACKS: usize = 128;
/// Nombre de bus, pré-alloués aussi.
pub const MAX_BUSES: usize = 16;

/// Granularité interne : les commandes sont prises en compte à chaque sous-bloc,
/// même si le pilote demande de grands tampons.
pub(crate) const INTERNAL_BLOCK: usize = 128;
/// Plus courte boucle acceptée : au plus deux tours par sous-bloc.
pub const MIN_LOOP_FRAMES: u64 = INTERNAL_BLOCK as u64;
/// Assez pour ouvrir d'un coup un projet complet.
const COMMAND_CAPACITY: usize = 8_192;
/// Borne le travail d'un sous-bloc ; la suite attend le suivant.
const COMMANDS_PER_BLOCK: usize = 128;
const GARBAGE_CAPACITY: usize = 256;
const METER_CAPACITY: usize = 64;
const METER_RATE_HZ: usize = 120;
/// Plus d'une minute de mesures de niveau, si l'interface ne les relève plus.
const LOUDNESS_CAPACITY: usize = 1_024;
const FADE_SECONDS: f32 = 0.005;
/// Avance exigée du disque avant un départ, en fraction de seconde : sans elle, la
/// lecture pourrait démarrer puis s'interrompre aussitôt.
const HEAD_START_DIVISOR: usize = 4;

/// Tranche de mixage visée par un réglage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Strip {
    Track(usize),
    Bus(usize),
    /// Mixage général, avant son volume et le limiteur.
    Master,
}

/// Ordres discrets, transmis dans l'ordre par la file SPSC.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "en boîte, les effets rendraient de la mémoire au thread audio"
)]
pub enum Command {
    Play,
    Pause,
    Seek(u64),
    /// Tempo et mesures de tout le projet.
    SetTempo(Arc<TempoMap>),
    /// Région répétée, en échantillons. Ignorée sous [`MIN_LOOP_FRAMES`]. La
    /// lecture y entre par le début ou le milieu, jamais par la fin.
    SetLoop(Option<Range<u64>>),
    /// Pendant un enregistrement, la lecture ignore la boucle et continue après
    /// la fin du contenu.
    SetRecording(bool),
    /// Le prochain `Play` attend ce nombre de temps, battus par le métronome même
    /// s'il est coupé. `Pause` annule.
    CountIn(u32),
    /// Remplace tout le contenu d'une piste.
    SetPlaylist {
        track: usize,
        playlist: Option<Arc<Playlist>>,
    },
    /// Règle le synthétiseur intégré. `None` : la piste ne joue ses notes qu'avec un
    /// instrument externe.
    SetInstrument {
        track: usize,
        settings: Option<SynthSettings>,
    },
    /// Mémoire du moteur de sons d'une piste, à envoyer avant son premier son.
    SetSoundPlayer {
        track: usize,
        player: Option<Box<SoundPlayer>>,
    },
    /// Son du moteur de sons ; `None` : le synthétiseur reprend.
    SetSound {
        track: usize,
        sound: Option<Arc<Sound>>,
    },
    /// Contenu de l'échantillonneur, qui joue à la place du synthétiseur. `None` : le
    /// synthétiseur revient.
    SetBank {
        track: usize,
        bank: Option<Arc<Bank>>,
    },
    /// Arpégiateur des notes jouées en direct. Celles de la timeline doivent déjà être
    /// arpégées : voir [`crate::arpeggiate`].
    SetArp {
        track: usize,
        settings: ArpSettings,
    },
    /// Installe ou retire l'instrument externe d'une piste.
    SetInstrumentPlugin {
        track: usize,
        plugin: Option<Box<dyn Plugin>>,
    },
    /// Envoie des sorties de l'instrument externe dans des bus, sans les effets ni le
    /// volume de la piste. `None` : toutes restent dans la piste.
    SetSideOutputs {
        track: usize,
        outputs: Option<Box<SideOutputs>>,
    },
    /// Installe ou retire un plugin d'effet, à la place `slot` de la chaîne.
    SetPlugin {
        strip: Strip,
        slot: usize,
        plugin: Option<Box<dyn Plugin>>,
    },
    /// Joue une note à la main, même à l'arrêt, jusqu'à `StopNote`.
    PlayNote {
        track: usize,
        pitch: u8,
        velocity: f32,
    },
    StopNote {
        track: usize,
        pitch: u8,
    },
    /// Piste qui joue les notes de [`LiveInput`]. Les touches enfoncées sont
    /// relâchées sur l'ancienne.
    SetLiveTrack(Option<usize>),
    /// Installe une entrée audio à écouter, à la place de la précédente.
    SetMonitor(Box<MonitorSource>),
    /// Piste à travers laquelle on écoute l'entrée, même à l'arrêt.
    SetMonitorTrack(Option<usize>),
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
    /// Envoie la piste vers un bus plutôt que vers le mixage général.
    SetTrackOutput {
        track: usize,
        bus: Option<usize>,
    },
    /// Copie de la piste envoyée à un bus, après ses réglages. 0 : aucune.
    SetTrackSend {
        track: usize,
        bus: usize,
        gain: f32,
    },
    SetBus {
        bus: usize,
        gain: f32,
        pan: f32,
        muted: bool,
    },
    /// Envoie le bus vers un autre plutôt que vers le mixage général. Un chemin qui
    /// revient sur ses pas, ou une chaîne de plus de [`MAX_BUS_CHAIN`] bus, est refusé.
    SetBusOutput {
        bus: usize,
        output: Option<usize>,
    },
    /// Copie du bus envoyée à un autre, après ses réglages. 0 : aucune.
    SetBusSend {
        bus: usize,
        to: usize,
        gain: f32,
    },
    SetEffects {
        strip: Strip,
        effects: EffectSettings,
    },
    /// Remplace les courbes d'une tranche. Un réglage sans courbe reprend la valeur
    /// donnée par sa commande.
    SetAutomation {
        strip: Strip,
        automation: Option<Box<Automation>>,
    },
    /// Mémoire de l'écho et de la réverbération d'une tranche, à fournir avant de les
    /// activer. Elle peut rester en place quand ils sont coupés.
    SetSpace {
        strip: Strip,
        space: Option<Box<Space>>,
    },
    SetLimiter(LimiterSettings),
    /// Fait entendre un son hors du projet, à la place du précédent. `None` : silence.
    SetPreview(Option<Preview>),
    /// Tranche dont le son est relevé pour [`EngineHandle::drain_scope`].
    SetScope(Option<Strip>),
    /// Relève aussi la sortie pour [`EngineHandle::drain_output`].
    SetOutputScope(bool),
    /// Morceau à comparer au mixage, gardé en mémoire. Un clip lu depuis le disque reste
    /// muet.
    SetReference(Option<Arc<AudioClip>>),
    /// Fait entendre la référence à la place de la sortie, même à l'arrêt.
    ListenReference(bool),
    /// Volume de la référence ; elle ignore le volume général et le limiteur.
    SetReferenceGain(f32),
    SeekReference(usize),
}

impl Command {
    /// Vrai si l'exécuter pendant que le son sort produirait un clic.
    fn breaks_continuity(&self) -> bool {
        matches!(
            self,
            Command::Seek(_)
                | Command::SetPlaylist { .. }
                | Command::SetInstrument { settings: None, .. }
        )
    }

    /// Vrai s'il faut attendre que tout le son en route soit sorti.
    fn moves_plugin(&self) -> bool {
        matches!(
            self,
            Command::SetPlugin { .. }
                | Command::SetInstrumentPlugin { .. }
                | Command::SetSideOutputs { .. }
        )
    }
}

/// Objet que le thread audio n'utilise plus, rendu à l'UI pour destruction.
enum Retired {
    Playlist(Arc<Playlist>),
    Tempo(Arc<TempoMap>),
    Bank(Arc<Bank>),
    Sound(Arc<Sound>),
    Player(Box<SoundPlayer>),
    Plugin(Box<dyn Plugin>),
    Monitor(Box<MonitorSource>),
    Automation(Box<Automation>),
    Space(Box<Space>),
    Side(Box<SideOutputs>),
    Preview(Preview),
    Reference(Arc<AudioClip>),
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
    counting: AtomicU64,
    disk_waits: AtomicU32,
    reference: AtomicU64,
    loads: Loads,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportSnapshot {
    pub playing: bool,
    pub playhead: u64,
    /// Fin du contenu ou de la boucle ; 0 : rien à lire.
    pub end: u64,
    pub tempo: f32,
    /// Échantillons avant la fin du décompte ; 0 : aucun décompte.
    pub counting: u64,
}

/// La file de commandes est saturée : le thread audio ne tourne probablement plus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandQueueFull;

impl fmt::Display for CommandQueueFull {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(tr!(
            "le moteur audio ne répond plus (file de commandes pleine)",
            "the audio engine has stopped responding (command queue full)"
        ))
    }
}

impl std::error::Error for CommandQueueFull {}

/// Moteur sur un seul thread.
pub fn create_engine(sample_rate: u32) -> (EngineHandle, AudioProcessor) {
    create_engine_with(sample_rate, Helpers::NONE)
}

/// Moteur dont le thread audio se fait aider quand le projet est lourd. Le son est le même,
/// à l'échantillon près.
pub fn create_engine_with(sample_rate: u32, helpers: Helpers) -> (EngineHandle, AudioProcessor) {
    let fade_frames = (sample_rate as f32 * FADE_SECONDS) as usize;
    build(
        sample_rate,
        fade_frames,
        sample_rate as usize / HEAD_START_DIVISOR,
        helpers,
    )
}

pub(crate) fn build(
    sample_rate: u32,
    fade_frames: usize,
    head_start: usize,
    helpers: Helpers,
) -> (EngineHandle, AudioProcessor) {
    let (command_tx, command_rx) = RingBuffer::new(COMMAND_CAPACITY);
    let (garbage_tx, garbage_rx) = RingBuffer::new(GARBAGE_CAPACITY);
    let (meter_tx, meter_rx) = RingBuffer::new(METER_CAPACITY);
    let (loudness_tx, loudness_rx) = RingBuffer::new(LOUDNESS_CAPACITY);
    let shared = Arc::new(Shared {
        master_gain: AtomicU32::new(1.0_f32.to_bits()),
        metronome: AtomicBool::new(false),
        playing: AtomicBool::new(false),
        playhead: AtomicU64::new(0),
        end: AtomicU64::new(0),
        tempo: AtomicU32::new(DEFAULT_TEMPO.to_bits()),
        counting: AtomicU64::new(0),
        disk_waits: AtomicU32::new(0),
        reference: AtomicU64::new(0),
        loads: Loads::new(),
    });
    let rate = sample_rate as f32;
    let stage = lookahead_frames(rate) + MAX_PLUGIN_LATENCY;
    let (live_input, live_output) = live();
    let (scope, scoped) = scope();
    let (output_scope, output) = output_scope();

    let handle = EngineHandle {
        sample_rate,
        commands: command_tx,
        garbage: garbage_rx,
        meters: meter_rx,
        loudness: loudness_rx,
        scoped,
        output,
        shared: Arc::clone(&shared),
        streamer: Streamer::new(),
        live: Some(live_input),
    };
    let processor = AudioProcessor {
        sample_rate,
        commands: command_rx,
        live: live_output,
        monitor: None,
        monitor_wanted: None,
        monitor_leaving: false,
        monitor_track: 0,
        garbage: garbage_tx,
        shared,
        transport: Transport::new(fade_frames, sample_rate),
        tracks: (0..MAX_TRACKS).map(|_| Track::new(rate)).collect(),
        buses: (0..MAX_BUSES).map(|_| Channel::new(rate)).collect(),
        routes: BusRoutes::new(rate, stage),
        lookahead: lookahead_frames(rate),
        master: Box::new(Channel::new(rate)),
        sidechains: Sidechains::new(stage),
        direct_delay: Delay::new(MAX_BUS_CHAIN * stage),
        click_delay: Delay::new(STAGES * stage),
        // Rien n'a encore joué.
        quiet_frames: usize::MAX,
        content_end: 0,
        head_start,
        lacking: false,
        automated: false,
        clock: Clock::new(),
        clock_end: None,
        curves_changed: false,
        limiter: Limiter::new(rate),
        master_gain: Smoother::new(1.0, GAIN_SMOOTHING_SECONDS, rate),
        metronome: Metronome::new(sample_rate),
        preview: PreviewVoice::new(sample_rate),
        scope,
        output_scope,
        reference: ReferenceVoice::new(rate),
        meter: MeterTap::new(meter_tx, sample_rate as usize / METER_RATE_HZ),
        weighting: Weighting::new(sample_rate),
        loudness: loudness_tx,
        team: Team::new(helpers),
        stopwatch: Stopwatch::new(),
    };
    (handle, processor)
}

/// Moitié contrôle du moteur, à garder sur le thread UI.
pub struct EngineHandle {
    sample_rate: u32,
    commands: Producer<Command>,
    garbage: Consumer<Retired>,
    meters: Consumer<MeterFrame>,
    loudness: Consumer<f64>,
    scoped: Consumer<f32>,
    output: Consumer<[f32; 2]>,
    shared: Arc<Shared>,
    streamer: Streamer,
    live: Option<LiveInput>,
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

    /// Entrée des notes jouées en direct. Il n'y en a qu'une.
    pub fn take_live_input(&mut self) -> Option<LiveInput> {
        self.live.take()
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
            counting: self.shared.counting.load(Ordering::Relaxed),
        }
    }

    /// Part du temps disponible que prend le calcul du son. À 1, le son se coupe.
    pub fn load(&self) -> f32 {
        self.shared.loads.total()
    }

    /// Nombre de blocs calculés trop tard pour être joués à temps.
    pub fn late_blocks(&self) -> u32 {
        self.shared.loads.late()
    }

    /// Part du temps réel que cette tranche demande à un cœur.
    pub fn strip_load(&self, strip: Strip) -> f32 {
        self.shared.loads.strip(strip)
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

    /// Énergie de chaque dixième de seconde sorti depuis le dernier appel, à ranger
    /// dans un [`crate::LoudnessHistory`].
    pub fn drain_loudness(&mut self) -> impl Iterator<Item = f64> {
        (0..self.loudness.slots()).map_while(|_| self.loudness.pop().ok())
    }

    /// Son relevé depuis le dernier appel, en mono, à la sortie de l'égaliseur.
    pub fn drain_scope(&mut self) -> impl Iterator<Item = f32> {
        (0..self.scoped.slots()).map_while(|_| self.scoped.pop().ok())
    }

    /// Ce qui est sorti depuis le dernier appel, si la sortie est relevée.
    pub fn drain_output(&mut self) -> impl Iterator<Item = [f32; 2]> {
        (0..self.output.slots()).map_while(|_| self.output.pop().ok())
    }

    /// Échantillon du morceau de référence où en est l'écoute.
    pub fn reference_position(&self) -> u64 {
        self.shared.reference.load(Ordering::Relaxed)
    }

    /// Détruit ici, hors temps réel, les contenus que le thread audio a rendus.
    pub fn collect_garbage(&mut self) {
        while let Ok(retired) = self.garbage.pop() {
            match retired {
                Retired::Playlist(playlist) => drop(playlist),
                Retired::Tempo(tempo) => drop(tempo),
                Retired::Bank(bank) => drop(bank),
                Retired::Sound(sound) => drop(sound),
                Retired::Player(player) => drop(player),
                Retired::Plugin(plugin) => drop(plugin),
                Retired::Monitor(source) => drop(source),
                Retired::Automation(automation) => drop(automation),
                Retired::Space(space) => drop(space),
                Retired::Side(side) => drop(side),
                Retired::Preview(preview) => drop(preview),
                Retired::Reference(clip) => drop(clip),
            }
        }
    }
}

/// Pistes, étages de bus, mixage général.
const STAGES: usize = MAX_BUS_CHAIN + 2;

/// Retard commun aux tranches d'un étage.
#[derive(Clone, Copy, PartialEq, Default)]
struct StageLatency {
    /// Anticipation des compresseurs.
    lookahead: usize,
    plugins: usize,
}

impl StageLatency {
    fn total(self) -> usize {
        self.lookahead + self.plugins
    }
}

/// Moitié temps réel du moteur, à déplacer dans le callback audio.
pub struct AudioProcessor {
    sample_rate: u32,
    commands: Consumer<Command>,
    live: LiveOutput,
    monitor: Option<Box<MonitorSource>>,
    monitor_wanted: Option<usize>,
    /// Une nouvelle entrée attend que l'ancienne soit éteinte.
    monitor_leaving: bool,
    /// Piste où l'entrée s'entend encore, le temps du fondu.
    monitor_track: usize,
    garbage: Producer<Retired>,
    shared: Arc<Shared>,
    transport: Transport,
    /// Sur le tas, comme les bus : l'ouverture de la sortie déplace le processeur
    /// plusieurs fois sur la pile, d'un mégaoctet seulement sous Windows.
    tracks: Box<[Track]>,
    buses: Box<[Channel]>,
    routes: BusRoutes,
    master: Box<Channel>,
    sidechains: Sidechains,
    /// Retard d'un compresseur en mode anticipation.
    lookahead: usize,
    /// Aligne sur les bus ce qui va directement au mixage général.
    direct_delay: Delay,
    /// Aligne le métronome sur le mixage. Sa longueur est le retard de tous les étages.
    click_delay: Delay,
    /// Échantillons écoulés depuis que la timeline s'est tue.
    quiet_frames: usize,
    content_end: u64,
    /// Échantillons à avoir en mémoire pour démarrer.
    head_start: usize,
    /// Des données manquaient au dernier bloc.
    lacking: bool,
    /// Une tranche au moins suit des courbes.
    automated: bool,
    clock: Clock,
    /// Fin du dernier morceau lu ; `None` après un silence.
    clock_end: Option<u64>,
    /// Des courbes viennent de changer : à relire sans attendre.
    curves_changed: bool,
    limiter: Limiter,
    master_gain: Smoother,
    metronome: Metronome,
    preview: PreviewVoice,
    scope: Scope,
    output_scope: OutputScope,
    reference: ReferenceVoice,
    meter: MeterTap,
    weighting: Weighting,
    loudness: Producer<f64>,
    team: Team,
    stopwatch: Stopwatch,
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

    fn channels(&self) -> impl Iterator<Item = &Channel> {
        let tracks = self.tracks.iter().map(|track| &track.channel);
        let buses = self.buses.iter();
        tracks.chain(buses).chain(std::iter::once(&*self.master))
    }

    /// Vrai si un écho ou une réverbération s'entend encore.
    pub(crate) fn has_echo(&self) -> bool {
        self.channels().any(Channel::has_echo)
    }

    /// Applique tout de suite le volume général, comme à l'arrêt.
    pub(crate) fn settle_master_gain(&mut self) {
        let gain = self.shared.master_gain.load(Ordering::Relaxed);
        self.master_gain.set_target(f32::from_bits(gain));
        self.master_gain.snap();
    }

    /// Retard de la sortie sur la tête de lecture.
    pub(crate) fn latency(&self) -> usize {
        self.click_delay.length() + self.limiter.latency()
    }

    /// Position entendue à la fin du dernier bloc rendu, si la lecture avance.
    pub fn playing_position(&self) -> Option<u64> {
        let advancing = self.transport.is_playing() && self.transport.counting() == 0;
        (advancing && !self.transport.is_starved())
            .then(|| self.transport.playhead().checked_sub(self.latency() as u64))
            .flatten()
    }

    fn end(&self) -> u64 {
        self.content_end.max(self.transport.loop_end())
    }

    /// Remplit les deux canaux. Temps réel : ni allocation, ni libération, ni verrou, ni
    /// appel système qui bloque. Traite la longueur du canal le plus court.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
        let start = Instant::now();
        let _denormals = DenormalGuard::new();
        self.stopwatch.arrange(self.sidechains.depths());
        let frames = left.len().min(right.len());
        let blocks = left[..frames]
            .chunks_mut(INTERNAL_BLOCK)
            .zip(right[..frames].chunks_mut(INTERNAL_BLOCK));
        let rate = self.sample_rate as f32;
        let mut done = 0;
        for (left, right) in blocks {
            self.stopwatch.update(done as f32 / rate);
            self.process_block(left, right);
            done += left.len();
        }
        self.publish_transport();
        let seconds = frames as f32 / rate;
        let loads = &self.shared.loads;
        self.stopwatch.publish(seconds, start.elapsed(), loads);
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

    /// Rend à l'UI les contenus d'échantillonneur et les sons que plus rien ne joue.
    fn collect_banks(&mut self) {
        for index in 0..self.tracks.len() {
            if self.garbage.is_full() {
                return;
            }
            let unused = self.tracks[index].sampler.take_unused();
            self.retire(unused.map(Retired::Bank));
            if self.garbage.is_full() {
                return;
            }
            let player = self.tracks[index].player.as_mut();
            let unused = player.and_then(|player| player.take_unused());
            self.retire(unused.map(Retired::Sound));
        }
    }

    fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        self.collect_banks();
        self.run_commands();
        self.play_live();
        self.check_disk();
        self.master_gain.set_target(f32::from_bits(
            self.shared.master_gain.load(Ordering::Relaxed),
        ));
        if self.transport.is_silent() {
            // Rien n'entre dans le mixeur : les réglages s'appliquent sans
            // transition, sauf là où un effet s'éteint encore.
            if self.transport.counting() == 0 {
                self.metronome.silence();
            }
            if self.automated {
                // Suit la tête de lecture : au départ, tout sera déjà en place.
                self.clock_end = None;
                self.clock.start(self.transport.playhead());
                self.follow_curves();
            }
            self.tracks.iter_mut().for_each(Track::settle);
            for (index, bus) in self.buses.iter_mut().enumerate() {
                bus.settle();
                if bus.is_settled() {
                    self.routes.settle(index);
                }
            }
            self.master.settle();
            if !self.is_ringing() && !self.preview.is_running() {
                self.master_gain.snap();
            }
        }

        let (mut in_left, mut in_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let listening = self.listen(&mut in_left[..left.len()], &mut in_right[..left.len()]);
        let total = left.len();
        let input = |remaining: usize, frames: usize| {
            let range = total - remaining..total - remaining + frames;
            listening.then(|| [&in_left[range.clone()], &in_right[range]])
        };

        let mut rest = (&mut left[..], &mut right[..]);
        let (counted, beat) = self.transport.count(total);
        if counted > 0 {
            let input = input(total, counted);
            let (left, next_left) = rest.0.split_at_mut(counted);
            let (right, next_right) = rest.1.split_at_mut(counted);
            self.render_segment(None, Some(beat), input, left, right);
            self.quiet_frames = self.quiet_frames.saturating_add(counted);
            rest = (next_left, next_right);
        }
        // Une boucle peut couper le bloc en plusieurs morceaux.
        let mut audible = self.transport.audible_frames(rest.0.len());
        if audible > 0 && self.quiet_frames > 0 {
            self.stopwatch.expect_work();
        }
        while audible > 0 {
            let (mut frames, seam) = self.transport.next_segment(audible);
            if self.automated {
                frames = self.tick(frames);
            }
            let input = input(rest.0.len(), frames);
            let (left, next_left) = rest.0.split_at_mut(frames);
            let (right, next_right) = rest.1.split_at_mut(frames);
            let mut fades = [0.0; INTERNAL_BLOCK];
            let fades = &mut fades[..frames];
            fades.fill_with(|| self.transport.next_fade_gain());
            let source = Source {
                position: self.transport.playhead(),
                seam,
                fades,
            };
            self.render_segment(Some(source), None, input, left, right);
            self.quiet_frames = 0;
            self.transport.advance(frames, self.content_end);
            rest = (next_left, next_right);
            // Vaut 0 si la fin du projet vient d'être atteinte.
            audible = self.transport.audible_frames(audible - frames);
        }
        if !rest.0.is_empty() {
            self.clock_end = None;
            let frames = rest.0.len();
            self.render_segment(None, None, input(frames, frames), rest.0, rest.1);
            self.quiet_frames = self.quiet_frames.saturating_add(frames);
        }

        self.meter.observe_master(left, right);
        let loudness = &mut self.loudness;
        self.weighting.push(left, right, |energy| {
            // File pleine : plus personne ne lit ces mesures.
            let _ = loudness.push(energy);
        });
        self.reference.process(left, right);
        self.output_scope.record(left, right);
    }

    /// Relit les courbes si c'est le moment, et raccourcit le morceau pour qu'il ne
    /// dépasse pas la lecture suivante.
    fn tick(&mut self, frames: usize) -> usize {
        let position = self.transport.playhead();
        let continues = self.clock_end == Some(position);
        match self.clock_end {
            Some(end) => self.clock.advance(end, position),
            None => self.clock.start(position),
        }
        let into_tick = position % TICK_FRAMES;
        if into_tick == 0 || !continues || self.curves_changed {
            self.follow_curves();
        }
        let frames = frames.min((TICK_FRAMES - into_tick) as usize);
        self.clock_end = Some(position + frames as u64);
        frames
    }

    fn follow_curves(&mut self) {
        self.curves_changed = false;
        for track in &mut self.tracks {
            track.follow(&self.clock);
        }
        for bus in &mut self.buses {
            bus.follow(&self.clock);
        }
        self.master.follow(&self.clock);
    }

    /// Lit l'entrée écoutée. Renvoie faux si elle est muette.
    fn listen(&mut self, left: &mut [f32], right: &mut [f32]) -> bool {
        let Some(source) = &mut self.monitor else {
            return false;
        };
        if !source.is_running()
            && let Some(track) = self.monitor_wanted
        {
            self.monitor_track = track;
        }
        // Changer de piste passe par un fondu.
        source.render(
            !self.monitor_leaving && self.monitor_wanted == Some(self.monitor_track),
            left,
            right,
        )
    }

    pub(crate) fn is_ringing(&self) -> bool {
        self.quiet_frames < self.latency()
            || self.tracks.iter().any(Track::is_ringing)
            || self.buses.iter().any(Channel::is_ringing)
            || self.routes.is_ringing()
            || self.master.is_ringing()
    }

    /// Rend un morceau d'un seul tenant. Sans `source`, la timeline est muette et
    /// seule la fin des effets s'entend, avec le métronome du décompte s'il en est à
    /// la position `count_in`.
    fn render_segment(
        &mut self,
        source: Option<Source>,
        count_in: Option<u64>,
        input: Option<[&[f32]; 2]>,
        left: &mut [f32],
        right: &mut [f32],
    ) {
        let frames = left.len();
        let silent = source.is_none() && count_in.is_none() && input.is_none();
        if silent && !self.is_ringing() && !self.preview.is_running() {
            self.limiter.reset();
            left.fill(0.0);
            right.fill(0.0);
            return;
        }
        let (&section, _) = self.transport.section();
        let position = self.transport.playhead();
        let quarters = section.quarters_at(position, f64::from(self.sample_rate));
        let (bar_start, bar) = section.bar_at(quarters);
        let state = PlayState {
            playing: source.is_some(),
            ended: self.transport.has_ended(),
            position,
            tempo: section.tempo,
            signature: section.signature,
            quarters,
            bar_start,
            bar,
        };
        let mut outputs = Outputs {
            master: Mix::SILENCE,
            buses: [Mix::SILENCE; MAX_BUSES],
        };
        let threads = self.stopwatch.threads();
        let (watch, monitored) = (&self.stopwatch, self.monitor_track);
        let scoped = self.scope.strip;
        {
            let tracks = Cells::new(&mut self.tracks);
            let links = self.sidechains.tracks();
            let scope = Cells::new(std::slice::from_mut(&mut self.scope));
            // Un pilote passe avant ce qu'il pilote.
            for wave in watch.waves() {
                self.team.run(threads, wave.len(), &|task| {
                    let index = usize::from(wave[task]);
                    // SAFETY: chaque piste figure une fois dans une seule vague, chaque
                    // tâche est faite une fois, et la vague précédente est finie.
                    let (track, mut links) =
                        unsafe { (tracks.get(index), links.of(index, frames)) };
                    if scoped == Some(Strip::Track(index)) {
                        // SAFETY: une seule piste est celle que l'on regarde.
                        links.scope = Some(unsafe { scope.get(0) });
                    }
                    let input = input.filter(|_| index == monitored);
                    watch.measure(Strip::Track(index), || {
                        track.render(&state, source, input, frames, links);
                    });
                });
            }
        }
        for (index, track) in self.tracks.iter_mut().enumerate() {
            let activity = track.mix(frames, &mut outputs);
            self.meter.observe(Strip::Track(index), activity);
        }
        self.sidechains.delay(frames);
        let master = &mut outputs.master;
        self.direct_delay
            .process(&mut master.left[..frames], &mut master.right[..frames]);
        self.routes.delay_tracks(&mut outputs.buses, frames);
        let plan = *self.routes.plan();
        for stage in plan.stages() {
            for index in stage.iter().copied().map(usize::from) {
                self.routes
                    .collect(index, frames, &mut outputs.buses[index]);
            }
            let mut activities = [None; MAX_BUSES];
            {
                let channels = Cells::new(&mut self.buses);
                let mixes = Cells::new(&mut outputs.buses);
                let results = Cells::new(&mut activities);
                let scope = Cells::new(std::slice::from_mut(&mut self.scope));
                let (watch, sidechains) = (&self.stopwatch, &self.sidechains);
                self.team.run(threads, stage.len(), &|task| {
                    let index = usize::from(stage[task]);
                    // SAFETY: chaque bus figure une fois dans un seul étage, et chaque
                    // tâche est faite une fois.
                    let (channel, mix, result) =
                        unsafe { (channels.get(index), mixes.get(index), results.get(index)) };
                    let mut links = sidechains.late(index, frames);
                    if scoped == Some(Strip::Bus(index)) {
                        // SAFETY: un seul bus est celui que l'on regarde.
                        links.scope = Some(unsafe { scope.get(0) });
                    }
                    let (left, right) = (&mut mix.left[..frames], &mut mix.right[..frames]);
                    *result = watch.measure(Strip::Bus(index), || {
                        channel.process(&state, mix.fed, links, left, right)
                    });
                });
            }
            for index in stage.iter().copied().map(usize::from) {
                let Some(activity) = activities[index] else {
                    self.routes.settle(index);
                    continue;
                };
                self.meter.observe(Strip::Bus(index), activity);
                let bus = outputs.buses[index];
                let (left, right) = (&bus.left[..frames], &bus.right[..frames]);
                self.routes.send(index, left, right, &mut outputs);
            }
        }
        self.routes.collect_master(frames, &mut outputs.master);
        let master = &mut outputs.master;
        let (mix_left, mix_right) = (&mut master.left[..frames], &mut master.right[..frames]);

        // L'attente des pistes directes a pu déplacer le son : lui seul compte ici.
        let fed = is_audible(mix_left, mix_right);
        let mut links = self.sidechains.late(MASTER, frames);
        links.scope = (scoped == Some(Strip::Master)).then_some(&mut self.scope);
        let master = &mut self.master;
        let activity = self.stopwatch.measure(Strip::Master, || {
            master.process(&state, fed, links, mix_left, mix_right)
        });
        if let Some(activity) = activity {
            self.meter.observe(Strip::Master, activity);
        }

        let (mut click_left, mut click_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (click_left, click_right) = (&mut click_left[..frames], &mut click_right[..frames]);
        if let Some(source) = source {
            let clicking = self.shared.metronome.load(Ordering::Relaxed);
            self.metronome.locate(source.position, &section);
            for ((click, position), fade) in click_left
                .iter_mut()
                .zip(source.position..)
                .zip(source.fades)
            {
                *click = self.metronome.next_sample(position, clicking) * fade;
            }
        } else if let Some(position) = count_in {
            self.metronome.locate(position, &section);
            for (click, position) in click_left.iter_mut().zip(position..) {
                *click = self.metronome.next_sample(position, true);
            }
        }
        self.click_delay.process(click_left, click_right);
        let (mut heard_left, mut heard_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (heard_left, heard_right) = (&mut heard_left[..frames], &mut heard_right[..frames]);
        let beat = source.map(|_| {
            let length = 60.0 / f64::from(section.tempo) * f64::from(self.sample_rate);
            // Le mixage sort en retard d'autant.
            let late = self.click_delay.length() as f64 / length;
            let (origin, _) = section.bar_at(section.start);
            Beat {
                quarters: quarters - origin - late,
                length,
            }
        });
        self.preview.render(beat, heard_left, heard_right);

        let output = left.iter_mut().zip(right.iter_mut());
        let mixed = mix_left.iter().zip(mix_right.iter());
        let heard = heard_left.iter().zip(heard_right.iter());
        for ((((left, right), (mix_left, mix_right)), click), (heard_left, heard_right)) in
            output.zip(mixed).zip(click_left.iter()).zip(heard)
        {
            let gain = self.master_gain.next_value();
            *left = sanitize((mix_left + heard_left) * gain) + click;
            *right = sanitize((mix_right + heard_right) * gain) + click;
        }
        // Le métronome y passe aussi : rien ne dépasse le plafond.
        let reduction = self.limiter.process(left, right);
        self.meter.observe_limiter(reduction);
    }

    /// Retards des pistes, de chaque étage de bus puis du mixage général, si `change`
    /// s'appliquait.
    fn stage_latencies(&self, change: Option<(Strip, &EffectSettings)>) -> [StageLatency; STAGES] {
        let ahead = |strip: Strip, channel: &Channel| match change {
            Some((changed, effects)) if changed == strip => effects.uses_lookahead(),
            _ => channel.effects().uses_lookahead(),
        };
        let mut tracks = self.tracks.iter().enumerate();
        let stage = |ahead: bool, plugins: Option<usize>| StageLatency {
            lookahead: if ahead { self.lookahead } else { 0 },
            plugins: plugins.unwrap_or(0).min(MAX_PLUGIN_LATENCY),
        };
        let mut stages = [StageLatency::default(); STAGES];
        stages[0] = stage(
            tracks.any(|(index, track)| ahead(Strip::Track(index), &track.channel)),
            self.tracks.iter().map(Track::plugin_latency).max(),
        );
        for (level, latency) in stages[1..=MAX_BUS_CHAIN].iter_mut().enumerate() {
            let buses = self.buses.iter().enumerate();
            let buses = buses.filter(|(index, _)| self.routes.plan().level(*index) == level);
            *latency = stage(
                buses
                    .clone()
                    .any(|(index, channel)| ahead(Strip::Bus(index), channel)),
                buses.map(|(_, channel)| channel.plugin_latency()).max(),
            );
        }
        stages[STAGES - 1] = stage(
            ahead(Strip::Master, &self.master),
            Some(self.master.plugin_latency()),
        );
        stages
    }

    /// Plan des bus une fois la commande faite, si elle change leurs chemins.
    fn next_plan(&self, command: &Command) -> Option<Plan> {
        match *command {
            Command::SetBusOutput { bus, output } if bus < MAX_BUSES => {
                Some(self.routes.plan_with_output(bus, output))
            }
            Command::SetBusSend { bus, to, gain } if bus < MAX_BUSES => {
                Some(self.routes.plan_with_send(bus, to, gain))
            }
            _ => None,
        }
    }

    /// Vrai si la commande déplace le son dans le temps : à faire dans le silence.
    fn changes_latency(&self, command: &Command) -> bool {
        match command {
            Command::SetEffects { strip, effects } => {
                self.stage_latencies(Some((*strip, effects))) != self.stage_latencies(None)
            }
            Command::SetLimiter(settings) => {
                self.limiter.latency_of(settings) != self.limiter.latency()
            }
            // L'ordre de calcul change : un chemin en fondu pourrait se perdre.
            Command::SetBusOutput { .. } | Command::SetBusSend { .. } => self
                .next_plan(command)
                .is_some_and(|plan| !plan.same_levels(self.routes.plan())),
            _ => false,
        }
    }

    /// Exécute les commandes en attente, dans l'ordre. Travail borné :
    /// au plus `COMMANDS_PER_BLOCK` par sous-bloc.
    fn run_commands(&mut self) {
        for _ in 0..COMMANDS_PER_BLOCK {
            let Ok(next) = self.commands.peek() else {
                break;
            };
            if next.breaks_continuity() && !self.transport.is_silent() {
                // La commande reste en tête de file ; on la reprendra au premier
                // sous-bloc qui suit la fin du fondu.
                self.transport.set_ducked(true);
                return;
            }
            if (next.moves_plugin() || self.changes_latency(next))
                && !(self.transport.is_silent() && self.quiet_frames >= self.latency())
            {
                // Attend aussi que les retards se soient vidés.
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
            if matches!(next, Command::SetMonitor(_))
                && self.monitor.as_ref().is_some_and(|old| old.is_running())
            {
                self.monitor_leaving = true;
                return;
            }
            if matches!(next, Command::SetPreview(_)) && self.preview.is_running() {
                // Le temps d'un fondu.
                self.preview.leave();
                return;
            }
            if matches!(next, Command::SetReference(_)) && self.reference.is_heard() {
                self.reference.leave();
                return;
            }
            if let Command::SetBank { track, .. } = next {
                let track = self.tracks.get_mut(*track);
                if track.is_some_and(|track| !track.sampler.make_room()) {
                    // Le temps que l'ancien contenu se taise et soit repris.
                    return;
                }
            }
            if let Command::SetSound { track, .. } = next {
                let track = self.tracks.get(*track);
                let player = track.and_then(|track| track.player.as_ref());
                if player.is_some_and(|player| !player.has_room()) {
                    // L'ancien son n'a pas encore été repris.
                    return;
                }
            }
            let replaces = matches!(
                next,
                Command::SetPlaylist { .. }
                    | Command::SetTempo(_)
                    | Command::SetBank { .. }
                    | Command::SetSound { .. }
                    | Command::SetSoundPlayer { .. }
                    | Command::SetMonitor(_)
                    | Command::SetAutomation { .. }
                    | Command::SetSpace { .. }
                    | Command::SetPreview(_)
                    | Command::SetReference(_)
            );
            if (next.moves_plugin() || replaces) && self.garbage.is_full() {
                // Pas de place pour rendre l'ancien contenu : on attend que l'UI vide.
                return;
            }
            if let Ok(command) = self.commands.pop() {
                self.execute(command);
            }
        }
        self.transport.set_ducked(false);
    }

    /// Transmet les notes et les molettes jouées en direct. Les notes sans piste sont
    /// perdues : elles ne doivent pas sonner plus tard.
    fn play_live(&mut self) {
        let mut started = 0_u128;
        for _ in 0..self.live.waiting() {
            let Some(event) = self.live.peek() else {
                break;
            };
            let track = self.live.track.and_then(|track| self.tracks.get_mut(track));
            let (pitch, velocity) = match event {
                LiveEvent::Note { pitch, velocity } => (pitch, velocity),
                LiveEvent::Control { controller, value } => {
                    self.live.pop();
                    self.live.controls[controller.index()] = controller.clamp(value);
                    if let Some(track) = track {
                        track.set_control(controller, value);
                    }
                    continue;
                }
            };
            let key = 1_u128 << pitch;
            if velocity.is_some() {
                started |= key;
            } else if started & key != 0 {
                // Frappe plus courte qu'un bloc : finie tout de suite, elle ne
                // sonnerait pas. La suite attend le prochain bloc.
                break;
            }
            self.live.pop();
            let Some(track) = track else {
                continue;
            };
            self.live.held[usize::from(pitch)] = velocity.is_some();
            match velocity {
                Some(velocity) => track.play_note(pitch, velocity),
                None => track.stop_note(pitch),
            }
        }
    }

    fn set_live_track(&mut self, track: Option<usize>) {
        if track == self.live.track {
            return;
        }
        let old = self.live.track.and_then(|track| self.tracks.get_mut(track));
        if let Some(old) = old {
            for (pitch, held) in (0..).zip(self.live.held) {
                if held {
                    old.stop_note(pitch);
                }
            }
            old.leave_live();
            old.set_controls(&controls_at_rest());
        }
        // Les molettes n'ont pas bougé : leur position suit sur la nouvelle piste.
        if let Some(new) = track.and_then(|track| self.tracks.get_mut(track)) {
            new.set_controls(&self.live.controls);
        }
        self.live.held.fill(false);
        self.live.track = track;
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
            Command::SetTempo(tempo) => {
                let old = self.transport.set_tempo(tempo);
                self.retire(Some(Retired::Tempo(old)));
            }
            Command::SetLoop(range) => self.transport.set_loop(
                range.filter(|range| range.end.saturating_sub(range.start) >= MIN_LOOP_FRAMES),
            ),
            Command::SetRecording(recording) => self.transport.set_recording(recording),
            Command::CountIn(beats) => self.transport.count_in(beats),
            Command::SetPlaylist { track, playlist } => {
                let retired = match self.tracks.get_mut(track) {
                    Some(track) => track.replace_playlist(playlist),
                    None => playlist,
                };
                self.retire(retired.map(Retired::Playlist));
                self.update_end();
            }
            Command::SetInstrument { track, settings } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_instrument(settings);
                }
                self.update_end();
            }
            Command::SetSoundPlayer { track, player } => {
                let old = match self.tracks.get_mut(track) {
                    Some(track) => track.replace_player(player),
                    None => player,
                };
                self.retire(old.map(Retired::Player));
                self.update_end();
            }
            Command::SetSound { track, sound } => {
                let refused = match self.tracks.get_mut(track) {
                    Some(track) => track.set_sound(sound),
                    None => sound,
                };
                self.retire(refused.map(Retired::Sound));
                self.collect_banks();
                self.update_end();
            }
            Command::SetBank { track, bank } => match self.tracks.get_mut(track) {
                Some(track) => {
                    track.set_bank(bank);
                    self.collect_banks();
                }
                None => self.retire(bank.map(Retired::Bank)),
            },
            Command::SetArp { track, settings } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_arp(settings);
                }
            }
            Command::SetInstrumentPlugin { track, plugin } => {
                let before = self.stage_latencies(None);
                let retired = match self.tracks.get_mut(track) {
                    Some(track) => track.replace_instrument(plugin),
                    None => plugin,
                };
                self.retire(retired.map(Retired::Plugin));
                self.update_latencies(before);
            }
            Command::SetSideOutputs { track, outputs } => {
                let retired = match self.tracks.get_mut(track) {
                    Some(track) => track.replace_side_outputs(outputs),
                    None => outputs,
                };
                self.retire(retired.map(Retired::Side));
                self.update_latencies(self.stage_latencies(None));
            }
            Command::SetPlugin {
                strip,
                slot,
                plugin,
            } => {
                let before = self.stage_latencies(None);
                let retired = match self.channel_mut(strip) {
                    Some(channel) => channel.replace_plugin(slot, plugin),
                    None => plugin,
                };
                self.retire(retired.map(Retired::Plugin));
                self.update_latencies(before);
            }
            Command::PlayNote {
                track,
                pitch,
                velocity,
            } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.play_note(pitch, velocity);
                }
            }
            Command::StopNote { track, pitch } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.stop_note(pitch);
                }
            }
            Command::SetLiveTrack(track) => self.set_live_track(track),
            Command::SetMonitor(source) => {
                self.monitor_leaving = false;
                let old = self.monitor.replace(source);
                self.retire(old.map(Retired::Monitor));
            }
            Command::SetMonitorTrack(track) => self.monitor_wanted = track,
            Command::SetTrackGain { track, gain } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.channel.set_gain(gain);
                }
            }
            Command::SetTrackPan { track, pan } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.channel.set_pan(pan);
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
            Command::SetTrackOutput { track, bus } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_output(bus);
                }
            }
            Command::SetTrackSend { track, bus, gain } => {
                if let Some(track) = self.tracks.get_mut(track) {
                    track.set_send(bus, gain);
                }
            }
            Command::SetBus {
                bus,
                gain,
                pan,
                muted,
            } => {
                if let Some(bus) = self.buses.get_mut(bus) {
                    bus.set_gain(gain);
                    bus.set_pan(pan);
                    bus.set_muted(muted);
                }
            }
            Command::SetBusOutput { bus, output } => {
                let before = self.stage_latencies(None);
                self.routes.set_output(bus, output);
                self.update_latencies(before);
            }
            Command::SetBusSend { bus, to, gain } => {
                let before = self.stage_latencies(None);
                self.routes.set_send(bus, to, gain);
                self.update_latencies(before);
            }
            Command::SetEffects { strip, effects } => self.set_effects(strip, effects),
            Command::SetLimiter(settings) => self.limiter.configure(settings),
            Command::SetPreview(preview) => {
                let old = self.preview.replace(preview);
                self.retire(old.map(Retired::Preview));
            }
            Command::SetScope(strip) => self.scope.strip = strip,
            Command::SetOutputScope(enabled) => self.output_scope.enabled = enabled,
            Command::SetReference(clip) => {
                let old = self.reference.replace(clip);
                self.retire(old.map(Retired::Reference));
            }
            Command::ListenReference(wanted) => self.reference.listen(wanted),
            Command::SetReferenceGain(gain) => self.reference.set_gain(gain),
            Command::SeekReference(frame) => self.reference.seek(frame),
            Command::SetSpace { strip, space } => {
                let old = match self.channel_mut(strip) {
                    Some(channel) => channel.replace_space(space),
                    None => space,
                };
                self.retire(old.map(Retired::Space));
            }
            Command::SetAutomation { strip, automation } => {
                let old = match strip {
                    Strip::Track(index) => match self.tracks.get_mut(index) {
                        Some(track) => track.replace_automation(automation),
                        None => automation,
                    },
                    Strip::Bus(index) => match self.buses.get_mut(index) {
                        Some(bus) => bus.replace_automation(automation),
                        None => automation,
                    },
                    Strip::Master => self.master.replace_automation(automation),
                };
                self.retire(old.map(Retired::Automation));
                self.update_end();
                self.curves_changed = true;
                let automated = self.channels().any(Channel::is_automated);
                self.automated = automated;
            }
        }
    }

    fn update_end(&mut self) {
        self.content_end = self.tracks.iter().map(Track::end).max().unwrap_or(0);
    }

    fn set_effects(&mut self, strip: Strip, effects: EffectSettings) {
        let before = self.stage_latencies(None);
        if let Some(channel) = self.channel_mut(strip) {
            channel.set_effects(effects);
        }
        let (tracks, buses, master) = (&self.tracks, &self.buses, &self.master);
        self.sidechains.connect(
            |track| tracks[track].channel.effects().driver(),
            |rank| buses.get(rank).unwrap_or(master).effects().driver(),
        );
        self.stopwatch.arrange(self.sidechains.depths());
        self.update_latencies(before);
    }

    fn channel_mut(&mut self, strip: Strip) -> Option<&mut Channel> {
        match strip {
            Strip::Track(index) => self.tracks.get_mut(index).map(|track| &mut track.channel),
            Strip::Bus(index) => self.buses.get_mut(index),
            Strip::Master => Some(&mut self.master),
        }
    }

    /// Réaligne tout. Chaque tranche d'un étage attend la plus lente ; un plugin
    /// changé de place peut modifier les attentes sans changer l'étage.
    fn update_latencies(&mut self, before: [StageLatency; STAGES]) {
        let after = self.stage_latencies(None);
        let (tracks, master) = (after[0], after[STAGES - 1]);
        let levels: [StageLatency; MAX_BUS_CHAIN] = std::array::from_fn(|level| after[level + 1]);
        // Retard des bus jusqu'à la sortie de cet étage.
        let through = |level: usize| -> usize {
            let done = levels[..=level].iter();
            done.map(|level| level.total()).sum()
        };
        let all = through(MAX_BUS_CHAIN - 1);
        let plan = *self.routes.plan();
        for track in &mut self.tracks {
            let wait = tracks.plugins.saturating_sub(track.plugin_latency());
            let timing = Timing {
                entry: track.instrument_latency(),
                output: tracks.total(),
            };
            track.channel.set_latency(tracks.lookahead, wait, timing);
            track.set_side_latency(tracks.total().saturating_sub(timing.entry));
        }
        for (index, channel) in self.buses.iter_mut().enumerate() {
            let level = plan.level(index);
            let stage = levels[level];
            let wait = stage.plugins.saturating_sub(channel.plugin_latency());
            let output = tracks.total() + through(level);
            let timing = Timing {
                entry: output - stage.total(),
                output,
            };
            channel.set_latency(stage.lookahead, wait, timing);
        }
        let entry = tracks.total() + all;
        let timing = Timing {
            entry,
            output: entry + master.total(),
        };
        self.master.set_latency(master.lookahead, 0, timing);
        // Un bus peut changer d'étage sans qu'aucun retard ne change.
        self.sidechains.set_latency(|rank| {
            if rank == MASTER {
                all + master.total()
            } else {
                through(plan.level(rank))
            }
        });
        self.routes.set_latencies(levels.map(StageLatency::total));
        if before != after {
            self.direct_delay.set_length(all);
            self.click_delay.set_length(entry + master.total());
        }
    }

    /// Renvoie un objet à l'UI pour destruction.
    fn retire(&mut self, retired: Option<Retired>) {
        if let Some(retired) = retired
            && let Err(PushError::Full(retired)) = self.garbage.push(retired)
        {
            // Inatteignable : `run_commands` a vérifié la place. Une fuite reste
            // préférable à une libération sur le thread audio.
            std::mem::forget(retired);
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
        shared.tempo.store(
            self.transport.section().0.tempo.to_bits(),
            Ordering::Relaxed,
        );
        shared
            .counting
            .store(self.transport.counting(), Ordering::Relaxed);
        let reference = self.reference.position() as u64;
        shared.reference.store(reference, Ordering::Relaxed);
    }
}
