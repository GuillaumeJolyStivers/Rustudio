//! Pilotage par un agent : ce qu'il demande attend ici que la fenêtre le fasse, comme un
//! geste de la personne. Coupé tant qu'elle ne l'ouvre pas.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use daw_agent::tools::Right;
use daw_agent::{Call, Host, Link, Reply, Server, fresh_token};
use daw_core::{tr, trf};
use daw_io::ExportProgress;
use eframe::egui::{Color32, ComboBox, Context, Grid, ScrollArea, Ui, Window};
use serde::{Deserialize, Serialize};

use crate::recovery::age;

pub mod edit;
pub mod read;

/// Temps laissé à la personne pour finir son geste, ou à la fenêtre pour se libérer.
const PATIENCE: Duration = Duration::from_secs(50);
/// Temps laissé pour répondre à une question. La plupart des agents attendent une minute.
const ANSWER_TIME: Duration = Duration::from_secs(50);
const WATCH: Duration = Duration::from_millis(100);
const MAX_JOURNAL: usize = 300;
const REFUSED_COLOR: Color32 = Color32::from_rgb(200, 90, 60);

/// Sons de batterie par leur nom anglais, celui que les agents connaissent.
pub const DRUMS: [(&str, u8); 12] = [
    ("kick", 36),
    ("snare", 38),
    ("clap", 39),
    ("rim", 37),
    ("closed_hat", 42),
    ("open_hat", 46),
    ("low_tom", 45),
    ("mid_tom", 47),
    ("high_tom", 48),
    ("crash", 49),
    ("ride", 51),
    ("cowbell", 56),
];

pub fn drum_key(name: &str) -> Option<u8> {
    let mut drums = DRUMS.iter();
    drums.find(|(known, _)| *known == name).map(|(_, key)| *key)
}

pub fn drum_name(key: u8) -> String {
    let mut drums = DRUMS.iter();
    let found = drums.find(|(_, known)| *known == key);
    found.map_or_else(|| key.to_string(), |(name, _)| (*name).to_owned())
}

/// Réglage de la personne.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentChoice {
    pub enabled: bool,
    pub right: Right,
}

pub fn right_name(right: Right) -> &'static str {
    match right {
        Right::Read => tr!("Lire et écouter", "Read and listen"),
        Right::Edit => tr!("Modifier le projet", "Edit the project"),
        Right::Whole => tr!("Modifier, enregistrer et exporter", "Edit, save and export"),
    }
}

/// Où en est une demande, vue des deux threads. Une demande abandonnée n'est jamais faite.
const WAITING: u8 = 0;
const TAKEN: u8 = 1;
const GONE: u8 = 2;

/// Demande d'un agent, jusqu'à sa réponse.
pub struct Request {
    pub call: Call,
    state: Arc<AtomicU8>,
    reply: Sender<Reply>,
}

impl Request {
    /// Vrai si l'agent l'attend encore ; il en attendra alors la réponse.
    pub fn take(&self) -> bool {
        let taken =
            self.state
                .compare_exchange(WAITING, TAKEN, Ordering::AcqRel, Ordering::Acquire);
        taken.is_ok()
    }

    pub fn is_gone(&self) -> bool {
        self.state.load(Ordering::Acquire) == GONE
    }

    pub fn answer(self, reply: Reply) {
        // L'agent a pu partir.
        let _ = self.reply.send(reply);
    }
}

/// Côté serveur : remet les demandes à la fenêtre et attend.
struct Desk {
    requests: Mutex<Sender<Request>>,
    ctx: Context,
}

