//! Editor-only capabilities. Only the native picker creates authority. Tokens
//! are kept in memory, never in preferences, recent files or AI tool inputs.
use super::file::{self, is_document_file, sanitize_io_error, validate_path};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::State;
use tauri_plugin_dialog::DialogExt;

const DENIED: &str = "Access denied: path outside allowed directory";

#[derive(Default)]
pub struct Session(Mutex<HashMap<String, Grant>>);
#[derive(Clone)]
struct Grant {
    root: PathBuf,
    folder: bool,
}

#[derive(serde::Serialize)]
pub struct Selection {
    path: String,
    token: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Picker {
    Open,
    Folder,
    Markdown,
    Typst,
}

fn document(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_document_file)
}

fn save_target(path: &Path, ext: &str) -> Result<PathBuf, String> {
    let mut name = path.file_name().ok_or(DENIED)?.to_owned();
    if document(path) {
        if path
            .extension()
            .is_some_and(|v| v.eq_ignore_ascii_case(ext))
        {
            return Ok(path.to_owned());
        }
        name = path.file_stem().ok_or(DENIED)?.to_owned();
    }
    name.push(".");
    name.push(ext);
    let target = path.with_file_name(name);
    // The picker did not ask to overwrite the rewritten name.
    if target.try_exists().map_err(sanitize_io_error)? {
        return Err("File already exists".into());
    }
    Ok(target)
}

fn resolve(path: &Path, creating: bool) -> Result<PathBuf, String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(DENIED.into());
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(),std::path::Prefix::Disk(_)))
        || path.components().any(
            |c| matches!(c, std::path::Component::Normal(n) if n.to_string_lossy().contains(':')),
        )
    {
        return Err(DENIED.into());
    }
    let real = match path.symlink_metadata() {
        Ok(meta) if file::is_link(&meta) => return Err(DENIED.into()),
        Ok(meta) if !meta.is_file() && !meta.is_dir() => return Err(DENIED.into()),
        Ok(_) => path.canonicalize().map_err(sanitize_io_error)?,
        Err(e) if creating && e.kind() == std::io::ErrorKind::NotFound => path
            .parent()
            .ok_or(DENIED)?
            .canonicalize()
            .map_err(sanitize_io_error)?
            .join(path.file_name().ok_or(DENIED)?),
        Err(e) => return Err(sanitize_io_error(e)),
    };
    Ok(file::strip_unc_prefix(real))
}

fn safe_root(p: &Path) -> bool {
    if p.parent().is_none() {
        return false;
    }
    #[cfg(target_os = "macos")]
    if [
        "/system",
        "/library",
        "/applications",
        "/private/var",
        "/private/etc",
        "/usr",
        "/bin",
        "/sbin",
    ]
    .iter()
    .any(|dir| Path::new(&p.to_string_lossy().to_lowercase()).starts_with(dir))
    {
        return false;
    }
    #[cfg(unix)]
    for root in [
        "/etc",
        "/private/etc",
        "/System",
        "/proc",
        "/dev",
        "/sys",
        "/boot",
        "/usr",
        "/bin",
        "/sbin",
        "/root",
        "/private/var",
        "/var",
    ] {
        if p.starts_with(root) {
            return false;
        }
    }
    #[cfg(windows)]
    {
        let first = p
            .iter()
            .nth(2)
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(
            first.as_str(),
            "windows"
                | "program files"
                | "program files (x86)"
                | "programdata"
                | "system volume information"
        ) {
            return false;
        }
    }
    true
}

impl Session {
    fn issue(&self, root: PathBuf, folder: bool) -> Result<String, String> {
        if !safe_root(&root) || root.is_dir() != folder || (!folder && !document(&root)) {
            return Err(DENIED.into());
        }
        let mut random = [0u8; 32];
        getrandom::getrandom(&mut random).map_err(|_| "Operation failed")?;
        let key = hex::encode(random);
        self.0
            .lock()
            .map_err(|_| DENIED)?
            .insert(key.clone(), Grant { root, folder });
        Ok(key)
    }

    fn check(
        &self,
        raw: &str,
        token: Option<&str>,
        folder: bool,
        creating: bool,
    ) -> Result<PathBuf, String> {
        let Some(key) = token else {
            return validate_path(raw);
        };
        let grant = self
            .0
            .lock()
            .map_err(|_| DENIED)?
            .get(key)
            .cloned()
            .ok_or(DENIED)?;
        let path = Path::new(raw);
        let matches = |p: &Path| {
            if grant.folder {
                p.starts_with(&grant.root)
            } else {
                !folder && p == grant.root
            }
        };
        if !matches(path) || (!folder && !document(path)) {
            return Err(DENIED.into());
        }
        let real = resolve(path, creating)?;
        if !matches(&real) || real != path || !safe_root(&real) || real.is_dir() != folder {
            return Err(DENIED.into());
        }
        #[cfg(unix)]
        if !folder {
            use std::os::unix::fs::MetadataExt;
            if real.metadata().is_ok_and(|m| m.nlink() > 1) {
                return Err(DENIED.into());
            }
        }
        Ok(real)
    }
}

