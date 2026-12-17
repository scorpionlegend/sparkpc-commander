//! Archive support: browse archives like folders, extract chosen entries.
//!
//! Formats: ZIP, TAR, TAR.GZ/TGZ, TAR.BZ2/TBZ2, TAR.XZ/TXZ, TAR.ZST/TZST, 7Z,
//! and single-file GZ/BZ2/XZ/ZST. Listing is read-only; extraction is
//! path-sanitized (zip-slip safe) and runs on a worker thread, reporting
//! progress through a channel. All decoders are pure Rust.

use crate::config::SortMode;
use crate::files;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    Gz,
    Bz2,
    Xz,
    Zst,
    SevenZ,
    Iso,
}

impl ArchiveKind {
    /// Detect by file name. Compound suffixes (`.tar.gz`, …) win over the
    /// plain compression suffix.
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        let kind = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Self::TarGz
        } else if name.ends_with(".tar.bz2") || name.ends_with(".tbz2") || name.ends_with(".tbz") {
            Self::TarBz2
        } else if name.ends_with(".tar.xz") || name.ends_with(".txz") {
            Self::TarXz
        } else if name.ends_with(".tar.zst")
            || name.ends_with(".tar.zstd")
            || name.ends_with(".tzst")
        {
            Self::TarZst
        } else if name.ends_with(".tar") {
            Self::Tar
        } else if name.ends_with(".zip") {
            Self::Zip
        } else if name.ends_with(".7z") {
            Self::SevenZ
        } else if name.ends_with(".iso") {
            Self::Iso
        } else if name.ends_with(".gz") {
            Self::Gz
        } else if name.ends_with(".bz2") {
            Self::Bz2
        } else if name.ends_with(".xz") {
            Self::Xz
        } else if name.ends_with(".zst") || name.ends_with(".zstd") {
            Self::Zst
        } else {
            return None;
        };
        Some(kind)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Zip => "ZIP",
            Self::Tar => "TAR",
            Self::TarGz => "TAR.GZ",
            Self::TarBz2 => "TAR.BZ2",
            Self::TarXz => "TAR.XZ",
            Self::TarZst => "TAR.ZST",
            Self::Gz => "GZ",
            Self::Bz2 => "BZ2",
            Self::Xz => "XZ",
            Self::Zst => "ZST",
            Self::SevenZ => "7Z",
            Self::Iso => "ISO",
        }
    }

    /// Whether per-entry compressed sizes are meaningful.
    pub fn supports_packed_size(&self) -> bool {
        !self.is_tar()
    }

    fn is_tar(&self) -> bool {
        matches!(
            self,
            Self::Tar | Self::TarGz | Self::TarBz2 | Self::TarXz | Self::TarZst
        )
    }

    fn is_single_stream(&self) -> bool {
        matches!(self, Self::Gz | Self::Bz2 | Self::Xz | Self::Zst)
    }
}

/// `a.tar.gz` -> `a`, `b.zip` -> `b`.
pub fn strip_archive_suffix(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for suffix in [
        ".tar.gz",
        ".tar.bz2",
        ".tar.xz",
        ".tar.zst",
        ".tar.zstd",
        ".tgz",
        ".tbz2",
        ".tbz",
        ".txz",
        ".tzst",
        ".zip",
        ".tar",
        ".7z",
        ".iso",
        ".gz",
        ".bz2",
        ".xz",
        ".zst",
        ".zstd",
    ] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    /// Full path inside the archive, `/`-separated, no trailing slash.
    pub inner: String,
    /// Display name (last path component).
    pub name: String,
    pub is_dir: bool,
    /// Uncompressed size (for directories: recursive total of contained files).
    pub size: u64,
    /// False when the size can only be known after decompressing
    /// (single-file GZ/BZ2/XZ/ZST entries).
    pub size_known: bool,
    /// Compressed size (for directories: recursive total).
    pub compressed: u64,
    pub modified: Option<String>,
}

pub struct Listing {
    /// Immediate children of the browsed directory.
    pub entries: Vec<ArchiveEntry>,
    /// Files in the whole subtree shown (after filtering).
    pub total_files: usize,
    /// Sum of uncompressed sizes of those files.
    pub total_size: u64,
    /// False if some files have an unknown uncompressed size.
    pub total_size_known: bool,
}

// ---------------------------------------------------------------------------
// Reading / listing
// ---------------------------------------------------------------------------

fn normalize_name(raw: &str) -> String {
    let mut name = raw.replace('\\', "/");
    while name.ends_with('/') {
        name.pop();
    }
    name.trim_start_matches('/').to_string()
}

