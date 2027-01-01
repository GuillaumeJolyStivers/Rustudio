//! Plugins CLAP dans l'interface : choix, chaîne d'une tranche, réglages.

use daw_core::{lang::Text, tr, trf};
use std::collections::{BTreeMap, BTreeSet};
use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use daw_core::{Command, MAX_PLUGINS};
use daw_plugins::{
    Catalog, Parameter, PluginInfo, PluginKey, Preset, PresetLibrary, PresetSearch, Rack,
    default_folders, presets_in_child, probe_in_child,
};
use eframe::egui::containers::menu::{MenuButton, MenuConfig};
use eframe::egui::{
    Align, Atom, Button, Color32, ComboBox, Context, Id, Key, Layout, Mesh, PopupCloseBehavior,
    Response, RichText, Role, ScrollArea, Sense, Shape, Slider, Stroke, TextEdit, Ui, Vec2,
    WidgetInfo, Window, vec2,
};

use crate::names::{Says, named};
use crate::project::{Outside, PluginSlot, Project};
use crate::settings::{Settings, plugin_cache};

const ROW_HEIGHT: f32 = 20.0;
const NAME_WIDTH: f32 = 150.0;
const FAVORITE_COLOR: Color32 = Color32::from_rgb(230, 180, 60);
/// Largeur des listes où l'on cherche par nom.
const LIST_WIDTH: f32 = 260.0;

pub struct Plugins {
    rack: Rack,
    catalog: Catalog,
    /// Plugins dont les réglages sont affichés dans une liste, faute de fenêtre.
    listed: Vec<u64>,
    /// Vient d'être ajouté : à ouvrir une fois chargé.
    opening: Option<u64>,
    /// Recherche de la liste ouverte. Une seule peut l'être.
    query: Query,
    /// Identifiants des plugins favoris.
    favorites: BTreeSet<String>,
    favorites_changed: bool,
    /// À ne plus laisser de côté.
    released: Vec<PluginKey>,
    presets: PresetLibrary,
    preset_search: PresetSearch,
    /// Dernier préréglage choisi dans la liste ouverte.
    tried: Option<Preset>,
    /// Erreurs à montrer à la prochaine mise à jour.
    errors: Vec<String>,
    /// Sorties MIDI branchées, pour les pistes jouées par un appareil extérieur.
    pub midi_outputs: Vec<String>,
    /// Vrai si une piste montrée en a besoin : il faut les chercher.
    pub wants_outputs: bool,
}

/// Champ de recherche en tête d'une liste.
#[derive(Default)]
struct Query {
    text: String,
    /// Le champ doit prendre le clavier.
    focus: bool,
}

impl Query {
    fn open(&mut self) {
        self.text.clear();
        self.focus = true;
    }

    /// Renvoie vrai si Entrée choisit le premier résultat.
    fn show(&mut self, ui: &mut Ui) -> bool {
        let field = TextEdit::singleline(&mut self.text).hint_text(tr!("Rechercher", "Search"));
        let response = ui.add(field.desired_width(f32::INFINITY));
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
    }

    /// Vrai si chaque mot cherché est quelque part dans `texts`.
    fn accepts(&self, texts: &[&str]) -> bool {
        let text = plain(&texts.join(" "));
        plain(&self.text)
            .split_whitespace()
            .all(|word| text.contains(word))
    }
}

/// En minuscules et sans accents.
pub fn plain(text: &str) -> String {
    let lower = text.chars().flat_map(char::to_lowercase);
    lower
        .map(|letter| match letter {
            'à' | 'â' | 'ä' | 'á' | 'ã' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' | 'í' => 'i',
            'ô' | 'ö' | 'ó' | 'õ' => 'o',
            'ù' | 'û' | 'ü' | 'ú' => 'u',
            'ñ' => 'n',
            letter => letter,
        })
        .collect()
}

