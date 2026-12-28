//! Réglages de chaque effet intégré, dans la fenêtre d'une tranche.

use daw_core::effects::{
    ATTACK_RANGE, ChorusSettings, CompressorSettings, DECAY_RANGE, DRIVE_RANGE, EchoSettings,
    EchoTime, EffectKind, EffectParam, EffectSettings, FEEDBACK_RANGE, GATE_RANGE_RANGE,
    GATE_THRESHOLD_RANGE, GateSettings, HOLD_RANGE, MAKEUP_RANGE, MIX_RANGE, OUTPUT_RANGE,
    PhaserSettings, PreDelay, RATIO_RANGE, RELEASE_RANGE, Reduction, ReverbSettings, SWEEP_RANGE,
    SaturationSettings, Sweep, SweepTime, THRESHOLD_RANGE, TONE_RANGE, TremoloSettings,
};
use eframe::egui::{Checkbox, Color32, ComboBox, Grid, Rect, Response, Sense, Slider, Ui, vec2};

use crate::automation::{Automation, Target, effect_name};
use crate::equalizer::EqView;
use crate::strip::DRIVEN;

pub const REDUCTION_COLOR: Color32 = Color32::from_rgb(230, 150, 60);
/// Plus forte réduction affichée.
const REDUCTION_DB: f32 = 24.0;

/// Ce qui entoure les réglages d'une tranche.
pub struct Around<'a> {
    pub curves: &'a [Automation],
    /// Pistes qui peuvent piloter le compresseur.
    pub drivers: &'a [(usize, String)],
    pub reduction: Reduction,
    pub sample_rate: u32,
}

pub fn title(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Gate => "Porte de bruit",
        EffectKind::Equalizer => "Égaliseur",
        EffectKind::Compressor => "Compresseur",
        EffectKind::Saturation => "Saturation",
        EffectKind::Chorus => "Chorus",
        EffectKind::Phaser => "Phaser",
        EffectKind::Tremolo => "Trémolo",
        EffectKind::Echo => "Écho",
        EffectKind::Reverb => "Réverbération",
    }
}

pub fn purpose(kind: EffectKind) -> &'static str {
    match kind {
        EffectKind::Gate => "Coupe le souffle et les bruits entre les notes",
        EffectKind::Equalizer => "Renforce ou retire des fréquences",
        EffectKind::Compressor => "Réduit l'écart entre les sons forts et les sons faibles",
        EffectKind::Saturation => "Arrondit les crêtes et ajoute des harmoniques",
        EffectKind::Chorus => "Épaissit le son avec des copies légèrement désaccordées",
        EffectKind::Phaser => "Fait glisser des creux à travers le son",
        EffectKind::Tremolo => "Fait battre le volume, ou le balance d'un côté à l'autre",
        EffectKind::Echo => "Répète le son, au tempo du projet",
        EffectKind::Reverb => "Place le son dans une pièce",
    }
}

pub fn enabled(effects: &mut EffectSettings, kind: EffectKind) -> &mut bool {
    match kind {
        EffectKind::Gate => &mut effects.gate.enabled,
        EffectKind::Equalizer => &mut effects.eq.enabled,
        EffectKind::Compressor => &mut effects.compressor.enabled,
        EffectKind::Saturation => &mut effects.saturation.enabled,
        EffectKind::Chorus => &mut effects.chorus.enabled,
        EffectKind::Phaser => &mut effects.phaser.enabled,
        EffectKind::Tremolo => &mut effects.tremolo.enabled,
        EffectKind::Echo => &mut effects.echo.enabled,
        EffectKind::Reverb => &mut effects.reverb.enabled,
    }
}

