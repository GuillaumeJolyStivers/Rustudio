//! Noms et unités des réglages du moteur de sons, et ceux qui servent à un son donné.

use daw_core::lang::percent_sign;
use daw_core::sound::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoShape, Motion, Param, Play, SOURCES, Shape, SoundSettings, SourceKind, SourceParam,
    TableKind, Warp,
};
use daw_core::{lang::Text, tr, trf};

/// Façon d'écrire une valeur, et facteur de ce qui est écrit à la valeur.
pub type Unit = fn(f64) -> (String, f64);

pub fn percent(value: f64) -> (String, f64) {
    (format!("{:.0}{}", value * 100.0, percent_sign()), 0.01)
}

fn hertz(value: f64) -> (String, f64) {
    if value < 100.0 {
        (format!("{value:.2} Hz"), 1.0)
    } else {
        (format!("{value:.0} Hz"), 1.0)
    }
}

fn milliseconds(value: f64) -> (String, f64) {
    if value > 0.0 && value < 10.0 {
        (format!("{value:.1} ms"), 1.0)
    } else {
        (format!("{value:.0} ms"), 1.0)
    }
}

fn seconds(value: f64) -> (String, f64) {
    (format!("{value:.2} s"), 1.0)
}

fn decimal(value: f64) -> (String, f64) {
    (format!("{value:.2}"), 1.0)
}

fn semitones(value: f64) -> (String, f64) {
    if (value - value.round()).abs() < 0.005 {
        (trf!("{value:+.0} dt", "{value:+.0} st"), 1.0)
    } else {
        (trf!("{value:+.2} dt", "{value:+.2} st"), 1.0)
    }
}

fn cents(value: f64) -> (String, f64) {
    (format!("{value:+.1} ct"), 1.0)
}

fn count(value: f64) -> (String, f64) {
    (format!("{value:.0}"), 1.0)
}

fn bits(value: f64) -> (String, f64) {
    if value > 15.99 {
        ("intact".to_owned(), 1.0)
    } else {
        (format!("{value:.1} bits"), 1.0)
    }
}

fn balance(value: f64) -> (String, f64) {
    (crate::strip::format_pan(value), 0.01)
}

fn signed_percent(value: f64) -> (String, f64) {
    (format!("{:+.0}{}", value * 100.0, percent_sign()), 0.01)
}

