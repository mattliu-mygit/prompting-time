//! The files of a plugin's page, which PT serves to the page's sandboxed frame. A page reads only
//! the files in the folder that holds its manifest's `page.entry`, such as `page/dist/` for
//! `page/dist/index.html`. A page may also ask PT to open an image or PDF in its plugin's state
//! folder in the Mac's default app for it, such as Preview.

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use super::{PluginError, PluginHost, user};

/// The largest page file PT serves, read whole into memory for each request, and the largest file
/// to open that a cloud instance sends the Mac. A page's scripts and fonts are a few MiB at most;
/// raise this for a page that ships something larger, such as WASM.
pub const PAGE_FILE_LIMIT: u64 = 64 * 1024 * 1024;

/// Why PT does not serve a page file.
#[derive(Debug, Eq, PartialEq, thiserror::Error)]
pub enum PageFileError {
    #[error("no plugin named {0} is installed")]
    UnknownPlugin(String),
    /// The path leaves the page's folder: through `..`, or a symlink that points outside it.
    #[error("{0} is outside the plugin's page folder")]
    Outside(String),
    #[error("the plugin's page has no file {0}")]
    NotFound(String),
    #[error("{0} is larger than the {limit} MiB Prompting Time serves", limit = PAGE_FILE_LIMIT / 1024 / 1024)]
    TooLarge(String),
}

/// The kinds of file a page may open, by the extension of the file a path resolves to: images and
/// PDFs, which open in a viewer such as Preview. Opening any other file could run it, as a .command
/// file runs in Terminal and an .app starts. SVG is left out because its default app is often a
/// browser, which runs an SVG's scripts.
const OPENABLE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "webp", "avif", "heic", "tif", "tiff", "bmp", "pdf",
];

/// Whether `path`'s extension is one of OPENABLE_EXTENSIONS. The Mac checks the name of a cloud
/// plugin's file too before it saves a copy to open, as the cloud instance could send any name.
pub fn is_openable(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            OPENABLE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
        })
}

impl PluginHost {
    /// The file at `path`, resolved, when the plugin's page may open it: see `openable_file`.
    pub fn file_to_open(&self, plugin: &str, path: &str) -> Result<PathBuf, PluginError> {
        let (title, state_dir, folders) = {
            let plugins = self.inner.plugins();
            let entry = plugins
                .get(plugin)
                .ok_or_else(|| PluginError::UnknownPlugin(plugin.to_owned()))?;
            let manifest = &entry.installed.manifest;
            (
                manifest.title.clone(),
                entry.state_dir.clone(),
                manifest.page.open_files.clone(),
            )
        };
        openable_file(&title, &state_dir, &folders, Path::new(path))
            .map_err(PluginError::InvalidRequest)
    }

