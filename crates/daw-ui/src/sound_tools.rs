//! Créer un son sans connaître la synthèse : réglages simples, mélange de deux sons et
//! variations au hasard. Rien ici ne dessine.

use daw_core::lang::percent_sign;
use daw_core::{lang::Text, tr};
use std::sync::Arc;

use daw_core::AudioClip;
use daw_core::effects::EffectSettings;
use daw_core::sound::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoSettings, LfoShape, Link, MAX_LINKS, Motion, Param, SOURCES, SoundSettings, SourceKind,
    SourceParam, TableKind,
};
use daw_core::synth::Note;

use crate::sound_params::{Family, SHAPES, TABLES, is_used, text, useful};
use crate::sounds::{Dress, SoundSlot, play_note};

/// Réglage aux mots de tous les jours. Il agit sur un ou plusieurs réglages du moteur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Simple {
    Brightness,
    Bite,
    Warmth,
    Snap,
    Retro,
    Start,
    Length,
    Hold,
    End,
    Volume,
    Pitch,
    Bass,
    Breath,
    Thickness,
    Width,
    Vibrato,
    Movement,
    Drop,
}

/// Blocs de la fenêtre.
pub const SIMPLE: [(Text, &[Simple]); 4] = [
    (
        Text("Couleur", "Colour"),
        &[
            Simple::Brightness,
            Simple::Bite,
            Simple::Warmth,
            Simple::Snap,
            Simple::Retro,
        ],
    ),
    (
        Text("Dans le temps", "Over time"),
        &[Simple::Start, Simple::Length, Simple::Hold, Simple::End],
    ),
    (
        Text("Ampleur", "Space"),
        &[
            Simple::Volume,
            Simple::Pitch,
            Simple::Bass,
            Simple::Breath,
            Simple::Thickness,
            Simple::Width,
        ],
    ),
    (
        Text("Mouvement", "Movement"),
        &[Simple::Vibrato, Simple::Movement, Simple::Drop],
    ),
];

const PITCH: Param = Param::Global(GlobalParam::Pitch);
const BITS: Param = Param::Global(GlobalParam::Bits);
/// Étendue, en demi-tons, du réglage simple de hauteur.
const PITCH_SPAN: f32 = 24.0;
/// Écart des voix superposées, en centièmes de demi-ton.
const SPREAD: (f32, f32) = (4.0, 26.0);

fn envelope(param: EnvelopeParam) -> Param {
    Param::Envelope(0, param)
}

/// Part de la course d'un réglage pour un écart dans son unité.
fn share(param: Param, change: f32) -> f32 {
    let spec = param.spec();
    change / (spec.max - spec.min)
}

/// Filtre qui retient les aigus.
fn low_filter(sound: &SoundSettings) -> Option<u8> {
    let find = |wanted: &[FilterKind]| sound.filters.iter().position(|k| wanted.contains(k));
    find(&[FilterKind::Low12, FilterKind::Low24])
        .or_else(|| find(&[FilterKind::Band]))
        .map(|rank| rank as u8)
}

/// Le même, posé grand ouvert s'il manque.
fn need_low_filter(sound: &mut SoundSettings) -> Option<u8> {
    low_filter(sound).or_else(|| {
        let free = sound.filters.iter().position(|k| *k == FilterKind::Off)?;
        sound.filters[free] = FilterKind::Low12;
        let rank = free as u8;
        for param in FilterParam::ALL {
            let param = Param::Filter(rank, *param);
            sound.set(param, param.spec().default);
        }
        Some(rank)
    })
}

/// Sources dont les voix se superposent, ou la première qui le peut.
fn wide_sources(sound: &SoundSettings) -> Vec<u8> {
    let can = |rank: &u8| {
        use SourceKind::{Fm, Table, Wave};
        let kind = sound.sources[usize::from(*rank)];
        matches!(kind, Wave(_) | Table { .. } | Fm { .. })
    };
    let all: Vec<u8> = (0..SOURCES as u8).filter(can).collect();
    let voices = |rank: u8| sound.get(Param::Source(rank, SourceParam::Voices));
    let several: Vec<u8> = all.iter().copied().filter(|r| voices(*r) >= 1.5).collect();
    if several.is_empty() {
        all.into_iter().take(1).collect()
    } else {
        several
    }
}

/// Rang de la liaison directe d'un mouvement de ce genre vers ce réglage.
fn direct(sound: &SoundSettings, to: Param, from: impl Fn(Motion) -> bool) -> Option<usize> {
    let mut links = sound.links.iter();
    links.position(|link| link.to == to && link.via.is_none() && from(link.from))
}

fn is_lfo(motion: Motion) -> bool {
    matches!(motion, Motion::Lfo(_))
}

/// Une enveloppe autre que celle du volume.
fn is_envelope(motion: Motion) -> bool {
    matches!(motion, Motion::Envelope(rank) if rank > 0)
}

fn free_lfo(sound: &SoundSettings) -> Option<u8> {
    (0..LFOS as u8).find(|rank| !is_used(sound, Motion::Lfo(*rank)))
}

fn free_envelope(sound: &SoundSettings) -> Option<u8> {
    (1..ENVELOPES as u8).find(|rank| !is_used(sound, Motion::Envelope(*rank)))
}