/// Nom court, tel qu'écrit sous un bouton, et son unité.
pub fn label(param: Param) -> (&'static str, Unit) {
    use SourceParam as S;
    match param {
        Param::Source(_, param) => match param {
            S::Level => ("Volume", percent),
            S::Pan => (tr!("Panoramique", "Pan"), balance),
            S::Pitch => (tr!("Hauteur", "Pitch"), semitones),
            S::Fine => (tr!("Désaccord", "Detune"), cents),
            S::Voices => (tr!("Voix", "Voices"), count),
            S::Spread => (tr!("Écart", "Spread"), cents),
            S::Width => (tr!("Largeur", "Width"), percent),
            S::Random => (tr!("Hasard", "Random"), percent),
            S::Position => ("Position", percent),
            S::Warp => (tr!("Déformation", "Warp"), percent),
            S::PulseWidth => (tr!("Impulsion", "Pulse"), percent),
            S::FmDepth => (tr!("Métal (FM)", "Metal (FM)"), decimal),
            S::FmRatio => (tr!("Rapport FM", "FM ratio"), decimal),
            S::Ratio1 => (tr!("Rapport 1", "Ratio 1"), decimal),
            S::Ratio2 => (tr!("Rapport 2", "Ratio 2"), decimal),
            S::Ratio3 => (tr!("Rapport 3", "Ratio 3"), decimal),
            S::Ratio4 => (tr!("Rapport 4", "Ratio 4"), decimal),
            S::Operator1 => (tr!("Niveau 1", "Level 1"), percent),
            S::Operator2 => (tr!("Niveau 2", "Level 2"), percent),
            S::Operator3 => (tr!("Niveau 3", "Level 3"), percent),
            S::Operator4 => (tr!("Niveau 4", "Level 4"), percent),
            S::Feedback => (tr!("Retour", "Feedback"), percent),
            S::Ring => (tr!("Résonne", "Ring"), seconds),
            S::Damping => (tr!("Amorti", "Damping"), percent),
            S::Bright => (tr!("Dureté", "Hardness"), percent),
            S::Pluck => (tr!("Endroit", "Spot"), percent),
            S::Start => (tr!("Départ", "Start"), percent),
            S::GrainSize => ("Grain", milliseconds),
            S::Density => (tr!("Densité", "Density"), hertz),
            S::Scatter => (tr!("Dispersion", "Scatter"), percent),
            S::Speed => (tr!("Avance", "Advance"), signed_percent),
            S::Color => (tr!("Couleur", "Colour"), signed_percent),
        },
        Param::Filter(_, param) => match param {
            FilterParam::Cutoff => (tr!("Coupure", "Cutoff"), hertz),
            FilterParam::Resonance => (tr!("Résonance", "Resonance"), decimal),
            FilterParam::Drive => (tr!("Saturation", "Drive"), percent),
        },
        Param::Envelope(_, param) => match param {
            EnvelopeParam::Delay => (tr!("Attente", "Delay"), milliseconds),
            EnvelopeParam::Attack => (tr!("Attaque", "Attack"), milliseconds),
            EnvelopeParam::Hold => (tr!("Palier", "Hold"), milliseconds),
            EnvelopeParam::Decay => (tr!("Déclin", "Decay"), milliseconds),
            EnvelopeParam::Sustain => (tr!("Maintien", "Sustain"), percent),
            EnvelopeParam::Release => (tr!("Extinction", "Release"), milliseconds),
            EnvelopeParam::AttackCurve => {
                (tr!("Courbe (attaque)", "Curve (attack)"), signed_percent)
            }
            EnvelopeParam::Curve => (tr!("Courbe (chute)", "Curve (fall)"), signed_percent),
        },
        Param::Lfo(_, param) => match param {
            LfoParam::Rate => (tr!("Vitesse", "Speed"), hertz),
            LfoParam::Depth => (tr!("Ampleur", "Depth"), percent),
            LfoParam::Delay => (tr!("Attente", "Delay"), milliseconds),
            LfoParam::Fade => (tr!("Montée", "Fade in"), milliseconds),
            LfoParam::Phase => (tr!("Départ", "Start"), percent),
        },
        Param::Global(param) => match param {
            GlobalParam::Level => ("Volume", percent),
            GlobalParam::Pan => (tr!("Panoramique", "Pan"), balance),
            GlobalParam::Pitch => (tr!("Hauteur", "Pitch"), semitones),
            GlobalParam::Velocity => (tr!("Frappe", "Velocity"), percent),
            GlobalParam::Glide => (tr!("Glissé", "Glide"), milliseconds),
            GlobalParam::Sub => (tr!("Sous-octave", "Sub-octave"), percent),
            GlobalParam::Breath => (tr!("Souffle", "Breath"), percent),
            GlobalParam::Balance => (tr!("Filtre 1 / 2", "Filter 1 / 2"), percent),
            GlobalParam::Bits => (tr!("Résolution", "Resolution"), bits),
        },
    }
}

/// Bloc auquel appartient un réglage.
pub fn section(param: Param) -> String {
    match param {
        Param::Source(rank, _) => format!("Source {}", rank + 1),
        Param::Filter(rank, _) => trf!("Filtre {}", "Filter {}"; rank + 1),
        Param::Envelope(rank, _) => envelope_name(rank),
        Param::Lfo(rank, _) => trf!("Oscillation {}", "LFO {}"; rank + 1),
        Param::Global(_) => tr!("Son", "Sound").to_owned(),
    }
}

/// Nom complet, compréhensible hors de sa fenêtre.
pub fn full_name(param: Param) -> String {
    format!("{} : {}", section(param), label(param).0)
}

/// Valeur écrite avec son unité.
pub fn text(param: Param, value: f32) -> String {
    label(param).1(f64::from(value)).0
}

