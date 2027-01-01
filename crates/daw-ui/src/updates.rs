//! Nouvelle version. Rustudio lit la page publique des versions, une fois par jour au plus,
//! et n'envoie rien d'autre que cette demande. Il ne télécharge et n'installe que sur un
//! clic, le fichier publié pour ce système, dont il vérifie l'empreinte.
//!
//! La demande passe par `curl`, livré avec Windows et macOS et courant sous Linux :
//! une bibliothèque HTTPS pèserait plus que tout le reste du programme.

use daw_core::{tr, trf};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eframe::egui::{Button, Context, ProgressBar, Ui};
use serde::{Deserialize, Serialize};

use crate::digest::sha256;
use crate::installation::{Installation, system};
use crate::settings::update_folder;

const LATEST: &str = "https://api.github.com/repos/GuillaumeJolyStivers/Rustudio/releases/latest";
const DOWNLOADS: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/latest");
const FILES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/releases/download");
const CURL: &str = if cfg!(windows) { "curl.exe" } else { "curl" };
/// Aucun paquet n'approche cette taille.
const MAX_BYTES: u64 = 500_000_000;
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

/// Où chercher. Les versions de développement peuvent viser un serveur d'essai.
#[derive(Debug, Clone)]
struct Source {
    latest: String,
    files: String,
}

impl Source {
    fn usual() -> Self {
        let trial = std::env::var("RUSTUDIO_ESSAI_MAJ").ok();
        match trial.filter(|_| cfg!(debug_assertions)) {
            Some(address) => Self::at(&address),
            None => Self {
                latest: LATEST.to_owned(),
                files: FILES.to_owned(),
            },
        }
    }

    fn at(address: &str) -> Self {
        Self {
            latest: format!("{address}/latest"),
            files: format!("{address}/download"),
        }
    }
}

/// Fichier d'une version publiée.
#[derive(Debug, Clone, PartialEq, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    /// « sha256: » et l'empreinte.
    digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
struct Release {
    version: Version,
    assets: Vec<Asset>,
}

/// Avancement partagé avec le thread qui met à jour.
#[derive(Default)]
struct Progress {
    received: AtomicU64,
    total: AtomicU64,
    /// Le téléchargement est fini : il est trop tard pour annuler.
    installing: AtomicBool,
    stop: AtomicBool,
}

struct Renewal {
    progress: Arc<Progress>,
    result: Receiver<Result<Version, String>>,
    worker: JoinHandle<()>,
    installation: Installation,
}

/// Une recherche en cours ou finie.
pub struct Updates {
    source: Source,
    /// Où est cette copie de Rustudio, si elle sait se remplacer.
    installation: Option<Installation>,
    search: Option<Receiver<Result<Version, String>>>,
    renewal: Option<Renewal>,
    /// Version installée, qui attend le redémarrage.
    ready: Option<Version>,
    /// Le redémarrage est demandé.
    pub restart: bool,
    /// Demandée par l'utilisateur : ses erreurs se montrent.
    asked: bool,
    message: Option<String>,
}

impl Default for Updates {
    fn default() -> Self {
        Self {
            source: Source::usual(),
            installation: Installation::find(),
            search: None,
            renewal: None,
            ready: None,
            restart: false,
            asked: false,
            message: None,
        }
    }
}

impl Updates {
    /// Version installée, qui attend le redémarrage.
    pub fn ready(&self) -> Option<Version> {
        self.ready
    }

    /// Fait place nette après une mise à jour.
    pub fn clean(&self) {
        if let Some(installation) = self.installation.clone() {
            std::thread::spawn(move || installation.clean());
        }
    }

    fn renew(&mut self, ctx: &Context, installation: Installation) {
        let (sender, result) = channel();
        let progress = Arc::new(Progress::default());
        let (source, shared, ctx) = (self.source.clone(), Arc::clone(&progress), ctx.clone());
        let place = installation.clone();
        let worker = std::thread::spawn(move || {
            let done = update_folder()
                .ok_or_else(|| {
                    tr!("Aucun dossier où télécharger", "No folder to download to").to_owned()
                })
                .and_then(|folder| renew(&source, &place, &folder, &shared));
            let _ = sender.send(done);
            ctx.request_repaint();
        });
        self.message = None;
        self.renewal = Some(Renewal {
            progress,
            result,
            worker,
            installation,
        });
    }

