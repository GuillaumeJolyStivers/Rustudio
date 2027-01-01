//! Ce qui sépare deux états d'un projet, en mots.

use std::fmt::Display;

use daw_core::{tr, trf};

use crate::project::{Bus, Clip, PluginSlot, Project, Track};
use crate::strip::format_pan;

/// Un endroit du projet, et ce qui y a changé.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub title: String,
    pub details: Vec<String>,
}

/// Ce qui a changé de `old` à `new`, dans l'ordre de la fenêtre.
pub fn changes(old: &Project, new: &Project) -> Vec<Change> {
    let mut found = Vec::new();
    let mut add = |title: String, details: Vec<String>| {
        if !details.is_empty() {
            found.push(Change { title, details });
        }
    };
    add(tr!("Projet", "Project").to_owned(), whole(old, new));

    let is_twin = |a: &Track, b: &Track| a.is_midi() == b.is_midi();
    let named = |track: &Track| track.name.clone();
    let pairs = pair(&old.tracks, &new.tracks, named, is_twin);
    for (before, after) in pairs {
        match (before, after) {
            (Some(before), Some(after)) => {
                add(after.name.clone(), track(old, before, new, after));
            }
            (None, Some(after)) => {
                let count = after.clips.len();
                let text = trf!(
                    "piste ajoutée, {count} clip(s)",
                    "track added, {count} clip(s)"
                );
                add(after.name.clone(), vec![text]);
            }
            (Some(before), None) => {
                let count = before.clips.len();
                let text = trf!(
                    "piste supprimée, {count} clip(s)",
                    "track deleted, {count} clip(s)"
                );
                add(before.name.clone(), vec![text]);
            }
            (None, None) => {}
        }
    }

    let pairs = pair(&old.buses, &new.buses, |bus| bus.name.clone(), |_, _| true);
    for (before, after) in pairs {
        match (before, after) {
            (Some(before), Some(after)) => {
                add(after.name.clone(), bus(old, before, new, after));
            }
            (None, Some(after)) => add(
                after.name.clone(),
                vec![tr!("bus ajouté", "bus added").to_owned()],
            ),
            (Some(before), None) => add(
                before.name.clone(),
                vec![tr!("bus supprimé", "bus deleted").to_owned()],
            ),
            (None, None) => {}
        }
    }

    let mut master = Vec::new();
    level(&mut master, old.master_db, new.master_db);
    said(
        &mut master,
        old.limiter != new.limiter,
        tr!("limiteur", "limiter"),
    );
    said(
        &mut master,
        old.master.effects != new.master.effects,
        tr!("effets", "effects"),
    );
    plugins(&mut master, &old.master.plugins, &new.master.plugins);
    said(
        &mut master,
        old.master.automation != new.master.automation,
        tr!("automation", "automation"),
    );
    said(
        &mut master,
        old.master.links != new.master.links,
        tr!("boutons liés", "linked knobs"),
    );
    add(tr!("Mixage général", "Master").to_owned(), master);
    found
}

fn said(details: &mut Vec<String>, changed: bool, text: &str) {
    if changed {
        details.push(text.to_owned());
    }
}

fn turned(details: &mut Vec<String>, name: &str, old: impl Display, new: impl Display) {
    let (old, new) = (old.to_string(), new.to_string());
    if old != new {
        details.push(trf!("{name} : {old} > {new}", "{name}: {old} > {new}"));
    }
}

fn level(details: &mut Vec<String>, old: f32, new: f32) {
    let text = |db: f32| trf!("{} dB", "{} dB"; number(db));
    turned(details, tr!("volume", "volume"), text(old), text(new));
}

fn number(value: f32) -> String {
    let text = format!("{value:.1}");
    if daw_core::lang::is_english() {
        text
    } else {
        text.replace('.', ",")
    }
}

/// Réunit ce qui porte le même nom, puis ce qui a le même rang : un nom changé.
fn pair<'a, T>(
    old: &'a [T],
    new: &'a [T],
    name: impl Fn(&T) -> String,
    is_twin: impl Fn(&T, &T) -> bool,
) -> Vec<(Option<&'a T>, Option<&'a T>)> {
    let mut partner: Vec<Option<usize>> = vec![None; new.len()];
    let mut left: Vec<usize> = (0..old.len()).collect();
    for (rank, item) in new.iter().enumerate() {
        let same = |other: &usize| name(&old[*other]) == name(item) && is_twin(&old[*other], item);
        // Plusieurs pistes peuvent porter le même nom : la plus proche d'abord.
        let found = left.iter().copied().filter(same);
        if let Some(found) = found.min_by_key(|other| other.abs_diff(rank)) {
            left.retain(|other| *other != found);
            partner[rank] = Some(found);
        }
    }
    for (rank, item) in new.iter().enumerate() {
        if partner[rank].is_none()
            && let Some(place) = left.iter().position(|other| *other == rank)
            && is_twin(&old[rank], item)
        {
            left.remove(place);
            partner[rank] = Some(rank);
        }
    }
    let kept = new.iter().zip(partner);
    let kept = kept.map(|(item, partner)| (partner.map(|rank| &old[rank]), Some(item)));
    let gone = left.iter().map(|rank| (Some(&old[*rank]), None));
    kept.chain(gone).collect()
}