#[tauri::command]
pub async fn pick_document(
    window: tauri::WebviewWindow,
    session: State<'_, Session>,
    mode: Picker,
    suggested: Option<String>,
) -> Result<Option<Selection>, String> {
    #[cfg(not(desktop))]
    return Err(DENIED.into());
    #[cfg(desktop)]
    {
        let mut dialog = window.dialog().file().set_parent(&window);
        let folder = matches!(mode, Picker::Folder);
        let selected = match mode {
            Picker::Folder => dialog.blocking_pick_folder(),
            Picker::Open => dialog
                .add_filter(
                    "Markdown / Typst",
                    &["md", "markdown", "mdown", "mkd", "typ"],
                )
                .add_filter("*", &["*"])
                .blocking_pick_file(),
            Picker::Markdown | Picker::Typst => {
                if let Some(path) = suggested.as_deref().map(Path::new) {
                    if let Some(name) = path.file_name() {
                        dialog = dialog.set_file_name(name.to_string_lossy());
                    }
                    if let Some(dir) = path.parent().filter(|d| d.is_absolute()) {
                        dialog = dialog.set_directory(dir);
                    }
                }
                if matches!(mode, Picker::Typst) {
                    dialog.add_filter("Typst", &["typ"])
                } else {
                    dialog.add_filter("Markdown", &["md", "markdown", "mdown", "mkd"])
                }
                .blocking_save_file()
            }
        };
        let Some(selection) = selected else {
            return Ok(None);
        };
        let picked = selection.into_path().map_err(|_| DENIED)?;
        let path = match mode {
            Picker::Markdown => save_target(&picked, "md")?,
            Picker::Typst => save_target(&picked, "typ")?,
            _ => picked,
        };
        let raw = path.to_str().ok_or(DENIED)?;
        if validate_path(raw).is_ok() {
            return Ok(Some(Selection {
                path: raw.into(),
                token: None,
            }));
        }
        let root = resolve(&path, matches!(mode, Picker::Markdown | Picker::Typst))?;
        let path = root.to_str().ok_or(DENIED)?.to_owned();
        Ok(Some(Selection {
            path,
            token: Some(session.issue(root, folder)?),
        }))
    }
}

#[tauri::command]
pub fn document_read(
    session: State<Session>,
    path: String,
    token: String,
) -> Result<String, String> {
    fs::read_to_string(session.check(&path, Some(&token), false, false)?).map_err(sanitize_io_error)
}

#[tauri::command]
pub fn document_write(
    session: State<Session>,
    path: String,
    token: String,
    content: String,
) -> Result<(), String> {
    write_selected(&session, &path, &token, &content)
}

fn write_selected(session: &Session, path: &str, token: &str, content: &str) -> Result<(), String> {
    let target = session.check(path, Some(token), false, true)?;
    let mut options = fs::OpenOptions::new();
    options
        .write(true)
        .create_new(!target.try_exists().map_err(sanitize_io_error)?);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut out = options.open(&target).map_err(sanitize_io_error)?;
    let meta = out.metadata().map_err(sanitize_io_error)?;
    if file::is_link(&meta) || !meta.is_file() || resolve(&target, false)? != target {
        return Err(DENIED.into());
    }
    out.set_len(0).map_err(sanitize_io_error)?;
    out.write_all(content.as_bytes()).map_err(sanitize_io_error)
}

// Transfer just the document, never the folder key, to another editor window.
#[tauri::command]
pub fn document_transfer(
    session: State<Session>,
    path: String,
    token: String,
) -> Result<String, String> {
    let file = session.check(&path, Some(&token), false, false)?;
    session.issue(file, false)
}

#[tauri::command]
pub async fn document_tree(
    session: State<'_, Session>,
    path: String,
    token: String,
    depth: Option<u32>,
) -> Result<Vec<file::FileEntry>, String> {
    let root = session.check(&path, Some(&token), true, false)?;
    file::scan_tree(root, depth, false).await
}

#[tauri::command]
pub fn document_previews(
    session: State<Session>,
    paths: Vec<String>,
    token: String,
) -> Result<Vec<file::FilePreview>, String> {
    file::previews(paths, Some(100), |p| {
        session.check(p, Some(&token), false, false)
    })
}

