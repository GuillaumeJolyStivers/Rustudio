//! Boutons d'un contrôleur MIDI liés à des réglages du projet.

use daw_core::{tr, trf};
use std::collections::HashMap;

use daw_core::Strip;
use daw_io::Knob;
use eframe::egui::{Align2, Context, Grid, Id, Response, ScrollArea, Ui, Window, vec2};
use serde::{Deserialize, Serialize};

use crate::automation::{Key, Scale, Shown, Target};
use crate::project::{PluginSlot, Project};
use crate::{automation, sound_params};

/// Écart, en part de la course, où un bouton prend un réglage sans saut audible.
const CATCH: f32 = 0.03;

/// Réglage d'une tranche, suivi par un bouton.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub knob: Knob,
    pub target: Target,
}

/// Réglage d'un plugin, suivi par un bouton. Rangé avec le plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginLink {
    pub knob: Knob,
    pub id: u32,
    pub name: String,
    pub min: f32,
    pub max: f32,
    #[serde(default)]
    pub stepped: bool,
}

impl PluginLink {
    fn shown(&self, slot: u64) -> Shown {
        Shown {
            key: Key::Plugin(slot, self.id),
            name: self.name.clone(),
            scale: Scale {
                min: self.min,
                max: self.max,
                progress: daw_core::sound::Scale::Linear,
                stepped: self.stepped,
            },
            rest: self.min,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.min.is_finite() && self.max.is_finite() && self.min < self.max
    }
}

/// Réglage d'une tranche, prêt à montrer.
pub fn shown(project: &Project, strip: Strip, target: Target) -> Shown {
    let name = match target {
        Target::Volume => "Volume".to_owned(),
        Target::Pan => tr!("Panoramique", "Pan").to_owned(),
        Target::Send(bus) => {
            let bus = project.buses.get(bus).map_or("?", |bus| bus.name.as_str());
            trf!("Départ {bus}", "Send {bus}")
        }
        Target::Effect(param) => {
            let title = crate::effects::title(param.kind());
            format!("{title} : {}", automation::effect_name(param))
        }
        Target::Sound(param) => sound_params::full_name(param),
    };
    Shown {
        key: Key::Strip(target),
        name,
        scale: target.scale(),
        rest: project.setting(strip, target),
    }
}

/// Un bus vient de disparaître : les départs des suivants changent de rang.
pub fn remove_bus(links: &mut Vec<Link>, removed: usize) {
    links.retain(|link| link.target != Target::Send(removed));
    for link in links {
        if let Target::Send(bus) = &mut link.target
            && *bus > removed
        {
            *bus -= 1;
        }
    }
}

impl Project {
    fn links_mut(&mut self, strip: Strip) -> Option<&mut Vec<Link>> {
        match strip {
            Strip::Track(index) => self.tracks.get_mut(index).map(|track| &mut track.links),
            Strip::Bus(index) => self.buses.get_mut(index).map(|bus| &mut bus.links),
            Strip::Master => Some(&mut self.master.links),
        }
    }

    /// Tous les boutons liés, avec leur réglage.
    pub fn links(&self) -> Vec<(&Knob, Strip, Shown)> {
        let tracks = self.tracks.iter().enumerate();
        let tracks = tracks.map(|(index, track)| (Strip::Track(index), &track.links));
        let buses = self.buses.iter().enumerate();
        let buses = buses.map(|(index, bus)| (Strip::Bus(index), &bus.links));
        let strips = tracks
            .chain(buses)
            .chain([(Strip::Master, &self.master.links)]);
        let mut found = Vec::new();
        for (strip, links) in strips {
            for link in links {
                found.push((&link.knob, strip, shown(self, strip, link.target)));
            }
            for slot in self.strip_plugins(strip) {
                for link in &slot.links {
                    found.push((&link.knob, strip, link.shown(slot.id)));
                }
            }
        }
        found
    }

    /// Oublie ce que suit ce bouton.
    pub fn unlink(&mut self, knob: &Knob) {
        let tracks = self.tracks.iter_mut().map(|track| &mut track.links);
        let buses = self.buses.iter_mut().map(|bus| &mut bus.links);
        for links in tracks.chain(buses).chain([&mut self.master.links]) {
            links.retain(|link| link.knob != *knob);
        }
        for slot in self.plugins_mut() {
            slot.links.retain(|link| link.knob != *knob);
        }
    }

