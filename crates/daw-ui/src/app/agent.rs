//! Ce que la fenêtre fait pour un agent. Il passe par le projet, comme la personne, jamais
//! par le moteur : l'annulation et la copie de secours suivent seules.

use daw_agent::tools::{self, Right};
use daw_agent::{Call, Reply};
use daw_core::dsp::gain_to_db;
use daw_io::{Encoding, ExportJob, ExportProgress, Heard, listen};
use serde_json::{Value, json};

use super::*;
use crate::agent::edit::{self, Shift};
use crate::agent::read::{self, Arguments, known, tidy};
use crate::agent::{Asked, Deed, Listening, Loading, Question, Request, right_name};
use crate::compare::changes;

/// Durée la plus longue d'un extrait écouté.
const MAX_LISTENING: f64 = 60.0;
/// Taux des extraits mesurés sans sortie audio.
const SILENT_RATE: u32 = 48_000;
const MAX_LISTENINGS: usize = 2;
/// Changements écrits dans une ligne du journal.
const MAX_TOLD: usize = 4;
/// Formats d'export par défaut pour chaque extension.
const ENCODINGS: [Encoding; 6] = [
    Encoding::Wav24,
    Encoding::Flac24,
    Encoding::Mp3,
    Encoding::Vorbis,
    Encoding::Opus,
    Encoding::Aac,
];

/// Chemin donné par un agent.
struct Named {
    path: PathBuf,
    /// Hors du dossier du projet.
    outside: bool,
}

impl App {
    /// Applique le réglage de la personne.
    pub(super) fn apply_agents(&mut self, ctx: &Context, renew: bool) {
        let enabled = self.settings.agent.enabled;
        self.agent
            .apply(ctx, crate::settings::agent_file(), enabled, renew);
    }

