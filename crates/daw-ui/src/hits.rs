//! Détail d'un clip audio : lecture à l'envers, attaques du son et points d'ancrage.
//!
//! Un point d'ancrage attache un instant du son à un instant du clip. Ceux qui servent à
//! caler un clip s'arrêtent à ses bords : ce qui l'entoure ne bouge pas.

use daw_core::lang::percent_sign;
use daw_core::{tr, trf};
use std::path::PathBuf;

use daw_core::TempoMap;
use daw_io::{Attack, MIN_WARP_GAP, Warp, WarpPoint};
use eframe::egui::{Slider, Ui};

use crate::kit::Kit;
use crate::media::Media;
use crate::piano::GRIDS;
use crate::project::{Clip, MIN_CLIP_SECONDS, Note, Project, Selection, Track};
use crate::rhythm::swung_steps;

/// Vitesses permises entre deux points d'ancrage.
const SLOWEST: f64 = 0.25;
const FASTEST: f64 = 4.0;
/// Distance à laquelle un point posé à la souris va sur l'attaque voisine.
const REACH_SECONDS: f64 = 0.04;
/// Un clip commence un peu avant l'attaque : le court fondu de son bord l'adoucirait.
const LEAD_SECONDS: f64 = 0.003;
/// Parts d'un clip envoyées dans un kit, au plus.
const MAX_SLICES: usize = 64;
/// Touche de la première part.
const FIRST_KEY: u8 = 36;

/// Attaque entendue dans un clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    /// Dans le projet.
    pub time: f64,
    pub level: f32,
}

/// Attaque, et l'instant où l'amener.
struct Target {
    hit: Hit,
    wanted: f64,
}

/// Réglages communs à tous les clips.
#[derive(Debug, Clone, Copy)]
pub struct HitSettings {
    /// Grille où caler les attaques, en noires.
    pub grid: f64,
    /// De 0 (rien ne bouge) à 1 (sur la grille).
    pub strength: f32,
    /// De 0 (les coups les plus forts) à 1 (tous).
    pub sensitivity: f32,
    /// Marque les attaques sur les clips choisis.
    pub shown: bool,
}

impl Default for HitSettings {
    fn default() -> Self {
        Self {
            grid: 0.25,
            strength: 1.0,
            sensitivity: 0.5,
            shown: false,
        }
    }
}

/// Ce que demande le menu d'un clip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitEdit {
    Reverse,
    /// Pose un point d'ancrage à cet instant du projet.
    Anchor(f64),
    /// Retire le point le plus proche.
    Release(f64),
    ReleaseAll,
    Split,
    Quantize,
    /// Fait un kit des coups du clip.
    Slice,
}

impl Clip {
    /// Change l'instant du son où commence le clip, sans déplacer les autres prises.
    fn start_content_at(&mut self, offset: f64) {
        let ahead = offset - self.offset;
        for point in &mut self.volume {
            point.time += ahead;
        }
        self.offset = offset;
        if let Some(take) = self.takes.get_mut(self.take) {
            take.origin += ahead;
        }
    }

    /// Instant du son tel quel entendu à cet instant du projet.
    pub fn source_at(&self, time: f64) -> f64 {
        self.stretch.origin(time - self.start + self.offset)
    }

    /// Instant du projet où s'entend cet instant du son.
    pub fn heard_at(&self, source: f64) -> f64 {
        self.stretch.place(source) + self.start - self.offset
    }

    /// Joue à l'envers ce que joue le clip, ou le remet à l'endroit. `length` : durée du
    /// fichier.
    pub fn reverse(&mut self, length: f64) {
        let turned = self.stretch.reversed;
        let length = turned.unwrap_or(length);
        self.stretch.reversed = turned.is_none().then_some(length);
        let offset = self.stretch.lasting(length) - self.offset - self.length;
        // Le volume dessiné se retourne avec le clip.
        let edges = 2.0 * self.offset + self.length;
        for point in &mut self.volume {
            point.time = edges - point.time;
        }
        self.volume.reverse();
        // Un clip sans prise ne commence pas avant son fichier.
        let earliest = if self.takes.is_empty() {
            0.0
        } else {
            f64::NEG_INFINITY
        };
        self.start_content_at(offset.max(earliest));
    }

