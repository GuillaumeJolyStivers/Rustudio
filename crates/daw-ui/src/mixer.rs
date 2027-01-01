//! Bus et réglages d'une tranche : effets, sortie et départs.

use daw_core::effects::{EffectSettings, Reduction, Step};
use daw_core::{CEILING_RANGE, LimiterSettings, MAX_BUS_CHAIN, MAX_BUSES, Strip};
use daw_core::{tr, trf};
use eframe::egui::{
    Align, Button, ComboBox, Context, CursorIcon, DragValue, Grid, Id, Layout, Rect, Response,
    Sense, Stroke, Ui, Window, pos2, vec2,
};

use crate::automation::{self, Target};
use crate::effect_presets::EffectPresets;
use crate::effects::{self, Around, REDUCTION_COLOR};
use crate::equalizer::EqView;
use crate::links;
use crate::names::{Says, region};
use crate::peak_meter::PeakMeter;
use crate::plugins::Plugins;
use crate::project::{GAIN_FLOOR_DB, PluginSlot, Project};
use crate::strip::{self, Panel, gain_slider};

const BUS_WIDTH: f32 = 230.0;

/// Fenêtre des effets, hors projet.
pub struct EffectsView {
    pub eq: EqView,
    pub presets: EffectPresets,
}

/// Ce que le moteur dit de la tranche affichée.
#[derive(Clone, Copy)]
pub struct Live {
    pub reduction: Reduction,
    pub sample_rate: u32,
    /// Faux pendant une prise, où changer la latence interromprait la lecture.
    pub enabled: bool,
}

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
            .says(tr!(
                "Supprimer le bus ; ce qui y allait revient au mixage général",
                "Delete the bus; what went there goes back to the master"
            ))
            .clicked();
    });
    ui.spacing_mut().slider_width = 118.0;
    ui.horizontal(|ui| {
        ui.weak("Vol");
        let response = strip::volume(ui, &mut project.buses[index].gain_db, driven_gain);
        links::offer(&response, project, strip, Target::Volume);
    });
    ui.horizontal(|ui| {
        ui.weak("Pan");
        // La place d'un bouton à droite.
        ui.spacing_mut().slider_width = 92.0;
        let response = strip::pan_slider(ui, &mut project.buses[index].pan, driven_pan);
        links::offer(&response, project, strip, Target::Pan);
        automation::button(ui, project, strip, panel.plugins, panel.curves);
    });
    meter.show_compact(ui);
    remove
}

/// Fenêtre de la tranche choisie.
pub fn show_window(
    ctx: &Context,
    project: &mut Project,
    plugins: &mut Plugins,
    editing: &mut Option<Strip>,
    view: &mut EffectsView,
    live: Live,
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
    Window::new(trf!("Effets : {name}", "Effects: {name}"))
        .id(Id::unique("effects"))
        .open(&mut open)
        .resizable(false)
        // Quatre départs dépassent une petite fenêtre.
        .vscroll(true)
        .default_height(700.0)
        .max_height((ctx.content_rect().height() - 60.0).max(200.0))
        .default_pos(pos2(420.0, 90.0))
        .show(ctx, |ui| {
            if !live.enabled {
                ui.disable();
            }
            ui.set_width(400.0);
            ui.spacing_mut().slider_width = 200.0;
            let next_id = project.next_plugin_id();
            let drivers = project.possible_drivers(strip);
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
            let around = Around {
                curves,
                drivers: &drivers,
                reduction: live.reduction,
                sample_rate: live.sample_rate,
            };
            steps(ui, plugins, effects, chain, view, &around);
            ui.horizontal(|ui| {
                if plugins.add_menu(ui, chain, next_id) {
                    effects.order.add_plugin(chain.len() - 1);
                }
                let usual = Button::new(tr!("Ordre d'origine", "Original order"));
                if ui
                    .add_enabled(!effects.order.is_default(), usual)
                    .on_hover_text(tr!(
                        "Plugins d'abord, puis les effets intégrés",
                        "Plugins first, then the built-in effects"
                    ))
                    .clicked()
                {
                    effects.order = Default::default();
                }
            });
            if strip != Strip::Master {
                ui.separator();
                routing(ui, project, strip);
            }
        });
    if !open {
        *editing = None;
    }
}

