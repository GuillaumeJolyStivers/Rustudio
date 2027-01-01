//! Raccourcis clavier, modifiables et nommés dans la langue choisie.

use std::collections::BTreeMap;

use daw_core::{tr, trf};
use eframe::egui::{Event, InputState, Key, Modifiers};
use serde::{Deserialize, Serialize};

/// Ce qu'un raccourci déclenche. Les noms sont ceux des réglages enregistrés.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Gesture {
    Play,
    Stop,
    Record,
    BeatBack,
    BeatForward,
    BarBack,
    BarForward,
    PreviousMarker,
    NextMarker,
    AddMarker,
    Loop,
    LoopSelection,
    Punch,
    Metronome,
    CountIn,
    Monitor,
    Tap,
    Write,
    TrackUp,
    TrackDown,
    Arm,
    Mute,
    Solo,
    Effects,
    Louder,
    Softer,
    AddTrack,
    AddMidiTrack,
    AddRhythmTrack,
    PreviousClip,
    NextClip,
    OpenClip,
    ClipEarlier,
    ClipLater,
    ClipUp,
    ClipDown,
    Split,
    Crossfade,
    Quantize,
    Duplicate,
    Delete,
    SelectAll,
    Undo,
    Redo,
    New,
    Open,
    Save,
    SaveAs,
    Import,
    Export,
    Browser,
    ZoomIn,
    ZoomOut,
    Fit,
    Menu,
    Preferences,
    Help,
}

use Gesture as G;

/// Gestes rangés comme la fenêtre et l'aide les montrent.
pub const GROUPS: [(daw_core::lang::Text, &[Gesture]); 4] = {
    use daw_core::lang::Text;
    [
        (
            Text("Lecture et enregistrement", "Playback and recording"),
            &[
                G::Play,
                G::Stop,
                G::Record,
                G::BeatBack,
                G::BeatForward,
                G::BarBack,
                G::BarForward,
                G::PreviousMarker,
                G::NextMarker,
                G::AddMarker,
                G::Loop,
                G::LoopSelection,
                G::Punch,
                G::Metronome,
                G::CountIn,
                G::Monitor,
                G::Tap,
                G::Write,
            ],
        ),
        (
            Text("Pistes", "Tracks"),
            &[
                G::TrackUp,
                G::TrackDown,
                G::Arm,
                G::Mute,
                G::Solo,
                G::Effects,
                G::Louder,
                G::Softer,
                G::AddTrack,
                G::AddMidiTrack,
                G::AddRhythmTrack,
            ],
        ),
        (
            Text("Clips et notes", "Clips and notes"),
            &[
                G::PreviousClip,
                G::NextClip,
                G::OpenClip,
                G::ClipEarlier,
                G::ClipLater,
                G::ClipUp,
                G::ClipDown,
                G::Split,
                G::Crossfade,
                G::Quantize,
                G::Duplicate,
                G::Delete,
                G::SelectAll,
            ],
        ),
        (
            Text("Projet et fenêtre", "Project and window"),
            &[
                G::Undo,
                G::Redo,
                G::New,
                G::Open,
                G::Save,
                G::SaveAs,
                G::Import,
                G::Export,
                G::Browser,
                G::ZoomIn,
                G::ZoomOut,
                G::Fit,
                G::Menu,
                G::Preferences,
                G::Help,
            ],
        ),
    ]
};

