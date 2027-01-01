//! Sons du moteur de sons : celui d'une piste, la banque fournie, et le petit panneau de
//! l'éditeur de notes.

use daw_core::{lang::Text, tr};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use daw_core::effects::{ChorusSettings, EchoSettings, EffectSettings, ReverbSettings};
use daw_core::sound::{
    EnvelopeParam, FilterKind, FilterParam, GlobalParam, Param, Play, SOURCES, Sound, SoundPlayer,
    SoundSettings, SourceKind,
};
use daw_core::synth::Note;
use daw_core::{AudioClip, Command, Playlist, render_offline};
use eframe::egui::{ComboBox, Grid, Slider, Ui};
use serde::{Deserialize, Serialize};

use crate::automation::{Automation, Target};
use crate::names::named;
use crate::piano_rythme;
use crate::sound_params::{PLAYS, label, name_in, parse, text};
use crate::strip::DRIVEN;

const BANK: &str = include_str!("sounds/rustudio.json");
const DEFAULT: &str = "Lead synthwave";

/// Familles, dans l'ordre où elles sont proposées. Leur nom français est celui des fichiers.
pub const FAMILIES: [Text; 13] = [
    Text::same("Basses"),
    Text::same("Leads"),
    Text("Nappes", "Pads"),
    Text("Claviers", "Keys"),
    Text("Cloches et lames", "Bells and mallets"),
    Text("Cordes pincées et plucks", "Plucked strings"),
    Text("Orchestre", "Orchestra"),
    Text("Chœurs et voix", "Choirs and voices"),
    Text("Grosses caisses", "Kick drums"),
    Text("Percussions", "Percussion"),
    Text("Ordinateurs et consoles", "Computers and consoles"),
    Text("Effets sonores", "Sound effects"),
    Text("Modèles de départ", "Starting points"),
];

/// Son posé sur une piste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundSlot {
    /// Nom du son de départ.
    pub name: String,
    pub settings: SoundSettings,
    /// Fichier audio de chaque source ; gardé même si elle joue autre chose.
    #[serde(default, skip_serializing_if = "no_file")]
    pub files: [Option<PathBuf>; SOURCES],
}

fn no_file(files: &[Option<PathBuf>; SOURCES]) -> bool {
    files.iter().all(Option::is_none)
}

impl SoundSlot {
    pub fn files(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().flatten().map(PathBuf::as_path)
    }

    pub fn files_mut(&mut self) -> impl Iterator<Item = &mut PathBuf> {
        self.files.iter_mut().flatten()
    }

    /// Fichier que cette source joue.
    pub fn played_file(&self, rank: usize) -> Option<&Path> {
        let plays = matches!(self.settings.sources[rank], SourceKind::Sample { .. });
        self.files[rank].as_deref().filter(|_| plays)
    }
}

impl Default for SoundSlot {
    fn default() -> Self {
        let sound = bank().iter().find(|sound| sound.name == DEFAULT);
        sound.map_or_else(
            || Self {
                name: String::new(),
                settings: SoundSettings::default(),
                files: Default::default(),
            },
            Preset::slot,
        )
    }
}

/// Effets de tranche qui vont avec un son.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Dress {
    pub chorus: ChorusSettings,
    pub echo: EchoSettings,
    pub reverb: ReverbSettings,
}

impl Dress {
    pub fn of(effects: &EffectSettings) -> Self {
        Self {
            chorus: effects.chorus,
            echo: effects.echo,
            reverb: effects.reverb,
        }
    }

    /// Pose ces trois effets sur une tranche et laisse les autres.
    pub fn apply(&self, effects: &mut EffectSettings) {
        effects.chorus = self.chorus;
        effects.echo = self.echo;
        effects.reverb = self.reverb;
        *effects = effects.sanitized();
    }
}

/// Son à choisir : de la banque, ou de l'utilisateur.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    #[serde(default)]
    pub group: String,
    pub name: String,
    pub settings: SoundSettings,
    #[serde(default, skip_serializing_if = "no_file")]
    pub files: [Option<PathBuf>; SOURCES],
    #[serde(default)]
    pub effects: Dress,
}

impl Preset {
    pub fn slot(&self) -> SoundSlot {
        SoundSlot {
            name: self.name.clone(),
            settings: self.settings.clone(),
            files: self.files.clone(),
        }
    }

