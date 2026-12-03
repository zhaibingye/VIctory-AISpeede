//! Fingerprints the inputs to shader translation and its cache key, so
//! unrelated executable rebuilds do not discard warm translations.

use std::io;
use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            files(&path, out)?;
        } else {
            out.push(path);
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = here.ancestors().nth(2).expect("workspace root above crates/victory-gpu");
    let shader = root.join("crates/victory-shader");
    let mut all = vec![
        shader.join("Cargo.toml"),
        shader.join("build.rs"),
        here.join("build.rs"),
        here.join("src/shader_cache.rs"),
        root.join("Cargo.lock"),
        root.join("rust-toolchain.toml"),
    ];
    let source = shader.join("src");
    println!("cargo:rerun-if-changed={}", source.display());
    files(&source, &mut all)?;
    all.sort();
    let mut hash = blake3::Hasher::new();
    for path in all {
        println!("cargo:rerun-if-changed={}", path.display());
        let relative = path.strip_prefix(root).expect("fingerprinted file is in the workspace");
        let name = relative.to_string_lossy().replace('\\', "/");
        let bytes: Vec<_> = std::fs::read(path)?.into_iter().filter(|&b| b != b'\r').collect();
        hash.update(&(name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(&bytes);
    }
    println!("cargo:rustc-env=VICTORY_TRANSLATOR={}", hash.finalize().to_hex());
    Ok(())
}
