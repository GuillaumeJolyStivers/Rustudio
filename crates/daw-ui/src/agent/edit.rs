//! Ce qu'un agent change au projet. Chaque commande travaille sur une copie : refusée, elle
//! n'a rien changé.

use daw_core::effects::EffectSettings;
use daw_core::{MAX_BUSES, MAX_TEMPO, MAX_TRACKS, MIN_TEMPO, Signature, Strip, TempoMap};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::read::{self, Arguments, known, plain};
use crate::automation::{self, Automation, Target};
use crate::curve::Point;
use crate::folders::{Moves, Spot};
use crate::kit::Kit;
use crate::media::Media;
use crate::project::{
    CLIP_GAIN_DB, Clip, GAIN_CEILING_DB, GAIN_FLOOR_DB, LoopRange, MAX_START_SECONDS,
    MIN_CLIP_SECONDS, MIN_NOTE_SECONDS, Marker, Note, Project, Selection, Track,
};
use crate::rhythm::{Hit, Line, MAX_PATTERNS, MAX_STEPS, Pattern};
use crate::sounds;

/// Ce qui change de rang, à suivre par la fenêtre.
#[derive(Debug, Default)]
pub enum Shift {
    #[default]
    None,
    TrackMoved(Moves),
    TrackRemoved(usize),
    BusRemoved,
}

type Edited = Result<(Value, Shift), String>;

const ACCENT: f32 = 1.0;
const PLAIN: f32 = 0.8;
const SOFT: f32 = 0.45;

pub fn run(project: &mut Project, media: &Media, tool: &str, given: Arguments) -> Edited {
    let kept = |value: Value| Ok((value, Shift::None));
    match tool {
        "set_project" => set_project(project, given).and_then(kept),
        "add_marker" => add_marker(project, given).and_then(kept),
        "add_track" => add_track(project, given).and_then(kept),
        "set_track" => set_track(project, given).and_then(kept),
        "move_track" => move_track(project, given),
        "delete_track" => {
            let track = given.track("track", project)?;
            project.remove_track(track);
            let left = json!({"tracks_left": project.tracks.len()});
            Ok((left, Shift::TrackRemoved(track)))
        }
        "add_bus" => add_bus(project, given).and_then(kept),
        "set_bus" => set_bus(project, given).and_then(kept),
        "delete_bus" => {
            let bus = given.bus("bus", project)?;
            project.remove_bus(bus);
            Ok((
                json!({"buses_left": project.buses.len()}),
                Shift::BusRemoved,
            ))
        }
        "set_effects" => set_effects(project, given).and_then(kept),
        "set_instrument" => set_instrument(project, given).and_then(kept),
        "write_notes" => write_notes(project, given).and_then(kept),
        "write_drums" => write_drums(project, given).and_then(kept),
        "set_clip" => set_clip(project, media, given).and_then(kept),
        "copy_clip" => copy_clip(project, given).and_then(kept),
        "split_clip" => split_clip(project, given).and_then(kept),
        "delete_clips" => delete_clips(project, given).and_then(kept),
        "set_automation" => set_automation(project, given).and_then(kept),
        _ => Err(format!("unknown command {tool}")),
    }
}

/// Instant en secondes, dans ce que le projet accepte.
fn instant(map: &TempoMap, beats: f64) -> Result<f64, String> {
    let seconds = map.seconds(beats);
    if seconds.is_finite() && (0.0..=MAX_START_SECONDS).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(format!("beat {beats} is outside the project"))
    }
}

