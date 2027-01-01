//! Durée et hauteur des clips audio. Le fichier d'origine reste tel quel : le son étiré
//! est recalculé à l'ouverture, par le thread qui décode.
//!
//! Dans un clip, toutes les durées sont celles du son étiré, donc de la timeline.

use daw_core::lang::percent_sign;
use daw_core::{MAX_TEMPO, MIN_TEMPO, TempoMap};
use daw_core::{tr, trf};
use daw_io::{MAX_SEMITONES, MAX_STRETCH, MIN_STRETCH, Shape, TunedNote, Tuning, Warp, WarpPoint};
use eframe::egui::{DragValue, Ui};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::curve::Point;
use crate::project::{Clip, MIN_CLIP_SECONDS, Project, Selection};

/// Ce qui change un son : points d'ancrage, durée, hauteur, puis sens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stretch {
    /// Durée obtenue sur durée d'origine.
    pub ratio: f64,
    /// Transposition.
    #[serde(default)]
    pub semitones: f64,
    /// Tempo du son d'origine, s'il doit suivre celui du projet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tempo: Option<f64>,
    /// Durée du fichier, s'il est lu de la fin au début.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed: Option<f64>,
    /// Points d'ancrage, comptés dans le son à l'endroit.
    #[serde(
        default,
        rename = "anchors",
        skip_serializing_if = "Warp::is_empty",
        serialize_with = "write_warp",
        deserialize_with = "read_warp"
    )]
    pub warp: Warp,
    /// Notes corrigées, datées dans le fichier.
    #[serde(
        default,
        rename = "voice",
        skip_serializing_if = "Tuning::is_empty",
        serialize_with = "write_tuning",
        deserialize_with = "read_tuning"
    )]
    pub tuning: Tuning,
}

/// Note corrigée, dans un projet.
#[derive(Serialize, Deserialize)]
struct SavedNote {
    start: f64,
    end: f64,
    pitch: f32,
    #[serde(default)]
    shift: f32,
    #[serde(default)]
    steady: f32,
}

fn write_tuning<S: Serializer>(tuning: &Tuning, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(tuning.notes().map(|note| SavedNote {
        start: note.start,
        end: note.end,
        pitch: note.pitch,
        shift: note.shift,
        steady: note.steady,
    }))
}

fn read_tuning<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Tuning, D::Error> {
    let notes = Vec::<SavedNote>::deserialize(deserializer)?;
    let notes = notes.iter().map(|note| TunedNote {
        start: note.start,
        end: note.end,
        pitch: note.pitch,
        shift: note.shift,
        steady: note.steady,
    });
    Ok(Tuning::new(&notes.collect::<Vec<_>>()))
}

fn write_warp<S: Serializer>(warp: &Warp, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(warp.points())
}

fn read_warp<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Warp, D::Error> {
    let points = Vec::<WarpPoint>::deserialize(deserializer)?;
    Ok(Warp::new(&points))
}

impl Default for Stretch {
    fn default() -> Self {
        Self {
            ratio: 1.0,
            semitones: 0.0,
            tempo: None,
            reversed: None,
            warp: Warp::default(),
            tuning: Tuning::default(),
        }
    }
}

impl Stretch {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Ce que le décodeur doit calculer.
    pub fn shape(&self) -> Shape {
        Shape::new(self.ratio, self.semitones)
            .reversed(self.reversed.is_some())
            .with_warp(self.warp.clone())
            .with_tuning(self.tuning.clone())
    }

    /// Place d'un instant du fichier dans le son obtenu.
    pub fn place(&self, time: f64) -> f64 {
        let place = self.lasting(time);
        self.reversed
            .map_or(place, |length| self.lasting(length) - place)
    }

    /// Instant du fichier entendu à `time` dans le son obtenu.
    pub fn origin(&self, time: f64) -> f64 {
        let end = self.reversed.map(|length| self.lasting(length));
        let time = end.map_or(time, |end| end - time);
        self.warp.origin(time / self.ratio)
    }

    /// Durée obtenue pour `seconds` du fichier.
    pub fn lasting(&self, seconds: f64) -> f64 {
        self.warp.place(seconds) * self.ratio
    }

    pub fn sanitized(self) -> Self {
        let tempo = self.tempo.filter(|tempo| tempo.is_finite());
        let length = self.reversed.filter(|length| length.is_finite());
        Self {
            ratio: self.ratio.clamp(MIN_STRETCH, MAX_STRETCH),
            semitones: self.semitones.clamp(-MAX_SEMITONES, MAX_SEMITONES),
            // Un son étiré à l'extrême peut sortir des tempos d'un projet.
            tempo: tempo.map(|tempo| tempo.clamp(1.0, 10.0 * f64::from(MAX_TEMPO))),
            reversed: length.map(|length| length.max(0.0)),
            warp: self.warp,
            tuning: self.tuning,
        }
    }