/// Étapes d'une tranche, dans l'ordre où le son les traverse.
fn steps(
    ui: &mut Ui,
    plugins: &mut Plugins,
    effects: &mut EffectSettings,
    chain: &mut Vec<PluginSlot>,
    view: &mut EffectsView,
    around: &Around,
) {
    let exists =
        |step: &Step| !matches!(step, Step::Plugin(slot) if usize::from(*slot) >= chain.len());
    let shown: Vec<Step> = effects
        .order
        .steps()
        .iter()
        .copied()
        .filter(exists)
        .collect();
    let mut rows: Vec<Rect> = Vec::with_capacity(shown.len());
    let mut held = None;
    let mut moved = None;
    let mut removed = None;
    for (rank, step) in shown.iter().copied().enumerate() {
        let row = ui.push_id(step, |ui| {
            ui.horizontal(|ui| {
                let handle = grip(ui);
                if handle.dragged() || handle.drag_stopped() {
                    held = Some((rank, handle.drag_stopped()));
                }
                handle.context_menu(|ui| {
                    let up = ui.add_enabled(rank > 0, Button::new(tr!("Monter", "Move up")));
                    if up.clicked() {
                        moved = Some((step, Some(shown[rank - 1])));
                    }
                    let down = ui.add_enabled(
                        rank + 1 < shown.len(),
                        Button::new(tr!("Descendre", "Move down")),
                    );
                    if down.clicked() {
                        moved = Some((step, shown.get(rank + 2).copied()));
                    }
                });
                match step {
                    Step::Plugin(slot) => {
                        if plugins.row(ui, &mut chain[usize::from(slot)]) {
                            removed = Some(usize::from(slot));
                        }
                    }
                    Step::Effect(kind) => {
                        ui.checkbox(effects::enabled(effects, kind), effects::title(kind))
                            .on_hover_text(effects::purpose(kind));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            view.presets.menu(ui, kind, effects);
                        });
                    }
                }
            });
            // Éteint, un effet se replie : la fenêtre reste courte.
            if let Step::Effect(kind) = step
                && effects.is_enabled(kind)
            {
                effects::controls(ui, kind, effects, around, &mut view.eq);
            }
        });
        rows.push(row.response.rect);
        ui.separator();
    }
    if let Some((from, released)) = held
        && let Some(pointer) = ui.ctx().pointer_interact_pos()
    {
        // Un effet déplié est haut : la fenêtre défile avec le pointeur.
        ui.scroll_to_rect(Rect::from_center_size(pointer, vec2(1.0, 60.0)), None);
        let to = rows.iter().filter(|row| row.center().y < pointer.y).count();
        // Juste avant ou juste après elle-même, elle ne bouge pas.
        if to != from && to != from + 1 {
            let y = match rows.get(to) {
                Some(next) => next.top() - 4.0,
                None => rows.last().map_or(0.0, |last| last.bottom() + 4.0),
            };
            let line = Stroke::new(2.0, ui.visuals().selection.stroke.color);
            ui.painter().hline(ui.max_rect().x_range(), y, line);
            if released {
                moved = Some((shown[from], shown.get(to).copied()));
            }
        }
    }
    if let Some((step, next)) = moved {
        effects.order.move_before(step, next);
    }
    if let Some(slot) = removed {
        chain.remove(slot);
        effects.order.remove_plugin(slot);
    }
}

/// Poignée qui déplace une étape. Dessinée : la police n'en a pas.
fn grip(ui: &mut Ui) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(12.0, 18.0), Sense::click_and_drag());
    region(
        &response,
        tr!("Poignée pour changer l'ordre", "Handle to change the order"),
        "",
    );
    let color = ui.style().interact(&response).text_color();
    for x in [-2.5, 2.5] {
        for y in [-5.0, 0.0, 5.0] {
            let dot = rect.center() + vec2(x, y);
            ui.painter().circle_filled(dot, 1.3, color);
        }
    }
    response
        .on_hover_and_drag_cursor(CursorIcon::Grab)
        .on_hover_text(tr!(
            "Glisser pour changer l'ordre ; clic droit : monter ou descendre",
            "Drag to change the order; right-click: move up or down"
        ))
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
    ui.checkbox(&mut settings.enabled, tr!("Limiteur", "Limiter"))
        .on_hover_text(tr!(
            "Empêche la sortie et l'export de saturer. Un son sous le plafond n'est pas modifié.",
            "Keeps the output and exports from clipping. A sound below the \
             ceiling is left untouched."
        ));
    if !settings.enabled {
        return;
    }
    let ceiling = DragValue::new(&mut settings.ceiling_db)
        .range(CEILING_RANGE)
        .speed(0.05)
        .fixed_decimals(1)
        .suffix(" dB");
    ui.add(ceiling).on_hover_text(tr!(
        "Plafond : aucun son ne le dépasse",
        "Ceiling: no sound goes above it"
    ));
    ui.checkbox(&mut settings.true_peak, tr!("Crête vraie", "True peak"))
        .on_hover_text(tr!(
            "Compte aussi ce que le son atteint entre les échantillons, une fois \
             rendu par des enceintes ou un format compressé. Ajoute un tiers de \
             milliseconde de retard.",
            "Also counts what the sound reaches between samples, once played by \
             speakers or a compressed format. Adds a third of a millisecond of \
             delay."
        ));
    if reduction >= 0.1 {
        ui.colored_label(REDUCTION_COLOR, format!("-{reduction:.1} dB"));
    }
}

