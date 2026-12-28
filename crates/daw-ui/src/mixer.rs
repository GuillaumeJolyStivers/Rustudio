//! Bus et réglages d'une tranche : effets, sortie et départs.

use daw_core::effects::{
    ATTACK_RANGE, CompressorSettings, DECAY_RANGE, DRIVE_RANGE, EQ_GAIN_RANGE, EchoSettings,
    EchoTime, EffectParam, EqSettings, FEEDBACK_RANGE, FREQUENCY_RANGE, GATE_RANGE_RANGE,
    GATE_THRESHOLD_RANGE, GateSettings, HOLD_RANGE, MAKEUP_RANGE, MIX_RANGE, OUTPUT_RANGE,
    PreDelay, Q_RANGE, RATIO_RANGE, RELEASE_RANGE, Reduction, ReverbSettings, SaturationSettings,
    THRESHOLD_RANGE, TONE_RANGE,
};
use daw_core::{CEILING_RANGE, LimiterSettings, MAX_BUSES, Strip};
use eframe::egui::{
    Button, Checkbox, Color32, ComboBox, Context, DragValue, Grid, Id, Rect, Response, Sense,
    Shape, Slider, Stroke, Ui, Window, pos2, vec2,
};

use crate::automation::{self, Automation, Target, effect_name};
use crate::peak_meter::PeakMeter;
use crate::plugins::Plugins;
use crate::project::{GAIN_FLOOR_DB, Project};
use crate::strip::{self, DRIVEN, Panel, gain_slider};

const BUS_WIDTH: f32 = 230.0;
const CURVE_HEIGHT: f32 = 110.0;
const CURVE_POINTS: usize = 160;
/// Demi-hauteur de la courbe.
const CURVE_DB: f32 = 20.0;
const REDUCTION_COLOR: Color32 = Color32::from_rgb(230, 150, 60);
/// Plus forte réduction affichée.
const REDUCTION_DB: f32 = 24.0;

/// Rangée des bus, au-dessus du volume général.
pub fn show_buses(ui: &mut Ui, project: &mut Project, meters: &[PeakMeter], panel: &mut Panel) {
    let mut removed = None;
    ui.horizontal_wrapped(|ui| {
        for (index, meter) in meters.iter().enumerate().take(project.buses.len()) {
            ui.push_id(("bus", index), |ui| {
                ui.group(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(BUS_WIDTH);
                        if show_bus(ui, project, index, meter, panel) {
                            removed = Some(index);
                        }
                    });
                });
            });
        }
    });
    if let Some(index) = removed {
        project.remove_bus(index);
        // Les rangs ont changé.
        panel.curves.clear();
        *panel.editing = None;
    }
}

/// Renvoie vrai si la suppression du bus est demandée.
fn show_bus(
    ui: &mut Ui,
    project: &mut Project,
    index: usize,
    meter: &PeakMeter,
    panel: &mut Panel,
) -> bool {
    let mut remove = false;
    let strip = Strip::Bus(index);
    let bus = &mut project.buses[index];
    let driven = |target| automation::driven(&bus.automation, target, panel.playhead);
    let (driven_gain, driven_pan) = (driven(Target::Volume), driven(Target::Pan));
    ui.horizontal(|ui| {
        let name_width = ui.available_width() - 96.0;
        ui.scope(|ui| {
            ui.set_width(name_width);
            strip::name(ui, &mut bus.name, "");
        });
        let active = strip::has_effects(&bus.effects, &bus.plugins);
        strip::effects_button(ui, active, strip, panel.editing);
        strip::mute_button(ui, &mut bus.muted);
        remove = ui
            .small_button("×")
            .on_hover_text("Supprimer le bus ; ses pistes reviennent au mixage général")
            .clicked();
    });
    ui.spacing_mut().slider_width = 118.0;
    ui.horizontal(|ui| {
        ui.weak("Vol");
        strip::volume(ui, &mut bus.gain_db, driven_gain);
    });
    ui.horizontal(|ui| {
        ui.weak("Pan");
        // La place d'un bouton à droite.
        ui.spacing_mut().slider_width = 92.0;
        strip::pan_slider(ui, &mut project.buses[index].pan, driven_pan);
        automation::button(ui, project, strip, panel.plugins, panel.curves);
    });
    meter.show_compact(ui);
    remove
}

