//! Ce qu'un agent lit du projet. Instants en noires, rangs à partir de 1.

use daw_core::effects::EffectSettings;
use daw_core::{Strip, TempoMap};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::automation::{Automation, Target};
use crate::media::file_name;
use crate::project::{Clip, GAIN_FLOOR_DB, Project, Track};
use crate::sounds;

/// Arguments déjà vérifiés par leur schéma.
#[derive(Clone, Copy)]
pub struct Arguments<'a>(pub &'a Map<String, Value>);

impl<'a> Arguments<'a> {
    pub fn get(self, name: &str) -> Option<&'a Value> {
        self.0.get(name)
    }

    pub fn number(self, name: &str) -> Option<f64> {
        self.get(name)?.as_f64()
    }

    pub fn whole(self, name: &str) -> Option<u64> {
        self.get(name)?.as_u64()
    }

    pub fn text(self, name: &str) -> Option<&'a str> {
        self.get(name)?.as_str()
    }

    pub fn flag(self, name: &str) -> Option<bool> {
        self.get(name)?.as_bool()
    }

    pub fn list(self, name: &str) -> &'a [Value] {
        let list = self.get(name).and_then(Value::as_array);
        list.map_or(&[], Vec::as_slice)
    }

    /// Objets d'une liste.
    pub fn items(self, name: &str) -> impl Iterator<Item = Arguments<'a>> {
        let items = self.list(name).iter();
        items.filter_map(|item| item.as_object().map(Arguments))
    }

    /// Rang d'une piste existante, à partir de 0.
    pub fn track(self, name: &str, project: &Project) -> Result<usize, String> {
        let number = self.whole(name).ok_or(format!("missing argument {name}"))?;
        known(number, project.tracks.len(), "track")
    }

    pub fn bus(self, name: &str, project: &Project) -> Result<usize, String> {
        let number = self.whole(name).ok_or(format!("missing argument {name}"))?;
        known(number, project.buses.len(), "bus")
    }

    /// Piste, bus ou mixage général : un seul des trois.
    pub fn strip(self, project: &Project) -> Result<Strip, String> {
        let master = self.flag("master").unwrap_or(false);
        match (self.get("track"), self.get("bus"), master) {
            (Some(_), None, false) => self.track("track", project).map(Strip::Track),
            (None, Some(_), false) => self.bus("bus", project).map(Strip::Bus),
            (None, None, true) => Ok(Strip::Master),
            _ => Err("give exactly one of track, bus or master".to_owned()),
        }
    }

    pub fn clip(self, project: &Project) -> Result<(usize, usize), String> {
        let id = self.whole("clip").ok_or("missing argument clip")?;
        let found = project.find(id);
        found.ok_or(format!("no clip has id {id}; see get_project"))
    }
}

/// Rang à partir de 0 d'un numéro donné à partir de 1.
pub fn known(number: u64, count: usize, what: &str) -> Result<usize, String> {
    let index = usize::try_from(number).ok().and_then(|n| n.checked_sub(1));
    index.filter(|index| *index < count).ok_or(format!(
        "there is no {what} {number}; the project has {count}"
    ))
}

