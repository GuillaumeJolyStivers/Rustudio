//! Toute la fenêtre, sans écran ni son : conduite au clavier, lue comme le fait un
//! lecteur d'écran, en français et en anglais.

use std::collections::{BTreeMap, BTreeSet};

use daw_core::lang::{self, Language};
use eframe::egui::accesskit::{Action as Reach, Node, NodeId, Role};
use eframe::egui::{Event, Key, Modifiers, RawInput, Rect, pos2, vec2};

use super::*;
use crate::preferences::Look;
use crate::snapshot::Snapshot;

const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

struct Trial {
    ctx: Context,
    app: App,
    time: f64,
    snapshot: Snapshot,
    nodes: Vec<(NodeId, Node)>,
    focus: NodeId,
}

impl Trial {
    fn new() -> Self {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let look = Look {
            language: Some(lang::language()),
            ..Look::default()
        };
        let mut settings = Settings::default();
        settings.look = look;
        let app = App::with(&ctx, settings);
        let mut trial = Self {
            ctx,
            app,
            time: 0.0,
            snapshot: Snapshot::new(),
            nodes: Vec::new(),
            focus: NodeId(0),
        };
        trial.frame(Vec::new(), None);
        trial
    }

    fn frame(&mut self, events: Vec<Event>, name: Option<&str>) {
        self.time += 0.1;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1500.0, 950.0))),
            time: Some(self.time),
            events,
            ..RawInput::default()
        };
        let mut frame = eframe::Frame::_new_kittest();
        eframe::App::raw_input_hook(&mut self.app, &self.ctx, &mut input);
        let (app, ctx) = (&mut self.app, &self.ctx);
        let mut output = ctx.run_ui(input, |ui| eframe::App::ui(app, ui, &mut frame));
        if let Some(tree) = output.platform_output.accesskit_update.take() {
            self.nodes = tree.nodes;
            self.focus = tree.focus;
        }
        self.snapshot.take(&self.ctx, output, name);
    }

    /// Laisse les fenêtres trouver leur taille.
    fn settle(&mut self, name: &str) {
        for _ in 0..3 {
            self.frame(Vec::new(), None);
        }
        let name = match lang::language() {
            Language::French => name.to_owned(),
            Language::English => format!("{name}-en"),
        };
        self.frame(Vec::new(), Some(&name));
    }

    /// Laisse travailler les autres threads.
    fn wait(&mut self, done: impl Fn(&App) -> bool) {
        for _ in 0..1_000 {
            self.frame(Vec::new(), None);
            if done(&self.app) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("trop long");
    }

    /// Clique sur ce qui porte ce nom, comme le ferait un lecteur d'écran.
    fn click(&mut self, name: &str) {
        let found = self
            .nodes
            .iter()
            .find(|(_, node)| node.supports_action(Reach::Click) && self.name_of(node) == name);
        let Some((id, _)) = found else {
            let names: Vec<_> = self
                .nodes
                .iter()
                .map(|(_, node)| self.name_of(node))
                .collect();
            panic!("« {name} » absent : {names:?}");
        };
        let request = eframe::egui::accesskit::ActionRequest {
            action: Reach::Click,
            target_tree: eframe::egui::accesskit::TreeId::ROOT,
            target_node: *id,
            data: None,
        };
        self.frame(vec![Event::AccessKitActionRequest(request)], None);
        self.frame(Vec::new(), None);
    }

    fn press(&mut self, key: Key, modifiers: Modifiers) {
        let event = |pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers,
        };
        self.frame(vec![Event::ModifiersChanged(modifiers), event(true)], None);
        self.frame(
            vec![event(false), Event::ModifiersChanged(Modifiers::NONE)],
            None,
        );
    }

    fn name_of(&self, node: &Node) -> String {
        let own = node.label().or(node.placeholder()).unwrap_or_default();
        if !own.trim().is_empty() {
            return own.to_owned();
        }
        if node.role() == Role::Label {
            return node.value().unwrap_or_default().to_owned();
        }
        let others = node.labelled_by().iter();
        let named = others.filter_map(|id| self.nodes.iter().find(|(known, _)| known == id));
        let names = named.filter_map(|(_, node)| node.label().or(node.value()));
        names.collect::<Vec<_>>().join(" ")
    }

    fn focused(&self) -> String {
        let node = self.nodes.iter().find(|(id, _)| *id == self.focus);
        node.map_or(String::new(), |(_, node)| self.name_of(node))
    }

    /// Ce que l'on atteint au clavier sans qu'un lecteur d'écran puisse le nommer.
    fn unnamed(&self, place: &str, found: &mut BTreeMap<String, usize>) {
        for (_, node) in &self.nodes {
            let reached = node.supports_action(Reach::Focus) && node.role() != Role::Window;
            let signs = |text: &str| !text.chars().any(char::is_alphabetic);
            if reached && signs(&self.name_of(node)) {
                let bounds = node.bounds().map(|area| {
                    let [x, y] = [area.x0 as i32, area.y0 as i32];
                    [x, y, area.width() as i32, area.height() as i32]
                });
                let role = node.role();
                let text = node.label().unwrap_or_default();
                let value = node.value().unwrap_or_default();
                *found
                    .entry(format!("{place} {role:?} « {text} » {value} {bounds:?}"))
                    .or_default() += 1;
            }
        }
    }

    /// Mots français restés dans la fenêtre.
    fn french(&self, place: &str, found: &mut BTreeSet<String>) {
        const WORDS: [&str; 24] = [
            " le ",
            " la ",
            " les ",
            " une ",
            " des ",
            " du ",
            " pour ",
            " avec ",
            " sur ",
            " et ",
            " ou ",
            " piste",
            " lecture",
            " aucun",
            " sans ",
            " mesure ",
            " temps ",
            " fichier",
            " réglage",
            " dans ",
            " d'",
            " l'",
            " qu'",
            " n'",
        ];
        for (_, node) in &self.nodes {
            for text in [node.label(), node.value(), node.placeholder()]
                .into_iter()
                .flatten()
            {
                let low = format!(" {} ", text.to_lowercase());
                let accent = low.chars().any(|sign| "éèêàùçœîôâ«»".contains(sign));
                // La langue elle-même est nommée dans les deux.
                let known = ["Français", "Langue / Language"].contains(&text);
                if !known && (accent || WORDS.iter().any(|word| low.contains(word))) {
                    found.insert(format!("{place} : {text}"));
                }
            }
        }
    }
}

