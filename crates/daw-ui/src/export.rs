//! Export du projet : ce qu'on en garde, sa répartition en fichiers et le suivi du
//! rendu.

use daw_core::lang::percent_sign;
use daw_core::{tr, trf};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::MAX_BUSES;
use daw_core::dsp::gain_to_db;
use daw_io::{Encoding, ExportError, ExportJob, ExportProgress, Exported, KBPS, export};
use eframe::egui::{Align2, Checkbox, ComboBox, Context, DragValue, Grid, Window, vec2};
use serde::{Deserialize, Serialize};

use crate::automation::Target;
use crate::media::{Media, file_name};
use crate::plugins::Plugins;
use crate::project::{Bus, GAIN_FLOOR_DB, MasterStrip, Project, Selection, Track, fader_gain};
use crate::sync::full_setup;

const TARGET_LUFS: std::ops::RangeInclusive<f32> = -36.0..=-6.0;
/// Crête vraie que l'export garantit.
const CEILING_DB: f32 = -1.0;
/// Écart de niveau qui mérite d'être signalé.
const FAR_LU: f64 = 0.3;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Span {
    #[default]
    All,
    Loop,
    /// Les clips choisis, seuls.
    Selection,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Division {
    #[default]
    Mix,
    /// Chaque piste passe par ses bus et emporte sa part de leurs effets.
    Tracks,
    /// Ce que le mixage général reçoit : pistes directes, puis bus.
    Buses,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportChoice {
    pub span: Span,
    pub division: Division,
    pub encoding: Encoding,
    /// Débit d'un format avec perte.
    pub kbps: u32,
    /// Garde la crête vraie sous -1 dB.
    pub capped: bool,
    pub leveled: bool,
    pub target_lufs: f32,
}

impl Default for ExportChoice {
    fn default() -> Self {
        Self {
            span: Span::default(),
            division: Division::default(),
            encoding: Encoding::default(),
            kbps: 256,
            capped: true,
            leveled: false,
            target_lufs: -14.0,
        }
    }
}

impl ExportChoice {
    /// Niveau à atteindre. Des fichiers séparés gardent leurs rapports de volume.
    fn target(&self) -> Option<f32> {
        let wanted = self.leveled && self.division == Division::Mix;
        // `max` puis `min` écartent aussi NaN.
        let target = self.target_lufs.max(*TARGET_LUFS.start());
        wanted.then(|| target.min(*TARGET_LUFS.end()))
    }
}

/// Un fichier à rendre. `name` est vide pour le mixage entier.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub name: String,
    pub project: Project,
}

/// Fichiers à rendre, sans ceux qui seraient vides.
pub fn parts(project: &Project, choice: &ExportChoice, selection: &Selection) -> Vec<Part> {
    let mut project = match choice.span {
        Span::Selection => only_selected(project, selection),
        Span::All | Span::Loop => project.clone(),
    };
    project.dissolve_folders();
    let tracks = || project.tracks.iter().enumerate();
    let any_solo = project.tracks.iter().any(|track| track.soloed);
    let audible =
        |track: &Track| !track.muted && (track.soloed || !any_solo) && !track.clips.is_empty();
    let mut parts = Vec::new();
    match choice.division {
        Division::Mix => parts.push(Part {
            name: String::new(),
            project: project.clone(),
        }),
        Division::Tracks => {
            for (index, track) in tracks().filter(|(_, track)| audible(track)) {
                let reached = project.buses_after(|bus| feeds(track, bus));
                parts.push(Part {
                    name: format!("{:02} {}", index + 1, track.name),
                    project: alone(&project, &[index], |bus| reached[bus]),
                });
            }
        }
        Division::Buses => {
            let direct = |track: &Track| audible(track) && track.output.is_none();
            for (index, track) in tracks().filter(|(_, track)| direct(track)) {
                parts.push(Part {
                    name: format!("{:02} {}", index + 1, track.name),
                    project: alone(&project, &[index], |_| false),
                });
            }
            for (index, bus) in project.buses.iter().enumerate() {
                // Ce bus, et ceux qui l'alimentent.
                let before = project.buses_before(index);
                let feeds = |track: &Track| (0..before.len()).any(|b| before[b] && feeds(track, b));
                let sources = tracks().filter(|(_, track)| audible(track) && feeds(track));
                let sources: Vec<_> = sources.map(|(source, _)| source).collect();
                // Un bus qui va dans un autre s'entend dans le fichier de cet autre.
                if bus.muted || bus.output.is_some() || sources.is_empty() {
                    continue;
                }
                let mut project = alone(&project, &sources, |other| before[other]);
                // Le son direct se perd dans un bus coupé.
                let sink = before.iter().position(|kept| !kept);
                let sink = sink.unwrap_or(project.buses.len());
                if sink == project.buses.len() && sink < MAX_BUSES {
                    project.buses.push(silent_bus());
                }
                // Si les seize bus se suivent tous, il n'y a pas de place pour lui.
                if sink < MAX_BUSES {
                    for track in &mut project.tracks {
                        track.output.get_or_insert(sink);
                    }
                    for (other, bus) in project.buses.iter_mut().enumerate() {
                        if other != index && other != sink {
                            bus.output.get_or_insert(sink);
                        }
                    }
                }
                parts.push(Part {
                    name: format!("B{:02} {}", index + 1, bus.name),
                    project,
                });
            }
        }
    }
    parts.retain(|part| part.project.end() > 0.0);
    parts
}

/// Vrai si la piste envoie du son à ce bus.
pub fn feeds(track: &Track, bus: usize) -> bool {
    let mut curves = track.automation.iter();
    track.output == Some(bus)
        || track.send_db(bus) > GAIN_FLOOR_DB
        || track.side_outputs().any(|(_, output)| output == bus)
        || curves.any(|curve| curve.target == Target::Send(bus))
}

fn silent_bus() -> Bus {
    Bus {
        muted: true,
        ..Default::default()
    }
}

/// Projet réduit à ces pistes, à celles qui les pilotent et aux bus gardés. Sans
/// limiteur ni effets sur le mixage général : ils réagiraient à chaque fichier
/// séparément.
fn alone(project: &Project, tracks: &[usize], kept: impl Fn(usize) -> bool) -> Project {
    let buses = project.buses.iter().enumerate();
    let buses = buses.map(|(index, bus)| {
        if kept(index) {
            bus.clone()
        } else {
            silent_bus()
        }
    });
    let mut limiter = project.limiter;
    limiter.enabled = false;
    let mut alone = Project {
        buses: buses.collect(),
        master: MasterStrip::default(),
        limiter,
        ..project.clone()
    };
    alone.keep_tracks(tracks);
    for track in &mut alone.tracks {
        track.soloed = false;
    }
    alone
}

fn only_selected(project: &Project, selection: &Selection) -> Project {
    let mut project = project.clone();
    for track in &mut project.tracks {
        let before = track.clips.len();
        track.clips.retain(|clip| selection.contains(&clip.id));
        if track.clips.is_empty() {
            *track = Track {
                name: std::mem::take(&mut track.name),
                folder: track.folder,
                muted: track.muted,
                soloed: track.soloed,
                ..Default::default()
            };
        } else if track.clips.len() < before {
            // Le rendu d'une piste gelée contient tous ses clips.
            track.frozen = None;
        }
    }
    project
}

/// Fenêtre de choix. Renvoie vrai quand l'utilisateur valide.
pub fn show_window(
    ctx: &Context,
    open: &mut bool,
    choice: &mut ExportChoice,
    project: &Project,
    selection: &Selection,
    ready: bool,
) -> bool {
    let mut confirmed = false;
    let selected = project.clips().any(|clip| selection.contains(&clip.id));
    let spans = [
        (Span::All, tr!("Tout le projet", "Whole project"), true),
        (
            Span::Loop,
            tr!("La boucle", "The loop"),
            project.loop_range.is_set(),
        ),
        (
            Span::Selection,
            tr!("Les clips choisis, seuls", "Selected clips only"),
            selected,
        ),
    ];
    if !spans
        .iter()
        .any(|(span, _, usable)| *span == choice.span && *usable)
    {
        choice.span = Span::All;
    }
    Window::new(tr!("Exporter", "Export"))
        .open(open)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            Grid::new("export")
                .num_columns(2)
                .spacing(vec2(16.0, 10.0))
                .show(ui, |ui| {
                    ui.label(tr!("Étendue", "Range"));
                    ui.vertical(|ui| {
                        for (span, name, usable) in spans {
                            ui.add_enabled_ui(usable, |ui| {
                                ui.radio_value(&mut choice.span, span, name);
                            });
                        }
                    });
                    ui.end_row();
                    ui.label(tr!("Fichiers", "Files"));
                    ui.vertical(|ui| {
                        ui.radio_value(
                            &mut choice.division,
                            Division::Mix,
                            tr!("Un seul, le mixage", "Just one, the mix"),
                        );
                        ui.radio_value(
                            &mut choice.division,
                            Division::Tracks,
                            tr!(
                                "Un par piste, effets de bus compris",
                                "One per track, bus effects included"
                            ),
                        )
                        .on_hover_text(tr!(
                            "Chaque piste emporte sa part de l'écho et de la réverbération des \
                             bus.",
                            "Each track carries its share of the echo and reverb of the buses."
                        ));
                        ui.radio_value(
                            &mut choice.division,
                            Division::Buses,
                            tr!(
                                "Un par piste directe et un par bus",
                                "One per direct track and one per bus"
                            ),
                        )
                        .on_hover_text(tr!(
                            "Les pistes envoyées dans un bus sont réunies dans son fichier. \
                             Additionnés, ces fichiers redonnent le mixage, sans les effets du \
                             mixage général ni le limiteur.",
                            "Tracks sent to a bus are gathered in its file. Added together, these \
                             files give the mix back, without the master effects or the limiter."
                        ));
                    });
                    ui.end_row();
                    ui.label("Format");
                    ComboBox::from_id_salt("encoding")
                        .selected_text(choice.encoding.name())
                        .height(300.0)
                        .show_ui(ui, |ui| {
                            for encoding in Encoding::ALL {
                                ui.selectable_value(
                                    &mut choice.encoding,
                                    encoding,
                                    encoding.name(),
                                );
                            }
                        });
                    ui.end_row();
                    if choice.encoding.is_lossy() {
                        ui.label(tr!("Débit", "Bitrate"));
                        ComboBox::from_id_salt("kbps")
                            .selected_text(format!("{} kbit/s", choice.kbps))
                            .show_ui(ui, |ui| {
                                for kbps in KBPS {
                                    ui.selectable_value(
                                        &mut choice.kbps,
                                        kbps,
                                        format!("{kbps} kbit/s"),
                                    );
                                }
                            });
                        ui.end_row();
                    }
                    ui.label(tr!("Crêtes", "Peaks"));
                    let mut capped = choice.capped || choice.target().is_some();
                    let ceiling = ui.add_enabled(
                        choice.target().is_none(),
                        Checkbox::new(
                            &mut capped,
                            tr!(
                                "Jamais au-dessus de -1 dB en crête vraie",
                                "Never above -1 dB true peak"
                            ),
                        ),
                    );
                    if ceiling
                        .on_hover_text(tr!(
                            "Le fichier est mesuré une fois écrit, et décodé s'il est compressé. \
                             S'il dépasse, un limiteur retient ses crêtes ; sinon, le son n'est \
                             pas modifié.",
                            "The file is measured once written, and decoded if it is compressed. \
                             If it goes over, a limiter holds its peaks back; otherwise the sound \
                             is left untouched."
                        ))
                        .on_disabled_hover_text(tr!(
                            "Toujours, quand un niveau est visé.",
                            "Always, when a level is targeted."
                        ))
                        .changed()
                    {
                        choice.capped = capped;
                    }
                    ui.end_row();
                    ui.label(tr!("Niveau", "Level"));
                    ui.add_enabled_ui(choice.division == Division::Mix, |ui| {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut choice.leveled, tr!("Viser", "Target"))
                                .on_hover_text(tr!(
                                    "Règle le volume du fichier. Ses crêtes vraies restent sous \
                                     -1 dB.",
                                    "Sets the volume of the file. Its true peaks stay below -1 \
                                     dB."
                                ))
                                .on_disabled_hover_text(tr!(
                                    "Des fichiers séparés gardent leurs rapports de volume.",
                                    "Separate files keep their relative volumes."
                                ));
                            let value = DragValue::new(&mut choice.target_lufs)
                                .range(TARGET_LUFS)
                                .speed(0.1)
                                .fixed_decimals(1)
                                .suffix(" LUFS");
                            ui.add_enabled(choice.leveled, value);
                        });
                    });
                    ui.end_row();
                });
            ui.add_space(6.0);
            confirmed = ui
                .add_enabled_ui(ready, |ui| ui.button(tr!("Exporter…", "Export…")).clicked())
                .inner;
        });
    if confirmed {
        *open = false;
    }
    confirmed
}