/// Valeur lue dans ce que l'utilisateur a tapé, avec ou sans unité.
pub fn parse(param: Param, text: &str) -> Option<f32> {
    if matches!(
        param,
        Param::Global(GlobalParam::Pan) | Param::Source(_, SourceParam::Pan)
    ) {
        return crate::strip::parse_pan(text).map(|pan| pan as f32);
    }
    let text = text.trim().replace(',', ".");
    let is_part = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+');
    let end = text.find(|c| !is_part(c)).unwrap_or(text.len());
    let value: f64 = text[..end].parse().ok()?;
    Some((value * label(param).1(0.0).1) as f32)
}

pub fn envelope_name(rank: u8) -> String {
    match rank {
        0 => tr!("Enveloppe du volume", "Volume envelope").to_owned(),
        rank => trf!("Enveloppe {}", "Envelope {}"; rank + 1),
    }
}

pub fn motion_name(motion: Motion) -> String {
    match motion {
        Motion::Envelope(rank) => envelope_name(rank),
        Motion::Lfo(rank) => trf!("Oscillation {}", "LFO {}"; rank + 1),
        Motion::Velocity => tr!("Force de frappe", "Velocity").to_owned(),
        Motion::Key => tr!("Hauteur de la note", "Note pitch").to_owned(),
        Motion::Random => tr!("Hasard", "Random").to_owned(),
        Motion::Wheel => tr!("Modulation (molette)", "Modulation (wheel)").to_owned(),
        Motion::Bend => tr!("Hauteur (molette)", "Pitch (wheel)").to_owned(),
        Motion::Touch => tr!("Pression", "Pressure").to_owned(),
    }
}

/// Genre d'une source, sans ses options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Off,
    Wave,
    Table,
    Fm,
    String,
    Sample,
    Noise,
}

impl Family {
    pub const ALL: [Self; 7] = [
        Self::Off,
        Self::Wave,
        Self::Table,
        Self::Fm,
        Self::String,
        Self::Sample,
        Self::Noise,
    ];

    pub fn of(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Off => Self::Off,
            SourceKind::Wave(_) => Self::Wave,
            SourceKind::Table { .. } => Self::Table,
            SourceKind::Fm { .. } => Self::Fm,
            SourceKind::String => Self::String,
            SourceKind::Sample { .. } => Self::Sample,
            SourceKind::Noise => Self::Noise,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => tr!("Éteinte", "Off"),
            Self::Wave => tr!("Onde classique", "Classic wave"),
            Self::Table => tr!("Table d'ondes", "Wavetable"),
            Self::Fm => "FM",
            Self::String => tr!("Corde pincée", "Plucked string"),
            Self::Sample => tr!("Fichier audio", "Audio file"),
            Self::Noise => tr!("Bruit", "Noise"),
        }
    }

    /// Source de ce genre, avec ses options habituelles.
    pub fn kind(self) -> SourceKind {
        match self {
            Self::Off => SourceKind::Off,
            Self::Wave => SourceKind::Wave(Shape::Saw),
            Self::Table => SourceKind::Table {
                table: TableKind::Analog,
                warp: Warp::None,
            },
            Self::Fm => SourceKind::Fm { algorithm: 0 },
            Self::String => SourceKind::String,
            Self::Sample => SourceKind::Sample {
                grains: false,
                looped: false,
                root: 60,
            },
            Self::Noise => SourceKind::Noise,
        }
    }
}

pub const SHAPES: [(Shape, Text); 5] = [
    (Shape::Sine, Text("Sinus", "Sine")),
    (Shape::Triangle, Text::same("Triangle")),
    (Shape::Saw, Text("Dents de scie", "Sawtooth")),
    (Shape::Pulse, Text("Carré / impulsion", "Square / pulse")),
    (Shape::HalfSine, Text("Demi-sinus", "Half sine")),
];

pub const TABLES: [(TableKind, Text); 15] = [
    (TableKind::Analog, Text("Analogique", "Analogue")),
    (TableKind::Harmonics, Text("Harmoniques", "Harmonics")),
    (TableKind::Formant, Text("Voyelles", "Vowels")),
    (TableKind::PulseWidth, Text("Impulsions", "Pulses")),
    (TableKind::Metal, Text("Métal", "Metal")),
    (TableKind::Digital, Text("Numérique", "Digital")),
    (TableKind::Sweep, Text("Balayage", "Sweep")),
    (TableKind::Organ, Text("Orgue", "Organ")),
    (
        TableKind::Odd,
        Text("Harmoniques impaires", "Odd harmonics"),
    ),
    (TableKind::Bell, Text("Cloche", "Bell")),
    (TableKind::Sync, Text("Synchro", "Sync")),
    (TableKind::Growl, Text("Grognement", "Growl")),
    (TableKind::Resonance, Text("Résonance", "Resonance")),
    (TableKind::Drawn, Text("Dessinée", "Drawn")),
    (
        TableKind::Imported,
        Text("Tirée d'un fichier", "From a file"),
    ),
];

