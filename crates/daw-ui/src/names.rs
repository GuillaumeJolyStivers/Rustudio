//! Ce qu'un lecteur d'écran lit : un nom pour tout ce que le clavier atteint.

use eframe::egui::accesskit::{Action, Node, NodeId, Role};
use eframe::egui::{Context, EventFilter, FullOutput, Plugin, Rect, Response, pos2};

/// Écart toléré entre un réglage et le texte qui le nomme, à sa gauche.
const GAP: f32 = 60.0;

/// Nom d'un élément qui ne montre qu'un signe ou une valeur.
pub fn named(response: &Response, name: &str) {
    let ctx = &response.ctx;
    ctx.accesskit_node_builder(response.id, |node| node.set_label(name));
}

/// Nom et contenu d'une zone dessinée : une grille, une règle, une courbe.
pub fn region(response: &Response, name: &str, value: &str) {
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_role(Role::Group);
        node.set_label(name);
        if !value.is_empty() {
            node.set_value(value);
        }
    });
}

/// Garde les flèches à un élément qui a le focus et s'en sert.
pub fn keep_arrows(response: &Response) {
    let filter = EventFilter {
        horizontal_arrows: true,
        vertical_arrows: true,
        ..EventFilter::default()
    };
    let ctx = &response.ctx;
    ctx.memory_mut(|memory| memory.set_focus_lock_filter(response.id, filter));
}

pub trait Says {
    /// Bulle d'un bouton qui ne montre qu'un signe : sa première ligne est aussi son nom.
    fn says(self, text: impl Into<String>) -> Self;
}

impl Says for Response {
    fn says(self, text: impl Into<String>) -> Self {
        let text = text.into();
        named(&self, text.lines().next().unwrap_or_default());
        self.on_hover_text(text)
    }
}

/// Nomme chaque réglage d'après le texte écrit à sa gauche, sinon juste au-dessus, comme
/// le lirait quelqu'un qui voit la fenêtre.
pub struct Names;

impl Plugin for Names {
    fn debug_name(&self) -> &'static str {
        "names"
    }

    fn output_hook(&mut self, _ctx: &Context, output: &mut FullOutput) {
        if let Some(tree) = &mut output.platform_output.accesskit_update {
            name_neighbours(&mut tree.nodes);
        }
    }
}

fn says_something(text: &str) -> bool {
    text.chars().any(char::is_alphabetic)
}

fn place(node: &Node) -> Option<Rect> {
    let area = node.bounds()?;
    let corner = |x: f64, y: f64| pos2(x as f32, y as f32);
    Some(Rect::from_min_max(
        corner(area.x0, area.y0),
        corner(area.x1, area.y1),
    ))
}

fn name_neighbours(nodes: &mut [(NodeId, Node)]) {
    let mut texts = Vec::new();
    let mut unnamed = Vec::new();
    // Barres de titre des fenêtres, que l'on peut replier.
    let mut bars = Vec::new();
    let mut windows = Vec::new();
    for (rank, (_, node)) in nodes.iter().enumerate() {
        let Some(area) = place(node) else {
            continue;
        };
        let text = node.label().or(node.placeholder()).unwrap_or_default();
        if node.role() == Role::Window && says_something(text) {
            windows.push((area, text.to_owned()));
        } else if node.role() == Role::Label {
            let text = node.value().unwrap_or(text);
            if says_something(text) {
                texts.push((area, text.to_owned()));
            }
        } else if says_something(text) {
            // Le champ qui suit un curseur, ou une case, porte son nom.
            if matches!(node.role(), Role::Slider | Role::CheckBox) {
                texts.push((area, text.to_owned()));
            }
        } else if node.supports_action(Action::Focus) && node.labelled_by().is_empty() {
            let setting = matches!(
                node.role(),
                Role::Slider | Role::SpinButton | Role::ComboBox | Role::TextInput | Role::CheckBox
            );
            if setting {
                unnamed.push((area, rank));
            } else if node.role() == Role::Unknown {
                bars.push((area, rank));
            }
        }
    }
    for (area, rank) in bars {
        let title = windows
            .iter()
            .find(|(window, _)| window.contains(area.center()));
        if let Some((_, title)) = title {
            nodes[rank].1.set_label(title.clone());
        }
    }
    unnamed.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
    for (area, rank) in unnamed {
        let center = area.center();
        let beside = texts.iter().filter(|(text, _)| {
            let gap = area.left() - text.right();
            text.y_range().expand(4.0).contains(center.y) && (-4.0..GAP).contains(&gap)
        });
        let beside = beside.max_by(|a, b| a.0.right().total_cmp(&b.0.right()));
        let above = || {
            let above = texts.iter().filter(|(text, _)| {
                let gap = area.top() - text.bottom();
                text.x_range().intersects(area.x_range()) && (-2.0..16.0).contains(&gap)
            });
            above.max_by(|a, b| a.0.bottom().total_cmp(&b.0.bottom()))
        };
        if let Some((_, name)) = beside.or_else(above) {
            let name = name.trim_end_matches([':', ' ']).to_owned();
            nodes[rank].1.set_label(name.clone());
            if nodes[rank].1.role() == Role::Slider {
                texts.push((area, name));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{DragValue, RawInput, Slider};

    use super::*;

    #[test]
    fn a_setting_takes_the_name_written_beside_it() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        ctx.add_plugin(Names);
        let mut value = 1.0;
        let mut names = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                ui.horizontal(|ui| {
                    ui.label("Vitesse :");
                    ui.add(Slider::new(&mut value, 0.0..=2.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Retard");
                    ui.add(DragValue::new(&mut value));
                });
            });
            let tree = output.platform_output.accesskit_update.take().unwrap();
            names = tree
                .nodes
                .iter()
                .filter(|(_, node)| node.role() != Role::Label)
                .filter_map(|(_, node)| Some(node.label()?.to_owned()))
                .collect();
            names.sort();
            output.textures_delta.clear();
        }
        // Le champ à droite du curseur renvoie au nom du curseur.
        assert_eq!(names, ["Retard", "Vitesse"]);
    }
}
