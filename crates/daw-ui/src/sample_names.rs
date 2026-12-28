//! Lit dans le nom des fichiers la note et la force d'un instrument échantillonné :
//! « Piano C4 mf.wav », « A0v12.flac », « violon_sol#2_fort_rr1.wav ».

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use daw_core::synth::MAX_PITCH;

/// Sons d'une même note, du plus doux au plus fort.
#[derive(Debug, PartialEq)]
pub struct Layers {
    pub key: u8,
    pub files: Vec<PathBuf>,
}

/// Bruits de relâchement et de pédale : rien ne les joue ici.
const IGNORED: [&str; 8] = [
    "rel", "release", "releases", "harm", "harml", "harms", "pedal", "pedale",
];

/// Range des fichiers par note. Ceux dont le nom ne dit pas la note sont laissés de
/// côté ; d'une note enregistrée plusieurs fois, seule la première prise est gardée.
pub fn arrange(files: &[PathBuf]) -> Vec<Layers> {
    let mut files: Vec<_> = files
        .iter()
        .map(|path| (path, words(&stem(path))))
        .filter(|(_, words)| !is_ignored(words))
        .collect();
    files.sort_by(|a, b| a.0.cmp(b.0));
    let has_names = files.iter().any(|(path, _)| note(&stem(path)).is_some());
    let mut keys: BTreeMap<u8, BTreeMap<u32, PathBuf>> = BTreeMap::new();
    for (path, words) in files {
        let found = if has_names {
            // Le « F » de « F4 » n'est pas un forte.
            find_note(&stem(path)).map(|(key, rest)| (key, self::words(&rest)))
        } else {
            number(&words).map(|key| (key, words))
        };
        if let Some((key, words)) = found {
            let layers = keys.entry(key).or_default();
            layers.entry(strength(&words)).or_insert(path.clone());
        }
    }
    let layers = keys.into_iter().map(|(key, files)| Layers {
        key,
        files: files.into_values().collect(),
    });
    layers.collect()
}

/// Vrai si tous ces noms disent leur note, et qu'il y en a assez pour un instrument.
pub fn is_instrument(files: &[PathBuf]) -> bool {
    let named = |path: &PathBuf| note(&stem(path)).is_some() || is_ignored(&words(&stem(path)));
    files.len() >= 4 && files.iter().all(named) && arrange(files).len() >= 2
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Suites de lettres et suites de chiffres du nom, en minuscules.
fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut before = ' ';
    for letter in name.chars() {
        let follows = (letter.is_alphabetic() && before.is_alphabetic())
            || (letter.is_ascii_digit() && before.is_ascii_digit());
        // « A0vH » : la majuscule commence un mot.
        let starts = letter.is_uppercase() && before.is_lowercase();
        if letter.is_alphanumeric() {
            let lower = letter.to_lowercase();
            match words.last_mut().filter(|_| follows && !starts) {
                Some(word) => word.extend(lower),
                None => words.push(lower.collect()),
            }
        }
        before = letter;
    }
    words
}

fn is_ignored(words: &[String]) -> bool {
    words.iter().any(|word| IGNORED.contains(&word.as_str()))
}

/// Dernière note écrite dans ce nom. « C4 » est le do central, comme « Do3 ».
fn note(name: &str) -> Option<u8> {
    find_note(name).map(|(key, _)| key)
}

/// La note, et le nom sans elle.
fn find_note(name: &str) -> Option<(u8, String)> {
    let letters: Vec<char> = name.chars().collect();
    (0..letters.len()).rev().find_map(|start| {
        let first = letters[start];
        let begins = start == 0 || {
            let before = letters[start - 1];
            !before.is_alphanumeric()
                || (first.is_uppercase() && !before.is_uppercase())
                || (before.is_ascii_digit() && first.is_alphabetic())
        };
        if !begins {
            return None;
        }
        let (key, count) = note_at(&letters[start..])?;
        let before = letters[..start].iter();
        let after = letters[start + count..].iter();
        Some((key, before.chain(&[' ']).chain(after).collect()))
    })
}

/// Touche, et nombre de caractères de son nom.
fn note_at(letters: &[char]) -> Option<(u8, usize)> {
    // Numéro de l'octave du do central : 4 en lettres, 3 en syllabes.
    const NAMES: [(&str, i32, i32); 15] = [
        ("do", 0, 3),
        ("ré", 2, 3),
        ("re", 2, 3),
        ("mi", 4, 3),
        ("fa", 5, 3),
        ("sol", 7, 3),
        ("la", 9, 3),
        ("si", 11, 3),
        ("c", 0, 4),
        ("d", 2, 4),
        ("e", 4, 4),
        ("f", 5, 4),
        ("g", 7, 4),
        ("a", 9, 4),
        ("b", 11, 4),
    ];
    let lower = |letter: &char| letter.to_lowercase().next().unwrap_or(*letter);
    NAMES.iter().find_map(|(name, degree, middle)| {
        let count = name.chars().count();
        let same = letters.len() > count && letters.iter().map(lower).take(count).eq(name.chars());
        if !same {
            return None;
        }
        let mut rest = &letters[count..];
        let shift = match rest.first()? {
            '#' | '♯' | 's' | 'S' => 1,
            'b' | '♭' => -1,
            _ => 0,
        };
        rest = &rest[usize::from(shift != 0)..];
        let minus = rest.first() == Some(&'-');
        rest = &rest[usize::from(minus)..];
        let octave = rest.first()?.to_digit(10)? as i32;
        // « A440 » ou « C12 » ne sont pas des notes.
        if rest.get(1).is_some_and(char::is_ascii_digit) {
            return None;
        }
        let octave = if minus { -octave } else { octave };
        let key = 60 + degree + shift + 12 * (octave - middle);
        let key = u8::try_from(key).ok().filter(|key| *key <= MAX_PITCH)?;
        Some((key, letters.len() - rest.len() + 1))
    })
}

