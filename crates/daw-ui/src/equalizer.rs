//! Égaliseur dessiné : sa courbe, ses bandes à tirer, et le spectre de ce qui en sort.

use daw_core::{tr, trf};
use std::sync::Arc;

use daw_core::effects::{
    BANDS, BandKind, BandParam, EQ_GAIN_RANGE, EffectParam, EqBand, EqSettings, FREQUENCY_RANGE,
    Q_RANGE,
};
use eframe::egui::{
    Align2, Button, Color32, ComboBox, FontId, Grid, Mesh, Pos2, Rect, Response, Sense, Shape,
    Slider, Stroke, Ui, Vec2, pos2, vec2,
};
use realfft::{RealFftPlanner, RealToComplex};

use crate::automation::{Automation, Target};
use crate::effects::effect_slider;
use crate::names::region;

const HEIGHT: f32 = 170.0;
const POINTS: usize = 160;
/// Demi-hauteur de la courbe.
const CURVE_DB: f32 = 20.0;
const NODE_RADIUS: f32 = 7.0;
const GRAB_RADIUS: f32 = 13.0;
/// Course de molette qui double la finesse d'une bande.
const WHEEL_DOUBLE: f32 = 200.0;
/// Des crans de molette rapprochés s'annulent ensemble.
const WHEEL_PAUSE: f64 = 0.6;

/// Échantillons analysés : 85 ms à 48 kHz.
const WINDOW: usize = 4_096;
/// Le bas et le haut du dessin.
const SPECTRUM_DB: [f32; 2] = [-78.0, 6.0];
/// La musique perd environ 3 dB par octave : compensés, son spectre paraît plat.
const TILT_DB: f32 = 3.0;
const FALL_DB_PER_SECOND: f32 = 40.0;

/// Spectre du son récent, une hauteur par colonne.
pub struct Spectrum {
    plan: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// Son récent, le plus ancien à `next`.
    recent: Vec<f32>,
    next: usize,
    fresh: bool,
    levels: Vec<f32>,
}

impl Default for Spectrum {
    fn default() -> Self {
        let turn = std::f32::consts::TAU / WINDOW as f32;
        Self {
            plan: RealFftPlanner::new().plan_fft_forward(WINDOW),
            window: (0..WINDOW)
                .map(|i| 0.5 - 0.5 * (i as f32 * turn).cos())
                .collect(),
            recent: vec![0.0; WINDOW],
            next: 0,
            fresh: false,
            levels: vec![SPECTRUM_DB[0]; POINTS + 1],
        }
    }
}

impl Spectrum {
    pub fn feed(&mut self, samples: impl Iterator<Item = f32>) {
        for sample in samples {
            self.recent[self.next] = sample;
            self.next = (self.next + 1) % WINDOW;
            self.fresh = true;
        }
    }

    pub fn clear(&mut self) {
        self.recent.fill(0.0);
        self.levels.fill(SPECTRUM_DB[0]);
        self.fresh = false;
    }

    /// Avance de `seconds`. Renvoie vrai si quelque chose reste à dessiner.
    pub fn update(&mut self, seconds: f32, sample_rate: u32) -> bool {
        for level in &mut self.levels {
            *level = (*level - FALL_DB_PER_SECOND * seconds).max(SPECTRUM_DB[0]);
        }
        if std::mem::take(&mut self.fresh) {
            self.measure(sample_rate);
        }
        self.levels.iter().any(|level| *level > SPECTRUM_DB[0])
    }

    fn measure(&mut self, sample_rate: u32) {
        let past = self.recent[self.next..]
            .iter()
            .chain(&self.recent[..self.next]);
        let mut input: Vec<f32> = past.zip(&self.window).map(|(s, w)| s * w).collect();
        let mut bins = self.plan.make_output_vec();
        // Seules des tailles fausses échouent ; le spectre retombe alors.
        if self.plan.process(&mut input, &mut bins).is_err() {
            return;
        }
        // Un son pur à pleine échelle vaut 0 dB.
        let scale = 4.0 / WINDOW as f32;
        let power = |bin: usize| bins.get(bin).map_or(0.0, |bin| bin.norm() * scale);
        let bin_hz = sample_rate as f32 / WINDOW as f32;
        for (column, level) in self.levels.iter_mut().enumerate() {
            let hz = frequency_at(column as f32 / POINTS as f32);
            let half = frequency_at(0.5 / POINTS as f32) / frequency_at(0.0);
            let (low, high) = (hz / half / bin_hz, hz * half / bin_hz);
            let peak = if high - low < 1.0 {
                // Dans le grave, plusieurs colonnes pour une seule raie.
                let place = hz / bin_hz;
                let (bin, part) = (place as usize, place.fract());
                power(bin) * (1.0 - part) + power(bin + 1) * part
            } else {
                (low.round() as usize..=high.round() as usize)
                    .map(power)
                    .fold(0.0, f32::max)
            };
            let tilt = TILT_DB * (hz / 1_000.0).log2();
            let db = daw_core::dsp::gain_to_db(peak) + tilt;
            *level = level.max(db.clamp(SPECTRUM_DB[0], SPECTRUM_DB[1]));
        }
    }

