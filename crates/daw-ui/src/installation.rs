//! Remplace Rustudio par une nouvelle version pendant qu'il tourne.
//!
//! Tous les systèmes laissent renommer un programme ouvert : l'ancien s'écarte, le nouveau
//! prend sa place, et rien ne change à l'écran jusqu'au redémarrage. En cas d'échec,
//! l'ancien revient.

use daw_core::{tr, trf};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const PROGRAM: &str = "rustudio";
/// L'ancienne version, le temps qu'elle se ferme.
const OLD: &str = "rustudio-ancien";
/// Programme de liaison des agents, livré à côté sous Windows. Un agent le garde ouvert.
const COMPANION: &str = "rustudio-agent.exe";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Par l'installateur, dans le dossier de l'utilisateur.
    Windows,
    /// Application dans son dossier `.app`.
    Mac,
    /// Paquet Debian : le système demande l'autorisation.
    Debian,
    /// Archive décompressée, avec ses dossiers `bin` et `share`.
    Archive,
}

/// Copie de Rustudio qui sait se remplacer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installation {
    kind: Kind,
    /// Programme, ou dossier `.app`.
    place: PathBuf,
}

/// Programme du système, sans fenêtre de console.
pub fn system(program: &str) -> Command {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        // Le chemin entier : un programme du même nom ailleurs ne doit pas passer devant.
        quiet(&Path::new(&root).join("System32").join(program))
    }
    #[cfg(not(windows))]
    quiet(Path::new(program))
}