/// Un projet qui montre chaque sorte de piste.
fn crowd(trial: &mut Trial) {
    let project = &mut trial.app.document.project;
    project.add_track();
    project.add_midi_track();
    project.add_midi_clip(1, 0.0, 4.0).unwrap();
    project.add_bus();
    project.add_marker(1.0);
    trial.frame(Vec::new(), None);
}

/// Passe par chaque fenêtre et chaque éditeur, et fait ce que l'on veut à chacun.
fn visit(mut look: impl FnMut(&Trial, &str)) {
    let mut trial = Trial::new();
    let mut stop = |trial: &mut Trial, place: &str| {
        trial.settle(place);
        look(trial, place);
    };
    stop(&mut trial, "vide");
    crowd(&mut trial);
    stop(&mut trial, "pistes");
    for (place, strip) in [
        ("effets-piste", Strip::Track(0)),
        ("effets-midi", Strip::Track(1)),
        ("effets-bus", Strip::Bus(0)),
        ("effets-general", Strip::Master),
    ] {
        trial.app.editing = Some(strip);
        stop(&mut trial, place);
    }
    trial.app.editing = None;
    let clip = trial.app.document.project.tracks[1].clips[0].id;
    trial.app.timeline.opened = Some(clip);
    stop(&mut trial, "notes");
    trial.app.piano.close();
    let ctx = trial.ctx.clone();
    trial.app.run(&ctx, Action::AddRhythmTrack, 0.0);
    stop(&mut trial, "rythme");
    trial.app.piano.close();
    trial.app.run(&ctx, Action::CreateSound, 0.0);
    stop(&mut trial, "createur");
    trial.app.creator = Creator::new(None);
    for (place, action) in [
        ("export", Action::Export),
        ("midi", Action::MidiDevices),
        ("apropos", Action::About),
        ("modeles", Action::ManageTemplates),
        ("preferences", Action::Preferences),
        ("aide", Action::FirstSteps),
        ("raccourcis", Action::ListShortcuts),
        ("fichiers", Action::ToggleBrowser),
    ] {
        trial.app.run(&ctx, action, 0.0);
        stop(&mut trial, place);
        trial.app.export_open = false;
        trial.app.midi_panel.open = false;
        trial.app.about = false;
        trial.app.templates.open = false;
        trial.app.preferences.open = false;
        trial.app.help.open = false;
    }
    past(&mut trial);
    for (place, action) in [
        ("versions", Action::Versions),
        ("manquants", Action::MissingFiles),
    ] {
        trial.app.run(&ctx, action, 0.0);
        stop(&mut trial, place);
        trial.app.versions.close();
    }
}

