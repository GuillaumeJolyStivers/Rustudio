//! Couleurs, duplication et dossiers de pistes.
//!
//! Les pistes d'un même dossier se suivent toujours, et un dossier sans piste
//! n'existe pas : sa place est celle de sa première piste.

use daw_core::lang::Text;
use eframe::egui::Color32;
use serde::{Deserialize, Serialize};
use std::ops::Range;

use daw_core::MAX_TRACKS;

use crate::project::{Project, moved_rank};

/// Couleurs au choix. Sans choix, une piste prend une des premières, selon son rang.
pub const PALETTE: [(Text, Color32); 12] = [
    (Text("Bleu", "Blue"), Color32::from_rgb(70, 130, 180)),
    (Text("Vert", "Green"), Color32::from_rgb(95, 150, 95)),
    (Text("Brun", "Brown"), Color32::from_rgb(170, 115, 70)),
    (Text("Violet", "Purple"), Color32::from_rgb(140, 100, 165)),
    (
        Text("Turquoise", "Turquoise"),
        Color32::from_rgb(60, 145, 145),
    ),
    (Text("Rose", "Pink"), Color32::from_rgb(175, 90, 115)),
    (Text("Rouge", "Red"), Color32::from_rgb(200, 75, 70)),
    (Text("Orange", "Orange"), Color32::from_rgb(215, 130, 45)),
    (Text("Jaune", "Yellow"), Color32::from_rgb(185, 160, 50)),
    (
        Text("Vert vif", "Bright green"),
        Color32::from_rgb(70, 170, 100),
    ),
    (Text("Indigo", "Indigo"), Color32::from_rgb(90, 100, 200)),
    (Text("Gris", "Grey"), Color32::from_rgb(125, 130, 140)),
];
/// Celles données d'office.
const AUTOMATIC: usize = 6;
/// Dossier sans couleur.
const PLAIN: Color32 = PALETTE[11].1;

/// Couleur donnée d'office à ce qui a ce rang.
pub fn rank_color(rank: usize) -> Color32 {
    PALETTE[rank % AUTOMATIC].1
}

/// Rang d'une couleur lue sur disque, s'il existe.
pub fn known_color(color: Option<u8>) -> Option<u8> {
    color.filter(|color| usize::from(*color) < PALETTE.len())
}

fn palette_color(color: u8) -> Color32 {
    PALETTE[usize::from(color) % PALETTE.len()].1
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Folder {
    /// Unique dans le projet.
    pub id: u64,
    pub name: String,
    /// Rang dans [`PALETTE`], repris par les pistes qui n'ont pas le leur.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<u8>,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub soloed: bool,
    /// Ses pistes sont cachées.
    #[serde(default)]
    pub folded: bool,
}

impl Folder {
    pub fn color(&self) -> Color32 {
        self.color.map_or(PLAIN, palette_color)
    }
}

/// Déplacements de pistes, à suivre par tout ce qui les désigne par leur rang.
#[derive(Debug, Default, PartialEq)]
pub struct Moves(Vec<(usize, usize)>);

impl Moves {
    pub fn rank(&self, track: usize) -> usize {
        let moves = self.0.iter();
        moves.fold(track, |track, (from, to)| moved_rank(track, *from, *to))
    }
}

/// Où poser une piste ou un dossier : avant la piste de rang `before`, dans `folder`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub before: usize,
    pub folder: Option<u64>,
}

impl Project {
    pub fn track_color(&self, index: usize) -> Color32 {
        let track = &self.tracks[index];
        let folder = || self.folder_of(index).and_then(|folder| folder.color);
        let chosen = track.color.or_else(folder);
        chosen.map_or_else(|| rank_color(index), palette_color)
    }

    pub fn folder(&self, id: u64) -> Option<&Folder> {
        self.folders.iter().find(|folder| folder.id == id)
    }

    pub fn folder_mut(&mut self, id: u64) -> Option<&mut Folder> {
        self.folders.iter_mut().find(|folder| folder.id == id)
    }

    pub fn folder_of(&self, track: usize) -> Option<&Folder> {
        self.folder(self.tracks.get(track)?.folder?)
    }

