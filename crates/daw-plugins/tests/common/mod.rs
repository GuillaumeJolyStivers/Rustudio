use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use daw_plugins::PluginKey;

/// Compile le plugin d'essai et renvoie son chemin.
pub fn library() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let built = std::process::Command::new(env!("CARGO"))
            .args(["build", "--package", "clap-essai"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .status();
        assert!(built.unwrap().success());
        let file = format!(
            "{}clap_essai{}",
            std::env::consts::DLL_PREFIX,
            std::env::consts::DLL_SUFFIX
        );
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).parent().unwrap();
        target.join("debug").join(file)
    })
}

pub fn key(id: &str) -> PluginKey {
    PluginKey {
        path: library().to_owned(),
        id: id.to_owned(),
    }
}