/// Règle la liaison, en gardant son sens ; la crée avec `make` si elle manque.
fn set_link(
    sound: &mut SoundSettings,
    to: Param,
    from: fn(Motion) -> bool,
    amount: f32,
    make: impl FnOnce(&mut SoundSettings) -> Option<Motion>,
) {
    if let Some(rank) = direct(sound, to, from) {
        let link = &mut sound.links[rank];
        link.amount = amount.copysign(link.amount);
    } else if sound.links.len() < MAX_LINKS
        && let Some(from) = make(sound)
    {
        sound.links.push(Link {
            from,
            via: None,
            to,
            amount,
        });
    }
}

/// Oscillation inutilisée, à cette vitesse.
fn new_lfo(sound: &mut SoundSettings, hertz: f32) -> Option<Motion> {
    let rank = free_lfo(sound)?;
    sound.lfos[usize::from(rank)] = LfoSettings::default();
    for param in LfoParam::ALL {
        let param = Param::Lfo(rank, *param);
        sound.set(param, param.spec().default);
    }
    sound.set(Param::Lfo(rank, LfoParam::Rate), hertz);
    Some(Motion::Lfo(rank))
}

/// Enveloppe inutilisée, qui retombe en `decay` millisecondes.
fn new_envelope(sound: &mut SoundSettings, decay: f32) -> Option<Motion> {
    let rank = free_envelope(sound)?;
    for param in EnvelopeParam::ALL {
        let param = Param::Envelope(rank, *param);
        sound.set(param, param.spec().default);
    }
    sound.set(Param::Envelope(rank, EnvelopeParam::Attack), 0.0);
    sound.set(Param::Envelope(rank, EnvelopeParam::Decay), decay);
    sound.set(Param::Envelope(rank, EnvelopeParam::Sustain), 0.0);
    Some(Motion::Envelope(rank))
}

