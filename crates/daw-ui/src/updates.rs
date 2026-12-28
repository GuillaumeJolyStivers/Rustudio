//! Avis de nouvelle version. Rustudio lit la page publique des versions, une fois par jour
//! au plus, et n'envoie rien d'autre que cette demande. Il ne télécharge ni n'installe rien.
//!
//! La demande passe par `curl`, livré avec Windows et macOS et courant sous Linux :
//! une bibliothèque HTTPS pèserait plus que tout le reste du programme.

use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use eframe::egui::{Context, Ui};
use serde::{Deserialize, Serialize};

const LATEST: &str = "https://api.github.com/repos/GuillaumeJolyStivers/Rustudio/releases/latest";
const DOWNLOADS: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
const DAY: u64 = 24 * 3_600;

/// Dans les réglages de l'ordinateur.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateChoice {
    /// Chercher au démarrage.
    pub automatic: bool,
    /// Dernière recherche, en secondes depuis 1970.
    checked: u64,
    /// Dernière version publiée connue.
    latest: Option<Version>,
}

impl Default for UpdateChoice {
    fn default() -> Self {
        Self {
            automatic: true,
            checked: 0,
            latest: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Version(u32, u32, u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Version {
    /// Lit « 1.2.3 » ou « v1.2.3 », et rien d'autre.
    fn read(text: &str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    fn current() -> Self {
        Self::read(env!("CARGO_PKG_VERSION")).unwrap_or(Self(0, 0, 0))
    }
}

/// Une recherche en cours ou finie.
#[derive(Default)]
pub struct Updates {
    search: Option<Receiver<Result<Version, String>>>,
    /// Demandée par l'utilisateur : ses erreurs se montrent.
    asked: bool,
    message: Option<String>,
}

impl Updates {
    /// Cherche si l'utilisateur le veut et que la dernière fois date.
    pub fn start(&mut self, ctx: &Context, choice: &UpdateChoice) {
        // Une horloge reculée ne bloque pas les recherches.
        if choice.automatic && now().abs_diff(choice.checked) >= DAY {
            self.search(ctx);
        }
    }

    fn search(&mut self, ctx: &Context) {
        let (sender, receiver) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(latest(LATEST));
            ctx.request_repaint();
        });
        self.search = Some(receiver);
        self.message = None;
    }

    /// Relève le résultat. Renvoie vrai si les réglages ont changé.
    pub fn poll(&mut self, choice: &mut UpdateChoice) -> bool {
        let result = match self.search.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return false,
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => Err("recherche interrompue".to_owned()),
        };
        self.search = None;
        let asked = std::mem::take(&mut self.asked);
        choice.checked = now();
        match result {
            Ok(version) => choice.latest = Some(version),
            // Sans réseau, inutile de déranger.
            Err(error) if asked => self.message = Some(error),
            Err(_) => {}
        }
        true
    }

    /// Contenu de la fenêtre « À propos ». Renvoie vrai si les réglages ont changé.
    pub fn show(&mut self, ui: &mut Ui, choice: &mut UpdateChoice) -> bool {
        if let Some(version) = choice.available() {
            ui.horizontal(|ui| {
                ui.strong(format!("La version {version} est disponible."));
                if ui
                    .button("Ouvrir la page de téléchargement")
                    .on_hover_text(DOWNLOADS)
                    .clicked()
                    && let Err(error) = open_page()
                {
                    self.message = Some(format!("{error}. L'adresse : {DOWNLOADS}"));
                }
            });
            ui.weak("Elle s'installe par-dessus celle-ci et garde vos réglages.");
        } else if choice.latest.is_some() {
            ui.label("C'est la dernière version connue.");
        }
        ui.horizontal(|ui| {
            if self.search.is_some() {
                ui.weak("Recherche en cours…");
            } else if ui.button("Chercher une nouvelle version").clicked() {
                self.asked = true;
                self.search(ui.ctx());
            }
        });
        if let Some(message) = &self.message {
            ui.weak(message);
        }
        ui.checkbox(&mut choice.automatic, "Chercher au démarrage")
            .on_hover_text("Une fois par jour au plus, sur GitHub. Rien d'autre n'est envoyé.")
            .changed()
    }
}

impl UpdateChoice {
    /// Version plus récente que celle-ci.
    pub fn available(&self) -> Option<Version> {
        self.latest.filter(|latest| *latest > Version::current())
    }
}

fn now() -> u64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH);
    elapsed.map_or(0, |elapsed| elapsed.as_secs())
}

/// Programme du système, sans fenêtre de console.
fn system(program: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        // Le chemin entier : un programme du même nom ailleurs ne doit pas passer devant.
        let path = std::path::Path::new(&root).join("System32").join(program);
        let mut command = Command::new(path);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    Command::new(program)
}

