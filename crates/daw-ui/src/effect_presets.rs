//! Préréglages des effets intégrés : quelques-uns fournis, les autres rangés dans le
//! dossier des réglages.

use daw_core::{tr, trf};
use std::path::{Path, PathBuf};

use daw_core::effects::{
    BandKind, ChorusSettings, CompressorSettings, EchoSettings, EchoTime, EffectKind,
    EffectSettings, EqSettings, GateSettings, PhaserSettings, PreDelay, ReverbSettings,
    SaturationSettings, Sweep, SweepTime, TremoloSettings,
};
use eframe::egui::{Button, Key, TextEdit, Ui};
use serde::{Deserialize, Serialize};

use crate::effects;
use crate::media::safe_name;
use crate::plugins::{list_area, open_menu};
use crate::project::write_atomic;

const EXTENSION: &str = "json";
const MENU_WIDTH: f32 = 220.0;

/// Réglages d'un seul effet.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
enum Preset {
    Gate(GateSettings),
    Equalizer(EqSettings),
    Compressor(CompressorSettings),
    Saturation(SaturationSettings),
    Chorus(ChorusSettings),
    Phaser(PhaserSettings),
    Tremolo(TremoloSettings),
    Echo(EchoSettings),
    Reverb(ReverbSettings),
}

impl Preset {
    fn of(kind: EffectKind, effects: &EffectSettings) -> Self {
        match kind {
            EffectKind::Gate => Self::Gate(effects.gate),
            EffectKind::Equalizer => Self::Equalizer(effects.eq),
            EffectKind::Compressor => Self::Compressor(CompressorSettings {
                // Une piste du projet, sans objet ailleurs.
                key: None,
                ..effects.compressor
            }),
            EffectKind::Saturation => Self::Saturation(effects.saturation),
            EffectKind::Chorus => Self::Chorus(effects.chorus),
            EffectKind::Phaser => Self::Phaser(effects.phaser),
            EffectKind::Tremolo => Self::Tremolo(effects.tremolo),
            EffectKind::Echo => Self::Echo(effects.echo),
            EffectKind::Reverb => Self::Reverb(effects.reverb),
        }
    }

    fn kind(&self) -> EffectKind {
        match self {
            Self::Gate(_) => EffectKind::Gate,
            Self::Equalizer(_) => EffectKind::Equalizer,
            Self::Compressor(_) => EffectKind::Compressor,
            Self::Saturation(_) => EffectKind::Saturation,
            Self::Chorus(_) => EffectKind::Chorus,
            Self::Phaser(_) => EffectKind::Phaser,
            Self::Tremolo(_) => EffectKind::Tremolo,
            Self::Echo(_) => EffectKind::Echo,
            Self::Reverb(_) => EffectKind::Reverb,
        }
    }

    /// Met l'effet en service avec ces réglages. Le pilote du compresseur reste.
    fn apply(self, effects: &mut EffectSettings) {
        match self {
            Self::Gate(settings) => effects.gate = settings,
            Self::Equalizer(settings) => effects.eq = settings,
            Self::Compressor(settings) => {
                let key = effects.compressor.key;
                effects.compressor = CompressorSettings { key, ..settings };
            }
            Self::Saturation(settings) => effects.saturation = settings,
            Self::Chorus(settings) => effects.chorus = settings,
            Self::Phaser(settings) => effects.phaser = settings,
            Self::Tremolo(settings) => effects.tremolo = settings,
            Self::Echo(settings) => effects.echo = settings,
            Self::Reverb(settings) => effects.reverb = settings,
        }
        *effects::enabled(effects, self.kind()) = true;
        // Un fichier a pu être modifié à la main.
        *effects = effects.sanitized();
    }
}

/// Égaliseur : bande, type, fréquence, gain, finesse. Les autres restent neutres.
fn equalizer(bands: &[(usize, BandKind, f32, f32, f32)]) -> Preset {
    let mut settings = EqSettings::default();
    for (index, kind, hz, db, q) in bands.iter().copied() {
        let band = &mut settings.bands[index];
        (band.kind, band.hz, band.db, band.q) = (kind, hz, db, q);
    }
    Preset::Equalizer(settings)
}

