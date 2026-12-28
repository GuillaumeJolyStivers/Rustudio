//! Moteur de sons : trois sources, deux filtres, quatre enveloppes, quatre oscillations
//! lentes, et des liaisons de tout mouvement vers tout réglage.
//!
//! [`Sound::new`] prépare tout hors du thread audio ; [`SoundPlayer`] porte la mémoire des
//! voix, installée seulement sur les pistes qui s'en servent.

mod extract;
mod player;
mod settings;
mod source;
mod table;
mod voice;

use std::sync::Arc;

use crate::clip::AudioClip;

pub use extract::{MAX_WAVES, WAVE_POINTS, extract_waves};
pub(crate) use player::Score;
pub use player::SoundPlayer;
pub use settings::{
    ENVELOPES, EnvelopeParam, FILTERS, FilterKind, FilterParam, GlobalParam, LFOS, LfoParam,
    LfoSettings, LfoShape, Link, MAX_LINKS, MAX_VOICES, Motion, OPERATORS, Param, Play, SOURCES,
    Scale, Shape, SoundSettings, SourceKind, SourceParam, Spec, Values,
};
pub use table::{TableKind, Warp};

use settings::specs;
use table::Table;

/// Ondes que joue une source, sur `points` points chacune : de quoi les dessiner. Vide si
/// elle ne répète pas une onde. Alloue et peut calculer la table.
pub fn picture(settings: &SoundSettings, rank: usize, points: usize) -> Vec<Vec<f32>> {
    let value = |param| settings.get(Param::Source(rank as u8, param));
    match settings.sources.get(rank) {
        Some(SourceKind::Wave(shape)) => {
            vec![table::shape_picture(
                *shape,
                value(SourceParam::PulseWidth),
                points,
            )]
        }
        Some(SourceKind::Table { table, warp }) => {
            let table = Table::new(*table, *warp, &settings.points(*table));
            table::picture(&table, value(SourceParam::Warp), points)
        }
        _ => Vec::new(),
    }
}

/// Liaison prête à calculer.
#[derive(Debug, Clone, Copy)]
struct Wire {
    from: usize,
    via: Option<usize>,
    /// Rang parmi les réglages déplacés.
    slot: usize,
    amount: f32,
}

/// Son prêt à jouer, immuable.
#[derive(Debug)]
pub struct Sound {
    settings: SoundSettings,
    tables: [Option<Arc<Table>>; SOURCES],
    clips: [Option<Arc<AudioClip>>; SOURCES],
    specs: &'static [Spec; Param::COUNT],
    /// Course de chaque réglage, de 0 à 1.
    courses: [f32; Param::COUNT],
    /// Réglages déplacés par une liaison, par rang.
    targets: Vec<usize>,
    slots: [Option<u8>; Param::COUNT],
    wires: Vec<Wire>,
    /// Mouvements dont une liaison se sert.
    used: [bool; Motion::COUNT],
}

impl Sound {
    /// `clips` : son enregistré de chaque source, entièrement en mémoire. Alloue et calcule
    /// les tables : jamais sur le thread audio.
    pub fn new(settings: SoundSettings, clips: [Option<Arc<AudioClip>>; SOURCES]) -> Self {
        let settings = settings.sanitized();
        let specs = specs();
        let tables = settings.sources.map(|source| match source {
            SourceKind::Wave(_) => Some(Table::shapes()),
            SourceKind::Table { table, warp } => {
                Some(Table::new(table, warp, &settings.points(table)))
            }
            _ => None,
        });
        let mut targets = Vec::new();
        let mut slots = [None; Param::COUNT];
        let mut used = [false; Motion::COUNT];
        let mut wires = Vec::new();
        for link in settings.links.iter().filter(|link| link.amount != 0.0) {
            let index = link.to.index();
            let slot = *slots[index].get_or_insert_with(|| {
                targets.push(index);
                (targets.len() - 1) as u8
            });
            used[link.from.index()] = true;
            if let Some(via) = link.via {
                used[via.index()] = true;
            }
            wires.push(Wire {
                from: link.from.index(),
                via: link.via.map(Motion::index),
                slot: usize::from(slot),
                amount: link.amount,
            });
        }
        let courses =
            std::array::from_fn(|index| specs[index].course(settings.values.at_index(index)));
        Self {
            settings,
            tables,
            clips,
            specs,
            courses,
            targets,
            slots,
            wires,
            used,
        }
    }

    #[inline]
    fn slot(&self, index: usize) -> Option<usize> {
        self.slots[index].map(usize::from)
    }

    fn kind(&self, rank: usize) -> SourceKind {
        self.settings.sources[rank]
    }

    fn table(&self, rank: usize) -> Option<&Table> {
        self.tables[rank].as_deref()
    }

    fn clip(&self, rank: usize) -> Option<&AudioClip> {
        self.clips[rank].as_deref()
    }

    fn uses(&self, motion: Motion) -> bool {
        self.used[motion.index()]
    }

    /// Vrai si l'on peut passer de l'un à l'autre en faisant glisser les réglages, sans
    /// couper le son.
    fn is_like(&self, other: &Self) -> bool {
        fn same<T>(a: &[Option<Arc<T>>], b: &[Option<Arc<T>>]) -> bool {
            a.iter().zip(b).all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            })
        }
        let (a, b) = (&self.settings, &other.settings);
        (a.sources, a.filters, a.parallel, a.play) == (b.sources, b.filters, b.parallel, b.play)
            && same(&self.tables, &other.tables)
            && same(&self.clips, &other.clips)
    }

    /// Plus longue durée d'une note après son relâchement, en secondes.
    /// `highest` : plus grande valeur qu'une courbe donne à un réglage.
    fn tail(&self, highest: impl Fn(Param) -> Option<f64>) -> f32 {
        let longest = |param| {
            let param = Param::Envelope(0, param);
            let index = param.index();
            let highest = highest(param).map_or(0.0, |value| param.spec().course(value as f32));
            let moves = self.wires.iter();
            let moves = moves.filter(|wire| self.targets[wire.slot] == index);
            let moves: f32 = moves.map(|wire| wire.amount.abs()).sum();
            self.specs[index].value(self.courses[index].max(highest) + moves) / 1_000.0
        };
        use EnvelopeParam::{Attack, Decay, Delay, Hold, Release};
        let whole = if self.settings.one_shot[0] {
            longest(Delay) + longest(Attack) + longest(Hold) + longest(Decay)
        } else {
            0.0
        };
        whole + longest(Release)
    }
}

/// Son enregistré jouable : en mémoire et non vide.
fn clip_samples(clip: Option<&AudioClip>) -> Option<(&[f32], &[f32])> {
    clip?.samples().filter(|(left, _)| !left.is_empty())
}