    fn poll_renewal(&mut self) {
        let Some(renewal) = &self.renewal else {
            return;
        };
        let result = match renewal.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(tr!("La mise à jour s'est arrêtée", "The update has stopped").to_owned())
            }
        };
        let cancelled = renewal.progress.stop.load(Ordering::Relaxed);
        let ending = if renewal.installation.is_there() {
            tr!("Rien n'a changé.", "Nothing has changed.")
        } else {
            tr!(
                "Rustudio reste utilisable jusqu'à sa fermeture ; réinstallez-le ensuite.",
                "Rustudio can be used until you close it; then reinstall it."
            )
        };
        self.renewal = None;
        match result {
            Ok(version) => self.ready = Some(version),
            Err(_) if cancelled => {}
            Err(error) => self.message = Some(format!("{}. {ending}", error.trim_end_matches('.'))),
        }
    }

    /// À la fermeture : abandonne un téléchargement, mais laisse finir un remplacement.
    pub fn finish(&mut self) {
        if let Some(renewal) = self.renewal.take() {
            renewal.progress.stop.store(true, Ordering::Relaxed);
            let installing = renewal.progress.installing.load(Ordering::Relaxed);
            if !installing || renewal.installation.must_finish() {
                let _ = renewal.worker.join();
            }
        }
    }

    /// Lance la version installée, sur ce projet.
    pub fn relaunch(&self, project: Option<&Path>) {
        if let Some(installation) = &self.installation {
            // La fenêtre est déjà fermée : personne à prévenir.
            let _ = installation.launch(project);
        }
    }

    /// Cherche si l'utilisateur le veut et que la dernière fois date.
    pub fn start(&mut self, ctx: &Context, choice: &UpdateChoice) {
        // Une horloge reculée ne bloque pas les recherches.
        if choice.automatic && now().abs_diff(choice.checked) >= DAY {
            self.search(ctx);
        }
    }

    fn search(&mut self, ctx: &Context) {
        let (sender, receiver) = channel();
        let (ctx, address) = (ctx.clone(), self.source.latest.clone());
        std::thread::spawn(move || {
            // Le récepteur a disparu si l'application se ferme.
            let _ = sender.send(latest(&address).map(|release| release.version));
            ctx.request_repaint();
        });
        self.search = Some(receiver);
        self.message = None;
    }

    /// Relève le résultat. Renvoie vrai si les réglages ont changé.
    pub fn poll(&mut self, choice: &mut UpdateChoice) -> bool {
        self.poll_renewal();
        let result = match self.search.as_ref().map(Receiver::try_recv) {
            None | Some(Err(TryRecvError::Empty)) => return false,
            Some(Ok(result)) => result,
            Some(Err(TryRecvError::Disconnected)) => {
                Err(tr!("recherche interrompue", "search interrupted").to_owned())
            }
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
    /// `settled` : rien n'empêche de fermer Rustudio.
    pub fn show(&mut self, ui: &mut Ui, choice: &mut UpdateChoice, settled: bool) -> bool {
        if let Some(version) = self.ready {
            ui.horizontal(|ui| {
                ui.strong(trf!(
                    "La version {version} est installée.",
                    "Version {version} is installed."
                ));
                let button = ui.add_enabled(
                    settled,
                    Button::new(tr!("Redémarrer Rustudio", "Restart Rustudio")),
                );
                self.restart |= button
                    .on_disabled_hover_text(tr!(
                        "Une prise ou un export est en cours.",
                        "A take or an export is in progress."
                    ))
                    .clicked();
            });
            ui.weak(tr!(
                "Vous pouvez aussi continuer : elle servira au prochain lancement.",
                "You can also carry on: it will be used next time you start."
            ));
            return self.show_choice(ui, choice);
        }
        if let Some(renewal) = &self.renewal {
            show_progress(ui, &renewal.progress);
            return self.show_choice(ui, choice);
        }
        let copy = self.installation.clone();
        if let Some(version) = choice.available() {
            ui.horizontal(|ui| {
                ui.strong(trf!(
                    "La version {version} est disponible.",
                    "Version {version} is available."
                ));
                if let Some(copy) = copy
                    && ui.button(tr!("Mettre à jour", "Update")).clicked()
                {
                    self.renew(ui.ctx(), copy);
                }
                if ui
                    .button(tr!("Page de téléchargement", "Download page"))
                    .on_hover_text(DOWNLOADS)
                    .clicked()
                    && let Err(error) = open_page()
                {
                    self.message = Some(trf!(
                        "{error}. L'adresse : {DOWNLOADS}",
                        "{error}. The address: {DOWNLOADS}"
                    ));
                }
            });
            ui.weak(if self.installation.is_some() {
                tr!(
                    "Rustudio la télécharge et l'installe pendant que vous travaillez. \
                     Vos réglages restent.",
                    "Rustudio downloads and installs it while you work. Your settings \
                     stay."
                )
            } else {
                tr!(
                    "Elle s'installe par-dessus celle-ci et garde vos réglages.",
                    "It installs over this one and keeps your settings."
                )
            });
        } else if choice.latest.is_some() {
            ui.label(tr!(
                "C'est la dernière version connue.",
                "This is the latest known version."
            ));
        }
        ui.horizontal(|ui| {
            if self.search.is_some() {
                ui.weak(tr!("Recherche en cours…", "Searching…"));
            } else if ui
                .button(tr!(
                    "Chercher une nouvelle version",
                    "Look for a new version"
                ))
                .clicked()
            {
                self.asked = true;
                self.search(ui.ctx());
            }
        });
        if let Some(message) = &self.message {
            ui.weak(message);
        }
        self.show_choice(ui, choice)
    }

    fn show_choice(&self, ui: &mut Ui, choice: &mut UpdateChoice) -> bool {
        ui.checkbox(
            &mut choice.automatic,
            tr!("Chercher au démarrage", "Check at startup"),
        )
        .on_hover_text(tr!(
            "Une fois par jour au plus, sur GitHub. Rien d'autre n'est envoyé.",
            "Once a day at most, on GitHub. Nothing else is sent."
        ))
        .changed()
    }
}

fn show_progress(ui: &mut Ui, progress: &Progress) {
    let megabytes = |bytes: &AtomicU64| bytes.load(Ordering::Relaxed) as f32 / 1.0e6;
    let (received, total) = (megabytes(&progress.received), megabytes(&progress.total));
    if progress.installing.load(Ordering::Relaxed) {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tr!("Installation…", "Installing…"));
        });
        return;
    }
    ui.horizontal(|ui| {
        let bar = ProgressBar::new(received / total.max(0.001)).desired_width(220.0);
        ui.add(bar.text(trf!(
            "{received:.1} sur {total:.1} Mo",
            "{received:.1} of {total:.1} MB"
        )));
        if ui.button(tr!("Annuler", "Cancel")).clicked() {
            progress.stop.store(true, Ordering::Relaxed);
        }
    });
    ui.ctx().request_repaint_after(Duration::from_millis(100));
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