    /// Rangs des pistes d'un dossier ; vide s'il n'existe pas.
    pub fn members(&self, folder: u64) -> Range<usize> {
        let inside = |track: &&crate::project::Track| track.folder == Some(folder);
        let first = self
            .tracks
            .iter()
            .take_while(|track| !inside(track))
            .count();
        let count = self.tracks[first..].iter().take_while(inside).count();
        first..first + count
    }

    /// Muet et solo d'une piste, avec ceux de son dossier.
    pub fn heard(&self, index: usize) -> (bool, bool) {
        let Some(track) = self.tracks.get(index) else {
            return (false, false);
        };
        let folder = self.folder_of(index);
        let (muted, soloed) = folder.map_or((false, false), |f| (f.muted, f.soloed));
        (track.muted || muted, track.soloed || soloed)
    }

    /// Dissout les dossiers sans rien changer à ce qu'on entend.
    pub fn dissolve_folders(&mut self) {
        for index in 0..self.tracks.len() {
            let heard = self.heard(index);
            let track = &mut self.tracks[index];
            (track.muted, track.soloed) = heard;
            track.folder = None;
        }
        self.folders.clear();
    }

    /// Range ensemble des pistes, à la place de la première, dans un nouveau dossier.
    /// Renvoie ce dossier.
    pub fn add_folder(&mut self, name: String, tracks: &[usize]) -> (Option<u64>, Moves) {
        let mut moves = Moves::default();
        let mut tracks: Vec<_> = tracks.to_vec();
        tracks.sort_unstable();
        tracks.dedup();
        tracks.retain(|track| *track < self.tracks.len());
        let Some(&first) = tracks.first() else {
            return (None, moves);
        };
        // Pas au milieu d'un autre dossier : juste après lui.
        let mut place = first;
        if let Some(old) = self.tracks[first].folder {
            let members = self.members(old);
            if members.clone().any(|member| !tracks.contains(&member)) && first > members.start {
                place = members.end;
            }
        }
        let id = self
            .folders
            .iter()
            .map(|folder| folder.id)
            .max()
            .unwrap_or(0)
            + 1;
        for (rank, track) in tracks.iter().enumerate() {
            let from = moves.rank(*track);
            // Ce qui le précède et vient de partir laisse sa place.
            let spot = if rank == 0 {
                place
            } else {
                moves.rank(tracks[rank - 1]) + 1
            };
            let to = if from < spot { spot - 1 } else { spot };
            self.carry(from, to, &mut moves);
            self.tracks[to].folder = Some(id);
        }
        self.folders.push(Folder {
            id,
            name,
            ..Default::default()
        });
        self.drop_empty_folders();
        (Some(id), moves)
    }

    /// Sort les pistes d'un dossier, qui disparaît.
    pub fn remove_folder(&mut self, id: u64) {
        for track in self.members(id) {
            self.tracks[track].folder = None;
        }
        self.drop_empty_folders();
    }

    pub fn drop_empty_folders(&mut self) {
        let tracks = &self.tracks;
        let used = |folder: &Folder| tracks.iter().any(|track| track.folder == Some(folder.id));
        self.folders.retain(used);
    }

    fn carry(&mut self, from: usize, to: usize, moves: &mut Moves) {
        if from != to {
            self.move_track(from, to);
            moves.0.push((from, to));
        }
    }

    /// Déplace une piste.
    pub fn place_track(&mut self, track: usize, spot: Spot) -> Moves {
        let mut moves = Moves::default();
        if track < self.tracks.len() && spot.before <= self.tracks.len() {
            let shift = usize::from(spot.before > track);
            self.carry(track, spot.before - shift, &mut moves);
            self.tracks[spot.before - shift].folder = spot.folder;
            self.drop_empty_folders();
        }
        moves
    }

    /// Déplace un dossier entier avant la piste de rang `before`, qui ne doit pas être
    /// au milieu d'un autre.
    pub fn place_folder(&mut self, id: u64, before: usize) -> Moves {
        let mut moves = Moves::default();
        let members = self.members(id);
        if before < members.start {
            for (offset, from) in members.enumerate() {
                self.carry(from, before + offset, &mut moves);
            }
        } else if before > members.end && before <= self.tracks.len() {
            for _ in members.clone() {
                self.carry(members.start, before - 1, &mut moves);
            }
        }
        moves
    }