fn whole(old: &Project, new: &Project) -> Vec<String> {
    let mut details = Vec::new();
    turned(&mut details, "tempo", number(old.tempo), number(new.tempo));
    let signature =
        |project: &Project| format!("{}/{}", project.signature.beats, project.signature.unit);
    turned(
        &mut details,
        tr!("mesure", "time signature"),
        signature(old),
        signature(new),
    );
    said(
        &mut details,
        old.changes != new.changes,
        tr!(
            "changements de tempo et de mesure",
            "tempo and time signature changes"
        ),
    );
    said(
        &mut details,
        old.markers != new.markers,
        tr!("repères", "markers"),
    );
    said(
        &mut details,
        old.loop_range != new.loop_range,
        tr!("boucle", "loop"),
    );
    said(&mut details, old.scale != new.scale, tr!("gamme", "scale"));
    said(
        &mut details,
        old.reference != new.reference,
        tr!("morceau de référence", "reference track"),
    );
    said(
        &mut details,
        old.folders != new.folders,
        tr!("dossiers de pistes", "track folders"),
    );
    let order = |project: &Project| {
        let names = project.tracks.iter().map(|track| track.name.clone());
        names.collect::<Vec<_>>()
    };
    let (before, after) = (order(old), order(new));
    let (mut a, mut b) = (before.clone(), after.clone());
    a.sort();
    b.sort();
    said(
        &mut details,
        before != after && a == b,
        tr!("ordre des pistes", "track order"),
    );
    details
}

/// Nom du bus de ce rang, ou du mixage général.
fn output(project: &Project, bus: Option<usize>) -> String {
    let bus = bus.and_then(|bus| project.buses.get(bus));
    bus.map_or(tr!("mixage général", "master").to_owned(), |bus| {
        bus.name.clone()
    })
}

/// Départs ouverts, par nom de bus.
fn sends(project: &Project, sends: &[f32]) -> Vec<(String, String)> {
    let sends = project.buses.iter().zip(sends);
    sends
        .filter(|(_, db)| **db > crate::project::GAIN_FLOOR_DB)
        .map(|(bus, db)| (bus.name.clone(), number(*db)))
        .collect()
}

fn switched(details: &mut Vec<String>, old: bool, new: bool, [on, off]: [&str; 2]) {
    said(details, !old && new, on);
    said(details, old && !new, off);
}

fn track(old: &Project, before: &Track, new: &Project, after: &Track) -> Vec<String> {
    let mut details = Vec::new();
    turned(&mut details, tr!("nom", "name"), &before.name, &after.name);
    clips(&mut details, &before.clips, &after.clips);
    level(&mut details, before.gain_db, after.gain_db);
    turned(
        &mut details,
        tr!("panoramique", "pan"),
        format_pan(before.pan.into()),
        format_pan(after.pan.into()),
    );
    let muted = [tr!("coupée", "muted"), tr!("plus coupée", "unmuted")];
    switched(&mut details, before.muted, after.muted, muted);
    let solo = [tr!("en solo", "soloed"), tr!("plus en solo", "not soloed")];
    switched(&mut details, before.soloed, after.soloed, solo);
    let frozen = [tr!("gelée", "frozen"), tr!("dégelée", "unfrozen")];
    let is_frozen = |track: &Track| track.frozen.is_some();
    switched(&mut details, is_frozen(before), is_frozen(after), frozen);
    turned(
        &mut details,
        tr!("sortie", "output"),
        output(old, before.output),
        output(new, after.output),
    );
    said(
        &mut details,
        sends(old, &before.sends) != sends(new, &after.sends),
        tr!("départs", "sends"),
    );

    let bare = |slot: &Option<PluginSlot>| slot.iter().map(without_id).collect::<Vec<_>>();
    let same_instrument = before.instrument == after.instrument
        && before.kit == after.kit
        && before.sound == after.sound
        && before.outside == after.outside
        && bare(&before.instrument_plugin) == bare(&after.instrument_plugin);
    said(
        &mut details,
        !same_instrument,
        tr!("instrument", "instrument"),
    );
    said(
        &mut details,
        before.arp != after.arp,
        tr!("arpégiateur", "arpeggiator"),
    );
    said(
        &mut details,
        before.patterns != after.patterns,
        tr!("motifs rythmiques", "drum patterns"),
    );
    said(
        &mut details,
        before.effects != after.effects,
        tr!("effets", "effects"),
    );
    plugins(&mut details, &before.plugins, &after.plugins);
    said(
        &mut details,
        before.automation != after.automation,
        tr!("automation", "automation"),
    );
    said(
        &mut details,
        before.links != after.links,
        tr!("boutons liés", "linked knobs"),
    );
    said(
        &mut details,
        before.input != after.input,
        tr!("entrée enregistrée", "recorded input"),
    );
    said(
        &mut details,
        before.color != after.color || before.folder != after.folder,
        tr!("couleur ou dossier", "colour or folder"),
    );
    details
}

