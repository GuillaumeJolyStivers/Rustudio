use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use daw_core::{Command, EngineHandle, MAX_BUSES, MAX_TRACKS, Strip};
use daw_io::{
    AudioChoice, AudioInput, AudioOutput, DeviceRef, MidiInputs, NoteTake, Performance,
    RecordedTake, StreamError, Take, bounce_wav, load_midi, measure_latency, save_midi,
};
use eframe::egui::containers::menu::{MenuButton, MenuConfig};
use eframe::egui::{
    self, Button, CentralPanel, Color32, Context, Event, Id, Key, Modal, Modifiers, Panel,
    PopupCloseBehavior, Ui, ViewportCommand, Window, vec2,
};

use crate::audio_panel::AudioPanel;
use crate::collect;
use crate::cursor;
use crate::document::Document;
use crate::export::{self, Division, Exporting, Span};
use crate::media::{Media, file_name};
use crate::mixer;
use crate::peak_meter::PeakMeter;
use crate::piano::PianoRoll;
use crate::plugins::Plugins;
use crate::project::{Clip, Clipboard, MIN_CLIP_SECONDS, Project, Track, fader_gain};
use crate::recovery::{self, Orphan, Recovery};
use crate::settings::{Settings, recovery_folder};
use crate::strip::{self, volume};
use crate::sync::{EngineSync, full_setup};
use crate::tempo;
use crate::timeline::{Playback, Timeline};

/// Cadence de surveillance quand rien ne bouge à l'écran.
const IDLE_REFRESH: Duration = Duration::from_millis(200);
/// Un plugin ne peut pas réveiller l'interface depuis le thread audio.
const PLUGIN_REFRESH: Duration = Duration::from_millis(50);
const ZOOM_STEP: f64 = 1.5;
const PROJECT_EXTENSION: &str = "rustudio";
/// Au-delà, le micro ne livrera rien.
const INPUT_TIMEOUT: Duration = Duration::from_secs(4);
/// Dossier des prises, à côté du projet.
const TAKES_FOLDER: &str = "Enregistrements";
const FROZEN_FOLDER: &str = "Pistes gelées";
pub const AUDIO_EXTENSIONS: [&str; 3] = ["wav", "mp3", "flac"];
const MIDI_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// Flux audio ouvert et accès à son moteur.
struct Session {
    output: AudioOutput,
    engine: EngineHandle,
    sync: EngineSync,
    keyboards: MidiInputs,
    /// Piste que le moteur fait jouer par les claviers.
    live: Option<usize>,
    /// Piste à travers laquelle le moteur fait entendre l'entrée.
    monitored: Option<usize>,
    /// Sortie ouverte ; `None` : celle du système.
    device: Option<DeviceRef>,
}

enum Capture {
    Audio(Take),
    Notes(Box<NoteTake>),
}

/// Piste en train d'être rendue pour être gelée.
struct Freezing {
    /// La piste seule, telle que le rendu l'a prise.
    source: Box<Project>,
    path: PathBuf,
    /// `None` : rendu fini, le fichier se charge.
    result: Option<Receiver<Result<(), String>>>,
}

/// Fichiers en cours de copie dans le dossier du projet.
struct Collecting {
    copies: Vec<collect::Copy>,
    /// `None` : copies finies, elles se chargent.
    result: Option<Receiver<Result<(), String>>>,
}

/// Prise en cours, ou en train d'être finalisée.
struct Recording {
    capture: Capture,
    track: usize,
    /// Position de la tête de lecture au départ, en secondes.
    from: f64,
    requested: Instant,
    /// La lecture a démarré ; avant, le micro s'ouvre.
    rolling: bool,
    stopping: bool,
}

/// Mesure de latence en cours, pour ce couple entrée et sortie.
struct Calibration {
    input: String,
    output: String,
    buffer: Option<u32>,
    result: Receiver<Result<f64, String>>,
}

/// Action qui abandonne le projet courant.
#[derive(Clone)]
enum Leave {
    New,
    /// `None` : demander quel projet ouvrir.
    Open(Option<PathBuf>),
    Quit,
}

/// Réponse à la récupération d'un projet.
enum Answer {
    Recover,
    Later,
    Discard,
}

#[derive(Clone, Copy)]
enum Action {
    New,
    Open,
    Save,
    SaveAs,
    Export,
    ExportMidi,
    Undo,
    Redo,
    Split,
    Cut,
    Copy,
    Paste,
    SelectAll,
    ToggleLoop,
    LoopSelection,
    ToggleMetronome,
    Quantize,
    Record,
    Duplicate,
    Delete,
    AddTrack,
    AddMidiTrack,
    AudioDevices,
    About,
    OpenRecent(usize),
    ForgetRecent,
    Collect,
    AddMarker,
    PreviousMarker,
    NextMarker,
}

/// Raccourcis, du plus spécifique au plus général : egui accepte Maj en trop.
/// Ctrl+C, X et V n'y sont pas : egui en fait des événements à part.
const SHORTCUTS: [(Modifiers, Key, Action); 20] = [
    (
        Modifiers::COMMAND.plus(Modifiers::SHIFT),
        Key::S,
        Action::SaveAs,
    ),
    (
        Modifiers::COMMAND.plus(Modifiers::SHIFT),
        Key::Z,
        Action::Redo,
    ),
    (Modifiers::SHIFT, Key::M, Action::AddMarker),
    (Modifiers::COMMAND, Key::ArrowLeft, Action::PreviousMarker),
    (Modifiers::COMMAND, Key::ArrowRight, Action::NextMarker),
    (Modifiers::COMMAND, Key::S, Action::Save),
    (Modifiers::COMMAND, Key::O, Action::Open),
    (Modifiers::COMMAND, Key::N, Action::New),
    (Modifiers::COMMAND, Key::Z, Action::Undo),
    (Modifiers::COMMAND, Key::Y, Action::Redo),
    (Modifiers::COMMAND, Key::A, Action::SelectAll),
    (Modifiers::COMMAND, Key::L, Action::LoopSelection),
    (Modifiers::NONE, Key::L, Action::ToggleLoop),
    (Modifiers::NONE, Key::M, Action::ToggleMetronome),
    (Modifiers::NONE, Key::Q, Action::Quantize),
    (Modifiers::NONE, Key::R, Action::Record),
    (Modifiers::COMMAND, Key::D, Action::Duplicate),
    (Modifiers::NONE, Key::S, Action::Split),
    (Modifiers::NONE, Key::Delete, Action::Delete),
    (Modifiers::NONE, Key::Backspace, Action::Delete),
];

enum Notice {
    Info(String),
    Error(String),
}

/// État de la lecture à cette image.
#[derive(Clone, Copy, Default)]
struct Status {
    playing: bool,
    has_content: bool,
    playhead: f64,
    /// Temps restants avant le départ ; 0 hors d'un décompte.
    counting: u32,
}

pub struct App {
    session: Option<Session>,
    /// Après `session` : le moteur rend les plugins avant leur destruction.
    plugins: Plugins,
    /// Ouverte seulement quand une piste est armée : le micro reste libre sinon.
    input: Option<AudioInput>,
    recording: Option<Recording>,
    calibration: Option<Calibration>,
    settings: Settings,
    audio_panel: AudioPanel,
    about: bool,
    /// Écoute de l'entrée. Éteinte au lancement : sans casque, elle siffle.
    monitoring: bool,
    /// Position à retrouver après un changement de sortie, en secondes.
    resume: Option<f64>,
    document: Document,
    media: Media,
    /// Fichiers ajoutés, en attente de décodage pour connaître leur durée.
    imports: Vec<PathBuf>,
    timeline: Timeline,
    piano: PianoRoll,
    clipboard: Clipboard,
    /// Réglage d'écoute : ni enregistré, ni exporté, ni annulable.
    metronome: bool,
    /// Une mesure battue avant chaque prise. Réglage d'écoute aussi.
    count_in: bool,
    fit_when_loaded: bool,
    track_meters: Vec<PeakMeter>,
    bus_meters: Vec<PeakMeter>,
    /// Réduction des compresseurs, pistes puis bus, en dB.
    track_reductions: [f32; MAX_TRACKS],
    bus_reductions: [f32; MAX_BUSES],
    limiter_reduction: f32,
    /// Changements de tempo et de mesure que la barre est en train de régler.
    tempo_held: Option<[f64; 2]>,
    /// Tranche dont les effets sont affichés.
    editing: Option<Strip>,
    master_meter: PeakMeter,
    export: Option<Exporting>,
    export_open: bool,
    freezing: Option<Freezing>,
    collecting: Option<Collecting>,
    /// Question « enregistrer avant de… ? » affichée.
    confirm: Option<Leave>,
    /// `None` : aucun dossier où écrire.
    recovery: Option<Recovery>,
    /// Projets de sessions interrompues, proposés un par un.
    orphans: Vec<Orphan>,
    /// Fichiers passés en argument, qui attendent la réponse.
    waiting: Vec<PathBuf>,
    quitting: bool,
    title: String,
    notice: Option<Notice>,
}

