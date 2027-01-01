//! Versions précédentes d'un projet, gardées à côté de lui à chaque enregistrement.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use daw_core::{tr, trf};
use eframe::egui::{Button, Context, Id, ScrollArea, Window};

use crate::compare::{Change, changes};
use crate::project::Project;
use crate::recovery::age;

/// Extension du dossier, à la place de celle du projet.
const FOLDER: &str = "versions";
const EXTENSION: &str = "rustudio";
/// Dernières versions, toutes gardées ; au-delà, la dernière de chaque jour.
const RECENT: usize = 30;
const DAYS: usize = 60;
/// Place que les versions d'un projet peuvent prendre ; les plus récentes passent d'abord.
const MAX_BYTES: u64 = 300_000_000;
const DAY: u128 = 86_400_000;

/// Version gardée ; le nom de son fichier est l'instant de son enregistrement, en
/// millisecondes depuis 1970.
#[derive(Debug, Clone, PartialEq)]
struct Version {
    path: PathBuf,
    saved: u128,
    size: u64,
}

impl Version {
    fn date(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.saved as u64)
    }
}

fn folder(project: &Path) -> PathBuf {
    project.with_extension(FOLDER)
}

/// Dossier auquel se comptent les chemins d'un projet : celui du projet lui-même pour une de
/// ses versions.
pub fn base(path: &Path) -> &Path {
    let folder = path.parent().unwrap_or(Path::new(""));
    if folder.extension().is_some_and(|end| end == FOLDER) {
        folder.parent().unwrap_or(folder)
    } else {
        folder
    }
}

/// Range le fichier d'un projet parmi ses versions, avant de le remplacer.
pub fn keep(project: &Path) -> Result<(), String> {
    let text = |error: std::io::Error| error.to_string();
    let content = match std::fs::read(project) {
        Ok(content) => content,
        // Premier enregistrement sous ce nom.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(text(error)),
    };
    let kept = list(project);
    if let Some(last) = kept.first()
        && last.size == content.len() as u64
        && std::fs::read(&last.path).is_ok_and(|known| known == content)
    {
        return Ok(());
    }
    let folder = folder(project);
    std::fs::create_dir_all(&folder).map_err(text)?;
    let saved = std::fs::metadata(project).and_then(|data| data.modified());
    let saved = saved.unwrap_or_else(|_| SystemTime::now());
    let mut stamp = saved
        .duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_millis());
    // Deux enregistrements au même instant, selon la précision du disque.
    while kept.iter().any(|version| version.saved == stamp) {
        stamp += 1;
    }
    crate::project::write_atomic(&folder.join(format!("{stamp}.{EXTENSION}")), &content)?;
    for version in outdated(&list(project)) {
        // Restée là, elle sera effacée la prochaine fois.
        let _ = std::fs::remove_file(version);
    }
    Ok(())
}

/// De la plus récente à la plus ancienne.
fn list(project: &Path) -> Vec<Version> {
    let Ok(entries) = std::fs::read_dir(folder(project)) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            // Ce qu'on a pu y ranger d'autre n'est pas à nous.
            let ours = path.extension().is_some_and(|end| end == EXTENSION);
            let saved = path.file_stem()?.to_str()?.parse().ok()?;
            let size = entry.metadata().ok()?.len();
            ours.then_some(Version { path, saved, size })
        })
        .collect();
    found.sort_by_key(|version| Reverse(version.saved));
    found
}

/// Versions à effacer.
fn outdated(versions: &[Version]) -> Vec<&Path> {
    let mut bytes = 0;
    let mut days = 0;
    let mut day = None;
    let mut out = Vec::new();
    for (rank, version) in versions.iter().enumerate() {
        bytes += version.size;
        let recent = rank < RECENT;
        // La première rencontrée est la dernière de sa journée.
        let last = day.replace(version.saved / DAY) != Some(version.saved / DAY);
        days += usize::from(!recent && last);
        let kept = recent || (last && days <= DAYS);
        if rank > 0 && (!kept || bytes > MAX_BYTES) {
            out.push(version.path.as_path());
        }
    }
    out
}

/// Version choisie, et ce qui la sépare du projet ouvert.
struct Chosen {
    version: Version,
    content: Result<Project, String>,
    /// Projet auquel elle a été comparée.
    current: Project,
    changes: Vec<Change>,
}

/// Fenêtre des versions précédentes.
#[derive(Default)]
pub struct Versions {
    open: bool,
    /// Projet dont on montre les versions.
    of: PathBuf,
    found: Vec<Version>,
    chosen: Option<Chosen>,
}

impl Versions {
    pub fn open(&mut self, project: &Path) {
        self.open = true;
        self.of = project.to_owned();
        self.found = list(project);
        self.chosen = None;
    }

    pub fn close(&mut self) {
        *self = Self::default();
    }

    /// Après un enregistrement.
    pub fn refresh(&mut self, project: &Path) {
        if self.open {
            self.of = project.to_owned();
            self.found = list(project);
        }
    }