/// Fenêtre de la tranche choisie. `enabled` : faux pendant une prise, où changer la
/// latence interromprait la lecture.
pub fn show_window(
    ctx: &Context,
    project: &mut Project,
    plugins: &mut Plugins,
    editing: &mut Option<Strip>,
    reductions: impl Fn(Strip) -> Reduction,
    sample_rate: u32,
    enabled: bool,
) {
    let Some(strip) = *editing else {
        return;
    };
    let Some(name) = project.strip_name(strip).map(str::to_owned) else {
        // Annuler a pu faire disparaître la tranche.
        *editing = None;
        return;
    };
    let mut open = true;
    Window::new(format!("Effets : {name}"))
        .id(Id::unique("effects"))
        .open(&mut open)
        .resizable(false)
        // Quatre départs dépassent une petite fenêtre.
        .vscroll(true)
        .default_height(700.0)
        .max_height((ctx.content_rect().height() - 60.0).max(200.0))
        .default_pos(pos2(420.0, 90.0))
        .show(ctx, |ui| {
            if !enabled {
                ui.disable();
            }
            ui.set_width(380.0);
            ui.spacing_mut().slider_width = 200.0;
            let next_id = project.next_plugin_id();
            let drivers = project.possible_drivers(strip);
            let reduction = reductions(strip);
            let (effects, chain, curves) = match strip {
                Strip::Track(index) => {
                    let track = &mut project.tracks[index];
                    (&mut track.effects, &mut track.plugins, &track.automation)
                }
                Strip::Bus(index) => {
                    let bus = &mut project.buses[index];
                    (&mut bus.effects, &mut bus.plugins, &bus.automation)
                }
                Strip::Master => {
                    let master = &mut project.master;
                    (&mut master.effects, &mut master.plugins, &master.automation)
                }
            };
            plugins.chain(ui, chain, next_id);
            ui.separator();
            gate(ui, &mut effects.gate, curves, reduction.gate);
            ui.separator();
            equalizer(ui, &mut effects.eq, curves, sample_rate);
            ui.separator();
            let settings = &mut effects.compressor;
            compressor(ui, settings, curves, reduction.compressor, &drivers);
            ui.separator();
            saturation(ui, &mut effects.saturation, curves);
            ui.separator();
            echo(ui, &mut effects.echo, curves);
            ui.separator();
            reverb(ui, &mut effects.reverb, curves);
            if let Strip::Track(index) = strip {
                ui.separator();
                routing(ui, project, index);
            }
        });
    if !open {
        *editing = None;
    }
}

/// Curseur bloqué si une courbe le conduit.
fn effect_slider(
    ui: &mut Ui,
    curves: &[Automation],
    param: EffectParam,
    slider: Slider,
) -> Response {
    ui.label(effect_name(param));
    let target = Target::Effect(param);
    let driven = curves.iter().any(|curve| curve.target == target);
    ui.add_enabled(!driven, slider)
        .on_disabled_hover_text(DRIVEN)
}

fn milliseconds(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> Slider<'_> {
    Slider::new(value, range)
        .logarithmic(true)
        .max_decimals(1)
        .suffix(" ms")
}

fn level(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> Slider<'_> {
    Slider::new(value, range).fixed_decimals(1).suffix(" dB")
}

fn gate(ui: &mut Ui, settings: &mut GateSettings, curves: &[Automation], reduction: f32) {
    ui.checkbox(&mut settings.enabled, "Porte de bruit")
        .on_hover_text("Coupe le souffle et les bruits entre les notes");
    if !settings.enabled {
        return;
    }
    let closed = f64::from(*GATE_RANGE_RANGE.start());
    // L'unité est dans le texte : « silence » n'en a pas.
    let range = Slider::new(&mut settings.range_db, GATE_RANGE_RANGE);
    let range = range.custom_formatter(move |db, _| {
        if db <= closed {
            "silence".to_owned()
        } else {
            format!("{db:.1} dB")
        }
    });
    Grid::new("gate").num_columns(2).show(ui, |ui| {
        for (param, slider) in [
            (
                EffectParam::GateThreshold,
                level(&mut settings.threshold_db, GATE_THRESHOLD_RANGE),
            ),
            (EffectParam::GateRange, range),
            (
                EffectParam::GateHold,
                milliseconds(&mut settings.hold_ms, HOLD_RANGE),
            ),
            (
                EffectParam::GateRelease,
                milliseconds(&mut settings.release_ms, RELEASE_RANGE),
            ),
        ] {
            effect_slider(ui, curves, param, slider);
            ui.end_row();
        }
        reduction_row(ui, reduction);
    });
}