impl App {
    pub fn new(ctx: &Context, initial_files: Vec<PathBuf>) -> Self {
        let now = Instant::now();
        let mut app = Self {
            session: None,
            plugins: Plugins::new(ctx),
            input: None,
            recording: None,
            calibration: None,
            settings: Settings::load(),
            audio_panel: AudioPanel::default(),
            about: false,
            monitoring: false,
            resume: None,
            document: Document::default(),
            media: Media::default(),
            imports: Vec::new(),
            timeline: Timeline::new(),
            piano: PianoRoll::new(),
            clipboard: Clipboard::default(),
            metronome: false,
            count_in: false,
            fit_when_loaded: false,
            track_meters: (0..MAX_TRACKS).map(|_| PeakMeter::new(now)).collect(),
            bus_meters: (0..MAX_BUSES).map(|_| PeakMeter::new(now)).collect(),
            track_reductions: [0.0; MAX_TRACKS],
            bus_reductions: [0.0; MAX_BUSES],
            limiter_reduction: 0.0,
            tempo_held: None,
            editing: None,
            master_meter: PeakMeter::new(now),
            export: None,
            export_open: false,
            freezing: None,
            collecting: None,
            confirm: None,
            recovery: None,
            orphans: Vec::new(),
            waiting: Vec::new(),
            quitting: false,
            title: String::new(),
            notice: None,
        };
        app.open_session(ctx);
        app.plugins.start(ctx, &app.settings);
        if let Some(folder) = recovery_folder() {
            app.orphans = recovery::find(&folder);
            match Recovery::start(&folder) {
                Ok(recovery) => app.recovery = Some(recovery),
                Err(error) => app.fail(format!("Pas de sauvegarde automatique : {error}.")),
            }
        }
        if app.orphans.is_empty() {
            app.receive_files(ctx, initial_files);
        } else {
            app.waiting = initial_files;
        }
        app
    }

    /// Tient à jour la copie de secours.
    fn protect(&mut self) {
        let Some(recovery) = &mut self.recovery else {
            return;
        };
        let document = &self.document;
        recovery.update(document.path(), &document.project, document.is_dirty());
        if let Some(error) = recovery.take_error() {
            self.fail(format!("Sauvegarde automatique impossible : {error}."));
        }
    }