    /// Renvoie la version à laquelle revenir.
    pub fn show(&mut self, ctx: &Context, current: &Project, enabled: bool) -> Option<Project> {
        if !self.open {
            return None;
        }
        // Après un geste, et non pendant : le projet entier est relu.
        let settled = !ctx.input(|input| input.pointer.any_down());
        if let Some(chosen) = &mut self.chosen
            && settled
            && chosen.current != *current
        {
            chosen.compare(current);
        }
        let mut open = true;
        let mut back = false;
        Window::new(tr!("Versions précédentes", "Previous versions"))
            .id(Id::unique("versions"))
            .open(&mut open)
            .default_pos([300.0, 160.0])
            .default_size([620.0, 380.0])
            .show(ctx, |ui| {
                if self.found.is_empty() {
                    ui.label(tr!(
                        "Aucune pour l'instant. Chaque enregistrement garde la version qu'il \
                         remplace.",
                        "None yet. Each save keeps the version it replaces."
                    ));
                    return;
                }
                ui.horizontal_top(|ui| {
                    let height = ui.available_height().max(240.0);
                    ScrollArea::vertical()
                        .id_salt("list")
                        .max_height(height)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(170.0);
                                self.list(ui, current);
                            });
                        });
                    ui.separator();
                    ScrollArea::vertical()
                        .id_salt("changes")
                        .max_height(height)
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                back = self.detail(ui, enabled);
                            });
                        });
                });
            });
        if !open {
            self.close();
        }
        let chosen = self.chosen.take_if(|_| back)?;
        chosen.content.ok()
    }

    fn list(&mut self, ui: &mut eframe::egui::Ui, current: &Project) {
        let mut picked = None;
        for version in &self.found {
            let chosen = self.chosen.as_ref();
            let chosen = chosen.is_some_and(|chosen| chosen.version == *version);
            if ui.selectable_label(chosen, age(version.date())).clicked() {
                picked = Some(version.clone());
            }
        }
        if let Some(version) = picked {
            let mut chosen = Chosen {
                content: Project::load(&version.path),
                version,
                current: Project::default(),
                changes: Vec::new(),
            };
            chosen.compare(current);
            self.chosen = Some(chosen);
        }
    }

    /// Renvoie vrai s'il faut revenir à la version choisie.
    fn detail(&self, ui: &mut eframe::egui::Ui, enabled: bool) -> bool {
        let Some(chosen) = &self.chosen else {
            ui.weak(tr!(
                "Choisissez une version pour voir ce qui a changé depuis.",
                "Choose a version to see what has changed since."
            ));
            return false;
        };
        if let Err(error) = &chosen.content {
            ui.colored_label(
                ui.visuals().error_fg_color,
                trf!(
                    "Version illisible : {error}.",
                    "Unreadable version: {error}."
                ),
            );
            return false;
        }
        let button = Button::new(tr!("Revenir à cette version", "Go back to this version"));
        let back = ui
            .add_enabled(enabled && !chosen.changes.is_empty(), button)
            .on_hover_text(tr!(
                "S'annule comme tout autre geste. Le fichier ne change qu'à l'enregistrement.",
                "Can be undone like anything else. The file only changes when you save."
            ))
            .clicked();
        ui.add_space(4.0);
        if chosen.changes.is_empty() {
            ui.label(tr!(
                "Identique au projet ouvert.",
                "Identical to the open project."
            ));
        } else {
            ui.weak(tr!(
                "Ce qui a changé depuis cette version :",
                "What has changed since this version:"
            ));
        }
        for change in &chosen.changes {
            ui.add_space(2.0);
            ui.strong(&change.title);
            for detail in &change.details {
                ui.label(format!("    {detail}"));
            }
        }
        back
    }
}

impl Chosen {
    fn compare(&mut self, current: &Project) {
        self.current = current.clone();
        if let Ok(content) = &self.content {
            self.changes = changes(content, current);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(saved: u128, size: u64) -> Version {
        Version {
            path: saved.to_string().into(),
            saved,
            size,
        }
    }

    #[test]
    fn recent_versions_stay_then_one_a_day() {
        // Toutes les heures pendant cent jours, de la plus récente à la plus ancienne.
        let hour = DAY / 24;
        let all: Vec<_> = (0..2_400).rev().map(|n| version(n * hour, 1_000)).collect();
        let gone = outdated(&all);
        let kept: Vec<_> = all
            .iter()
            .filter(|version| !gone.contains(&version.path.as_path()))
            .collect();
        assert_eq!(kept.len(), RECENT + DAYS);
        assert!(
            kept[..RECENT]
                .iter()
                .eq(&all[..RECENT].iter().collect::<Vec<_>>())
        );
        for pair in kept[RECENT..].windows(2) {
            assert_eq!(pair[0].saved - pair[1].saved, DAY);
        }
        assert_eq!(kept[RECENT + 1].saved % DAY, 23 * hour);

        // Des projets énormes : la place d'abord, mais toujours une version.
        let huge: Vec<_> = (0..5).rev().map(|n| version(n, MAX_BYTES / 2)).collect();
        assert_eq!(outdated(&huge).len(), 3);
        assert!(outdated(&[version(0, MAX_BYTES * 2)]).is_empty());
    }

    #[test]
    fn each_save_keeps_what_it_replaces_with_its_files() {
        let root = std::env::temp_dir().join(format!("rustudio-versions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("Ma chanson.rustudio");
        let mut project = Project::default();
        project.add_track();
        let source = root.join("Audio/voix.wav");
        let clip = crate::project::Clip {
            length: 2.0,
            ..crate::project::Clip::audio(1, source.clone(), 0.0)
        };
        project.tracks[0].clips.push(clip);
        for tempo in [100.0, 110.0, 110.0, 110.0, 120.0] {
            project.tempo = tempo;
            keep(&path).unwrap();
            project.save(&path).unwrap();
        }
        // 110 n'est gardé qu'une fois ; 120 est le fichier lui-même.
        let versions = list(&path);
        let tempos: Vec<_> = versions
            .iter()
            .map(|version| Project::load(&version.path).unwrap().tempo)
            .collect();
        assert_eq!(tempos, [110.0, 100.0]);
        // Ses fichiers se comptent depuis le dossier du projet.
        let old = Project::load(&versions[1].path).unwrap();
        assert_eq!(old.tracks[0].clips[0].source, source);
        std::fs::write(folder(&path).join("notes.txt"), "à moi").unwrap();
        assert_eq!(list(&path).len(), 2);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
