use serde::Serialize;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// A unique sibling file prevents concurrent saves from truncating one
/// another. Persist only a complete document. Avoid a second full JSON string.
pub(crate) fn save_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let mut temp = tempfile::Builder::new()
        .prefix(".sonata-")
        .suffix(".part")
        .tempfile_in(parent)?;
    {
        let mut writer = BufWriter::with_capacity(64 * 1024, temp.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, value)?;
        writer.flush()?;
    }
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_save_preserves_previous_document_and_cleans_partial() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("state.json");
        save_json(&file, &42).unwrap();
        let bad = std::collections::HashMap::from([((1, 2), 3)]);
        assert!(save_json(&file, &bad).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "42");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