fn quiet(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn run(command: &mut Command) -> Result<(), String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .output()
        .map_err(|error| format!("{name} : {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let told = String::from_utf8_lossy(&output.stderr);
    let told = told
        .lines()
        .last()
        .unwrap_or(tr!("sans explication", "no explanation"));
    Err(trf!("{name} a échoué ({}) : {told}", "{name} failed ({}): {told}"; output.status))
}

fn told(what: &str) -> impl Fn(std::io::Error) -> String {
    move |error| format!("{what} : {error}")
}

/// Remet chaque programme écarté, même si l'un d'eux ne revient pas.
fn put_back(moved: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut result = Ok(());
    for (place, old) in moved {
        remove(place);
        let back = std::fs::rename(old, place).map_err(told(tr!(
            "L'ancienne version n'a pas pu revenir",
            "The old version could not be put back"
        )));
        result = result.and(back);
    }
    result
}

impl Installation {
    /// `None` : version de développement, ou programme rangé à la main.
    pub fn find() -> Option<Self> {
        Self::of(&std::env::current_exe().ok()?)
    }

    fn of(program: &Path) -> Option<Self> {
        let folder = program.parent()?;
        if cfg!(target_os = "macos") {
            let place = folder.parent()?.parent()?;
            let path = place.to_string_lossy();
            // Lancée depuis l'image disque ou un dossier de quarantaine : rien à remplacer.
            let passing = path.starts_with("/Volumes/") || path.contains("/AppTranslocation/");
            let bundled = place
                .extension()
                .is_some_and(|extension| extension == "app");
            return (bundled && !passing).then(|| Self {
                kind: Kind::Mac,
                place: place.to_owned(),
            });
        }
        let kind = if cfg!(windows) {
            let installed = folder.join("unins000.exe").is_file();
            installed.then_some(Kind::Windows)
        } else if program == Path::new("/usr/bin/rustudio") {
            let owned = Path::new("/var/lib/dpkg/info/rustudio.list").is_file();
            owned.then_some(Kind::Debian)
        } else {
            let shared = folder.parent()?.join("share/applications/rustudio.desktop");
            (folder.ends_with("bin") && shared.is_file()).then_some(Kind::Archive)
        };
        let named = program.file_stem()? == PROGRAM;
        let usual = cfg!(target_arch = "x86_64");
        kind.filter(|_| named && usual).map(|kind| Self {
            kind,
            place: program.to_owned(),
        })
    }

    /// Fichier publié qui met cette copie à jour.
    pub fn package(&self, version: &str) -> String {
        match self.kind {
            Kind::Windows => format!("Rustudio-{version}-windows-x64.exe"),
            Kind::Mac => format!("Rustudio-{version}-macos.dmg"),
            Kind::Debian => format!("rustudio_{version}_amd64.deb"),
            Kind::Archive => format!("rustudio-{version}-linux-x86_64.tar.gz"),
        }
    }

    /// Installe ce fichier, déjà vérifié. Bloquant.
    pub fn replace(&self, package: &Path) -> Result<(), String> {
        match self.kind {
            Kind::Windows => self.swap(|| self.run_installer(package)),
            Kind::Mac => self.replace_bundle(package),
            Kind::Debian => install_debian(package),
            Kind::Archive => self.unpack(package),
        }
    }

    /// Faux si l'ancienne version n'a pas pu revenir.
    pub fn is_there(&self) -> bool {
        self.place.exists()
    }

    /// Vrai si fermer Rustudio pendant le remplacement pourrait le laisser à moitié fait.
    pub fn must_finish(&self) -> bool {
        self.kind != Kind::Debian
    }

    /// Écarte l'ancienne version pendant `install`, et la remet si la nouvelle n'arrive pas.
    fn swap(&self, install: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
        let mut moved = Vec::new();
        let companion = self.folder().join(COMPANION);
        let companion = (self.kind == Kind::Windows && companion.exists()).then_some(companion);
        let programs = [(Some(self.place.clone()), OLD.to_owned())];
        let programs = programs
            .into_iter()
            .chain([(companion, format!("{OLD}-agent"))]);
        for (place, stem) in programs {
            let Some(place) = place else { continue };
            let gone = self.free_name(&stem).and_then(|old| {
                let renamed = std::fs::rename(&place, &old).map_err(told(tr!(
                    "Rustudio ne peut pas s'écarter",
                    "Rustudio cannot move out of the way"
                )));
                renamed.map(|()| old)
            });
            match gone {
                Ok(old) => moved.push((place, old)),
                Err(error) => {
                    put_back(&moved)?;
                    return Err(error);
                }
            }
        }
        let installed = install().and_then(|()| {
            let arrived = self.place.exists();
            arrived.then_some(()).ok_or_else(|| {
                tr!(
                    "La nouvelle version n'est pas arrivée",
                    "The new version did not arrive"
                )
                .to_owned()
            })
        });
        if installed.is_err() {
            put_back(&moved)?;
        }
        installed
    }

    fn folder(&self) -> &Path {
        self.place.parent().unwrap_or(Path::new(""))
    }

    fn free_name(&self, stem: &str) -> Result<PathBuf, String> {
        let extension = self.place.extension().unwrap_or_default();
        let names = (1..100).map(|number| {
            let name = self.folder().join(format!("{stem}-{number}"));
            name.with_extension(extension)
        });
        // Une version précédente encore ouverte garde son nom.
        let mut free = names
            .inspect(|name| remove(name))
            .filter(|name| !name.exists());
        free.next().ok_or_else(|| {
            tr!(
                "Trop d'anciennes versions sont ouvertes",
                "Too many old versions are open"
            )
            .to_owned()
        })
    }

    fn run_installer(&self, package: &Path) -> Result<(), String> {
        let mut folder = std::ffi::OsString::from("/DIR=");
        folder.push(self.folder());
        run(quiet(package)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
            // Rustudio reste ouvert : son ancien programme est déjà à l'écart.
            .arg("/NOCLOSEAPPLICATIONS")
            .arg(folder))
    }

    fn unpack(&self, package: &Path) -> Result<(), String> {
        let prefix = self.folder().parent().unwrap_or(Path::new("/"));
        // Sur le même disque : le remplacement est un simple renommage.
        let stage = prefix.join(format!(".rustudio-maj-{}", std::process::id()));
        std::fs::create_dir_all(&stage).map_err(told(tr!(
            "Le dossier de Rustudio est protégé",
            "Rustudio's folder is protected"
        )))?;
        let installed = run(system("tar")
            .args(["--no-same-owner", "-xzf"])
            .arg(package)
            .arg("-C")
            .arg(&stage))
        .and_then(|()| {
            let shared = move_files(&stage.join("share"), &prefix.join("share"));
            shared.map_err(told(tr!(
                "Un fichier n'a pas pu être remplacé",
                "A file could not be replaced"
            )))?;
            self.swap(|| {
                std::fs::rename(stage.join("bin").join(PROGRAM), &self.place).map_err(told(tr!(
                    "Le programme n'a pas pu être remplacé",
                    "The program could not be replaced"
                )))
            })
        });
        remove(&stage);
        installed
    }

    fn replace_bundle(&self, package: &Path) -> Result<(), String> {
        let id = std::process::id();
        let stage = self.folder().join(format!(".rustudio-maj-{id}.app"));
        let volume = package.with_extension("volume");
        std::fs::create_dir_all(&volume).map_err(told(tr!(
            "Dossier impossible à créer",
            "Cannot create the folder"
        )))?;
        run(system("hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(&volume)
            .arg(package))?;
        let copied = run(system("ditto").arg(volume.join("Rustudio.app")).arg(&stage));
        // Sans conséquence : le volume disparaîtra au prochain démarrage de l'ordinateur.
        let _ = run(system("hdiutil").args(["detach", "-force"]).arg(&volume));
        let installed = copied
            .and_then(|()| {
                run(system("codesign")
                    .args(["--verify", "--strict"])
                    .arg(&stage))
            })
            .and_then(|()| {
                self.swap(|| {
                    std::fs::rename(&stage, &self.place).map_err(told(tr!(
                        "L'application n'a pas pu être remplacée",
                        "The application could not be replaced"
                    )))
                })
            });
        remove(&stage);
        installed
    }

    /// Lance la version installée, sur ce projet.
    pub fn launch(&self, project: Option<&Path>) -> std::io::Result<()> {
        let mut command = if self.kind == Kind::Mac {
            let mut command = Command::new("open");
            command.arg("-n").arg(&self.place).arg("--args");
            command
        } else {
            Command::new(&self.place)
        };
        command.args(project).stdin(Stdio::null()).spawn().map(drop)
    }

    /// Supprime les versions remplacées. La précédente peut mettre un moment à se fermer.
    pub fn clean(&self) {
        for _ in 0..10 {
            if self.leftovers().iter().fold(true, |done, old| {
                remove(old);
                done && !old.exists()
            }) {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn leftovers(&self) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(self.folder()).into_iter().flatten();
        let ours = entries.flatten().filter(|entry| {
            let name = entry.file_name();
            name.to_string_lossy().starts_with(OLD)
        });
        ours.map(|entry| entry.path()).collect()
    }
}

/// Fichier ou dossier ; déjà absent, ou encore ouvert, il n'y a rien à faire.
fn remove(path: &Path) {
    let _ = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
}

fn move_files(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            move_files(&entry.path(), &target)?;
        } else {
            std::fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

fn install_debian(package: &Path) -> Result<(), String> {
    let mut command = system("pkexec");
    command
        .args(["/usr/bin/apt-get", "install", "--yes"])
        .arg(package);
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) if matches!(output.status.code(), Some(126 | 127)) => Err(tr!(
            "L'autorisation d'installer n'a pas été donnée",
            "Permission to install was not given"
        )
        .to_owned()),
        Ok(output) => {
            let told = String::from_utf8_lossy(&output.stderr);
            let told = told
                .lines()
                .last()
                .unwrap_or(tr!("sans explication", "no explanation"));
            Err(trf!(
                "Le paquet ne s'est pas installé : {told}",
                "The package was not installed: {told}"
            ))
        }
        Err(_) => Err(tr!(
            "L'installation a besoin du programme « pkexec »",
            "Installing needs the “pkexec” program"
        )
        .to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rustudio-{name}-{}", std::process::id()));
            remove(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            remove(&self.0);
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_development_copy_is_left_alone() {
        assert_eq!(Installation::find(), None);
        let folder = Folder::new("a-la-main");
        assert_eq!(Installation::of(&folder.write("bin/rustudio", "")), None);
    }

    #[test]
    fn a_failure_brings_the_old_version_back() {
        let folder = Folder::new("retour");
        let place = folder.write("rustudio.exe", "ancien");
        let copy = Installation {
            kind: Kind::Windows,
            place: place.clone(),
        };
        // Un installateur qui échoue à mi-chemin, puis un qui ne fait rien.
        let failed = copy.swap(|| {
            std::fs::write(&place, "moitié").unwrap();
            Err("panne".to_owned())
        });
        assert_eq!(failed, Err("panne".to_owned()));
        assert_eq!(read(&place), "ancien");
        assert!(copy.swap(|| Ok(())).is_err());
        assert_eq!(read(&place), "ancien");
        assert!(copy.replace(Path::new("absent.exe")).is_err());
        assert_eq!(read(&place), "ancien");
        assert!(copy.leftovers().is_empty());

        // Le programme des agents suit, et revient avec l'autre.
        let agent = folder.write(COMPANION, "ancien");
        assert!(copy.swap(|| Ok(())).is_err());
        assert_eq!(
            (read(&agent), copy.leftovers().len()),
            ("ancien".to_owned(), 0)
        );

        copy.swap(|| {
            assert!(!agent.exists());
            std::fs::write(&agent, "nouveau").unwrap();
            std::fs::write(&place, "nouveau").map_err(told(""))
        })
        .unwrap();
        assert_eq!(read(&agent), "nouveau");
        assert_eq!(copy.leftovers().len(), 2);
        copy.clean();
        assert!(copy.leftovers().is_empty());
        assert_eq!(read(&place), "nouveau");
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn an_archive_replaces_the_program_and_its_files() {
        let folder = Folder::new("archive");
        let place = folder.write("local/bin/rustudio", "ancien");
        let desktop = folder.write("local/share/applications/rustudio.desktop", "ancien");
        let other = folder.write("local/share/applications/autre.desktop", "autre");
        let copy = Installation::of(&place).unwrap();
        assert_eq!(copy.kind, Kind::Archive);

        folder.write("neuf/bin/rustudio", "nouveau");
        folder.write("neuf/share/applications/rustudio.desktop", "nouveau");
        folder.write("neuf/share/doc/rustudio/LICENSE", "texte");
        let package = folder.0.join(copy.package("9.9.9"));
        run(system("tar")
            .arg("-C")
            .arg(folder.0.join("neuf"))
            .arg("-czf")
            .arg(&package)
            .args(["bin", "share"]))
        .unwrap();
        copy.replace(&package).unwrap();
        assert_eq!(
            (read(&place), read(&desktop)),
            ("nouveau".into(), "nouveau".into())
        );
        assert_eq!(read(&other), "autre");
        assert!(folder.0.join("local/share/doc/rustudio/LICENSE").is_file());
        let names = std::fs::read_dir(folder.0.join("local")).unwrap();
        assert_eq!(names.count(), 2, "rien ne reste de la préparation");

        // Une archive abîmée ne change rien.
        folder.write("faux.tar.gz", "rien");
        assert!(copy.replace(&folder.0.join("faux.tar.gz")).is_err());
        assert_eq!(read(&place), "nouveau");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_disk_image_replaces_the_application() {
        let folder = Folder::new("image");
        let program = "Contents/MacOS/rustudio";
        let place = folder.write(&format!("Applications/Rustudio.app/{program}"), "ancien");
        let copy = Installation::of(&place).unwrap();
        // Un vrai programme : `codesign` n'accepte rien d'autre.
        let new = folder.write(&format!("neuf/Rustudio.app/{program}"), "");
        std::fs::copy("/bin/ls", &new).unwrap();
        folder.write(
            "neuf/Rustudio.app/Contents/Info.plist",
            r#"<?xml version="1.0"?><plist version="1.0"><dict>
            <key>CFBundleExecutable</key><string>rustudio</string>
            <key>CFBundleIdentifier</key><string>essai.rustudio</string>
            </dict></plist>"#,
        );
        let bundle = folder.0.join("neuf/Rustudio.app");
        run(system("codesign")
            .args(["--force", "--sign", "-"])
            .arg(&bundle))
        .unwrap();
        let package = folder.0.join(copy.package("9.9.9"));
        run(system("hdiutil")
            .args([
                "create",
                "-volname",
                "Rustudio",
                "-format",
                "UDZO",
                "-srcfolder",
            ])
            .arg(folder.0.join("neuf"))
            .arg(&package))
        .unwrap();
        copy.replace(&package).unwrap();
        assert!(std::fs::metadata(&place).unwrap().len() > 1_000);
        copy.clean();
        assert!(copy.leftovers().is_empty());
    }
}
