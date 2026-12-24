use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub children: Option<Vec<FileEntry>>,
}

/// Sanitize IO errors to avoid leaking file system paths or OS error details.
pub(super) fn sanitize_io_error(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "File not found".to_string(),
        std::io::ErrorKind::PermissionDenied => "Permission denied".to_string(),
        std::io::ErrorKind::AlreadyExists => "File already exists".to_string(),
        _ => "Operation failed".to_string(),
    }
}

/// File extensions Moraya opens as editable documents — markdown plus Typst
/// (`.typ`). Keep in sync with `file-service.ts`'s MARKDOWN_/TYPST_EXTENSIONS.
const DOCUMENT_EXTENSIONS: &[&str] = &[".md", ".markdown", ".mdown", ".mkd", ".typ"];

/// True when the file name is one of the editable document flavors.
pub(super) fn is_document_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    DOCUMENT_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

/// Strip the `\\?\` extended-length path prefix that Windows' `canonicalize` adds.
/// On non-Windows platforms this is a no-op.
pub(super) fn strip_unc_prefix(p: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let s = p.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    p
}

/// Validate that a path is safe to access:
/// 1. Canonicalize the path (resolve `..` and symlinks) — prevents path traversal attacks
/// 2. Ensure the resolved path is within an allowed root:
///    - User's home directory (all platforms)
///    - /Volumes/* on macOS (external drives, e.g. USB / HDD mounted by the OS)
///    - /media/* or /mnt/* on Linux (external drive mount points)
///    - Any drive letter other than C:\ on Windows is permitted (non-system volumes)
pub(crate) fn validate_path(path: &str) -> Result<PathBuf, String> {
    let canonical = std::fs::canonicalize(path)
        .or_else(|_| {
            // File/directory may not exist yet (write scenario).
            // Walk up ancestor directories until we find one that exists,
            // then reconstruct the canonical path with the remaining suffix.
            let p = Path::new(path);
            let mut ancestor = p.parent();
            let mut suffix_parts: Vec<&std::ffi::OsStr> = Vec::new();

            // Collect the filename itself
            if let Some(fname) = p.file_name() {
                suffix_parts.push(fname);
            }

            // Walk up until we find an existing ancestor
            while let Some(dir) = ancestor {
                if dir.exists() {
                    let canonical_ancestor =
                        std::fs::canonicalize(dir).map_err(|_| "Invalid path".to_string())?;
                    // Reconstruct path by appending suffix parts in reverse order
                    let mut result = canonical_ancestor;
                    for part in suffix_parts.iter().rev() {
                        result = result.join(part);
                    }
                    return Ok(result);
                }
                // Push this directory's name and continue upward
                if let Some(name) = dir.file_name() {
                    suffix_parts.push(name);
                }
                ancestor = dir.parent();
            }

            Err("Invalid path".to_string())
        })
        .map_err(|e: String| e)?;

    // On Windows, canonicalize returns \\?\C:\... but home_dir returns C:\...
    let canonical = strip_unc_prefix(canonical);

    let home = dirs::home_dir().ok_or_else(|| "Cannot determine home directory".to_string())?;

    // Always allow paths within the user's home directory
    if canonical.starts_with(&home) {
        return Ok(canonical);
    }

    // macOS: allow external drives mounted under /Volumes/
    // (e.g. /Volumes/MyUSB/notes.md — user selected via native file dialog)
    #[cfg(target_os = "macos")]
    if canonical.starts_with("/Volumes/") {
        return Ok(canonical);
    }

    // Linux: allow external drives mounted under /media/ or /mnt/
    #[cfg(target_os = "linux")]
    if canonical.starts_with("/media/") || canonical.starts_with("/mnt/") {
        return Ok(canonical);
    }

    // Windows: allow non-system drive letters (D:\, E:\, F:\, ...)
    // C:\ is the system drive; other letters are typically data / external drives.
    #[cfg(target_os = "windows")]
    {
        let s = canonical.to_string_lossy();
        if s.len() >= 3 {
            let drive = s.chars().next().unwrap_or('C').to_ascii_uppercase();
            if drive != 'C' && s.chars().nth(1) == Some(':') {
                return Ok(canonical);
            }
        }
    }

    Err("Access denied: path outside allowed directory".to_string())
}

