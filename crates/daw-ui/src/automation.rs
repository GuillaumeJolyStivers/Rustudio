//! Automation : réglages qui suivent une courbe dessinée sur la timeline. Le choix de
//! la courbe montrée vit dans l'interface ; les points, dans le projet.

use daw_core::lang::percent_sign;
use daw_core::{tr, trf};
use std::collections::HashMap;

use daw_core::effects::{BandParam, EffectKind, EffectParam, EffectSettings, saved_param};
use daw_core::sound::{self, Scale as Progress};
use daw_core::{AutomationLane, Param, Strip, interpolate};
use daw_plugins::Parameter;
use eframe::egui::{Color32, RichText, ScrollArea, Ui};
use serde::{Deserialize, Serialize};

use crate::curve::Point;
use crate::effects;
use crate::plugins::Plugins;
use crate::project::{GAIN_CEILING_DB, GAIN_FLOOR_DB, PluginSlot, Project};
use crate::{links, sound_params, writer};

pub const ACTIVE_COLOR: Color32 = Color32::from_rgb(150, 85, 200);
const MENU_ROW_HEIGHT: f32 = 20.0;

/// Réglage d'une tranche, hors plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Target {
    Volume,
    Pan,
    /// Départ vers le bus de ce rang.
    Send(usize),
    Effect(#[serde(deserialize_with = "saved_param")] EffectParam),
    /// Réglage du moteur de sons.
    Sound(sound::Param),
}

/// Courbe d'un réglage. Instants comptés depuis le début du projet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Automation {
    pub target: Target,
    pub points: Vec<Point>,
}

/// Courbe d'un réglage de plugin, rangée avec lui. Garde de quoi l'afficher même si
/// le plugin manque.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginAutomation {
    pub id: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    #[serde(default)]
    pub stepped: bool,
    pub points: Vec<Point>,
}

/// Échelle verticale d'une courbe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scale {
    pub min: f32,
    pub max: f32,
    /// Façon dont la valeur progresse avec la hauteur.
    pub progress: Progress,
    pub stepped: bool,
}

