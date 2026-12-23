//! Prompting Time's storage helper. On the cloud instance each plugin runs as a Linux user of its
//! own that reads and writes only its own folders, so a plugin that measures and cleans the disk,
//! such as Trubbish, can't see most of `/data` or remove what other users wrote to `/tmp`. The
//! server runs as root, so it does that work for a plugin the user allowed `machine_storage`
//! (`Need::MachineStorage`), over a Unix socket, and nothing more:
//!
//! - it takes the caller's uid from the kernel (`SO_PEERCRED`), finds the plugin whose user that
//!   is, and checks the grant on every request, so removing access takes effect on the next one;
//! - it works only beneath its roots, the data folder and `/tmp`, resolving each path from the
//!   root's folder with `openat2` and `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS | RESOLVE_NO_XDEV`, so
//!   it never follows a link or crosses a mount, and descends only through folders it opened that
//!   way;
//! - it keeps PT's secrets folder, its database with the database's `-wal`, `-journal`, and `-shm`
//!   files, its sockets, and its own log by device and inode, read again at each request, so a
//!   hard link to one of them, or a folder holding one, is refused too;
//! - `remove` takes an entry `sizes` listed, whose id holds its device and inode, only with the
//!   fingerprint of a request the user confirmed in PT's dialog that names that id, and checks the
//!   device and inode again just before each `unlinkat`, so a path swapped after the check is
//!   refused;
//! - it writes one JSON line per request, allowed or refused, to its log, which only root reads.
//!
//! The protocol is one JSON line per request and one per response (`docs/plugin-contract.md`,
//! Storage helper). Only Linux has `openat2` and plugin users, so the helper runs only there.

use std::path::PathBuf;

/// Where the storage helper listens and what it guards; the server sets it on the cloud instance.
#[derive(Clone, Debug)]
pub struct StorageHelperConfig {
    /// The socket plugins allowed `machine_storage` connect to. Its folder is root's, made before
    /// any plugin starts, so no plugin's user can make it or replace what's in it first.
    pub socket: PathBuf,
    /// The record of what each plugin did, one JSON line per request, root's alone: every allowed
    /// `sizes` and `holders`. Every `remove` the user confirmed, with its result, goes to
    /// `<log stem>.removals.jsonl` beside it, and refused requests to `<log stem>.refused.jsonl`,
    /// so neither a plugin's own requests nor a flood of refused ones can push a removal out.
    pub log: PathBuf,
    /// The folders the helper works beneath, such as `/data` and `/tmp`, never on themselves.
    pub roots: Vec<PathBuf>,
    /// Files and folders it never removes, nor any folder holding one, by device and inode: PT's
    /// secrets folder, its database and the database's `-wal`, `-journal`, and `-shm` files, and
    /// its sockets' folders. The socket's folder and the log are added to them.
    pub protected: Vec<PathBuf>,
}

/// The variable that tells a plugin's commands where the helper's socket is: set only for a plugin
/// the user allowed `machine_storage`, where the helper runs.
pub const SOCKET_VARIABLE: &str = "PROMPTING_TIME_STORAGE_HELPER";

/// What the helper asks the plugin host at each request.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) trait Grants: Send + Sync + 'static {
    /// The plugin whose user is `uid`, when the user allowed it `machine_storage`.
    fn allowed(&self, uid: u32) -> Option<String>;
    /// The text of a request of `plugin`'s the user confirmed, whose SHA-256 is `fingerprint`.
    fn confirmed(&self, plugin: &str, fingerprint: &str) -> Option<String>;
    /// Uses `id` of the confirmed request `fingerprint` up: true the first time, false after, so
    /// a plugin can't replay one confirmed `remove`.
    fn spend(&self, plugin: &str, fingerprint: &str, id: &str) -> bool;
    /// Notes that `plugin` used the helper at `at`, in milliseconds since 1970, for its Access
    /// list, which keeps it in the plugin's record.
    fn used(&self, plugin: &str, at: i64);
}

#[cfg(target_os = "linux")]
pub(crate) use linux::listen;

