//! Aide intégrée : les premiers pas, puis un sujet par page.

use daw_core::lang::Text;
use daw_core::tr;
use eframe::egui::{Context, Grid, Id, ScrollArea, Ui, Window};

use crate::shortcuts::{GROUPS, Keys};

/// Titre, puis paragraphes. Un paragraphe qui commence par un tiret est une étape.
type Page = (Text, &'static [Text]);

const PAGES: [Page; 9] = [
    (
        Text("Premiers pas", "First steps"),
        &[
            Text(
                "Un morceau se construit sur la timeline : une ligne par piste, le \
                 temps de gauche à droite. Chaque bloc de son ou de notes s'appelle \
                 un clip.",
                "A song is built on the timeline: one line per track, time from left \
                 to right. Each block of sound or notes is called a clip.",
            ),
            Text(
                "- Partez d'un modèle, sur l'écran vide, ou déposez un fichier audio \
                 dans la fenêtre.",
                "- Start from a template, on the empty screen, or drop an audio file \
                 into the window.",
            ),
            Text(
                "- « Lecture » fait entendre le morceau. Cliquez sur la règle, en \
                 haut, pour partir d'ailleurs.",
                "- “Play” plays the song. Click the ruler, at the top, to start from \
                 somewhere else.",
            ),
            Text(
                "- À gauche de chaque piste : son volume, son panoramique, M pour la \
                 rendre muette, S pour l'écouter seule, FX pour ses effets.",
                "- On the left of each track: its volume, its pan, M to mute it, S to \
                 hear it alone, FX for its effects.",
            ),
            Text(
                "- Fichier, « Enregistrer » garde le projet ; Fichier, « Exporter… » \
                 en fait un fichier à écouter partout.",
                "- File, “Save” keeps the project; File, “Export…” makes a file you \
                 can play anywhere.",
            ),
            Text(
                "Tout s'annule avec Édition, « Annuler ». Laissez la souris sur un \
                 bouton pour lire ce qu'il fait.",
                "Everything can be undone with Edit, “Undo”. Rest the mouse on a \
                 button to read what it does.",
            ),
        ],
    ),
    (
        Text("Enregistrer un micro", "Record a microphone"),
        &[
            Text(
                "- Fichier, « Périphériques audio… » : choisissez la sortie et le micro.",
                "- File, “Audio devices…”: choose the output and the microphone.",
            ),
            Text(
                "- Édition, « Nouvelle piste vide », puis R sur la piste : elle est \
                 armée, et son niveau bouge quand vous parlez.",
                "- Edit, “New empty track”, then R on the track: it is armed, and its \
                 level moves when you speak.",
            ),
            Text(
                "- « Enregistrer », dans la barre du haut, lance la prise. Le même \
                 bouton l'arrête.",
                "- “Record”, in the top bar, starts the take. The same button stops it.",
            ),
            Text(
                "- « Décompte » bat une mesure avant de partir ; « Métronome » bat la \
                 mesure pendant la prise, sans s'exporter.",
                "- “Count-in” counts one bar before starting; “Metronome” beats time \
                 during the take, and is never exported.",
            ),
            Text(
                "Une fois pour toutes, mettez le micro près des haut-parleurs et \
                 cliquez sur « Mesurer la latence », en bas : les prises tombent \
                 alors juste à leur place.",
                "Once and for all, put the microphone near the speakers and click \
                 “Measure latency”, at the bottom: takes then land exactly in place.",
            ),
            Text(
                "Avec « Boucle », chaque passage devient une prise. Gardez la \
                 meilleure, ou le meilleur de chacune, sous la piste.",
                "With “Loop”, each pass becomes a take. Keep the best one, or the \
                 best of each, below the track.",
            ),
        ],
    ),
    (
        Text("Écrire des notes", "Write notes"),
        &[
            Text(
                "- Édition, « Nouvelle piste MIDI » ouvre l'éditeur de notes. Un clic \
                 pose une note, la tirer la déplace, son bord droit règle sa durée.",
                "- Edit, “New MIDI track” opens the note editor. A click adds a note, \
                 dragging moves it, its right edge sets its length.",
            ),
            Text(
                "- Le choix de l'instrument est en haut de l'éditeur : synthé, moteur \
                 de sons, échantillonneur ou plugin.",
                "- The instrument is chosen at the top of the editor: synth, sound \
                 engine, sampler or plugin.",
            ),
            Text(
                "- Avec un clavier MIDI, armez la piste par son bouton R et jouez ; « \
                 Enregistrer » garde les notes.",
                "- With a MIDI keyboard, arm the track with its R button and play; \
                 “Record” keeps the notes.",
            ),
            Text(
                "- « Pas à pas » entre les notes une à une, sans jouer en mesure.",
                "- “Step by step” enters notes one at a time, without playing in time.",
            ),
            Text(
                "« Gamme » et « Rester dans la gamme » évitent les fausses notes. « \
                 Quantifier » remet les notes en mesure.",
                "“Scale” and “Stay in the scale” avoid wrong notes. “Quantize” puts \
                 notes back in time.",
            ),
        ],
    ),
    (
        Text("Faire un rythme", "Make a beat"),
        &[
            Text(
                "- Édition, « Nouvelle boîte à rythme » : une ligne par son, un clic \
                 par frappe. « Cercle » montre le même motif en anneaux.",
                "- Edit, “New drum machine”: one line per sound, one click per hit. \
                 “Circle” shows the same pattern as rings.",
            ),
            Text(
                "- Tirez la fin du clip, sur la timeline : le motif se répète.",
                "- Drag the end of the clip, on the timeline: the pattern repeats.",
            ),
            Text(
                "- « Variante » copie le motif pour changer un passage sans toucher aux autres.",
                "- “Variation” copies the pattern, to change one passage without \
                 touching the others.",
            ),
        ],
    ),
    (
        Text("Mixer", "Mix"),
        &[
            Text(
                "- Réglez d'abord les volumes, à gauche des pistes. Le vu-mètre ne \
                 doit pas devenir rouge.",
                "- Set the volumes first, on the left of the tracks. The meter must \
                 not turn red.",
            ),
            Text(
                "- FX ouvre les effets : égaliseur, compresseur, réverbération et \
                 plugins. « Préréglages » propose un point de départ.",
                "- FX opens the effects: equalizer, compressor, reverb and plugins. \
                 “Presets” offers a starting point.",
            ),
            Text(
                "- Un bus réunit plusieurs pistes sous un seul volume et des effets communs.",
                "- A bus gathers several tracks under one volume and shared effects.",
            ),
            Text(
                "- Le bouton A dessine une courbe : le réglage la suit pendant la \
                 lecture. « Écrire » la dessine d'après vos gestes.",
                "- The A button draws a curve: the setting follows it during \
                 playback. “Write” draws it from your movements.",
            ),
        ],
    ),
    (
        Text("Exporter", "Export"),
        &[
            Text(
                "- Fichier, « Exporter… » : choisissez le format, puis « Exporter… » \
                 et un nom de fichier.",
                "- File, “Export…”: choose the format, then “Export…” and a file name.",
            ),
            Text(
                "WAV et FLAC gardent toute la qualité. MP3, AAC, Ogg Vorbis et Opus \
                 prennent moins de place.",
                "WAV and FLAC keep full quality. MP3, AAC, Ogg Vorbis and Opus take less room.",
            ),
            Text(
                "« Un par piste » donne un fichier par piste, pour un autre logiciel \
                 ou un ingénieur du son.",
                "“One per track” gives one file per track, for another program or a \
                 sound engineer.",
            ),
        ],
    ),
    (
        Text("Avec un agent", "With an agent"),
        &[
            Text(
                "Un agent est un assistant par IA, comme Claude, qui peut agir dans un \
                 logiciel. Il lit le projet, écrit des notes et des rythmes, mixe, écoute \
                 le résultat et exporte.",
                "An agent is an AI assistant, such as Claude, that can act in a program. It \
                 reads the project, writes notes and beats, mixes, listens to the result and \
                 exports.",
            ),
            Text(
                "- Fichier, « Agents… » : cochez « Laisser un agent piloter Rustudio », et \
                 choisissez ce qu'il peut faire.",
                "- File, “Agents…”: tick “Let an agent control Rustudio”, and choose what it \
                 can do.",
            ),
            Text(
                "- « Copier la commande », puis ajoutez-la à votre agent comme serveur MCP.",
                "- “Copy the command”, then add it to your agent as an MCP server.",
            ),
            Text(
                "- Gardez Rustudio ouvert et demandez, par exemple : « Compose huit mesures \
                 avec batterie et basse ».",
                "- Keep Rustudio open and ask, for example: “Compose eight bars with drums \
                 and bass”.",
            ),
            Text(
                "Son journal dit ce qu'il a fait. « Annuler » défait toute sa tâche en une \
                 fois. Il demande votre accord pour remplacer un fichier, et ne peut pas \
                 ouvrir le micro.",
                "Its journal tells what it did. “Undo” takes its whole task back in one go. It \
                 asks for your agreement before replacing a file, and cannot open the \
                 microphone.",
            ),
        ],
    ),
    (
        Text("Au clavier", "With the keyboard"),
        &[
            Text(
                "Tab passe d'un bouton au suivant, Maj+Tab au précédent, Entrée \
                 l'active, et les flèches règlent un curseur. Échap rend le clavier à \
                 la timeline.",
                "Tab goes from one button to the next, Shift+Tab to the previous one, \
                 Enter presses it, and arrows adjust a slider. Escape gives the \
                 keyboard back to the timeline.",
            ),
            Text(
                "Sur la timeline, les flèches haut et bas changent de piste, et les \
                 raccourcis agissent sur la piste encadrée : l'armer, la rendre \
                 muette, régler son volume, ouvrir ses effets.",
                "On the timeline, the up and down arrows change track, and shortcuts \
                 act on the outlined track: arm it, mute it, set its volume, open its \
                 effects.",
            ),
            Text(
                "Alt avec les flèches gauche et droite passe d'un clip à l'autre ; \
                 Entrée l'ouvre. Dans l'éditeur, « Pas à pas » écrit les notes avec \
                 les lettres du clavier.",
                "Alt with the left and right arrows goes from clip to clip; Enter \
                 opens it. In the editor, “Step by step” writes notes with the \
                 letters of the keyboard.",
            ),
            Text(
                "Un lecteur d'écran lit le nom et la valeur de chaque bouton, de \
                 chaque piste et de chaque clip.",
                "A screen reader reads the name and value of every button, track and clip.",
            ),
            Text(
                "Chaque raccourci se change dans Fichier, « Préférences… ».",
                "Every shortcut can be changed in File, “Preferences…”.",
            ),
        ],
    ),
    (
        Text("En cas de problème", "If something goes wrong"),
        &[
            Text(
                "- Aucun son : vérifiez la sortie dans Fichier, « Périphériques \
                 audio… », puis les boutons M et S des pistes.",
                "- No sound: check the output in File, “Audio devices…”, then the M \
                 and S buttons of the tracks.",
            ),
            Text(
                "- Le son craque : choisissez un tampon plus long au même endroit, ou \
                 gelez une piste lourde par un clic droit sur son nom.",
                "- The sound crackles: choose a longer buffer in the same place, or \
                 freeze a heavy track by right-clicking its name.",
            ),
            Text(
                "- Le son siffle : coupez « Écoute », ou mettez un casque.",
                "- The sound howls: turn “Monitor” off, or use headphones.",
            ),
            Text(
                "- Rustudio s'est fermé tout seul : rouvrez-le, il propose de \
                 reprendre le projet à quelques secondes près.",
                "- Rustudio closed by itself: open it again, it offers to pick the \
                 project up within a few seconds.",
            ),
            Text(
                "- Un plugin a fait planter Rustudio : il reste de côté au lancement \
                 suivant, avec ses réglages. « Réessayer », à sa place dans les effets, \
                 le charge de nouveau.",
                "- A plugin crashed Rustudio: it is set aside at the next start, with its \
                 settings. “Try again”, in its place among the effects, loads it again.",
            ),
            Text(
                "- Vous regrettez un changement : Fichier, « Versions précédentes… » \
                 montre ce qui a changé depuis chaque enregistrement, et y revient.",
                "- You regret a change: File, “Previous versions…” shows what changed since \
                 each save, and goes back to it.",
            ),
            Text(
                "- Des sons ont été déplacés : Fichier, « Fichiers manquants… » les \
                 cherche et les remet à leur place.",
                "- Sounds were moved: File, “Missing files…” looks for them and puts them \
                 back.",
            ),
        ],
    ),
];

#[derive(Default)]
pub struct Help {
    pub open: bool,
    /// Rang de la page ; après la dernière, les raccourcis.
    page: usize,
}

impl Help {
    pub fn first_steps(&mut self) {
        (self.open, self.page) = (true, 0);
    }

    pub fn shortcuts(&mut self) {
        (self.open, self.page) = (true, PAGES.len());
    }

    pub fn show(&mut self, ctx: &Context, keys: &Keys) {
        Window::new(tr!("Aide", "Help"))
            .id(Id::unique("help"))
            .open(&mut self.open)
            .default_size([640.0, 420.0])
            .max_width(900.0)
            .show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(170.0);
                        for (rank, (title, _)) in PAGES.iter().enumerate() {
                            ui.selectable_value(&mut self.page, rank, title.get());
                        }
                        let keys = tr!("Raccourcis", "Shortcuts");
                        ui.selectable_value(&mut self.page, PAGES.len(), keys);
                    });
                    ui.separator();
                    ScrollArea::vertical()
                        .id_salt(self.page)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.vertical(|ui| match PAGES.get(self.page) {
                                Some(page) => written(ui, page),
                                None => list(ui, keys),
                            });
                        });
                });
            });
    }
}