impl Scale {
    /// Hauteur de cette valeur, de 0 à 1.
    pub fn height(&self, value: f32) -> f32 {
        let straight = || (value - self.min) / (self.max - self.min);
        let height = match self.progress {
            Progress::Linear => straight(),
            Progress::Log => (value / self.min).ln() / (self.max / self.min).ln(),
            Progress::Power(power) => straight().max(0.0).powf(1.0 / power as f32),
        };
        if height.is_finite() {
            height.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    pub fn value(&self, height: f32) -> f32 {
        let (min, max) = (f64::from(self.min), f64::from(self.max));
        let height = f64::from(height.clamp(0.0, 1.0));
        self.limit(interpolate(min, max, height, self.progress) as f32)
    }

    pub fn limit(&self, value: f32) -> f32 {
        let value = value.max(self.min).min(self.max);
        if self.stepped { value.round() } else { value }
    }

    /// Valeur de la courbe à cet instant, comme le moteur la calcule.
    pub fn at(&self, points: &[Point], time: f64) -> Option<f32> {
        let next = points.partition_point(|point| point.time <= time);
        let before = next.checked_sub(1).and_then(|last| points.get(last));
        let value = match (before, points.get(next)) {
            (Some(a), Some(b)) => {
                let fraction = (time - a.time) / (b.time - a.time);
                let (from, to) = (f64::from(a.value), f64::from(b.value));
                interpolate(from, to, fraction, self.progress) as f32
            }
            (Some(point), None) | (None, Some(point)) => point.value,
            (None, None) => return None,
        };
        Some(self.limit(value))
    }
}

impl Target {
    pub fn scale(self) -> Scale {
        let range = match self {
            Self::Volume | Self::Send(_) => GAIN_FLOOR_DB..=GAIN_CEILING_DB,
            Self::Pan => -1.0..=1.0,
            Self::Effect(param) => param.range(),
            Self::Sound(param) => param.spec().min..=param.spec().max,
        };
        Scale {
            min: *range.start(),
            max: *range.end(),
            progress: self.param().progress(),
            stepped: false,
        }
    }

    fn param(self) -> Param {
        match self {
            Self::Volume => Param::Gain,
            Self::Pan => Param::Pan,
            Self::Send(bus) => Param::Send(bus),
            Self::Effect(param) => Param::Effect(param),
            Self::Sound(param) => Param::Sound(param),
        }
    }
}

impl PluginAutomation {
    pub fn scale(&self) -> Scale {
        Scale {
            min: self.min,
            max: self.max,
            progress: Progress::Linear,
            stepped: self.stepped,
        }
    }
}

pub fn effect_name(param: EffectParam) -> &'static str {
    match param {
        EffectParam::GateRange => tr!("Atténuation", "Attenuation"),
        EffectParam::GateHold => tr!("Maintien", "Hold"),
        EffectParam::Drive => tr!("Intensité", "Amount"),
        EffectParam::Band(_, BandParam::Frequency) => tr!("Fréquence", "Frequency"),
        EffectParam::Band(_, BandParam::Gain) => "Gain",
        EffectParam::Band(_, BandParam::Q) => tr!("Finesse (Q)", "Sharpness (Q)"),
        EffectParam::GateThreshold | EffectParam::Threshold => tr!("Seuil", "Threshold"),
        EffectParam::Ratio => tr!("Rapport", "Ratio"),
        EffectParam::Attack => tr!("Attaque", "Attack"),
        EffectParam::GateRelease | EffectParam::Release => tr!("Relâchement", "Release"),
        EffectParam::Makeup | EffectParam::SaturationOutput => {
            tr!("Gain de sortie", "Output gain")
        }
        EffectParam::ChorusRate | EffectParam::PhaserRate | EffectParam::TremoloRate => {
            tr!("Vitesse", "Speed")
        }
        EffectParam::ChorusDepth | EffectParam::PhaserDepth | EffectParam::TremoloDepth => {
            tr!("Profondeur", "Depth")
        }
        EffectParam::PhaserFeedback => tr!("Résonance", "Resonance"),
        EffectParam::EchoFeedback => tr!("Répétitions", "Repeats"),
        EffectParam::ReverbDecay => tr!("Durée", "Length"),
        EffectParam::EchoTone | EffectParam::ReverbTone => tr!("Coupe-haut", "High cut"),
        EffectParam::SaturationMix
        | EffectParam::ChorusMix
        | EffectParam::PhaserMix
        | EffectParam::EchoMix
        | EffectParam::ReverbMix => tr!("Dosage", "Mix"),
    }
}

/// Range les points par instant et écarte ceux qui n'ont pas de sens.
fn tidy(points: &mut Vec<Point>, scale: Scale, longest: f64) {
    points.retain(|point| point.time.is_finite() && point.value.is_finite());
    for point in points.iter_mut() {
        point.time = point.time.clamp(0.0, longest);
        point.value = scale.limit(point.value);
    }
    points.sort_by(|a, b| a.time.total_cmp(&b.time));
}

/// Rend sûres les courbes d'une tranche lue sur disque.
pub fn sanitize(curves: &mut Vec<Automation>, buses: usize, longest: f64) {
    let mut known = Vec::new();
    curves.retain_mut(|curve| {
        tidy(&mut curve.points, curve.target.scale(), longest);
        let exists = !matches!(curve.target, Target::Send(bus) if bus >= buses);
        let first = !known.contains(&curve.target);
        known.push(curve.target);
        exists && first && !curve.points.is_empty()
    });
}

/// De même pour un plugin.
pub fn sanitize_plugin(curves: &mut Vec<PluginAutomation>, longest: f64) {
    let mut known = Vec::new();
    curves.retain_mut(|curve| {
        if !(curve.min.is_finite() && curve.max.is_finite() && curve.min < curve.max) {
            return false;
        }
        let scale = curve.scale();
        tidy(&mut curve.points, scale, longest);
        let first = !known.contains(&curve.id);
        known.push(curve.id);
        first && !curve.points.is_empty()
    });
}

/// Un bus vient de disparaître : les départs des suivants changent de rang.
pub fn remove_bus(curves: &mut Vec<Automation>, removed: usize) {
    curves.retain(|curve| curve.target != Target::Send(removed));
    for curve in curves {
        if let Target::Send(bus) = &mut curve.target
            && *bus > removed
        {
            *bus -= 1;
        }
    }
}

/// Valeur que la courbe d'un réglage impose à cet instant.
pub fn driven(curves: &[Automation], target: Target, time: f64) -> Option<f32> {
    if writer::is_writing() {
        return None;
    }
    let curve = curves.iter().find(|curve| curve.target == target)?;
    target.scale().at(&curve.points, time)
}

/// Vrai si une courbe conduit ce réglage, qui ne se règle alors plus à la main, sauf
/// pour écrire cette courbe.
pub fn is_driven(curves: &[Automation], target: Target) -> bool {
    !writer::is_writing() && curves.iter().any(|curve| curve.target == target)
}

/// Courbes d'une tranche pour le moteur.
pub fn lanes(
    curves: &[Automation],
    instrument: Option<&PluginSlot>,
    plugins: &[PluginSlot],
    sample_rate: u32,
) -> Vec<AutomationLane> {
    let frames = |points: &[Point]| {
        let points = points.iter().map(|point| {
            let frame = (point.time * f64::from(sample_rate)).round() as u64;
            (frame, f64::from(point.value))
        });
        points.collect::<Vec<_>>()
    };
    let own = curves.iter();
    let own =
        own.map(|curve| AutomationLane::new(curve.target.param(), false, frames(&curve.points)));
    let plugin = |param: Param, curve: &PluginAutomation| {
        AutomationLane::new(param, curve.stepped, frames(&curve.points))
    };
    let instrument = instrument.iter().flat_map(|slot| {
        let curves = slot.automation.iter();
        curves.map(|curve| plugin(Param::Instrument { id: curve.id }, curve))
    });
    let plugins = plugins.iter().enumerate().flat_map(|(slot, content)| {
        let curves = content.automation.iter();
        curves.map(move |curve| plugin(Param::Plugin { slot, id: curve.id }, curve))
    });
    own.chain(instrument).chain(plugins).collect()
}

/// Ce qu'une courbe conduit, d'une image à l'autre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Key {
    Strip(Target),
    /// Identifiant du plugin dans le projet, puis du réglage.
    Plugin(u64, u32),
}

