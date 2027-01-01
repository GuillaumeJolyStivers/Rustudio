//! Contrôleurs, automation écrite et appareils MIDI extérieurs, dans la fenêtre
//! principale.

use daw_core::trf;
use std::time::{Duration, Instant};

use daw_core::{Command, Strip};
use daw_io::{ExternalPart, Knob, Score, Turn};
use eframe::egui::Context;

use super::{App, Notice};
use crate::automation::{self, Key, Shown};
use crate::links::{self, Waiting};
use crate::project::Project;

/// Un bouton immobile depuis ce temps a fini son geste.
const TURNING: Duration = Duration::from_millis(600);
/// Cadence à laquelle l'horloge du système est recalée sur celle du son.
const SYNC: Duration = Duration::from_secs(1);

impl App {
    /// Vrai si un bouton de contrôleur tourne : ses mouvements s'annulent ensemble.
    pub(super) fn is_turning(&self) -> bool {
        self.turned.is_some_and(|last| last.elapsed() < TURNING)
    }

    /// Vrai s'il faut ouvrir les contrôleurs, même sans piste MIDI armée.
    pub(super) fn wants_controllers(&self) -> bool {
        self.linking.is_some() || !self.document.project.links().is_empty()
    }

    /// Début d'une image : suit les boutons, et prépare l'écriture de l'automation.
    pub(super) fn follow_controllers(&mut self, ctx: &Context) {
        if let Some(waiting) = links::asked(ctx) {
            self.linking = Some(waiting);
        }
        let Some(session) = &mut self.session else {
            self.writing_at = None;
            self.writer.begin(&mut self.document.project, None);
            return;
        };
        if session.synced.elapsed() > SYNC {
            session.synced = Instant::now();
            session
                .hearing
                .iter_mut()
                .for_each(|hearing| hearing.sync(&session.output));
            session
                .outside
                .iter()
                .for_each(|outside| outside.sync(&session.output));
        }
        let project = &mut self.document.project;
        let looped = looped(project, session.engine.sample_rate());
        let heard = session.hearing.as_mut().and_then(|hearing| {
            hearing.set_loop(looped);
            hearing.at(Instant::now())
        });
        // Rien ne doit changer pendant une prise.
        let position = heard.filter(|_| self.recording.is_none());
        self.writing_at = position;
        self.writer.begin(project, position);
        let links: Vec<_> = project
            .links()
            .into_iter()
            .map(|(knob, strip, shown)| (knob.clone(), strip, shown))
            .collect();
        let knobs = links.iter().map(|(knob, ..)| knob.clone()).collect();
        session.keyboards.set_knobs(knobs, self.linking.is_some());
        let turns: Vec<Turn> = session.keyboards.turns().collect();
        for turn in turns {
            let time = self.session.as_mut().and_then(|session| {
                let hearing = session.hearing.as_mut()?;
                hearing.at(turn.at)
            });
            if let Some(Waiting { strip, shown }) = self.linking.take() {
                self.link(turn.knob, strip, &shown);
            } else if let Some((_, strip, shown)) =
                links.iter().find(|(knob, ..)| *knob == turn.knob)
            {
                self.turn(&turn, *strip, shown, time.or(position));
            }
        }
        if self.is_turning() {
            ctx.request_repaint_after(TURNING);
        }
    }

    /// Reprend l'écriture dans la même image, après des actions sur le projet.
    pub(super) fn resume_writing(&mut self) {
        let position = self.writing_at;
        self.writer.begin(&mut self.document.project, position);
    }

    fn link(&mut self, knob: Knob, strip: Strip, shown: &Shown) {
        let current = self.current(strip, shown);
        self.pickup.take(&knob, shown.scale.height(current));
        let text = trf!("« {} » suit {}.", "“{}” now follows {}."; shown.name, links::name(&knob));
        self.document.project.link(knob, strip, shown);
        self.notice = Some(Notice::Info(text));
    }

    /// Valeur actuelle d'un réglage.
    fn current(&self, strip: Strip, shown: &Shown) -> f32 {
        match shown.key {
            Key::Strip(target) => self.document.project.setting(strip, target),
            Key::Plugin(slot, id) => {
                let mut parameters = (0..self.plugins.parameter_count(slot))
                    .filter_map(|index| self.plugins.parameter(slot, index));
                let found = parameters.find(|parameter| parameter.id == id);
                found.map_or(shown.rest, |parameter| parameter.value as f32)
            }
        }
    }

    fn turn(&mut self, turn: &Turn, strip: Strip, shown: &Shown, time: Option<f64>) {
        let writing = self.writer.is_recording();
        let driven = !automation::points(&self.document.project, strip, shown.key).is_empty();
        if driven && !writing {
            // Comme à la souris : sa courbe le conduit.
            return;
        }
        let current = self.current(strip, shown);
        if !self
            .pickup
            .turn(&turn.knob, turn.value, shown.scale.height(current))
        {
            return;
        }
        let value = shown.scale.value(turn.value);
        let project = &mut self.document.project;
        match (time.filter(|_| writing), shown.key) {
            (Some(time), _) => {
                self.writer
                    .turn(project, strip, shown, current, (time, value));
            }
            (None, Key::Strip(target)) => {
                project.set_setting(strip, target, value);
                self.turned = Some(Instant::now());
            }
            (None, Key::Plugin(slot, id)) => {
                self.plugins.set_parameter(slot, id, f64::from(value));
            }
        }
    }