    /// Son relevé, du plus ancien au plus récent.
    pub fn recent(&self) -> Vec<f32> {
        let (new, old) = self.recent.split_at(self.next);
        [old, new].concat()
    }

    pub fn draw(&self, ui: &Ui, rect: Rect, color: Color32) {
        let mut mesh = Mesh::default();
        let [floor, ceiling] = SPECTRUM_DB;
        for (column, level) in (0..).zip(&self.levels) {
            let x = rect.left() + rect.width() * column as f32 / POINTS as f32;
            let height = rect.height() * (level - floor) / (ceiling - floor);
            mesh.colored_vertex(pos2(x, rect.bottom() - height), color);
            mesh.colored_vertex(pos2(x, rect.bottom()), color);
            if column > 0 {
                let at = column * 2;
                mesh.add_triangle(at - 2, at - 1, at);
                mesh.add_triangle(at - 1, at, at + 1);
            }
        }
        ui.painter_at(rect).add(mesh);
    }
}

/// Fréquence à cette part de la largeur.
fn frequency_at(part: f32) -> f32 {
    let (low, high) = (FREQUENCY_RANGE.start().ln(), FREQUENCY_RANGE.end().ln());
    (low + (high - low) * part).exp()
}

/// Passage entre l'écran et les réglages.
#[derive(Clone, Copy)]
struct Scales(Rect);

impl Scales {
    fn x(self, hz: f32) -> f32 {
        let (low, high) = (FREQUENCY_RANGE.start().ln(), FREQUENCY_RANGE.end().ln());
        self.0.left() + self.0.width() * (hz.ln() - low) / (high - low)
    }

    fn y(self, db: f32) -> f32 {
        self.0.center().y - self.0.height() / 2.0 * db / CURVE_DB
    }

    fn hz(self, x: f32) -> f32 {
        let part = (x - self.0.left()) / self.0.width();
        frequency_at(part).clamp(*FREQUENCY_RANGE.start(), *FREQUENCY_RANGE.end())
    }

    fn db(self, y: f32) -> f32 {
        let db = (self.0.center().y - y) / (self.0.height() / 2.0) * CURVE_DB;
        db.clamp(*EQ_GAIN_RANGE.start(), *EQ_GAIN_RANGE.end())
    }

    fn node(self, band: &EqBand) -> Pos2 {
        let db = if band.kind.has_gain() { band.db } else { 0.0 };
        pos2(self.x(band.hz), self.y(db))
    }
}

/// Repères de hauteur, sur un dessin de la largeur du spectre.
pub fn frequency_grid(ui: &Ui, rect: Rect) {
    let (painter, scales) = (ui.painter_at(rect), Scales(rect));
    let color = ui.visuals().weak_text_color();
    let line = Stroke::new(1.0, color.gamma_multiply(0.35));
    for (hz, label) in [(100.0, "100"), (1_000.0, "1k"), (10_000.0, "10k")] {
        painter.vline(scales.x(hz), rect.y_range(), line);
        let place = pos2(scales.x(hz) + 3.0, rect.bottom() - 2.0);
        let font = FontId::proportional(9.0);
        painter.text(place, Align2::LEFT_BOTTOM, label, font, color);
    }
}

/// Ce que l'interface retient de l'égaliseur affiché.
#[derive(Default)]
pub struct EqView {
    pub spectrum: Spectrum,
    /// Bande choisie.
    band: usize,
    /// Bande tirée : écart entre son point et le pointeur.
    held: Option<Vec2>,
    /// Instant du dernier cran de molette.
    turned: Option<f64>,
}

