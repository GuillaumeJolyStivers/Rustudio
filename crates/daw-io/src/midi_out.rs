//! Sorties MIDI : pistes jouées par un appareil extérieur, et horloge.
//!
//! Un thread à part envoie les messages au moment où la position qu'ils accompagnent
//! s'entend. Le thread audio ne fait que dater ses tampons dans une file sans verrou.

use daw_core::tr;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use midir::{MidiOutput, MidiOutputConnection};

use crate::conductor::{Conductor, Score, control_message, note_message};
use crate::keys::KeyEvent;
use crate::output::AudioOutput;
use crate::play_clock::PlayClock;

const CLIENT: &str = "Rustudio";
/// Cadence de recherche des appareils branchés ou débranchés.
const SEARCH_INTERVAL: Duration = Duration::from_secs(1);
/// Précision des envois pendant la lecture.
const TICK: Duration = Duration::from_millis(1);
/// Cadence à l'arrêt : les tampons sont datés bien plus tôt qu'ils ne s'entendent.
const IDLE: Duration = Duration::from_millis(5);

/// Le même instant sur l'horloge du système et sur celle du flux audio.
pub(crate) type Clock = (Instant, u64);

/// Nom d'un appareil, sans le numéro que Linux change à chaque branchement.
pub(crate) fn stable_name(name: String) -> String {
    if let Some((stable, number)) = name.rsplit_once(' ')
        && let Some((client, port)) = number.split_once(':')
        && [client, port]
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return stable.to_owned();
    }
    name
}

/// Position du projet entendue à un instant donné.
pub struct Hearing {
    play: PlayClock,
    clock: Clock,
}

impl Hearing {
    pub(crate) fn new(play: PlayClock, clock: Clock) -> Self {
        Self { play, clock }
    }

    /// Recale les deux horloges. À appeler de temps en temps.
    pub fn sync(&mut self, output: &AudioOutput) {
        self.clock = (Instant::now(), output.now());
    }

    /// Boucle du projet, en secondes.
    pub fn set_loop(&mut self, looped: Option<std::ops::Range<f64>>) {
        self.play.set_loop(looped);
    }

    /// En secondes sur la timeline. `None` : rien ne jouait.
    pub fn at(&mut self, instant: Instant) -> Option<f64> {
        self.heard(instant).map(|(position, _)| position)
    }

    /// Avec la position où ce passage a commencé.
    fn heard(&mut self, instant: Instant) -> Option<(f64, f64)> {
        let (origin, nanos) = self.clock;
        let nanos = match instant.checked_duration_since(origin) {
            Some(after) => nanos.saturating_add(after.as_nanos() as u64),
            None => nanos.saturating_sub(origin.duration_since(instant).as_nanos() as u64),
        };
        self.play.at(nanos)
    }
}

pub(crate) enum Order {
    Score(Box<Score>),
    Loop(Option<std::ops::Range<f64>>),
    Sync(Clock),
    Open(String, Box<dyn Output>),
    Close(String),
    /// Joué en direct vers cette sortie et ce canal.
    Live(String, u8, KeyEvent),
    /// Termine les notes jouées en direct.
    Silence,
}

/// Appareil ouvert.
pub(crate) trait Output: Send {
    /// Faux si l'appareil a disparu.
    fn send(&mut self, message: &[u8]) -> bool;
}

impl Output for MidiOutputConnection {
    fn send(&mut self, message: &[u8]) -> bool {
        Self::send(self, message).is_ok()
    }
}

/// Ce que fait le thread d'envoi.
struct Player {
    hearing: Hearing,
    conductor: Conductor,
    outputs: HashMap<String, Box<dyn Output>>,
    /// Notes jouées en direct et encore tenues.
    live: Vec<(String, u8, u8)>,
    lost: Sender<String>,
}

