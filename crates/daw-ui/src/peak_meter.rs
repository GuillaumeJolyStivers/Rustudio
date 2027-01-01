//! Vumètres de crête : balistique et dessin.

use daw_core::tr;
use std::time::{Duration, Instant};

use daw_core::{StereoPeak, dsp};
use eframe::egui::{Color32, CornerRadius, Rect, Sense, Ui, Vec2, pos2, vec2};

const FLOOR_DB: f32 = -60.0;
const CEILING_DB: f32 = 6.0;
const RELEASE_DB_PER_SECOND: f32 = 26.0;
const HOLD: Duration = Duration::from_millis(1_200);

const GREEN: Color32 = Color32::from_rgb(70, 190, 110);
const YELLOW: Color32 = Color32::from_rgb(230, 190, 70);
const RED: Color32 = Color32::from_rgb(225, 75, 65);

struct Channel {
    level_db: f32,
    hold_db: f32,
    hold_since: Instant,
}

pub struct PeakMeter {
    channels: [Channel; 2],
    clipped: bool,
    updated: Instant,
}

impl PeakMeter {
    pub fn new(now: Instant) -> Self {
        let channel = || Channel {
            level_db: FLOOR_DB,
            hold_db: FLOOR_DB,
            hold_since: now,
        };
        Self {
            channels: [channel(), channel()],
            clipped: false,
            updated: now,
        }
    }

    /// Montée instantanée, descente à vitesse constante.
    pub fn update(&mut self, peak: StereoPeak, now: Instant) {
        let elapsed = now.duration_since(self.updated).as_secs_f32();
        self.updated = now;
        for (channel, peak) in self.channels.iter_mut().zip(peak) {
            self.clipped |= peak > 1.0;
            let fallen = (channel.level_db - RELEASE_DB_PER_SECOND * elapsed).max(FLOOR_DB);
            channel.level_db = dsp::gain_to_db(peak).clamp(fallen, CEILING_DB);
            if channel.level_db >= channel.hold_db || now.duration_since(channel.hold_since) > HOLD
            {
                channel.hold_db = channel.level_db;
                channel.hold_since = now;
            }
        }
    }

    /// Vrai tant que l'affichage évolue encore.
    pub fn is_moving(&self) -> bool {
        self.channels
            .iter()
            .any(|channel| channel.level_db > FLOOR_DB || channel.hold_db > FLOOR_DB)
    }

    /// Deux barres fines sans texte, pour une tranche de piste.
    pub fn show_compact(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 1.0;
        for channel in &self.channels {
            draw_bar(ui, channel, vec2(ui.available_width(), 5.0));
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        for (label, channel) in [tr!("G", "L"), tr!("D", "R")]
            .into_iter()
            .zip(&self.channels)
        {
            ui.horizontal(|ui| {
                ui.monospace(label);
                let width = (ui.available_width() - 80.0).max(80.0);
                draw_bar(ui, channel, vec2(width, 14.0));
                ui.monospace(if channel.hold_db <= FLOOR_DB {
                    "  -∞ dB".to_owned()
                } else {
                    format!("{:+5.1} dB", channel.hold_db)
                });
            });
        }
        ui.horizontal(|ui| {
            if self.clipped {
                ui.colored_label(
                    RED,
                    tr!(
                        "Écrêtage : baissez le volume.",
                        "Clipping: turn the volume down."
                    ),
                );
                if ui.small_button(tr!("Effacer", "Clear")).clicked() {
                    self.clipped = false;
                }
            } else {
                ui.weak(tr!("Aucun écrêtage", "No clipping"));
            }
        });
    }
}

fn draw_bar(ui: &mut Ui, channel: &Channel, size: Vec2) {
    let (bar, _) = ui.allocate_exact_size(size, Sense::hover());
    let x = |db: f32| bar.left() + bar.width() * (db - FLOOR_DB) / (CEILING_DB - FLOOR_DB);
    let painter = ui.painter();
    painter.rect_filled(bar, CornerRadius::same(2), ui.visuals().extreme_bg_color);
    for (from, to, color) in [
        (FLOOR_DB, -12.0, GREEN),
        (-12.0, 0.0, YELLOW),
        (0.0, CEILING_DB, RED),
    ] {
        if channel.level_db > from {
            let segment = Rect::from_min_max(
                pos2(x(from), bar.top()),
                pos2(x(channel.level_db.min(to)), bar.bottom()),
            );
            painter.rect_filled(segment, CornerRadius::ZERO, color);
        }
    }
    if channel.hold_db > FLOOR_DB {
        let hold = Rect::from_center_size(
            pos2(x(channel.hold_db), bar.center().y),
            vec2(2.0, bar.height()),
        );
        painter.rect_filled(hold, CornerRadius::ZERO, ui.visuals().strong_text_color());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rises_at_once_falls_steadily_and_latches_clipping() {
        let start = Instant::now();
        let mut meter = PeakMeter::new(start);
        meter.update([1.0, 1.5], start);
        assert!(meter.channels[0].level_db.abs() < 1.0e-3);
        assert!(meter.clipped);

        let later = start + Duration::from_millis(500);
        meter.update([0.0; 2], later);
        assert!((meter.channels[0].level_db + 13.0).abs() < 1.0e-2);
        assert!(meter.channels[0].hold_db.abs() < 1.0e-3, "crête maintenue");

        meter.update([0.0; 2], start + Duration::from_secs(10));
        meter.update([0.0; 2], start + Duration::from_secs(12));
        assert!(!meter.is_moving());
        assert!(meter.clipped, "reste affiché jusqu'à l'effacement");
    }
}