impl Gesture {
    pub fn all() -> impl Iterator<Item = Self> {
        GROUPS.iter().flat_map(|(_, gestures)| *gestures).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            G::Play => tr!("Lecture ou pause", "Play or pause"),
            G::Stop => tr!("Arrêt, retour au début", "Stop, back to the start"),
            G::Record => tr!("Enregistrer", "Record"),
            G::BeatBack => tr!("Reculer d'un temps", "Back one beat"),
            G::BeatForward => tr!("Avancer d'un temps", "Forward one beat"),
            G::BarBack => tr!("Reculer d'une mesure", "Back one bar"),
            G::BarForward => tr!("Avancer d'une mesure", "Forward one bar"),
            G::PreviousMarker => tr!("Repère précédent", "Previous marker"),
            G::NextMarker => tr!("Repère suivant", "Next marker"),
            G::AddMarker => tr!("Poser un repère", "Add a marker"),
            G::Loop => tr!("Boucle", "Loop"),
            G::LoopSelection => tr!("Boucler sur la sélection", "Loop over selection"),
            G::Punch => "Punch",
            G::Metronome => tr!("Métronome", "Metronome"),
            G::CountIn => tr!("Décompte", "Count-in"),
            G::Monitor => tr!("Écoute du micro", "Microphone monitoring"),
            G::Tap => tr!("Battre le tempo", "Tap the tempo"),
            G::Write => tr!("Écrire l'automation", "Write automation"),
            G::TrackUp => tr!("Piste au-dessus", "Track above"),
            G::TrackDown => tr!("Piste en dessous", "Track below"),
            G::Arm => tr!("Armer la piste", "Arm the track"),
            G::Mute => tr!("Rendre la piste muette", "Mute the track"),
            G::Solo => tr!("Piste en solo", "Solo the track"),
            G::Effects => tr!("Effets de la piste", "Effects of the track"),
            G::Louder => tr!("Piste plus forte", "Track louder"),
            G::Softer => tr!("Piste moins forte", "Track softer"),
            G::AddTrack => tr!("Nouvelle piste vide", "New empty track"),
            G::AddMidiTrack => tr!("Nouvelle piste MIDI", "New MIDI track"),
            G::AddRhythmTrack => tr!("Nouvelle boîte à rythme", "New drum machine"),
            G::PreviousClip => tr!("Clip précédent", "Previous clip"),
            G::NextClip => tr!("Clip suivant", "Next clip"),
            G::OpenClip => tr!("Ouvrir le clip choisi", "Open the selected clip"),
            G::ClipEarlier => tr!("Clip un temps plus tôt", "Clip one beat earlier"),
            G::ClipLater => tr!("Clip un temps plus tard", "Clip one beat later"),
            G::ClipUp => tr!("Clip sur la piste au-dessus", "Clip to the track above"),
            G::ClipDown => tr!("Clip sur la piste en dessous", "Clip to the track below"),
            G::Split => tr!("Scinder à la tête de lecture", "Split at playhead"),
            G::Crossfade => tr!("Fondu enchaîné", "Crossfade"),
            G::Quantize => tr!("Quantifier les notes", "Quantize notes"),
            G::Duplicate => tr!("Dupliquer", "Duplicate"),
            G::Delete => tr!("Supprimer", "Delete"),
            G::SelectAll => tr!("Tout sélectionner", "Select all"),
            G::Undo => tr!("Annuler", "Undo"),
            G::Redo => tr!("Rétablir", "Redo"),
            G::New => tr!("Nouveau projet", "New project"),
            G::Open => tr!("Ouvrir un projet", "Open a project"),
            G::Save => tr!("Enregistrer le projet", "Save the project"),
            G::SaveAs => tr!("Enregistrer sous", "Save as"),
            G::Import => tr!("Importer des fichiers", "Import files"),
            G::Export => tr!("Exporter", "Export"),
            G::Browser => tr!("Volet de fichiers", "File panel"),
            G::ZoomIn => tr!("Zoomer", "Zoom in"),
            G::ZoomOut => tr!("Dézoomer", "Zoom out"),
            G::Fit => tr!("Voir tout le morceau", "See the whole song"),
            G::Menu => tr!("Menu du clic droit", "Right-click menu"),
            G::Preferences => tr!("Préférences", "Preferences"),
            G::Help => tr!("Aide", "Help"),
        }
    }

    /// Une touche tenue le répète.
    fn repeats(self) -> bool {
        matches!(
            self,
            G::BeatBack
                | G::BeatForward
                | G::BarBack
                | G::BarForward
                | G::PreviousMarker
                | G::NextMarker
                | G::TrackUp
                | G::TrackDown
                | G::Louder
                | G::Softer
                | G::PreviousClip
                | G::NextClip
                | G::ClipEarlier
                | G::ClipLater
                | G::Undo
                | G::Redo
                | G::ZoomIn
                | G::ZoomOut
        )
    }

    fn usual(self) -> Option<Combo> {
        let plain = |key| Some(Combo::new(Modifiers::NONE, key));
        let shift = |key| Some(Combo::new(Modifiers::SHIFT, key));
        let ctrl = |key| Some(Combo::new(Modifiers::COMMAND, key));
        let both = |key| Some(Combo::new(Modifiers::COMMAND | Modifiers::SHIFT, key));
        let alt = |key| Some(Combo::new(Modifiers::ALT, key));
        match self {
            G::Play => plain(Key::Space),
            G::Stop => plain(Key::Home),
            G::Record => plain(Key::R),
            G::BeatBack => plain(Key::ArrowLeft),
            G::BeatForward => plain(Key::ArrowRight),
            G::BarBack => shift(Key::ArrowLeft),
            G::BarForward => shift(Key::ArrowRight),
            G::PreviousMarker => ctrl(Key::ArrowLeft),
            G::NextMarker => ctrl(Key::ArrowRight),
            G::AddMarker => shift(Key::M),
            G::Loop => plain(Key::L),
            G::LoopSelection => ctrl(Key::L),
            G::Punch => plain(Key::P),
            G::Metronome => plain(Key::M),
            G::Tap => plain(Key::T),
            G::Write => plain(Key::W),
            G::TrackUp => plain(Key::ArrowUp),
            G::TrackDown => plain(Key::ArrowDown),
            G::Arm => shift(Key::R),
            G::Mute => ctrl(Key::M),
            G::Solo => shift(Key::S),
            G::Effects => plain(Key::E),
            G::Louder => shift(Key::ArrowUp),
            G::Softer => shift(Key::ArrowDown),
            G::AddTrack => ctrl(Key::T),
            G::AddMidiTrack => both(Key::T),
            G::PreviousClip => alt(Key::ArrowLeft),
            G::NextClip => alt(Key::ArrowRight),
            G::OpenClip => plain(Key::Enter),
            G::ClipEarlier => Some(Combo::new(
                Modifiers::ALT | Modifiers::SHIFT,
                Key::ArrowLeft,
            )),
            G::ClipLater => Some(Combo::new(
                Modifiers::ALT | Modifiers::SHIFT,
                Key::ArrowRight,
            )),
            G::ClipUp => alt(Key::ArrowUp),
            G::ClipDown => alt(Key::ArrowDown),
            G::Split => plain(Key::S),
            G::Crossfade => plain(Key::X),
            G::Quantize => plain(Key::Q),
            G::Duplicate => ctrl(Key::D),
            G::Delete => plain(Key::Delete),
            G::SelectAll => ctrl(Key::A),
            G::Undo => ctrl(Key::Z),
            G::Redo => ctrl(Key::Y),
            G::New => ctrl(Key::N),
            G::Open => ctrl(Key::O),
            G::Save => ctrl(Key::S),
            G::SaveAs => both(Key::S),
            G::Import => ctrl(Key::I),
            G::Export => ctrl(Key::E),
            G::Browser => plain(Key::F),
            G::ZoomIn => plain(Key::Plus),
            G::ZoomOut => plain(Key::Minus),
            G::Fit => plain(Key::Num0),
            G::Menu => shift(Key::F10),
            G::Preferences => ctrl(Key::Comma),
            G::Help => plain(Key::F1),
            G::CountIn | G::Monitor | G::AddRhythmTrack => None,
        }
    }
}

