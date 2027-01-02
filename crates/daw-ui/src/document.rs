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
    /// La dernière étape est le travail d'un agent, que ses gestes suivants prolongent.
    joined: bool,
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
        self.record(false)
    }

    /// Comme [`Self::commit`], pour le geste d'un agent : ceux d'une même tâche ne font
    /// qu'une étape, tant que la personne ne change rien entre eux.
    pub fn commit_agent(&mut self) -> Vec<String> {
        self.record(true)
    }

    /// Le prochain geste d'un agent commence une nouvelle étape.
    pub fn end_task(&mut self) {
        self.joined = false;
    }

    /// Vrai si annuler ne défait que le travail d'un agent.
    pub fn ends_with_agent(&self) -> bool {
        self.joined && self.project == self.committed
    }

    /// Vrai si un geste de la personne attend encore d'entrer dans l'historique.
    pub fn is_changing(&self) -> bool {
        self.project != self.committed
    }

    fn record(&mut self, agent: bool) -> Vec<String> {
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
        let prolonged = agent && self.joined;
        self.joined = agent;
        self.redo.clear();
        if prolonged {
            return thawed;
        }
        self.undo.push(previous);
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.remove(0);
        }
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
        self.joined = false;
        if let Some(mut previous) = self.undo.pop() {
            previous.copy_folds(&self.project);
            self.redo
                .push(std::mem::replace(&mut self.committed, previous));
            self.project = self.committed.clone();
        }
    }

    pub fn redo(&mut self) {
        self.commit();
        self.joined = false;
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
    fn the_work_of_an_agent_is_one_step_apart_from_the_person() {
        let mut document = Document::default();
        document.project.tempo = 100.0;
        document.commit();
        for tempo in [101.0, 102.0, 103.0] {
            document.project.tempo = tempo;
            document.commit_agent();
            // Une image où la personne ne fait rien.
            document.commit();
        }
        assert!(document.ends_with_agent());
        document.undo();
        assert_eq!(document.project.tempo, 100.0);
        document.redo();
        assert_eq!(document.project.tempo, 103.0);

        // Après une annulation, un geste de la personne ou une nouvelle tâche : une autre étape.
        document.project.tempo = 104.0;
        document.commit_agent();
        document.project.tempo = 105.0;
        document.commit();
        assert!(!document.ends_with_agent());
        document.project.tempo = 106.0;
        document.commit_agent();
        document.end_task();
        document.project.tempo = 107.0;
        document.commit_agent();
        for tempo in [106.0, 105.0, 104.0, 103.0, 100.0, 120.0] {
            document.undo();
            assert_eq!(document.project.tempo, tempo);
        }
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
