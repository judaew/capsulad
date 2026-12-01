//! Small filesystem helpers: directory listing (spec 8.3).

use std::fs;
use std::path::{Path, PathBuf};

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