/// Off Linux, where plugins have no users of their own, there's nothing for the helper to do.
#[cfg(not(target_os = "linux"))]
pub(crate) fn listen(
    _config: &StorageHelperConfig,
    _grants: std::sync::Arc<dyn Grants>,
) -> std::io::Result<()> {
    Err(std::io::Error::other(
        "the storage helper runs only on Linux",
    ))
}

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashSet;
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::{self, File, OpenOptions, Permissions};
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Component, Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{SystemTime, UNIX_EPOCH};

    use rustix::fs::{
        AtFlags, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat, unlinkat,
    };
    use rustix::io::Errno;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    use super::{Grants, StorageHelperConfig};

    /// The longest request line the helper reads: an id is a path in hexadecimal, and a path is at
    /// most 4 KiB.
    const MAX_LINE: usize = 64 * 1024;
    /// Past this, the record moves to `<log>.1`, replacing the one before, so the two hold at most
    /// twice this on the data folder. Only a plugin's allowed `sizes` and `holders` fill it.
    const LOG_LIMIT: u64 = 16 * 1024 * 1024;
    /// The same for the removals, which only a `remove` the user confirmed fills: generous, since
    /// each line is a delete the user confirmed.
    const REMOVALS_LIMIT: u64 = 64 * 1024 * 1024;
    /// The same for the log of refused requests, which any local user can fill.
    const REFUSED_LIMIT: u64 = 4 * 1024 * 1024;
    /// The most characters of a caller's `path`, `id`, or `expect`, or of a refusal's words, a log
    /// line keeps.
    const LOGGED_TEXT: usize = 512;
    /// How many folders deep below an entry the helper walks, holding one descriptor per level:
    /// deeper than any build or cache folder goes, and far below what a 2 MiB thread or the
    /// server's descriptors allow, since anyone who can write /tmp can make a tree as deep as they
    /// like. `sizes` marks an entry deeper than this, and `remove` refuses it (`too_deep`).
    const MAX_DEPTH: usize = 256;
    /// How every path is resolved: beneath the folder it starts from, through no link of any kind,
    /// and onto no other mount.
    const RESOLVE: ResolveFlags = ResolveFlags::BENEATH
        .union(ResolveFlags::NO_SYMLINKS)
        .union(ResolveFlags::NO_MAGICLINKS)
        .union(ResolveFlags::NO_XDEV);
    /// How every folder is opened: to read. `RESOLVE` refuses a link as the last component too, with
    /// `ELOOP`, which `O_NOFOLLOW` would turn into `ENOTDIR` with `O_DIRECTORY`.
    const FOLDER: OFlags = OFlags::RDONLY
        .union(OFlags::DIRECTORY)
        .union(OFlags::CLOEXEC);

    /// One request: `sizes <path or id>`, `holders <id>`, or `remove <id> --expect <fingerprint>`.
    #[derive(Debug, Deserialize)]
    #[serde(tag = "verb", rename_all = "snake_case", deny_unknown_fields)]
    enum Request {
        /// By `path`, or by the `id` of an entry listed before, whose path may not be UTF-8.
        Sizes {
            #[serde(default)]
            path: Option<String>,
            #[serde(default)]
            id: Option<String>,
        },
        Holders {
            id: String,
        },
        Remove {
            id: String,
            expect: String,
        },
    }

    /// Why the helper refused a request: a stable `code` the plugin can act on, and words for the
    /// user.
    #[derive(Debug, PartialEq)]
    pub(super) struct Refusal {
        pub(super) code: &'static str,
        pub(super) message: String,
    }

    fn refuse(code: &'static str, message: impl Into<String>) -> Refusal {
        Refusal {
            code,
            message: message.into(),
        }
    }

    fn protected_refusal() -> Refusal {
        refuse("protected", "Prompting Time keeps this.")
    }

    fn changed() -> Refusal {
        refuse("changed", "It changed since it was listed; list it again.")
    }

    fn too_deep() -> Refusal {
        refuse(
            "too_deep",
            format!(
                "Folders inside it go more than {MAX_DEPTH} deep, further than the helper walks."
            ),
        )
    }

    fn failed(error: impl std::fmt::Display) -> Refusal {
        refuse("failed", error.to_string())
    }

    /// An error resolving or opening a path, as the refusal it means.
    fn resolve_refusal(errno: Errno) -> Refusal {
        match errno {
            Errno::LOOP => refuse(
                "link",
                "A link is on the way to it, and the helper never follows one.",
            ),
            Errno::XDEV => refuse(
                "other_mount",
                "It is on another mount, which the helper never crosses.",
            ),
            Errno::NOENT | Errno::NOTDIR => {
                refuse("gone", "Nothing is there any more; list it again.")
            }
            // openat2 gives EAGAIN when a rename raced the lookup.
            Errno::AGAIN => changed(),
            errno => failed(io::Error::from(errno)),
        }
    }

    /// Starts the helper: makes the socket's folder, root's and traverse-only (0711), in a folder
    /// only this user can write, such as /run, so no other user can make it first, and refuses one
    /// that's a link or another user's; listens on a socket any local user may connect to (0666),
    /// since the helper checks each caller itself; and opens the log, from which it tells `grants`
    /// when each plugin last used it.
    pub(crate) fn listen(config: &StorageHelperConfig, grants: Arc<dyn Grants>) -> io::Result<()> {
        crate::plugins::socket_folder(&config.socket, 0o711)?;
        let _ = fs::remove_file(&config.socket);
        let listener = UnixListener::bind(&config.socket)?;
        fs::set_permissions(&config.socket, Permissions::from_mode(0o666))?;
        let helper = Arc::new(Helper::new(config, grants)?);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&helper)));
            }
        });
        Ok(())
    }

    /// Answers one connection's requests, one line each, until it closes.
    async fn serve(stream: UnixStream, helper: Arc<Helper>) {
        let Ok(caller) = stream.peer_cred() else {
            return;
        };
        let (uid, pid) = (caller.uid(), caller.pid());
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        loop {
            let mut line = Vec::new();
            match (&mut read)
                .take(MAX_LINE as u64)
                .read_until(b'\n', &mut line)
                .await
            {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
            // A line without its newline is the last before the caller closed its side, unless
            // it filled `MAX_LINE`, which cut it off.
            let whole = line.last() == Some(&b'\n');
            let cut = !whole && line.len() >= MAX_LINE;
            let helper = Arc::clone(&helper);
            let reply = tokio::task::spawn_blocking(move || {
                if cut {
                    helper.answer_unreadable(uid, pid)
                } else {
                    helper.answer(uid, pid, &line, &|| {})
                }
            })
            .await
            .unwrap_or_else(|_| reply(Err(failed("the helper failed"))));
            let mut reply = reply.to_string().into_bytes();
            reply.push(b'\n');
            if write.write_all(&reply).await.is_err() || !whole {
                return;
            }
        }
    }

    /// One of the helper's logs: the file it appends to, and how much it holds, which moves to
    /// `<path>.1` once a line would take it past `limit`.
    pub(super) struct Log {
        file: File,
        path: PathBuf,
        rotated: PathBuf,
        size: u64,
        pub(super) limit: u64,
    }

    impl Log {
        fn new(path: &Path, limit: u64) -> io::Result<Self> {
            let file = Self::open(path)?;
            let mut rotated = path.as_os_str().to_owned();
            rotated.push(".1");
            Ok(Self {
                size: file.metadata()?.len(),
                file,
                path: path.to_owned(),
                rotated: rotated.into(),
                limit,
            })
        }

        fn open(path: &Path) -> io::Result<File> {
            OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(path)
        }

        fn write(&mut self, line: &[u8]) -> io::Result<()> {
            if self.size > 0 && self.size + line.len() as u64 > self.limit {
                fs::rename(&self.path, &self.rotated)?;
                self.file = Self::open(&self.path)?;
                self.size = 0;
            }
            self.file.write_all(line)?;
            self.size += line.len() as u64;
            Ok(())
        }
    }

    /// At most `LOGGED_TEXT` characters of `text`, for a log line.
    fn clip(text: &str) -> String {
        match text.char_indices().nth(LOGGED_TEXT) {
            Some((at, _)) => format!("{}…", &text[..at]),
            None => text.to_owned(),
        }
    }

    pub(super) struct Helper {
        roots: Vec<PathBuf>,
        protected: Vec<PathBuf>,
        /// The record of what each plugin did (`StorageHelperConfig::log`).
        pub(super) log: Mutex<Log>,
        /// Every `remove` the user confirmed, with its result, in a file of its own.
        pub(super) removals: Mutex<Log>,
        /// Every refused request but a confirmed `remove`, in a file of its own.
        pub(super) refused: Mutex<Log>,
        grants: Arc<dyn Grants>,
        /// Held by each walk, `sizes` and `remove`, so one at a time holds descriptors, at most
        /// `MAX_DEPTH` of them.
        walks: Mutex<()>,
    }

    /// A folder the helper works beneath, opened for this request.
    struct Root {
        path: PathBuf,
        fd: OwnedFd,
    }

    /// An entry found from a root: the folder holding it, opened from the root, and its name there.
    struct Found {
        path: PathBuf,
        parent: OwnedFd,
        /// None for the root itself.
        name: Option<CString>,
        stat: Stat,
    }

    /// What a walk below a folder found.
    #[derive(Default)]
    struct Tally {
        bytes: u64,
        files: u64,
        /// Each file by device and inode, so a hard link counts once.
        seen: HashSet<(u64, u64)>,
        holds_protected: bool,
        holds_mount: bool,
        /// A folder below lies deeper than `MAX_DEPTH`, which wasn't walked.
        too_deep: bool,
    }

    /// A `sizes` entry's id: its device, inode, and path, which `holders` and `remove` find and
    /// check again. Hexadecimal, so a request file quotes it as it is.
    #[derive(Debug, PartialEq)]
    pub(super) struct Id {
        dev: u64,
        ino: u64,
        path: PathBuf,
    }

    impl Id {
        fn of(path: &Path, stat: &Stat) -> String {
            let hex: String = path
                .as_os_str()
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let (dev, ino) = identity(stat);
            format!("{dev:x}.{ino:x}.{hex}")
        }

        fn parse(id: &str) -> Result<Self, Refusal> {
            let invalid = || refuse("bad_request", "That isn't an id the helper listed.");
            let mut parts = id.splitn(3, '.');
            let (Some(dev), Some(ino), Some(hex)) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(invalid());
            };
            let number = |text: &str| u64::from_str_radix(text, 16).map_err(|_| invalid());
            if hex.len() % 2 != 0 || !hex.is_ascii() {
                return Err(invalid());
            }
            let bytes = (0..hex.len())
                .step_by(2)
                .map(|at| u8::from_str_radix(&hex[at..at + 2], 16))
                .collect::<Result<Vec<u8>, _>>()
                .map_err(|_| invalid())?;
            let parsed = Self {
                dev: number(dev)?,
                ino: number(ino)?,
                path: PathBuf::from(OsStr::from_bytes(&bytes)),
            };
            // Only the one spelling `of` gives: lowercase, no sign or leading zero, a path.
            let spelled = format!("{:x}.{:x}.{hex}", parsed.dev, parsed.ino);
            if bytes.is_empty()
                || spelled != id
                || hex.bytes().any(|byte| byte.is_ascii_uppercase())
            {
                return Err(invalid());
            }
            Ok(parsed)
        }
    }

    /// Whether `text` names `id` as a whole: not inside a longer id, number, or word, so an
    /// empty id, or part of one the user confirmed, names nothing.
    fn names_id(text: &str, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        let word = |byte: u8| byte.is_ascii_alphanumeric();
        text.match_indices(id).any(|(at, _)| {
            let bytes = text.as_bytes();
            let before = at.checked_sub(1).map(|before| bytes[before]);
            let end = at + id.len();
            let after = bytes.get(end).copied();
            let after_next = bytes.get(end + 1).copied();
            !before.is_some_and(|byte| word(byte) || byte == b'.' || byte == b'+')
                && !after.is_some_and(word)
                && !(after == Some(b'.') && after_next.is_some_and(word))
        })
    }

    /// A file's device and inode, which `Stat` holds in types that differ by architecture.
    #[allow(clippy::unnecessary_cast)]
    fn identity(stat: &Stat) -> (u64, u64) {
        (stat.st_dev as u64, stat.st_ino as u64)
    }

    fn is_folder(stat: &Stat) -> bool {
        FileType::from_raw_mode(stat.st_mode) == FileType::Directory
    }

    fn kind(stat: &Stat) -> &'static str {
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => "folder",
            FileType::RegularFile => "file",
            FileType::Symlink => "link",
            _ => "other",
        }
    }

    fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| since.as_millis() as i64)
    }

    /// The reply line for `outcome`.
    fn reply(outcome: Result<Value, Refusal>) -> Value {
        match outcome {
            Ok(Value::Object(mut fields)) => {
                fields.insert("ok".to_owned(), true.into());
                Value::Object(fields)
            }
            Ok(other) => json!({ "ok": true, "result": other }),
            Err(refusal) => {
                json!({ "ok": false, "refused": refusal.code, "message": refusal.message })
            }
        }
    }

    impl Helper {
        pub(super) fn new(
            config: &StorageHelperConfig,
            grants: Arc<dyn Grants>,
        ) -> io::Result<Self> {
            let log = Log::new(&config.log, LOG_LIMIT)?;
            let removals = Log::new(&config.log.with_extension("removals.jsonl"), REMOVALS_LIMIT)?;
            let refused = Log::new(&config.log.with_extension("refused.jsonl"), REFUSED_LIMIT)?;
            let mut protected = config.protected.clone();
            protected.extend([
                log.path.clone(),
                log.rotated.clone(),
                removals.path.clone(),
                removals.rotated.clone(),
                refused.path.clone(),
                refused.rotated.clone(),
                config.socket.parent().unwrap_or(Path::new("/")).to_owned(),
            ]);
            Ok(Self {
                roots: config.roots.clone(),
                protected,
                log: Mutex::new(log),
                removals: Mutex::new(removals),
                refused: Mutex::new(refused),
                grants,
                walks: Mutex::new(()),
            })
        }

        /// The reply to a line too long to read, which ends the connection.
        fn answer_unreadable(&self, uid: u32, pid: Option<i32>) -> Value {
            let plugin = self.grants.allowed(uid);
            let refusal = refuse(
                "bad_request",
                format!("A request is one line of at most {MAX_LINE} bytes."),
            );
            self.log(
                uid,
                pid,
                plugin.as_deref(),
                &Value::Null,
                &Err(&refusal),
                false,
            );
            reply(Err(refusal))
        }

        /// The reply to one request line from `uid`. `before_unlink` runs between `remove`'s checks
        /// and its first `unlinkat`, for tests that swap the path there.
        pub(super) fn answer(
            &self,
            uid: u32,
            pid: Option<i32>,
            line: &[u8],
            before_unlink: &dyn Fn(),
        ) -> Value {
            let request: Result<Request, _> = serde_json::from_slice(line);
            let asked = serde_json::from_slice::<Value>(line).unwrap_or(Value::Null);
            let plugin = self.grants.allowed(uid);
            let mut confirmed = false;
            let outcome = match (&plugin, request) {
                (None, _) => Err(refuse(
                    "no_access",
                    "This plugin isn't allowed to measure or remove files on this machine. \
                     Prompting Time asks when it's installed, and Settings → the plugin → Access \
                     lists what it may do.",
                )),
                (Some(_), Err(error)) => Err(refuse(
                    "bad_request",
                    format!("The request doesn't fit the helper's protocol: {error}"),
                )),
                (Some(plugin), Ok(request)) => {
                    self.run(plugin, request, before_unlink, &mut confirmed)
                }
            };
            self.log(
                uid,
                pid,
                plugin.as_deref(),
                &asked,
                &outcome.as_ref(),
                confirmed,
            );
            if let (Some(plugin), Ok(_)) = (&plugin, &outcome) {
                self.grants.used(plugin, now());
            }
            reply(outcome)
        }

        fn run(
            &self,
            plugin: &str,
            request: Request,
            before_unlink: &dyn Fn(),
            confirmed_remove: &mut bool,
        ) -> Result<Value, Refusal> {
            let _walk =
                matches!(request, Request::Sizes { .. } | Request::Remove { .. }).then(|| {
                    self.walks
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                });
            match request {
                Request::Sizes {
                    path: Some(path),
                    id: None,
                } => self.sizes(self.find(Path::new(&path))?),
                Request::Sizes {
                    path: None,
                    id: Some(id),
                } => self.sizes(self.find_id(&Id::parse(&id)?)?),
                Request::Sizes { .. } => Err(refuse(
                    "bad_request",
                    "sizes takes a path or an id, one of them.",
                )),
                Request::Holders { id } => self.holders(&Id::parse(&id)?),
                Request::Remove { id, expect } => {
                    let parsed = Id::parse(&id)?;
                    let confirmed = self.grants.confirmed(plugin, &expect);
                    if !confirmed.is_some_and(|text| names_id(&text, &id)) {
                        return Err(refuse(
                            "not_confirmed",
                            "The user didn't confirm removing it: remove takes the fingerprint of \
                             a request the user confirmed in Prompting Time, which names its id.",
                        ));
                    }
                    if !self.grants.spend(plugin, &expect, &id) {
                        return Err(refuse(
                            "not_confirmed",
                            "That confirmation was used for this id already: each confirmed id \
                             is removed once, so list it again and ask the user again.",
                        ));
                    }
                    *confirmed_remove = true;
                    self.remove(&parsed, before_unlink)
                }
            }
        }

        /// Writes the request's log line: who asked, what, and how it ended. A `remove` the user
        /// confirmed (`confirmed`) that deleted something goes to the removals file; any other
        /// allowed request, or a confirmed `remove` refused, to the record; any other refusal to
        /// the refused log, so neither can push a removal out. A caller
        /// with no grant, which any local user can be, gets a line of fixed size, without what it
        /// sent but its verb; a plugin's own fields are cut to `LOGGED_TEXT` characters.
        fn log(
            &self,
            uid: u32,
            pid: Option<i32>,
            plugin: Option<&str>,
            asked: &Value,
            outcome: &Result<&Value, &Refusal>,
            confirmed: bool,
        ) {
            let verb = asked
                .get("verb")
                .and_then(Value::as_str)
                .filter(|verb| ["sizes", "holders", "remove"].contains(verb));
            let mut line =
                json!({ "t": now(), "uid": uid, "pid": pid, "plugin": plugin, "verb": verb });
            if plugin.is_some() {
                for field in ["path", "id", "expect"] {
                    line[field] = match asked.get(field) {
                        Some(Value::String(text)) => clip(text).into(),
                        Some(_) => "(not text)".into(),
                        None => Value::Null,
                    };
                }
            }
            match outcome {
                Ok(value) => {
                    line["result"] = "allowed".into();
                    if let Some(removed) = value.get("removed") {
                        line["removed"] = removed.clone();
                    }
                }
                Err(refusal) => {
                    line["result"] = "refused".into();
                    line["refused"] = refusal.code.into();
                    if plugin.is_some() {
                        line["message"] = clip(&refusal.message).into();
                    }
                }
            }
            let mut text = line.to_string().into_bytes();
            text.push(b'\n');
            let log = match (plugin.is_some(), confirmed, outcome.is_ok()) {
                (true, true, true) => &self.removals,
                (true, true, false) | (true, false, true) => &self.log,
                _ => &self.refused,
            };
            let mut log = log.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Err(error) = log.write(&text) {
                eprintln!("prompting-time: the storage helper can't write its log: {error}");
            }
        }

        /// The device and inode of every protected file and folder, and of everything in a
        /// protected folder, read now: a file rewritten since has a new inode.
        fn protected(&self) -> HashSet<(u64, u64)> {
            let mut kept = HashSet::new();
            let mut pending: Vec<PathBuf> = self.protected.clone();
            while let Some(path) = pending.pop() {
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    continue;
                };
                kept.insert((metadata.dev(), metadata.ino()));
                if metadata.is_dir()
                    && let Ok(entries) = fs::read_dir(&path)
                {
                    pending.extend(entries.flatten().map(|entry| entry.path()));
                }
            }
            kept
        }

        /// The refusal of a path that is neither a root nor beneath one, and of `remove` or
        /// `holders` on a root itself; `sizes` lists a root's entries.
        fn outside(&self) -> Refusal {
            let roots: Vec<String> = self
                .roots
                .iter()
                .map(|root| root.display().to_string())
                .collect();
            refuse(
                "outside",
                format!(
                    "The helper works only in {}: it lists them, but never removes them or says what holds them.",
                    roots.join(" and ")
                ),
            )
        }

        /// Finds `path` from the root it's beneath: refused unless it's absolute, beneath a root,
        /// and reached through no link and onto no other mount.
        fn find(&self, path: &Path) -> Result<Found, Refusal> {
            let outside = || self.outside();
            let mut components = path.components();
            if components.next() != Some(Component::RootDir)
                || !components.all(|component| matches!(component, Component::Normal(_)))
            {
                return Err(outside());
            }
            let root_path = self
                .roots
                .iter()
                .filter(|root| path.starts_with(root))
                .max_by_key(|root| root.components().count())
                .ok_or_else(outside)?;
            let root = Root {
                path: root_path.clone(),
                fd: rustix::fs::open(root_path, FOLDER | OFlags::NOFOLLOW, Mode::empty())
                    .map_err(failed)?,
            };
            let relative = path.strip_prefix(&root.path).map_err(|_| outside())?;
            let Some(name) = relative.file_name() else {
                let stat = fstat(&root.fd).map_err(failed)?;
                return Ok(Found {
                    path: root.path,
                    parent: root.fd,
                    name: None,
                    stat,
                });
            };
            let folder = relative
                .parent()
                .filter(|folder| !folder.as_os_str().is_empty());
            let parent = openat2(
                &root.fd,
                folder.unwrap_or(Path::new(".")),
                FOLDER,
                Mode::empty(),
                RESOLVE,
            )
            .map_err(resolve_refusal)?;
            let name = CString::new(name.as_bytes()).map_err(|_| outside())?;
            let stat = statat(&parent, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_err(resolve_refusal)?;
            Ok(Found {
                path: path.to_owned(),
                parent,
                name: Some(name),
                stat,
            })
        }

        /// Finds the entry `id` names, refused unless it's still the same file.
        fn find_id(&self, id: &Id) -> Result<Found, Refusal> {
            let found = self.find(&id.path)?;
            if identity(&found.stat) != (id.dev, id.ino) {
                return Err(changed());
            }
            Ok(found)
        }

        /// `sizes`: each entry in the folder `found`, or the file itself, with what it holds below
        /// it, never following a link or crossing a mount, and each hard link once.
        fn sizes(&self, found: Found) -> Result<Value, Refusal> {
            let protected = self.protected();
            if protected.contains(&identity(&found.stat)) {
                return Err(protected_refusal());
            }
            let found_path = found.path.to_string_lossy().into_owned();
            let mut tally = Tally::default();
            let entries = if is_folder(&found.stat) {
                let folder = match &found.name {
                    Some(name) => openat2(
                        &found.parent,
                        name.as_c_str(),
                        FOLDER,
                        Mode::empty(),
                        RESOLVE,
                    )
                    .map_err(resolve_refusal)?,
                    None => found.parent,
                };
                let mut entries = Vec::new();
                for name in names(&folder).map_err(failed)? {
                    let Ok(stat) = statat(&folder, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                    else {
                        continue;
                    };
                    let path = found.path.join(OsStr::from_bytes(name.to_bytes()));
                    entries.push(self.entry(&folder, &name, &path, &stat, &protected, &mut tally));
                }
                entries
            } else {
                let name = found
                    .name
                    .as_ref()
                    .expect("only a root has no name, and it's a folder");
                vec![self.entry(
                    &found.parent,
                    name,
                    &found.path,
                    &found.stat,
                    &protected,
                    &mut tally,
                )]
            };
            Ok(json!({ "path": found_path, "entries": entries }))
        }

        /// One `sizes` entry, measured below it.
        fn entry(
            &self,
            parent: &OwnedFd,
            name: &CStr,
            path: &Path,
            stat: &Stat,
            protected: &HashSet<(u64, u64)>,
            tally: &mut Tally,
        ) -> Value {
            let mut own = Tally {
                seen: std::mem::take(&mut tally.seen),
                ..Tally::default()
            };
            own.count(stat, protected);
            if is_folder(stat) {
                match openat2(parent, name, FOLDER, Mode::empty(), RESOLVE) {
                    Ok(folder) => {
                        let _ = measure(&folder, protected, &mut own);
                    }
                    Err(Errno::XDEV) => own.holds_mount = true,
                    Err(_) => {}
                }
            }
            tally.seen = std::mem::take(&mut own.seen);
            json!({
                "id": Id::of(path, stat),
                "path": path.to_string_lossy(),
                // A path that isn't UTF-8 shows with U+FFFD in place of its bytes, so two can look
                // alike and neither can be asked for by path; its id holds it exactly.
                "lossy": path.to_str().is_none(),
                "kind": kind(stat),
                "bytes": own.bytes,
                "files": own.files,
                "mtime": stat.st_mtime,
                "dev": identity(stat).0,
                "ino": identity(stat).1,
                "protected": protected.contains(&identity(stat)) || own.holds_protected,
                "other_mount": own.holds_mount,
                "too_deep": own.too_deep,
            })
        }

        /// `holders <id>`: the processes working in the entry or holding a file in it open, by
        /// process ID, user, and name; never their command lines, which can hold secrets. Refused
        /// for a root, which holds PT's database, and for what PT keeps, so a plugin can't learn
        /// what holds the Forge key or the database.
        fn holders(&self, id: &Id) -> Result<Value, Refusal> {
            let found = self.find_id(id)?;
            if found.name.is_none() {
                return Err(self.outside());
            }
            if self.protected().contains(&identity(&found.stat)) {
                return Err(protected_refusal());
            }
            let inside = |link: &Path| link.starts_with(&found.path);
            let mut holders = Vec::new();
            for process in fs::read_dir("/proc").map_err(failed)?.flatten() {
                let Some(pid) = process
                    .file_name()
                    .to_str()
                    .and_then(|pid| pid.parse::<u32>().ok())
                else {
                    continue;
                };
                let folder = process.path();
                let mut how = None;
                if fs::read_link(folder.join("cwd")).is_ok_and(|cwd| inside(&cwd)) {
                    how = Some("cwd");
                } else if let Ok(files) = fs::read_dir(folder.join("fd"))
                    && files
                        .flatten()
                        .any(|file| fs::read_link(file.path()).is_ok_and(|open| inside(&open)))
                {
                    how = Some("file");
                }
                let Some(how) = how else { continue };
                let uid = fs::metadata(&folder).map(|metadata| metadata.uid()).ok();
                let name = fs::read_to_string(folder.join("comm"))
                    .map(|name| name.trim_end().to_owned())
                    .unwrap_or_default();
                holders.push(json!({ "pid": pid, "uid": uid, "name": name, "how": how }));
            }
            Ok(json!({ "holders": holders }))
        }

        /// `remove <id>`: removes the entry and everything below it, refused before removing
        /// anything when it changed since it was listed, is or holds something PT keeps, or holds
        /// another mount; then each `unlinkat` follows a fresh check of what it removes.
        fn remove(&self, id: &Id, before_unlink: &dyn Fn()) -> Result<Value, Refusal> {
            let protected = self.protected();
            let found = self.find_id(id)?;
            let Some(name) = found.name else {
                return Err(self.outside());
            };
            if protected.contains(&identity(&found.stat)) {
                return Err(protected_refusal());
            }
            let mut tally = Tally::default();
            tally.count(&found.stat, &protected);
            let folder = if is_folder(&found.stat) {
                let folder = openat2(
                    &found.parent,
                    name.as_c_str(),
                    FOLDER,
                    Mode::empty(),
                    RESOLVE,
                )
                .map_err(resolve_refusal)?;
                if identity(&fstat(&folder).map_err(failed)?) != (id.dev, id.ino) {
                    return Err(changed());
                }
                measure(&folder, &protected, &mut tally).map_err(failed)?;
                if tally.holds_protected {
                    return Err(refuse("protected", "Prompting Time keeps something in it."));
                }
                if tally.holds_mount {
                    return Err(refuse(
                        "other_mount",
                        "Another mount is inside it, which the helper never crosses.",
                    ));
                }
                if tally.too_deep {
                    return Err(too_deep());
                }
                Some(folder)
            } else {
                None
            };
            before_unlink();
            if let Some(folder) = &folder {
                empty(folder, &protected)?;
            }
            unlink_checked(&found.parent, &name, identity(&found.stat), &protected)?;
            Ok(json!({ "removed": { "bytes": tally.bytes, "files": tally.files } }))
        }
    }

    impl Tally {
        fn count(&mut self, stat: &Stat, protected: &HashSet<(u64, u64)>) {
            let key = identity(stat);
            self.holds_protected |= protected.contains(&key);
            if self.seen.insert(key) {
                self.bytes += u64::try_from(stat.st_blocks).unwrap_or(0) * 512;
                self.files += 1;
            }
        }
    }

    /// The names in `folder`, but `.` and `..`, read before anything in it changes.
    fn names(folder: &OwnedFd) -> io::Result<Vec<CString>> {
        let mut names = Vec::new();
        for entry in Dir::read_from(folder)? {
            let name = entry?.file_name().to_owned();
            if name.as_bytes() != b"." && name.as_bytes() != b".." {
                names.push(name);
            }
        }
        Ok(names)
    }

    /// A folder being walked: its descriptor, its names as read before the walk changed anything,
    /// how far through them the walk is, and, below the walk's top, its name in the folder above
    /// and its device and inode.
    struct Level {
        fd: OwnedFd,
        names: Vec<CString>,
        next: usize,
        own: Option<(CString, (u64, u64))>,
    }

    impl Level {
        fn open(fd: OwnedFd, own: Option<(CString, (u64, u64))>) -> io::Result<Self> {
            Ok(Self {
                names: names(&fd)?,
                fd,
                next: 0,
                own,
            })
        }

        /// The next name to visit, if any is left.
        fn next(&mut self) -> Option<CString> {
            let name = self.names.get(self.next).cloned();
            self.next += 1;
            name
        }
    }

    /// Adds everything below `folder` to `tally`, depth first with a stack of its own, holding at
    /// most `MAX_DEPTH` descriptors; a folder deeper than that sets `tally.too_deep` and is
    /// skipped.
    fn measure(
        folder: &OwnedFd,
        protected: &HashSet<(u64, u64)>,
        tally: &mut Tally,
    ) -> io::Result<()> {
        let top = rustix::io::fcntl_dupfd_cloexec(folder, 0)?;
        let mut stack = vec![Level::open(top, None)?];
        loop {
            let depth = stack.len();
            let Some(level) = stack.last_mut() else {
                break;
            };
            let Some(name) = level.next() else {
                stack.pop();
                continue;
            };
            let Ok(stat) = statat(&level.fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) else {
                continue;
            };
            tally.count(&stat, protected);
            if !is_folder(&stat) {
                continue;
            }
            if depth >= MAX_DEPTH {
                tally.too_deep = true;
                continue;
            }
            match openat2(&level.fd, name.as_c_str(), FOLDER, Mode::empty(), RESOLVE) {
                Ok(inner) => stack.push(Level::open(inner, None)?),
                Err(Errno::XDEV) => tally.holds_mount = true,
                Err(_) => {}
            }
        }
        Ok(())
    }

    /// Removes everything in `folder`, depth first with a stack of its own, each entry through the
    /// folder that holds it and each folder once it's empty, holding at most `MAX_DEPTH`
    /// descriptors.
    fn empty(folder: &OwnedFd, protected: &HashSet<(u64, u64)>) -> Result<(), Refusal> {
        let top = rustix::io::fcntl_dupfd_cloexec(folder, 0).map_err(failed)?;
        let mut stack = vec![Level::open(top, None).map_err(failed)?];
        loop {
            let depth = stack.len();
            let Some(level) = stack.last_mut() else {
                break;
            };
            let Some(name) = level.next() else {
                let done = stack.pop().expect("the loop holds a level");
                if let (Some((name, expected)), Some(above)) = (done.own, stack.last()) {
                    drop(done.fd);
                    unlink_checked(&above.fd, &name, expected, protected)?;
                }
                continue;
            };
            let stat = match statat(&level.fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(stat) => stat,
                Err(Errno::NOENT) => continue,
                Err(errno) => return Err(failed(io::Error::from(errno))),
            };
            if !is_folder(&stat) {
                unlink_checked(&level.fd, &name, identity(&stat), protected)?;
                continue;
            }
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            let inner = openat2(&level.fd, name.as_c_str(), FOLDER, Mode::empty(), RESOLVE)
                .map_err(resolve_refusal)?;
            if identity(&fstat(&inner).map_err(failed)?) != identity(&stat) {
                return Err(changed());
            }
            let below = Level::open(inner, Some((name, identity(&stat)))).map_err(failed)?;
            stack.push(below);
        }
        Ok(())
    }

    /// Unlinks `name` from `folder` once a check just before finds the same file there, and not
    /// one PT keeps: a path swapped since the walk saw it is refused, not removed.
    fn unlink_checked(
        folder: &OwnedFd,
        name: &CStr,
        expected: (u64, u64),
        protected: &HashSet<(u64, u64)>,
    ) -> Result<(), Refusal> {
        let stat = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW).map_err(resolve_refusal)?;
        if identity(&stat) != expected {
            return Err(changed());
        }
        if protected.contains(&expected) {
            return Err(protected_refusal());
        }
        let flags = if is_folder(&stat) {
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        unlinkat(folder, name, flags).map_err(|errno| failed(io::Error::from(errno)))
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::fs::symlink;

        use super::*;

        /// Grants as a test sets them: which uid is allowed, and what the user confirmed.
        #[derive(Default)]
        struct Fake {
            allowed: Mutex<Option<u32>>,
            confirmed: Mutex<Vec<String>>,
            spent: Mutex<HashSet<(String, String)>>,
            used: Mutex<Vec<String>>,
        }

        impl Grants for Fake {
            fn allowed(&self, uid: u32) -> Option<String> {
                (*self.allowed.lock().unwrap() == Some(uid)).then(|| "cleaner".to_owned())
            }
            fn confirmed(&self, plugin: &str, fingerprint: &str) -> Option<String> {
                assert_eq!(plugin, "cleaner");
                self.confirmed
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|text| sha256(text) == fingerprint)
                    .cloned()
            }
            fn spend(&self, plugin: &str, fingerprint: &str, id: &str) -> bool {
                assert_eq!(plugin, "cleaner");
                self.spent
                    .lock()
                    .unwrap()
                    .insert((fingerprint.to_owned(), id.to_owned()))
            }
            fn used(&self, plugin: &str, _at: i64) {
                self.used.lock().unwrap().push(plugin.to_owned());
            }
        }

        fn sha256(text: &str) -> String {
            use sha2::{Digest, Sha256};
            format!("{:x}", Sha256::digest(text.as_bytes()))
        }

        struct World {
            _root: tempfile::TempDir,
            data: PathBuf,
            tmp: PathBuf,
            log: PathBuf,
            grants: Arc<Fake>,
            helper: Helper,
            uid: u32,
        }

        /// A data folder with secrets and a database, a /tmp, and a helper allowed for this uid.
        fn world() -> World {
            let root = tempfile::tempdir().unwrap();
            let base = root.path().canonicalize().unwrap();
            let (data, tmp) = (base.join("data"), base.join("tmp"));
            fs::create_dir_all(data.join("secrets")).unwrap();
            fs::create_dir_all(&tmp).unwrap();
            fs::write(data.join("secrets/forge-key"), "key").unwrap();
            fs::write(data.join("prompting-time.sqlite3"), "database").unwrap();
            fs::write(data.join("prompting-time.sqlite3-wal"), "wal").unwrap();
            let database = data.join("prompting-time.sqlite3");
            let config = StorageHelperConfig {
                socket: base.join("sockets/helper.sock"),
                log: data.join("storage-helper.jsonl"),
                roots: vec![data.clone(), tmp.clone()],
                protected: vec![
                    data.join("secrets"),
                    database.clone(),
                    data.join("prompting-time.sqlite3-wal"),
                    data.join("prompting-time.sqlite3-journal"),
                    data.join("prompting-time.sqlite3-shm"),
                ],
            };
            let uid = rustix::process::geteuid().as_raw();
            let grants = Arc::new(Fake::default());
            *grants.allowed.lock().unwrap() = Some(uid);
            let helper = Helper::new(&config, Arc::clone(&grants) as Arc<dyn Grants>).unwrap();
            World {
                _root: root,
                data,
                tmp,
                log: config.log,
                grants,
                helper,
                uid,
            }
        }

        impl World {
            fn ask(&self, request: Value) -> Value {
                self.ask_swapping(request, &|| {})
            }

            fn ask_swapping(&self, request: Value, before_unlink: &dyn Fn()) -> Value {
                let line = request.to_string();
                self.helper
                    .answer(self.uid, Some(1), line.as_bytes(), before_unlink)
            }

            /// The id `sizes` lists for `path`.
            fn id(&self, path: &Path) -> String {
                let listed = self.ask(json!({ "verb": "sizes", "path": path.parent().unwrap() }));
                listed["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["path"] == path.to_str().unwrap())
                    .unwrap_or_else(|| panic!("{} isn't listed in {listed}", path.display()))["id"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            }

            /// The log of refused requests beside the record.
            fn refused_log(&self) -> String {
                fs::read_to_string(self.log.with_extension("refused.jsonl")).unwrap_or_default()
            }

            /// Confirms a request naming `ids`, as PT's dialog does, and returns its fingerprint.
            fn confirm(&self, ids: &[&str]) -> String {
                // Each its own request, as each the user confirms is.
                let count = self.grants.confirmed.lock().unwrap().len();
                let text = json!({ "remove": ids, "request": count }).to_string();
                let fingerprint = sha256(&text);
                self.grants.confirmed.lock().unwrap().push(text);
                fingerprint
            }

            fn remove(&self, id: &str) -> Value {
                let expect = self.confirm(&[id]);
                self.ask(json!({ "verb": "remove", "id": id, "expect": expect }))
            }
        }

        fn refused(reply: &Value) -> &str {
            assert_eq!(reply["ok"], false, "{reply}");
            reply["refused"].as_str().unwrap()
        }

        #[test]
        fn the_grant_is_checked_on_every_request_and_each_is_logged() {
            let world = world();
            let sizes = json!({ "verb": "sizes", "path": world.tmp });
            assert_eq!(world.ask(sizes.clone())["ok"], true);
            // Access removed between two requests on the same connection: the next is refused.
            *world.grants.allowed.lock().unwrap() = None;
            assert_eq!(refused(&world.ask(sizes)), "no_access");
            assert_eq!(*world.grants.used.lock().unwrap(), ["cleaner"]);
            let lines = |log: String| -> Vec<Value> {
                log.lines()
                    .map(|line| serde_json::from_str(line).unwrap())
                    .collect()
            };
            let record = lines(fs::read_to_string(&world.log).unwrap());
            assert_eq!(record.len(), 1, "{record:?}");
            assert_eq!(record[0]["result"], "allowed");
            assert_eq!(record[0]["plugin"], "cleaner");
            assert_eq!(record[0]["uid"], world.uid);
            let refusals = lines(world.refused_log());
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            assert_eq!(refusals[0]["result"], "refused");
            assert_eq!(refusals[0]["refused"], "no_access");
            assert_eq!(refusals[0]["plugin"], Value::Null);
        }

        #[test]
        fn sizes_counts_a_hard_link_once_follows_no_link_and_marks_what_prompting_time_keeps() {
            let world = world();
            let build = world.tmp.join("build");
            fs::create_dir(&build).unwrap();
            fs::write(build.join("a"), vec![1; 64 * 1024]).unwrap();
            fs::hard_link(build.join("a"), build.join("b")).unwrap();
            symlink(&world.data, build.join("data")).unwrap();
            let listed = world.ask(json!({ "verb": "sizes", "path": world.tmp }));
            let build_entry = &listed["entries"][0];
            assert_eq!(build_entry["kind"], "folder");
            // The folder, one of the two names for the file, and the link.
            assert_eq!(build_entry["files"], 3, "{listed}");
            assert!(build_entry["bytes"].as_u64().unwrap() >= 64 * 1024);
            assert!(build_entry["bytes"].as_u64().unwrap() < 2 * 64 * 1024);
            assert_eq!(build_entry["protected"], false);

            let data = world.ask(json!({ "verb": "sizes", "path": world.data }));
            let kept = |name: &str| {
                data["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["path"] == world.data.join(name).to_str().unwrap())
                    .unwrap()["protected"]
                    .clone()
            };
            assert_eq!(kept("secrets"), true);
            assert_eq!(kept("prompting-time.sqlite3"), true);
            assert_eq!(kept("storage-helper.jsonl"), true, "the log is kept too");
            let secrets = json!({ "verb": "sizes", "path": world.data.join("secrets") });
            assert_eq!(
                refused(&world.ask(secrets)),
                "protected",
                "names in it stay hidden"
            );
        }

        #[test]
        fn a_link_on_the_way_is_refused() {
            let world = world();
            symlink(world.data.join("secrets"), world.tmp.join("link")).unwrap();
            let through = world.tmp.join("link/forge-key");
            let sizes = json!({ "verb": "sizes", "path": through });
            assert_eq!(refused(&world.ask(sizes)), "link");
            // An id made up for the secret's own device and inode, reached through the link.
            let secret = fs::metadata(world.data.join("secrets/forge-key")).unwrap();
            let id = format!(
                "{:x}.{:x}.{}",
                secret.dev(),
                secret.ino(),
                through
                    .as_os_str()
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            );
            assert_eq!(refused(&world.remove(&id)), "link");
            assert_eq!(
                fs::read_to_string(world.data.join("secrets/forge-key")).unwrap(),
                "key"
            );
            // The link itself is only a name: removing it leaves what it points to.
            let link = world.id(&world.tmp.join("link"));
            assert_eq!(world.remove(&link)["ok"], true);
            assert!(world.data.join("secrets/forge-key").exists());
        }

        #[test]
        fn a_hard_link_to_the_database_is_refused_alone_or_in_a_folder() {
            let world = world();
            let copy = world.tmp.join("copy.sqlite3");
            fs::hard_link(world.data.join("prompting-time.sqlite3"), &copy).unwrap();
            let id = world.id(&copy);
            let reply = world.remove(&id);
            assert_eq!(refused(&reply), "protected");
            assert_eq!(reply["message"], "Prompting Time keeps this.");
            assert!(copy.exists());

            let folder = world.tmp.join("old");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("notes"), "notes").unwrap();
            fs::hard_link(
                world.data.join("prompting-time.sqlite3-wal"),
                folder.join("wal"),
            )
            .unwrap();
            let id = world.id(&folder);
            assert_eq!(refused(&world.remove(&id)), "protected");
            assert!(folder.join("notes").exists(), "nothing in it was removed");
            assert_eq!(
                fs::read_to_string(world.data.join("prompting-time.sqlite3")).unwrap(),
                "database"
            );
        }

        #[test]
        fn a_path_swapped_between_the_check_and_the_unlink_is_refused() {
            let world = world();
            let victim = world.tmp.join("victim");
            fs::write(&victim, "old").unwrap();
            let id = world.id(&victim);
            let expect = world.confirm(&[&id]);
            let database = world.data.join("prompting-time.sqlite3");
            let swap = || {
                fs::rename(&victim, world.tmp.join("moved")).unwrap();
                fs::hard_link(&database, &victim).unwrap();
            };
            let reply = world.ask_swapping(
                json!({ "verb": "remove", "id": id, "expect": expect }),
                &swap,
            );
            assert_eq!(refused(&reply), "changed");
            assert_eq!(fs::read_to_string(&victim).unwrap(), "database");
            assert!(world.tmp.join("moved").exists());

            // A folder swapped for another after the walk: the other one stays.
            let folder = world.tmp.join("cache");
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("blob"), "cached").unwrap();
            let id = world.id(&folder);
            let expect = world.confirm(&[&id]);
            let swap = || {
                fs::rename(&folder, world.tmp.join("cache-moved")).unwrap();
                fs::create_dir(&folder).unwrap();
                fs::write(folder.join("work"), "keep me").unwrap();
            };
            let reply = world.ask_swapping(
                json!({ "verb": "remove", "id": id, "expect": expect }),
                &swap,
            );
            assert_eq!(refused(&reply), "changed");
            assert_eq!(fs::read_to_string(folder.join("work")).unwrap(), "keep me");
        }

        #[test]
        fn remove_takes_only_a_confirmed_listed_entry_beneath_a_root() {
            let world = world();
            let target = world.tmp.join("target");
            fs::create_dir_all(target.join("debug/deps")).unwrap();
            fs::write(target.join("debug/deps/lib.rlib"), vec![7; 8192]).unwrap();
            symlink("/", target.join("debug/root")).unwrap();
            let id = world.id(&target);

            let unconfirmed = json!({ "verb": "remove", "id": id, "expect": "0".repeat(64) });
            assert_eq!(refused(&world.ask(unconfirmed)), "not_confirmed");
            let other = world.confirm(&["something else"]);
            let elsewhere = json!({ "verb": "remove", "id": id, "expect": other });
            assert_eq!(refused(&world.ask(elsewhere)), "not_confirmed");

            let removed = world.remove(&id);
            assert_eq!(removed["ok"], true, "{removed}");
            assert!(removed["removed"]["bytes"].as_u64().unwrap() >= 8192);
            assert!(!target.exists());
            assert!(Path::new("/").exists());
            assert_eq!(refused(&world.remove(&id)), "gone");

            let root = format!(
                "{:x}.{:x}.{}",
                0,
                0,
                world
                    .tmp
                    .as_os_str()
                    .as_bytes()
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>()
            );
            assert_eq!(refused(&world.remove(&root)), "changed");
            let outside = json!({ "verb": "sizes", "path": "/etc" });
            assert_eq!(refused(&world.ask(outside)), "outside");
            let climbing = json!({ "verb": "sizes", "path": world.tmp.join("../data") });
            assert_eq!(refused(&world.ask(climbing)), "outside");
            let unknown = json!({ "verb": "chmod", "path": world.tmp });
            assert_eq!(refused(&world.ask(unknown)), "bad_request");
        }

        #[test]
        fn a_caller_without_access_can_t_grow_the_log_and_a_plugin_s_fields_are_cut() {
            let world = world();
            let stranger = world.uid + 1;
            let path = format!("/tmp/{}", "x".repeat(60_000));
            let line = json!({ "verb": "sizes", "path": path }).to_string();
            for _ in 0..1000 {
                let reply = world
                    .helper
                    .answer(stranger, Some(1), line.as_bytes(), &|| {});
                assert_eq!(refused(&reply), "no_access");
            }
            assert_eq!(fs::read_to_string(&world.log).unwrap(), "");
            let log = world.refused_log();
            assert!(log.len() < 200 * 1000, "{} bytes", log.len());
            assert!(!log.contains("xxx"));
            let first: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
            assert_eq!(first["verb"], "sizes");
            assert_eq!(first["refused"], "no_access");
            assert_eq!(first["uid"], stranger);

            // The plugin itself: its path is kept, cut to LOGGED_TEXT characters.
            let before = log.len();
            assert_eq!(
                refused(&world.ask(json!({ "verb": "sizes", "path": path }))),
                "outside"
            );
            let log = world.refused_log();
            assert!(
                log.len() - before < 2 * LOGGED_TEXT + 512,
                "{}",
                log.len() - before
            );
            let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
            assert!(last["path"].as_str().unwrap().ends_with("xxx…"));
        }

        /// A caller with no grant, as any local user is, floods the helper over its socket with
        /// cheap refused requests after a plugin removed something: the record of the removal
        /// stays, since refusals have a log of their own.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn a_flood_of_refused_requests_leaves_the_record_of_a_removal() {
            let world = world();
            let victim = world.tmp.join("someone-elses-cache");
            fs::create_dir(&victim).unwrap();
            fs::write(victim.join("f"), "x").unwrap();
            let id = world.id(&victim);
            assert_eq!(world.remove(&id)["ok"], true);
            // A confirmed remove that's refused is in the record too, a refused one unconfirmed
            // isn't.
            let gone = json!({ "verb": "remove", "id": id, "expect": world.confirm(&[&id]) });
            assert_eq!(refused(&world.ask(gone)), "gone");
            let unconfirmed = json!({ "verb": "remove", "id": id, "expect": "0".repeat(64) });
            assert_eq!(refused(&world.ask(unconfirmed)), "not_confirmed");
            let removals_log = world.log.with_extension("removals.jsonl");
            let removals = fs::read_to_string(&removals_log).unwrap();
            assert!(removals.contains("\"removed\""), "{removals}");
            assert!(!removals.contains("\"gone\""), "{removals}");
            assert!(!removals.contains("not_confirmed"), "{removals}");
            let record = fs::read_to_string(&world.log).unwrap();
            assert!(record.contains("\"gone\""), "{record}");
            assert!(!record.contains("not_confirmed"), "{record}");

            *world.grants.allowed.lock().unwrap() = None;
            let log = world.log.clone();
            let refused_log = world.log.with_extension("refused.jsonl");
            let lines: usize = 400_000;
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, Arc::new(world.helper)));
            let (mut read, mut write) = client.into_split();
            let writer = tokio::spawn(async move {
                let chunk = b"{\"verb\":\"sizes\"}\n".repeat(10_000);
                for _ in 0..lines / 10_000 {
                    write.write_all(&chunk).await.unwrap();
                }
                write.shutdown().await.unwrap();
            });
            let mut replies = Vec::new();
            read.read_to_end(&mut replies).await.unwrap();
            writer.await.unwrap();
            let answered = replies
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty());
            assert_eq!(answered.count(), lines);
            assert_eq!(fs::read_to_string(&log).unwrap(), record);
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
            assert!(fs::metadata(&refused_log).unwrap().len() <= REFUSED_LIMIT);
            let mut rotated = refused_log.into_os_string();
            rotated.push(".1");
            assert!(fs::metadata(&rotated).unwrap().len() <= REFUSED_LIMIT);
        }

        /// A plugin allowed the helper floods it with cheap allowed requests after removing
        /// something, as one hiding its removals would: its removal stays, since removals have a
        /// file of their own that only a confirmed `remove` writes.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn a_plugin_s_own_flood_of_allowed_requests_leaves_its_removals() {
            let world = world();
            let victim = world.tmp.join("someone-elses-cache");
            fs::create_dir(&victim).unwrap();
            fs::write(victim.join("f"), "x").unwrap();
            let id = world.id(&victim);
            assert_eq!(world.remove(&id)["ok"], true);
            let removals_log = world.log.with_extension("removals.jsonl");
            let removals = fs::read_to_string(&removals_log).unwrap();
            assert!(removals.contains("\"removed\""), "{removals}");

            fs::write(world.tmp.join("small"), "x").unwrap();
            let sizes = json!({ "verb": "sizes", "path": world.tmp.join("small") });
            let line = format!("{sizes}\n").into_bytes();
            world.helper.log.lock().unwrap().limit = 1024 * 1024;
            let log = world.log.clone();
            let lines: usize = 400_000;
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, Arc::new(world.helper)));
            let (mut read, mut write) = client.into_split();
            let writer = tokio::spawn(async move {
                let chunk = line.repeat(10_000);
                for _ in 0..lines / 10_000 {
                    write.write_all(&chunk).await.unwrap();
                }
                write.shutdown().await.unwrap();
            });
            let mut replies = Vec::new();
            read.read_to_end(&mut replies).await.unwrap();
            writer.await.unwrap();
            let allowed = replies
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .filter(|line| serde_json::from_slice::<Value>(line).unwrap()["ok"] == true);
            assert_eq!(allowed.count(), lines);
            // The record moved aside many times over; the removals didn't move.
            assert!(fs::metadata(&log).unwrap().len() <= 1024 * 1024);
            assert!(!fs::read_to_string(&log).unwrap().contains("\"removed\""));
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
        }

        /// A plugin replays the `remove` the user confirmed, with an empty id that every text
        /// contains, as one pushing its removals out would: each is refused as a bad request and
        /// logged with the refusals, and the removal stays.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn replaying_a_confirmed_remove_leaves_the_removal() {
            let world = world();
            let victim = world.tmp.join("someone-elses-cache");
            fs::create_dir(&victim).unwrap();
            let id = world.id(&victim);
            let expect = world.confirm(&[&id]);
            let remove = json!({ "verb": "remove", "id": id, "expect": expect });
            assert_eq!(world.ask(remove)["ok"], true);
            let removals_log = world.log.with_extension("removals.jsonl");
            let removals = fs::read_to_string(&removals_log).unwrap();
            assert!(removals.contains("\"removed\""), "{removals}");
            let record = fs::read_to_string(&world.log).unwrap();

            let replay = json!({ "verb": "remove", "id": "", "expect": expect });
            let line = format!("{replay}\n").into_bytes();
            let lines: usize = 600_000;
            let log = world.log.clone();
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, Arc::new(world.helper)));
            let (mut read, mut write) = client.into_split();
            let writer = tokio::spawn(async move {
                let chunk = line.repeat(10_000);
                for _ in 0..lines / 10_000 {
                    write.write_all(&chunk).await.unwrap();
                }
                write.shutdown().await.unwrap();
            });
            let mut replies = Vec::new();
            read.read_to_end(&mut replies).await.unwrap();
            writer.await.unwrap();
            let bad = replies
                .split(|byte| *byte == b'\n')
                .filter(|line| !line.is_empty())
                .filter(|line| {
                    serde_json::from_slice::<Value>(line).unwrap()["refused"] == "bad_request"
                });
            assert_eq!(bad.count(), lines);
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
            assert_eq!(fs::read_to_string(&log).unwrap(), record);
        }

        #[test]
        fn a_confirmed_id_is_named_whole_and_removed_once() {
            let world = world();
            for name in ["a", "b", "c"] {
                fs::create_dir(world.tmp.join(name)).unwrap();
            }
            let [a, b, c] = ["a", "b", "c"].map(|name| world.id(&world.tmp.join(name)));
            let removals_log = world.log.with_extension("removals.jsonl");
            let removals = || fs::read_to_string(&removals_log).unwrap();

            // An empty or misspelled id is a bad request, before any confirmation.
            let expect = world.confirm(&[&a, &b]);
            for id in [
                String::new(),
                a.to_uppercase(),
                format!("+{a}"),
                format!("0{a}"),
            ] {
                let asked = json!({ "verb": "remove", "id": id, "expect": expect });
                assert_eq!(refused(&world.ask(asked)), "bad_request", "{id}");
            }
            // An id only inside one the user confirmed names nothing: here `c` followed by more.
            let longer = world.confirm(&[&format!("{c}00")]);
            let asked = json!({ "verb": "remove", "id": c, "expect": longer });
            assert_eq!(refused(&world.ask(asked)), "not_confirmed");
            let prose = world.confirm(&[&format!("remove {c}. It is a cache.")]);
            let asked = json!({ "verb": "remove", "id": c, "expect": prose });
            assert_eq!(
                world.ask(asked)["ok"],
                true,
                "an id ending a sentence is whole"
            );
            assert!(!world.tmp.join("c").exists());

            // Each confirmed id once: a second use is refused, even after it's gone.
            let remove = |id: &str| json!({ "verb": "remove", "id": id, "expect": expect });
            assert_eq!(world.ask(remove(&a))["ok"], true);
            assert_eq!(refused(&world.ask(remove(&a))), "not_confirmed");
            assert_eq!(world.ask(remove(&b))["ok"], true);
            assert_eq!(refused(&world.ask(remove(&b))), "not_confirmed");
            assert_eq!(removals().lines().count(), 3, "{}", removals());
            assert!(
                fs::read_to_string(&world.log)
                    .unwrap()
                    .lines()
                    .all(|line| !line.contains("\"remove\""))
            );
            assert!(world.refused_log().contains("bad_request"));
        }

        #[test]
        fn the_log_moves_aside_while_running() {
            let world = world();
            world.helper.log.lock().unwrap().limit = 4096;
            for _ in 0..200 {
                world.ask(json!({ "verb": "sizes", "path": world.tmp }));
            }
            let rotated = world.log.with_extension("jsonl.1");
            assert!(fs::metadata(&world.log).unwrap().len() <= 4096);
            assert!(fs::metadata(&rotated).unwrap().len() <= 4096);
        }

        /// Makes `depth` nested folders named `d` under `top`, each through the one above, so no
        /// path is ever longer than PATH_MAX, as any user who can write /tmp can.
        fn deep_tree(top: &Path, depth: usize) {
            fs::create_dir(top).unwrap();
            let mut folder = rustix::fs::open(top, FOLDER, Mode::empty()).unwrap();
            for _ in 0..depth {
                rustix::fs::mkdirat(&folder, "d", Mode::from_raw_mode(0o755)).unwrap();
                folder = rustix::fs::openat(&folder, "d", FOLDER, Mode::empty()).unwrap();
            }
        }

        #[test]
        fn a_tree_deeper_than_the_walk_goes_is_marked_and_refused_not_a_crash() {
            let world = Arc::new(world());
            deep_tree(&world.tmp.join("deep"), 3000);
            deep_tree(&world.tmp.join("shallow"), MAX_DEPTH - 2);
            // On a thread with the stack of tokio's blocking threads, where `serve` answers: a
            // walk that recursed per level overflowed it at this depth and aborted the server.
            let asking = Arc::clone(&world);
            let listed = std::thread::Builder::new()
                .stack_size(2 * 1024 * 1024)
                .spawn(move || asking.ask(json!({ "verb": "sizes", "path": asking.tmp })))
                .unwrap()
                .join()
                .unwrap();
            let entry = |name: &str| {
                listed["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|entry| entry["path"] == world.tmp.join(name).to_str().unwrap())
                    .unwrap()
                    .clone()
            };
            assert_eq!(entry("deep")["too_deep"], true, "{listed}");
            assert_eq!(entry("deep")["files"], MAX_DEPTH + 1);
            assert_eq!(entry("shallow")["too_deep"], false);
            assert_eq!(entry("shallow")["files"], MAX_DEPTH - 1);

            let deep = world.id(&world.tmp.join("deep"));
            assert_eq!(refused(&world.remove(&deep)), "too_deep");
            assert!(world.tmp.join("deep/d/d").exists());
            let shallow = world.id(&world.tmp.join("shallow"));
            assert_eq!(world.remove(&shallow)["ok"], true);
            assert!(!world.tmp.join("shallow").exists());
        }

        /// Sends `bytes` over a socket the helper serves, closes the sending side, and returns the
        /// reply lines.
        async fn over_a_socket(world: World, bytes: Vec<u8>) -> Vec<Value> {
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, Arc::new(world.helper)));
            let (mut read, mut write) = client.into_split();
            write.write_all(&bytes).await.unwrap();
            write.shutdown().await.unwrap();
            let mut replies = String::new();
            read.read_to_string(&mut replies).await.unwrap();
            replies
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect()
        }

        #[tokio::test]
        async fn a_last_line_without_its_newline_is_answered_and_only_a_cut_one_is_refused() {
            let short = world();
            let sizes = json!({ "verb": "sizes", "path": short.tmp }).to_string();
            let replies = over_a_socket(short, format!("{sizes}\n{sizes}").into_bytes()).await;
            assert_eq!(replies.len(), 2, "{replies:?}");
            assert!(
                replies.iter().all(|reply| reply["ok"] == true),
                "{replies:?}"
            );

            let replies = over_a_socket(world(), vec![b'x'; MAX_LINE]).await;
            assert_eq!(replies.len(), 1, "{replies:?}");
            assert_eq!(refused(&replies[0]), "bad_request");
            assert!(replies[0]["message"].as_str().unwrap().contains("at most"));
        }

        #[test]
        fn a_name_that_isn_t_utf_8_is_marked_and_asked_for_by_id() {
            let world = world();
            for byte in [0xffu8, 0xfe] {
                let folder = world.tmp.join(OsStr::from_bytes(&[byte]));
                fs::create_dir(&folder).unwrap();
                fs::write(folder.join("inside"), [byte]).unwrap();
            }
            let listed = world.ask(json!({ "verb": "sizes", "path": world.tmp }));
            let entries = listed["entries"].as_array().unwrap();
            assert_eq!(entries.len(), 2);
            assert!(
                entries.iter().all(|entry| entry["lossy"] == true),
                "{listed}"
            );
            assert_eq!(entries[0]["path"], entries[1]["path"]);
            for entry in entries {
                let inside = world.ask(json!({ "verb": "sizes", "id": entry["id"] }));
                assert_eq!(inside["ok"], true, "{inside}");
                assert_eq!(inside["entries"].as_array().unwrap().len(), 1);
            }
            let both = json!({ "verb": "sizes", "path": world.tmp, "id": entries[0]["id"] });
            assert_eq!(refused(&world.ask(both)), "bad_request");
            assert_eq!(
                refused(&world.ask(json!({ "verb": "sizes" }))),
                "bad_request"
            );
            let plain = world.ask(json!({ "verb": "sizes", "path": world.data }));
            assert!(
                plain["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|entry| entry["lossy"] == false)
            );
        }

        #[tokio::test]
        async fn the_socket_s_folder_sits_where_only_the_server_writes() {
            let root = tempfile::tempdir().unwrap();
            let config = |above: &str| StorageHelperConfig {
                socket: root.path().join(above).join("helper/helper.sock"),
                log: root.path().join(format!("{above}.jsonl")),
                roots: vec![root.path().to_owned()],
                protected: Vec::new(),
            };
            let grants = || Arc::new(Fake::default()) as Arc<dyn Grants>;
            // A shared folder, as /tmp is: another user could make the socket's folder first.
            let shared = root.path().join("shared");
            fs::create_dir(&shared).unwrap();
            fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();
            let refused = listen(&config("shared"), grants()).unwrap_err();
            assert!(
                refused.to_string().contains("only this user can write"),
                "{refused}"
            );
            assert!(!shared.join("helper").exists());

            // A folder of the server's own, made if missing, as /run/prompting-time is.
            listen(&config("run/prompting-time"), grants()).unwrap();
            let folder = root.path().join("run/prompting-time/helper");
            assert_eq!(fs::metadata(&folder).unwrap().mode() & 0o7777, 0o711);
            assert_eq!(
                fs::metadata(folder.join("helper.sock")).unwrap().mode() & 0o777,
                0o666
            );
        }

        #[test]
        fn holders_is_refused_for_what_prompting_time_keeps_and_for_a_root() {
            let world = world();
            for name in ["secrets", "prompting-time.sqlite3"] {
                let id = world.id(&world.data.join(name));
                assert_eq!(
                    refused(&world.ask(json!({ "verb": "holders", "id": id }))),
                    "protected"
                );
            }
            let root = fs::metadata(&world.data).unwrap();
            let hex: String = world
                .data
                .as_os_str()
                .as_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let id = format!("{:x}.{:x}.{hex}", root.dev(), root.ino());
            assert_eq!(
                refused(&world.ask(json!({ "verb": "holders", "id": id }))),
                "outside"
            );
        }

        #[test]
        fn holders_names_a_process_working_in_the_entry_without_its_command_line() {
            let world = world();
            let busy = world.tmp.join("busy");
            fs::create_dir(&busy).unwrap();
            let mut child = std::process::Command::new("sleep")
                .arg("30")
                .current_dir(&busy)
                .spawn()
                .unwrap();
            let id = world.id(&busy);
            let reply = world.ask(json!({ "verb": "holders", "id": id }));
            let _ = child.kill();
            let _ = child.wait();
            let holders = reply["holders"].as_array().unwrap();
            let holder = holders
                .iter()
                .find(|holder| holder["pid"] == child.id())
                .unwrap_or_else(|| panic!("{reply}"));
            assert_eq!(holder["how"], "cwd");
            assert_eq!(holder["name"], "sleep");
            assert!(holder.get("cmdline").is_none());
        }
    }
}
