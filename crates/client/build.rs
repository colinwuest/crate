//! Gives the program its icon and version, its window, and the licences of what it contains.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=CRATE_THIRD_PARTY");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("third-party.txt");
    if let Some(file) = std::env::var_os("CRATE_THIRD_PARTY") {
        // Made by tools/third-party.py for releases.
        println!("cargo:rerun-if-changed={}", file.display());
        std::fs::copy(file, out).expect("CRATE_THIRD_PARTY names no readable file");
    } else {
        std::fs::write(out, "Run tools/third-party.py for the licences of the libraries in this program.\n").unwrap();
    }
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        // Look for system libraries only in the system's folder. The installer runs from
        // wherever it was downloaded to, where anything might lie next to it.
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    // Without the usual manifest, which asks for things only used by Tauri's own dialogs.
    let windows = tauri_build::WindowsAttributes::new_without_app_manifest();
    let commands = tauri_build::AppManifest::new().commands(&["look", "more", "act", "countries"]);
    let attributes = tauri_build::Attributes::new().windows_attributes(windows).app_manifest(commands);
    tauri_build::try_build(attributes).expect("embedding the icon needs the Windows SDK");
}