    /// Lie ce bouton à un réglage. Chacun n'a qu'un seul bouton, et chaque bouton qu'un
    /// seul réglage.
    pub fn link(&mut self, knob: Knob, strip: Strip, shown: &Shown) {
        self.unlink(&knob);
        match shown.key {
            Key::Strip(target) => {
                if let Some(links) = self.links_mut(strip) {
                    links.retain(|link| link.target != target);
                    links.push(Link { knob, target });
                }
            }
            Key::Plugin(slot, id) => {
                if let Some(slot) = self.plugins_mut().find(|known| known.id == slot) {
                    slot.links.retain(|link| link.id != id);
                    slot.links.push(PluginLink {
                        knob,
                        id,
                        name: shown.name.clone(),
                        min: shown.scale.min,
                        max: shown.scale.max,
                        stepped: shown.scale.stepped,
                    });
                }
            }
        }
    }
}

/// Une copie ne doit pas suivre les mêmes boutons que l'original.
pub fn forget<'a>(links: &mut Vec<Link>, slots: impl Iterator<Item = &'a mut PluginSlot>) {
    links.clear();
    slots.for_each(|slot| slot.links.clear());
}

/// Dernière position d'un bouton.
#[derive(Clone, Copy)]
struct Position {
    /// Hauteur, de 0 à 1.
    height: f32,
    /// Hauteur donnée au réglage, s'il suivait le bouton.
    applied: Option<f32>,
}

/// Empêche un réglage de sauter : un bouton le prend en passant par sa valeur.
#[derive(Default)]
pub struct Pickup {
    positions: HashMap<Knob, Position>,
}

impl Pickup {
    /// Vrai si le réglage, à `current`, doit suivre le bouton, à présent à `height`.
    pub fn turn(&mut self, knob: &Knob, height: f32, current: f32) -> bool {
        let before = self.positions.get(knob).copied();
        let held = before
            .and_then(|before| before.applied)
            .is_some_and(|applied| (applied - current).abs() < CATCH);
        let crossed =
            before.is_some_and(|before| (before.height - current) * (height - current) <= 0.0);
        let follows = held || crossed || (height - current).abs() < CATCH;
        let position = Position {
            height,
            applied: follows.then_some(height),
        };
        self.positions.insert(knob.clone(), position);
        follows
    }

    /// Un bouton qui vient d'être lié prend son réglage tout de suite.
    pub fn take(&mut self, knob: &Knob, current: f32) {
        let position = Position {
            height: current,
            applied: Some(current),
        };
        self.positions.insert(knob.clone(), position);
    }
}

/// Réglage qui attend qu'on tourne un bouton.
#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    pub strip: Strip,
    pub shown: Shown,
}

fn request() -> Id {
    Id::unique("lier un bouton")
}

/// Demande à lier ce réglage : la fenêtre principale la relève à l'image suivante.
pub fn ask(ui: &Ui, strip: Strip, shown: Shown) {
    ui.data_mut(|data| data.insert_temp(request(), Some(Waiting { strip, shown })));
}

pub fn asked(ctx: &Context) -> Option<Waiting> {
    ctx.data_mut(|data| data.remove_temp::<Option<Waiting>>(request()))
        .flatten()
}

/// Clic droit sur un curseur : le lier à un bouton.
pub fn offer(response: &Response, project: &mut Project, strip: Strip, target: Target) {
    response.context_menu(|ui| menu(ui, project, strip, &shown(project, strip, target)));
}

/// Entrées de menu d'un réglage.
pub fn menu(ui: &mut Ui, project: &mut Project, strip: Strip, shown: &Shown) {
    if ui
        .button(tr!(
            "Lier à un bouton du contrôleur…",
            "Link to a controller knob…"
        ))
        .clicked()
    {
        ask(ui, strip, shown.clone());
        ui.close();
    }
    let links = project.links();
    let known = links
        .iter()
        .find(|(_, place, linked)| *place == strip && linked.key == shown.key)
        .map(|(knob, ..)| (*knob).clone());
    if let Some(knob) = known
        && ui
            .button(trf!("Délier ({})", "Unlink ({})"; name(&knob)))
            .clicked()
    {
        project.unlink(&knob);
        ui.close();
    }
}

pub fn name(knob: &Knob) -> String {
    let Knob {
        device,
        channel,
        number,
    } = knob;
    trf!("{device}, bouton {number}, canal {}", "{device}, knob {number}, channel {}"; channel + 1)
}

