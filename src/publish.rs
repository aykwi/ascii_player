use anyhow::{Context, Result};
use std::path::Path;

/// TempPath uses MoveFileEx on Windows and renameat2(NOREPLACE) on modern Linux.
/// It avoids requiring hard links on FAT/exFAT and still protects existing files.
pub fn completed_file(source: &Path, destination: &Path, overwrite: bool) -> Result<()> {
    let temporary = tempfile::TempPath::try_from_path(source.to_path_buf())?;
    let result = if overwrite {
        temporary.persist(destination)
    } else {
        temporary.persist_noclobber(destination)
    };
    result
        .map_err(|error| error.error)
        .context("Не удалось сохранить MP4. Проверь путь и разрешение на перезапись")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_does_not_replace_an_existing_file_without_permission() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("временный.mp4");
        let destination = dir.path().join("готовый.mp4");
        std::fs::write(&destination, b"old").unwrap();
        std::fs::write(&source, b"new").unwrap();
        assert!(completed_file(&source, &destination, false).is_err());
        assert_eq!(std::fs::read(&destination).unwrap(), b"old");
        std::fs::write(&source, b"new").unwrap();
        completed_file(&source, &destination, true).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"new");
        assert!(!source.exists());
    }
}