/// Sortie et départs d'une piste ou d'un bus.
fn routing(ui: &mut Ui, project: &mut Project, strip: Strip) {
    let own = match strip {
        Strip::Bus(index) => Some(index),
        _ => None,
    };
    if project.buses.len() <= usize::from(own.is_some()) {
        ui.horizontal(|ui| {
            ui.weak(tr!("Sortie : mixage général", "Output: master"));
            if ui.button(tr!("Créer un bus", "Create a bus")).clicked() {
                project.add_bus();
            }
        });
        return;
    }
    // Les autres bus, et s'ils peuvent recevoir celui-ci.
    let targets: Vec<(usize, String, bool)> = project
        .buses
        .iter()
        .enumerate()
        .filter(|(bus, _)| Some(*bus) != own)
        .map(|(bus, content)| {
            let allowed = own.is_none_or(|own| project.can_link_buses(own, bus));
            (bus, content.name.clone(), allowed)
        })
        .collect();
    let (mut output, levels, curves) = match strip {
        Strip::Track(index) => {
            let track = &project.tracks[index];
            let levels: Vec<f32> = targets.iter().map(|t| track.send_db(t.0)).collect();
            (track.output, levels, track.automation.as_slice())
        }
        Strip::Bus(index) => {
            let bus = &project.buses[index];
            let levels = targets.iter().map(|t| bus.send_db(t.0)).collect();
            (bus.output, levels, bus.automation.as_slice())
        }
        Strip::Master => return,
    };
    let refused = trf!(
        "Le son tournerait en rond, ou traverserait plus de {MAX_BUS_CHAIN} bus à la suite.",
        "The sound would go round in circles, or pass through more than \
         {MAX_BUS_CHAIN} buses in a row."
    );
    let mut changed = None;
    let before = output;
    Grid::new("routing").num_columns(2).show(ui, |ui| {
        ui.label(tr!("Sortie", "Output"));
        let shown = targets.iter().find(|(bus, ..)| output == Some(*bus));
        ComboBox::from_id_salt("output")
            .selected_text(
                shown.map_or(tr!("Mixage général", "Master"), |(_, name, _)| {
                    name.as_str()
                }),
            )
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut output, None, tr!("Mixage général", "Master"));
                for (bus, name, allowed) in &targets {
                    ui.add_enabled_ui(*allowed, |ui| {
                        ui.selectable_value(&mut output, Some(*bus), name)
                            .on_disabled_hover_text(&refused);
                    });
                }
            });
        ui.end_row();
        for ((bus, name, allowed), level) in targets.iter().zip(levels) {
            ui.label(trf!("Départ {name}", "Send {name}"));
            let target = Target::Send(*bus);
            let driven = curves.iter().any(|curve| curve.target == target);
            let mut wanted = level;
            let row = ui.add_enabled_ui(*allowed && !driven, |ui| {
                if gain_slider(ui, &mut wanted).double_clicked() {
                    wanted = GAIN_FLOOR_DB;
                }
            });
            if !allowed {
                row.response.on_disabled_hover_text(&refused);
            }
            if wanted != level {
                changed = Some((*bus, wanted));
            }
            ui.end_row();
        }
    });
    match strip {
        Strip::Track(index) => {
            let track = &mut project.tracks[index];
            track.output = output;
            if let Some((bus, level)) = changed {
                track.set_send(bus, level);
            }
        }
        Strip::Bus(index) => {
            let bus = &mut project.buses[index];
            if output != before {
                bus.output = output;
            }
            if let Some((to, level)) = changed {
                bus.set_send(to, level);
            }
        }
        Strip::Master => {}
    }
}