/// Un projet enregistré deux fois, puis changé, dont un fichier a disparu.
fn past(trial: &mut Trial) {
    let folder = crate::settings::recovery_folder().unwrap();
    let folder = folder.join(format!("{:?}", std::thread::current().id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("Chanson.rustudio");
    let document = &mut trial.app.document;
    document.project.tracks[0].clips.clear();
    document.project.tracks[0].name = "Track 1".to_owned();
    for tempo in [90.0, 100.0] {
        document.project.tempo = tempo;
        crate::versions::keep(&path).unwrap();
        document.save(path.clone()).unwrap();
    }
    let gone = crate::project::Clip {
        length: 1.0,
        ..crate::project::Clip::audio(9_000, folder.join("gone.wav"), 0.0)
    };
    document.project.tracks[0].clips.push(gone);
    document.project.add_track();
    document.commit();
    let app = &mut trial.app;
    let ctx = trial.ctx.clone();
    app.missing.check(&app.document.project, Some(&path), &ctx);
    trial.wait(|app| !app.missing.is_empty());
}

#[test]
fn a_screen_reader_names_everything_the_keyboard_reaches() {
    let mut found = BTreeMap::new();
    visit(|trial, place| trial.unnamed(place, &mut found));
    let lines: Vec<_> = found
        .iter()
        .map(|(what, count)| format!("{count} × {what}"))
        .collect();
    assert!(lines.is_empty(), "sans nom :\n{}", lines.join("\n"));
}

/// La langue vaut pour tout le programme : l'anglais s'essaie dans un autre.
#[test]
fn the_whole_window_speaks_english() {
    let program = std::env::current_exe().unwrap();
    let output = std::process::Command::new(program)
        .args(["--exact", "--ignored", "--nocapture", "app::trial::english"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
#[ignore = "lancé par the_whole_window_speaks_english"]
fn english() {
    lang::set_language(Language::English);
    let mut found = BTreeSet::new();
    visit(|trial, place| trial.french(place, &mut found));
    let lines: Vec<_> = found.into_iter().collect();
    assert!(lines.is_empty(), "en français :\n{}", lines.join("\n"));
}

#[test]
fn a_song_is_arranged_with_the_keyboard_alone() {
    let mut trial = Trial::new();
    let (none, shift, alt) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT);
    trial.press(Key::T, CTRL | shift);
    trial.app.piano.close();
    trial.press(Key::T, CTRL | shift);
    trial.app.piano.close();
    let project = &mut trial.app.document.project;
    assert_eq!(project.tracks.len(), 2);
    for track in &mut project.tracks {
        track.clips.clear();
    }
    project.add_midi_clip(0, 0.0, 2.0).unwrap();
    let second = project.add_midi_clip(0, 4.0, 2.0).unwrap();
    trial.frame(Vec::new(), None);

    // La piste choisie le dit, et reçoit les réglages.
    trial.press(Key::ArrowUp, none);
    trial.press(Key::ArrowUp, none);
    trial.frame(Vec::new(), None);
    assert!(
        trial.focused().starts_with("Piste 1"),
        "{}",
        trial.focused()
    );
    trial.press(Key::ArrowDown, none);
    trial.frame(Vec::new(), None);
    assert!(
        trial.focused().starts_with("Piste 2"),
        "{}",
        trial.focused()
    );
    trial.press(Key::M, CTRL);
    trial.press(Key::S, shift);
    trial.press(Key::ArrowDown, shift);
    let track = &trial.app.document.project.tracks[1];
    assert!(track.muted && track.soloed);
    assert_eq!(track.gain_db, -1.0);
    trial.press(Key::E, none);
    assert_eq!(trial.app.editing, Some(Strip::Track(1)));
    trial.press(Key::E, none);
    assert_eq!(trial.app.editing, None);

    // D'un clip à l'autre, puis un temps plus tard sur l'autre piste.
    trial.press(Key::ArrowUp, none);
    trial.press(Key::ArrowRight, alt);
    trial.press(Key::ArrowRight, alt);
    trial.frame(Vec::new(), None);
    assert!(trial.focused().starts_with("Clip"), "{}", trial.focused());
    assert!(trial.app.timeline.selected.contains(&second));
    trial.press(Key::ArrowRight, alt | shift);
    trial.press(Key::ArrowDown, alt);
    let (track, rank) = trial.app.document.project.find(second).unwrap();
    let start = trial.app.document.project.tracks[track].clips[rank].start;
    assert_eq!((track, start), (1, 4.5));
    trial.press(Key::Z, CTRL);
    assert_eq!(trial.app.document.project.find(second).unwrap().0, 0);

    // Entrée ouvre le clip ; Maj+F10 le menu de la piste.
    trial.press(Key::Enter, none);
    trial.frame(Vec::new(), None);
    assert!(trial.app.piano.is_open());
    trial.app.piano.close();
    trial.frame(Vec::new(), None);
    trial.frame(Vec::new(), None);
    trial.press(Key::ArrowUp, none);
    trial.frame(Vec::new(), None);
    assert!(
        trial.focused().starts_with("Piste 1"),
        "{}",
        trial.focused()
    );
    trial.press(Key::F10, shift);
    trial.settle("menu-clavier");
    let names: Vec<_> = trial
        .nodes
        .iter()
        .map(|(_, node)| trial.name_of(node))
        .collect();
    assert!(names.iter().any(|name| name == "Dupliquer"), "{names:?}");
}

/// Contenu dit de ce qui a le focus.
fn spoken(trial: &mut Trial) -> String {
    trial.frame(Vec::new(), None);
    let node = trial.nodes.iter().find(|(id, _)| *id == trial.focus);
    node.and_then(|(_, node)| node.value())
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn notes_and_hits_are_written_with_the_keyboard_alone() {
    let mut trial = Trial::new();
    let (none, shift, alt) = (Modifiers::NONE, Modifiers::SHIFT, Modifiers::ALT);
    trial.press(Key::T, CTRL | shift);
    trial.frame(Vec::new(), None);
    assert_eq!(trial.focused(), "Notes");
    trial.press(Key::Enter, none);
    trial.press(Key::Enter, none);
    trial.press(Key::ArrowUp, none);
    trial.press(Key::ArrowRight, shift);
    trial.press(Key::ArrowRight, alt);
    let notes = |trial: &Trial| {
        let notes = trial.app.document.project.tracks[0].clips[0].notes.clone();
        let notes = notes.unwrap().into_iter();
        notes
            .map(|note| (note.start, note.length, note.pitch))
            .collect::<Vec<_>>()
    };
    // À 120, un quart de noire dure un huitième de seconde.
    assert_eq!(notes(&trial), [(0.0, 0.125, 60), (0.25, 0.25, 61)]);
    assert!(spoken(&mut trial).contains("mesure 1, temps 1"));
    trial.press(Key::ArrowLeft, none);
    trial.press(Key::Delete, none);
    assert_eq!(notes(&trial), [(0.25, 0.25, 61)]);

    // La boîte à rythme : deux pas à droite, une ligne plus bas.
    let ctx = trial.ctx.clone();
    trial.app.run(&ctx, Action::AddRhythmTrack, 0.0);
    trial.frame(Vec::new(), None);
    trial.frame(Vec::new(), None);
    let played = |trial: &Trial, line: usize, step: usize| {
        let track = trial.app.document.project.tracks.last().unwrap();
        track.patterns[0].lines[line].steps()[step].is_some()
    };
    let before = played(&trial, 1, 2);
    for key in [Key::ArrowRight, Key::ArrowRight, Key::ArrowDown, Key::Enter] {
        trial.press(key, none);
    }
    assert_ne!(played(&trial, 1, 2), before);
    let said = spoken(&mut trial);
    assert!(said.starts_with("Ligne 2, pas 3 sur "), "{said}");
}

#[test]
fn a_shortcut_is_changed_in_the_window() {
    let mut trial = Trial::new();
    crowd(&mut trial);
    trial.press(Key::Comma, CTRL);
    assert!(trial.app.preferences.open);
    trial.app.preferences.ask(Gesture::Mute);
    trial.press(Key::K, Modifiers::NONE);
    assert!(!trial.app.preferences.is_waiting());
    trial.press(Key::Comma, CTRL);
    assert!(!trial.app.preferences.open);
    trial.press(Key::K, Modifiers::NONE);
    assert!(trial.app.document.project.tracks[0].muted);
    assert_eq!(trial.app.settings.shortcuts[&Gesture::Mute], "K");
}

#[test]
fn a_previous_version_comes_back_and_can_be_undone() {
    let mut trial = Trial::new();
    crowd(&mut trial);
    past(&mut trial);
    let ctx = trial.ctx.clone();
    let before = trial.app.document.project.clone();
    trial.app.run(&ctx, Action::Versions, 0.0);
    trial.settle("versions-liste");
    trial.click("il y a moins d'une minute");
    trial.settle("versions-choix");
    trial.click("Revenir à cette version");
    let project = &trial.app.document.project;
    assert_eq!(project.tempo, 90.0);
    assert!(project.tracks.len() < before.tracks.len());
    assert!(trial.app.document.is_dirty());
    trial.app.document.undo();
    assert_eq!(trial.app.document.project, before);
}

/// Le plugin d'essai, compilé.
fn faulty() -> PluginKey {
    let built = std::process::Command::new(env!("CARGO"))
        .args(["build", "--package", "clap-essai"])
        .status();
    assert!(built.unwrap().success());
    let program = std::env::current_exe().unwrap();
    let mut folders = program.ancestors();
    let file = format!(
        "{}clap_essai{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let path = folders.find_map(|folder| Some(folder.join(&file)).filter(|path| path.exists()));
    PluginKey {
        path: path.unwrap(),
        id: "rustudio.essai.gain".to_owned(),
    }
}

/// Un plugin plante : tout est retrouvé au lancement suivant, sauf lui.
#[test]
fn a_plugin_crash_loses_nothing_and_does_not_come_back() {
    let folder = std::env::temp_dir().join(format!("rustudio-plantage-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let key = faulty();
    let program = std::env::current_exe().unwrap();
    let output = std::process::Command::new(program)
        .args([
            "--exact",
            "--ignored",
            "--nocapture",
            "app::trial::crashing",
        ])
        .env("RUSTUDIO_ESSAI_DOSSIER", &folder)
        .env("RUSTUDIO_ESSAI_PLUGIN", &key.path)
        .env("RUSTUDIO_ESSAI_PLANTE", "ouverture")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("plugin posé") && !text.contains("toujours là"),
        "{text}"
    );

    let mut trial = Trial::new();
    trial.app.guard(&folder);
    assert_eq!(trial.app.orphans.len(), 1);
    assert_eq!(trial.app.settings.held_plugins, [key]);
    trial.settle("plantage");
    trial.click("Récupérer");
    // Le dernier geste d'avant le plantage est là, le plugin aussi, mais de côté.
    let project = &trial.app.document.project;
    assert_eq!(project.tempo, 77.0);
    let slot = project.tracks[0].plugins[0].id;
    trial.app.editing = Some(Strip::Track(0));
    trial.settle("plugin-de-cote");
    assert!(!trial.app.plugins.is_loaded(slot));
    // Rien ne plante ici : il revient quand on le demande, et la décision est retenue.
    trial.click("Réessayer");
    trial.settle("plugin-repris");
    assert!(trial.app.plugins.is_loaded(slot));
    assert!(trial.app.settings.held_plugins.is_empty());
    trial.app.document.project.tracks[0].plugins.clear();
    trial.settle("plugin-retire");
    if let Some(recovery) = trial.app.recovery.take() {
        recovery.finish(false);
    }
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
#[ignore = "lancé par a_plugin_crash_loses_nothing_and_does_not_come_back"]
fn crashing() {
    let variable = |name| PathBuf::from(std::env::var_os(name).unwrap());
    let mut trial = Trial::new();
    trial.app.guard(&variable("RUSTUDIO_ESSAI_DOSSIER"));
    crowd(&mut trial);
    trial.app.document.project.tempo = 77.0;
    trial.app.document.project.tracks[0]
        .plugins
        .push(crate::project::PluginSlot {
            key: PluginKey {
                path: variable("RUSTUDIO_ESSAI_PLUGIN"),
                id: "rustudio.essai.gain".to_owned(),
            },
            ..crate::plugins::missing(1)
        });
    println!("plugin posé");
    for _ in 0..100 {
        trial.frame(Vec::new(), None);
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("toujours là");
}

/// Hasard toujours le même : un problème trouvé se retrouve.
struct Chance(u64);

impl Chance {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn between(&mut self, low: f32, high: f32) -> f32 {
        low + (high - low) * self.next(1_001) as f32 / 1_000.0
    }
}

/// Un geste pris au hasard, parmi ceux qui n'ouvrent ni le micro ni un dialogue du système.
fn gesture(trial: &mut Trial, chance: &mut Chance, sounds: &[PathBuf], plugin: &PluginKey) {
    const ACTIONS: [Action; 20] = [
        Action::Undo,
        Action::Undo,
        Action::Redo,
        Action::Split,
        Action::Crossfade,
        Action::Cut,
        Action::Copy,
        Action::Paste,
        Action::SelectAll,
        Action::ToggleLoop,
        Action::TogglePunch,
        Action::LoopSelection,
        Action::ToggleBrowser,
        Action::Quantize,
        Action::Duplicate,
        Action::Delete,
        Action::AddTrack,
        Action::AddMidiTrack,
        Action::AddRhythmTrack,
        Action::AddMarker,
    ];
    let ctx = trial.ctx.clone();
    let app = &mut trial.app;
    let tracks = app.document.project.tracks.len();
    let clips = app.document.project.clips().count();
    match chance.next(16) {
        0..=4 => {
            let action = ACTIONS[chance.next(ACTIONS.len())];
            app.run(&ctx, action, f64::from(chance.between(0.0, 20.0)));
        }
        5 if clips < 60 => {
            let sound = sounds[chance.next(sounds.len())].clone();
            app.add_sound(sound, None);
        }
        6 => app.seek(f64::from(chance.between(0.0, 20.0))),
        7 => {
            // Arrêté une fois sur cinq.
            let pause = chance.next(5) == 0;
            app.toggle_playback(pause);
        }
        8 if tracks > 0 => {
            let strip = Strip::Track(chance.next(tracks));
            app.editing = [Some(strip), Some(Strip::Master), None][chance.next(3)];
        }
        9 if clips > 0 => {
            let rank = chance.next(clips);
            app.timeline.selected = app
                .document
                .project
                .clips()
                .skip(rank)
                .take(3)
                .map(|clip| clip.id)
                .collect();
            app.timeline.opened = app.timeline.selected.iter().next().copied();
        }
        10 if tracks > 8 => app.document.project.remove_track(chance.next(tracks)),
        11 if app.document.project.buses.len() < 4 => app.document.project.add_bus(),
        11 => app.document.project.remove_bus(0),
        12 => {
            let tempo = chance.between(70.0, 160.0);
            app.document.project.set_tempo_at(0.0, tempo.round());
        }
        13 if tracks > 0 => {
            let id = app.document.project.next_plugin_id();
            let track = &mut app.document.project.tracks[chance.next(tracks)];
            if track.plugins.len() > 1 {
                track.plugins.clear();
            } else {
                track.plugins.push(crate::project::PluginSlot {
                    key: plugin.clone(),
                    ..crate::plugins::missing(id)
                });
            }
        }
        _ if tracks > 0 => {
            let track = &mut app.document.project.tracks[chance.next(tracks)];
            track.gain_db = chance.between(-30.0, 3.0);
            track.pan = chance.between(-1.0, 1.0);
            track.muted = chance.next(6) == 0;
            let effects = &mut track.effects;
            effects.reverb.enabled = chance.next(3) == 0;
            effects.echo.enabled = chance.next(3) == 0;
            effects.eq.enabled = chance.next(2) == 0;
            effects.compressor.enabled = chance.next(2) == 0;
            if let Some(clip) = track.clips.first_mut().filter(|clip| !clip.is_midi()) {
                clip.stretch.semitones = chance.next(9) as f64 - 4.0;
            }
        }
        _ => app.document.project.add_midi_track(),
    }
}

/// Des heures de travail au hasard, sur la vraie sortie audio et presque sans bruit.
/// `RUSTUDIO_ESSAI_MINUTES` en donne la durée, `RUSTUDIO_ESSAI_PLUGIN` le plugin d'essai.
#[test]
#[ignore = "dure aussi longtemps qu'on le veut"]
fn endurance() {
    let number =
        |name: &str, usual: u64| std::env::var(name).map_or(usual, |text| text.parse().unwrap());
    let minutes = number("RUSTUDIO_ESSAI_MINUTES", 1);
    let pause = Duration::from_millis(number("RUSTUDIO_ESSAI_PAUSE", 40));
    // En secondes, entre deux relectures.
    let every = number("RUSTUDIO_ESSAI_RELIT", 30);
    let plugin = PluginKey {
        path: std::env::var_os("RUSTUDIO_ESSAI_PLUGIN").map_or_else(|| faulty().path, Into::into),
        id: "rustudio.essai.gain".to_owned(),
    };
    let folder = std::env::temp_dir().join(format!("rustudio-endurance-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let sounds: Vec<_> = [(44_100, 110.0), (48_000, 220.0), (96_000, 331.0)]
        .iter()
        .map(|&(sample_rate, pitch)| {
            let path = folder.join(format!("{sample_rate}.wav"));
            let spec = hound::WavSpec {
                channels: 2,
                sample_rate,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&path, spec).unwrap();
            for frame in 0..sample_rate * 6 {
                let phase = f64::from(frame) * pitch / f64::from(sample_rate);
                let value = (phase * std::f64::consts::TAU).sin() * 9_000.0;
                writer.write_sample(value as i16).unwrap();
                writer.write_sample((value * 0.5) as i16).unwrap();
            }
            writer.finalize().unwrap();
            path
        })
        .collect();

    let mut trial = Trial::new();
    trial.app.guard(&folder.join("secours"));
    let path = folder.join("Endurance.rustudio");
    trial.app.document.save(path.clone()).unwrap();
    let ctx = trial.ctx.clone();
    trial.app.open_session(&ctx);
    assert!(trial.app.session.is_some(), "pas de sortie audio");

    let mut chance = Chance(number("RUSTUDIO_ESSAI_GRAINE", 0x2026_0101));
    let (start, mut said) = (Instant::now(), 0);
    let (mut gestures, mut reloads, mut faults, mut late) = (0_u64, 0_u64, 0_u32, 0_u32);
    // En nombre de relectures.
    let reopen = std::env::var("RUSTUDIO_ESSAI_ROUVRE").map_or(10, |text| text.parse().unwrap());
    let mut longest = Duration::ZERO;
    while start.elapsed() < Duration::from_secs(minutes * 60) {
        if chance.next(4) == 0 {
            gesture(&mut trial, &mut chance, &sounds, &plugin);
            gestures += 1;
        }
        // Quoi qu'un geste annule, rien ne doit s'entendre.
        trial.app.document.project.master_db = -60.0;
        let before = Instant::now();
        trial.frame(Vec::new(), None);
        longest = longest.max(before.elapsed());
        std::thread::sleep(pause);

        // De temps en temps : tout enregistrer, relire, et comparer.
        let half = start.elapsed().as_secs() / every;
        if half == said {
            continue;
        }
        said = half;
        assert!(trial.app.save(false), "relecture {half}");
        let read = Project::load(&path).unwrap();
        let known = &trial.app.document.project;
        // Les numéros des clips et des plugins ne valent que pour la session.
        let text = |project: &Project| {
            let text = format!("{project:#?}");
            let lines = text.lines().filter(|line| !line.trim().starts_with("id: "));
            lines.map(str::to_owned).collect::<Vec<_>>()
        };
        let (new, old) = (text(&read), text(known));
        if new != old {
            let changes: Vec<_> = new
                .iter()
                .zip(&old)
                .filter(|(new, old)| new != old)
                .take(5)
                .collect();
            panic!(
                "relu autrement, {} et {} lignes : {changes:#?}",
                new.len(),
                old.len()
            );
        }
        reloads += 1;
        let (tracks, clips) = (known.tracks.len(), known.clips().count());
        let session = trial.app.session.as_ref().unwrap();
        let counts = (session.output.xruns(), session.engine.late_blocks());
        let playing = session.engine.transport().playing;
        println!(
            "{} s ; {gestures} gestes ; {reloads} relectures ; {tracks} pistes, {clips} clips ; \
             lecture {playing} ; coupures {} ; blocs en retard {} ; image la plus longue {} ms",
            start.elapsed().as_secs(),
            faults + counts.0,
            late + counts.1,
            longest.as_millis()
        );
        longest = Duration::ZERO;
        // Toutes les cinq minutes, le projet est rouvert et la sortie relancée.
        if half % reopen == 0 {
            trial.app.leave_now(&ctx, Leave::Open(Some(path.clone())));
            (faults, late) = (faults + counts.0, late + counts.1);
            trial.app.open_session(&ctx);
            if trial.app.session.is_none() {
                let Some(Notice::Error(error)) = &trial.app.notice else {
                    panic!("sortie audio perdue");
                };
                println!("sortie refusée, redemandée : {error}");
                std::thread::sleep(Duration::from_secs(5));
                trial.app.open_session(&ctx);
                assert!(trial.app.session.is_some(), "sortie audio perdue");
            }
        }
    }
    if let Some(recovery) = trial.app.recovery.take() {
        recovery.finish(false);
    }
    drop(trial);
    std::fs::remove_dir_all(&folder).unwrap();
}