fn written(ui: &mut Ui, (title, paragraphs): &Page) {
    ui.heading(title.get());
    let mut step = 0;
    for paragraph in *paragraphs {
        ui.add_space(6.0);
        match paragraph.get().strip_prefix("- ") {
            Some(text) => {
                step += 1;
                ui.horizontal_top(|ui| {
                    ui.strong(format!("{step}."));
                    ui.label(text);
                });
            }
            None => {
                ui.label(paragraph.get());
            }
        }
    }
}

fn list(ui: &mut Ui, keys: &Keys) {
    ui.heading(tr!("Raccourcis", "Shortcuts"));
    for (title, gestures) in GROUPS {
        ui.add_space(8.0);
        ui.strong(title.get());
        Grid::new(title.0)
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for gesture in gestures {
                    let text = keys.text(*gesture);
                    if text.is_empty() {
                        continue;
                    }
                    ui.label(gesture.name());
                    ui.monospace(text);
                    ui.end_row();
                }
            });
    }
    ui.add_space(8.0);
    ui.label(tr!(
        "Copier, couper et coller restent ceux du système. Ctrl et + ou - \
         changent la taille de toute l'interface.",
        "Copy, cut and paste stay those of the system. Ctrl and + or - change \
         the size of the whole interface."
    ));
}
