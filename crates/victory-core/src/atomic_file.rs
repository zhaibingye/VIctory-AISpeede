//! Publishes single files without making partial writes visible.

use std::io::{self, Write};
use std::path::Path;

/// Writes to an exclusive staging file beside `path`, then replaces `path`
/// atomically. A failed write or replacement cleans up the staging file.
/// Callers writing game-derived data validate the destination against the
/// asset policy. This does not sync the file or directory for power-loss durability.
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "destination has no parent directory"))?;
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    let mut staged = tempfile::Builder::new()
        .prefix(".victory-stage-")
        .tempfile_in(dir)?;
    staged.write_all(bytes)?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaces_existing_contents_without_leaving_a_stage() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("output");
        std::fs::write(&path, b"old")?;
        replace(&path, b"new")?;
        assert_eq!(std::fs::read(&path)?, b"new");
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn cannot_replace_a_directory_and_removes_the_stage() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("destination");
        std::fs::create_dir(&path)?;
        assert!(replace(&path, b"new").is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }
}
