//! Réglages de l'arpégiateur d'une piste.

use daw_core::lang::percent_sign;
use daw_core::{ARP_STEPS, ArpOrder, ArpRate, ArpSettings, MAX_ARP_OCTAVES};
use daw_core::{lang::Text, tr};
use eframe::egui::{
    Checkbox, ComboBox, DragValue, Grid, PointerButton, Rect, Sense, Slider, Ui, pos2, vec2,
};

use crate::drums::swing_slider;
use crate::names::region;

const HEIGHT: f32 = 44.0;
const ORDERS: [(ArpOrder, Text); 7] = [
    (ArpOrder::Up, Text("Montant", "Up")),
    (ArpOrder::Down, Text("Descendant", "Down")),
    (ArpOrder::UpDown, Text("Monte puis descend", "Up then down")),
    (ArpOrder::DownUp, Text("Descend puis monte", "Down then up")),
    (ArpOrder::Played, Text("Ordre joué", "As played")),
    (ArpOrder::Random, Text("Au hasard", "Random")),
    (ArpOrder::Chord, Text("Accord entier", "Full chord")),
];
const RATES: [(ArpRate, Text); 7] = [
    (ArpRate::Half, Text::same("1/2")),
    (ArpRate::Quarter, Text::same("1/4")),
    (ArpRate::Eighth, Text::same("1/8")),
    (ArpRate::EighthTriplet, Text("1/8 triolet", "1/8 triplet")),
    (ArpRate::Sixteenth, Text::same("1/16")),
    (
        ArpRate::SixteenthTriplet,
        Text("1/16 triolet", "1/16 triplet"),
    ),
    (ArpRate::ThirtySecond, Text::same("1/32")),
];

fn name_of<T: PartialEq>(names: &[(T, Text)], value: T) -> &'static str {
    let found = names.iter().find(|(known, _)| *known == value);
    found.map_or("", |(_, name)| name.get())
}

/// Vrai si l'arpège est à écrire dans les clips. `writable` : la piste a des notes.
pub fn editor(ui: &mut Ui, arp: &mut ArpSettings, writable: bool) -> bool {
    ui.checkbox(&mut arp.enabled, tr!("Arpégiateur", "Arpeggiator"))
        .on_hover_text(tr!(
            "Égrène les accords, joués au clavier ou posés dans les clips",
            "Spreads chords out note by note, whether played on the keyboard or placed in clips"
        ));
    if !arp.enabled {
        return false;
    }
    Grid::new("arp").num_columns(2).show(ui, |ui| {
        ui.label(tr!("Ordre", "Order"));
        ComboBox::from_id_salt("arp order")
            .selected_text(name_of(&ORDERS, arp.order))
            .width(130.0)
            .show_ui(ui, |ui| {
                for (order, name) in ORDERS {
                    ui.selectable_value(&mut arp.order, order, name.get());
                }
            });
        ui.end_row();
        ui.label(tr!("Pas", "Step"));
        ComboBox::from_id_salt("arp rate")
            .selected_text(name_of(&RATES, arp.rate))
            .width(130.0)
            .show_ui(ui, |ui| {
                for (rate, name) in RATES {
                    ui.selectable_value(&mut arp.rate, rate, name.get());
                }
            });
        ui.end_row();
        ui.label("Octaves");
        ui.horizontal(|ui| {
            for octaves in 1..=MAX_ARP_OCTAVES {
                ui.selectable_value(&mut arp.octaves, octaves, octaves.to_string());
            }
        });
        ui.end_row();
        ui.label(tr!("Durée", "Length"));
        ui.spacing_mut().slider_width = 80.0;
        let mut percent = arp.gate * 100.0;
        let slider = Slider::new(&mut percent, 5.0..=100.0)
            .fixed_decimals(0)
            .suffix(percent_sign());
        if ui
            .add(slider)
            .on_hover_text(tr!(
                "De chaque note, en part du pas",
                "Of each note, as a share of the step"
            ))
            .changed()
        {
            arp.gate = percent / 100.0;
        }
        ui.end_row();
    });
    ui.horizontal(|ui| swing_slider(ui, &mut arp.swing, arp.rate.swings()));
    ui.horizontal(|ui| {
        ui.label("Accents");
        ui.add(DragValue::new(&mut arp.length).range(1..=ARP_STEPS as u8))
            .on_hover_text(tr!(
                "Pas avant que les accents recommencent",
                "Steps before the accents start again"
            ));
        ui.label(tr!("pas", "steps"));
    });
    accents(ui, arp);
    ui.add(Checkbox::new(
        &mut arp.restart,
        tr!("Repartir à chaque accord", "Restart on each chord"),
    ))
    .on_hover_text(tr!(
        "Compte les pas depuis le début de l'accord, au lieu de la mesure",
        "Counts steps from the start of the chord, instead of the bar"
    ));
    ui.add(Checkbox::new(
        &mut arp.hold,
        tr!("Retenir les touches", "Hold keys"),
    ))
    .on_hover_text(tr!(
        "Au clavier : l'arpège continue jusqu'aux touches suivantes",
        "On the keyboard: the arpeggio goes on until the next keys"
    ));
    ui.add_enabled_ui(writable, |ui| {
        ui.button(tr!("Écrire dans les clips", "Write into clips"))
            .on_hover_text(tr!(
                "Remplace les accords des clips de la piste par leur arpège, à \
                 retoucher note par note, et éteint l'arpégiateur",
                "Replaces the chords in the track's clips with their arpeggio, to be \
                 edited note by note, and turns the arpeggiator off"
            ))
            .on_disabled_hover_text(tr!(
                "Aucun accord dans les clips de cette piste",
                "No chords in this track's clips"
            ))
            .clicked()
    })
    .inner
}