/// Numéro de note MIDI, sur deux ou trois chiffres.
fn number(words: &[String]) -> Option<u8> {
    let numbers = words.iter().enumerate();
    let numbers = numbers.filter(|(rank, _)| *rank == 0 || scale(&words[rank - 1]).is_none());
    let mut numbers = numbers.filter_map(|(_, word)| word.parse::<u8>().ok());
    numbers.find(|number| (12..=MAX_PITCH).contains(number))
}

/// Mot qui annonce une force en chiffres.
fn scale(word: &str) -> Option<()> {
    let known = ["v", "vel", "velocity", "vl", "layer", "couche", "force"];
    known.contains(&word).then_some(())
}

/// Rang de la force : les plus doux d'abord.
fn strength(words: &[String]) -> u32 {
    const NAMES: [&[&str]; 9] = [
        &["pppp", "ppp"],
        &["pp"],
        &["p", "soft", "doux"],
        &["mp"],
        &["med", "medium", "moyen"],
        &["mf"],
        &["f", "hard", "loud", "fort"],
        &["ff"],
        &["fff", "ffff"],
    ];
    words
        .iter()
        .enumerate()
        .find_map(|(rank, word)| {
            let numbered = words.get(rank + 1).filter(|_| scale(word).is_some());
            let numbered = numbered.and_then(|number| number.parse().ok());
            let named = || {
                NAMES
                    .iter()
                    .position(|names| names.contains(&word.as_str()))
            };
            numbered.or_else(|| named().map(|rank| rank as u32))
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn notes_are_read_in_every_usual_form() {
        for (name, key) in [
            ("C4", Some(60)),
            ("A0v12", Some(21)),
            ("F#3v1", Some(54)),
            ("Piano_Ds4_mf", Some(63)),
            ("strings Bb2 soft", Some(46)),
            ("violon-sol#2-fort", Some(56)),
            ("Do3", Some(60)),
            ("GrandPianoC-1", Some(0)),
            ("E1 C3", Some(48)),
            ("kick 01", None),
            ("A440", None),
            ("loop 120 bpm", None),
            ("G9", Some(127)),
            ("A9", None),
            ("abc4", None),
        ] {
            assert_eq!(note(name), key, "{name}");
        }
    }

    #[test]
    fn layers_are_sorted_and_repeats_are_left_out() {
        let files = paths(&[
            "C4v10.wav",
            "C4v9.wav",
            "C4v1.wav",
            "C5v2.wav",
            "rel1.wav",
            "C5v1.wav",
        ]);
        let found = arrange(&files);
        assert_eq!(
            found[0].files,
            paths(&["C4v1.wav", "C4v9.wav", "C4v10.wav"])
        );
        assert_eq!((found.len(), found[1].key), (2, 72));
        let files = paths(&[
            "a C4 ff.wav",
            "a C4 pp rr1.wav",
            "a C4 pp rr2.wav",
            "a C4 mp.wav",
        ]);
        assert_eq!(
            arrange(&files)[0].files,
            paths(&["a C4 pp rr1.wav", "a C4 mp.wav", "a C4 ff.wav"])
        );
    }

    #[test]
    fn midi_numbers_are_a_last_resort() {
        let files = paths(&[
            "piano_060_vel100.wav",
            "piano_060_vel30.wav",
            "piano_072_vel30.wav",
        ]);
        let found = arrange(&files);
        assert_eq!((found[0].key, found[1].key), (60, 72));
        assert_eq!(found[0].files[0], files[1]);
        assert!(!is_instrument(&paths(&[
            "1 60.wav", "2 62.wav", "3 64.wav", "4 65.wav"
        ])));
        assert!(is_instrument(&paths(&[
            "A1.wav", "A2.wav", "A3.wav", "A4.wav"
        ])));
        assert!(!is_instrument(&paths(&[
            "A1.wav", "A2.wav", "A3.wav", "kick.wav"
        ])));
        assert!(!is_instrument(&paths(&[
            "A1 a.wav", "A1 b.wav", "A1 c.wav", "A1 d.wav"
        ])));
    }
}