/// Fichier en cours de rendu.
struct Current {
    path: PathBuf,
    /// Durée attendue, hors fin des effets.
    frames: u64,
    progress: Arc<ExportProgress>,
    result: Receiver<Result<Exported, ExportError>>,
}

/// Export en cours : un fichier à la fois, pour ne charger qu'un jeu de plugins.
pub struct Exporting {
    choice: ExportChoice,
    sample_rate: u32,
    /// En secondes ; la fin seulement si la coupe est nette.
    range: (f64, Option<f64>),
    waiting: VecDeque<(PathBuf, Project)>,
    /// Fichier ou dossier montré à la fin.
    place: PathBuf,
    current: Option<Current>,
    total: usize,
    peak: f32,
    true_peak: f32,
    /// Du dernier fichier.
    loudness: Option<f64>,
}

impl Exporting {
    pub fn new(
        project: &Project,
        choice: ExportChoice,
        selection: &Selection,
        sample_rate: u32,
        place: PathBuf,
        files: Vec<(PathBuf, Project)>,
    ) -> Self {
        let range = match choice.span {
            Span::All => (0.0, None),
            Span::Loop => (project.loop_range.start, Some(project.loop_range.end)),
            Span::Selection => {
                let chosen = project.clips().filter(|clip| selection.contains(&clip.id));
                let start = chosen.map(|clip| clip.start).fold(f64::INFINITY, f64::min);
                (if start.is_finite() { start } else { 0.0 }, None)
            }
        };
        Self {
            choice,
            sample_rate,
            range,
            total: files.len(),
            waiting: files.into(),
            place,
            current: None,
            peak: 0.0,
            true_peak: 0.0,
            loudness: None,
        }
    }

