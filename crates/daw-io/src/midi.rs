//! Claviers MIDI : jeu en direct et enregistrement.
//!
//! Le pilote appelle depuis son propre thread. Chaque note ou mouvement de molette part aussitôt vers le
//! thread audio par une file sans verrou ; pendant une prise, il est aussi daté
//! et envoyé à [`NoteTake`]. Le verrou partagé entre claviers n'est jamais pris par
//! le thread audio.

use daw_core::tr;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use daw_core::{ControlValues, Controller, LiveInput, controls_at_rest};
use midir::{Ignore, MidiInput, MidiInputConnection};
use rtrb::Consumer;
use serde::{Deserialize, Serialize};

use crate::keys::{KeyEvent, Keys};
use crate::midi_out::{MidiOutputs, Order, stable_name};
use crate::output::AudioOutput;
use crate::take::{Anchor, unroll};

const CLIENT: &str = "Rustudio";
/// Cadence de recherche des claviers branchés ou débranchés.
const SEARCH_INTERVAL: Duration = Duration::from_secs(1);
/// Repères moyennés autour d'une note, pour effacer la gigue du pilote.
const REACH_SECONDS: f64 = 0.5;
/// Une note jouée un peu avant le départ compte comme jouée au départ.
const EARLY_SECONDS: f64 = 0.15;

/// Bouton ou curseur d'un contrôleur MIDI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Knob {
    /// Nom de l'appareil.
    pub device: String,
    /// De 0 à 15.
    pub channel: u8,
    /// Numéro du contrôleur MIDI.
    pub number: u8,
}

/// Bouton tourné, de 0 à 1.
#[derive(Debug, Clone, PartialEq)]
pub struct Turn {
    pub knob: Knob,
    pub value: f32,
    pub at: Instant,
}

/// Boutons liés à des réglages : ils ne jouent plus l'instrument.
#[derive(Default)]
struct Knobs {
    linked: Vec<Knob>,
    /// Tous les boutons sont relevés, pour en lier un.
    learning: bool,
    turns: Option<Sender<Turn>>,
}

/// Destination de tous les claviers.
struct Router {
    live: LiveInput,
    take: Option<Sender<(Instant, KeyEvent)>>,
    /// Saisie pas à pas, qui n'attend que les notes.
    steps: Option<Sender<PlayedKey>>,
    knobs: Knobs,
    /// Appareil et canal qui jouent la piste à la place du moteur.
    outside: Option<(Sender<Order>, String, u8)>,
    /// Dernière position des molettes.
    controls: ControlValues,
}

impl Router {
    fn new(live: LiveInput) -> Self {
        Self {
            live,
            take: None,
            steps: None,
            knobs: Knobs::default(),
            outside: None,
            controls: controls_at_rest(),
        }
    }
}

/// Touche enfoncée, avec sa vélocité de 0 à 1, ou relâchée.
pub type PlayedKey = (u8, Option<f32>);

type SharedRouter = Arc<Mutex<Router>>;
type Waker = Arc<dyn Fn() + Send + Sync>;

fn lock(router: &SharedRouter) -> MutexGuard<'_, Router> {
    // Chaque accès laisse les files valides, même interrompu.
    router.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Clavier ouvert, vu du thread du pilote.
struct Keyboard {
    name: String,
    keys: Keys,
    router: SharedRouter,
    wake: Waker,
}

impl Keyboard {
    fn receive(&mut self, message: &[u8], at: Instant) {
        if self.turn(message, at) {
            (self.wake)();
            return;
        }
        let router = &self.router;
        let mut played = false;
        self.keys.receive(message, |event| {
            route(router, at, event);
            played = true;
        });
        if played {
            (self.wake)();
        }
    }