    /// The file `file_to_open` resolves `path` to, and its bytes, for a copy sent to the Mac: read
    /// only when it's the plugin's own regular file (`user::open_own`), so a link or pipe it swaps
    /// in after the check reads nothing of the server's and holds nothing up, and of at most
    /// PAGE_FILE_LIMIT bytes, which the Mac's connection takes in one reply.
    pub fn read_file_to_open(
        &self,
        plugin: &str,
        path: &str,
    ) -> Result<(PathBuf, Vec<u8>), PluginError> {
        let file = self.file_to_open(plugin, path)?;
        let uid = self.inner.installed(plugin)?.uid;
        let io_error = |source| PluginError::Io {
            context: format!("could not read {}", file.display()),
            source,
        };
        let opened = user::open_own(&file, uid).map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => PluginError::InvalidRequest(format!(
                "{} isn't the plugin's own file, so Prompting Time did not read it.",
                file.display()
            )),
            _ => io_error(error),
        })?;
        let bytes = read_limited(opened).map_err(io_error)?.ok_or_else(|| {
            PluginError::InvalidRequest(format!(
                "{} is larger than the {} MiB Prompting Time sends to the Mac.",
                file.display(),
                PAGE_FILE_LIMIT / 1024 / 1024
            ))
        })?;
        Ok((file, bytes))
    }

    /// The bytes of the file at `path` in the plugin's page folder. `path` is a decoded URL path,
    /// such as `/assets/index.js` for `<page folder>/assets/index.js`.
    pub fn page_file(&self, plugin: &str, path: &str) -> Result<Vec<u8>, PageFileError> {
        let (folder, uid) = {
            let plugins = self.inner.plugins();
            let installed = &plugins
                .get(plugin)
                .ok_or_else(|| PageFileError::UnknownPlugin(plugin.to_owned()))?
                .installed;
            (
                installed.folder.join(installed.manifest.page.folder()),
                installed.uid,
            )
        };
        let relative = Path::new(path.trim_start_matches('/'));
        if relative.as_os_str().is_empty() {
            return Err(PageFileError::NotFound(path.to_owned()));
        }
        if !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(PageFileError::Outside(path.to_owned()));
        }
        let not_found = |_| PageFileError::NotFound(path.to_owned());
        // A symlink can point anywhere, so the file it resolves to must be in the folder as resolved.
        let folder = folder.canonicalize().map_err(not_found)?;
        let file = folder.join(relative).canonicalize().map_err(not_found)?;
        if !file.starts_with(&folder) {
            return Err(PageFileError::Outside(path.to_owned()));
        }
        // A plugin that owns its folder could swap in a link after the check above. A folder or a
        // pipe is not a page file.
        let opened = user::open_own(&file, uid).map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => PageFileError::Outside(path.to_owned()),
            _ => PageFileError::NotFound(path.to_owned()),
        })?;
        read_limited(opened)
            .map_err(not_found)?
            .ok_or_else(|| PageFileError::TooLarge(path.to_owned()))
    }
}

/// The bytes of `file`, or None when it holds more than PAGE_FILE_LIMIT.
fn read_limited(file: fs::File) -> io::Result<Option<Vec<u8>>> {
    let length = file.metadata()?.len();
    if length > PAGE_FILE_LIMIT {
        return Ok(None);
    }
    // The file may grow after the size check, so the read stops just past the limit.
    let mut bytes = Vec::with_capacity(length as usize);
    file.take(PAGE_FILE_LIMIT + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= PAGE_FILE_LIMIT).then_some(bytes))
}

