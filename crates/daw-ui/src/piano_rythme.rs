//! Sons de [Piano Rythme](https://github.com/GuillaumeJolyStivers/Piano-app), sous licence
//! MIT, du même auteur que Rustudio : leurs réglages y restent tels quels, et sont traduits
//! ici pour le moteur de sons.

use daw_core::effects::{ChorusSettings, EchoSettings, EchoTime, PreDelay, ReverbSettings};
use daw_core::sound::{
    EnvelopeParam, FilterKind, FilterParam, GlobalParam, LfoParam, LfoShape, Motion, Param, Shape,
    SoundSettings, SourceKind, SourceParam, TableKind, Warp,
};
use serde::Deserialize;
use serde_json::{Map, Value};

use crate::sounds::{Dress, Preset};

const BANK: &str = include_str!("sounds/piano-rythme.json");
/// Format des fichiers que Piano Rythme exporte.
const SHARED: &str = "piano-rythme-sons";

#[derive(Deserialize)]
struct Named {
    #[serde(default)]
    group: String,
    #[serde(default)]
    name: String,
    patch: Patch,
}

impl Named {
    fn preset(self) -> Preset {
        Preset {
            group: self.group,
            name: self.name,
            settings: self.patch.sound().sanitized(),
            files: Default::default(),
            effects: self.patch.dress(),
        }
    }
}

/// Les 80 sons fournis avec Piano Rythme, rangés dans les familles de Rustudio.
pub fn bank() -> Vec<Preset> {
    let sounds: Vec<Named> = serde_json::from_str(BANK).unwrap_or_default();
    sounds.into_iter().map(Named::preset).collect()
}

/// Sons d'un fichier exporté par Piano Rythme ; `None` si ce n'en est pas un. Un réglage
/// inconnu ou abîmé reprend sa valeur habituelle.
pub fn shared(file: &Value) -> Option<Vec<Preset>> {
    if file.get("format")?.as_str()? != SHARED {
        return None;
    }
    let sounds = file.get("sounds")?.as_array()?.iter();
    let read = |sound: &Value| {
        let mut kept = Map::new();
        for (name, value) in sound.get("patch")?.as_object()? {
            let alone = Map::from_iter([(name.clone(), value.clone())]);
            if serde_json::from_value::<Patch>(alone.into()).is_ok() {
                kept.insert(name.clone(), value.clone());
            }
        }
        let name = sound.get("name").and_then(Value::as_str);
        let sound = Named {
            group: String::new(),
            name: name.unwrap_or_default().to_owned(),
            patch: serde_json::from_value(kept.into()).ok()?,
        };
        Some(sound.preset())
    };
    Some(sounds.filter_map(read).collect())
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

    /// Écho, chorus et réverbération de ce son.
    fn dress(&self) -> Dress {
        Dress {
            chorus: ChorusSettings {
                enabled: self.chorus > 0.0,
                mix: (self.chorus / (1.0 + self.chorus / 2.0)).min(1.0),
                ..Default::default()
            },
            echo: EchoSettings {
                enabled: self.echo > 0.0,
                // 190 ms là-bas ; ici, calé sur le tempo.
                time: EchoTime::EighthTriplet,
                feedback: 0.38,
                tone_hz: 2_800.0,
                mix: 0.32 * self.echo,
                ..Default::default()
            },
            reverb: ReverbSettings {
                enabled: self.reverb > 0.0,
                decay_s: 2.0,
                pre_delay: PreDelay::None,
                mix: (0.18 * self.reverb).min(0.4),
                ..Default::default()
            },
        }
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

#[cfg(test)]
mod tests {
    use daw_core::synth::Note;

    use super::*;
    use crate::sounds::play_note;

    #[test]
    fn a_file_of_piano_rythme_is_read_even_damaged() {
        let file = |format: &str| {
            serde_json::json!({
                "format": format,
                "sounds": [
                    {"name": "Mien", "patch": {"wave1": "triangle", "sub": 0.5, "decay": "long"}},
                    {"name": "Futur", "patch": {"wave1": "fractale", "volume": 1e9}},
                    {"name": "Vide"},
                ],
            })
        };
        assert!(shared(&file("autre")).is_none());
        let sounds = shared(&file(SHARED)).unwrap();
        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0].name, "Mien");
        let settings = &sounds[0].settings;
        assert_eq!(settings.sources[0], SourceKind::Wave(Shape::Triangle));
        assert!(settings.get(Param::Global(GlobalParam::Sub)) > 0.0);
        // Un son qu'une version à venir écrirait garde ce qui est compris, dans ses bornes.
        let level = sounds[1].settings.get(Param::Global(GlobalParam::Level));
        assert_eq!(level, 8.0);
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
            let [mut output, _] = play_note(&sound.settings, Default::default(), note, RATE);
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
}