    /// Vrai si c'est un bouton lié à un réglage, ou qui va l'être.
    fn turn(&self, message: &[u8], at: Instant) -> bool {
        let [status, number, value] = *message else {
            return false;
        };
        // Les contrôleurs à partir de 120 sont des ordres, et 64 est la pédale.
        if status & 0xf0 != 0xb0 || number >= 120 || number == 64 {
            return false;
        }
        let router = lock(&self.router);
        let channel = status & 0x0f;
        let same = |knob: &Knob| {
            (knob.channel, knob.number) == (channel, number) && knob.device == self.name
        };
        let Knobs {
            linked,
            learning,
            turns: Some(turns),
        } = &router.knobs
        else {
            return false;
        };
        if !learning && !linked.iter().any(same) {
            return false;
        }
        let turn = Turn {
            knob: Knob {
                device: self.name.clone(),
                channel,
                number,
            },
            value: f32::from(value & 0x7f) / 127.0,
            at,
        };
        turns.send(turn).is_ok()
    }
}

fn route(router: &SharedRouter, at: Instant, event: KeyEvent) {
    let mut router = lock(router);
    match event {
        KeyEvent::Note {
            pitch,
            velocity: Some(velocity),
        } => router.live.play(pitch, velocity),
        KeyEvent::Note {
            pitch,
            velocity: None,
        } => router.live.stop(pitch),
        KeyEvent::Control { controller, value } => {
            router.controls[controller.index()] = value;
            router.live.control(controller, value);
        }
    }
    if let Some((orders, port, channel)) = &router.outside {
        // Le thread d'envoi ne s'arrête qu'avec la sortie audio.
        let _ = orders.send(Order::Live(port.clone(), *channel, event));
    }
    if let Some(take) = &router.take {
        // La prise vient de se terminer : ses notes sont déjà comptées.
        let _ = take.send((at, event));
    }
    if let KeyEvent::Note { pitch, velocity } = event
        && let Some(steps) = &router.steps
    {
        let _ = steps.send((pitch, velocity));
    }
}

impl Drop for Keyboard {
    /// Débranché touches enfoncées ou molette levée : rien ne doit rester.
    fn drop(&mut self) {
        let router = &self.router;
        let at = Instant::now();
        self.keys.reset(|event| route(router, at, event));
    }
}

struct Port {
    id: String,
    name: String,
    /// `None` : ouverture refusée, souvent parce qu'un autre logiciel s'en sert.
    connection: Option<MidiInputConnection<Keyboard>>,
}

/// Tous les claviers branchés, reliés à un moteur.
pub struct MidiInputs {
    router: SharedRouter,
    wake: Waker,
    ports: Vec<Port>,
    searched: Option<Instant>,
    steps: Option<Receiver<PlayedKey>>,
    turns: Receiver<Turn>,
}

