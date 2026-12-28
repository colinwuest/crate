//! Gives the program its icon and version, and the licences of what it contains.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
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
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("assets/icon.ico")
            .set("ProductName", "CRATE")
            .set("FileDescription", "CRATE")
            .set("LegalCopyright", "GNU GPL v3");
        resource.compile().expect("embedding the icon needs the Windows SDK");
    }
}