fn compressor(threshold_db: f32, ratio: f32, times: [f32; 2], makeup_db: f32) -> Preset {
    Preset::Compressor(CompressorSettings {
        threshold_db,
        ratio,
        attack_ms: times[0],
        release_ms: times[1],
        makeup_db,
        ..Default::default()
    })
}

fn gate(threshold_db: f32, range_db: f32, hold_ms: f32, release_ms: f32) -> Preset {
    Preset::Gate(GateSettings {
        threshold_db,
        range_db,
        hold_ms,
        release_ms,
        ..Default::default()
    })
}

fn saturation(drive_db: f32, output_db: f32, mix: f32) -> Preset {
    Preset::Saturation(SaturationSettings {
        drive_db,
        output_db,
        mix,
        ..Default::default()
    })
}

fn free(rate_hz: f32) -> Sweep {
    Sweep {
        synced: false,
        rate_hz,
        ..Default::default()
    }
}

fn synced(time: SweepTime) -> Sweep {
    Sweep {
        synced: true,
        time,
        ..Default::default()
    }
}

fn chorus(sweep: Sweep, depth: f32, mix: f32) -> Preset {
    Preset::Chorus(ChorusSettings {
        sweep,
        depth,
        mix,
        ..Default::default()
    })
}

fn phaser(sweep: Sweep, depth: f32, feedback: f32) -> Preset {
    Preset::Phaser(PhaserSettings {
        sweep,
        depth,
        feedback,
        mix: 0.5,
        ..Default::default()
    })
}

fn tremolo(sweep: Sweep, depth: f32, alternate: bool) -> Preset {
    Preset::Tremolo(TremoloSettings {
        sweep,
        depth,
        alternate,
        ..Default::default()
    })
}

fn echo(time: EchoTime, feedback: f32, tone_hz: f32, mix: f32, ping_pong: bool) -> Preset {
    Preset::Echo(EchoSettings {
        time,
        feedback,
        tone_hz,
        mix,
        ping_pong,
        ..Default::default()
    })
}

fn reverb(decay_s: f32, pre_delay: PreDelay, tone_hz: f32, mix: f32) -> Preset {
    Preset::Reverb(ReverbSettings {
        decay_s,
        pre_delay,
        tone_hz,
        mix,
        ..Default::default()
    })
}

