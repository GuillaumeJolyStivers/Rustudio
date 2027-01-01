//! Modèles de projet et de piste : des projets rangés dans le dossier des réglages.
//!
//! Un modèle de piste est un projet d'une seule piste, avec les bus qu'elle utilise.

use daw_core::{lang::Text, tr, trf};
use std::path::{Path, PathBuf};

use daw_core::effects::{EchoSettings, ReverbSettings};
use daw_core::synth::{SynthSettings, Wave};
use daw_core::{MAX_BUSES, MAX_TRACKS};
use eframe::egui::{Align2, Button, Context, Id, Modal, ScrollArea, TextEdit, Ui, Window, vec2};

use crate::export::feeds;
use crate::links;
use crate::media::safe_name;
use crate::project::{Bus, LoopRange, Project, Track};

/// Modèles fournis : nom, contenu, description.
type BuiltIn = (Text, fn() -> Project, Text);
const BUILT_IN: [BuiltIn; 2] = [
    (
        Text("Chanson", "Song"),
        song,
        Text(
            "Batterie, basse, claviers, guitare et voix, rangés en dossiers, avec \
             un bus de réverbération",
            "Drums, bass, keys, guitar and vocals, sorted into folders, with a reverb bus",
        ),
    ),
    (
        Text("Boucle électronique", "Electronic loop"),
        groove,
        Text(
            "Quatre mesures en boucle : rythme, basse qui s'efface sous lui, nappe et mélodie",
            "Four looping bars: rhythm, a bass that ducks under it, pad and melody",
        ),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    Track,
    Project,
}

impl Kind {
    fn folder(self) -> &'static str {
        match self {
            Self::Track => "Pistes",
            Self::Project => "Projets",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Self::Track => "piste",
            Self::Project => "rustudio",
        }
    }
}

/// Modèle en attente de son nom.
struct Naming {
    kind: Kind,
    name: String,
    content: Box<Project>,
    focused: bool,
}

#[derive(Default)]
pub struct Templates {
    /// `None` : aucun dossier où écrire.
    folder: Option<PathBuf>,
    /// Noms, par ordre alphabétique.
    tracks: Vec<String>,
    projects: Vec<String>,
    naming: Option<Naming>,
    /// Fenêtre de rangement.
    pub open: bool,
    /// Modèle dont la suppression attend un second clic.
    doomed: Option<(Kind, String)>,
}

impl Templates {
    pub fn new(folder: Option<PathBuf>) -> Self {
        let mut templates = Self {
            folder,
            ..Default::default()
        };
        templates.refresh();
        templates
    }

    /// Relit les noms sur le disque.
    pub fn refresh(&mut self) {
        self.tracks = self.list(Kind::Track);
        self.projects = self.list(Kind::Project);
    }

    fn list(&self, kind: Kind) -> Vec<String> {
        let folder = self
            .folder
            .as_ref()
            .map(|folder| folder.join(kind.folder()));
        let entries = folder.and_then(|folder| std::fs::read_dir(folder).ok());
        let paths = entries.into_iter().flatten().flatten().map(|e| e.path());
        let known = paths.filter(|path| {
            let extension = path.extension().and_then(|extension| extension.to_str());
            extension == Some(kind.extension())
        });
        let mut names: Vec<_> = known
            .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
            .collect();
        names.sort_by_key(|name| name.to_lowercase());
        names
    }

    fn names(&self, kind: Kind) -> &[String] {
        match kind {
            Kind::Track => &self.tracks,
            Kind::Project => &self.projects,
        }
    }

    fn path(&self, kind: Kind, name: &str) -> Result<PathBuf, String> {
        let folder = self.folder.as_ref();
        let folder = folder.ok_or(tr!(
            "dossier des réglages introuvable",
            "settings folder not found"
        ))?;
        let file = format!("{name}.{}", kind.extension());
        Ok(folder.join(kind.folder()).join(file))
    }

    fn save(&mut self, kind: Kind, name: &str, content: &Project) -> Result<(), String> {
        let path = self.path(kind, name)?;
        let folder = path.parent().unwrap_or(Path::new(""));
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        content.save(&path)?;
        self.refresh();
        Ok(())
    }

    fn delete(&mut self, kind: Kind, name: &str) -> Result<(), String> {
        let deleted = std::fs::remove_file(self.path(kind, name)?);
        self.refresh();
        deleted.map_err(|error| format!("{name} : {error}"))
    }