fn saturation(ui: &mut Ui, settings: &mut SaturationSettings, curves: &[Automation]) {
    ui.checkbox(&mut settings.enabled, "Saturation")
        .on_hover_text("Arrondit les crêtes et ajoute des harmoniques");
    if !settings.enabled {
        return;
    }
    Grid::new("saturation").num_columns(2).show(ui, |ui| {
        for (param, slider) in [
            (
                EffectParam::Drive,
                level(&mut settings.drive_db, DRIVE_RANGE),
            ),
            (
                EffectParam::SaturationOutput,
                level(&mut settings.output_db, OUTPUT_RANGE),
            ),
            (
                EffectParam::SaturationMix,
                percent(&mut settings.mix, MIX_RANGE),
            ),
        ] {
            effect_slider(ui, curves, param, slider);
            ui.end_row();
        }
    });
}

/// Ce qu'un effet retire en ce moment.
fn reduction_row(ui: &mut Ui, reduction: f32) {
    ui.label("Réduction");
    ui.horizontal(|ui| {
        let (bar, _) = ui.allocate_exact_size(vec2(200.0, 8.0), Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(bar, 2, ui.visuals().extreme_bg_color);
        let filled = bar.width() * (reduction / REDUCTION_DB).clamp(0.0, 1.0);
        let filled = Rect::from_min_size(bar.min, vec2(filled, bar.height()));
        painter.rect_filled(filled, 2, REDUCTION_COLOR);
        // Une porte fermée retire tout.
        let shown = reduction.min(99.9);
        ui.monospace(format!("{shown:4.1} dB"));
    });
    ui.end_row();
}

fn equalizer(ui: &mut Ui, eq: &mut EqSettings, curves: &[Automation], sample_rate: u32) {
    ui.checkbox(&mut eq.enabled, "Égaliseur");
    // Éteint, un effet se replie : la fenêtre reste courte.
    if !eq.enabled {
        return;
    }
    curve(ui, eq, sample_rate);
    let default = EqSettings::default();
    Grid::new("eq").num_columns(2).show(ui, |ui| {
        for (param, value, reset, slider) in [
            (
                EffectParam::LowCut,
                &mut eq.low_cut_hz,
                default.low_cut_hz,
                low_cut as fn(&mut f32) -> Slider<'_>,
            ),
            (
                EffectParam::LowFrequency,
                &mut eq.low_hz,
                default.low_hz,
                frequency,
            ),
            (
                EffectParam::LowGain,
                &mut eq.low_db,
                default.low_db,
                decibels,
            ),
            (
                EffectParam::MidFrequency,
                &mut eq.mid_hz,
                default.mid_hz,
                frequency,
            ),
            (
                EffectParam::MidGain,
                &mut eq.mid_db,
                default.mid_db,
                decibels,
            ),
            (EffectParam::MidQ, &mut eq.mid_q, default.mid_q, sharpness),
            (
                EffectParam::HighFrequency,
                &mut eq.high_hz,
                default.high_hz,
                frequency,
            ),
            (
                EffectParam::HighGain,
                &mut eq.high_db,
                default.high_db,
                decibels,
            ),
        ] {
            if effect_slider(ui, curves, param, slider(value)).double_clicked() {
                *value = reset;
            }
            ui.end_row();
        }
    });
}

fn sharpness(value: &mut f32) -> Slider<'_> {
    Slider::new(value, Q_RANGE)
        .logarithmic(true)
        .fixed_decimals(2)
}

fn frequency(value: &mut f32) -> Slider<'_> {
    Slider::new(value, FREQUENCY_RANGE)
        .logarithmic(true)
        .fixed_decimals(0)
        .suffix(" Hz")
}

fn low_cut(value: &mut f32) -> Slider<'_> {
    let lowest = f64::from(*FREQUENCY_RANGE.start());
    // Plus haut, il ne resterait rien.
    Slider::new(value, *FREQUENCY_RANGE.start()..=2_000.0)
        .logarithmic(true)
        .custom_formatter(move |hz, _| {
            if hz <= lowest {
                "coupé".to_owned()
            } else {
                format!("{hz:.0} Hz")
            }
        })
}

