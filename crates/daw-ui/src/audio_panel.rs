//! Fenêtre de choix des périphériques audio.

use daw_core::{tr, trf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use daw_io::{AudioChoice, DeviceEntry, DeviceRef, Devices, InputChannels, list_devices};
use eframe::egui::{ComboBox, Context, Grid, Ui, Window};

/// Au-delà, seuls les canaux 1 à 64 sont proposés.
const MAX_CHANNELS: u16 = 64;
const BUFFER_SIZES: [u32; 7] = [64, 128, 256, 512, 1_024, 2_048, 4_096];

#[derive(Default)]
pub struct AudioPanel {
    open: bool,
    devices: Devices,
    /// Recherche en cours : certains pilotes sont lents à répondre.
    search: Option<Receiver<Result<Devices, String>>>,
    error: Option<String>,
}

impl AudioPanel {
    pub fn open(&mut self, ctx: &Context) {
        self.open = true;
        self.search(ctx);
    }

    fn search(&mut self, ctx: &Context) {
        if self.search.is_some() {
            return;
        }
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(list_devices().map_err(|error| error.to_string()));
            ctx.request_repaint();
        });
        self.search = Some(receiver);
    }

    fn poll(&mut self) {
        let Some(search) = &self.search else {
            return;
        };
        let result = match search.try_recv() {
            Err(TryRecvError::Empty) => return,
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => {
                Err(tr!("la recherche s'est arrêtée", "the search has stopped").to_owned())
            }
        };
        match result {
            Ok(devices) => {
                self.devices = devices;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        self.search = None;
    }

    /// Affiche la fenêtre et modifie `choice`. `engine_rate` sert à traduire les
    /// tailles de tampon en durées.
    pub fn show(
        &mut self,
        ctx: &Context,
        choice: &mut AudioChoice,
        engine_rate: Option<u32>,
        editable: bool,
    ) {
        self.poll();
        let mut open = self.open;
        Window::new(tr!("Périphériques audio", "Audio devices"))
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                if !editable {
                    ui.disable();
                }
                self.contents(ui, choice, engine_rate);
            });
        self.open = open;
    }

    fn contents(&mut self, ui: &mut Ui, choice: &mut AudioChoice, engine_rate: Option<u32>) {
        let devices = &self.devices;
        Grid::new("audio").num_columns(2).show(ui, |ui| {
            ui.label(tr!("Sortie", "Output"));
            let default = devices.default_output.as_deref();
            device_list(ui, "sortie", &mut choice.output, &devices.outputs, default);
            ui.end_row();

            ui.label(tr!("Entrée", "Input"));
            let default = devices.default_input.as_ref();
            let name = default.map(|entry| entry.device.name.as_str());
            if device_list(ui, "entree", &mut choice.input, &devices.inputs, name) {
                // Les canaux d'une autre carte n'ont pas le même sens.
                choice.channels = None;
            }
            ui.end_row();

            ui.label(tr!("Canaux d'entrée", "Input channels"));
            let entry = match &choice.input {
                Some(input) => devices.inputs.iter().find(|e| e.device.id == input.id),
                None => default,
            };
            channel_list(ui, &mut choice.channels, entry.map_or(0, |e| e.channels));
            ui.end_row();

            ui.label(tr!("Tampon", "Buffer"));
            buffer_list(ui, &mut choice.buffer, engine_rate);
            ui.end_row();
        });
        ui.weak(tr!(
            "Un tampon court réduit le retard ; un tampon long évite les coupures.",
            "A short buffer reduces delay; a long one avoids dropouts."
        ));
        if cfg!(windows) {
            ui.weak(tr!(
                "Windows impose environ 10 ms au moins.",
                "Windows imposes at least about 10 ms."
            ));
        }
        ui.horizontal(|ui| {
            if self.search.is_some() {
                ui.spinner();
                ui.label(tr!("Recherche", "Searching"));
            } else if ui
                .button(tr!("Actualiser la liste", "Refresh the list"))
                .on_hover_text(tr!(
                    "Après avoir branché ou débranché un périphérique",
                    "After plugging in or unplugging a device"
                ))
                .clicked()
            {
                self.search(ui.ctx());
            }
        });
        if let Some(error) = &self.error {
            ui.colored_label(
                ui.visuals().error_fg_color,
                trf!("Liste : {error}.", "List: {error}."),
            );
        }
    }
}