    /// À chaque image : fait ce qui peut l'être de ce que les agents demandent.
    pub(super) fn serve_agents(&mut self, ctx: &Context) {
        if !self.agent.is_on() {
            return;
        }
        if self.session.is_none() {
            // Sans sortie audio, personne d'autre ne charge les sons à mesurer.
            if self.media.sample_rate() == 0 {
                self.media.set_sample_rate(SILENT_RATE);
            }
            self.media.poll(ctx);
            self.prepare_media();
        }
        self.agent.receive();
        self.agent.listenings.retain(Listening::is_running);
        let stale =
            |question: &mut Question| question.request.is_gone() || question.left().is_zero();
        if let Some(question) = self.agent.question.take_if(stale) {
            self.refuse(
                question,
                "the person did not answer in time; nothing was done",
            );
        }
        self.place_sounds();
        for request in std::mem::take(&mut self.agent.queue) {
            if let Some(waiting) = self.serve(ctx, request) {
                self.agent.queue.push_back(waiting);
            }
        }
        if !self.agent.queue.is_empty() || self.agent.question.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    /// Le même travail quand la fenêtre, réduite, n'est plus dessinée.
    pub(super) fn serve_unseen(&mut self, ctx: &Context) {
        if !self.agent.is_on() {
            return;
        }
        if self.session.is_some() {
            let errors = self.media.poll(ctx);
            if !errors.is_empty() {
                self.fail(errors.join(" · "));
            }
            self.prepare_media();
        }
        self.finish_imports();
        self.update_export(ctx);
        self.poll_engine();
        self.serve_agents(ctx);
        self.settle(ctx);
    }

    /// Vrai si la personne est au milieu d'un geste, ou doit d'abord répondre.
    fn is_held(&self, ctx: &Context) -> bool {
        ctx.input(|input| input.pointer.any_down())
            || self.writer.is_active()
            || self.is_turning()
            || ctx.input(|input| self.taps.is_running(input.time))
            || ctx.input(|input| self.effects_view.eq.is_turning(input.time))
            || self.confirm.is_some()
            || !self.orphans.is_empty()
            // Un texte en cours de frappe, par exemple.
            || self.document.is_changing()
    }

    /// Fait une demande, ou la rend si elle doit attendre.
    fn serve(&mut self, ctx: &Context, request: Request) -> Option<Request> {
        let Some(tool) = tools::find(&request.call.tool) else {
            request.answer(Reply::error("unknown command"));
            return None;
        };
        if tool.right > self.settings.agent.right {
            if request.take() {
                let allowed = right_name(self.settings.agent.right);
                self.agent.note(
                    trf!("Refusé : {} dépasse ce qui est permis", "Refused: {} is more than what is allowed"; tool.name),
                    true,
                );
                request.answer(Reply::error(format!(
                    "the person only allows “{allowed}”; they can change this in File > Agents"
                )));
            }
            return None;
        }
        let edits = tool.right == Right::Edit;
        let moves = matches!(tool.name, "play" | "stop") || tool.right > Right::Read;
        if moves && self.recording.is_some() {
            if request.take() {
                request.answer(Reply::error("the person is recording; try again later"));
            }
            return None;
        }
        let waits = match tool.name {
            "listen" => self.media.pending() > 0 || self.agent.listenings.len() >= MAX_LISTENINGS,
            "export" => self.media.pending() > 0,
            "add_audio" | "save" => self.is_held(ctx),
            _ => edits && self.is_held(ctx),
        };
        if waits {
            return Some(request);
        }
        if !request.take() {
            return None;
        }
        match tool.name {
            "listen" => self.start_listening(request),
            "save" | "export" | "add_audio" => self.ask(ctx, request),
            _ => {
                let result = if edits {
                    self.agent_edit(&request.call)
                } else {
                    self.agent_read(&request.call)
                };
                request.answer(reply(result));
            }
        }
        None
    }

    fn playhead(&self) -> f64 {
        self.session.as_ref().map_or(0.0, |session| {
            let playhead = session.engine.transport().playhead;
            playhead as f64 / f64::from(session.engine.sample_rate())
        })
    }

    fn agent_read(&mut self, call: &Call) -> Result<Value, String> {
        let given = Arguments(&call.arguments);
        let project = &self.document.project;
        match call.tool.as_str() {
            "get_project" => Ok(self.overview()),
            "get_track" => read::strip(project, given),
            "get_clip" => read::contents(project, given),
            "list_sounds" => Ok(read::sounds()),
            "play" => {
                if self.calibration.is_some() {
                    return Err("the person is measuring the latency; try again later".to_owned());
                }
                let Some(session) = &self.session else {
                    return Err("there is no audio output".to_owned());
                };
                let from = given.number("from");
                let from = from.map_or(self.playhead(), |beat| project.tempo_map().seconds(beat));
                let frame = (from.max(0.0) * f64::from(session.engine.sample_rate())).round();
                self.send([Command::Seek(frame as u64), Command::Play]);
                self.agent
                    .note(tr!("Lecture lancée", "Playback started").to_owned(), false);
                Ok(json!({"playing": true}))
            }
            "stop" => {
                self.send([Command::Pause]);
                self.agent
                    .note(tr!("Lecture arrêtée", "Playback stopped").to_owned(), false);
                Ok(json!({"playing": false}))
            }
            other => Err(format!("unknown command {other}")),
        }
    }

    fn overview(&self) -> Value {
        let project = &self.document.project;
        let mut json = read::project(project);
        let path = self.document.path();
        let playing =
            (self.session.as_ref()).is_some_and(|session| session.engine.transport().playing);
        json["file"] = json!(path.map(file_name));
        json["unsaved_changes"] = json!(self.document.is_dirty());
        json["playing"] = json!(playing);
        json["playhead"] = json!(project.tempo_map().quarters(self.playhead()));
        json["recording"] = json!(self.recording.is_some());
        json["allowed"] = json!(self.settings.agent.right);
        json["export"] = match (&self.export, &self.agent.exported) {
            (Some(export), _) => json!({"state": "running", "detail": export.label()}),
            (None, Some(Ok(text))) => json!({"state": "done", "detail": text}),
            (None, Some(Err(text))) => json!({"state": "failed", "detail": text}),
            (None, None) => Value::Null,
        };
        json
    }

    fn agent_edit(&mut self, call: &Call) -> Result<Value, String> {
        let given = Arguments(&call.arguments);
        match call.tool.as_str() {
            "begin_task" => {
                self.document.end_task();
                let title = given.text("title").unwrap_or_default().trim();
                let told = trf!("Nouvelle tâche : « {title} »", "New task: “{title}”");
                self.agent.note(told, false);
                Ok(json!({"started": true}))
            }
            "undo" => {
                if !self.undo_agent() {
                    return Err(
                        "there is nothing of yours to undo: nothing was changed since \
                                begin_task, or the person has changed something since"
                            .to_owned(),
                    );
                }
                Ok(json!({"undone": true}))
            }
            tool => {
                let mut next = self.document.project.clone();
                let (value, shift) = edit::run(&mut next, &self.media, tool, given)?;
                self.adopt(next, shift);
                Ok(value)
            }
        }
    }

    /// Défait la dernière tâche d'un agent, si rien ne l'a suivie.
    fn undo_agent(&mut self) -> bool {
        if !self.document.ends_with_agent() {
            return false;
        }
        self.document.undo();
        self.forget_missing_clips();
        self.agent.note(
            tr!("Travail de l'agent annulé", "Work of the agent undone").to_owned(),
            false,
        );
        true
    }

    /// Remplace le projet par ce qu'un agent en a fait.
    fn adopt(&mut self, next: Project, shift: Shift) {
        let before = std::mem::replace(&mut self.document.project, next);
        self.document.follow_patterns();
        match shift {
            Shift::None => {}
            Shift::TrackMoved(moves) => {
                let moved = |track| Some(moves.rank(track));
                self.timeline.renumber(&mut self.editing, moved);
            }
            Shift::TrackRemoved(removed) => {
                let moved = |track: usize| match track.cmp(&removed) {
                    std::cmp::Ordering::Less => Some(track),
                    std::cmp::Ordering::Equal => None,
                    std::cmp::Ordering::Greater => Some(track - 1),
                };
                self.timeline.renumber(&mut self.editing, moved);
            }
            Shift::BusRemoved => {
                self.timeline.curves.clear();
                self.editing = None;
            }
        }
        let thawed = self.document.commit_agent();
        self.forget_missing_clips();
        if let Some(told) = told(&before, &self.document.project) {
            self.agent.note(told, false);
        }
        if !thawed.is_empty() {
            self.notice = Some(Notice::Info(trf!(
                "Modifié, donc dégelé : {}", "Modified, so unfrozen: {}";
                thawed.join(", ")
            )));
        }
    }

    /// Un clip futur pourrait reprendre le numéro d'un clip supprimé.
    fn forget_missing_clips(&mut self) {
        let project = &self.document.project;
        let exists = |id: &u64| project.find(*id).is_some();
        self.timeline.selected.retain(exists);
        self.piano.check(project);
        self.voice.check(project);
    }

    fn start_listening(&mut self, request: Request) {
        match self.listening(&request) {
            Ok((job, seconds)) => {
                let sound = Arguments(&request.call.arguments).flag("audio") == Some(true);
                let progress = Arc::new(ExportProgress::default());
                let listening = Listening::new(&request, Arc::clone(&progress));
                let draft = listening.draft();
                self.agent.listenings.push(listening);
                self.agent.note(
                    trf!(
                        "{seconds:.0} s de mixage écoutées",
                        "{seconds:.0} s of the mix listened to"
                    ),
                    false,
                );
                std::thread::spawn(move || {
                    let heard = listen(&draft, job, sound, &progress);
                    request.answer(match heard {
                        Ok(heard) => heard_reply(heard, seconds),
                        Err(error) => Reply::error(error.to_string()),
                    });
                });
            }
            Err(error) => request.answer(Reply::error(error)),
        }
    }

    /// Ce qu'il faut rendre, et sa durée en secondes.
    fn listening(&mut self, request: &Request) -> Result<(ExportJob, f64), String> {
        let given = Arguments(&request.call.arguments);
        let mut project = self.document.project.clone();
        let map = project.tempo_map();
        let at = |name: &str| given.number(name).map(|beat| map.seconds(beat));
        let start = at("from").unwrap_or(0.0);
        let end = at("to").unwrap_or(project.end());
        let seconds = end - start;
        if seconds <= 0.0 {
            return Err("there is nothing to hear there".to_owned());
        }
        if seconds > MAX_LISTENING {
            return Err(format!(
                "this lasts {seconds:.0} seconds; listen to at most {MAX_LISTENING} at a time"
            ));
        }
        if given.get("tracks").is_some() {
            let count = project.tracks.len();
            let mut chosen = BTreeSet::new();
            for number in given.list("tracks").iter().filter_map(Value::as_u64) {
                chosen.insert(known(number, count, "track")?);
            }
            project.dissolve_folders();
            for (index, track) in project.tracks.iter_mut().enumerate() {
                track.soloed = chosen.contains(&index);
                track.muted |= chosen.is_empty();
                track.muted &= !track.soloed;
            }
        }
        let missing = project.files().find(|file| self.media.get(file).is_none());
        if let Some(file) = missing {
            return Err(format!("{} cannot be read", file_name(file)));
        }
        let sample_rate = self.media.sample_rate();
        let mut setup = full_setup(&project, &self.media, sample_rate);
        setup.extend(self.plugins.offline(&project, sample_rate)?);
        let frame = |seconds: f64| (seconds * f64::from(sample_rate)).round() as u64;
        let job = ExportJob {
            sample_rate,
            setup,
            master_gain: fader_gain(project.master_db),
            start: frame(start),
            end: Some(frame(end)),
            encoding: Encoding::Wav32,
            kbps: 0,
            target_lufs: None,
            capped: false,
        };
        Ok((job, seconds))
    }

    /// Chemin donné par un agent : du texte, qui n'ouvre aucun droit.
    fn resolve(&self, text: &str) -> Result<Named, String> {
        let given = Path::new(text);
        let odd = |part: &std::path::Component| match part {
            std::path::Component::ParentDir => true,
            // « nom:flux » vise une partie cachée d'un fichier sous Windows.
            std::path::Component::Normal(name) => {
                cfg!(windows) && name.to_string_lossy().contains(':')
            }
            _ => false,
        };
        if text.trim().is_empty() || given.components().any(|part| odd(&part)) {
            return Err("give a plain path, without ..".to_owned());
        }
        // Le seul fait de regarder un dossier du réseau y envoie une identification.
        let mut signs = text.chars().map(|sign| matches!(sign, '/' | '\\'));
        if signs.next() == Some(true) && signs.next() == Some(true) {
            return Err("network paths are not accepted".to_owned());
        }
        let folder = self.document.path().and_then(Path::parent);
        if given.is_absolute() {
            let outside = !folder.is_some_and(|folder| is_inside(given, folder));
            return Ok(Named {
                path: given.to_owned(),
                outside,
            });
        }
        // « C:nom » et « /nom » dépendent de l'endroit où Rustudio tourne.
        let first = given.components().next();
        if given.has_root() || matches!(first, Some(std::path::Component::Prefix(_))) {
            return Err("give a full path, or one relative to the project folder".to_owned());
        }
        let folder = folder.ok_or(
            "the project has no folder yet: ask the person to save it, or give a full path",
        )?;
        let path = folder.join(given);
        let outside = !is_inside(&path, folder);
        Ok(Named { path, outside })
    }

    /// Demande l'accord de la personne s'il le faut, puis agit.
    fn ask(&mut self, ctx: &Context, request: Request) {
        let (deed, text) = match self.deed(&request.call) {
            Ok(prepared) => prepared,
            Err(error) => {
                request.answer(Reply::error(error));
                return;
            }
        };
        let Some(text) = text else {
            self.accomplish(request, deed);
            return;
        };
        if self.agent.question.is_some() {
            request.answer(Reply::error(
                "the person is already answering another question",
            ));
            return;
        }
        self.agent.question = Some(Question::new(request, deed, text));
        // La question serait invisible dans une fenêtre réduite.
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
            egui::UserAttentionType::Informational,
        ));
    }

    /// Ce que demande l'agent, et la question à poser s'il en faut une.
    fn deed(&self, call: &Call) -> Result<(Deed, Option<String>), String> {
        let given = Arguments(&call.arguments);
        if call.tool == "save" {
            let path = self.document.path();
            let path =
                path.ok_or("this project was never saved: ask the person to save it once")?;
            let text = trf!(
                "Enregistrer le projet, à la place de {} ?", "Save the project, replacing {}?";
                path.display()
            );
            return Ok((Deed::Save, Some(text)));
        }
        let Named { path, outside } = self.resolve(given.text("path").unwrap_or_default())?;
        let shown = path.display();
        if call.tool == "add_audio" {
            let track = given.track("track", &self.document.project)?;
            if self.document.project.tracks[track].is_midi() {
                return Err("sound files go on an audio track".to_owned());
            }
            if !has_extension(&path, &AUDIO_EXTENSIONS) {
                return Err("only WAV, MP3 and FLAC files can be added".to_owned());
            }
            let text = outside.then(|| {
                trf!(
                    "Ajouter au projet ce fichier d'un autre dossier : {shown} ?",
                    "Add this file from another folder to the project: {shown}?"
                )
            });
            return Ok((Deed::AddAudio(path), text));
        }
        self.encoding_of(&path)?;
        if !self.can_export() {
            return Err(
                "nothing can be exported now: the project is empty, another export is \
                        running, or there is no audio output"
                    .to_owned(),
            );
        }
        let project = &self.document.project;
        let mut used = project.files().chain(project.reference.as_deref());
        if used.any(|used| used == path) {
            return Err("this file is used by the project".to_owned());
        }
        let text = if path.exists() {
            Some(trf!(
                "Exporter le mixage, à la place de ce fichier : {shown} ?",
                "Export the mix, replacing this file: {shown}?"
            ))
        } else {
            outside.then(|| {
                trf!(
                    "Exporter le mixage hors du dossier du projet : {shown} ?",
                    "Export the mix outside the project folder: {shown}?"
                )
            })
        };
        Ok((Deed::Export(path), text))
    }

    /// Format d'un fichier à exporter, d'après son extension.
    fn encoding_of(&self, path: &Path) -> Result<Encoding, String> {
        let chosen = self.settings.export.encoding;
        let mut all = [chosen].into_iter().chain(ENCODINGS);
        let found = all.find(|encoding| has_extension(path, &[encoding.extension()]));
        found.ok_or_else(|| {
            let known = ENCODINGS.map(Encoding::extension).join(", ");
            format!("the file name must end with one of: {known}")
        })
    }

    /// Fait ce qui n'a pas besoin d'accord, ou vient de le recevoir.
    fn accomplish(&mut self, request: Request, deed: Deed) {
        let result = match deed {
            Deed::Save => {
                if self.save(false) {
                    self.agent
                        .note(tr!("Projet enregistré", "Project saved").to_owned(), false);
                    Ok(json!({"saved": true}))
                } else {
                    Err("the project could not be saved; the person sees why".to_owned())
                }
            }
            Deed::Export(path) => self.export_for_agent(&request.call, path),
            Deed::AddAudio(path) => {
                self.media.request(&path);
                self.agent.loading.push(Loading { request, path });
                return;
            }
        };
        request.answer(reply(result));
    }

    fn export_for_agent(&mut self, call: &Call, path: PathBuf) -> Result<Value, String> {
        let given = Arguments(&call.arguments);
        if !self.can_export() {
            return Err("nothing can be exported now; try again later".to_owned());
        }
        let encoding = self.encoding_of(&path)?;
        self.plugins.write_states(&mut self.document.project, true);
        let Some(session) = &self.session else {
            return Err("there is no audio output".to_owned());
        };
        let mut project = self.document.project.clone();
        let mut choice = crate::export::ExportChoice {
            encoding,
            kbps: self.settings.export.kbps,
            ..Default::default()
        };
        if let Some(target) = given.number("loudness") {
            (choice.leveled, choice.target_lufs) = (true, target as f32);
        }
        if given.get("from").is_some() || given.get("to").is_some() {
            let map = project.tempo_map();
            let at = |name: &str| given.number(name).map(|beat| map.seconds(beat));
            let (from, to) = (at("from").unwrap_or(0.0), at("to").unwrap_or(project.end()));
            let range = (from < to).then(|| LoopRange::between(from, to)).flatten();
            project.loop_range = range.ok_or("there is nothing to hear there")?;
            choice.span = Span::Loop;
        }
        let parts = export::parts(&project, &choice, &Default::default());
        if parts.is_empty() {
            return Err("there is nothing to hear".to_owned());
        }
        let files = parts.into_iter().map(|part| (path.clone(), part.project));
        let rate = session.engine.sample_rate();
        let none = Default::default();
        let export = Exporting::new(&project, choice, &none, rate, path.clone(), files.collect());
        self.export = Some(export);
        self.agent.exported = None;
        self.notice = None;
        let name = file_name(&path);
        self.agent
            .note(trf!("Export de {name}", "Exporting {name}"), false);
        Ok(json!({"started": true, "file": path.to_string_lossy()}))
    }

    /// Pose les fichiers audio qui ont fini de charger.
    fn place_sounds(&mut self) {
        for loading in std::mem::take(&mut self.agent.loading) {
            if loading.request.is_gone() {
                continue;
            }
            if self.media.has_failed(&loading.path) {
                let text = "this file is missing or is not a readable sound";
                loading.request.answer(Reply::error(text));
                continue;
            }
            let Some(length) = self.media.get(&loading.path).map(|audio| audio.duration()) else {
                self.agent.loading.push(loading);
                continue;
            };
            let placed = self.place_sound(&loading, length);
            loading.request.answer(reply(placed));
        }
    }

    fn place_sound(&mut self, loading: &Loading, length: f64) -> Result<Value, String> {
        if self.recording.is_some() {
            return Err("the person is recording; try again later".to_owned());
        }
        let given = Arguments(&loading.request.call.arguments);
        let mut next = self.document.project.clone();
        // La piste a pu changer pendant le chargement.
        let track = given.track("track", &next)?;
        let map = next.tempo_map();
        let start = map.seconds(given.number("start").unwrap_or(0.0));
        if start > crate::project::MAX_START_SECONDS {
            return Err("this place is outside the project".to_owned());
        }
        let id = next.next_id();
        let clip = Clip {
            length,
            ..Clip::audio(id, loading.path.clone(), start)
        };
        if !next.tracks[track].accepts(&clip) {
            return Err("sound files go on an audio track".to_owned());
        }
        next.tracks[track].clips.push(clip);
        self.adopt(next, Shift::None);
        Ok(json!({"clip": id, "length": map.quarters(start + length) - map.quarters(start)}))
    }

    fn refuse(&mut self, question: Question, why: &str) {
        let told = trf!("Sans accord : {}", "Not agreed: {}"; question.text);
        self.agent.note(told, true);
        question.request.answer(Reply::error(why));
    }

    /// Panneau des agents et question en cours.
    pub(super) fn show_agents(&mut self, ctx: &Context) {
        if self.agent.open {
            let undoable = self.document.ends_with_agent();
            let choice = &mut self.settings.agent;
            let asked = self.agent.show(ctx, choice, undoable);
            match asked {
                Some(Asked::Apply) => {
                    if self.settings.agent.enabled != self.agent.is_on() {
                        self.apply_agents(ctx, false);
                    }
                    if let Err(error) = self.settings.save() {
                        self.fail(trf!(
                            "Réglages non mémorisés : {error}.",
                            "Settings not saved: {error}."
                        ));
                    }
                }
                Some(Asked::NewToken) => self.apply_agents(ctx, true),
                Some(Asked::Undo) => {
                    self.undo_agent();
                }
                None => {}
            }
        }
        let Some(question) = &self.agent.question else {
            return;
        };
        let mut agreed = None;
        let modal = Modal::new(Id::unique("agent")).show(ctx, |ui| {
            ui.set_max_width(520.0);
            ui.heading(tr!(
                "Un agent demande votre accord",
                "An agent asks for your agreement"
            ));
            ui.label(&question.text);
            let left = question.left().as_secs() + 1;
            ui.weak(trf!(
                "Sans réponse, la demande est refusée dans {left} s.",
                "Without an answer, the request is refused in {left} s."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr!("Autoriser", "Allow")).clicked() {
                    agreed = Some(true);
                }
                if ui.button(tr!("Refuser", "Refuse")).clicked() {
                    agreed = Some(false);
                }
            });
        });
        if modal.should_close() {
            agreed = Some(false);
        }
        let Some(agreed) = agreed else {
            ctx.request_repaint_after(Duration::from_millis(500));
            return;
        };
        if let Some(question) = self.agent.question.take() {
            if !agreed {
                self.refuse(question, "the person refused; nothing was done");
            } else if !question.request.is_gone() {
                self.accomplish(question.request, question.deed);
            }
        }
    }
}

