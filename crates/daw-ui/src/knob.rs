//! Boutons rotatifs du créateur de sons, et mouvements que l'on tire jusqu'à eux.

use daw_core::lang::percent_sign;
use daw_core::{tr, trf};
use std::f32::consts::PI;

use daw_core::sound::{GlobalParam, Link, MAX_LINKS, Motion, Param, SoundSettings, SourceParam};
use eframe::egui::{
    Align2, Button, Color32, CursorIcon, FontId, Id, Key, LayerId, Order, Painter, Pos2, Response,
    Sense, Shape, Slider, Stroke, StrokeKind, TextEdit, Ui, WidgetInfo, pos2, vec2,
};

use crate::automation::Automation;
use crate::names::{Says, keep_arrows};
use crate::sound_params::{full_name, label, motion_name, parse, text};
use crate::sounds::is_driven;
use crate::strip::DRIVEN;

/// Place d'un bouton et de ses deux lignes de texte.
const SIZE: eframe::egui::Vec2 = vec2(62.0, 66.0);
const RADIUS: f32 = 15.0;
/// Angles des deux bouts de la course, depuis la droite, dans le sens des aiguilles.
const START: f32 = 0.75 * PI;
const SWEEP: f32 = 1.5 * PI;
/// Trajet de la souris pour toute la course.
const TRAVEL: f32 = 160.0;
pub const LINK_COLOR: Color32 = Color32::from_rgb(230, 150, 60);

/// Ce que les boutons d'une fenêtre lisent et demandent.
pub struct Knobs<'a> {
    pub sound: &'a mut SoundSettings,
    pub curves: &'a [Automation],
    /// Réglage dont la courbe est demandée.
    pub curve: &'a mut Option<Param>,
}

/// Réglage qui n'a de sens qu'en nombres entiers.
fn is_whole(param: Param) -> bool {
    matches!(param, Param::Source(_, SourceParam::Voices))
}

/// Réglage qui avance par demi-tons, sauf avec Maj.
fn is_pitch(param: Param) -> bool {
    matches!(
        param,
        Param::Source(_, SourceParam::Pitch) | Param::Global(GlobalParam::Pitch)
    )
}