/// Courbe montrée sur une tranche, même encore vide.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown {
    pub key: Key,
    pub name: String,
    pub scale: Scale,
    /// Valeur du réglage sans courbe.
    pub rest: f32,
}

/// Courbe montrée sur chaque tranche.
pub type Curves = HashMap<Strip, Shown>;

/// Points d'une courbe, s'il y en a une.
pub fn points(project: &Project, strip: Strip, key: Key) -> &[Point] {
    let found = match key {
        Key::Strip(target) => {
            let mut curves = project.automation(strip).iter();
            curves
                .find(|curve| curve.target == target)
                .map(|curve| &curve.points)
        }
        Key::Plugin(slot, id) => project
            .plugins()
            .find(|plugin| plugin.id == slot)
            .and_then(|plugin| plugin.automation.iter().find(|curve| curve.id == id))
            .map(|curve| &curve.points),
    };
    found.map_or(&[], Vec::as_slice)
}

/// Remplace les points d'une courbe, créée ou supprimée au besoin.
pub fn set_points(project: &mut Project, strip: Strip, shown: &Shown, points: Vec<Point>) {
    match shown.key {
        Key::Strip(target) => {
            let Some(curves) = project.automation_mut(strip) else {
                return;
            };
            curves.retain(|curve| curve.target != target);
            if !points.is_empty() {
                curves.push(Automation { target, points });
            }
        }
        Key::Plugin(slot, id) => {
            let Some(slot) = project.plugins_mut().find(|plugin| plugin.id == slot) else {
                return;
            };
            slot.automation.retain(|curve| curve.id != id);
            if !points.is_empty() {
                slot.automation.push(PluginAutomation {
                    id,
                    name: shown.name.clone(),
                    min: shown.scale.min,
                    max: shown.scale.max,
                    stepped: shown.scale.stepped,
                    points,
                });
            }
        }
    }
}

/// Annuler ou supprimer a pu faire disparaître ce qui est montré.
pub fn forget_missing(curves: &mut Curves, project: &Project) {
    curves.retain(|strip, shown| {
        project.has_strip(*strip)
            && match shown.key {
                Key::Strip(Target::Send(bus)) => bus < project.buses.len(),
                Key::Strip(_) => true,
                Key::Plugin(slot, _) => project.plugins().any(|plugin| plugin.id == slot),
            }
    });
}