    /// Applique `change` au clip remis à l'endroit, puis le retourne à nouveau s'il le
    /// faut. Le second argument de `change` donne la place d'un instant du projet.
    fn forward(&mut self, change: impl FnOnce(&mut Self, &dyn Fn(f64) -> f64)) {
        if let Some(length) = self.stretch.reversed {
            let edges = self.start + self.end();
            self.reverse(length);
            change(self, &|time| edges - time);
            self.reverse(length);
        } else {
            change(self, &|time| time);
        }
    }

    /// Attaques entendues dans le clip, dans l'ordre. Vide tant que le fichier se charge.
    pub fn hits(&self, media: &Media, sensitivity: f32) -> Vec<Hit> {
        let Some(audio) = media.get(&self.source).filter(|_| !self.is_midi()) else {
            return Vec::new();
        };
        let heard = |attack: &Attack| Hit {
            time: self.heard_at(attack.time),
            level: attack.level,
        };
        // Un clip coupé sur une attaque la garde malgré les arrondis.
        let inside = self.start - 1.0e-4..self.end() - 1.0e-4;
        let hits = audio.attacks.iter().map(heard);
        let mut hits: Vec<_> = hits.filter(|hit| inside.contains(&hit.time)).collect();
        hits.sort_by(|a, b| a.time.total_cmp(&b.time));
        let loudest = hits.iter().fold(0.0_f32, |most, hit| most.max(hit.level));
        let range_db = 6.0 + 48.0 * sensitivity;
        let floor = loudest * 10.0_f32.powf(-range_db / 20.0);
        hits.retain(|hit| hit.level >= floor);
        hits
    }

    /// Points d'ancrage posés dans le clip, sans ceux de ses bords : rang et instant du
    /// projet.
    pub fn anchors(&self) -> impl Iterator<Item = (usize, f64)> {
        let edges = self.start + MIN_WARP_GAP..self.end() - MIN_WARP_GAP;
        let points = self.stretch.warp.points().enumerate();
        points
            .map(|(rank, point)| (rank, self.heard_at(point[0])))
            .filter(move |(_, time)| edges.contains(time))
    }

    /// Remplace les points d'ancrage d'un clip à l'endroit : instants du son et du
    /// projet, dans l'ordre. Ses bords et ce qui est en dehors gardent leur place.
    fn set_anchors(&mut self, anchors: &[WarpPoint]) {
        let ratio = self.stretch.ratio;
        let warp = &self.stretch.warp;
        let placed = |time: f64| (time - self.start + self.offset) / ratio;
        let (first, last) = (self.source_at(self.start), self.source_at(self.end()));
        // Une attaque amenée au tout début du clip en devient le début.
        let opening = anchors
            .first()
            .filter(|anchor| placed(anchor[1]) - self.offset / ratio < MIN_WARP_GAP);
        let (head, from, ahead) = match opening {
            Some([source, time]) => (*source, warp.place(*source), {
                warp.place(*source) - placed(*time)
            }),
            None => (first, self.offset / ratio, 0.0),
        };
        let before = warp.points().filter(|point| point[0] < head);
        let after = warp.points().filter(|point| point[0] > last);
        let inside = anchors.iter().skip(usize::from(opening.is_some()));
        let points: Vec<_> = before
            .chain([[head, from]])
            .chain(inside.map(|anchor| [anchor[0], placed(anchor[1]) + ahead]))
            .chain([[last, placed(self.end()) + ahead]])
            .chain(after.map(|point| [point[0], point[1] + ahead]))
            .collect();
        let offset = self.offset + ahead * ratio;
        let opens_at = opening.map(|anchor| anchor[1]);
        self.stretch.warp = Warp::new(&points);
        self.start_content_at(offset);
        if let Some(time) = opens_at {
            let lead = LEAD_SECONDS - (time - self.start);
            let lead = lead.min(self.start).min(self.offset).max(0.0);
            self.start -= lead;
            self.offset -= lead;
            self.length += lead;
        }
    }

    /// Déplace un point d'ancrage, entre ses voisins.
    pub fn move_anchor(&mut self, rank: usize, time: f64) {
        self.forward(|clip, place| clip.move_forward_anchor(rank, place(time)));
    }