    /// Le même son, dans un projet à ce tempo.
    fn at(self, project: f64) -> Self {
        let ratio = self.tempo.map_or(self.ratio, |tempo| tempo / project);
        Self { ratio, ..self }.sanitized()
    }

    /// Un son `factor` fois plus long. S'il suit le tempo, il garde cet écart.
    fn scaled(self, factor: f64) -> Self {
        let ratio = (self.ratio * factor).clamp(MIN_STRETCH, MAX_STRETCH);
        Self {
            ratio,
            tempo: self.tempo.map(|tempo| tempo * ratio / self.ratio),
            ..self
        }
    }
}

/// Réglage demandé pour les clips audio choisis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StretchEdit {
    /// Multiplie la durée.
    Scale(f64),
    /// Ajoute des demi-tons.
    Shift(f64),
    /// Suit le tempo du projet à partir de maintenant, ou cesse de le suivre.
    Follow(bool),
    /// Donne le tempo du son d'origine, et le suit.
    Tempo(f64),
    Reset,
}

fn scale_points(points: &mut [Point], factor: f64) {
    for point in points {
        point.time *= factor;
    }
}

fn tempo_at(map: &TempoMap, time: f64) -> f64 {
    f64::from(map.at(time).tempo)
}

impl Clip {
    /// Change la durée et la hauteur de toutes les prises, le début du clip passant à
    /// `start`. Chaque prise joue la même partie de son fichier.
    fn reshape(&mut self, start: f64, change: impl Fn(Stretch) -> Stretch) {
        if self.is_midi() {
            return;
        }
        let fresh = change(self.stretch.clone());
        let factor = fresh.ratio / self.stretch.ratio;
        // Instants de chaque fichier comptés depuis le début du clip, le temps du calcul.
        let origin = self.takes.get(self.take).map_or(0.0, |take| take.origin);
        let base = self.offset - origin;
        for take in &mut self.takes {
            let fresh = change(take.stretch.clone());
            let factor = fresh.ratio / take.stretch.ratio;
            take.origin = (base + take.origin) * factor - start;
            take.stretch = fresh;
            scale_points(&mut take.volume, factor);
        }
        scale_points(&mut self.volume, factor);
        self.start = start;
        self.offset *= factor;
        self.length = (self.length * factor).max(MIN_CLIP_SECONDS);
        self.fade_in *= factor;
        self.fade_out *= factor;
        self.stretch = fresh;
        self.limit_fades();
    }

    /// Place le début du clip à `start`. Un son qui suit le tempo prend celui de là-bas.
    pub fn follow(&mut self, start: f64, map: &TempoMap) {
        let tempo = tempo_at(map, start);
        if self.stretch.clone().at(tempo) == self.stretch {
            self.start = start;
        } else {
            self.reshape(start, |stretch| stretch.at(tempo));
        }
    }

    pub fn follows_tempo(&self) -> bool {
        !self.is_midi() && self.stretch.tempo.is_some()
    }

    /// Rend le clip `factor` fois plus long, sans rien couper.
    pub fn scale(&mut self, factor: f64) {
        self.reshape(self.start, |stretch| stretch.scaled(factor));
    }

    fn edit_stretch(&mut self, edit: StretchEdit, map: &TempoMap) {
        let project = tempo_at(map, self.start);
        self.reshape(self.start, |stretch| match edit {
            StretchEdit::Scale(factor) => stretch.scaled(factor),
            StretchEdit::Shift(semitones) => Stretch {
                semitones: stretch.semitones + semitones,
                ..stretch
            }
            .sanitized(),
            StretchEdit::Follow(on) => Stretch {
                tempo: on.then_some(stretch.ratio * project),
                ..stretch
            },
            StretchEdit::Tempo(tempo) => Stretch {
                tempo: Some(tempo),
                ..stretch
            }
            .at(project),
            StretchEdit::Reset => Stretch {
                reversed: stretch.reversed,
                warp: stretch.warp,
                tuning: stretch.tuning,
                ..Stretch::default()
            },
        });
    }