fn last_component(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

fn fmt_unix_time(secs: u64) -> Option<String> {
    let dt = chrono::DateTime::from_timestamp(secs as i64, 0)?;
    Some(
        dt.with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M")
            .to_string(),
    )
}

fn fmt_system_time(t: std::time::SystemTime) -> Option<String> {
    let dt: chrono::DateTime<chrono::Local> = t.into();
    Some(dt.format("%Y-%m-%d %H:%M").to_string())
}

fn fmt_zip_datetime(dt: zip::DateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute()
    )
}

fn fmt_nt_time(t: sevenz_rust2::NtTime) -> Option<String> {
    // Windows FILETIME: 100ns ticks since 1601-01-01.
    let ticks: u64 = t.into();
    const EPOCH_DIFF: u64 = 116_444_736_000_000_000; // 1601 -> 1970
    if ticks < EPOCH_DIFF {
        return None;
    }
    fmt_unix_time((ticks - EPOCH_DIFF) / 10_000_000)
}

/// A decompressing reader over the archive file, for stream formats.
fn open_stream(path: &Path, kind: ArchiveKind) -> Result<Box<dyn Read>, String> {
    let file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let wrap_err = |e: String| format!("Cannot decode {}: {e}", path.display());
    Ok(match kind {
        ArchiveKind::Tar => Box::new(file),
        ArchiveKind::TarGz | ArchiveKind::Gz => Box::new(flate2::read::GzDecoder::new(file)),
        ArchiveKind::TarBz2 | ArchiveKind::Bz2 => Box::new(bzip2::read::BzDecoder::new(file)),
        ArchiveKind::TarXz | ArchiveKind::Xz => Box::new(lzma_rust2::XzReader::new(file, true)),
        ArchiveKind::TarZst | ArchiveKind::Zst => Box::new(
            ruzstd::decoding::StreamingDecoder::new(file).map_err(|e| wrap_err(e.to_string()))?,
        ),
        _ => return Err(format!("{} is not a stream archive", kind.label())),
    })
}

/// All entries of the archive, flat, in stored order.
pub fn read_flat(kind: ArchiveKind, path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    match kind {
        ArchiveKind::Zip => read_zip_flat(path),
        ArchiveKind::SevenZ => read_7z_flat(path),
        ArchiveKind::Iso => read_iso_flat(path),
        k if k.is_tar() => read_tar_flat(path, k),
        k if k.is_single_stream() => read_single_flat(path, k),
        _ => Err(format!("Unsupported archive type: {}", kind.label())),
    }
}

fn read_zip_flat(path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|e| format!("Not a valid ZIP archive ({}): {e}", path.display()))?;
    let mut out = Vec::new();
    for i in 0..zip.len() {
        let f = zip
            .by_index(i)
            .map_err(|e| format!("Cannot read ZIP entry #{i}: {e}"))?;
        let raw = f
            .name()
            .map_err(|e| format!("Bad ZIP entry name #{i}: {e}"))?
            .to_string();
        let inner = normalize_name(&raw);
        if inner.is_empty() {
            continue;
        }
        let is_dir = f.is_dir() || raw.ends_with('/');
        out.push(ArchiveEntry {
            name: last_component(&inner),
            inner,
            is_dir,
            size: if is_dir { 0 } else { f.size() },
            size_known: true,
            compressed: if is_dir { 0 } else { f.compressed_size() },
            modified: f.last_modified().map(fmt_zip_datetime),
        });
    }
    Ok(out)
}

fn read_tar_flat(path: &Path, kind: ArchiveKind) -> Result<Vec<ArchiveEntry>, String> {
    let reader = open_stream(path, kind)?;
    let mut ar = tar::Archive::new(reader);
    let entries = ar
        .entries()
        .map_err(|e| format!("Not a valid TAR archive ({}): {e}", path.display()))?;
    let mut out = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => return Err(format!("Cannot read TAR entry: {e}")),
        };
        let p = entry
            .path()
            .map_err(|e| format!("Bad TAR entry path: {e}"))?;
        let raw = p.to_string_lossy().replace('\\', "/");
        let inner = normalize_name(&raw);
        if inner.is_empty() {
            continue;
        }
        let is_dir = entry.header().entry_type().is_dir() || raw.ends_with('/');
        let size = if is_dir {
            0
        } else {
            entry.header().size().unwrap_or(0)
        };
        let modified = entry.header().mtime().ok().and_then(fmt_unix_time);
        out.push(ArchiveEntry {
            name: last_component(&inner),
            inner,
            is_dir,
            size,
            size_known: true,
            compressed: 0,
            modified,
        });
    }
    Ok(out)
}

