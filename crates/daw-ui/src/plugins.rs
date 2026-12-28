//! Plugins CLAP dans l'interface : choix, chaîne d'une tranche, réglages.

use std::path::PathBuf;

use daw_core::{Command, MAX_PLUGINS};
use daw_plugins::{Catalog, Parameter, PluginInfo, Rack, default_folders, probe_in_child};
use eframe::egui::{
    Align, Button, ComboBox, Context, Id, Layout, RichText, ScrollArea, Slider, Ui, Window, vec2,
};

use crate::kit::Kit;
use crate::project::{PluginSlot, Project};
use crate::settings::{Settings, plugin_cache};

const ROW_HEIGHT: f32 = 20.0;
const NAME_WIDTH: f32 = 150.0;

pub struct Plugins {
    rack: Rack,
    catalog: Catalog,
    /// Plugins dont les réglages sont affichés dans une liste, faute de fenêtre.
    listed: Vec<u64>,
    /// Vient d'être ajouté : à ouvrir une fois chargé.
    opening: Option<u64>,
}

impl Plugins {
    pub fn new(ctx: &Context) -> Self {
        let ctx = ctx.clone();
        Self {
            rack: Rack::new(move || ctx.request_repaint()),
            catalog: Catalog::default(),
            listed: Vec::new(),
            opening: None,
        }
    }

    /// Reprend la dernière recherche et cherche les nouveautés.
    pub fn start(&mut self, ctx: &Context, settings: &Settings) {
        self.catalog = Catalog::load(plugin_cache().as_deref());
        self.search(ctx, settings, false);
    }

    fn search(&mut self, ctx: &Context, settings: &Settings, retry: bool) {
        let mut folders = default_folders();
        folders.extend(settings.plugin_folders.iter().cloned());
        let ctx = ctx.clone();
        self.catalog.search(
            folders,
            plugin_cache(),
            retry,
            std::sync::Arc::new(probe_in_child),
            move || ctx.request_repaint(),
        );
    }

    pub fn is_searching(&self) -> bool {
        self.catalog.is_searching()
    }

    /// Vrai si une image doit suivre sans attendre.
    pub fn is_busy(&self) -> bool {
        self.rack.is_busy() || self.opening.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.rack.is_empty()
    }

    pub fn close_windows(&mut self) {
        self.rack.close_windows();
        self.listed.clear();
        self.opening = None;
    }

    /// Retrouve par leur identifiant les plugins rangés ailleurs sur cet ordinateur.
    pub fn relocate(&self, project: &mut Project) {
        for slot in project.plugins_mut() {
            if slot.key.path.exists() {
                continue;
            }
            let mut known = self.catalog.plugins().iter();
            if let Some(found) = known.find(|plugin| plugin.key.id == slot.key.id) {
                slot.key.clone_from(&found.key);
            }
        }
    }

    /// Rapproche les plugins chargés du projet. Renvoie les erreurs nouvelles.
    pub fn update<E>(
        &mut self,
        project: &mut Project,
        sample_rate: Option<u32>,
        settled: bool,
        send: impl FnMut(Command) -> Result<(), E>,
    ) -> Vec<String> {
        if self.catalog.poll() {
            self.relocate(project);
            self.rack.retry();
        }
        let mut errors = self
            .rack
            .update(&project.wanted_plugins(), sample_rate, settled, send);
        if let Some(id) = self.opening.take()
            && let Some(slot) = project.plugins().find(|slot| slot.id == id)
            && let Err(error) = self.open(slot)
        {
            errors.push(error);
        }
        self.listed
            .retain(|id| project.plugins().any(|slot| slot.id == *id));
        errors
    }

    /// Écrit dans le projet les réglages changés dans les plugins. `now` : voir
    /// [`Rack::take_changes`].
    pub fn write_states(&mut self, project: &mut Project, now: bool) {
        // Une courbe bouge les réglages sans que l'utilisateur ait rien changé : seul ce
        // que le plugin signale compte alors.
        let automated: Vec<u64> = project
            .plugins()
            .filter(|slot| !slot.automation.is_empty())
            .map(|slot| slot.id)
            .collect();
        let now = |id| now && !automated.contains(&id);
        for (id, state) in self.rack.take_changes(now) {
            if let Some(slot) = project.plugins_mut().find(|slot| slot.id == id) {
                slot.state = Some(state);
            }
        }
    }