fn reply(result: Result<Value, String>) -> Reply {
    Reply {
        result: result.map(tidy),
        audio: None,
    }
}

fn heard_reply(heard: Heard, seconds: f64) -> Reply {
    let [bass, mid, treble] = heard.bands.map(|share| f64::from(share * 100.0).round());
    let level = |gain: f32| (gain > 0.0).then(|| gain_to_db(gain));
    let result = json!({
        "seconds": seconds,
        "silent": heard.measured.loudness.is_none(),
        "loudness_lufs": heard.measured.loudness,
        "peak_db": level(heard.measured.peak),
        "true_peak_db": level(heard.measured.true_peak),
        "energy_percent": {"bass": bass, "mid": mid, "treble": treble},
    });
    Reply {
        audio: heard.mp3,
        ..reply(Ok(result))
    }
}

/// Une ligne de journal, ou rien si le projet n'a pas changé.
fn told(before: &Project, after: &Project) -> Option<String> {
    let changes = changes(before, after);
    let mut lines = changes
        .iter()
        .map(|change| trf!("{} : {}", "{}: {}"; change.title, change.details.join(", ")));
    let first: Vec<_> = lines.by_ref().take(MAX_TOLD).collect();
    let rest = lines.count();
    let mut text = first.join(" · ");
    if rest > 0 {
        text += &trf!(" · et {rest} autre(s)", " · and {rest} more");
    }
    (!text.is_empty()).then_some(text)
}

/// Vrai si `path`, liens suivis, est dans `folder`.
fn is_inside(path: &Path, folder: &Path) -> bool {
    let Ok(folder) = folder.canonicalize() else {
        return false;
    };
    // Le fichier peut ne pas exister encore ; son dossier, si.
    let place = path.canonicalize().ok().or_else(|| {
        let parent = path.parent()?.canonicalize().ok()?;
        // Un lien cassé mènerait ailleurs.
        (!path.is_symlink()).then(|| parent.join(path.file_name().unwrap_or_default()))
    });
    place.is_some_and(|place| place.starts_with(folder))
}
