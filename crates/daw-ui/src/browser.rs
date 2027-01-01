//! Volet de fichiers : dossiers favoris, recherche, écoute, et glisser vers la timeline.

use daw_core::{tr, trf};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};

use daw_core::{MAX_TEMPO, MIN_TEMPO};
use eframe::egui::{
    Align2, Button, Color32, Context, CursorIcon, DragValue, Label, Rect, Response, RichText, Role,
    ScrollArea, Sense, TextEdit, TextStyle, Ui, WidgetInfo, pos2, vec2,
};

use crate::app::{AUDIO_EXTENSIONS, MIDI_EXTENSIONS, has_extension};
use crate::audition::{Audition, MAX_SECONDS, tempo_near};
use crate::media::file_name;

/// Fichiers montrés au plus par une recherche.
const MAX_FOUND: usize = 500;
/// Dossiers et fichiers parcourus au plus par une recherche.
const MAX_VISITED: usize = 100_000;
const ROW_HEIGHT: f32 = 20.0;
const FOLDER_COLOR: Color32 = Color32::from_rgb(200, 160, 80);
const MIDI_COLOR: Color32 = Color32::from_rgb(70, 130, 180);
const SOUND_COLOR: Color32 = Color32::from_rgb(80, 160, 110);

/// Fichier tiré du volet.
pub struct Dragged(pub PathBuf);

/// Contenu d'un dossier, ou résultat d'une recherche.
#[derive(Debug, Default, PartialEq)]
struct Listing {
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
    /// Il y en a d'autres.
    cut: bool,
    error: Option<String>,
}

/// Lecture d'un dossier en cours. La détruire l'abandonne.
struct Reading {
    result: Receiver<Listing>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Ce que le volet demande à l'application.
#[derive(Debug, PartialEq)]
pub enum Request {
    /// Les dossiers favoris ont changé.
    Save,
    /// Ajouter ce fichier à la tête de lecture, sur une nouvelle piste.
    Add(PathBuf),
}

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Folder,
    Sound,
    Midi,
}

#[derive(Default)]
pub struct Browser {
    pub open: bool,
    /// Dossier montré ; sinon, les favoris.
    folder: Option<PathBuf>,
    search: String,
    /// Dossier et recherche du contenu montré ou attendu.
    asked: Option<(PathBuf, String)>,
    listing: Listing,
    reading: Option<Reading>,
    pub audition: Audition,
}