    /// Pose ce son sur une piste ; `dressed` : avec ses effets.
    pub fn choose(&self, slot: &mut SoundSlot, effects: &mut EffectSettings, dressed: bool) {
        *slot = self.slot();
        if dressed {
            self.effects.apply(effects);
        }
    }
}

/// Banque fournie : les sons de Piano Rythme, puis ceux de Rustudio.
pub fn bank() -> &'static [Preset] {
    static SOUNDS: OnceLock<Vec<Preset>> = OnceLock::new();
    SOUNDS.get_or_init(|| {
        let mut sounds = piano_rythme::bank();
        let own: Vec<Preset> = serde_json::from_str(BANK).unwrap_or_default();
        sounds.extend(own.into_iter().map(|sound| Preset {
            settings: sound.settings.sanitized(),
            ..sound
        }));
        sounds
    })
}

/// Nom à montrer : celui de la banque dans la langue choisie, ou celui donné par la personne.
/// Projets, favoris et fichiers gardent le nom d'origine.
pub fn shown(name: &str) -> &str {
    static ENGLISH: OnceLock<HashMap<String, String>> = OnceLock::new();
    if !daw_core::lang::is_english() {
        return name;
    }
    let names = ENGLISH.get_or_init(|| {
        serde_json::from_str(include_str!("sounds/anglais.json")).unwrap_or_default()
    });
    names.get(name).map_or(name, String::as_str)
}

/// Sons de la banque d'une famille.
pub fn of_family(family: &str) -> impl Iterator<Item = &'static Preset> {
    bank().iter().filter(move |sound| sound.group == family)
}

/// Note seule, telle que le moteur la joue, jusqu'à son extinction. Calcule plus vite que
/// la lecture, mais pas à l'instant : jamais sur le thread audio.
pub fn play_note(
    settings: &SoundSettings,
    clips: [Option<Arc<AudioClip>>; SOURCES],
    note: Note,
    sample_rate: u32,
) -> [Vec<f32>; 2] {
    let playlist = Playlist::new(Vec::new()).with_notes(vec![note]);
    let setup = [
        Command::SetSoundPlayer {
            track: 0,
            player: Some(Box::new(SoundPlayer::new(sample_rate))),
        },
        Command::SetSound {
            track: 0,
            sound: Some(Arc::new(Sound::new(settings.clone(), clips))),
        },
        Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        },
    ];
    let mut output = [Vec::new(), Vec::new()];
    let done = render_offline::<std::io::Error>(sample_rate, setup, 1.0, |left, right| {
        output[0].extend_from_slice(left);
        output[1].extend_from_slice(right);
        Ok(())
    });
    // Rien n'est lu sur disque : aucun échec possible.
    debug_assert!(done.is_ok());
    output
}

/// Choix du son et réglages essentiels. Renvoie vrai si le créateur de sons est demandé.
pub fn editor(
    ui: &mut Ui,
    slot: &mut SoundSlot,
    effects: &mut EffectSettings,
    dressed: &mut bool,
    curves: &[Automation],
) -> bool {
    let asked = ui
        .button(tr!(
            "Ouvrir le créateur de sons…",
            "Open the sound creator…"
        ))
        .on_hover_text(tr!(
            "Tous les sons, tous les réglages, et de quoi en inventer",
            "Every sound, every setting, and what it takes to invent some"
        ))
        .clicked();
    let list = ComboBox::from_id_salt("sound")
        .selected_text(shown(&slot.name))
        .width(200.0)
        .truncate()
        .show_ui(ui, |ui| {
            for family in FAMILIES {
                ui.weak(family.get());
                for sound in of_family(family.0) {
                    let chosen = sound.name == slot.name;
                    if ui.selectable_label(chosen, shown(&sound.name)).clicked() {
                        sound.choose(slot, effects, *dressed);
                    }
                }
            }
        });
    named(&list.response, tr!("Son", "Sound"));
    ui.checkbox(dressed, tr!("Avec ses effets", "With its effects"))
        .on_hover_text(tr!(
            "Choisir un son règle aussi le chorus, l'écho et la réverbération de la piste.",
            "Choosing a sound also sets the track's chorus, echo and reverb."
        ));
    ui.spacing_mut().slider_width = 70.0;
    let sound = &mut slot.settings;
    Grid::new("sound-controls").num_columns(2).show(ui, |ui| {
        let global = Param::Global;
        row(ui, sound, curves, global(GlobalParam::Level));
        if sound.filters[0] != FilterKind::Off {
            row(ui, sound, curves, Param::Filter(0, FilterParam::Cutoff));
            row(ui, sound, curves, Param::Filter(0, FilterParam::Resonance));
        }
        for param in [
            EnvelopeParam::Attack,
            EnvelopeParam::Decay,
            EnvelopeParam::Sustain,
            EnvelopeParam::Release,
        ] {
            row(ui, sound, curves, Param::Envelope(0, param));
        }
        ui.label(tr!("Jeu", "Playing"));
        play_choice(ui, &mut sound.play);
        ui.end_row();
        if sound.play != Play::Chords {
            row(ui, sound, curves, global(GlobalParam::Glide));
        }
    });
    asked
}