    /// Propose le projet d'une session interrompue.
    fn recovery_dialog(&mut self, ctx: &Context) {
        let Some(orphan) = self.orphans.first().filter(|_| self.confirm.is_none()) else {
            return;
        };
        let name = orphan
            .path
            .as_deref()
            .and_then(Path::file_stem)
            .map_or("Sans titre".into(), |name| name.to_string_lossy())
            .into_owned();
        let (age, outdated) = (recovery::age(orphan.modified), orphan.is_outdated());
        let mut answer = None;
        Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.heading("Récupérer votre travail ?");
            ui.label(format!(
                "Rustudio s'est arrêté avant l'enregistrement de « {name} », modifié {age}."
            ));
            if outdated {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "Ce projet a été enregistré depuis : la copie est plus ancienne que le fichier.",
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Récupérer").clicked() {
                    answer = Some(Answer::Recover);
                }
                if ui.button("Plus tard").clicked() {
                    answer = Some(Answer::Later);
                }
                if ui
                    .button("Supprimer la copie")
                    .on_hover_text("Définitif")
                    .clicked()
                {
                    answer = Some(Answer::Discard);
                }
            });
        });
        let Some(answer) = answer else {
            return;
        };
        match (answer, &mut self.recovery) {
            (Answer::Recover, Some(recovery)) => {
                let (path, project) = recovery.adopt(self.orphans.remove(0));
                self.replace_document(Document::recover(path, project));
                self.notice = Some(Notice::Info(
                    "Projet récupéré. Enregistrez-le pour le garder.".to_owned(),
                ));
                // Les autres seront proposés au prochain lancement.
                self.orphans.clear();
            }
            (Answer::Recover, None) => {
                // Sans copie de cette session, l'ancienne reste la seule : on la garde.
                let orphan = self.orphans.remove(0);
                self.replace_document(Document::recover(orphan.path, orphan.project));
                self.orphans.clear();
            }
            (Answer::Later, _) => {
                self.orphans.remove(0);
            }
            (Answer::Discard, _) => self.orphans.remove(0).discard(),
        }
        if self.orphans.is_empty() {
            let waiting = std::mem::take(&mut self.waiting);
            self.receive_files(ctx, waiting);
        }
    }

    fn fail(&mut self, error: impl Into<String>) {
        self.notice = Some(Notice::Error(error.into()));
    }

    /// Ouvre (ou rouvre) la sortie audio. La synchronisation y recopiera le projet.
    fn open_session(&mut self, ctx: &Context) {
        if let Some(session) = &self.session {
            let playhead = session.engine.transport().playhead;
            self.resume = Some(playhead as f64 / f64::from(session.engine.sample_rate()));
        }
        // Libère d'abord l'ancien périphérique, et l'écoute reliée à son moteur.
        self.input = None;
        self.session = None;
        self.notice = None;
        let AudioChoice { output, buffer, .. } = &self.settings.audio;
        let mut device = output.clone();
        let mut opened = AudioOutput::open(device.as_ref(), *buffer);
        if let Err(error @ StreamError::Missing(_)) = &opened {
            let warning = format!("Sortie du système utilisée : {error}.");
            device = None;
            opened = AudioOutput::open(None, *buffer);
            self.fail(warning);
        }
        match opened {
            Ok((output, mut engine)) => {
                let Some(live) = engine.take_live_input() else {
                    return;
                };
                let ctx = ctx.clone();
                let keyboards = MidiInputs::new(live, move || ctx.request_repaint());
                let sample_rate = engine.sample_rate();
                self.media.set_sample_rate(sample_rate);
                self.session = Some(Session {
                    output,
                    engine,
                    sync: EngineSync::new(sample_rate),
                    keyboards,
                    live: None,
                    monitored: None,
                    device,
                });
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn send(&mut self, commands: impl IntoIterator<Item = Command>) {
        let Some(session) = &mut self.session else {
            return;
        };
        let sent = commands
            .into_iter()
            .try_for_each(|command| session.engine.send(command));
        if let Err(error) = sent {
            self.fail(error.to_string());
        }
    }

    /// Fichiers déposés ou passés en argument : un projet s'ouvre, le reste
    /// s'ajoute.
    fn receive_files(&mut self, ctx: &Context, paths: Vec<PathBuf>) {
        let (projects, others): (Vec<_>, Vec<_>) = paths
            .into_iter()
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .partition(|path| has_extension(path, &[PROJECT_EXTENSION]));
        let (midi, audio): (Vec<_>, Vec<_>) = others
            .into_iter()
            .partition(|path| has_extension(path, &MIDI_EXTENSIONS));
        if let Some(path) = projects.into_iter().next() {
            self.leave(ctx, Leave::Open(Some(path)));
        } else {
            for path in &audio {
                self.media.request(path);
            }
            self.imports.extend(audio);
            self.import_midi(&midi);
        }
    }

    /// Ajoute au kit ouvert les sons lâchés sur lui. Renvoie les autres fichiers.
    fn drop_on_kit(&mut self, ctx: &Context, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        let project = &mut self.document.project;
        let target = self.piano.drop_target(project, cursor::position(ctx));
        let Some((track, key)) = target else {
            return paths;
        };
        let (sounds, others): (Vec<_>, Vec<_>) = paths
            .into_iter()
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .partition(|path| has_extension(path, &AUDIO_EXTENSIONS));
        if let Some(kit) = &mut project.tracks[track].kit
            && let Some(first) = kit.add(sounds, key)
        {
            self.piano.show_pad(first);
        }
        others
    }

    /// Ajoute une piste par instrument de chaque fichier MIDI.
    fn import_midi(&mut self, paths: &[PathBuf]) {
        let mut problems = Vec::new();
        for path in paths {
            let name = file_name(path);
            let file = match load_midi(path) {
                Ok(file) => file,
                Err(error) => {
                    problems.push(format!("{name} : {error}"));
                    continue;
                }
            };
            let project = &mut self.document.project;
            // Le premier fichier apporte ses tempos.
            let alone = project.clips().next().is_none();
            self.fit_when_loaded |= alone;
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if project.import_midi(&file, &stem) < file.tracks.len() {
                problems.push(format!(
                    "{name} : pistes en trop, le projet est limité à {MAX_TRACKS}"
                ));
            }
            if !alone && !file.changes.is_empty() {
                problems.push(format!(
                    "{name} change de tempo ou de mesure : ceux du projet sont gardés"
                ));
            }
        }
        if !problems.is_empty() {
            self.fail(format!("{}.", problems.join(" ; ")));
        }
    }

    /// Crée les pistes quand tous les fichiers ajoutés sont décodés : une seule
    /// étape d'annulation, dans l'ordre choisi.
    fn finish_imports(&mut self) {
        let waiting =
            |path: &PathBuf| self.media.get(path).is_none() && !self.media.has_failed(path);
        if self.imports.is_empty() || self.imports.iter().any(waiting) {
            return;
        }
        let project = &mut self.document.project;
        self.fit_when_loaded |= project.clips().next().is_none();
        let mut full = false;
        for path in std::mem::take(&mut self.imports) {
            // Les échecs ont déjà été signalés.
            let Some(audio) = self.media.get(&path) else {
                continue;
            };
            if project.tracks.len() >= MAX_TRACKS {
                full = true;
                break;
            }
            let clip = Clip {
                id: project.next_id(),
                start: 0.0,
                offset: 0.0,
                length: audio.duration(),
                fade_in: 0.0,
                fade_out: 0.0,
                gain_db: 0.0,
                inverted: false,
                source: path.clone(),
                notes: None,
                curves: Vec::new(),
            };
            project.tracks.push(Track {
                name: file_name(&path),
                clips: vec![clip],
                ..Default::default()
            });
        }
        if full {
            self.fail(format!("Le projet est limité à {MAX_TRACKS} pistes."));
        }
    }

    /// Abandonne le projet courant, après confirmation s'il est modifié.
    fn leave(&mut self, ctx: &Context, leave: Leave) {
        if self.document.is_dirty() {
            self.confirm = Some(leave);
        } else {
            self.leave_now(ctx, leave);
        }
    }

    fn leave_now(&mut self, ctx: &Context, leave: Leave) {
        match leave {
            Leave::New => self.replace_document(Document::default()),
            Leave::Open(path) => {
                let picked = path.or_else(|| {
                    rfd::FileDialog::new()
                        .add_filter("Projet Rustudio", &[PROJECT_EXTENSION])
                        .pick_file()
                });
                let Some(path) = picked else {
                    return;
                };
                match Document::open(path.clone()) {
                    Ok(document) => {
                        self.replace_document(document);
                        self.remember(&path);
                    }
                    Err(error) => {
                        self.fail(format!("{} : {error}", file_name(&path)));
                        if !path.exists() {
                            self.settings.recent.retain(|known| *known != path);
                        }
                    }
                }
            }
            Leave::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn replace_document(&mut self, document: Document) {
        self.send([Command::Pause, Command::Seek(0)]);
        self.resume = None;
        self.document = document;
        self.plugins.close_windows();
        self.plugins.relocate(&mut self.document.project);
        self.imports.clear();
        self.freezing = None;
        self.collecting = None;
        self.media.clear();
        for clip in self.document.project.clips() {
            if !clip.is_midi() {
                self.media.request(&clip.source);
            }
        }
        self.timeline.selected.clear();
        self.timeline.curves.clear();
        // Sinon la piste de même rang ouvrirait le micro.
        self.timeline.armed = None;
        self.fit_when_loaded = true;
        self.notice = None;
    }

    /// Renvoie vrai si le projet est bien enregistré.
    fn save(&mut self, ask_path: bool) -> bool {
        let current = self.document.path().map(Path::to_owned);
        let path = match current {
            Some(path) if !ask_path => Some(path),
            _ => rfd::FileDialog::new()
                .add_filter("Projet Rustudio", &[PROJECT_EXTENSION])
                .set_file_name(format!("{}.{PROJECT_EXTENSION}", self.project_name()))
                .save_file(),
        };
        let Some(mut path) = path else {
            return false;
        };
        if path.extension().is_none() {
            path.set_extension(PROJECT_EXTENSION);
        }
        self.plugins.write_states(&mut self.document.project, true);
        match self.document.save(path.clone()) {
            Ok(()) => {
                self.notice = Some(Notice::Info(format!("Enregistré : {}", path.display())));
                self.remember(&path);
                true
            }
            Err(error) => {
                self.fail(format!("Enregistrement impossible : {error}"));
                false
            }
        }
    }

    fn remember(&mut self, path: &Path) {
        self.settings.remember(path);
        // Sans conséquence sur le projet : la liste sera seulement moins à jour.
        let _ = self.settings.save();
    }

    /// Copie dans le dossier du projet, sur un thread de travail, les fichiers qu'il
    /// va chercher ailleurs.
    fn start_collect(&mut self, ctx: &Context) -> Result<(), String> {
        if self.collecting.is_some()
            || self.freezing.is_some()
            || self.export.is_some()
            || self.media.pending() > 0
        {
            return Err(
                "Attendez la fin du gel, de l'export, de la copie ou du chargement.".to_owned(),
            );
        }
        let project = &self.document.project;
        if let Some(path) = project.files().find(|path| self.media.has_failed(path)) {
            let name = file_name(path);
            return Err(format!("{name} est illisible ou introuvable."));
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err("Enregistrez d'abord le projet : les fichiers vont à côté.".to_owned());
        }
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).to_owned();
        let copies = collect::plan(self.document.project.files(), &folder);
        if copies.is_empty() {
            let text = "Tous les fichiers sont déjà dans le dossier du projet.";
            self.notice = Some(Notice::Info(text.to_owned()));
            return Ok(());
        }
        let (sender, receiver) = channel();
        let (work, ctx) = (copies.clone(), ctx.clone());
        std::thread::spawn(move || {
            // Le récepteur a disparu si le projet a été fermé.
            let _ = sender.send(collect::copy(&work));
            ctx.request_repaint();
        });
        self.collecting = Some(Collecting {
            copies,
            result: Some(receiver),
        });
        self.notice = None;
        Ok(())
    }

    /// Adopte les copies une fois toutes chargées : le son ne s'arrête pas.
    fn finish_collect(&mut self) {
        let Some(collecting) = &mut self.collecting else {
            return;
        };
        if let Some(receiver) = &collecting.result {
            let error = match receiver.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error),
                Err(TryRecvError::Disconnected) => Some("la copie s'est arrêtée".to_owned()),
            };
            if let Some(error) = error {
                self.collecting = None;
                self.fail(format!("Rien n'est rassemblé. {error}."));
                return;
            }
            collecting.result = None;
            for (_, copy) in &collecting.copies {
                self.media.request(copy);
            }
        }
        let mut copies = collecting.copies.iter().map(|(_, copy)| copy);
        if copies.clone().any(|copy| self.media.has_failed(copy)) {
            // L'erreur est déjà affichée ; le projet garde ses originaux.
            self.collecting = None;
        } else if copies.all(|copy| self.media.get(copy).is_some())
            && let Some(Collecting { copies, .. }) = self.collecting.take()
        {
            self.document.relocate(&copies);
            for (original, _) in &copies {
                self.media.forget(original);
            }
            if self.save(false) {
                let (count, folder) = (copies.len(), collect::FOLDER);
                self.notice = Some(Notice::Info(format!(
                    "Projet rassemblé : {count} fichier(s) copié(s) dans « {folder} »."
                )));
            }
        }
    }

    fn project_name(&self) -> String {
        self.document
            .path()
            .and_then(Path::file_stem)
            .map_or("Sans titre".into(), |name| name.to_string_lossy())
            .into_owned()
    }

    fn armed_track(&self) -> Option<&Track> {
        self.document.project.tracks.get(self.timeline.armed?)
    }

    /// Piste jouée par les claviers : la piste MIDI armée, sinon celle de
    /// l'éditeur de notes.
    fn live_track(&self) -> Option<usize> {
        self.timeline
            .armed
            .filter(|_| self.armed_track().is_some_and(Track::is_midi))
            .or_else(|| self.piano.track(&self.document.project))
    }

    /// Ouvre ou libère les claviers MIDI, et les relie à leur piste. Beaucoup de
    /// pilotes n'acceptent qu'un logiciel à la fois : ils ne sont pris qu'au besoin.
    fn update_keyboards(&mut self) {
        let live = self.live_track();
        let Some(session) = &mut self.session else {
            return;
        };
        let mut searched = Ok(());
        if live.is_some() {
            searched = session.keyboards.search();
        } else {
            session.keyboards.close();
        }
        // En cas d'échec, renvoyé à la prochaine image.
        if session.live != live && session.engine.send(Command::SetLiveTrack(live)).is_ok() {
            session.live = live;
        }
        if let Err(error) = searched {
            self.fail(format!("Claviers MIDI inaccessibles : {error}."));
        }
    }

    /// Ouvre ou libère le micro selon la piste armée.
    fn update_input(&mut self) {
        if self
            .timeline
            .armed
            .is_some_and(|track| track >= self.document.project.tracks.len())
        {
            self.timeline.armed = None;
        }
        // Une piste MIDI n'a pas besoin du micro.
        if self.armed_track().is_none_or(Track::is_midi) {
            self.input = None;
        } else if self.input.is_none()
            && let Some(session) = &mut self.session
        {
            match AudioInput::open(&self.settings.audio, session.engine.sample_rate()) {
                Ok((input, listener)) => {
                    // File pleine : rouvert à la prochaine image.
                    if session.engine.send(Command::SetMonitor(listener)).is_ok() {
                        self.input = Some(input);
                    }
                }
                Err(error) => {
                    self.timeline.armed = None;
                    self.fail(format!("Enregistrement impossible : {error}."));
                }
            }
        }
    }

    /// Fait entendre l'entrée à travers la piste armée. Pendant une mesure de
    /// latence, le métronome y reviendrait en écho.
    fn update_monitoring(&mut self) {
        let wanted = self
            .timeline
            .armed
            .filter(|_| self.monitoring && self.input.is_some() && self.calibration.is_none());
        // En cas d'échec, renvoyé à la prochaine image.
        if let Some(session) = &mut self.session
            && session.monitored != wanted
            && session
                .engine
                .send(Command::SetMonitorTrack(wanted))
                .is_ok()
        {
            session.monitored = wanted;
        }
    }

    /// Applique les réglages audio modifiés dans leur fenêtre.
    fn show_about(&mut self, ctx: &Context) {
        Window::new("À propos de Rustudio")
            .open(&mut self.about)
            .resizable(false)
            .show(ctx, |ui| {
                ui.strong(concat!("Rustudio ", env!("CARGO_PKG_VERSION")));
                ui.label("Logiciel libre, sans aucune garantie, sous GNU GPL 3 ou ultérieure.");
                ui.label(concat!("Code source : ", env!("CARGO_PKG_REPOSITORY")));
                ui.label(
                    "Composants tiers : fichier LICENCES-TIERCES.txt, installé avec Rustudio.",
                );
            });
    }

    fn show_audio_panel(&mut self, ctx: &Context) {
        let before = self.settings.audio.clone();
        let rate = self.session.as_ref().map(|s| s.engine.sample_rate());
        let editable = self.recording.is_none() && self.calibration.is_none();
        self.audio_panel
            .show(ctx, &mut self.settings.audio, rate, editable);
        let after = &self.settings.audio;
        if *after == before {
            return;
        }
        if (&after.output, after.buffer) != (&before.output, before.buffer) {
            self.open_session(ctx);
        } else {
            // Rouverte à la prochaine image si une piste est armée.
            self.input = None;
        }
        if let Err(error) = self.settings.save() {
            self.fail(format!("Réglages audio non mémorisés : {error}."));
        }
    }

    /// Retrouve la position d'avant un changement de sortie, une fois le projet
    /// revenu dans le moteur.
    fn resume_position(&mut self, has_content: bool) {
        if self.document.project.end() <= 0.0 {
            self.resume = None;
        } else if has_content
            && self.media.pending() == 0
            && let Some(session) = &self.session
            && let Some(position) = self.resume.take()
        {
            let frame = position * f64::from(session.engine.sample_rate());
            self.send([Command::Seek(frame as u64)]);
        }
    }

    fn toggle_recording(&mut self, ctx: &Context, playhead: f64) {
        if self.recording.is_some() {
            self.stop_recording();
        } else if let Err(error) = self.start_recording(ctx, playhead) {
            self.fail(error);
        }
    }

    fn start_recording(&mut self, ctx: &Context, from: f64) -> Result<(), String> {
        if self.session.is_none() {
            return Err("Enregistrement impossible sans sortie audio.".to_owned());
        }
        if self.calibration.is_some() {
            return Err("Attendez la fin de la mesure de latence.".to_owned());
        }
        if self.media.pending() > 0 {
            return Err("Attendez la fin du chargement avant d'enregistrer.".to_owned());
        }
        if self.timeline.armed.is_none() {
            self.timeline.armed = self.piano.track(&self.document.project);
        }
        if let Some(track) = self.timeline.armed
            && self.armed_track().is_some_and(Track::is_midi)
        {
            return self.start_note_recording(track, from);
        }
        // Les prises sont rangées à côté du projet : il lui faut un dossier.
        if self.document.path().is_none() && !self.save(false) {
            return Err("Enregistrez d'abord le projet : les prises vont à côté.".to_owned());
        }
        if self.timeline.armed.is_none() {
            let project = &mut self.document.project;
            if project.tracks.len() >= MAX_TRACKS {
                return Err("Armez une piste avec son bouton R.".to_owned());
            }
            project.add_track();
            self.timeline.armed = Some(project.tracks.len() - 1);
        }
        self.update_input();
        let (Some(track), Some(input), Some(session)) =
            (self.timeline.armed, &self.input, &self.session)
        else {
            // `update_input` a déjà expliqué pourquoi.
            return Ok(());
        };
        let folder = self
            .document
            .path()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""))
            .join(TAKES_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let path = take_path(&folder, &self.document.project.tracks[track].name);
        let ctx = ctx.clone();
        let take = input
            .start_take(&session.output, &path, move || ctx.request_repaint())
            .map_err(|error| format!("Enregistrement impossible : {error}."))?;
        self.recording = Some(Recording {
            capture: Capture::Audio(take),
            track,
            from,
            requested: Instant::now(),
            rolling: false,
            stopping: false,
        });
        self.notice = None;
        Ok(())
    }

    fn start_note_recording(&mut self, track: usize, from: f64) -> Result<(), String> {
        self.update_keyboards();
        let Some(session) = &self.session else {
            return Ok(());
        };
        if !session.keyboards.names().any(|(_, open)| open) {
            return Err("Branchez un clavier MIDI pour enregistrer sur cette piste.".to_owned());
        }
        let take = session.keyboards.start_take(&session.output)?;
        self.recording = Some(Recording {
            capture: Capture::Notes(Box::new(take)),
            track,
            from,
            requested: Instant::now(),
            rolling: true,
            stopping: false,
        });
        self.notice = None;
        self.roll();
        Ok(())
    }

    /// Lance la lecture d'une prise.
    fn roll(&mut self) {
        // Une mesure, au départ de la prise.
        let from = self.recording.as_ref().map_or(0.0, |take| take.from);
        let map = self.document.project.tempo_map();
        let beats = if self.count_in {
            u32::from(map.at(from).signature.beats)
        } else {
            0
        };
        self.send([
            Command::SetRecording(true),
            Command::CountIn(beats),
            Command::Play,
        ]);
    }

    fn stop_recording(&mut self) {
        let Some(mut recording) = self.recording.take_if(|recording| !recording.stopping) else {
            return;
        };
        self.send([Command::Pause, Command::SetRecording(false)]);
        match recording.capture {
            Capture::Audio(take) => {
                // Reste à écrire la fin du fichier.
                take.stop();
                recording.capture = Capture::Audio(take);
                recording.stopping = true;
                self.recording = Some(recording);
            }
            Capture::Notes(take) => {
                self.place_notes(&take.finish(recording.from), recording.track);
            }
        }
    }

    /// Surveille la prise en cours et pose le clip quand elle est écrite.
    fn poll_recording(&mut self) {
        let Some(recording) = &mut self.recording else {
            return;
        };
        let result = match &mut recording.capture {
            Capture::Audio(take) => take.poll(),
            Capture::Notes(take) => {
                take.poll();
                None
            }
        };
        if let Some(result) = result {
            let (track, from) = (recording.track, recording.from);
            // Interrompue d'elle-même (disque plein…) : arrête aussi la lecture.
            self.stop_recording();
            self.recording = None;
            match result {
                Ok(take) => self.place_take(take, track, from),
                Err(error) => self.fail(format!("Prise perdue : {error}.")),
            }
            return;
        }
        let input_fault = self.input.as_ref().and_then(AudioInput::fault);
        let output_fault = self.session.as_ref().and_then(|s| s.output.fault());
        if input_fault.or(output_fault).is_some() {
            self.stop_recording();
            return;
        }
        let Some(recording) = &mut self.recording else {
            return;
        };
        if let Capture::Audio(take) = &recording.capture
            && !recording.rolling
            && !recording.stopping
        {
            if take.is_receiving() {
                recording.rolling = true;
                self.roll();
            } else if recording.requested.elapsed() > INPUT_TIMEOUT {
                self.stop_recording();
            }
        }
    }

    /// Noms de l'entrée et de la sortie ouvertes.
    fn devices(&self) -> Option<(&str, &str)> {
        let input = &self.input.as_ref()?.info().device;
        let output = &self.session.as_ref()?.output.info().device;
        Some((input, output))
    }

    fn latency(&self) -> Option<f64> {
        let (input, output) = self.devices()?;
        self.settings
            .latency(input, output, self.settings.audio.buffer)
    }

    fn start_calibration(&mut self, ctx: &Context) {
        let Some((input, output)) = self.devices() else {
            return;
        };
        let (input, output) = (input.to_owned(), output.to_owned());
        let choice = AudioChoice {
            // Celle du système, si la sortie choisie manque.
            output: self.session.as_ref().and_then(|s| s.device.clone()),
            ..self.settings.audio.clone()
        };
        let buffer = choice.buffer;
        // Seul le métronome de la mesure doit sonner.
        self.send([Command::Pause]);
        let (sender, result) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(measure_latency(&choice));
            ctx.request_repaint();
        });
        self.notice = None;
        self.calibration = Some(Calibration {
            input,
            output,
            buffer,
            result,
        });
    }

    fn poll_calibration(&mut self) {
        let Some(calibration) = &self.calibration else {
            return;
        };
        let result = match calibration.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err("la mesure s'est arrêtée".to_owned()),
        };
        match result {
            Ok(latency) => {
                self.settings.set_latency(
                    &calibration.input,
                    &calibration.output,
                    calibration.buffer,
                    latency,
                );
                let text = format!("Latence mesurée : {:.1} ms", latency * 1_000.0);
                self.notice = Some(match self.settings.save() {
                    Ok(()) => Notice::Info(text),
                    Err(error) => Notice::Error(format!("{text}, mais non mémorisée : {error}")),
                });
            }
            Err(error) => self.fail(format!("Mesure impossible : {error}.")),
        }
        self.calibration = None;
    }

    fn place_take(&mut self, mut take: RecordedTake, track: usize, from: f64) {
        let latency = self.latency().unwrap_or(0.0);
        take.start = take.start.map(|start| start - latency);
        let mut warnings = Vec::new();
        if let Some(error) = &take.interrupted {
            warnings.push(format!("prise interrompue ({error})"));
        }
        if take.start.is_none() {
            warnings.push("latence inconnue, vérifiez le calage".to_owned());
        }
        if take.missing > 0.0 {
            warnings.push(format!(
                "{:.0} ms perdues, remplacées par du silence",
                take.missing * 1_000.0
            ));
        }
        let project = &mut self.document.project;
        let id = project.next_id();
        let Some(clip) = take_clip(&take, from, id) else {
            self.fail("Prise trop courte : rien n'a été gardé sur la piste.");
            return;
        };
        if let Some(track) = project.tracks.get_mut(track) {
            track.clips.push(clip);
        }
        self.media.request(&take.path);
        self.timeline.selected = [id].into();
        let name = file_name(&take.path);
        self.notice = Some(if warnings.is_empty() {
            Notice::Info(format!("Prise ajoutée : {name}"))
        } else {
            Notice::Error(format!("{name} : {}.", warnings.join(" ; ")))
        });
    }

    /// Écrit ce qui a été joué dans la piste, en une seule étape d'annulation.
    fn place_notes(&mut self, played: &Performance, track: usize) {
        let (notes, moves) = (played.notes.len(), played.controls.len());
        if notes + moves == 0 {
            self.notice = Some(Notice::Info("Aucune note jouée.".to_owned()));
            return;
        }
        self.timeline.selected = self.document.project.record(track, played);
        let mut text = format!("Prise ajoutée : {notes} note(s)");
        if moves > 0 {
            text.push_str(&format!(", {moves} mouvement(s) de molette"));
        }
        self.notice = Some(Notice::Info(text));
    }

    fn can_export(&self) -> bool {
        self.session.is_some()
            && self.export.is_none()
            && self.media.pending() == 0
            && self.document.project.end() > 0.0
    }

    fn show_export(&mut self, ctx: &Context) {
        if !self.export_open {
            return;
        }
        let ready = self.can_export();
        let confirmed = export::show_window(
            ctx,
            &mut self.export_open,
            &mut self.settings.export,
            &self.document.project,
            &self.timeline.selected,
            ready,
        );
        if confirmed {
            if let Err(error) = self.start_export() {
                self.fail(format!("Export refusé : {error}."));
            }
            // Sans conséquence : le choix sera seulement à refaire.
            let _ = self.settings.save();
        }
    }

    fn start_export(&mut self) -> Result<(), String> {
        self.plugins.write_states(&mut self.document.project, true);
        let session = self.session.as_ref().ok_or("aucune sortie audio")?;
        let sample_rate = session.engine.sample_rate();
        let project = &self.document.project;
        let selection = &self.timeline.selected;
        let mut choice = self.settings.export.clone();
        if choice.span == Span::Loop && !project.loop_range.is_set() {
            choice.span = Span::All;
        }
        let parts = export::parts(project, &choice, selection);
        if parts.is_empty() {
            return Err("il n'y a rien à entendre".to_owned());
        }
        let extension = choice.encoding.extension();
        let name = self.project_name();
        let (place, files) = if choice.division == Division::Mix {
            let picked = rfd::FileDialog::new()
                .add_filter(extension.to_uppercase(), &[extension])
                .set_file_name(format!("{name}.{extension}"))
                .save_file();
            let Some(path) = picked else {
                return Ok(());
            };
            if project.files().any(|used| used == path) {
                return Err("ce fichier est utilisé par le projet".to_owned());
            }
            let files = parts.into_iter().map(|part| (path.clone(), part.project));
            (path.clone(), files.collect())
        } else {
            let Some(parent) = rfd::FileDialog::new().pick_folder() else {
                return Ok(());
            };
            let folder = export::free_folder(&parent, &format!("{name} - pistes"));
            std::fs::create_dir(&folder).map_err(|error| error.to_string())?;
            let files = parts.into_iter().map(|part| {
                let file = format!("{}.{extension}", safe_name(&part.name));
                (folder.join(file), part.project)
            });
            (folder.clone(), files.collect())
        };
        let export = Exporting::new(project, choice, selection, sample_rate, place, files);
        self.export = Some(export);
        self.notice = None;
        Ok(())
    }

    fn export_midi(&mut self) {
        let file = self.document.project.to_midi();
        if file.tracks.is_empty() {
            self.fail("Il n'y a aucune note à exporter.");
            return;
        }
        let picked = rfd::FileDialog::new()
            .add_filter("MIDI", &["mid"])
            .set_file_name(format!("{}.mid", self.project_name()))
            .save_file();
        if let Some(path) = picked {
            self.notice = Some(match save_midi(&path, &file) {
                Ok(()) => Notice::Info(format!("Exporté : {}", path.display())),
                Err(error) => Notice::Error(format!("Export impossible : {error}.")),
            });
        }
    }

    /// Rend une piste seule, sur un thread de travail, pour la geler.
    fn start_freeze(&mut self, ctx: &Context, index: usize) -> Result<(), String> {
        let Some(sample_rate) = (self.session.as_ref()).map(|session| session.engine.sample_rate())
        else {
            return Err("Il faut une sortie audio pour geler une piste.".to_owned());
        };
        if self.freezing.is_some() || self.media.pending() > 0 {
            return Err("Attendez la fin du gel ou du chargement en cours.".to_owned());
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err("Enregistrez d'abord le projet : les rendus vont à côté.".to_owned());
        }
        self.plugins.write_states(&mut self.document.project, true);
        let Some(source) = self.document.project.to_freeze(index) else {
            return Ok(());
        };
        if source.end() <= 0.0 {
            return Err("Cette piste est vide.".to_owned());
        }
        if let Some(path) = source.files().find(|path| self.media.has_failed(path)) {
            let name = file_name(path);
            return Err(format!("Gel refusé : {name} est illisible ou introuvable."));
        }
        let mut setup = full_setup(&source, &self.media, sample_rate);
        let plugins = self.plugins.offline(&source, sample_rate);
        setup.extend(plugins.map_err(|error| format!("Gel refusé : {error}."))?);
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).join(FROZEN_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let path = take_path(&folder, &source.tracks[0].name);
        let (sender, receiver) = channel();
        let (target, ctx) = (path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = bounce_wav(&target, sample_rate, setup);
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(result.map_err(|error| error.to_string()));
            ctx.request_repaint();
        });
        self.freezing = Some(Freezing {
            source: Box::new(source),
            path,
            result: Some(receiver),
        });
        self.notice = None;
        Ok(())
    }

    /// Adopte le rendu une fois chargé : la piste ne se tait pas entre les deux.
    fn finish_freeze(&mut self) {
        let Some(freezing) = &mut self.freezing else {
            return;
        };
        if let Some(receiver) = &freezing.result {
            match receiver.try_recv() {
                Err(TryRecvError::Empty) => return,
                Ok(Ok(())) => {
                    freezing.result = None;
                    self.media.request(&freezing.path);
                }
                Ok(Err(error)) => {
                    self.freezing = None;
                    self.fail(format!("Gel impossible : {error}."));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.freezing = None;
                    self.fail("Le gel s'est arrêté.");
                    return;
                }
            }
        }
        if self.media.has_failed(&freezing.path) {
            self.freezing = None;
        } else if self.media.get(&freezing.path).is_some()
            && let Some(done) = self.freezing.take()
        {
            let name = &done.source.tracks[0].name;
            self.notice = Some(if self.document.project.freeze(&done.source, done.path) {
                Notice::Info(format!("{name} : piste gelée."))
            } else {
                Notice::Error(format!(
                    "{name} a changé pendant le gel, qui est abandonné."
                ))
            });
        }
    }

    /// Demande les fichiers que les clips n'ont pas demandés, et dégèle les pistes
    /// dont le rendu a disparu.
    fn prepare_media(&mut self) {
        let mut lost = None;
        for track in &mut self.document.project.tracks {
            if let Some(kit) = &track.kit {
                self.media.prepare(kit);
            }
            if let Some(path) = &track.frozen {
                self.media.prepare_file(path);
                if self.media.has_failed(path) {
                    track.frozen = None;
                    lost = Some(track.name.clone());
                }
            }
        }
        if let Some(name) = lost {
            self.fail(format!("{name} est dégelée : son rendu est introuvable."));
        }
    }

    fn update_export(&mut self, ctx: &Context) {
        let Some(export) = &mut self.export else {
            return;
        };
        let rate = (self.session.as_ref()).map(|session| session.engine.sample_rate());
        if let Some(result) = export.update(ctx, &self.media, &mut self.plugins, rate) {
            self.export = None;
            self.notice = Some(match result {
                Ok(text) => Notice::Info(text),
                Err(error) => Notice::Error(error),
            });
        }
    }

    fn run(&mut self, ctx: &Context, action: Action, playhead: f64) {
        // Pendant une prise, déplacer ou supprimer des pistes fausserait sa place.
        if self.recording.is_some() && !matches!(action, Action::Record | Action::ToggleMetronome) {
            self.fail("Arrêtez d'abord l'enregistrement.");
            return;
        }
        let project = &mut self.document.project;
        if self.piano.is_active() {
            // Dernier clic dans l'éditeur : ces actions visent les notes.
            match action {
                Action::Delete => return self.piano.delete(project),
                Action::Duplicate => return self.piano.duplicate(project),
                Action::SelectAll => return self.piano.select_all(project),
                Action::Quantize => return self.piano.quantize(project),
                Action::Paste => return self.piano.paste(project, playhead),
                Action::Cut | Action::Copy => {
                    if self.piano.copy(project) {
                        ctx.copy_text("Notes".to_owned());
                        if matches!(action, Action::Cut) {
                            self.piano.delete(project);
                        }
                    }
                    return;
                }
                _ => {}
            }
        }
        let selected = &mut self.timeline.selected;
        match action {
            Action::New => self.leave(ctx, Leave::New),
            Action::Open => self.leave(ctx, Leave::Open(None)),
            Action::Save => {
                self.save(false);
            }
            Action::SaveAs => {
                self.save(true);
            }
            Action::Export => self.export_open = true,
            Action::ExportMidi => self.export_midi(),
            Action::Undo => self.document.undo(),
            Action::Redo => self.document.redo(),
            Action::Split => project.split_at(playhead, selected),
            Action::Cut | Action::Copy if !selected.is_empty() => {
                self.clipboard = project.copy(selected);
                // egui n'annonce « coller » que si le presse-papiers du système
                // contient du texte.
                let names = self.clipboard.clips().map(Clip::label);
                ctx.copy_text(names.collect::<Vec<_>>().join("\n"));
                if matches!(action, Action::Cut) {
                    project.remove_clips(selected);
                }
            }
            Action::Cut | Action::Copy => {}
            Action::Paste => {
                if !self.clipboard.is_empty() {
                    *selected = project.paste(&self.clipboard, playhead);
                    // Les clips peuvent venir d'un projet fermé depuis.
                    for clip in self.clipboard.clips() {
                        if !clip.is_midi() {
                            self.media.request(&clip.source);
                        }
                    }
                }
            }
            Action::ToggleLoop => project.toggle_loop(selected),
            Action::LoopSelection => project.loop_selection(selected),
            Action::ToggleMetronome => self.metronome = !self.metronome,
            Action::Quantize => {
                let (map, step) = (project.tempo_map(), self.piano.step());
                for id in selected.iter() {
                    if let Some(clip) = project.clip_mut(*id) {
                        clip.quantize(&map, step, |_| true);
                    }
                }
            }
            Action::Record => self.toggle_recording(ctx, playhead),
            Action::SelectAll => *selected = project.clips().map(|clip| clip.id).collect(),
            Action::Duplicate => {
                if !selected.is_empty() {
                    *selected = project.duplicate(selected);
                }
            }
            Action::Delete => project.remove_clips(selected),
            Action::AudioDevices => self.audio_panel.open(ctx),
            Action::About => self.about = true,
            Action::OpenRecent(index) => {
                if let Some(path) = self.settings.recent.get(index).cloned() {
                    self.leave(ctx, Leave::Open(Some(path)));
                }
            }
            Action::ForgetRecent => {
                self.settings.recent.clear();
                if let Err(error) = self.settings.save() {
                    self.fail(format!("Réglages non enregistrés : {error}"));
                }
            }
            Action::Collect => {
                if let Err(error) = self.start_collect(ctx) {
                    self.fail(error);
                }
            }
            Action::AddMarker => project.add_marker(playhead),
            // Un peu avant la tête de lecture : deux appuis de suite reculent de deux
            // repères, même pendant la lecture.
            Action::PreviousMarker => {
                let time = project.marker_before(playhead - 0.3);
                self.seek(time);
            }
            Action::NextMarker => {
                if let Some(time) = project.marker_after(playhead + 1.0e-3) {
                    self.seek(time);
                }
            }
            Action::AddTrack => project.add_track(),
            Action::AddMidiTrack => {
                let map = project.tempo_map();
                let start = map.bar_before(playhead);
                let length = map.bars_later(start, 4) - start;
                project.add_midi_track();
                let track = project.tracks.len() - 1;
                // Prêt à recevoir des notes : quatre mesures, ouvertes.
                self.timeline.opened = project.add_midi_clip(track, start, length);
            }
        }
    }

    fn seek(&mut self, time: f64) {
        if let Some(session) = &self.session {
            let frame = time * f64::from(session.engine.sample_rate());
            self.send([Command::Seek(frame.round() as u64)]);
        }
    }

    fn toggle_playback(&mut self, playing: bool) {
        if self.calibration.is_some() {
            return;
        }
        if self.recording.is_some() {
            self.stop_recording();
            return;
        }
        self.send([if playing {
            Command::Pause
        } else {
            Command::Play
        }]);
    }

    fn menus(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut chosen = None;
        let mut result = Ok(());
        let mut item = |ui: &mut Ui, enabled: bool, label: &str, keys: &str, action: Action| {
            let button = Button::new(label).shortcut_text(keys);
            if ui.add_enabled(enabled, button).clicked() {
                chosen = Some(action);
                ui.close();
            }
        };
        let mut recent = None;
        let project = &self.document.project;
        let has_clips = project.clips().next().is_some();
        // L'éditeur de notes sait s'il a quelque chose à faire.
        let notes = self.piano.is_active();
        let has_selection = notes || !self.timeline.selected.is_empty();
        let can_paste = notes || !self.clipboard.is_empty();
        let has_room = project.tracks.len() < MAX_TRACKS;
        ui.menu_button("Fichier", |ui| {
            item(ui, true, "Nouveau", "Ctrl+N", Action::New);
            item(ui, true, "Ouvrir…", "Ctrl+O", Action::Open);
            ui.add_enabled_ui(!self.settings.recent.is_empty(), |ui| {
                ui.menu_button("Projets récents", |ui| {
                    for (index, path) in self.settings.recent.iter().enumerate() {
                        let name = file_name(path);
                        let button = ui.button(name).on_hover_text(path.to_string_lossy());
                        if button.clicked() {
                            recent = Some(Action::OpenRecent(index));
                            ui.close();
                        }
                    }
                    ui.separator();
                    item(ui, true, "Vider la liste", "", Action::ForgetRecent);
                });
            });
            item(ui, true, "Enregistrer", "Ctrl+S", Action::Save);
            item(ui, true, "Enregistrer sous…", "Ctrl+Maj+S", Action::SaveAs);
            ui.separator();
            item(ui, self.can_export(), "Exporter…", "", Action::Export);
            let has_notes = project.clips().any(Clip::is_midi);
            item(ui, has_notes, "Exporter en MIDI…", "", Action::ExportMidi);
            ui.separator();
            let files = project.files().next().is_some();
            item(ui, files, "Rassembler les fichiers", "", Action::Collect);
            ui.separator();
            item(ui, true, "Périphériques audio…", "", Action::AudioDevices);
            ui.separator();
            item(ui, true, "À propos de Rustudio…", "", Action::About);
        });
        ui.menu_button("Édition", |ui| {
            item(
                ui,
                self.document.can_undo(),
                "Annuler",
                "Ctrl+Z",
                Action::Undo,
            );
            item(
                ui,
                self.document.can_redo(),
                "Rétablir",
                "Ctrl+Y",
                Action::Redo,
            );
            ui.separator();
            item(ui, has_selection, "Couper", "Ctrl+X", Action::Cut);
            item(ui, has_selection, "Copier", "Ctrl+C", Action::Copy);
            item(
                ui,
                can_paste,
                "Coller à la tête de lecture",
                "Ctrl+V",
                Action::Paste,
            );
            item(ui, has_selection, "Dupliquer", "Ctrl+D", Action::Duplicate);
            item(ui, has_selection, "Supprimer", "Suppr", Action::Delete);
            item(
                ui,
                has_selection,
                "Quantifier les notes",
                "Q",
                Action::Quantize,
            );
            item(
                ui,
                has_clips,
                "Tout sélectionner",
                "Ctrl+A",
                Action::SelectAll,
            );
            item(
                ui,
                has_selection,
                "Boucler sur la sélection",
                "Ctrl+L",
                Action::LoopSelection,
            );
            ui.separator();
            item(
                ui,
                has_clips,
                "Scinder à la tête de lecture",
                "S",
                Action::Split,
            );
            item(ui, true, "Poser un repère", "Maj+M", Action::AddMarker);
            ui.separator();
            item(ui, has_room, "Nouvelle piste vide", "", Action::AddTrack);
            item(
                ui,
                has_room,
                "Nouvelle piste MIDI",
                "",
                Action::AddMidiTrack,
            );
        });
        ui.menu_button("Plugins", |ui| {
            result = self.plugins.menu(ui, &mut self.settings);
        });
        if let Err(error) = result {
            self.fail(error);
        }
        chosen.or(recent)
    }

    fn toolbar(&mut self, ui: &mut Ui, status: Status) -> Option<Action> {
        ui.horizontal_wrapped(|ui| {
            let recording = self.recording.is_some();
            let mut action = ui
                .add_enabled_ui(!recording, |ui| ui.horizontal(|ui| self.menus(ui)).inner)
                .inner;
            ui.separator();

            let size = vec2(76.0, 28.0);
            let label = if status.playing { "Pause" } else { "Lecture" };
            if ui
                .add_enabled(status.has_content, Button::new(label).min_size(size))
                .on_hover_text("Espace")
                .clicked()
            {
                self.toggle_playback(status.playing);
            }
            if ui
                .add_enabled(status.has_content, Button::new("Stop").min_size(size))
                .clicked()
            {
                self.stop_recording();
                self.send([Command::Pause, Command::Seek(0)]);
            }

            let mut record = Button::selectable(recording, "Enregistrer").min_size(size);
            if recording {
                record = record.fill(Color32::from_rgb(220, 90, 80));
            }
            if ui
                .add_enabled(self.session.is_some(), record)
                .on_hover_text("R - enregistre sur la piste armée : le micro, ou le clavier MIDI pour une piste MIDI")
                .clicked()
            {
                action = Some(Action::Record);
            }
            if ui
                .add(Button::selectable(self.monitoring, "Écoute").min_size(vec2(0.0, size.y)))
                .on_hover_text(
                    "Fait entendre le micro à travers la piste armée, avec ses effets. Mettez un casque : sur haut-parleurs, le son siffle.",
                )
                .clicked()
            {
                self.monitoring = !self.monitoring;
            }

            let map = self.document.project.tempo_map();
            let musical = map.position(status.playhead);
            // Temps avant le départ, à la place de la position.
            let musical = match status.counting {
                0 => format!("{:>4}.{}", musical.bar, musical.beat),
                left => format!("{:>6}", format!("-{left}")),
            };
            ui.monospace(format!("{}  {musical}", format_time(status.playhead)));
            // Ce qui vaut à la tête de lecture, ou là où elle était au début du geste.
            let project = &mut self.document.project;
            let here = project.mark_starts(map.quarters(status.playhead));
            let [tempo_at, signature_at] = self.tempo_held.unwrap_or(here);
            let mut tempo = map.section(tempo_at).tempo;
            let control = ui
                .add_enabled(!recording, tempo::tempo_value(&mut tempo))
                .on_hover_text("Tempo à la tête de lecture. Clic droit sur la règle pour en changer en cours de route");
            if control.changed() {
                project.set_tempo_at(tempo_at, tempo);
            }
            let mut signature = map.section(signature_at).signature;
            let button = Button::new(tempo::signature_name(signature));
            let keep_open =
                MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
            let menu = ui.add_enabled_ui(!recording, |ui| {
                let menu = MenuButton::from_button(button).config(keep_open);
                let (button, content) = menu.ui(ui, |ui| {
                    if tempo::signature_picker(ui, &mut signature) {
                        project.set_signature_at(signature_at, signature);
                    }
                });
                button.on_hover_text("Temps par mesure et valeur d'un temps");
                content.is_some()
            });
            let held = control.dragged() || control.has_focus() || menu.inner;
            self.tempo_held = held.then_some([tempo_at, signature_at]);
            let looping = self.document.project.loop_range.enabled;
            if ui
                .add_enabled(!recording, Button::selectable(looping, "Boucle"))
                .on_hover_text("L - répète la région tracée au-dessus de la règle")
                .clicked()
            {
                action = Some(Action::ToggleLoop);
            }
            if ui
                .add(Button::selectable(self.metronome, "Métronome"))
                .on_hover_text("M - clic sur chaque temps, absent de l'export")
                .clicked()
            {
                action = Some(Action::ToggleMetronome);
            }
            if ui
                .add_enabled(!recording, Button::selectable(self.count_in, "Décompte"))
                .on_hover_text("Bat une mesure avant chaque prise, même métronome coupé")
                .clicked()
            {
                self.count_in = !self.count_in;
            }

            ui.separator();
            if ui
                .add_enabled(
                    self.session.is_some() && !recording,
                    Button::new("Importer…"),
                )
                .clicked()
                && let Some(paths) = rfd::FileDialog::new()
                    .add_filter(
                        "Audio et MIDI",
                        &[&AUDIO_EXTENSIONS[..], &MIDI_EXTENSIONS].concat(),
                    )
                    .pick_files()
            {
                self.receive_files(ui.ctx(), paths);
            }

            ui.separator();
            if ui.button("−").on_hover_text("Dézoomer").clicked() {
                self.timeline.zoom(1.0 / ZOOM_STEP);
            }
            if ui.button("+").on_hover_text("Zoomer").clicked() {
                self.timeline.zoom(ZOOM_STEP);
            }
            if ui.button("Ajuster").clicked() {
                self.timeline.fit(self.document.project.end());
            }
            action
        })
        .inner
    }

    fn master(&mut self, ui: &mut Ui, playhead: f64) {
        let project = &mut self.document.project;
        // Comme les pistes : rien ne doit changer pendant une prise.
        let editable = self.recording.is_none();
        ui.add_enabled_ui(editable, |ui| {
            let mut panel = strip::Panel {
                plugins: &self.plugins,
                curves: &mut self.timeline.curves,
                editing: &mut self.editing,
                playhead,
            };
            mixer::show_buses(ui, project, &self.bus_meters, &mut panel);
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(editable, |ui| mixer::add_bus_button(ui, project));
            ui.label("Volume général");
            // La place du limiteur, à droite.
            ui.spacing_mut().slider_width = (ui.available_width() - 320.0).clamp(80.0, 400.0);
            volume(ui, &mut project.master_db, None);
            ui.add_enabled_ui(editable, |ui| {
                mixer::limiter(ui, &mut project.limiter, self.limiter_reduction);
            });
        });
        self.master_meter.show(ui);
    }

    fn status(&mut self, ui: &mut Ui) {
        let mut restart = false;
        let mut reopen = false;
        let mut calibrate = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(session) = &self.session {
                let info = session.output.info();
                ui.weak(format!(
                    "{} · {} Hz · {} canaux · {} · coupures : {}",
                    info.device,
                    info.sample_rate,
                    info.channels,
                    info.format,
                    session.output.xruns()
                ));
                let waits = session.engine.disk_waits();
                if waits > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!("Attentes du disque : {waits}"),
                    )
                    .on_hover_text("Le disque n'a pas suivi : la lecture a attendu, ou une prise a continué sans ce son.");
                }
                if let Some(fault) = session.output.fault() {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Audio : {fault}."));
                    restart = ui.button("Relancer l'audio").clicked();
                }
            } else {
                restart = ui.button("Relancer l'audio").clicked();
            }
            if let Some(session) = self.session.as_ref().filter(|s| s.live.is_some()) {
                for (name, open) in session.keyboards.names() {
                    if open {
                        ui.weak(format!("Clavier : {name}"));
                    } else {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            format!("Clavier occupé : {name}"),
                        )
                        .on_hover_text(
                            "Un autre logiciel s'en sert. Fermez-le, puis désarmez et réarmez la piste.",
                        );
                    }
                }
                if self.timeline.armed.is_some() && session.keyboards.names().next().is_none() {
                    ui.weak("Aucun clavier MIDI branché");
                }
            }
            if let Some(input) = &self.input {
                let info = input.info();
                let latency = self.latency().map_or("non mesurée".to_owned(), |latency| {
                    format!("{:.0} ms", latency * 1_000.0)
                });
                ui.weak(format!(
                    "Entrée : {} · {} · {} Hz · latence {latency}",
                    info.device,
                    channels_text(input.channels()),
                    info.sample_rate
                ));
                if self.calibration.is_some() {
                    ui.spinner();
                    ui.label("Mesure de la latence");
                } else {
                    calibrate = ui
                        .add_enabled(self.recording.is_none(), Button::new("Mesurer la latence"))
                        .on_hover_text(
                            "Joue 5 secondes de métronome dans les haut-parleurs, que le micro doit entendre.",
                        )
                        .clicked();
                }
                if let Some(fault) = input.fault() {
                    ui.colored_label(ui.visuals().error_fg_color, format!("Entrée : {fault}."));
                    reopen = self.recording.is_none() && ui.button("Rouvrir l'entrée").clicked();
                }
            }
            if self.recording.as_ref().is_some_and(|r| r.stopping) {
                ui.spinner();
                ui.label("Finalisation de la prise");
            }
            if self.session.is_some() && self.media.pending() > 0 {
                ui.spinner();
                ui.label(format!("Chargement : {} fichier(s)", self.media.pending()));
            }
            if let Some(export) = &mut self.export {
                ui.spinner();
                ui.label(export.label());
                if ui.button("Abandonner").clicked() {
                    export.cancel();
                }
            }
            if self.collecting.is_some() {
                ui.spinner();
                ui.label("Copie des fichiers");
            }
            if let Some(freezing) = &self.freezing {
                ui.spinner();
                ui.label(format!("Gel de {}", freezing.source.tracks[0].name));
            }
            if self.plugins.is_searching() {
                ui.spinner();
                ui.label("Recherche des plugins");
            }
            match &self.notice {
                Some(Notice::Info(text)) => {
                    ui.label(text);
                }
                Some(Notice::Error(text)) => {
                    ui.colored_label(ui.visuals().error_fg_color, text);
                }
                None => {}
            }
        });
        if calibrate {
            self.start_calibration(ui.ctx());
        }
        if reopen {
            // Rouverte à la prochaine image si une piste est armée.
            self.input = None;
        }
        if restart && self.recording.is_none() {
            self.open_session(ui.ctx());
        }
    }

    fn confirm_dialog(&mut self, ctx: &Context) {
        let Some(leave) = self.confirm.clone() else {
            return;
        };
        let modal = Modal::new(Id::unique("confirm")).show(ctx, |ui| {
            ui.heading("Enregistrer les modifications ?");
            ui.label(format!(
                "« {} » a été modifié. Sans enregistrement, ces changements seront perdus.",
                self.project_name()
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Enregistrer").clicked() && self.save(false) {
                    self.confirm = None;
                    self.leave_now(ctx, leave.clone());
                }
                if ui.button("Ne pas enregistrer").clicked() {
                    self.confirm = None;
                    self.leave_now(ctx, leave.clone());
                }
                if ui.button("Rester ici").clicked() {
                    self.confirm = None;
                }
            });
        });
        if modal.should_close() {
            self.confirm = None;
        }
    }

    /// Relève ce que le moteur a publié depuis la dernière image.
    fn poll_engine(&mut self) -> Status {
        let Some(session) = &mut self.session else {
            return Status::default();
        };
        session.engine.collect_garbage();
        let now = Instant::now();
        let peaks = session.engine.drain_meters();
        self.master_meter.update(peaks.master, now);
        for (meter, peak) in self.track_meters.iter_mut().zip(peaks.tracks) {
            meter.update(peak, now);
        }
        for (meter, peak) in self.bus_meters.iter_mut().zip(peaks.buses) {
            meter.update(peak, now);
        }
        // Une image sans relevé garde presque la valeur précédente.
        let shown = self
            .track_reductions
            .iter_mut()
            .chain(&mut self.bus_reductions);
        let measured = peaks
            .track_reductions
            .into_iter()
            .chain(peaks.bus_reductions);
        for (shown, measured) in shown.zip(measured) {
            *shown = measured.max(*shown * 0.9);
        }
        self.limiter_reduction = peaks.limiter.max(self.limiter_reduction * 0.9);
        // Une piste armée montre ce que capte le micro.
        if let (Some(input), Some(track)) = (&self.input, self.timeline.armed)
            && let Some(meter) = self.track_meters.get_mut(track)
        {
            meter.update(input.take_peak(), now);
        }
        let transport = session.engine.transport();
        let rate = f64::from(session.engine.sample_rate());
        let disk_error = session.engine.take_disk_error();
        let status = Status {
            playing: transport.playing,
            has_content: transport.end > 0,
            playhead: transport.playhead as f64 / rate,
            counting: self.beats_left(
                transport.counting as f64 / rate,
                transport.playhead as f64 / rate,
            ),
        };
        if let Some(error) = disk_error {
            self.fail(format!("Lecture d'un fichier interrompue : {error}."));
        }
        status
    }

    /// Temps qu'il reste à compter avant le départ, à `playhead`.
    fn beats_left(&self, seconds: f64, playhead: f64) -> u32 {
        let map = self.document.project.tempo_map();
        (seconds / map.at(playhead).beat_seconds()).ceil() as u32
    }

    /// Raccourcis clavier, relevés avant les widgets : sinon Espace activerait
    /// aussi le bouton qui a le focus.
    fn shortcuts(&mut self, ctx: &Context, status: Status) -> Option<Action> {
        let asking = self.confirm.is_some() || !self.orphans.is_empty();
        if asking || ctx.text_edit_focused() {
            return None;
        }
        if ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Space)) {
            self.toggle_playback(status.playing);
        }
        ctx.input_mut(|input| {
            let clipboard = input.events.iter().find_map(|event| match event {
                Event::Copy => Some(Action::Copy),
                Event::Cut => Some(Action::Cut),
                Event::Paste(_) | Event::PasteImage(_) => Some(Action::Paste),
                _ => None,
            });
            if clipboard.is_some() {
                return clipboard;
            }
            SHORTCUTS
                .iter()
                .find(|(modifiers, key, _)| input.consume_key(*modifiers, *key))
                .map(|(_, _, action)| *action)
        })
    }

    /// Fige une étape d'annulation et recopie le projet vers le moteur.
    fn settle(&mut self, ctx: &Context) {
        let busy = ctx.input(|input| input.pointer.any_down())
            || ctx.text_edit_focused()
            // Rien ne doit interrompre la lecture pendant une prise.
            || self.recording.is_some();
        if !busy {
            self.plugins.write_states(&mut self.document.project, false);
            let thawed = self.document.commit();
            if !thawed.is_empty() {
                self.notice = Some(Notice::Info(format!(
                    "Modifié, donc dégelé : {}",
                    thawed.join(", ")
                )));
            }
        }
        let sample_rate = self
            .session
            .as_ref()
            .map(|session| session.engine.sample_rate());
        let session = &mut self.session;
        let errors =
            self.plugins
                .update(
                    &mut self.document.project,
                    sample_rate,
                    !busy,
                    |command| match session {
                        Some(session) => session.engine.send(command).map_err(|_| ()),
                        None => Err(()),
                    },
                );
        if !errors.is_empty() {
            self.fail(errors.join(" · "));
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let project = &self.document.project;
        session
            .engine
            .set_master_gain(fader_gain(project.master_db));
        session.engine.set_metronome(self.metronome);
        let engine = &mut session.engine;
        let updated = session
            .sync
            .update(project, &self.media, !busy, |command| engine.send(command));
        if let Err(error) = updated {
            self.fail(error.to_string());
        }
    }

    fn update_title(&mut self, ctx: &Context) {
        let mark = if self.document.is_dirty() { "* " } else { "" };
        let title = format!("{mark}{} - Rustudio", self.project_name());
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }
}

