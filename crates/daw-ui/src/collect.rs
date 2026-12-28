//! Rassemble dans le dossier d'un projet les fichiers qu'il va chercher ailleurs.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use crate::media::file_name;

/// Sous-dossier du projet qui reçoit les copies.
pub const FOLDER: &str = "Fichiers audio";

/// Original et copie.
pub type Copy = (PathBuf, PathBuf);

/// Copies à faire pour que `files` soient tous dans `folder`. Deux fichiers de même
/// nom restent distincts, et rien d'existant n'est remplacé.
pub fn plan<'a>(files: impl Iterator<Item = &'a Path>, folder: &Path) -> Vec<Copy> {
    let outside: BTreeSet<_> = files.filter(|file| !is_inside(file, folder)).collect();
    let folder = folder.join(FOLDER);
    // En minuscules : Windows et macOS ne distinguent pas la casse.
    let mut taken = BTreeSet::new();
    let copies = outside.into_iter().map(|file| {
        let stem = Path::new(&file_name(file)).with_extension("");
        let stem = stem.to_string_lossy();
        let extension = file.extension().map_or(String::new(), |extension| {
            format!(".{}", extension.to_string_lossy())
        });
        let names = (1..).map(|number| match number {
            1 => format!("{stem}{extension}"),
            _ => format!("{stem} {number}{extension}"),
        });
        let mut free = names
            .filter(|name| !taken.contains(&name.to_lowercase()) && !folder.join(name).exists());
        let name = free.next().unwrap_or_default();
        taken.insert(name.to_lowercase());
        (file.to_owned(), folder.join(name))
    });
    copies.collect()
}

/// Vrai si le projet notera ce fichier par un chemin relatif qui reste chez lui.
fn is_inside(file: &Path, folder: &Path) -> bool {
    file.strip_prefix(folder).is_ok_and(|rest| {
        rest.components()
            .all(|part| matches!(part, Component::Normal(_)))
    })
}

/// Copie tout, ou rien : un échec efface les copies déjà faites. Bloquant.
pub fn copy(copies: &[Copy]) -> Result<(), String> {
    for (index, (from, to)) in copies.iter().enumerate() {
        if let Err(error) = copy_one(from, to) {
            for (_, done) in &copies[..index] {
                let _ = std::fs::remove_file(done);
            }
            return Err(format!("{} : {error}", file_name(from)));
        }
    }
    Ok(())
}

/// Le fichier n'apparaît sous son nom qu'une fois complet.
fn copy_one(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(folder) = to.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut partial = to.as_os_str().to_owned();
    partial.push(".partiel");
    let copied = std::fs::copy(from, &partial).and_then(|_| std::fs::rename(&partial, to));
    if copied.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::kit::Kit;
    use crate::project::Project;
    use crate::project::tests::{clip, project};

    #[test]
    fn a_collected_project_opens_after_it_moves() {
        let root = std::env::temp_dir().join(format!("rustudio-rassembler-{}", std::process::id()));
        let home = root.join("projet");
        for (name, content) in [
            ("a/Voix.wav", "un"),
            ("b/voix.wav", "deux"),
            ("b/gel.wav", "gel"),
            ("b/caisse.wav", "caisse"),
        ] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        std::fs::create_dir_all(home.join("Enregistrements")).unwrap();
        std::fs::write(home.join("Enregistrements/prise.wav"), "trois").unwrap();
        let sources = [
            root.join("a/Voix.wav"),
            home.join("../b/voix.wav"),
            home.join("Enregistrements/prise.wav"),
            root.join("a/Voix.wav"),
        ];
        let clips = sources.iter().zip(1..).map(|(source, id)| {
            let mut clip = clip(id, 0.0, 1.0);
            clip.source = source.clone();
            clip
        });
        let mut document = Document::default();
        document.project = project(vec![clips.collect()]);
        document.project.tracks[0].frozen = Some(root.join("b/gel.wav"));
        document.project.add_midi_track();
        let mut kit = Kit::default();
        kit.add(vec![root.join("b/caisse.wav")], Some(36));
        document.project.tracks[1].kit = Some(kit);
        let mut slot = crate::sounds::SoundSlot::default();
        slot.files[2] = Some(root.join("b/caisse.wav"));
        document.project.tracks[1].sound = Some(slot);
        document.commit();

        let copies = plan(document.project.files(), &home);
        assert_eq!(copies.len(), 4, "{copies:?}");
        copy(&copies).unwrap();
        // Une seconde fois : les noms pris ne sont pas écrasés.
        let again = plan(document.project.files(), &home);
        assert!(again.iter().all(|(_, to)| !to.exists()));

        document.relocate(&copies);
        assert!(plan(document.project.files(), &home).is_empty());
        assert!(document.commit().is_empty(), "la piste reste gelée");
        assert!(document.project.tracks[0].frozen.is_some());
        let path = home.join("test.rustudio");
        document.save(path).unwrap();

        // Les originaux sont intacts, puis disparaissent, le dossier change de place.
        assert_eq!(std::fs::read(root.join("a/Voix.wav")).unwrap(), b"un");
        for folder in ["a", "b"] {
            std::fs::remove_dir_all(root.join(folder)).unwrap();
        }
        let moved = root.join("ailleurs");
        std::fs::rename(&home, &moved).unwrap();
        let opened = Project::load(&moved.join("test.rustudio")).unwrap();
        let contents = opened.clips().map(|clip| std::fs::read(&clip.source));
        let contents: Vec<_> = contents.map(Result::unwrap).collect();
        assert_eq!(contents, [&b"un"[..], b"deux", b"trois", b"un"]);
        let grains = opened.tracks[1].sound.as_ref().unwrap().files[2].clone();
        assert_eq!(std::fs::read(grains.unwrap()).unwrap(), b"caisse");
        let others = [
            opened.tracks[0].frozen.as_deref(),
            opened.tracks[1]
                .kit
                .as_ref()
                .and_then(|kit| kit.files().next()),
        ];
        let others = others.map(|path| std::fs::read(path.unwrap()).unwrap());
        assert_eq!(others, [b"gel".to_vec(), b"caisse".to_vec()]);

        // Annuler ne ramène pas les anciens chemins.
        document.undo();
        document.redo();
        assert!(plan(document.project.files(), &home).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_copy_leaves_nothing() {
        let root = std::env::temp_dir().join(format!("rustudio-copie-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.wav"), "a").unwrap();
        let files = [root.join("a.wav"), root.join("absent.wav")];
        let copies = plan(files.iter().map(PathBuf::as_path), &root.join("projet"));
        let error = copy(&copies).unwrap_err();
        assert!(error.starts_with("absent.wav"), "{error}");
        let left = std::fs::read_dir(root.join("projet").join(FOLDER)).unwrap();
        assert_eq!(left.count(), 0);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