impl MidiInputs {
    /// `wake` est appelé à chaque note, depuis le thread du pilote. Aucun clavier
    /// n'est ouvert avant [`Self::search`].
    pub fn new(live: LiveInput, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, turns) = channel();
        let mut router = Router::new(live);
        router.knobs.turns = Some(sender);
        Self {
            router: Arc::new(Mutex::new(router)),
            wake: Arc::new(wake),
            ports: Vec::new(),
            searched: None,
            steps: None,
            turns,
        }
    }

    /// Ouvre les claviers apparus et oublie ceux qui ont disparu. À appeler
    /// régulièrement : la recherche n'a lieu qu'une fois par seconde.
    pub fn search(&mut self) -> Result<(), String> {
        if self
            .searched
            .is_some_and(|searched| searched.elapsed() < SEARCH_INTERVAL)
        {
            return Ok(());
        }
        self.searched = Some(Instant::now());
        let system = MidiInput::new(CLIENT).map_err(|error| error.to_string())?;
        let found = system.ports();
        self.ports
            .retain(|port| found.iter().any(|found| found.id() == port.id));
        for port in found {
            let id = port.id();
            if self.ports.iter().any(|known| known.id == id) {
                continue;
            }
            // Débranché entre-temps.
            let Ok(name) = system.port_name(&port).map(stable_name) else {
                continue;
            };
            let mut input = MidiInput::new(CLIENT).map_err(|error| error.to_string())?;
            input.ignore(Ignore::All);
            let keyboard = Keyboard {
                name: name.clone(),
                keys: Keys::new(),
                router: Arc::clone(&self.router),
                wake: Arc::clone(&self.wake),
            };
            let connection = input.connect(
                &port,
                CLIENT,
                |_, message, keyboard: &mut Keyboard| keyboard.receive(message, Instant::now()),
                keyboard,
            );
            self.ports.push(Port {
                id,
                name,
                connection: connection.ok(),
            });
        }
        Ok(())
    }

    /// Libère tous les claviers.
    pub fn close(&mut self) {
        self.ports.clear();
        self.searched = None;
    }

    /// Claviers branchés ; faux si l'ouverture a échoué.
    pub fn names(&self) -> impl Iterator<Item = (&str, bool)> {
        self.ports
            .iter()
            .map(|port| (port.name.as_str(), port.connection.is_some()))
    }

    /// Relève ou non les notes jouées, pour la saisie pas à pas.
    pub fn listen(&mut self, on: bool) {
        if on != self.steps.is_some() {
            let (sender, receiver) = on.then(channel).unzip();
            lock(&self.router).steps = sender;
            self.steps = receiver;
        }
    }

    /// Boutons liés à des réglages. `learning` : relève tous les boutons.
    pub fn set_knobs(&self, linked: Vec<Knob>, learning: bool) {
        let mut router = lock(&self.router);
        router.knobs.linked = linked;
        router.knobs.learning = learning;
    }

    /// Boutons tournés depuis le dernier appel.
    pub fn turns(&self) -> impl Iterator<Item = Turn> {
        self.turns.try_iter()
    }

    /// Envoie aussi ce qui est joué à cet appareil, sur ce canal.
    pub fn play_outside(&self, outputs: &MidiOutputs, outside: Option<(&str, u8)>) {
        let mut router = lock(&self.router);
        let known = router.outside.as_ref();
        if known.map(|(_, port, channel)| (port.as_str(), *channel)) == outside {
            return;
        }
        let orders = outputs.live_orders();
        // Les touches encore enfoncées jouaient l'ancien appareil.
        let _ = orders.send(Order::Silence);
        router.outside = outside.map(|(port, channel)| (orders, port.to_owned(), channel));
    }

    /// Notes jouées depuis le dernier appel.
    pub fn played(&self) -> impl Iterator<Item = PlayedKey> {
        self.steps.iter().flat_map(Receiver::try_iter)
    }

    /// Commence à noter ce qui est joué. `output` date la lecture. `looped` :
    /// durée de la boucle lue pendant la prise, en échantillons.
    pub fn start_take(
        &self,
        output: &AudioOutput,
        looped: Option<u64>,
    ) -> Result<NoteTake, String> {
        let clock = (Instant::now(), output.now());
        let anchors = Arc::clone(&output.note_anchors);
        let sample_rate = output.info().sample_rate;
        NoteTake::start(&self.router, anchors, clock, sample_rate, looped)
    }
}

/// Note enregistrée, en secondes sur la timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordedNote {
    pub start: f64,
    pub length: f64,
    pub pitch: u8,
    pub velocity: f32,
}

/// Molette ou contrôleur bougé, en secondes sur la timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordedControl {
    pub time: f64,
    pub controller: Controller,
    pub value: f32,
}

/// Ce qui a été joué pendant une prise, trié.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Performance {
    pub notes: Vec<RecordedNote>,
    pub controls: Vec<RecordedControl>,
    /// Position entendue à l'arrêt ; 0 si rien n'a été lu.
    pub end: f64,
}

/// Enregistrement de notes en cours. Le détruire l'abandonne.
pub struct NoteTake {
    router: SharedRouter,
    events: Receiver<(Instant, KeyEvent)>,
    /// Position des molettes au début de la prise.
    controls: ControlValues,
    feed: Arc<Mutex<Consumer<Anchor>>>,
    anchors: Vec<Anchor>,
    /// Le même instant sur l'horloge du système et sur celle du flux audio.
    clock: (Instant, u64),
    sample_rate: u32,
    looped: Option<u64>,
}