/// Valeur écrite avec son unité.
pub fn format(shown: &Shown, value: f32) -> String {
    match shown.key {
        Key::Strip(Target::Volume | Target::Send(_)) if value <= GAIN_FLOOR_DB => {
            "-∞ dB".to_owned()
        }
        Key::Strip(Target::Volume | Target::Send(_)) => format!("{value:+.1} dB"),
        Key::Strip(Target::Pan) => crate::strip::format_pan(f64::from(value)),
        Key::Strip(Target::Sound(param)) => sound_params::text(param, value),
        Key::Strip(Target::Effect(param)) => match param {
            EffectParam::Band(_, BandParam::Frequency)
            | EffectParam::EchoTone
            | EffectParam::ReverbTone => format!("{value:.0} Hz"),
            EffectParam::ChorusRate | EffectParam::PhaserRate | EffectParam::TremoloRate => {
                format!("{value:.2} Hz")
            }
            EffectParam::SaturationMix
            | EffectParam::ChorusDepth
            | EffectParam::ChorusMix
            | EffectParam::PhaserDepth
            | EffectParam::PhaserFeedback
            | EffectParam::PhaserMix
            | EffectParam::TremoloDepth
            | EffectParam::EchoFeedback
            | EffectParam::EchoMix
            | EffectParam::ReverbMix => {
                format!("{:.0}{}", value * 100.0, percent_sign())
            }
            EffectParam::ReverbDecay => format!("{value:.1} s"),
            EffectParam::Band(_, BandParam::Q) => format!("{value:.2}"),
            EffectParam::Ratio => format!("{value:.1}:1"),
            EffectParam::Attack
            | EffectParam::Release
            | EffectParam::GateHold
            | EffectParam::GateRelease => format!("{value:.1} ms"),
            _ => format!("{value:+.1} dB"),
        },
        Key::Plugin(..) if shown.scale.stepped => format!("{value:.0}"),
        Key::Plugin(..) => format!("{value:.2}"),
    }
}

/// Courbe d'un réglage du moteur de sons d'une piste, prête à montrer.
pub fn of_sound(project: &Project, strip: Strip, param: sound::Param) -> Shown {
    let target = Target::Sound(param);
    Shown {
        key: Key::Strip(target),
        name: sound_params::full_name(param),
        scale: target.scale(),
        rest: project.setting(strip, target),
    }
}

/// Bouton « A » d'une tranche : choisit la courbe à montrer.
pub fn button(
    ui: &mut Ui,
    project: &mut Project,
    strip: Strip,
    plugins: &Plugins,
    curves: &mut Curves,
) {
    let has_curves = project.has_automation(strip);
    let mut label = RichText::new("A");
    if has_curves {
        label = label.color(ACTIVE_COLOR).strong();
    }
    let response = ui.menu_button(label, |ui| menu(ui, project, strip, plugins, curves));
    response.response.on_hover_text(tr!(
        "Automation : un réglage suit une courbe dessinée sur la timeline",
        "Automation: a setting follows a curve drawn on the timeline"
    ));
}