    /// Changement de durée et de hauteur, à lire sur le clip. Vide s'il n'y en a pas.
    pub fn stretch_label(&self) -> String {
        let mut label = String::new();
        if self.stretch.reversed.is_some() {
            label.push_str(tr!("  à l'envers", "  reversed"));
        }
        if !self.stretch.warp.is_empty() {
            label.push_str(tr!("  ancré", "  anchored"));
        }
        if !self.stretch.tuning.is_empty() {
            label.push_str(tr!("  corrigé", "  corrected"));
        }
        let percent = (self.stretch.ratio * 100.0).round();
        if percent != 100.0 {
            label.push_str(&format!("  {percent}{}", percent_sign()));
        }
        if self.stretch.semitones != 0.0 {
            // Au plus deux décimales, sans zéro inutile.
            let semitones = (self.stretch.semitones * 100.0).round() / 100.0;
            label.push_str(&trf!("  {semitones:+} dt", "  {semitones:+} st"));
        }
        if self.follows_tempo() {
            label.push_str(tr!("  au tempo", "  in tempo"));
        }
        label
    }
}

impl Project {
    /// Règle la durée ou la hauteur des clips audio choisis. Chacun garde son début.
    pub fn edit_stretch(&mut self, selection: &Selection, edit: StretchEdit) {
        let map = self.tempo_map();
        let clips = self.tracks.iter_mut().flat_map(|track| &mut track.clips);
        for clip in clips.filter(|clip| selection.contains(&clip.id)) {
            clip.edit_stretch(edit, &map);
        }
    }
}

