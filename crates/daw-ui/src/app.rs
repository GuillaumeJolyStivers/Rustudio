use daw_core::{tr, trf};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use daw_core::effects::Reduction;
use daw_core::{Command, EngineHandle, MAX_BUSES, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Strip};
use daw_io::{
    AudioChoice, AudioInput, AudioOutput, DeviceRef, Hearing, InputChannels, MidiInputs,
    MidiOutputs, NoteTake, Performance, RecordedTake, StreamError, Take, bounce_wav, load_midi,
    measure_latency, save_midi,
};
use daw_plugins::PluginKey;
use eframe::egui::containers::menu::{MenuButton, MenuConfig};
use eframe::egui::{
    self, Button, CentralPanel, Color32, Context, DragAndDrop, Event, Id, LayerId, Modal,
    Modifiers, Order, Panel, PointerButton, PopupCloseBehavior, Pos2, Rect, Sense, TextStyle, Ui,
    ViewportCommand, Window, vec2,
};

mod agent;
mod midi;
#[cfg(test)]
mod trial;

use crate::agent::Agent;
use crate::analyzer::{self, Analyzer, Compared};
use crate::audio_panel::AudioPanel;
use crate::audition;
use crate::automation::Target;
use crate::browser::{self, Browser, Dragged};
use crate::charge::LoadPanel;
use crate::collect;
use crate::creator::{Creator, Sending};
use crate::cursor;
use crate::document::Document;
use crate::effect_presets::EffectPresets;
use crate::equalizer::EqView;
use crate::export::{self, Division, Exporting, Span};
use crate::help::Help;
use crate::links::{self, Pickup, Waiting};
use crate::loudness_meter::LoudnessMeter;
use crate::media::{Media, file_name, safe_name};
use crate::midi_panel::MidiPanel;
use crate::missing::Missing;
use crate::mixer::{self, EffectsView, Live};
use crate::names::{Names, Says, named};
use crate::peak_meter::PeakMeter;
use crate::piano::PianoRoll;
use crate::plugins::Plugins;
use crate::preferences::Preferences;
use crate::project::{
    Clip, Clipboard, GAIN_CEILING_DB, GAIN_FLOOR_DB, LoopRange, Note, Project, Track, fader_gain,
};
use crate::recovery::{self, Orphan, Recovery};
use crate::reference::Reference;
use crate::settings::{Settings, preset_folder, recovery_folder, sound_folder, template_folder};
use crate::shortcuts::{Gesture, Keys};
use crate::sound_tools::only_effects;
use crate::strip::{self, volume};
use crate::sync::{EngineSync, full_setup, part_setup};
use crate::takes::{Looped, passes};
use crate::taps::Taps;
use crate::templates::{Kind, Templates};
use crate::tempo;
use crate::timeline::{self, Place, Playback, Timeline};
use crate::tuner::Tuner;
use crate::updates::Updates;
use crate::versions::{self, Versions};
use crate::voice_editor::VoiceEditor;
use crate::writer::Writer;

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
/// Sons du créateur devenus des échantillons.
const SAMPLE_FOLDER: &str = "Échantillons";
pub const AUDIO_EXTENSIONS: [&str; 3] = ["wav", "mp3", "flac"];
pub const MIDI_EXTENSIONS: [&str; 2] = ["mid", "midi"];

/// Flux audio ouvert et accès à son moteur.
struct Session {
    /// Position entendue, pour dater l'automation écrite.
    hearing: Option<Hearing>,
    /// Appareils MIDI extérieurs.
    outside: Option<MidiOutputs>,
    /// Dernier recalage de leurs horloges.
    synced: Instant,
    output: AudioOutput,
    engine: EngineHandle,
    sync: EngineSync,
    keyboards: MidiInputs,
    /// Piste que le moteur fait jouer par les claviers.
    live: Option<usize>,
    /// Piste à travers laquelle le moteur fait entendre l'entrée.
    monitored: Option<usize>,
    /// Tranche dont le moteur relève le son, pour en dessiner le spectre.
    scoped: Option<Strip>,
    /// Le moteur relève aussi la sortie.
    analyzed: bool,
    /// Sortie ouverte ; `None` : celle du système.
    device: Option<DeviceRef>,
}

/// Fichier ajouté, en attente de décodage pour connaître sa durée.
struct Import {
    path: PathBuf,
    /// `None` : au début d'une nouvelle piste, tel quel.
    place: Option<Place>,
}

/// Piste en train d'être rendue pour être gelée.
struct Freezing {
    /// La piste seule, telle que le rendu l'a prise.
    source: Box<Project>,
    path: PathBuf,
    /// `None` : rendu fini, le fichier se charge.
    result: Option<Receiver<Result<(), String>>>,
}

/// Son du créateur en train de devenir un échantillon.
struct Sampling {
    path: PathBuf,
    /// Nom de la piste qui le recevra ; `None` : une nouvelle boîte à rythme.
    track: Option<String>,
    key: Option<u8>,
    result: Receiver<Result<(), String>>,
}

/// Parts d'un clip en train d'être écrites, pour en faire un kit.
struct Slicing {
    clip: u64,
    parts: Vec<Clip>,
    files: Vec<PathBuf>,
    result: Receiver<Result<(), String>>,
}

/// Fichiers en cours de copie dans le dossier du projet.
struct Collecting {
    copies: Vec<collect::Copy>,
    /// `None` : copies finies, elles se chargent.
    result: Option<Receiver<Result<(), String>>>,
}

/// Prise en cours, ou en train d'être finalisée.
struct Recording {
    /// Toutes les pistes audio armées, dans l'ordre des fichiers.
    audio: Option<(Take, Vec<usize>)>,
    /// Notes jouées, et leur piste.
    notes: Option<(Box<NoteTake>, usize)>,
    /// Position de la tête de lecture au départ, en secondes.
    from: f64,
    /// Boucle répétée pendant la prise.
    looped: Option<Looped>,
    /// Seule partie du projet à garder.
    zone: Option<Range<f64>>,
    /// Retours au début de la boucle, comptés sur la tête de lecture.
    turns: u32,
    playhead: f64,
    /// Ce qui a déjà été posé, à annoncer avec le reste.
    placed: Option<String>,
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
    /// Rang du modèle.
    Template(usize),
    /// `None` : demander quel projet ouvrir.
    Open(Option<PathBuf>),
    Quit,
    /// Fermer, puis rouvrir la version installée.
    Restart,
}

/// Réponse à la récupération d'un projet.
enum Answer {
    Recover,
    Later,
    Discard,
}

#[derive(Clone, Copy, PartialEq)]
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
    Crossfade,
    Cut,
    Copy,
    Paste,
    SelectAll,
    ToggleLoop,
    TogglePunch,
    LoopSelection,
    ToggleMetronome,
    /// Écrit ou non l'automation pendant la lecture.
    ToggleWriting,
    ToggleBrowser,
    Quantize,
    Record,
    Duplicate,
    Delete,
    AddTrack,
    AddMidiTrack,
    AddRhythmTrack,
    /// Fenêtre du créateur de sons, sur la piste qui s'en sert ou une nouvelle.
    CreateSound,
    /// Projet neuf, d'après le modèle de ce rang.
    NewFrom(usize),
    /// Piste ajoutée d'après le modèle de ce rang.
    AddTrackFrom(usize),
    SaveTemplate,
    ManageTemplates,
    AudioDevices,
    MidiDevices,
    Tuner,
    About,
    OpenRecent(usize),
    ForgetRecent,
    Collect,
    Versions,
    MissingFiles,
    Agents,
    AddMarker,
    PreviousMarker,
    NextMarker,
    Preferences,
    FirstSteps,
    ListShortcuts,
    /// Geste propre au clavier.
    Key(Gesture),
}

/// Actions qu'un menu ou un bouton partage avec un raccourci.
const SHARED: [(Gesture, Action); 28] = [
    (Gesture::New, Action::New),
    (Gesture::Open, Action::Open),
    (Gesture::Save, Action::Save),
    (Gesture::SaveAs, Action::SaveAs),
    (Gesture::Export, Action::Export),
    (Gesture::Undo, Action::Undo),
    (Gesture::Redo, Action::Redo),
    (Gesture::Split, Action::Split),
    (Gesture::Crossfade, Action::Crossfade),
    (Gesture::SelectAll, Action::SelectAll),
    (Gesture::Loop, Action::ToggleLoop),
    (Gesture::Punch, Action::TogglePunch),
    (Gesture::LoopSelection, Action::LoopSelection),
    (Gesture::Metronome, Action::ToggleMetronome),
    (Gesture::Write, Action::ToggleWriting),
    (Gesture::Browser, Action::ToggleBrowser),
    (Gesture::Quantize, Action::Quantize),
    (Gesture::Record, Action::Record),
    (Gesture::Duplicate, Action::Duplicate),
    (Gesture::Delete, Action::Delete),
    (Gesture::AddTrack, Action::AddTrack),
    (Gesture::AddMidiTrack, Action::AddMidiTrack),
    (Gesture::AddRhythmTrack, Action::AddRhythmTrack),
    (Gesture::AddMarker, Action::AddMarker),
    (Gesture::PreviousMarker, Action::PreviousMarker),
    (Gesture::NextMarker, Action::NextMarker),
    (Gesture::Preferences, Action::Preferences),
    (Gesture::Help, Action::FirstSteps),
];

impl Action {
    fn of(gesture: Gesture) -> Self {
        let shared = SHARED.iter().find(|(known, _)| *known == gesture);
        shared.map_or(Self::Key(gesture), |(_, action)| *action)
    }

    fn gesture(self) -> Option<Gesture> {
        let shared = SHARED.iter().find(|(_, action)| *action == self);
        shared.map(|(gesture, _)| *gesture)
    }

    /// Ne change ni le projet ni la lecture : permise pendant une prise.
    fn is_harmless(self) -> bool {
        matches!(
            self,
            Self::ToggleMetronome
                | Self::Preferences
                | Self::Agents
                | Self::FirstSteps
                | Self::ListShortcuts
                | Self::Key(
                    Gesture::TrackUp
                        | Gesture::TrackDown
                        | Gesture::ZoomIn
                        | Gesture::ZoomOut
                        | Gesture::Fit
                        | Gesture::Monitor
                )
        )
    }
}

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
    keys: Keys,
    preferences: Preferences,
    help: Help,
    /// Clic droit demandé au clavier : où, et s'il est déjà enfoncé.
    menu_press: Option<(Pos2, bool)>,
    about: bool,
    templates: Templates,
    updates: Updates,
    /// Écoute de l'entrée. Éteinte au lancement : sans casque, elle siffle.
    monitoring: bool,
    /// Position à retrouver après un changement de sortie, en secondes.
    resume: Option<f64>,
    document: Document,
    media: Media,
    imports: Vec<Import>,
    browser: Browser,
    timeline: Timeline,
    piano: PianoRoll,
    voice: VoiceEditor,
    tuner: Tuner,
    load: LoadPanel,
    midi_panel: MidiPanel,
    /// Automation écrite pendant la lecture.
    writer: Writer,
    /// Position entendue au début de l'image.
    writing_at: Option<f64>,
    pickup: Pickup,
    /// Réglage qui attend un bouton de contrôleur.
    linking: Option<Waiting>,
    /// Dernier mouvement d'un bouton de contrôleur.
    turned: Option<Instant>,
    clipboard: Clipboard,
    /// Réglage d'écoute : ni enregistré, ni exporté, ni annulable.
    metronome: bool,
    /// Une mesure battue avant chaque prise. Réglage d'écoute aussi.
    count_in: bool,
    fit_when_loaded: bool,
    track_meters: Vec<PeakMeter>,
    bus_meters: Vec<PeakMeter>,
    /// Ce que les effets retirent, pistes puis bus.
    track_reductions: [Reduction; MAX_TRACKS],
    bus_reductions: [Reduction; MAX_BUSES],
    master_reduction: Reduction,
    limiter_reduction: f32,
    /// Changements de tempo et de mesure que la barre est en train de régler.
    tempo_held: Option<[f64; 2]>,
    taps: Taps,
    /// Tranche dont les effets sont affichés.
    editing: Option<Strip>,
    effects_view: EffectsView,
    master_meter: PeakMeter,
    loudness: LoudnessMeter,
    analyzer: Analyzer,
    reference: Reference,
    export: Option<Exporting>,
    export_open: bool,
    freezing: Option<Freezing>,
    creator: Creator,
    sampling: Option<Sampling>,
    slicing: Option<Slicing>,
    collecting: Option<Collecting>,
    /// Question « enregistrer avant de… ? » affichée.
    confirm: Option<Leave>,
    /// `None` : aucun dossier où écrire.
    recovery: Option<Recovery>,
    /// Projets de sessions interrompues, proposés un par un.
    orphans: Vec<Orphan>,
    /// Ce qu'il faut dire du plugin qui a fait planter la session précédente.
    blamed: Option<String>,
    versions: Versions,
    missing: Missing,
    agent: Agent,
    /// La fenêtre a été dessinée depuis le dernier appel de `logic`.
    drawn: bool,
    /// Fichiers passés en argument, qui attendent la réponse.
    waiting: Vec<PathBuf>,
    quitting: bool,
    /// Rouvrir la nouvelle version après la fermeture.
    relaunch: bool,
    title: String,
    notice: Option<Notice>,
}

impl App {
    pub fn new(ctx: &Context, initial_files: Vec<PathBuf>) -> Self {
        let mut app = Self::with(ctx, Settings::load());
        app.open_session(ctx);
        app.plugins.start(ctx, &app.settings);
        app.updates.clean();
        app.updates.start(ctx, &app.settings.updates);
        app.apply_agents(ctx, false);
        if let Some(folder) = recovery_folder() {
            app.guard(&folder);
        }
        if app.orphans.is_empty() {
            app.receive_files(ctx, initial_files);
        } else {
            app.waiting = initial_files;
        }
        app
    }