    /// Projet du modèle de ce rang, fournis d'abord.
    pub fn project(&self, rank: usize) -> Result<Project, String> {
        if let Some((_, build, _)) = BUILT_IN.get(rank) {
            return Ok(build());
        }
        self.load(Kind::Project, rank - BUILT_IN.len())
    }

    pub fn track(&self, rank: usize) -> Result<Project, String> {
        self.load(Kind::Track, rank)
    }

    fn load(&self, kind: Kind, rank: usize) -> Result<Project, String> {
        let name = self
            .names(kind)
            .get(rank)
            .ok_or(tr!("modèle introuvable", "template not found"))?;
        let project = self.path(kind, name).and_then(|path| Project::load(&path));
        project.map_err(|error| format!("{name} : {error}"))
    }

    /// Un bouton par modèle de projet. Renvoie le rang choisi.
    pub fn project_buttons(&self, ui: &mut Ui) -> Option<usize> {
        let mut chosen = None;
        for (rank, (name, _, hint)) in BUILT_IN.iter().enumerate() {
            if ui.button(name.get()).on_hover_text(hint.get()).clicked() {
                chosen = Some(rank);
            }
        }
        for (rank, name) in self.projects.iter().enumerate() {
            if ui.button(name).clicked() {
                chosen = Some(BUILT_IN.len() + rank);
            }
        }
        chosen
    }

    /// Un bouton par modèle de piste. Renvoie le rang choisi.
    pub fn track_buttons(&self, ui: &mut Ui) -> Option<usize> {
        if self.tracks.is_empty() {
            ui.weak(tr!(
                "Clic droit sur le nom d'une piste pour en faire un modèle",
                "Right-click the name of a track to make a template from it"
            ));
        }
        let mut chosen = None;
        for (rank, name) in self.tracks.iter().enumerate() {
            if ui.button(name).clicked() {
                chosen = Some(rank);
            }
        }
        chosen
    }

    /// Demande un nom, puis enregistre ce modèle.
    pub fn ask(&mut self, kind: Kind, name: &str, content: Project) {
        self.naming = Some(Naming {
            kind,
            name: name.to_owned(),
            content: Box::new(content),
            focused: false,
        });
    }

    /// Fenêtres des modèles. Renvoie ce qu'il faut annoncer.
    pub fn show(&mut self, ctx: &Context) -> Option<Result<String, String>> {
        let deleted = self.show_list(ctx);
        self.show_naming(ctx).or(deleted.map(Err))
    }