impl Player {
    fn order(&mut self, order: Order) {
        let mut post = post(&mut self.outputs, &self.lost);
        match order {
            Order::Score(score) => self.conductor.set_score(*score, &mut post),
            Order::Loop(looped) => self.hearing.set_loop(looped),
            Order::Sync(clock) => self.hearing.clock = clock,
            Order::Open(name, output) => {
                drop(post);
                self.outputs.insert(name, output);
            }
            Order::Close(name) => {
                drop(post);
                self.outputs.remove(&name);
            }
            Order::Live(port, channel, event) => match event {
                KeyEvent::Note { pitch, velocity } => {
                    post(&port, &note_message(channel, pitch, velocity));
                    let note = (port, channel, pitch);
                    self.live.retain(|held| *held != note);
                    if velocity.is_some() {
                        self.live.push(note);
                    }
                }
                KeyEvent::Control { controller, value } => {
                    let (message, length) = control_message(channel, controller, value);
                    post(&port, &message[..length]);
                }
            },
            Order::Silence => {
                for (port, channel, pitch) in self.live.drain(..) {
                    post(&port, &note_message(channel, pitch, None));
                }
            }
        }
    }

    /// Envoie ce qui est dû. Renvoie vrai si la lecture avance.
    fn advance(&mut self, now: Instant) -> bool {
        let heard = self.hearing.heard(now);
        let mut post = post(&mut self.outputs, &self.lost);
        self.conductor.advance(heard, &mut post);
        heard.is_some()
    }

    fn run(mut self, orders: &Receiver<Order>) {
        // Durée d'un tampon habituel : elle règle la priorité sous macOS et Linux.
        let priority = audio_thread_priority::promote_current_thread_to_real_time(480, 48_000);
        loop {
            // Rien à jouer : dormir jusqu'au prochain ordre.
            if self.conductor.is_idle() {
                match orders.recv() {
                    Ok(order) => self.order(order),
                    Err(_) => break,
                }
            }
            loop {
                match orders.try_recv() {
                    Ok(order) => self.order(order),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.finish();
                        if let Ok(priority) = priority {
                            // Le thread se termine : un échec est sans effet.
                            let _ = audio_thread_priority::demote_current_thread_from_real_time(
                                priority,
                            );
                        }
                        return;
                    }
                }
            }
            if !self.conductor.is_idle() {
                let playing = self.advance(Instant::now());
                std::thread::sleep(if playing { TICK } else { IDLE });
            }
        }
        self.finish();
    }

    /// Rien ne doit continuer de sonner.
    fn finish(&mut self) {
        self.order(Order::Silence);
        let mut post = post(&mut self.outputs, &self.lost);
        self.conductor.advance(None, &mut post);
    }
}

/// Envoie à l'appareil de ce nom ; un appareil qui refuse est oublié.
fn post<'a>(
    outputs: &'a mut HashMap<String, Box<dyn Output>>,
    lost: &'a Sender<String>,
) -> impl FnMut(&str, &[u8]) + use<'a> {
    move |port, message| {
        if let Some(output) = outputs.get_mut(port)
            && !output.send(message)
        {
            outputs.remove(port);
            // Le receveur a pu disparaître avec la fenêtre.
            let _ = lost.send(port.to_owned());
        }
    }
}

/// Les sorties MIDI, vues de l'interface.
pub struct MidiOutputs {
    orders: Sender<Order>,
    lost: Receiver<String>,
    /// Appareils branchés.
    names: Vec<String>,
    /// Appareils demandés ; faux si l'ouverture a échoué.
    opened: Vec<(String, bool)>,
    searched: Option<Instant>,
    /// Dernier contenu envoyé.
    score: Option<Score>,
    looped: Option<std::ops::Range<f64>>,
}

