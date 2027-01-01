//! Tranche de mixage d'une piste, affichée à gauche de son couloir.

use daw_core::effects::EffectSettings;
use daw_core::{MAX_TRACKS, Strip};
use daw_core::{lang::Text, tr, trf};
use daw_io::InputChannels;
use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{
    Button, Color32, Grid, Key, Label, PointerButton, Popup, Response, RichText, Sense, Slider,
    Stroke, StrokeKind, TextEdit, Ui, vec2,
};

use crate::audio_panel::{channel_options, channels_label};
use crate::automation::{self, Curves, Target};
use crate::folders::{Folder, PALETTE};
use crate::links;
use crate::names::{Says, named};
use crate::peak_meter::PeakMeter;
use crate::plugins::Plugins;
use crate::project::{GAIN_CEILING_DB, GAIN_FLOOR_DB, PluginSlot, Project, Track};

/// Explique un curseur bloqué.
pub const DRIVEN: Text = Text(
    "Suit sa courbe : modifiez-la avec le bouton A",
    "Follows its curve: edit it with the A button",
);

const MUTE_COLOR: Color32 = Color32::from_rgb(215, 95, 80);
const EFFECTS_COLOR: Color32 = Color32::from_rgb(110, 175, 230);
const ARM_COLOR: Color32 = Color32::from_rgb(230, 70, 70);
pub const SOLO_COLOR: Color32 = Color32::from_rgb(225, 180, 60);

/// Ce que toutes les tranches ont en commun.
pub struct Panel<'a> {
    pub plugins: &'a Plugins,
    /// Courbe montrée pour chaque tranche.
    pub curves: &'a mut Curves,
    /// Tranche dont les effets sont ouverts.
    pub editing: &'a mut Option<Strip>,
    /// En secondes : un réglage suit sa courbe à l'écran aussi.
    pub playhead: f64,
    /// Canaux de l'entrée ouverte ; 0 si elle ne l'a pas encore été.
    pub inputs: u16,
    /// Les prises de la piste sont dépliées ; `None` si elle n'en a pas.
    pub takes: Option<bool>,
}

/// Ce que l'utilisateur demande pour une piste entière.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrackAction {
    Remove,
    /// Commence à la déplacer en la tirant par son nom.
    Grab,
    MoveUp,
    MoveDown,
    Duplicate,
    /// Choisit sa couleur ; `None` : celle donnée d'office.
    Color(Option<u8>),
    /// La range dans un nouveau dossier.
    NewFolder,
    IntoFolder(u64),
    LeaveFolder,
    /// En fait un modèle.
    Template,
    Freeze,
    Thaw,
    /// Déplie ou replie ses prises.
    Takes,
}

/// Dessine la tranche d'une piste.
pub fn show(
    ui: &mut Ui,
    project: &mut Project,
    index: usize,
    meter: &PeakMeter,
    armed: &mut bool,
    panel: &mut Panel,
) -> (Option<TrackAction>, Option<Response>) {
    let mut action = None;
    let mut title = None;
    let strip = Strip::Track(index);
    let menu = TrackMenu {
        up: project.next_spot(index, true).is_some(),
        down: project.next_spot(index, false).is_some(),
        room: project.tracks.len() < MAX_TRACKS,
        takes: panel.takes,
        folders: &project.folders,
    };
    let track = &mut project.tracks[index];
    let driven = |target| automation::driven(&track.automation, target, panel.playhead);
    let (driven_gain, driven_pan) = (driven(Target::Volume), driven(Target::Pan));
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.horizontal(|ui| {
        let name_width = ui.available_width() - 128.0;
        ui.scope(|ui| {
            ui.set_width(name_width);
            let hint = tr!(
                "Glisser pour déplacer, clic droit pour le reste",
                "Drag to move, right-click for more"
            );
            if let Some(response) = name(ui, &mut track.name, hint) {
                if response.drag_started_by(PointerButton::Primary) {
                    action = Some(TrackAction::Grab);
                }
                Popup::context_menu(&response)
                    .show(|ui| action = track_menu(ui, track, &menu).or(action));
                let spoken = trf!("Piste {}, {}", "Track {}, {}"; index + 1, track.name);
                named(&response, &spoken);
                title = Some(response);
            }
        });
        let hint = if track.is_midi() {
            tr!(
                "Armer : le clavier MIDI joue cette piste et s'y enregistre",
                "Arm: the MIDI keyboard plays this track and records on it"
            )
        } else {
            tr!(
                "Armer pour l'enregistrement. Clic droit : choisir l'entrée de cette piste",
                "Arm for recording. Right-click: choose the input of this track"
            )
        };
        let record = toggle(ui, armed, "R", hint, ARM_COLOR);
        if !track.is_midi() {
            Popup::context_menu(&record).show(|ui| input_menu(ui, &mut track.input, panel.inputs));
        }
        mute_button(ui, &mut track.muted);
        toggle(ui, &mut track.soloed, "S", "Solo", SOLO_COLOR);
        if ui
            .small_button("×")
            .says(tr!("Supprimer la piste", "Delete the track"))
            .clicked()
        {
            action = Some(TrackAction::Remove);
        }
    });

    // Dans un dossier, la tranche est en retrait, donc plus étroite.
    let width = ui.available_width();
    ui.spacing_mut().slider_width = width - 100.0;
    ui.horizontal(|ui| {
        ui.weak("Vol");
        let response = volume(ui, &mut project.tracks[index].gain_db, driven_gain);
        links::offer(&response, project, strip, Target::Volume);
    });
    ui.horizontal(|ui| {
        ui.weak("Pan");
        // La place de deux boutons à droite.
        ui.spacing_mut().slider_width = width - 156.0;
        let track = &mut project.tracks[index];
        let response = pan_slider(ui, &mut track.pan, driven_pan);
        let active = has_effects(&track.effects, &track.plugins);
        links::offer(&response, project, strip, Target::Pan);
        effects_button(ui, active, strip, panel.editing);
        automation::button(ui, project, strip, panel.plugins, panel.curves);
    });
    meter.show_compact(ui);
    (action, title)
}