impl Browser {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        favorites: &mut Vec<PathBuf>,
        project_tempo: f64,
    ) -> Option<Request> {
        self.refresh(ui.ctx());
        let mut request = None;
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong(tr!("Fichiers", "Files"));
            if ui
                .button(tr!("Ajouter un dossier…", "Add a folder…"))
                .on_hover_text(tr!(
                    "Le garde ici d'un projet à l'autre",
                    "Keeps it here from one project to the next"
                ))
                .clicked()
                && let Some(folder) = rfd::FileDialog::new().pick_folder()
            {
                if !favorites.contains(&folder) {
                    favorites.push(folder.clone());
                    request = Some(Request::Save);
                }
                self.enter(Some(folder));
            }
        });
        self.navigation(ui);
        ui.separator();
        // Les réglages du son choisi restent visibles sous la liste.
        let controls = 92.0;
        let height = (ui.available_height() - controls).max(ROW_HEIGHT * 2.0);
        ui.allocate_ui(vec2(ui.available_width(), height), |ui| {
            ui.set_min_height(height);
            request = match self.folder.is_some() {
                true => self.content(ui, favorites),
                false => self.favorites(ui, favorites),
            }
            .or(request.take());
        });
        ui.separator();
        self.controls(ui, project_tempo);
        request
    }

    fn enter(&mut self, folder: Option<PathBuf>) {
        self.folder = folder;
        self.search.clear();
    }

    fn navigation(&mut self, ui: &mut Ui) {
        let Some(folder) = self.folder.clone() else {
            return;
        };
        ui.horizontal(|ui| {
            if ui.button(tr!("Favoris", "Favourites")).clicked() {
                self.enter(None);
            }
            let parent = folder.parent();
            if ui
                .add_enabled(parent.is_some(), Button::new(tr!("Remonter", "Up")))
                .on_hover_text(tr!(
                    "Dossier qui contient celui-ci",
                    "Folder that contains this one"
                ))
                .clicked()
            {
                self.enter(parent.map(Path::to_owned));
            }
            if ui
                .button(tr!("Relire", "Refresh"))
                .on_hover_text(tr!(
                    "Cherche les fichiers arrivés depuis",
                    "Looks for files that arrived since"
                ))
                .clicked()
            {
                self.asked = None;
            }
        });
        ui.add(Label::new(RichText::new(file_name(&folder)).strong()).truncate())
            .on_hover_text(folder.to_string_lossy());
        ui.add(
            TextEdit::singleline(&mut self.search)
                .hint_text(tr!(
                    "Chercher ici et dans les sous-dossiers",
                    "Search here and in subfolders"
                ))
                .desired_width(f32::INFINITY),
        );
    }

    /// Relit le dossier s'il a changé, sans faire attendre l'interface.
    fn refresh(&mut self, ctx: &Context) {
        let wanted = self.folder.clone();
        let wanted = wanted.map(|folder| (folder, self.search.trim().to_lowercase()));
        if self.asked != wanted {
            if self.asked.as_ref().map(|asked| &asked.0) != wanted.as_ref().map(|new| &new.0) {
                self.listing = Listing::default();
            }
            self.reading = wanted
                .clone()
                .map(|(folder, search)| read(folder, search, ctx));
            self.asked = wanted;
        }
        if let Some(reading) = &self.reading
            && let Ok(listing) = reading.result.try_recv()
        {
            self.listing = listing;
            self.reading = None;
        }
    }

    fn favorites(&mut self, ui: &mut Ui, favorites: &mut Vec<PathBuf>) -> Option<Request> {
        if favorites.is_empty() {
            ui.weak(tr!(
                "Ajoutez les dossiers où vous rangez vos sons. Un clic fait entendre \
                 un fichier, glisser l'ajoute au projet.",
                "Add the folders where you keep your sounds. A click plays a file, \
                 dragging adds it to the project."
            ));
            return None;
        }
        let mut removed = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for (index, folder) in favorites.iter().enumerate() {
                let row = row(ui, Icon::Folder, &file_name(folder), false, false);
                let row = row.on_hover_text(folder.to_string_lossy());
                if row.clicked() {
                    self.enter(Some(folder.clone()));
                }
                row.context_menu(|ui| {
                    if ui
                        .button(tr!("Retirer des favoris", "Remove from favourites"))
                        .clicked()
                    {
                        removed = Some(index);
                        ui.close();
                    }
                });
            }
        });
        favorites.remove(removed?);
        Some(Request::Save)
    }

    fn content(&mut self, ui: &mut Ui, favorites: &mut Vec<PathBuf>) -> Option<Request> {
        let mut request = None;
        let (folders, files) = (&self.listing.folders, &self.listing.files);
        let count = folders.len() + files.len();
        if let Some(error) = &self.listing.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        } else if self.reading.is_some() && count == 0 {
            ui.weak(tr!("Lecture du dossier…", "Reading the folder…"));
        } else if count == 0 {
            ui.weak(tr!(
                "Aucun fichier WAV, MP3, FLAC ou MIDI.",
                "No WAV, MP3, FLAC or MIDI files."
            ));
        } else if self.listing.cut {
            ui.weak(trf!(
                "Les {MAX_FOUND} premiers trouvés :",
                "The first {MAX_FOUND} found:"
            ));
        }
        let mut entered = None;
        let mut heard = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        // Un autre dossier se montre depuis le haut.
        ScrollArea::vertical()
            .id_salt(&self.asked)
            .auto_shrink(false)
            .show_rows(ui, ROW_HEIGHT, count, |ui, rows| {
                for index in rows {
                    let Some(file) = index.checked_sub(folders.len()).map(|file| &files[file])
                    else {
                        let folder = &folders[index];
                        let row = row(ui, Icon::Folder, &file_name(folder), false, false);
                        if row.clicked() {
                            entered = Some(folder.clone());
                        }
                        row.context_menu(|ui| {
                            let known = favorites.contains(folder);
                            let add = Button::new(tr!("Ajouter aux favoris", "Add to favourites"));
                            if ui.add_enabled(!known, add).clicked() {
                                favorites.push(folder.clone());
                                request = Some(Request::Save);
                                ui.close();
                            }
                        });
                        continue;
                    };
                    let midi = has_extension(file, &MIDI_EXTENSIONS);
                    let icon = if midi { Icon::Midi } else { Icon::Sound };
                    let playing = self.audition.is_heard(file);
                    let row = row(ui, icon, &file_name(file), playing, true);
                    row.dnd_set_drag_payload(Dragged(file.clone()));
                    if row.clicked() && !midi {
                        heard = Some(file.clone());
                    }
                    row.context_menu(|ui| {
                        if ui
                            .button(tr!("Ajouter à la tête de lecture", "Add at playhead"))
                            .clicked()
                        {
                            request = Some(Request::Add(file.clone()));
                            ui.close();
                        }
                    });
                    if !row.context_menu_opened() {
                        row.on_hover_text(file.to_string_lossy());
                    }
                }
            });
        if let Some(file) = heard {
            self.audition.toggle(&file);
        }
        if entered.is_some() {
            self.enter(entered);
        }
        request
    }

    /// Réglages du son choisi.
    fn controls(&mut self, ui: &mut Ui, project_tempo: f64) {
        let Some(sound) = self.audition.sound.clone() else {
            ui.weak(tr!(
                "Clic : écouter ou arrêter. Glisser : déposer sur une piste, ou \
                 dessous pour en faire une.",
                "Click: listen or stop. Drag: drop on a track, or below to make a new one."
            ));
            return;
        };
        ui.horizontal(|ui| {
            let heard = self.audition.is_heard(&sound.path);
            if ui
                .button(if heard {
                    tr!("Arrêter", "Stop")
                } else {
                    tr!("Écouter", "Listen")
                })
                .clicked()
            {
                self.audition.toggle(&sound.path);
            }
            let name = file_name(&sound.path);
            ui.add(Label::new(name).truncate());
        });
        if !sound.whole {
            ui.weak(trf!(
                "Les {MAX_SECONDS} premières secondes.",
                "The first {MAX_SECONDS} seconds."
            ));
            return;
        }
        ui.horizontal(|ui| {
            let mut looped = sound.tempo.is_some();
            let hint = tr!(
                "Répète le son, calé sur les mesures et le tempo du projet. Déposé, \
                 il suivra le tempo",
                "Repeats the sound, locked to the project's bars and tempo. Once \
                 dropped, it will follow the tempo"
            );
            if ui
                .checkbox(&mut looped, tr!("Boucle", "Loop"))
                .on_hover_text(hint)
                .changed()
            {
                let tempo = looped.then(|| tempo_near(sound.seconds, project_tempo));
                self.audition.choose(tempo);
            }
            ui.weak(format!("{:.2} s", sound.seconds));
        });
        if let Some(mut tempo) = sound.tempo {
            ui.horizontal(|ui| {
                let range = f64::from(MIN_TEMPO)..=f64::from(MAX_TEMPO);
                let value = DragValue::new(&mut tempo)
                    .range(range.clone())
                    .speed(0.1)
                    .max_decimals(2)
                    .update_while_editing(false)
                    .suffix(" BPM");
                let hint = tr!(
                    "Tempo du son d'origine, lu dans son nom ou déduit de sa durée",
                    "Tempo of the original sound, read from its name or worked out from \
                     its length"
                );
                let mut changed = ui.add(value).on_hover_text(hint).changed();
                for (label, factor) in [("÷ 2", 0.5), ("× 2", 2.0)] {
                    let scaled = tempo * factor;
                    let button = Button::new(label);
                    if ui.add_enabled(range.contains(&scaled), button).clicked() {
                        (tempo, changed) = (scaled, true);
                    }
                }
                if changed {
                    self.audition.choose(Some(tempo));
                }
            });
        }
    }
}