impl NoteTake {
    fn start(
        router: &SharedRouter,
        feed: Arc<Mutex<Consumer<Anchor>>>,
        clock: (Instant, u64),
        sample_rate: u32,
        looped: Option<u64>,
    ) -> Result<Self, String> {
        {
            // Oublie les repères d'avant la prise.
            let mut feed = feed.try_lock().map_err(|_| {
                tr!(
                    "la prise précédente n'est pas terminée",
                    "the previous take is not finished"
                )
            })?;
            while feed.pop().is_ok() {}
        }
        let (sender, events) = channel();
        let controls = {
            let mut router = lock(router);
            router.take = Some(sender);
            router.controls
        };
        Ok(Self {
            router: Arc::clone(router),
            events,
            controls,
            feed,
            anchors: Vec::new(),
            clock,
            sample_rate,
            looped,
        })
    }

    /// Relève les repères de lecture. À appeler plusieurs fois par minute.
    pub fn poll(&mut self) {
        if let Ok(mut feed) = self.feed.try_lock() {
            while let Ok(anchor) = feed.pop() {
                self.anchors.push(anchor);
            }
        }
    }

    /// Termine la prise, commencée à la position `from` en secondes. Les touches
    /// encore enfoncées s'arrêtent maintenant. Dans une boucle, chaque passage est
    /// daté à la suite du précédent, comme si la lecture n'était jamais revenue.
    pub fn finish(mut self, from: f64) -> Performance {
        let stopped = Instant::now();
        lock(&self.router).take = None;
        self.poll();
        unroll(&mut self.anchors, self.looped, self.sample_rate);
        let mut recorded = Vec::new();
        let mut controls = Vec::new();
        // Dernière position de chaque molette avant le début.
        let mut initial = self.controls;
        let mut held: [Option<(Instant, f32)>; 128] = [None; 128];
        for (at, event) in self.events.try_iter() {
            let (pitch, velocity) = match event {
                KeyEvent::Note { pitch, velocity } => (pitch, velocity),
                KeyEvent::Control { controller, value } => {
                    match self.heard_at(at).filter(|time| *time > from) {
                        Some(time) => controls.push(RecordedControl {
                            time,
                            controller,
                            value,
                        }),
                        None => initial[controller.index()] = value,
                    }
                    continue;
                }
            };
            let key = &mut held[usize::from(pitch & 0x7f)];
            if let Some((start, velocity)) = key.take() {
                recorded.extend(self.place(from, pitch, velocity, start, at));
            }
            *key = velocity.map(|velocity| (at, velocity));
        }
        for (pitch, key) in (0..).zip(held) {
            if let Some((start, velocity)) = key {
                recorded.extend(self.place(from, pitch, velocity, start, stopped));
            }
        }
        recorded.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
        // Une molette déjà levée au départ l'est dès le début de la prise. Prise sans
        // lecture : rien ne peut être placé.
        if !self.anchors.is_empty() {
            for controller in Controller::all() {
                let value = initial[controller.index()];
                if value != controller.rest() {
                    controls.push(RecordedControl {
                        time: from,
                        controller,
                        value,
                    });
                }
            }
        }
        controls.sort_by(|a, b| a.time.total_cmp(&b.time));
        let end = self.anchors.last().map_or(0, |anchor| anchor.position);
        Performance {
            notes: recorded,
            controls,
            end: end as f64 / f64::from(self.sample_rate),
        }
    }

    /// `None` si la note a été jouée avant la prise.
    fn place(
        &self,
        from: f64,
        pitch: u8,
        velocity: f32,
        start: Instant,
        end: Instant,
    ) -> Option<RecordedNote> {
        let heard = self.heard_at(start)?;
        if heard < from - EARLY_SECONDS {
            return None;
        }
        Some(RecordedNote {
            start: heard.max(from),
            length: end.saturating_duration_since(start).as_secs_f64(),
            pitch,
            velocity,
        })
    }