/// Bouton de création, désactivé quand tous les bus existent.
pub fn add_bus_button(ui: &mut Ui, project: &mut Project) {
    let button = Button::new(tr!("Nouveau bus", "New bus"));
    if ui
        .add_enabled(project.buses.len() < MAX_BUSES, button)
        .on_hover_text(tr!(
            "Regroupe des pistes ou d'autres bus, ou reçoit leurs départs",
            "Groups tracks or other buses, or receives their sends"
        ))
        .clicked()
    {
        project.add_bus();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;
    use daw_core::effects::EffectKind;
    use eframe::egui::{Event, PointerButton, Pos2, RawInput};

    #[test]
    fn a_step_is_dragged_to_its_new_place() {
        let ctx = Context::default();
        let mut plugins = Plugins::new(&ctx);
        let mut view = EffectsView {
            eq: EqView::default(),
            presets: EffectPresets::new(None),
        };
        let mut effects = EffectSettings::default();
        let mut chain = vec![crate::plugins::missing(1), crate::plugins::missing(2)];
        let around = Around {
            curves: &[],
            drivers: &[],
            reduction: Reduction::default(),
            sample_rate: 48_000,
        };
        let mut heights = Vec::new();
        let mut frame = |effects: &mut EffectSettings, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 600.0))),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                steps(ui, &mut plugins, effects, &mut chain, &mut view, &around);
            });
            // Les poignées sont les seuls petits disques à gauche.
            let mut rows: Vec<f32> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    eframe::egui::Shape::Circle(dot) if dot.radius < 2.0 => Some(dot.center.y),
                    _ => None,
                })
                .collect();
            rows.dedup();
            output.drop_without_applying_deltas();
            rows
        };
        for _ in 0..2 {
            heights = frame(&mut effects, Vec::new());
        }
        // Trois points par poignée, en deux colonnes.
        let rows: Vec<f32> = heights.chunks(6).map(|dots| dots[1]).collect();
        assert_eq!(rows.len(), 2 + EffectKind::ALL.len());
        let mut drag = |effects: &mut EffectSettings, from: f32, to: f32| {
            let (from, to) = (pos2(6.0, from), pos2(6.0, to));
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for events in [
                vec![Event::PointerMoved(from)],
                vec![button(from, true)],
                vec![Event::PointerMoved(from.lerp(to, 0.5))],
                vec![Event::PointerMoved(to)],
                vec![button(to, false)],
                Vec::new(),
            ] {
                frame(effects, events);
            }
        };
        // La réverbération passe devant le premier plugin, puis à la fin.
        let reverb = Step::Effect(EffectKind::Reverb);
        drag(&mut effects, rows[10], rows[0] - 8.0);
        assert_eq!(effects.order.rank(reverb), Some(0));
        drag(&mut effects, rows[0], rows[10] + 8.0);
        assert!(effects.order.is_default());
        // Lâchée sur elle-même, elle ne bouge pas.
        drag(&mut effects, rows[3], rows[3] + 9.0);
        assert!(effects.order.is_default());
    }

    #[test]
    fn the_window_changes_nothing_by_itself_and_closes_with_its_strip() {
        let mut project = project(vec![vec![]]);
        project.add_bus();
        let effects = &mut project.tracks[0].effects;
        effects.eq.bands[0].hz = 80.0;
        effects.eq.enabled = true;
        effects.compressor.enabled = true;
        effects.echo.enabled = true;
        effects.reverb.enabled = true;
        effects.gate.enabled = true;
        effects.saturation.enabled = true;
        effects.chorus.enabled = true;
        effects.phaser.enabled = true;
        effects.tremolo.enabled = true;
        effects.phaser.sweep.synced = true;
        project.master.effects = project.tracks[0].effects;
        project.master.effects.compressor.key = Some(0);
        let before = project.clone();
        let ctx = Context::default();
        let mut plugins = Plugins::new(&ctx);
        let mut view = EffectsView {
            eq: EqView::default(),
            presets: EffectPresets::new(None),
        };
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
                    &mut view,
                    Live {
                        reduction: Reduction {
                            gate: 200.0,
                            compressor: 3.0,
                        },
                        sample_rate: 48_000,
                        enabled: true,
                    },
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