/// Ligne de la liste, sur toute la largeur.
fn row(ui: &mut Ui, icon: Icon, name: &str, active: bool, draggable: bool) -> Response {
    let size = vec2(ui.available_width(), ROW_HEIGHT);
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(size, sense);
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, active, name));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let visuals = ui.visuals();
    if active {
        ui.painter().rect_filled(rect, 3, visuals.selection.bg_fill);
    } else if response.hovered() || response.dragged() {
        ui.painter()
            .rect_filled(rect, 3, visuals.widgets.hovered.weak_bg_fill);
    }
    let place = Rect::from_center_size(pos2(rect.left() + 11.0, rect.center().y), vec2(12.0, 10.0));
    paint_icon(ui, place, icon, active);
    let color = if active {
        visuals.selection.stroke.color
    } else {
        visuals.text_color()
    };
    let text = rect.with_min_x(rect.left() + 22.0);
    ui.painter_at(text).text(
        text.left_center(),
        Align2::LEFT_CENTER,
        name,
        TextStyle::Body.resolve(ui.style()),
        color,
    );
    if draggable && response.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    response
}

fn paint_icon(ui: &Ui, place: Rect, icon: Icon, active: bool) {
    let painter = ui.painter();
    let bar = |x: f32, height: f32, color| {
        let center = pos2(place.left() + x, place.center().y);
        painter.rect_filled(Rect::from_center_size(center, vec2(2.0, height)), 0, color);
    };
    match icon {
        Icon::Folder => {
            let tab = place
                .with_max_x(place.left() + 5.0)
                .with_max_y(place.top() + 4.0);
            painter.rect_filled(tab, 1, FOLDER_COLOR);
            painter.rect_filled(place.with_min_y(place.top() + 2.0), 1, FOLDER_COLOR);
        }
        // Une petite forme d'onde.
        Icon::Sound => {
            let color = if active {
                ui.visuals().selection.stroke.color
            } else {
                SOUND_COLOR
            };
            for (x, height) in [(1.0, 4.0), (4.0, 10.0), (7.0, 6.0), (10.0, 3.0)] {
                bar(x, height, color);
            }
        }
        // Trois notes d'une grille.
        Icon::Midi => {
            for (x, y) in [(0.0, 6.5), (4.0, 3.5), (8.0, 0.5)] {
                let corner = place.min + vec2(x, y);
                painter.rect_filled(Rect::from_min_size(corner, vec2(4.0, 3.0)), 0, MIDI_COLOR);
            }
        }
    }
}

