//! Tranche de mixage d'une piste, affichée à gauche de son couloir.

use eframe::egui::{Button, Color32, Label, RichText, Slider, Ui};

use crate::peak_meter::PeakMeter;
use crate::project::{GAIN_CEILING_DB, GAIN_FLOOR_DB, Track};

const MUTE_COLOR: Color32 = Color32::from_rgb(215, 95, 80);
const SOLO_COLOR: Color32 = Color32::from_rgb(225, 180, 60);

/// Dessine la tranche et renvoie vrai si la suppression de la piste est demandée.
pub fn show(ui: &mut Ui, track: &mut Track, meter: &PeakMeter) -> bool {
    let mut remove = false;
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.horizontal(|ui| {
        let name_width = ui.available_width() - 100.0;
        ui.scope(|ui| {
            ui.set_width(name_width);
            ui.add(Label::new(RichText::new(&track.name).strong()).truncate())
                .on_hover_text(&track.name);
        });
        toggle(ui, &mut track.muted, "M", "Muet", MUTE_COLOR);
        toggle(ui, &mut track.soloed, "S", "Solo", SOLO_COLOR);
        remove = ui
            .small_button("×")
            .on_hover_text("Supprimer la piste")
            .clicked();
    });

    ui.spacing_mut().slider_width = 118.0;
    ui.horizontal(|ui| {
        ui.weak("Vol");
        gain_slider(ui, &mut track.gain_db);
    });
    ui.horizontal(|ui| {
        ui.weak("Pan");
        let slider = Slider::new(&mut track.pan, -1.0..=1.0)
            .custom_formatter(|pan, _| format_pan(pan))
            .custom_parser(parse_pan);
        if ui.add(slider).double_clicked() {
            track.pan = 0.0;
        }
    });
    meter.show_compact(ui);
    remove
}

/// Curseur de volume en dB ; double-clic pour revenir à 0.
pub fn gain_slider(ui: &mut Ui, db: &mut f32) {
    let slider = Slider::new(db, GAIN_FLOOR_DB..=GAIN_CEILING_DB).custom_formatter(|db, _| {
        if db <= f64::from(GAIN_FLOOR_DB) {
            "-∞ dB".to_owned()
        } else {
            format!("{db:+.1} dB")
        }
    });
    if ui.add(slider).double_clicked() {
        *db = 0.0;
    }
}

fn toggle(ui: &mut Ui, value: &mut bool, label: &str, hint: &str, active: Color32) {
    let mut button = Button::selectable(*value, label);
    if *value {
        button = Button::selectable(true, RichText::new(label).color(Color32::BLACK).strong())
            .fill(active);
    }
    if ui.add(button).on_hover_text(hint).clicked() {
        *value = !*value;
    }
}

fn format_pan(pan: f64) -> String {
    let percent = (pan * 100.0).round() as i32;
    match percent {
        0 => "C".to_owned(),
        1.. => format!("D{percent}"),
        _ => format!("G{}", -percent),
    }
}

/// Lit ce que `format_pan` écrit, ou un pourcentage signé.
fn parse_pan(text: &str) -> Option<f64> {
    let text = text.trim().to_uppercase();
    let percent = if text == "C" {
        0.0
    } else if let Some(left) = text.strip_prefix('G') {
        -left.trim().parse::<f64>().ok()?
    } else {
        text.strip_prefix('D')
            .unwrap_or(&text)
            .trim()
            .parse()
            .ok()?
    };
    Some((percent / 100.0).clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pan_text_round_trips() {
        for (pan, text) in [(0.0, "C"), (-0.3, "G30"), (1.0, "D100")] {
            assert_eq!(format_pan(pan), text);
            assert_eq!(parse_pan(text), Some(pan));
        }
        assert_eq!(parse_pan("-50"), Some(-0.5));
        assert_eq!(parse_pan("abc"), None);
    }
}