    /// Commandes installant des copies des plugins dans un moteur hors ligne.
    pub fn offline(&mut self, project: &Project, sample_rate: u32) -> Result<Vec<Command>, String> {
        self.rack.offline(&project.wanted_plugins(), sample_rate)
    }

    pub fn parameter_count(&self, id: u64) -> usize {
        self.rack.parameter_count(id)
    }

    pub fn parameter(&self, id: u64, index: usize) -> Option<Parameter> {
        self.rack.parameter(id, index)
    }

    fn is_open(&self, id: u64) -> bool {
        self.rack.is_window_open(id) || self.listed.contains(&id)
    }

    fn open(&mut self, slot: &PluginSlot) -> Result<(), String> {
        if self.rack.error(slot.id).is_some() {
            // Déjà signalé.
            return Ok(());
        }
        if self.rack.has_window(slot.id) {
            let opened = self.rack.open_window(slot.id, &slot.name);
            if opened.is_ok() {
                return Ok(());
            }
            self.list(slot.id);
            return opened.map_err(|error| format!("{} : {error}", slot.name));
        }
        self.list(slot.id);
        Ok(())
    }

    fn list(&mut self, id: u64) {
        if !self.listed.contains(&id) {
            self.listed.push(id);
        }
    }

    fn close(&mut self, id: u64) {
        self.rack.close_window(id);
        self.listed.retain(|listed| *listed != id);
    }

    fn open_button(&mut self, ui: &mut Ui, slot: &PluginSlot) {
        let open = self.is_open(slot.id);
        let button = Button::selectable(open, "Réglages");
        if ui
            .add_enabled(self.rack.error(slot.id).is_none(), button)
            .clicked()
        {
            if open {
                self.close(slot.id);
            } else {
                self.opening = Some(slot.id);
            }
        }
    }

    fn name(&self, ui: &mut Ui, slot: &PluginSlot) {
        let mut text = RichText::new(&slot.name);
        let mut hint = slot.key.path.display().to_string();
        if let Some(error) = self.rack.error(slot.id) {
            text = text.color(ui.visuals().error_fg_color);
            hint = format!("Absent : {error}\n{hint}");
        }
        ui.label(text).on_hover_text(hint);
    }