/// Lit un dossier sur un thread de travail : un disque réseau peut répondre lentement.
fn read(folder: PathBuf, search: String, ctx: &Context) -> Reading {
    let (sender, result) = channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    let (stop, ctx) = (Arc::clone(&cancelled), ctx.clone());
    std::thread::spawn(move || {
        let listing = if search.is_empty() {
            list(&folder)
        } else {
            find(&folder, &search, &stop)
        };
        // Le récepteur a disparu si un autre dossier est ouvert entre-temps.
        let _ = sender.send(listing);
        ctx.request_repaint();
    });
    Reading { result, cancelled }
}

fn is_known(path: &Path) -> bool {
    has_extension(path, &AUDIO_EXTENSIONS) || has_extension(path, &MIDI_EXTENSIONS)
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
}

/// Sous-dossiers et fichiers d'un dossier, sans suivre les liens vers des dossiers : une
/// recherche pourrait tourner en rond.
fn entries(folder: &Path) -> std::io::Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(folder)?.flatten() {
        let path = entry.path();
        if is_hidden(&path) {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => folders.push(path),
            Ok(_) if is_known(&path) => files.push(path),
            _ => {}
        }
    }
    for paths in [&mut folders, &mut files] {
        paths.sort_by_cached_key(|path| natural(&file_name(path)));
    }
    Ok((folders, files))
}