#[tauri::command]
pub fn read_file(path: String) -> Result<String, String> {
    let safe_path = validate_path(&path)?;
    fs::read_to_string(&safe_path).map_err(sanitize_io_error)
}

/// Read a binary file and return its contents as a byte array.
/// Tauri serializes Vec<u8> as a JSON number array, so the frontend receives
/// a number[] that can be passed directly to `new Uint8Array(result)`.
/// Used by renderer plugins (e.g. morcad) that need to read binary formats such as DWG.
#[tauri::command]
pub fn read_file_binary(path: String) -> Result<Vec<u8>, String> {
    let safe_path = validate_path(&path)?;
    fs::read(&safe_path).map_err(sanitize_io_error)
}

/// Return an embedded legal document (privacy policy / terms of service).
/// Files are included at compile time so no runtime path resolution is needed.
/// They are AUTO-GENERATED copies of the legal master in moraya-site
/// (src/content/legal/, synced by its scripts/sync-legal.mjs) — do not edit
/// them here.
#[tauri::command]
pub fn read_resource_file(name: String) -> Result<String, String> {
    match name.as_str() {
        "privacy-policy.md" => Ok(include_str!("../../resources/privacy-policy.md").to_string()),
        "privacy-policy.zh-CN.md" => {
            Ok(include_str!("../../resources/privacy-policy.zh-CN.md").to_string())
        }
        "terms-of-service.md" => {
            Ok(include_str!("../../resources/terms-of-service.md").to_string())
        }
        "terms-of-service.zh-CN.md" => {
            Ok(include_str!("../../resources/terms-of-service.zh-CN.md").to_string())
        }
        _ => Err("Unknown resource".to_string()),
    }
}

#[tauri::command]
pub fn write_file(path: String, content: String) -> Result<(), String> {
    let safe_path = validate_path(&path)?;
    if let Some(parent) = safe_path.parent() {
        fs::create_dir_all(parent).map_err(sanitize_io_error)?;
    }
    fs::write(&safe_path, content).map_err(sanitize_io_error)
}

/// Write binary data (base64-encoded) to a file.
/// Used for exporting PDF, PNG, and other binary formats.
#[tauri::command]
pub fn write_file_binary(path: String, base64_data: String) -> Result<(), String> {
    use std::io::Write;

    let safe_path = validate_path(&path)?;
    if let Some(parent) = safe_path.parent() {
        fs::create_dir_all(parent).map_err(sanitize_io_error)?;
    }

    // Strip optional data URL prefix (e.g. "data:image/png;base64,")
    let raw = if let Some(pos) = base64_data.find(",") {
        &base64_data[pos + 1..]
    } else {
        &base64_data
    };

    let bytes = base64_decode(raw).map_err(|_| "Failed to decode data".to_string())?;

    let mut file = fs::File::create(&safe_path).map_err(sanitize_io_error)?;
    file.write_all(&bytes).map_err(sanitize_io_error)
}

/// Write raw binary bytes to a file via the IPC raw-body path.
///
/// Frontend calls `invoke('write_file_bytes', uint8Array, { headers: { 'X-File-Path': path } })`.
/// The body arrives as `InvokeBody::Raw(Vec<u8>)` with no JSON or base64
/// transcoding, which is the fast path for large exports (PDF, PNG).
#[tauri::command]
pub fn write_file_bytes(request: tauri::ipc::Request<'_>) -> Result<(), String> {
    use std::io::Write;

    let path = request
        .headers()
        .get("X-File-Path")
        .and_then(|h| h.to_str().ok())
        .ok_or_else(|| "Missing X-File-Path header".to_string())?
        .to_string();

    let bytes: &[u8] = match request.body() {
        tauri::ipc::InvokeBody::Raw(b) => b.as_slice(),
        _ => return Err("Expected raw bytes body".to_string()),
    };

    let safe_path = validate_path(&path)?;
    if let Some(parent) = safe_path.parent() {
        fs::create_dir_all(parent).map_err(sanitize_io_error)?;
    }

    let mut file = fs::File::create(&safe_path).map_err(sanitize_io_error)?;
    file.write_all(bytes).map_err(sanitize_io_error)
}