impl Host for Desk {
    fn call(&self, call: Call, gone: &dyn Fn() -> bool) -> Reply {
        let (reply, answer) = channel();
        let state = Arc::new(AtomicU8::new(WAITING));
        let request = Request {
            call,
            state: Arc::clone(&state),
            reply,
        };
        let sent = {
            let requests = self.requests.lock();
            requests
                .unwrap_or_else(PoisonError::into_inner)
                .send(request)
        };
        if sent.is_err() {
            return Reply::error("agent access was turned off");
        }
        self.ctx.request_repaint();
        let start = Instant::now();
        loop {
            match answer.recv_timeout(WATCH) {
                Ok(reply) => return reply,
                Err(RecvTimeoutError::Disconnected) => {
                    return Reply::error("Rustudio dropped this request");
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if gone() {
                state.store(GONE, Ordering::Release);
                self.ctx.request_repaint();
                return Reply::error("cancelled");
            }
            // Une demande déjà commencée ira à son terme.
            if start.elapsed() > PATIENCE
                && state
                    .compare_exchange(WAITING, GONE, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Reply::error(
                    "the person is in the middle of something in Rustudio; nothing was done, \
                     try again later",
                );
            }
        }
    }
}

/// Ce qui attend l'accord de la personne.
pub enum Deed {
    Save,
    Export(PathBuf),
    AddAudio(PathBuf),
}

pub struct Question {
    pub request: Request,
    pub deed: Deed,
    /// Ce qui sera fait, et pourquoi la question se pose.
    pub text: String,
    until: Instant,
}

impl Question {
    pub fn new(request: Request, deed: Deed, text: String) -> Self {
        Self {
            request,
            deed,
            text,
            until: Instant::now() + ANSWER_TIME,
        }
    }

    pub fn left(&self) -> Duration {
        self.until.saturating_duration_since(Instant::now())
    }
}

/// Fichier audio en cours de chargement, avant d'être posé.
pub struct Loading {
    pub request: Request,
    pub path: PathBuf,
}

/// Extrait en cours de rendu dans son propre thread.
pub struct Listening {
    state: Arc<AtomicU8>,
    progress: Arc<ExportProgress>,
    number: u32,
}

impl Listening {
    pub fn new(request: &Request, progress: Arc<ExportProgress>) -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        Self {
            state: Arc::clone(&request.state),
            progress,
            number: COUNT.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Nom des fichiers temporaires.
    pub fn draft(&self) -> PathBuf {
        let name = format!("rustudio-ecoute-{}-{}", std::process::id(), self.number);
        std::env::temp_dir().join(name)
    }

    /// Faux une fois fini. Abandonne un extrait que plus personne n'attend.
    pub fn is_running(&self) -> bool {
        if self.state.load(Ordering::Acquire) == GONE {
            self.progress.cancel();
        }
        Arc::strong_count(&self.progress) > 1
    }
}

struct Entry {
    date: SystemTime,
    text: String,
    refused: bool,
}

/// Ce que la personne demande dans le panneau.
pub enum Asked {
    /// Le réglage a changé.
    Apply,
    Undo,
    NewToken,
}

#[derive(Default)]
pub struct Agent {
    pub open: bool,
    server: Option<Server>,
    incoming: Option<Receiver<Request>>,
    pub queue: VecDeque<Request>,
    pub question: Option<Question>,
    pub loading: Vec<Loading>,
    /// Résultat du dernier export.
    pub exported: Option<Result<String, String>>,
    pub listenings: Vec<Listening>,
    client: String,
    journal: VecDeque<Entry>,
    /// Où l'agent trouve le port et la clé.
    file: Option<PathBuf>,
    token: String,
    error: Option<String>,
}

impl Agent {
    pub fn is_on(&self) -> bool {
        self.server.is_some()
    }

    pub fn client(&self) -> &str {
        &self.client
    }

    #[cfg(test)]
    pub fn link(&self) -> Link {
        Link {
            port: self.server.as_ref().map(Server::port),
            token: self.token.clone(),
        }
    }

    /// Ouvre ou coupe l'accès. `renew` : avec une nouvelle clé, l'ancienne ne sert plus.
    pub fn apply(&mut self, ctx: &Context, file: Option<PathBuf>, enabled: bool, renew: bool) {
        self.stop();
        self.error = None;
        if enabled && let Err(error) = self.start(ctx, file, renew) {
            self.stop();
            self.error = Some(error);
        }
    }

    fn start(&mut self, ctx: &Context, file: Option<PathBuf>, renew: bool) -> Result<(), String> {
        let file = file.ok_or(tr!(
            "dossier des réglages introuvable",
            "settings folder not found"
        ))?;
        let known = Link::read(&file).map(|link| link.token);
        let known = known.filter(|token| !renew && token.len() >= 32);
        self.token = known.map_or_else(fresh_token, Ok)?;
        let (requests, incoming) = channel();
        let desk = Desk {
            requests: Mutex::new(requests),
            ctx: ctx.clone(),
        };
        let server = Server::start(self.token.clone(), Arc::new(desk))?;
        let link = Link {
            port: Some(server.port()),
            token: self.token.clone(),
        };
        link.write(&file)?;
        (self.server, self.incoming, self.file) = (Some(server), Some(incoming), Some(file));
        Ok(())
    }

    /// Coupe l'accès. Les demandes en attente reçoivent une erreur.
    pub fn stop(&mut self) {
        let Some(server) = self.server.take() else {
            return;
        };
        self.incoming = None;
        self.queue.clear();
        self.question = None;
        self.loading.clear();
        self.client.clear();
        // Un autre Rustudio a pu prendre la suite : son adresse reste.
        if let Some(file) = self.file.take()
            && let Some(mut link) = Link::read(&file)
            && link.port == Some(server.port())
        {
            link.port = None;
            // Au pire, l'agent apprendra en appelant que personne ne répond.
            let _ = link.write(&file);
        }
    }

    /// Le projet change : ce qui visait l'ancien n'a plus de sens.
    pub fn forget(&mut self) {
        self.question = None;
        self.loading.clear();
        self.exported = None;
    }

    /// Relève les demandes arrivées, sans celles que l'agent a abandonnées.
    pub fn receive(&mut self) {
        if let Some(incoming) = &self.incoming {
            self.queue.extend(incoming.try_iter());
        }
        self.queue.retain(|request| !request.is_gone());
        if let Some(last) = self.queue.back()
            && !last.call.client.is_empty()
        {
            self.client.clone_from(&last.call.client);
        }
    }

    pub fn note(&mut self, text: String, refused: bool) {
        self.journal.push_front(Entry {
            date: SystemTime::now(),
            text,
            refused,
        });
        self.journal.truncate(MAX_JOURNAL);
    }

    #[cfg(test)]
    pub fn told(&self) -> Vec<&str> {
        self.journal
            .iter()
            .map(|entry| entry.text.as_str())
            .collect()
    }

    /// Panneau. `undoable` : la dernière étape est le travail d'un agent.
    pub fn show(
        &mut self,
        ctx: &Context,
        choice: &mut AgentChoice,
        undoable: bool,
    ) -> Option<Asked> {
        let mut open = self.open;
        let mut asked = None;
        Window::new(tr!("Agents", "Agents"))
            .open(&mut open)
            .default_width(480.0)
            .show(ctx, |ui| {
                let before = *choice;
                ui.checkbox(
                    &mut choice.enabled,
                    tr!(
                        "Laisser un agent piloter Rustudio",
                        "Let an agent control Rustudio"
                    ),
                );
                ui.weak(tr!(
                    "Seuls les programmes de cet ordinateur qui ont la clé peuvent se connecter. \
                     Rustudio n'envoie rien ; un agent en ligne transmet ce qu'il lit du projet à \
                     son propre service.",
                    "Only programs on this computer that have the key can connect. Rustudio sends \
                     nothing; an online agent passes what it reads of the project on to its own \
                     service."
                ));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(tr!("Il peut", "It can"));
                    ComboBox::from_id_salt("agent-right")
                        .selected_text(right_name(choice.right))
                        .width(250.0)
                        .show_ui(ui, |ui| {
                            for right in [Right::Read, Right::Edit, Right::Whole] {
                                ui.selectable_value(&mut choice.right, right, right_name(right));
                            }
                        });
                });
                ui.weak(tr!(
                    "Remplacer un fichier ou sortir du dossier du projet demande toujours votre \
                     accord. Aucun agent ne peut ouvrir le micro.",
                    "Replacing a file or leaving the project folder always needs your agreement. \
                     No agent can open the microphone."
                ));
                if *choice != before {
                    asked = Some(Asked::Apply);
                }
                if let Some(error) = &self.error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        trf!("Accès impossible : {error}.", "Access failed: {error}."),
                    );
                }
                if self.is_on() {
                    ui.separator();
                    if self.connection(ui) {
                        asked = Some(Asked::NewToken);
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.strong(tr!("Journal", "Journal"));
                    let button = ui.add_enabled_ui(undoable, |ui| {
                        ui.button(tr!("Annuler son travail", "Undo its work"))
                            .on_hover_text(tr!(
                                "Rend le projet d'avant sa dernière tâche, en une fois",
                                "Brings back the project as it was before its last task, in one go"
                            ))
                    });
                    if button.inner.clicked() {
                        asked = Some(Asked::Undo);
                    }
                });
                self.show_journal(ui);
            });
        self.open = open;
        asked
    }

    /// Comment relier un agent. Renvoie vrai s'il faut une nouvelle clé.
    fn connection(&self, ui: &mut Ui) -> bool {
        ui.strong(tr!("Relier un agent", "Connect an agent"));
        if self.client.is_empty() {
            ui.weak(tr!(
                "Aucun agent ne s'est encore présenté.",
                "No agent has called yet."
            ));
        } else {
            ui.label(trf!("Dernier venu : {}", "Last seen: {}"; self.client));
        }
        ui.label(tr!(
            "Donnez à votre agent cette commande de serveur MCP :",
            "Give your agent this MCP server command:"
        ));
        let (program, arguments) = bridge();
        let command = command(&program, &arguments);
        ui.monospace(&command);
        let mut renew = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(tr!("Copier la commande", "Copy the command"))
                .clicked()
            {
                ui.ctx().copy_text(command);
            }
            if ui
                .button(tr!("Copier la configuration", "Copy the configuration"))
                .on_hover_text(tr!(
                    "Pour le fichier de réglages d'un agent, à la rubrique « mcpServers »",
                    "For the settings file of an agent, in its “mcpServers” section"
                ))
                .clicked()
            {
                ui.ctx().copy_text(configuration(&program, &arguments));
            }
            if let Some(server) = &self.server {
                let hint = trf!(
                    "Adresse : {}. Pour un agent qui parle directement HTTP, l'en-tête à lui \
                     donner contient la clé : ne le montrez à personne",
                    "Address: {}. For an agent that speaks HTTP directly, the header to give it \
                     holds the key: show it to nobody";
                    server.url()
                );
                if ui
                    .button(tr!(
                        "Copier l'adresse et la clé",
                        "Copy the address and key"
                    ))
                    .on_hover_text(hint)
                    .clicked()
                {
                    let url = server.url();
                    let text = format!("{url}\nAuthorization: Bearer {}", self.token);
                    ui.ctx().copy_text(text);
                }
            }
            renew = ui
                .button(tr!("Changer la clé", "Change the key"))
                .on_hover_text(tr!(
                    "L'ancienne cesse de servir. La commande ci-dessus suit d'elle-même",
                    "The old one stops working. The command above follows by itself"
                ))
                .clicked();
        });
        renew
    }

    fn show_journal(&self, ui: &mut Ui) {
        if self.journal.is_empty() {
            ui.weak(tr!("Rien pour l'instant.", "Nothing yet."));
            return;
        }
        ScrollArea::vertical()
            .max_height(260.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                Grid::new("agent-journal")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for entry in &self.journal {
                            ui.weak(age(entry.date));
                            if entry.refused {
                                ui.colored_label(REFUSED_COLOR, &entry.text);
                            } else {
                                ui.label(&entry.text);
                            }
                            ui.end_row();
                        }
                    });
            });
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Programme à lancer pour relier un agent, et ses arguments.
fn bridge() -> (PathBuf, Vec<&'static str>) {
    let own = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rustudio"));
    if cfg!(windows) {
        // Rustudio n'y a pas de console.
        (own.with_file_name("rustudio-agent.exe"), vec!["mcp"])
    } else {
        (own, vec!["agent", "mcp"])
    }
}

fn command(program: &Path, arguments: &[&str]) -> String {
    format!("\"{}\" {}", program.display(), arguments.join(" "))
}

fn configuration(program: &Path, arguments: &[&str]) -> String {
    let program = program.to_string_lossy();
    let json = serde_json::json!({
        "mcpServers": {"rustudio": {"command": program, "args": arguments}}
    });
    format!("{json:#}")
}