pub const WARPS: [(Warp, Text); 4] = [
    (Warp::None, Text("Sans déformation", "No warp")),
    (Warp::Sync, Text("Synchro", "Sync")),
    (Warp::Fold, Text("Repli", "Fold")),
    (Warp::Bend, Text("Torsion", "Bend")),
];

pub const FILTER_KINDS: [(FilterKind, Text); 7] = [
    (FilterKind::Off, Text("Éteint", "Off")),
    (FilterKind::Low12, Text("Passe-bas doux", "Soft low-pass")),
    (FilterKind::Low24, Text("Passe-bas raide", "Steep low-pass")),
    (
        FilterKind::High12,
        Text("Passe-haut doux", "Soft high-pass"),
    ),
    (
        FilterKind::High24,
        Text("Passe-haut raide", "Steep high-pass"),
    ),
    (FilterKind::Band, Text("Passe-bande", "Band-pass")),
    (FilterKind::Notch, Text("Coupe-bande", "Band-stop")),
];

pub const LFO_SHAPES: [(LfoShape, Text); 7] = [
    (LfoShape::Sine, Text("Sinus", "Sine")),
    (LfoShape::Triangle, Text::same("Triangle")),
    (LfoShape::RampUp, Text("Montée", "Rising")),
    (LfoShape::RampDown, Text("Descente", "Falling")),
    (LfoShape::Square, Text("Carré", "Square")),
    (LfoShape::Steps, Text("Marches au hasard", "Random steps")),
    (LfoShape::Drift, Text("Dérive au hasard", "Random drift")),
];

/// Durées d'un cycle, en noires.
pub const BEATS: [(f32, Text); 11] = [
    (16.0, Text("4 rondes", "4 whole notes")),
    (8.0, Text("2 rondes", "2 whole notes")),
    (4.0, Text("Ronde", "Whole note")),
    (2.0, Text("Blanche", "Half note")),
    (1.5, Text("Noire pointée", "Dotted quarter")),
    (1.0, Text("Noire", "Quarter note")),
    (2.0 / 3.0, Text("Triolet de noires", "Quarter triplet")),
    (0.5, Text("Croche", "Eighth note")),
    (1.0 / 3.0, Text("Triolet de croches", "Eighth triplet")),
    (0.25, Text("Double croche", "Sixteenth note")),
    (0.125, Text("Triple croche", "Thirty-second note")),
];

pub const PLAYS: [(Play, Text); 3] = [
    (Play::Chords, Text("Accords", "Chords")),
    (Play::Mono, Text("Une voix", "One voice")),
    (Play::Legato, Text("Une voix liée", "One voice, legato")),
];

/// Nom d'un choix dans l'une de ces listes.
pub fn name_in<T: PartialEq>(list: &[(T, Text)], value: &T) -> &'static str {
    let found = list.iter().find(|(known, _)| known == value);
    found.map_or("", |(_, name)| name.get())
}

/// Réglages qu'une source de ce genre lit.
pub fn of_source(kind: SourceKind) -> Vec<SourceParam> {
    use SourceParam::*;
    let mut params = match kind {
        SourceKind::Off => return Vec::new(),
        SourceKind::Noise => return vec![Level, Pan, Color, Width],
        _ => vec![Level, Pan, Pitch, Fine],
    };
    let several = [Voices, Spread, Width, Random];
    match kind {
        SourceKind::Off | SourceKind::Noise => {}
        SourceKind::Wave(shape) => {
            if shape == Shape::Pulse {
                params.push(PulseWidth);
            }
            params.extend(several);
            params.extend([FmDepth, FmRatio]);
        }
        SourceKind::Table { warp, .. } => {
            params.push(Position);
            if warp != crate::sound_params::Warp::None {
                params.push(SourceParam::Warp);
            }
            params.extend(several);
            params.extend([FmDepth, FmRatio]);
        }
        SourceKind::Fm { .. } => {
            params.extend([Ratio1, Ratio2, Ratio3, Ratio4]);
            params.extend([Operator1, Operator2, Operator3, Operator4, Feedback]);
            params.extend(several);
        }
        SourceKind::String => params.extend([Ring, Damping, Bright, Pluck]),
        SourceKind::Sample { grains, .. } => {
            params.push(Start);
            if grains {
                params.extend([Speed, GrainSize, Density, Scatter]);
            }
        }
    }
    params
}

