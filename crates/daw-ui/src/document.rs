//! Projet ouvert : contenu, historique d'annulation et état d'enregistrement.

use std::path::{Path, PathBuf};

use crate::project::Project;

const HISTORY_LIMIT: usize = 200;

#[derive(Default)]
pub struct Document {
    pub project: Project,
    path: Option<PathBuf>,
    /// Contenu du fichier sur disque.
    saved: Project,
    /// Dernier état enregistré dans l'historique.
    committed: Project,
    undo: Vec<Project>,
    redo: Vec<Project>,
}

impl Document {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let project = Project::load(&path)?;
        Ok(Self {
            path: Some(path),
            saved: project.clone(),
            committed: project.clone(),
            project,
            ..Default::default()
        })
    }

    /// Projet neuf tiré d'un modèle : rien à perdre tant qu'il n'a pas changé.
    pub fn from_template(project: Project) -> Self {
        Self {
            saved: project.clone(),
            committed: project.clone(),
            project,
            ..Default::default()
        }
    }

    /// Projet retrouvé après un arrêt brutal, donc différent de son fichier.
    pub fn recover(path: Option<PathBuf>, project: Project) -> Self {
        let saved = path.as_deref().and_then(|path| Project::load(path).ok());
        Self {
            path,
            saved: saved.unwrap_or_default(),
            committed: project.clone(),
            project,
            ..Default::default()
        }
    }

    pub fn save(&mut self, path: PathBuf) -> Result<(), String> {
        self.project.save(&path)?;
        self.saved = self.project.clone();
        self.path = Some(path);
        Ok(())
    }

    /// Remplace des fichiers par leur copie. Le son ne change pas : ce n'est pas une
    /// étape d'annulation, et tout l'historique suit.
    pub fn relocate(&mut self, copies: &[(PathBuf, PathBuf)]) {
        let states = [&mut self.project, &mut self.committed].into_iter();
        for project in states.chain(&mut self.undo).chain(&mut self.redo) {
            project.relocate(copies);
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn is_dirty(&self) -> bool {
        self.project != self.saved
    }

    /// À appeler à chaque image : les clips liés à un motif suivent ce qui change.
    pub fn follow_patterns(&mut self) {
        if self.project != self.committed {
            self.project.follow_patterns();
        }
    }

    /// À appeler à chaque image où aucun geste n'est en cours : tout ce qui a
    /// changé depuis le dernier appel forme une seule étape d'annulation.
    /// Renvoie les noms des pistes que ces changements dégèlent.
    pub fn commit(&mut self) -> Vec<String> {
        if self.project == self.committed {
            return Vec::new();
        }
        self.committed.copy_folds(&self.project);
        if self.project == self.committed {
            // Replier un dossier n'est pas une étape d'annulation.
            return Vec::new();
        }
        let thawed = self.project.thaw_changed(&self.committed);
        let previous = std::mem::replace(&mut self.committed, self.project.clone());
        self.undo.push(previous);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        thawed
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty() || self.project != self.committed
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) {
        self.commit();
        if let Some(mut previous) = self.undo.pop() {
            previous.copy_folds(&self.project);
            self.redo
                .push(std::mem::replace(&mut self.committed, previous));
            self.project = self.committed.clone();
        }
    }

    pub fn redo(&mut self) {
        self.commit();
        if let Some(mut next) = self.redo.pop() {
            next.copy_folds(&self.project);
            self.undo.push(std::mem::replace(&mut self.committed, next));
            self.project = self.committed.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gesture_is_one_step_and_editing_clears_redo() {
        let mut document = Document::default();
        // Un glissement : beaucoup de valeurs, un seul relâchement.
        for tempo in 121..=140 {
            document.project.tempo = tempo as f32;
        }
        document.commit();
        document.project.tempo = 90.0;
        document.commit();
        document.commit();

        document.undo();
        assert_eq!(document.project.tempo, 140.0);
        document.undo();
        assert_eq!(document.project.tempo, 120.0);
        assert!(!document.can_undo() && !document.is_dirty());
        document.undo();
        document.redo();
        assert_eq!(document.project.tempo, 140.0);
        assert!(document.can_redo() && document.is_dirty());

        document.project.tempo = 60.0;
        document.commit();
        assert!(!document.can_redo());
    }

    #[test]
    fn folding_is_not_a_step() {
        let mut document = Document::default();
        document.project.add_track();
        document.project.add_folder("Dossier".to_owned(), &[0]);
        document.commit();
        document.project.tempo = 90.0;
        document.commit();
        document.project.folders[0].folded = true;
        assert!(document.commit().is_empty());
        document.undo();
        assert_eq!(document.project.tempo, 120.0);
        assert!(document.project.folders[0].folded);
        document.redo();
        assert_eq!(document.project.tempo, 90.0);
        assert!(document.project.folders[0].folded && !document.can_redo());
    }

    #[test]
    fn undoing_back_to_the_saved_state_is_clean() {
        let path = std::env::temp_dir().join(format!("rustudio-{}.rustudio", std::process::id()));
        let mut document = Document::default();
        document.project.tempo = 100.0;
        document.commit();
        document.save(path.clone()).unwrap();
        assert!(!document.is_dirty());
        document.project.tempo = 110.0;
        assert!(document.is_dirty());
        document.undo();
        assert!(!document.is_dirty());

        let reopened = Document::open(path.clone());
        std::fs::remove_file(&path).unwrap();
        let reopened = reopened.unwrap();
        assert_eq!(reopened.project.tempo, 100.0);
        assert!(!reopened.is_dirty() && !reopened.can_undo());
    }
}
