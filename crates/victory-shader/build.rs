//! Collects the translator's `VICTORY_*` switches for the runtime cache key.
//! The GPU crate owns the source fingerprint; this script only derives the
//! switch names from Rust string literals in the translator.

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

fn collect(dir: &Path, switches: &mut BTreeSet<String>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect(&path, switches)?;
        } else if path.extension().is_some_and(|x| x == "rs") {
            let text = std::fs::read_to_string(path)?;
            let mut rest = text.as_str();
            while let Some(at) = rest.find("\"VICTORY_") {
                let tail = &rest[at + 1..];
                let end = tail
                    .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
                    .unwrap_or(tail.len());
                if tail[end..].starts_with('"') {
                    switches.insert(tail[..end].to_owned());
                }
                rest = &tail[end..];
            }
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    let mut switches = BTreeSet::new();
    collect(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut switches)?;
    println!(
        "cargo:rustc-env=VICTORY_SHADER_SWITCHES={}",
        switches.into_iter().collect::<Vec<_>>().join(",")
    );
    Ok(())
}
