//! Copie de secours du projet ouvert, retrouvée après un arrêt brutal.
//!
//! Chaque Rustudio lancé possède un fichier verrou, que le système libère s'il
//! s'arrête, même brutalement, et une copie du projet tant qu'il est modifié. Une
//! copie dont le verrou est libre vient donc d'une session interrompue.

use daw_core::{tr, trf};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use daw_plugins::PluginKey;
use serde::{Deserialize, Serialize};

use crate::project::{Project, write_atomic};

/// Ce qu'un arrêt brutal peut faire perdre, au plus.
const INTERVAL: Duration = Duration::from_secs(5);
/// Un verrou sans copie, plus récent, peut venir d'un Rustudio en train de démarrer.
const STALE_LOCK: Duration = Duration::from_secs(60);
/// Attente au plus avant de charger un plugin.
const SECURE_TIMEOUT: Duration = Duration::from_secs(2);
const LOCK_EXTENSION: &str = "verrou";
const COPY_EXTENSION: &str = "secours";
/// Plugin en cause, écrit en plein plantage.
const NOTE_EXTENSION: &str = "plantage";

#[derive(Serialize, Deserialize)]
struct Copy {
    /// Fichier du projet, s'il a déjà été enregistré.
    path: Option<PathBuf>,
    /// Chemins des fichiers audio complets.
    project: serde_json::Value,
}

/// Projet d'une session interrompue. Réservé à ce Rustudio tant qu'il existe.
pub struct Orphan {
    pub path: Option<PathBuf>,
    pub project: Project,
    pub modified: SystemTime,
    lock_path: PathBuf,
    _lock: File,
}

impl Orphan {
    /// Le projet a été enregistré après cette copie.
    pub fn is_outdated(&self) -> bool {
        let saved = self.path.as_ref().and_then(|path| modified(path));
        saved.is_some_and(|saved| saved > self.modified)
    }