impl Simple {
    pub fn name(self) -> &'static str {
        match self {
            Self::Brightness => tr!("Brillance", "Brightness"),
            Self::Bite => tr!("Mordant", "Bite"),
            Self::Warmth => tr!("Chaleur", "Warmth"),
            Self::Snap => tr!("Claquant", "Snap"),
            Self::Retro => tr!("Rétro", "Retro"),
            Self::Start => tr!("Démarrage", "Start"),
            Self::Length => tr!("Durée", "Length"),
            Self::Hold => tr!("Tenue", "Sustain"),
            Self::End => tr!("Fin", "End"),
            Self::Volume => "Volume",
            Self::Pitch => tr!("Hauteur", "Pitch"),
            Self::Bass => tr!("Grave", "Low end"),
            Self::Breath => tr!("Souffle", "Breath"),
            Self::Thickness => tr!("Épaisseur", "Thickness"),
            Self::Width => tr!("Largeur", "Width"),
            Self::Vibrato => "Vibrato",
            Self::Movement => tr!("Mouvement", "Movement"),
            Self::Drop => tr!("Chute", "Drop"),
        }
    }

    /// Ce que donnent les deux bouts.
    pub fn ends(self) -> [&'static str; 2] {
        match self {
            Self::Brightness => [tr!("sombre", "dark"), tr!("brillant", "bright")],
            Self::Bite => [tr!("lisse", "smooth"), tr!("piquant", "sharp")],
            Self::Warmth => [tr!("pur", "clean"), tr!("saturé", "driven")],
            Self::Snap => [tr!("égal", "even"), tr!("qui claque", "snappy")],
            Self::Retro => [
                tr!("moderne", "modern"),
                tr!("vieille console", "old console"),
            ],
            Self::Start => [tr!("net", "immediate"), tr!("progressif", "gradual")],
            Self::Length => [tr!("bref", "short"), "long"],
            Self::Hold => [tr!("s'éteint", "dies away"), tr!("tient", "holds")],
            Self::End => [tr!("coupée", "cut off"), tr!("traînante", "trailing")],
            Self::Volume => [tr!("faible", "quiet"), tr!("fort", "loud")],
            Self::Pitch => [tr!("plus bas", "lower"), tr!("plus haut", "higher")],
            Self::Bass => [tr!("léger", "light"), tr!("profond", "deep")],
            Self::Breath => [tr!("sans", "none"), tr!("beaucoup", "a lot")],
            Self::Thickness => [tr!("seul", "solo"), "ensemble"],
            Self::Width => [
                tr!("au centre", "centred"),
                tr!("tout autour", "all around"),
            ],
            Self::Vibrato => [tr!("sans", "none"), tr!("ample", "wide")],
            Self::Movement => [tr!("immobile", "still"), tr!("agité", "restless")],
            Self::Drop => [tr!("droite", "straight"), tr!("plongeante", "plunging")],
        }
    }

    /// Réglage du moteur auquel il touche d'abord, s'il a un sens pour ce son.
    pub fn target(self, sound: &SoundSettings) -> Option<Param> {
        let free = || sound.filters.iter().position(|k| *k == FilterKind::Off);
        let place = low_filter(sound).or_else(|| Some(free()? as u8));
        let filter = |param| Some(Param::Filter(place?, param));
        let filtered = low_filter(sound).is_some();
        let envelope = |param| Some(envelope(param));
        let whole = sound.one_shot[0];
        match self {
            Self::Brightness => filter(FilterParam::Cutoff),
            Self::Bite => filter(FilterParam::Resonance).filter(|_| filtered),
            Self::Warmth => filter(FilterParam::Drive),
            Self::Snap => filter(FilterParam::Cutoff).filter(|_| filtered),
            Self::Retro => Some(BITS),
            Self::Start => envelope(EnvelopeParam::Attack),
            Self::Length => envelope(EnvelopeParam::Decay),
            Self::Hold => envelope(EnvelopeParam::Sustain).filter(|_| !whole),
            Self::End => envelope(EnvelopeParam::Release).filter(|_| !whole),
            Self::Volume => Some(Param::Global(GlobalParam::Level)),
            Self::Pitch | Self::Vibrato => Some(PITCH),
            Self::Bass => Some(Param::Global(GlobalParam::Sub)),
            Self::Breath => Some(Param::Global(GlobalParam::Breath)),
            Self::Thickness => {
                let rank = *wide_sources(sound).first()?;
                Some(Param::Source(rank, SourceParam::Spread))
            }
            Self::Width => {
                let rank = *wide_sources(sound).first()?;
                let voices = sound.get(Param::Source(rank, SourceParam::Voices));
                (voices >= 1.5).then_some(Param::Source(rank, SourceParam::Width))
            }
            Self::Movement => {
                let moving = |to: &Param| direct(sound, *to, is_lfo).is_some();
                let mut tables = (0..SOURCES as u8).filter(|rank| {
                    let kind = sound.sources[usize::from(*rank)];
                    matches!(kind, SourceKind::Table { .. })
                });
                let table = tables.next();
                let table = table.map(|rank| Param::Source(rank, SourceParam::Position));
                let cutoff = filter(FilterParam::Cutoff);
                table
                    .filter(moving)
                    .or(cutoff.filter(moving))
                    .or(table)
                    .or(cutoff)
            }
            Self::Drop => {
                let present = direct(sound, PITCH, is_envelope).is_some();
                (whole || present).then_some(PITCH)
            }
        }
    }

    /// De 0 à 1 ; `None` : sans objet pour ce son.
    pub fn get(self, sound: &SoundSettings) -> Option<f32> {
        let target = self.target(sound)?;
        let value = sound.get(target);
        let course = |low: f32, high: f32| ((value - low) / (high - low)).clamp(0.0, 1.0);
        let link = |from: fn(Motion) -> bool| {
            let rank = direct(sound, target, from);
            rank.map_or(0.0, |rank| sound.links[rank].amount.abs())
        };
        let filtered = low_filter(sound).is_some();
        Some(match self {
            Self::Brightness if !filtered => 1.0,
            Self::Warmth if !filtered => 0.0,
            Self::Brightness | Self::Bite | Self::Warmth | Self::Hold => {
                target.spec().course(value)
            }
            Self::Bass | Self::Breath | Self::Width => value,
            Self::Snap => (link(is_envelope) / 0.6).min(1.0),
            Self::Retro => course(16.0, 3.0),
            Self::Start | Self::End | Self::Length => (value / self.longest()).cbrt().min(1.0),
            Self::Volume => (value / 2.0).sqrt().min(1.0),
            Self::Pitch => course(-PITCH_SPAN, PITCH_SPAN),
            Self::Thickness => {
                let Param::Source(rank, _) = target else {
                    return None;
                };
                let voices = sound.get(Param::Source(rank, SourceParam::Voices));
                if voices < 1.5 {
                    0.0
                } else {
                    // Une épaisseur nulle voudrait dire une seule voix.
                    course(SPREAD.0, SPREAD.0 + SPREAD.1).max(0.01)
                }
            }
            Self::Vibrato => (link(is_lfo) / share(PITCH, 1.0)).sqrt().min(1.0),
            Self::Movement => (link(is_lfo) / 0.35).min(1.0),
            Self::Drop => (link(is_envelope) / share(PITCH, 48.0)).min(1.0),
        })
    }

    /// Durée au bout de la course, en millisecondes.
    fn longest(self) -> f32 {
        match self {
            Self::Start => 5_000.0,
            _ => 8_000.0,
        }
    }

    pub fn set(self, sound: &mut SoundSettings, course: f32) {
        let course = course.clamp(0.0, 1.0);
        if matches!(self, Self::Brightness | Self::Warmth) && need_low_filter(sound).is_none() {
            return;
        }
        let Some(target) = self.target(sound) else {
            return;
        };
        let spec = target.spec();
        match self {
            Self::Brightness | Self::Bite | Self::Warmth | Self::Hold => {
                sound.set(target, spec.value(course));
            }
            Self::Bass | Self::Breath => sound.set(target, course),
            Self::Snap => set_link(sound, target, is_envelope, course * 0.6, |sound| {
                new_envelope(sound, 220.0)
            }),
            Self::Retro => sound.set(target, 16.0 - 13.0 * course),
            Self::Start | Self::End | Self::Length => {
                sound.set(target, self.longest() * course.powi(3));
            }
            Self::Volume => sound.set(target, 2.0 * course * course),
            Self::Pitch => {
                let semitones = PITCH_SPAN * (2.0 * course - 1.0);
                sound.set(target, semitones.round());
            }
            Self::Thickness => {
                for rank in wide_sources(sound) {
                    let voices = 1.0 + (6.0 * course).ceil();
                    sound.set(Param::Source(rank, SourceParam::Voices), voices);
                    let spread = SPREAD.0 + SPREAD.1 * course;
                    sound.set(Param::Source(rank, SourceParam::Spread), spread);
                }
            }
            Self::Width => {
                for rank in wide_sources(sound) {
                    sound.set(Param::Source(rank, SourceParam::Width), course);
                }
            }
            Self::Vibrato => {
                let amount = share(PITCH, 1.0) * course * course;
                set_link(sound, target, is_lfo, amount, |sound| new_lfo(sound, 5.2));
            }
            Self::Movement => {
                if matches!(target, Param::Filter(..)) && need_low_filter(sound).is_none() {
                    return;
                }
                set_link(sound, target, is_lfo, course * 0.35, |sound| {
                    new_lfo(sound, 0.4)
                });
            }
            Self::Drop => {
                let amount = share(PITCH, 48.0) * course;
                set_link(sound, target, is_envelope, amount, |sound| {
                    new_envelope(sound, 70.0)
                });
            }
        }
    }

    /// Valeur écrite, dans l'unité que l'oreille comprend.
    pub fn text(self, sound: &SoundSettings) -> String {
        let Some((target, course)) = self.target(sound).zip(self.get(sound)) else {
            return String::new();
        };
        match self {
            Self::Start | Self::End | Self::Length | Self::Pitch => text(target, sound.get(target)),
            _ => format!("{:.0}{}", course * 100.0, percent_sign()),
        }
    }
}