/// Étoile à cliquer. Dessinée : la police n'en a pas.
pub fn star(ui: &mut Ui, filled: bool) -> Response {
    const RADIUS: f32 = 6.5;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(Role::Button, true, filled, tr!("Favori", "Favourite"))
    });
    let tips: Vec<_> = (0..10)
        .map(|index| {
            let radius = RADIUS * if index % 2 == 0 { 1.0 } else { 0.42 };
            let angle = index as f32 * PI / 5.0;
            rect.center() + radius * vec2(angle.sin(), -angle.cos())
        })
        .collect();
    let line = if filled {
        let mut mesh = Mesh::default();
        mesh.colored_vertex(rect.center(), FAVORITE_COLOR);
        for (index, tip) in (1..).zip(&tips) {
            mesh.colored_vertex(*tip, FAVORITE_COLOR);
            mesh.add_triangle(0, index, index % 10 + 1);
        }
        ui.painter().add(mesh);
        FAVORITE_COLOR
    } else {
        ui.style().interact(&response).text_color()
    };
    let line = Shape::closed_line(tips, Stroke::new(1.0, line));
    ui.painter().add(line);
    let label = if filled {
        tr!("Favori", "Favourite")
    } else {
        tr!("Pas encore favori", "Not a favourite yet")
    };
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, filled, label));
    response
}

/// Partie défilante d'une liste. Sans hauteur minimale, elle garderait celle du menu à
/// sa première image, encore presque vide.
pub fn list_area(ui: &Ui) -> ScrollArea {
    let height = (ui.ctx().content_rect().height() * 0.6).min(400.0);
    let area = ScrollArea::vertical().max_height(height);
    area.min_scrolled_height(height)
}

/// Un menu où l'on peut cliquer sans le fermer. Renvoie vrai quand on clique son bouton.
pub fn open_menu(ui: &mut Ui, title: &str, content: impl FnOnce(&mut Ui)) -> bool {
    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let menu = MenuButton::new(title).config(config);
    menu.ui(ui, content).0.clicked()
}

impl Plugins {
    pub fn new(ctx: &Context) -> Self {
        let ctx = ctx.clone();
        Self {
            rack: Rack::new(move || ctx.request_repaint()),
            catalog: Catalog::default(),
            listed: Vec::new(),
            opening: None,
            query: Query::default(),
            favorites: BTreeSet::new(),
            favorites_changed: false,
            released: Vec::new(),
            presets: PresetLibrary::default(),
            preset_search: Arc::new(presets_in_child),
            tried: None,
            errors: Vec::new(),
            midi_outputs: Vec::new(),
            wants_outputs: false,
        }
    }