fn name(given: Arguments) -> Option<String> {
    let name = given.text("name")?;
    let name: String = name.chars().filter(|sign| !sign.is_control()).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn fader(db: f64) -> f32 {
    (db as f32).clamp(GAIN_FLOOR_DB, GAIN_CEILING_DB)
}

fn signature(text: &str) -> Result<Signature, String> {
    let parts = text.split_once('/');
    let parsed = parts.and_then(|(beats, unit)| {
        Some(Signature {
            beats: beats.trim().parse().ok()?,
            unit: unit.trim().parse().ok()?,
        })
    });
    parsed
        .filter(|signature| signature.is_valid())
        .ok_or(format!("{text} is not a supported time signature"))
}

fn set_project(project: &mut Project, given: Arguments) -> Result<Value, String> {
    if let Some(tempo) = given.number("tempo") {
        let tempo = tempo as f32;
        if !(MIN_TEMPO..=MAX_TEMPO).contains(&tempo) {
            return Err(format!("tempo must be between {MIN_TEMPO} and {MAX_TEMPO}"));
        }
        project.set_tempo_at(0.0, tempo);
    }
    if let Some(text) = given.text("signature") {
        project.set_signature_at(0.0, signature(text)?);
    }
    if let Some(scale) = given.get("scale") {
        let scale = serde_json::from_value(scale.clone());
        project.scale = Some(scale.map_err(|error| error.to_string())?);
    }
    if let Some(range) = given.get("loop").and_then(Value::as_object) {
        let range = Arguments(range);
        let map = project.tempo_map();
        let at = |name| instant(&map, range.number(name).unwrap_or(0.0));
        let traced = LoopRange::between(at("from")?, at("to")?);
        let traced = traced.ok_or("the loop is too short")?;
        project.loop_range = LoopRange {
            enabled: range.flag("enabled").unwrap_or(true),
            punch: project.loop_range.punch,
            ..traced
        };
    }
    if let Some(db) = given.number("master_db") {
        project.master_db = fader(db);
    }
    if let Some(limiter) = given.get("limiter").and_then(Value::as_object) {
        let limiter = Arguments(limiter);
        let known = &mut project.limiter;
        known.enabled = limiter.flag("enabled").unwrap_or(known.enabled);
        if let Some(db) = limiter.number("ceiling_db") {
            known.ceiling_db = db as f32;
        }
        *known = known.sanitized();
    }
    let signature = project.signature;
    Ok(json!({
        "tempo": project.tempo,
        "signature": format!("{}/{}", signature.beats, signature.unit),
        "scale": project.scale,
        "master_db": project.master_db,
        "limiter": {"enabled": project.limiter.enabled, "ceiling_db": project.limiter.ceiling_db},
    }))
}

fn add_marker(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let time = instant(&project.tempo_map(), given.number("at").unwrap_or(0.0))?;
    let name = name(given).ok_or("the name is empty")?;
    // Au même endroit, un seul repère.
    let near = |marker: &&mut Marker| (marker.time - time).abs() < 1.0e-3;
    if let Some(known) = project.markers.iter_mut().find(near) {
        known.name = name;
    } else {
        project.markers.push(Marker { name, time });
    }
    Ok(json!({"markers": project.markers.len()}))
}

/// Pose un son de la banque. Son nom peut être celui de n'importe quelle langue.
fn choose_sound(track: &mut Track, name: &str) -> Result<(), String> {
    if !track.is_midi() || track.kit.is_some() {
        return Err("only a notes track has a sound; see its kind in get_project".to_owned());
    }
    (track.instrument_plugin, track.outside) = (None, None);
    if name.trim().is_empty() {
        track.sound = None;
        return Ok(());
    }
    let wanted = name.trim().to_lowercase();
    let same = |known: &str| known.to_lowercase() == wanted;
    let mut bank = sounds::bank().iter();
    let found = bank.find(|sound| same(&sound.name) || same(sounds::shown(&sound.name)));
    let found = found.ok_or(format!("no sound is called {name}; see list_sounds"))?;
    let slot = track.sound.get_or_insert_default();
    found.choose(slot, &mut track.effects, true);
    Ok(())
}

fn add_track(project: &mut Project, given: Arguments) -> Result<Value, String> {
    if project.tracks.len() >= MAX_TRACKS {
        return Err(format!("a project has at most {MAX_TRACKS} tracks"));
    }
    let kind = given.text("kind").unwrap_or_default();
    if kind == "audio" {
        project.add_track();
    } else {
        project.add_midi_track();
    }
    let number = project.tracks.len();
    let track = project.tracks.last_mut().ok_or("no room for a track")?;
    if kind == "drums" {
        track.kit = Some(Kit::drums());
    }
    if let Some(name) = name(given) {
        track.name = name;
    }
    if let Some(sound) = given.text("sound") {
        choose_sound(track, sound)?;
    }
    Ok(json!({"track": number, "name": track.name}))
}

fn set_track(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let index = given.track("track", project)?;
    let buses = project.buses.len();
    let output = match given.whole("output") {
        None => None,
        Some(0) => Some(None),
        Some(number) => Some(Some(known(number, buses, "bus")?)),
    };
    let mut sends = Vec::new();
    for send in given.items("sends") {
        let bus = known(send.whole("bus").unwrap_or(0), buses, "bus")?;
        sends.push((bus, send.number("volume_db").map_or(GAIN_FLOOR_DB, fader)));
    }
    let track = &mut project.tracks[index];
    if let Some(name) = name(given) {
        track.name = name;
    }
    if let Some(db) = given.number("volume_db") {
        track.gain_db = fader(db);
    }
    if let Some(pan) = given.number("pan") {
        track.pan = pan as f32;
    }
    track.muted = given.flag("muted").unwrap_or(track.muted);
    track.soloed = given.flag("soloed").unwrap_or(track.soloed);
    track.output = output.unwrap_or(track.output);
    for (bus, db) in sends {
        track.set_send(bus, db);
    }
    if let Some(sound) = given.text("sound") {
        choose_sound(track, sound)?;
    }
    Ok(json!({
        "track": index + 1,
        "name": track.name,
        "volume_db": track.gain_db,
        "pan": track.pan,
        "muted": track.muted,
        "soloed": track.soloed,
    }))
}

fn move_track(project: &mut Project, given: Arguments) -> Edited {
    let track = given.track("track", project)?;
    let before = known(
        given.whole("before").unwrap_or(0),
        project.tracks.len() + 1,
        "place",
    )?;
    // Entre deux pistes d'un même dossier, elle y entre.
    let folder = |index: Option<usize>| project.tracks.get(index?)?.folder;
    let folder = folder(Some(before)).filter(|id| folder(before.checked_sub(1)) == Some(*id));
    let moves = project.place_track(track, Spot { before, folder });
    Ok((
        json!({"track": moves.rank(track) + 1}),
        Shift::TrackMoved(moves),
    ))
}

fn add_bus(project: &mut Project, given: Arguments) -> Result<Value, String> {
    if project.buses.len() >= MAX_BUSES {
        return Err(format!("a project has at most {MAX_BUSES} buses"));
    }
    project.add_bus();
    let number = project.buses.len();
    if let (Some(bus), Some(name)) = (project.buses.last_mut(), name(given)) {
        bus.name = name;
    }
    Ok(json!({"bus": number}))
}

fn set_bus(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let index = given.bus("bus", project)?;
    let bus = &mut project.buses[index];
    if let Some(name) = name(given) {
        bus.name = name;
    }
    if let Some(db) = given.number("volume_db") {
        bus.gain_db = fader(db);
    }
    if let Some(pan) = given.number("pan") {
        bus.pan = pan as f32;
    }
    bus.muted = given.flag("muted").unwrap_or(bus.muted);
    Ok(json!({"bus": index + 1, "volume_db": bus.gain_db, "pan": bus.pan, "muted": bus.muted}))
}

/// Remplace dans `known` ce que `given` nomme, sans rien y ajouter.
fn merge(known: &mut Value, given: &Value, place: &str) -> Result<(), String> {
    if let (Value::Array(known), Value::Array(given)) = (&mut *known, given) {
        let (count, got) = (known.len(), given.len());
        if count != got {
            return Err(format!("{place} needs all its {count} items, not {got}"));
        }
        let mut pairs = known.iter_mut().zip(given).enumerate();
        return pairs
            .try_for_each(|(rank, (old, new))| merge(old, new, &format!("{place}{rank}.")));
    }
    let (Value::Object(known), Value::Object(given)) = (&mut *known, given) else {
        *known = given.clone();
        return Ok(());
    };
    for (name, value) in given {
        let Some(old) = known.get_mut(name) else {
            let names: Vec<_> = known.keys().map(String::as_str).collect();
            let names = names.join(", ");
            return Err(format!("unknown setting {place}{name}; expected: {names}"));
        };
        if old.is_object() && !value.is_object() && !old.as_object().is_some_and(|o| o.is_empty()) {
            return Err(format!("{place}{name} must be an object"));
        }
        merge(old, value, &format!("{place}{name}."))?;
    }
    Ok(())
}

fn merged<T: Serialize + DeserializeOwned>(known: &T, given: &Value) -> Result<T, String> {
    let mut json = plain(known);
    merge(&mut json, given, "")?;
    serde_json::from_value(json).map_err(|error| error.to_string())
}

fn set_effects(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let strip = given.strip(project)?;
    let wanted = given.get("effects").ok_or("missing argument effects")?;
    let mut json = read::effects(&project.effects(strip));
    merge(&mut json, wanted, "")?;
    // La piste qui pilote le compresseur, de son numéro à son rang.
    let key = json["compressor"]["key"].take();
    let key = match key {
        Value::Null => None,
        key => {
            let number = key
                .as_u64()
                .ok_or("compressor.key must be a track number")?;
            let index = known(number, project.tracks.len(), "track")?;
            let allowed = project.possible_drivers(strip);
            if !allowed.iter().any(|(track, _)| *track == index) {
                return Err(format!("track {number} cannot drive this compressor"));
            }
            Some(index)
        }
    };
    let effects = serde_json::from_value::<EffectSettings>(json);
    let mut effects = effects.map_err(|error| error.to_string())?;
    effects.compressor.key = key;
    let effects = effects.sanitized();
    match strip {
        Strip::Track(index) => project.tracks[index].effects = effects,
        Strip::Bus(index) => project.buses[index].effects = effects,
        Strip::Master => project.master.effects = effects,
    }
    Ok(json!({"effects": read::effects(&effects)}))
}

fn set_instrument(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let index = given.track("track", project)?;
    let track = &mut project.tracks[index];
    let synth = track.instrument.ok_or("this is an audio track")?;
    if let Some(wanted) = given.get("synth") {
        let other = track.sound.is_some() || track.kit.is_some();
        if other || track.instrument_plugin.is_some() || track.outside.is_some() {
            return Err("this track does not play the simple synthesizer; \
                        call set_track with an empty sound first"
                .to_owned());
        }
        track.instrument = Some(merged(&synth, wanted)?.sanitized());
    }
    if let Some(wanted) = given.get("arpeggiator") {
        track.arp = merged(&track.arp, wanted)?.sanitized();
    }
    Ok(json!({"synth": plain(&track.instrument), "arpeggiator": plain(&track.arp)}))
}

/// Notes et leur fin, en noires depuis le début du clip, placées dans son contenu.
fn notes(given: Arguments, map: &TempoMap, start: f64, offset: f64) -> Result<Vec<Note>, String> {
    let begin = map.quarters(start);
    let notes = given.items("notes").map(|note| {
        let at = begin + note.number("start").unwrap_or(0.0);
        let from = instant(map, at)?;
        let to = instant(map, at + note.number("length").unwrap_or(0.0))?;
        let velocity = note.number("velocity").map_or(PLAIN, |force| force as f32);
        Ok(Note {
            start: from - start + offset,
            length: (to - from).max(MIN_NOTE_SECONDS),
            pitch: note.whole("pitch").unwrap_or(60).min(127) as u8,
            velocity: velocity.clamp(0.01, 1.0),
        })
    });
    notes.collect()
}

fn no_room(project: &Project, track: usize, start: f64) -> String {
    if !project.tracks[track].is_midi() {
        return "this is an audio track; notes need a notes track".to_owned();
    }
    let beat = project.tempo_map().quarters(start);
    format!("there is no room for a clip at beat {beat}: another one starts there")
}

/// Ce qu'il faut dire d'un clip écrit.
fn written(project: &Project, id: u64) -> Value {
    let map = project.tempo_map();
    let Some((track, rank)) = project.find(id) else {
        return Value::Null;
    };
    let clip = &project.tracks[track].clips[rank];
    let start = map.quarters(clip.start);
    let notes = clip.notes.as_deref().unwrap_or_default();
    let heard = |note: &&Note| (0.0..clip.length).contains(&(note.start - clip.offset));
    json!({
        "clip": id,
        "track": track + 1,
        "start": start,
        "length": map.quarters(clip.end()) - start,
        "notes": notes.len(),
        "notes_outside_the_clip": notes.len() - notes.iter().filter(heard).count(),
    })
}

fn write_notes(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let map = project.tempo_map();
    if given.get("clip").is_some() {
        let (track, rank) = given.clip(project)?;
        let clip = &mut project.tracks[track].clips[rank];
        if clip.pattern.is_some() {
            return Err("this clip plays a drum pattern; use write_drums".to_owned());
        }
        let fresh = notes(given, &map, clip.start, clip.offset)?;
        let known = clip.notes.as_mut().ok_or("this is an audio clip")?;
        if !given.flag("add").unwrap_or(false) {
            known.clear();
        }
        known.extend(fresh);
        known.sort_by(|a, b| a.start.total_cmp(&b.start));
        let id = clip.id;
        return Ok(written(project, id));
    }
    let track = given.track("track", project)?;
    let beat = given.number("start").ok_or("give start, or a clip")?;
    let start = instant(&map, beat)?;
    let mut fresh = notes(given, &map, start, 0.0)?;
    fresh.sort_by(|a, b| a.start.total_cmp(&b.start));
    let end = match given.number("length") {
        Some(length) => instant(&map, beat + length)?,
        // Jusqu'à la fin de la mesure de la dernière note.
        None => {
            let last = fresh.iter().map(Note::end).fold(0.0, f64::max);
            map.bar_after(start + last.max(MIN_CLIP_SECONDS))
        }
    };
    let id = project.add_midi_clip(track, start, end - start);
    let id = id.ok_or_else(|| no_room(project, track, start))?;
    if let Some(clip) = project.clip_mut(id) {
        clip.notes = Some(fresh);
    }
    Ok(written(project, id))
}

/// Une ligne du motif. Toutes ont `length` pas.
fn drum_line(line: Arguments) -> Result<Line, String> {
    let sound = line.get("sound").unwrap_or(&Value::Null);
    let key = match sound {
        Value::String(name) => super::drum_key(name),
        number => number.as_u64().and_then(|key| u8::try_from(key).ok()),
    };
    let key = key.filter(|key| *key <= 127);
    let key = key.ok_or_else(|| {
        let names: Vec<_> = super::DRUMS.iter().map(|(name, _)| *name).collect();
        format!(
            "unknown drum {sound}; expected a MIDI key or {}",
            names.join(", ")
        )
    })?;
    let mut hits = Vec::new();
    for sign in line.text("steps").unwrap_or_default().chars() {
        let strength = match sign {
            '|' | ' ' => continue,
            '.' | '-' => None,
            'x' => Some(PLAIN),
            'X' => Some(ACCENT),
            'o' => Some(SOFT),
            _ => return Err(format!("unknown step {sign}; use . x X o")),
        };
        hits.push(strength.map(|strength| Hit {
            strength,
            ..Hit::default()
        }));
    }
    if hits.is_empty() || hits.len() > MAX_STEPS {
        return Err(format!(
            "{sound} has {} steps; 1 to {MAX_STEPS} are allowed",
            hits.len()
        ));
    }
    let mut line = Line::new(key);
    line.resize(hits.len());
    line.steps_mut().copy_from_slice(&hits);
    Ok(line)
}

fn write_drums(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let mut lines: Vec<Line> = Vec::new();
    for line in given.items("lines") {
        let line = drum_line(line)?;
        if lines.iter().any(|known| known.key == line.key) {
            return Err("the same drum is given twice".to_owned());
        }
        lines.push(line);
    }
    let steps = lines
        .first()
        .map(Line::len)
        .ok_or("give at least one line")?;
    if let Some(other) = lines.iter().find(|line| line.len() != steps) {
        return Err(format!(
            "all lines must have the same number of steps; found {steps} and {}",
            other.len()
        ));
    }
    let changed = if given.get("clip").is_some() {
        let (track, rank) = given.clip(project)?;
        let pattern = project.tracks[track].clips[rank].pattern;
        Some((
            track,
            pattern.ok_or("this clip plays no drum pattern; use write_notes")?,
        ))
    } else {
        None
    };
    let track = match changed {
        Some((track, _)) => track,
        None => given.track("track", project)?,
    };
    let holder = &mut project.tracks[track];
    let Some(kit) = &holder.kit else {
        return Err("this is not a drums track; add one with add_track".to_owned());
    };
    if let Some(line) = lines.iter().find(|line| kit.pad_at(line.key).is_none()) {
        return Err(format!(
            "this kit has no sound for {}",
            super::drum_name(line.key)
        ));
    }
    let fill = |pattern: &mut Pattern| {
        pattern.lines.clone_from(&lines);
        if let Some(name) = name(given) {
            pattern.name = name;
        }
        if let Some(division) = given.whole("steps_per_beat") {
            pattern.division = division as u8;
        }
        if let Some(swing) = given.number("swing") {
            pattern.swing = swing as f32;
        }
    };
    if let Some((_, id)) = changed {
        let mut known = holder.patterns.iter_mut();
        let pattern = known.find(|pattern| pattern.id == id);
        fill(pattern.ok_or("this pattern no longer exists")?);
        project.follow_patterns();
        let (track, rank) = given.clip(project)?;
        return Ok(written(project, project.tracks[track].clips[rank].id));
    }
    if holder.patterns.len() >= MAX_PATTERNS {
        return Err(format!("a track has at most {MAX_PATTERNS} patterns"));
    }
    let mut pattern = Pattern::new(holder.pattern_name(), None);
    fill(&mut pattern);
    let (id, lasting) = (pattern.id, steps as f64 / f64::from(pattern.division));
    holder.patterns.push(pattern);
    let map = project.tempo_map();
    let beat = given.number("start").ok_or("give start, or a clip")?;
    let start = instant(&map, beat)?;
    let end = instant(&map, beat + given.number("length").unwrap_or(lasting))?;
    let clip = project.add_pattern_clip(track, id, start, end - start);
    let clip = clip.ok_or_else(|| no_room(project, track, start))?;
    Ok(written(project, clip))
}

fn set_clip(project: &mut Project, media: &Media, given: Arguments) -> Result<Value, String> {
    let (track, rank) = given.clip(project)?;
    let map = project.tempo_map();
    let id = project.tracks[track].clips[rank].id;
    if given.get("track").is_some() {
        let target = given.track("track", project)?;
        if !project.tracks[target].accepts(&project.tracks[track].clips[rank]) {
            return Err("a clip only moves to a track of the same kind".to_owned());
        }
        project.move_to_track(id, target);
    }
    let clip = project.clip_mut(id).ok_or("this clip no longer exists")?;
    if let Some(beat) = given.number("start") {
        let start = instant(&map, beat)?;
        place(clip, start, &map);
    }
    if let Some(length) = given.number("length") {
        let end = instant(&map, map.quarters(clip.start) + length)?;
        let mut seconds = (end - clip.start).max(MIN_CLIP_SECONDS);
        if !clip.is_midi() {
            // Pas au-delà du son, ni de ce qui se voit déjà.
            let sound = media.sound_of(clip).unwrap_or(0.0) - clip.offset;
            seconds = seconds.min(sound.max(clip.length));
        }
        clip.length = seconds;
        clip.limit_fades();
    }
    if let Some(db) = given.number("gain_db") {
        if clip.is_midi() {
            return Err("only audio clips have a volume; change the velocity of notes".to_owned());
        }
        clip.gain_db = (db as f32).clamp(-CLIP_GAIN_DB, CLIP_GAIN_DB);
    }
    project.follow_patterns();
    Ok(written(project, id))
}

/// Déplace un clip ; celui de notes garde sa durée en temps.
fn place(clip: &mut Clip, start: f64, map: &TempoMap) {
    if !clip.is_midi() {
        clip.follow(start, map);
    } else if map.is_steady() {
        clip.start = start;
    } else {
        let ahead = map.quarters(start) - map.quarters(clip.start);
        clip.remap(|time| map.seconds(map.quarters(time) + ahead));
    }
}

fn copy_clip(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let (track, rank) = given.clip(project)?;
    let map = project.tempo_map();
    let clip = &project.tracks[track].clips[rank];
    let length = map.quarters(clip.end()) - map.quarters(clip.start);
    let copied = project.copy(&Selection::from([clip.id]));
    let first = given.number("start").unwrap_or(0.0);
    let mut made = Vec::new();
    for turn in 0..given.whole("times").unwrap_or(1) {
        let start = instant(&map, first + length * turn as f64)?;
        made.extend(project.paste(&copied, start));
    }
    project.follow_patterns();
    Ok(json!({"clips": made, "end": first + length * made.len() as f64}))
}

fn split_clip(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let (track, rank) = given.clip(project)?;
    let time = instant(&project.tempo_map(), given.number("at").unwrap_or(0.0))?;
    let clip = &project.tracks[track].clips[rank];
    if !clip.can_split(time) {
        return Err("this place is not inside the clip".to_owned());
    }
    let (left, right) = (clip.id, project.next_id());
    project.split_at(time, &Selection::from([left]));
    Ok(json!({"clips": [left, right]}))
}

fn delete_clips(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let ids = given.list("clips").iter().filter_map(Value::as_u64);
    let ids: Selection = ids.collect();
    if let Some(id) = ids.iter().find(|id| project.find(**id).is_none()) {
        return Err(format!("no clip has id {id}; see get_project"));
    }
    project.remove_clips(&ids);
    Ok(json!({"deleted": ids.len()}))
}

fn set_automation(project: &mut Project, given: Arguments) -> Result<Value, String> {
    let strip = given.strip(project)?;
    let map = project.tempo_map();
    let target = match given.text("target") {
        Some("pan") => Target::Pan,
        _ => Target::Volume,
    };
    let points = given.items("points").map(|point| {
        Ok(Point {
            time: instant(&map, point.number("at").unwrap_or(0.0))?,
            value: target
                .scale()
                .limit(point.number("value").unwrap_or(0.0) as f32),
        })
    });
    let points: Vec<Point> = points.collect::<Result<_, String>>()?;
    let buses = project.buses.len();
    let curves = project.automation_mut(strip);
    let curves = curves.ok_or("this strip has no such curve")?;
    curves.retain(|curve| curve.target != target);
    let count = points.len();
    curves.push(Automation { target, points });
    // Range les points et retire une courbe vide.
    automation::sanitize(curves, buses, MAX_START_SECONDS);
    Ok(json!({"points": count}))
}