    fn move_forward_anchor(&mut self, rank: usize, time: f64) {
        let mut points: Vec<_> = self.stretch.warp.points().collect();
        let Some([source, _]) = points.get(rank).copied() else {
            return;
        };
        let before = rank.checked_sub(1).map_or([0.0; 2], |rank| points[rank]);
        let wanted = (time - self.start + self.offset) / self.stretch.ratio;
        let gap = source - before[0];
        let mut low = before[1] + (gap * SLOWEST).max(MIN_WARP_GAP);
        let mut high = before[1] + gap * FASTEST;
        if let Some(after) = points.get(rank + 1) {
            let gap = after[0] - source;
            low = low.max(after[1] - gap * FASTEST);
            high = high.min(after[1] - (gap * SLOWEST).max(MIN_WARP_GAP));
        }
        if low <= high {
            points[rank][1] = wanted.clamp(low, high);
            self.stretch.warp = Warp::new(&points);
        }
    }

    /// Ancres du clip : instants du son et du projet.
    fn anchored(&self) -> Vec<WarpPoint> {
        let points: Vec<_> = self.stretch.warp.points().collect();
        self.anchors()
            .map(|(rank, time)| [points[rank][0], time])
            .collect()
    }

    fn add_anchor(&mut self, time: f64) {
        let mut anchors = self.anchored();
        if anchors.iter().all(|a| (a[1] - time).abs() > MIN_WARP_GAP) {
            anchors.push([self.source_at(time), time]);
            anchors.sort_by(|a, b| a[1].total_cmp(&b[1]));
            self.set_anchors(&anchors);
        }
    }

    fn release_anchor(&mut self, time: f64) {
        let mut anchors = self.anchored();
        let gap = |anchor: &WarpPoint| (anchor[1] - time).abs();
        let ranks = 0..anchors.len();
        if let Some(rank) = ranks.min_by(|a, b| gap(&anchors[*a]).total_cmp(&gap(&anchors[*b]))) {
            anchors.remove(rank);
            if anchors.is_empty() {
                self.release_all();
            } else {
                self.set_anchors(&anchors);
            }
        }
    }

    /// Rend au son sa vitesse. Le clip joue la même partie du fichier.
    pub fn release_all(&mut self) {
        let (first, last) = (self.source_at(self.start), self.source_at(self.end()));
        let length = self.length;
        self.stretch.warp = Warp::default();
        self.start_content_at(self.stretch.place(first));
        self.length = (self.stretch.place(last) - self.offset).max(MIN_CLIP_SECONDS);
        self.fade_in *= self.length / length;
        self.fade_out *= self.length / length;
        self.limit_fades();
    }

    /// Amène les attaques sur la grille. Une seule par trait, la plus forte : les autres
    /// suivent le mouvement, sans quoi deux coups n'en feraient plus qu'un.
    fn quantize_hits(&mut self, hits: &[Hit], map: &TempoMap, settings: HitSettings) {
        let inside = self.start - MIN_WARP_GAP..self.end() - MIN_WARP_GAP;
        let mut targets: Vec<Target> = Vec::new();
        for hit in hits {
            let steps = swung_steps(map, map.quarters(hit.time), settings.grid, 0.0);
            let line = steps.first().map_or(hit.time, |step| map.seconds(*step));
            // Hors du clip, l'attaque serait perdue.
            let line = if inside.contains(&line) {
                line.max(self.start)
            } else {
                hit.time
            };
            let wanted = hit.time + f64::from(settings.strength) * (line - hit.time);
            match targets.last_mut() {
                Some(last) if wanted - last.wanted < MIN_WARP_GAP => {
                    if hit.level > last.hit.level {
                        *last = Target { hit: *hit, wanted };
                    }
                }
                _ => targets.push(Target { hit: *hit, wanted }),
            }
        }
        self.forward(|clip, place| {
            for target in &mut targets {
                target.hit.time = place(target.hit.time);
                target.wanted = place(target.wanted);
            }
            targets.sort_by(|a, b| a.hit.time.total_cmp(&b.hit.time));
            clip.anchor_targets(targets);
        });
    }