/// Une touche, avec Ctrl (ou Cmd), Maj et Alt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Combo {
    ctrl: bool,
    shift: bool,
    alt: bool,
    key: Key,
}

impl Combo {
    fn new(modifiers: Modifiers, key: Key) -> Self {
        Self {
            ctrl: modifiers.command || modifiers.ctrl,
            shift: modifiers.shift,
            alt: modifiers.alt,
            key,
        }
    }

    /// Une touche simple, dont se servent aussi les boutons et les listes qui ont le focus.
    fn is_shared(self) -> bool {
        let arrows = [
            Key::ArrowUp,
            Key::ArrowDown,
            Key::ArrowLeft,
            Key::ArrowRight,
        ];
        !self.ctrl && !self.alt && (self.key == Key::Enter || arrows.contains(&self.key))
    }

    fn written(self) -> String {
        let mut text = String::new();
        for (held, name) in [
            (self.ctrl, "Ctrl+"),
            (self.alt, "Alt+"),
            (self.shift, "Shift+"),
        ] {
            if held {
                text += name;
            }
        }
        text + self.key.name()
    }

    fn read(text: &str) -> Option<Self> {
        let mut modifiers = Modifiers::NONE;
        let mut rest = text;
        loop {
            if let Some(next) = rest.strip_prefix("Ctrl+") {
                modifiers.command = true;
                rest = next;
            } else if let Some(next) = rest.strip_prefix("Alt+") {
                modifiers.alt = true;
                rest = next;
            } else if let Some(next) = rest.strip_prefix("Shift+") {
                modifiers.shift = true;
                rest = next;
            } else {
                return Some(Self::new(modifiers, Key::from_name(rest)?));
            }
        }
    }