    /// Position du projet, en secondes, entendue à cet instant.
    fn heard_at(&self, instant: Instant) -> Option<f64> {
        let (origin, nanos) = self.clock;
        let elapsed = match instant.checked_duration_since(origin) {
            Some(after) => after.as_secs_f64(),
            None => -origin.duration_since(instant).as_secs_f64(),
        };
        // Tout est compté depuis le début de la prise, pour garder la précision.
        let time = |anchor: &Anchor| (anchor.heard as f64 - nanos as f64) / 1.0e9;
        let first = self
            .anchors
            .partition_point(|anchor| time(anchor) < elapsed - REACH_SECONDS);
        let last = self
            .anchors
            .partition_point(|anchor| time(anchor) <= elapsed + REACH_SECONDS);
        let mut offsets: Vec<f64> = self.anchors[first..last.max(first)]
            .iter()
            .map(|anchor| anchor.position as f64 / f64::from(self.sample_rate) - time(anchor))
            .collect();
        offsets.sort_by(f64::total_cmp);
        Some(elapsed + offsets.get(offsets.len() / 2)?)
    }
}

impl Drop for NoteTake {
    fn drop(&mut self) {
        lock(&self.router).take = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use daw_core::synth::Note;
    use daw_core::{AudioProcessor, Command, EngineHandle, Playlist, Region, create_engine};
    use rtrb::{Producer, RingBuffer};

    const RATE: u32 = 48_000;
    const BLOCK: usize = 480;

    /// Moteur, clavier et prise réels ; seuls les pilotes sont simulés, sur une
    /// horloge avancée à la main.
    struct Studio {
        handle: EngineHandle,
        processor: AudioProcessor,
        router: SharedRouter,
        keyboard: Keyboard,
        anchors: Producer<Anchor>,
        feed: Arc<Mutex<Consumer<Anchor>>>,
        origin: Instant,
        rendered: u64,
        output: Vec<f32>,
    }

    /// Retard entre le calcul d'un tampon et son écoute.
    const DELAY: f64 = 0.03;

    impl Studio {
        fn new() -> Self {
            let (mut handle, processor) = create_engine(RATE);
            let live = handle.take_live_input().unwrap();
            assert!(handle.take_live_input().is_none());
            let router = Arc::new(Mutex::new(Router::new(live)));
            let (anchors, feed) = RingBuffer::new(8_192);
            Self {
                handle,
                processor,
                keyboard: Keyboard {
                    name: "clavier".to_owned(),
                    keys: Keys::new(),
                    router: Arc::clone(&router),
                    wake: Arc::new(|| {}),
                },
                router,
                anchors,
                feed: Arc::new(Mutex::new(feed)),
                origin: Instant::now() - Duration::from_secs(100),
                rendered: 0,
                output: Vec::new(),
            }
        }

        fn now(&self) -> f64 {
            self.rendered as f64 / f64::from(RATE)
        }

        /// Date `seconds` après l'origine.
        fn at(&self, seconds: f64) -> Instant {
            self.origin + Duration::from_secs_f64(seconds)
        }

        fn send(&mut self, command: Command) {
            self.handle.send(command).unwrap();
        }

        /// Rend un tampon et note son repère, avec une gigue de ±2 ms.
        fn render(&mut self) {
            let (mut left, mut right) = ([0.0; BLOCK], [0.0; BLOCK]);
            assert_no_alloc::assert_no_alloc(|| self.processor.process(&mut left, &mut right));
            self.output.extend(left);
            self.rendered += BLOCK as u64;
            if let Some(position) = self.processor.playing_position() {
                let jitter = (self.rendered / BLOCK as u64 * 7 % 5) as f64 * 0.001 - 0.002;
                let heard = ((self.now() + DELAY + jitter) * 1.0e9) as u64;
                self.anchors.push(Anchor { heard, position }).unwrap();
            }
        }

        fn render_until(&mut self, seconds: f64) {
            while self.now() < seconds {
                self.render();
            }
        }

        fn take(&self) -> NoteTake {
            self.looped_take(None)
        }

        fn looped_take(&self, looped: Option<u64>) -> NoteTake {
            let clock = (self.origin, 0);
            let feed = Arc::clone(&self.feed);
            NoteTake::start(&self.router, feed, clock, RATE, looped).unwrap()
        }
    }

    fn peak(samples: &[f32]) -> f32 {
        samples
            .iter()
            .fold(0.0, |peak, sample| peak.max(sample.abs()))
    }

    #[test]
    fn a_played_phrase_comes_back_identical() {
        let mut studio = Studio::new();
        studio.send(Command::SetLiveTrack(Some(0)));
        studio.send(Command::SetRecording(true));
        studio.send(Command::Play);
        let mut take = studio.take();
        // (départ, durée, hauteur, vélocité) entendus dans le projet.
        let phrase = [
            (0.0, 0.31, 60, 100),
            (0.523, 0.2, 64, 1),
            (0.523, 0.4, 67, 127),
            (1.234_5, 0.05, 60, 64),
            (2.0, 5.0, 72, 90),
        ];
        let mut messages: Vec<(f64, [u8; 3])> = Vec::new();
        for (start, length, pitch, velocity) in phrase {
            messages.push((start, [0x90, pitch, velocity]));
            messages.push((start + length, [0x80, pitch, 0]));
        }
        messages.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (time, message) in messages.iter().filter(|(time, _)| *time < 3.0) {
            // Le musicien suit ce qu'il entend, donc avec le retard de la sortie.
            studio.render_until(time + DELAY);
            let at = studio.at(time + DELAY);
            studio.keyboard.receive(message, at);
        }
        studio.render_until(3.5);
        take.poll();
        // `finish` arrête la dernière note à l'heure réelle : bien plus tard.
        let recorded = take.finish(0.0).notes;
        assert_eq!(recorded.len(), phrase.len());
        for (note, (start, length, pitch, velocity)) in recorded.iter().zip(phrase) {
            assert!((note.start - start).abs() < 0.001, "{note:?}");
            assert_eq!(note.pitch, pitch);
            assert!((note.velocity * 127.0 - f32::from(velocity)).abs() < 0.01);
            if start < 2.0 {
                assert!((note.length - length).abs() < 1.0e-6, "{note:?}");
            } else {
                assert!(note.length > 1.0);
            }
        }

        // Rejouée par la timeline : les mêmes sons, aux mêmes instants que joués.
        let notes = recorded.iter().map(|note| Note {
            start: (note.start * f64::from(RATE)).round() as u64,
            length: (note.length.min(1.0) * f64::from(RATE)).round() as u64,
            pitch: note.pitch,
            velocity: note.velocity,
        });
        let playlist = Playlist::new(Vec::<Region>::new()).with_notes(notes.collect());
        let mut replay = Studio::new();
        replay.send(Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        });
        replay.send(Command::Play);
        replay.render_until(1.9);
        let first = |samples: &[f32], from: f64| {
            let from = (from * f64::from(RATE)) as usize;
            let found = samples[from..].iter().position(|s| s.abs() > 1.0e-3);
            (from + found.unwrap()) as f64 / f64::from(RATE)
        };
        let replayed = first(&replay.output, 1.15);
        assert!((replayed - 1.234_5).abs() < 0.002, "{replayed}");
    }

