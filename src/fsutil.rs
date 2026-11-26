//! Small filesystem helpers: atomic writes, dir listing (spec 8.3).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::error::CapResult;

/// Atomic write: temp file in the same directory -> write -> flush -> fsync
/// (best effort) -> rename (spec 8.3).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> CapResult<()> {
    let dir = path.parent().ok_or_else(|| {
        crate::error::CapError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent",
        ))
    })?;
    fs::create_dir_all(dir)?;
    let fname = path
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| "file".into());
    let tmp = dir.join(format!(
        ".{}.tmp-{}-{}",
        fname.to_string_lossy(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all().ok();
    }
    match fs::rename(&tmp, path) {
        Ok(()) => {}
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    // fsync the directory when possible so the rename is durable.
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Regular files inside `dir` with an extension from `exts`, deterministically
/// sorted by file name. Symlinks are never followed (spec 13.2).
pub fn list_regular_files_sorted(dir: &Path, exts: &[&str]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(t) => t,
                Err(_) => continue,
            };
            if !file_type.is_file() {
                continue; // skips symlinks (file_type of symlink is symlink)
            }
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                let ext = ext.to_ascii_lowercase();
                if exts.contains(&ext.as_str()) {
                    out.push(path);
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let ka = a.file_name().unwrap_or_default();
        let kb = b.file_name().unwrap_or_default();
        ka.cmp(kb)
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_roundtrip() {
        let dir = std::env::temp_dir().join(format!("capsula-fsutil-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("volume");
        atomic_write(&p, b"42\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap().trim(), "42");
        atomic_write(&p, b"7\n").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap().trim(), "7");
        // No leftover temp files.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files must be renamed away");
    }

    #[test]
    fn listing_skips_symlinks_and_sorts() {
        let dir = std::env::temp_dir().join(format!("capsula-fsutil2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.mp3"), b"x").unwrap();
        std::fs::write(dir.join("a.flac"), b"x").unwrap();
        std::fs::write(dir.join("c.txt"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", dir.join("e.flac")).unwrap();
        let files = list_regular_files_sorted(&dir, &["mp3", "flac"]);
        let names: Vec<_> = files
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.flac", "b.mp3"]);
    }
}