/// Entrée enregistrée par une piste audio.
fn input_menu(ui: &mut Ui, input: &mut Option<InputChannels>, available: u16) {
    ui.weak(tr!("Entrée de cette piste", "Input of this track"));
    ui.selectable_value(
        input,
        None,
        tr!(
            "Celle des réglages audio",
            "The one from the audio settings"
        ),
    );
    if available == 0 {
        ui.weak(tr!(
            "Armez la piste pour voir les autres",
            "Arm the track to see the others"
        ));
    }
    for option in channel_options(available).map(Some) {
        ui.selectable_value(input, option, channels_label(option));
    }
}

/// Pastilles de la palette. Renvoie la couleur choisie.
pub fn color_menu(ui: &mut Ui, current: Option<u8>) -> Option<Option<u8>> {
    let mut chosen = None;
    Grid::new("colors").spacing(vec2(5.0, 5.0)).show(ui, |ui| {
        for (rank, (name, color)) in (0..).zip(PALETTE) {
            let (rect, response) = ui.allocate_exact_size(vec2(24.0, 20.0), Sense::click());
            ui.painter().rect_filled(rect, 4, color);
            if current == Some(rank) || response.hovered() {
                let line = Stroke::new(2.0, ui.visuals().strong_text_color());
                ui.painter().rect_stroke(rect, 4, line, StrokeKind::Outside);
            }
            if response.says(name.get()).clicked() {
                chosen = Some(Some(rank));
                ui.close();
            }
            if rank % 4 == 3 {
                ui.end_row();
            }
        }
    });
    if ui
        .add_enabled(
            current.is_some(),
            Button::new(tr!("Couleur d'office", "Automatic colour")),
        )
        .clicked()
    {
        chosen = Some(None);
    }
    chosen
}

/// Ce que le menu d'une piste doit savoir du projet.
struct TrackMenu<'a> {
    up: bool,
    down: bool,
    /// Il reste de la place pour une piste.
    room: bool,
    takes: Option<bool>,
    folders: &'a [Folder],
}