    pub fn cancel(&mut self) {
        self.waiting.clear();
        if let Some(current) = &self.current {
            current.progress.cancel();
        }
    }

    pub fn label(&self) -> String {
        let Some(current) = &self.current else {
            return "Export".to_owned();
        };
        let done = current.progress.frames() * 100 / current.frames.max(1);
        let state = if done < 100 {
            format!("{done}{}", percent_sign())
        } else {
            tr!("finition", "finishing").to_owned()
        };
        if self.total == 1 {
            trf!("Export : {state}", "Export: {state}")
        } else {
            let number = self.total - self.waiting.len();
            trf!("Export {number}/{} : {state}", "Export {number}/{}: {state}"; self.total)
        }
    }

    /// Relève le fichier fini et lance le suivant. `rate` : taux du moteur, s'il
    /// tourne. Renvoie le message final ; une erreur interrompt tout.
    pub fn update(
        &mut self,
        ctx: &Context,
        media: &Media,
        plugins: &mut Plugins,
        rate: Option<u32>,
    ) -> Option<Result<String, String>> {
        if let Some(current) = &self.current {
            match current.result.try_recv() {
                Err(TryRecvError::Empty) => return None,
                Ok(Ok(exported)) => {
                    self.peak = self.peak.max(exported.peak);
                    self.true_peak = self.true_peak.max(exported.true_peak);
                    self.loudness = exported.loudness;
                    self.current = None;
                }
                Ok(Err(ExportError::Cancelled)) => {
                    return Some(Ok(tr!("Export abandonné.", "Export cancelled.").to_owned()));
                }
                Ok(Err(error)) => {
                    let name = file_name(&current.path);
                    return Some(Err(format!("{name} : {error}.")));
                }
                Err(TryRecvError::Disconnected) => {
                    return Some(Err(tr!(
                        "L'export s'est arrêté.",
                        "The export has stopped."
                    )
                    .to_owned()));
                }
            }
        }
        let Some((path, project)) = self.waiting.pop_front() else {
            return Some(self.summary());
        };
        match self.start(ctx, path, &project, media, plugins, rate) {
            Ok(()) => None,
            Err(error) => Some(Err(trf!(
                "Export refusé : {error}.",
                "Export refused: {error}."
            ))),
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        path: PathBuf,
        project: &Project,
        media: &Media,
        plugins: &mut Plugins,
        rate: Option<u32>,
    ) -> Result<(), String> {
        if rate != Some(self.sample_rate) {
            return Err(tr!("la sortie audio a changé", "the audio output has changed").to_owned());
        }
        // Un export où il manque des sons doit être refusé, pas incomplet.
        let missing = project.files().find(|file| media.get(file).is_none());
        let mut clips = project.clips().filter(|clip| !clip.is_midi());
        let unready = clips.find(|clip| media.of_clip(clip).is_none());
        if let Some(file) = missing.or(unready.map(|clip| clip.source.as_path())) {
            return Err(
                trf!("{} est illisible ou introuvable", "{} is unreadable or not found"; file_name(file)),
            );
        }
        let mut setup = full_setup(project, media, self.sample_rate);
        setup.extend(plugins.offline(project, self.sample_rate)?);
        let frame = |seconds: f64| (seconds * f64::from(self.sample_rate)).round() as u64;
        let (start, end) = (frame(self.range.0), self.range.1.map(frame));
        let job = ExportJob {
            sample_rate: self.sample_rate,
            setup,
            master_gain: fader_gain(project.master_db),
            start,
            end,
            encoding: self.choice.encoding,
            kbps: self.choice.kbps,
            target_lufs: self.choice.target(),
            capped: self.choice.capped,
        };
        let progress = Arc::new(ExportProgress::default());
        let (sender, result) = channel();
        let (target, shared, ctx) = (path.clone(), Arc::clone(&progress), ctx.clone());
        std::thread::spawn(move || {
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(export(&target, job, &shared));
            ctx.request_repaint();
        });
        self.current = Some(Current {
            path,
            frames: end
                .unwrap_or_else(|| frame(project.end()))
                .saturating_sub(start),
            progress,
            result,
        });
        Ok(())
    }

    fn summary(&self) -> Result<String, String> {
        let place = self.place.display();
        let true_peak = gain_to_db(self.true_peak);
        let capped = self.choice.capped || self.choice.target().is_some();
        if capped && true_peak > CEILING_DB {
            return Err(trf!(
                "Exporté : {place}, mais la crête vraie atteint {true_peak:.1} dB. \
                 Choisissez un débit plus élevé.",
                "Exported: {place}, but the true peak reaches {true_peak:.1} dB. \
                 Choose a higher bitrate."
            ));
        }
        let clips = !capped && self.choice.encoding != Encoding::Wav32;
        if clips && self.peak > 1.0 {
            return Err(trf!(
                "Exporté : {place}, mais saturé de {:.1} dB. Baissez le volume général.", "Exported: {place}, but clipped by {:.1} \
                                                                                           dB. Turn the master volume down.";
                gain_to_db(self.peak)
            ));
        }
        if self.total > 1 {
            return Ok(
                trf!("{} fichiers exportés : {place}", "{} files exported: {place}"; self.total),
            );
        }
        let Some(loudness) = self.loudness else {
            return Ok(trf!("Exporté : {place}", "Exported: {place}"));
        };
        let target = self.choice.target().map(f64::from);
        let missed = target.filter(|target| (target - loudness).abs() > FAR_LU);
        let missed = missed.map_or(String::new(), |target| {
            trf!(", au lieu de {target:.1}", ", instead of {target:.1}")
        });
        Ok(trf!(
            "Exporté : {place} ({loudness:.1} LUFS{missed}, crête vraie {true_peak:.1} dB)",
            "Exported: {place} ({loudness:.1} LUFS{missed}, true peak {true_peak:.1} dB)"
        ))
    }
}

/// Premier nom de dossier libre, pour ne jamais mêler deux exports.
pub fn free_folder(parent: &Path, name: &str) -> PathBuf {
    let mut names = (1..).map(|number| match number {
        1 => name.to_owned(),
        _ => format!("{name} {number}"),
    });
    let free = names.find(|name| !parent.join(name).exists());
    parent.join(free.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve::Point;
    use crate::media::LoadedAudio;
    use crate::project::tests::{clip, project};
    use daw_core::effects::EffectSettings;
    use daw_core::{AudioClip, render_offline};

    const RATE: u32 = 48_000;

    fn media() -> Media {
        let mut media = Media::default();
        let wave = |step: f32| {
            let samples = (0..48_000).map(|frame| (frame as f32 * step).sin() * 0.3);
            LoadedAudio::in_memory(AudioClip::mono(samples.collect()), RATE)
        };
        media.insert(Path::new("clip.wav"), wave(0.05));
        media.insert(Path::new("autre.wav"), wave(0.013));
        media
    }

    fn render(project: &Project, media: &Media) -> Vec<f32> {
        let mut output = Vec::new();
        let setup = full_setup(project, media, RATE);
        render_offline(RATE, setup, fader_gain(project.master_db), |left, right| {
            for (left, right) in left.iter().zip(right) {
                output.extend([*left, *right]);
            }
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        output
    }

    fn sum(parts: &[Part], media: &Media, length: usize) -> Vec<f32> {
        let mut total = vec![0.0; length];
        for part in parts {
            for (total, sample) in total.iter_mut().zip(render(&part.project, media)) {
                *total += sample;
            }
        }
        total
    }

    fn assert_same(found: &[f32], expected: &[f32]) {
        let gaps = found.iter().zip(expected).map(|(a, b)| (a - b).abs());
        let gap = gaps.fold(0.0, f32::max);
        assert!(gap < 1.0e-3, "écart de {gap}");
    }

    /// Pistes directes, dans un bus, dans les deux, coupée ; départ sur une courbe.
    fn routed() -> Project {
        let mut second = clip(2, 0.25, 0.75);
        second.source = "autre.wav".into();
        let mut project = project(vec![
            vec![clip(1, 0.0, 1.0)],
            vec![second],
            vec![clip(3, 0.5, 0.5)],
            vec![clip(4, 0.0, 1.0)],
        ]);
        project.master_db = -3.0;
        project.add_bus();
        project.add_bus();
        project.tracks[0].pan = -0.5;
        project.tracks[0].set_send(1, -6.0);
        project.tracks[1].output = Some(0);
        project.tracks[1].effects.eq.enabled = true;
        project.tracks[2]
            .automation
            .push(crate::automation::Automation {
                target: Target::Send(0),
                points: vec![
                    Point {
                        time: 0.5,
                        value: -20.0,
                    },
                    Point {
                        time: 1.0,
                        value: 0.0,
                    },
                ],
            });
        project.tracks[3].muted = true;
        project.buses[0].gain_db = -4.0;
        project.buses[1].effects.echo.enabled = true;
        project
    }

    #[test]
    fn separate_files_add_up_to_the_mix() {
        let media = media();
        let mut project = routed();
        let choice = |division| ExportChoice {
            division,
            ..Default::default()
        };
        let none = Selection::new();
        let mix = render(&project, &media);
        assert!(mix.iter().any(|sample| sample.abs() > 0.2));
        // Le limiteur n'agit que sur le mixage.
        project.limiter.enabled = true;

        let tracks = parts(&project, &choice(Division::Tracks), &none);
        assert_eq!(tracks.len(), 3);
        assert_same(&sum(&tracks, &media, mix.len()), &mix);

        let groups = parts(&project, &choice(Division::Buses), &none);
        let names: Vec<_> = groups.iter().map(|part| &part.name[..3]).collect();
        assert_eq!(names, ["01 ", "03 ", "B01", "B02"]);
        assert_same(&sum(&groups, &media, mix.len()), &mix);

        // Un compresseur de bus réagit à la somme : seuls les fichiers de bus suivent.
        project.limiter.enabled = false;
        project.buses[0].effects.compressor.enabled = true;
        project.buses[0].effects.compressor.threshold_db = -40.0;
        // Son avance retarde ce fichier-là et le mixage, pas les pistes directes.
        project.buses[0].effects.compressor.lookahead = true;
        let mix = render(&project, &media);
        let groups = parts(&project, &choice(Division::Buses), &none);
        assert_same(&sum(&groups, &media, mix.len()), &mix);

        project.tracks[1].soloed = true;
        let solo = parts(&project, &choice(Division::Tracks), &none);
        assert_eq!(solo.len(), 1);
        assert_same(&sum(&solo, &media, mix.len()), &render(&project, &media));

        // Le solo et le muet d'un dossier comptent comme ceux de ses pistes.
        project.tracks[1].soloed = false;
        project.buses[0].effects.compressor.enabled = false;
        project.add_folder("Dossier".to_owned(), &[1, 2]);
        project.folders[0].soloed = true;
        let solo = parts(&project, &choice(Division::Tracks), &none);
        assert_eq!(solo.len(), 2);
        assert_same(&sum(&solo, &media, mix.len()), &render(&project, &media));
        project.folders[0].muted = true;
        assert!(parts(&project, &choice(Division::Tracks), &none).is_empty());
    }

    #[test]
    fn a_driven_track_keeps_its_driver_in_its_own_file() {
        let media = media();
        let mut project = routed();
        // La piste 1 et le premier bus suivent la piste 3, muette ; la 0 suit la 2.
        let drive = |effects: &mut EffectSettings, key| {
            let compressor = &mut effects.compressor;
            (compressor.enabled, compressor.threshold_db) = (true, -40.0);
            compressor.key = Some(key);
        };
        drive(&mut project.tracks[1].effects, 3);
        drive(&mut project.tracks[0].effects, 2);
        let without_bus = project.clone();
        drive(&mut project.buses[0].effects, 3);
        let choice = |division| ExportChoice {
            division,
            ..Default::default()
        };
        let none = Selection::new();
        let mix = render(&project, &media);
        // Un pilote extérieur au bus rend même la somme des pistes exacte.
        for division in [Division::Tracks, Division::Buses] {
            let files = parts(&project, &choice(division), &none);
            assert_same(&sum(&files, &media, mix.len()), &mix);
        }
        let free = render(&without_bus, &media);
        assert!(free.iter().zip(&mix).any(|(a, b)| (a - b).abs() > 0.02));

        // Les effets du mixage général ne valent que pour lui.
        project.master.effects.saturation.enabled = true;
        let files = parts(&project, &choice(Division::Tracks), &none);
        assert_same(&sum(&files, &media, mix.len()), &mix);
        let whole = parts(&project, &choice(Division::Mix), &none);
        assert!(whole[0].project.master.effects.saturation.enabled);
    }

    #[test]
    fn chained_buses_also_add_up_to_the_mix() {
        let media = media();
        let mut project = routed();
        project.add_bus();
        project.add_bus();
        // Le 0 va dans le 2, qui part vers le 3 et le mixage ; le 1 s'entend et part dans le 2.
        project.buses[0].output = Some(2);
        project.buses[1].set_send(2, -3.0);
        project.buses[2].set_send(3, -9.0);
        project.buses[2].pan = 0.4;
        project.tracks[2].output = Some(3);
        let mix = render(&project, &media);
        for (division, expected) in [
            (Division::Tracks, &["01 ", "02 ", "03 "][..]),
            (Division::Buses, &["01 ", "B02", "B03", "B04"]),
        ] {
            let choice = ExportChoice {
                division,
                ..Default::default()
            };
            let files = parts(&project, &choice, &Selection::new());
            let names: Vec<_> = files.iter().map(|part| &part.name[..3]).collect();
            assert_eq!(names, expected);
            assert_same(&sum(&files, &media, mix.len()), &mix);
        }
    }

    #[test]
    fn a_single_bus_also_gets_its_own_file() {
        let media = media();
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        project.add_bus();
        project.tracks[0].set_send(0, -6.0);
        let mix = render(&project, &media);
        let choice = ExportChoice {
            division: Division::Buses,
            ..Default::default()
        };
        let files = parts(&project, &choice, &Selection::new());
        assert_eq!(files.len(), 2);
        assert_same(&sum(&files, &media, mix.len()), &mix);
    }

    #[test]
    fn a_separate_output_gives_its_bus_a_file() {
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        project.add_bus();
        project.add_bus();
        let mut slot = crate::plugins::missing(1);
        slot.outputs.insert(2, 1);
        project.tracks[0].instrument_plugin = Some(slot);
        let choice = ExportChoice {
            division: Division::Buses,
            ..Default::default()
        };
        let files = parts(&project, &choice, &Selection::new());
        let names: Vec<_> = files.iter().map(|part| &part.name[..3]).collect();
        assert_eq!(names, ["01 ", "B02"]);
        // La sortie séparée se perd dans le premier, le son direct dans le second.
        assert!(files[0].project.buses[1].muted);
        assert!(!files[1].project.buses[1].muted);
        assert_eq!(files[1].project.tracks[0].output, Some(0));
        assert!(files[1].project.buses[0].muted);
    }

    #[test]
    fn chosen_clips_are_exported_alone() {
        let mut project = project(vec![
            vec![clip(1, 0.0, 1.0), clip(2, 2.0, 1.0)],
            vec![clip(3, 0.0, 9.0)],
        ]);
        for track in &mut project.tracks {
            track.frozen = Some("gel.wav".into());
        }
        let choice = ExportChoice {
            span: Span::Selection,
            ..Default::default()
        };
        let files = parts(&project, &choice, &Selection::from([2]));
        let kept = &files[0].project;
        assert_eq!(kept.clips().map(|clip| clip.id).collect::<Vec<_>>(), [2]);
        assert!(kept.tracks.iter().all(|track| track.frozen.is_none()));
        let exporting = Exporting::new(
            &project,
            choice.clone(),
            &Selection::from([2]),
            RATE,
            PathBuf::new(),
            Vec::new(),
        );
        assert_eq!(exporting.range, (2.0, None));
        let whole = parts(&project, &choice, &Selection::from([1, 2]));
        assert!(whole[0].project.tracks[0].frozen.is_some());
        assert!(parts(&project, &choice, &Selection::new()).is_empty());
    }

    #[test]
    fn a_job_writes_every_file_then_reports() {
        let media = media();
        let ctx = Context::default();
        let mut plugins = Plugins::new(&ctx);
        let folder = std::env::temp_dir().join(format!("rustudio-lot-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_ne!(
            free_folder(&std::env::temp_dir(), &file_name(&folder)),
            folder
        );
        let choice = ExportChoice {
            division: Division::Tracks,
            encoding: Encoding::Flac24,
            ..Default::default()
        };
        let (project, none) = (routed(), Selection::new());
        let run = |rate, plugins: &mut Plugins| {
            let parts = parts(&project, &choice, &none).into_iter();
            let files = parts.map(|part| (folder.join(part.name + ".flac"), part.project));
            let files = files.collect();
            let place = folder.clone();
            let mut job = Exporting::new(&project, choice.clone(), &none, RATE, place, files);
            loop {
                if let Some(result) = job.update(&ctx, &media, plugins, Some(rate)) {
                    break result;
                }
                std::thread::yield_now();
            }
        };
        assert!(run(44_100, &mut plugins).is_err());
        let result = run(RATE, &mut plugins);
        let written = std::fs::read_dir(&folder).unwrap().count();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(result.unwrap().starts_with("3 fichiers"));
        assert_eq!(written, 3);
    }
}