fn decibels(value: &mut f32) -> Slider<'_> {
    Slider::new(value, EQ_GAIN_RANGE)
        .fixed_decimals(1)
        .suffix(" dB")
}

fn curve(ui: &mut Ui, eq: &EqSettings, sample_rate: u32) {
    let (rect, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), CURVE_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3, ui.visuals().extreme_bg_color);
    let (low, high) = (FREQUENCY_RANGE.start().ln(), FREQUENCY_RANGE.end().ln());
    let x = |hz: f32| rect.left() + rect.width() * (hz.ln() - low) / (high - low);
    let y = |db: f32| rect.center().y - rect.height() / 2.0 * db / CURVE_DB;
    let grid = Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.35));
    for hz in [100.0, 1_000.0, 10_000.0] {
        painter.vline(x(hz), rect.y_range(), grid);
    }
    for db in [-12.0, 0.0, 12.0] {
        painter.hline(rect.x_range(), y(db), grid);
    }
    let color = ui.visuals().selection.stroke.color;
    let nyquist = sample_rate as f32 / 2.0;
    let points = (0..=CURVE_POINTS)
        .map(|index| (low + (high - low) * index as f32 / CURVE_POINTS as f32).exp())
        .take_while(|hz| *hz < nyquist)
        .map(|hz| pos2(x(hz), y(eq.response_db(hz, sample_rate))))
        .collect();
    painter.add(Shape::line(points, Stroke::new(2.0, color)));
}

fn compressor(
    ui: &mut Ui,
    settings: &mut CompressorSettings,
    curves: &[Automation],
    reduction: f32,
    drivers: &[(usize, String)],
) {
    ui.checkbox(&mut settings.enabled, "Compresseur");
    if !settings.enabled {
        return;
    }
    Grid::new("compressor").num_columns(2).show(ui, |ui| {
        ui.label("Piloté par");
        let own = "Son propre son";
        let chosen = drivers
            .iter()
            .find(|(index, _)| settings.key == Some(*index));
        ComboBox::from_id_salt("driver")
            .selected_text(chosen.map_or(own, |(_, name)| name))
            .width(200.0)
            .truncate()
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut settings.key, None, own);
                for (index, name) in drivers {
                    // Deux pistes peuvent porter le même nom.
                    ui.push_id(index, |ui| {
                        ui.selectable_value(&mut settings.key, Some(*index), name);
                    });
                }
            })
            .response
            .on_hover_text(
                "Une basse qui suit la grosse caisse recule à chaque coup. Le pilote compte \
                 après ses effets et avant son volume : même muet, il agit.",
            );
        ui.end_row();
        effect_slider(
            ui,
            curves,
            EffectParam::Threshold,
            Slider::new(&mut settings.threshold_db, THRESHOLD_RANGE)
                .fixed_decimals(1)
                .suffix(" dB"),
        );
        ui.end_row();
        effect_slider(
            ui,
            curves,
            EffectParam::Ratio,
            Slider::new(&mut settings.ratio, RATIO_RANGE)
                .logarithmic(true)
                .fixed_decimals(1)
                .suffix(":1"),
        );
        ui.end_row();
        for (param, value, range) in [
            (EffectParam::Attack, &mut settings.attack_ms, ATTACK_RANGE),
            (
                EffectParam::Release,
                &mut settings.release_ms,
                RELEASE_RANGE,
            ),
        ] {
            effect_slider(ui, curves, param, milliseconds(value, range));
            ui.end_row();
        }
        effect_slider(
            ui,
            curves,
            EffectParam::Makeup,
            Slider::new(&mut settings.makeup_db, MAKEUP_RANGE)
                .fixed_decimals(1)
                .suffix(" dB"),
        );
        ui.end_row();
        reduction_row(ui, reduction);
    });
    let ahead = Checkbox::new(&mut settings.lookahead, "Anticiper les attaques");
    ui.add_enabled(settings.key.is_none(), ahead)
        .on_disabled_hover_text("Sans effet quand une autre piste pilote le compresseur")
        .on_hover_text(
            "Réagit 5 ms à l'avance. Toutes les pistes restent alignées : seule la \
             lecture part un peu plus tard.",
        );
}