/// Origine d'une couche du mélange : l'une des sources du premier son, du second, ou les
/// deux quand elles se ressemblent.
#[derive(Clone, Copy)]
struct Layer {
    ranks: [Option<usize>; 2],
    weight: f32,
}

/// Deux sources assez semblables pour glisser de l'une à l'autre.
fn alike(a: &SoundSettings, b: &SoundSettings, ranks: [usize; 2]) -> bool {
    let (first, second) = (a.sources[ranks[0]], b.sources[ranks[1]]);
    let same_waves = match first {
        SourceKind::Table { table, .. } => match table {
            TableKind::Drawn => a.drawn == b.drawn,
            TableKind::Imported => a.imported == b.imported,
            _ => true,
        },
        SourceKind::Sample { .. } => false,
        _ => true,
    };
    first == second && first != SourceKind::Off && same_waves
}

fn between(param: Param, a: f32, b: f32, part: f32) -> f32 {
    if a == b {
        return a;
    }
    let spec = param.spec();
    let (a, b) = (spec.course(a), spec.course(b));
    spec.value(a + (b - a) * part)
}

/// Course qui rend un filtre sans effet ; `None` s'il en a toujours un.
fn neutral(kind: FilterKind) -> Option<f32> {
    match kind {
        FilterKind::Low12 | FilterKind::Low24 => Some(20_000.0),
        FilterKind::High12 | FilterKind::High24 => Some(20.0),
        FilterKind::Off | FilterKind::Band | FilterKind::Notch => None,
    }
}