    /// Où irait la piste d'un cran vers le haut ou le bas : elle entre dans un dossier
    /// ouvert, saute un dossier replié et sort du sien par ses bords.
    pub fn next_spot(&self, track: usize, up: bool) -> Option<Spot> {
        let own = self.tracks.get(track)?.folder;
        let other = if up {
            track.checked_sub(1)
        } else {
            Some(track + 1).filter(|other| *other < self.tracks.len())
        };
        let next = other.and_then(|other| self.folder_of(other));
        let next_id = next.map(|folder| folder.id);
        if own != next_id && own.is_some() {
            // Au bord de son dossier.
            let before = if up { track } else { track + 1 };
            let folder = None;
            return Some(Spot { before, folder });
        }
        let other = other?;
        let beyond = |other: usize| if up { other } else { other + 1 };
        let spot = match next {
            Some(folder) if own.is_none() && folder.folded => {
                let members = self.members(folder.id);
                let before = if up { members.start } else { members.end };
                Spot {
                    before,
                    folder: None,
                }
            }
            // Par le bord : la piste reste où elle est, à l'intérieur.
            Some(folder) if own.is_none() => Spot {
                before: if up { track } else { track + 1 },
                folder: Some(folder.id),
            },
            _ => Spot {
                before: beyond(other),
                folder: own,
            },
        };
        Some(spot)
    }

    /// Copie une piste juste après elle, avec ses clips, ses effets et ses plugins.
    /// Renvoie faux s'il n'y a plus de place.
    pub fn duplicate_track(&mut self, index: usize) -> bool {
        if self.tracks.len() >= MAX_TRACKS || index >= self.tracks.len() {
            return false;
        }
        let mut copy = self.tracks[index].clone();
        copy.name = self.copy_name(&copy.name);
        for (clip, id) in copy.clips.iter_mut().zip(self.next_id()..) {
            clip.id = id;
        }
        for pattern in &mut copy.patterns {
            // Un motif de la copie se change sans toucher à l'original.
            let own = pattern.copied(pattern.name.clone());
            let linked = copy.clips.iter_mut();
            for clip in linked.filter(|clip| clip.pattern == Some(pattern.id)) {
                clip.pattern = Some(own.id);
            }
            *pattern = own;
        }
        self.renew_plugins(&mut copy);
        let slots = copy.instrument_plugin.iter_mut().chain(&mut copy.plugins);
        crate::links::forget(&mut copy.links, slots);
        self.insert_track(index + 1, copy);
        true
    }

    /// Donne aux plugins d'une piste venue d'ailleurs des identifiants libres.
    pub fn renew_plugins(&self, track: &mut crate::project::Track) {
        let slots = track.instrument_plugin.iter_mut().chain(&mut track.plugins);
        for (slot, id) in slots.zip(self.next_plugin_id()..) {
            slot.id = id;
        }
    }

    fn copy_name(&self, name: &str) -> String {
        // « Basse 2 » se copie en « Basse 3 ».
        let (stem, number) = match name.rsplit_once(' ') {
            Some((stem, end)) if !stem.is_empty() => match end.parse::<u32>() {
                Ok(number) if number < 10_000 => (stem, number),
                _ => (name, 1),
            },
            _ => (name, 1),
        };
        let mut names = (number + 1..).map(|number| format!("{stem} {number}"));
        let free = |name: &String| self.tracks.iter().all(|track| track.name != *name);
        names.find(free).unwrap_or_default()
    }

    /// Rend sûrs les dossiers lus sur disque : pistes d'un même dossier rassemblées,
    /// dossiers en double, vides ou inconnus retirés.
    pub fn sanitize_folders(&mut self) {
        let mut seen = Vec::new();
        self.folders.retain(|folder| {
            let new = !seen.contains(&folder.id);
            seen.push(folder.id);
            new
        });
        for folder in &mut self.folders {
            folder.color = known_color(folder.color);
        }
        for track in &mut self.tracks {
            track.color = known_color(track.color);
            track.folder = track.folder.filter(|id| seen.contains(id));
        }
        for index in 0..self.tracks.len() {
            let Some(id) = self.tracks[index].folder else {
                continue;
            };
            let end = self.members(id).end;
            if index > end {
                self.move_track(index, end);
            }
        }
        self.drop_empty_folders();
    }

