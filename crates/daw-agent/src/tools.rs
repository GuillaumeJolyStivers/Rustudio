//! Les commandes offertes aux agents : leur nom, leur forme et le droit qu'elles demandent.
//! Ce qu'elles font est écrit du côté de l'interface.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Ce que la personne permet, du moins au plus.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Right {
    /// Lire, mesurer et lancer la lecture.
    #[default]
    Read,
    /// Modifier le projet ouvert, toujours annulable.
    Edit,
    /// Aussi enregistrer, exporter et importer des fichiers.
    Whole,
}

pub struct Tool {
    pub name: &'static str,
    pub right: Right,
    description: &'static str,
    /// Propriétés d'un schéma JSON.
    properties: &'static str,
    required: &'static [&'static str],
}

const fn tool(
    right: Right,
    name: &'static str,
    description: &'static str,
    required: &'static [&'static str],
    properties: &'static str,
) -> Tool {
    Tool {
        name,
        right,
        description,
        properties,
        required,
    }
}

/// Toujours dans le même ordre.
pub const ALL: &[Tool] = &[
    tool(
        Right::Read,
        "get_project",
        "Overview of the open project: tempo, time signature, scale, loop, markers, mixer, \
         tracks with their clips, whether it is playing, what this agent may do, and the state \
         of the last export. Start here.",
        &[],
        "{}",
    ),
    tool(
        Right::Read,
        "get_track",
        "Everything about one track, bus or the master: instrument, all effect settings, sends, \
         automation and clips. Give exactly one of track, bus, master.",
        &[],
        r#"{"track": {"type": "integer", "minimum": 1, "description": "Track number, from 1"},
            "bus": {"type": "integer", "minimum": 1, "description": "Bus number, from 1"},
            "master": {"type": "boolean"}}"#,
    ),
    tool(
        Right::Read,
        "get_clip",
        "Contents of a clip: notes, drum pattern or audio file. Note positions are in beats from \
         the start of the clip.",
        &["clip"],
        r#"{"clip": {"type": "integer", "minimum": 0, "description": "Clip id, from get_project"}}"#,
    ),
    tool(
        Right::Read,
        "list_sounds",
        "Built-in instrument sounds to use as `sound` in add_track and set_track, by family.",
        &[],
        "{}",
    ),
    tool(
        Right::Read,
        "listen",
        "Renders part of the mix without playing it aloud and measures it: loudness (LUFS), \
         true peak (dBTP), and the share of bass, mid and treble. At most 60 seconds. With \
         `tracks`, only those tracks are heard, still through the buses and master. With \
         `audio`, the sound itself is returned too, as MP3.",
        &[],
        r#"{"from": {"type": "number", "minimum": 0, "description": "Beats. Default: 0"},
            "to": {"type": "number", "minimum": 0, "description": "Beats. Default: end of the project"},
            "tracks": {"type": "array", "maxItems": 128, "items": {"type": "integer", "minimum": 1}},
            "audio": {"type": "boolean"}}"#,
    ),
    tool(
        Right::Read,
        "play",
        "Starts playback on the person's speakers.",
        &[],
        r#"{"from": {"type": "number", "minimum": 0, "description": "Beats. Default: where the playhead is"}}"#,
    ),
    tool(Right::Read, "stop", "Stops playback.", &[], "{}"),
    tool(
        Right::Edit,
        "begin_task",
        "Call once at the start of each new request from the person. All changes until the next \
         begin_task are undone together, in one step, unless the person edits in between.",
        &["title"],
        r#"{"title": {"type": "string", "maxLength": 120, "description": "A few words, shown to the person"}}"#,
    ),
    tool(
        Right::Edit,
        "undo",
        "Undoes everything you did since begin_task, if the person has changed nothing since. \
         Never undoes the person's own work.",
        &[],
        "{}",
    ),
    tool(
        Right::Edit,
        "set_project",
        "Changes the starting tempo and time signature, the scale, the loop and the master \
         volume. Only what is given changes. Clips keep their place in beats.",
        &[],
        r#"{"tempo": {"type": "number", "description": "Beats per minute"},
            "signature": {"type": "string", "description": "Such as 4/4, 3/4 or 6/8"},
            "scale": {"type": "object", "required": ["root", "mode"], "properties": {
                "root": {"type": "integer", "minimum": 0, "maximum": 11, "description": "0 is C, 11 is B"},
                "mode": {"type": "string", "enum": ["Major", "Minor", "HarmonicMinor", "MelodicMinor",
                    "Dorian", "Phrygian", "Lydian", "Mixolydian", "MajorPentatonic",
                    "MinorPentatonic", "Blues"]}}},
            "loop": {"type": "object", "required": ["from", "to"], "properties": {
                "from": {"type": "number", "minimum": 0}, "to": {"type": "number", "minimum": 0},
                "enabled": {"type": "boolean"}}},
            "master_db": {"type": "number"},
            "limiter": {"type": "object", "properties": {
                "enabled": {"type": "boolean"}, "ceiling_db": {"type": "number"}}}}"#,
    ),
    tool(
        Right::Edit,
        "add_marker",
        "Names a place in the project, such as Verse or Chorus.",
        &["at", "name"],
        r#"{"at": {"type": "number", "minimum": 0, "description": "Beats"},
            "name": {"type": "string", "maxLength": 120}}"#,
    ),
    tool(
        Right::Edit,
        "add_track",
        "Adds a track at the end and returns its number. `notes` plays notes with a synthesizer \
         or one of list_sounds; `drums` is a drum machine to fill with write_drums; `audio` \
         holds sound files.",
        &["kind"],
        r#"{"kind": {"type": "string", "enum": ["notes", "drums", "audio"]},
            "name": {"type": "string", "maxLength": 120},
            "sound": {"type": "string", "description": "For notes: a name from list_sounds"}}"#,
    ),
    tool(
        Right::Edit,
        "set_track",
        "Changes a track. Only what is given changes.",
        &["track"],
        r#"{"track": {"type": "integer", "minimum": 1},
            "name": {"type": "string", "maxLength": 120},
            "volume_db": {"type": "number"},
            "pan": {"type": "number", "minimum": -1, "maximum": 1, "description": "-1 left, 1 right"},
            "muted": {"type": "boolean"}, "soloed": {"type": "boolean"},
            "output": {"type": "integer", "minimum": 0, "description": "0 is the master, else a bus number"},
            "sends": {"type": "array", "maxItems": 16, "items": {"type": "object",
                "required": ["bus", "volume_db"], "properties": {
                "bus": {"type": "integer", "minimum": 1},
                "volume_db": {"type": ["number", "null"], "description": "null removes the send"}}}},
            "sound": {"type": "string", "description": "A name from list_sounds; empty for the simple synthesizer"}}"#,
    ),
    tool(
        Right::Edit,
        "move_track",
        "Moves a track before another one. The numbers of other tracks change.",
        &["track", "before"],
        r#"{"track": {"type": "integer", "minimum": 1},
            "before": {"type": "integer", "minimum": 1, "description": "One more than the number of tracks: at the end"}}"#,
    ),
    tool(
        Right::Edit,
        "delete_track",
        "Deletes a track and its clips. The numbers of the following tracks change.",
        &["track"],
        r#"{"track": {"type": "integer", "minimum": 1}}"#,
    ),
    tool(
        Right::Edit,
        "add_bus",
        "Adds a bus, to share effects such as reverb between tracks, and returns its number.",
        &["name"],
        r#"{"name": {"type": "string", "maxLength": 120}}"#,
    ),
    tool(
        Right::Edit,
        "set_bus",
        "Changes a bus. Only what is given changes.",
        &["bus"],
        r#"{"bus": {"type": "integer", "minimum": 1},
            "name": {"type": "string", "maxLength": 120},
            "volume_db": {"type": "number"},
            "pan": {"type": "number", "minimum": -1, "maximum": 1},
            "muted": {"type": "boolean"}}"#,
    ),
    tool(
        Right::Edit,
        "delete_bus",
        "Deletes a bus; what went into it goes to the master.",
        &["bus"],
        r#"{"bus": {"type": "integer", "minimum": 1}}"#,
    ),
    tool(
        Right::Edit,
        "set_effects",
        "Changes the built-in effects of a track, a bus or the master: gate, eq, compressor, \
         saturation, chorus, phaser, tremolo, echo, reverb. get_track shows every setting; give \
         only those to change, in the same shape, for example \
         {\"reverb\": {\"enabled\": true, \"mix\": 0.2}}. Lists such as eq.bands need all their \
         items, {} for those to leave alone. \
         Returns the settings kept, brought back within their limits.",
        &["effects"],
        r#"{"track": {"type": "integer", "minimum": 1}, "bus": {"type": "integer", "minimum": 1},
            "master": {"type": "boolean"}, "effects": {"type": "object"}}"#,
    ),
    tool(
        Right::Edit,
        "set_instrument",
        "Changes the simple synthesizer or the arpeggiator of a notes track. get_track shows \
         every setting; give only those to change, in the same shape.",
        &["track"],
        r#"{"track": {"type": "integer", "minimum": 1},
            "synth": {"type": "object"}, "arpeggiator": {"type": "object"}}"#,
    ),
    tool(
        Right::Edit,
        "write_notes",
        "Writes notes on a notes track. Without `clip`, makes a new clip at `start` lasting \
         `length` beats. With `clip`, replaces its notes, or adds to them with `add`. Notes \
         are placed in beats from the start of the clip.",
        &["notes"],
        r#"{"track": {"type": "integer", "minimum": 1, "description": "For a new clip"},
            "start": {"type": "number", "minimum": 0, "description": "For a new clip: beats"},
            "length": {"type": "number", "minimum": 0, "description": "For a new clip: beats"},
            "clip": {"type": "integer", "minimum": 0}, "add": {"type": "boolean"},
            "notes": {"type": "array", "maxItems": 20000, "items": {"type": "object",
                "required": ["pitch", "start", "length"], "properties": {
                "pitch": {"type": "integer", "minimum": 0, "maximum": 127},
                "start": {"type": "number", "minimum": 0}, "length": {"type": "number", "minimum": 0},
                "velocity": {"type": "number", "minimum": 0, "maximum": 1, "description": "Default: 0.8"}}}}}"#,
    ),
    tool(
        Right::Edit,
        "write_drums",
        "Writes a drum pattern on a drums track and places it. One line per sound, one character \
         per step: `.` silence, `x` a hit, `X` an accent, `o` a soft hit; `|` and spaces are \
         ignored. All lines have the same number of steps, 64 at most; the pattern repeats to \
         fill `length`. Example in 4/4 with 4 steps per beat: kick \"X...x...X...x...\". \
         With `clip`, rewrites the pattern that clip plays, wherever it is used.",
        &["lines"],
        r#"{"track": {"type": "integer", "minimum": 1, "description": "For a new clip"},
            "start": {"type": "number", "minimum": 0, "description": "For a new clip: beats"},
            "length": {"type": "number", "minimum": 0, "description": "For a new clip: beats"},
            "clip": {"type": "integer", "minimum": 0},
            "name": {"type": "string", "maxLength": 120},
            "steps_per_beat": {"type": "integer", "enum": [2, 3, 4, 6, 8], "description": "Default: 4"},
            "swing": {"type": "number", "minimum": 0, "maximum": 0.5},
            "lines": {"type": "array", "maxItems": 32, "items": {"type": "object",
                "required": ["sound", "steps"], "properties": {
                "sound": {"type": ["string", "integer"], "description":
                    "kick, snare, clap, rim, closed_hat, open_hat, low_tom, mid_tom, high_tom, crash, ride, cowbell, or a MIDI key"},
                "steps": {"type": "string", "maxLength": 400}}}}}"#,
    ),
    tool(
        Right::Edit,
        "set_clip",
        "Moves, resizes or sets the volume of a clip. Only what is given changes. The volume is \
         for audio clips only.",
        &["clip"],
        r#"{"clip": {"type": "integer", "minimum": 0},
            "track": {"type": "integer", "minimum": 1, "description": "Move to this track, of the same kind"},
            "start": {"type": "number", "minimum": 0, "description": "Beats"},
            "length": {"type": "number", "minimum": 0, "description": "Beats"},
            "gain_db": {"type": "number"}}"#,
    ),
    tool(
        Right::Edit,
        "copy_clip",
        "Copies a clip on its track, `times` times from `start`, one after the other. Returns \
         the new ids.",
        &["clip", "start"],
        r#"{"clip": {"type": "integer", "minimum": 0},
            "start": {"type": "number", "minimum": 0, "description": "Beats"},
            "times": {"type": "integer", "minimum": 1, "maximum": 256}}"#,
    ),
    tool(
        Right::Edit,
        "split_clip",
        "Cuts a clip in two.",
        &["clip", "at"],
        r#"{"clip": {"type": "integer", "minimum": 0},
            "at": {"type": "number", "minimum": 0, "description": "Beats from the start of the project"}}"#,
    ),
    tool(
        Right::Edit,
        "delete_clips",
        "Deletes clips. Sound files stay on the disk.",
        &["clips"],
        r#"{"clips": {"type": "array", "maxItems": 10000, "items": {"type": "integer", "minimum": 0}}}"#,
    ),
    tool(
        Right::Edit,
        "set_automation",
        "Replaces the volume or pan curve of a track or a bus. No points removes \
         the curve. Volume is in dB, pan from -1 to 1.",
        &["target", "points"],
        r#"{"track": {"type": "integer", "minimum": 1}, "bus": {"type": "integer", "minimum": 1},
            "target": {"type": "string", "enum": ["volume", "pan"]},
            "points": {"type": "array", "maxItems": 2000, "items": {"type": "object",
                "required": ["at", "value"], "properties": {
                "at": {"type": "number", "minimum": 0, "description": "Beats"},
                "value": {"type": "number"}}}}}"#,
    ),
    tool(
        Right::Whole,
        "add_audio",
        "Places a WAV, MP3 or FLAC file on an audio track. A file outside the project folder \
         needs the person's agreement.",
        &["track", "path", "start"],
        r#"{"track": {"type": "integer", "minimum": 1},
            "path": {"type": "string", "maxLength": 4000, "description": "Full, or relative to the project folder"},
            "start": {"type": "number", "minimum": 0, "description": "Beats"}}"#,
    ),
    tool(
        Right::Whole,
        "save",
        "Saves the project over its file, once the person agrees. A project never saved must \
         first be saved by the person.",
        &[],
        "{}",
    ),
    tool(
        Right::Whole,
        "export",
        "Writes the mix to a sound file in the background; get_project tells when it is done. \
         Replacing a file or leaving the project folder needs the person's agreement.",
        &["path"],
        r#"{"path": {"type": "string", "maxLength": 4000, "description":
                "Full, or relative to the project folder. The extension chooses the format: wav, flac, mp3, ogg, opus, m4a"},
            "from": {"type": "number", "minimum": 0, "description": "Beats. Default: 0"},
            "to": {"type": "number", "minimum": 0, "description": "Beats. Default: end of the project"},
            "loudness": {"type": "number", "minimum": -40, "maximum": -5, "description": "Target in LUFS. Default: as is"}}"#,
    ),
];