/// Clé de tri : « Kick 2 » avant « Kick 10 », sans tenir compte des majuscules.
fn natural(name: &str) -> Vec<(u64, String)> {
    let mut key = Vec::new();
    let mut rest = name.to_lowercase();
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (number, tail) = rest.split_at(digits);
        let text = tail
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(tail.len());
        let (text, tail) = tail.split_at(text);
        // Sans nombre, le texte seul décide : 0 passe avant tout.
        key.push((number.parse().unwrap_or(0), text.to_owned()));
        rest = tail.to_owned();
    }
    key
}

fn list(folder: &Path) -> Listing {
    match entries(folder) {
        Ok((folders, files)) => Listing {
            folders,
            files,
            ..Default::default()
        },
        Err(error) => Listing {
            error: Some(trf!(
                "Dossier illisible : {error}",
                "Unreadable folder: {error}"
            )),
            ..Default::default()
        },
    }
}

/// Fichiers dont le nom, ou celui d'un sous-dossier traversé, contient tous les mots.
fn find(folder: &Path, search: &str, stop: &AtomicBool) -> Listing {
    let words: Vec<&str> = search.split_whitespace().collect();
    let mut listing = Listing::default();
    let mut visited = 0;
    let mut waiting = vec![folder.to_owned()];
    while let Some(current) = waiting.pop() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        // Un sous-dossier interdit ne cache pas les autres.
        let Ok((folders, files)) = entries(&current) else {
            continue;
        };
        visited += folders.len() + files.len();
        for file in files {
            let place = file.strip_prefix(folder).unwrap_or(&file);
            let place = place.to_string_lossy().to_lowercase();
            if words.iter().all(|word| place.contains(word)) {
                if listing.files.len() == MAX_FOUND {
                    listing.cut = true;
                    return listing;
                }
                listing.files.push(file);
            }
        }
        if visited > MAX_VISITED {
            listing.cut = true;
            break;
        }
        waiting.extend(folders.into_iter().rev());
    }
    listing
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempFolder(PathBuf);

    impl TempFolder {
        fn new(name: &str, files: &[&str]) -> Self {
            let id = std::process::id();
            let folder = std::env::temp_dir().join(format!("rustudio-{id}-{name}"));
            for file in files {
                let path = folder.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, []).unwrap();
            }
            Self(folder)
        }
    }

    impl Drop for TempFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn names(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().map(|path| file_name(path)).collect()
    }

    #[test]
    fn a_folder_shows_what_can_be_added() {
        let files = [
            "Kick 10.wav",
            "kick 2.WAV",
            "Notes.txt",
            "Air.mid",
            ".caché.wav",
            "Voix/a.mp3",
            "basses/b.flac",
        ];
        let folder = TempFolder::new("liste", &files);
        let listing = list(&folder.0);
        assert_eq!(names(&listing.folders), ["basses", "Voix"]);
        assert_eq!(
            names(&listing.files),
            ["Air.mid", "kick 2.WAV", "Kick 10.wav"]
        );
        assert!(list(&folder.0.join("absent")).error.is_some());
    }

    #[test]
    fn a_search_goes_through_the_folders() {
        let files = [
            "Kick.wav",
            "Batterie/Kick sec.wav",
            "Batterie/Caisse.wav",
            "Lis.txt",
        ];
        let folder = TempFolder::new("recherche", &files);
        let search = |words: &str| {
            let stop = AtomicBool::new(false);
            names(&find(&folder.0, words, &stop).files)
        };
        assert_eq!(search("kick"), ["Kick.wav", "Kick sec.wav"]);
        assert_eq!(search("sec batt"), ["Kick sec.wav"]);
        assert_eq!(search("batterie"), ["Caisse.wav", "Kick sec.wav"]);
        assert!(search("lis").is_empty());
        let stopped = find(&folder.0, "kick", &AtomicBool::new(true));
        assert!(stopped.files.is_empty());
    }

    #[test]
    fn a_long_search_is_cut() {
        let files: Vec<_> = (0..MAX_FOUND + 5).map(|n| format!("{n}.wav")).collect();
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let folder = TempFolder::new("longue", &files);
        let listing = find(&folder.0, "wav", &AtomicBool::new(false));
        assert!(listing.cut && listing.files.len() == MAX_FOUND);
    }
}
