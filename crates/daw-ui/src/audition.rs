//! Écoute d'un fichier avant de l'ajouter au projet : tempo d'une boucle, décodage à
//! part, et envoi au moteur.

use daw_core::trf;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use daw_core::{Command, Preview};
use daw_io::{Shape, load_excerpt};
use eframe::egui::Context;

use crate::media::file_name;

/// Au-delà, seul le début s'écoute, et le son n'est pas une boucle.
pub const MAX_SECONDS: f64 = 60.0;
/// Tempos supposés d'une boucle, une octave.
const USUAL: std::ops::Range<f64> = 80.0..160.0;
/// Tempos que peut annoncer un nom de fichier.
const NAMED: std::ops::RangeInclusive<f64> = 40.0..=240.0;
/// Plus long écart entre une boucle et un nombre entier de temps, en temps.
const LOOSE: f64 = 0.05;
/// Écart toléré entre le tempo mesuré et un tempo rond.
const ROUND: f64 = 0.02;

/// Tempo d'une boucle de `seconds` qui compte 2, 4, 8, 16… temps, le plus proche de `near`.
pub fn tempo_near(seconds: f64, near: f64) -> f64 {
    let beats = (seconds * near / 60.0).max(1.0).log2().round().exp2();
    beats * 60.0 / seconds.max(1.0e-3)
}

/// Tempo d'une boucle, d'après son nom et sa durée. `None` : rien ne dit que c'en est une.
pub fn guess(name: &str, seconds: f64) -> Option<f64> {
    if !(0.5..=MAX_SECONDS).contains(&seconds) {
        return None;
    }
    let whole = |tempo: &f64| {
        let beats = seconds * tempo / 60.0;
        beats >= 1.95 && (beats - beats.round()).abs() <= LOOSE
    };
    let name = name.to_lowercase();
    if let Some(tempo) = named_tempos(&name).into_iter().find(whole) {
        return Some(tempo);
    }
    let tempo = tempo_near(seconds, (USUAL.start * USUAL.end).sqrt());
    let long = seconds * tempo / 60.0 >= 3.0;
    let round = (tempo - tempo.round()).abs() <= ROUND;
    let called = ["loop", "boucle"].iter().any(|word| name.contains(word));
    match (long && USUAL.contains(&tempo), round) {
        (true, true) => Some(tempo.round()),
        (true, false) if called => Some(tempo),
        _ => None,
    }
}

/// Nombres du nom qui peuvent être un tempo ; d'abord ceux que « bpm » accompagne.
fn named_tempos(name: &str) -> Vec<f64> {
    let stem = Path::new(name)
        .file_stem()
        .map_or(name.into(), |stem| stem.to_string_lossy());
    let words: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let number = |word: &str| {
        let tempo = word.parse().ok();
        tempo.filter(|tempo| NAMED.contains(tempo))
    };
    let mut sure = Vec::new();
    let mut maybe = Vec::new();
    for (index, word) in words.iter().enumerate() {
        let around = [index.checked_sub(1), Some(index + 1)];
        let beside = around
            .iter()
            .flatten()
            .any(|near| words.get(*near) == Some(&"bpm"));
        let bare = word
            .strip_suffix("bpm")
            .or_else(|| word.strip_prefix("bpm"));
        if let Some(tempo) = bare.and_then(number) {
            sure.push(tempo);
        } else if let Some(tempo) = number(word) {
            if beside { &mut sure } else { &mut maybe }.push(tempo);
        }
    }
    sure.append(&mut maybe);
    sure
}

/// Longueur en noires d'une boucle : un nombre entier.
pub fn quarters(seconds: f64, tempo: f64) -> f64 {
    (seconds * tempo / 60.0).round().max(1.0)
}

/// Ce qu'on sait du fichier écouté.
#[derive(Debug, Clone, PartialEq)]
pub struct Sound {
    pub path: PathBuf,
    /// Durée d'origine, ou de l'extrait.
    pub seconds: f64,
    /// Entendu jusqu'au bout.
    pub whole: bool,
    /// Tempo d'origine d'une boucle.
    pub tempo: Option<f64>,
}

/// Ce que le décodeur prépare.
#[derive(Debug, Clone, PartialEq)]
struct Order {
    path: PathBuf,
    sample_rate: u32,
    project: f64,
    /// Tempo choisi à la main ; `Some(None)` : pas une boucle.
    choice: Option<Option<f64>>,
}

struct Prepared {
    sound: Sound,
    preview: Preview,
}

/// Décodage en cours. Le détruire l'abandonne.
struct Loading {
    order: Order,
    result: Receiver<Result<Prepared, String>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct Audition {
    /// Fichier à faire entendre.
    wanted: Option<PathBuf>,
    loading: Option<Loading>,
    /// Ce que joue le moteur.
    playing: Option<Order>,
    /// Fin d'un son joué une seule fois.
    until: Option<Instant>,
    /// Dernier fichier choisi, écouté ou non.
    pub sound: Option<Sound>,
    choices: HashMap<PathBuf, Option<f64>>,
}

impl Audition {
    /// Écoute un fichier, ou l'arrête s'il s'entend déjà.
    pub fn toggle(&mut self, path: &Path) {
        if self.is_heard(path) {
            self.stop();
            return;
        }
        self.wanted = Some(path.to_owned());
        // Le redire depuis le début, même s'il vient de finir.
        self.playing = None;
        self.loading = None;
        if self.sound.as_ref().is_none_or(|sound| sound.path != path) {
            self.sound = None;
        }
    }