    /// Ancre ces attaques à leur nouvelle place. Ce qui demanderait une vitesse extrême
    /// reste entre ses voisins.
    fn anchor_targets(&mut self, mut targets: Vec<Target>) {
        loop {
            let first = [self.source_at(self.start), self.start];
            let last = [self.source_at(self.end()), self.end()];
            let opens = |target: &Target| target.wanted - self.start < MIN_WARP_GAP;
            let opened = targets.first().is_some_and(opens);
            let places = targets
                .iter()
                .map(|target| [self.source_at(target.hit.time), target.wanted]);
            let pins: Vec<_> = (!opened)
                .then_some(first)
                .into_iter()
                .chain(places)
                .chain([last])
                .collect();
            let level = |pin: usize| {
                let rank = (pin + usize::from(opened)).checked_sub(1);
                let target = rank.and_then(|rank| Some((rank, targets.get(rank)?)));
                target.map(|(rank, target)| (rank, target.hit.level))
            };
            let strained = pins.windows(2).position(|pair| {
                let source = pair[1][0] - pair[0][0];
                let speed = (pair[1][1] - pair[0][1]) / self.stretch.ratio / source;
                source < MIN_WARP_GAP || !(SLOWEST..=FASTEST).contains(&speed)
            });
            let Some(pin) = strained else {
                let anchors: Vec<_> = pins[usize::from(!opened)..pins.len() - 1].to_vec();
                if !anchors.is_empty() {
                    self.set_anchors(&anchors);
                }
                return;
            };
            let sides = [level(pin), level(pin + 1)];
            let weakest = sides
                .into_iter()
                .flatten()
                .min_by(|a, b| a.1.total_cmp(&b.1));
            let Some((rank, _)) = weakest else {
                return;
            };
            targets.remove(rank);
        }
    }

    /// Coupe le clip juste avant ces attaques. Garde la première part et renvoie les autres.
    fn split_at_hits(&mut self, hits: &[Hit], first_id: u64) -> Vec<Self> {
        let mut parts: Vec<Self> = Vec::new();
        for time in hits.iter().map(|hit| hit.time - LEAD_SECONDS) {
            let id = first_id + parts.len() as u64;
            let last = parts.last_mut().unwrap_or(self);
            if last.can_split(time) {
                let part = last.split(time, id);
                parts.push(part);
            }
        }
        parts
    }

    /// Parts du clip, une par attaque ; les plus faibles attaques sont oubliées s'il y en
    /// a trop.
    pub fn slices(&self, mut hits: Vec<Hit>) -> Vec<Self> {
        while hits.len() >= MAX_SLICES {
            let ranks = 0..hits.len();
            let level = |rank: &usize| hits[*rank].level;
            let Some(weakest) = ranks.min_by(|a, b| level(a).total_cmp(&level(b))) else {
                break;
            };
            hits.remove(weakest);
        }
        let mut first = self.clone();
        first.flatten();
        let rest = first.split_at_hits(&hits, 0);
        std::iter::once(first).chain(rest).collect()
    }
}

impl Project {
    /// Applique une demande du menu au clip `id`, et à toute la sélection quand elle y a
    /// un sens. `Slice` passe par `slice_to_kit`, une fois les fichiers écrits.
    pub fn edit_hits(
        &mut self,
        (id, edit): (u64, HitEdit),
        selection: &Selection,
        settings: HitSettings,
        media: &Media,
    ) {
        let map = self.tempo_map();
        let alone = matches!(edit, HitEdit::Anchor(_) | HitEdit::Release(_));
        let mut next_id = self.next_id();
        for track in &mut self.tracks {
            let mut created = Vec::new();
            for clip in &mut track.clips {
                let aimed = clip.id == id || (!alone && selection.contains(&clip.id));
                if !aimed || clip.is_midi() {
                    continue;
                }
                let hits = clip.hits(media, settings.sensitivity);
                match edit {
                    HitEdit::Reverse => {
                        if let Some(audio) = media.get(&clip.source) {
                            clip.reverse(audio.duration());
                        }
                    }
                    HitEdit::Anchor(time) => {
                        let gap = |hit: &&Hit| (hit.time - time).abs();
                        let near = hits.iter().min_by(|a, b| gap(a).total_cmp(&gap(b)));
                        let near = near.filter(|hit| gap(hit) < REACH_SECONDS);
                        let time = near.map_or(time, |hit| hit.time);
                        clip.forward(|clip, place| clip.add_anchor(place(time)));
                    }
                    HitEdit::Release(time) => {
                        clip.forward(|clip, place| clip.release_anchor(place(time)));
                    }
                    HitEdit::ReleaseAll => clip.forward(|clip, _| clip.release_all()),
                    HitEdit::Split => {
                        let parts = clip.split_at_hits(&hits, next_id);
                        next_id += parts.len() as u64;
                        created.extend(parts);
                    }
                    HitEdit::Quantize => clip.quantize_hits(&hits, &map, settings),
                    HitEdit::Slice => {}
                }
            }
            track.clips.append(&mut created);
        }
    }