/// Préréglages fournis. Le premier remet l'effet à neuf.
fn provided(kind: EffectKind) -> Vec<(&'static str, Preset)> {
    use BandKind::{Bell, HighCut, HighShelf, LowCut, LowShelf};
    let usual = (
        tr!("Réglages d'origine", "Original settings"),
        Preset::of(kind, &EffectSettings::default()),
    );
    let mut presets = vec![usual];
    presets.extend(match kind {
        EffectKind::Gate => vec![
            (
                tr!("Souffle léger", "Light hiss"),
                gate(-55.0, -20.0, 100.0, 200.0),
            ),
            (tr!("Voix", "Voice"), gate(-45.0, -30.0, 150.0, 250.0)),
            (
                tr!("Batterie serrée", "Tight drums"),
                gate(-30.0, -80.0, 30.0, 60.0),
            ),
        ],
        EffectKind::Equalizer => vec![
            (
                tr!("Voix claire", "Clear voice"),
                equalizer(&[
                    (0, LowCut, 90.0, 0.0, 0.71),
                    (2, Bell, 300.0, -3.0, 1.0),
                    (4, Bell, 3_500.0, 3.0, 0.9),
                    (6, HighShelf, 10_000.0, 2.5, 0.71),
                ]),
            ),
            (
                tr!("Grosse caisse", "Kick drum"),
                equalizer(&[
                    (1, LowShelf, 70.0, 4.0, 0.71),
                    (2, Bell, 350.0, -6.0, 1.2),
                    (4, Bell, 3_500.0, 4.0, 1.2),
                ]),
            ),
            (
                tr!("Basse nette", "Clean bass"),
                equalizer(&[
                    (0, LowCut, 35.0, 0.0, 0.71),
                    (1, LowShelf, 90.0, 2.0, 0.71),
                    (2, Bell, 250.0, -4.0, 1.0),
                    (3, Bell, 900.0, 2.5, 1.0),
                ]),
            ),
            (
                tr!("Guitare sans grave", "Guitar without lows"),
                equalizer(&[
                    (0, LowCut, 110.0, 0.0, 0.71),
                    (2, Bell, 280.0, -2.5, 1.0),
                    (4, Bell, 2_800.0, 2.0, 0.8),
                ]),
            ),
            (
                tr!("Téléphone", "Telephone"),
                equalizer(&[
                    (0, LowCut, 400.0, 0.0, 0.9),
                    (3, Bell, 1_500.0, 6.0, 0.8),
                    (7, HighCut, 3_200.0, 0.0, 0.9),
                ]),
            ),
        ],
        EffectKind::Compressor => vec![
            (
                tr!("Voix", "Voice"),
                compressor(-22.0, 3.0, [8.0, 120.0], 4.0),
            ),
            (
                tr!("Batterie qui claque", "Punchy drums"),
                compressor(-18.0, 4.0, [25.0, 90.0], 3.0),
            ),
            (
                tr!("Basse régulière", "Even bass"),
                compressor(-24.0, 4.0, [15.0, 180.0], 5.0),
            ),
            (
                tr!("Colle de mixage", "Mix glue"),
                compressor(-16.0, 2.0, [30.0, 250.0], 1.5),
            ),
            (
                tr!("Écrasé", "Crushed"),
                compressor(-36.0, 12.0, [1.0, 80.0], 12.0),
            ),
        ],
        EffectKind::Saturation => vec![
            (tr!("Chaleur", "Warmth"), saturation(6.0, -2.0, 0.6)),
            ("Crunch", saturation(18.0, -7.0, 0.8)),
            ("Fuzz", saturation(34.0, -12.0, 1.0)),
        ],
        EffectKind::Chorus => vec![
            (tr!("Doux", "Soft"), chorus(free(0.4), 0.3, 0.35)),
            (
                tr!("Large et lent", "Wide and slow"),
                chorus(free(0.2), 0.8, 0.5),
            ),
            ("Vibrato", chorus(free(5.0), 0.12, 1.0)),
        ],
        EffectKind::Phaser => vec![
            (tr!("Lent", "Slow"), phaser(free(0.15), 0.7, 0.3)),
            (
                tr!("Quatre mesures", "Four bars"),
                phaser(synced(SweepTime::FourWholes), 0.9, 0.5),
            ),
            (tr!("Résonant", "Resonant"), phaser(free(0.6), 0.8, 0.75)),
        ],
        EffectKind::Tremolo => vec![
            (
                tr!("Ampli ancien", "Vintage amp"),
                tremolo(free(5.5), 0.45, false),
            ),
            (
                tr!("Haché en croches", "Chopped eighths"),
                tremolo(synced(SweepTime::Eighth), 1.0, false),
            ),
            (
                tr!("Balancé en noires", "Swinging quarters"),
                tremolo(synced(SweepTime::Half), 0.8, true),
            ),
        ],
        EffectKind::Echo => vec![
            (
                tr!("Voix, discret", "Voice, subtle"),
                echo(EchoTime::Quarter, 0.25, 4_000.0, 0.18, false),
            ),
            (
                tr!("Croches pointées", "Dotted eighths"),
                echo(EchoTime::DottedEighth, 0.45, 5_000.0, 0.35, true),
            ),
            (
                tr!("Doublage", "Doubling"),
                echo(EchoTime::Sixteenth, 0.0, 9_000.0, 0.35, false),
            ),
            (
                "Dub",
                echo(EchoTime::DottedQuarter, 0.75, 1_800.0, 0.45, false),
            ),
        ],
        EffectKind::Reverb => vec![
            (
                tr!("Petite pièce", "Small room"),
                reverb(0.5, PreDelay::None, 7_000.0, 0.2),
            ),
            (
                tr!("Plaque pour la voix", "Vocal plate"),
                reverb(1.6, PreDelay::SixtyFourth, 9_000.0, 0.22),
            ),
            (
                tr!("Grande salle", "Large hall"),
                reverb(3.0, PreDelay::ThirtySecond, 6_000.0, 0.3),
            ),
            (
                tr!("Cathédrale", "Cathedral"),
                reverb(7.5, PreDelay::Sixteenth, 4_000.0, 0.4),
            ),
        ],
    });
    presets
}