/// Simple base64 decoder (no external dependency needed).
fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let input = input.as_bytes();
    let mut buf: Vec<u8> = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;

    for &b in input {
        if b == b'\n' || b == b'\r' || b == b' ' {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = TABLE
            .iter()
            .position(|&c| c == b)
            .ok_or_else(|| "Invalid data".to_string())?
            as u32;
        acc = (acc << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }

    Ok(buf)
}

/// Create a new empty Markdown file in the given directory.
/// Automatically appends `.md` if not already present.
#[tauri::command]
pub fn create_markdown_file(dir_path: String, file_name: String) -> Result<String, String> {
    let safe_dir = validate_path(&dir_path)?;
    if !safe_dir.is_dir() {
        return Err("Not a directory".to_string());
    }

    let name = if file_name.ends_with(".md") || file_name.ends_with(".markdown") {
        file_name
    } else {
        format!("{}.md", file_name)
    };

    let file_path = safe_dir.join(&name);
    // Validate the resulting path is also safe
    let safe_file = validate_path(file_path.to_str().unwrap_or(""))?;

    if safe_file.exists() {
        return Err("File already exists".to_string());
    }

    fs::write(&safe_file, "").map_err(sanitize_io_error)?;
    Ok(safe_file.to_string_lossy().to_string())
}

/// Create a new directory (including intermediate directories).
#[tauri::command]
pub fn create_dir(path: String) -> Result<(), String> {
    let safe_path = validate_path(&path)?;
    if safe_path.exists() {
        return Err("File already exists".to_string());
    }
    fs::create_dir_all(&safe_path).map_err(sanitize_io_error)
}

/// Rename a file or directory.
#[tauri::command]
pub fn rename_file(old_path: String, new_path: String) -> Result<(), String> {
    let safe_old = validate_path(&old_path)?;
    let safe_new = validate_path(&new_path)?;

    if !safe_old.exists() {
        return Err("File not found".to_string());
    }
    if safe_new.exists() {
        return Err("File already exists".to_string());
    }

    fs::rename(&safe_old, &safe_new).map_err(sanitize_io_error)
}

/// Delete a file or directory (recursive for directories).
#[tauri::command]
pub fn delete_file(path: String) -> Result<(), String> {
    let safe_path = validate_path(&path)?;

    if !safe_path.exists() {
        return Err("File not found".to_string());
    }

    if safe_path.is_dir() {
        fs::remove_dir_all(&safe_path).map_err(sanitize_io_error)
    } else {
        fs::remove_file(&safe_path).map_err(sanitize_io_error)
    }
}

#[derive(Serialize)]
pub struct FilePreview {
    pub path: String,
    pub name: String,
    pub preview: String,
    pub modified: f64, // seconds since UNIX epoch
}

/// Batch-read file previews: first line of content (stripped of Markdown markers) + modification time.
#[tauri::command]
pub fn read_file_previews(
    paths: Vec<String>,
    max_chars: Option<usize>,
) -> Result<Vec<FilePreview>, String> {
    previews(paths, max_chars, validate_path)
}

pub(super) fn previews(paths: Vec<String>, max_chars: Option<usize>, check: impl Fn(&str) -> Result<PathBuf, String>) -> Result<Vec<FilePreview>, String> {
    let limit = max_chars.unwrap_or(100);
    let mut previews = Vec::with_capacity(paths.len());

    for p in paths {
        let safe_path = match check(&p) {
            Ok(sp) => sp,
            Err(_) => continue,
        };
        if !safe_path.is_file() {
            continue;
        }

        let name = safe_path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();

        let modified = safe_path
            .metadata()
            .and_then(|m| m.modified())
            .map(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64()
            })
            .unwrap_or(0.0);

        // Read preview: extract title from frontmatter, or first content line
        let preview = match fs::read_to_string(&safe_path) {
            Ok(content) => {
                // Strip BOM if present
                let content = content.strip_prefix('\u{FEFF}').unwrap_or(&content);
                let mut result = String::new();

                // Strategy: scan first 30 lines for a title: field
                let mut found_title = false;
                let mut first_content = String::new();
                let mut in_frontmatter = false;

                for (i, line) in content.lines().enumerate() {
                    if i >= 30 { break; }
                    let trimmed = line.trim();

                    // Detect frontmatter boundaries
                    if i == 0 && trimmed.starts_with("---") {
                        in_frontmatter = true;
                        continue;
                    }
                    if in_frontmatter && trimmed.starts_with("---") {
                        in_frontmatter = false;
                        continue;
                    }

                    // Look for title: in frontmatter
                    if in_frontmatter && !found_title {
                        if let Some(val) = trimmed.strip_prefix("title:") {
                            let val = val.trim().trim_matches('"').trim_matches('\'');
                            if !val.is_empty() {
                                found_title = true;
                                result = val.to_string();
                            }
                        }
                        continue;
                    }

                    // After frontmatter or no frontmatter: grab first non-empty content line
                    if !in_frontmatter && first_content.is_empty() && !trimmed.is_empty() {
                        first_content = trimmed
                            .trim_start_matches('#')
                            .trim_start_matches('>')
                            .trim_start_matches('-')
                            .trim_start_matches('*')
                            .trim()
                            .to_string();
                    }

                    // If we have both, stop early
                    if found_title && !first_content.is_empty() { break; }
                }

                // Prefer frontmatter title, fall back to first content line
                if result.is_empty() {
                    result = first_content;
                }

                if result.chars().count() > limit {
                    let truncated: String = result.chars().take(limit).collect();
                    format!("{}...", truncated)
                } else {
                    result
                }
            }
            Err(_) => String::new(),
        };

        previews.push(FilePreview {
            path: safe_path.to_string_lossy().to_string(),
            name,
            preview,
            modified,
        });
    }

    Ok(previews)
}