impl EqView {
    /// Vrai tant qu'une série de crans de molette n'est pas finie.
    pub fn is_turning(&self, now: f64) -> bool {
        self.turned.is_some_and(|last| now - last < WHEEL_PAUSE)
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        eq: &mut EqSettings,
        curves: &[Automation],
        sample_rate: u32,
    ) {
        let driven = |band: usize, param| {
            let target = Target::Effect(EffectParam::Band(band as u8, param));
            crate::automation::is_driven(curves, target)
        };
        self.canvas(ui, eq, &driven, sample_rate);
        self.band = self.band.min(BANDS - 1);
        ui.horizontal(|ui| {
            for (index, band) in eq.bands.iter().enumerate() {
                let mut label = eframe::egui::RichText::new((index + 1).to_string());
                if !band.enabled {
                    label = label.weak();
                }
                let button = Button::selectable(index == self.band, label);
                if ui.add(button.min_size(vec2(24.0, 0.0))).clicked() {
                    self.band = index;
                }
            }
            ui.weak(tr!("molette : finesse", "wheel: sharpness"));
        });
        let index = self.band;
        let band = &mut eq.bands[index];
        let usual = EqSettings::default().bands[index];
        let param = |param| EffectParam::Band(index as u8, param);
        Grid::new(("eq", index)).num_columns(2).show(ui, |ui| {
            ui.checkbox(&mut band.enabled, trf!("Bande {}", "Band {}"; index + 1));
            ComboBox::from_id_salt("band kind")
                .selected_text(kind_name(band.kind))
                .show_ui(ui, |ui| {
                    for kind in BandKind::ALL {
                        ui.selectable_value(&mut band.kind, kind, kind_name(kind));
                    }
                });
            ui.end_row();
            let slider = frequency(band);
            if effect_slider(ui, curves, param(BandParam::Frequency), slider).double_clicked() {
                band.hz = usual.hz;
            }
            ui.end_row();
            if band.kind.has_gain() {
                let slider = Slider::new(&mut band.db, EQ_GAIN_RANGE)
                    .fixed_decimals(1)
                    .suffix(" dB");
                if effect_slider(ui, curves, param(BandParam::Gain), slider).double_clicked() {
                    band.db = usual.db;
                }
                ui.end_row();
            }
            // Un nombre fixe de décimales arrondirait la valeur rien qu'en l'affichant.
            let slider = Slider::new(&mut band.q, Q_RANGE)
                .logarithmic(true)
                .custom_formatter(|q, _| format!("{q:.2}"));
            if effect_slider(ui, curves, param(BandParam::Q), slider).double_clicked() {
                band.q = usual.q;
            }
            ui.end_row();
        });
    }