/// Son entre deux autres : `part` à 0 est le premier, à 1 le second.
pub fn blend(a: &SoundSlot, b: &SoundSlot, part: f32) -> SoundSlot {
    if part <= 0.0 {
        return a.clone();
    }
    if part >= 1.0 {
        return b.clone();
    }
    let slots = [a, b];
    let sounds = [&a.settings, &b.settings];
    // Poids d'une chose présente d'un seul côté.
    let weights = [1.0 - part, part];
    let main = usize::from(part > 0.5);
    let mut layers = Vec::new();
    let mut taken = [false; SOURCES];
    for rank in 0..SOURCES {
        if sounds[0].sources[rank] == SourceKind::Off {
            continue;
        }
        let twin = (0..SOURCES)
            .find(|other| !taken[*other] && alike(sounds[0], sounds[1], [rank, *other]));
        if let Some(twin) = twin {
            taken[twin] = true;
        }
        layers.push([Some(rank), twin]);
    }
    let alone = (0..SOURCES).filter(|r| !taken[*r] && sounds[1].sources[*r] != SourceKind::Off);
    layers.extend(alone.map(|rank| [None, Some(rank)]));
    // Trois couches au plus : les plus présentes.
    let mut layers: Vec<Layer> = layers
        .into_iter()
        .map(|ranks| {
            let level = |side: usize| {
                let rank = ranks[side]? as u8;
                Some(sounds[side].get(Param::Source(rank, SourceParam::Level)))
            };
            // À puissance égale, le mélange ne creuse pas au milieu.
            let weight = match (level(0), level(1)) {
                (Some(a), Some(b)) => a + (b - a) * part,
                (Some(a), None) => a * weights[0].sqrt(),
                (None, Some(b)) => b * weights[1].sqrt(),
                (None, None) => 0.0,
            };
            Layer { ranks, weight }
        })
        .collect();
    layers.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    layers.truncate(SOURCES);

    let dominant = sounds[main];
    let mut sound = SoundSettings {
        parallel: dominant.parallel,
        one_shot: dominant.one_shot,
        play: dominant.play,
        ..Default::default()
    };
    let mut files: [Option<std::path::PathBuf>; SOURCES] = Default::default();
    // Les ondes dessinées et tirées d'un fichier n'ont qu'une place par son.
    let mut drawn = Vec::new();
    let mut imported = Vec::new();
    for (rank, layer) in layers.iter().enumerate() {
        let side = usize::from(layer.ranks[0].is_none() || (layer.ranks[1].is_some() && main == 1));
        let Some(source) = layer.ranks[side] else {
            continue;
        };
        let mut kind = sounds[side].sources[source];
        if let SourceKind::Table { table, warp } = &mut kind {
            let (own, place) = match table {
                TableKind::Drawn => (sounds[side].drawn.len(), &mut drawn),
                TableKind::Imported => (sounds[side].imported.len(), &mut imported),
                _ => (0, &mut Vec::new()),
            };
            match place.first() {
                None if own > 0 => place.push(side),
                Some(other) if *other != side => {
                    // La place est prise par l'autre son : au plus proche.
                    (*table, *warp) = (TableKind::Analog, *warp);
                }
                _ => {}
            }
        }
        sound.sources[rank] = kind;
        files[rank].clone_from(&slots[side].files[source]);
        for param in SourceParam::ALL {
            let of = |side: usize| {
                let source = layer.ranks[side]? as u8;
                Some(sounds[side].get(Param::Source(source, *param)))
            };
            let to = Param::Source(rank as u8, *param);
            let value = match (*param, of(0), of(1)) {
                (SourceParam::Level, ..) => layer.weight,
                (_, Some(a), Some(b)) => between(to, a, b, part),
                (_, Some(value), None) | (_, None, Some(value)) => value,
                (_, None, None) => continue,
            };
            sound.set(to, value);
        }
    }
    if let Some(side) = drawn.first() {
        sound.drawn.clone_from(&sounds[*side].drawn);
    }
    if let Some(side) = imported.first() {
        sound.imported.clone_from(&sounds[*side].imported);
    }

    // Un filtre présent d'un seul côté se ferme peu à peu.
    let mut kept_filters = [[true; FILTERS]; 2];
    for rank in 0..FILTERS {
        let kinds = [sounds[0].filters[rank], sounds[1].filters[rank]];
        let param = |param| Param::Filter(rank as u8, param);
        let alone = match kinds {
            [FilterKind::Off, FilterKind::Off] => continue,
            [FilterKind::Off, kind] => neutral(kind).map(|cutoff| (1, cutoff)),
            [kind, FilterKind::Off] => neutral(kind).map(|cutoff| (0, cutoff)),
            _ => None,
        };
        if let Some((side, open)) = alone {
            sound.filters[rank] = kinds[side];
            for each in FilterParam::ALL {
                let to = param(*each);
                let rest = match each {
                    FilterParam::Cutoff => open,
                    _ => to.spec().default,
                };
                let value = sounds[side].get(to);
                sound.set(to, between(to, rest, value, weights[side]));
            }
            continue;
        }
        sound.filters[rank] = kinds[main];
        let same = kinds[0] == kinds[1];
        kept_filters[1 - main][rank] = same;
        for each in FilterParam::ALL {
            let to = param(*each);
            let [a, b] = sounds.map(|sound| sound.get(to));
            let value = if same {
                between(to, a, b, part)
            } else {
                [a, b][main]
            };
            sound.set(to, value);
        }
    }

    // Un mouvement qui ne sert qu'à l'un garde ses réglages ; à l'un et l'autre, il glisse.
    let mut shared = |motion: Motion, params: &mut dyn Iterator<Item = Param>| {
        let used = sounds.map(|sound| is_used(sound, motion));
        for to in params {
            let [a, b] = sounds.map(|sound| sound.get(to));
            let value = match used {
                [true, false] => a,
                [false, true] => b,
                _ => between(to, a, b, part),
            };
            sound.set(to, value);
        }
        match used {
            [true, false] => 0,
            [false, true] => 1,
            _ => main,
        }
    };
    for rank in 0..ENVELOPES as u8 {
        let mut params = EnvelopeParam::ALL.iter().map(|p| Param::Envelope(rank, *p));
        shared(Motion::Envelope(rank), &mut params);
    }
    let lfos: [usize; LFOS] = std::array::from_fn(|rank| {
        let rank = rank as u8;
        let mut params = LfoParam::ALL.iter().map(|p| Param::Lfo(rank, *p));
        shared(Motion::Lfo(rank), &mut params)
    });
    sound.lfos = std::array::from_fn(|rank| sounds[lfos[rank]].lfos[rank]);
    for param in GlobalParam::ALL {
        let to = Param::Global(*param);
        let [a, b] = sounds.map(|sound| sound.get(to));
        sound.set(to, between(to, a, b, part));
    }
    if sound.parallel {
        // L'équilibre n'a de sens que pour celui dont les filtres sont côte à côte.
        let to = Param::Global(GlobalParam::Balance);
        sound.set(to, dominant.get(to));
    }

    let mut links: Vec<Link> = Vec::new();
    for side in 0..2 {
        for link in &sounds[side].links {
            let mut link = *link;
            let mut scale = weights[side];
            match &mut link.to {
                Param::Source(rank, _) => {
                    let source = Some(usize::from(*rank));
                    let layer = layers.iter().position(|layer| layer.ranks[side] == source);
                    let Some(layer) = layer else {
                        continue;
                    };
                    *rank = layer as u8;
                    if layers[layer].ranks[1 - side].is_none() {
                        // La couche s'efface déjà d'elle-même.
                        scale = 1.0;
                    }
                }
                Param::Filter(rank, _) if !kept_filters[side][usize::from(*rank)] => continue,
                _ => {}
            }
            link.amount *= scale;
            let twin = links
                .iter_mut()
                .find(|known| (known.from, known.via, known.to) == (link.from, link.via, link.to));
            match twin {
                Some(twin) => twin.amount += link.amount,
                None => links.push(link),
            }
        }
    }
    links.sort_by(|a, b| b.amount.abs().total_cmp(&a.amount.abs()));
    links.truncate(MAX_LINKS);
    sound.links = links;

    let dominant = slots[main];
    SoundSlot {
        name: dominant.name.clone(),
        settings: sound.sanitized(),
        files,
    }
}