    /// Nom à montrer, dans la langue choisie.
    pub fn text(self) -> String {
        let mut text = String::new();
        let ctrl = if cfg!(target_os = "macos") {
            "Cmd+"
        } else {
            "Ctrl+"
        };
        let shift = tr!("Maj+", "Shift+");
        for (held, name) in [(self.ctrl, ctrl), (self.alt, "Alt+"), (self.shift, shift)] {
            if held {
                text += name;
            }
        }
        text + match self.key {
            Key::Space => tr!("Espace", "Space"),
            Key::Delete => tr!("Suppr", "Delete"),
            Key::Backspace => tr!("Retour arrière", "Backspace"),
            Key::Enter => tr!("Entrée", "Enter"),
            Key::Home => tr!("Début", "Home"),
            Key::End => tr!("Fin", "End"),
            Key::PageUp => tr!("Page haut", "Page up"),
            Key::PageDown => tr!("Page bas", "Page down"),
            Key::ArrowLeft => tr!("Gauche", "Left"),
            Key::ArrowRight => tr!("Droite", "Right"),
            Key::ArrowUp => tr!("Haut", "Up"),
            Key::ArrowDown => tr!("Bas", "Down"),
            key => key.symbol_or_name(),
        }
    }

    /// Maj sert à taper certains signes : en trop, il ne compte que pour une lettre, un
    /// chiffre ou une touche nommée.
    fn is(self, key: Key, modifiers: Modifiers) -> bool {
        let sign = matches!(key, Key::Plus | Key::Minus | Key::Comma | Key::Period);
        let wanted = Self::new(modifiers, key);
        self == wanted
            || (sign
                && self
                    == Self {
                        shift: false,
                        ..wanted
                    })
    }
}

/// Raccourcis en service.
#[derive(Debug, Clone, PartialEq)]
pub struct Keys(Vec<(Gesture, Option<Combo>)>);

/// Différences avec les raccourcis d'origine ; vide : aucun raccourci.
pub type Changes = BTreeMap<Gesture, String>;

impl Keys {
    pub fn new(changes: &Changes) -> Self {
        let combo = |gesture: Gesture| match changes.get(&gesture) {
            Some(text) => Combo::read(text),
            None => gesture.usual(),
        };
        Self(
            Gesture::all()
                .map(|gesture| (gesture, combo(gesture)))
                .collect(),
        )
    }

    pub fn combo(&self, gesture: Gesture) -> Option<Combo> {
        let found = self.0.iter().find(|(known, _)| *known == gesture);
        found.and_then(|(_, combo)| *combo)
    }

    /// Raccourci d'un geste, vide s'il n'en a pas.
    pub fn text(&self, gesture: Gesture) -> String {
        self.combo(gesture).map_or(String::new(), Combo::text)
    }

    /// Explication d'un bouton, suivie de son raccourci.
    pub fn hint(&self, gesture: Gesture, text: &str) -> String {
        match self.combo(gesture) {
            Some(combo) => format!("{text} ({})", combo.text()),
            None => text.to_owned(),
        }
    }

    /// Donne ce raccourci à un geste. Renvoie le geste qui l'avait, et qui le perd.
    pub fn set(&mut self, gesture: Gesture, combo: Option<Combo>) -> Option<Gesture> {
        let mut robbed = None;
        for (known, held) in &mut self.0 {
            if *known == gesture {
                *held = combo;
            } else if combo.is_some() && *held == combo {
                *held = None;
                robbed = Some(*known);
            }
        }
        robbed
    }

    pub fn changes(&self) -> Changes {
        let changed = self
            .0
            .iter()
            .filter(|(gesture, combo)| *combo != gesture.usual());
        changed
            .map(|(gesture, combo)| (*gesture, combo.map_or(String::new(), Combo::written)))
            .collect()
    }

    /// Geste demandé à cette image. `free` : aucun bouton n'a besoin des flèches ni d'Entrée.
    /// Retour arrière supprime aussi, tant que rien d'autre ne s'en sert.
    pub fn pressed(&self, input: &mut InputState, free: bool) -> Option<Gesture> {
        let mut found = None;
        input.events.retain(|event| {
            let Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            if found.is_some() {
                return true;
            }
            let wanted = |combo: Combo| combo.is(*key, *modifiers) && (free || !combo.is_shared());
            let mut all = self.0.iter();
            let gesture = all
                .find(|(_, combo)| combo.is_some_and(wanted))
                .map(|(known, _)| *known);
            let erase = *key == Key::Backspace && modifiers.is_none();
            let Some(gesture) = gesture.or(erase.then_some(G::Delete)) else {
                return true;
            };
            if !repeat || gesture.repeats() {
                found = Some(gesture);
            }
            false
        });
        found
    }
}