    fn canvas(
        &mut self,
        ui: &mut Ui,
        eq: &mut EqSettings,
        driven: &dyn Fn(usize, BandParam) -> bool,
        sample_rate: u32,
    ) {
        let size = vec2(ui.available_width(), HEIGHT);
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        region(
            &response,
            tr!("Courbe de l'égaliseur", "Equalizer curve"),
            "",
        );
        let scales = Scales(rect);
        self.interact(ui, &response, scales, eq, driven);

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 3, ui.visuals().extreme_bg_color);
        let seconds = ui.input(|input| input.stable_dt).min(0.1);
        if self.spectrum.update(seconds, sample_rate) {
            let color = ui.visuals().weak_text_color().gamma_multiply(0.35);
            self.spectrum.draw(ui, rect, color);
            ui.ctx().request_repaint();
        }
        let grid = ui.visuals().weak_text_color().gamma_multiply(0.35);
        frequency_grid(ui, rect);
        for db in [-12.0, 0.0, 12.0] {
            painter.hline(rect.x_range(), scales.y(db), Stroke::new(1.0, grid));
        }
        let color = ui.visuals().selection.stroke.color;
        let nyquist = sample_rate as f32 / 2.0;
        let points = (0..=POINTS)
            .map(|index| frequency_at(index as f32 / POINTS as f32))
            .take_while(|hz| *hz < nyquist)
            .map(|hz| pos2(scales.x(hz), scales.y(eq.response_db(hz, sample_rate))))
            .collect();
        painter.add(Shape::line(points, Stroke::new(2.0, color)));
        for (index, band) in eq.bands.iter().enumerate() {
            let inside = rect.shrink(NODE_RADIUS + 1.0);
            let center = inside.clamp(scales.node(band));
            let chosen = index == self.band;
            let color = if band.enabled { color } else { grid };
            let (fill, text) = if chosen {
                (color, ui.visuals().extreme_bg_color)
            } else {
                (ui.visuals().extreme_bg_color, color)
            };
            painter.circle(center, NODE_RADIUS, fill, Stroke::new(1.5, color));
            let font = FontId::proportional(10.0);
            painter.text(center, Align2::CENTER_CENTER, index + 1, font, text);
        }
    }

    fn interact(
        &mut self,
        ui: &Ui,
        response: &Response,
        scales: Scales,
        eq: &mut EqSettings,
        driven: &dyn Fn(usize, BandParam) -> bool,
    ) {
        let inside = scales.0.shrink(NODE_RADIUS + 1.0);
        let place = |band: &EqBand| inside.clamp(scales.node(band));
        // Bande sous le pointeur ; la choisie l'emporte sur une voisine aussi proche.
        let near = |eq: &EqSettings, chosen: usize, pointer: Pos2| {
            let distance = |index: usize| {
                let bonus = if index == chosen { 4.0 } else { 0.0 };
                place(&eq.bands[index]).distance(pointer) - bonus
            };
            let nearest = (0..BANDS).min_by(|a, b| distance(*a).total_cmp(&distance(*b)))?;
            (distance(nearest) <= GRAB_RADIUS).then_some(nearest)
        };
        let pressed = ui.input(|input| input.pointer.press_origin());
        if response.drag_started()
            && let Some(origin) = pressed
        {
            self.held = near(eq, self.band, origin).map(|index| {
                self.band = index;
                scales.node(&eq.bands[index]) - origin
            });
        }
        if (response.clicked() || response.double_clicked())
            && let Some(pointer) = response.interact_pointer_pos()
            && let Some(index) = near(eq, self.band, pointer)
        {
            self.band = index;
            if response.double_clicked() {
                let usual = EqSettings::default().bands[index];
                let band = &mut eq.bands[index];
                for (param, value, usual) in [
                    (BandParam::Frequency, &mut band.hz, usual.hz),
                    (BandParam::Gain, &mut band.db, usual.db),
                    (BandParam::Q, &mut band.q, usual.q),
                ] {
                    if !driven(index, param) {
                        *value = usual;
                    }
                }
            }
        }
        if response.dragged()
            && response.drag_delta() != Vec2::ZERO
            && let Some(offset) = self.held
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let index = self.band;
            let band = &mut eq.bands[index];
            let wanted = pointer + offset;
            if !driven(index, BandParam::Frequency) {
                band.hz = scales.hz(wanted.x);
            }
            if band.kind.has_gain() && !driven(index, BandParam::Gain) {
                band.db = scales.db(wanted.y);
            }
        }
        if response.drag_stopped() {
            self.held = None;
        }
        if let Some(pointer) = response.hover_pos()
            && let Some(index) = near(eq, self.band, pointer)
        {
            // Sur un point, la molette ne fait pas défiler la fenêtre.
            let wheel = ui.input_mut(|input| std::mem::take(&mut input.smooth_scroll_delta).y);
            if wheel != 0.0 && !driven(index, BandParam::Q) {
                self.band = index;
                let q = &mut eq.bands[index].q;
                *q = (*q * (wheel / WHEEL_DOUBLE).exp2()).clamp(*Q_RANGE.start(), *Q_RANGE.end());
                self.turned = Some(ui.input(|input| input.time));
                let pause = std::time::Duration::from_secs_f64(WHEEL_PAUSE + 0.05);
                ui.ctx().request_repaint_after(pause);
            }
            let band = &eq.bands[index];
            response.clone().on_hover_text_at_pointer(trf!(
                "{} : {:.0} Hz", "{}: {:.0} Hz";
                kind_name(band.kind),
                band.hz
            ));
        }
    }
}

fn kind_name(kind: BandKind) -> &'static str {
    match kind {
        BandKind::LowCut => tr!("Coupe-bas", "Low cut"),
        BandKind::LowShelf => tr!("Plateau grave", "Low shelf"),
        BandKind::Bell => tr!("Cloche", "Bell"),
        BandKind::Notch => tr!("Réjection", "Notch"),
        BandKind::HighShelf => tr!("Plateau aigu", "High shelf"),
        BandKind::HighCut => tr!("Coupe-haut", "High cut"),
    }
}

