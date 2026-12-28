//! Un projet d'avant l'ordre libre des effets sonne comme à l'époque.

use std::sync::Arc;

use daw_core::effects::{EffectParam, EffectSettings};
use daw_core::{
    AudioClip, Automation, AutomationLane, Command, Events, Param, PlayState, Playlist, Plugin,
    Space, Strip, render_offline,
};

const RATE: u32 = 48_000;
const FRAMES: usize = 96_000;

/// Réglages tels que la version 0.5 les écrivait.
const TRACK: &str = r#"{
    "gate": {"enabled": true, "threshold_db": -50.0, "range_db": -60.0, "hold_ms": 20.0, "release_ms": 80.0},
    "eq": {"enabled": true, "low_cut_hz": 60.0, "low_hz": 180.0, "low_db": 5.0, "mid_hz": 1400.0,
           "mid_db": -7.0, "mid_q": 2.0, "high_hz": 6000.0, "high_db": 4.0},
    "compressor": {"enabled": true, "threshold_db": -24.0, "ratio": 4.0, "attack_ms": 5.0,
                   "release_ms": 90.0, "makeup_db": 3.0, "lookahead": true},
    "saturation": {"enabled": true, "drive_db": 9.0, "output_db": -2.0, "mix": 0.6},
    "echo": {"enabled": true, "time": "Eighth", "feedback": 0.4, "tone_hz": 4000.0, "mix": 0.3, "ping_pong": true},
    "reverb": {"enabled": true, "decay_s": 1.2, "pre_delay": "ThirtySecond", "tone_hz": 5000.0, "mix": 0.2}
}"#;
const MASTER: &str = r#"{
    "eq": {"enabled": true, "high_db": -3.0},
    "compressor": {"enabled": true, "threshold_db": -20.0}
}"#;

/// Retarde et atténue.
struct Slow {
    past: [[f32; 2]; 100],
    at: usize,
}

impl Plugin for Slow {
    fn latency(&self) -> usize {
        self.past.len()
    }

    fn process(&mut self, _: &PlayState, _: Events, left: &mut [f32], right: &mut [f32]) {
        for (left, right) in left.iter_mut().zip(right) {
            let slot = &mut self.past[self.at];
            [*left, *right] = std::mem::replace(slot, [*left * 0.7, *right * 0.7]);
            self.at = (self.at + 1) % self.past.len();
        }
    }
}

fn plugin(strip: Strip) -> Command {
    Command::SetPlugin {
        strip,
        slot: 0,
        plugin: Some(Box::new(Slow {
            past: [[0.0; 2]; 100],
            at: 0,
        })),
    }
}

fn setup() -> Vec<Command> {
    let effects = |strip, json| {
        let effects: EffectSettings = serde_json::from_str(json).unwrap();
        Command::SetEffects { strip, effects }
    };
    let content = |track: usize, pitch: f32| {
        // Des coups qui s'éteignent, puis du silence.
        let sound = (0..FRAMES).map(|i| {
            let into = (i % 24_000) as f32;
            (into * pitch).sin() * 0.8 * (-into / 5_000.0).exp()
        });
        let playlist = Playlist::single(Arc::new(AudioClip::mono(sound.collect())), 0);
        Command::SetPlaylist {
            track,
            playlist: Some(Arc::new(playlist)),
        }
    };
    let space = |strip| Command::SetSpace {
        strip,
        space: Some(Box::new(Space::new(RATE))),
    };
    let curve = |param, points: &[(u64, f64)]| {
        AutomationLane::new(Param::Effect(param), false, points.to_vec())
    };
    let first = Strip::Track(0);
    vec![
        content(0, 0.05),
        content(1, 0.013),
        space(first),
        effects(first, TRACK),
        effects(Strip::Track(1), TRACK),
        plugin(Strip::Track(1)),
        effects(Strip::Master, MASTER),
        plugin(Strip::Master),
        Command::SetAutomation {
            strip: first,
            automation: Some(Box::new(Automation::new([
                curve(EffectParam::Drive, &[(0, 0.0), (90_000, 20.0)]),
                curve(EffectParam::Threshold, &[(10_000, -30.0), (60_000, -10.0)]),
            ]))),
        },
    ]
}

#[test]
fn an_old_project_sounds_the_same() {
    let mut output = Vec::new();
    render_offline(RATE, setup(), 1.0, |left, right| {
        output.extend(left.iter().zip(right).flat_map(|(l, r)| [*l, *r]));
        Ok::<(), std::io::Error>(())
    })
    .unwrap();
    if let Ok(path) = std::env::var("REFERENCE") {
        let bytes: Vec<u8> = output.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(path, bytes).unwrap();
    }
    let found: Vec<f32> = (0..16).map(|i| output[1_001 + i * 13_001]).collect();
    // Relevé dans la version 0.5.
    let expected = [
        0.17760545,
        -0.065923035,
        0.020757515,
        -0.0036086233,
        0.073841505,
        -0.10016664,
        0.06888783,
        -0.032176733,
        -0.06346213,
        -0.06322229,
        0.08210295,
        0.19623455,
        -0.14011641,
        -0.00404287,
        0.06742841,
        0.02208389,
    ];
    for (found, expected) in found.iter().zip(expected) {
        assert!(
            (found - expected).abs() < 1.0e-5,
            "{found} au lieu de {expected}"
        );
    }
}