impl eframe::App for App {
    /// Appelée même fenêtre réduite, contrairement à `ui` : une prise doit y
    /// rester surveillée, et une fermeture ne rien perdre.
    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_recording();
        self.poll_calibration();
        self.protect();
        if ctx.input(|input| input.viewport().close_requested()) && !self.quitting {
            if self.recording.is_some() {
                // Garde la prise ; la fermeture suivante demandera d'enregistrer.
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.stop_recording();
            } else if self.document.is_dirty() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.confirm = Some(Leave::Quit);
                // La question serait invisible dans une fenêtre réduite.
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
        }
        // Une fenêtre réduite n'est plus réveillée par l'affichage.
        ctx.request_repaint_after(IDLE_REFRESH);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Tant que la fenêtre principale, leur propriétaire, existe encore.
        self.plugins.close_windows();
        if let Some(recovery) = self.recovery.take() {
            // Ni enregistré ni abandonné : la fenêtre s'est fermée d'elle-même.
            recovery.finish(self.document.is_dirty() && !self.quitting);
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.session.is_some() {
            let errors = self.media.poll(&ctx);
            if !errors.is_empty() {
                self.fail(errors.join(" · "));
            }
            self.prepare_media();
        }
        self.update_input();
        self.update_monitoring();
        self.update_keyboards();
        self.finish_imports();
        self.update_export(&ctx);
        self.finish_freeze();
        self.finish_collect();
        if self.fit_when_loaded && self.media.pending() == 0 {
            self.fit_when_loaded = false;
            self.timeline.fit(self.document.project.end());
        }

        let dropped: Vec<PathBuf> = ctx.input(|input| {
            let files = input.raw.dropped_files.iter();
            files.map(|file| file.path().to_owned()).collect()
        });
        if !dropped.is_empty() {
            if self.recording.is_some() {
                self.fail("Arrêtez d'abord l'enregistrement.");
            } else {
                let others = self.drop_on_kit(&ctx, dropped);
                self.receive_files(&ctx, others);
            }
        }

        let status = self.poll_engine();
        self.resume_position(status.has_content);
        let shortcut = self.shortcuts(&ctx, status);

        let clicked = Panel::top("transport")
            .show(ui, |ui| {
                ui.add_space(4.0);
                let action = self.toolbar(ui, status);
                ui.add_space(4.0);
                action
            })
            .inner;
        Panel::bottom("master").show(ui, |ui| {
            ui.add_space(6.0);
            self.master(ui, status.playhead);
            ui.separator();
            self.status(ui);
            ui.add_space(4.0);
        });
        let mut request = Default::default();
        if self.piano.is_open() {
            let editable = self.recording.is_none();
            request = Panel::bottom("piano")
                .resizable(true)
                .default_size(250.0)
                .min_size(140.0)
                .show(ui, |ui| {
                    if !editable {
                        ui.disable();
                    }
                    self.piano.show(
                        ui,
                        &mut self.document.project,
                        &mut self.plugins,
                        &self.media,
                        status.playhead,
                    )
                })
                .inner;
        }
        let seek = CentralPanel::default()
            .frame(egui::Frame::NONE.fill(ui.visuals().panel_fill))
            .show(ui, |ui| {
                if self.document.project.tracks.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.weak(
                            "Ajoutez ou déposez des fichiers WAV, MP3, FLAC ou MIDI. Pour écrire des notes : Édition, Nouvelle piste MIDI.",
                        )
                    });
                    return None;
                }
                let playback = Playback {
                    playing: status.playing,
                    playhead: status.playhead,
                    recording_from: self.recording.as_ref().map(|recording| recording.from),
                };
                if self.recording.is_some() {
                    ui.disable();
                }
                self.timeline.show(
                    ui,
                    &mut self.document.project,
                    &self.media,
                    &self.track_meters,
                    &self.plugins,
                    &mut self.editing,
                    playback,
                )
            })
            .inner;
        if let Some(clip) = self.timeline.opened.take() {
            self.piano.open(clip);
        }
        match self.timeline.freeze.take() {
            Some((track, true)) => {
                if let Err(error) = self.start_freeze(&ctx, track) {
                    self.fail(error);
                }
            }
            Some((track, false)) => self.document.project.tracks[track].frozen = None,
            None => {}
        }
        self.send(request.commands);
        if let Some(time) = seek.or(request.seek) {
            self.seek(time);
        }
        if let Some(action) = shortcut.or(clicked) {
            self.run(&ctx, action, status.playhead);
        }
        let (tracks, buses) = (self.track_reductions, self.bus_reductions);
        let sample_rate = self
            .session
            .as_ref()
            .map_or(48_000, |session| session.engine.sample_rate());
        mixer::show_window(
            &ctx,
            &mut self.document.project,
            &mut self.plugins,
            &mut self.editing,
            |strip| match strip {
                Strip::Track(index) => tracks[index],
                Strip::Bus(index) => buses[index],
            },
            sample_rate,
            self.recording.is_none(),
        );
        self.plugins
            .windows(&ctx, &self.document.project, self.recording.is_none());
        self.show_audio_panel(&ctx);
        self.show_about(&ctx);
        self.show_export(&ctx);
        self.confirm_dialog(&ctx);
        self.recovery_dialog(&ctx);

        self.settle(&ctx);
        self.update_title(&ctx);

        let meters_moving = self.master_meter.is_moving()
            || self
                .track_meters
                .iter()
                .chain(&self.bus_meters)
                .any(PeakMeter::is_moving);
        if status.playing || meters_moving || self.input.is_some() || self.plugins.is_busy() {
            // Cadencé par la synchronisation verticale.
            ctx.request_repaint();
        } else if !self.plugins.is_empty() {
            ctx.request_repaint_after(PLUGIN_REFRESH);
        } else {
            ctx.request_repaint_after(IDLE_REFRESH);
        }
    }
}