/// Effets entre ceux de deux sons.
pub fn blend_effects(a: &Dress, b: &Dress, part: f32) -> Dress {
    let main = if part > 0.5 { b } else { a };
    let mut dress = *main;
    let mix = |on: [bool; 2], mixes: [f32; 2]| {
        let of = |side: usize| if on[side] { mixes[side] } else { 0.0 };
        of(0) + (of(1) - of(0)) * part
    };
    macro_rules! fade {
        ($effect:ident) => {
            let (first, second) = (&a.$effect, &b.$effect);
            if !main.$effect.enabled {
                dress.$effect = if first.enabled { *first } else { *second };
            }
            dress.$effect.mix = mix([first.enabled, second.enabled], [first.mix, second.mix]);
            dress.$effect.enabled = (first.enabled || second.enabled) && dress.$effect.mix > 0.0;
        };
    }
    fade!(chorus);
    fade!(echo);
    fade!(reverb);
    dress
}

/// Suite de nombres au hasard, la même pour une même graine.
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((bits ^ (bits >> 31)) >> 40) as f32 / 16_777_216.0
    }

    /// Entre -1 et 1, le plus souvent près de zéro.
    fn change(&mut self) -> f32 {
        self.next() + self.next() - 1.0
    }

    fn happens(&mut self, chance: f32) -> bool {
        self.next() < chance
    }

    fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        let rank = (self.next() * choices.len() as f32) as usize;
        choices[rank.min(choices.len() - 1)]
    }
}

/// Variation au hasard d'un son. `dose` de 0, le même, à 1, méconnaissable. Il reste
/// juste, et garde son volume d'ensemble.
pub fn surprise(base: &SoundSettings, dose: f32, seed: u64) -> SoundSettings {
    let dose = dose.clamp(0.0, 1.0);
    let mut sound = base.clone();
    if dose == 0.0 {
        return sound;
    }
    let mut dice = Dice(seed);
    // Les genres d'abord : ils décident des réglages qui comptent.
    for rank in 0..SOURCES {
        let changes = dice.happens(0.45 * dose);
        match &mut sound.sources[rank] {
            SourceKind::Wave(shape) if changes => *shape = dice.pick(&SHAPES).0,
            SourceKind::Table { table, .. } if changes => {
                // Ni la table dessinée, ni celle d'un fichier : elles peuvent être vides.
                *table = dice.pick(&TABLES[..TABLES.len() - 2]).0;
            }
            SourceKind::Fm { algorithm } if changes => {
                *algorithm = dice.pick(&[0, 1, 2, 3, 4, 5, 6, 7]);
            }
            _ => {}
        }
        if rank > 0 && sound.sources[rank] == SourceKind::Off && dice.happens(0.35 * dose) {
            let family = dice.pick(&[Family::Wave, Family::Table, Family::Fm, Family::Noise]);
            sound.sources[rank] = family.kind();
            for param in SourceParam::ALL {
                let param = Param::Source(rank as u8, *param);
                sound.set(param, param.spec().default);
            }
            let level = if family == Family::Noise { 0.1 } else { 0.4 };
            sound.set(Param::Source(rank as u8, SourceParam::Level), level);
        }
    }
    let tuned = [0.0, 0.0, 12.0, -12.0, 7.0];
    for param in useful(&sound) {
        let spec = param.spec();
        let value = sound.get(param);
        // Poids du hasard ; zéro : ce réglage reste.
        let weight = match param {
            Param::Source(rank, source) => {
                match source {
                    SourceParam::Pitch if rank > 0 && dice.happens(0.4 * dose) => {
                        let shift = value.rem_euclid(1.0) + dice.pick(&tuned);
                        sound.set(param, shift);
                        continue;
                    }
                    SourceParam::Fine => {
                        sound.set(param, value + 12.0 * dose * dice.change());
                        continue;
                    }
                    // Des rapports entiers, ou presque, restent justes.
                    SourceParam::Ratio1
                    | SourceParam::Ratio2
                    | SourceParam::Ratio3
                    | SourceParam::Ratio4
                    | SourceParam::FmRatio => {
                        if dice.happens(0.4 * dose) {
                            let ratio = dice.pick(&[0.5, 1.0, 1.0, 2.0, 2.0, 3.0, 4.0, 5.0, 7.0]);
                            sound.set(param, ratio);
                        }
                        continue;
                    }
                    SourceParam::Pitch | SourceParam::Start | SourceParam::Speed => 0.0,
                    SourceParam::Level | SourceParam::Pan | SourceParam::Spread => 0.25,
                    _ => 0.5,
                }
            }
            Param::Filter(_, FilterParam::Resonance) => 0.35,
            Param::Filter(..) => 0.3,
            // Une attaque trop longue ferait disparaître une note brève.
            Param::Envelope(0, EnvelopeParam::Attack) => 0.12,
            Param::Envelope(0, EnvelopeParam::Delay | EnvelopeParam::Hold) => 0.0,
            Param::Envelope(_, EnvelopeParam::Delay) | Param::Lfo(_, LfoParam::Delay) => 0.0,
            Param::Envelope(..) => 0.2,
            Param::Lfo(..) => 0.35,
            Param::Global(GlobalParam::Bits) => 0.0,
            Param::Global(GlobalParam::Sub) => 0.3,
            Param::Global(GlobalParam::Balance) => 0.4,
            Param::Global(_) => 0.0,
        };
        let course = spec.course(value) + weight * dose * dice.change();
        sound.set(param, spec.value(course));
    }
    for link in &mut sound.links {
        // Une hauteur déplacée au hasard sonnerait faux.
        let steady = matches!(
            link.to,
            Param::Global(GlobalParam::Pitch) | Param::Source(_, SourceParam::Pitch)
        );
        if !steady {
            link.amount += 0.35 * dose * dice.change();
        }
    }
    if dice.happens(0.7 * dose) {
        let place = if dice.happens(0.5) {
            Simple::Movement
        } else {
            Simple::Snap
        };
        if place.get(&sound) == Some(0.0) {
            place.set(&mut sound, 0.3 + 0.5 * dice.next());
            if place == Simple::Movement {
                let rank = sound.links.last().map(|link| link.from);
                if let Some(Motion::Lfo(rank)) = rank {
                    let lfo = &mut sound.lfos[usize::from(rank)];
                    let shapes = [LfoShape::Sine, LfoShape::Triangle, LfoShape::Drift];
                    lfo.shape = dice.pick(&shapes);
                    if dice.happens(0.5) {
                        lfo.beats = Some(dice.pick(&[0.5, 1.0, 2.0, 4.0]));
                    }
                }
            }
        }
    }
    // Quelque chose doit toujours s'entendre.
    let loudest = |sound: &SoundSettings| {
        (0..SOURCES as u8)
            .filter(|rank| sound.sources[usize::from(*rank)] != SourceKind::Off)
            .map(|rank| sound.get(Param::Source(rank, SourceParam::Level)))
            .fold(0.0, f32::max)
    };
    let (before, after) = (loudest(base), loudest(&sound));
    if after > 0.0 && before > 0.0 {
        for rank in 0..SOURCES as u8 {
            let level = Param::Source(rank, SourceParam::Level);
            sound.set(level, sound.get(level) * before / after);
        }
    }
    sound.sanitized()
}