    /// Reprend les dossiers repliés d'un autre état du projet : replier ne change pas
    /// le morceau.
    pub fn copy_folds(&mut self, other: &Self) {
        for folder in &mut self.folders {
            if let Some(other) = other.folder(folder.id) {
                folder.folded = other.folded;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::PluginSlot;
    use crate::project::tests::{clip, project};
    use crate::rhythm::Pattern;

    fn named(names: &str) -> Project {
        let mut project = project(vec![Vec::new(); names.len()]);
        for (track, name) in project.tracks.iter_mut().zip(names.chars()) {
            track.name = name.to_string();
        }
        project
    }

    /// Pistes dans l'ordre ; celles d'un dossier entre parenthèses.
    fn layout(project: &Project) -> String {
        let mut text = String::new();
        let mut open = None;
        for track in &project.tracks {
            if track.folder != open {
                if open.is_some() {
                    text.push(')');
                }
                if track.folder.is_some() {
                    text.push('(');
                }
                open = track.folder;
            }
            text.push_str(&track.name);
        }
        if open.is_some() {
            text.push(')');
        }
        text
    }

    fn rank(project: &Project, name: &str) -> usize {
        let mut tracks = project.tracks.iter();
        tracks.position(|track| track.name == name).unwrap()
    }

    #[test]
    fn tracks_are_gathered_moved_and_released() {
        let mut project = named("abcdef");
        project.tracks[0].effects.compressor.key = Some(4);
        let (drums, moves) = project.add_folder("Rythme".into(), &[4, 1, 2]);
        let drums = drums.unwrap();
        assert_eq!(layout(&project), "a(bce)df");
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|t| moves.rank(t)),
            [0, 1, 2, 4, 3, 5]
        );
        assert_eq!(project.tracks[0].effects.compressor.key, Some(3));
        assert_eq!(project.members(drums), 1..4);

        // Le dossier voyage en bloc, dans les deux sens.
        let moves = project.place_folder(drums, 6);
        assert_eq!(layout(&project), "adf(bce)");
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(|t| moves.rank(t)),
            [0, 3, 4, 5, 1, 2]
        );
        assert_eq!(project.place_folder(drums, 4), Moves::default());
        project.place_folder(drums, 0);
        assert_eq!(layout(&project), "(bce)adf");
        assert_eq!(project.tracks[3].effects.compressor.key, Some(2));

        let into = |before| Spot {
            before,
            folder: Some(drums),
        };
        project.place_track(5, into(1));
        assert_eq!(layout(&project), "(bfce)ad");
        let out = Spot {
            before: 4,
            folder: None,
        };
        project.place_track(0, out);
        assert_eq!(layout(&project), "(fce)bad");
        project.remove_track(1);
        assert_eq!(layout(&project), "(fe)bad");

        // Un dossier vidé disparaît.
        let (_, _) = project.add_folder("Autre".into(), &[0, 1]);
        assert_eq!(layout(&project), "(fe)bad");
        assert_eq!(project.folders.len(), 1);
        let id = project.folders[0].id;
        project.remove_folder(id);
        assert_eq!(layout(&project), "febad");
        assert!(project.folders.is_empty());
    }

    #[test]
    fn a_new_folder_never_splits_another() {
        let mut project = named("abcde");
        project.add_folder("Un".into(), &[0, 1, 2]);
        project.add_folder("Deux".into(), &[1, 4]);
        assert_eq!(layout(&project), "(ac)(be)d");
        project.add_folder("Trois".into(), &[0, 4]);
        assert_eq!(layout(&project), "(ad)(c)(be)");
    }

    #[test]
    fn a_track_walks_through_open_folders_and_over_folded_ones() {
        let mut project = named("abcd");
        let (id, _) = project.add_folder("Dossier".into(), &[1, 2]);
        let step = |project: &mut Project, up| {
            let track = rank(project, "d");
            let spot = project.next_spot(track, up);
            if let Some(spot) = spot {
                project.place_track(track, spot);
            }
            layout(project)
        };
        let up = ["a(bcd)", "a(bdc)", "a(dbc)", "ad(bc)", "da(bc)", "da(bc)"];
        assert_eq!(up.map(|_| step(&mut project, true)), up);
        let down = ["ad(bc)", "a(dbc)", "a(bdc)", "a(bcd)", "a(bc)d", "a(bc)d"];
        assert_eq!(down.map(|_| step(&mut project, false)), down);
        project.folder_mut(id.unwrap()).unwrap().folded = true;
        assert_eq!(step(&mut project, true), "ad(bc)");
        assert_eq!(step(&mut project, false), "a(bc)d");
    }