impl MidiOutputs {
    pub fn new(hearing: Hearing) -> Result<Self, String> {
        let (orders, receiver) = channel();
        let (lost, lost_names) = channel();
        let player = Player {
            hearing,
            conductor: Conductor::default(),
            outputs: HashMap::new(),
            live: Vec::new(),
            lost,
        };
        std::thread::Builder::new()
            .name(tr!("sorties MIDI", "MIDI outputs").to_owned())
            .spawn(move || player.run(&receiver))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            orders,
            lost: lost_names,
            names: Vec::new(),
            opened: Vec::new(),
            searched: None,
            score: None,
            looped: None,
        })
    }

    fn order(&self, order: Order) {
        // Le thread ne s'arrête qu'avec nous.
        let _ = self.orders.send(order);
    }

    pub(crate) fn live_orders(&self) -> Sender<Order> {
        self.orders.clone()
    }

    /// Appareils branchés, cherchés au plus une fois par seconde.
    pub fn names(&mut self) -> Result<&[String], String> {
        self.search(false)?;
        Ok(&self.names)
    }

    /// Appareils demandés, et s'ils répondent.
    pub fn opened(&self) -> &[(String, bool)] {
        &self.opened
    }

    fn search(&mut self, now: bool) -> Result<bool, String> {
        let recent = |searched: &Instant| searched.elapsed() < SEARCH_INTERVAL;
        if !now && self.searched.as_ref().is_some_and(recent) {
            return Ok(false);
        }
        self.searched = Some(Instant::now());
        let system = MidiOutput::new(CLIENT).map_err(|error| error.to_string())?;
        let ports = system.ports();
        let names = ports.iter().filter_map(|port| system.port_name(port).ok());
        self.names = names.map(stable_name).collect();
        self.names.dedup();
        Ok(true)
    }

    /// Donne ce qu'il faut jouer, et ouvre les appareils nommés. À appeler à chaque
    /// image : rien ne part si rien ne change.
    pub fn update(
        &mut self,
        output: &AudioOutput,
        score: Score,
        live: Option<&str>,
        looped: Option<std::ops::Range<f64>>,
    ) -> Result<(), String> {
        for name in self.lost.try_iter() {
            self.opened.retain(|(known, _)| *known != name);
        }
        let mut wanted: Vec<&str> = score.parts.iter().map(|part| part.port.as_str()).collect();
        wanted.extend(score.clocks.iter().map(String::as_str));
        wanted.extend(live);
        wanted.sort_unstable();
        wanted.dedup();
        let missing = wanted.iter().any(|name| {
            !self
                .opened
                .iter()
                .any(|(known, open)| known == name && *open)
        });
        let searched = if missing && !wanted.is_empty() {
            self.search(false)
        } else {
            Ok(false)
        };
        let mut closed = Vec::new();
        self.opened.retain(|(name, open)| {
            let kept = wanted.contains(&name.as_str());
            if !kept && *open {
                closed.push(name.clone());
            }
            kept && *open
        });
        // Le nouveau contenu d'abord : il termine les notes des sorties abandonnées.
        if self.score.as_ref() != Some(&score) {
            self.order(Order::Score(Box::new(score.clone())));
        }
        for name in closed {
            self.order(Order::Close(name));
        }
        if self.looped != looped {
            self.order(Order::Loop(looped.clone()));
            self.looped = looped;
        }
        for name in wanted {
            if self.opened.iter().any(|(known, _)| known == name) {
                continue;
            }
            // Une ouverture refusée n'est retentée qu'à la recherche suivante.
            let connection = match searched {
                Ok(true) => connect(name),
                _ => None,
            };
            self.opened.push((name.to_owned(), connection.is_some()));
            if let Some(connection) = connection {
                self.order(Order::Open(name.to_owned(), Box::new(connection)));
            }
        }
        if searched.as_ref().is_ok_and(|searched| *searched) || self.score.is_none() {
            self.order(Order::Sync((Instant::now(), output.now())));
        }
        self.score = Some(score);
        searched.map(|_| ())
    }

    /// Recale l'horloge du thread sur celle du son. À appeler de temps en temps.
    pub fn sync(&self, output: &AudioOutput) {
        self.order(Order::Sync((Instant::now(), output.now())));
    }

    /// Joue une note tout de suite, sans attendre la lecture.
    pub fn play(&self, port: &str, channel: u8, pitch: u8, velocity: Option<f32>) {
        let event = KeyEvent::Note { pitch, velocity };
        self.order(Order::Live(port.to_owned(), channel, event));
    }
}