/// `path` resolved, with every symlink followed, when it is an absolute path to a regular file
/// whose extension is in OPENABLE_EXTENSIONS and which lies inside one of `folders` of the state
/// folder, also resolved; else why not, for the page to show. Both sides are resolved because a
/// symlink in the state folder could point anywhere, and macOS names one folder two ways, such as
/// /var and /private/var.
fn openable_file(
    title: &str,
    state_dir: &Path,
    folders: &[String],
    path: &Path,
) -> Result<PathBuf, String> {
    if folders.is_empty() {
        return Err(format!(
            "{title}'s manifest lists no folder in page.open_files, so Prompting Time opens no file for its page."
        ));
    }
    if !path.is_absolute() {
        return Err(format!(
            "Prompting Time opens a file only by its absolute path, and {} is not one.",
            path.display()
        ));
    }
    let file = path
        .canonicalize()
        .map_err(|_| format!("There is no file at {}.", path.display()))?;
    let inside = folders.iter().any(|folder| {
        state_dir
            .join(folder)
            .canonicalize()
            .is_ok_and(|root| file.starts_with(root))
    });
    if !inside {
        return Err(format!(
            "{} is outside the folders {title}'s manifest lists in page.open_files, so Prompting Time did not open it.",
            path.display()
        ));
    }
    if !is_openable(&file) {
        return Err(format!(
            "Prompting Time opens only images and PDFs ({}), and {} is not one.",
            OPENABLE_EXTENSIONS.join(", "),
            file.display()
        ));
    }
    if !fs::metadata(&file).is_ok_and(|metadata| metadata.is_file()) {
        return Err(format!("{} is not a file.", path.display()));
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, symlink};

    use super::super::install::Installed;
    use super::super::user::tests::{fifo, promptly};
    use super::super::{Manifest, PluginHostConfig, PluginSource};
    use super::*;

    /// A state folder with runs/r1/description/1.png, a PNG outside runs, and the folders a
    /// manifest's page.open_files names: runs.
    fn state() -> (tempfile::TempDir, PathBuf, Vec<String>) {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        fs::create_dir_all(state.join("runs/r1/description")).unwrap();
        fs::write(state.join("runs/r1/description/1.png"), b"png").unwrap();
        fs::write(state.join("config.png"), b"png").unwrap();
        (root, state, vec!["runs".to_owned()])
    }

    fn open(state: &Path, folders: &[String], path: &Path) -> Result<PathBuf, String> {
        openable_file("Fixture", state, folders, path)
    }

    /// A host with one plugin, `fixture`, in `<root>/fixture`, installed as `uid`'s, whose page is
    /// `page/index.html` and whose page may open files in `runs` of its state folder.
    fn host(root: &Path, uid: Option<u32>) -> PluginHost {
        let host = PluginHost::new(PluginHostConfig::new(
            root.join("plugins"),
            root.join("state"),
            root.join("cache"),
        ))
        .unwrap();
        let manifest = serde_json::json!({
            "manifest_version": 1,
            "name": "fixture",
            "title": "Fixture",
            "version": "0.1.0",
            "description": "An invented plugin.",
            "start": ["bin/run"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2, "open_files": ["runs"] },
            "settings": "settings.json",
            "actions": []
        });
        let folder = root.join("fixture");
        host.inner.insert(Installed {
            source: PluginSource::Folder {
                path: folder.clone(),
            },
            folder,
            manifest: Manifest::parse(manifest.to_string().as_bytes()).unwrap(),
            settings_schema: "{}".to_owned(),
            uid,
            unreadable: None,
            grants: Vec::new(),
        });
        host
    }

    #[test]
    fn a_pipe_in_the_page_or_state_folder_is_refused_at_once_and_another_users_file_is_outside() {
        let root = tempfile::tempdir().unwrap();
        let page = root.path().join("fixture/page");
        let runs = root.path().join("state/fixture/runs");
        fs::create_dir_all(&page).unwrap();
        fs::create_dir_all(&runs).unwrap();
        fs::write(page.join("index.html"), "<title>Fixture</title>").unwrap();
        fs::write(runs.join("1.png"), b"png").unwrap();
        fifo(&page.join("pipe.js"));
        fifo(&runs.join("pipe.png"));
        let uid = fs::metadata(root.path()).unwrap().uid();
        let image = runs.join("1.png").display().to_string();

        let own = host(root.path(), Some(uid));
        assert_eq!(
            own.page_file("fixture", "/index.html").unwrap(),
            b"<title>Fixture</title>"
        );
        assert_eq!(own.read_file_to_open("fixture", &image).unwrap().1, b"png");
        let pipe = runs.join("pipe.png").display().to_string();
        let (page_file, to_open) = promptly(move || {
            (
                own.page_file("fixture", "/pipe.js"),
                own.read_file_to_open("fixture", &pipe).map(|_| ()),
            )
        });
        assert_eq!(
            page_file,
            Err(PageFileError::NotFound("/pipe.js".to_owned()))
        );
        assert!(to_open.is_err());

        let other = host(root.path(), Some(uid + 1));
        assert_eq!(
            other.page_file("fixture", "/index.html"),
            Err(PageFileError::Outside("/index.html".to_owned()))
        );
        let error = other.read_file_to_open("fixture", &image).unwrap_err();
        assert!(
            matches!(&error, PluginError::InvalidRequest(message) if message.contains("isn't the plugin's own file")),
            "{error}"
        );
    }

    #[test]
    fn a_file_to_open_past_the_page_file_limit_is_refused_unread() {
        let root = tempfile::tempdir().unwrap();
        let runs = root.path().join("state/fixture/runs");
        fs::create_dir_all(&runs).unwrap();
        let big = runs.join("big.png");
        fs::File::create(&big)
            .unwrap()
            .set_len(PAGE_FILE_LIMIT + 1)
            .unwrap();
        let uid = fs::metadata(root.path()).unwrap().uid();

        let error = host(root.path(), Some(uid))
            .read_file_to_open("fixture", &big.display().to_string())
            .map(drop)
            .unwrap_err();
        assert!(
            matches!(&error, PluginError::InvalidRequest(message) if message.contains("larger than the 64 MiB")),
            "{error}"
        );
    }

    #[test]
    fn a_page_opens_an_image_or_pdf_in_a_declared_folder_resolved() {
        let (_root, state, folders) = state();
        let image = state.join("runs/r1/description/1.png");
        assert_eq!(
            open(&state, &folders, &image).unwrap(),
            image.canonicalize().unwrap()
        );
        // A path through . or .. that stays inside opens, as the file it names.
        let roundabout = state.join("runs/r1/../r1/./description/1.png");
        assert_eq!(
            open(&state, &folders, &roundabout).unwrap(),
            image.canonicalize().unwrap()
        );
        fs::write(state.join("runs/r1/Report.PDF"), b"pdf").unwrap();
        assert!(open(&state, &folders, &state.join("runs/r1/Report.PDF")).is_ok());
        // A symlink inside to a file inside opens.
        symlink(&image, state.join("runs/r1/link.png")).unwrap();
        assert!(open(&state, &folders, &state.join("runs/r1/link.png")).is_ok());
    }

    #[test]
    fn a_page_opens_nothing_outside_its_folders_or_of_another_kind() {
        let (root, state, folders) = state();
        let refused = |path: &Path, reason: &str| {
            let error = open(&state, &folders, path).unwrap_err();
            assert!(error.contains(reason), "{path:?}: {error}");
        };
        let image = state.join("runs/r1/description/1.png");
        // No declared folder, a relative path, and a missing file.
        let error = open(&state, &[], &image).unwrap_err();
        assert!(
            error.contains("lists no folder in page.open_files"),
            "{error}"
        );
        refused(Path::new("runs/r1/description/1.png"), "absolute path");
        refused(&state.join("runs/r1/missing.png"), "There is no file");
        // Outside the declared folders: elsewhere in the state folder, through .., and through a
        // symlink in a declared folder that points out of it.
        refused(&state.join("config.png"), "outside the folders");
        refused(&state.join("runs/../config.png"), "outside the folders");
        let elsewhere = root.path().join("elsewhere.png");
        fs::write(&elsewhere, b"png").unwrap();
        symlink(&elsewhere, state.join("runs/r1/out.png")).unwrap();
        refused(&state.join("runs/r1/out.png"), "outside the folders");
        symlink(root.path(), state.join("runs/up")).unwrap();
        refused(&state.join("runs/up/elsewhere.png"), "outside the folders");
        // A file that could run, a link named like an image to one, an SVG, a file without an
        // extension, and a folder named like an image.
        fs::write(state.join("runs/r1/x.command"), b"#!/bin/sh").unwrap();
        refused(&state.join("runs/r1/x.command"), "only images and PDFs");
        symlink(state.join("runs/r1/x.command"), state.join("runs/r1/x.png")).unwrap();
        refused(&state.join("runs/r1/x.png"), "only images and PDFs");
        fs::write(state.join("runs/r1/a.svg"), b"<svg/>").unwrap();
        refused(&state.join("runs/r1/a.svg"), "only images and PDFs");
        fs::write(state.join("runs/r1/png"), b"png").unwrap();
        refused(&state.join("runs/r1/png"), "only images and PDFs");
        fs::create_dir(state.join("runs/r1/folder.png")).unwrap();
        refused(&state.join("runs/r1/folder.png"), "is not a file");
        // The state folder's own declared folder, when it does not exist, holds nothing.
        let error = open(&state, &["exports".to_owned()], &image).unwrap_err();
        assert!(error.contains("outside the folders"), "{error}");
    }
}
