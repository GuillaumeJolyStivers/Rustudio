//! Fait correspondre les plugins chargés à ceux du projet.
//!
//! L'interface décrit à chaque image ce qu'elle veut ; [`Rack::update`] charge,
//! installe, déplace ou retire. Une moitié audio doit être revenue du moteur avant
//! que son plugin change de place ou soit détruit : cela prend quelques images.

use daw_core::lang::Text;
use daw_core::{tr, trf};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use daw_core::{Command, Plugin, Strip};

use crate::PluginKey;
use crate::host::Waker;
use crate::instance::{Instance, Parameter};
use crate::library::Loaded;
use crate::presets::Preset;
use crate::state::PluginState;

/// Un geste est fini quand plus rien ne bouge aussi longtemps.
const HELD: Text = Text("laissé de côté", "set aside");
const SETTLE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Instrument d'une piste.
    Instrument(usize),
    /// Rang dans la chaîne d'une tranche.
    Effect(Strip, usize),
}

impl Place {
    fn command(self, plugin: Option<Box<dyn Plugin>>) -> Command {
        match self {
            Self::Instrument(track) => Command::SetInstrumentPlugin { track, plugin },
            Self::Effect(strip, slot) => Command::SetPlugin {
                strip,
                slot,
                plugin,
            },
        }
    }

    fn is_instrument(self) -> bool {
        matches!(self, Self::Instrument(_))
    }
}

/// Plugin voulu par le projet.
#[derive(Clone, Copy)]
pub struct Wanted<'a> {
    /// Désigne ce plugin d'une image à l'autre.
    pub id: u64,
    pub key: &'a PluginKey,
    pub name: &'a str,
    /// `None` : l'état d'origine.
    pub state: Option<&'a PluginState>,
    pub place: Place,
    pub enabled: bool,
}

struct Slot {
    id: u64,
    key: PluginKey,
    /// Ou la raison de son absence.
    instance: Result<Instance, String>,
    installed: Option<Place>,
    /// Retrait demandé au moteur.
    leaving: bool,
    /// Le plugin a demandé à être réactivé.
    restart: bool,
    original: Option<PluginState>,
    /// État que le projet connaît ; `None` : celui d'origine.
    known: Option<PluginState>,
    changed: Option<Instant>,
    /// Charger un état peut faire dire au plugin qu'il a changé : à ignorer.
    loaded: Option<Instant>,
}

pub struct Rack {
    waker: Waker,
    libraries: HashMap<PathBuf, Rc<Loaded>>,
    slots: Vec<Slot>,
    /// Retirés du projet ou utilisés par un export, à détruire une fois rendus.
    retired: Vec<Instance>,
    /// Ont fait planter Rustudio : jamais chargés. Un identifiant vide vise tout le fichier.
    held: Vec<PluginKey>,
    /// Aucun plugin n'est chargé, sauf ceux de `trusted`.
    all_held: bool,
    trusted: Vec<PluginKey>,
    /// Ceux du projet qui sont laissés de côté.
    held_ids: Vec<u64>,
}

