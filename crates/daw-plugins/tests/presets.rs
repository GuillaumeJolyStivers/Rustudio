//! Préréglages du plugin d'essai. Seul test de ce fichier : il change une variable
//! d'environnement.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{key, library};
use daw_core::{Strip, create_engine};
use daw_plugins::{Place, Preset, PresetLibrary, PresetSearch, Rack, Wanted, describe_presets};

const GAIN: &str = "rustudio.essai.gain";
const RATE: u32 = 48_000;

#[test]
fn presets_are_found_and_loaded() {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("préréglages");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("Doux/Vide")).unwrap();
    let write = |name: &str, text: &str| std::fs::write(folder.join(name), text).unwrap();
    write("Fort.ESSAI", "1.75 0");
    write("Doux/Très doux.essai", "0.125 0");
    write("Doux/Cassé.essai", "rien");
    write("Doux/Lisez-moi.txt", "0.5 0");
    // SAFETY: seul test de ce programme, qui n'a pas encore lancé de thread.
    unsafe { std::env::set_var("CLAP_ESSAI_PREREGLAGES", &folder) };

    let search: PresetSearch = Arc::new(describe_presets);
    let mut presets = PresetLibrary::default();
    let found = loop {
        if let Some(found) = presets.of(library(), &search, || {}) {
            break found.unwrap().to_vec();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let listed: Vec<_> = found
        .iter()
        .map(|preset| (preset.group.as_str(), preset.name.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("Dossier", "Fort"),
            ("Doux", "Très doux"),
            ("Usine", "Double"),
            ("Usine", "Moitié"),
        ]
    );
    assert!(found.iter().all(|preset| preset.suits(GAIN)));
    assert!(!found[0].suits("autre"));
    assert_eq!(found[2].creator, "Rustudio");

    let (mut handle, _processor) = create_engine(RATE);
    let mut rack = Rack::new(|| {});
    let key = key(GAIN);
    let wanted = [Wanted {
        id: 1,
        key: &key,
        name: "Essai",
        state: None,
        place: Place::Effect(Strip::Track(0), 0),
        enabled: true,
    }];
    let errors = rack.update(&wanted, None, true, |command| handle.send(command));
    assert_eq!(errors, Vec::<String>::new());
    assert!(rack.has_presets(1));
    let level = |rack: &Rack| rack.parameter(1, 0).unwrap().value;
    for (preset, expected) in found.iter().zip([1.75, 0.125, 2.0, 0.5]) {
        rack.load_preset(1, preset).unwrap();
        assert_eq!(level(&rack), expected, "{}", preset.name);
        // Enregistré avec le projet, et annulable.
        assert_eq!(rack.take_changes(|_| true).len(), 1);
    }
    let broken = Preset {
        file: Some(folder.join("Doux/Cassé.essai")),
        load_key: None,
        ..found[0].clone()
    };
    assert_eq!(
        rack.load_preset(1, &broken),
        Err("fichier illisible".to_owned())
    );
    assert_eq!(level(&rack), 0.5);
    assert!(rack.take_changes(|_| true).is_empty());
    assert_eq!(rack.parameter(1, 2).unwrap().value, 0.0, "fautes");
}
