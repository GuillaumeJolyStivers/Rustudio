//! Fichiers audio qu'un projet ne trouve plus : les chercher ailleurs, et les remplacer.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_core::{tr, trf};
use eframe::egui::{Button, Context, Id, ScrollArea, Ui, Window};

use crate::app::AUDIO_EXTENSIONS;
use crate::collect::Copy;
use crate::media::file_name;
use crate::project::Project;

/// Au-delà, le dossier choisi est trop vaste : on s'arrête avec ce qui est trouvé.
const MAX_ENTRIES: usize = 500_000;
const MAX_DEPTH: usize = 24;

/// Fichiers dont le projet a besoin. Une piste gelée se passe du sien : elle est dégelée.
fn needed(project: &Project) -> BTreeSet<PathBuf> {
    let frozen: Vec<_> = project
        .tracks
        .iter()
        .filter_map(|track| track.frozen.as_deref())
        .collect();
    let files = project.files().chain(project.reference.as_deref());
    files
        .filter(|file| !frozen.contains(file))
        .map(Path::to_owned)
        .collect()
}

/// Nombre de dossiers communs en partant de la fin : `Chanson/Audio/voix.wav` ressemble plus à
/// `D:/Chanson/Audio/voix.wav` qu'à `D:/Autre/voix.wav`.
fn likeness(a: &Path, b: &Path) -> usize {
    let key = |path: &Path| {
        let parts = path.components().rev();
        let parts = parts.map(|part| part.as_os_str().to_string_lossy().to_lowercase());
        parts.collect::<Vec<_>>()
    };
    key(a)
        .iter()
        .zip(key(b))
        .take_while(|(a, b)| **a == *b)
        .count()
}

/// Cherche ces fichiers par leur nom dans un dossier et ses sous-dossiers. Bloquant.
fn search(files: &[PathBuf], folder: &Path, cancelled: &AtomicBool) -> HashMap<PathBuf, PathBuf> {
    let mut best: HashMap<PathBuf, (usize, PathBuf)> = HashMap::new();
    let mut names: HashMap<String, Vec<&PathBuf>> = HashMap::new();
    for file in files {
        names.entry(key(file)).or_default().push(file);
    }
    let mut left = MAX_ENTRIES;
    let mut folders = vec![(folder.to_owned(), 0)];
    while let Some((folder, depth)) = folders.pop() {
        // Un dossier interdit ou disparu n'arrête pas la recherche.
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            if left == 0 || cancelled.load(Ordering::Relaxed) {
                folders.clear();
                break;
            }
            left -= 1;
            // Un raccourci vers un dossier pourrait tourner en rond.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if depth < MAX_DEPTH {
                    folders.push((path, depth + 1));
                }
                continue;
            }
            for file in names.get(&key(&path)).into_iter().flatten() {
                let score = likeness(file, &path);
                let known = best.get(*file);
                if known.is_none_or(|(known, _)| score > *known) {
                    best.insert((*file).clone(), (score, path.clone()));
                }
            }
        }
    }
    let found = best.into_iter().map(|(file, (_, path))| (file, path));
    found.collect()
}

/// Nom d'un fichier tel qu'on le compare : un autre système a pu en changer la casse.
fn key(path: &Path) -> String {
    file_name(path).to_lowercase()
}