    /// Donne aux appareils extérieurs ce qu'ils doivent jouer.
    pub(super) fn update_outside(&mut self) {
        let wanted = self.plugins.wants_outputs || self.midi_panel.open;
        let Some(session) = &mut self.session else {
            return;
        };
        let Some(outside) = &mut session.outside else {
            return;
        };
        let rate = session.engine.sample_rate();
        let project = &self.document.project;
        let clocks = self.settings.midi_clocks.clone();
        let live = session.live.and_then(|track| project.tracks.get(track));
        let live = live.and_then(|track| track.outside.as_ref());
        let looped = looped(project, rate);
        let score = score(project, clocks, rate);
        let updated = outside.update(
            &session.output,
            score,
            live.map(|live| live.port.as_str()),
            looped,
        );
        let live = live.map(|live| (live.port.as_str(), live.channel));
        session.keyboards.play_outside(outside, live);
        let listed = if wanted {
            outside.names().map(|names| {
                self.plugins.midi_outputs = names.to_vec();
            })
        } else {
            Ok(())
        };
        if let Err(error) = updated.and(listed) {
            self.fail(trf!(
                "Sorties MIDI inaccessibles : {error}.",
                "MIDI outputs unavailable: {error}."
            ));
        }
    }

    /// Joue dehors les notes écoutées dans l'éditeur d'une piste extérieure. Renvoie les
    /// autres ordres.
    pub(super) fn divert(&self, command: Command) -> Option<Command> {
        let (track, pitch, velocity) = match &command {
            Command::PlayNote {
                track,
                pitch,
                velocity,
            } => (*track, *pitch, Some(*velocity)),
            Command::StopNote { track, pitch } => (*track, *pitch, None),
            _ => return Some(command),
        };
        let content = self.document.project.tracks.get(track);
        let Some(device) = content.and_then(|track| track.outside.as_ref()) else {
            return Some(command);
        };
        let session = self.session.as_ref();
        if let Some(outside) = session.and_then(|session| session.outside.as_ref()) {
            outside.play(&device.port, device.channel, pitch, velocity);
        }
        None
    }

    pub(super) fn show_midi(&mut self, ctx: &Context) {
        if let Some(waiting) = &self.linking {
            let session = self.session.as_ref();
            let names = session.iter().flat_map(|session| session.keyboards.names());
            let names: Vec<String> = names.map(|(name, _)| name.to_owned()).collect();
            if links::waiting_window(ctx, &self.document.project, waiting, &names) {
                self.linking = None;
            }
            // Un contrôleur peut être branché pendant l'attente.
            ctx.request_repaint_after(SYNC);
        }
        if !self.midi_panel.open {
            return;
        }
        let session = self.session.as_ref();
        let outside = session.and_then(|session| session.outside.as_ref());
        let opened = outside.map_or(&[][..], |outside| outside.opened());
        let changed = self.midi_panel.show(
            ctx,
            &mut self.document.project,
            &self.plugins.midi_outputs,
            opened,
            &mut self.settings.midi_clocks,
        );
        ctx.request_repaint_after(SYNC);
        if changed && let Err(error) = self.settings.save() {
            self.fail(trf!(
                "Horloge MIDI non mémorisée : {error}.",
                "MIDI clock not saved: {error}."
            ));
        }
    }
}

/// Boucle que suit le moteur, en secondes, arrondie comme lui.
fn looped(project: &Project, rate: u32) -> Option<std::ops::Range<f64>> {
    let frames = project.loop_range.frames(rate)?;
    let seconds = |frame| frame as f64 / f64::from(rate);
    Some(seconds(frames.start)..seconds(frames.end))
}

/// Ce que doivent jouer les appareils extérieurs.
fn score(project: &Project, clocks: Vec<String>, rate: u32) -> Score {
    let tempo = project.tempo_map();
    let tracks = 0..project.tracks.len();
    let solo = tracks.clone().any(|index| project.heard(index).1);
    let parts = tracks.filter_map(|index| {
        let track = &project.tracks[index];
        let outside = track.outside.as_ref().filter(|_| track.frozen.is_none())?;
        let (muted, soloed) = project.heard(index);
        if muted || (solo && !soloed) {
            return None;
        }
        Some(ExternalPart {
            port: outside.port.clone(),
            channel: outside.channel,
            notes: track.placed_notes(&tempo, rate),
            controls: track.placed_controls(rate),
        })
    });
    Score {
        sample_rate: rate,
        parts: parts.collect(),
        clocks,
        tempo,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Note, Outside};

    #[test]
    fn outside_tracks_follow_mute_solo_and_edits() {
        let mut project = Project::default();
        for channel in [0, 9] {
            project.add_midi_track();
            let track = project.tracks.len() - 1;
            project.tracks[track].outside = Some(Outside {
                port: "synthé".to_owned(),
                channel,
            });
            let id = project.add_midi_clip(track, 1.0, 2.0).unwrap();
            let clip = project.clip_mut(id).unwrap();
            clip.notes = Some(vec![Note {
                start: 0.5,
                length: 0.25,
                pitch: 60,
                velocity: 1.0,
            }]);
        }
        project.add_midi_track();
        let channels = |project: &Project| -> Vec<u8> {
            let parts = score(project, Vec::new(), 48_000).parts;
            parts.iter().map(|part| part.channel).collect()
        };
        assert_eq!(channels(&project), [0, 9]);
        let notes = score(&project, Vec::new(), 48_000).parts[0].notes.clone();
        assert_eq!((notes[0].start, notes[0].length), (72_000, 12_000));
        project.tracks[0].muted = true;
        assert_eq!(channels(&project), [9]);
        project.tracks[2].soloed = true;
        assert!(channels(&project).is_empty());
    }
}
