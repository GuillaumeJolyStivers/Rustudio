//! Sons du moteur de sons : banque fournie, choix et réglages essentiels d'une piste.
//!
//! La banque vient de [Piano Rythme](https://github.com/GuillaumeJolyStivers/Piano-app),
//! sous licence MIT, du même auteur que Rustudio. Ses réglages y restent tels quels ; ils
//! sont traduits au moment du choix.

use std::sync::OnceLock;

use daw_core::effects::{
    ChorusSettings, EchoSettings, EchoTime, EffectSettings, PreDelay, ReverbSettings,
};
use daw_core::sound::{
    EnvelopeParam, FilterKind, FilterParam, GlobalParam, LfoParam, LfoShape, Motion, Param, Play,
    Shape, SoundSettings, SourceKind, SourceParam, TableKind, Warp,
};
use eframe::egui::{ComboBox, Grid, Slider, Ui};
use serde::{Deserialize, Serialize};

const BANK: &str = include_str!("sounds/piano-rythme.json");
const DEFAULT: &str = "Lead synthwave";

/// Son posé sur une piste.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoundSlot {
    /// Nom du son de départ.
    pub name: String,
    pub settings: SoundSettings,
}

impl Default for SoundSlot {
    fn default() -> Self {
        let sound = bank().iter().find(|sound| sound.name == DEFAULT);
        sound.map_or_else(
            || Self {
                name: String::new(),
                settings: SoundSettings::default(),
            },
            BankSound::slot,
        )
    }
}

#[derive(Debug, Deserialize)]
struct BankSound {
    group: String,
    name: String,
    patch: Patch,
}

impl BankSound {
    fn slot(&self) -> SoundSlot {
        SoundSlot {
            name: self.name.clone(),
            settings: self.patch.sound(),
        }
    }
}