/// Maximum directory recursion depth
const MAX_DIR_DEPTH: u32 = 10;

#[tauri::command]
pub async fn read_dir_recursive(path: String, depth: Option<u32>, all_files: Option<bool>) -> Result<Vec<FileEntry>, String> {
    let safe_path = validate_path(&path)?;
    scan_tree(safe_path, depth, all_files.unwrap_or(false)).await
}

pub(super) async fn scan_tree(safe_path: PathBuf, depth: Option<u32>, show_all: bool) -> Result<Vec<FileEntry>, String> {
    let max_depth = depth.unwrap_or(3).min(MAX_DIR_DEPTH);
    // Recursive directory walks (large KB trees) do blocking fs I/O; run off the
    // main thread so scanning a folder on launch never freezes the UI.
    let path_str = safe_path.to_str().unwrap_or("").to_string();
    tokio::task::spawn_blocking(move || read_dir_inner(&path_str, 0, max_depth, show_all))
        .await
        .map_err(|_| "Failed to read directory".to_string())?
}

pub(super) fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Includes junctions as well as symbolic links.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn read_dir_inner(
    path: &str,
    current_depth: u32,
    max_depth: u32,
    show_all: bool,
) -> Result<Vec<FileEntry>, String> {
    let entries = fs::read_dir(path).map_err(sanitize_io_error)?;

    let mut result: Vec<FileEntry> = Vec::new();

    for entry in entries {
        let entry = entry.map_err(sanitize_io_error)?;
        let file_name = entry.file_name().to_string_lossy().to_string();

        // Skip hidden files and common ignored directories
        if file_name.starts_with('.') || file_name == "node_modules" || file_name == "target" {
            continue;
        }

        let file_path = entry.path();

        // Skip symlinks to prevent following links outside allowed directories
        if file_path
            .symlink_metadata()
            .map(|m| is_link(&m))
            .unwrap_or(true)
        {
            continue;
        }

        let is_dir = file_path.is_dir();

        let children = if is_dir && current_depth < max_depth {
            Some(read_dir_inner(
                file_path.to_str().unwrap_or(""),
                current_depth + 1,
                max_depth,
                show_all,
            )?)
        } else if is_dir {
            Some(Vec::new())
        } else {
            None
        };

        // When show_all is false, only show editable documents and directories.
        // Both document flavors count: markdown and Typst (`.typ`).
        if show_all || is_dir || is_document_file(&file_name) {
            result.push(FileEntry {
                name: file_name,
                path: file_path.to_string_lossy().to_string(),
                is_dir,
                children,
            });
        }
    }

    // Sort: directories first, then files, both alphabetically descending
    result.sort_by(|a, b| {
        if a.is_dir == b.is_dir {
            b.name.to_lowercase().cmp(&a.name.to_lowercase())
        } else if a.is_dir {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        }
    });

    Ok(result)
}

