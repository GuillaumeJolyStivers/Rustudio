//! Langue des textes montrés à l'écran.
//!
//! Chaque texte s'écrit dans les deux langues, côte à côte : `tr!("Annuler", "Cancel")`. En
//! oublier une ne compile pas. Le choix vaut pour tout le programme et change sans redémarrer.

use std::sync::atomic::{AtomicBool, Ordering};

static ENGLISH: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Language {
    French,
    English,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::French, Self::English];

    /// Nom de la langue, dans cette langue.
    pub const fn name(self) -> &'static str {
        match self {
            Self::French => "Français",
            Self::English => "English",
        }
    }

    /// Langue d'un code du système, comme `fr-FR` ou `fr_CA.UTF-8`. L'anglais sert à toutes les
    /// personnes dont la langue n'est pas encore traduite.
    pub fn from_locale(code: &str) -> Self {
        let code = code.as_bytes();
        let french = code.len() >= 2
            && code[..2].eq_ignore_ascii_case(b"fr")
            && code.get(2).is_none_or(|next| !next.is_ascii_alphabetic());
        if french { Self::French } else { Self::English }
    }
}

pub fn set_language(language: Language) {
    ENGLISH.store(language == Language::English, Ordering::Relaxed);
}

pub fn language() -> Language {
    if is_english() {
        Language::English
    } else {
        Language::French
    }
}

pub fn is_english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

/// Signe « % » après un nombre, précédé d'une espace en français.
pub fn percent_sign() -> &'static str {
    if is_english() { "%" } else { " %" }
}

/// Un texte fixe, rangé dans une constante et choisi au moment de l'afficher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Text(pub &'static str, pub &'static str);

impl Text {
    /// Un mot écrit pareil dans les deux langues.
    pub const fn same(word: &'static str) -> Self {
        Self(word, word)
    }

    pub fn get(self) -> &'static str {
        if is_english() { self.1 } else { self.0 }
    }
}

/// Un texte en français, puis en anglais.
#[macro_export]
macro_rules! tr {
    ($french:literal, $english:literal $(,)?) => {
        if $crate::lang::is_english() {
            $english
        } else {
            $french
        }
    };
}

/// Comme `format!`, en français puis en anglais ; les valeurs suivent, après un point-virgule.
#[macro_export]
macro_rules! trf {
    ($french:literal, $english:literal $(,)?) => {
        if $crate::lang::is_english() {
            format!($english)
        } else {
            format!($french)
        }
    };
    ($french:literal, $english:literal; $($values:tt)+) => {
        if $crate::lang::is_english() {
            format!($english, $($values)+)
        } else {
            format!($french, $($values)+)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_language_picks_french_or_english() {
        for code in ["fr", "fr-FR", "FR_ca.UTF-8", "fr_BE"] {
            assert_eq!(Language::from_locale(code), Language::French, "{code}");
        }
        for code in ["", "C", "f", "en-US", "de_DE", "fra", "fy-NL", "é"] {
            assert_eq!(Language::from_locale(code), Language::English, "{code}");
        }
    }
}