pub fn play_choice(ui: &mut Ui, play: &mut Play) {
    ComboBox::from_id_salt("play")
        .selected_text(name_in(&PLAYS, play))
        .show_ui(ui, |ui| {
            for (choice, name) in PLAYS {
                ui.selectable_value(play, choice, name.get());
            }
        });
}

/// Vrai si une courbe conduit ce réglage.
pub fn is_driven(curves: &[Automation], param: Param) -> bool {
    crate::automation::is_driven(curves, Target::Sound(param))
}

/// Un réglage. Sa course va de 0 à 1, comme dans le moteur ; seul ce qui est affiché est
/// arrondi.
fn row(ui: &mut Ui, sound: &mut SoundSettings, curves: &[Automation], param: Param) {
    let spec = param.spec();
    let before = spec.course(sound.get(param));
    let mut course = before;
    ui.label(label(param).0);
    let slider = Slider::new(&mut course, 0.0..=1.0)
        .custom_formatter(move |course, _| text(param, spec.value(course as f32)))
        .custom_parser(move |text| Some(f64::from(spec.course(parse(param, text)?))));
    ui.add_enabled(!is_driven(curves, param), slider)
        .on_disabled_hover_text(DRIVEN.get());
    if course != before {
        sound.set(param, spec.value(course));
    }
    ui.end_row();
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Crête et niveau, en dB, du passage le plus fort d'une note.
    pub fn loudness(settings: &SoundSettings, pitch: u8, held: u64) -> (f32, f32) {
        let note = Note {
            start: 0,
            length: held,
            pitch,
            velocity: 0.8,
        };
        let [left, right] = play_note(settings, Default::default(), note, RATE);
        let all = || left.iter().chain(&right);
        assert!(all().all(|sample| sample.is_finite()));
        let peak = all().fold(0.0_f32, |peak, s| peak.max(s.abs()));
        let blocks = left.chunks(4_800).zip(right.chunks(4_800));
        let power = blocks.map(|(left, right)| {
            let sum: f32 = left.iter().chain(right).map(|s| s * s).sum();
            sum / 9_600.0
        });
        let loudest = power.fold(0.0, f32::max);
        (peak, 10.0 * (loudest + 1.0e-12).log10())
    }

    #[test]
    fn the_bank_is_large_whole_and_sorted() {
        assert!(bank().len() >= 150, "{}", bank().len());
        let mut names = std::collections::BTreeSet::new();
        for sound in bank() {
            assert!(names.insert(&sound.name), "{} en double", sound.name);
            assert!(
                FAMILIES.iter().any(|family| family.0 == sound.group),
                "{}",
                sound.group
            );
            let settings = sound.settings.clone();
            assert_eq!(settings, settings.clone().sanitized(), "{}", sound.name);
        }
        for family in FAMILIES {
            assert!(of_family(family.0).count() >= 8, "{}", family.0);
        }
        assert_eq!(SoundSlot::default().name, DEFAULT);
        // Un nom mal écrit serait ignoré en silence.
        let raw: Vec<serde_json::Value> = serde_json::from_str(BANK).unwrap();
        for sound in &raw {
            for name in sound["settings"]["values"].as_object().unwrap().keys() {
                assert!(Param::from_name(name).is_some(), "{name}");
            }
        }
    }

    /// Passer d'un son à l'autre ne doit ni assourdir, ni faire disparaître la piste.
    #[test]
    fn every_sound_of_rustudio_is_heard_at_a_similar_level() {
        let own = &bank()[80..];
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        let part = own.len().div_ceil(threads.min(8));
        let measured: Vec<_> = std::thread::scope(|scope| {
            let parts: Vec<_> = own
                .chunks(part)
                .map(|sounds| {
                    scope.spawn(move || {
                        let sounds = sounds.iter();
                        sounds.map(|s| (&s.name, usual(s))).collect::<Vec<_>>()
                    })
                })
                .collect();
            let parts = parts.into_iter();
            parts.flat_map(|part| part.join().unwrap()).collect()
        });
        for (name, (peak, level)) in &measured {
            println!("NIVEAU\t{name}\t{peak:.4}\t{level:.2}");
        }
        for (name, (peak, level)) in measured {
            assert!(peak < 0.9, "{name} sature : {peak}");
            assert!((-32.0..=-9.0).contains(&level), "{name} : {level} dB");
        }
    }

    /// Note caractéristique de la famille, tenue une seconde.
    fn usual(sound: &Preset) -> (f32, f32) {
        let pitch = if sound.group == "Basses" { 40 } else { 60 };
        let held = if sound.name.starts_with("Montée") {
            4 * u64::from(RATE)
        } else {
            u64::from(RATE)
        };
        loudness(&sound.settings, pitch, held)
    }

    #[test]
    fn effects_follow_the_sound_and_leave_the_others() {
        let mut effects = EffectSettings::default();
        effects.eq.enabled = true;
        let mut slot = SoundSlot::default();
        let find = |echo: bool| {
            let mut sounds = bank().iter();
            sounds.find(|sound| sound.effects.echo.enabled == echo)
        };
        let echoing = find(true).unwrap();
        echoing.choose(&mut slot, &mut effects, true);
        assert!(effects.eq.enabled && effects.echo.enabled);
        assert_eq!(Dress::of(&effects), echoing.effects);
        find(false).unwrap().choose(&mut slot, &mut effects, true);
        assert!(effects.eq.enabled && !effects.echo.enabled);
        assert_eq!(slot, find(false).unwrap().slot());
    }

    /// Une liste ouverte puis un nom cliqué, comme à la souris.
    #[test]
    fn a_click_in_the_list_changes_the_sound_and_its_effects() {
        use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

        let sounds: Vec<_> = of_family(FAMILIES[0].0).collect();
        let (first, chosen) = (sounds[0], sounds[2]);
        assert!(chosen.effects.reverb.enabled);
        for with_effects in [true, false] {
            let ctx = eframe::egui::Context::default();
            let mut slot = first.slot();
            let mut effects = EffectSettings::default();
            let mut dressed = with_effects;
            let mut time = 0.0;
            let mut frame = |events: Vec<Event>| {
                time += 0.5;
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 900.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    editor(ui, &mut slot, &mut effects, &mut dressed, &[]);
                });
                output.textures_delta.clear();
                output.shapes
            };
            for name in [&first.name, &chosen.name] {
                frame(Vec::new());
                let shapes = frame(Vec::new());
                let place = shapes
                    .iter()
                    .rev()
                    .find_map(|clipped| match &clipped.shape {
                        Shape::Text(text) if text.galley.text() == name => {
                            Some(text.visual_bounding_rect().center())
                        }
                        _ => None,
                    });
                let pos = place.unwrap_or_else(|| panic!("{name} n'est pas affiché"));
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                frame(vec![Event::PointerMoved(pos)]);
                frame(vec![press(true)]);
                frame(vec![press(false)]);
            }
            assert!(slot == chosen.slot());
            assert_eq!(effects.reverb.enabled, with_effects);
        }
    }

    #[test]
    fn showing_a_sound_leaves_it_untouched() {
        let ctx = eframe::egui::Context::default();
        for sound in bank() {
            let mut slot = sound.slot();
            let before = slot.clone();
            let mut effects = EffectSettings::default();
            for _ in 0..2 {
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    editor(ui, &mut slot, &mut effects, &mut true, &[]);
                });
                output.textures_delta.clear();
            }
            assert!(slot == before, "{}", sound.name);
            assert_eq!(effects, EffectSettings::default());
        }
    }
}