fn menu(ui: &mut Ui, project: &mut Project, strip: Strip, plugins: &Plugins, curves: &mut Curves) {
    let mut chosen = None;
    if let Some(shown) = curves.get(&strip).cloned() {
        if ui
            .button(tr!("Masquer la courbe", "Hide the curve"))
            .clicked()
        {
            curves.remove(&strip);
            ui.close();
        }
        if !points(project, strip, shown.key).is_empty()
            && ui
                .button(trf!("Effacer « {} »", "Clear “{}”"; shown.name))
                .clicked()
        {
            set_points(project, strip, &shown, Vec::new());
            ui.close();
        }
        links::menu(ui, project, strip, &shown);
        ui.separator();
    }
    let mut own = |ui: &mut Ui, target: Target, label: &str, name: String| {
        let key = Key::Strip(target);
        let mark = if points(project, strip, key).is_empty() {
            ""
        } else {
            " *"
        };
        if ui.button(format!("{label}{mark}")).clicked() {
            chosen = Some(Shown {
                key,
                name,
                scale: target.scale(),
                rest: project.setting(strip, target),
            });
            ui.close();
        }
    };
    // Le volume général reste un réglage d'écoute et d'export, sans courbe.
    if strip != Strip::Master {
        own(ui, Target::Volume, "Volume", "Volume".to_owned());
        own(
            ui,
            Target::Pan,
            tr!("Panoramique", "Pan"),
            tr!("Panoramique", "Pan").to_owned(),
        );
    }
    if matches!(strip, Strip::Track(_)) {
        for (bus, content) in project.buses.iter().enumerate() {
            let name = trf!("Départ {}", "Send {}"; content.name);
            own(ui, Target::Send(bus), &name, name.clone());
        }
    }
    if let Some(slot) = project.sound(strip) {
        let params = sound_params::useful(&slot.settings);
        ui.menu_button(tr!("Moteur de sons", "Sound engine"), |ui| {
            for params in
                params.chunk_by(|a, b| sound_params::section(*a) == sound_params::section(*b))
            {
                ui.menu_button(sound_params::section(params[0]), |ui| {
                    for param in params.iter().copied() {
                        let label = sound_params::label(param).0;
                        own(
                            ui,
                            Target::Sound(param),
                            label,
                            sound_params::full_name(param),
                        );
                    }
                });
            }
        });
    }
    let effects: EffectSettings = project.effects(strip);
    for kind in EffectKind::ALL {
        let title = effects::title(kind);
        let choices: Vec<_> = EffectParam::all().filter(|p| p.kind() == kind).collect();
        ui.add_enabled_ui(effects.is_enabled(kind), |ui| {
            ui.menu_button(title, |ui| {
                // Trois réglages par bande : un sous-menu chacune.
                for params in choices.chunk_by(|a, b| band(*a) == band(*b)) {
                    let mut own = |ui: &mut Ui, title: &str| {
                        for param in params.iter().copied() {
                            let label = effect_name(param);
                            let name = format!("{title} : {label}");
                            own(ui, Target::Effect(param), label, name);
                        }
                    };
                    match params.first().and_then(|param| band(*param)) {
                        Some(band) => {
                            let label = trf!("Bande {}", "Band {}"; band + 1);
                            let title = trf!("{title}, bande {}", "{title}, band {}"; band + 1);
                            ui.menu_button(label, |ui| own(ui, &title));
                        }
                        None => own(ui, title),
                    }
                }
            })
            .response
            .on_disabled_hover_text(tr!(
                "Activez d'abord cet effet, avec le bouton FX",
                "Turn this effect on first, with the FX button"
            ));
        });
    }
    let slots: Vec<PluginSlot> = project.strip_plugins(strip).cloned().collect();
    for slot in &slots {
        ui.menu_button(&slot.name, |ui| {
            if let Some(parameter) = parameters(ui, slot, plugins) {
                chosen = Some(Shown {
                    key: Key::Plugin(slot.id, parameter.id),
                    name: parameter.name,
                    scale: Scale {
                        min: parameter.min as f32,
                        max: parameter.max as f32,
                        progress: Progress::Linear,
                        stepped: parameter.stepped,
                    },
                    rest: parameter.value as f32,
                });
                ui.close();
            }
        });
    }
    if let Some(shown) = chosen {
        curves.insert(strip, shown);
    }
}

fn band(param: EffectParam) -> Option<u8> {
    match param {
        EffectParam::Band(band, _) => Some(band),
        _ => None,
    }
}

