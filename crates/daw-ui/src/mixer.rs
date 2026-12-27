//! Bus et réglages d'une tranche : effets, sortie et départs.

use daw_core::effects::{
    ATTACK_RANGE, CompressorSettings, EQ_GAIN_RANGE, EqSettings, FREQUENCY_RANGE, MAKEUP_RANGE,
    Q_RANGE, RATIO_RANGE, RELEASE_RANGE, THRESHOLD_RANGE,
};
use daw_core::{MAX_BUSES, Strip};
use eframe::egui::{
    Button, Color32, ComboBox, Context, Grid, Id, Rect, Sense, Shape, Slider, Stroke, Ui, Window,
    pos2, vec2,
};

use crate::peak_meter::PeakMeter;
use crate::plugins::Plugins;
use crate::project::{Bus, GAIN_FLOOR_DB, Project};
use crate::strip::{self, gain_slider};

const BUS_WIDTH: f32 = 230.0;
const CURVE_HEIGHT: f32 = 110.0;
const CURVE_POINTS: usize = 160;
/// Demi-hauteur de la courbe.
const CURVE_DB: f32 = 20.0;
const REDUCTION_COLOR: Color32 = Color32::from_rgb(230, 150, 60);
/// Plus forte réduction affichée.
const REDUCTION_DB: f32 = 24.0;

/// Rangée des bus, au-dessus du volume général.
pub fn show_buses(
    ui: &mut Ui,
    project: &mut Project,
    meters: &[PeakMeter],
    editing: &mut Option<Strip>,
) {
    let mut removed = None;
    ui.horizontal_wrapped(|ui| {
        for (index, (bus, meter)) in project.buses.iter_mut().zip(meters).enumerate() {
            ui.push_id(("bus", index), |ui| {
                ui.group(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(BUS_WIDTH);
                        if show_bus(ui, bus, meter, Strip::Bus(index), editing) {
                            removed = Some(index);
                        }
                    });
                });
            });
        }
    });
    if let Some(index) = removed {
        project.remove_bus(index);
        *editing = None;
    }
}