fn channels_text(channels: std::ops::Range<usize>) -> String {
    if channels.len() == 1 {
        format!("canal {}", channels.end)
    } else {
        format!("canaux {} et {}", channels.start + 1, channels.end)
    }
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|found| {
        extensions
            .iter()
            .any(|extension| found.eq_ignore_ascii_case(extension))
    })
}

/// Premier nom libre : « Voix 1.wav », « Voix 2.wav »…
fn take_path(folder: &Path, track: &str) -> PathBuf {
    let name = safe_name(track);
    let mut number = 1;
    loop {
        let path = folder.join(format!("{name} {number}.wav"));
        if !path.exists() {
            return path;
        }
        number += 1;
    }
}

/// Nom acceptable pour un fichier sur les trois systèmes.
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(60)
        .collect();
    // Windows refuse aussi un point final.
    name.trim().trim_end_matches('.').to_owned()
}

/// Place une prise. Ce qui a été capté avant le départ reste dans le fichier,
/// rogné : on peut le retrouver en tirant le bord du clip.
fn take_clip(take: &RecordedTake, from: f64, id: u64) -> Option<Clip> {
    let start = take.start.unwrap_or(from);
    let trimmed = (from - start).max(0.0);
    let length = take.duration - trimmed;
    (length >= MIN_CLIP_SECONDS).then(|| Clip {
        id,
        source: take.path.clone(),
        notes: None,
        curves: Vec::new(),
        start: start + trimmed,
        offset: trimmed,
        length,
        fade_in: 0.0,
        fade_out: 0.0,
        gain_db: 0.0,
        inverted: false,
    })
}