/// Sans les décimales qu'ajoute l'arrondi binaire.
pub fn tidy(mut value: Value) -> Value {
    fn walk(value: &mut Value) {
        match value {
            Value::Number(number) if number.is_f64() => {
                let rounded = number.as_f64().unwrap_or(0.0);
                *value = json!((rounded * 1.0e4).round() / 1.0e4);
            }
            Value::Array(list) => list.iter_mut().for_each(walk),
            Value::Object(object) => object.values_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut value);
    value
}

pub fn plain(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// Réglages d'effets ; la piste qui pilote le compresseur y a son numéro.
pub fn effects(settings: &EffectSettings) -> Value {
    let mut json = plain(settings);
    json["compressor"]["key"] = json!(settings.compressor.key.map(|track| track + 1));
    json
}

fn kind(track: &Track) -> &'static str {
    match (track.is_midi(), track.kit.is_some()) {
        (false, _) => "audio",
        (true, true) => "drums",
        (true, false) => "notes",
    }
}

fn instrument(track: &Track) -> Value {
    if let Some(plugin) = &track.instrument_plugin {
        json!({"plugin": plugin.name})
    } else if let Some(outside) = &track.outside {
        json!({"external_device": outside.port})
    } else if track.kit.is_some() {
        json!("drum kit")
    } else if let Some(sound) = &track.sound {
        json!({"sound": sounds::shown(&sound.name)})
    } else if track.is_midi() {
        json!("simple synthesizer")
    } else {
        Value::Null
    }
}

fn clip(clip: &Clip, track: &Track, map: &TempoMap) -> Value {
    let start = map.quarters(clip.start);
    let mut json = json!({
        "clip": clip.id,
        "start": start,
        "length": map.quarters(clip.end()) - start,
    });
    if let Some(pattern) = clip.pattern.and_then(|id| track.pattern(id)) {
        json["pattern"] = json!(pattern.name);
    } else if let Some(notes) = &clip.notes {
        json["notes"] = json!(notes.len());
    } else {
        json["file"] = json!(file_name(&clip.source));
    }
    json
}

fn clips(track: &Track, map: &TempoMap) -> Vec<Value> {
    let mut order: Vec<_> = track.clips.iter().collect();
    order.sort_by(|a, b| a.start.total_cmp(&b.start));
    order.iter().map(|found| clip(found, track, map)).collect()
}

fn output(output: Option<usize>) -> usize {
    output.map_or(0, |bus| bus + 1)
}

fn sends(sends: &[f32]) -> Vec<Value> {
    let sends = sends.iter().enumerate();
    sends
        .filter(|(_, db)| **db > GAIN_FLOOR_DB)
        .map(|(bus, db)| json!({"bus": bus + 1, "volume_db": db}))
        .collect()
}

fn track_line(number: usize, track: &Track) -> Value {
    json!({
        "track": number,
        "name": track.name,
        "kind": kind(track),
        "instrument": instrument(track),
        "volume_db": track.gain_db,
        "pan": track.pan,
        "muted": track.muted,
        "soloed": track.soloed,
        "output": output(track.output),
        "sends": sends(&track.sends),
    })
}

pub fn project(project: &Project) -> Value {
    let map = project.tempo_map();
    let signature = project.signature;
    let tracks = project.tracks.iter().enumerate().map(|(index, track)| {
        let mut line = track_line(index + 1, track);
        line["clips"] = clips(track, &map).into();
        if let Some(folder) = project.folder_of(index) {
            line["folder"] = json!(folder.name);
        }
        line
    });
    let buses = project.buses.iter().enumerate().map(|(index, bus)| {
        json!({
            "bus": index + 1,
            "name": bus.name,
            "volume_db": bus.gain_db,
            "pan": bus.pan,
            "muted": bus.muted,
            "output": output(bus.output),
            "sends": sends(&bus.sends),
        })
    });
    let markers = project.markers.iter();
    let markers =
        markers.map(|marker| json!({"at": map.quarters(marker.time), "name": marker.name}));
    let changes = project.changes.iter().map(|mark| {
        let signature = mark.signature;
        json!({
            "at": mark.position,
            "tempo": mark.tempo,
            "signature": signature.map(|s| format!("{}/{}", s.beats, s.unit)),
        })
    });
    let range = project.loop_range;
    json!({
        "tempo": project.tempo,
        "signature": format!("{}/{}", signature.beats, signature.unit),
        "beats_per_bar": signature.bar(),
        "changes": changes.collect::<Vec<_>>(),
        "scale": project.scale,
        "length": map.quarters(project.end()),
        "length_seconds": project.end(),
        "loop": range.is_set().then(|| json!({
            "from": map.quarters(range.start),
            "to": map.quarters(range.end),
            "enabled": range.enabled,
        })),
        "markers": markers.collect::<Vec<_>>(),
        "master_db": project.master_db,
        "limiter": {"enabled": project.limiter.enabled, "ceiling_db": project.limiter.ceiling_db},
        "tracks": tracks.collect::<Vec<_>>(),
        "buses": buses.collect::<Vec<_>>(),
    })
}

fn curves(curves: &[Automation], map: &TempoMap) -> Vec<Value> {
    let curves = curves.iter().map(|curve| {
        let target = match curve.target {
            Target::Volume => json!("volume"),
            Target::Pan => json!("pan"),
            Target::Send(bus) => json!({"send_to_bus": bus + 1}),
            other => plain(&other),
        };
        let points = curve.points.iter();
        let points =
            points.map(|point| json!({"at": map.quarters(point.time), "value": point.value}));
        json!({"target": target, "points": points.collect::<Vec<_>>()})
    });
    curves.collect()
}

/// Tout d'une piste, d'un bus ou du mixage général.
pub fn strip(project: &Project, arguments: Arguments) -> Result<Value, String> {
    let map = project.tempo_map();
    let strip = arguments.strip(project)?;
    let mut json = match strip {
        Strip::Track(index) => {
            let track = &project.tracks[index];
            let mut line = track_line(index + 1, track);
            line["clips"] = clips(track, &map).into();
            if track.is_midi() {
                line["arpeggiator"] = plain(&track.arp);
            }
            if line["instrument"] == "simple synthesizer" {
                line["synth"] = plain(&track.instrument);
            }
            line["frozen"] = json!(track.frozen.is_some());
            line
        }
        Strip::Bus(index) => {
            let bus = &project.buses[index];
            json!({
                "bus": index + 1,
                "name": bus.name,
                "volume_db": bus.gain_db,
                "pan": bus.pan,
                "muted": bus.muted,
                "output": output(bus.output),
                "sends": sends(&bus.sends),
            })
        }
        Strip::Master => json!({"master": true, "volume_db": project.master_db}),
    };
    json["effects"] = effects(&project.effects(strip));
    json["automation"] = curves(project.automation(strip), &map).into();
    let plugins = project.strip_plugins(strip);
    let plugins = plugins.map(|slot| json!({"name": slot.name, "enabled": slot.enabled}));
    json["plugins"] = plugins.collect::<Vec<_>>().into();
    Ok(json)
}

/// Contenu d'un clip.
pub fn contents(project: &Project, arguments: Arguments) -> Result<Value, String> {
    let (track, rank) = arguments.clip(project)?;
    let map = project.tempo_map();
    let holder = &project.tracks[track];
    let found = &holder.clips[rank];
    let mut json = clip(found, holder, &map);
    json["track"] = json!(track + 1);
    if let Some(pattern) = found.pattern.and_then(|id| holder.pattern(id)) {
        let lines = pattern
            .lines
            .iter()
            .filter(|line| line.count() > 0)
            .map(|line| {
                let steps = line.steps().iter().map(|hit| match hit {
                    None => '.',
                    Some(hit) if hit.strength > 0.9 => 'X',
                    Some(hit) if hit.strength < 0.6 => 'o',
                    Some(_) => 'x',
                });
                json!({"sound": super::drum_name(line.key), "steps": steps.collect::<String>()})
            });
        json["steps_per_beat"] = json!(pattern.division);
        json["swing"] = json!(pattern.swing);
        json["lines"] = lines.collect::<Vec<_>>().into();
    } else if let Some(notes) = &found.notes {
        let origin = found.start - found.offset;
        let begin = map.quarters(found.start);
        let notes = notes.iter().map(|note| {
            let start = map.quarters(origin + note.start);
            json!({
                "pitch": note.pitch,
                "start": start - begin,
                "length": map.quarters(origin + note.end()) - start,
                "velocity": note.velocity,
            })
        });
        json["notes"] = notes.collect::<Vec<_>>().into();
    } else {
        json["gain_db"] = json!(found.gain_db);
    }
    Ok(json)
}

/// Sons de la banque, par famille.
pub fn sounds() -> Value {
    let families = sounds::FAMILIES.iter().map(|family| {
        // Les sons sont rangés sous le nom français de leur famille.
        let names = sounds::of_family(family.0).map(|sound| sounds::shown(&sound.name));
        json!({"family": family.get(), "sounds": names.collect::<Vec<_>>()})
    });
    json!({"families": families.collect::<Vec<_>>()})
}
