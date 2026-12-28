//! Noms et unités des réglages du moteur de sons, et ceux qui servent à un son donné.

use daw_core::sound::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoShape, Motion, Param, Play, SOURCES, Shape, SoundSettings, SourceKind, SourceParam,
    TableKind, Warp,
};

/// Façon d'écrire une valeur, et facteur de ce qui est écrit à la valeur.
pub type Unit = fn(f64) -> (String, f64);

pub fn percent(value: f64) -> (String, f64) {
    (format!("{:.0} %", value * 100.0), 0.01)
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
        (format!("{value:+.0} dt"), 1.0)
    } else {
        (format!("{value:+.2} dt"), 1.0)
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
    (format!("{:+.0} %", value * 100.0), 0.01)
}

/// Nom court, tel qu'écrit sous un bouton, et son unité.
pub fn label(param: Param) -> (&'static str, Unit) {
    use SourceParam as S;
    match param {
        Param::Source(_, param) => match param {
            S::Level => ("Volume", percent),
            S::Pan => ("Panoramique", balance),
            S::Pitch => ("Hauteur", semitones),
            S::Fine => ("Désaccord", cents),
            S::Voices => ("Voix", count),
            S::Spread => ("Écart", cents),
            S::Width => ("Largeur", percent),
            S::Random => ("Hasard", percent),
            S::Position => ("Position", percent),
            S::Warp => ("Déformation", percent),
            S::PulseWidth => ("Impulsion", percent),
            S::FmDepth => ("Métal (FM)", decimal),
            S::FmRatio => ("Rapport FM", decimal),
            S::Ratio1 => ("Rapport 1", decimal),
            S::Ratio2 => ("Rapport 2", decimal),
            S::Ratio3 => ("Rapport 3", decimal),
            S::Ratio4 => ("Rapport 4", decimal),
            S::Operator1 => ("Niveau 1", percent),
            S::Operator2 => ("Niveau 2", percent),
            S::Operator3 => ("Niveau 3", percent),
            S::Operator4 => ("Niveau 4", percent),
            S::Feedback => ("Retour", percent),
            S::Ring => ("Résonne", seconds),
            S::Damping => ("Amorti", percent),
            S::Bright => ("Dureté", percent),
            S::Pluck => ("Endroit", percent),
            S::Start => ("Départ", percent),
            S::GrainSize => ("Grain", milliseconds),
            S::Density => ("Densité", hertz),
            S::Scatter => ("Dispersion", percent),
            S::Speed => ("Avance", signed_percent),
            S::Color => ("Couleur", signed_percent),
        },
        Param::Filter(_, param) => match param {
            FilterParam::Cutoff => ("Coupure", hertz),
            FilterParam::Resonance => ("Résonance", decimal),
            FilterParam::Drive => ("Saturation", percent),
        },
        Param::Envelope(_, param) => match param {
            EnvelopeParam::Delay => ("Attente", milliseconds),
            EnvelopeParam::Attack => ("Attaque", milliseconds),
            EnvelopeParam::Hold => ("Palier", milliseconds),
            EnvelopeParam::Decay => ("Déclin", milliseconds),
            EnvelopeParam::Sustain => ("Maintien", percent),
            EnvelopeParam::Release => ("Extinction", milliseconds),
            EnvelopeParam::AttackCurve => ("Courbe (attaque)", signed_percent),
            EnvelopeParam::Curve => ("Courbe (chute)", signed_percent),
        },
        Param::Lfo(_, param) => match param {
            LfoParam::Rate => ("Vitesse", hertz),
            LfoParam::Depth => ("Ampleur", percent),
            LfoParam::Delay => ("Attente", milliseconds),
            LfoParam::Fade => ("Montée", milliseconds),
            LfoParam::Phase => ("Départ", percent),
        },
        Param::Global(param) => match param {
            GlobalParam::Level => ("Volume", percent),
            GlobalParam::Pan => ("Panoramique", balance),
            GlobalParam::Pitch => ("Hauteur", semitones),
            GlobalParam::Velocity => ("Frappe", percent),
            GlobalParam::Glide => ("Glissé", milliseconds),
            GlobalParam::Sub => ("Sous-octave", percent),
            GlobalParam::Breath => ("Souffle", percent),
            GlobalParam::Balance => ("Filtre 1 / 2", percent),
            GlobalParam::Bits => ("Résolution", bits),
        },
    }
}