/// Fenêtre qui attend un bouton. Vrai si l'attente est abandonnée.
pub fn waiting_window(
    ctx: &Context,
    project: &Project,
    waiting: &Waiting,
    devices: &[String],
) -> bool {
    let mut abandoned = false;
    Window::new(tr!("Lier un bouton", "Link a knob"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .show(ctx, |ui| {
            let strip = project.strip_name(waiting.strip).unwrap_or("?");
            ui.label(trf!("Réglage : {strip}, {}", "Setting: {strip}, {}"; waiting.shown.name));
            if devices.is_empty() {
                ui.label(tr!(
                    "Aucun contrôleur MIDI branché.",
                    "No MIDI controller plugged in."
                ));
            } else {
                ui.strong(tr!(
                    "Tournez un bouton ou bougez un curseur du contrôleur.",
                    "Turn a knob or move a fader on the controller."
                ));
                ui.weak(devices.join(", "));
            }
            abandoned = ui.button(tr!("Annuler", "Cancel")).clicked();
        });
    abandoned
}

/// Liste des boutons liés.
pub fn list(ui: &mut Ui, project: &mut Project) {
    let links = project.links();
    if links.is_empty() {
        ui.weak(tr!("Aucun bouton lié. Clic droit sur un volume ou un panoramique, ou \
                     bouton A d'une tranche pour tous ses réglages.", "No linked knob. Right-click a volume or \
                                                                       a pan, or the A button of a strip for \
                                                                       all its settings."));
        return;
    }
    let mut removed = None;
    ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
        Grid::new("links")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                for (knob, strip, shown) in links {
                    ui.label(name(knob));
                    let strip = project.strip_name(strip).unwrap_or("?");
                    ui.label(format!("{strip}, {}", shown.name));
                    if ui.button(tr!("Délier", "Unlink")).clicked() {
                        removed = Some(knob.clone());
                    }
                    ui.end_row();
                }
            });
    });
    if let Some(knob) = removed {
        project.unlink(&knob);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn knob(number: u8) -> Knob {
        Knob {
            device: "contrôleur".to_owned(),
            channel: 0,
            number,
        }
    }

    #[test]
    fn a_knob_takes_a_setting_when_it_reaches_it() {
        let mut pickup = Pickup::default();
        // Le réglage est au milieu, le bouton en bas.
        assert!(!pickup.turn(&knob(1), 0.1, 0.5));
        assert!(!pickup.turn(&knob(1), 0.3, 0.5));
        // Un mouvement rapide passe au-dessus.
        assert!(pickup.turn(&knob(1), 0.7, 0.5));
        assert!(pickup.turn(&knob(1), 0.2, 0.7));
        // Le réglage a changé autrement : le bouton l'a perdu.
        assert!(!pickup.turn(&knob(1), 0.25, 0.9));
        pickup.take(&knob(2), 0.5);
        assert!(pickup.turn(&knob(2), 1.0, 0.5));
    }

    #[test]
    fn links_follow_their_strips_and_stay_unique() {
        let mut project = Project::default();
        project.add_track();
        project.add_track();
        for name in ["Un", "Deux"] {
            project.buses.push(crate::project::Bus {
                name: name.to_owned(),
                ..Default::default()
            });
        }
        let send = shown(&project, Strip::Track(1), Target::Send(1));
        project.link(knob(1), Strip::Track(1), &send);
        let volume = shown(&project, Strip::Master, Target::Volume);
        project.link(knob(2), Strip::Master, &volume);
        project.remove_bus(0);
        let found = |project: &Project| -> Vec<_> {
            let links = project.links().into_iter();
            links
                .map(|(knob, strip, shown)| (knob.number, strip, shown.key))
                .collect()
        };
        assert_eq!(
            found(&project),
            [
                (1, Strip::Track(1), Key::Strip(Target::Send(0))),
                (2, Strip::Master, Key::Strip(Target::Volume)),
            ]
        );
        // Le même bouton ailleurs quitte son ancien réglage.
        let pan = shown(&project, Strip::Track(0), Target::Pan);
        project.link(knob(1), Strip::Track(0), &pan);
        // Et le même réglage n'a plus que son dernier bouton.
        project.link(knob(3), Strip::Track(0), &pan);
        assert_eq!(
            found(&project),
            [
                (3, Strip::Track(0), Key::Strip(Target::Pan)),
                (2, Strip::Master, Key::Strip(Target::Volume)),
            ]
        );
        // Une copie de la piste ne suit pas le bouton.
        assert!(project.duplicate_track(0));
        assert_eq!(project.links().len(), 2);
    }
}