pub fn find(name: &str) -> Option<&'static Tool> {
    ALL.iter().find(|tool| tool.name == name)
}

impl Tool {
    fn schema(&self) -> Value {
        let properties: Value = serde_json::from_str(self.properties).unwrap_or_default();
        json!({
            "type": "object",
            "properties": properties,
            "required": self.required,
            "additionalProperties": false
        })
    }

    pub fn description(&self) -> &'static str {
        self.description
    }

    pub fn describe(&self) -> Value {
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": self.schema(),
            "annotations": {
                "readOnlyHint": self.right == Right::Read,
                "destructiveHint": self.right == Right::Whole,
                "openWorldHint": false
            }
        })
    }

    /// Les arguments ont la forme annoncée.
    pub fn check(&self, arguments: &Map<String, Value>) -> Result<(), String> {
        check_object(arguments, &self.schema(), "")
    }
}

fn check_object(given: &Map<String, Value>, schema: &Value, place: &str) -> Result<(), String> {
    let empty = Map::new();
    // Sans liste de propriétés, le contenu est vérifié plus loin.
    let Some(properties) = schema.get("properties") else {
        return Ok(());
    };
    let properties = properties.as_object().unwrap_or(&empty);
    for (name, value) in given {
        let Some(schema) = properties.get(name) else {
            let known: Vec<_> = properties.keys().map(String::as_str).collect();
            let known = if known.is_empty() {
                "nothing".to_owned()
            } else {
                known.join(", ")
            };
            return Err(format!("unknown argument {place}{name}; expected: {known}"));
        };
        check_value(value, schema, &format!("{place}{name}"))?;
    }
    let required = schema.get("required").and_then(Value::as_array);
    for name in required.into_iter().flatten().filter_map(Value::as_str) {
        if !given.contains_key(name) {
            return Err(format!("missing argument {place}{name}"));
        }
    }
    Ok(())
}