    #[test]
    fn every_pass_of_a_loop_follows_the_previous_one() {
        let mut studio = Studio::new();
        // Une boucle de 0,75 s, entre 0,5 et 1,25 s.
        studio.send(Command::SetLoop(Some(24_000..60_000)));
        studio.send(Command::SetRecording(true));
        studio.send(Command::Play);
        let mut take = studio.looped_take(Some(36_000));
        // Au même endroit de quatre passages : juste avant et juste après le retour.
        let times: Vec<f64> = (0..4)
            .map(|pass| 0.75 * f64::from(pass))
            .flat_map(|shift| [0.51 + shift, 1.24 + shift])
            .collect();
        for time in &times {
            studio.render_until(time + DELAY);
            let at = studio.at(time + DELAY);
            studio.keyboard.receive(&[0x90, 60, 100], at);
            studio.keyboard.receive(&[0x80, 60, 0], at);
        }
        studio.render_until(4.0);
        take.poll();
        let played = take.finish(0.0);
        assert!((played.end - 4.0).abs() < 0.02, "{}", played.end);
        let notes = played.notes;
        assert_eq!(notes.len(), times.len());
        for (note, time) in notes.iter().zip(times) {
            assert!((note.start - time).abs() < 0.001, "{note:?} {time}");
        }
    }