fn connect(name: &str) -> Option<MidiOutputConnection> {
    let system = MidiOutput::new(CLIENT).ok()?;
    let port = system.ports().into_iter().find(|port| {
        system
            .port_name(port)
            .is_ok_and(|found| stable_name(found) == name)
    })?;
    system.connect(&port, CLIENT).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conductor::ExternalPart;
    use crate::play_clock::tests::{clock, tick};
    use daw_core::TempoMap;
    use daw_core::synth::Note;

    struct Sink(Sender<(Instant, Vec<u8>)>, bool);

    impl Output for Sink {
        fn send(&mut self, message: &[u8]) -> bool {
            self.0.send((Instant::now(), message.to_vec())).is_ok() && self.1
        }
    }

    #[test]
    fn a_linux_port_keeps_its_name() {
        for (name, stable) in [
            (
                "Minilogue:Minilogue MIDI 1 24:0",
                "Minilogue:Minilogue MIDI 1",
            ),
            (
                "Microsoft GS Wavetable Synth",
                "Microsoft GS Wavetable Synth",
            ),
            ("MIDI 2", "MIDI 2"),
        ] {
            assert_eq!(stable_name(name.to_owned()), stable);
        }
    }

    #[test]
    fn the_sending_thread_plays_on_time_and_leaves_nothing_sounding() {
        let (mut feed, play) = clock();
        let origin = Instant::now();
        let (orders, receiver) = channel();
        let (lost, _names) = channel();
        let player = Player {
            hearing: Hearing::new(play, (origin, 1_000_000_000)),
            conductor: Conductor::default(),
            outputs: HashMap::new(),
            live: Vec::new(),
            lost,
        };
        let thread = std::thread::spawn(move || player.run(&receiver));
        let (sink, heard) = channel();
        let score = Score {
            sample_rate: 48_000,
            tempo: TempoMap::constant(120.0),
            parts: vec![ExternalPart {
                port: "synthé".to_owned(),
                notes: (0..20)
                    .map(|index| Note {
                        start: index * 2_400,
                        length: 1_200,
                        pitch: 60,
                        velocity: 1.0,
                    })
                    .chain([Note {
                        start: 24_000,
                        length: 480_000,
                        pitch: 72,
                        velocity: 1.0,
                    }])
                    .collect(),
                ..ExternalPart::default()
            }],
            clocks: Vec::new(),
        };
        orders
            .send(Order::Open("synthé".to_owned(), Box::new(Sink(sink, true))))
            .unwrap();
        orders.send(Order::Score(Box::new(score))).unwrap();
        let live = KeyEvent::Note {
            pitch: 40,
            velocity: Some(1.0),
        };
        orders
            .send(Order::Live("synthé".to_owned(), 1, live))
            .unwrap();
        // Une seconde de lecture, qui s'entend 50 ms après le départ.
        for index in 0..100 {
            let position = f64::from(index + 1) * 0.01;
            feed.push(tick(1.05 + position, position)).unwrap();
            // Un pilote rattrape son retard : sur un ordinateur chargé, des sommeils mis bout
            // à bout dureraient plus que la lecture.
            let next = origin + Duration::from_millis(9) * (index + 1);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        drop(orders);
        thread.join().unwrap();
        let heard: Vec<_> = heard.try_iter().collect();
        let starts: Vec<f64> = heard
            .iter()
            .filter(|(_, message)| message[..2] == [0x90, 60])
            .map(|(at, _)| at.duration_since(origin).as_secs_f64() - 0.05)
            .collect();
        assert!(starts.len() >= 16, "{}", starts.len());
        let mut errors: Vec<f64> = (0..)
            .zip(&starts)
            .map(|(index, at)| (at - f64::from(index) * 0.05).abs())
            .collect();
        errors.sort_by(f64::total_cmp);
        // La médiane : un ordinateur chargé peut retarder quelques envois.
        assert!(errors[errors.len() / 2] < 0.004, "{errors:?}");
        for (status, pitch) in [(0x80, 72), (0x80, 60), (0x81, 40)] {
            assert!(
                heard.iter().any(|(_, m)| m[..2] == [status, pitch]),
                "{pitch}"
            );
        }
    }

    /// Sur la vraie sortie audio, silencieuse. `RUSTUDIO_SECONDES` : durée, 20 par défaut.
    #[test]
    #[ignore = "ouvre la sortie audio de l'ordinateur"]
    fn the_clock_follows_the_real_output() {
        let seconds = std::env::var("RUSTUDIO_SECONDES")
            .ok()
            .and_then(|text| text.parse().ok())
            .unwrap_or(20.0);
        let (mut output, mut engine) = AudioOutput::open(None, None).unwrap();
        let hearing = output.take_hearing().unwrap();
        let mut witness = output.take_hearing().unwrap();
        let (orders, receiver) = channel();
        let (lost, _names) = channel();
        let player = Player {
            hearing,
            conductor: Conductor::default(),
            outputs: HashMap::new(),
            live: Vec::new(),
            lost,
        };
        let thread = std::thread::spawn(move || player.run(&receiver));
        let (sink, heard) = channel();
        let rate = output.info().sample_rate;
        let score = Score {
            sample_rate: rate,
            tempo: TempoMap::constant(120.0),
            parts: Vec::new(),
            clocks: vec!["boîte".to_owned()],
        };
        orders
            .send(Order::Open("boîte".to_owned(), Box::new(Sink(sink, true))))
            .unwrap();
        orders.send(Order::Score(Box::new(score))).unwrap();
        // Un clip muet assez long pour que la lecture avance.
        let silence = Note {
            start: (seconds * 2.0 * f64::from(rate)) as u64,
            length: 1,
            pitch: 0,
            velocity: 0.0,
        };
        let playlist = daw_core::Playlist::new(Vec::new()).with_notes(vec![silence]);
        let command = daw_core::Command::SetPlaylist {
            track: 0,
            playlist: Some(std::sync::Arc::new(playlist)),
        };
        engine.send(command).unwrap();
        engine.send(daw_core::Command::Play).unwrap();
        let start = Instant::now();
        let (mut pulses, mut errors, mut others) = (0_u32, Vec::new(), Vec::new());
        while start.elapsed().as_secs_f64() < seconds {
            std::thread::sleep(Duration::from_millis(200));
            witness.sync(&output);
            orders
                .send(Order::Sync((Instant::now(), output.now())))
                .unwrap();
            for (at, message) in heard.try_iter() {
                if message == [0xf8] {
                    // Position entendue au moment de l'envoi, et celle du battement.
                    if let Some(position) = witness.at(at) {
                        errors.push(position - f64::from(pulses) / 48.0);
                    }
                    pulses += 1;
                } else {
                    others.push(message);
                }
            }
        }
        drop(orders);
        thread.join().unwrap();
        errors.sort_by(|a, b| a.abs().total_cmp(&b.abs()));
        let at = |part: f64| errors[((errors.len() - 1) as f64 * part) as usize] * 1_000.0;
        println!(
            "{pulses} battements, écart médian {:.2} ms, 99 % sous {:.2} ms, pire \
             {:.2} ms, autres {others:?}",
            at(0.5),
            at(0.99).abs(),
            at(1.0)
        );
        assert_eq!(others, [[0xfa]]);
        assert!(at(0.99).abs() < 5.0);
    }

    #[test]
    fn a_lost_device_is_reported() {
        let (sink, _heard) = channel();
        let (lost, names) = channel();
        let mut outputs: HashMap<String, Box<dyn Output>> = HashMap::new();
        outputs.insert("synthé".to_owned(), Box::new(Sink(sink, false)));
        post(&mut outputs, &lost)("synthé", &[0xf8]);
        assert!(outputs.is_empty());
        assert_eq!(names.try_recv().as_deref(), Ok("synthé"));
    }
}
