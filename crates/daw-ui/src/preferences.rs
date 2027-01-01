//! Langue, thème, taille et raccourcis.

use daw_core::lang::{self, Language};
use daw_core::{tr, trf};
use eframe::egui::{
    Button, ComboBox, Context, Grid, Id, ScrollArea, ThemePreference, Ui, Window, vec2,
};
use serde::{Deserialize, Serialize};

use crate::names::Says;
use crate::shortcuts::{self, Changes, GROUPS, Gesture, Keys};

const SCALES: [f32; 8] = [0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub enum Theme {
    /// Celui du système, clair ou sombre.
    #[default]
    System,
    Light,
    Dark,
}

/// Apparence choisie.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    /// `None` : la langue du système.
    pub language: Option<Language>,
    pub theme: Theme,
    /// Taille de l'interface, 1 pour celle d'origine.
    pub scale: f32,
}

impl Default for Look {
    fn default() -> Self {
        Self {
            language: None,
            theme: Theme::System,
            scale: 1.0,
        }
    }
}

impl Look {
    pub fn apply(self, ctx: &Context) {
        lang::set_language(self.language.unwrap_or_else(system_language));
        ctx.set_theme(match self.theme {
            Theme::System => ThemePreference::System,
            Theme::Light => ThemePreference::Light,
            Theme::Dark => ThemePreference::Dark,
        });
        let (low, high) = (SCALES[0], SCALES[SCALES.len() - 1]);
        let scale = if self.scale.is_finite() {
            self.scale
        } else {
            1.0
        };
        ctx.set_zoom_factor(scale.clamp(low, high));
    }
}

/// Langue de l'interface du système.
fn system_language() -> Language {
    #[cfg(windows)]
    {
        // SAFETY: fonction sans paramètre, qui ne fait que lire un réglage du système.
        let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        // Les dix bits du bas disent la langue, sans le pays ; 12 est le français.
        if id & 0x3ff == 0x0c {
            Language::French
        } else {
            Language::English
        }
    }
    #[cfg(target_os = "macos")]
    {
        let languages = objc2_foundation::NSLocale::preferredLanguages();
        let first = languages.firstObject();
        Language::from_locale(&first.map_or(String::new(), |code| code.to_string()))
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let names = ["LC_ALL", "LC_MESSAGES", "LANG"];
        let mut set = names.iter().filter_map(|name| std::env::var(name).ok());
        let code = set.find(|code| !code.is_empty());
        Language::from_locale(&code.unwrap_or_default())
    }
}

#[derive(Default)]
pub struct Preferences {
    pub open: bool,
    /// Geste qui attend sa nouvelle touche.
    waiting: Option<Gesture>,
    told: Option<String>,
}

impl Preferences {
    /// La prochaine touche est à cette fenêtre.
    pub fn is_waiting(&self) -> bool {
        self.open && self.waiting.is_some()
    }

    #[cfg(test)]
    pub fn ask(&mut self, gesture: Gesture) {
        self.waiting = Some(gesture);
    }

    /// Vrai si quelque chose a changé.
    pub fn show(
        &mut self,
        ctx: &Context,
        look: &mut Look,
        keys: &mut Keys,
        changes: &mut Changes,
    ) -> bool {
        // Ctrl et + ou - changent aussi la taille, partout.
        let zoom = ctx.zoom_factor();
        let mut changed = (zoom - look.scale).abs() > 1.0e-3;
        look.scale = zoom;
        if !self.open {
            self.waiting = None;
            self.told = None;
            return changed;
        }
        let before = *look;
        if let Some(gesture) = self.waiting
            && let Some(typed) = ctx.input_mut(shortcuts::typed)
        {
            self.waiting = None;
            self.told = match typed {
                Ok(combo) => keys.set(gesture, Some(combo)).map(|robbed| {
                    trf!(
                        "« {} » n'a plus de raccourci : {} sert maintenant à « {} ».",
                        "“{}” has no shortcut any more: {} is now used for “{}”.";
                        robbed.name(), combo.text(), gesture.name()
                    )
                }),
                Err(reason) => Some(reason),
            };
        }
        let mut open = self.open;
        Window::new(tr!("Préférences", "Preferences"))
            .id(Id::unique("preferences"))
            .open(&mut open)
            .default_width(460.0)
            .show(ctx, |ui| {
                appearance(ui, look);
                ui.separator();
                self.shortcuts(ui, keys);
            });
        self.open = open;
        if *look != before {
            look.apply(ctx);
            changed = true;
        }
        let now = keys.changes();
        if *changes != now {
            *changes = now;
            changed = true;
        }
        changed
    }

