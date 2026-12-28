//! Donne au programme Windows son icône et sa fiche de version.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=assets/rustudio.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/rustudio.ico")
            .set("ProductName", "Rustudio")
            .set("FileDescription", "Rustudio")
            .set("LegalCopyright", "GuillaumeJolyStivers, GPL-3.0-or-later");
        // Sans outil de ressources, Rustudio marche, mais sans icône de fichier.
        if let Err(error) = resource.compile() {
            println!("cargo::warning=Pas d'icône : {error}");
        }
    }
}