fn read_7z_flat(path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let archive = sevenz_rust2::Archive::open(path)
        .map_err(|e| format!("Not a valid 7z archive ({}): {e}", path.display()))?;
    let mut out = Vec::new();
    for e in &archive.files {
        let inner = normalize_name(e.name());
        if inner.is_empty() {
            continue;
        }
        let is_dir = e.is_directory();
        out.push(ArchiveEntry {
            name: last_component(&inner),
            inner,
            is_dir,
            size: if is_dir { 0 } else { e.size() },
            size_known: true,
            compressed: if is_dir { 0 } else { e.compressed_size },
            modified: if e.has_last_modified_date {
                fmt_nt_time(e.last_modified_date())
            } else {
                None
            },
        });
    }
    Ok(out)
}

/// Name of the single logical entry inside a single-file compressed archive.
fn single_entry_name(path: &Path) -> String {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let stem = strip_archive_suffix(&file_name);
    if stem.is_empty() {
        "extracted".to_string()
    } else {
        stem
    }
}

fn read_single_flat(path: &Path, _kind: ArchiveKind) -> Result<Vec<ArchiveEntry>, String> {
    let meta =
        std::fs::metadata(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let inner = single_entry_name(path);
    Ok(vec![ArchiveEntry {
        name: inner.clone(),
        inner,
        is_dir: false,
        size: 0, // only known after decompressing
        size_known: false,
        compressed: meta.len(),
        modified: meta.modified().ok().and_then(fmt_system_time),
    }])
}

fn iso_read_options() -> libmkiso::IsoReadOptions {
    libmkiso::IsoReadOptions {
        namespace: libmkiso::IsoNamespace::PreferJoliet,
        limits: libmkiso::IsoLimits::default(),
    }
}

fn read_iso_flat(path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let file = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let iso = libmkiso::IsoReader::open_with_options(file, iso_read_options())
        .map_err(|e| format!("Not a valid ISO 9660 image ({}): {e}", path.display()))?;
    let mut out = Vec::new();
    for e in iso.entries() {
        let inner = normalize_name(&e.name);
        if inner.is_empty() {
            continue;
        }
        let is_dir = e.directory;
        out.push(ArchiveEntry {
            name: last_component(&inner),
            inner,
            is_dir,
            size: if is_dir { 0 } else { e.size },
            size_known: true,
            compressed: 0,
            modified: None, // native timestamp bytes are not decoded yet
        });
    }
    Ok(out)
}

fn sort_entries(entries: &mut [ArchiveEntry], mode: SortMode, descending: bool) {
    use std::cmp::Ordering;
    entries.sort_by(|a, b| {
        match b.is_dir.cmp(&a.is_dir) {
            Ordering::Equal => {}
            other => return other,
        }
        let ext = |e: &ArchiveEntry| {
            Path::new(&e.name)
                .extension()
                .map(|x| x.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default()
        };
        let ord = match mode {
            SortMode::Name => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
            SortMode::Size => a.size.cmp(&b.size),
            SortMode::Date => a.modified.cmp(&b.modified),
            SortMode::Type => ext(a).cmp(&ext(b)).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
            SortMode::Kind => files::category(&ext(a))
                .cmp(files::category(&ext(b)))
                .then_with(|| {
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

/// List the immediate children of `inner` ("" = archive root), optionally
/// filtered by a case-insensitive substring of the path below `inner`.
pub fn list_dir(
    kind: ArchiveKind,
    path: &Path,
    inner: &str,
    filter: &str,
    sort_mode: SortMode,
    descending: bool,
) -> Result<Listing, String> {
    let flat = read_flat(kind, path)?;
    let inner = inner.trim_matches('/');
    let prefix = if inner.is_empty() {
        String::new()
    } else {
        format!("{inner}/")
    };
    let needle = filter.trim().to_ascii_lowercase();
    let mut map: BTreeMap<String, ArchiveEntry> = BTreeMap::new();
    let mut total_files = 0usize;
    let mut total_size = 0u64;
    let mut total_size_known = true;
    for e in &flat {
        let Some(rest) = e.inner.strip_prefix(&prefix) else {
            continue;
        };
        let rest = rest.trim_start_matches('/');
        if rest.is_empty() {
            continue; // the directory entry itself
        }
        if !needle.is_empty() && !rest.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        let first = rest.split('/').next().unwrap_or(rest).to_string();
        let is_dir = rest.contains('/') || e.is_dir;
        let child_inner = format!("{prefix}{first}");
        let entry = map.entry(first.clone()).or_insert_with(|| ArchiveEntry {
            inner: child_inner,
            name: first,
            is_dir,
            size: 0,
            size_known: true,
            compressed: 0,
            modified: None,
        });
        entry.is_dir |= is_dir;
        if !e.is_dir {
            entry.size += e.size;
            entry.size_known &= e.size_known;
            entry.compressed += e.compressed;
            if let Some(m) = &e.modified {
                if entry.modified.as_ref().is_none_or(|old| m > old) {
                    entry.modified = Some(m.clone());
                }
            }
            total_files += 1;
            total_size += e.size;
            total_size_known &= e.size_known;
        } else if let Some(m) = &e.modified {
            if entry.modified.is_none() {
                entry.modified = Some(m.clone());
            }
        }
    }
    let mut entries: Vec<ArchiveEntry> = map.into_values().collect();
    sort_entries(&mut entries, sort_mode, descending);
    Ok(Listing {
        entries,
        total_files,
        total_size,
        total_size_known,
    })
}

// ---------------------------------------------------------------------------
// Extraction (worker thread)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ExtractSummary {
    pub extracted: usize,
    pub skipped: usize,
    pub bytes: u64,
    pub cancelled: bool,
    /// Total number of problems (errors may be truncated below).
    pub error_count: usize,
    /// First few error messages.
    pub errors: Vec<String>,
}

pub enum ExtractMsg {
    Progress {
        done: usize,
        total: usize,
        name: String,
    },
    Finished(ExtractSummary),
}

pub struct ExtractRequest {
    pub archive: PathBuf,
    pub kind: ArchiveKind,
    /// Inner paths to extract (files, or directories = whole subtree).
    /// Empty = everything.
    pub selections: Vec<String>,
    pub dest: PathBuf,
    pub overwrite: bool,
}

fn is_selected(selections: &[String], inner: &str) -> bool {
    if selections.is_empty() {
        return true;
    }
    selections.iter().any(|s| {
        let s = s.trim_matches('/');
        s.is_empty() || inner == s || inner.starts_with(&format!("{s}/"))
    })
}

fn record_error(summary: &mut ExtractSummary, msg: String) {
    summary.error_count += 1;
    if summary.errors.len() < 10 {
        summary.errors.push(msg);
    }
}

/// Keep only plain relative components (`a/b/c.txt`); rejects `..`, absolute
/// paths and Windows prefixes.
fn safe_relative(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => out.push(c),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Entry point run on the worker thread. Always ends with `ExtractMsg::Finished`.
/// `cancel` is shared with the UI so the user can stop a long extraction.
pub fn extract(req: ExtractRequest, tx: Sender<ExtractMsg>, cancel: std::sync::Arc<AtomicBool>) {
    let mut summary = ExtractSummary::default();
    let total = read_flat(req.kind, &req.archive)
        .map(|flat| {
            flat.iter()
                .filter(|e| !e.is_dir && is_selected(&req.selections, &e.inner))
                .count()
        })
        .unwrap_or(0);
    if let Err(e) = std::fs::create_dir_all(&req.dest) {
        record_error(&mut summary, format!("Cannot create destination: {e}"));
        let _ = tx.send(ExtractMsg::Finished(summary));
        return;
    }
    match req.kind {
        ArchiveKind::Zip => extract_zip(&req, &tx, &cancel, total, &mut summary),
        ArchiveKind::SevenZ => extract_7z(&req, &tx, &cancel, total, &mut summary),
        ArchiveKind::Iso => extract_iso(&req, &tx, &cancel, total, &mut summary),
        k if k.is_tar() => extract_tar(&req, &tx, &cancel, total, &mut summary),
        k => extract_single(&req, &tx, &cancel, total, &mut summary, k),
    }
    let _ = tx.send(ExtractMsg::Finished(summary));
}

fn extract_zip(
    req: &ExtractRequest,
    tx: &Sender<ExtractMsg>,
    cancel: &AtomicBool,
    total: usize,
    summary: &mut ExtractSummary,
) {
    let file = match File::open(&req.archive) {
        Ok(f) => f,
        Err(e) => {
            record_error(summary, format!("Cannot open archive: {e}"));
            return;
        }
    };
    let mut zip = match zip::ZipArchive::new(file) {
        Ok(z) => z,
        Err(e) => {
            record_error(summary, format!("Not a valid ZIP archive: {e}"));
            return;
        }
    };
    let mut done = 0usize;
    for i in 0..zip.len() {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return;
        }
        let mut f = match zip.by_index(i) {
            Ok(f) => f,
            Err(e) => {
                record_error(summary, format!("Entry #{i}: {e}"));
                continue;
            }
        };
        let raw = match f.name() {
            Ok(n) => n.to_string(),
            Err(e) => {
                record_error(summary, format!("Entry #{i} name: {e}"));
                continue;
            }
        };
        let inner = normalize_name(&raw);
        if inner.is_empty() || !is_selected(&req.selections, &inner) {
            continue;
        }
        let Some(rel) = f.enclosed_name() else {
            record_error(summary, format!("Unsafe path skipped: {inner}"));
            continue;
        };
        if f.is_dir() {
            let _ = std::fs::create_dir_all(req.dest.join(&rel));
            continue;
        }
        done += 1;
        let _ = tx.send(ExtractMsg::Progress {
            done,
            total,
            name: inner.clone(),
        });
        if f.is_symlink() {
            record_error(summary, format!("Symlink skipped: {inner}"));
            continue;
        }
        let target = req.dest.join(&rel);
        if target.exists() && !req.overwrite {
            summary.skipped += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                record_error(summary, format!("{}: {e}", parent.display()));
                continue;
            }
        }
        let mut out = match File::create(&target) {
            Ok(o) => o,
            Err(e) => {
                record_error(summary, format!("{}: {e}", target.display()));
                continue;
            }
        };
        match std::io::copy(&mut f, &mut out) {
            Ok(n) => {
                summary.extracted += 1;
                summary.bytes += n;
            }
            Err(e) => record_error(summary, format!("{}: {e}", inner)),
        }
    }
}

fn extract_tar(
    req: &ExtractRequest,
    tx: &Sender<ExtractMsg>,
    cancel: &AtomicBool,
    total: usize,
    summary: &mut ExtractSummary,
) {
    let reader = match open_stream(&req.archive, req.kind) {
        Ok(r) => r,
        Err(e) => {
            record_error(summary, e);
            return;
        }
    };
    let mut ar = tar::Archive::new(reader);
    let entries = match ar.entries() {
        Ok(e) => e,
        Err(e) => {
            record_error(summary, format!("Not a valid TAR archive: {e}"));
            return;
        }
    };
    let mut done = 0usize;
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return;
        }
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                record_error(summary, format!("TAR entry: {e}"));
                continue;
            }
        };
        let raw_path = match entry.path() {
            Ok(p) => p.to_path_buf(),
            Err(e) => {
                record_error(summary, format!("TAR path: {e}"));
                continue;
            }
        };
        let inner = normalize_name(&raw_path.to_string_lossy());
        if inner.is_empty() || !is_selected(&req.selections, &inner) {
            continue;
        }
        let Some(rel) = safe_relative(&raw_path) else {
            record_error(summary, format!("Unsafe path skipped: {inner}"));
            continue;
        };
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            let _ = std::fs::create_dir_all(req.dest.join(&rel));
            continue;
        }
        if !entry_type.is_file() {
            record_error(summary, format!("Non-regular entry skipped: {inner}"));
            continue;
        }
        done += 1;
        let _ = tx.send(ExtractMsg::Progress {
            done,
            total,
            name: inner.clone(),
        });
        let target = req.dest.join(&rel);
        if target.exists() && !req.overwrite {
            summary.skipped += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                record_error(summary, format!("{}: {e}", parent.display()));
                continue;
            }
        }
        let size = entry.header().size().unwrap_or(0);
        match entry.unpack(&target) {
            Ok(_) => {
                summary.extracted += 1;
                summary.bytes += size;
            }
            Err(e) => record_error(summary, format!("{inner}: {e}")),
        }
    }
}