#[tauri::command]
pub fn document_mtimes(
    session: State<Session>,
    paths: Vec<String>,
    tokens: HashMap<String, String>,
) -> Result<Vec<(String, f64)>, String> {
    file::mtimes(paths, |p| {
        session.check(p, tokens.get(p).map(String::as_str), false, false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let mut id = [0; 12];
            getrandom::getrandom(&mut id).unwrap();
            let path = dirs::home_dir()
                .unwrap()
                .join(format!(".moraya-access-test-{}", hex::encode(id)));
            fs::create_dir(&path).unwrap();
            Self(resolve(&path, false).unwrap())
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn picker_access_does_not_change_generic_file_commands() {
        let mut id = [0; 12];
        getrandom::getrandom(&mut id).unwrap();
        let path = Path::new("/tmp").join(format!("moraya-test-{}", hex::encode(id)));
        fs::create_dir(&path).unwrap();
        let dir = Fixture(resolve(&path, false).unwrap());
        let target = dir.0.join("draft.md");
        let raw = target.to_str().unwrap();
        let session = Session::default();
        let key = session.issue(target.clone(), false).unwrap();
        write_selected(&session, raw, &key, "initial content").unwrap();
        write_selected(&session, raw, &key, "edited").unwrap();
        assert_eq!(
            fs::read_to_string(session.check(raw, Some(&key), false, false).unwrap()).unwrap(),
            "edited"
        );
        assert!(file::read_file(raw.into()).is_err());
        assert!(file::write_file(raw.into(), "other".into()).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "edited");
    }

    #[test]
    fn selected_file_cannot_authorize_siblings_or_listing() {
        let dir = Fixture::new();
        let session = Session::default();
        let path = dir.0.join("paper.typ");
        let key = session.issue(path.clone(), false).unwrap();
        let check = |p: &Path, folder| session.check(p.to_str().unwrap(), Some(&key), folder, true);
        assert_eq!(check(&path, false).unwrap(), path);
        assert!(check(&dir.0.join("next.md"), false).is_err());
        assert!(check(&dir.0, true).is_err());
        assert!(Session::default()
            .check(path.to_str().unwrap(), Some(&key), false, true)
            .is_err());
        assert!(session
            .check(path.to_str().unwrap(), Some("forged"), false, true)
            .is_err());
    }
    #[test]
    fn folder_is_component_scoped_and_transfer_narrows_access() {
        let dir = Fixture::new();
        let root = dir.0.join("notes");
        fs::create_dir_all(root.join("docs")).unwrap();
        let session = Session::default();
        let key = session.issue(root.clone(), true).unwrap();
        let check = |p: &Path| session.check(p.to_str().unwrap(), Some(&key), false, true);
        let doc = root.join("docs/note.md");
        fs::write(&doc, "saved").unwrap();
        assert_eq!(check(&doc).unwrap(), doc);
        assert!(check(&dir.0.join("notes-other/a.md")).is_err());
        assert!(check(&root.join("../private.md")).is_err());
        assert!(check(&root.join("token.json")).is_err());
        let narrow = session.issue(check(&doc).unwrap(), false).unwrap();
        assert!(session
            .check(
                root.join("another.md").to_str().unwrap(),
                Some(&narrow),
                false,
                true
            )
            .is_err());
        assert_eq!(
            file::mtimes(vec![doc.to_str().unwrap().into()], |p| check(Path::new(p)))
                .unwrap()
                .len(),
            1
        );
    }
    #[cfg(unix)]
    #[test]
    fn changed_links_and_dangling_targets_are_rejected() {
        use std::os::unix::fs::symlink;
        let dir = Fixture::new();
        let root = dir.0.join("notes");
        fs::create_dir(&root).unwrap();
        let session = Session::default();
        let key = session.issue(root.clone(), true).unwrap();
        let check = |p: &Path| session.check(p.to_str().unwrap(), Some(&key), false, true);
        symlink(&dir.0, root.join("outside")).unwrap();
        assert!(check(&root.join("outside/new.md")).is_err());
        symlink(dir.0.join("missing"), root.join("new.md")).unwrap();
        assert!(check(&root.join("new.md")).is_err());
        assert!(session.issue(PathBuf::from("/"), true).is_err());
        assert!(session.issue(PathBuf::from("/etc"), true).is_err());
    }
    #[test]
    fn extension_rewrite_cannot_overwrite_unconfirmed_file() {
        let dir = Fixture::new();
        let path = dir.0.join("draft.typ");
        assert_eq!(save_target(&dir.0.join("draft.md"), "typ").unwrap(), path);
        fs::write(&path, "original").unwrap();
        assert!(save_target(&dir.0.join("draft"), "typ").is_err());
        assert_eq!(save_target(&path, "typ").unwrap(), path);
    }
}