fn bus(old: &Project, before: &Bus, new: &Project, after: &Bus) -> Vec<String> {
    let mut details = Vec::new();
    turned(&mut details, tr!("nom", "name"), &before.name, &after.name);
    level(&mut details, before.gain_db, after.gain_db);
    turned(
        &mut details,
        tr!("panoramique", "pan"),
        format_pan(before.pan.into()),
        format_pan(after.pan.into()),
    );
    let muted = [tr!("coupé", "muted"), tr!("plus coupé", "unmuted")];
    switched(&mut details, before.muted, after.muted, muted);
    turned(
        &mut details,
        tr!("sortie", "output"),
        output(old, before.output),
        output(new, after.output),
    );
    said(
        &mut details,
        sends(old, &before.sends) != sends(new, &after.sends),
        tr!("départs", "sends"),
    );
    said(
        &mut details,
        before.effects != after.effects,
        tr!("effets", "effects"),
    );
    plugins(&mut details, &before.plugins, &after.plugins);
    said(
        &mut details,
        before.automation != after.automation,
        tr!("automation", "automation"),
    );
    said(
        &mut details,
        before.links != after.links,
        tr!("boutons liés", "linked knobs"),
    );
    details
}

fn without_id(slot: &PluginSlot) -> PluginSlot {
    PluginSlot {
        id: 0,
        ..slot.clone()
    }
}

fn plugins(details: &mut Vec<String>, old: &[PluginSlot], new: &[PluginSlot]) {
    let same = |a: &PluginSlot, b: &PluginSlot| a.key.id == b.key.id;
    for (before, after) in pair(old, new, |slot| slot.key.id.clone(), same) {
        match (before, after) {
            (Some(before), Some(after)) => {
                if without_id(before) != without_id(after) {
                    let name = &after.name;
                    details.push(trf!("réglages de {name}", "{name} settings"));
                }
            }
            (None, Some(slot)) => {
                details.push(trf!("plugin ajouté : {}", "plugin added: {}"; slot.name))
            }
            (Some(slot), None) => {
                details.push(trf!("plugin retiré : {}", "plugin removed: {}"; slot.name))
            }
            (None, None) => {}
        }
    }
    let order = |slots: &[PluginSlot]| {
        let ids = slots.iter().map(|slot| slot.key.id.clone());
        ids.collect::<Vec<_>>()
    };
    let (before, after) = (order(old), order(new));
    let (mut a, mut b) = (before.clone(), after.clone());
    a.sort();
    b.sort();
    said(
        details,
        before != after && a == b,
        tr!("ordre des plugins", "plugin order"),
    );
}