impl Knobs<'_> {
    pub fn show(&mut self, ui: &mut Ui, param: Param) {
        let spec = param.spec();
        let driven = is_driven(self.curves, param);
        let (rect, response) = ui.allocate_exact_size(SIZE, Sense::click_and_drag());
        let held = response.id.with("course");
        let value = self.sound.get(param);
        let name = label(param).0;
        if !driven && response.double_clicked() {
            self.sound.set(param, spec.default);
        } else if !driven && response.dragged() {
            // Le trajet entier est gardé : arrondie, une valeur ne bougerait plus.
            let from = ui.data(|data| data.get_temp(held));
            let from = from.unwrap_or_else(|| spec.course(value));
            let (up, fine) = ui.input(|input| (-input.pointer.delta().y, input.modifiers.shift));
            let travel = if fine { TRAVEL * 8.0 } else { TRAVEL };
            let course = (from + up / travel).clamp(0.0, 1.0);
            ui.data_mut(|data| data.insert_temp(held, course));
            if course != from {
                let mut value = spec.value(course);
                if is_whole(param) || (is_pitch(param) && !fine) {
                    value = value.round();
                }
                self.sound.set(param, value);
            }
        }
        if response.has_focus() && !driven {
            keep_arrows(&response);
            let step = ui.input(|input| {
                let pressed = |key| input.num_presses(key) as f32;
                let up = pressed(Key::ArrowUp) + pressed(Key::ArrowRight);
                let down = pressed(Key::ArrowDown) + pressed(Key::ArrowLeft);
                (up - down) * if input.modifiers.shift { 0.1 } else { 1.0 }
            });
            if step != 0.0 {
                let low = spec.value(0.0);
                let high = spec.value(1.0);
                let moved = if is_whole(param) || is_pitch(param) {
                    value + if is_whole(param) { step.signum() } else { step }
                } else {
                    spec.value((spec.course(value) + step * 0.02).clamp(0.0, 1.0))
                };
                self.sound
                    .set(param, moved.clamp(low.min(high), low.max(high)));
            }
        }
        if response.drag_stopped() {
            ui.data_mut(|data| data.remove::<f32>(held));
        }
        if let Some(motion) = response.dnd_release_payload::<Motion>() {
            connect(self.sound, *motion, param);
        }
        let over = response.dnd_hover_payload::<Motion>().is_some();
        let value = self.sound.get(param);
        let written = text(param, value);
        self.paint(ui, rect.center_top(), &response, param, over);
        let mut hint = format!("{} : {written}", full_name(param));
        for link in self.sound.links.iter().filter(|link| link.to == param) {
            hint += &trf!("\nRelié à : {}", "\nLinked to: {}"; motion_name(link.from));
        }
        hint += if driven {
            "\n"
        } else {
            tr!(
                "\nGlisser pour régler, Maj pour plus de finesse\nDouble-clic : \
                 valeur d'origine\nClic droit : saisir, relier, automatiser",
                "\nDrag to adjust, Shift for finer control\nDouble-click: original \
                 value\nRight-click: type, link, automate"
            )
        };
        if driven {
            hint += DRIVEN.get();
        }
        response.widget_info(|| WidgetInfo::slider(!driven, f64::from(value), name));
        ui.ctx()
            .accesskit_node_builder(response.id, |node| node.set_value(written.as_str()));
        response.context_menu(|ui| self.menu(ui, param, driven));
        if response.hovered() && !driven {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical);
        }
        if !response.dragged() {
            response.on_hover_text(hint);
        }
    }

    fn paint(&self, ui: &Ui, top: Pos2, response: &Response, param: Param, over: bool) {
        let spec = param.spec();
        let value = self.sound.get(param);
        let course = spec.course(value);
        let visuals = ui.style().interact(response);
        let painter = ui.painter();
        let center = top + vec2(0.0, RADIUS + 5.0);
        let quiet = ui.visuals().widgets.inactive.bg_fill;
        arc(painter, center, RADIUS, [0.0, 1.0], Stroke::new(3.0, quiet));
        // La course part du milieu quand le réglage va de part et d'autre de zéro.
        let middle = if spec.min < 0.0 && spec.max > 0.0 {
            spec.course(0.0)
        } else {
            0.0
        };
        let accent = if is_driven(self.curves, param) {
            crate::automation::ACTIVE_COLOR
        } else {
            ui.visuals().selection.bg_fill
        };
        let span = [middle.min(course), middle.max(course)];
        arc(painter, center, RADIUS, span, Stroke::new(3.0, accent));
        for (rank, link) in (0_u8..3).zip(self.sound.links.iter().filter(|l| l.to == param)) {
            let reach = (course + link.amount).clamp(0.0, 1.0);
            let span = [course.min(reach), course.max(reach)];
            let radius = RADIUS + 3.5 + 2.0 * f32::from(rank);
            arc(painter, center, radius, span, Stroke::new(1.5, LINK_COLOR));
        }
        painter.circle_filled(center, RADIUS - 4.0, visuals.bg_fill);
        let tip = direction(course);
        let needle = [center + tip * 3.0, center + tip * (RADIUS - 4.0)];
        painter.line_segment(needle, Stroke::new(2.0, visuals.text_color()));
        if over {
            let stroke = Stroke::new(2.0, LINK_COLOR);
            let rect = response.rect.shrink(1.0);
            painter.rect_stroke(rect, 4.0, stroke, StrokeKind::Inside);
        }
        let write = |y: f32, text: &str, size: f32, color: Color32| {
            let font = FontId::proportional(size);
            let galley = painter.layout_no_wrap(text.to_owned(), font, color);
            // Un nom long se resserre plutôt que de déborder sur ses voisins.
            let font = FontId::proportional(size * (SIZE.x / galley.size().x).min(1.0));
            let at = pos2(center.x, top.y + y);
            painter.text(at, Align2::CENTER_TOP, text, font, color);
        };
        write(38.0, label(param).0, 11.5, ui.visuals().text_color());
        write(
            52.0,
            &text(param, value),
            10.5,
            ui.visuals().weak_text_color(),
        );
    }

    fn menu(&mut self, ui: &mut Ui, param: Param, driven: bool) {
        ui.strong(full_name(param));
        if !driven {
            ui.horizontal(|ui| {
                let held = ui.scope_id().with("saisie");
                let mut typed = ui
                    .data(|data| data.get_temp::<String>(held))
                    .unwrap_or_else(|| text(param, self.sound.get(param)));
                let field = ui.add(TextEdit::singleline(&mut typed).desired_width(80.0));
                let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                let clicked = ui.button(tr!("Régler", "Set")).clicked();
                let read = parse(param, &typed);
                ui.data_mut(|data| data.insert_temp(held, typed));
                if let Some(value) = read.filter(|_| entered || clicked) {
                    self.sound.set(param, value);
                    ui.data_mut(|data| data.remove::<String>(held));
                    ui.close();
                }
            });
            if ui
                .button(tr!("Valeur d'origine", "Original value"))
                .clicked()
            {
                self.sound.set(param, param.spec().default);
                ui.close();
            }
        }
        if ui
            .button(tr!("Automatiser", "Automate"))
            .on_hover_text(tr!(
                "Montre la courbe de ce réglage sur la timeline",
                "Shows the curve of this setting on the timeline"
            ))
            .clicked()
        {
            *self.curve = Some(param);
            ui.close();
        }
        let has_room = self.sound.links.len() < MAX_LINKS;
        ui.add_enabled_ui(has_room, |ui| {
            ui.menu_button(tr!("Relier à", "Link to"), |ui| {
                for motion in Motion::all() {
                    if ui.button(motion_name(motion)).clicked() {
                        connect(self.sound, motion, param);
                        ui.close();
                    }
                }
            });
        });
        let mut removed = None;
        for (rank, link) in self.sound.links.iter_mut().enumerate() {
            if link.to != param {
                continue;
            }
            ui.horizontal(|ui| {
                ui.label(motion_name(link.from));
                amount(ui, &mut link.amount);
                if ui.small_button("×").says(tr!("Délier", "Unlink")).clicked() {
                    removed = Some(rank);
                }
            });
        }
        if let Some(rank) = removed {
            self.sound.links.remove(rank);
        }
    }
}