    /// Reprend la dernière recherche et cherche les nouveautés.
    pub fn start(&mut self, ctx: &Context, settings: &Settings) {
        self.favorites.clone_from(&settings.favorite_plugins);
        self.rack.hold(&settings.held_plugins);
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
            Arc::new(probe_in_child),
            move || ctx.request_repaint(),
        );
    }

    /// Laisse de côté ce qui a fait planter Rustudio, pour de bon.
    pub fn blame(&mut self, culprits: &[PluginKey], settings: &mut Settings) {
        for key in culprits {
            if !settings.held_plugins.contains(key) {
                settings.held_plugins.push(key.clone());
            }
        }
        self.rack.hold(culprits);
    }

    /// Laisse de côté tous les plugins.
    pub fn hold_all(&mut self) {
        self.rack.hold_all(true);
    }

    /// Recopie les favoris et les plugins repris s'ils ont changé.
    pub fn write_choices(&mut self, settings: &mut Settings) -> bool {
        let released = std::mem::take(&mut self.released);
        for key in &released {
            self.rack.release(key);
            settings
                .held_plugins
                .retain(|held| held.path != key.path || !(held.id.is_empty() || held.id == key.id));
        }
        let changed = std::mem::take(&mut self.favorites_changed) || !released.is_empty();
        if changed {
            settings.favorite_plugins.clone_from(&self.favorites);
        }
        changed
    }

    /// Temps avant la prochaine image dont un plugin a besoin.
    pub fn wait(&self) -> Option<Duration> {
        self.rack.wait()
    }

    pub fn is_searching(&self) -> bool {
        self.catalog.is_searching()
    }

    /// Vrai si une image doit suivre sans attendre.
    pub fn is_busy(&self) -> bool {
        self.rack.is_busy() || self.opening.is_some()
    }

    #[cfg(test)]
    pub fn is_loaded(&self, id: u64) -> bool {
        self.rack.error(id).is_none()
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

    /// Vrai si [`Self::update`] va charger un plugin ou ouvrir sa fenêtre : c'est là qu'il
    /// plante le plus souvent.
    pub fn is_risky(&self, project: &Project) -> bool {
        self.opening.is_some() || self.rack.will_load(&project.wanted_plugins())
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
        let mut errors = std::mem::take(&mut self.errors);
        let wanted = project.wanted_plugins();
        errors.extend(self.rack.update(&wanted, sample_rate, settled, send));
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

    pub fn set_parameter(&mut self, id: u64, parameter: u32, value: f64) {
        self.rack.set_parameter(id, parameter, value);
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
        if self.rack.is_held(&slot.key) {
            let hint = tr!(
                "Laissé de côté : il a fait planter Rustudio, ou vous l'avez demandé. Le \
                 charger de nouveau. Votre travail est protégé, mais enregistrez d'abord.",
                "Set aside: it crashed Rustudio, or you asked for it. Load it again. Your work \
                 is protected, but save first."
            );
            let button = ui.button(tr!("Réessayer", "Try again"));
            if button.on_hover_text(hint).clicked() {
                self.released.push(slot.key.clone());
            }
            return;
        }
        let open = self.is_open(slot.id);
        let button = Button::selectable(open, tr!("Réglages", "Settings"));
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
        if self.rack.has_presets(slot.id)
            && open_menu(ui, tr!("Préréglages", "Presets"), |ui| {
                self.preset_list(ui, slot)
            })
        {
            self.query.open();
            self.tried = None;
        }
    }

    /// Liste des préréglages d'un plugin. Elle reste ouverte, pour en essayer plusieurs.
    fn preset_list(&mut self, ui: &mut Ui, slot: &PluginSlot) {
        ui.set_width(LIST_WIDTH);
        let ctx = ui.ctx().clone();
        let path = &slot.key.path;
        let done = move || ctx.request_repaint();
        let presets = match self.presets.of(path, &self.preset_search, done) {
            None => {
                ui.weak(tr!("Recherche en cours…", "Searching…"));
                return;
            }
            Some(Err(error)) => {
                ui.colored_label(ui.visuals().error_fg_color, error);
                return;
            }
            Some(Ok(presets)) => presets,
        };
        let presets: Vec<_> = presets
            .iter()
            .filter(|preset| preset.suits(&slot.key.id))
            .collect();
        if presets.is_empty() {
            ui.weak(tr!(
                "Ce plugin n'en annonce aucun.",
                "This plugin announces none."
            ));
            return;
        }
        let first = self.query.show(ui);
        // Un titre avant chaque groupe.
        let mut rows = Vec::new();
        let mut group = None;
        for preset in presets {
            let texts = [&preset.name, &preset.group, &preset.creator].map(String::as_str);
            if self.query.accepts(&texts) {
                if group.replace(&preset.group) != Some(&preset.group) {
                    rows.push(Err(preset.group.as_str()));
                }
                rows.push(Ok(preset));
            }
        }
        if rows.is_empty() {
            ui.weak(tr!("Aucun ne porte ce nom.", "None has this name."));
        }
        let mut chosen = rows.iter().find_map(|row| row.ok()).filter(|_| first);
        list_area(ui).show_rows(ui, ROW_HEIGHT, rows.len(), |ui, shown| {
            for row in &rows[shown] {
                match row {
                    Err(group) => {
                        ui.set_min_height(ROW_HEIGHT);
                        ui.weak(*group);
                    }
                    Ok(preset) => {
                        let tried = self.tried.as_ref() == Some(*preset);
                        let button =
                            Button::selectable(tried, (&preset.name, Atom::grow())).truncate();
                        let size = vec2(ui.available_width(), ROW_HEIGHT);
                        if ui
                            .add_sized(size, button)
                            .on_hover_text(&preset.creator)
                            .clicked()
                        {
                            chosen = Some(preset);
                        }
                    }
                }
            }
        });
        if let Some(preset) = chosen {
            match self.rack.load_preset(slot.id, preset) {
                Ok(()) => self.tried = Some(preset.clone()),
                Err(error) => self.errors.push(format!("{} : {error}", preset.name)),
            }
        }
    }

    fn name(&self, ui: &mut Ui, slot: &PluginSlot) {
        let mut text = RichText::new(&slot.name);
        let mut hint = slot.key.path.display().to_string();
        if let Some(error) = self.rack.error(slot.id) {
            text = text.color(ui.visuals().error_fg_color);
            hint = trf!("Absent : {error}\n{hint}", "Missing: {error}\n{hint}");
        }
        ui.label(text).on_hover_text(hint);
    }

    /// Menu des plugins d'un genre, les favoris d'abord. Renvoie celui qui a été choisi.
    fn choice(&mut self, ui: &mut Ui, instrument: bool) -> Option<PluginInfo> {
        ui.set_min_width(LIST_WIDTH);
        let plugins = self.catalog.plugins().iter();
        let plugins: Vec<_> = plugins
            .filter(|plugin| plugin.instrument == instrument)
            .collect();
        if plugins.is_empty() {
            ui.weak(if self.is_searching() {
                tr!("Recherche en cours…", "Searching…")
            } else {
                tr!(
                    "Aucun trouvé. Le menu Plugins permet d'ajouter un dossier.",
                    "None found. The Plugins menu lets you add a folder."
                )
            });
            return None;
        }
        let first = self.query.show(ui);
        let found = plugins
            .into_iter()
            .filter(|plugin| self.query.accepts(&[&plugin.name, &plugin.vendor]));
        let (favorites, others): (Vec<_>, Vec<_>) =
            found.partition(|plugin| self.favorites.contains(&plugin.key.id));
        let mut found = favorites.iter().chain(&others).peekable();
        if found.peek().is_none() {
            ui.weak(tr!("Aucun ne porte ce nom.", "None has this name."));
        }
        let mut chosen = found.peek().filter(|_| first).map(|plugin| **plugin);
        let mut toggled = None;
        list_area(ui).show(ui, |ui| {
            for (index, plugin) in found.enumerate() {
                if index == favorites.len() && index > 0 {
                    ui.separator();
                }
                ui.push_id(&plugin.key.id, |ui| {
                    ui.horizontal(|ui| {
                        if star(ui, index < favorites.len())
                            .on_hover_text(tr!(
                                "Favori : en tête de liste",
                                "Favourite: at the top of the list"
                            ))
                            .clicked()
                        {
                            toggled = Some(plugin.key.id.clone());
                        }
                        let button =
                            Button::selectable(false, (&plugin.name, Atom::grow())).truncate();
                        let button = button.min_size(vec2(ui.available_width(), 0.0));
                        if ui.add(button).on_hover_text(&plugin.vendor).clicked() {
                            chosen = Some(plugin);
                        }
                    });
                });
            }
        });
        let chosen = chosen.cloned();
        if chosen.is_some() {
            ui.close();
        }
        if let Some(id) = toggled {
            if !self.favorites.remove(&id) {
                self.favorites.insert(id);
            }
            self.favorites_changed = true;
            // Le clic a retiré le clavier au champ de recherche.
            self.query.focus = true;
        }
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
            links: Vec::new(),
            outputs: BTreeMap::new(),
        }
    }

    /// Ligne d'un plugin d'une tranche. Renvoie vrai s'il faut le retirer.
    pub fn row(&mut self, ui: &mut Ui, slot: &mut PluginSlot) -> bool {
        ui.push_id(slot.id, |ui| {
            ui.checkbox(&mut slot.enabled, "").on_hover_text(tr!(
                "Décoché, le plugin est ignoré",
                "Unchecked, the plugin is bypassed"
            ));
            ui.allocate_ui_with_layout(
                vec2(NAME_WIDTH, ROW_HEIGHT),
                Layout::left_to_right(Align::Center).with_main_wrap(false),
                |ui| {
                    ui.set_min_width(NAME_WIDTH);
                    self.name(ui, slot);
                },
            );
            self.open_button(ui, slot);
            ui.small_button("×")
                .says(tr!("Retirer", "Remove"))
                .clicked()
        })
        .inner
    }

    /// Ajoute un plugin au bout de la liste ; renvoie vrai si c'est fait. `next_id` :
    /// identifiant libre dans le projet.
    pub fn add_menu(&mut self, ui: &mut Ui, slots: &mut Vec<PluginSlot>, next_id: u64) -> bool {
        let before = slots.len();
        ui.add_enabled_ui(before < MAX_PLUGINS, |ui| {
            if open_menu(ui, tr!("Ajouter un plugin", "Add a plugin"), |ui| {
                if let Some(plugin) = self.choice(ui, false) {
                    slots.push(self.add(next_id, plugin));
                }
            }) {
                self.query.open();
            }
        });
        slots.len() > before
    }

    /// Choix de l'instrument d'une piste MIDI. Sans plugin, kit ni son : le synthétiseur
    /// intégré.
    pub fn instrument(&mut self, ui: &mut Ui, project: &mut Project, track: usize) {
        const SYNTH: Text = Text("Synthé intégré", "Built-in synth");
        const SAMPLER: Text = Text("Échantillonneur", "Sampler");
        const SOUNDS: Text = Text("Moteur de sons", "Sound engine");
        const OUTSIDE: Text = Text("Appareil extérieur", "External device");
        let next_id = project.next_plugin_id();
        let (track, buses) = (&mut project.tracks[track], &project.buses);
        let (slot, kit) = (&mut track.instrument_plugin, &mut track.kit);
        let sound = &mut track.sound;
        let outside = &mut track.outside;
        let built_in = match (&outside, &kit, &sound) {
            (Some(_), ..) => OUTSIDE.get(),
            (None, Some(_), _) => SAMPLER.get(),
            (None, None, Some(_)) => SOUNDS.get(),
            (None, None, None) => SYNTH.get(),
        };
        let current = slot.as_ref().map_or(built_in, |slot| slot.name.as_str());
        let mut chosen = None;
        let mut outward = false;
        let list = ComboBox::from_id_salt("instrument-plugin")
            .selected_text(current)
            .width(130.0)
            .truncate()
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current == SYNTH.get(), SYNTH.get())
                    .clicked()
                {
                    (*kit, *sound) = (None, None);
                    chosen = Some(None);
                    ui.close();
                }
                if ui
                    .selectable_label(current == SOUNDS.get(), SOUNDS.get())
                    .clicked()
                {
                    *kit = None;
                    sound.get_or_insert_default();
                    chosen = Some(None);
                    ui.close();
                }
                if ui
                    .selectable_label(current == SAMPLER.get(), SAMPLER.get())
                    .clicked()
                {
                    kit.get_or_insert_default();
                    *sound = None;
                    chosen = Some(None);
                    ui.close();
                }
                let hint = tr!(
                    "Un synthétiseur branché en MIDI joue les notes de la piste",
                    "A synthesizer plugged in over MIDI plays the notes of the track"
                );
                let button = ui.selectable_label(current == OUTSIDE.get(), OUTSIDE.get());
                if button.on_hover_text(hint).clicked() {
                    outward = true;
                    ui.close();
                }
                ui.separator();
                if let Some(plugin) = self.choice(ui, true) {
                    chosen = Some(Some(plugin));
                }
            });
        named(&list.response, "Instrument");
        if list.response.clicked() {
            self.query.open();
        }
        if outward {
            (*kit, *sound, *slot) = (None, None, None);
            outside.get_or_insert_with(|| Outside {
                port: self.midi_outputs.first().cloned().unwrap_or_default(),
                channel: 0,
            });
        } else if chosen.is_some() {
            *outside = None;
        }
        self.wants_outputs = outside.is_some() || list.inner.is_some();
        if let Some(outside) = outside {
            outside_controls(ui, outside, &self.midi_outputs);
        }
        match chosen {
            Some(Some(plugin)) => *slot = Some(self.add(next_id, plugin)),
            Some(None) => *slot = None,
            None => {}
        }
        if let Some(slot) = slot {
            ui.horizontal(|ui| self.open_button(ui, slot));
            if let Some(error) = self.rack.error(slot.id) {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    trf!("Absent : {error}", "Missing: {error}"),
                );
            }
            let names = self.rack.extra_outputs(slot.id);
            if !names.is_empty() {
                let buses: Vec<_> = buses.iter().map(|bus| bus.name.as_str()).collect();
                outputs(ui, names, &mut slot.outputs, &buses);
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
            tr!("Recherche en cours…", "Searching…").to_owned()
        } else {
            trf!("{count} plugin(s) CLAP", "{count} CLAP plugin(s)")
        });
        let idle = !self.is_searching();
        if ui
            .add_enabled(
                idle,
                Button::new(tr!("Rechercher à nouveau", "Search again")),
            )
            .clicked()
        {
            self.search(ui.ctx(), settings, true);
            self.presets.clear();
            ui.close();
        }
        let mut result = Ok(());
        if ui
            .add_enabled(
                idle,
                Button::new(tr!("Ajouter un dossier…", "Add a folder…")),
            )
            .on_hover_text(tr!(
                "Les dossiers habituels de CLAP sont déjà examinés",
                "The usual CLAP folders are already searched"
            ))
            .clicked()
        {
            ui.close();
            if let Some(folder) = rfd::FileDialog::new().pick_folder()
                && !settings.plugin_folders.contains(&folder)
            {
                settings.plugin_folders.push(folder);
                result = settings.save().map_err(|error| {
                    trf!(
                        "Dossier non mémorisé : {error}",
                        "Folder not saved: {error}"
                    )
                });
                self.search(ui.ctx(), settings, true);
            }
        }
        let mut forgotten: Option<PathBuf> = None;
        for folder in &settings.plugin_folders {
            ui.horizontal(|ui| {
                ui.weak(folder.display().to_string());
                if ui
                    .add_enabled(idle, Button::new("×").small())
                    .says(tr!(
                        "Ne plus examiner ce dossier",
                        "Stop searching this folder"
                    ))
                    .clicked()
                {
                    forgotten = Some(folder.clone());
                }
            });
        }
        if let Some(folder) = forgotten {
            settings.plugin_folders.retain(|known| *known != folder);
            result = settings.save().map_err(|error| {
                trf!(
                    "Dossier non oublié : {error}",
                    "Folder not removed: {error}"
                )
            });
            self.search(ui.ctx(), settings, false);
        }
        ui.separator();
        let mut all = self.rack.holds_all();
        let label = tr!("Laisser tous les plugins de côté", "Set all plugins aside");
        if ui
            .checkbox(&mut all, label)
            .on_hover_text(tr!(
                "Jusqu'à la fermeture. Pour ouvrir un projet dont un plugin fait planter Rustudio",
                "Until you quit. To open a project whose plugin crashes Rustudio"
            ))
            .changed()
        {
            self.rack.hold_all(all);
        }
        let mut failures = self.catalog.failures().peekable();
        if failures.peek().is_some() {
            ui.separator();
            ui.weak(tr!("Inutilisables :", "Unusable:"));
            for (path, error) in failures {
                let name = path.file_name().unwrap_or(path.as_os_str());
                ui.weak(format!("{} : {error}", name.to_string_lossy()))
                    .on_hover_text(path.display().to_string());
            }
        }
        result
    }
}