    /// Remplace le clip `id` par une piste dont le kit joue ses parts, déjà écrites dans
    /// `files`, et par les notes qui refont son rythme. Renvoie le clip MIDI.
    pub fn slice_to_kit(&mut self, id: u64, files: Vec<PathBuf>, parts: &[Clip]) -> Option<u64> {
        let (rank, index) = self.find(id)?;
        let (start, length) = {
            let clip = &self.tracks[rank].clips[index];
            (clip.start, clip.length)
        };
        let count = self.tracks.len();
        self.add_midi_track();
        let source = self.tracks[rank].clone();
        let track = self.tracks.get_mut(count)?;
        let mut kit = Kit::default();
        kit.add(files, Some(FIRST_KEY))?;
        *track = Track {
            name: trf!("{} en kit", "{} as a kit"; source.name),
            kit: Some(kit),
            instrument: track.instrument.take(),
            // Le même mixage : rien ne change à l'écoute.
            gain_db: source.gain_db,
            pan: source.pan,
            muted: source.muted,
            soloed: source.soloed,
            effects: source.effects,
            output: source.output,
            sends: source.sends,
            ..Track::default()
        };
        let notes = parts.iter().zip(FIRST_KEY..).map(|(part, pitch)| Note {
            start: part.start - start,
            length: part.length,
            pitch,
            velocity: 1.0,
        });
        let notes = notes.collect();
        let made = self.add_midi_clip(count, start, length)?;
        self.clip_mut(made)?.notes = Some(notes);
        self.remove_clips(&Selection::from([id]));
        Some(made)
    }
}