/// Place d'une barre.
fn bar(rect: Rect, rank: usize, count: usize) -> Rect {
    let width = rect.width() / count as f32;
    let left = rect.left() + rank as f32 * width;
    Rect::from_min_max(
        pos2(left + 1.0, rect.top()),
        pos2(left + width - 1.0, rect.bottom()),
    )
}

/// Force de chaque pas, à dessiner. Clic droit : pleine force.
fn accents(ui: &mut Ui, arp: &mut ArpSettings) {
    let size = vec2(ui.available_width(), HEIGHT);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    region(
        &response,
        tr!("Force de chaque pas", "Strength of each step"),
        "",
    );
    let count = usize::from(arp.length).clamp(1, ARP_STEPS);
    let (at, left, right) = ui.input(|input| {
        let pointer = &input.pointer;
        (
            pointer.latest_pos(),
            pointer.button_down(PointerButton::Primary),
            pointer.button_down(PointerButton::Secondary),
        )
    });
    // Dès l'appui, sans attendre le début d'un glissement.
    if response.is_pointer_button_down_on()
        && let Some(at) = at
    {
        let part = ((at.x - rect.left()) / rect.width()).clamp(0.0, 0.9999);
        let rank = (part * count as f32) as usize;
        let height = ((rect.bottom() - at.y) / rect.height()).clamp(0.0, 1.0);
        if right {
            arp.accents[rank] = 100;
        } else if left {
            arp.accents[rank] = (height * 100.0).round() as u8;
        }
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 2.0, ui.visuals().extreme_bg_color);
    for (rank, accent) in arp.accents.iter().take(count).enumerate() {
        let place = bar(rect, rank, count);
        let top = place.bottom() - place.height() * f32::from(*accent) / 100.0;
        let color = ui.visuals().selection.bg_fill;
        painter.rect_filled(place.with_min_y(top.min(place.bottom() - 1.0)), 1.0, color);
    }
    response.on_hover_text(tr!(
        "Force de chaque pas ; tout en bas, un silence. Clic droit : pleine force",
        "Strength of each step; at the very bottom, a rest. Right-click: full strength"
    ));
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Event, Modifiers, RawInput};

    #[test]
    fn the_panel_fits_beside_the_notes() {
        let ctx = Context::default();
        let mut arp = ArpSettings {
            enabled: true,
            ..Default::default()
        };
        for _ in 0..2 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                ui.set_max_width(212.0);
                assert!(!editor(ui, &mut arp, true));
                let width = ui.min_rect().width();
                assert!(width <= 214.0, "déborde : {width}");
            });
            output.textures_delta.clear();
        }
    }

    #[test]
    fn a_stroke_draws_the_accents() {
        let ctx = Context::default();
        let mut arp = ArpSettings {
            enabled: true,
            length: 4,
            ..Default::default()
        };
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, HEIGHT));
        let frame = |events: Vec<Event>, arp: &mut ArpSettings| {
            let input = RawInput {
                screen_rect: Some(area),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.scope_builder(eframe::egui::UiBuilder::new().max_rect(area), |ui| {
                    accents(ui, arp);
                });
            });
            output.textures_delta.clear();
        };
        let button = |button, pressed, x| Event::PointerButton {
            pos: pos2(x, HEIGHT / 2.0),
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![], &mut arp);
        frame(
            vec![Event::PointerMoved(pos2(10.0, HEIGHT / 2.0))],
            &mut arp,
        );
        frame(vec![button(PointerButton::Primary, true, 10.0)], &mut arp);
        assert_eq!(arp.accents[..4], [50, 100, 100, 100]);
        frame(
            vec![Event::PointerMoved(pos2(190.0, HEIGHT + 20.0))],
            &mut arp,
        );
        frame(vec![button(PointerButton::Primary, false, 190.0)], &mut arp);
        assert_eq!(arp.accents[..4], [50, 100, 100, 0]);
        frame(
            vec![button(PointerButton::Secondary, true, 190.0)],
            &mut arp,
        );
        assert_eq!(arp.accents[3], 100);
    }
}