fn extract_7z(
    req: &ExtractRequest,
    tx: &Sender<ExtractMsg>,
    cancel: &AtomicBool,
    total: usize,
    summary: &mut ExtractSummary,
) {
    use sevenz_rust2::EntryDecision;
    let mut reader =
        match sevenz_rust2::ArchiveReader::open(&req.archive, sevenz_rust2::Password::from("")) {
            Ok(r) => r,
            Err(e) => {
                record_error(summary, format!("Cannot open 7z archive: {e}"));
                return;
            }
        };
    let mut done = 0usize;
    let result = reader.for_each_entries_with_decision(|entry, rd| {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return Ok(EntryDecision::Stop);
        }
        let inner = normalize_name(entry.name());
        if inner.is_empty() {
            return Ok(EntryDecision::Continue);
        }
        let Some(rel) = safe_relative(Path::new(&inner)) else {
            record_error(summary, format!("Unsafe path skipped: {inner}"));
            return Ok(EntryDecision::Continue);
        };
        if entry.is_directory() {
            if is_selected(&req.selections, &inner) {
                let _ = std::fs::create_dir_all(req.dest.join(&rel));
            }
            return Ok(EntryDecision::Continue);
        }
        if !is_selected(&req.selections, &inner) {
            // Unread data is drained by the reader, so skipping is safe.
            return Ok(EntryDecision::Continue);
        }
        done += 1;
        let _ = tx.send(ExtractMsg::Progress {
            done,
            total,
            name: inner.clone(),
        });
        let target = req.dest.join(&rel);
        if target.exists() && !req.overwrite {
            summary.skipped += 1;
            return Ok(EntryDecision::Continue);
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                record_error(summary, format!("{}: {e}", parent.display()));
                return Ok(EntryDecision::Continue);
            }
        }
        match File::create(&target) {
            Ok(mut out) => match std::io::copy(rd, &mut out) {
                Ok(n) => {
                    summary.extracted += 1;
                    summary.bytes += n;
                }
                Err(e) => record_error(summary, format!("{inner}: {e}")),
            },
            Err(e) => record_error(summary, format!("{}: {e}", target.display())),
        }
        Ok(EntryDecision::Continue)
    });
    if let Err(e) = result {
        record_error(summary, format!("7z: {e}"));
    }
}