/// Télécharge la dernière version et l'installe. Bloquant.
fn renew(
    source: &Source,
    installation: &Installation,
    folder: &Path,
    progress: &Progress,
) -> Result<Version, String> {
    let release = latest(&source.latest)?;
    let version = release.version;
    if version <= Version::current() {
        return Err(trf!(
            "La dernière version publiée est la {version}",
            "The latest published version is {version}"
        ));
    }
    let name = installation.package(&version.to_string());
    let asset = release.assets.into_iter().find(|asset| asset.name == name);
    let asset = asset.ok_or_else(|| {
        trf!(
            "La version {version} n'est pas encore complète",
            "Version {version} is not complete yet"
        )
    })?;
    // L'adresse ne vient pas de la réponse : seul le numéro en est tiré.
    let address = format!("{}/v{version}/{name}", source.files);
    let package = download(&address, &asset, folder, progress)?;
    progress.installing.store(true, Ordering::Relaxed);
    let installed = installation.replace(&package);
    let _ = std::fs::remove_dir_all(folder);
    installed.map(|()| version)
}

/// Renvoie le fichier une fois complet et vérifié.
fn download(
    address: &str,
    asset: &Asset,
    folder: &Path,
    progress: &Progress,
) -> Result<PathBuf, String> {
    let wanted = asset.digest.as_deref();
    let wanted = wanted
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .ok_or(tr!(
            "GitHub ne donne pas l'empreinte de ce fichier",
            "GitHub does not give the fingerprint of this file"
        ))?;
    if asset.size == 0 || asset.size > MAX_BYTES {
        return Err(tr!(
            "La taille annoncée est anormale",
            "The announced size is abnormal"
        )
        .to_owned());
    }
    progress.total.store(asset.size, Ordering::Relaxed);
    std::fs::create_dir_all(folder)
        .map_err(|error| trf!("Dossier refusé : {error}", "Folder refused: {error}"))?;
    let path = folder.join(&asset.name);
    let _ = std::fs::remove_file(&path);
    let protocol = if address.starts_with("https:") {
        "=https"
    } else {
        "=http"
    };
    let mut child = system(CURL)
        .args(["-q", "--silent", "--fail", "--location"])
        .args(["--proto", protocol, "--proto-redir", "=https"])
        .args(["--connect-timeout", "15", "--speed-limit", "1000"])
        .args(["--speed-time", "30", "--user-agent", "Rustudio"])
        .args(["--max-filesize", &asset.size.to_string(), "--output"])
        .arg(&path)
        .arg(address)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            tr!(
                "Le téléchargement a besoin du programme « curl »",
                "Downloading needs the “curl” program"
            )
            .to_owned()
        })?;
    let status = loop {
        let received = std::fs::metadata(&path).map_or(0, |file| file.len());
        progress.received.store(received, Ordering::Relaxed);
        if progress.stop.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(folder);
            return Err(tr!("Mise à jour annulée", "Update cancelled").to_owned());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => {
                return Err(trf!(
                    "Le téléchargement s'est arrêté : {error}",
                    "The download has stopped: {error}"
                ));
            }
        }
    };
    let fail = |text: &str| {
        let _ = std::fs::remove_dir_all(folder);
        Err(text.to_owned())
    };
    if !status.success() {
        return fail(tr!(
            "Le téléchargement a échoué : vérifiez la connexion",
            "The download failed: check the connection"
        ));
    }
    let found = std::fs::File::open(&path).and_then(sha256);
    match found {
        Ok(found) if found.eq_ignore_ascii_case(wanted) => Ok(path),
        _ => fail(tr!(
            "Le fichier reçu est abîmé ou modifié",
            "The received file is damaged or altered"
        )),
    }
}