    #[test]
    fn a_folder_mutes_solos_and_colors_its_tracks() {
        let mut project = named("abc");
        let id = project.add_folder("Dossier".into(), &[0, 1]).0.unwrap();
        let folder = project.folder_mut(id).unwrap();
        (folder.muted, folder.soloed, folder.color) = (true, true, Some(7));
        project.tracks[1].color = Some(3);
        assert_eq!(project.heard(0), (true, true));
        assert_eq!(project.heard(2), (false, false));
        assert_eq!(project.track_color(0), PALETTE[7].1);
        assert_eq!(project.track_color(1), PALETTE[3].1);
        assert_eq!(project.track_color(2), PALETTE[2].1);
        project.dissolve_folders();
        assert_eq!(layout(&project), "abc");
        assert_eq!(project.heard(0), (true, true));
        assert_eq!(project.heard(2), (false, false));
    }

    #[test]
    fn a_duplicated_track_has_its_own_clips_plugins_and_patterns() {
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)], vec![clip(2, 0.0, 1.0)]]);
        project.tracks[1].name = "Basse".into();
        let slot = |id| PluginSlot {
            state: None,
            enabled: true,
            ..crate::plugins::missing(id)
        };
        project.tracks[0].plugins = vec![slot(1), slot(2)];
        project.tracks[0].effects.eq.enabled = true;
        // La basse suit la piste copiée, qui garde ce rôle.
        project.tracks[1].effects.compressor.key = Some(0);
        assert!(project.duplicate_track(0));
        assert_eq!(project.tracks[1].name, "Piste 2");
        assert_eq!(project.tracks[1].effects, project.tracks[0].effects);
        assert_eq!(project.tracks[2].effects.compressor.key, Some(0));
        let ids: Vec<_> = project.plugins().map(|slot| slot.id).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
        assert_eq!(project.tracks[1].clips[0].id, 3);

        let drums = project.add_rhythm_track(0.0).unwrap();
        let (track, _) = project.find(drums).unwrap();
        assert!(project.duplicate_track(track));
        let pattern = |project: &Project, track: usize| -> Pattern {
            let id = project.tracks[track].clips[0].pattern.unwrap();
            project.tracks[track].pattern(id).unwrap().clone()
        };
        let (original, copy) = (pattern(&project, track), pattern(&project, track + 1));
        assert_ne!(original.id, copy.id);
        assert_eq!(original.lines, copy.lines);

        while project.tracks.len() < MAX_TRACKS {
            project.add_track();
        }
        assert!(!project.duplicate_track(0));
    }

    #[test]
    fn a_frozen_copy_stays_frozen_until_it_changes() {
        let mut project = project(vec![vec![clip(1, 0.0, 1.0)]]);
        project.tracks[0].frozen = Some("gel.wav".into());
        let before = project.clone();
        project.duplicate_track(0);
        assert!(project.thaw_changed(&before).is_empty());
        let before = project.clone();
        project.tracks[1].clips[0].start = 0.5;
        assert_eq!(project.thaw_changed(&before), ["Piste 2"]);
        assert!(project.tracks[0].frozen.is_some());
    }

    #[test]
    fn folders_of_a_broken_file_are_repaired() {
        let mut project = named("abcdef");
        for (track, folder) in [(0, 5), (2, 5), (3, 9), (4, 5), (5, 7)] {
            project.tracks[track].folder = Some(folder);
        }
        project.tracks[1].color = Some(200);
        for id in [5, 5, 7, 8] {
            project.folders.push(Folder {
                id,
                color: Some(99),
                folded: true,
                ..Default::default()
            });
        }
        let safe = Project::from_json(project.to_json().unwrap()).unwrap();
        assert_eq!(layout(&safe), "(ace)bd(f)");
        assert_eq!(safe.folders.len(), 2);
        assert!(safe.folders.iter().all(|f| f.color.is_none() && f.folded));
        assert!(safe.tracks.iter().all(|track| track.color.is_none()));
        let again = Project::from_json(safe.to_json().unwrap()).unwrap();
        assert_eq!(again, safe);
        // Un projet sans dossier s'écrit comme avant.
        let plain = named("a").to_json().unwrap().to_string();
        assert!(!plain.contains("folder") && !plain.contains("color"));
    }
}