fn percent(value: &mut f32, range: std::ops::RangeInclusive<f32>) -> Slider<'_> {
    Slider::new(value, range)
        .custom_formatter(|value, _| format!("{:.0} %", value * 100.0))
        .custom_parser(|text| {
            let number = text.trim().trim_end_matches('%').trim().replace(',', ".");
            number.parse::<f64>().ok().map(|value| value / 100.0)
        })
}

fn tone(value: &mut f32) -> Slider<'_> {
    let highest = f64::from(*TONE_RANGE.end());
    Slider::new(value, TONE_RANGE)
        .logarithmic(true)
        .custom_formatter(move |hz, _| {
            if hz >= highest {
                "coupé".to_owned()
            } else {
                format!("{hz:.0} Hz")
            }
        })
}

fn echo_time(time: EchoTime) -> &'static str {
    match time {
        EchoTime::Sixteenth => "Double croche",
        EchoTime::EighthTriplet => "Croche de triolet",
        EchoTime::Eighth => "Croche",
        EchoTime::DottedEighth => "Croche pointée",
        EchoTime::Quarter => "Noire",
        EchoTime::DottedQuarter => "Noire pointée",
        EchoTime::Half => "Blanche",
    }
}

fn echo(ui: &mut Ui, settings: &mut EchoSettings, curves: &[Automation]) {
    ui.checkbox(&mut settings.enabled, "Écho");
    if !settings.enabled {
        return;
    }
    Grid::new("echo").num_columns(2).show(ui, |ui| {
        ui.label("Intervalle");
        ComboBox::from_id_salt("echo time")
            .selected_text(echo_time(settings.time))
            .show_ui(ui, |ui| {
                for time in EchoTime::ALL {
                    ui.selectable_value(&mut settings.time, time, echo_time(time));
                }
            });
        ui.end_row();
        for (param, slider) in [
            (
                EffectParam::EchoFeedback,
                percent(&mut settings.feedback, FEEDBACK_RANGE),
            ),
            (EffectParam::EchoTone, tone(&mut settings.tone_hz)),
            (EffectParam::EchoMix, percent(&mut settings.mix, MIX_RANGE)),
        ] {
            effect_slider(ui, curves, param, slider);
            ui.end_row();
        }
    });
    ui.checkbox(&mut settings.ping_pong, "Alterner gauche et droite");
}

fn pre_delay(delay: PreDelay) -> &'static str {
    match delay {
        PreDelay::None => "Aucune",
        PreDelay::SixtyFourth => "1/64",
        PreDelay::ThirtySecond => "1/32",
        PreDelay::Sixteenth => "1/16",
    }
}

fn reverb(ui: &mut Ui, settings: &mut ReverbSettings, curves: &[Automation]) {
    ui.checkbox(&mut settings.enabled, "Réverbération");
    if !settings.enabled {
        return;
    }
    Grid::new("reverb").num_columns(2).show(ui, |ui| {
        let decay = Slider::new(&mut settings.decay_s, DECAY_RANGE)
            .logarithmic(true)
            .fixed_decimals(1)
            .suffix(" s");
        effect_slider(ui, curves, EffectParam::ReverbDecay, decay);
        ui.end_row();
        ui.label("Attente")
            .on_hover_text("Avant la réverbération, en fraction de ronde : détache le son direct");
        ComboBox::from_id_salt("pre delay")
            .selected_text(pre_delay(settings.pre_delay))
            .show_ui(ui, |ui| {
                for delay in PreDelay::ALL {
                    ui.selectable_value(&mut settings.pre_delay, delay, pre_delay(delay));
                }
            });
        ui.end_row();
        for (param, slider) in [
            (EffectParam::ReverbTone, tone(&mut settings.tone_hz)),
            (
                EffectParam::ReverbMix,
                percent(&mut settings.mix, MIX_RANGE),
            ),
        ] {
            effect_slider(ui, curves, param, slider);
            ui.end_row();
        }
    });
}

/// Effets et courbes du mixage général.
pub fn master_buttons(ui: &mut Ui, project: &mut Project, panel: &mut Panel) {
    let master = &project.master;
    let active = strip::has_effects(&master.effects, &master.plugins);
    strip::effects_button(ui, active, Strip::Master, panel.editing);
    automation::button(ui, project, Strip::Master, panel.plugins, panel.curves);
}