fn latest(address: &str) -> Result<Release, String> {
    let output = system(CURL)
        // « -q » d'abord : les réglages de curl de l'utilisateur ne comptent pas.
        .args(["-q", "--silent", "--location", "--proto-redir", "=https"])
        .args(["--max-time", "15", "--max-filesize", "1000000"])
        .args(["--header", "Accept: application/vnd.github+json"])
        .args(["--user-agent", "Rustudio", "--write-out", "\n%{http_code}"])
        .arg(address)
        .output()
        .map_err(|_| {
            tr!(
                "La recherche a besoin du programme « curl ».",
                "Searching needs the “curl” program."
            )
            .to_owned()
        })?;
    if !output.status.success() {
        return Err(tr!(
            "GitHub ne répond pas : vérifiez la connexion.",
            "GitHub does not respond: check the connection."
        )
        .to_owned());
    }
    read_answer(&String::from_utf8_lossy(&output.stdout))
}

/// Réponse de GitHub, suivie du code HTTP sur une dernière ligne.
fn read_answer(answer: &str) -> Result<Release, String> {
    #[derive(Deserialize)]
    struct Answer {
        tag_name: String,
        #[serde(default)]
        assets: Vec<Asset>,
    }
    let (body, code) = answer.rsplit_once('\n').unwrap_or_default();
    match code {
        "200" => serde_json::from_str::<Answer>(body)
            .ok()
            .and_then(|answer| {
                let version = Version::read(&answer.tag_name)?;
                let assets = answer.assets;
                Some(Release { version, assets })
            })
            .ok_or_else(|| {
                tr!(
                    "Réponse de GitHub incomprise.",
                    "GitHub's answer was not understood."
                )
                .to_owned()
            }),
        "404" => Err(tr!(
            "Aucune version publique n'est visible sur GitHub.",
            "No public version is visible on GitHub."
        )
        .to_owned()),
        code => Err(trf!(
            "GitHub a refusé la demande (code {code}).",
            "GitHub refused the request (code {code})."
        )),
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
        .map_err(|_| tr!("Le navigateur ne s'ouvre pas", "The browser does not open").to_owned())?;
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
        let read = read_answer(&format!("{body}\n200")).unwrap();
        assert_eq!((read.version, read.assets), (Version(0, 4, 0), vec![]));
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
        assert_eq!(latest(&address).unwrap().version, Version(1, 2, 3));
        let request = served.join().unwrap();
        assert!(request.contains("User-Agent: Rustudio\r\n"));
    }

    /// Sert un même contenu à chaque demande.
    fn serve(body: &'static [u8], times: usize) -> (String, JoinHandle<()>) {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/fichier", server.local_addr().unwrap());
        let served = std::thread::spawn(move || {
            for _ in 0..times {
                let (mut stream, _) = server.accept().unwrap();
                let mut request = [0; 4_096];
                assert!(stream.read(&mut request).unwrap() > 0);
                let length = body.len();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                stream.write_all(head.as_bytes()).unwrap();
                // curl coupe un fichier plus long qu'annoncé.
                let _ = stream.write_all(body);
            }
        });
        (address, served)
    }

    #[test]
    fn only_the_announced_file_is_accepted() {
        let folder = std::env::temp_dir().join(format!("rustudio-maj-{}", std::process::id()));
        let (address, served) = serve(b"abc", 3);
        let mut asset = Asset {
            name: "paquet.exe".to_owned(),
            size: 3,
            digest: Some(format!("sha256:{}", sha256(&b"abc"[..]).unwrap())),
        };
        let get = |asset: &Asset| download(&address, asset, &folder, &Progress::default());
        let path = get(&asset).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"abc");
        // Autre contenu, ou plus long que prévu.
        let right = asset.digest.replace(format!("sha256:{}", "0".repeat(64)));
        assert!(get(&asset).unwrap_err().contains("abîmé"));
        assert!(!folder.exists());
        (asset.digest, asset.size) = (right, 2);
        assert!(get(&asset).is_err());
        served.join().unwrap();
        // Sans empreinte, rien n'est demandé.
        asset.digest = None;
        assert!(get(&asset).unwrap_err().contains("empreinte"));
        assert!(!folder.exists());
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