fn track_menu(ui: &mut Ui, track: &Track, menu: &TrackMenu) -> Option<TrackAction> {
    let mut chosen = None;
    ui.menu_button(tr!("Couleur", "Colour"), |ui| {
        chosen = color_menu(ui, track.color).map(TrackAction::Color);
    });
    ui.menu_button(tr!("Dossier", "Folder"), |ui| {
        if ui
            .button(tr!("Nouveau dossier", "New folder"))
            .on_hover_text(tr!(
                "Avec les pistes des clips choisis, si celle-ci en fait partie",
                "With the tracks of the selected clips, if this one is among them"
            ))
            .clicked()
        {
            chosen = Some(TrackAction::NewFolder);
        }
        for folder in menu.folders {
            let inside = track.folder == Some(folder.id);
            if ui.selectable_label(inside, &folder.name).clicked() && !inside {
                chosen = Some(TrackAction::IntoFolder(folder.id));
            }
        }
        if track.folder.is_some()
            && ui
                .button(tr!("Sortir du dossier", "Take out of the folder"))
                .clicked()
        {
            chosen = Some(TrackAction::LeaveFolder);
        }
    });
    let takes = menu.takes;
    let freeze = if track.frozen.is_some() {
        (
            TrackAction::Thaw,
            tr!("Dégeler", "Unfreeze"),
            true,
            tr!(
                "Rejoue les clips et les effets d'origine",
                "Plays the original clips and effects again"
            ),
        )
    } else {
        let hint = tr!(
            "Remplace la piste par son rendu audio : ses instruments et ses \
             effets ne demandent plus de calcul. La modifier la dégèle.",
            "Replaces the track with its rendered audio: its instruments and \
             effects no longer need computing. Editing it unfreezes it."
        );
        (TrackAction::Freeze, tr!("Geler", "Freeze"), true, hint)
    };
    for (action, name, enabled, hint) in [
        (
            TrackAction::Duplicate,
            tr!("Dupliquer", "Duplicate"),
            menu.room,
            tr!(
                "Avec ses clips, ses effets et ses plugins",
                "With its clips, effects and plugins"
            ),
        ),
        (
            TrackAction::Template,
            tr!("Enregistrer comme modèle…", "Save as template…"),
            true,
            tr!(
                "Son instrument, ses effets, ses plugins et ses bus, sans ses clips",
                "Its instrument, effects, plugins and buses, without its clips"
            ),
        ),
        (
            TrackAction::Takes,
            if takes == Some(true) {
                tr!("Masquer les prises", "Hide takes")
            } else {
                tr!("Montrer les prises", "Show takes")
            },
            takes.is_some(),
            tr!(
                "Sous la piste, une ligne par prise : glisser sur l'une d'elles la \
                 fait jouer à cet endroit",
                "Below the track, one line per take: drag over one of them to play it there"
            ),
        ),
        freeze,
        (
            TrackAction::MoveUp,
            tr!("Monter", "Move up"),
            menu.up,
            tr!(
                "Ou glisser le nom de la piste",
                "Or drag the name of the track"
            ),
        ),
        (
            TrackAction::MoveDown,
            tr!("Descendre", "Move down"),
            menu.down,
            tr!(
                "Ou glisser le nom de la piste",
                "Or drag the name of the track"
            ),
        ),
        (
            TrackAction::Remove,
            tr!("Supprimer", "Delete"),
            true,
            tr!("Avec tous ses clips", "With all its clips"),
        ),
    ] {
        if ui
            .add_enabled(enabled, Button::new(name))
            .on_hover_text(hint)
            .clicked()
        {
            chosen = Some(action);
        }
    }
    chosen
}

/// `driven` : valeur imposée par une courbe. Le curseur la montre et ne se règle plus.
pub fn pan_slider(ui: &mut Ui, pan: &mut f32, driven: Option<f32>) -> Response {
    let mut shown = driven.unwrap_or(*pan);
    let slider = Slider::new(&mut shown, -1.0..=1.0)
        .custom_formatter(|pan, _| format_pan(pan))
        .custom_parser(parse_pan);
    let response = ui
        .add_enabled(driven.is_none(), slider)
        .on_disabled_hover_text(DRIVEN.get());
    if driven.is_none() {
        *pan = if response.double_clicked() {
            0.0
        } else {
            shown
        };
    }
    response
}

pub fn mute_button(ui: &mut Ui, muted: &mut bool) {
    toggle(ui, muted, "M", tr!("Muet", "Mute"), MUTE_COLOR);
}

pub fn has_effects(effects: &EffectSettings, plugins: &[PluginSlot]) -> bool {
    effects.is_active() || plugins.iter().any(|slot| slot.enabled)
}

/// Ouvre ou ferme les réglages d'une tranche. Coloré si un effet est actif.
pub fn effects_button(ui: &mut Ui, active: bool, strip: Strip, editing: &mut Option<Strip>) {
    let mut button = Button::selectable(*editing == Some(strip), "FX");
    if active {
        button =
            Button::new(RichText::new("FX").color(Color32::BLACK).strong()).fill(EFFECTS_COLOR);
    }
    if ui
        .add(button)
        .says(tr!(
            "Plugins et effets ; pour une piste, sortie et départs",
            "Plugins and effects; for a track, output and sends"
        ))
        .clicked()
    {
        *editing = (*editing != Some(strip)).then_some(strip);
    }
}

/// Saisie d'un nouveau nom.
#[derive(Clone)]
struct Renaming {
    text: String,
    focused: bool,
}