pub type Clips = [Option<Arc<AudioClip>>; SOURCES];

/// Moyenne du passage le plus fort d'une note assez longue pour que ce son s'entende.
fn loudness(sound: &SoundSettings, clips: &Clips, pitch: u8) -> f32 {
    const RATE: u32 = 24_000;
    let mut sound = sound.clone();
    // L'extinction ne change pas le passage le plus fort.
    sound.set(envelope(EnvelopeParam::Release), 0.0);
    let attack = sound.get(envelope(EnvelopeParam::Attack));
    let held = (0.3 + attack / 1_000.0).min(2.0);
    let note = Note {
        start: 0,
        length: u64::from(RATE) * (held * 1_000.0) as u64 / 1_000,
        pitch,
        velocity: 0.8,
    };
    let [left, right] = play_note(&sound, clips.clone(), note, RATE);
    let part = RATE as usize / 10;
    let power = left.chunks(part).zip(right.chunks(part)).map(|(l, r)| {
        let sum: f32 = l.iter().chain(r).map(|sample| sample * sample).sum();
        sum / (2 * part) as f32
    });
    power.fold(0.0, f32::max).sqrt()
}

/// Variation d'un son, aussi forte que lui.
pub fn variation(base: &SoundSettings, clips: &Clips, dose: f32, seed: u64) -> SoundSettings {
    const PITCH: u8 = 52;
    /// Écart de volume, dans un sens ou l'autre, qu'on laisse passer.
    const GAP: f32 = 1.6;
    let wanted = loudness(base, clips, PITCH);
    if wanted < 1.0e-4 {
        // Un son muet n'apprend rien : ses fichiers se chargent encore, par exemple.
        return surprise(base, dose, seed);
    }
    let level = Param::Global(GlobalParam::Level);
    let mut dose = dose;
    for _ in 0..4 {
        let mut sound = surprise(base, dose, seed);
        let found = loudness(&sound, clips, PITCH).max(1.0e-6);
        let before = sound.get(level).max(1.0e-6);
        sound.set(level, before * wanted / found);
        let heard = found * sound.get(level) / before;
        if (1.0 / GAP..=GAP).contains(&(heard / wanted)) {
            return sound;
        }
        // Trop loin pour que le volume suffise : un peu plus près.
        dose *= 0.6;
    }
    base.clone()
}