/// Travail en cours : ce qui manque, puis ce qui est retrouvé. Le détruire l'abandonne.
struct Search {
    result: Receiver<(Vec<PathBuf>, HashMap<PathBuf, PathBuf>)>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Search {
    /// Garde de `files` ceux qui manquent, et les cherche dans `folder`.
    fn start(files: Vec<PathBuf>, folder: Option<PathBuf>, ctx: &Context) -> Self {
        let (sender, result) = channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let (stop, ctx) = (Arc::clone(&cancelled), ctx.clone());
        // Un disque réseau absent peut faire attendre longtemps.
        std::thread::spawn(move || {
            let files: Vec<_> = files.into_iter().filter(|file| !file.exists()).collect();
            let found = match folder {
                Some(folder) if !files.is_empty() => search(&files, &folder, &stop),
                _ => HashMap::new(),
            };
            // Abandonné : personne n'attend plus.
            let _ = sender.send((files, found));
            ctx.request_repaint();
        });
        Self { result, cancelled }
    }
}

/// Fenêtre des fichiers manquants.
#[derive(Default)]
pub struct Missing {
    open: bool,
    files: Vec<PathBuf>,
    found: HashMap<PathBuf, PathBuf>,
    search: Option<Search>,
    /// Dernière recherche demandée, et finie.
    searched: bool,
}

impl Missing {
    /// Cherche ce qui manque à un projet qu'on vient d'ouvrir, d'abord à côté de lui.
    pub fn check(&mut self, project: &Project, path: Option<&Path>, ctx: &Context) {
        *self = Self::default();
        let files: Vec<_> = needed(project).into_iter().collect();
        if !files.is_empty() {
            let folder = path.map(|path| crate::versions::base(path).to_owned());
            self.search = Some(Search::start(files, folder, ctx));
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    fn look_in(&mut self, folder: PathBuf, ctx: &Context) {
        let files = self.files.iter();
        let files = files.filter(|file| !self.found.contains_key(*file));
        let files: Vec<_> = files.cloned().collect();
        if !files.is_empty() {
            self.searched = true;
            self.search = Some(Search::start(files, Some(folder), ctx));
        }
    }

    fn poll(&mut self) {
        let Some(search) = &self.search else {
            return;
        };
        match search.result.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok((missing, found)) => {
                if self.files.is_empty() {
                    self.open = !missing.is_empty();
                    self.files = missing;
                }
                self.found.extend(found);
            }
            Err(TryRecvError::Disconnected) => {}
        }
        self.search = None;
    }

    /// Renvoie les fichiers à remplacer, et par quoi.
    pub fn show(&mut self, ctx: &Context, project: &Project, enabled: bool) -> Option<Vec<Copy>> {
        self.poll();
        if !self.open {
            return None;
        }
        // Un clip supprimé entre-temps n'a plus besoin du sien.
        let needed = needed(project);
        self.files.retain(|file| needed.contains(file));
        if self.files.is_empty() {
            *self = Self::default();
            return None;
        }
        let mut open = true;
        let mut use_them = false;
        let mut folder = None;
        Window::new(tr!("Fichiers manquants", "Missing files"))
            .id(Id::unique("missing"))
            .open(&mut open)
            .default_pos([260.0, 90.0])
            .default_width(520.0)
            .show(ctx, |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.label(trf!(
                    "{} fichier(s) ne sont plus à leur place. Le projet s'ouvre sans eux, et rien \
                     n'est perdu.",
                    "{} file(s) are no longer where they were. The project opens without them, and \
                     nothing is lost.";
                    self.files.len()
                ));
                ui.add_space(4.0);
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        if let Some(beside) = self.rows(ui) {
                            folder = Some(beside);
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let count = self.found.len();
                    let button = Button::new(trf!(
                        "Utiliser les fichiers retrouvés ({count})",
                        "Use the files found ({count})"
                    ));
                    use_them = ui.add_enabled(count > 0, button).clicked();
                    let idle = self.search.is_none() && count < self.files.len();
                    let button = Button::new(tr!("Chercher dans un dossier…", "Search a folder…"));
                    let hint = tr!(
                        "Cherche les fichiers de même nom, sous-dossiers compris",
                        "Looks for files with the same name, subfolders included"
                    );
                    if ui.add_enabled(idle, button).on_hover_text(hint).clicked() {
                        folder = rfd::FileDialog::new().pick_folder().or(folder.take());
                    }
                    if self.search.is_some() {
                        ui.spinner();
                        ui.weak(tr!("Recherche…", "Searching…"));
                    } else if self.searched && self.found.len() < self.files.len() {
                        ui.weak(tr!("Le reste n'y est pas.", "The rest is not there."));
                    }
                });
            });
        if let Some(folder) = folder {
            self.look_in(folder, ctx);
        }
        self.open = open;
        use_them.then(|| {
            let found = std::mem::take(&mut self.found);
            self.files.retain(|file| !found.contains_key(file));
            self.open = !self.files.is_empty();
            found.into_iter().collect()
        })
    }

    /// Une ligne par fichier. Renvoie le dossier d'un fichier désigné à la main : les autres y
    /// sont souvent aussi.
    fn rows(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let mut beside = None;
        for file in &self.files {
            ui.push_id(file, |ui| {
                ui.horizontal(|ui| {
                    let choose = ui
                        .button(tr!("Choisir…", "Choose…"))
                        .on_hover_text(tr!("Désigner ce fichier", "Point to this file"));
                    ui.strong(file_name(file))
                        .on_hover_text(file.to_string_lossy());
                    match self.found.get(file) {
                        Some(path) => {
                            ui.label(trf!("retrouvé : {}", "found: {}"; path.display()));
                        }
                        None => {
                            let folder = file.parent().unwrap_or(Path::new(""));
                            ui.weak(trf!("était dans {}", "was in {}"; folder.display()));
                        }
                    }
                    if choose.clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Audio", &AUDIO_EXTENSIONS)
                            .set_file_name(file_name(file))
                            .pick_file()
                    {
                        beside = path.parent().map(Path::to_owned);
                        self.found.insert(file.clone(), path);
                    }
                });
            });
        }
        beside
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::project::tests::{clip, project};
    use std::time::Duration;

    #[test]
    fn moved_files_are_found_by_name_and_place() {
        let root = std::env::temp_dir().join(format!("rustudio-manquants-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |name: &str| {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, name).unwrap();
            path
        };
        let old = Path::new("/disque parti/Chanson");
        write("rangement/Autre/voix.wav");
        let voice = write("rangement/Chanson/Audio/Voix.WAV");
        let kick = write("rangement/batterie/kick.wav");
        let here = write("ici.wav");

        let mut clips = vec![clip(1, 0.0, 1.0), clip(2, 1.0, 1.0), clip(3, 2.0, 1.0)];
        clips[0].source = old.join("Audio/voix.wav");
        clips[1].source = old.join("kick.wav");
        clips[2].source = here.clone();
        let mut document = Document::default();
        document.project = project(vec![clips]);
        document.project.reference = Some(old.join("disque.wav"));
        document.project.tracks[0].frozen = Some(old.join("gel.wav"));
        document.commit();

        let ctx = Context::default();
        let mut missing = Missing::default();
        let place = root.join("a.rustudio");
        missing.check(&document.project, Some(&place), &ctx);
        for _ in 0..500 {
            missing.poll();
            if missing.search.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        // Ni ce qui est là, ni le rendu d'une piste gelée.
        assert_eq!(missing.files.len(), 3);
        assert!(missing.open);
        let found: Vec<_> = missing.found.clone().into_iter().collect();
        assert_eq!(found.len(), 2, "{found:?}");

        document.relocate(&found);
        let sources = document.project.clips().map(|clip| clip.source.clone());
        assert_eq!(sources.collect::<Vec<_>>(), [voice, kick, here]);
        // Le son n'a pas changé : la piste reste gelée, et il n'y a rien à annuler.
        assert!(document.commit().is_empty());
        assert!(document.project.tracks[0].frozen.is_some());
        let disc = vec![(old.join("disque.wav"), root.join("ici.wav"))];
        document.relocate(&disc);
        assert_eq!(document.project.reference, Some(root.join("ici.wav")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