/// Préréglages de l'utilisateur et menu où les choisir.
pub struct EffectPresets {
    /// `None` : aucun dossier où écrire.
    folder: Option<PathBuf>,
    /// Noms de ceux de l'effet dont le menu est ouvert, par ordre alphabétique.
    names: Vec<String>,
    typed: String,
    /// Nom dont la suppression attend un second clic.
    doomed: Option<String>,
    error: Option<String>,
}

impl EffectPresets {
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self {
            folder,
            names: Vec::new(),
            typed: String::new(),
            doomed: None,
            error: None,
        }
    }

    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }

    fn place(&self, kind: EffectKind) -> Option<PathBuf> {
        Some(self.folder.as_ref()?.join(effects::title(kind)))
    }

    fn path(&self, kind: EffectKind, name: &str) -> Result<PathBuf, String> {
        let folder = self.place(kind).ok_or(tr!(
            "dossier des réglages introuvable",
            "settings folder not found"
        ))?;
        Ok(folder.join(format!("{name}.{EXTENSION}")))
    }

    fn refresh(&mut self, kind: EffectKind) {
        let entries = self.place(kind).and_then(|f| std::fs::read_dir(f).ok());
        let paths = entries.into_iter().flatten().flatten().map(|e| e.path());
        let known = paths.filter(|path| path.extension().is_some_and(|e| e == EXTENSION));
        self.names = known
            .filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned()))
            .collect();
        self.names.sort_by_key(|name| name.to_lowercase());
    }

    fn save(&self, name: &str, preset: &Preset) -> Result<(), String> {
        let path = self.path(preset.kind(), name)?;
        let folder = path.parent().unwrap_or(Path::new(""));
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
        let content = serde_json::to_vec_pretty(preset).map_err(|error| error.to_string())?;
        write_atomic(&path, &content)
    }

    fn load(&self, kind: EffectKind, name: &str) -> Result<Preset, String> {
        let content = std::fs::read(self.path(kind, name)?).map_err(|error| error.to_string())?;
        let preset: Preset = serde_json::from_slice(&content).map_err(|error| error.to_string())?;
        if preset.kind() != kind {
            return Err(tr!("prévu pour un autre effet", "made for another effect").to_owned());
        }
        Ok(preset)
    }

    /// Bouton « Préréglages » d'un effet.
    pub fn menu(&mut self, ui: &mut Ui, kind: EffectKind, effects: &mut EffectSettings) {
        let opened = open_menu(ui, tr!("Préréglages", "Presets"), |ui| {
            ui.set_width(MENU_WIDTH);
            list_area(ui).show(ui, |ui| self.choices(ui, kind, effects));
            ui.separator();
            self.naming(ui, kind, effects);
        });
        if opened {
            self.typed.clear();
            self.doomed = None;
            self.refresh(kind);
        }
    }

    fn choices(&mut self, ui: &mut Ui, kind: EffectKind, effects: &mut EffectSettings) {
        for (name, preset) in provided(kind) {
            if ui.button(name).clicked() {
                preset.apply(effects);
                ui.close();
            }
        }
        if !self.names.is_empty() {
            ui.separator();
        }
        let mut deleted = None;
        for name in self.names.clone() {
            ui.horizontal(|ui| {
                if ui.button(&name).clicked() {
                    match self.load(kind, &name) {
                        Ok(preset) => preset.apply(effects),
                        Err(error) => self.error = Some(format!("{name} : {error}.")),
                    }
                    ui.close();
                }
                let doomed = self.doomed.as_ref() == Some(&name);
                let label = if doomed {
                    tr!("Supprimer pour de bon", "Delete for good")
                } else {
                    "×"
                };
                let button = ui
                    .small_button(label)
                    .on_hover_text(tr!("Supprimer", "Delete"));
                if button.clicked() {
                    if doomed {
                        deleted = Some(name.clone());
                    } else {
                        self.doomed = Some(name.clone());
                    }
                }
            });
        }
        if let Some(name) = deleted {
            let path = self.path(kind, &name);
            let removed =
                path.and_then(|path| std::fs::remove_file(path).map_err(|e| e.to_string()));
            if let Err(error) = removed {
                self.error = Some(format!("{name} : {error}."));
            }
            self.doomed = None;
            self.refresh(kind);
        }
    }

    /// Champ qui enregistre les réglages actuels.
    fn naming(&mut self, ui: &mut Ui, kind: EffectKind, effects: &EffectSettings) {
        ui.horizontal(|ui| {
            let field = TextEdit::singleline(&mut self.typed)
                .hint_text(tr!("Nom du préréglage", "Name of the preset"));
            let field = ui.add(field.desired_width(120.0));
            let entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
            let name = safe_name(&self.typed);
            // Windows et macOS ne distinguent pas la casse.
            let same = |known: &String| known.to_lowercase() == name.to_lowercase();
            let replaces = self.names.iter().any(same);
            let label = if replaces {
                tr!("Remplacer", "Replace")
            } else {
                tr!("Enregistrer", "Save")
            };
            let button = ui.add_enabled(!name.is_empty(), Button::new(label));
            // Remplacer demande un vrai clic.
            if button.clicked() || (entered && !name.is_empty() && !replaces) {
                if let Err(error) = self.save(&name, &Preset::of(kind, effects)) {
                    self.error = Some(trf!(
                        "Préréglage non enregistré : {error}.",
                        "Preset not saved: {error}."
                    ));
                }
                ui.close();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provided_presets_are_valid_and_change_only_their_effect() {
        for kind in EffectKind::ALL {
            for (name, preset) in provided(kind) {
                assert_eq!(preset.kind(), kind, "{name}");
                let mut before = EffectSettings::default();
                before.compressor.key = Some(4);
                before.gate.threshold_db = -33.0;
                before.reverb.decay_s = 5.5;
                let mut effects = before;
                preset.apply(&mut effects);
                assert!(effects.is_enabled(kind));
                assert_eq!(effects.compressor.key, Some(4));
                for other in EffectKind::ALL.into_iter().filter(|other| *other != kind) {
                    let same = Preset::of(other, &effects) == Preset::of(other, &before);
                    assert!(same, "{name} change {other:?}");
                }
                // Rien n'est hors des plages permises.
                *effects::enabled(&mut effects, kind) = false;
                assert_eq!(Preset::of(kind, &effects), preset, "{name}");
            }
        }
    }

    #[test]
    fn a_preset_is_saved_replaced_and_read_back() {
        let folder = std::env::temp_dir().join(format!("rustudio-reglages-{}", std::process::id()));
        let mut presets = EffectPresets::new(Some(folder.clone()));
        let mut effects = EffectSettings::default();
        effects.eq.bands[2].db = 5.0;
        effects.compressor.key = Some(1);
        for db in [5.0, 7.0] {
            effects.eq.bands[2].db = db;
            let preset = Preset::of(EffectKind::Equalizer, &effects);
            presets.save("Ma voix", &preset).unwrap();
        }
        presets
            .save("Doux", &Preset::of(EffectKind::Compressor, &effects))
            .unwrap();
        presets.refresh(EffectKind::Equalizer);
        assert_eq!(presets.names, ["Ma voix"]);
        let mut other = EffectSettings::default();
        let read = presets.load(EffectKind::Equalizer, "Ma voix").unwrap();
        read.apply(&mut other);
        assert_eq!(other.eq.bands[2].db, 7.0);
        let read = presets.load(EffectKind::Compressor, "Doux").unwrap();
        assert!(matches!(read, Preset::Compressor(settings) if settings.key.is_none()));
        assert!(presets.load(EffectKind::Gate, "Doux").is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