/// Nom de la piste ; double-clic pour le modifier. Entrée ou clic ailleurs
/// valide, Échap abandonne. `more` complète l'aide. Renvoie la réponse du nom, qui
/// peut aussi être tiré ; rien pendant la saisie.
pub fn name(ui: &mut Ui, name: &mut String, more: &str) -> Option<Response> {
    let id = ui.scope_id().with("rename");
    let Some(mut renaming) = ui.data(|data| data.get_temp::<Renaming>(id)) else {
        let label = Label::new(RichText::new(name.as_str()).strong())
            .truncate()
            .selectable(false)
            .sense(Sense::click_and_drag());
        let hint = trf!(
            "{name}\nDouble-clic pour renommer\n{more}",
            "{name}\nDouble-click to rename\n{more}"
        );
        let response = ui.add(label).on_hover_text(hint.trim_end());
        if response.double_clicked() {
            let renaming = Renaming {
                text: name.clone(),
                focused: false,
            };
            ui.data_mut(|data| data.insert_temp(id, renaming));
        }
        return Some(response);
    };
    let mut output = TextEdit::singleline(&mut renaming.text)
        .desired_width(f32::INFINITY)
        .show(ui);
    let response = output.response.response;
    if !renaming.focused {
        renaming.focused = true;
        response.request_focus();
        // Taper remplace l'ancien nom.
        let end = CCursor::new(renaming.text.chars().count());
        let all = CCursorRange::two(CCursor::new(0), end);
        output.state.cursor.set_char_range(Some(all));
        output.state.store(ui.ctx(), response.id);
    } else if !response.has_focus() {
        let cancelled = ui.input(|input| input.key_pressed(Key::Escape));
        let text = renaming.text.trim();
        if !cancelled && !text.is_empty() {
            *name = text.to_owned();
        }
        ui.data_mut(|data| data.remove::<Renaming>(id));
        return None;
    }
    ui.data_mut(|data| data.insert_temp(id, renaming));
    None
}

/// Curseur de volume ; double-clic pour revenir à 0 dB. `driven` : valeur imposée
/// par une courbe.
pub fn volume(ui: &mut Ui, db: &mut f32, driven: Option<f32>) -> Response {
    let mut shown = driven.unwrap_or(*db);
    let response = ui
        .add_enabled_ui(driven.is_none(), |ui| gain_slider(ui, &mut shown))
        .inner;
    if driven.is_none() {
        *db = if response.double_clicked() {
            0.0
        } else {
            shown
        };
    }
    response
}

/// Curseur en dB.
pub fn gain_slider(ui: &mut Ui, db: &mut f32) -> Response {
    let slider = Slider::new(db, GAIN_FLOOR_DB..=GAIN_CEILING_DB).custom_formatter(|db, _| {
        if db <= f64::from(GAIN_FLOOR_DB) {
            "-∞ dB".to_owned()
        } else {
            format!("{db:+.1} dB")
        }
    });
    ui.add(slider).on_disabled_hover_text(DRIVEN.get())
}

pub fn toggle(ui: &mut Ui, value: &mut bool, label: &str, hint: &str, active: Color32) -> Response {
    let mut button = Button::selectable(*value, label);
    if *value {
        button = Button::selectable(true, RichText::new(label).color(Color32::BLACK).strong())
            .fill(active);
    }
    let response = ui.add(button).says(hint);
    if response.clicked() {
        *value = !*value;
    }
    response
}

pub fn format_pan(pan: f64) -> String {
    let percent = (pan * 100.0).round() as i32;
    match percent {
        0 => "C".to_owned(),
        1.. => trf!("D{percent}", "R{percent}"),
        _ => trf!("G{}", "L{}"; -percent),
    }
}

/// Lit ce que `format_pan` écrit, ou un pourcentage signé.
pub fn parse_pan(text: &str) -> Option<f64> {
    let text = text.trim().to_uppercase();
    let percent = if text == "C" {
        0.0
    } else if let Some(left) = text.strip_prefix(['G', 'L']) {
        -left.trim().parse::<f64>().ok()?
    } else {
        text.strip_prefix(['D', 'R'])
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
    use eframe::egui::{
        Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2,
    };

    /// Double-clique sur le nom, tape « Voix » puis appuie sur `key`.
    fn rename(key: Key) -> String {
        let ctx = Context::default();
        let mut track_name = "Piste".to_owned();
        let mut clock = 0.0;
        let mut frame = |events: Vec<Event>| {
            clock += 0.05;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 100.0))),
                time: Some(clock),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                name(ui, &mut track_name, "");
            })
            .drop_without_applying_deltas();
        };
        let pos = pos2(12.0, 12.0);
        let modifiers = Modifiers::NONE;
        let button = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        frame(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false, true, false] {
            frame(vec![button(pressed)]);
        }
        frame(vec![]);
        frame(vec![Event::Text(" Voix ".to_owned())]);
        frame(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        frame(vec![]);
        track_name
    }

    #[test]
    fn double_click_renames_and_escape_cancels() {
        assert_eq!(rename(Key::Enter), "Voix");
        assert_eq!(rename(Key::Escape), "Piste");
    }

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