fn extract_iso(
    req: &ExtractRequest,
    tx: &Sender<ExtractMsg>,
    cancel: &AtomicBool,
    total: usize,
    summary: &mut ExtractSummary,
) {
    let file = match File::open(&req.archive) {
        Ok(f) => f,
        Err(e) => {
            record_error(summary, format!("Cannot open archive: {e}"));
            return;
        }
    };
    let mut iso = match libmkiso::IsoReader::open_with_options(file, iso_read_options()) {
        Ok(i) => i,
        Err(e) => {
            record_error(summary, format!("Not a valid ISO 9660 image: {e}"));
            return;
        }
    };
    // Snapshot first: extract() needs &mut iso while we iterate.
    let entries: Vec<(usize, String, bool, bool)> = iso
        .entries()
        .iter()
        .enumerate()
        .map(|(i, e)| {
            (
                i,
                normalize_name(&e.name),
                e.directory,
                e.link_target.is_some(),
            )
        })
        .collect();
    let mut done = 0usize;
    for (index, inner, is_dir, is_link) in entries {
        if cancel.load(Ordering::Relaxed) {
            summary.cancelled = true;
            return;
        }
        if inner.is_empty() {
            continue;
        }
        let Some(rel) = safe_relative(Path::new(&inner)) else {
            record_error(summary, format!("Unsafe path skipped: {inner}"));
            continue;
        };
        if is_dir {
            if is_selected(&req.selections, &inner) {
                if let Err(e) = std::fs::create_dir_all(req.dest.join(rel)) {
                    record_error(summary, format!("{inner}: {e}"));
                }
            }
            continue;
        }
        if !is_selected(&req.selections, &inner) {
            continue;
        }
        done += 1;
        let _ = tx.send(ExtractMsg::Progress {
            done,
            total,
            name: inner.clone(),
        });
        if is_link {
            record_error(summary, format!("Symlink skipped: {inner}"));
            continue;
        }
        let target = req.dest.join(&rel);
        if target.exists() && !req.overwrite {
            summary.skipped += 1;
            continue;
        }
        if let Some(parent) = target.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                record_error(summary, format!("{}: {e}", parent.display()));
                continue;
            }
        }
        let mut output = match File::create(&target) {
            Ok(o) => o,
            Err(e) => {
                record_error(summary, format!("{}: {e}", target.display()));
                continue;
            }
        };
        match iso.extract(index, &mut output) {
            Ok(n) => {
                summary.extracted += 1;
                summary.bytes += n;
            }
            Err(e) => record_error(summary, format!("{inner}: {e}")),
        }
    }
}