/// Combinaison tapée à cette image, pour un nouveau raccourci. `Err` : elle est réservée.
pub fn typed(input: &mut InputState) -> Option<Result<Combo, String>> {
    let mut found = None;
    input.events.retain(|event| match event {
        Event::Copy | Event::Cut | Event::Paste(_) => {
            found = Some(Err(tr!(
                "Ctrl+C, Ctrl+X et Ctrl+V restent à copier, couper et coller.",
                "Ctrl+C, Ctrl+X and Ctrl+V stay with copy, cut and paste."
            )
            .to_owned()));
            false
        }
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => {
            let combo = Combo::new(*modifiers, *key);
            found = Some(if matches!(key, Key::Tab | Key::Escape) {
                Err(trf!(
                    "« {} » sert à se déplacer dans la fenêtre.",
                    "“{}” is used to move around the window.";
                    combo.text()
                ))
            } else {
                Ok(combo)
            });
            false
        }
        _ => true,
    });
    found
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, RawInput};

    use super::*;

    fn press(
        keys: &Keys,
        key: Key,
        modifiers: Modifiers,
        repeat: bool,
        free: bool,
    ) -> Option<Gesture> {
        let ctx = Context::default();
        let event = Event::Key {
            key,
            physical_key: None,
            pressed: true,
            // Rempli par egui, selon ce qui était déjà enfoncé.
            repeat: false,
            modifiers,
        };
        let input = RawInput {
            events: vec![Event::ModifiersChanged(modifiers), event],
            ..RawInput::default()
        };
        let mut found = None;
        if repeat {
            let mut output = ctx.run_ui(input.clone(), |_| {});
            output.textures_delta.clear();
        }
        let mut output = ctx.run_ui(input, |ui| {
            found = ui.input_mut(|input| keys.pressed(input, free)).or(found);
        });
        output.textures_delta.clear();
        found
    }

    #[test]
    fn every_gesture_is_listed_once_with_its_own_keys() {
        let all: Vec<_> = Gesture::all().collect();
        let keys = Keys::new(&Changes::new());
        for (rank, gesture) in all.iter().enumerate() {
            assert!(!all[..rank].contains(gesture), "{gesture:?}");
            let Some(combo) = keys.combo(*gesture) else {
                continue;
            };
            let same = all
                .iter()
                .filter(|other| keys.combo(**other) == Some(combo));
            assert_eq!(same.count(), 1, "{gesture:?}");
            assert_eq!(Combo::read(&combo.written()), Some(combo));
        }
        assert!(keys.changes().is_empty());
    }

    #[test]
    fn keys_ask_for_the_right_gesture() {
        let keys = Keys::new(&Changes::new());
        let ctrl = Modifiers {
            ctrl: true,
            command: true,
            ..Modifiers::NONE
        };
        let both = ctrl | Modifiers::SHIFT;
        let ask = |key, modifiers| press(&keys, key, modifiers, false, true);
        assert_eq!(ask(Key::S, Modifiers::NONE), Some(G::Split));
        assert_eq!(ask(Key::S, Modifiers::SHIFT), Some(G::Solo));
        assert_eq!(ask(Key::S, ctrl), Some(G::Save));
        assert_eq!(ask(Key::S, both), Some(G::SaveAs));
        assert_eq!(ask(Key::Backspace, Modifiers::NONE), Some(G::Delete));
        // Selon le clavier, le signe + se tape avec Maj.
        assert_eq!(ask(Key::Plus, Modifiers::SHIFT), Some(G::ZoomIn));
        assert_eq!(ask(Key::K, Modifiers::NONE), None);
        // Tenir la touche ne fait pas clignoter le métronome.
        assert_eq!(press(&keys, Key::M, Modifiers::NONE, true, true), None);
        let held = press(&keys, Key::ArrowRight, Modifiers::NONE, true, true);
        assert_eq!(held, Some(G::BeatForward));
        // Un bouton a le focus : flèches et Entrée sont à lui.
        assert_eq!(
            press(&keys, Key::Enter, Modifiers::NONE, false, false),
            None
        );
        assert_eq!(
            press(&keys, Key::Space, Modifiers::NONE, false, false),
            Some(G::Play)
        );
    }

    #[test]
    fn a_changed_shortcut_is_kept_and_taken_from_the_other() {
        let mut keys = Keys::new(&Changes::new());
        let combo = Combo::new(Modifiers::NONE, Key::M);
        assert_eq!(keys.set(G::Mute, Some(combo)), Some(G::Metronome));
        assert_eq!(keys.text(G::Metronome), "");
        let json = serde_json::to_string(&keys.changes()).unwrap();
        assert_eq!(json, r#"{"Metronome":"","Mute":"M"}"#);
        let again = Keys::new(&serde_json::from_str(&json).unwrap());
        assert_eq!(again, keys);
        assert_eq!(
            press(&again, Key::M, Modifiers::NONE, false, true),
            Some(G::Mute)
        );
    }
}
