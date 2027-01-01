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