    fn show_naming(&mut self, ctx: &Context) -> Option<Result<String, String>> {
        let mut naming = self.naming.take()?;
        let known = match naming.kind {
            Kind::Track => &self.tracks,
            Kind::Project => &self.projects,
        };
        let (mut confirmed, mut closed) = (false, false);
        let modal = Modal::new(Id::unique("template")).show(ctx, |ui| {
            ui.heading(match naming.kind {
                Kind::Track => tr!("Modèle de piste", "Track template"),
                Kind::Project => tr!("Modèle de projet", "Project template"),
            });
            ui.label(match naming.kind {
                Kind::Track => {
                    tr!(
                        "Garde l'instrument, les effets, les plugins et les bus de la piste, \
                         sans ses clips.",
                        "Keeps the instrument, effects, plugins and buses of the track, \
                         without its clips."
                    )
                }
                Kind::Project => {
                    tr!(
                        "Garde tout le projet, clips compris. Les fichiers audio restent où \
                         ils sont.",
                        "Keeps the whole project, clips included. Audio files stay where they \
                         are."
                    )
                }
            });
            ui.add_space(6.0);
            let field = TextEdit::singleline(&mut naming.name)
                .hint_text(tr!("Nom du modèle", "Name of the template"));
            let field = ui.add(field.desired_width(360.0));
            if !naming.focused {
                naming.focused = true;
                field.request_focus();
            }
            let entered =
                field.lost_focus() && ui.input(|input| input.key_pressed(eframe::egui::Key::Enter));
            let name = safe_name(&naming.name);
            // Windows et macOS ne distinguent pas la casse.
            let same = |known: &String| known.to_lowercase() == name.to_lowercase();
            let replaces = known.iter().any(same);
            if replaces {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    tr!(
                        "Un modèle de ce nom existe déjà : il sera remplacé.",
                        "A template with this name already exists: it will be replaced."
                    ),
                );
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if replaces {
                    tr!("Remplacer", "Replace")
                } else {
                    tr!("Enregistrer", "Save")
                };
                let clicked = ui
                    .add_enabled(!name.is_empty(), Button::new(label))
                    .clicked();
                // Remplacer demande un vrai clic.
                confirmed = clicked || (entered && !name.is_empty() && !replaces);
                closed = ui.button(tr!("Annuler", "Cancel")).clicked();
            });
        });
        if confirmed {
            let name = safe_name(&naming.name);
            let saved = self.save(naming.kind, &name, &naming.content);
            return Some(match saved {
                Ok(()) => Ok(trf!(
                    "Modèle « {name} » enregistré.",
                    "Template “{name}” saved."
                )),
                Err(error) => Err(trf!(
                    "Modèle non enregistré : {error}.",
                    "Template not saved: {error}."
                )),
            });
        }
        if !closed && !modal.should_close() {
            self.naming = Some(naming);
        }
        None
    }

    fn show_list(&mut self, ctx: &Context) -> Option<String> {
        if !self.open {
            self.doomed = None;
            return None;
        }
        let mut open = true;
        let mut deleted = None;
        Window::new(tr!("Mes modèles", "My templates"))
            .open(&mut open)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_min_width(260.0);
                ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for (kind, title) in [
                        (Kind::Project, tr!("Projets", "Projects")),
                        (Kind::Track, tr!("Pistes", "Tracks")),
                    ] {
                        ui.strong(title);
                        let names = match kind {
                            Kind::Track => &self.tracks,
                            Kind::Project => &self.projects,
                        };
                        if names.is_empty() {
                            ui.weak(tr!("Aucun", "None"));
                        }
                        for name in names {
                            ui.horizontal(|ui| {
                                let this = Some((kind, name.clone()));
                                let doomed = self.doomed == this;
                                let label = if doomed {
                                    tr!("Supprimer pour de bon", "Delete for good")
                                } else {
                                    tr!("Supprimer", "Delete")
                                };
                                if ui.button(label).clicked() {
                                    if doomed {
                                        deleted.clone_from(&this);
                                        self.doomed = None;
                                    } else {
                                        self.doomed = this;
                                    }
                                }
                                ui.label(name);
                            });
                        }
                        ui.add_space(6.0);
                    }
                });
            });
        self.open = open;
        let (kind, name) = deleted?;
        self.delete(kind, &name).err()
    }
}

impl Project {
    /// Modèle tiré d'une piste, avec les seuls bus qu'elle utilise.
    pub fn track_template(&self, index: usize) -> Option<Self> {
        let mut track = self.tracks.get(index)?.clone();
        track.clips.clear();
        track.automation.clear();
        let slots = track.instrument_plugin.iter_mut().chain(&mut track.plugins);
        slots.for_each(|slot| slot.automation.clear());
        let slots = track.instrument_plugin.iter_mut().chain(&mut track.plugins);
        links::forget(&mut track.links, slots);
        track.effects.compressor.key = None;
        (track.muted, track.soloed) = (false, false);
        (track.frozen, track.folder, track.input) = (None, None, None);
        let mut template = Self {
            tracks: vec![track],
            buses: self.buses.clone(),
            ..Default::default()
        };
        let used = template.buses_after(|bus| feeds(&template.tracks[0], bus));
        for bus in (0..template.buses.len()).rev() {
            if !used[bus] {
                template.remove_bus(bus);
            }
        }
        for bus in &mut template.buses {
            bus.automation.clear();
            bus.plugins
                .iter_mut()
                .for_each(|slot| slot.automation.clear());
            links::forget(&mut bus.links, bus.plugins.iter_mut());
            bus.effects.compressor.key = None;
            bus.muted = false;
        }
        Some(template)
    }