impl Rack {
    /// `waker` réveille l'interface quand un plugin demande quelque chose.
    pub fn new(waker: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            waker: Arc::new(waker),
            libraries: HashMap::new(),
            slots: Vec::new(),
            retired: Vec::new(),
            held: Vec::new(),
            all_held: false,
            trusted: Vec::new(),
            held_ids: Vec::new(),
        }
    }

    /// Laisse ces plugins de côté. Ceux du projet gardent leur place et leurs réglages.
    pub fn hold(&mut self, keys: &[PluginKey]) {
        self.held.extend_from_slice(keys);
        self.trusted.retain(|known| !keys.contains(known));
    }

    /// Laisse de côté tous les plugins, ou seulement ceux de [`Self::hold`].
    pub fn hold_all(&mut self, all: bool) {
        self.all_held = all;
        self.trusted.clear();
    }

    pub fn holds_all(&self) -> bool {
        self.all_held
    }

    pub fn is_held(&self, key: &PluginKey) -> bool {
        let names = |held: &PluginKey| held.path == key.path && ["", &key.id].contains(&&*held.id);
        (self.all_held || self.held.iter().any(names)) && !self.trusted.contains(key)
    }

    /// Charge de nouveau ce plugin.
    pub fn release(&mut self, key: &PluginKey) {
        self.trusted.push(key.clone());
    }

    fn create(&mut self, key: &PluginKey) -> Result<Instance, String> {
        if self.is_held(key) {
            return Err(HELD.get().to_owned());
        }
        let library = match self.libraries.get(&key.path) {
            Some(library) => Rc::clone(library),
            None => {
                let library = Loaded::open(&key.path)?;
                self.libraries.insert(key.path.clone(), Rc::clone(&library));
                library
            }
        };
        Instance::create(&library, &key.id, Arc::clone(&self.waker))
    }

    /// Rapproche le moteur de `wanted`. `sample_rate` : `None` sans sortie audio.
    /// `movable` : faux tant que rien ne doit interrompre la lecture. Si `send`
    /// échoue, la suite est retentée au prochain appel. Renvoie les erreurs
    /// nouvelles.
    pub fn update<E>(
        &mut self,
        wanted: &[Wanted],
        sample_rate: Option<u32>,
        movable: bool,
        mut send: impl FnMut(Command) -> Result<(), E>,
    ) -> Vec<String> {
        let mut errors = Vec::new();
        for slot in &mut self.slots {
            if let Ok(instance) = &mut slot.instance {
                instance.pump();
                slot.restart |= instance.host.restart.swap(false, Ordering::AcqRel);
                if !instance.in_use() {
                    slot.installed = None;
                    slot.leaving = false;
                }
            }
        }
        for instance in &mut self.retired {
            instance.pump();
        }

        let (held, wanted): (Vec<Wanted>, Vec<Wanted>) =
            wanted.iter().partition(|wanted| self.is_held(wanted.key));
        self.held_ids = held.iter().map(|wanted| wanted.id).collect();
        let wanted = wanted.as_slice();
        self.reconcile(wanted, &mut errors);

        if movable {
            let target = |slot: &Slot| {
                let wanted = wanted
                    .iter()
                    .find(|wanted| wanted.id == slot.id && *wanted.key == slot.key)?;
                (wanted.enabled && !slot.restart).then_some(wanted.place)
            };
            // Libère d'abord les places, pour ne jamais retirer un nouveau venu.
            for slot in &mut self.slots {
                if let Some(place) = slot.installed
                    && !slot.leaving
                    && target(slot) != Some(place)
                {
                    slot.leaving = send(place.command(None)).is_ok();
                }
            }
            for index in 0..self.slots.len() {
                let slot = &self.slots[index];
                if slot.installed.is_some() {
                    continue;
                }
                let place = target(slot);
                let taken = |other: &Slot| other.installed.is_some() && other.installed == place;
                if place.is_some() && self.slots.iter().any(taken) {
                    continue;
                }
                let slot = &mut self.slots[index];
                let Ok(instance) = &mut slot.instance else {
                    continue;
                };
                if std::mem::take(&mut slot.restart) {
                    instance.deactivate();
                    // Le plugin est prêt à repartir.
                    (self.waker)();
                    continue;
                }
                let (Some(place), Some(sample_rate)) = (place, sample_rate) else {
                    continue;
                };
                match instance.processor(sample_rate, place.is_instrument()) {
                    Ok(processor) => {
                        // Un échec détruit la moitié audio : on recommencera.
                        if send(place.command(Some(Box::new(processor)))).is_ok() {
                            slot.installed = Some(place);
                        }
                    }
                    Err(error) => {
                        let name = wanted
                            .iter()
                            .find(|wanted| wanted.id == slot.id)
                            .map_or("", |wanted| wanted.name);
                        errors.push(format!("{name} : {error}"));
                        slot.instance = Err(error);
                    }
                }
            }
        }
        self.retired.retain(Instance::in_use);
        errors
    }

    /// Vrai si le prochain [`Self::update`] charge un plugin, qui peut tout faire planter.
    pub fn will_load(&self, wanted: &[Wanted]) -> bool {
        let known = |wanted: &Wanted| self.slots.iter().any(|slot| slot.id == wanted.id);
        wanted
            .iter()
            .any(|wanted| !known(wanted) && !self.is_held(wanted.key))
    }

    /// Charge ce qui manque, met de côté ce qui est en trop, et donne à chacun
    /// l'état du projet.
    fn reconcile(&mut self, wanted: &[Wanted], errors: &mut Vec<String>) {
        let is_wanted = |slot: &Slot| {
            wanted
                .iter()
                .any(|wanted| wanted.id == slot.id && *wanted.key == slot.key)
        };
        for index in (0..self.slots.len()).rev() {
            let slot = &mut self.slots[index];
            if is_wanted(slot) {
                continue;
            }
            // Encore dans le moteur : `update` le retire, puis il reviendra ici.
            if slot.installed.is_some() {
                if let Ok(instance) = &mut slot.instance {
                    instance.close_window();
                }
                continue;
            }
            self.slots.remove(index);
        }
        for wanted in wanted {
            if !self.slots.iter().any(|slot| slot.id == wanted.id) {
                let instance = self.create(wanted.key);
                if let Err(error) = &instance {
                    errors.push(format!("{} : {error}", wanted.name));
                }
                self.slots.push(Slot {
                    id: wanted.id,
                    key: wanted.key.clone(),
                    original: instance.as_ref().ok().and_then(Instance::save),
                    instance,
                    installed: None,
                    leaving: false,
                    restart: false,
                    known: None,
                    changed: None,
                    loaded: None,
                });
            }
            let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == wanted.id) else {
                continue;
            };
            let Ok(instance) = &mut slot.instance else {
                continue;
            };
            if slot.known.as_ref() != wanted.state {
                slot.known = wanted.state.cloned();
                slot.changed = None;
                slot.loaded = Some(Instant::now());
                if let Some(state) = wanted.state.or(slot.original.as_ref())
                    && !instance.load(state)
                {
                    errors.push(trf!("{} : réglages refusés", "{}: settings refused"; wanted.name));
                }
            }
        }
    }

    /// Une installation ou un retrait n'est pas terminé : rappeler [`Self::update`]
    /// sans tarder.
    pub fn is_busy(&self) -> bool {
        !self.retired.is_empty() || self.slots.iter().any(|slot| slot.leaving || slot.restart)
    }

    /// Temps avant le prochain [`Self::update`] dont un plugin a besoin.
    pub fn wait(&self) -> Option<Duration> {
        let slots = self
            .slots
            .iter()
            .filter_map(|slot| slot.instance.as_ref().ok());
        slots.filter_map(Instance::wait).min()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// États modifiés dans les plugins, à écrire dans le projet. `now` : pour
    /// ces plugins, sans attendre la fin d'un geste, et même s'ils n'ont rien signalé.
    pub fn take_changes(&mut self, now: impl Fn(u64) -> bool) -> Vec<(u64, PluginState)> {
        let mut changes = Vec::new();
        for slot in &mut self.slots {
            let Ok(instance) = &slot.instance else {
                continue;
            };
            if instance.host.dirty.swap(false, Ordering::AcqRel)
                && slot.loaded.is_none_or(|loaded| loaded.elapsed() > SETTLE)
            {
                slot.changed = Some(Instant::now());
            }
            if !now(slot.id)
                && slot
                    .changed
                    .is_none_or(|changed| changed.elapsed() < SETTLE)
            {
                continue;
            }
            slot.changed = None;
            let Some(state) = instance.save() else {
                continue;
            };
            if slot.known.as_ref().or(slot.original.as_ref()) != Some(&state) {
                slot.known = Some(state.clone());
                changes.push((slot.id, state));
            }
        }
        changes
    }

    /// Instances neuves pour un rendu hors ligne, avec les mêmes états. Échoue s'il
    /// manque un plugin : un export incomplet serait trompeur.
    pub fn offline(&mut self, wanted: &[Wanted], sample_rate: u32) -> Result<Vec<Command>, String> {
        let mut commands = Vec::new();
        for wanted in wanted.iter().filter(|wanted| wanted.enabled) {
            let named = |error: String| format!("{} : {error}", wanted.name);
            let mut instance = self.create(wanted.key).map_err(named)?;
            if let Some(state) = wanted.state
                && !instance.load(state)
            {
                return Err(named(
                    tr!("réglages refusés", "settings refused").to_owned(),
                ));
            }
            instance.set_offline();
            let instrument = wanted.place.is_instrument();
            let processor = instance.processor(sample_rate, instrument).map_err(named)?;
            commands.push(wanted.place.command(Some(Box::new(processor))));
            self.retired.push(instance);
        }
        Ok(commands)
    }

    fn slot(&self, id: u64) -> Option<&Slot> {
        self.slots.iter().find(|slot| slot.id == id)
    }

    fn instance(&self, id: u64) -> Option<&Instance> {
        self.slot(id)?.instance.as_ref().ok()
    }

    fn instance_mut(&mut self, id: u64) -> Option<&mut Instance> {
        let slot = self.slots.iter_mut().find(|slot| slot.id == id)?;
        slot.instance.as_mut().ok()
    }

    /// Raison de l'absence d'un plugin.
    pub fn error(&self, id: u64) -> Option<&str> {
        if self.held_ids.contains(&id) {
            return Some(HELD.get());
        }
        self.slot(id)?.instance.as_ref().err().map(String::as_str)
    }

    /// Vrai si le moteur s'en sert.
    pub fn is_running(&self, id: u64) -> bool {
        self.slot(id).is_some_and(|slot| slot.installed.is_some())
    }

    /// Recharge au prochain appel ce qui avait échoué.
    pub fn retry(&mut self) {
        self.slots.retain(|slot| slot.instance.is_ok());
    }

    pub fn parameter_count(&self, id: u64) -> usize {
        self.instance(id).map_or(0, Instance::parameter_count)
    }

    pub fn parameter(&self, id: u64, index: usize) -> Option<Parameter> {
        self.instance(id)?.parameter(index)
    }

    pub fn set_parameter(&mut self, id: u64, parameter: u32, value: f64) {
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id)
            && let Ok(instance) = &mut slot.instance
        {
            instance.set_parameter(parameter, value);
            slot.changed = Some(Instant::now());
        }
    }

    /// Noms des sorties d'un instrument en plus de la principale, une fois en service.
    pub fn extra_outputs(&self, id: u64) -> &[String] {
        self.instance(id).map_or(&[], Instance::extra_outputs)
    }

    /// Vrai si le plugin sait charger des préréglages.
    pub fn has_presets(&self, id: u64) -> bool {
        self.instance(id).is_some_and(Instance::has_presets)
    }

    pub fn load_preset(&mut self, id: u64, preset: &Preset) -> Result<(), String> {
        let slot = self.slots.iter_mut().find(|slot| slot.id == id);
        let slot = slot.ok_or(tr!("plugin absent", "missing plugin"))?;
        slot.instance
            .as_mut()
            .map_err(|error| error.clone())?
            .load_preset(preset)?;
        slot.loaded = None;
        slot.changed = Some(Instant::now());
        Ok(())
    }

    /// Vrai si le plugin peut ouvrir sa propre fenêtre sur ce système.
    pub fn has_window(&self, id: u64) -> bool {
        self.instance(id).is_some_and(Instance::has_window)
    }

    pub fn is_window_open(&self, id: u64) -> bool {
        self.instance(id).is_some_and(Instance::is_window_open)
    }

    pub fn close_window(&mut self, id: u64) {
        if let Some(instance) = self.instance_mut(id) {
            instance.close_window();
        }
    }

    pub fn close_windows(&mut self) {
        for slot in &mut self.slots {
            if let Ok(instance) = &mut slot.instance {
                instance.close_window();
            }
        }
    }

    pub fn open_window(&mut self, id: u64, title: &str) -> Result<(), String> {
        self.instance_mut(id)
            .ok_or(tr!("plugin absent", "missing plugin"))?
            .open_window(title)
    }
}