fn check_value(value: &Value, schema: &Value, place: &str) -> Result<(), String> {
    let is = |kind: &Value| match kind.as_str() {
        Some("integer") => value.is_u64() || value.is_i64(),
        Some("number") => value.is_number(),
        Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(),
        Some("null") => value.is_null(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        _ => false,
    };
    let kind = &schema["type"];
    let fits = kind
        .as_array()
        .map_or_else(|| is(kind), |all| all.iter().any(is));
    if !fits {
        return Err(format!("{place} must be of type {kind}"));
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        return Err(format!("{place} must be one of {}", schema["enum"]));
    }
    if let Some(number) = value.as_f64() {
        let limit = |name: &str| schema.get(name).and_then(Value::as_f64);
        if limit("minimum").is_some_and(|least| number < least) {
            return Err(format!("{place} must be at least {}", schema["minimum"]));
        }
        if limit("maximum").is_some_and(|most| number > most) {
            return Err(format!("{place} must be at most {}", schema["maximum"]));
        }
    }
    let most = |name: &str| schema.get(name).and_then(Value::as_u64);
    if let Some(text) = value.as_str()
        && most("maxLength").is_some_and(|most| text.chars().count() as u64 > most)
    {
        return Err(format!("{place} is too long"));
    }
    if let Some(list) = value.as_array() {
        if most("maxItems").is_some_and(|most| list.len() as u64 > most) {
            return Err(format!("{place} has too many items"));
        }
        for (rank, item) in list.iter().enumerate() {
            check_value(item, &schema["items"], &format!("{place}[{rank}]"))?;
        }
    }
    if let Some(object) = value.as_object() {
        check_object(object, schema, &format!("{place}."))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checked(name: &str, arguments: Value) -> Result<(), String> {
        find(name).unwrap().check(arguments.as_object().unwrap())
    }

    #[test]
    fn every_schema_is_readable_and_names_are_unique() {
        let mut names: Vec<_> = ALL.iter().map(|tool| tool.name).collect();
        for tool in ALL {
            let properties: Value = serde_json::from_str(tool.properties)
                .unwrap_or_else(|error| panic!("{} : {error}", tool.name));
            for name in tool.required {
                assert!(properties.get(name).is_some(), "{} : {name}", tool.name);
            }
        }
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ALL.len());
    }

    #[test]
    fn arguments_are_checked_to_the_depths() {
        let note = json!({"pitch": 60, "start": 0, "length": 1.5});
        assert_eq!(
            checked("write_notes", json!({"clip": 1, "notes": [note]})),
            Ok(())
        );
        let wrong = [
            (json!({}), "missing argument notes"),
            (json!({"notes": 3}), "notes must be of type"),
            (
                json!({"notes": [{"pitch": 60}]}),
                "missing argument notes[0].start",
            ),
            (
                json!({"notes": [{"pitch": 128, "start": 0, "length": 1}]}),
                "notes[0].pitch must be at most 127",
            ),
            (
                json!({"notes": [{"pitch": 6.5, "start": 0, "length": 1}]}),
                "notes[0].pitch must be of type",
            ),
            (json!({"notes": [], "tempo": 1}), "unknown argument tempo"),
        ];
        for (arguments, expected) in wrong {
            let error = checked("write_notes", arguments).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
        assert!(checked("add_track", json!({"kind": "video"})).is_err());
        let mute = json!({"track": 1, "sends": [{"bus": 1, "volume_db": null}]});
        assert_eq!(checked("set_track", mute), Ok(()));
        // Le contenu libre est vérifié par qui connaît les effets.
        let free = json!({"track": 1, "effects": {"n'importe": 1}});
        assert_eq!(checked("set_effects", free), Ok(()));
    }

    #[test]
    fn rights_go_from_least_to_most() {
        assert!(Right::Read < Right::Edit && Right::Edit < Right::Whole);
        assert_eq!(Right::default(), Right::Read);
    }
}