/// Vrai si une liaison part de ce mouvement ou le dose.
pub fn is_used(sound: &SoundSettings, motion: Motion) -> bool {
    motion == Motion::Envelope(0)
        || sound
            .links
            .iter()
            .any(|link| link.from == motion || link.via == Some(motion))
}

/// Réglages qui s'entendent dans ce son, bloc par bloc.
pub fn useful(sound: &SoundSettings) -> Vec<Param> {
    let mut params: Vec<_> = GlobalParam::ALL
        .iter()
        .filter(|param| match param {
            GlobalParam::Glide => sound.play != Play::Chords,
            GlobalParam::Balance => sound.parallel,
            _ => true,
        })
        .map(|param| Param::Global(*param))
        .collect();
    for rank in 0..SOURCES as u8 {
        let kind = sound.sources[usize::from(rank)];
        params.extend(of_source(kind).into_iter().map(|p| Param::Source(rank, p)));
    }
    for rank in 0..FILTERS as u8 {
        if sound.filters[usize::from(rank)] != FilterKind::Off {
            params.extend(FilterParam::ALL.iter().map(|p| Param::Filter(rank, *p)));
        }
    }
    for rank in 0..ENVELOPES as u8 {
        if is_used(sound, Motion::Envelope(rank)) {
            params.extend(EnvelopeParam::ALL.iter().map(|p| Param::Envelope(rank, *p)));
        }
    }
    for rank in 0..LFOS as u8 {
        if is_used(sound, Motion::Lfo(rank)) {
            params.extend(LfoParam::ALL.iter().map(|p| Param::Lfo(rank, *p)));
        }
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_written_can_be_typed_back() {
        for param in Param::all() {
            let spec = param.spec();
            for course in [0.0, 0.2, 0.5, 0.9] {
                let value = spec.value(course);
                let written = text(param, value);
                let Some(read) = parse(param, &written) else {
                    assert_eq!(written, "intact");
                    continue;
                };
                let off = (read - value).abs();
                let step = spec.max.abs().max(spec.min.abs()) * 0.01 + 0.5;
                assert!(
                    off <= step,
                    "{param:?} : {value} écrit {written}, lu {read}"
                );
            }
        }
        let cutoff = Param::Filter(0, FilterParam::Cutoff);
        assert_eq!(parse(cutoff, "1200,5 hz"), Some(1_200.5));
        assert_eq!(parse(cutoff, "fort"), None);
        let level = Param::Source(0, SourceParam::Level);
        assert_eq!(parse(level, "50"), Some(0.5));
    }

    #[test]
    fn names_are_unique_and_only_the_useful_ones_are_offered() {
        let names: std::collections::BTreeSet<_> = Param::all().map(full_name).collect();
        assert_eq!(names.len(), Param::COUNT);
        let mut sound = SoundSettings {
            sources: [SourceKind::String, SourceKind::Off, SourceKind::Off],
            ..Default::default()
        };
        let before = useful(&sound).len();
        assert!(!useful(&sound).contains(&Param::Source(0, SourceParam::Voices)));
        let pitch = Param::Global(GlobalParam::Pitch);
        sound.link(Motion::Lfo(2), pitch, 1.0);
        assert_eq!(useful(&sound).len(), before + LfoParam::ALL.len());
        for family in Family::ALL {
            assert_eq!(Family::of(family.kind()), family);
        }
        for kind in TableKind::ALL {
            assert_ne!(name_in(&TABLES, &kind), "");
        }
    }
}