/// Bloc auquel appartient un réglage.
pub fn section(param: Param) -> String {
    match param {
        Param::Source(rank, _) => format!("Source {}", rank + 1),
        Param::Filter(rank, _) => format!("Filtre {}", rank + 1),
        Param::Envelope(rank, _) => envelope_name(rank),
        Param::Lfo(rank, _) => format!("Oscillation {}", rank + 1),
        Param::Global(_) => "Son".to_owned(),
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
        0 => "Enveloppe du volume".to_owned(),
        rank => format!("Enveloppe {}", rank + 1),
    }
}

pub fn motion_name(motion: Motion) -> String {
    match motion {
        Motion::Envelope(rank) => envelope_name(rank),
        Motion::Lfo(rank) => format!("Oscillation {}", rank + 1),
        Motion::Velocity => "Force de frappe".to_owned(),
        Motion::Key => "Hauteur de la note".to_owned(),
        Motion::Random => "Hasard".to_owned(),
        Motion::Wheel => "Modulation (molette)".to_owned(),
        Motion::Bend => "Hauteur (molette)".to_owned(),
        Motion::Touch => "Pression".to_owned(),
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
            Self::Off => "Éteinte",
            Self::Wave => "Onde classique",
            Self::Table => "Table d'ondes",
            Self::Fm => "FM",
            Self::String => "Corde pincée",
            Self::Sample => "Fichier audio",
            Self::Noise => "Bruit",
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

pub const SHAPES: [(Shape, &str); 5] = [
    (Shape::Sine, "Sinus"),
    (Shape::Triangle, "Triangle"),
    (Shape::Saw, "Dents de scie"),
    (Shape::Pulse, "Carré / impulsion"),
    (Shape::HalfSine, "Demi-sinus"),
];

pub const TABLES: [(TableKind, &str); 15] = [
    (TableKind::Analog, "Analogique"),
    (TableKind::Harmonics, "Harmoniques"),
    (TableKind::Formant, "Voyelles"),
    (TableKind::PulseWidth, "Impulsions"),
    (TableKind::Metal, "Métal"),
    (TableKind::Digital, "Numérique"),
    (TableKind::Sweep, "Balayage"),
    (TableKind::Organ, "Orgue"),
    (TableKind::Odd, "Harmoniques impaires"),
    (TableKind::Bell, "Cloche"),
    (TableKind::Sync, "Synchro"),
    (TableKind::Growl, "Grognement"),
    (TableKind::Resonance, "Résonance"),
    (TableKind::Drawn, "Dessinée"),
    (TableKind::Imported, "Tirée d'un fichier"),
];

pub const WARPS: [(Warp, &str); 4] = [
    (Warp::None, "Sans déformation"),
    (Warp::Sync, "Synchro"),
    (Warp::Fold, "Repli"),
    (Warp::Bend, "Torsion"),
];

pub const FILTER_KINDS: [(FilterKind, &str); 7] = [
    (FilterKind::Off, "Éteint"),
    (FilterKind::Low12, "Passe-bas doux"),
    (FilterKind::Low24, "Passe-bas raide"),
    (FilterKind::High12, "Passe-haut doux"),
    (FilterKind::High24, "Passe-haut raide"),
    (FilterKind::Band, "Passe-bande"),
    (FilterKind::Notch, "Coupe-bande"),
];

pub const LFO_SHAPES: [(LfoShape, &str); 7] = [
    (LfoShape::Sine, "Sinus"),
    (LfoShape::Triangle, "Triangle"),
    (LfoShape::RampUp, "Montée"),
    (LfoShape::RampDown, "Descente"),
    (LfoShape::Square, "Carré"),
    (LfoShape::Steps, "Marches au hasard"),
    (LfoShape::Drift, "Dérive au hasard"),
];

/// Durées d'un cycle, en noires.
pub const BEATS: [(f32, &str); 11] = [
    (16.0, "4 rondes"),
    (8.0, "2 rondes"),
    (4.0, "Ronde"),
    (2.0, "Blanche"),
    (1.5, "Noire pointée"),
    (1.0, "Noire"),
    (2.0 / 3.0, "Triolet de noires"),
    (0.5, "Croche"),
    (1.0 / 3.0, "Triolet de croches"),
    (0.25, "Double croche"),
    (0.125, "Triple croche"),
];

pub const PLAYS: [(Play, &str); 3] = [
    (Play::Chords, "Accords"),
    (Play::Mono, "Une voix"),
    (Play::Legato, "Une voix liée"),
];

/// Nom d'un choix dans l'une de ces listes.
pub fn name_in<T: PartialEq>(list: &[(T, &'static str)], value: &T) -> &'static str {
    let found = list.iter().find(|(known, _)| known == value);
    found.map_or("", |(_, name)| name)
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