/// Compte les clips ajoutés, retirés, déplacés et modifiés.
fn clips(details: &mut Vec<String>, old: &[Clip], new: &[Clip]) {
    let bare = |clip: &Clip| Clip {
        id: 0,
        ..clip.clone()
    };
    let mut old: Vec<_> = old.iter().map(bare).collect();
    let mut new: Vec<_> = new.iter().map(bare).collect();
    /// Retire ce qui va ensemble des deux côtés, et le compte.
    fn take(
        old: &mut Vec<Clip>,
        new: &mut Vec<Clip>,
        fits: impl Fn(&Clip, &Clip) -> bool,
    ) -> usize {
        let before = new.len();
        new.retain(
            |clip| match old.iter().position(|other| fits(other, clip)) {
                Some(place) => {
                    old.remove(place);
                    false
                }
                None => true,
            },
        );
        before - new.len()
    }
    take(&mut old, &mut new, |a, b| a == b);
    let moved = take(&mut old, &mut new, |a, b| {
        *a == Clip {
            start: a.start,
            ..b.clone()
        }
    });
    // Encore au même endroit, avec le même fichier ou d'autres notes.
    let edited = take(&mut old, &mut new, |a, b| {
        let overlap = a.start < b.end() && b.start < a.end();
        overlap && a.is_midi() == b.is_midi() && (a.is_midi() || a.source == b.source)
    });
    let mut say = |count: usize, text: String| {
        if count > 0 {
            details.push(text);
        }
    };
    let (added, removed) = (new.len(), old.len());
    say(
        added,
        trf!("{added} clip(s) ajouté(s)", "{added} clip(s) added"),
    );
    say(
        removed,
        trf!("{removed} clip(s) retiré(s)", "{removed} clip(s) removed"),
    );
    say(
        moved,
        trf!("{moved} clip(s) déplacé(s)", "{moved} clip(s) moved"),
    );
    say(
        edited,
        trf!("{edited} clip(s) modifié(s)", "{edited} clip(s) edited"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Note;
    use crate::project::tests::{clip, project};

    fn said_of(found: &[Change], title: &str) -> Vec<String> {
        let found = found.iter().find(|change| change.title == title);
        found.map_or(Vec::new(), |change| change.details.clone())
    }

    #[test]
    fn changes_are_told_where_they_are() {
        let mut old = project(vec![
            vec![clip(1, 0.0, 1.0), clip(2, 2.0, 1.0), clip(3, 4.0, 1.0)],
            vec![],
        ]);
        old.tracks[0].name = "Voix".into();
        old.tracks[1].name = "Basse".into();
        old.add_midi_track();
        old.tracks[2].name = "Piano".into();
        old.add_midi_clip(2, 0.0, 2.0).unwrap();
        old.add_bus();
        old.buses[0].name = "Salle".into();
        assert_eq!(changes(&old, &old), []);

        // Ce que l'enregistrement ne garde pas ne compte pas.
        let mut same = old.clone();
        same.tracks[0].clips[0].id = 40;
        assert_eq!(changes(&old, &same), []);

        let mut new = old.clone();
        new.tempo = 90.5;
        new.tracks.remove(1);
        new.tracks[0].gain_db = -3.0;
        new.tracks[0].output = Some(0);
        new.tracks[0].clips[0].start = 1.0;
        new.tracks[0].clips[1].length = 0.5;
        new.tracks[0].clips.remove(2);
        new.tracks[1].clips[0].notes = Some(vec![Note {
            start: 0.0,
            length: 1.0,
            pitch: 60,
            velocity: 1.0,
        }]);
        new.add_track();
        new.tracks[2].name = "Guitare".into();
        new.buses[0].muted = true;
        let found = changes(&old, &new);
        assert_eq!(said_of(&found, "Projet"), ["tempo : 120,0 > 90,5"]);
        assert_eq!(
            said_of(&found, "Voix"),
            [
                "1 clip(s) retiré(s)",
                "1 clip(s) déplacé(s)",
                "1 clip(s) modifié(s)",
                "volume : 0,0 dB > -3,0 dB",
                "sortie : mixage général > Salle",
            ]
        );
        assert_eq!(said_of(&found, "Piano"), ["1 clip(s) modifié(s)"]);
        assert_eq!(said_of(&found, "Guitare"), ["piste ajoutée, 0 clip(s)"]);
        assert_eq!(said_of(&found, "Basse"), ["piste supprimée, 0 clip(s)"]);
        assert_eq!(said_of(&found, "Salle"), ["coupé"]);
        assert_eq!(found.len(), 6);
    }

    #[test]
    fn a_renamed_track_is_not_a_new_one() {
        let old = project(vec![vec![clip(1, 0.0, 1.0)], vec![]]);
        let mut new = old.clone();
        new.tracks[0].name = "Voix".into();
        let found = changes(&old, &new);
        assert_eq!(said_of(&found, "Voix"), ["nom : Piste > Voix"]);
    }

    /// Un réglage oublié ici ferait dire à tort que rien n'a changé.
    #[test]
    fn nothing_different_is_called_identical() {
        let temoins = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/projets");
        for file in std::fs::read_dir(temoins).unwrap().flatten() {
            let Ok(project) = Project::load(&file.path()) else {
                continue;
            };
            let json = project.to_json().unwrap();
            let whole = Project::from_json(json.clone()).unwrap();
            // Retirer un champ facultatif revient à lui rendre son défaut.
            let check = |place: &str| {
                let place = format!("/project{place}");
                let fields = json.pointer(&place).unwrap().as_object().unwrap();
                for field in fields.keys() {
                    let mut cut = json.clone();
                    let object = cut.pointer_mut(&place).unwrap();
                    object.as_object_mut().unwrap().remove(field);
                    let Ok(cut) = Project::from_json(cut) else {
                        continue;
                    };
                    assert_eq!(
                        cut == whole,
                        changes(&whole, &cut).is_empty(),
                        "{place} {field}"
                    );
                }
            };
            check("");
            if json.pointer("/project/master").is_some() {
                check("/master");
            }
            for rank in 0..project.tracks.len() {
                check(&format!("/tracks/{rank}"));
            }
            for rank in 0..project.buses.len() {
                check(&format!("/buses/{rank}"));
            }
        }
    }
}
