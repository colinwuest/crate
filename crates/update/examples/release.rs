//! For the release workflow.
//!
//! usage: release describe <files...>     prints update.toml for this version
//!        release verify <folder>         checks a finished release as CRATE will

use acre_update::{describe, Release, Source, CURRENT};
use anyhow::{bail, ensure, Result};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["describe", ref files @ ..] => {
            let files: Vec<&Path> = files.iter().map(Path::new).collect();
            print!("{}", toml::to_string(&describe(CURRENT, &files)?)?);
        }
        ["verify", folder] => {
            let folder = Path::new(folder);
            let read = |name| std::fs::read(folder.join(name));
            let release = Release::open(&read("update.toml")?, &read("update.toml.sig")?, &Source::default().key)?;
            let paths: Vec<_> = release.files.keys().map(|name| folder.join(name)).collect();
            let paths: Vec<&Path> = paths.iter().map(AsRef::as_ref).collect();
            ensure!(describe(CURRENT, &paths)? == release, "the files do not match update.toml");
            println!("{} is signed and complete", release.version);
        }
        _ => bail!("describe or verify?"),
    }
    Ok(())
}
