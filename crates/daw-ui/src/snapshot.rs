//! Dessine une image de l'interface sans carte graphique ni écran, pour la relire pendant
//! les essais. `RUSTUDIO_IMAGES` donne le dossier où écrire ; sans lui, rien ne se passe.

use std::collections::HashMap;
use std::path::PathBuf;

use eframe::egui::epaint::{ImageData, Primitive, Vertex};
use eframe::egui::{Color32, Context, FullOutput, Rect, TextureId, pos2};

/// Points d'une image ou d'une texture, de haut en bas.
struct Canvas {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

pub struct Snapshot {
    folder: Option<PathBuf>,
    textures: HashMap<TextureId, Canvas>,
}

impl Snapshot {
    pub fn new() -> Self {
        Self {
            folder: std::env::var_os("RUSTUDIO_IMAGES").map(PathBuf::from),
            textures: HashMap::new(),
        }
    }

    /// Prend en compte une image de l'interface, et l'écrit sous `name` s'il est donné.
    pub fn take(&mut self, ctx: &Context, mut output: FullOutput, name: Option<&str>) {
        let Some(folder) = self.folder.clone() else {
            output.drop_without_applying_deltas();
            return;
        };
        let deltas = std::mem::take(&mut output.textures_delta.set).into_iter();
        for (id, delta) in deltas.flat_map(|(id, all)| all.into_iter().map(move |d| (id, d))) {
            let ImageData::Color(image) = delta.image;
            let (size, pixels) = (image.resolution(), image.pixels().to_vec());
            match (delta.pos, self.textures.get_mut(&id)) {
                (Some([left, top]), Some(whole)) => {
                    for (row, line) in pixels.chunks(size[0]).enumerate() {
                        let from = (top + row) * whole.size[0] + left;
                        whole.pixels[from..from + line.len()].copy_from_slice(line);
                    }
                }
                _ => {
                    self.textures.insert(id, Canvas { size, pixels });
                }
            }
        }
        let Some(name) = name else {
            return;
        };
        let screen = ctx.content_rect();
        let size = [screen.width() as usize, screen.height() as usize];
        let mut canvas = Canvas {
            size,
            pixels: vec![Color32::BLACK; size[0] * size[1]],
        };
        for clipped in ctx.tessellate(output.shapes, 1.0) {
            let Primitive::Mesh(mesh) = clipped.primitive else {
                continue;
            };
            let Some(texture) = self.textures.get(&mesh.texture_id) else {
                continue;
            };
            for corners in mesh.indices.as_chunks::<3>().0 {
                let corners = corners.map(|index| mesh.vertices[index as usize]);
                fill(&mut canvas, corners, texture, clipped.clip_rect);
            }
        }
        std::fs::write(folder.join(format!("{name}.bmp")), bitmap(&canvas)).unwrap();
    }
}

/// Remplit un triangle, couleur et texture interpolées.
fn fill(canvas: &mut Canvas, [a, b, c]: [Vertex; 3], texture: &Canvas, clip: Rect) {
    let side = |p: eframe::egui::Pos2, q: eframe::egui::Pos2, r: eframe::egui::Pos2| {
        (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x)
    };
    let area = side(a.pos, b.pos, c.pos);
    if area.abs() < 1.0e-6 {
        return;
    }
    let bounds = Rect::from_points(&[a.pos, b.pos, c.pos]).intersect(clip);
    let [width, height] = canvas.size;
    let columns =
        bounds.left().max(0.0) as usize..(bounds.right().ceil().max(0.0) as usize).min(width);
    for y in bounds.top().max(0.0) as usize..(bounds.bottom().ceil().max(0.0) as usize).min(height)
    {
        for x in columns.clone() {
            let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
            let parts = [
                side(b.pos, c.pos, at),
                side(c.pos, a.pos, at),
                side(a.pos, b.pos, at),
            ];
            let parts = parts.map(|part| part / area);
            if !clip.contains(at) || parts.iter().any(|part| *part < 0.0) {
                continue;
            }
            let mix = |value: fn(&Vertex) -> f32| {
                value(&a) * parts[0] + value(&b) * parts[1] + value(&c) * parts[2]
            };
            let u = (mix(|v| v.uv.x) * texture.size[0] as f32) as usize;
            let v = (mix(|v| v.uv.y) * texture.size[1] as f32) as usize;
            let (u, v) = (u.min(texture.size[0] - 1), v.min(texture.size[1] - 1));
            let paint = texture.pixels[v * texture.size[0] + u].to_array();
            let color = [
                mix(|v| f32::from(v.color.r())),
                mix(|v| f32::from(v.color.g())),
                mix(|v| f32::from(v.color.b())),
                mix(|v| f32::from(v.color.a())),
            ];
            let over: [f32; 4] =
                std::array::from_fn(|band| color[band] * f32::from(paint[band]) / 255.0);
            let under = &mut canvas.pixels[y * width + x];
            let old = under.to_array();
            let band = |band: usize| {
                (over[band] + f32::from(old[band]) * (1.0 - over[3] / 255.0)).min(255.0) as u8
            };
            *under = Color32::from_rgb(band(0), band(1), band(2));
        }
    }
}

fn bitmap(image: &Canvas) -> Vec<u8> {
    let [width, height] = image.size;
    let size = width * height * 4;
    let mut bytes = b"BM".to_vec();
    for value in [54 + size, 0, 54, 40, width] {
        bytes.extend((value as u32).to_le_bytes());
    }
    // De haut en bas, 32 bits par point.
    bytes.extend((-(height as i32)).to_le_bytes());
    bytes.extend(1_u16.to_le_bytes());
    bytes.extend(32_u16.to_le_bytes());
    for value in [0, size, 0, 0, 0, 0] {
        bytes.extend((value as u32).to_le_bytes());
    }
    for pixel in &image.pixels {
        bytes.extend([pixel.b(), pixel.g(), pixel.r(), 255]);
    }
    bytes
}