fn latest(address: &str) -> Result<Version, String> {
    let program = if cfg!(windows) { "curl.exe" } else { "curl" };
    let output = system(program)
        // « -q » d'abord : les réglages de curl de l'utilisateur ne comptent pas.
        .args(["-q", "--silent", "--location", "--proto-redir", "=https"])
        .args(["--max-time", "15", "--max-filesize", "1000000"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--user-agent", "Rustudio", "--write-out", "\n%{http_code}"])
        .arg(address)
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "La recherche a besoin du programme « curl ».".to_owned())?;
    if !output.status.success() {
        return Err("GitHub ne répond pas : vérifiez la connexion.".to_owned());
    }
    read_answer(&String::from_utf8_lossy(&output.stdout))
}

/// Réponse de GitHub, suivie du code HTTP sur une dernière ligne.
fn read_answer(answer: &str) -> Result<Version, String> {
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
    }
    let (body, code) = answer.rsplit_once('\n').unwrap_or_default();
    match code {
        "200" => serde_json::from_str::<Release>(body)
            .ok()
            .and_then(|release| Version::read(&release.tag_name))
            .ok_or_else(|| "Réponse de GitHub incomprise.".to_owned()),
        "404" => Err("Aucune version publique n'est visible sur GitHub.".to_owned()),
        code => Err(format!("GitHub a refusé la demande (code {code}).")),
    }
}

/// Ouvre la page dans le navigateur. L'adresse est fixe : rien de ce que répond le réseau
/// n'est ouvert.
fn open_page() -> Result<(), String> {
    let mut command = if cfg!(windows) {
        let mut command = system("rundll32.exe");
        command.arg("url.dll,FileProtocolHandler");
        command
    } else if cfg!(target_os = "macos") {
        system("open")
    } else {
        system("xdg-open")
    };
    let mut child = command
        .arg(DOWNLOADS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Le navigateur ne s'ouvre pas".to_owned())?;
    // Sans cette attente, Linux et macOS garderaient la trace du programme fini.
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn versions_are_compared_by_number() {
        let read = |text| Version::read(text).unwrap();
        assert!(read("v0.10.0") > read("0.9.12"));
        assert!(read("1.0.0") > read("0.99.99"));
        for text in ["", "v1", "1.2", "1.2.3.4", "1.2.3-beta", "v1.2.x", "-1.2.3"] {
            assert_eq!(Version::read(text), None, "{text}");
        }
        let mut choice = UpdateChoice::default();
        assert_eq!(choice.available(), None);
        choice.latest = Some(Version::current());
        assert_eq!(choice.available(), None);
        choice.latest = Some(Version(9_999, 0, 0));
        assert_eq!(choice.available().unwrap().to_string(), "9999.0.0");
    }

    #[test]
    fn answers_are_understood_or_explained() {
        let body = r#"{"tag_name":"v0.4.0","name":"Rustudio 0.4.0"}"#;
        assert_eq!(read_answer(&format!("{body}\n200")), Ok(Version(0, 4, 0)));
        let refused = |answer: &str| read_answer(answer).unwrap_err();
        assert!(refused(&format!("{body}\n404")).contains("Aucune version"));
        assert!(refused("{}\n403").contains("403"));
        assert!(refused("{}\n200").contains("incomprise"));
        assert!(refused("").contains("refusé"));
    }

    /// Le vrai `curl`, contre un serveur de cet ordinateur.
    #[test]
    fn the_latest_version_is_asked_with_curl() {
        let probe = system(if cfg!(windows) { "curl.exe" } else { "curl" });
        let mut probe = probe;
        if probe.arg("--version").output().is_err() {
            println!("curl absent : essai sauté.");
            return;
        }
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", server.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1_024];
            while !request.ends_with(b"\r\n\r\n") {
                let read = stream.read(&mut buffer).unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buffer[..read]);
            }
            let body = r#"{"tag_name":"v1.2.3"}"#;
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
            )
            .unwrap();
            String::from_utf8(request).unwrap()
        });
        assert_eq!(latest(&address), Ok(Version(1, 2, 3)));
        let request = served.join().unwrap();
        assert!(request.contains("User-Agent: Rustudio\r\n"));
    }

    #[test]
    fn a_silent_failure_waits_a_day_and_an_asked_one_is_shown() {
        let mut updates = Updates::default();
        let mut choice = UpdateChoice::default();
        for asked in [false, true] {
            let (sender, receiver) = channel();
            sender.send(Err("sans réseau".to_owned())).unwrap();
            (updates.search, updates.asked) = (Some(receiver), asked);
            assert!(updates.poll(&mut choice));
            assert_eq!(updates.message.is_some(), asked);
        }
        assert!(!updates.poll(&mut choice));
        // Déjà cherché aujourd'hui.
        updates.start(&Context::default(), &choice);
        assert!(updates.search.is_none());
    }
}