    /// Ajoute la piste d'un modèle. Ses bus rejoignent ceux de même nom, ou sont créés
    /// s'il reste de la place. Renvoie faux si le projet est plein.
    pub fn add_from_template(&mut self, template: Self) -> bool {
        let Some(mut track) = template.tracks.into_iter().next() else {
            return false;
        };
        if self.tracks.len() >= MAX_TRACKS {
            return false;
        }
        let mut places = Vec::new();
        let first_new = self.buses.len();
        for mut bus in template.buses {
            let known = self.buses.iter().position(|other| other.name == bus.name);
            places.push(known.or_else(|| {
                for (slot, id) in bus.plugins.iter_mut().zip(self.next_plugin_id()..) {
                    slot.id = id;
                }
                (self.buses.len() < MAX_BUSES).then(|| {
                    self.buses.push(bus);
                    self.buses.len() - 1
                })
            }));
        }
        let place = |bus: usize| places.get(bus).copied().flatten();
        // Un bus déjà là garde ses chemins ; ceux des nouveaux changent de rangs.
        for bus in &mut self.buses[first_new..] {
            bus.output = bus.output.and_then(place);
            for (to, db) in std::mem::take(&mut bus.sends).into_iter().enumerate() {
                if let Some(to) = place(to) {
                    bus.set_send(to, db);
                }
            }
        }
        self.cut_bus_circles();
        track.output = track.output.and_then(place);
        let sends = std::mem::take(&mut track.sends);
        for (bus, db) in sends.into_iter().enumerate() {
            if let Some(bus) = place(bus) {
                track.set_send(bus, db);
            }
        }
        if let Some(slot) = &mut track.instrument_plugin {
            let outputs = std::mem::take(&mut slot.outputs).into_iter();
            slot.outputs = outputs
                .filter_map(|(output, bus)| Some((output, place(bus)?)))
                .collect();
        }
        self.renew_plugins(&mut track);
        self.tracks.push(track);
        true
    }
}

fn synth(name: &str, instrument: SynthSettings, gain_db: f32) -> Track {
    Track {
        name: name.to_owned(),
        instrument: Some(instrument),
        gain_db,
        ..Default::default()
    }
}

fn bass() -> SynthSettings {
    SynthSettings {
        wave: Wave::Triangle,
        cutoff_hz: 900.0,
        ..Default::default()
    }
}

fn pad() -> SynthSettings {
    SynthSettings {
        attack_ms: 250.0,
        sustain: 0.8,
        release_ms: 900.0,
        cutoff_hz: 1_800.0,
        ..Default::default()
    }
}

/// Bus de réverbération, qui ne rend que l'espace.
fn room() -> Bus {
    let mut bus = Bus {
        name: tr!("Réverbération", "Reverb").to_owned(),
        ..Default::default()
    };
    bus.effects.reverb = ReverbSettings {
        enabled: true,
        mix: 1.0,
        ..Default::default()
    };
    bus
}

/// Batterie, son motif et son clip au début.
fn with_drums() -> Project {
    let mut project = Project {
        buses: vec![room()],
        ..Default::default()
    };
    project.add_rhythm_track(0.0);
    project
}

fn gather(project: &mut Project, name: &str, color: u8, tracks: &[usize]) {
    let (id, _) = project.add_folder(name.to_owned(), tracks);
    if let Some(folder) = id.and_then(|id| project.folder_mut(id)) {
        folder.color = Some(color);
    }
}

fn song() -> Project {
    let mut project = with_drums();
    project.tracks[0].name = tr!("Batterie", "Drums").to_owned();
    let keys = SynthSettings {
        wave: Wave::Triangle,
        sustain: 0.4,
        release_ms: 400.0,
        ..Default::default()
    };
    project.tracks.extend([
        synth(tr!("Basse", "Bass"), bass(), -4.0),
        synth(tr!("Claviers", "Keys"), keys, -8.0),
        synth(tr!("Nappe", "Pad"), pad(), -14.0),
    ]);
    for (name, send) in [
        (tr!("Guitare", "Guitar"), -20.0),
        (tr!("Voix", "Vocals"), -14.0),
        (tr!("Chœurs", "Backing vocals"), -10.0),
    ] {
        let mut track = Track {
            name: name.to_owned(),
            ..Default::default()
        };
        track.effects.eq.enabled = true;
        track.effects.eq.bands[0].hz = 90.0;
        track.set_send(0, send);
        project.tracks.push(track);
    }
    project.tracks[5].effects.compressor.enabled = true;
    project.tracks[2].set_send(0, -16.0);
    project.tracks[3].set_send(0, -12.0);
    gather(&mut project, tr!("Rythme", "Rhythm"), 6, &[0, 1]);
    gather(&mut project, tr!("Harmonie", "Harmony"), 0, &[2, 3, 4]);
    gather(&mut project, tr!("Chant", "Singing"), 7, &[5, 6]);
    project
}