    fn shortcuts(&mut self, ui: &mut Ui, keys: &mut Keys) {
        ui.horizontal(|ui| {
            ui.strong(tr!("Raccourcis", "Shortcuts"));
            let usual = Keys::new(&Changes::new());
            let all = Button::new(tr!("Tous ceux d'origine", "All the original ones"));
            if ui.add_enabled(*keys != usual, all).clicked() {
                *keys = usual;
                self.told = None;
            }
        });
        ui.weak(tr!(
            "Cliquez sur une touche pour en choisir une autre.",
            "Click a key to choose another one."
        ));
        if let Some(told) = &self.told {
            ui.label(told);
        }
        ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            for (title, gestures) in GROUPS {
                ui.add_space(6.0);
                ui.weak(title.get());
                Grid::new(title.0)
                    .num_columns(3)
                    .striped(true)
                    .show(ui, |ui| {
                        for gesture in gestures {
                            self.shortcut(ui, keys, *gesture);
                            ui.end_row();
                        }
                    });
            }
        });
    }

    fn shortcut(&mut self, ui: &mut Ui, keys: &mut Keys, gesture: Gesture) {
        let name = ui.label(gesture.name());
        let waiting = self.waiting == Some(gesture);
        let text = match keys.text(gesture) {
            _ if waiting => tr!("Tapez la touche…", "Press the key…").to_owned(),
            text if text.is_empty() => tr!("aucune", "none").to_owned(),
            text => text,
        };
        let button = ui.add(Button::selectable(waiting, text).min_size(vec2(130.0, 0.0)));
        if button.labelled_by(name.id).clicked() {
            self.waiting = (!waiting).then_some(gesture);
            self.told = None;
        }
        let held = keys.combo(gesture).is_some();
        let remove = ui
            .add_enabled(held, Button::new("×").small())
            .says(tr!("Retirer ce raccourci", "Remove this shortcut"));
        if remove.clicked() {
            keys.set(gesture, None);
        }
    }
}

fn appearance(ui: &mut Ui, look: &mut Look) {
    Grid::new("look").num_columns(2).show(ui, |ui| {
        // Dans les deux langues : on peut la chercher sans comprendre l'autre.
        let name = ui.label("Langue / Language");
        let system = tr!("Celle du système", "Same as the system");
        ComboBox::from_id_salt("language")
            .selected_text(look.language.map_or(system, Language::name))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut look.language, None, system);
                for language in Language::ALL {
                    ui.selectable_value(&mut look.language, Some(language), language.name());
                }
            })
            .response
            .labelled_by(name.id);
        ui.end_row();
        ui.label(tr!("Thème", "Theme"));
        ui.horizontal(|ui| {
            for (theme, name) in [
                (Theme::System, tr!("Celui du système", "Same as the system")),
                (Theme::Light, tr!("Clair", "Light")),
                (Theme::Dark, tr!("Sombre", "Dark")),
            ] {
                ui.selectable_value(&mut look.theme, theme, name);
            }
        });
        ui.end_row();
        let name = ui.label(tr!("Taille", "Size"));
        let percent = |scale: f32| format!("{:.0}{}", scale * 100.0, lang::percent_sign());
        ComboBox::from_id_salt("scale")
            .selected_text(percent(look.scale))
            .show_ui(ui, |ui| {
                for scale in SCALES {
                    ui.selectable_value(&mut look.scale, scale, percent(scale));
                }
            })
            .response
            .labelled_by(name.id);
        ui.end_row();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_survives_the_settings_file() {
        let look = Look {
            language: Some(Language::English),
            theme: Theme::Dark,
            scale: 1.25,
        };
        let json = serde_json::to_string(&look).unwrap();
        assert_eq!(serde_json::from_str::<Look>(&json).unwrap(), look);
        assert_eq!(serde_json::from_str::<Look>("{}").unwrap(), Look::default());
    }
}