/// Limiteur du mixage général. `reduction` : ce qu'il retire en ce moment, en dB.
pub fn limiter(ui: &mut Ui, settings: &mut LimiterSettings, reduction: f32) {
    ui.checkbox(&mut settings.enabled, "Limiteur")
        .on_hover_text(
            "Empêche la sortie et l'export de saturer. Un son sous le plafond n'est pas modifié.",
        );
    if !settings.enabled {
        return;
    }
    let ceiling = DragValue::new(&mut settings.ceiling_db)
        .range(CEILING_RANGE)
        .speed(0.05)
        .fixed_decimals(1)
        .suffix(" dB");
    ui.add(ceiling)
        .on_hover_text("Plafond : aucun son ne le dépasse");
    if reduction >= 0.1 {
        ui.colored_label(REDUCTION_COLOR, format!("-{reduction:.1} dB"));
    }
}

fn routing(ui: &mut Ui, project: &mut Project, index: usize) {
    if project.buses.is_empty() {
        ui.horizontal(|ui| {
            ui.weak("Sortie : mixage général");
            if ui.button("Créer un bus").clicked() {
                project.add_bus();
            }
        });
        return;
    }
    let track = &mut project.tracks[index];
    let name = |output: Option<usize>| {
        output
            .and_then(|bus| project.buses.get(bus))
            .map_or("Mixage général", |bus| bus.name.as_str())
    };
    Grid::new("routing").num_columns(2).show(ui, |ui| {
        ui.label("Sortie");
        ComboBox::from_id_salt("output")
            .selected_text(name(track.output))
            .show_ui(ui, |ui| {
                for output in std::iter::once(None).chain((0..project.buses.len()).map(Some)) {
                    ui.selectable_value(&mut track.output, output, name(output));
                }
            });
        ui.end_row();
        for (bus, content) in project.buses.iter().enumerate() {
            ui.label(format!("Départ {}", content.name));
            let mut level = track.send_db(bus);
            let target = Target::Send(bus);
            let driven = track.automation.iter().any(|curve| curve.target == target);
            ui.add_enabled_ui(!driven, |ui| {
                if gain_slider(ui, &mut level) {
                    level = GAIN_FLOOR_DB;
                }
            });
            track.set_send(bus, level);
            ui.end_row();
        }
    });
}

/// Bouton de création, désactivé quand tous les bus existent.
pub fn add_bus_button(ui: &mut Ui, project: &mut Project) {
    let button = Button::new("Nouveau bus");
    if ui
        .add_enabled(project.buses.len() < MAX_BUSES, button)
        .on_hover_text("Regroupe des pistes, ou reçoit leurs départs")
        .clicked()
    {
        project.add_bus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;
    use eframe::egui::{Pos2, RawInput};

    #[test]
    fn the_window_changes_nothing_by_itself_and_closes_with_its_strip() {
        let mut project = project(vec![vec![]]);
        project.add_bus();
        let effects = &mut project.tracks[0].effects;
        effects.eq.low_cut_hz = 80.0;
        effects.eq.enabled = true;
        effects.compressor.enabled = true;
        effects.echo.enabled = true;
        effects.reverb.enabled = true;
        effects.gate.enabled = true;
        effects.saturation.enabled = true;
        project.master.effects = project.tracks[0].effects;
        project.master.effects.compressor.key = Some(0);
        let before = project.clone();
        let ctx = Context::default();
        let mut plugins = Plugins::new(&ctx);
        let mut frame = |project: &mut Project, editing: &mut Option<Strip>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 800.0))),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                show_window(
                    ui.ctx(),
                    project,
                    &mut plugins,
                    editing,
                    |_| Reduction {
                        gate: 200.0,
                        compressor: 3.0,
                    },
                    48_000,
                    true,
                );
            })
            .drop_without_applying_deltas();
        };
        for strip in [Strip::Track(0), Strip::Bus(0), Strip::Master] {
            let mut editing = Some(strip);
            for _ in 0..3 {
                frame(&mut project, &mut editing);
            }
            assert_eq!(editing, Some(strip));
        }
        assert_eq!(project, before);
        let mut editing = Some(Strip::Bus(0));
        project.remove_bus(0);
        frame(&mut project, &mut editing);
        assert_eq!(editing, None);
    }
}