/// Lecture à l'envers, attaques et points d'ancrage. `at` : instant du projet visé par la
/// souris.
pub fn menu(ui: &mut Ui, clip: &Clip, at: f64, settings: &mut HitSettings) -> Option<HitEdit> {
    let mut edit = None;
    let mut reversed = clip.stretch.reversed.is_some();
    let hint = tr!(
        "Joue à l'envers la même partie du fichier",
        "Plays the same part of the file backwards"
    );
    if ui
        .checkbox(&mut reversed, tr!("À l'envers", "Reversed"))
        .on_hover_text(hint)
        .clicked()
    {
        edit = Some(HitEdit::Reverse);
    }
    ui.separator();
    ui.checkbox(
        &mut settings.shown,
        tr!("Montrer les attaques", "Show attacks"),
    )
    .on_hover_text(tr!(
        "Un trait sur chaque coup ou début de note des clips choisis",
        "A line on each hit or note start of the selected clips"
    ));
    ui.horizontal(|ui| {
        ui.label(tr!("Sensibilité", "Sensitivity"));
        ui.add(Slider::new(&mut settings.sensitivity, 0.0..=1.0).show_value(false))
            .on_hover_text(tr!(
                "À gauche, seuls les coups les plus forts comptent",
                "On the left, only the loudest hits count"
            ));
    });
    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(260.0);
        ui.label(tr!("Grille", "Grid"));
        for (grid, name) in GRIDS {
            ui.selectable_value(&mut settings.grid, grid, name.get());
        }
    });
    ui.horizontal(|ui| {
        ui.label(tr!("Force", "Strength"));
        let mut percent = settings.strength * 100.0;
        let slider = Slider::new(&mut percent, 0.0..=100.0)
            .fixed_decimals(0)
            .suffix(percent_sign());
        ui.add(slider).on_hover_text(tr!(
            "En dessous de 100 %, les coups gardent une part de leur avance ou de leur retard",
            "Below 100%, hits keep part of their lead or delay"
        ));
        settings.strength = percent / 100.0;
    });
    let mut button = |ui: &mut Ui, text: &str, hint: &str, wanted: HitEdit| {
        if ui.button(text).on_hover_text(hint).clicked() {
            edit = Some(wanted);
            ui.close();
        }
    };
    button(
        ui,
        tr!("Caler sur la grille", "Snap to the grid"),
        tr!(
            "Étire le son entre les attaques, sans toucher à leur son ni aux bords du clip",
            "Stretches the sound between attacks, without touching their sound or \
             the edges of the clip"
        ),
        HitEdit::Quantize,
    );
    button(
        ui,
        tr!("Scinder aux attaques", "Split at attacks"),
        tr!("Un clip par coup", "One clip per hit"),
        HitEdit::Split,
    );
    button(
        ui,
        tr!("Envoyer dans un kit", "Send to a kit"),
        tr!(
            "Un son par coup dans l'échantillonneur, et les notes qui refont le rythme",
            "One sound per hit in the sampler, and the notes that rebuild the rhythm"
        ),
        HitEdit::Slice,
    );
    ui.separator();
    button(
        ui,
        tr!("Poser un point d'ancrage ici", "Add an anchor point here"),
        tr!(
            "Sur l'attaque la plus proche. Tirez ensuite son repère, en bas du \
             clip ; Alt : sans grille",
            "On the nearest attack. Then drag its handle, at the bottom of the \
             clip; Alt: no grid"
        ),
        HitEdit::Anchor(at),
    );
    if clip.anchors().next().is_some() {
        button(
            ui,
            tr!(
                "Retirer le point le plus proche",
                "Remove the nearest point"
            ),
            tr!(
                "Le son s'étire alors entre ses voisins",
                "The sound then stretches between its neighbours"
            ),
            HitEdit::Release(at),
        );
        button(
            ui,
            tr!("Retirer tous les points", "Remove all points"),
            tr!("Rend au son sa vitesse", "Gives the sound its speed back"),
            HitEdit::ReleaseAll,
        );
    }
    edit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::tests::project;
    use crate::stretch::tests::{hits as heard_hits, load, sound};
    use std::path::Path;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 2.0e-4, "{a} au lieu de {b}");
    }

    /// Batterie jouée à la main à 120 BPM : avance ou retard de chaque croche.
    const DRIFT: [f64; 8] = [0.0, 0.018, -0.022, 0.031, -0.012, 0.027, -0.035, 0.009];

    fn played(name: &str, first: f64) -> PathBuf {
        let name = format!("rustudio-{name}-{}.wav", std::process::id());
        let path = std::env::temp_dir().join(name);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        };
        let mut sound = vec![0.0_f32; 120_000];
        let mut seed = 3_u32;
        for (rank, drift) in DRIFT.iter().enumerate() {
            let start = ((first + 0.25 * rank as f64 + drift) * 48_000.0) as usize;
            for index in 0..7_000 {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                let level = if rank % 2 == 0 { 0.8 } else { 0.5 };
                sound[start + index] += level * noise * (-(index as f32) / 900.0).exp();
            }
        }
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for sample in sound {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
        path
    }

    fn with_loop(path: &Path, offset: f64) -> Project {
        let mut project = project(vec![Vec::new()]);
        let mut clip = Clip::audio(1, path.to_owned(), 1.0);
        (clip.offset, clip.length) = (offset, 2.0);
        project.tracks[0].clips.push(clip);
        project
    }

    #[test]
    fn a_hand_played_loop_lands_on_the_grid_without_doubling() {
        let path = played("main", 0.2);
        let all = Selection::from([1]);
        let settings = HitSettings::default();
        // Le clip commence 15 ms avant le premier coup, ou pile dessus.
        for offset in [0.185, 0.2] {
            let mut project = with_loop(&path, offset);
            let mut media = Media::default();
            load(&mut media, &project);
            let quantize = (1, HitEdit::Quantize);
            project.edit_hits(quantize, &all, settings, &media);
            let clip = &project.tracks[0].clips[0];
            close(clip.start, 0.997);
            close(clip.end(), 3.0);
            load(&mut media, &project);
            let heard = sound(&project, &media);
            let found = heard_hits(&heard);
            assert_eq!(found.len(), 8, "{found:?}");
            for (rank, time) in found.iter().enumerate() {
                let wanted = 1.0 + 0.25 * rank as f64;
                assert!((time - wanted).abs() < 0.001, "{rank} : {time}");
            }
            // Entre deux coups, tout s'est éteint.
            for rank in 0..8 {
                let from = ((1.0 + 0.25 * f64::from(rank) + 0.2) * 48_000.0) as usize;
                assert!(heard[from..from + 1_500].iter().all(|s| s.abs() < 0.03));
            }
            // Recommencer ne change plus rien.
            let before = project.tracks[0].clips[0].clone();
            project.edit_hits(quantize, &all, settings, &media);
            for (a, b) in before.anchors().zip(project.tracks[0].clips[0].anchors()) {
                close(a.1, b.1);
            }
            // Et tout retirer rend le son d'origine.
            project.edit_hits((1, HitEdit::ReleaseAll), &all, settings, &media);
            assert!(project.tracks[0].clips[0].stretch.shape().is_plain());
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_clip_turned_twice_is_back() {
        let path = played("envers", 0.2);
        let mut project = with_loop(&path, 0.3);
        let mut media = Media::default();
        load(&mut media, &project);
        let all = Selection::from([1]);
        let settings = HitSettings::default();
        project.edit_hits((1, HitEdit::Quantize), &all, settings, &media);
        load(&mut media, &project);
        let forward = sound(&project, &media);
        let old = project.tracks[0].clips[0].clone();
        project.edit_hits((1, HitEdit::Reverse), &all, settings, &media);
        let clip = &project.tracks[0].clips[0];
        assert!(clip.stretch.reversed.is_some());
        for (a, b) in old
            .hits(&media, 1.0)
            .iter()
            .zip(clip.hits(&media, 1.0).iter().rev())
        {
            close(a.time - 1.0, 3.0 - b.time);
        }
        load(&mut media, &project);
        // Les mêmes coups, retournés : le bruit qui s'éteint va maintenant en montant.
        let backward = sound(&project, &media);
        let energy = |sound: &[f32], from: f64, to: f64| {
            let range = (from * 48_000.0) as usize..(to * 48_000.0) as usize;
            sound[range].iter().map(|s| s * s).sum::<f32>()
        };
        for part in 0..20 {
            let from = 0.1 * f64::from(part);
            let there = energy(&forward, 1.0 + from, 1.1 + from);
            let here = energy(&backward, 2.9 - from, 3.0 - from);
            assert!((there - here).abs() < 0.1 * there.max(here) + 0.1, "{part}");
        }
        // Un point d'ancrage tiré à l'envers suit la souris, et les bords tiennent.
        let clip = &mut project.tracks[0].clips[0];
        let (rank, time) = clip.anchors().nth(3).unwrap();
        let mut moved = clip.clone();
        moved.move_anchor(rank, time + 0.03);
        close(moved.anchors().nth(3).unwrap().1, time + 0.03);
        close(moved.offset, clip.offset);
        project.edit_hits((1, HitEdit::Reverse), &all, settings, &media);
        let clip = &project.tracks[0].clips[0];
        assert!(clip.stretch.reversed.is_none());
        close(clip.offset, old.offset);
        for (a, b) in old.anchors().zip(clip.anchors()) {
            close(a.1, b.1);
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_split_clip_still_plays_the_same() {
        let path = played("coupe", 0.2);
        let mut project = with_loop(&path, 0.1);
        let mut media = Media::default();
        load(&mut media, &project);
        let before = sound(&project, &media);
        let all = Selection::from([1]);
        let settings = HitSettings::default();
        project.edit_hits((1, HitEdit::Split), &all, settings, &media);
        let clips = &project.tracks[0].clips;
        assert_eq!(clips.len(), 9);
        for (rank, clip) in clips.iter().skip(1).enumerate() {
            close(clip.start, 1.097 + 0.25 * rank as f64 + DRIFT[rank]);
        }
        let after = sound(&project, &media);
        let gap = before.iter().zip(&after).map(|(a, b)| (a - b).abs());
        assert!(gap.fold(0.0, f32::max) < 1.0e-4);
        // Seuls les coups les plus forts.
        let few = HitSettings {
            sensitivity: 0.0,
            ..settings
        };
        assert_eq!(few.strength, 1.0);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_moved_anchor_pulls_the_sound_around_it_only() {
        let path = played("ancre", 0.2);
        let mut project = with_loop(&path, 0.2);
        let mut media = Media::default();
        load(&mut media, &project);
        let none = Selection::new();
        let settings = HitSettings::default();
        // À 20 ms du troisième coup : le point va dessus.
        let add = HitEdit::Anchor(1.5 + DRIFT[2] + 0.02);
        project.edit_hits((1, add), &none, settings, &media);
        let clip = &mut project.tracks[0].clips[0];
        let (rank, time) = clip.anchors().next().unwrap();
        close(time, 1.5 + DRIFT[2]);
        clip.move_anchor(rank, 1.6);
        let hits = clip.hits(&media, 1.0);
        close(hits[2].time, 1.6);
        close(hits[0].time, 1.0);
        assert!(hits[1].time > 1.25 + DRIFT[1] && hits[3].time > 1.75 + DRIFT[3]);
        // Pas plus loin que la vitesse permise.
        clip.move_anchor(rank, 9.0);
        assert!(clip.anchors().next().unwrap().1 < 3.0);
        assert_eq!((clip.start, clip.length), (1.0, 2.0));
        // Enregistré, relu, puis retiré.
        let file = path.with_extension("rustudio");
        project.save(&file).unwrap();
        let opened = Project::load(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        assert_eq!(
            opened.tracks[0].clips[0].stretch,
            project.tracks[0].clips[0].stretch
        );
        project.edit_hits((1, HitEdit::Release(1.0)), &none, settings, &media);
        let clip = &project.tracks[0].clips[0];
        assert!(clip.stretch.is_default());
        close(clip.length, 2.0);
        close(clip.offset, 0.2);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_sliced_clip_plays_the_same_from_its_kit() {
        let path = played("kit", 0.2);
        let mut project = with_loop(&path, 0.2);
        project.tracks[0].gain_db = -3.0;
        project.tracks[0].clips[0].gain_db = 2.0;
        let mut media = Media::default();
        load(&mut media, &project);
        let clip = project.tracks[0].clips[0].clone();
        let parts = clip.slices(clip.hits(&media, 0.5));
        assert_eq!(parts.len(), 8);
        let files: Vec<_> = (0..8)
            .map(|rank| path.with_extension(format!("{rank}.wav")))
            .collect();
        for (part, file) in parts.iter().zip(&files) {
            let setup = crate::sync::part_setup(part, media.of_clip(part).unwrap());
            daw_io::bounce_wav(file, 48_000, setup).unwrap();
        }
        let render = |project: &Project, media: &Media| {
            let setup = crate::sync::full_setup(project, media, 48_000);
            let mut output = Vec::new();
            daw_core::render_offline(48_000, setup, 1.0, |left, _| {
                output.extend_from_slice(left);
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
            output
        };
        let before = render(&project, &media);
        let made = project.slice_to_kit(1, files.clone(), &parts).unwrap();
        assert!(project.tracks[0].clips.is_empty());
        assert_eq!(project.find(made), Some((1, 0)));
        load(&mut media, &project);
        let after = render(&project, &media);
        for file in files.iter().chain([&path]) {
            std::fs::remove_file(file).unwrap();
        }
        let frames = 48_000..144_000;
        let gap = before[frames.clone()].iter().zip(&after[frames]);
        let gap = gap.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(gap < 0.02, "écart de {gap}");
    }

    #[test]
    fn two_hits_on_one_line_stay_two() {
        let map = project(Vec::new()).tempo_map();
        let mut clip = Clip::audio(1, PathBuf::from("a.wav"), 0.0);
        clip.length = 2.0;
        let hit = |time, level| Hit { time, level };
        let hits = [
            hit(0.48, 0.3),
            hit(0.53, 0.9),
            hit(0.97, 0.5),
            hit(1.96, 0.5),
        ];
        let settings = HitSettings {
            grid: 1.0,
            ..Default::default()
        };
        clip.quantize_hits(&hits, &map, settings);
        close(clip.heard_at(0.53), 0.5);
        assert!(clip.heard_at(0.48) < 0.49);
        close(clip.heard_at(0.97), 1.0);
        // Son trait est la fin du clip : il reste là.
        close(clip.heard_at(1.96), 1.96);
        // À moitié, il reste la moitié de l'écart.
        let mut half = Clip::audio(1, PathBuf::from("a.wav"), 0.0);
        half.length = 2.0;
        let settings = HitSettings {
            strength: 0.5,
            ..settings
        };
        half.quantize_hits(&hits[2..3], &map, settings);
        close(half.heard_at(0.97), 0.985);
    }
}