/// Réglages d'un effet en service.
pub fn controls(
    ui: &mut Ui,
    kind: EffectKind,
    effects: &mut EffectSettings,
    around: &Around,
    view: &mut EqView,
) {
    let (curves, reduction) = (around.curves, around.reduction);
    match kind {
        EffectKind::Gate => gate(ui, &mut effects.gate, curves, reduction.gate),
        EffectKind::Equalizer => view.show(ui, &mut effects.eq, curves, around.sample_rate),
        EffectKind::Compressor => {
            let settings = &mut effects.compressor;
            compressor(ui, settings, curves, reduction.compressor, around.drivers);
        }
        EffectKind::Saturation => saturation(ui, &mut effects.saturation, curves),
        EffectKind::Chorus => chorus(ui, &mut effects.chorus, curves),
        EffectKind::Phaser => phaser(ui, &mut effects.phaser, curves),
        EffectKind::Tremolo => tremolo(ui, &mut effects.tremolo, curves),
        EffectKind::Echo => echo(ui, &mut effects.echo, curves),
        EffectKind::Reverb => reverb(ui, &mut effects.reverb, curves),
    }
}

fn sweep_time(time: SweepTime) -> &'static str {
    match time {
        SweepTime::Sixteenth => "Double croche",
        SweepTime::EighthTriplet => "Croche de triolet",
        SweepTime::Eighth => "Croche",
        SweepTime::Quarter => "Noire",
        SweepTime::Half => "Blanche",
        SweepTime::Whole => "Ronde",
        SweepTime::TwoWholes => "Deux rondes",
        SweepTime::FourWholes => "Quatre rondes",
    }
}

/// Vitesse d'une oscillation, sur deux lignes.
fn sweep(ui: &mut Ui, settings: &mut Sweep, param: EffectParam, curves: &[Automation]) {
    ui.label("Au tempo");
    ui.checkbox(&mut settings.synced, "")
        .on_hover_text("L'oscillation tombe sur les temps, au même endroit à chaque lecture");
    ui.end_row();
    if settings.synced {
        ui.label("Période");
        ComboBox::from_id_salt("sweep time")
            .selected_text(sweep_time(settings.time))
            .show_ui(ui, |ui| {
                for time in SweepTime::ALL {
                    ui.selectable_value(&mut settings.time, time, sweep_time(time));
                }
            });
    } else {
        let rate = Slider::new(&mut settings.rate_hz, SWEEP_RANGE)
            .logarithmic(true)
            .fixed_decimals(2)
            .suffix(" Hz");
        effect_slider(ui, curves, param, rate);
    }
    ui.end_row();
}

fn chorus(ui: &mut Ui, settings: &mut ChorusSettings, curves: &[Automation]) {
    Grid::new("chorus").num_columns(2).show(ui, |ui| {
        sweep(ui, &mut settings.sweep, EffectParam::ChorusRate, curves);
        for (param, value) in [
            (EffectParam::ChorusDepth, &mut settings.depth),
            (EffectParam::ChorusMix, &mut settings.mix),
        ] {
            effect_slider(ui, curves, param, percent(value, MIX_RANGE));
            ui.end_row();
        }
    });
}

fn phaser(ui: &mut Ui, settings: &mut PhaserSettings, curves: &[Automation]) {
    Grid::new("phaser").num_columns(2).show(ui, |ui| {
        sweep(ui, &mut settings.sweep, EffectParam::PhaserRate, curves);
        for (param, value, range) in [
            (EffectParam::PhaserDepth, &mut settings.depth, MIX_RANGE),
            (
                EffectParam::PhaserFeedback,
                &mut settings.feedback,
                FEEDBACK_RANGE,
            ),
            (EffectParam::PhaserMix, &mut settings.mix, MIX_RANGE),
        ] {
            effect_slider(ui, curves, param, percent(value, range));
            ui.end_row();
        }
    });
}

fn tremolo(ui: &mut Ui, settings: &mut TremoloSettings, curves: &[Automation]) {
    Grid::new("tremolo").num_columns(2).show(ui, |ui| {
        sweep(ui, &mut settings.sweep, EffectParam::TremoloRate, curves);
        let depth = percent(&mut settings.depth, MIX_RANGE);
        effect_slider(ui, curves, EffectParam::TremoloDepth, depth);
        ui.end_row();
    });
    ui.checkbox(&mut settings.alternate, "Balancer de gauche à droite");
}

/// Curseur bloqué si une courbe le conduit.
pub fn effect_slider(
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

fn compressor(
    ui: &mut Ui,
    settings: &mut CompressorSettings,
    curves: &[Automation],
    reduction: f32,
    drivers: &[(usize, String)],
) {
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