/// Dose d'une liaison.
pub fn amount(ui: &mut Ui, amount: &mut f32) -> Response {
    ui.spacing_mut().slider_width = 90.0;
    let slider = Slider::new(amount, -1.0..=1.0)
        .custom_formatter(|value, _| format!("{:+.1}{}", value * 100.0, percent_sign()))
        .custom_parser(|text| {
            let text = text.trim().trim_end_matches('%').trim().replace(',', ".");
            Some(text.parse::<f64>().ok()? / 100.0)
        });
    ui.add(slider).on_hover_text(tr!(
        "Part de la course du réglage que ce mouvement ajoute",
        "Share of the setting's range that this movement adds"
    ))
}

/// Relie un mouvement à un réglage, d'une dose qui s'entend. Rien s'ils le sont déjà.
pub fn connect(sound: &mut SoundSettings, from: Motion, to: Param) {
    let known = |link: &Link| link.from == from && link.to == to && link.via.is_none();
    if sound.links.len() >= MAX_LINKS || sound.links.iter().any(known) {
        return;
    }
    let amount = if is_pitch(to) {
        let spec = to.spec();
        // Un quart de ton pour un vibrato, une octave pour une enveloppe.
        let semitones = match from {
            Motion::Lfo(_) => 0.5,
            _ => 12.0,
        };
        semitones / (spec.max - spec.min)
    } else {
        0.25
    };
    sound.links.push(Link {
        from,
        via: None,
        to,
        amount,
    });
}

/// Étiquette d'un mouvement, à tirer jusqu'à un bouton.
pub fn handle(ui: &mut Ui, motion: Motion) -> Response {
    let name = motion_name(motion);
    let button = Button::new(&name).sense(Sense::drag()).small();
    let response = ui.add(button.stroke(Stroke::new(1.0, LINK_COLOR)));
    response.dnd_set_drag_payload(motion);
    if response.dragged()
        && let Some(end) = ui.input(|input| input.pointer.latest_pos())
    {
        let layer = LayerId::new(Order::Tooltip, Id::unique("liaison tirée"));
        let painter = ui.ctx().layer_painter(layer);
        let start = response.rect.center();
        painter.line_segment([start, end], Stroke::new(2.0, LINK_COLOR));
        painter.circle_filled(end, 4.0, LINK_COLOR);
    }
    response.on_hover_text(tr!(
        "Tirez jusqu'à un réglage : ce mouvement le conduira",
        "Drag onto a setting: this movement will drive it"
    ))
}

fn direction(course: f32) -> eframe::egui::Vec2 {
    let angle = START + SWEEP * course;
    vec2(angle.cos(), angle.sin())
}

fn arc(painter: &Painter, center: Pos2, radius: f32, span: [f32; 2], stroke: Stroke) {
    if span[1] - span[0] < 1.0e-3 {
        return;
    }
    let count = ((span[1] - span[0]) * 32.0).ceil().max(2.0) as usize;
    let points = (0..=count).map(|index| {
        let course = span[0] + (span[1] - span[0]) * index as f32 / count as f32;
        center + radius * direction(course)
    });
    painter.add(Shape::line(points.collect(), stroke));
}

