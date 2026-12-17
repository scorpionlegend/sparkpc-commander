//! Directory reading, sorting, formatting and file operations.
//! Everything here is plain std::fs so it behaves the same on all platforms.

use crate::config::SortMode;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub extension: String,
}

/// Category used for the coloured badge + label next to a file name.
pub fn category(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "hpp" | "java" | "go"
        | "rb" | "php" | "html" | "htm" | "css" | "json" | "toml" | "yaml" | "yml" | "xml"
        | "md" | "txt" | "log" | "sh" | "ps1" | "bat" => "Text / Code",
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico" | "tiff" | "avif"
        | "heic" => "Image",
        "mp3" | "wav" | "flac" | "ogg" | "aac" | "m4a" => "Audio",
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "flv" => "Video",
        "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" => "Archive",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "csv" => {
            "Document"
        }
        "exe" | "msi" | "dmg" | "pkg" | "deb" | "rpm" | "appimage" | "bin" | "dll" | "so"
        | "dylib" => "Executable / Library",
        "" => "File",
        _ => "File",
    }
}

pub fn kind_label(entry: &FileEntry) -> String {
    if entry.is_dir {
        "Folder".to_string()
    } else if entry.extension.is_empty() {
        "File".to_string()
    } else {
        format!(
            "{} (.{})",
            category(&entry.extension),
            entry.extension.to_ascii_uppercase()
        )
    }
}

pub fn is_hidden_name(name: &str) -> bool {
    // Dotfiles on Unix-style naming. Windows' hidden attribute is not visible
    // through portable std APIs without winapi, so dotfiles are the rule here.
    name.starts_with('.') && name.len() > 1
}

/// Read, filter and sort one directory. Folders always sort before files.
pub fn read_entries(
    dir: &Path,
    show_hidden: bool,
    filter: &str,
    sort_mode: SortMode,
    descending: bool,
) -> Result<Vec<FileEntry>, String> {
    let read_dir =
        std::fs::read_dir(dir).map_err(|e| format!("Cannot open {}: {e}", dir.display()))?;
    let needle = filter.trim().to_ascii_lowercase();
    let mut out: Vec<FileEntry> = Vec::new();
    for item in read_dir {
        let Ok(item) = item else { continue };
        let name = item.file_name().to_string_lossy().into_owned();
        if !show_hidden && is_hidden_name(&name) {
            continue;
        }
        if !needle.is_empty() && !name.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        let path = item.path();
        // metadata() follows symlinks; a broken symlink is skipped silently.
        let Ok(md) = std::fs::metadata(&path) else {
            continue;
        };
        out.push(FileEntry {
            size: if md.is_dir() { 0 } else { md.len() },
            extension: path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default(),
            modified: md.modified().ok(),
            is_dir: md.is_dir(),
            path,
            name,
        });
    }
    sort_entries(&mut out, sort_mode, descending);
    Ok(out)
}

/// Folders first, then the chosen sort order.
fn sort_entries(out: &mut [FileEntry], sort_mode: SortMode, descending: bool) {
    out.sort_by(|a, b| {
        // Folders first, always.
        match b.is_dir.cmp(&a.is_dir) {
            Ordering::Equal => {}
            other => return other,
        }
        let ord = match sort_mode {
            SortMode::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            SortMode::Size => a.size.cmp(&b.size),
            SortMode::Date => a.modified.cmp(&b.modified),
            SortMode::Type => a
                .extension
                .to_ascii_lowercase()
                .cmp(&b.extension.to_ascii_lowercase())
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                }),
            SortMode::Kind => kind_label(a).cmp(&kind_label(b)).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
        };
        if descending {
            ord.reverse()
        } else {
            ord
        }
    });
}