/// Où va chaque sortie séparée d'un instrument.
fn outputs(ui: &mut Ui, names: &[String], routes: &mut BTreeMap<usize, usize>, buses: &[&str]) {
    const WITH_TRACK: Text = Text("Avec la piste", "With the track");
    open_menu(ui, tr!("Sorties", "Outputs"), |ui| {
        if buses.is_empty() {
            ui.weak(tr!(
                "Créez d'abord un bus dans la table de mixage.",
                "First create a bus in the mixer."
            ));
            return;
        }
        list_area(ui).show(ui, |ui| {
            for (output, name) in names.iter().enumerate() {
                let current = routes.get(&output).copied();
                let place = |bus: Option<usize>| {
                    let name = bus.and_then(|bus| buses.get(bus));
                    name.copied().unwrap_or(WITH_TRACK.get())
                };
                ui.push_id(output, |ui| {
                    ui.menu_button(format!("{name} : {}", place(current)), |ui| {
                        for bus in std::iter::once(None).chain((0..buses.len()).map(Some)) {
                            if ui.selectable_label(bus == current, place(bus)).clicked() {
                                match bus {
                                    Some(bus) => routes.insert(output, bus),
                                    None => routes.remove(&output),
                                };
                            }
                        }
                    });
                });
            }
        });
    });
}