fn extract_single(
    req: &ExtractRequest,
    tx: &Sender<ExtractMsg>,
    cancel: &AtomicBool,
    total: usize,
    summary: &mut ExtractSummary,
    kind: ArchiveKind,
) {
    let name = single_entry_name(&req.archive);
    if !is_selected(&req.selections, &name) {
        return;
    }
    if cancel.load(Ordering::Relaxed) {
        summary.cancelled = true;
        return;
    }
    let _ = tx.send(ExtractMsg::Progress {
        done: 1,
        total: total.max(1),
        name: name.clone(),
    });
    let target = req.dest.join(&name);
    if target.exists() && !req.overwrite {
        summary.skipped += 1;
        return;
    }
    if let Some(parent) = target.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            record_error(summary, format!("{}: {e}", parent.display()));
            return;
        }
    }
    let mut reader = match open_stream(&req.archive, kind) {
        Ok(r) => r,
        Err(e) => {
            record_error(summary, e);
            return;
        }
    };
    let mut out = match File::create(&target) {
        Ok(o) => o,
        Err(e) => {
            record_error(summary, format!("{}: {e}", target.display()));
            return;
        }
    };
    match std::io::copy(&mut reader, &mut out) {
        Ok(n) => {
            summary.extracted += 1;
            summary.bytes += n;
        }
        Err(e) => record_error(summary, format!("{name}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc::channel;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("fe-archive-{tag}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        for (name, data) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn make_tar_gz(path: &Path) {
        let file = File::create(path).unwrap();
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        let mut builder = tar::Builder::new(gz);
        let mut header = tar::Header::new_gnu();
        header.set_size(5);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "dir/hello.txt", &b"hello"[..])
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn make_tar_bz2(path: &Path) {
        let file = File::create(path).unwrap();
        let bz = bzip2::write::BzEncoder::new(file, bzip2::Compression::default());
        let mut builder = tar::Builder::new(bz);
        let mut header = tar::Header::new_gnu();
        header.set_size(3);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "bz/note.txt", &b"bzz"[..])
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap();
    }

    fn make_gz(path: &Path, data: &[u8]) {
        let file = File::create(path).unwrap();
        let mut gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        gz.write_all(data).unwrap();
        gz.finish().unwrap();
    }

    fn run_extract(req: ExtractRequest) -> ExtractSummary {
        let (tx, rx) = channel();
        extract(req, tx, std::sync::Arc::new(AtomicBool::new(false)));
        let mut finished = None;
        while let Ok(msg) = rx.recv() {
            if let ExtractMsg::Finished(s) = msg {
                finished = Some(s);
            }
        }
        finished.expect("finished message")
    }

    #[test]
    fn zip_listing_navigates_like_folders() {
        let dir = temp_dir("list");
        let zip = dir.join("sample.zip");
        make_zip(
            &zip,
            &[
                ("top.txt", b"top"),
                ("docs/a.txt", b"aaaa"),
                ("docs/b.txt", b"bb"),
                ("docs/sub/deep.txt", b"deep"),
            ],
        );
        let root = list_dir(ArchiveKind::Zip, &zip, "", "", SortMode::Name, false).unwrap();
        let names: Vec<&str> = root.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["docs", "top.txt"]); // folders first
        assert_eq!(root.entries[0].size, 4 + 2 + 4); // recursive folder size
        assert_eq!(root.total_files, 4);

        let docs = list_dir(ArchiveKind::Zip, &zip, "docs", "", SortMode::Name, false).unwrap();
        let names: Vec<&str> = docs.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "a.txt", "b.txt"]);

        let filtered = list_dir(ArchiveKind::Zip, &zip, "", "deep", SortMode::Name, false).unwrap();
        assert_eq!(filtered.entries.len(), 1);
        assert_eq!(filtered.entries[0].name, "docs");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extract_selection_only() {
        let dir = temp_dir("extract");
        let zip = dir.join("sel.zip");
        make_zip(
            &zip,
            &[("a.txt", b"aaa"), ("b.txt", b"bbb"), ("sub/c.txt", b"ccc")],
        );
        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: zip.clone(),
            kind: ArchiveKind::Zip,
            selections: vec!["a.txt".into(), "sub".into()],
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 2);
        assert!(dest.join("a.txt").exists());
        assert!(dest.join("sub/c.txt").exists());
        assert!(!dest.join("b.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_slip_is_rejected() {
        let dir = temp_dir("slip");
        let zip = dir.join("evil.zip");
        make_zip(&zip, &[("../evil.txt", b"pwned")]);
        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: zip.clone(),
            kind: ArchiveKind::Zip,
            selections: Vec::new(),
            dest: dest.clone(),
            overwrite: true,
        });
        assert_eq!(summary.extracted, 0);
        assert!(summary.error_count >= 1);
        assert!(!dir.join("evil.txt").exists());
        assert!(!dest.join("evil.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_gz_listing_and_extraction() {
        let dir = temp_dir("tar");
        let targz = dir.join("bundle.tar.gz");
        make_tar_gz(&targz);
        assert_eq!(ArchiveKind::from_path(&targz), Some(ArchiveKind::TarGz));
        let root = list_dir(ArchiveKind::TarGz, &targz, "", "", SortMode::Name, false).unwrap();
        assert_eq!(root.entries.len(), 1);
        assert!(root.entries[0].is_dir);
        assert_eq!(root.entries[0].name, "dir");

        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: targz.clone(),
            kind: ArchiveKind::TarGz,
            selections: Vec::new(),
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join("dir/hello.txt")).unwrap(),
            "hello"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tar_bz2_listing_and_extraction() {
        let dir = temp_dir("tarbz");
        let archive = dir.join("bundle.tar.bz2");
        make_tar_bz2(&archive);
        assert_eq!(ArchiveKind::from_path(&archive), Some(ArchiveKind::TarBz2));
        let root = list_dir(ArchiveKind::TarBz2, &archive, "", "", SortMode::Name, false).unwrap();
        assert_eq!(root.entries[0].name, "bz");
        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive,
            kind: ArchiveKind::TarBz2,
            selections: Vec::new(),
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join("bz/note.txt")).unwrap(),
            "bzz"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_file_gz_is_browsable_and_extracts() {
        let dir = temp_dir("gz");
        let gz = dir.join("notes.txt.gz");
        make_gz(&gz, b"hello gz world");
        assert_eq!(ArchiveKind::from_path(&gz), Some(ArchiveKind::Gz));
        let root = list_dir(ArchiveKind::Gz, &gz, "", "", SortMode::Name, false).unwrap();
        assert_eq!(root.entries.len(), 1);
        assert_eq!(root.entries[0].name, "notes.txt");
        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: gz,
            kind: ArchiveKind::Gz,
            selections: Vec::new(),
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join("notes.txt")).unwrap(),
            "hello gz world"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sevenz_listing_and_extraction() {
        let dir = temp_dir("7z");
        let source = dir.join("only.txt");
        std::fs::write(&source, b"seven").unwrap();
        let archive_path = dir.join("bundle.7z");
        sevenz_rust2::compress_to_path(&source, &archive_path).unwrap();
        assert_eq!(
            ArchiveKind::from_path(&archive_path),
            Some(ArchiveKind::SevenZ)
        );
        let root = list_dir(
            ArchiveKind::SevenZ,
            &archive_path,
            "",
            "",
            SortMode::Name,
            false,
        )
        .unwrap();
        assert!(root.entries.iter().any(|e| e.name == "only.txt"));
        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: archive_path,
            kind: ArchiveKind::SevenZ,
            selections: Vec::new(),
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join("only.txt")).unwrap(),
            "seven"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn iso_listing_and_extraction() {
        let dir = temp_dir("iso");
        let source = dir.join("src");
        std::fs::create_dir_all(source.join("docs")).unwrap();
        std::fs::write(source.join("readme.txt"), b"iso file").unwrap();
        std::fs::write(source.join("docs").join("deep.txt"), b"deep").unwrap();
        let iso_path = dir.join("test.iso");
        libmkiso::write_iso9660(&source, &iso_path).unwrap();
        assert_eq!(ArchiveKind::from_path(&iso_path), Some(ArchiveKind::Iso));

        let root = list_dir(ArchiveKind::Iso, &iso_path, "", "", SortMode::Name, false).unwrap();
        let docs = root
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case("docs"))
            .expect("docs dir")
            .clone();
        assert!(docs.is_dir);
        let readme = root
            .entries
            .iter()
            .find(|e| e.name.eq_ignore_ascii_case("readme.txt"))
            .expect("readme.txt")
            .clone();
        assert_eq!(readme.size, 8);

        let sub = list_dir(
            ArchiveKind::Iso,
            &iso_path,
            &docs.inner,
            "",
            SortMode::Name,
            false,
        )
        .unwrap();
        assert!(sub
            .entries
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case("deep.txt")));

        let dest = dir.join("out");
        let summary = run_extract(ExtractRequest {
            archive: iso_path,
            kind: ArchiveKind::Iso,
            selections: vec![readme.inner.clone()],
            dest: dest.clone(),
            overwrite: false,
        });
        assert_eq!(summary.extracted, 1);
        assert_eq!(
            std::fs::read_to_string(dest.join(&readme.inner)).unwrap(),
            "iso file"
        );
        assert!(!dest.join(&docs.inner).join("deep.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn suffix_detection() {
        let cases = [
            ("x.ZIP", ArchiveKind::Zip),
            ("x.tar.GZ", ArchiveKind::TarGz),
            ("x.tgz", ArchiveKind::TarGz),
            ("x.tar.bz2", ArchiveKind::TarBz2),
            ("x.tbz2", ArchiveKind::TarBz2),
            ("x.tar.xz", ArchiveKind::TarXz),
            ("x.txz", ArchiveKind::TarXz),
            ("x.tar.zst", ArchiveKind::TarZst),
            ("x.tar", ArchiveKind::Tar),
            ("x.7z", ArchiveKind::SevenZ),
            ("x.iso", ArchiveKind::Iso),
            ("x.gz", ArchiveKind::Gz),
            ("x.bz2", ArchiveKind::Bz2),
            ("x.xz", ArchiveKind::Xz),
            ("x.zst", ArchiveKind::Zst),
        ];
        for (name, kind) in cases {
            assert_eq!(
                ArchiveKind::from_path(Path::new(name)),
                Some(kind),
                "{name}"
            );
        }
        assert_eq!(ArchiveKind::from_path(Path::new("x.rar")), None);
        assert_eq!(strip_archive_suffix("a.tar.gz"), "a");
        assert_eq!(strip_archive_suffix("b.zip"), "b");
        assert_eq!(strip_archive_suffix("c.tar.bz2"), "c");
    }

    #[test]
    fn safe_relative_blocks_traversal() {
        assert_eq!(
            safe_relative(Path::new("a/b.txt")),
            Some(PathBuf::from("a/b.txt"))
        );
        assert_eq!(safe_relative(Path::new("../a.txt")), None);
        assert_eq!(safe_relative(Path::new("a/../../b.txt")), None);
        assert_eq!(safe_relative(Path::new("/etc/passwd")), None);
        assert_eq!(safe_relative(Path::new("")), None);
    }
}
