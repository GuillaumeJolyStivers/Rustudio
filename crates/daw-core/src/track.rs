use std::sync::Arc;

use crate::arp::{Arp, ArpSettings};
use crate::automation::{Automation, Clock, Param};
use crate::channel::{Activity, Channel, GAIN_SMOOTHING_SECONDS};
use crate::control::{ControlPlayer, ControlValues, Controller};
use crate::dsp::{Smoother, fader_gain};
use crate::engine::{INTERNAL_BLOCK, MAX_BUSES};
use crate::playlist::Playlist;
use crate::plugin::{Events, PlayState, Plugin, Sequencer, is_audible};
use crate::sampler::{Bank, Sampler};
use crate::side::{SideOutputs, distribute};
use crate::sidechain::Links;
use crate::sound::{Score, Sound, SoundPlayer};
use crate::synth::{Synth, SynthSettings};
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

    pub fn add(&mut self, left: &[f32], right: &[f32], level: &mut Smoother) {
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

/// Ce que les pistes remplissent.
pub(crate) struct Outputs {
    pub master: Mix,
    pub buses: [Mix; MAX_BUSES],
}

/// Ce qu'une piste vient de calculer, avant d'être mélangé.
struct Rendered {
    left: [f32; INTERNAL_BLOCK],
    right: [f32; INTERNAL_BLOCK],
    /// `None` : rien à ajouter.
    activity: Option<Activity>,
}

/// Piste audio : un contenu, une tranche, une sortie et des départs.
pub(crate) struct Track {
    playlist: Option<Arc<Playlist>>,
    synth: Synth,
    /// Remplace le synthétiseur quand il a un contenu.
    pub sampler: Sampler,
    /// Remplace le synthétiseur quand un son y est posé.
    pub player: Option<Box<SoundPlayer>>,
    /// Faux : la piste attend un instrument externe et ne joue pas sans lui.
    uses_synth: bool,
    /// Remplace le synthétiseur.
    instrument: Option<Box<dyn Plugin>>,
    side: Option<Box<SideOutputs>>,
    /// Niveau des sorties séparées : elles ne suivent que le mute et le solo.
    side_level: Smoother,
    sequencer: Sequencer,
    /// Égrène les notes jouées en direct ; celles de la timeline le sont déjà.
    arp: Arp,
    controls: ControlPlayer,
    /// L'instrument externe vient de produire un son.
    sounding: bool,
    /// L'entrée audio passe par cette piste.
    monitored: bool,
    /// Fin du contenu, extinction de la dernière note comprise.
    end: u64,
    pub channel: Channel,
    muted: bool,
    soloed: bool,
    /// Une autre piste est en solo et pas celle-ci.
    silenced_by_solo: bool,
    /// Bus qui reçoit la piste à la place du mixage général.
    output: Option<usize>,
    /// Niveau de départ vers chaque bus, en plus de la sortie.
    sends: [f32; MAX_BUSES],
    /// Niveaux conduits par une courbe.
    automated_sends: [Option<f32>; MAX_BUSES],
    to_master: Smoother,
    to_buses: [Smoother; MAX_BUSES],
    rendered: Rendered,
}

impl Track {
    pub fn new(sample_rate: f32) -> Self {
        let level = |value| Smoother::new(value, GAIN_SMOOTHING_SECONDS, sample_rate);
        Self {
            playlist: None,
            synth: Synth::new(sample_rate),
            sampler: Sampler::new(sample_rate),
            player: None,
            uses_synth: true,
            instrument: None,
            side: None,
            side_level: level(1.0),
            sequencer: Sequencer::new(),
            arp: Arp::new(sample_rate),
            controls: ControlPlayer::new(),
            sounding: false,
            monitored: false,
            end: 0,
            channel: Channel::new(sample_rate),
            muted: false,
            soloed: false,
            silenced_by_solo: false,
            output: None,
            sends: [0.0; MAX_BUSES],
            automated_sends: [None; MAX_BUSES],
            to_master: level(1.0),
            to_buses: std::array::from_fn(|_| level(0.0)),
            rendered: Rendered {
                left: [0.0; INTERNAL_BLOCK],
                right: [0.0; INTERNAL_BLOCK],
                activity: None,
            },
        }
    }

    /// Installe un contenu et rend l'ancien à l'appelant, qui ne doit pas le
    /// détruire sur le thread audio.
    #[must_use]
    pub fn replace_playlist(&mut self, playlist: Option<Arc<Playlist>>) -> Option<Arc<Playlist>> {
        let old = std::mem::replace(&mut self.playlist, playlist);
        self.update_end();
        old
    }

    /// Règle le synthétiseur intégré, ou le fait taire avec `None`.
    pub fn set_instrument(&mut self, settings: Option<SynthSettings>) {
        if self.uses_synth != settings.is_some() {
            self.uses_synth = settings.is_some();
            self.synth.rest();
            self.controls.reset();
        }
        match settings {
            Some(settings) => self.synth.configure(settings),
            None => self.synth.silence(),
        }
        self.update_end();
    }

    /// Change le contenu de l'échantillonneur, dont l'ancien doit avoir été repris.
    pub fn set_bank(&mut self, bank: Option<Arc<Bank>>) {
        if self.sampler.is_on() != bank.is_some() {
            self.synth.silence();
            self.synth.rest();
            self.sampler.rest();
            self.controls.reset();
        }
        self.sampler.set_bank(bank);
    }

    /// Installe la mémoire du moteur de sons et rend l'ancienne, à ne pas détruire sur le
    /// thread audio.
    #[must_use]
    pub fn replace_player(&mut self, player: Option<Box<SoundPlayer>>) -> Option<Box<SoundPlayer>> {
        let old = std::mem::replace(&mut self.player, player);
        self.drive_sound();
        old
    }

    /// Change le son du moteur de sons, dont l'ancien doit avoir été repris. Rend celui
    /// qui n'a pas trouvé de place.
    #[must_use]
    pub fn set_sound(&mut self, sound: Option<Arc<Sound>>) -> Option<Arc<Sound>> {
        let Some(player) = &mut self.player else {
            return sound;
        };
        if player.is_on() != sound.is_some() {
            self.synth.silence();
            self.synth.rest();
            player.rest();
            self.controls.reset();
        }
        player.set_sound(sound);
        self.update_end();
        None
    }

    /// Installe ou retire un instrument externe et rend l'ancien, à ne pas détruire
    /// sur le thread audio.
    #[must_use]
    pub fn replace_instrument(
        &mut self,
        instrument: Option<Box<dyn Plugin>>,
    ) -> Option<Box<dyn Plugin>> {
        self.sequencer.reset();
        self.synth.silence();
        self.synth.rest();
        self.sampler.silence();
        self.sampler.rest();
        if let Some(player) = &mut self.player {
            player.silence();
            player.rest();
        }
        self.controls.reset();
        self.sounding = false;
        self.channel.forget_params();
        std::mem::replace(&mut self.instrument, instrument)
    }

    /// Change le chemin des sorties séparées et rend l'ancien, à ne pas détruire sur le
    /// thread audio.
    #[must_use]
    pub fn replace_side_outputs(
        &mut self,
        side: Option<Box<SideOutputs>>,
    ) -> Option<Box<SideOutputs>> {
        std::mem::replace(&mut self.side, side)
    }

    /// `frames` : ce que les sorties séparées doivent attendre pour rester avec la
    /// piste.
    pub fn set_side_latency(&mut self, frames: usize) {
        if let Some(side) = &mut self.side {
            side.set_latency(frames);
        }
    }

    /// Retard cumulé de l'instrument et des plugins de la tranche.
    pub fn plugin_latency(&self) -> usize {
        self.instrument_latency() + self.channel.plugin_latency()
    }

    pub fn set_arp(&mut self, settings: ArpSettings) {
        self.arp.configure(settings);
    }

    /// La piste ne reçoit plus le clavier : un arpège retenu s'arrête.
    pub fn leave_live(&mut self) {
        self.arp.let_go();
    }

    /// Touche enfoncée par l'utilisateur.
    pub fn play_note(&mut self, pitch: u8, velocity: f32) {
        if self.arp.is_on() {
            self.arp.press(pitch, velocity);
        } else {
            self.start_note(pitch, velocity);
        }
    }

    pub fn stop_note(&mut self, pitch: u8) {
        if !self.arp.release(pitch) {
            self.end_note(pitch);
        }
    }

    fn start_note(&mut self, pitch: u8, velocity: f32) {
        if self.instrument.is_some() {
            self.sequencer.play(pitch, velocity);
        } else if self.sampler.is_on() {
            self.sampler.play(pitch, velocity);
        } else if let Some(player) = self.player.as_mut().filter(|player| player.is_on()) {
            player.play(pitch, velocity);
        } else if self.uses_synth {
            self.synth.play(pitch, velocity);
        }
    }

    fn end_note(&mut self, pitch: u8) {
        self.sequencer.stop(pitch);
        self.sampler.stop(pitch);
        if let Some(player) = &mut self.player {
            player.stop(pitch);
        }
        self.synth.stop(pitch);
    }

    /// Molette ou contrôleur bougé par l'utilisateur.
    pub fn set_control(&mut self, controller: Controller, value: f32) {
        self.controls.set(controller, value);
    }

    /// Reprend la position de toutes les molettes de l'utilisateur.
    pub fn set_controls(&mut self, values: &ControlValues) {
        self.controls.set_all(values);
    }

    fn update_end(&mut self) {
        let tail = match &self.player {
            Some(player) if player.is_on() => {
                player.tail(|param| self.channel.highest(Param::Sound(param)))
            }
            _ => self.synth.tail(),
        };
        self.end = self
            .playlist
            .as_ref()
            .map_or(0, |playlist| playlist.end(tail));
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
        let muted = self.muted || self.silenced_by_solo;
        self.channel.set_muted(muted);
        self.side_level.set_target(if muted { 0.0 } else { 1.0 });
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
        for (bus, level) in self.to_buses.iter_mut().enumerate() {
            let send = self.automated_sends[bus].unwrap_or(self.sends[bus]);
            level.set_target(main(self.output == Some(bus)) + send);
        }
    }

    /// Installe des courbes et rend les anciennes, à ne pas détruire sur le thread
    /// audio.
    #[must_use]
    pub fn replace_automation(
        &mut self,
        automation: Option<Box<Automation>>,
    ) -> Option<Box<Automation>> {
        let old = self.channel.replace_automation(automation);
        self.apply_automation();
        // Une courbe retirée rend la main à son bouton.
        self.drive_sound();
        self.update_end();
        old
    }

    /// Lit les courbes à cet instant.
    pub fn follow(&mut self, clock: &Clock) {
        if self.channel.is_automated() {
            self.channel.follow(clock);
            self.apply_automation();
            self.drive_sound();
            if let Some(player) = &mut self.player {
                player.tick();
            }
        }
    }

    /// Donne au moteur de sons les valeurs de ses courbes.
    fn drive_sound(&mut self) {
        let values = self.channel.automated();
        let values = values.filter_map(|(param, value)| match param {
            Param::Sound(param) => Some((param, value as f32)),
            _ => None,
        });
        if let Some(player) = &mut self.player {
            player.drive(values);
        }
    }

    fn apply_automation(&mut self) {
        let mut sends = [None; MAX_BUSES];
        for (param, value) in self.channel.automated() {
            if let Param::Send(bus) = param
                && let Some(send) = sends.get_mut(bus)
            {
                *send = Some(fader_gain(value as f32));
            }
        }
        if sends != self.automated_sends {
            self.automated_sends = sends;
            self.update_routes();
        }
    }

    pub fn instrument_latency(&self) -> usize {
        let instrument = self.instrument.as_ref();
        instrument.map_or(0, |plugin| plugin.latency())
    }

    /// Une note sonne dans un instrument intégré.
    fn plays_notes(&self) -> bool {
        let player = self.player.as_ref();
        self.synth.is_active()
            || self.sampler.is_active()
            || player.is_some_and(|player| player.is_active())
    }

    /// Prend les réglages sans transition si rien n'est audible ici.
    pub fn settle(&mut self) {
        if self.plays_notes() || self.sounding || self.monitored {
            return;
        }
        self.channel.settle();
        if self.channel.is_settled() {
            self.side_level.snap();
            self.to_master.snap();
            self.to_buses.iter_mut().for_each(Smoother::snap);
        }
    }

    /// Vrai si une note, un effet ou un plugin peut s'entendre sans la timeline.
    pub fn is_ringing(&self) -> bool {
        self.plays_notes()
            || self.arp.is_busy()
            || self.monitored
            || self.instrument.is_some()
            || self.channel.is_ringing()
    }

    pub fn playlist(&self) -> Option<&Playlist> {
        self.playlist.as_deref()
    }

    /// Première position après le contenu, 0 si la piste est vide.
    pub fn end(&self) -> u64 {
        self.end
    }

    /// Calcule `frames` échantillons (au plus `INTERNAL_BLOCK`), à ajouter ensuite avec
    /// [`mix`](Self::mix). Sans `source`, seules les notes jouées à la main, l'entrée
    /// écoutée (`input`) et la fin des effets s'entendent.
    pub fn render(
        &mut self,
        state: &PlayState,
        source: Option<Source>,
        input: Option<[&[f32]; 2]>,
        frames: usize,
        links: Links,
    ) {
        if self.arp.is_busy() {
            self.arp.advance(state, frames);
            for index in 0..self.arp.events().len() {
                let event = self.arp.events()[index];
                match event.velocity {
                    Some(velocity) => self.start_note(event.pitch, velocity),
                    None => self.end_note(event.pitch),
                }
            }
        }
        let rendered = &mut self.rendered;
        let left = &mut rendered.left[..frames];
        let right = &mut rendered.right[..frames];
        left.fill(0.0);
        right.fill(0.0);
        let mut fed = match (source, &self.playlist) {
            (Some(source), Some(playlist)) => read(playlist, source, left, right),
            _ => false,
        };
        let notes = self.playlist.as_ref().map_or(&[][..], |list| list.notes());
        let lanes = self.playlist.as_ref().map_or(&[][..], |list| list.lanes());
        let timeline = source.map(|source| (lanes, source.position));
        let controls = self.controls.advance(timeline, frames);
        let (mut in_left, mut in_right) = ([0.0; INTERNAL_BLOCK], [0.0; INTERNAL_BLOCK]);
        let (in_left, in_right) = (&mut in_left[..frames], &mut in_right[..frames]);
        let played = if let Some(instrument) = &mut self.instrument {
            // Pas de fondu du transport : à l'arrêt, les notes sont relâchées et
            // l'instrument s'éteint à sa façon.
            let timeline = source.map(|source| (notes, source.position));
            let events = Events {
                notes: self.sequencer.advance(timeline, frames),
                controls,
                params: self.channel.instrument_params(),
            };
            instrument.process(state, events, in_left, in_right);
            let apart = distribute(&**instrument, self.side.as_deref_mut(), in_left, in_right);
            let played = is_audible(in_left, in_right);
            self.sounding = played || apart;
            played
        } else if self.sampler.is_on() || self.sampler.is_active() {
            let timeline = source.map(|source| (notes, source.position, source.fades));
            self.sampler
                .render(timeline, state.ended, controls, in_left, in_right)
        } else if let Some(player) = self
            .player
            .as_mut()
            .filter(|player| player.is_on() || player.is_active())
        {
            let score = source.map(|source| Score {
                notes,
                position: source.position,
                fades: source.fades,
            });
            player.render(state, score, controls, in_left, in_right)
        } else if self.uses_synth {
            let timeline = source.map(|source| (notes, source.position, source.fades));
            let played = self.synth.render(timeline, controls, in_left);
            in_right.copy_from_slice(in_left);
            played
        } else {
            false
        };
        if played {
            fed = true;
            let output = left.iter_mut().zip(right.iter_mut());
            for ((left, right), (in_left, in_right)) in output.zip(in_left.iter().zip(in_right)) {
                *left += *in_left;
                *right += *in_right;
            }
        }
        self.monitored = input.is_some();
        if let Some([in_left, in_right]) = input {
            fed = true;
            let output = left.iter_mut().zip(right.iter_mut());
            for ((left, right), (in_left, in_right)) in output.zip(in_left.iter().zip(in_right)) {
                *left += *in_left;
                *right += *in_right;
            }
        }
        rendered.activity = self.channel.process(state, fed, links, left, right);
    }

    /// Ajoute au mixage général et aux bus ce qui vient d'être calculé. Toujours dans le
    /// même ordre de pistes : une somme d'arrondis en dépend.
    pub fn mix(&mut self, frames: usize, outputs: &mut Outputs) -> Activity {
        let side = self.side.as_deref_mut();
        if !side.is_some_and(|side| side.mix(frames, &mut self.side_level, &mut outputs.buses)) {
            self.side_level.snap();
        }
        let Some(activity) = self.rendered.activity else {
            self.settle();
            return Activity::default();
        };
        let left = &self.rendered.left[..frames];
        let right = &self.rendered.right[..frames];
        outputs.master.add(left, right, &mut self.to_master);
        for (bus, level) in outputs.buses.iter_mut().zip(&mut self.to_buses) {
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