fn parameters(ui: &mut Ui, rack: &mut Rack, id: u64) {
    let count = rack.parameter_count(id);
    if count == 0 {
        ui.weak(tr!(
            "Ce plugin n'a aucun réglage à montrer.",
            "This plugin has no settings to show."
        ));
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
                            ui.weak(tr!("(réglage caché)", "(hidden setting)"));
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

/// Sortie et canal d'une piste jouée par un appareil extérieur.
fn outside_controls(ui: &mut Ui, outside: &mut Outside, outputs: &[String]) {
    let list = ComboBox::from_id_salt("outside-port")
        .selected_text(if outside.port.is_empty() {
            tr!("Choisir une sortie", "Choose an output")
        } else {
            &outside.port
        })
        .width(150.0)
        .truncate()
        .show_ui(ui, |ui| {
            if outputs.is_empty() {
                ui.weak(tr!(
                    "Aucune sortie MIDI branchée",
                    "No MIDI output plugged in"
                ));
            }
            for name in outputs {
                ui.selectable_value(&mut outside.port, name.clone(), name);
            }
        });
    named(&list.response, tr!("Sortie MIDI", "MIDI output"));
    ui.horizontal(|ui| {
        ui.label(tr!("Canal", "Channel"));
        let mut channel = outside.channel + 1;
        if ui
            .add(eframe::egui::DragValue::new(&mut channel).range(1..=16))
            .changed()
        {
            outside.channel = channel - 1;
        }
    });
    if !outside.port.is_empty() {
        crate::midi_panel::state(ui, &outside.port, outputs, &[]);
    }
    ui.weak(tr!(
        "Le son sort de l'appareil : il n'est ni dans le mixage ni dans \
         l'export. Pour l'y mettre, enregistrez-le sur une piste audio.",
        "The sound comes out of the device: it is neither in the mix nor in \
         exports. To add it, record it on an audio track."
    ));
}

/// Clé d'un plugin absent, pour les tests.
#[cfg(test)]
pub fn missing(id: u64) -> PluginSlot {
    PluginSlot {
        id,
        key: daw_plugins::PluginKey {
            path: "absent.clap".into(),
            id: tr!("absent", "missing").into(),
        },
        name: tr!("Absent", "Missing").into(),
        enabled: true,
        state: None,
        automation: Vec::new(),
        links: Vec::new(),
        outputs: BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;
    use daw_plugins::PluginState;
    use eframe::egui::{Event, PointerButton, Pos2, RawInput, Rect};

    /// Une fenêtre sans écran, où l'on clique sur les textes affichés.
    struct Screen {
        ctx: Context,
        clock: f64,
        texts: Vec<(String, Rect)>,
    }

    impl Screen {
        fn new() -> Self {
            Self {
                ctx: Context::default(),
                clock: 0.0,
                texts: Vec::new(),
            }
        }

        fn frame(&mut self, events: Vec<Event>, content: &mut dyn FnMut(&mut Ui)) {
            self.clock += 0.1;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
                time: Some(self.clock),
                events,
                ..Default::default()
            };
            let output = self.ctx.run_ui(input, |ui| content(ui));
            let shapes = output.shapes.iter();
            let texts = shapes.filter_map(|shape| match &shape.shape {
                Shape::Text(text) => {
                    let name = text.galley.text().to_owned();
                    Some((name, text.visual_bounding_rect()))
                }
                _ => None,
            });
            self.texts = texts.collect();
            output.drop_without_applying_deltas();
        }

        fn click(&mut self, position: Pos2, content: &mut dyn FnMut(&mut Ui)) {
            let button = |pressed| Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for events in [
                vec![Event::PointerMoved(position)],
                vec![button(true)],
                vec![button(false)],
                Vec::new(),
                Vec::new(),
            ] {
                self.frame(events, content);
            }
        }

        fn find(&self, text: &str) -> Pos2 {
            let found = self.texts.iter().rev().find(|(shown, _)| shown == text);
            found
                .unwrap_or_else(|| panic!("{text} absent de {:?}", self.texts))
                .1
                .center()
        }

        fn click_text(&mut self, text: &str, content: &mut dyn FnMut(&mut Ui)) {
            self.click(self.find(text), content);
        }
    }

    #[test]
    fn a_separate_output_is_sent_to_a_bus_and_back() {
        let mut screen = Screen::new();
        let names = ["Caisse claire", "Cymbales"].map(str::to_owned);
        let mut routes = BTreeMap::new();
        let mut show = |ui: &mut Ui| outputs(ui, &names, &mut routes, &["Batterie", "Fond"]);
        screen.frame(Vec::new(), &mut show);
        screen.click_text("Sorties", &mut show);
        screen.click_text("Cymbales : Avec la piste", &mut show);
        screen.click_text("Fond", &mut show);
        // Les menus restent ouverts, pour régler les autres sorties.
        screen.click_text("Caisse claire : Avec la piste", &mut show);
        screen.click_text("Batterie", &mut show);
        screen.click_text("Cymbales : Fond", &mut show);
        screen.click_text("Avec la piste", &mut show);
        assert_eq!(routes, BTreeMap::from([(0, 0)]));
    }

    #[test]
    fn favorites_come_first_and_a_search_picks_with_enter() {
        let folder = std::env::temp_dir().join(format!("rustudio-favoris-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Essai.clap"), "").unwrap();
        let mut screen = Screen::new();
        let mut plugins = Plugins::new(&screen.ctx);
        let describe = |path: &std::path::Path| {
            let info = |name: &str| PluginInfo {
                key: daw_plugins::PluginKey {
                    path: path.to_owned(),
                    id: name.to_owned(),
                },
                name: name.to_owned(),
                vendor: "Maison".to_owned(),
                instrument: false,
            };
            Ok(["Alto", "Basse", "Chœur"].map(info).to_vec())
        };
        let search = vec![folder.clone()];
        (plugins.catalog).search(search, None, false, Arc::new(describe), || {});
        while !plugins.catalog.poll() {
            std::thread::yield_now();
        }
        std::fs::remove_dir_all(&folder).unwrap();

        let mut slots = Vec::new();
        let mut show = |ui: &mut Ui| {
            plugins.add_menu(ui, &mut slots, 1);
        };
        screen.frame(Vec::new(), &mut show);
        screen.click_text("Ajouter un plugin", &mut show);
        assert!(screen.find("Alto").y < screen.find("Chœur").y);
        // L'étoile est à gauche du nom.
        let name = screen.texts.iter().find(|(text, _)| text == "Chœur");
        let star = name.unwrap().1.left_center() - vec2(20.0, 0.0);
        screen.click(star, &mut show);
        assert!(screen.find("Chœur").y < screen.find("Alto").y);
        screen.frame(vec![Event::Text("maison BA".to_owned())], &mut show);
        screen.frame(Vec::new(), &mut show);
        assert!(!screen.texts.iter().any(|(text, _)| text == "Alto"));
        let enter = Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        };
        screen.frame(vec![enter], &mut show);
        assert_eq!(slots.len(), 1);
        assert_eq!(slots[0].name, "Basse");
        let mut settings = Settings::default();
        assert!(plugins.write_choices(&mut settings));
        assert!(!plugins.write_choices(&mut settings));
        assert!(settings.favorite_plugins.iter().eq(["Chœur"]));
    }

    #[test]
    fn a_search_finds_words_in_any_order_without_accents() {
        let query = |text: &str| Query {
            text: text.to_owned(),
            focus: false,
        };
        let texts = ["Synthé à trois sorties", "Rustudio"];
        assert!(query("").accepts(&texts));
        assert!(query("  rust SYNTHE ").accepts(&texts));
        assert!(query("Sort trois à").accepts(&texts));
        assert!(!query("synthé effet").accepts(&texts));
    }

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