/// Réglages d'un plugin, ou à défaut ceux qui ont déjà une courbe.
fn parameters(ui: &mut Ui, slot: &PluginSlot, plugins: &Plugins) -> Option<Parameter> {
    let mut chosen = None;
    let count = plugins.parameter_count(slot.id);
    if count == 0 {
        for curve in &slot.automation {
            if ui.button(format!("{} *", curve.name)).clicked() {
                chosen = Some(Parameter {
                    id: curve.id,
                    name: curve.name.clone(),
                    module: String::new(),
                    min: curve.min.into(),
                    max: curve.max.into(),
                    default: curve.min.into(),
                    value: curve.min.into(),
                    text: String::new(),
                    stepped: curve.stepped,
                    read_only: false,
                });
            }
        }
        if slot.automation.is_empty() {
            ui.weak(tr!(
                "Ce plugin n'a aucun réglage à montrer.",
                "This plugin has no settings to show."
            ));
        }
        return chosen;
    }
    // Un plugin peut avoir des milliers de réglages.
    ui.set_min_width(180.0);
    ScrollArea::vertical()
        .max_height(400.0)
        .show_rows(ui, MENU_ROW_HEIGHT, count, |ui, rows| {
            for index in rows {
                let Some(parameter) = plugins.parameter(slot.id, index) else {
                    ui.weak(tr!("(réglage caché)", "(hidden setting)"));
                    continue;
                };
                let known = slot.automation.iter().any(|curve| curve.id == parameter.id);
                let label = format!("{}{}", parameter.name, if known { " *" } else { "" });
                let usable = !parameter.read_only && parameter.min < parameter.max;
                let button = eframe::egui::Button::new(label);
                if ui.add_enabled(usable, button).clicked() {
                    chosen = Some(parameter);
                }
            }
        });
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(time: f64, value: f32) -> Point {
        Point { time, value }
    }

    #[test]
    fn a_curve_reads_the_same_here_and_in_the_engine() {
        let target = Target::Effect(EffectParam::Band(1, BandParam::Frequency));
        let points = [point(1.0, 100.0), point(3.0, 400.0)];
        for (time, value) in [(0.0, 100.0), (2.0, 200.0), (9.0, 400.0)] {
            let read = target.scale().at(&points, time).unwrap();
            assert!((read - value).abs() < 0.01, "{read}");
        }
        let scale = target.scale();
        for height in [0.0, 0.3, 1.0] {
            assert!((scale.height(scale.value(height)) - height).abs() < 1.0e-4);
        }
        assert_eq!(Target::Pan.scale().at(&[], 0.0), None);
        // De même pour les trois façons dont progressent les réglages d'un son.
        for param in sound::Param::all() {
            let (spec, scale) = (param.spec(), Target::Sound(param).scale());
            let points = [point(0.0, spec.min), point(4.0, spec.max)];
            for quarter in 0..=4 {
                let course = quarter as f32 / 4.0;
                let read = scale.at(&points, f64::from(quarter)).unwrap();
                let close = (scale.max - scale.min) * 1.0e-4;
                assert!((read - spec.value(course)).abs() <= close, "{param:?}");
                assert!((scale.height(read) - course).abs() < 1.0e-3, "{param:?}");
            }
        }
    }

    #[test]
    fn curves_of_older_projects_find_their_band() {
        for (saved, param) in [
            ("\"MidGain\"", EffectParam::Band(3, BandParam::Gain)),
            ("\"LowCut\"", EffectParam::Band(0, BandParam::Frequency)),
            ("\"Drive\"", EffectParam::Drive),
        ] {
            let json = format!("{{\"Effect\":{saved}}}");
            let read: Target = serde_json::from_str(&json).unwrap();
            assert_eq!(read, Target::Effect(param));
        }
        let cutoff = Target::Sound(sound::Param::Filter(1, sound::FilterParam::Cutoff));
        let saved = serde_json::to_string(&cutoff).unwrap();
        assert_eq!(saved, r#"{"Sound":"filter2.cutoff"}"#);
        assert_eq!(serde_json::from_str::<Target>(&saved).unwrap(), cutoff);
        for param in EffectParam::all() {
            let saved = serde_json::to_string(&Target::Effect(param)).unwrap();
            assert_eq!(
                serde_json::from_str::<Target>(&saved).unwrap(),
                Target::Effect(param)
            );
        }
    }

    #[test]
    fn curves_read_from_a_file_are_made_safe() {
        let curve = |target, points: &[Point]| Automation {
            target,
            points: points.to_vec(),
        };
        let mut curves = vec![
            curve(
                Target::Volume,
                &[point(2.0, 90.0), point(-1.0, 0.0), point(1.0, f32::NAN)],
            ),
            curve(Target::Volume, &[point(0.0, 0.0)]),
            curve(Target::Send(2), &[point(0.0, 0.0)]),
            curve(Target::Pan, &[]),
            curve(Target::Send(1), &[point(0.0, 0.0)]),
        ];
        sanitize(&mut curves, 2, 1_000.0);
        assert_eq!(curves.len(), 2);
        assert_eq!(
            curves[0].points,
            [point(0.0, 0.0), point(2.0, GAIN_CEILING_DB)]
        );
        remove_bus(&mut curves, 0);
        assert_eq!(curves[1].target, Target::Send(0));
        remove_bus(&mut curves, 0);
        assert_eq!(curves.len(), 1);
    }
}