/// Renvoie vrai si la suppression du bus est demandée.
fn show_bus(
    ui: &mut Ui,
    bus: &mut Bus,
    meter: &PeakMeter,
    strip: Strip,
    editing: &mut Option<Strip>,
) -> bool {
    let mut remove = false;
    ui.horizontal(|ui| {
        let name_width = ui.available_width() - 96.0;
        ui.scope(|ui| {
            ui.set_width(name_width);
            strip::name(ui, &mut bus.name);
        });
        let active = strip::has_effects(&bus.effects, &bus.plugins);
        strip::effects_button(ui, active, strip, editing);
        strip::mute_button(ui, &mut bus.muted);
        remove = ui
            .small_button("×")
            .on_hover_text("Supprimer le bus ; ses pistes reviennent au mixage général")
            .clicked();
    });
    ui.spacing_mut().slider_width = 118.0;
    ui.horizontal(|ui| {
        ui.weak("Vol");
        strip::volume(ui, &mut bus.gain_db);
    });
    ui.horizontal(|ui| {
        ui.weak("Pan");
        strip::pan_slider(ui, &mut bus.pan);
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
    reductions: impl Fn(Strip) -> f32,
    sample_rate: u32,
    enabled: bool,
) {
    let Some(strip) = *editing else {
        return;
    };
    let name = match strip {
        Strip::Track(index) => project.tracks.get(index).map(|track| track.name.clone()),
        Strip::Bus(index) => project.buses.get(index).map(|bus| bus.name.clone()),
    };
    let Some(name) = name else {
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
            let (effects, chain) = match strip {
                Strip::Track(index) => {
                    let track = &mut project.tracks[index];
                    (&mut track.effects, &mut track.plugins)
                }
                Strip::Bus(index) => {
                    let bus = &mut project.buses[index];
                    (&mut bus.effects, &mut bus.plugins)
                }
            };
            plugins.chain(ui, chain, next_id);
            ui.separator();
            equalizer(ui, &mut effects.eq, sample_rate);
            ui.separator();
            compressor(ui, &mut effects.compressor, reductions(strip));
            if let Strip::Track(index) = strip {
                ui.separator();
                routing(ui, project, index);
            }
        });
    if !open {
        *editing = None;
    }
}

fn equalizer(ui: &mut Ui, eq: &mut EqSettings, sample_rate: u32) {
    ui.checkbox(&mut eq.enabled, "Égaliseur");
    curve(ui, eq, sample_rate);
    let default = EqSettings::default();
    Grid::new("eq").num_columns(2).show(ui, |ui| {
        for (label, value, reset, slider) in [
            (
                "Coupe-bas",
                &mut eq.low_cut_hz,
                default.low_cut_hz,
                low_cut as fn(&mut f32) -> Slider<'_>,
            ),
            ("Grave", &mut eq.low_hz, default.low_hz, frequency),
            ("Gain grave", &mut eq.low_db, default.low_db, decibels),
            ("Médium", &mut eq.mid_hz, default.mid_hz, frequency),
            ("Gain médium", &mut eq.mid_db, default.mid_db, decibels),
            ("Finesse (Q)", &mut eq.mid_q, default.mid_q, sharpness),
            ("Aigu", &mut eq.high_hz, default.high_hz, frequency),
            ("Gain aigu", &mut eq.high_db, default.high_db, decibels),
        ] {
            ui.label(label);
            if ui.add(slider(value)).double_clicked() {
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
    let color = if eq.enabled {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().weak_text_color()
    };
    let nyquist = sample_rate as f32 / 2.0;
    let points = (0..=CURVE_POINTS)
        .map(|index| (low + (high - low) * index as f32 / CURVE_POINTS as f32).exp())
        .take_while(|hz| *hz < nyquist)
        .map(|hz| pos2(x(hz), y(eq.response_db(hz, sample_rate))))
        .collect();
    painter.add(Shape::line(points, Stroke::new(2.0, color)));
}

fn compressor(ui: &mut Ui, settings: &mut CompressorSettings, reduction: f32) {
    ui.checkbox(&mut settings.enabled, "Compresseur");
    Grid::new("compressor").num_columns(2).show(ui, |ui| {
        ui.label("Seuil");
        ui.add(
            Slider::new(&mut settings.threshold_db, THRESHOLD_RANGE)
                .fixed_decimals(1)
                .suffix(" dB"),
        );
        ui.end_row();
        ui.label("Rapport");
        ui.add(
            Slider::new(&mut settings.ratio, RATIO_RANGE)
                .logarithmic(true)
                .fixed_decimals(1)
                .suffix(":1"),
        );
        ui.end_row();
        for (label, value, range) in [
            ("Attaque", &mut settings.attack_ms, ATTACK_RANGE),
            ("Relâchement", &mut settings.release_ms, RELEASE_RANGE),
        ] {
            ui.label(label);
            ui.add(
                Slider::new(value, range)
                    .logarithmic(true)
                    .max_decimals(1)
                    .suffix(" ms"),
            );
            ui.end_row();
        }
        ui.label("Gain de sortie");
        ui.add(
            Slider::new(&mut settings.makeup_db, MAKEUP_RANGE)
                .fixed_decimals(1)
                .suffix(" dB"),
        );
        ui.end_row();
        ui.label("Réduction");
        ui.horizontal(|ui| {
            let (bar, _) = ui.allocate_exact_size(vec2(200.0, 8.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(bar, 2, ui.visuals().extreme_bg_color);
            let filled = bar.width() * (reduction / REDUCTION_DB).clamp(0.0, 1.0);
            let filled = Rect::from_min_size(bar.min, vec2(filled, bar.height()));
            painter.rect_filled(filled, 2, REDUCTION_COLOR);
            ui.monospace(format!("{reduction:4.1} dB"));
        });
        ui.end_row();
    });
    ui.checkbox(&mut settings.lookahead, "Anticiper les attaques")
        .on_hover_text(
            "Réagit 5 ms à l'avance. Toutes les pistes restent alignées : seule la \
             lecture part un peu plus tard.",
        );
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
            if gain_slider(ui, &mut level) {
                level = GAIN_FLOOR_DB;
            }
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
        project.tracks[0].effects.eq.low_cut_hz = 80.0;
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
                    |_| 3.0,
                    48_000,
                    true,
                );
            })
            .drop_without_applying_deltas();
        };
        for strip in [Strip::Track(0), Strip::Bus(0)] {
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