/// Effets seuls d'un son, sur une tranche par ailleurs vierge.
pub fn only_effects(dress: &Dress) -> EffectSettings {
    let mut effects = EffectSettings::default();
    dress.apply(&mut effects);
    effects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sounds::bank;

    fn all() -> impl Iterator<Item = Simple> {
        SIMPLE.iter().flat_map(|(_, controls)| *controls).copied()
    }

    #[test]
    fn a_simple_control_shows_what_was_set() {
        for preset in bank() {
            for simple in all() {
                for course in [0.0, 0.1, 0.5, 0.93, 1.0] {
                    let mut sound = preset.settings.clone();
                    let Some(before) = simple.get(&sound) else {
                        simple.set(&mut sound, course);
                        assert_eq!(sound, preset.settings, "{}", simple.name());
                        continue;
                    };
                    assert!((0.0..=1.0).contains(&before));
                    assert!(!simple.text(&sound).is_empty());
                    simple.set(&mut sound, course);
                    // Un son qui n'a plus un mouvement libre garde le sien.
                    let full = sound.links.len() == preset.settings.links.len();
                    let Some(shown) = simple.get(&sound) else {
                        panic!("{} : {} disparaît", preset.name, simple.name());
                    };
                    let near = if simple == Simple::Pitch {
                        0.011
                    } else {
                        0.0101
                    };
                    let same = (shown - course).abs() < near;
                    assert!(same || full, "{} {}", preset.name, simple.name());
                    assert_eq!(sound, sound.clone().sanitized());
                }
            }
        }
    }

    #[test]
    fn a_beginner_can_shape_a_bass_a_pad_and_a_kick() {
        let of = |name: &str| {
            let mut sounds = bank().iter();
            sounds.find(|s| s.name == name).unwrap().settings.clone()
        };
        let clips = Clips::default;
        for (name, controls) in [
            (
                "Basse à façonner",
                vec![Simple::Brightness, Simple::Warmth, Simple::Snap],
            ),
            (
                "Nappe à façonner",
                vec![Simple::Thickness, Simple::Start, Simple::Movement],
            ),
            (
                "Kick à façonner",
                vec![Simple::Length, Simple::Drop, Simple::Warmth],
            ),
        ] {
            let sound = of(name);
            for simple in controls {
                let mut heard = Vec::new();
                for course in [0.15, 0.85] {
                    let mut sound = sound.clone();
                    simple.set(&mut sound, course);
                    let note = Note {
                        start: 0,
                        length: 24_000,
                        pitch: 45,
                        velocity: 0.8,
                    };
                    let [left, _] = play_note(&sound, clips(), note, 48_000);
                    assert!(
                        left.iter().any(|s| s.abs() > 0.02),
                        "{name} {}",
                        simple.name()
                    );
                    heard.push(left);
                }
                assert_ne!(heard[0], heard[1], "{name} : {}", simple.name());
            }
        }
    }

    #[test]
    fn a_blend_goes_from_one_to_the_other() {
        let slots: Vec<SoundSlot> = bank().iter().map(|preset| preset.slot()).collect();
        for (a, b) in slots.iter().step_by(3).zip(slots.iter().rev().step_by(5)) {
            assert!(blend(a, b, 0.0) == *a && blend(a, b, 1.0) == *b);
            for part in [0.02, 0.5, 0.98] {
                let mixed = blend(a, b, part).settings;
                assert_eq!(mixed, mixed.clone().sanitized());
                assert!(mixed.sources.iter().any(|s| *s != SourceKind::Off));
                assert!(mixed.links.len() <= MAX_LINKS);
            }
            // Un son mélangé à lui-même ne change pas, à l'ordre près.
            let same = blend(a, a, 0.5);
            let level = |s: &SoundSettings| s.get(Param::Global(GlobalParam::Level));
            assert_eq!(level(&same.settings), level(&a.settings), "{}", a.name);
            assert_eq!(same.settings.filters, a.settings.filters);
            assert_eq!(same.settings.lfos, a.settings.lfos);
        }
    }

    #[test]
    fn near_an_end_a_blend_sounds_like_that_end() {
        let find = |name: &str| bank().iter().find(|s| s.name == name).unwrap().slot();
        let (bass, pad) = (find("Basse Moog"), find("Nappe polaire"));
        for (part, end) in [(0.03, &bass), (0.97, &pad)] {
            let mixed = blend(&bass, &pad, part).settings;
            let [mixed, end] = [&mixed, &end.settings].map(|s| loudness(s, &Clips::default(), 50));
            assert!(
                (mixed / end).log2().abs() < 0.8,
                "{part} : {mixed} pour {end}"
            );
        }
    }

    #[test]
    fn a_surprise_is_repeatable_audible_and_as_loud() {
        let clips = Clips::default();
        let sounds = bank().iter().step_by(11);
        for (seed, preset) in (1..).zip(sounds) {
            let base = &preset.settings;
            assert_eq!(surprise(base, 0.0, seed), *base);
            let same = surprise(base, 0.6, seed);
            assert_eq!(same, surprise(base, 0.6, seed));
            assert_ne!(same, surprise(base, 0.6, seed + 1_000));
            for dose in [0.15, 1.0] {
                let sound = variation(base, &clips, dose, seed);
                let before = loudness(base, &clips, 52);
                let after = loudness(&sound, &clips, 52);
                // En décibels ; le hasard des phases en déplace quelques-uns.
                let gap = 20.0 * (after / before).log10();
                assert!(gap.abs() < 6.0, "{} {dose} : {gap} dB", preset.name);
            }
        }
    }

    #[test]
    fn a_small_dose_stays_closer_than_a_large_one() {
        let base = &bank()[90].settings;
        let distance = |dose: f32| {
            let changed = (0..40).map(|seed| {
                let sound = surprise(base, dose, seed);
                let gap = |param: Param| {
                    let spec = param.spec();
                    (spec.course(sound.get(param)) - spec.course(base.get(param))).abs()
                };
                Param::all().map(gap).sum::<f32>()
            });
            changed.sum::<f32>()
        };
        assert!(distance(0.1) * 3.0 < distance(1.0));
    }

    #[test]
    fn effects_blend_without_a_jump() {
        let find = |reverb: bool| {
            let mut sounds = bank().iter();
            sounds.find(|s| s.effects.reverb.enabled == reverb).unwrap()
        };
        let (dry, wet) = (&find(false).effects, &find(true).effects);
        let half = blend_effects(dry, wet, 0.5);
        assert!(half.reverb.enabled);
        assert!((half.reverb.mix - wet.reverb.mix / 2.0).abs() < 1.0e-6);
        assert!(only_effects(&half).reverb.enabled);
    }
}