fn groove() -> Project {
    let mut project = with_drums();
    let mut low = synth(tr!("Basse", "Bass"), bass(), -5.0);
    let compressor = &mut low.effects.compressor;
    (compressor.enabled, compressor.key) = (true, Some(0));
    (compressor.threshold_db, compressor.ratio) = (-30.0, 6.0);
    let mut lead = synth(tr!("Mélodie", "Melody"), SynthSettings::default(), -12.0);
    lead.effects.echo = EchoSettings {
        enabled: true,
        ..Default::default()
    };
    lead.set_send(0, -16.0);
    let mut chords = synth(tr!("Nappe", "Pad"), pad(), -14.0);
    chords.set_send(0, -10.0);
    project.tracks[0].name = tr!("Rythme", "Rhythm").to_owned();
    project.tracks.extend([low, chords, lead]);
    project.loop_range = LoopRange {
        enabled: true,
        punch: false,
        start: 0.0,
        end: project.tempo_map().bars_later(0.0, 4),
    };
    project
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::{Automation, Target};
    use crate::curve::Point;
    use crate::plugins::missing;
    use crate::project::tests::clip;

    #[test]
    fn built_in_templates_are_sound_projects() {
        for (name, build, _) in BUILT_IN {
            let project = build();
            let again = Project::from_json(project.to_json().unwrap()).unwrap();
            // Rien n'est corrigé à la relecture.
            assert_eq!(again, project, "{}", name.0);
            assert!(project.end() > 0.0);
        }
        let song = song();
        assert_eq!(song.folders.len(), 3);
        assert_eq!(song.folder_of(5).unwrap().name, "Chant");
        let groove = groove();
        assert_eq!(groove.tracks[1].effects.compressor.key, Some(0));
    }

    #[test]
    fn a_track_template_brings_its_buses() {
        let mut source = Project::default();
        for name in ["Inutile", "Écho", "Groupe"] {
            source.add_bus();
            source.buses.last_mut().unwrap().name = name.to_owned();
        }
        source.buses[1].plugins = vec![missing(7)];
        source.add_track();
        source.add_midi_track();
        let track = &mut source.tracks[1];
        track.name = "Lead".to_owned();
        track.output = Some(2);
        track.set_send(1, -9.0);
        track.plugins = vec![missing(3)];
        track.color = Some(4);
        track.effects.compressor.key = Some(0);
        track.automation = vec![Automation {
            target: Target::Volume,
            points: vec![Point {
                time: 0.0,
                value: 0.0,
            }],
        }];
        source.add_midi_clip(1, 0.0, 1.0).unwrap();
        let template = source.track_template(1).unwrap();
        let names = |project: &Project| -> Vec<String> {
            project.buses.iter().map(|bus| bus.name.clone()).collect()
        };
        assert_eq!(names(&template), ["Écho", "Groupe"]);
        assert!(source.track_template(9).is_none());

        let folder = std::env::temp_dir().join(format!("rustudio-modeles-{}", std::process::id()));
        let mut templates = Templates::new(Some(folder.clone()));
        assert!(templates.track(0).is_err());
        templates.save(Kind::Track, "Mon lead", &template).unwrap();
        templates.save(Kind::Project, "Tout", &source).unwrap();
        let read = Templates::new(Some(folder.clone()));
        let whole = read.project(BUILT_IN.len()).unwrap();
        let loaded = read.track(0).unwrap();
        templates.delete(Kind::Track, "Mon lead").unwrap();
        let missing_now = templates.track(0).is_err();
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(whole.tracks.len(), 2);
        assert!(missing_now && templates.delete(Kind::Track, "Mon lead").is_err());

        // Un bus de même nom sert ; l'autre est créé.
        let mut project = Project::default();
        project.add_bus();
        project.buses[0].name = "Groupe".to_owned();
        project.tracks.push(Track {
            plugins: vec![missing(1)],
            clips: vec![clip(1, 0.0, 1.0)],
            ..Default::default()
        });
        assert!(project.add_from_template(loaded.clone()));
        assert!(project.add_from_template(loaded.clone()));
        assert_eq!(names(&project), ["Groupe", "Écho"]);
        let track = &project.tracks[2];
        assert_eq!((track.output, track.send_db(1)), (Some(0), -9.0));
        assert_eq!((track.name.as_str(), track.color), ("Lead", Some(4)));
        assert!(track.is_midi() && track.clips.is_empty() && track.automation.is_empty());
        assert_eq!(track.effects.compressor.key, None);
        let mut ids: Vec<_> = project.plugins().map(|slot| slot.id).collect();
        ids.sort_unstable();
        assert_eq!(ids, [1, 2, 3, 4]);

        while project.tracks.len() < MAX_TRACKS {
            project.add_track();
        }
        assert!(!project.add_from_template(loaded));
    }

    #[test]
    fn without_a_folder_only_the_built_in_templates_remain() {
        let mut templates = Templates::new(None);
        assert!(templates.project(1).is_ok());
        let saved = templates.save(Kind::Project, "Rien", &Project::default());
        assert!(saved.is_err());
    }
}
