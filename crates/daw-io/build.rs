//! Sur un Mac Intel, l'encodeur MP3 demande au processeur ce qu'il sait faire par une
//! fonction du compilateur d'Apple, que Rust ne lie pas de lui-même.

use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") != "macos" || target("CARGO_CFG_TARGET_ARCH") != "x86_64" {
        return;
    }
    let found = Command::new("xcrun")
        .args(["clang", "-print-resource-dir"])
        .output();
    match found {
        Ok(output) if output.status.success() => {
            let folder = String::from_utf8_lossy(&output.stdout);
            println!(
                "cargo::rustc-link-search=native={}/lib/darwin",
                folder.trim()
            );
            println!("cargo::rustc-link-lib=static:-bundle=clang_rt.osx");
        }
        _ => println!("cargo::warning=Outils de développement d'Apple introuvables"),
    }
}