fn format_time(seconds: f64) -> String {
    let tenths = (seconds * 10.0) as u64;
    format!(
        "{:02}:{:02}.{}",
        tenths / 600,
        tenths / 10 % 60,
        tenths % 10
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_start_at_the_playhead() {
        let mut take = RecordedTake {
            path: "prise.wav".into(),
            start: Some(-0.25),
            duration: 3.0,
            missing: 0.0,
            interrupted: None,
        };
        let place = |take: &RecordedTake, from| {
            let clip = take_clip(take, from, 1)?;
            Some((clip.start, clip.offset, clip.length))
        };
        assert_eq!(place(&take, 0.0), Some((0.0, 0.25, 2.75)));
        // Départ pendant la lecture : la prise commence après la tête.
        take.start = Some(4.5);
        assert_eq!(place(&take, 4.0), Some((4.5, 0.0, 3.0)));
        take.start = None;
        assert_eq!(place(&take, 4.0), Some((4.0, 0.0, 3.0)));
        take.start = Some(0.0);
        assert_eq!(place(&take, 3.0), None);
    }

    #[test]
    fn take_names_are_free_and_valid() {
        let folder = std::env::temp_dir().join(format!("rustudio-prises-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Voix_ Léa 1.wav"), "").unwrap();
        let path = take_path(&folder, "Voix: Léa ");
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(path, folder.join("Voix_ Léa 2.wav"));
    }

    #[test]
    fn times_are_formatted() {
        assert_eq!(format_time(0.0), "00:00.0");
        assert_eq!(format_time(83.45), "01:23.4");
    }
}