    #[test]
    fn played_keys_are_heard_only_while_listened_to() {
        let mut studio = Studio::new();
        let mut inputs = MidiInputs {
            router: Arc::clone(&studio.router),
            wake: Arc::new(|| {}),
            ports: Vec::new(),
            searched: None,
            steps: None,
            turns: channel().1,
        };
        let now = studio.origin;
        studio.keyboard.receive(&[0x90, 60, 127], now);
        assert_eq!(inputs.played().count(), 0);
        inputs.listen(true);
        studio.keyboard.receive(&[0x90, 62, 127], now);
        studio.keyboard.receive(&[0xe0, 0, 80], now);
        studio.keyboard.receive(&[0x80, 62, 0], now);
        // Rappelé à chaque image : rien ne se perd.
        inputs.listen(true);
        let played: Vec<_> = inputs.played().collect();
        assert_eq!(played, [(62, Some(1.0)), (62, None)]);
        inputs.listen(false);
        studio.keyboard.receive(&[0x90, 64, 127], now);
        assert_eq!(inputs.played().count(), 0);
    }

    #[test]
    fn a_linked_knob_moves_its_setting_instead_of_the_instrument() {
        let mut studio = Studio::new();
        let (sender, turns) = channel();
        lock(&studio.router).knobs.turns = Some(sender);
        let inputs = MidiInputs {
            router: Arc::clone(&studio.router),
            wake: Arc::new(|| {}),
            ports: Vec::new(),
            searched: None,
            steps: None,
            turns,
        };
        let now = studio.origin;
        let take = studio.take();
        studio.keyboard.receive(&[0xb3, 21, 127], now);
        assert_eq!(inputs.turns().count(), 0);
        // En apprentissage, tout bouton compte, sauf la pédale et les ordres.
        inputs.set_knobs(Vec::new(), true);
        for message in [[0xb3, 21, 127], [0xb3, 64, 127], [0xb3, 123, 0]] {
            studio.keyboard.receive(&message, now);
        }
        let turned: Vec<_> = inputs.turns().collect();
        assert_eq!(turned.len(), 1);
        assert_eq!((turned[0].knob.channel, turned[0].knob.number), (3, 21));
        inputs.set_knobs(vec![turned[0].knob.clone()], false);
        studio.keyboard.receive(&[0xb3, 21, 0], now);
        // Un autre canal n'est pas lié.
        studio.keyboard.receive(&[0xb4, 21, 0], now);
        let values: Vec<_> = inputs.turns().map(|turn| turn.value).collect();
        assert_eq!(values, [0.0]);
        // Seuls les deux messages non liés ont joué l'instrument.
        assert_eq!(take.events.try_iter().count(), 2);
    }

    #[test]
    fn a_wheel_gesture_is_recorded_as_played() {
        let mut studio = Studio::new();
        // Modulation déjà levée avant la prise, molette bougée pendant le décompte.
        let now = studio.at(0.0);
        studio.keyboard.receive(&[0xb0, 1, 127], now);
        let mut take = studio.take();
        studio.send(Command::SetRecording(true));
        studio.send(Command::CountIn(4));
        studio.send(Command::Play);
        studio.render_until(1.0);
        let at = studio.at(1.0);
        studio.keyboard.receive(&[0xe0, 0, 80], at);
        // Le décompte dure 2 s.
        let gesture: Vec<(f64, u8)> = (0..40)
            .map(|step| (0.25 + 0.013 * f64::from(step), 80 - step as u8))
            .collect();
        for (time, value) in &gesture {
            studio.render_until(2.0 + time + DELAY);
            let at = studio.at(2.0 + time + DELAY);
            studio.keyboard.receive(&[0xe0, 0, *value], at);
        }
        studio.render_until(3.5);
        take.poll();
        let played = take.finish(0.0);
        assert!(played.notes.is_empty());
        let bend = |value: u8| (f32::from(value) - 64.0) / 64.0;
        let first: Vec<_> = played.controls[..2]
            .iter()
            .map(|point| (point.time, point.controller, point.value))
            .collect();
        assert_eq!(
            first,
            [
                (0.0, Controller::MODULATION, 1.0),
                (0.0, Controller::PITCH_BEND, bend(80))
            ]
        );
        // Le premier geste répète la valeur du décompte : rien de neuf à noter.
        let points = &played.controls[2..];
        assert_eq!(points.len(), gesture.len() - 1);
        for (point, (time, value)) in points.iter().zip(&gesture[1..]) {
            assert_eq!(point.value, bend(*value));
            assert!((point.time - time).abs() < 0.001, "{point:?} {time}");
        }
    }