fn frequency(band: &mut EqBand) -> Slider<'_> {
    let kind = band.kind;
    let (low, high) = (*FREQUENCY_RANGE.start(), *FREQUENCY_RANGE.end());
    Slider::new(&mut band.hz, FREQUENCY_RANGE)
        .logarithmic(true)
        .custom_formatter(move |hz, _| match kind {
            // Au bout de la plage, ces filtres ne retirent rien.
            BandKind::LowCut if hz <= f64::from(low) => tr!("coupé", "off").to_owned(),
            BandKind::HighCut if hz >= f64::from(high) => tr!("coupé", "off").to_owned(),
            _ => format!("{hz:.0} Hz"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{
        Context, Event, MouseWheelSource, MouseWheelUnit, PointerButton, RawInput, TouchPhase,
    };

    #[test]
    fn a_pure_sound_peaks_at_its_frequency_then_fades() {
        let mut spectrum = Spectrum::default();
        let turn = std::f32::consts::TAU * 1_000.0 / 48_000.0;
        spectrum.feed((0..10_000).map(|i| (i as f32 * turn).sin()));
        assert!(spectrum.update(0.0, 48_000));
        let best = (0..=POINTS)
            .max_by(|a, b| spectrum.levels[*a].total_cmp(&spectrum.levels[*b]))
            .unwrap();
        let hz = frequency_at(best as f32 / POINTS as f32);
        assert!((hz / 1_000.0).log2().abs() < 0.05, "{hz}");
        assert!(
            spectrum.levels[best].abs() < 1.5,
            "{}",
            spectrum.levels[best]
        );
        assert!(!spectrum.update(5.0, 48_000));
    }

    /// Joue des événements sur le dessin seul, posé en haut à gauche.
    fn play(view: &mut EqView, eq: &mut EqSettings, locked: bool, steps: Vec<Vec<Event>>) {
        let ctx = Context::default();
        for (time, events) in std::iter::once(Vec::new()).chain(steps).enumerate() {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0))),
                time: Some(time as f64),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                let driven = |_, param| locked && param == BandParam::Gain;
                view.canvas(ui, eq, &driven, 48_000);
            })
            .drop_without_applying_deltas();
        }
    }

    fn drag(from: Pos2, to: Pos2) -> Vec<Vec<Event>> {
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![
            vec![Event::PointerMoved(from)],
            vec![button(from, true)],
            vec![Event::PointerMoved(from.lerp(to, 0.5))],
            vec![Event::PointerMoved(to)],
            vec![button(to, false)],
            Vec::new(),
        ]
    }

    #[test]
    fn showing_a_band_leaves_it_untouched() {
        let ctx = Context::default();
        let mut eq = EqSettings::default();
        let mut view = EqView::default();
        for band in 0..BANDS {
            view.band = band;
            for _ in 0..2 {
                ctx.run_ui(RawInput::default(), |ui| {
                    view.show(ui, &mut eq, &[], 48_000);
                })
                .drop_without_applying_deltas();
            }
        }
        assert_eq!(eq, EqSettings::default());
    }

    #[test]
    fn a_band_is_dragged_and_an_automated_gain_stays() {
        let scales = Scales(Rect::from_min_size(Pos2::ZERO, vec2(400.0, HEIGHT)));
        let from = scales.node(&EqSettings::default().bands[3]);
        let to = pos2(scales.x(2_000.0), scales.y(9.0));
        for locked in [false, true] {
            let mut eq = EqSettings::default();
            let mut view = EqView::default();
            play(&mut view, &mut eq, locked, drag(from, to));
            let mut expected = EqSettings::default();
            let band = eq.bands[3];
            assert!((band.hz / 2_000.0 - 1.0).abs() < 0.05, "{band:?}");
            let db = if locked { 0.0 } else { 9.0 };
            assert!((band.db - db).abs() < 0.5, "{band:?}");
            expected.bands[3] = band;
            assert_eq!(eq, expected);
            assert_eq!(view.band, 3);
        }
    }

    #[test]
    fn the_wheel_changes_the_sharpness_under_the_pointer() {
        let scales = Scales(Rect::from_min_size(Pos2::ZERO, vec2(400.0, HEIGHT)));
        let mut eq = EqSettings::default();
        let mut view = EqView::default();
        let place = scales.node(&eq.bands[4]);
        let wheel = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, 100.0),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers: Default::default(),
        };
        let steps = vec![vec![Event::PointerMoved(place)], vec![wheel], Vec::new()];
        play(&mut view, &mut eq, false, steps);
        assert!(eq.bands[4].q > 1.2, "{}", eq.bands[4].q);
        assert!(view.is_turning(2.1) && !view.is_turning(9.0));
    }
}