/// Durée et hauteur d'un clip audio. Le réglage vaut pour tous les clips choisis.
pub fn menu(ui: &mut Ui, clip: &Clip) -> Option<StretchEdit> {
    let mut edit = None;
    let stretch = &clip.stretch;
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(tr!("Durée", "Length"));
        let mut percent = stretch.ratio * 100.0;
        let value = DragValue::new(&mut percent)
            .range(MIN_STRETCH * 100.0..=MAX_STRETCH * 100.0)
            .speed(0.2)
            .max_decimals(2)
            .update_while_editing(false)
            .suffix(percent_sign());
        let hint = tr!(
            "Sans changer la hauteur. Aussi avec Ctrl en tirant la fin du clip",
            "Without changing the pitch. Also with Ctrl while dragging the end of the clip"
        );
        if ui.add(value).on_hover_text(hint).changed() {
            edit = Some(StretchEdit::Scale(percent / 100.0 / stretch.ratio));
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr!("Hauteur", "Pitch"));
        let mut semitones = stretch.semitones;
        let value = DragValue::new(&mut semitones)
            .range(-MAX_SEMITONES..=MAX_SEMITONES)
            .speed(0.05)
            .max_decimals(2)
            .update_while_editing(false)
            .suffix(tr!(" demi-tons", " semitones"));
        if ui
            .add(value)
            .on_hover_text(tr!("Sans changer la durée", "Without changing the length"))
            .changed()
        {
            edit = Some(StretchEdit::Shift(semitones - stretch.semitones));
        }
    });
    let mut follow = clip.follows_tempo();
    if ui
        .checkbox(&mut follow, tr!("Suivre le tempo", "Follow the tempo"))
        .on_hover_text(tr!(
            "Le clip garde sa place et sa durée en mesures quand le tempo change",
            "The clip keeps its place and its length in bars when the tempo changes"
        ))
        .clicked()
    {
        edit = Some(StretchEdit::Follow(follow));
    }
    if let Some(mut tempo) = stretch.tempo {
        ui.horizontal(|ui| {
            ui.label(tr!("Tempo du son", "Tempo of the sound"));
            let value = DragValue::new(&mut tempo)
                .range(f64::from(MIN_TEMPO)..=f64::from(MAX_TEMPO))
                .clamp_existing_to_range(false)
                .speed(0.1)
                .max_decimals(2)
                .update_while_editing(false)
                .suffix(" BPM");
            let hint = tr!(
                "Celui du fichier d'origine. Une boucle à 90 BPM se cale ainsi sur le projet",
                "That of the original file. A 90 BPM loop then locks to the project"
            );
            if ui.add(value).on_hover_text(hint).changed() {
                edit = Some(StretchEdit::Tempo(tempo));
            }
        });
    }
    let changed = (stretch.ratio, stretch.semitones, stretch.tempo) != (1.0, 0.0, None);
    if changed
        && ui
            .button(tr!(
                "Durée et hauteur d'origine",
                "Original length and pitch"
            ))
            .clicked()
    {
        edit = Some(StretchEdit::Reset);
    }
    edit
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::media::Media;
    use crate::project::tests::{clip, project};
    use crate::takes::{Looped, passes};
    use daw_core::{Command, Playlist, render_offline};
    use eframe::egui::Context;
    use std::path::Path;
    use std::sync::Arc;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1.0e-6, "{a} au lieu de {b}");
    }

    /// Boucle de huit croches de bruit, à 90 BPM, dans un vrai fichier.
    fn drum_loop(path: &Path) {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44_100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(path, spec).unwrap();
        let mut seed = 1_u32;
        for frame in 0..8 * 14_700 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f64::from(seed) / f64::from(u32::MAX) - 0.5;
            let level = (-f64::from(frame % 14_700) / 800.0).exp();
            writer
                .write_sample((noise * level * 40_000.0) as i16)
                .unwrap();
        }
        writer.finalize().unwrap();
    }

    pub fn load(media: &mut Media, project: &Project) {
        media.set_sample_rate(48_000);
        media.prepare_shapes(project.clips());
        for path in project.files() {
            media.prepare_file(path);
        }
        while media.pending() > 0 {
            assert!(media.poll(&Context::default()).is_empty());
            std::thread::yield_now();
        }
    }

    pub fn sound(project: &Project, media: &Media) -> Vec<f32> {
        let playlist = Playlist::new(project.tracks[0].regions(media));
        let setup = [Command::SetPlaylist {
            track: 0,
            playlist: Some(Arc::new(playlist)),
        }];
        let mut output = Vec::new();
        render_offline(48_000, setup, 1.0, |left, _| {
            output.extend_from_slice(left);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    }

    /// Débuts des coups, en secondes.
    pub fn hits(sound: &[f32]) -> Vec<f64> {
        let mut found: Vec<f64> = Vec::new();
        for (frame, sample) in sound.iter().enumerate() {
            let time = frame as f64 / 48_000.0;
            if sample.abs() > 0.15 && found.last().is_none_or(|last| time - last > 0.1) {
                found.push(time);
            }
        }
        found
    }

    #[test]
    fn a_drum_loop_goes_from_90_to_120_and_stays_on_the_beat() {
        let path = std::env::temp_dir().join(format!("rustudio-boucle-{}.wav", std::process::id()));
        drum_loop(&path);
        let beat = 60.0 / 90.0;
        let mut project = project(vec![Vec::new()]);
        project.set_tempo_at(0.0, 90.0);
        // Deux fois la boucle, à partir de la deuxième mesure.
        for turn in 0..2 {
            let start = beat * f64::from(4 + 4 * turn);
            let mut part = clip(1 + turn as u64, start, 4.0 * beat);
            part.source.clone_from(&path);
            project.tracks[0].clips.push(part);
        }
        project.edit_stretch(&Selection::from([1, 2]), StretchEdit::Follow(true));
        let before = project.clone();
        project.set_tempo_at(0.0, 120.0);
        let mut media = Media::default();
        load(&mut media, &project);
        let heard = sound(&project, &media);
        std::fs::remove_file(&path).unwrap();

        // Seize croches à 120 BPM, à partir de deux secondes.
        let found = hits(&heard);
        assert_eq!(found.len(), 16, "{found:?}");
        for (rank, time) in found.iter().enumerate() {
            let expected = 2.0 + 0.25 * rank as f64;
            assert!((time - expected).abs() < 0.001, "coup {rank} à {time}");
        }
        // Entre deux coups, tout s'est éteint : ni claquement ni reste.
        for rank in 0..16 {
            let from = ((2.0 + 0.25 * f64::from(rank) + 0.21) * 48_000.0) as usize;
            let quiet = &heard[from..from + 1_500];
            assert!(quiet.iter().all(|sample| sample.abs() < 0.03));
        }

        // Revenir au premier tempo rend le projet d'origine.
        project.set_tempo_at(0.0, 90.0);
        for (now, then) in project.clips().zip(before.clips()) {
            close(now.start, then.start);
            close(now.length, then.length);
            assert!(now.stretch.shape().is_plain());
        }
    }

    #[test]
    fn a_loop_of_known_tempo_fits_the_project() {
        let mut project = project(vec![vec![clip(1, 1.0, 4.0)]]);
        project.tracks[0].clips[0].offset = 0.4;
        project.tracks[0].clips[0].fade_in = 1.0;
        let all = Selection::from([1]);
        project.edit_stretch(&all, StretchEdit::Tempo(90.0));
        let clip = &project.tracks[0].clips[0];
        close(clip.stretch.ratio, 0.75);
        close(clip.start, 1.0);
        close(clip.length, 3.0);
        close(clip.offset, 0.3);
        close(clip.fade_in, 0.75);
        // Étirée à la main de moitié, elle garde ce rapport au tempo.
        project.edit_stretch(&all, StretchEdit::Scale(2.0));
        project.set_tempo_at(0.0, 60.0);
        let clip = &project.tracks[0].clips[0];
        close(clip.stretch.ratio, 3.0);
        close(clip.start, 2.0);
        // Sans suivre, plus rien ne bouge.
        project.edit_stretch(&all, StretchEdit::Follow(false));
        project.edit_stretch(&all, StretchEdit::Shift(-20.0));
        project.set_tempo_at(0.0, 120.0);
        let clip = &project.tracks[0].clips[0];
        close(clip.start, 2.0);
        assert_eq!((clip.stretch.semitones, clip.stretch.tempo), (-12.0, None));
        project.edit_stretch(&all, StretchEdit::Reset);
        let clip = &project.tracks[0].clips[0];
        close(clip.length, 4.0);
        close(clip.offset, 0.4);
        assert!(clip.stretch.is_default());
    }

    #[test]
    fn a_clip_takes_the_tempo_of_the_place_it_goes_to() {
        let mut project = project(vec![vec![clip(1, 0.0, 2.0)]]);
        project.edit_stretch(&Selection::from([1]), StretchEdit::Follow(true));
        project.set_tempo_at(16.0, 60.0);
        close(project.tracks[0].clips[0].length, 2.0);
        let copy = project.copy(&Selection::from([1]));
        project.paste(&copy, 10.0);
        let pasted = &project.tracks[0].clips[1];
        close(pasted.length, 4.0);
        close(pasted.stretch.ratio, 2.0);
    }

    #[test]
    fn takes_stay_aligned_when_stretched() {
        let mut project = project(vec![Vec::new()]);
        let looped = Looped {
            start: 1.0,
            end: 3.0,
            length: 2.0,
        };
        let found = passes(1.0, 5.0, Some(looped), None);
        project.add_recorded(0, Path::new("prise.wav"), 1.0, &found);
        let id = project.tracks[0].clips[0].id;
        // Déplacé : le calage des prises ne dépend pas de la place du clip.
        project.clip_mut(id).unwrap().start = 7.0;
        project.edit_stretch(&Selection::from([id]), StretchEdit::Scale(1.5));
        for (take, offset) in [(0, 0.0), (1, 3.0)] {
            let shown = project.tracks[0].clips[0].with_take(take);
            close(shown.offset, offset);
            close(shown.length, 3.0);
            close(shown.stretch.ratio, 1.5);
        }
        // Monté puis défait, tout se recolle.
        let whole = project.clone();
        project.choose_take(0, 8.0..9.0, 0);
        assert_eq!(project.tracks[0].clips.len(), 3);
        project.choose_take(0, 8.0..9.0, 1);
        assert_eq!(project.tracks[0].clips.len(), 1);
        close(
            project.tracks[0].clips[0].offset,
            whole.tracks[0].clips[0].offset,
        );
    }

    #[test]
    fn stretched_clips_are_saved_and_unused_sounds_forgotten() {
        let folder = std::env::temp_dir();
        let path = folder.join(format!("rustudio-etire-{}.wav", std::process::id()));
        drum_loop(&path);
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        project.tracks[0].clips[0].source.clone_from(&path);
        let all = Selection::from([1]);
        project.edit_stretch(&all, StretchEdit::Tempo(90.0));
        project.edit_stretch(&all, StretchEdit::Shift(3.0));
        let clip = &mut project.tracks[0].clips[0];
        clip.tune(&[TunedNote {
            start: 0.25,
            end: 0.5,
            pitch: 57.25,
            shift: -0.25,
            steady: 0.5,
        }]);
        clip.set_volume_points(&[Point {
            time: 0.5,
            value: -6.0,
        }]);
        let volume = clip.volume.clone();
        let file = folder.join(format!("rustudio-etire-{}.rustudio", std::process::id()));
        project.save(&file).unwrap();
        let opened = Project::load(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            opened.tracks[0].clips[0].stretch,
            project.tracks[0].clips[0].stretch
        );
        assert_eq!(opened.tracks[0].clips[0].volume, volume);
        let mut media = Media::default();
        load(&mut media, &project);
        let old = project.tracks[0].clips[0].clone();
        close(
            media.of_clip(&old).unwrap().duration(),
            0.75 * media.get(&path).unwrap().duration(),
        );
        project.edit_stretch(&all, StretchEdit::Scale(1.1));
        assert!(media.is_stretching(&project.tracks[0].clips[0]));
        load(&mut media, &project);
        assert!(media.of_clip(&project.tracks[0].clips[0]).is_some());
        assert!(media.of_clip(&old).is_none());
        std::fs::remove_file(&path).unwrap();
    }
}