    /// Menu des plugins d'un genre. Renvoie celui qui a été choisi.
    fn choice(&self, ui: &mut Ui, instrument: bool) -> Option<PluginInfo> {
        let mut plugins = self
            .catalog
            .plugins()
            .iter()
            .filter(|plugin| plugin.instrument == instrument)
            .peekable();
        if plugins.peek().is_none() {
            ui.weak(if self.is_searching() {
                "Recherche en cours…"
            } else {
                "Aucun trouvé. Le menu Plugins permet d'ajouter un dossier."
            });
            return None;
        }
        let mut chosen = None;
        ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
            for plugin in plugins {
                if ui
                    .button(&plugin.name)
                    .on_hover_text(&plugin.vendor)
                    .clicked()
                {
                    chosen = Some(plugin.clone());
                    ui.close();
                }
            }
        });
        chosen
    }

    fn add(&mut self, id: u64, plugin: PluginInfo) -> PluginSlot {
        self.opening = Some(id);
        PluginSlot {
            id,
            key: plugin.key,
            name: plugin.name,
            enabled: true,
            state: None,
            automation: Vec::new(),
        }
    }

    /// Chaîne d'effets d'une tranche. `next_id` : identifiant libre dans le projet.
    pub fn chain(&mut self, ui: &mut Ui, slots: &mut Vec<PluginSlot>, next_id: u64) {
        let mut removed = None;
        let mut raised = None;
        for (index, slot) in slots.iter_mut().enumerate() {
            ui.push_id(slot.id, |ui| {
                ui.horizontal(|ui| {
                    ui.checkbox(&mut slot.enabled, "")
                        .on_hover_text("Décoché, le plugin est ignoré");
                    ui.allocate_ui_with_layout(
                        vec2(NAME_WIDTH, ROW_HEIGHT),
                        Layout::left_to_right(Align::Center).with_main_wrap(false),
                        |ui| {
                            ui.set_min_width(NAME_WIDTH);
                            self.name(ui, slot);
                        },
                    );
                    self.open_button(ui, slot);
                    if ui
                        .add_enabled(index > 0, Button::new("Monter"))
                        .on_hover_text("Passer avant le précédent")
                        .clicked()
                    {
                        raised = Some(index);
                    }
                    if ui.small_button("×").on_hover_text("Retirer").clicked() {
                        removed = Some(index);
                    }
                });
            });
        }
        if let Some(index) = raised {
            slots.swap(index - 1, index);
        }
        if let Some(index) = removed {
            slots.remove(index);
        }
        ui.add_enabled_ui(slots.len() < MAX_PLUGINS, |ui| {
            ui.menu_button("Ajouter un plugin", |ui| {
                if let Some(plugin) = self.choice(ui, false) {
                    slots.push(self.add(next_id, plugin));
                }
            });
        });
    }

    /// Choix de l'instrument d'une piste MIDI. Sans plugin ni kit : le synthétiseur
    /// intégré.
    pub fn instrument(
        &mut self,
        ui: &mut Ui,
        slot: &mut Option<PluginSlot>,
        kit: &mut Option<Kit>,
        next_id: u64,
    ) {
        const SYNTH: &str = "Synthé intégré";
        const SAMPLER: &str = "Échantillonneur";
        let built_in = if kit.is_some() { SAMPLER } else { SYNTH };
        let current = slot.as_ref().map_or(built_in, |slot| slot.name.as_str());
        let mut chosen = None;
        ComboBox::from_id_salt("instrument-plugin")
            .selected_text(current)
            .width(130.0)
            .truncate()
            .show_ui(ui, |ui| {
                if ui.selectable_label(current == SYNTH, SYNTH).clicked() {
                    *kit = None;
                    chosen = Some(None);
                }
                if ui.selectable_label(current == SAMPLER, SAMPLER).clicked() {
                    kit.get_or_insert_default();
                    chosen = Some(None);
                }
                ui.separator();
                if let Some(plugin) = self.choice(ui, true) {
                    chosen = Some(Some(plugin));
                }
            });
        match chosen {
            Some(Some(plugin)) => *slot = Some(self.add(next_id, plugin)),
            Some(None) => *slot = None,
            None => {}
        }
        if let Some(slot) = slot {
            ui.horizontal(|ui| self.open_button(ui, slot));
            if let Some(error) = self.rack.error(slot.id) {
                ui.colored_label(ui.visuals().error_fg_color, format!("Absent : {error}"));
            }
        }
    }

    /// Listes de réglages des plugins sans fenêtre.
    pub fn windows(&mut self, ctx: &Context, project: &Project, enabled: bool) {
        let mut closed = Vec::new();
        for slot in project.plugins() {
            if !self.listed.contains(&slot.id) {
                continue;
            }
            let mut open = true;
            Window::new(&slot.name)
                .id(Id::unique(("plugin", slot.id)))
                .open(&mut open)
                .default_pos([480.0, 140.0])
                .default_width(380.0)
                .show(ctx, |ui| {
                    if !enabled {
                        ui.disable();
                    }
                    parameters(ui, &mut self.rack, slot.id);
                });
            if !open {
                closed.push(slot.id);
            }
        }
        for id in closed {
            self.close(id);
        }
    }

    /// Contenu du menu Plugins.
    pub fn menu(&mut self, ui: &mut Ui, settings: &mut Settings) -> Result<(), String> {
        let count = self.catalog.plugins().len();
        ui.weak(if self.is_searching() {
            "Recherche en cours…".to_owned()
        } else {
            format!("{count} plugin(s) CLAP")
        });
        let idle = !self.is_searching();
        if ui
            .add_enabled(idle, Button::new("Rechercher à nouveau"))
            .clicked()
        {
            self.search(ui.ctx(), settings, true);
            ui.close();
        }
        let mut result = Ok(());
        if ui
            .add_enabled(idle, Button::new("Ajouter un dossier…"))
            .on_hover_text("Les dossiers habituels de CLAP sont déjà examinés")
            .clicked()
        {
            ui.close();
            if let Some(folder) = rfd::FileDialog::new().pick_folder()
                && !settings.plugin_folders.contains(&folder)
            {
                settings.plugin_folders.push(folder);
                result = settings
                    .save()
                    .map_err(|error| format!("Dossier non mémorisé : {error}"));
                self.search(ui.ctx(), settings, true);
            }
        }
        let mut forgotten: Option<PathBuf> = None;
        for folder in &settings.plugin_folders {
            ui.horizontal(|ui| {
                ui.weak(folder.display().to_string());
                if ui
                    .add_enabled(idle, Button::new("×").small())
                    .on_hover_text("Ne plus examiner ce dossier")
                    .clicked()
                {
                    forgotten = Some(folder.clone());
                }
            });
        }
        if let Some(folder) = forgotten {
            settings.plugin_folders.retain(|known| *known != folder);
            result = settings
                .save()
                .map_err(|error| format!("Dossier non oublié : {error}"));
            self.search(ui.ctx(), settings, false);
        }
        let mut failures = self.catalog.failures().peekable();
        if failures.peek().is_some() {
            ui.separator();
            ui.weak("Inutilisables :");
            for (path, error) in failures {
                let name = path.file_name().unwrap_or(path.as_os_str());
                ui.weak(format!("{} : {error}", name.to_string_lossy()))
                    .on_hover_text(path.display().to_string());
            }
        }
        result
    }
}