    pub fn stop(&mut self) {
        self.wanted = None;
    }

    pub fn is_heard(&self, path: &Path) -> bool {
        self.wanted.as_deref() == Some(path)
    }

    /// Le moteur a changé : il ne joue plus rien.
    pub fn forget_engine(&mut self) {
        self.playing = None;
    }

    /// Dit si le son choisi est une boucle, et son tempo.
    pub fn choose(&mut self, tempo: Option<f64>) {
        if let Some(sound) = &mut self.sound {
            sound.tempo = tempo;
            self.choices.insert(sound.path.clone(), tempo);
        }
    }

    /// Tempo d'un fichier de cette durée, si c'est une boucle.
    pub fn tempo_of(&self, path: &Path, seconds: f64) -> Option<f64> {
        let choice = self.choices.get(path).copied();
        choice.unwrap_or_else(|| guess(&file_name(path), seconds))
    }

    /// Prépare ce qu'il faut entendre. `project` : tempo à la tête de lecture ; `settled` :
    /// aucun réglage n'est en cours.
    pub fn update(
        &mut self,
        ctx: &Context,
        sample_rate: u32,
        project: f64,
        settled: bool,
    ) -> Result<Option<Command>, String> {
        if self.until.is_some_and(|until| Instant::now() >= until) {
            self.wanted = None;
        }
        let Some(path) = self.wanted.clone() else {
            self.loading = None;
            self.until = None;
            let was = self.playing.take();
            return Ok(was.map(|_| Command::SetPreview(None)));
        };
        let order = Order {
            choice: self.choices.get(&path).copied(),
            path,
            sample_rate,
            project,
        };
        if let Some(loading) = &self.loading {
            match loading.result.try_recv() {
                Ok(result) => {
                    let done = loading.order.clone();
                    self.loading = None;
                    let prepared = result.inspect_err(|_| self.wanted = None)?;
                    return Ok(Some(self.start(done, prepared)));
                }
                Err(TryRecvError::Disconnected) => {
                    self.loading = None;
                    self.wanted = None;
                    return Err(trf!(
                        "{} : le décodeur s'est arrêté", "{}: the decoder has stopped";
                        file_name(&order.path)
                    ));
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let latest = self.loading.as_ref().map(|loading| &loading.order);
        let latest = latest.or(self.playing.as_ref());
        if latest.is_none_or(|latest| settled && self.outdated(latest, &order)) {
            self.loading = Some(prepare(order, ctx));
        }
        Ok(None)
    }

    /// Le tempo du projet ne change rien à un son qui n'est pas une boucle.
    fn outdated(&self, latest: &Order, order: &Order) -> bool {
        let looped = self
            .sound
            .as_ref()
            .is_some_and(|sound| sound.tempo.is_some());
        let project = if looped {
            order.project
        } else {
            latest.project
        };
        *latest
            != Order {
                project,
                ..order.clone()
            }
    }

    fn start(&mut self, order: Order, prepared: Prepared) -> Command {
        let Prepared { sound, preview } = prepared;
        let seconds = Duration::from_secs_f64(sound.seconds + 0.2);
        self.until = preview.quarters.is_none().then(|| Instant::now() + seconds);
        self.sound = Some(sound);
        self.playing = Some(order);
        Command::SetPreview(Some(preview))
    }
}

/// Décode sur un thread de travail.
fn prepare(order: Order, ctx: &Context) -> Loading {
    let (sender, result) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (stop, ctx, asked) = (Arc::clone(&cancelled), ctx.clone(), order.clone());
    std::thread::spawn(move || {
        let prepared = decode(&asked, &stop);
        // Le récepteur a disparu si un autre fichier a été choisi entre-temps.
        let _ = sender.send(prepared);
        ctx.request_repaint();
    });
    Loading {
        order,
        result,
        cancelled,
    }
}

fn decode(order: &Order, stop: &AtomicBool) -> Result<Prepared, String> {
    let name = file_name(&order.path);
    let load = |shape| {
        let observe = &mut |_: &[f32], _: &[f32]| {
            if stop.load(Ordering::Relaxed) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        };
        load_excerpt(&order.path, order.sample_rate, shape, MAX_SECONDS, observe)
            .map_err(|error| format!("{name} : {error}"))
    };
    let mut excerpt = load(Shape::default())?;
    let seconds = excerpt.clip.frames() as f64 / f64::from(order.sample_rate);
    let tempo = if excerpt.whole {
        order.choice.unwrap_or_else(|| guess(&name, seconds))
    } else {
        None
    };
    if let Some(tempo) = tempo {
        // Le même calcul que pour le clip une fois déposé.
        let shape = Shape::new(tempo / order.project, 0.0);
        if !shape.is_plain() {
            excerpt = load(shape)?;
        }
    }
    Ok(Prepared {
        preview: Preview {
            clip: Arc::new(excerpt.clip),
            quarters: tempo.map(|tempo| quarters(seconds, tempo)),
        },
        sound: Sound {
            path: order.path.clone(),
            seconds,
            whole: excerpt.whole,
            tempo,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_is_known_by_its_name_or_its_length() {
        // Quatre temps à 90.
        let bar = 4.0 * 60.0 / 90.0;
        assert_eq!(guess("Drums 90bpm.wav", bar), Some(90.0));
        assert_eq!(guess("90_BPM_Amen.wav", bar), Some(90.0));
        assert_eq!(guess("Amen_90_Am.wav", bar), Some(90.0));
        // 808 n'est pas un tempo ; 124 ne tombe pas juste, la durée si.
        assert_eq!(guess("808 kit 124.wav", bar), Some(90.0));
        assert_eq!(guess("sans nom.wav", 2.0), Some(120.0));
        assert_eq!(guess("sans nom.wav", 2.013), None);
        let odd = guess("Loop 3.wav", 2.013).unwrap();
        assert!((odd - 4.0 * 60.0 / 2.013).abs() < 1.0e-9);
        // Un coup seul, même dans un dossier de boucles.
        assert_eq!(guess("Kick 120bpm.wav", 0.5), None);
        assert_eq!(guess("Kick loop.wav", 0.31), None);
        assert_eq!(guess("Morceau 120bpm.wav", 180.0), None);
        // Trois mesures à trois temps, seulement si le nom le dit.
        assert_eq!(guess("Valse 100 bpm.wav", 9.0 * 0.6), Some(100.0));
    }

    #[test]
    fn a_hand_made_loop_takes_the_tempo_nearest_to_the_project() {
        assert!((tempo_near(2.0, 118.0) - 120.0).abs() < 1.0e-9);
        assert!((tempo_near(2.0, 70.0) - 60.0).abs() < 1.0e-9);
        assert_eq!(quarters(2.0, 120.0), 4.0);
        assert_eq!(quarters(0.1, 120.0), 1.0);
    }

    fn write(name: &str, seconds: f64) -> PathBuf {
        let path = std::env::temp_dir().join(format!("rustudio-{}-{name}", std::process::id()));
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut file = hound::WavWriter::create(&path, spec).unwrap();
        for _ in 0..(seconds * 48_000.0) as usize {
            file.write_sample(8_000_i16).unwrap();
        }
        file.finalize().unwrap();
        path
    }

    fn wait(audition: &mut Audition, project: f64) -> Result<Preview, String> {
        let ctx = Context::default();
        loop {
            match audition.update(&ctx, 48_000, project, true)? {
                Some(Command::SetPreview(Some(preview))) => return Ok(preview),
                Some(_) => panic!("rien à arrêter"),
                None => std::thread::yield_now(),
            }
        }
    }

    #[test]
    fn a_loop_is_prepared_again_when_the_tempo_changes() {
        let ctx = Context::default();
        let path = write("essai 120bpm.wav", 2.0);
        let mut audition = Audition::default();
        audition.toggle(&path);
        let preview = wait(&mut audition, 120.0).unwrap();
        assert_eq!(preview.quarters, Some(4.0));
        assert_eq!(preview.clip.frames(), 96_000);
        assert!(
            audition
                .update(&ctx, 48_000, 120.0, true)
                .unwrap()
                .is_none()
        );
        assert!(audition.loading.is_none(), "rien de neuf à préparer");

        // Pas tant que le réglage bouge.
        assert!(
            audition
                .update(&ctx, 48_000, 100.0, false)
                .unwrap()
                .is_none()
        );
        assert!(audition.loading.is_none());
        let preview = wait(&mut audition, 100.0).unwrap();
        assert_eq!(preview.clip.frames(), 115_200);

        // Un seul coup ne suit rien.
        audition.choose(None);
        let preview = wait(&mut audition, 100.0).unwrap();
        assert_eq!((preview.quarters, preview.clip.frames()), (None, 96_000));
        assert_eq!(audition.tempo_of(&path, 2.0), None);

        audition.toggle(&path);
        let last = audition.update(&ctx, 48_000, 100.0, true).unwrap();
        assert!(matches!(last, Some(Command::SetPreview(None))));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn an_unreadable_file_is_said_once() {
        let mut audition = Audition::default();
        audition.toggle(Path::new("absent.wav"));
        let error = wait(&mut audition, 120.0).unwrap_err();
        assert!(error.starts_with("absent.wav : "), "{error}");
        assert!(!audition.is_heard(Path::new("absent.wav")));
        let next = audition.update(&Context::default(), 48_000, 120.0, true);
        assert!(next.unwrap().is_none());
    }
}