/// Renvoie vrai si le choix a changé.
fn device_list(
    ui: &mut Ui,
    id: &str,
    chosen: &mut Option<DeviceRef>,
    entries: &[DeviceEntry],
    default: Option<&str>,
) -> bool {
    let before = chosen.clone();
    let system = default.map_or_else(
        || tr!("Par défaut du système", "System default").to_owned(),
        |name| trf!("Par défaut du système ({name})", "System default ({name})"),
    );
    let text = chosen
        .as_ref()
        .map_or(system.as_str(), |device| device.name.as_str())
        .to_owned();
    ComboBox::from_id_salt(id)
        .selected_text(text)
        .width(320.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(chosen, None, system);
            for DeviceEntry { device, .. } in entries {
                ui.selectable_value(chosen, Some(device.clone()), &device.name);
            }
        });
    *chosen != before
}

fn channel_list(ui: &mut Ui, chosen: &mut Option<InputChannels>, available: u16) {
    ComboBox::from_id_salt(tr!("canaux", "channels"))
        .selected_text(channels_label(*chosen))
        .width(320.0)
        .show_ui(ui, |ui| {
            let options = channel_options(available).map(Some);
            for option in std::iter::once(None).chain(options) {
                ui.selectable_value(chosen, option, channels_label(option));
            }
        });
}

/// Chaque canal seul, puis chaque paire.
pub fn channel_options(available: u16) -> impl Iterator<Item = InputChannels> {
    let available = available.min(MAX_CHANNELS);
    let alone = (0..available).map(|first| InputChannels {
        first,
        stereo: false,
    });
    let pairs = (0..available / 2).map(|pair| InputChannels {
        first: pair * 2,
        stereo: true,
    });
    alone.chain(pairs)
}

pub fn channels_label(channels: Option<InputChannels>) -> String {
    match channels {
        None => tr!("Les premiers", "The first ones").to_owned(),
        Some(InputChannels { first, stereo }) if stereo => {
            trf!("{} et {} (stéréo)", "{} and {} (stereo)"; first + 1, first + 2)
        }
        Some(InputChannels { first, .. }) => format!("{} (mono)", first + 1),
    }
}

fn buffer_list(ui: &mut Ui, chosen: &mut Option<u32>, engine_rate: Option<u32>) {
    let label = |size: Option<u32>| match (size, engine_rate) {
        (None, _) => tr!("Automatique", "Automatic").to_owned(),
        (Some(size), Some(rate)) => {
            let milliseconds = f64::from(size) * 1_000.0 / f64::from(rate);
            trf!(
                "{size} échantillons ({milliseconds:.1} ms)",
                "{size} samples ({milliseconds:.1} ms)"
            )
        }
        (Some(size), None) => trf!("{size} échantillons", "{size} samples"),
    };
    ComboBox::from_id_salt("tampon")
        .selected_text(label(*chosen))
        .width(320.0)
        .show_ui(ui, |ui| {
            for size in std::iter::once(None).chain(BUFFER_SIZES.map(Some)) {
                ui.selectable_value(chosen, size, label(size));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_channel_and_pair_is_offered() {
        let labels = |count| -> Vec<String> {
            channel_options(count)
                .map(|option| channels_label(Some(option)))
                .collect()
        };
        assert!(labels(0).is_empty());
        assert_eq!(labels(1), ["1 (mono)"]);
        assert_eq!(
            labels(3),
            ["1 (mono)", "2 (mono)", "3 (mono)", "1 et 2 (stéréo)"]
        );
        assert_eq!(labels(500).len(), 96);
    }
}
