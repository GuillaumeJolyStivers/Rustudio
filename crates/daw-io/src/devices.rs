//! Périphériques audio présents, et ceux que l'utilisateur a choisis.

use std::ops::Range;

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{BufferSize, Device, SupportedBufferSize};
use serde::{Deserialize, Serialize};

use crate::stream::StreamError;

/// Périphérique retenu d'une session à l'autre.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRef {
    /// Identifiant du système.
    pub id: String,
    pub name: String,
}

/// Canaux de l'entrée à enregistrer, à partir de 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputChannels {
    pub first: u16,
    pub stereo: bool,
}

/// Réglage audio. `None` partout : ce que propose le système.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioChoice {
    pub output: Option<DeviceRef>,
    pub input: Option<DeviceRef>,
    /// `None` : les deux premiers canaux, ou le seul.
    pub channels: Option<InputChannels>,
    /// En échantillons, pour l'entrée et la sortie.
    pub buffer: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct DeviceEntry {
    pub device: DeviceRef,
    /// 0 si le périphérique ne répond pas.
    pub channels: u16,
}

/// Périphériques branchés.
#[derive(Debug, Clone, Default)]
pub struct Devices {
    pub outputs: Vec<DeviceEntry>,
    pub inputs: Vec<DeviceEntry>,
    pub default_output: Option<String>,
    /// Entrée par défaut, avec son nombre de canaux.
    pub default_input: Option<DeviceEntry>,
}

/// Interroge le système. Peut prendre plusieurs secondes : hors de l'interface.
pub fn list_devices() -> Result<Devices, StreamError> {
    let host = cpal::default_host();
    let mut devices = Devices {
        default_output: host
            .default_output_device()
            .and_then(|device| name(&device)),
        default_input: host
            .default_input_device()
            .and_then(|device| entry(&device, true)),
        ..Devices::default()
    };
    for device in host.devices()? {
        if device.supports_output() {
            devices.outputs.extend(entry(&device, false));
        }
        if device.supports_input() {
            devices.inputs.extend(entry(&device, true));
        }
    }
    Ok(devices)
}

fn name(device: &Device) -> Option<String> {
    Some(device.description().ok()?.name().to_owned())
}

fn entry(device: &Device, input: bool) -> Option<DeviceEntry> {
    let config = if input {
        device.default_input_config()
    } else {
        device.default_output_config()
    };
    Some(DeviceEntry {
        device: DeviceRef {
            id: device.id().ok()?.to_string(),
            name: name(device)?,
        },
        channels: config.map_or(0, |config| config.channels()),
    })
}

/// Le même appareil, demandé par son identifiant. Windows ouvre « la sortie du système » sur un
/// de ses threads de service, et refuse si un pilote ou un plugin y a changé le mode de COM ;
/// un appareil nommé s'ouvre sur le nôtre.
fn named(host: &cpal::Host, device: Device) -> Device {
    let found = device.id().ok().and_then(|id| host.device_by_id(&id));
    found.unwrap_or(device)
}

pub(crate) fn output_device(wanted: Option<&DeviceRef>) -> Result<Device, StreamError> {
    let host = cpal::default_host();
    match wanted {
        None => {
            let device = host.default_output_device().ok_or(StreamError::NoOutput)?;
            let works = device.default_output_config().is_ok();
            Ok(if works { device } else { named(&host, device) })
        }
        Some(wanted) => find(wanted, host.output_devices()?),
    }
}

pub(crate) fn input_device(wanted: Option<&DeviceRef>) -> Result<Device, StreamError> {
    let host = cpal::default_host();
    match wanted {
        None => {
            let device = host.default_input_device().ok_or(StreamError::NoInput)?;
            let works = device.default_input_config().is_ok();
            Ok(if works { device } else { named(&host, device) })
        }
        Some(wanted) => find(wanted, host.input_devices()?),
    }
}

/// Une carte USB branchée sur une autre prise peut changer d'identifiant : à
/// défaut, le nom suffit.
fn find(wanted: &DeviceRef, devices: impl Iterator<Item = Device>) -> Result<Device, StreamError> {
    let mut same_name = None;
    for device in devices {
        if device.id().is_ok_and(|id| id.to_string() == wanted.id) {
            return Ok(device);
        }
        if same_name.is_none() && name(&device).as_ref() == Some(&wanted.name) {
            same_name = Some(device);
        }
    }
    same_name.ok_or_else(|| StreamError::Missing(wanted.name.clone()))
}

/// Taille à demander au pilote, dans ce qu'il accepte.
pub(crate) fn buffer_size(wanted: Option<u32>, supported: &SupportedBufferSize) -> BufferSize {
    match (wanted, supported) {
        (Some(wanted), SupportedBufferSize::Range { min, max }) => {
            // Windows annonce une seule taille, sa période, mais accepte plus grand :
            // cela lui donne de l'avance contre les coupures.
            let max = if cfg!(windows) { u32::MAX } else { *max };
            BufferSize::Fixed(wanted.min(max).max(*min))
        }
        _ => BufferSize::Default,
    }
}

/// Canaux à garder. Un choix impossible sur ce périphérique est ignoré.
pub(crate) fn channel_range(wanted: Option<InputChannels>, available: u16) -> Range<usize> {
    let available = usize::from(available);
    wanted
        .map(|wanted| {
            let first = usize::from(wanted.first);
            first..first + if wanted.stereo { 2 } else { 1 }
        })
        .filter(|range| range.end <= available)
        .unwrap_or(0..available.clamp(1, 2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impossible_channels_fall_back_to_the_first_ones() {
        let choice = |first, stereo| Some(InputChannels { first, stereo });
        assert_eq!(channel_range(None, 1), 0..1);
        assert_eq!(channel_range(None, 8), 0..2);
        assert_eq!(channel_range(choice(2, true), 4), 2..4);
        assert_eq!(channel_range(choice(3, false), 4), 3..4);
        assert_eq!(channel_range(choice(3, true), 4), 0..2);
        assert_eq!(channel_range(choice(1, false), 1), 0..1);
    }

    #[test]
    fn buffer_sizes_respect_the_driver() {
        let range = SupportedBufferSize::Range { min: 480, max: 960 };
        assert_eq!(buffer_size(None, &range), BufferSize::Default);
        assert_eq!(buffer_size(Some(64), &range), BufferSize::Fixed(480));
        assert_eq!(buffer_size(Some(512), &range), BufferSize::Fixed(512));
        let largest = if cfg!(windows) { 4_096 } else { 960 };
        assert_eq!(buffer_size(Some(4_096), &range), BufferSize::Fixed(largest));
        let unknown = SupportedBufferSize::Unknown;
        assert_eq!(buffer_size(Some(256), &unknown), BufferSize::Default);
    }

    #[test]
    fn devices_can_be_listed_and_missing_ones_are_named() {
        // Une machine de test peut n'avoir aucun son.
        if let Ok(devices) = list_devices() {
            for entry in devices.outputs.iter().chain(&devices.inputs) {
                assert!(!entry.device.id.is_empty());
            }
        }
        let gone = DeviceRef {
            id: "absent".into(),
            name: "Carte débranchée".into(),
        };
        if let Err(StreamError::Missing(name)) = output_device(Some(&gone)) {
            assert_eq!(name, gone.name);
        }
    }
}