#[cfg(test)]
mod tests {
    use daw_core::sound::{EnvelopeParam, FilterParam};
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput, Rect};

    use super::*;

    /// Une fenêtre avec un bouton par réglage et un mouvement à tirer.
    struct Bench {
        ctx: Context,
        sound: SoundSettings,
        curves: Vec<Automation>,
        curve: Option<Param>,
        time: f64,
        handle: Pos2,
        places: Vec<Pos2>,
    }

    const PARAMS: [Param; 3] = [
        Param::Filter(0, FilterParam::Cutoff),
        Param::Source(0, SourceParam::Voices),
        Param::Global(GlobalParam::Pitch),
    ];

    impl Bench {
        fn new() -> Self {
            let mut bench = Self {
                ctx: Context::default(),
                sound: SoundSettings::default(),
                curves: Vec::new(),
                curve: None,
                time: 0.0,
                handle: Pos2::ZERO,
                places: Vec::new(),
            };
            bench.frame(Vec::new());
            bench.frame(Vec::new());
            bench
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 400.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let ctx = self.ctx.clone();
            let mut output = ctx.run_ui(input, |ui| {
                self.handle = handle(ui, Motion::Envelope(1)).rect.center();
                self.places.clear();
                let mut knobs = Knobs {
                    sound: &mut self.sound,
                    curves: &self.curves,
                    curve: &mut self.curve,
                };
                for param in PARAMS {
                    self.places.push(ui.cursor().min + vec2(30.0, 20.0));
                    knobs.show(ui, param);
                }
            });
            output.textures_delta.clear();
        }

        fn button(&mut self, pos: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }

        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![Event::PointerMoved(from)]);
            self.button(from, true);
            for step in 1..=10 {
                let at = from + (to - from) * step as f32 / 10.0;
                self.frame(vec![Event::PointerMoved(at)]);
            }
            self.button(to, false);
            // Loin du prochain clic : ce ne serait pas un double-clic.
            self.time += 2.0;
            self.frame(Vec::new());
        }
    }

    #[test]
    fn a_knob_turns_returns_and_snaps() {
        let mut bench = Bench::new();
        let [cutoff, voices, pitch] = PARAMS;
        let before = bench.sound.clone();
        let place = bench.places[0];
        bench.drag(place, place + vec2(0.0, 80.0));
        let hertz = bench.sound.get(cutoff);
        assert!((400.0..1_000.0).contains(&hertz), "{hertz}");
        let place = bench.places[1];
        bench.drag(place, place - vec2(0.0, 76.0));
        assert_eq!(bench.sound.get(voices), 4.0);
        let place = bench.places[2];
        bench.drag(place, place - vec2(0.0, 16.0));
        let semitones = bench.sound.get(pitch);
        assert!(semitones >= 5.0 && semitones.fract() == 0.0, "{semitones}");
        for place in bench.places.clone() {
            for _ in 0..2 {
                bench.button(place, true);
                bench.button(place, false);
            }
            bench.time += 2.0;
        }
        bench.frame(Vec::new());
        assert_eq!(bench.sound, before);
    }

    #[test]
    fn a_motion_dropped_on_a_knob_drives_it() {
        let mut bench = Bench::new();
        bench.drag(bench.handle, bench.places[0]);
        let [link] = bench.sound.links[..] else {
            panic!("{:?}", bench.sound.links);
        };
        assert_eq!((link.from, link.to), (Motion::Envelope(1), PARAMS[0]));
        // Une seconde fois : rien de plus. Ailleurs : rien.
        bench.drag(bench.handle, bench.places[0]);
        bench.drag(bench.handle, pos2(480.0, 380.0));
        assert_eq!(bench.sound.links.len(), 1);
    }

    #[test]
    fn a_driven_knob_stays_still() {
        let mut bench = Bench::new();
        bench.curves.push(Automation {
            target: crate::automation::Target::Sound(PARAMS[0]),
            points: Vec::new(),
        });
        let place = bench.places[0];
        bench.drag(place, place + vec2(0.0, 80.0));
        assert_eq!(bench.sound, SoundSettings::default());
    }

    #[test]
    fn links_stop_at_their_limit() {
        let mut sound = SoundSettings::default();
        for param in Param::all() {
            connect(&mut sound, Motion::Velocity, param);
        }
        assert_eq!(sound.links.len(), MAX_LINKS);
        let mut sound = SoundSettings::default();
        connect(
            &mut sound,
            Motion::Lfo(0),
            Param::Global(GlobalParam::Pitch),
        );
        connect(
            &mut sound,
            Motion::Touch,
            Param::Envelope(0, EnvelopeParam::Sustain),
        );
        assert!((sound.links[0].amount * 120.0 - 0.5).abs() < 1.0e-6);
        assert_eq!(sound.links[1].amount, 0.25);
    }
}