    /// Efface la copie pour de bon.
    pub fn discard(self) {
        // Le verrou en dernier : sans lui, la copie ne serait jamais retrouvée.
        let _ = std::fs::remove_file(self.lock_path.with_extension(COPY_EXTENSION));
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

enum Task {
    Write {
        path: Option<PathBuf>,
        project: Box<Project>,
        /// Copie dont vient ce projet, à effacer une fois celle-ci écrite.
        replaces: Option<Box<Orphan>>,
    },
    Clear,
    /// Prévient que tout ce qui précède est écrit.
    Tell(Sender<()>),
}

/// Protège le projet de cette session. Détruit sans [`Self::finish`], par exemple
/// quand l'application plante, laisse la copie en place.
pub struct Recovery {
    lock_path: PathBuf,
    lock: File,
    tasks: Sender<Task>,
    errors: Receiver<String>,
    worker: JoinHandle<()>,
    /// Dernier état confié au thread d'écriture.
    written: Option<(Option<PathBuf>, Project)>,
    checked: Instant,
}

impl Recovery {
    /// Fichier où noter le plugin qui ferait planter cette session.
    pub fn note(&self) -> PathBuf {
        self.lock_path.with_extension(NOTE_EXTENSION)
    }

    pub fn start(folder: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        let (lock_path, lock) = reserve(folder)?;
        let copy = lock_path.with_extension(COPY_EXTENSION);
        let (tasks, work) = channel();
        let (failed, errors) = channel();
        let worker = std::thread::spawn(move || {
            for task in work {
                if let Err(error) = run(&copy, task) {
                    // L'application se ferme : plus personne à prévenir.
                    let _ = failed.send(error);
                }
            }
        });
        Ok(Self {
            lock_path,
            lock,
            tasks,
            errors,
            worker,
            written: None,
            checked: Instant::now(),
        })
    }

    /// À appeler régulièrement : garde une copie de `project` s'il diffère de son
    /// fichier. L'écriture se fait dans un autre thread.
    pub fn update(&mut self, path: Option<&Path>, project: &Project, dirty: bool) {
        if !dirty {
            if self.written.take().is_some() {
                self.submit(Task::Clear);
            }
        } else if self.checked.elapsed() >= INTERVAL {
            self.write(path, project, None);
        }
    }

    /// Copie le projet sans attendre son tour, et ne rend la main qu'une fois la copie sur le
    /// disque : ce qui suit risque de tout faire planter.
    pub fn secure(&mut self, path: Option<&Path>, project: &Project, dirty: bool) {
        if !dirty {
            return;
        }
        self.write(path, project, None);
        let (sender, told) = channel();
        self.submit(Task::Tell(sender));
        // Un disque trop lent ne doit pas figer la fenêtre.
        let _ = told.recv_timeout(SECURE_TIMEOUT);
    }

    /// Reprend un projet retrouvé, protégé aussitôt par cette session.
    pub fn adopt(&mut self, orphan: Orphan) -> (Option<PathBuf>, Project) {
        let (path, project) = (orphan.path.clone(), orphan.project.clone());
        self.write(path.as_deref(), &project, Some(Box::new(orphan)));
        (path, project)
    }

    fn write(&mut self, path: Option<&Path>, project: &Project, replaces: Option<Box<Orphan>>) {
        self.checked = Instant::now();
        let known = self.written.as_ref();
        let same = known.is_some_and(|(p, written)| p.as_deref() == path && written == project);
        if same && replaces.is_none() {
            return;
        }
        self.written = Some((path.map(Path::to_owned), project.clone()));
        self.submit(Task::Write {
            path: path.map(Path::to_owned),
            project: Box::new(project.clone()),
            replaces,
        });
    }

    fn submit(&self, task: Task) {
        // Le thread ne s'arrête qu'avec nous.
        let _ = self.tasks.send(task);
    }

    /// Dernière erreur d'écriture. Une nouvelle tentative suivra.
    pub fn take_error(&mut self) -> Option<String> {
        let error = self.errors.try_iter().last()?;
        self.written = None;
        Some(error)
    }

    /// Fermeture normale. `keep` : le projet n'a pas été enregistré et personne n'a
    /// demandé de l'abandonner.
    pub fn finish(self, keep: bool) {
        if !keep {
            self.submit(Task::Clear);
        }
        drop(self.tasks);
        let _ = self.worker.join();
        drop(self.lock);
        if !self.lock_path.with_extension(COPY_EXTENSION).exists() {
            let _ = std::fs::remove_file(&self.lock_path);
        }
    }
}

fn run(copy: &Path, task: Task) -> Result<(), String> {
    match task {
        Task::Write {
            path,
            project,
            replaces,
        } => {
            let project = project.to_json()?;
            let json =
                serde_json::to_vec(&Copy { path, project }).map_err(|error| error.to_string())?;
            write_atomic(copy, &json)?;
            if let Some(orphan) = replaces {
                orphan.discard();
            }
            Ok(())
        }
        Task::Tell(sender) => {
            // Plus personne n'attend : l'attente a été trop longue.
            let _ = sender.send(());
            Ok(())
        }
        Task::Clear => match std::fs::remove_file(copy) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        },
    }
}

/// Crée et prend un verrou au nom encore libre.
fn reserve(folder: &Path) -> Result<(PathBuf, File), String> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let stamp = now.map_or(0, |elapsed| elapsed.as_millis());
    for number in 0..100 {
        let name = format!("{stamp}-{}-{number}.{LOCK_EXTENSION}", std::process::id());
        let path = folder.join(name);
        let created = OpenOptions::new().write(true).create_new(true).open(&path);
        match created {
            Ok(file) if file.try_lock().is_ok() => return Ok((path, file)),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Err(tr!("aucun verrou disponible", "no lock available").to_owned())
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// Plugins qui ont fait planter une session passée. Chaque note n'est lue qu'une fois ; à
/// appeler avant [`find`], qui réserve les verrous.
pub fn culprits(folder: &Path) -> Vec<PluginKey> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let notes = entries.flatten().map(|entry| entry.path());
    let notes = notes.filter(|path| {
        let end = path.extension().unwrap_or_default();
        end == NOTE_EXTENSION || end == daw_plugins::ATTEMPT_EXTENSION
    });
    // Une session a pu laisser les deux.
    let notes: BTreeSet<_> = notes
        .map(|path| path.with_extension(NOTE_EXTENSION))
        .collect();
    let over = notes.into_iter().filter(|path| {
        let lock = OpenOptions::new()
            .write(true)
            .open(path.with_extension(LOCK_EXTENSION));
        // Sans verrou, sa session est finie ; refusé, elle charge peut-être un plugin.
        lock.map_or(true, |lock| lock.try_lock().is_ok())
    });
    over.filter_map(|path| daw_plugins::take_note(&path))
        .collect()
}

/// Projets des sessions interrompues, du plus récent au plus ancien. Une copie
/// illisible reste sur le disque, mais n'est pas proposée.
pub fn find(folder: &Path) -> Vec<Orphan> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<_> = entries
        .filter_map(|entry| open(entry.ok()?.path()))
        .collect();
    found.sort_by_key(|orphan| std::cmp::Reverse(orphan.modified));
    found
}

fn open(lock_path: PathBuf) -> Option<Orphan> {
    if lock_path.extension()? != LOCK_EXTENSION {
        return None;
    }
    let lock = OpenOptions::new().write(true).open(&lock_path).ok()?;
    // Refusé : ce Rustudio est toujours ouvert.
    lock.try_lock().ok()?;
    let copy = lock_path.with_extension(COPY_EXTENSION);
    let Some(modified) = modified(&copy) else {
        let age = self::modified(&lock_path).and_then(|date| date.elapsed().ok());
        if age.is_some_and(|age| age > STALE_LOCK) {
            let _ = std::fs::remove_file(&lock_path);
        }
        return None;
    };
    let content: Copy = serde_json::from_slice(&std::fs::read(&copy).ok()?).ok()?;
    Some(Orphan {
        project: Project::from_json(content.project).ok()?,
        path: content.path,
        modified,
        lock_path,
        _lock: lock,
    })
}

/// « il y a 5 min », pour situer une copie sans connaître le fuseau horaire.
pub fn age(date: SystemTime) -> String {
    let minutes = date
        .elapsed()
        .map_or(0, |elapsed| elapsed.as_secs().div_ceil(60));
    match minutes {
        0..=1 => tr!("il y a moins d'une minute", "less than a minute ago").to_owned(),
        2..=119 => trf!("il y a {minutes} min", "{minutes} min ago"),
        120..=2_879 => trf!("il y a {} h", "{} h ago"; minutes / 60),
        _ => trf!("il y a {} jours", "{} days ago"; minutes / 1_440),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("rustudio-secours-{}-{name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&path);
            Self(path)
        }

        fn files(&self) -> usize {
            std::fs::read_dir(&self.0).unwrap().count()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn project(tempo: f32) -> Project {
        let mut project = Project {
            tempo,
            ..Default::default()
        };
        project.add_midi_track();
        project.add_midi_clip(0, 0.0, 2.0);
        project
    }

    /// Arrêt brutal, une fois les écritures en attente terminées.
    fn crash(recovery: Recovery) {
        let Recovery {
            tasks,
            worker,
            lock,
            ..
        } = recovery;
        drop(tasks);
        worker.join().unwrap();
        drop(lock);
    }

    #[test]
    fn a_crash_gives_the_project_back() {
        let folder = Folder::new("retour");
        let mut recovery = Recovery::start(&folder.0).unwrap();
        let place = std::env::temp_dir().join("chanson.rustudio");
        recovery.write(Some(&place), &project(99.0), None);
        recovery.write(Some(&place), &project(100.0), None);
        // Toujours ouvert : rien n'est proposé.
        assert!(find(&folder.0).is_empty());
        crash(recovery);

        let mut found = find(&folder.0);
        assert_eq!(found.len(), 1);
        // Réservé : un second Rustudio ne le propose pas aussi.
        assert!(find(&folder.0).is_empty());
        let mut recovery = Recovery::start(&folder.0).unwrap();
        let (path, recovered) = recovery.adopt(found.remove(0));
        assert_eq!((path, recovered), (Some(place), project(100.0)));

        // Un second arrêt ne perd rien non plus, et l'ancienne copie est partie.
        crash(recovery);
        let found = find(&folder.0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].project, project(100.0));
        assert_eq!(folder.files(), 2);
    }

    #[test]
    fn the_plugin_that_crashed_is_named_once() {
        let folder = Folder::new("coupable");
        let mut recovery = Recovery::start(&folder.0).unwrap();
        recovery.write(None, &project(100.0), None);
        let json = r#"{"path":"C:/CLAP/x.clap","id":"x"}"#;
        std::fs::write(recovery.note(), json).unwrap();
        // Cette session tourne encore : elle est en train de le charger.
        assert!(culprits(&folder.0).is_empty());
        crash(recovery);
        let found = culprits(&folder.0);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "x");
        assert!(culprits(&folder.0).is_empty());
        // Le projet, lui, attend toujours.
        assert_eq!(find(&folder.0).len(), 1);
    }

    #[test]
    fn a_normal_exit_leaves_nothing_behind() {
        let folder = Folder::new("propre");
        let mut recovery = Recovery::start(&folder.0).unwrap();
        recovery.write(None, &project(100.0), None);
        recovery.finish(false);
        assert_eq!(folder.files(), 0);

        // Enregistré, puis arrêt brutal : rien à récupérer.
        let mut recovery = Recovery::start(&folder.0).unwrap();
        recovery.write(None, &project(100.0), None);
        recovery.update(None, &project(100.0), false);
        crash(recovery);
        assert!(find(&folder.0).is_empty());

        // Fermé sans que l'utilisateur ait choisi : la copie reste.
        let mut recovery = Recovery::start(&folder.0).unwrap();
        recovery.write(None, &project(100.0), None);
        recovery.finish(true);
        let mut found = find(&folder.0);
        assert_eq!(found.len(), 1);
        found.remove(0).discard();
        assert!(find(&folder.0).is_empty());
    }

    #[test]
    fn copies_are_spaced_out_and_damage_is_ignored() {
        let folder = Folder::new("abime");
        let mut recovery = Recovery::start(&folder.0).unwrap();
        recovery.update(None, &project(100.0), true);
        assert!(recovery.written.is_none(), "trop tôt");
        recovery.checked -= INTERVAL;
        recovery.update(None, &project(100.0), true);
        assert!(recovery.written.is_some());
        let copy = recovery.lock_path.with_extension(COPY_EXTENSION);
        crash(recovery);
        std::fs::write(&copy, "abîmé").unwrap();
        assert!(find(&folder.0).is_empty());
        assert!(copy.exists());
    }

    #[test]
    fn a_failed_copy_is_reported_and_retried() {
        let folder = Folder::new("echec");
        let mut recovery = Recovery::start(&folder.0).unwrap();
        let copy = recovery.lock_path.with_extension(COPY_EXTENSION);
        // Un dossier à la place du fichier : l'écriture échoue.
        std::fs::create_dir_all(copy.join("plein")).unwrap();
        recovery.write(None, &project(100.0), None);
        let error = recovery.errors.recv_timeout(Duration::from_secs(10));
        assert!(error.is_ok());
        recovery.write(None, &project(101.0), None);
        while recovery.take_error().is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(recovery.written.is_none());
    }

    #[test]
    fn ages_are_readable() {
        let ago = |seconds| age(SystemTime::now() - Duration::from_secs(seconds));
        assert_eq!(ago(20), "il y a moins d'une minute");
        assert_eq!(ago(290), "il y a 5 min");
        assert_eq!(ago(3 * 3_600 + 5), "il y a 3 h");
        assert_eq!(ago(3 * 86_400), "il y a 3 jours");
    }
}