/// Recursively search `dir` (and its subfolders) for entries whose name
/// contains `needle`, case-insensitively. Matching entries have their
/// `name` set to the path relative to `dir` so nested hits are
/// distinguishable. Bounded by result and scan caps to keep the UI
/// responsive on huge trees.
pub fn search_recursive(
    dir: &Path,
    show_hidden: bool,
    needle: &str,
    sort_mode: SortMode,
    descending: bool,
) -> Result<Vec<FileEntry>, String> {
    const MAX_RESULTS: usize = 500;
    const MAX_SCANNED: usize = 50_000;
    const MAX_DEPTH: usize = 24;
    let needle = needle.trim().to_ascii_lowercase();
    let mut out: Vec<FileEntry> = Vec::new();
    let mut scanned = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(dir.to_path_buf(), 0)];
    while let Some((current, depth)) = stack.pop() {
        let Ok(read_dir) = std::fs::read_dir(&current) else {
            continue; // unreadable subfolder: skip
        };
        for item in read_dir.flatten() {
            scanned += 1;
            if scanned > MAX_SCANNED || out.len() >= MAX_RESULTS {
                break;
            }
            let name = item.file_name().to_string_lossy().into_owned();
            if !show_hidden && is_hidden_name(&name) {
                continue;
            }
            let path = item.path();
            let Ok(ft) = item.file_type() else { continue };
            let is_dir = ft.is_dir();
            if name.to_ascii_lowercase().contains(&needle) {
                let md = std::fs::metadata(&path).ok();
                let rel = path.strip_prefix(dir).unwrap_or(&path);
                out.push(FileEntry {
                    name: rel.display().to_string(),
                    extension: path
                        .extension()
                        .map(|e| e.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    size: md.as_ref().map(|m| if m.is_dir() { 0 } else { m.len() }).unwrap_or(0),
                    modified: md.and_then(|m| m.modified().ok()),
                    is_dir,
                    path: path.clone(),
                });
            }
            // Don't follow directory symlinks (loop protection).
            if is_dir && !ft.is_symlink() && depth < MAX_DEPTH {
                stack.push((path, depth + 1));
            }
        }
        if scanned > MAX_SCANNED || out.len() >= MAX_RESULTS {
            break;
        }
    }
    sort_entries(&mut out, sort_mode, descending);
    Ok(out)
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit < UNITS.len() - 1 {
        size /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if size >= 100.0 {
        format!("{size:.0} {}", UNITS[unit])
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}

pub fn format_time(t: SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    dt.format("%Y-%m-%d %H:%M").to_string()
}

/// Recursive size of a directory (symlinked dirs are not followed, to avoid loops).
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(md) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if md.is_dir() {
            total += dir_size(&p);
        } else {
            total += md.len();
        }
    }
    total
}

/// `name`, else `name (copy)`, `name (copy 2)`, ... inside `dir` (file-aware).
pub fn unique_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("");
    for i in 1..1000u32 {
        let name = if i == 1 {
            if ext.is_empty() {
                format!("{stem} (copy)")
            } else {
                format!("{stem} (copy).{ext}")
            }
        } else if ext.is_empty() {
            format!("{stem} (copy {i})")
        } else {
            format!("{stem} (copy {i}).{ext}")
        };
        let c = dir.join(&name);
        if !c.exists() {
            return c;
        }
    }
    dir.join(format!("{file_name} (copy)"))
}

pub fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let md = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if md.is_dir() {
        std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        for entry in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::copy(src, dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        Ok(())
    }
}

pub fn remove_recursive(path: &Path) -> Result<(), String> {
    let md = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if md.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
    .map_err(|e| format!("{}: {e}", path.display()))
}

/// Move within a volume with rename, across volumes with copy + delete.
pub fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursive(src, dst)?;
    remove_recursive(src)
}

/// Expand a leading `~` in a user-typed path.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// All drive roots on Windows, `/` elsewhere.
pub fn drives() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        (b'A'..=b'Z')
            .filter_map(|c| {
                let p = PathBuf::from(format!("{}:\\", c as char));
                p.is_dir().then_some(p)
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_format() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1024 * 1024), "1.0 MiB");
        assert_eq!(format_size(1536 * 1024), "1.5 MiB");
    }

    #[test]
    fn hidden_dotfiles() {
        assert!(is_hidden_name(".git"));
        assert!(is_hidden_name(".env"));
        assert!(!is_hidden_name("file.txt"));
        assert!(!is_hidden_name("."));
    }

    #[test]
    fn categories() {
        assert_eq!(category("rs"), "Text / Code");
        assert_eq!(category("PNG"), "Image");
        assert_eq!(category("mp4"), "Video");
        assert_eq!(category(""), "File");
    }

    #[test]
    fn unique_path_avoids_clash() {
        let dir = std::env::temp_dir().join(format!("fe-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::write(dir.join("a.txt"), b"x");
        let p = unique_path(&dir, "a.txt");
        assert_ne!(p, dir.join("a.txt"));
        assert!(p.file_name().unwrap().to_string_lossy().contains("(copy)"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_and_move_roundtrip() {
        let base = std::env::temp_dir().join(format!("fe-test2-{}", std::process::id()));
        let src = base.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub").join("f.txt"), b"hello").unwrap();
        let dst = base.join("dst");
        copy_recursive(&src, &dst).unwrap();
        assert_eq!(
            std::fs::read_to_string(dst.join("sub").join("f.txt")).unwrap(),
            "hello"
        );
        let moved = base.join("moved");
        move_path(&dst, &moved).unwrap();
        assert!(moved.join("sub").join("f.txt").exists());
        assert!(!dst.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