fn bank() -> &'static [BankSound] {
    static SOUNDS: OnceLock<Vec<BankSound>> = OnceLock::new();
    SOUNDS.get_or_init(|| serde_json::from_str(BANK).unwrap_or_default())
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PatchWave {
    None,
    Sine,
    Triangle,
    Sawtooth,
    Square,
    Pulse25,
    Pulse12,
    HalfSine,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PatchFilter {
    Lowpass,
    Highpass,
    Bandpass,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PatchTable {
    None,
    Analog,
    Harm,
    Formant,
    Pwm,
    Metal,
    Digital,
    Sweep,
    Organ,
    Odd,
    Bell,
    Sync,
    Growl,
    Reso,
    Drawn,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum PatchWarp {
    None,
    Sync,
    Fold,
    Bend,
}

/// Son de l'éditeur de Piano Rythme, avec ses noms et ses unités : durées en secondes,
/// `cutoff` de 0 à 1 entre 80 Hz et 16 kHz.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Patch {
    wave1: PatchWave,
    oct1: f32,
    level1: f32,
    unison: f32,
    spread: f32,
    wave2: PatchWave,
    oct2: f32,
    detune2: f32,
    mix2: f32,
    sub: f32,
    noise: f32,
    fm: f32,
    fm_ratio: f32,
    filter: PatchFilter,
    cutoff: f32,
    reso: f32,
    fenv: f32,
    fdecay: f32,
    attack: f32,
    decay: f32,
    sustain: f32,
    release: f32,
    vib_rate: f32,
    vib_depth: f32,
    vib_delay: f32,
    drop: f32,
    drop_time: f32,
    chorus: f32,
    echo: f32,
    reverb: f32,
    bits: f32,
    volume: f32,
    wt: PatchTable,
    wt_pos: f32,
    wt_oct: f32,
    wt_level: f32,
    wt_warp: PatchWarp,
    wt_warp_amt: f32,
    wt_env: f32,
    wt_env_time: f32,
    wt_lfo: f32,
    wt_lfo_rate: f32,
    wt_draw: Vec<f32>,
}

impl Default for Patch {
    fn default() -> Self {
        Self {
            wave1: PatchWave::Square,
            oct1: 0.0,
            level1: 1.0,
            unison: 1.0,
            spread: 12.0,
            wave2: PatchWave::None,
            oct2: 0.0,
            detune2: 7.0,
            mix2: 0.5,
            sub: 0.0,
            noise: 0.0,
            fm: 0.0,
            fm_ratio: 2.0,
            filter: PatchFilter::Lowpass,
            cutoff: 0.8,
            reso: 1.0,
            fenv: 0.0,
            fdecay: 0.3,
            attack: 0.005,
            decay: 0.3,
            sustain: 0.8,
            release: 0.15,
            vib_rate: 5.5,
            vib_depth: 0.0,
            vib_delay: 0.3,
            drop: 0.0,
            drop_time: 0.1,
            chorus: 0.0,
            echo: 0.0,
            reverb: 0.3,
            bits: 16.0,
            volume: 0.8,
            wt: PatchTable::None,
            wt_pos: 0.0,
            wt_oct: 0.0,
            wt_level: 1.0,
            wt_warp: PatchWarp::None,
            wt_warp_amt: 0.5,
            wt_env: 0.0,
            wt_env_time: 0.8,
            wt_lfo: 0.0,
            wt_lfo_rate: 0.5,
            wt_draw: Vec::new(),
        }
    }
}

/// Une couche d'un son de Piano Rythme.
struct Layer {
    kind: SourceKind,
    level: f32,
    octave: f32,
    fine: f32,
    voices: f32,
    width: f32,
}

/// Onde, et ce qu'il faut pour retrouver sa crête : là-bas, toute onde est ramenée à 1, dépassement
/// des arêtes compris.
fn wave(wave: PatchWave) -> Option<(Shape, f32, f32)> {
    Some(match wave {
        PatchWave::None => return None,
        PatchWave::Sine => (Shape::Sine, 0.5, 1.0),
        PatchWave::Triangle => (Shape::Triangle, 0.5, 1.0),
        PatchWave::Sawtooth => (Shape::Saw, 0.5, 1.0 / 1.179),
        PatchWave::Square => (Shape::Pulse, 0.5, 1.0 / 1.179),
        PatchWave::Pulse25 => (Shape::Pulse, 0.25, 1.0 / 1.679),
        PatchWave::Pulse12 => (Shape::Pulse, 0.125, 1.0 / 1.929),
        PatchWave::HalfSine => (Shape::HalfSine, 0.5, 1.0 / 0.682),
    })
}

/// Temps en millisecondes pour qu'une chute à constante de temps `seconds` soit finie, à la
/// plus forte courbure des enveloppes.
fn fall(seconds: f32) -> f32 {
    8_000.0 * seconds
}

/// Enveloppes que le son n'emploie pas encore. La première est celle du volume.
struct Free(std::ops::Range<u8>);

impl Free {
    /// Enveloppe qui part du sommet au début de chaque note, et va jusqu'au bout.
    fn fall(&mut self, sound: &mut SoundSettings) -> u8 {
        // Deux au plus sont demandées ainsi, avant toute autre.
        let rank = self.0.next().unwrap_or(1);
        sound.set(Param::Envelope(rank, EnvelopeParam::Attack), 0.0);
        sound.one_shot[usize::from(rank)] = true;
        rank
    }

    /// Mouvement qui monte tout droit et reste en haut, même la touche relâchée.
    fn rise(&mut self, sound: &mut SoundSettings, seconds: f32) -> Motion {
        let time = seconds * 1_000.0;
        if let Some(rank) = self.0.next() {
            sound.set(Param::Envelope(rank, EnvelopeParam::Attack), time);
            sound.set(Param::Envelope(rank, EnvelopeParam::Sustain), 1.0);
            sound.one_shot[usize::from(rank)] = true;
            return Motion::Envelope(rank);
        }
        // Faute d'enveloppe, une oscillation carrée si lente qu'elle reste au sommet, et
        // dont seul le départ en fondu compte.
        let rank = 2;
        sound.lfos[usize::from(rank)].shape = LfoShape::Square;
        sound.set(Param::Lfo(rank, LfoParam::Rate), 0.01);
        sound.set(Param::Lfo(rank, LfoParam::Fade), time);
        Motion::Lfo(rank)
    }
}

impl Patch {
    /// Le même son dans le moteur de Rustudio. L'écho, le chorus et la réverbération sont à
    /// part : [`Self::effects`].
    fn sound(&self) -> SoundSettings {
        let mut sound = SoundSettings::default();
        let mut layers = Vec::new();
        let voices = self.unison.round().max(1.0);
        if self.level1 > 0.0
            && let Some((shape, width, gain)) = wave(self.wave1)
        {
            layers.push(Layer {
                kind: SourceKind::Wave(shape),
                level: self.level1 * gain,
                octave: self.oct1,
                fine: 0.0,
                voices,
                width,
            });
        }
        if self.mix2 > 0.0
            && let Some((shape, width, gain)) = wave(self.wave2)
        {
            layers.push(Layer {
                kind: SourceKind::Wave(shape),
                level: self.mix2 * gain,
                octave: self.oct2,
                fine: self.detune2,
                voices: 1.0,
                width,
            });
        }
        let table = self.table().filter(|_| self.wt_level > 0.0);
        if let Some(kind) = table {
            layers.push(Layer {
                kind,
                level: self.wt_level,
                octave: self.wt_oct,
                fine: 0.0,
                voices: voices.min(4.0),
                width: 0.5,
            });
        }
        let mut sub = self.sub;
        if self.fm > 0.0 && sub > 0.0 && layers.len() < sound.sources.len() {
            // Là-bas, la modulation touche aussi la sous-octave.
            layers.push(Layer {
                kind: SourceKind::Wave(Shape::Sine),
                level: std::mem::take(&mut sub),
                octave: -1.0,
                fine: 0.0,
                voices: 1.0,
                width: 0.5,
            });
        }
        // Le bruit filtré perd beaucoup d'énergie : l'original le pousse plus fort.
        let push = if self.filter == PatchFilter::Bandpass {
            2.5
        } else {
            1.2
        };
        let breath = self.noise * push;
        let second = if self.wave2 == PatchWave::None {
            0.0
        } else {
            self.mix2
        };
        let table_level = if table.is_some() { self.wt_level } else { 0.0 };
        let total = (self.level1 + second + self.sub + self.noise + table_level).max(1.0);
        // Aucun niveau ne doit dépasser 1 : le volume général rattrape.
        let levels = layers.iter().map(|layer| layer.level);
        let top = levels.fold(sub.max(breath), f32::max).max(1.0e-6);
        let mut global = |param, value| sound.set(Param::Global(param), value);
        global(GlobalParam::Sub, sub / top);
        global(GlobalParam::Breath, breath / top);
        global(GlobalParam::Level, self.volume * 0.8 * top / total);
        global(GlobalParam::Velocity, 0.6);
        global(GlobalParam::Bits, self.bits);
        for (rank, layer) in layers.iter().enumerate() {
            sound.sources[rank] = layer.kind;
            let mut set = |param, value| sound.set(Param::Source(rank as u8, param), value);
            set(SourceParam::Level, layer.level / top);
            set(SourceParam::Pitch, layer.octave * 12.0);
            set(SourceParam::Fine, layer.fine);
            set(SourceParam::Voices, layer.voices);
            set(SourceParam::Spread, self.spread);
            set(SourceParam::Width, 0.0);
            set(SourceParam::Random, 0.0);
            set(SourceParam::PulseWidth, layer.width);
            set(SourceParam::Position, self.wt_pos);
            set(SourceParam::Warp, self.wt_warp_amt);
            // Le rapport y est donné par rapport à la note, avant l'octave et le désaccord.
            let above = layer.octave + layer.fine / 1_200.0;
            set(SourceParam::FmRatio, self.fm_ratio / above.exp2());
        }
        sound.drawn.clone_from(&self.wt_draw);
        self.shape_volume(&mut sound);
        let mut free = Free(1..4);
        if self.fm > 0.0 {
            let envelope = free.fall(&mut sound);
            let mut set = |param, value| sound.set(Param::Envelope(envelope, param), value);
            set(EnvelopeParam::Hold, 5.0);
            set(EnvelopeParam::Decay, fall((self.decay / 2.0).max(0.02)));
            set(EnvelopeParam::Sustain, 0.3);
            set(EnvelopeParam::Curve, 1.0);
            for rank in 0..layers.len() as u8 {
                let depth = Param::Source(rank, SourceParam::FmDepth);
                sound.link(Motion::Envelope(envelope), depth, self.fm);
            }
        }
        self.shape_filter(&mut sound, &mut free);
        self.move_pitch(&mut sound, &mut free);
        let table = layers
            .iter()
            .position(|layer| matches!(layer.kind, SourceKind::Table { .. }));
        if let Some(rank) = table {
            self.move_table(&mut sound, &mut free, rank as u8);
        }
        sound
    }

    fn table(&self) -> Option<SourceKind> {
        let table = match self.wt {
            PatchTable::None => return None,
            PatchTable::Analog => TableKind::Analog,
            PatchTable::Harm => TableKind::Harmonics,
            PatchTable::Formant => TableKind::Formant,
            PatchTable::Pwm => TableKind::PulseWidth,
            PatchTable::Metal => TableKind::Metal,
            PatchTable::Digital => TableKind::Digital,
            PatchTable::Sweep => TableKind::Sweep,
            PatchTable::Organ => TableKind::Organ,
            PatchTable::Odd => TableKind::Odd,
            PatchTable::Bell => TableKind::Bell,
            PatchTable::Sync => TableKind::Sync,
            PatchTable::Growl => TableKind::Growl,
            PatchTable::Reso => TableKind::Resonance,
            PatchTable::Drawn => TableKind::Drawn,
        };
        let warp = match self.wt_warp {
            _ if self.wt_warp_amt <= 0.0 => Warp::None,
            PatchWarp::None => Warp::None,
            PatchWarp::Sync => Warp::Sync,
            PatchWarp::Fold => Warp::Fold,
            PatchWarp::Bend => Warp::Bend,
        };
        Some(SourceKind::Table { table, warp })
    }

    fn shape_filter(&self, sound: &mut SoundSettings, free: &mut Free) {
        let cutoff = 80.0 * 200.0_f32.powf(self.cutoff.clamp(0.0, 1.0));
        // La résonance des coupures y est en décibels, celle du passe-bande en facteur Q.
        let steep = 10.0_f32.powf(self.reso / 20.0);
        let (kind, resonance) = match self.filter {
            PatchFilter::Lowpass => (FilterKind::Low12, steep),
            PatchFilter::Highpass => (FilterKind::High12, steep),
            PatchFilter::Bandpass => (FilterKind::Band, self.reso),
        };
        sound.filters[0] = kind;
        let target = Param::Filter(0, FilterParam::Cutoff);
        sound.set(target, cutoff);
        sound.set(Param::Filter(0, FilterParam::Resonance), resonance);
        if self.fenv <= 0.0 {
            return;
        }
        let peak = (cutoff * (1.0 + self.fenv * 15.0)).min(18_000.0);
        let (length, curve) = opening(peak / cutoff - 1.0);
        let envelope = free.fall(sound);
        let mut set = |param, value| sound.set(Param::Envelope(envelope, param), value);
        let time = (self.fdecay / 3.0).max(0.005);
        set(EnvelopeParam::Decay, time * length * 1_000.0);
        set(EnvelopeParam::Sustain, 0.0);
        set(EnvelopeParam::Curve, curve);
        sound.link(Motion::Envelope(envelope), target, peak - cutoff);
    }

    fn shape_volume(&self, sound: &mut SoundSettings) {
        let mut set = |param, value| sound.set(Param::Envelope(0, param), value);
        set(EnvelopeParam::Attack, self.attack.max(0.001) * 1_000.0);
        set(EnvelopeParam::Decay, fall((self.decay / 3.0).max(0.005)));
        set(EnvelopeParam::Sustain, self.sustain);
        set(
            EnvelopeParam::Release,
            fall((self.release / 3.0).max(0.005)),
        );
        set(EnvelopeParam::Curve, 1.0);
    }

    /// Vibrato, et glissement au départ de la note.
    fn move_pitch(&self, sound: &mut SoundSettings, free: &mut Free) {
        let pitch = Param::Global(GlobalParam::Pitch);
        if self.drop != 0.0 {
            sound.set(pitch, self.drop);
            let motion = free.rise(sound, self.drop_time.max(0.005));
            sound.link(motion, pitch, -self.drop);
        }
        if self.vib_depth > 0.0 {
            sound.set(Param::Lfo(0, LfoParam::Rate), self.vib_rate);
            let fade = (self.vib_delay + 0.05) * 1_000.0;
            sound.set(Param::Lfo(0, LfoParam::Fade), fade);
            sound.link(Motion::Lfo(0), pitch, self.vib_depth);
        }
    }

    /// Position dans la table : un mouvement au départ, et un balancement.
    fn move_table(&self, sound: &mut SoundSettings, free: &mut Free, rank: u8) {
        let position = Param::Source(rank, SourceParam::Position);
        if self.wt_env != 0.0 {
            let motion = free.rise(sound, self.wt_env_time.max(0.01));
            sound.link(motion, position, self.wt_env);
        }
        if self.wt_lfo > 0.0 {
            sound.set(Param::Lfo(1, LfoParam::Rate), self.wt_lfo_rate);
            sound.link(Motion::Lfo(1), position, self.wt_lfo * 0.5);
        }
    }

    /// Pose l'écho, le chorus et la réverbération de ce son sur une tranche.
    fn dress(&self, effects: &mut EffectSettings) {
        effects.chorus = ChorusSettings {
            enabled: self.chorus > 0.0,
            mix: (self.chorus / (1.0 + self.chorus / 2.0)).min(1.0),
            ..Default::default()
        };
        effects.echo = EchoSettings {
            enabled: self.echo > 0.0,
            // 190 ms là-bas ; ici, calé sur le tempo.
            time: EchoTime::EighthTriplet,
            feedback: 0.38,
            tone_hz: 2_800.0,
            mix: 0.32 * self.echo,
            ..Default::default()
        };
        effects.reverb = ReverbSettings {
            enabled: self.reverb > 0.0,
            decay_s: 2.0,
            pre_delay: PreDelay::None,
            mix: (0.18 * self.reverb).min(0.4),
            ..Default::default()
        };
    }
}

/// Durée, en constantes de temps, et courbure de l'enveloppe qui suit au plus près une
/// coupure retombant en exponentielle depuis `1 + excess` fois sa valeur : là-bas elle
/// retombe en hertz, ici en octaves.
fn opening(excess: f32) -> (f32, f32) {
    const POINTS: usize = 48;
    let whole = excess.ln_1p();
    let wanted: [f32; POINTS] = std::array::from_fn(|index| {
        let time = index as f32 / POINTS as f32 * 7.0;
        (excess * (-time).exp()).ln_1p() / whole
    });
    let mut best = (f32::MAX, 4.0, 0.0);
    for length in (8..=40).map(|step| step as f32 / 5.0) {
        for curve in (-10..=20).map(|step| step as f32 / 20.0) {
            let k = curve * 8.0 + 1.0e-3;
            let error: f32 = wanted
                .iter()
                .enumerate()
                .map(|(index, wanted)| {
                    let progress = (index as f32 / POINTS as f32 * 7.0 / length).min(1.0);
                    let level = 1.0 - (1.0 - (-k * progress).exp()) / (1.0 - (-k).exp());
                    (level - wanted).powi(2)
                })
                .sum();
            if error < best.0 {
                best = (error, length, curve);
            }
        }
    }
    (best.1, best.2)
}

/// Choix du son et réglages essentiels.
pub fn editor(ui: &mut Ui, slot: &mut SoundSlot, effects: &mut EffectSettings, dressed: &mut bool) {
    ComboBox::from_id_salt("sound")
        .selected_text(&slot.name)
        .width(200.0)
        .truncate()
        .show_ui(ui, |ui| {
            let mut group = "";
            for sound in bank() {
                if sound.group != group {
                    group = &sound.group;
                    ui.weak(group);
                }
                if ui
                    .selectable_label(sound.name == slot.name, &sound.name)
                    .clicked()
                {
                    *slot = sound.slot();
                    if *dressed {
                        sound.patch.dress(effects);
                    }
                }
            }
        });
    ui.checkbox(dressed, "Avec ses effets").on_hover_text(
        "Choisir un son règle aussi le chorus, l'écho et la réverbération de la piste.",
    );
    ui.spacing_mut().slider_width = 70.0;
    let sound = &mut slot.settings;
    Grid::new("sound-controls").num_columns(2).show(ui, |ui| {
        let global = Param::Global;
        row(ui, sound, "Volume", global(GlobalParam::Level), percent);
        if sound.filters[0] != FilterKind::Off {
            let filter = |param| Param::Filter(0, param);
            row(ui, sound, "Coupure", filter(FilterParam::Cutoff), hertz);
            let resonance = filter(FilterParam::Resonance);
            row(ui, sound, "Résonance", resonance, decimal);
        }
        let envelope = |param| Param::Envelope(0, param);
        let times = [
            ("Attaque", EnvelopeParam::Attack, milliseconds as Unit),
            ("Déclin", EnvelopeParam::Decay, milliseconds),
            ("Maintien", EnvelopeParam::Sustain, percent),
            ("Extinction", EnvelopeParam::Release, milliseconds),
        ];
        for (name, param, unit) in times {
            row(ui, sound, name, envelope(param), unit);
        }
        ui.label("Jeu");
        ComboBox::from_id_salt("play")
            .selected_text(play_name(sound.play))
            .show_ui(ui, |ui| {
                for play in [Play::Chords, Play::Mono, Play::Legato] {
                    ui.selectable_value(&mut sound.play, play, play_name(play));
                }
            });
        ui.end_row();
        if sound.play != Play::Chords {
            let glide = global(GlobalParam::Glide);
            row(ui, sound, "Glissé", glide, milliseconds);
        }
    });
}

fn play_name(play: Play) -> &'static str {
    match play {
        Play::Chords => "Accords",
        Play::Mono => "Une voix",
        Play::Legato => "Une voix liée",
    }
}

/// Façon d'écrire une valeur, et facteur de ce qui est écrit à la valeur.
type Unit = fn(f64) -> (String, f64);

fn percent(value: f64) -> (String, f64) {
    (format!("{:.0} %", value * 100.0), 0.01)
}

fn hertz(value: f64) -> (String, f64) {
    (format!("{value:.0} Hz"), 1.0)
}

fn milliseconds(value: f64) -> (String, f64) {
    (format!("{value:.0} ms"), 1.0)
}

fn decimal(value: f64) -> (String, f64) {
    (format!("{value:.2}"), 1.0)
}

/// Un réglage. Sa course va de 0 à 1, comme dans le moteur ; seul ce qui est affiché est
/// arrondi.
fn row(ui: &mut Ui, sound: &mut SoundSettings, name: &str, param: Param, unit: Unit) {
    let spec = param.spec();
    let before = spec.course(sound.get(param));
    let mut course = before;
    ui.label(name);
    ui.add(
        Slider::new(&mut course, 0.0..=1.0)
            .custom_formatter(move |course, _| unit(f64::from(spec.value(course as f32))).0)
            .custom_parser(move |text| {
                let number = text.trim().trim_end_matches(|c: char| !c.is_ascii_digit());
                let value = number.replace(',', ".").parse::<f64>().ok()? * unit(0.0).1;
                Some(f64::from(spec.course(value as f32)))
            }),
    );
    if course != before {
        sound.set(param, spec.value(course));
    }
    ui.end_row();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use daw_core::sound::{Sound, SoundPlayer};
    use daw_core::synth::Note;
    use daw_core::{Command, Playlist, render_offline};

    use super::*;

    #[test]
    fn the_whole_bank_is_translated() {
        assert_eq!(bank().len(), 80);
        let mut names = std::collections::BTreeSet::new();
        for sound in bank() {
            assert!(names.insert(&sound.name), "{}", sound.name);
            let settings = sound.patch.sound();
            assert_eq!(settings, settings.clone().sanitized(), "{}", sound.name);
            let voiced = settings.sources.iter().any(|s| *s != SourceKind::Off);
            let breath = settings.get(Param::Global(GlobalParam::Breath));
            assert!(voiced || breath > 0.0, "{}", sound.name);
            // Ni plage dépassée, ni mouvement qui se partage une même enveloppe.
            let volume = sound.patch.volume * 0.8;
            assert!(volume < 8.0, "{}", sound.name);
            Sound::new(settings, Default::default());
        }
        assert_eq!(SoundSlot::default().name, DEFAULT);
    }

    /// Niveaux relevés sur Piano Rythme lui-même, rendu par un navigateur : do du milieu
    /// joué à 90 sur 127 pendant 1,2 s, sans écho, chorus ni réverbération.
    #[test]
    fn every_sound_of_the_bank_plays_as_the_original() {
        const RATE: u32 = 48_000;
        const START: u64 = 4_864;
        const PLACES: [usize; 6] = [4_864, 7_200, 12_000, 28_800, 52_800, 63_360];
        let levels = include_str!("sounds/piano-rythme-niveaux.json");
        let levels: Vec<[f32; 6]> = serde_json::from_str(levels).unwrap();
        assert_eq!(levels.len(), bank().len());
        for (sound, expected) in bank().iter().zip(levels) {
            let note = Note {
                start: START,
                length: 57_600,
                pitch: 60,
                velocity: 90.0 / 127.0,
            };
            let playlist = Playlist::new(Vec::new()).with_notes(vec![note]);
            let settings = Sound::new(sound.patch.sound(), Default::default());
            let setup = vec![
                Command::SetSoundPlayer {
                    track: 0,
                    player: Some(Box::new(SoundPlayer::new(RATE))),
                },
                Command::SetSound {
                    track: 0,
                    sound: Some(Arc::new(settings)),
                },
                Command::SetPlaylist {
                    track: 0,
                    playlist: Some(Arc::new(playlist)),
                },
            ];
            let mut output = Vec::new();
            render_offline::<std::io::Error>(RATE, setup, 1.0, |left, _| {
                output.extend_from_slice(left);
                Ok(())
            })
            .unwrap();
            output.resize(output.len().max(72_000), 0.0);
            for (place, expected) in PLACES.into_iter().zip(expected) {
                let part = &output[place..place + 4_800];
                let power = part.iter().map(|s| s * s).sum::<f32>() / part.len() as f32;
                let level = 10.0 * (power + 1.0e-12).log10();
                // Sous -48 dB, on n'entend plus que la fin d'une extinction.
                let audible = expected.max(level) > -48.0;
                let close = (level - expected).abs() < 2.0;
                assert!(
                    close || !audible,
                    "{} à {place} : {level} dB au lieu de {expected}",
                    sound.name
                );
            }
        }
    }

    #[test]
    fn each_movement_has_its_own_envelope() {
        let patch = |fm, fenv, drop, wt_env| Patch {
            fm,
            fenv,
            drop,
            wt_env,
            wt: PatchTable::Analog,
            ..Default::default()
        };
        for choice in 0..16_u8 {
            let on = |bit: u8| f32::from(choice >> bit & 1_u8);
            let sound = patch(on(0), on(1), on(2), on(3)).sound();
            // Un mouvement ne conduit qu'un réglage : il y a une source en plus de la table.
            let motions: std::collections::BTreeMap<_, _> = (sound.links.iter())
                .map(|link| (format!("{:?}", link.from), link.to.name()))
                .collect();
            let modulated = usize::from(on(0) > 0.0);
            let wanted = modulated + (on(1) + on(2) + on(3)) as usize;
            assert_eq!(motions.len(), wanted, "{choice}");
            assert_eq!(sound.links.len(), wanted + modulated, "{choice}");
        }
    }

    #[test]
    fn effects_follow_the_sound_and_leave_the_others() {
        let mut effects = EffectSettings::default();
        effects.eq.enabled = true;
        let sound = bank().iter().find(|sound| sound.patch.echo > 0.0).unwrap();
        sound.patch.dress(&mut effects);
        assert!(effects.eq.enabled && effects.echo.enabled);
        let dry = bank().iter().find(|sound| sound.patch.echo == 0.0).unwrap();
        dry.patch.dress(&mut effects);
        assert!(effects.eq.enabled && !effects.echo.enabled);
    }

    /// Une liste ouverte puis un nom cliqué, comme à la souris.
    #[test]
    fn a_click_in_the_list_changes_the_sound_and_its_effects() {
        use eframe::egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

        let (first, chosen) = (&bank()[0], &bank()[2]);
        assert_eq!(first.group, chosen.group);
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
                    editor(ui, &mut slot, &mut effects, &mut dressed);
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
                    editor(ui, &mut slot, &mut effects, &mut true);
                });
                output.textures_delta.clear();
            }
            assert!(slot == before, "{}", sound.name);
            assert_eq!(effects, EffectSettings::default());
        }
    }
}