    /// La fenêtre seule, sans son, sans plugins et sans copie de secours.
    fn with(ctx: &Context, settings: Settings) -> Self {
        settings.look.apply(ctx);
        ctx.add_plugin(Names);
        let now = Instant::now();
        let mut app = Self {
            session: None,
            plugins: Plugins::new(ctx),
            input: None,
            recording: None,
            calibration: None,
            keys: Keys::new(&settings.shortcuts),
            settings,
            audio_panel: AudioPanel::default(),
            preferences: Preferences::default(),
            help: Help::default(),
            menu_press: None,
            about: false,
            templates: Templates::new(template_folder()),
            updates: Updates::default(),
            monitoring: false,
            resume: None,
            document: Document::default(),
            media: Media::default(),
            imports: Vec::new(),
            browser: Browser::default(),
            timeline: Timeline::new(),
            piano: PianoRoll::new(),
            voice: VoiceEditor::new(),
            tuner: Tuner::default(),
            load: LoadPanel::default(),
            midi_panel: MidiPanel::default(),
            writer: Writer::default(),
            writing_at: None,
            pickup: Pickup::default(),
            linking: None,
            turned: None,
            clipboard: Clipboard::default(),
            metronome: false,
            count_in: false,
            fit_when_loaded: false,
            track_meters: (0..MAX_TRACKS).map(|_| PeakMeter::new(now)).collect(),
            bus_meters: (0..MAX_BUSES).map(|_| PeakMeter::new(now)).collect(),
            track_reductions: [Reduction::default(); MAX_TRACKS],
            bus_reductions: [Reduction::default(); MAX_BUSES],
            master_reduction: Reduction::default(),
            limiter_reduction: 0.0,
            tempo_held: None,
            taps: Taps::default(),
            editing: None,
            effects_view: EffectsView {
                eq: EqView::default(),
                presets: EffectPresets::new(preset_folder()),
            },
            master_meter: PeakMeter::new(now),
            loudness: LoudnessMeter::default(),
            analyzer: Analyzer::default(),
            reference: Reference::default(),
            export: None,
            export_open: false,
            freezing: None,
            creator: Creator::new(sound_folder()),
            sampling: None,
            slicing: None,
            collecting: None,
            confirm: None,
            recovery: None,
            orphans: Vec::new(),
            waiting: Vec::new(),
            blamed: None,
            versions: Versions::default(),
            missing: Missing::default(),
            agent: Agent::default(),
            drawn: true,
            quitting: false,
            relaunch: false,
            title: String::new(),
            notice: None,
        };
        app.creator.favorites = app.settings.favorite_sounds.clone();
        app
    }

    /// Retrouve ce qu'un arrêt brutal a laissé dans ce dossier, puis y protège cette session.
    fn guard(&mut self, folder: &Path) {
        let culprits = recovery::culprits(folder);
        self.orphans = recovery::find(folder);
        self.blame(&culprits);
        match Recovery::start(folder) {
            Ok(recovery) => {
                daw_plugins::note_crashes(&recovery.note());
                self.recovery = Some(recovery);
            }
            Err(error) => self.fail(trf!(
                "Pas de sauvegarde automatique : {error}.",
                "No autosave: {error}."
            )),
        }
    }

    /// Laisse de côté les plugins qui ont fait planter Rustudio.
    fn blame(&mut self, culprits: &[PluginKey]) {
        if culprits.is_empty() {
            return;
        }
        self.plugins.blame(culprits, &mut self.settings);
        // Au pire, un nouveau plantage le désignera encore.
        let _ = self.settings.save();
        let names: BTreeSet<_> = culprits.iter().map(|key| file_name(&key.path)).collect();
        let names = names.into_iter().collect::<Vec<_>>().join(", ");
        let text = trf!(
            "Un plugin a fait planter Rustudio : {names}. Il reste de côté, avec ses réglages, \
             jusqu'à ce que vous cliquiez sur « Réessayer ».",
            "A plugin crashed Rustudio: {names}. It is set aside, with its settings, until you \
             click “Try again”."
        );
        if self.orphans.is_empty() {
            self.fail(text.clone());
        }
        self.blamed = Some(text);
    }