    #[test]
    fn notes_before_the_start_are_pulled_in_or_dropped() {
        let mut studio = Studio::new();
        let take = studio.take();
        studio.render_until(0.5);
        for (time, pitch) in [(0.2, 50), (0.45, 52)] {
            let at = studio.at(time);
            studio.keyboard.receive(&[0x90, pitch, 80], at);
        }
        studio.send(Command::SetRecording(true));
        studio.send(Command::Play);
        studio.render_until(1.0);
        let recorded = take.finish(0.0).notes;
        assert_eq!(recorded.len(), 1);
        assert_eq!((recorded[0].pitch, recorded[0].start), (52, 0.0));
        // Sans lecture, rien ne peut être placé.
        assert_eq!(studio.take().finish(0.0), Performance::default());
    }

    #[test]
    fn the_armed_track_sounds_and_every_note_ends() {
        let mut studio = Studio::new();
        let now = Instant::now();
        // Aucune piste armée : la note est perdue, pas mise en attente.
        studio.keyboard.receive(&[0x90, 60, 100], now);
        studio.render_until(0.1);
        studio.send(Command::SetLiveTrack(Some(3)));
        studio.render_until(0.2);
        assert_eq!(peak(&studio.output), 0.0);
        studio.keyboard.receive(&[0x90, 62, 100], now);
        studio.render_until(0.5);
        assert!(peak(&studio.output[19_200..]) > 0.05);
        // Piste désarmée touche enfoncée.
        studio.send(Command::SetLiveTrack(None));
        studio.render_until(2.0);
        assert_eq!(peak(&studio.output[90_000..]), 0.0);
        // Clavier débranché touche enfoncée.
        studio.send(Command::SetLiveTrack(Some(3)));
        studio.keyboard.receive(&[0x90, 64, 100], now);
        studio.render_until(2.3);
        assert!(peak(&studio.output[100_000..]) > 0.05);
        let router = Arc::clone(&studio.router);
        studio.keyboard = Keyboard {
            name: "clavier".to_owned(),
            keys: Keys::new(),
            router,
            wake: Arc::new(|| {}),
        };
        studio.render_until(4.0);
        assert_eq!(peak(&studio.output[185_000..]), 0.0);
    }

    #[test]
    fn a_very_short_hit_is_heard() {
        let mut studio = Studio::new();
        studio.send(Command::SetLiveTrack(Some(0)));
        let now = Instant::now();
        studio.keyboard.receive(&[0x99, 60, 127], now);
        studio.keyboard.receive(&[0x89, 60, 0], now);
        studio.render_until(2.0);
        assert!(peak(&studio.output) > 0.05);
        assert_eq!(peak(&studio.output[90_000..]), 0.0);
    }

    #[test]
    fn keyboards_can_be_listed() {
        // Avec ou sans clavier branché ; n'en ouvre aucun. Une machine de test sans
        // aucun service MIDI refuse la connexion.
        let Ok(system) = MidiInput::new(CLIENT) else {
            return;
        };
        for port in system.ports() {
            assert!(!system.port_name(&port).unwrap().is_empty());
        }
    }
}
