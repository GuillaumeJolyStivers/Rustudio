use std::sync::Arc;

use crate::channel::{Activity, Channel, GAIN_SMOOTHING_SECONDS};
use crate::dsp::Smoother;
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES};
use crate::playlist::Playlist;
use crate::transport::LoopSeam;

/// Partie de la timeline à lire, d'un seul tenant.
#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    pub position: u64,
    /// Raccord de boucle traversé par tout le bloc.
    pub seam: Option<LoopSeam>,
    /// Fondu du transport, un gain par échantillon.
    pub fades: &'a [f32],
}

/// Tampon stéréo d'un sous-bloc.
#[derive(Clone, Copy)]
pub(crate) struct Mix {
    pub left: [f32; INTERNAL_BLOCK],
    pub right: [f32; INTERNAL_BLOCK],
    /// Un son y a été ajouté.
    pub fed: bool,
}

impl Mix {
    pub const SILENCE: Self = Self {
        left: [0.0; INTERNAL_BLOCK],
        right: [0.0; INTERNAL_BLOCK],
        fed: false,
    };

    fn add(&mut self, left: &[f32], right: &[f32], level: &mut Smoother) {
        if level.is_at(0.0) {
            return;
        }
        self.fed = true;
        let output = self.left.iter_mut().zip(&mut self.right);
        for ((out_left, out_right), (left, right)) in output.zip(left.iter().zip(right)) {
            let level = level.next_value();
            *out_left += left * level;
            *out_right += right * level;
        }
    }
}

/// Piste audio : un contenu, une tranche, une sortie et des départs.
pub(crate) struct Track {
    playlist: Option<Arc<Playlist>>,
    pub channel: Channel,
    muted: bool,
    soloed: bool,
    /// Une autre piste est en solo et pas celle-ci.
    silenced_by_solo: bool,
    /// Bus qui reçoit la piste à la place du mixage général.
    output: Option<usize>,
    /// Niveau de départ vers chaque bus, en plus de la sortie.
    sends: [f32; MAX_BUSES],
    to_master: Smoother,
    to_buses: [Smoother; MAX_BUSES],
}

impl Track {
    pub fn new(sample_rate: f32) -> Self {
        let level = |value| Smoother::new(value, GAIN_SMOOTHING_SECONDS, sample_rate);
        Self {
            playlist: None,
            channel: Channel::new(sample_rate),
            muted: false,
            soloed: false,
            silenced_by_solo: false,
            output: None,
            sends: [0.0; MAX_BUSES],
            to_master: level(1.0),
            to_buses: std::array::from_fn(|_| level(0.0)),
        }
    }

    /// Installe un contenu et rend l'ancien à l'appelant, qui ne doit pas le
    /// détruire sur le thread audio.
    #[must_use]
    pub fn replace_playlist(&mut self, playlist: Option<Arc<Playlist>>) -> Option<Arc<Playlist>> {
        std::mem::replace(&mut self.playlist, playlist)
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
        self.update_mute();
    }

    pub fn set_soloed(&mut self, soloed: bool) {
        self.soloed = soloed;
    }

    pub fn is_soloed(&self) -> bool {
        self.soloed
    }

    /// À appeler sur toutes les pistes quand un solo change.
    pub fn apply_solo(&mut self, any_solo: bool) {
        self.silenced_by_solo = any_solo && !self.soloed;
        self.update_mute();
    }

    fn update_mute(&mut self) {
        self.channel.set_muted(self.muted || self.silenced_by_solo);
    }

    /// Un bus inconnu équivaut au mixage général.
    pub fn set_output(&mut self, bus: Option<usize>) {
        self.output = bus.filter(|bus| *bus < MAX_BUSES);
        self.update_routes();
    }

    pub fn set_send(&mut self, bus: usize, level: f32) {
        if let Some(send) = self.sends.get_mut(bus)
            && level.is_finite()
        {
            *send = level.max(0.0);
            self.update_routes();
        }
    }

    fn update_routes(&mut self) {
        let main = |on: bool| if on { 1.0 } else { 0.0 };
        self.to_master.set_target(main(self.output.is_none()));
        for (bus, (level, send)) in self.to_buses.iter_mut().zip(self.sends).enumerate() {
            level.set_target(main(self.output == Some(bus)) + send);
        }
    }

    /// Prend les réglages sans transition si rien n'est audible ici.
    pub fn settle(&mut self) {
        self.channel.settle();
        if !self.channel.is_ringing() {
            self.to_master.snap();
            self.to_buses.iter_mut().for_each(Smoother::snap);
        }
    }

    pub fn playlist(&self) -> Option<&Playlist> {
        self.playlist.as_deref()
    }

    /// Première position après le contenu, 0 si la piste est vide.
    pub fn end(&self) -> u64 {
        self.playlist.as_ref().map_or(0, |playlist| playlist.end())
    }

    /// Ajoute `frames` échantillons (au plus `INTERNAL_BLOCK`) au mixage général et
    /// aux bus. Sans `source`, seule la fin des effets s'entend.
    pub fn mix_into(
        &mut self,
        source: Option<Source>,
        frames: usize,
        master: &mut Mix,
        buses: &mut [Mix; MAX_BUSES],
    ) -> Activity {
        let (mut left, mut right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (left, right) = (&mut left[..frames], &mut right[..frames]);
        let fed = match (source, &self.playlist) {
            (Some(source), Some(playlist)) => read(playlist, source, left, right),
            _ => false,
        };
        let Some(activity) = self.channel.process(fed, left, right) else {
            self.settle();
            return Activity::default();
        };
        master.add(left, right, &mut self.to_master);
        for (bus, level) in buses.iter_mut().zip(&mut self.to_buses) {
            bus.add(left, right, level);
        }
        activity
    }
}

/// Lit le contenu, raccord de boucle et fondu du transport compris. Renvoie faux
/// s'il n'y a rien à cet endroit. Temps réel.
fn read(playlist: &Playlist, source: Source, left: &mut [f32], right: &mut [f32]) -> bool {
    let mut found = playlist.render(source.position, left, right);
    if let Some(seam) = source.seam {
        found |= render_seam(playlist, seam, left, right);
    }
    if found {
        for ((left, right), fade) in left.iter_mut().zip(right).zip(source.fades) {
            *left *= fade;
            *right *= fade;
        }
    }
    found
}

/// Remplace progressivement le bloc par ce qui précède le début de la boucle.
/// Renvoie vrai si un son s'y trouve. Temps réel.
fn render_seam(playlist: &Playlist, seam: LoopSeam, left: &mut [f32], right: &mut [f32]) -> bool {
    let frames = left.len();
    let (mut in_left, mut in_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
    let (in_left, in_right) = (&mut in_left[..frames], &mut in_right[..frames]);
    // Avant le début du projet, il n'y a que du silence.
    let distance = (seam.length - seam.elapsed) as u64;
    let skipped = (distance.saturating_sub(seam.target) as usize).min(frames);
    let found = playlist.render(
        (seam.target + skipped as u64).saturating_sub(distance),
        &mut in_left[skipped..],
        &mut in_right[skipped..],
    );
    let outgoing = left.iter_mut().zip(right.iter_mut());
    let incoming = in_left.iter().zip(in_right.iter());
    for (index, ((out_left, out_right), (in_left, in_right))) in outgoing.zip(incoming).enumerate()
    {
        let weight = (seam.elapsed + index + 1) as f32 / seam.length as f32;
        *out_left += (in_left - *out_left) * weight;
        *out_right += (in_right - *out_right) * weight;
    }
    found
}