/// List immediate hidden (dot-prefixed) directory children of `path`, one level deep,
/// no recursion into them. Unlike `read_dir_recursive`, this does NOT skip dotfiles —
/// it exists specifically to surface hidden dirs (e.g. AI tool memory dirs under the
/// home directory) that `read_dir_recursive` intentionally hides from KB file browsing.
#[tauri::command]
pub async fn list_hidden_dirs(path: String) -> Result<Vec<FileEntry>, String> {
    let safe_path = validate_path(&path)?;
    let path_str = safe_path.to_str().unwrap_or("").to_string();
    tokio::task::spawn_blocking(move || list_hidden_dirs_inner(&path_str))
        .await
        .map_err(|_| "Failed to read directory".to_string())?
}

fn list_hidden_dirs_inner(path: &str) -> Result<Vec<FileEntry>, String> {
    let entries = fs::read_dir(path).map_err(sanitize_io_error)?;
    let mut result: Vec<FileEntry> = Vec::new();

    for entry in entries {
        let entry = entry.map_err(sanitize_io_error)?;
        let file_name = entry.file_name().to_string_lossy().to_string();

        if !file_name.starts_with('.') {
            continue;
        }

        let file_path = entry.path();

        // Skip symlinks (avoid following links outside allowed directories).
        if file_path
            .symlink_metadata()
            .map(|m| m.is_symlink())
            .unwrap_or(false)
        {
            continue;
        }

        if !file_path.is_dir() {
            continue;
        }

        result.push(FileEntry {
            name: file_name,
            path: file_path.to_string_lossy().to_string(),
            is_dir: true,
            children: None,
        });
    }

    result.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    Ok(result)
}

/// Recursively copy directory contents from `src` into `dst`, skipping symlinks.
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(sanitize_io_error)?;
    let entries = fs::read_dir(src).map_err(sanitize_io_error)?;
    for entry in entries {
        let entry = entry.map_err(sanitize_io_error)?;
        let meta = entry.metadata().map_err(sanitize_io_error)?;
        if meta.is_symlink() {
            continue; // skip symlinks per security policy
        }
        let dst_path = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&entry.path(), &dst_path)?;
        } else {
            fs::copy(entry.path(), &dst_path).map_err(sanitize_io_error)?;
        }
    }
    Ok(())
}

/// Migrate voice profile sample files from one directory to another.
/// Called when the user changes the Voice Profile Sync Directory in settings.
/// Both directories must reside within an allowed path (home dir or external mount).
#[tauri::command]
pub fn migrate_voice_profiles_dir(old_dir: String, new_dir: String) -> Result<(), String> {
    let old_path = validate_path(&old_dir)?;
    let new_path = validate_path(&new_dir)?;

    if !old_path.exists() {
        // Nothing to migrate; just ensure the new directory exists.
        fs::create_dir_all(&new_path).map_err(sanitize_io_error)?;
        return Ok(());
    }

    copy_dir_recursive(&old_path, &new_path)
}

/// Batch-check file modification times for external change detection.
/// Returns a list of (path, mtime_secs) pairs. Skips files that don't exist or fail validation.
#[tauri::command]
pub fn get_files_mtime(paths: Vec<String>) -> Result<Vec<(String, f64)>, String> {
    mtimes(paths, validate_path)
}

pub(super) fn mtimes(paths: Vec<String>, check: impl Fn(&str) -> Result<PathBuf, String>) -> Result<Vec<(String, f64)>, String> {
    let mut results = Vec::with_capacity(paths.len());
    for path_str in paths {
        let safe_path = match check(&path_str) {
            Ok(sp) => sp,
            Err(_) => continue,
        };
        if let Ok(meta) = fs::metadata(&safe_path) {
            if let Ok(mtime) = meta.modified() {
                let secs = mtime
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64();
                results.push((path_str, secs));
            }
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_both_document_flavors() {
        assert!(is_document_file("notes.md"));
        assert!(is_document_file("notes.markdown"));
        assert!(is_document_file("paper.typ"));
        // Case-insensitive, as the sidebar receives raw OS file names.
        assert!(is_document_file("PAPER.TYP"));
    }

    #[test]
    fn rejects_non_document_files() {
        assert!(!is_document_file("photo.png"));
        assert!(!is_document_file("archive.zip"));
        assert!(!is_document_file("typ"));
        assert!(!is_document_file("notes.md.bak"));
    }
}