fn parameters(ui: &mut Ui, rack: &mut Rack, id: u64) {
    let count = rack.parameter_count(id);
    if count == 0 {
        ui.weak("Ce plugin n'a aucun réglage à montrer.");
        return;
    }
    ui.spacing_mut().slider_width = 130.0;
    // Un plugin peut avoir des milliers de réglages : seuls ceux qui se voient sont
    // demandés.
    ScrollArea::vertical()
        .max_height(400.0)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_HEIGHT, count, |ui, rows| {
            for index in rows {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_height(ROW_HEIGHT);
                        let Some(parameter) = rack.parameter(id, index) else {
                            ui.weak("(réglage caché)");
                            return;
                        };
                        let mut value = parameter.value;
                        let slider = Slider::new(&mut value, parameter.min..=parameter.max)
                            .show_value(false)
                            .step_by(if parameter.stepped { 1.0 } else { 0.0 });
                        let response = ui.add_enabled(!parameter.read_only, slider);
                        if response.double_clicked() {
                            value = parameter.default;
                        }
                        if value != parameter.value {
                            rack.set_parameter(id, parameter.id, value);
                        }
                        ui.label(&parameter.name).on_hover_text(&parameter.module);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.weak(&parameter.text);
                        });
                    });
                });
            }
        });
}

/// Clé d'un plugin absent, pour les tests.
#[cfg(test)]
pub fn missing(id: u64) -> PluginSlot {
    PluginSlot {
        id,
        key: daw_plugins::PluginKey {
            path: "absent.clap".into(),
            id: "absent".into(),
        },
        name: "Absent".into(),
        enabled: true,
        state: None,
        automation: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;
    use daw_plugins::PluginState;

    #[test]
    fn a_missing_plugin_keeps_its_place_and_state_and_blocks_the_export() {
        let mut plugins = Plugins::new(&Context::default());
        let mut project = project(vec![vec![]]);
        let mut slot = missing(1);
        slot.state = Some(PluginState::new(vec![1, 2, 3]));
        project.tracks[0].plugins.push(slot);
        let before = project.clone();
        let mut update = |project: &mut Project| {
            plugins.update(project, Some(48_000), true, |_| Ok::<(), ()>(()))
        };
        assert_eq!(update(&mut project).len(), 1);
        assert!(update(&mut project).is_empty());
        plugins.write_states(&mut project, true);
        assert_eq!(project, before);
        assert!(plugins.offline(&project, 48_000).is_err());
        project.tracks[0].plugins[0].enabled = false;
        assert!(plugins.offline(&project, 48_000).unwrap().is_empty());
    }
}