    /// Tient à jour la copie de secours.
    fn protect(&mut self) {
        let Some(recovery) = &mut self.recovery else {
            return;
        };
        let document = &self.document;
        recovery.update(document.path(), &document.project, document.is_dirty());
        if let Some(error) = recovery.take_error() {
            self.fail(trf!(
                "Sauvegarde automatique impossible : {error}.",
                "Autosave failed: {error}."
            ));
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
            .map_or(tr!("Sans titre", "Untitled").into(), |name| {
                name.to_string_lossy()
            })
            .into_owned();
        let (age, outdated) = (recovery::age(orphan.modified), orphan.is_outdated());
        // Le système n'a pas toujours dit qui a planté.
        let suspect = self.blamed.is_none() && orphan.project.plugins().next().is_some();
        let mut bare = false;
        let mut answer = None;
        Modal::new(Id::unique("recovery")).show(ctx, |ui| {
            ui.heading(tr!("Récupérer votre travail ?", "Recover your work?"));
            ui.label(trf!(
                "Rustudio s'est arrêté avant l'enregistrement de « {name} », modifié {age}.", "Rustudio stopped before “{name}”, \
                                                                                               modified {age}, was saved."
            ));
            if outdated {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr!(
                        "Ce projet a été enregistré depuis : la copie est plus ancienne que \
                         le fichier.",
                        "This project has been saved since: the copy is older than the file."
                    ),
                );
            }
            if let Some(blamed) = &self.blamed {
                ui.add_space(4.0);
                ui.label(blamed);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("Récupérer", "Recover")).clicked() {
                    answer = Some(Answer::Recover);
                }
                if suspect
                    && ui
                        .button(tr!("Récupérer sans les plugins", "Recover without plugins"))
                        .on_hover_text(tr!(
                            "Si l'un d'eux est en cause. Ils gardent leur place et leurs réglages",
                            "If one of them is to blame. They keep their place and settings"
                        ))
                        .clicked()
                {
                    bare = true;
                    answer = Some(Answer::Recover);
                }
                if ui.button(tr!("Plus tard", "Later")).clicked() {
                    answer = Some(Answer::Later);
                }
                if ui
                    .button(tr!("Supprimer la copie", "Delete the copy"))
                    .on_hover_text(tr!("Définitif", "Permanent"))
                    .clicked()
                {
                    answer = Some(Answer::Discard);
                }
            });
        });
        let Some(answer) = answer else {
            return;
        };
        if bare {
            self.plugins.hold_all();
        }
        match (answer, &mut self.recovery) {
            (Answer::Recover, Some(recovery)) => {
                let (path, project) = recovery.adopt(self.orphans.remove(0));
                self.replace_document(ctx, Document::recover(path, project));
                self.notice = Some(Notice::Info(
                    tr!(
                        "Projet récupéré. Enregistrez-le pour le garder.",
                        "Project recovered. Save it to keep it."
                    )
                    .to_owned(),
                ));
                // Les autres seront proposés au prochain lancement.
                self.orphans.clear();
            }
            (Answer::Recover, None) => {
                // Sans copie de cette session, l'ancienne reste la seule : on la garde.
                let orphan = self.orphans.remove(0);
                self.replace_document(ctx, Document::recover(orphan.path, orphan.project));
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
            let warning = trf!(
                "Sortie du système utilisée : {error}.",
                "Using the system output: {error}."
            );
            device = None;
            opened = AudioOutput::open(None, *buffer);
            self.fail(warning);
        }
        match opened {
            Ok((mut output, mut engine)) => {
                let Some(live) = engine.take_live_input() else {
                    return;
                };
                let hearing = output.take_hearing();
                let outside = output.take_hearing().map(MidiOutputs::new).transpose();
                let outside = outside.unwrap_or_else(|error| {
                    self.fail(trf!(
                        "Sorties MIDI inaccessibles : {error}.",
                        "MIDI outputs unavailable: {error}."
                    ));
                    None
                });
                let ctx = ctx.clone();
                let keyboards = MidiInputs::new(live, move || ctx.request_repaint());
                let sample_rate = engine.sample_rate();
                self.media.set_sample_rate(sample_rate);
                self.browser.audition.forget_engine();
                self.reference.forget_engine();
                self.session = Some(Session {
                    hearing,
                    outside,
                    synced: Instant::now(),
                    output,
                    engine,
                    sync: EngineSync::new(sample_rate),
                    keyboards,
                    live: None,
                    monitored: None,
                    scoped: None,
                    analyzed: false,
                    device,
                });
            }
            Err(error) => self.fail(error.to_string()),
        }
    }

    fn send(&mut self, commands: impl IntoIterator<Item = Command>) {
        let commands: Vec<_> = commands
            .into_iter()
            .filter_map(|command| self.divert(command))
            .collect();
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
            for path in audio {
                self.add_sound(path, None);
            }
            self.import_midi(&midi, None);
        }
    }

    /// Ajoute un fichier audio au projet, une fois décodé.
    fn add_sound(&mut self, path: PathBuf, place: Option<Place>) {
        self.media.request(&path);
        self.imports.push(Import { path, place });
    }

    /// Dépose un fichier tiré du volet, ou montre où il tomberait.
    fn drag_sound(&mut self, ui: &Ui, central: Rect) {
        let ctx = ui.ctx().clone();
        let Some(dragged) = DragAndDrop::payload::<Dragged>(&ctx) else {
            return;
        };
        let path = &dragged.0;
        let (at, free, released) = ctx.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.latest_pos(),
                input.modifiers.alt,
                pointer.any_released(),
            )
        });
        // Le créateur de sons prend lui-même ce qu'on lâche sur lui.
        let taken = at.is_some_and(|at| self.creator.covers(at));
        let Some(at) = at.filter(|_| self.recording.is_none() && !taken) else {
            return;
        };
        let project = &self.document.project;
        let midi = has_extension(path, &MIDI_EXTENSIONS);
        let in_kit = !midi && self.piano.drop_target(project, Some(at)).is_some();
        let place = if project.tracks.is_empty() {
            let start = Place {
                start: 0.0,
                track: None,
            };
            central.contains(at).then_some(start)
        } else {
            self.timeline.place_at(project, at, free)
        };
        // Les notes vont toujours sur de nouvelles pistes.
        let place = place.map(|place| Place {
            track: place.track.filter(|_| !midi),
            ..place
        });
        if released {
            DragAndDrop::clear_payload(&ctx);
            if in_kit {
                self.drop_on_kit(Some(at), vec![path.clone()]);
            } else if let Some(place) = place {
                self.drop_at(path.clone(), place);
            }
            return;
        }
        if let Some(place) = place.filter(|_| !in_kit && !project.tracks.is_empty()) {
            let sound = self.browser.audition.sound.as_ref();
            let sound = sound.filter(|sound| sound.path == *path && sound.whole);
            let tempo = f64::from(project.tempo_map().at(place.start).tempo);
            let seconds = sound.map(|sound| match sound.tempo {
                Some(own) => audition::quarters(sound.seconds, own) * 60.0 / tempo,
                None => sound.seconds,
            });
            self.timeline.paint_place(ui, place, seconds);
        }
        let layer = LayerId::new(
            Order::Tooltip,
            Id::unique(tr!("fichier tiré", "dragged file")),
        );
        let painter = ctx.layer_painter(layer);
        let visuals = ui.visuals();
        let text = painter.layout_no_wrap(
            file_name(path),
            TextStyle::Body.resolve(ui.style()),
            visuals.strong_text_color(),
        );
        let corner = at + vec2(14.0, 10.0);
        let back = Rect::from_min_size(corner, text.size()).expand2(vec2(6.0, 3.0));
        painter.rect_filled(back, 4, visuals.window_fill);
        painter.galley(corner, text, visuals.strong_text_color());
    }

    fn drop_at(&mut self, path: PathBuf, place: Place) {
        if has_extension(&path, &MIDI_EXTENSIONS) {
            self.import_midi(&[path], Some(place.start));
        } else {
            self.add_sound(path, Some(place));
        }
    }

    /// Volet de fichiers, et ce qu'il fait entendre.
    fn show_browser(&mut self, ui: &mut Ui, playhead: f64) {
        let project = &self.document.project;
        let tempo = f64::from(project.tempo_map().at(playhead).tempo);
        let recording = self.recording.is_some();
        let mut request = None;
        if self.browser.open {
            request = Panel::left("files")
                .resizable(true)
                .default_size(250.0)
                .min_size(190.0)
                .show(ui, |ui| {
                    if recording {
                        ui.disable();
                    }
                    let folders = &mut self.settings.sound_folders;
                    self.browser.show(ui, folders, tempo)
                })
                .inner;
        }
        match request {
            Some(browser::Request::Save) => {
                if let Err(error) = self.settings.save() {
                    self.fail(trf!(
                        "Dossiers favoris non mémorisés : {error}.",
                        "Favourite folders not saved: {error}."
                    ));
                }
            }
            Some(browser::Request::Add(path)) => {
                let place = Place {
                    start: playhead,
                    track: None,
                };
                self.drop_at(path, place);
            }
            None => {}
        }
        let audition = &mut self.browser.audition;
        if recording || !self.browser.open {
            // Le micro l'entendrait.
            audition.stop();
        }
        let Some(session) = &self.session else {
            return;
        };
        let settled = !ui.input(|input| input.pointer.any_down());
        match audition.update(ui.ctx(), session.engine.sample_rate(), tempo, settled) {
            Ok(command) => self.send(command),
            Err(error) => self.fail(error),
        }
    }

    #[cfg(target_os = "macos")]
    fn open_from_finder(&mut self, ctx: &Context) {
        let files = crate::opened::take(ctx);
        if files.is_empty() {
            return;
        }
        if self.recording.is_some() {
            self.fail(tr!(
                "Arrêtez d'abord l'enregistrement.",
                "Stop recording first."
            ));
        } else if self.orphans.is_empty() {
            self.receive_files(ctx, files);
        } else {
            self.waiting.extend(files);
        }
    }

    /// Ajoute au kit ouvert les sons lâchés sur lui. Renvoie les autres fichiers.
    fn drop_on_kit(&mut self, at: Option<Pos2>, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        let project = &mut self.document.project;
        let target = self.piano.drop_target(project, at);
        let Some((track, key)) = target else {
            return paths;
        };
        let (sounds, others): (Vec<_>, Vec<_>) = paths
            .into_iter()
            .map(|path| std::path::absolute(&path).unwrap_or(path))
            .partition(|path| has_extension(path, &AUDIO_EXTENSIONS));
        if let Some(kit) = &mut project.tracks[track].kit
            && let Some(first) = kit.receive(sounds.clone(), key)
        {
            self.piano.dropped(project, track, first, &sounds);
        }
        others
    }

    /// Ajoute une piste par instrument de chaque fichier MIDI, à partir de `start`.
    fn import_midi(&mut self, paths: &[PathBuf], start: Option<f64>) {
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
            let first = project.tracks.len();
            if project.import_midi(&file, &stem) < file.tracks.len() {
                problems.push(trf!(
                    "{name} : pistes en trop, le projet est limité à {MAX_TRACKS}",
                    "{name}: too many tracks, a project is limited to {MAX_TRACKS}"
                ));
            }
            if let Some(start) = start.filter(|start| *start > 0.0) {
                let map = project.tempo_map();
                let ahead = map.quarters(start);
                let tracks = project.tracks.iter_mut().skip(first);
                for clip in tracks.flat_map(|track| &mut track.clips) {
                    clip.remap(|time| map.seconds(map.quarters(time) + ahead));
                }
            }
            if !alone && !file.changes.is_empty() {
                problems.push(trf!(
                    "{name} change de tempo ou de mesure : ceux du projet sont gardés",
                    "{name} changes tempo or time signature: the project keeps its own"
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
        let waiting = |import: &Import| {
            self.media.get(&import.path).is_none() && !self.media.has_failed(&import.path)
        };
        if self.imports.is_empty() || self.imports.iter().any(waiting) {
            return;
        }
        let project = &mut self.document.project;
        self.fit_when_loaded |= project.clips().next().is_none();
        let mut full = false;
        for Import { path, place } in std::mem::take(&mut self.imports) {
            // Les échecs ont déjà été signalés.
            let Some(audio) = self.media.get(&path) else {
                continue;
            };
            let mut clip = Clip {
                length: audio.duration(),
                ..Clip::audio(project.next_id(), path.clone(), 0.0)
            };
            if let Some(place) = place {
                let tempo = self.browser.audition.tempo_of(&path, clip.length);
                if let Some(tempo) = tempo {
                    // Une boucle compte un nombre entier de temps, pour se répéter juste.
                    let whole = audition::quarters(clip.length, tempo) * 60.0 / tempo;
                    clip.length = clip.length.min(whole);
                    clip.stretch.tempo = Some(tempo);
                }
                clip.follow(place.start, &project.tempo_map());
                self.timeline.selected = [clip.id].into();
                // La piste a pu disparaître pendant le décodage.
                let track = place.track.and_then(|index| project.tracks.get_mut(index));
                if let Some(track) = track.filter(|track| track.accepts(&clip)) {
                    track.clips.push(clip);
                    continue;
                }
            }
            if project.tracks.len() >= MAX_TRACKS {
                full = true;
                break;
            }
            project.tracks.push(Track {
                name: file_name(&path),
                clips: vec![clip],
                ..Default::default()
            });
        }
        if full {
            self.fail(trf!(
                "Le projet est limité à {MAX_TRACKS} pistes.",
                "A project is limited to {MAX_TRACKS} tracks."
            ));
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
            Leave::New => self.replace_document(ctx, Document::default()),
            Leave::Template(rank) => match self.templates.project(rank) {
                Ok(project) => self.replace_document(ctx, Document::from_template(project)),
                Err(error) => self.fail(error),
            },
            Leave::Open(path) => {
                let picked = path.or_else(|| {
                    rfd::FileDialog::new()
                        .add_filter(
                            tr!("Projet Rustudio", "Rustudio project"),
                            &[PROJECT_EXTENSION],
                        )
                        .pick_file()
                });
                let Some(path) = picked else {
                    return;
                };
                match Document::open(path.clone()) {
                    Ok(document) => {
                        self.replace_document(ctx, document);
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
            Leave::Quit | Leave::Restart => {
                self.relaunch = matches!(leave, Leave::Restart);
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn replace_document(&mut self, ctx: &Context, document: Document) {
        self.send([Command::Pause, Command::Seek(0)]);
        self.resume = None;
        self.document = document;
        self.agent.forget();
        self.plugins.close_windows();
        self.plugins.relocate(&mut self.document.project);
        self.imports.clear();
        self.freezing = None;
        self.collecting = None;
        self.media.clear();
        self.request_sounds();
        self.forget_choices();
        self.versions.close();
        self.missing
            .check(&self.document.project, self.document.path(), ctx);
        self.fit_when_loaded = true;
        self.notice = None;
    }

    fn request_sounds(&mut self) {
        for source in self.document.project.clips().flat_map(Clip::sources) {
            self.media.request(source);
        }
    }

    /// Ce qui désignait des pistes ou des clips par leur rang ou leur numéro.
    fn forget_choices(&mut self) {
        self.timeline.selected.clear();
        self.timeline.unfolded.clear();
        self.timeline.curves.clear();
        // Sinon la piste de même rang ouvrirait le micro.
        self.timeline.armed.clear();
    }

    /// Remplace le contenu du projet par une version précédente, d'un geste annulable.
    fn go_back(&mut self, version: Project) {
        self.plugins.write_states(&mut self.document.project, true);
        self.document.commit();
        self.document.project = version;
        self.plugins.close_windows();
        self.plugins.relocate(&mut self.document.project);
        self.piano.close();
        self.voice.close();
        self.editing = None;
        self.forget_choices();
        self.request_sounds();
        self.notice = Some(Notice::Info(
            tr!(
                "Version précédente reprise. Annuler ramène au projet d'avant.",
                "Previous version restored. Undo brings back the project."
            )
            .to_owned(),
        ));
    }

    fn show_safety(&mut self, ctx: &Context) {
        let free = self.recording.is_none() && self.freezing.is_none() && self.collecting.is_none();
        if let Some(version) = self.versions.show(ctx, &self.document.project, free) {
            self.go_back(version);
        }
        if let Some(found) = self.missing.show(ctx, &self.document.project, free) {
            self.document.relocate(&found);
            for (old, new) in &found {
                self.media.forget(old);
                self.media.request(new);
            }
            self.notice = Some(Notice::Info(trf!(
                "{} fichier(s) retrouvé(s). Enregistrez le projet pour le retenir.",
                "{} file(s) found. Save the project to remember them."; found.len()
            )));
        }
    }

    /// Renvoie vrai si le projet est bien enregistré.
    fn save(&mut self, ask_path: bool) -> bool {
        let current = self.document.path().map(Path::to_owned);
        let path = match current {
            Some(path) if !ask_path => Some(path),
            _ => rfd::FileDialog::new()
                .add_filter(
                    tr!("Projet Rustudio", "Rustudio project"),
                    &[PROJECT_EXTENSION],
                )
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
        let kept = versions::keep(&path);
        match self.document.save(path.clone()) {
            Ok(()) => {
                self.versions.refresh(&path);
                self.notice = Some(match kept {
                    Ok(()) => Notice::Info(trf!("Enregistré : {}", "Saved: {}"; path.display())),
                    Err(error) => Notice::Error(trf!(
                        "Enregistré, mais sans garder la version précédente : {error}.",
                        "Saved, but the previous version was not kept: {error}."
                    )),
                });
                self.remember(&path);
                true
            }
            Err(error) => {
                self.fail(trf!(
                    "Enregistrement impossible : {error}",
                    "Cannot save: {error}"
                ));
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
            || self.sampling.is_some()
            || self.slicing.is_some()
            || self.export.is_some()
            || self.media.pending() > 0
        {
            return Err(tr!(
                "Attendez la fin du gel, de l'export, de la copie ou du chargement.",
                "Wait for the freeze, export, copy or loading to finish."
            )
            .to_owned());
        }
        let project = &self.document.project;
        if let Some(path) = project.files().find(|path| self.media.has_failed(path)) {
            let name = file_name(path);
            return Err(trf!(
                "{name} est illisible ou introuvable.",
                "{name} is unreadable or not found."
            ));
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err(tr!(
                "Enregistrez d'abord le projet : les fichiers vont à côté.",
                "Save the project first: the files go next to it."
            )
            .to_owned());
        }
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).to_owned();
        let copies = collect::plan(self.document.project.files(), &folder);
        if copies.is_empty() {
            let text = tr!(
                "Tous les fichiers sont déjà dans le dossier du projet.",
                "All files are already in the project folder."
            );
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
                Err(TryRecvError::Disconnected) => {
                    Some(tr!("la copie s'est arrêtée", "the copy has stopped").to_owned())
                }
            };
            if let Some(error) = error {
                self.collecting = None;
                self.fail(trf!(
                    "Rien n'est rassemblé. {error}.",
                    "Nothing was collected. {error}."
                ));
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
                self.notice = Some(Notice::Info(trf!(
                    "Projet rassemblé : {count} fichier(s) copié(s) dans « {folder} ».",
                    "Project collected: {count} file(s) copied to “{folder}”."
                )));
            }
        }
    }

    fn project_name(&self) -> String {
        self.document
            .path()
            .and_then(Path::file_stem)
            .map_or(tr!("Sans titre", "Untitled").into(), |name| {
                name.to_string_lossy()
            })
            .into_owned()
    }

    /// Pistes armées de ce genre, dans l'ordre où elles l'ont été.
    fn armed_tracks(&self, midi: bool) -> impl Iterator<Item = (usize, &Track)> {
        let tracks = &self.document.project.tracks;
        let armed = self.timeline.armed.iter();
        armed
            .filter_map(|index| Some((*index, tracks.get(*index)?)))
            .filter(move |(_, track)| track.is_midi() == midi)
    }

    /// Piste à travers laquelle l'entrée s'écoute : la dernière armée.
    fn listening_track(&self) -> Option<(usize, &Track)> {
        self.armed_tracks(false).last()
    }

    /// Canaux de l'entrée qu'enregistre cette piste.
    fn input_choice(&self, track: &Track) -> Option<InputChannels> {
        track.input.or(self.settings.audio.channels)
    }

    /// Piste jouée par les claviers : la piste MIDI armée, sinon celle de
    /// l'éditeur de notes, qui passe devant pendant la saisie pas à pas.
    fn live_track(&self) -> Option<usize> {
        let edited = self.piano.track(&self.document.project);
        let edited = self.creator.track(&self.document.project).or(edited);
        if self.piano.is_stepping() && self.recording.is_none() {
            return edited;
        }
        self.armed_tracks(true)
            .next()
            .map(|(index, _)| index)
            .or(edited)
    }

    /// Ouvre ou libère les claviers MIDI, et les relie à leur piste. Beaucoup de
    /// pilotes n'acceptent qu'un logiciel à la fois : ils ne sont pris qu'au besoin.
    fn update_keyboards(&mut self) {
        let live = self.live_track();
        let wanted = live.is_some() || self.wants_controllers();
        let Some(session) = &mut self.session else {
            return;
        };
        let mut searched = Ok(());
        if wanted {
            searched = session.keyboards.search();
        } else {
            session.keyboards.close();
        }
        let stepping = self.piano.is_stepping() && self.recording.is_none();
        session.keyboards.listen(stepping);
        let played: Vec<_> = session.keyboards.played().collect();
        // En cas d'échec, renvoyé à la prochaine image.
        if session.live != live && session.engine.send(Command::SetLiveTrack(live)).is_ok() {
            session.live = live;
        }
        if let Err(error) = searched {
            self.fail(trf!(
                "Claviers MIDI inaccessibles : {error}.",
                "MIDI keyboards unavailable: {error}."
            ));
        }
        for key in played {
            let request = self.piano.play_step(&mut self.document.project, key);
            self.send(request.commands);
        }
    }

    /// Ouvre ou libère le micro selon les pistes armées.
    fn update_input(&mut self) {
        let count = self.document.project.tracks.len();
        self.timeline.armed.retain(|track| *track < count);
        // Une piste MIDI n'a pas besoin du micro.
        if self.listening_track().is_none() && !self.tuner.open {
            self.input = None;
        } else if self.input.is_none()
            && let Some(session) = &mut self.session
        {
            match AudioInput::open(&self.settings.audio, session.engine.sample_rate()) {
                Ok((input, listener)) => {
                    // File pleine : rouvert à la prochaine image.
                    if session.engine.send(Command::SetMonitor(listener)).is_ok() {
                        self.timeline.inputs = input.info().channels;
                        self.input = Some(input);
                    }
                }
                Err(error) => {
                    let tracks = &self.document.project.tracks;
                    self.timeline.armed.retain(|track| tracks[*track].is_midi());
                    let what = if self.tuner.open {
                        tr!("Accordeur", "Tuner")
                    } else {
                        tr!("Enregistrement", "Recording")
                    };
                    self.tuner.open = false;
                    self.fail(trf!(
                        "{what} impossible : {error}.",
                        "{what} unavailable: {error}."
                    ));
                }
            }
        }
    }

    /// L'accordeur ouvre l'entrée tant que sa fenêtre est là.
    fn show_tuner(&mut self, ctx: &Context) {
        let open = self.tuner.open;
        let Some(input) = &mut self.input else {
            self.tuner.silence();
            if open {
                self.tuner.show(ctx, None);
            }
            return;
        };
        let rate = input.info().sample_rate;
        let heard = input.tuned(open);
        if open {
            self.tuner.listen(rate, heard);
            let name = input.info().device.to_string();
            self.tuner.show(ctx, Some(&name));
        } else {
            heard.for_each(drop);
            self.tuner.silence();
        }
    }

    /// Fait entendre l'entrée à travers la piste armée. Pendant une mesure de
    /// latence, le métronome y reviendrait en écho.
    fn update_monitoring(&mut self) {
        let listening = self.listening_track();
        if let (Some(input), Some((_, track))) = (&self.input, listening) {
            input.monitor(self.input_choice(track));
        }
        let wanted = listening
            .map(|(index, _)| index)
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
        let mut changed = false;
        let settled = self.recording.is_none() && self.export.is_none();
        Window::new(tr!("À propos de Rustudio", "About Rustudio"))
            .open(&mut self.about)
            .resizable(false)
            .show(ctx, |ui| {
                ui.strong(concat!("Rustudio ", env!("CARGO_PKG_VERSION")));
                ui.label(tr!(
                    "Logiciel libre, sans aucune garantie, sous GNU GPL 3 ou ultérieure.",
                    "Free software, with no warranty, under the GNU GPL 3 or later."
                ));
                ui.label(concat!("Code source : ", env!("CARGO_PKG_REPOSITORY")));
                ui.label(tr!(
                    "Composants tiers : fichier LICENCES-TIERCES.txt, installé avec Rustudio.",
                    "Third-party components: LICENCES-TIERCES.txt, installed with Rustudio."
                ));
                ui.separator();
                changed = self.updates.show(ui, &mut self.settings.updates, settled);
            });
        if (self.updates.poll(&mut self.settings.updates) || changed)
            && let Err(error) = self.settings.save()
        {
            self.fail(trf!(
                "Réglages non mémorisés : {error}.",
                "Settings not saved: {error}."
            ));
        }
        if std::mem::take(&mut self.updates.restart) {
            self.leave(ctx, Leave::Restart);
        }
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
            self.fail(trf!(
                "Réglages audio non mémorisés : {error}.",
                "Audio settings not saved: {error}."
            ));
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

    fn stop(&mut self) {
        self.stop_recording();
        self.send([Command::Pause, Command::Seek(0)]);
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
            return Err(tr!(
                "Enregistrement impossible sans sortie audio.",
                "Cannot record without an audio output."
            )
            .to_owned());
        }
        if self.calibration.is_some() {
            return Err(tr!(
                "Attendez la fin de la mesure de latence.",
                "Wait for the latency measurement to finish."
            )
            .to_owned());
        }
        if self.media.pending() > 0 {
            return Err(tr!(
                "Attendez la fin du chargement avant d'enregistrer.",
                "Wait for loading to finish before recording."
            )
            .to_owned());
        }
        let range = self.document.project.loop_range;
        let zone = (range.punch && range.is_set()).then_some(range.start..range.end);
        if zone.as_ref().is_some_and(|zone| from >= zone.end) {
            return Err(tr!(
                "La tête de lecture est après la région à enregistrer.",
                "The playhead is past the region to record."
            )
            .to_owned());
        }
        if self.timeline.armed.is_empty() {
            let edited = self.piano.track(&self.document.project);
            self.timeline.armed.extend(edited);
        }
        if self.timeline.armed.is_empty() {
            // Les prises vont à côté du projet : inutile d'ajouter une piste sans lui.
            self.require_folder()?;
            let project = &mut self.document.project;
            if project.tracks.len() >= MAX_TRACKS {
                return Err(tr!(
                    "Armez une piste avec son bouton R.",
                    "Arm a track with its R button."
                )
                .to_owned());
            }
            project.add_track();
            self.timeline.armed.push(project.tracks.len() - 1);
        }
        let looped = self.looped(range, from);
        // Le clavier d'abord : s'il manque, aucun fichier n'est créé.
        let played = self.armed_tracks(true).next().map(|(index, _)| index);
        if played.is_some() {
            self.update_keyboards();
        }
        let keyboards = self.session.as_ref().map(|session| &session.keyboards);
        let ready = keyboards.is_some_and(|keyboards| keyboards.names().any(|(_, open)| open));
        if played.is_some() && !ready {
            return Err(tr!(
                "Branchez un clavier MIDI, ou désarmez la piste MIDI pour enregistrer \
                 les autres.",
                "Plug in a MIDI keyboard, or disarm the MIDI track to record the others."
            )
            .to_owned());
        }
        let waits = self.listening_track().is_some();
        if waits {
            self.require_folder()?;
        }
        if looped.is_some() {
            // Une boucle qui reviendrait pendant l'ouverture du micro fausserait le compte
            // des passages.
            let start = self.frames(from);
            self.send([Command::Pause, Command::Seek(start)]);
        }
        let notes = match (&self.session, played) {
            (Some(session), Some(track)) => {
                let frames = looped.map(|looped| self.frames(looped.length));
                let take = session.keyboards.start_take(&session.output, frames)?;
                Some((Box::new(take), track))
            }
            _ => None,
        };
        let audio = if waits {
            match self.start_audio(ctx, looped)? {
                Some(audio) => Some(audio),
                // L'erreur est déjà affichée.
                None => return Ok(()),
            }
        } else {
            None
        };
        self.recording = Some(Recording {
            audio,
            notes,
            from,
            looped,
            zone,
            turns: 0,
            playhead: from,
            placed: None,
            requested: Instant::now(),
            rolling: !waits,
            stopping: false,
        });
        self.notice = None;
        if !waits {
            self.roll();
        }
        Ok(())
    }

    fn frames(&self, seconds: f64) -> u64 {
        let session = self.session.as_ref();
        let rate = session.map_or(48_000, |session| session.engine.sample_rate());
        (seconds * f64::from(rate)).round() as u64
    }

    /// Boucle que répétera une prise partie de `from`.
    fn looped(&self, range: LoopRange, from: f64) -> Option<Looped> {
        let rate = self.session.as_ref()?.engine.sample_rate();
        let frames = range.frames(rate)?;
        let length = (frames.end - frames.start) as f64 / f64::from(rate);
        (from < range.end).then_some(Looped {
            start: range.start,
            end: range.end,
            length,
        })
    }

    /// Les prises sont rangées à côté du projet : il lui faut un dossier.
    fn require_folder(&mut self) -> Result<(), String> {
        if self.document.path().is_none() && !self.save(false) {
            return Err(tr!(
                "Enregistrez d'abord le projet : les prises vont à côté.",
                "Save the project first: takes go next to it."
            )
            .to_owned());
        }
        Ok(())
    }

    /// Commence à écrire un fichier par piste audio armée. Rien si l'entrée ne s'ouvre
    /// pas.
    fn start_audio(
        &mut self,
        ctx: &Context,
        looped: Option<Looped>,
    ) -> Result<Option<(Take, Vec<usize>)>, String> {
        self.update_input();
        let (Some(input), Some(session)) = (&self.input, &self.session) else {
            // `update_input` a déjà expliqué pourquoi.
            return Ok(None);
        };
        let folder = self
            .document
            .path()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""))
            .join(TAKES_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let mut files: Vec<(PathBuf, Range<usize>)> = Vec::new();
        let mut tracks = Vec::new();
        for (index, track) in self.armed_tracks(false) {
            let taken = |path: &Path| files.iter().any(|(known, _)| known == path);
            let path = take_path(&folder, &track.name, taken);
            files.push((path, input.channels(self.input_choice(track))));
            tracks.push(index);
        }
        let ctx = ctx.clone();
        let frames = looped.map(|looped| self.frames(looped.length));
        let take = input
            .start_take(&session.output, files, frames, move || {
                ctx.request_repaint()
            })
            .map_err(|error| {
                trf!(
                    "Enregistrement impossible : {error}.",
                    "Cannot record: {error}."
                )
            })?;
        Ok(Some((take, tracks)))
    }

    /// Tait ce que la prise va remplacer sur les pistes audio, pour ne pas chanter
    /// par-dessus l'ancienne version.
    fn mute_replaced(&mut self) {
        let (Some(recording), Some(session)) = (&self.recording, &mut self.session) else {
            return;
        };
        let Some((_, tracks)) = &recording.audio else {
            return;
        };
        let place = match (&recording.zone, recording.looped) {
            (Some(zone), _) => zone.clone(),
            (None, Some(looped)) => recording.from.min(looped.start)..looped.end,
            (None, None) => recording.from..f64::INFINITY,
        };
        let (project, engine) = (&self.document.project, &mut session.engine);
        for track in tracks {
            // File pleine : l'ancienne version s'entendra, sans autre dommage.
            let _ = session
                .sync
                .mute_part(project, *track, &place, &self.media, |command| {
                    engine.send(command)
                });
        }
    }

    /// Lance la lecture d'une prise.
    fn roll(&mut self) {
        self.mute_replaced();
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
        if let Some((take, track)) = recording.notes.take() {
            let played = take.finish(recording.from);
            let placed = self.place_notes(&played, track, &recording);
            recording.placed = Some(placed);
        }
        if let Some((take, _)) = &recording.audio {
            // Reste à écrire la fin des fichiers.
            take.stop();
            recording.stopping = true;
            self.recording = Some(recording);
        } else {
            self.notice = recording.placed.map(Notice::Info);
        }
    }

    /// Surveille la prise en cours et pose le clip quand elle est écrite.
    fn poll_recording(&mut self) {
        let Some(recording) = &mut self.recording else {
            return;
        };
        if let Some((notes, _)) = &mut recording.notes {
            notes.poll();
        }
        let result = recording.audio.as_ref().and_then(|(take, _)| take.poll());
        if let Some(result) = result {
            // Interrompue d'elle-même (disque plein…) : arrête aussi la lecture.
            self.stop_recording();
            let Some(recording) = self.recording.take() else {
                return;
            };
            match result {
                Ok(take) => self.place_take(take, &recording),
                Err(error) => self.fail(trf!("Prise perdue : {error}.", "Take lost: {error}.")),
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
        if let Some((take, _)) = &recording.audio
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
            Err(TryRecvError::Disconnected) => {
                Err(tr!("la mesure s'est arrêtée", "the measurement has stopped").to_owned())
            }
        };
        match result {
            Ok(latency) => {
                self.settings.set_latency(
                    &calibration.input,
                    &calibration.output,
                    calibration.buffer,
                    latency,
                );
                let text = trf!("Latence mesurée : {:.1} ms", "Measured latency: {:.1} ms"; latency * 1_000.0);
                self.notice = Some(match self.settings.save() {
                    Ok(()) => Notice::Info(text),
                    Err(error) => Notice::Error(trf!(
                        "{text}, mais non mémorisée : {error}",
                        "{text}, but not saved: {error}"
                    )),
                });
            }
            Err(error) => self.fail(trf!(
                "Mesure impossible : {error}.",
                "Cannot measure: {error}."
            )),
        }
        self.calibration = None;
    }

    /// Compte les retours de la boucle pendant une prise.
    fn follow_recording(&mut self, playhead: f64) {
        if let Some(recording) = &mut self.recording
            && !recording.stopping
        {
            if playhead < recording.playhead - 1.0e-3 {
                recording.turns += 1;
            }
            recording.playhead = playhead;
        }
    }

    /// Partie que la prise en cours a couverte pendant ce passage.
    fn recorded_part(&self) -> Option<(f64, f64)> {
        let recording = self.recording.as_ref()?;
        let mut from = recording.from;
        if let Some(looped) = recording.looped.filter(|_| recording.turns > 0) {
            from = looped.start;
        }
        let to = recording.playhead;
        Some(match &recording.zone {
            Some(zone) => (from.max(zone.start), to.min(zone.end)),
            None => (from, to),
        })
    }

    /// Pose les prises audio, toutes découpées aux mêmes instants.
    fn place_take(&mut self, take: RecordedTake, recording: &Recording) {
        let Some((_, tracks)) = &recording.audio else {
            return;
        };
        let latency = self.latency().unwrap_or(0.0);
        let start = take.start.map_or(recording.from, |start| start - latency);
        let mut warnings = Vec::new();
        if let Some(error) = &take.interrupted {
            warnings.push(trf!(
                "prise interrompue ({error})",
                "take interrupted ({error})"
            ));
        }
        if take.start.is_none() {
            warnings.push(
                tr!(
                    "latence inconnue, vérifiez le calage",
                    "unknown latency, check the timing"
                )
                .to_owned(),
            );
        }
        if take.missing > 0.0 {
            warnings.push(trf!(
                "{:.0} ms perdues, remplacées par du silence", "{:.0} ms lost, replaced with silence";
                take.missing * 1_000.0
            ));
        }
        // Ce qui a été capté avant le départ reste dans le fichier, rogné : on peut le
        // retrouver en tirant le bord du clip.
        let found = passes(
            recording.from.max(start),
            start + take.duration,
            recording.looped,
            recording.zone.clone(),
        );
        if found.lead.is_none() && found.turns.is_empty() {
            self.fail(if recording.zone.is_some() {
                tr!(
                    "Rien à garder : la prise n'a pas atteint la région à enregistrer.",
                    "Nothing to keep: the take did not reach the region to record."
                )
            } else {
                tr!(
                    "Prise trop courte : rien n'a été gardé sur la piste.",
                    "Take too short: nothing was kept on the track."
                )
            });
            return;
        }
        let project = &mut self.document.project;
        // Les notes déjà posées restent choisies.
        if recording.placed.is_none() {
            self.timeline.selected.clear();
        }
        for (path, track) in take.paths.iter().zip(tracks) {
            self.media.request(path);
            let clips = project.add_recorded(*track, path, start, &found);
            self.timeline.selected.extend(clips);
            if !found.turns.is_empty() {
                self.timeline.unfolded.insert(*track);
            }
        }
        let mut text = match &take.paths[..] {
            [path] => trf!("Prise ajoutée : {}", "Take added: {}"; file_name(path)),
            paths => trf!("Prise ajoutée sur {} pistes", "Take added on {} tracks"; paths.len()),
        };
        if !found.turns.is_empty() {
            text.push_str(&trf!(", {} passages", ", {} passes"; found.turns.len()));
        }
        if let Some(placed) = &recording.placed {
            text = format!("{placed} · {text}");
        }
        self.notice = Some(if warnings.is_empty() {
            Notice::Info(text)
        } else {
            Notice::Error(format!("{text} : {}.", warnings.join(" ; ")))
        });
    }

    /// Écrit ce qui a été joué dans la piste et renvoie de quoi l'annoncer.
    fn place_notes(&mut self, played: &Performance, track: usize, recording: &Recording) -> String {
        let project = &mut self.document.project;
        let (from, looped) = (recording.from, recording.looped);
        let placed = project.add_played(track, played, from, looped, recording.zone.clone());
        if placed.clips.is_empty() {
            return tr!("Aucune note à garder", "No notes to keep").to_owned();
        }
        self.timeline.selected = placed.clips;
        let mut text = trf!("Prise ajoutée : {} note(s)", "Take added: {} note(s)"; placed.notes);
        if placed.moves > 0 {
            text.push_str(
                &trf!(", {} mouvement(s) de molette", ", {} wheel movement(s)"; placed.moves),
            );
        }
        if placed.passes > 1 {
            text.push_str(&trf!(", {} passages", ", {} passes"; placed.passes));
            self.timeline.unfolded.insert(track);
        }
        text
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
                self.fail(trf!("Export refusé : {error}.", "Export refused: {error}."));
            }
            // Sans conséquence : le choix sera seulement à refaire.
            let _ = self.settings.save();
        }
    }

    fn start_export(&mut self) -> Result<(), String> {
        self.plugins.write_states(&mut self.document.project, true);
        let session = self
            .session
            .as_ref()
            .ok_or(tr!("aucune sortie audio", "no audio output"))?;
        let sample_rate = session.engine.sample_rate();
        let project = &self.document.project;
        let selection = &self.timeline.selected;
        let mut choice = self.settings.export.clone();
        if choice.span == Span::Loop && !project.loop_range.is_set() {
            choice.span = Span::All;
        }
        let parts = export::parts(project, &choice, selection);
        if parts.is_empty() {
            return Err(tr!("il n'y a rien à entendre", "there is nothing to hear").to_owned());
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
            let mut used = project.files().chain(project.reference.as_deref());
            if used.any(|used| used == path) {
                return Err(tr!(
                    "ce fichier est utilisé par le projet",
                    "this file is used by the project"
                )
                .to_owned());
            }
            let files = parts.into_iter().map(|part| (path.clone(), part.project));
            (path.clone(), files.collect())
        } else {
            let Some(parent) = rfd::FileDialog::new().pick_folder() else {
                return Ok(());
            };
            let folder = export::free_folder(&parent, &trf!("{name} - pistes", "{name} - tracks"));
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
            self.fail(tr!(
                "Il n'y a aucune note à exporter.",
                "There are no notes to export."
            ));
            return;
        }
        let picked = rfd::FileDialog::new()
            .add_filter("MIDI", &["mid"])
            .set_file_name(format!("{}.mid", self.project_name()))
            .save_file();
        if let Some(path) = picked {
            self.notice = Some(match save_midi(&path, &file) {
                Ok(()) => Notice::Info(trf!("Exporté : {}", "Exported: {}"; path.display())),
                Err(error) => Notice::Error(trf!(
                    "Export impossible : {error}.",
                    "Cannot export: {error}."
                )),
            });
        }
    }

    /// Rend une piste seule, sur un thread de travail, pour la geler.
    fn start_freeze(&mut self, ctx: &Context, index: usize) -> Result<(), String> {
        let Some(sample_rate) = (self.session.as_ref()).map(|session| session.engine.sample_rate())
        else {
            return Err(tr!(
                "Il faut une sortie audio pour geler une piste.",
                "Freezing a track needs an audio output."
            )
            .to_owned());
        };
        if self.freezing.is_some() || self.media.pending() > 0 {
            return Err(tr!(
                "Attendez la fin du gel ou du chargement en cours.",
                "Wait for the current freeze or loading to finish."
            )
            .to_owned());
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err(tr!(
                "Enregistrez d'abord le projet : les rendus vont à côté.",
                "Save the project first: rendered files go next to it."
            )
            .to_owned());
        }
        self.plugins.write_states(&mut self.document.project, true);
        let Some(source) = self.document.project.to_freeze(index) else {
            return Ok(());
        };
        if source.tracks[0].clips.is_empty() {
            return Err(tr!("Cette piste est vide.", "This track is empty.").to_owned());
        }
        if source.tracks[0].side_outputs().next().is_some() {
            return Err(tr!(
                "Gel refusé : des sorties de l'instrument vont dans des bus. \
                 Remettez-les avec la piste.",
                "Freeze refused: some outputs of the instrument go to buses. Send \
                 them back with the track."
            )
            .to_owned());
        }
        if let Some(path) = source.files().find(|path| self.media.has_failed(path)) {
            let name = file_name(path);
            return Err(trf!(
                "Gel refusé : {name} est illisible ou introuvable.",
                "Freeze refused: {name} is unreadable or not found."
            ));
        }
        let mut setup = full_setup(&source, &self.media, sample_rate);
        let plugins = self.plugins.offline(&source, sample_rate);
        setup.extend(
            plugins.map_err(|error| trf!("Gel refusé : {error}.", "Freeze refused: {error}."))?,
        );
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).join(FROZEN_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let path = take_path(&folder, &source.tracks[0].name, |_| false);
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
                    self.fail(trf!("Gel impossible : {error}.", "Cannot freeze: {error}."));
                    return;
                }
                Err(TryRecvError::Disconnected) => {
                    self.freezing = None;
                    self.fail(tr!("Le gel s'est arrêté.", "The freeze has stopped."));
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
                Notice::Info(trf!("{name} : piste gelée.", "{name}: track frozen."))
            } else {
                Notice::Error(trf!(
                    "{name} a changé pendant le gel, qui est abandonné.",
                    "{name} changed during the freeze, which is cancelled."
                ))
            });
        }
    }

    /// Rend une note du créateur de sons dans un fichier, sur un autre thread.
    fn start_sampling(&mut self, ctx: &Context, sending: Sending) -> Result<(), String> {
        let Some(sample_rate) = (self.session.as_ref()).map(|session| session.engine.sample_rate())
        else {
            return Err(tr!(
                "Il faut une sortie audio pour rendre ce son.",
                "Rendering this sound needs an audio output."
            )
            .to_owned());
        };
        if self.sampling.is_some() {
            return Err(tr!(
                "Attendez la fin de l'envoi en cours.",
                "Wait for the current transfer to finish."
            )
            .to_owned());
        }
        let clips = self.media.clips_of(&sending.slot);
        let ready = |rank: usize| sending.slot.played_file(rank).is_none() || clips[rank].is_some();
        if !(0..clips.len()).all(ready) {
            return Err(tr!(
                "Un fichier audio de ce son n'est pas prêt.",
                "An audio file of this sound is not ready."
            )
            .to_owned());
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err(tr!(
                "Enregistrez d'abord le projet : le son va à côté.",
                "Save the project first: the sound goes next to it."
            )
            .to_owned());
        }
        let effects = sending.effects.as_ref().map(only_effects);
        let note = Note {
            start: 0.0,
            length: sending.seconds,
            pitch: sending.pitch,
            velocity: 1.0,
        };
        let name = sending.slot.name.clone();
        let project = &self.document.project;
        let track = sending.track.and_then(|track| project.tracks.get(track));
        let track = track.map(|track| track.name.clone());
        let source = project.to_sample(sending.slot, effects.unwrap_or_default(), note);
        let setup = full_setup(&source, &self.media, sample_rate);
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).join(SAMPLE_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let path = take_path(&folder, &name, |_| false);
        let (sender, result) = channel();
        let (target, ctx) = (path.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = bounce_wav(&target, sample_rate, setup);
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(result.map_err(|error| error.to_string()));
            ctx.request_repaint();
        });
        self.sampling = Some(Sampling {
            path,
            track,
            key: sending.key,
            result,
        });
        Ok(())
    }

    /// Écrit les coups d'un clip à côté du projet, sur un thread de travail.
    fn start_slicing(&mut self, ctx: &Context, id: u64) -> Result<(), String> {
        if self.slicing.is_some() {
            return Err(tr!(
                "Attendez la fin du découpage en cours.",
                "Wait for the current slicing to finish."
            )
            .to_owned());
        }
        if self.document.path().is_none() && !self.save(false) {
            return Err(tr!(
                "Enregistrez d'abord le projet : les sons vont à côté.",
                "Save the project first: the sounds go next to it."
            )
            .to_owned());
        }
        let project = &self.document.project;
        let found = project.find(id);
        let Some(clip) = found.map(|(track, clip)| &project.tracks[track].clips[clip]) else {
            return Ok(());
        };
        let Some(audio) = self.media.of_clip(clip) else {
            return Err(tr!(
                "Ce clip n'est pas encore prêt.",
                "This clip is not ready yet."
            )
            .to_owned());
        };
        if project.tracks.len() >= MAX_TRACKS {
            return Err(tr!(
                "Il n'y a plus de place pour une piste.",
                "There is no room left for another track."
            )
            .to_owned());
        }
        let parts = clip.slices(clip.hits(&self.media, self.timeline.sensitivity()));
        let folder = self.document.path().and_then(Path::parent);
        let folder = folder.unwrap_or(Path::new("")).join(SAMPLE_FOLDER);
        std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
        let name = clip.source.file_stem().unwrap_or_default();
        let name = trf!("{} coup", "{} hit"; name.to_string_lossy());
        let mut files: Vec<PathBuf> = Vec::new();
        for _ in &parts {
            files.push(take_path(&folder, &name, |path| {
                files.iter().any(|file| file == path)
            }));
        }
        let setups = parts.iter().map(|part| part_setup(part, audio));
        let jobs: Vec<_> = files.iter().cloned().zip(setups).collect();
        let sample_rate = audio.sample_rate;
        let (sender, result) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut jobs = jobs.into_iter();
            let result = jobs.try_for_each(|(path, setup)| bounce_wav(&path, sample_rate, setup));
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(result.map_err(|error| error.to_string()));
            ctx.request_repaint();
        });
        self.slicing = Some(Slicing {
            clip: id,
            parts,
            files,
            result,
        });
        Ok(())
    }

    /// Remplace le clip par son kit, une fois les coups écrits.
    fn finish_slicing(&mut self) {
        let Some(slicing) = &self.slicing else {
            return;
        };
        let result = match slicing.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(tr!("l'écriture s'est arrêtée", "writing has stopped").to_owned())
            }
        };
        let Some(slicing) = self.slicing.take() else {
            return;
        };
        if let Err(error) = result {
            self.fail(trf!(
                "Découpage impossible : {error}.",
                "Cannot slice: {error}."
            ));
            return;
        }
        let project = &mut self.document.project;
        match project.slice_to_kit(slicing.clip, slicing.files, &slicing.parts) {
            Some(clip) => {
                self.timeline.opened = Some(clip);
                let count = slicing.parts.len();
                let text = trf!(
                    "{count} coups dans un kit, à la place du clip.",
                    "{count} hits in a kit, in place of the clip."
                );
                self.notice = Some(Notice::Info(text));
            }
            None => {
                self.fail(tr!("Ce clip n'existe plus.", "This clip no longer exists.").to_owned())
            }
        }
    }

    /// Pose l'échantillon rendu sur sa case.
    fn finish_sampling(&mut self, playhead: f64) {
        let Some(sampling) = &self.sampling else {
            return;
        };
        let result = match sampling.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(tr!("le rendu s'est arrêté", "rendering has stopped").to_owned())
            }
        };
        let Some(sampling) = self.sampling.take() else {
            return;
        };
        if let Err(error) = result {
            self.fail(trf!("Envoi impossible : {error}.", "Cannot send: {error}."));
            return;
        }
        let name = file_name(&sampling.path);
        let project = &mut self.document.project;
        let wanted = sampling.track.as_ref();
        let known = project
            .tracks
            .iter()
            .position(|track| track.kit.is_some() && Some(&track.name) == wanted);
        if known.is_none() && project.tracks.len() < MAX_TRACKS {
            self.timeline.opened = project.add_rhythm_track(playhead);
        }
        let last = project.tracks.len().checked_sub(1);
        let track = known.or(last).and_then(|rank| project.tracks.get_mut(rank));
        let placed = track.and_then(|track| {
            let files = vec![sampling.path];
            let kit = track.kit.as_mut()?;
            kit.add(files.clone(), sampling.key)?;
            for pattern in &mut track.patterns {
                pattern.adopt(kit, &files);
            }
            Some(track.name.clone())
        });
        match placed {
            Some(track) => {
                self.notice = Some(Notice::Info(trf!(
                    "{name} : posé sur {track}.",
                    "{name}: placed on {track}."
                )))
            }
            None => self.fail(trf!(
                "{name} est rendu, mais aucune case n'est libre.",
                "{name} is rendered, but no pad is free."
            )),
        }
    }

    /// Fenêtre du créateur de sons, et ce qu'elle demande.
    fn show_creator(&mut self, ctx: &Context, sample_rate: u32) {
        if let Some(track) = self.piano.create.take() {
            self.creator.open(&mut self.document.project, track);
        }
        let around = (self.recording.is_none(), sample_rate);
        let project = &mut self.document.project;
        let asked = self.creator.show(ctx, project, &mut self.media, around);
        self.send(asked.commands);
        let project = &self.document.project;
        if let Some((param, strip)) = asked.curve.zip(self.creator.strip(project)) {
            let shown = crate::automation::of_sound(project, strip, param);
            self.notice = Some(Notice::Info(trf!(
                "La courbe « {} » est sur la timeline.", "The “{}” curve is on the timeline.";
                shown.name
            )));
            self.timeline.curves.insert(strip, shown);
        }
        match asked.told {
            Some(Ok(text)) => self.notice = Some(Notice::Info(text)),
            Some(Err(error)) => self.fail(error),
            None => {}
        }
        if let Some(sending) = asked.sending
            && let Err(error) = self.start_sampling(ctx, sending)
        {
            self.fail(error);
        }
        if asked.favorites {
            self.settings.favorite_sounds = self.creator.favorites.clone();
            if let Err(error) = self.settings.save() {
                self.fail(trf!(
                    "Favoris non mémorisés : {error}.",
                    "Favourites not saved: {error}."
                ));
            }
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
            if let Some(slot) = &track.sound {
                self.media.prepare_sound(slot);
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
            self.fail(trf!(
                "{name} est dégelée : son rendu est introuvable.",
                "{name} is unfrozen: its rendered file cannot be found."
            ));
        }
    }

    fn update_export(&mut self, ctx: &Context) {
        let Some(export) = &mut self.export else {
            return;
        };
        let rate = (self.session.as_ref()).map(|session| session.engine.sample_rate());
        if let Some(result) = export.update(ctx, &self.media, &mut self.plugins, rate) {
            self.export = None;
            self.agent.exported = Some(result.clone());
            self.notice = Some(match result {
                Ok(text) => Notice::Info(text),
                Err(error) => Notice::Error(error),
            });
        }
    }

    fn run(&mut self, ctx: &Context, action: Action, playhead: f64) {
        // Pendant une prise, déplacer ou supprimer des pistes fausserait sa place.
        if self.recording.is_some() && action != Action::Record && !action.is_harmless() {
            self.fail(tr!(
                "Arrêtez d'abord l'enregistrement.",
                "Stop recording first."
            ));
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
        if self.voice.is_active() {
            match action {
                Action::Delete => return self.voice.reset(project),
                Action::SelectAll => return self.voice.select_all(project),
                _ => {}
            }
        }
        let selected = &mut self.timeline.selected;
        match action {
            Action::New => self.leave(ctx, Leave::New),
            Action::NewFrom(rank) => self.leave(ctx, Leave::Template(rank)),
            Action::AddTrackFrom(rank) => match self.templates.track(rank) {
                Ok(template) => {
                    if project.add_from_template(template) {
                        self.plugins.relocate(project);
                    } else {
                        self.fail(trf!(
                            "Le projet est limité à {MAX_TRACKS} pistes.",
                            "A project is limited to {MAX_TRACKS} tracks."
                        ));
                    }
                }
                Err(error) => self.fail(error),
            },
            Action::SaveTemplate => {
                self.plugins.write_states(project, true);
                let mut content = project.clone();
                content.reference = None;
                let name = self.project_name();
                self.templates.ask(Kind::Project, &name, content);
            }
            Action::ManageTemplates => {
                self.templates.refresh();
                self.templates.open = true;
            }
            Action::Open => self.leave(ctx, Leave::Open(None)),
            Action::Save => {
                self.save(false);
            }
            Action::SaveAs => {
                self.save(true);
            }
            Action::Export => self.export_open = true,
            Action::ExportMidi => self.export_midi(),
            Action::Undo | Action::Redo => {
                self.writer.finish(project);
                if matches!(action, Action::Undo) {
                    self.document.undo();
                } else {
                    self.document.redo();
                }
            }
            Action::Split => project.split_at(playhead, selected),
            Action::Crossfade => {
                let media = &self.media;
                if project.crossfade(selected, |clip| media.sound_of(clip)) == 0 {
                    self.fail(tr!(
                        "Aucun fondu à faire : choisissez deux clips audio qui se touchent, \
                         et dont le son continue au-delà de leur jonction.",
                        "No crossfade to make: select two audio clips that touch, and whose \
                         sound continues past the place where they meet."
                    ));
                }
            }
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
                    for source in self.clipboard.clips().flat_map(Clip::sources) {
                        self.media.request(source);
                    }
                }
            }
            Action::ToggleLoop => project.toggle_loop(selected),
            Action::TogglePunch => project.toggle_punch(selected),
            Action::LoopSelection => project.loop_selection(selected),
            Action::ToggleMetronome => self.metronome = !self.metronome,
            Action::ToggleWriting => self.writer.enabled = !self.writer.enabled,
            Action::MidiDevices => self.midi_panel.open = !self.midi_panel.open,
            Action::Agents => self.agent.open = !self.agent.open,
            Action::ToggleBrowser => self.browser.open = !self.browser.open,
            Action::Quantize => {
                let (map, step) = (project.tempo_map(), self.piano.step());
                let swing = self.piano.swing();
                for id in selected.iter() {
                    if let Some(clip) = project.clip_mut(*id) {
                        clip.quantize(&map, step, swing, |_| true);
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
            Action::Tuner => self.tuner.open = !self.tuner.open,
            Action::About => self.about = true,
            Action::Preferences => self.preferences.open = !self.preferences.open,
            Action::FirstSteps => self.help.first_steps(),
            Action::ListShortcuts => self.help.shortcuts(),
            Action::Key(gesture) => self.perform(ctx, gesture, playhead),
            Action::OpenRecent(index) => {
                if let Some(path) = self.settings.recent.get(index).cloned() {
                    self.leave(ctx, Leave::Open(Some(path)));
                }
            }
            Action::ForgetRecent => {
                self.settings.recent.clear();
                if let Err(error) = self.settings.save() {
                    self.fail(trf!(
                        "Réglages non enregistrés : {error}",
                        "Settings not saved: {error}"
                    ));
                }
            }
            Action::Versions => {
                if let Some(path) = self.document.path() {
                    self.versions.open(path);
                }
            }
            Action::MissingFiles => self.missing.open(),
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
            Action::AddRhythmTrack => {
                self.timeline.opened = project.add_rhythm_track(playhead);
            }
            Action::CreateSound => {
                let edited = self.piano.track(project);
                let plays = |track: &usize| {
                    let track = &project.tracks[*track];
                    track.sound.is_some() && !track.is_external()
                };
                let track = edited
                    .filter(plays)
                    .or_else(|| (0..project.tracks.len()).find(plays));
                if track.is_none() {
                    self.run(ctx, Action::AddMidiTrack, playhead);
                }
                let project = &mut self.document.project;
                let last = project.tracks.len().checked_sub(1);
                if let Some(track) = track.or(last) {
                    self.creator.open(project, track);
                }
            }
        }
    }

    fn seek(&mut self, time: f64) {
        if let Some(session) = &self.session {
            let frame = time * f64::from(session.engine.sample_rate());
            self.send([Command::Seek(frame.round() as u64)]);
        }
    }

    /// Un temps battu à la main, au clavier ou à la souris.
    fn tap_tempo(&mut self, ctx: &Context, playhead: f64) {
        let project = &mut self.document.project;
        let map = project.tempo_map();
        let quarters = map.quarters(playhead);
        let [here, _] = project.mark_starts(quarters);
        let now = ctx.input(|input| input.time);
        if let Some((beats, place)) = self.taps.tap(now, here) {
            // Le projet compte en noires ; on bat les temps de la mesure.
            let tempo = beats * map.section(quarters).signature.beat();
            let tempo = (tempo * 10.0).round() / 10.0;
            project.set_tempo_at(place, (tempo as f32).clamp(MIN_TEMPO, MAX_TEMPO));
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
        let keys = &self.keys;
        let mut item = |ui: &mut Ui, enabled: bool, label: &str, action: Action| {
            let command = if cfg!(target_os = "macos") {
                "Cmd+"
            } else {
                "Ctrl+"
            };
            // Ceux-là sont au système.
            let text = match action {
                Action::Cut => format!("{command}X"),
                Action::Copy => format!("{command}C"),
                Action::Paste => format!("{command}V"),
                _ => action
                    .gesture()
                    .map_or(String::new(), |gesture| keys.text(gesture)),
            };
            let button = Button::new(label).shortcut_text(text);
            if ui.add_enabled(enabled, button).clicked() {
                chosen = Some(action);
                ui.close();
            }
        };
        let mut recent = None;
        let mut template = None;
        let project = &self.document.project;
        let has_clips = project.clips().next().is_some();
        // L'éditeur de notes sait s'il a quelque chose à faire.
        let notes = self.piano.is_active();
        let has_selection = notes || !self.timeline.selected.is_empty();
        let can_paste = notes || !self.clipboard.is_empty();
        let has_room = project.tracks.len() < MAX_TRACKS;
        let has_sound = project.tracks.iter().any(|track| track.sound.is_some());
        ui.menu_button(tr!("Fichier", "File"), |ui| {
            item(ui, true, tr!("Nouveau", "New"), Action::New);
            ui.menu_button(tr!("Nouveau depuis un modèle", "New from template"), |ui| {
                if let Some(rank) = self.templates.project_buttons(ui) {
                    template = Some(Action::NewFrom(rank));
                    ui.close();
                }
            });
            item(ui, true, tr!("Ouvrir…", "Open…"), Action::Open);
            ui.add_enabled_ui(!self.settings.recent.is_empty(), |ui| {
                ui.menu_button(tr!("Projets récents", "Recent projects"), |ui| {
                    for (index, path) in self.settings.recent.iter().enumerate() {
                        let name = file_name(path);
                        let button = ui.button(name).on_hover_text(path.to_string_lossy());
                        if button.clicked() {
                            recent = Some(Action::OpenRecent(index));
                            ui.close();
                        }
                    }
                    ui.separator();
                    item(
                        ui,
                        true,
                        tr!("Vider la liste", "Clear the list"),
                        Action::ForgetRecent,
                    );
                });
            });
            item(ui, true, tr!("Enregistrer", "Save"), Action::Save);
            item(
                ui,
                true,
                tr!("Enregistrer sous…", "Save as…"),
                Action::SaveAs,
            );
            let label = tr!("Enregistrer comme modèle…", "Save as template…");
            item(ui, true, label, Action::SaveTemplate);
            item(
                ui,
                true,
                tr!("Mes modèles…", "My templates…"),
                Action::ManageTemplates,
            );
            ui.separator();
            item(
                ui,
                self.can_export(),
                tr!("Exporter…", "Export…"),
                Action::Export,
            );
            let has_notes = project.clips().any(Clip::is_midi);
            item(
                ui,
                has_notes,
                tr!("Exporter en MIDI…", "Export as MIDI…"),
                Action::ExportMidi,
            );
            ui.separator();
            let files = project.files().next().is_some();
            item(
                ui,
                files,
                tr!("Rassembler les fichiers", "Collect files"),
                Action::Collect,
            );
            item(
                ui,
                !self.missing.is_empty(),
                tr!("Fichiers manquants…", "Missing files…"),
                Action::MissingFiles,
            );
            item(
                ui,
                self.document.path().is_some(),
                tr!("Versions précédentes…", "Previous versions…"),
                Action::Versions,
            );
            ui.separator();
            item(
                ui,
                true,
                tr!("Périphériques audio…", "Audio devices…"),
                Action::AudioDevices,
            );
            item(
                ui,
                true,
                tr!("Appareils MIDI…", "MIDI devices…"),
                Action::MidiDevices,
            );
            item(
                ui,
                self.session.is_some(),
                tr!("Accordeur…", "Tuner…"),
                Action::Tuner,
            );
            ui.separator();
            item(ui, true, tr!("Agents…", "Agents…"), Action::Agents);
            item(
                ui,
                true,
                tr!("Préférences…", "Preferences…"),
                Action::Preferences,
            );
        });
        ui.menu_button(tr!("Édition", "Edit"), |ui| {
            item(
                ui,
                self.document.can_undo(),
                tr!("Annuler", "Undo"),
                Action::Undo,
            );
            item(
                ui,
                self.document.can_redo(),
                tr!("Rétablir", "Redo"),
                Action::Redo,
            );
            ui.separator();
            item(ui, has_selection, tr!("Couper", "Cut"), Action::Cut);
            item(ui, has_selection, tr!("Copier", "Copy"), Action::Copy);
            item(
                ui,
                can_paste,
                tr!("Coller à la tête de lecture", "Paste at playhead"),
                Action::Paste,
            );
            item(
                ui,
                has_selection,
                tr!("Dupliquer", "Duplicate"),
                Action::Duplicate,
            );
            item(
                ui,
                has_selection,
                tr!("Supprimer", "Delete"),
                Action::Delete,
            );
            item(
                ui,
                has_selection,
                tr!("Quantifier les notes", "Quantize notes"),
                Action::Quantize,
            );
            item(
                ui,
                has_clips,
                tr!("Tout sélectionner", "Select all"),
                Action::SelectAll,
            );
            item(
                ui,
                has_selection,
                tr!("Boucler sur la sélection", "Loop over selection"),
                Action::LoopSelection,
            );
            ui.separator();
            item(
                ui,
                has_clips,
                tr!("Scinder à la tête de lecture", "Split at playhead"),
                Action::Split,
            );
            item(
                ui,
                has_selection,
                tr!("Fondu enchaîné", "Crossfade"),
                Action::Crossfade,
            );
            item(
                ui,
                true,
                tr!("Poser un repère", "Add a marker"),
                Action::AddMarker,
            );
            let has_region = project.loop_range.is_set();
            ui.add_enabled_ui(has_region, |ui| {
                ui.menu_button(tr!("Mesures de la région", "Bars of the region"), |ui| {
                    let edit = timeline::region_menu(ui, project);
                    self.timeline.arrange = edit.or(self.timeline.arrange);
                })
                .response
                .on_disabled_hover_text(tr!(
                    "Tracez d'abord une région au-dessus de la règle",
                    "First draw a region above the ruler"
                ));
            });
            ui.separator();
            item(
                ui,
                has_room,
                tr!("Nouvelle piste vide", "New empty track"),
                Action::AddTrack,
            );
            item(
                ui,
                has_room,
                tr!("Nouvelle piste MIDI", "New MIDI track"),
                Action::AddMidiTrack,
            );
            item(
                ui,
                has_room,
                tr!("Nouvelle boîte à rythme", "New drum machine"),
                Action::AddRhythmTrack,
            );
            item(
                ui,
                has_room || has_sound,
                tr!("Créateur de sons…", "Sound creator…"),
                Action::CreateSound,
            );
            ui.add_enabled_ui(has_room, |ui| {
                ui.menu_button(tr!("Piste depuis un modèle", "Track from template"), |ui| {
                    if let Some(rank) = self.templates.track_buttons(ui) {
                        template = Some(Action::AddTrackFrom(rank));
                        ui.close();
                    }
                });
            });
        });
        ui.menu_button("Plugins", |ui| {
            result = self.plugins.menu(ui, &mut self.settings);
        });
        ui.menu_button(tr!("Aide", "Help"), |ui| {
            item(
                ui,
                true,
                tr!("Premiers pas…", "First steps…"),
                Action::FirstSteps,
            );
            item(
                ui,
                true,
                tr!("Raccourcis clavier…", "Keyboard shortcuts…"),
                Action::ListShortcuts,
            );
            ui.separator();
            item(
                ui,
                true,
                tr!("À propos de Rustudio…", "About Rustudio…"),
                Action::About,
            );
        });
        if let Err(error) = result {
            self.fail(error);
        }
        let news = match (self.updates.ready(), self.settings.updates.available()) {
            (Some(version), _) => Some(trf!(
                "Version {version} installée : redémarrer",
                "Version {version} installed: restart"
            )),
            (None, Some(version)) => Some(trf!(
                "Version {version} disponible",
                "Version {version} available"
            )),
            (None, None) => None,
        };
        if news.is_some_and(|news| ui.button(news).clicked()) {
            self.about = true;
        }
        chosen.or(recent).or(template)
    }

    fn toolbar(&mut self, ui: &mut Ui, status: Status) -> Option<Action> {
        ui.horizontal_wrapped(|ui| {
            let recording = self.recording.is_some();
            let mut action = ui
                .add_enabled_ui(!recording, |ui| ui.horizontal(|ui| self.menus(ui)).inner)
                .inner;
            ui.separator();

            let size = vec2(76.0, 28.0);
            // Une prise s'arrête aussi quand elle seule fait avancer la lecture : le reste
            // du projet peut être vide, ou tu le temps qu'elle le remplace.
            let can_play = status.has_content || recording;
            let label = if status.playing {
                "Pause"
            } else {
                tr!("Lecture", "Play")
            };
            if ui
                .add_enabled(can_play, Button::new(label).min_size(size))
                .on_hover_text(self.keys.text(Gesture::Play))
                .clicked()
            {
                self.toggle_playback(status.playing);
            }
            if ui
                .add_enabled(can_play, Button::new("Stop").min_size(size))
                .on_hover_text(self.keys.text(Gesture::Stop))
                .clicked()
            {
                self.stop();
            }

            let mut record =
                Button::selectable(recording, tr!("Enregistrer", "Record")).min_size(size);
            if recording {
                record = record.fill(Color32::from_rgb(220, 90, 80));
            }
            if ui
                .add_enabled(self.session.is_some(), record)
                .on_hover_text(self.keys.hint(
                    Gesture::Record,
                    tr!(
                        "Enregistre sur les pistes armées : le micro, ou le clavier MIDI pour \
                         une piste MIDI. En boucle, chaque passage devient une prise",
                        "Records on the armed tracks: the microphone, or the MIDI keyboard \
                         for a MIDI track. When looping, each pass becomes a take"
                    ),
                ))
                .clicked()
            {
                action = Some(Action::Record);
            }
            if ui
                .add(
                    Button::selectable(self.monitoring, tr!("Écoute", "Monitor"))
                        .min_size(vec2(0.0, size.y)),
                )
                .on_hover_text(self.keys.hint(
                    Gesture::Monitor,
                    tr!(
                        "Fait entendre le micro à travers la dernière piste armée, avec ses \
                         effets. Mettez un casque : sur haut-parleurs, le son siffle.",
                        "Lets you hear the microphone through the last armed track, with its \
                         effects. Use headphones: speakers will howl."
                    ),
                ))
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
                .on_hover_text(tr!(
                    "Tempo à la tête de lecture. Clic droit sur la règle pour en changer \
                     en cours de route",
                    "Tempo at the playhead. Right-click the ruler to change it partway through"
                ));
            if control.changed() {
                project.set_tempo_at(tempo_at, tempo);
            }
            // Au moment de l'appui : relâcher ne bat rien.
            let tap = ui
                .add_enabled(
                    !recording,
                    Button::new(tr!("Battre", "Tap")).sense(Sense::click()),
                )
                .on_hover_text(self.keys.hint(
                    Gesture::Tap,
                    tr!(
                        "Battez la mesure, sur chaque temps : le tempo suit la moyenne des \
                         derniers coups",
                        "Tap on every beat: the tempo follows the average of the last taps"
                    ),
                ));
            if tap.is_pointer_button_down_on() && ui.input(|input| input.pointer.primary_pressed())
            {
                self.tap_tempo(ui.ctx(), status.playhead);
            }
            let project = &mut self.document.project;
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
                let spoken =
                    trf!("Mesure à {}", "Time signature {}"; tempo::signature_name(signature));
                named(&button, &spoken);
                button.on_hover_text(tr!(
                    "Temps par mesure et valeur d'un temps",
                    "Beats per bar and value of a beat"
                ));
                content.is_some()
            });
            let held = control.dragged() || control.has_focus() || menu.inner;
            self.tempo_held = held.then_some([tempo_at, signature_at]);
            let looping = self.document.project.loop_range.enabled;
            if ui
                .add_enabled(
                    !recording,
                    Button::selectable(looping, tr!("Boucle", "Loop")),
                )
                .on_hover_text(self.keys.hint(
                    Gesture::Loop,
                    tr!(
                        "Répète la région tracée au-dessus de la règle",
                        "Repeats the region drawn above the ruler"
                    ),
                ))
                .clicked()
            {
                action = Some(Action::ToggleLoop);
            }
            let punch = self.document.project.loop_range.punch;
            if ui
                .add_enabled(!recording, Button::selectable(punch, "Punch"))
                .on_hover_text(self.keys.hint(
                    Gesture::Punch,
                    tr!(
                        "N'enregistre que dans la région tracée au-dessus de la règle. Partez \
                         d'avant pour prendre de l'élan",
                        "Records only inside the region drawn above the ruler. Start earlier \
                         for a run-up"
                    ),
                ))
                .clicked()
            {
                action = Some(Action::TogglePunch);
            }
            if ui
                .add(Button::selectable(
                    self.metronome,
                    tr!("Métronome", "Metronome"),
                ))
                .on_hover_text(self.keys.hint(
                    Gesture::Metronome,
                    tr!(
                        "Clic sur chaque temps, absent de l'export",
                        "A click on every beat, never exported"
                    ),
                ))
                .clicked()
            {
                action = Some(Action::ToggleMetronome);
            }
            if ui
                .add_enabled(
                    !recording,
                    Button::selectable(self.writer.enabled, tr!("Écrire", "Write")),
                )
                .on_hover_text(self.keys.hint(
                    Gesture::Write,
                    tr!(
                        "Pendant la lecture, chaque réglage bougé, à la souris ou au \
                         contrôleur, dessine sa courbe d'automation. Il tient sa valeur \
                         jusqu'à l'arrêt.",
                        "During playback, every setting you move, with the mouse or a \
                         controller, draws its automation curve. It holds its value until you \
                         stop."
                    ),
                ))
                .clicked()
            {
                action = Some(Action::ToggleWriting);
            }
            if ui
                .add_enabled(
                    !recording,
                    Button::selectable(self.count_in, tr!("Décompte", "Count-in")),
                )
                .on_hover_text(self.keys.hint(
                    Gesture::CountIn,
                    tr!(
                        "Bat une mesure avant chaque prise, même métronome coupé",
                        "Counts one bar before each take, even with the metronome off"
                    ),
                ))
                .clicked()
            {
                self.count_in = !self.count_in;
            }

            ui.separator();
            if ui
                .add(Button::selectable(
                    self.browser.open,
                    tr!("Fichiers", "Files"),
                ))
                .on_hover_text(self.keys.hint(
                    Gesture::Browser,
                    tr!(
                        "Volet de fichiers : écouter des sons avant de les déposer",
                        "File panel: listen to sounds before dropping them"
                    ),
                ))
                .clicked()
            {
                action = Some(Action::ToggleBrowser);
            }
            if ui
                .add_enabled(
                    self.session.is_some() && !recording,
                    Button::new(tr!("Importer…", "Import…")),
                )
                .on_hover_text(self.keys.text(Gesture::Import))
                .clicked()
            {
                self.import(ui.ctx());
            }

            ui.separator();
            if ui
                .button("−")
                .says(
                    self.keys
                        .hint(Gesture::ZoomOut, tr!("Dézoomer", "Zoom out")),
                )
                .clicked()
            {
                self.timeline.zoom(1.0 / ZOOM_STEP);
            }
            if ui
                .button("+")
                .says(self.keys.hint(Gesture::ZoomIn, tr!("Zoomer", "Zoom in")))
                .clicked()
            {
                self.timeline.zoom(ZOOM_STEP);
            }
            if ui.button(tr!("Ajuster", "Fit")).clicked() {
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
        let mut panel = strip::Panel {
            plugins: &self.plugins,
            curves: &mut self.timeline.curves,
            editing: &mut self.editing,
            playhead,
            inputs: 0,
            takes: None,
        };
        ui.add_enabled_ui(editable, |ui| {
            mixer::show_buses(ui, project, &self.bus_meters, &mut panel);
        });
        ui.horizontal(|ui| {
            ui.add_enabled_ui(editable, |ui| mixer::add_bus_button(ui, project));
            ui.label(tr!("Volume général", "Master volume"));
            ui.add_enabled_ui(editable, |ui| {
                mixer::master_buttons(ui, project, &mut panel)
            });
            // La place du limiteur, à droite.
            ui.spacing_mut().slider_width = (ui.available_width() - 320.0).clamp(80.0, 400.0);
            let response = volume(ui, &mut project.master_db, None);
            named(&response, tr!("Volume général", "Master volume"));
            links::offer(&response, project, Strip::Master, Target::Volume);
            ui.add_enabled_ui(editable, |ui| {
                mixer::limiter(ui, &mut project.limiter, self.limiter_reduction);
            });
        });
        self.master_meter.show(ui);
        ui.horizontal(|ui| {
            self.loudness.show(ui);
            ui.separator();
            ui.toggle_value(&mut self.analyzer.open, tr!("Analyse", "Analysis"))
                .on_hover_text(tr!(
                    "Spectre, corrélation stéréo et morceau de référence",
                    "Spectrum, stereo correlation and reference track"
                ));
            if self.reference.measured().is_some() {
                ui.add_enabled_ui(editable, |ui| {
                    analyzer::listen_button(ui, &mut self.reference);
                });
            }
        });
    }

    fn status(&mut self, ui: &mut Ui) {
        let mut restart = false;
        let mut reopen = false;
        let mut calibrate = false;
        ui.horizontal_wrapped(|ui| {
            if let Some(session) = &self.session {
                let info = session.output.info();
                ui.weak(trf!(
                    "{} · {} Hz · {} canaux · {} · coupures : {}", "{} · {} Hz · {} channels · {} · \
                                                                    dropouts: {}";
                    info.device,
                    info.sample_rate,
                    info.channels,
                    info.format,
                    // Windows ne signale pas toujours les siennes.
                    session.output.xruns().max(session.engine.late_blocks())
                ));
                self.load.status(ui, session.engine.load());
                let waits = session.engine.disk_waits();
                if waits > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        trf!("Attentes du disque : {waits}", "Disk waits: {waits}"),
                    )
                    .on_hover_text(tr!(
                        "Le disque n'a pas suivi : la lecture a attendu, ou une prise a \
                         continué sans ce son.",
                        "The disk could not keep up: playback waited, or a take went on \
                         without this sound."
                    ));
                }
                if let Some(fault) = session.output.fault() {
                    ui.colored_label(ui.visuals().error_fg_color, trf!(
                        "Audio : {fault}.",
                        "Audio: {fault}."
                    ));
                    restart = ui.button(tr!("Relancer l'audio", "Restart audio")).clicked();
                }
            } else {
                restart = ui.button(tr!("Relancer l'audio", "Restart audio")).clicked();
            }
            if let Some(session) = self.session.as_ref().filter(|s| s.live.is_some()) {
                for (name, open) in session.keyboards.names() {
                    if open {
                        ui.weak(trf!("Clavier : {name}", "Keyboard: {name}"));
                    } else {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            trf!("Clavier occupé : {name}", "Keyboard busy: {name}"),
                        )
                        .on_hover_text(
                            tr!(
                                "Un autre logiciel s'en sert. Fermez-le, puis désarmez et réarmez \
                                 la piste.",
                                "Another program is using it. Close it, then disarm and re-arm \
                                 the track."
                            ),
                        );
                    }
                }
                if !self.timeline.armed.is_empty() && session.keyboards.names().next().is_none() {
                    ui.weak(tr!("Aucun clavier MIDI branché", "No MIDI keyboard plugged in"));
                }
            }
            if let Some(input) = &self.input {
                let info = input.info();
                let latency = self.latency().map_or(tr!("non mesurée", "not measured").to_owned(), |latency| {
                    format!("{:.0} ms", latency * 1_000.0)
                });
                ui.weak(trf!(
                    "Entrée : {} · {} · {} Hz · latence {latency}", "Input: {} · {} · {} Hz · latency \
                                                                     {latency}";
                    info.device,
                    self.listening_track().map_or(String::new(), |(_, track)| {
                        channels_text(input.channels(self.input_choice(track)))
                    }),
                    info.sample_rate
                ));
                if self.calibration.is_some() {
                    ui.spinner();
                    ui.label(tr!("Mesure de la latence", "Measuring latency"));
                } else {
                    calibrate = ui
                        .add_enabled(self.recording.is_none(), Button::new(tr!(
                            "Mesurer la latence",
                            "Measure latency"
                        )))
                        .on_hover_text(
                            tr!(
                                "Joue 5 secondes de métronome dans les haut-parleurs, que le \
                                 micro doit entendre.",
                                "Plays 5 seconds of metronome through the speakers, which the \
                                 microphone must hear."
                            ),
                        )
                        .clicked();
                }
                if let Some(fault) = input.fault() {
                    ui.colored_label(ui.visuals().error_fg_color, trf!(
                        "Entrée : {fault}.",
                        "Input: {fault}."
                    ));
                    reopen = self.recording.is_none() && ui.button(tr!(
                        "Rouvrir l'entrée",
                        "Reopen the input"
                    )).clicked();
                }
            }
            if let Some(recording) = &self.recording {
                if recording.stopping {
                    ui.spinner();
                    ui.label(tr!("Finalisation de la prise", "Finishing the take"));
                } else if recording.looped.is_some() {
                    ui.strong(trf!("Passage {}", "Pass {}"; recording.turns + 1));
                }
            }
            if self.session.is_some() && self.media.pending() > 0 {
                ui.spinner();
                ui.label(trf!("Chargement : {} fichier(s)", "Loading: {} file(s)"; self.media.pending()));
            }
            if let Some(export) = &mut self.export {
                ui.spinner();
                ui.label(export.label());
                if ui.button(tr!("Abandonner", "Cancel")).clicked() {
                    export.cancel();
                }
            }
            if self.collecting.is_some() {
                ui.spinner();
                ui.label(tr!("Copie des fichiers", "Copying files"));
            }
            if let Some(freezing) = &self.freezing {
                ui.spinner();
                ui.label(trf!("Gel de {}", "Freezing {}"; freezing.source.tracks[0].name));
            }
            if self.plugins.is_searching() {
                ui.spinner();
                ui.label(tr!("Recherche des plugins", "Looking for plugins"));
            }
            if self.agent.is_on() {
                let client = self.agent.client();
                let text = if client.is_empty() {
                    tr!("Agents : accès ouvert", "Agents: access on").to_owned()
                } else {
                    trf!("Agent : {client}", "Agent: {client}")
                };
                let hint = tr!(
                    "Un agent peut piloter Rustudio. Son journal, et le réglage pour couper l'accès",
                    "An agent can control Rustudio. Its journal, and the setting to turn access off"
                );
                if ui.button(text).on_hover_text(hint).clicked() {
                    self.agent.open = true;
                }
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
            ui.heading(tr!("Enregistrer les modifications ?", "Save changes?"));
            ui.label(trf!(
                "« {} » a été modifié. Sans enregistrement, ces changements seront perdus.", "“{}” has been modified. Without saving, \
                                                                                              these changes will be lost.";
                self.project_name()
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("Enregistrer", "Save")).clicked() && self.save(false) {
                    self.confirm = None;
                    self.leave_now(ctx, leave.clone());
                }
                if ui.button(tr!("Ne pas enregistrer", "Don't save")).clicked() {
                    self.confirm = None;
                    self.leave_now(ctx, leave.clone());
                }
                if ui.button(tr!("Rester ici", "Stay here")).clicked() {
                    self.confirm = None;
                }
            });
        });
        if modal.should_close() {
            self.confirm = None;
        }
    }

    /// Fait relever le son de la tranche dont l'égaliseur est affiché.
    fn choose_scope(&mut self) {
        let project = &self.document.project;
        let created = self.creator.strip(project);
        let wanted = created.or(self
            .editing
            .filter(|strip| project.effects(*strip).eq.enabled));
        let Some(session) = &mut self.session else {
            return;
        };
        // File pleine : nouvel essai à la prochaine image.
        if session.scoped != wanted && session.engine.send(Command::SetScope(wanted)).is_ok() {
            session.scoped = wanted;
            self.effects_view.eq.spectrum.clear();
            self.creator.spectrum.clear();
        }
        let open = self.analyzer.open;
        if session.analyzed != open && session.engine.send(Command::SetOutputScope(open)).is_ok() {
            session.analyzed = open;
            self.analyzer.clear();
        }
    }

    /// Fenêtre d'analyse, et écoute du morceau de référence.
    fn show_analyzer(&mut self, ctx: &Context) {
        let Some(session) = &self.session else {
            return;
        };
        let sample_rate = session.engine.sample_rate();
        let position = session.engine.reference_position() as f64 / f64::from(sample_rate);
        // Le micro l'entendrait.
        let enabled = self.recording.is_none();
        let mix = self.loudness.settled();
        let request = self.analyzer.show(
            ctx,
            Compared {
                path: self.document.project.reference.as_ref(),
                reference: &mut self.reference,
                mix,
                position,
                enabled,
            },
            sample_rate,
        );
        match request {
            Some(analyzer::Request::Choose) => {
                let picked = rfd::FileDialog::new()
                    .add_filter("Audio", &AUDIO_EXTENSIONS)
                    .pick_file();
                if let Some(path) = picked {
                    self.document.project.reference = Some(path);
                }
            }
            Some(analyzer::Request::Remove) => self.document.project.reference = None,
            Some(analyzer::Request::Seek(seconds)) => {
                let frame = (seconds * f64::from(sample_rate)) as usize;
                self.send([Command::SeekReference(frame)]);
            }
            None => {}
        }
        let wanted = self.document.project.reference.as_deref();
        match (self.reference).update(ctx, wanted, sample_rate, mix, enabled) {
            Ok(commands) => self.send(commands),
            Err(error) => self.fail(trf!(
                "Morceau de référence : {error}.",
                "Reference track: {error}."
            )),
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
            .chain(&mut self.bus_reductions)
            .chain([&mut self.master_reduction]);
        let measured = peaks
            .track_reductions
            .into_iter()
            .chain(peaks.bus_reductions)
            .chain([peaks.master_reduction]);
        for (shown, measured) in shown.zip(measured) {
            shown.gate = measured.gate.max(shown.gate * 0.9);
            shown.compressor = measured.compressor.max(shown.compressor * 0.9);
        }
        self.limiter_reduction = peaks.limiter.max(self.limiter_reduction * 0.9);
        let output: Vec<_> = session.engine.drain_output().collect();
        self.analyzer.feed(&output, session.engine.sample_rate());
        let heard = session.engine.drain_scope();
        if self.creator.strip(&self.document.project).is_some() {
            let heard: Vec<f32> = heard.collect();
            // L'égaliseur ouvert sur la même piste voit le même son.
            if self.editing == session.scoped {
                self.effects_view.eq.spectrum.feed(heard.iter().copied());
            }
            self.creator.spectrum.feed(heard.into_iter());
        } else {
            self.effects_view.eq.spectrum.feed(heard);
        }
        // Une piste armée montre ce que capte son entrée.
        if let Some(input) = &self.input {
            let peaks = input.take_peaks();
            let project = &self.document.project;
            for track in &self.timeline.armed {
                let Some(settings) = project.tracks.get(*track).filter(|t| !t.is_midi()) else {
                    continue;
                };
                let choice = settings.input.or(self.settings.audio.channels);
                let channels = input.channels(choice);
                let peak = |index: usize| peaks.get(index).copied().unwrap_or(0.0);
                if let Some(meter) = self.track_meters.get_mut(*track) {
                    meter.update([peak(channels.start), peak(channels.end - 1)], now);
                }
            }
        }
        let transport = session.engine.transport();
        self.loudness.update(
            session.engine.drain_loudness(),
            peaks.true_peak,
            transport.playing,
        );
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
            self.fail(trf!(
                "Lecture d'un fichier interrompue : {error}.",
                "Reading of a file interrupted: {error}."
            ));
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
        let asking =
            self.confirm.is_some() || !self.orphans.is_empty() || self.agent.question.is_some();
        let free = !asking && !ctx.text_edit_focused() && !self.preferences.is_waiting();
        let project = &mut self.document.project;
        let editable = free && self.recording.is_none();
        let request = self.piano.keys(ctx, project, editable);
        self.send(request.commands);
        if !free {
            return None;
        }
        let clipboard = ctx.input(|input| {
            input.events.iter().find_map(|event| match event {
                Event::Copy => Some(Action::Copy),
                Event::Cut => Some(Action::Cut),
                Event::Paste(_) | Event::PasteImage(_) => Some(Action::Paste),
                _ => None,
            })
        });
        if clipboard.is_some() {
            return clipboard;
        }
        let focused = ctx.memory(|memory| memory.focused());
        let free = focused.is_none_or(|id| self.timeline.owns(id));
        let gesture = ctx.input_mut(|input| self.keys.pressed(input, free))?;
        match gesture {
            // Sans attendre que le reste de la fenêtre soit dessiné.
            Gesture::Play => self.toggle_playback(status.playing),
            Gesture::Tap if self.recording.is_none() => self.tap_tempo(ctx, status.playhead),
            Gesture::Tap => {}
            _ => return Some(Action::of(gesture)),
        }
        None
    }

    /// Gestes du clavier qui n'ont pas de bouton à eux.
    fn perform(&mut self, ctx: &Context, gesture: Gesture, playhead: f64) {
        let project = &mut self.document.project;
        let map = project.tempo_map();
        let current = self.timeline.current(project);
        match gesture {
            Gesture::Stop => self.stop(),
            Gesture::BeatBack => {
                // Un peu avant la tête de lecture : deux appuis reculent de deux temps.
                let (beat, _) = map.around(map.quarters((playhead - 0.05).max(0.0)), 0.0);
                self.seek(map.seconds(beat).max(0.0));
            }
            Gesture::BeatForward => {
                let (_, beat) = map.around(map.quarters(playhead + 1.0e-3), 0.0);
                self.seek(map.seconds(beat));
            }
            Gesture::BarBack => self.seek(map.bar_before((playhead - 0.05).max(0.0))),
            Gesture::BarForward => self.seek(map.bar_after(playhead + 1.0e-3)),
            Gesture::CountIn => self.count_in = !self.count_in,
            Gesture::Monitor => self.monitoring = !self.monitoring,
            Gesture::TrackUp => self.timeline.step_track(project, false),
            Gesture::TrackDown => self.timeline.step_track(project, true),
            Gesture::PreviousClip | Gesture::NextClip => {
                let forward = gesture == Gesture::NextClip;
                if let Some(time) = self.timeline.step_clip(project, forward) {
                    self.seek(time);
                }
            }
            Gesture::OpenClip => self.timeline.open_selected(project),
            Gesture::ClipEarlier => self.timeline.nudge(project, -1),
            Gesture::ClipLater => self.timeline.nudge(project, 1),
            Gesture::ClipUp => self.timeline.change_track(project, false),
            Gesture::ClipDown => self.timeline.change_track(project, true),
            Gesture::Import => self.import(ctx),
            Gesture::ZoomIn => self.timeline.zoom(ZOOM_STEP),
            Gesture::ZoomOut => self.timeline.zoom(1.0 / ZOOM_STEP),
            Gesture::Fit => self.timeline.fit(project.end()),
            Gesture::Menu => {
                let focused = ctx.memory(|memory| memory.focused());
                let place = focused.and_then(|id| ctx.read_response(id));
                self.menu_press = place.map(|place| (place.rect.center(), false));
            }
            _ => {
                let Some(index) = current else {
                    self.notice = Some(Notice::Info(
                        tr!("Il n'y a pas encore de piste.", "There is no track yet.").to_owned(),
                    ));
                    return;
                };
                let track = &mut project.tracks[index];
                match gesture {
                    Gesture::Arm => {
                        let armed = self.timeline.armed.contains(&index);
                        self.timeline.arm(project, index, !armed);
                    }
                    Gesture::Mute => track.muted = !track.muted,
                    Gesture::Solo => track.soloed = !track.soloed,
                    Gesture::Louder => {
                        track.gain_db =
                            (track.gain_db.max(GAIN_FLOOR_DB) + 1.0).min(GAIN_CEILING_DB);
                    }
                    Gesture::Softer => {
                        track.gain_db = (track.gain_db - 1.0).max(GAIN_FLOOR_DB);
                    }
                    Gesture::Effects => {
                        let strip = Strip::Track(index);
                        self.editing = (self.editing != Some(strip)).then_some(strip);
                    }
                    _ => {}
                }
            }
        }
    }

    fn import(&mut self, ctx: &Context) {
        if self.session.is_none() {
            return;
        }
        let dialog = rfd::FileDialog::new().add_filter(
            tr!("Audio et MIDI", "Audio and MIDI"),
            &[&AUDIO_EXTENSIONS[..], &MIDI_EXTENSIONS].concat(),
        );
        if let Some(paths) = dialog.pick_files() {
            self.receive_files(ctx, paths);
        }
    }

    /// Fige une étape d'annulation et recopie le projet vers le moteur.
    fn settle(&mut self, ctx: &Context) {
        self.document.follow_patterns();
        let busy = ctx.input(|input| input.pointer.any_down())
            || self.writer.is_active()
            || self.is_turning()
            || ctx.text_edit_focused()
            // Une série de coups ne s'annule qu'en une fois.
            || ctx.input(|input| self.taps.is_running(input.time))
            || ctx.input(|input| self.effects_view.eq.is_turning(input.time))
            // Rien ne doit interrompre la lecture pendant une prise.
            || self.recording.is_some();
        if !busy {
            self.plugins.write_states(&mut self.document.project, false);
            let thawed = self.document.commit();
            if !thawed.is_empty() {
                self.notice = Some(Notice::Info(trf!(
                    "Modifié, donc dégelé : {}", "Modified, so unfrozen: {}";
                    thawed.join(", ")
                )));
            }
            if self.session.is_some() {
                self.media.prepare_shapes(self.document.project.clips());
            }
        }
        let sample_rate = self
            .session
            .as_ref()
            .map(|session| session.engine.sample_rate());
        if self.plugins.is_risky(&self.document.project)
            && let Some(recovery) = &mut self.recovery
        {
            let document = &self.document;
            recovery.secure(document.path(), &document.project, document.is_dirty());
        }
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
        if !std::mem::take(&mut self.drawn) {
            self.serve_unseen(ctx);
        }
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
        self.agent.stop();
        // Tant que la fenêtre principale, leur propriétaire, existe encore.
        self.plugins.close_windows();
        if let Some(recovery) = self.recovery.take() {
            // Ni enregistré ni abandonné : la fenêtre s'est fermée d'elle-même.
            recovery.finish(self.document.is_dirty() && !self.quitting);
        }
        self.updates.finish();
        if self.relaunch {
            self.updates.relaunch(self.document.path());
        }
    }

    /// Le menu demandé au clavier s'ouvre comme par un clic droit, appuyé puis relâché.
    fn raw_input_hook(&mut self, ctx: &Context, input: &mut egui::RawInput) {
        let Some((pos, held)) = self.menu_press.take() else {
            return;
        };
        input.events.push(Event::PointerMoved(pos));
        input.events.push(Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed: !held,
            modifiers: Modifiers::NONE,
        });
        if !held {
            self.menu_press = Some((pos, true));
        }
        ctx.request_repaint();
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

impl App {
    fn draw(&mut self, ui: &mut Ui) {
        self.drawn = true;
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
                self.fail(tr!(
                    "Arrêtez d'abord l'enregistrement.",
                    "Stop recording first."
                ));
            } else {
                let others = self.drop_on_kit(cursor::position(&ctx), dropped);
                self.receive_files(&ctx, others);
            }
        }

        #[cfg(target_os = "macos")]
        self.open_from_finder(&ctx);

        let status = self.poll_engine();
        self.serve_agents(&ctx);
        self.finish_sampling(status.playhead);
        self.finish_slicing();
        self.follow_recording(status.playhead);
        self.resume_position(status.has_content);
        let shortcut = self.shortcuts(&ctx, status);
        self.follow_controllers(&ctx);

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
        if self.voice.is_open() {
            let editable = self.recording.is_none();
            Panel::bottom("voice")
                .resizable(true)
                .default_size(280.0)
                .min_size(140.0)
                .show(ui, |ui| {
                    if !editable {
                        ui.disable();
                    }
                    let project = &mut self.document.project;
                    self.voice.show(ui, project, &self.media, status.playhead);
                });
        }
        self.show_browser(ui, status.playhead);
        let mut started = None;
        let central = ui.available_rect_before_wrap();
        let seek = CentralPanel::default()
            .frame(egui::Frame::NONE.fill(ui.visuals().panel_fill))
            .show(ui, |ui| {
                if self.document.project.tracks.is_empty() {
                    ui.vertical_centered(|ui| {
                        ui.add_space(ui.available_height() * 0.35);
                        ui.weak(tr!(
                            "Ajoutez ou déposez des fichiers WAV, MP3, FLAC ou MIDI. Pour écrire \
                             des notes : Édition, Nouvelle piste MIDI ou Nouvelle boîte à rythme.",
                            "Add or drop WAV, MP3, FLAC or MIDI files. To write notes: Edit, New \
                             MIDI track or New drum machine."
                        ));
                        ui.add_space(16.0);
                        ui.weak(tr!("Ou partez d'un modèle :", "Or start from a template:"));
                        ui.add_space(4.0);
                        started = self.templates.project_buttons(ui);
                        ui.add_space(16.0);
                        if ui.button(tr!("Premiers pas…", "First steps…")).clicked() {
                            self.help.first_steps();
                        }
                    });
                    return None;
                }
                let playback = Playback {
                    playing: status.playing,
                    playhead: status.playhead,
                    recording: self.recorded_part(),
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
        // Ce qui suit peut changer l'ordre des pistes.
        self.writer.end(&mut self.document.project);
        self.drag_sound(ui, central);
        if let Some(clip) = self.timeline.opened.take() {
            self.voice.close();
            self.piano.open(clip);
        }
        if let Some(clip) = self.timeline.sung.take() {
            self.piano.close();
            self.voice.open(clip);
        }
        if let Some(clip) = self.timeline.slice.take()
            && let Err(error) = self.start_slicing(&ctx, clip)
        {
            self.fail(error);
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
        if let Some(rank) = started {
            self.run(&ctx, Action::NewFrom(rank), status.playhead);
        }
        if std::mem::take(&mut self.timeline.crossfade) {
            self.run(&ctx, Action::Crossfade, status.playhead);
        }
        if let Some(edit) = self.timeline.arrange.take() {
            self.notice = Some(match self.document.project.arrange(edit) {
                Ok(text) => Notice::Info(text),
                Err(error) => Notice::Error(error),
            });
        }
        if let Some(index) = self.timeline.duplicate.take() {
            let project = &mut self.document.project;
            // La copie part des réglages actuels des plugins.
            self.plugins.write_states(project, true);
            if project.duplicate_track(index) {
                self.timeline.track_added(&mut self.editing, index + 1);
            }
        }
        if let Some(index) = self.timeline.template.take() {
            let project = &mut self.document.project;
            self.plugins.write_states(project, true);
            if let Some(content) = project.track_template(index) {
                let name = project.tracks[index].name.clone();
                self.templates.ask(Kind::Track, &name, content);
            }
        }
        self.resume_writing();
        let reduction = match self.editing {
            Some(Strip::Track(index)) => self.track_reductions.get(index).copied(),
            Some(Strip::Bus(index)) => self.bus_reductions.get(index).copied(),
            Some(Strip::Master) => Some(self.master_reduction),
            None => None,
        };
        let reduction = reduction.unwrap_or_default();
        let sample_rate = self
            .session
            .as_ref()
            .map_or(48_000, |session| session.engine.sample_rate());
        mixer::show_window(
            &ctx,
            &mut self.document.project,
            &mut self.plugins,
            &mut self.editing,
            &mut self.effects_view,
            Live {
                reduction,
                sample_rate,
                enabled: self.recording.is_none(),
            },
        );
        self.show_creator(&ctx, sample_rate);
        if let Some(error) = self.effects_view.presets.take_error() {
            self.fail(error);
        }
        self.choose_scope();
        self.show_analyzer(&ctx);
        self.plugins
            .windows(&ctx, &self.document.project, self.recording.is_none());
        if self.plugins.write_choices(&mut self.settings)
            && let Err(error) = self.settings.save()
        {
            self.fail(trf!(
                "Choix non mémorisé : {error}.",
                "Choice not saved: {error}."
            ));
        }
        self.show_audio_panel(&ctx);
        self.show_tuner(&ctx);
        self.writer.end(&mut self.document.project);
        self.show_midi(&ctx);
        if let Some(session) = &self.session {
            let project = &self.document.project;
            self.load.show(&ctx, project, &session.engine);
        }
        self.show_about(&ctx);
        self.help.show(&ctx, &self.keys);
        let settings = &mut self.settings;
        if self.preferences.show(
            &ctx,
            &mut settings.look,
            &mut self.keys,
            &mut settings.shortcuts,
        ) && let Err(error) = settings.save()
        {
            self.fail(trf!(
                "Réglages non mémorisés : {error}.",
                "Settings not saved: {error}."
            ));
        }
        self.show_export(&ctx);
        self.show_safety(&ctx);
        if let Some(told) = self.templates.show(&ctx) {
            self.notice = Some(match told {
                Ok(text) => Notice::Info(text),
                Err(error) => Notice::Error(error),
            });
        }
        self.confirm_dialog(&ctx);
        self.recovery_dialog(&ctx);
        self.show_agents(&ctx);

        self.settle(&ctx);
        self.update_outside();
        self.update_title(&ctx);

        let meters_moving = self.master_meter.is_moving()
            || self
                .track_meters
                .iter()
                .chain(&self.bus_meters)
                .any(PeakMeter::is_moving);
        if status.playing
            || meters_moving
            || self.reference.listening
            || self.input.is_some()
            || self.plugins.is_busy()
        {
            // Cadencé par la synchronisation verticale.
            ctx.request_repaint();
        } else if !self.plugins.is_empty() {
            // Une fenêtre de plugin ou ses minuteries peuvent demander mieux.
            let wait = self.plugins.wait().unwrap_or(PLUGIN_REFRESH);
            ctx.request_repaint_after(wait.min(PLUGIN_REFRESH));
        } else {
            ctx.request_repaint_after(IDLE_REFRESH);
        }
    }
}

fn channels_text(channels: std::ops::Range<usize>) -> String {
    if channels.len() == 1 {
        trf!("canal {}", "channel {}"; channels.end)
    } else {
        trf!("canaux {} et {}", "channels {} and {}"; channels.start + 1, channels.end)
    }
}

pub fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|found| {
        extensions
            .iter()
            .any(|extension| found.eq_ignore_ascii_case(extension))
    })
}

/// Premier nom libre : « Voix 1.wav », « Voix 2.wav »… `taken` : noms promis à une
/// autre piste, dont le fichier n'existe pas encore.
fn take_path(folder: &Path, track: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let name = safe_name(track);
    let mut number = 1;
    loop {
        let path = folder.join(format!("{name} {number}.wav"));
        if !path.exists() && !taken(&path) {
            return path;
        }
        number += 1;
    }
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
    fn take_names_are_free_and_valid() {
        let folder = std::env::temp_dir().join(format!("rustudio-prises-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Voix_ Léa 1.wav"), "").unwrap();
        let path = take_path(&folder, "Voix: Léa ", |_| false);
        let other = take_path(&folder, "Voix: Léa ", |taken| taken == path);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(path, folder.join("Voix_ Léa 2.wav"));
        // Une seconde piste du même nom, enregistrée en même temps.
        assert_eq!(other, folder.join("Voix_ Léa 3.wav"));
    }

    #[test]
    fn times_are_formatted() {
        assert_eq!(format_time(0.0), "00:00.0");
        assert_eq!(format_time(83.45), "01:23.4");
    }
}
