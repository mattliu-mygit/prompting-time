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
//! - `hold` moves an entry, confirmed as `remove` is, into a holding folder of root's beneath the
//!   data folder with one `renameat2(RENAME_NOREPLACE)`, `restore` moves it back where nothing is,
//!   and PT deletes what's held 7 days after it was held (`HOLD_FOR`), so a delete the user
//!   confirmed can be taken back until then;
//! - it writes one JSON line per request, allowed or refused, to its log, which only root reads.
//!
//! The protocol is one JSON line per request and one per response (`docs/plugin-contract.md`,
//! Storage helper). Only Linux has `openat2` and plugin users, so the helper runs only there.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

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
    /// The holding folder `hold` moves entries into, such as `/data/held`: root's alone (0700),
    /// beneath a root, with its index, `index.json`. No plugin lists, removes, or holds anything in
    /// it; `held` lists a plugin's own, and `restore` moves one back.
    pub held: PathBuf,
    /// How large each of its logs grows before it moves to `<file>.1`.
    pub limits: LogLimits,
}

/// How large each of the helper's logs grows, in bytes, before it moves to `<file>.1`, replacing
/// the one before, so each holds at most twice this on the data folder.
#[derive(Clone, Copy, Debug)]
pub struct LogLimits {
    /// The record (`StorageHelperConfig::log`), which a plugin's allowed `sizes`, `holders`, and
    /// `held`, and its confirmed requests refused, fill.
    pub record: u64,
    /// The removals, which only a `remove`, `hold`, or `restore` the user confirmed, or a purge,
    /// fills: generous, since each line is a delete the user confirmed.
    pub removals: u64,
    /// The refused requests, which any local user can fill.
    pub refused: u64,
}

impl Default for LogLimits {
    fn default() -> Self {
        Self {
            record: 16 * 1024 * 1024,
            removals: 64 * 1024 * 1024,
            refused: 4 * 1024 * 1024,
        }
    }
}

/// How long a held entry stays before PT deletes it: 7 days, in milliseconds.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const HOLD_FOR: i64 = 7 * 24 * 60 * 60 * 1000;

/// One entry `hold` moved into the holding folder, as its index (`<held>/index.json`) keeps it.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct HeldEntry {
    /// What `restore` takes, unique in the index, such as `held-1766400000000-3`.
    pub(crate) held_id: String,
    pub(crate) plugin: String,
    /// The path it had, its bytes in hexadecimal, as an id holds it, so a name that isn't UTF-8
    /// goes back as it was.
    pub(crate) original: String,
    /// Its device and inode, which it keeps in the holding folder.
    pub(crate) dev: u64,
    pub(crate) ino: u64,
    pub(crate) bytes: u64,
    pub(crate) files: u64,
    /// When it was held, in milliseconds since 1970; PT deletes it `HOLD_FOR` after.
    pub(crate) held_at: i64,
    /// The folder beneath the holding folder that holds it under its own name, such as
    /// `trubbish/2026-12-23/3`.
    pub(crate) folder: String,
}

/// The holding folder's index file.
pub(crate) fn held_index(held: &Path) -> PathBuf {
    held.join("index.json")
}

/// The entries held in the holding folder `held`, none when its index is missing, as before the
/// first hold. An index it can't read or parse is an error rather than none: `hold` would write the
/// index again from none, and every entry it lost could be neither restored nor purged.
pub(crate) fn read_held(held: &Path) -> Result<Vec<HeldEntry>, String> {
    let index = held_index(held);
    let bytes = match std::fs::read(&index) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("can't read {}: {error}", index.display())),
    };
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("can't read {}: {error}", index.display()))
}

/// How many entries `plugin` holds and how many bytes they use, for its Access list: none when the
/// index can't be read, which the helper refuses `held`, `hold`, and `restore` over.
pub(crate) fn held_by(held: &Path, plugin: &str) -> (u64, u64) {
    read_held(held)
        .unwrap_or_default()
        .iter()
        .filter(|entry| entry.plugin == plugin)
        .fold((0, 0), |(count, bytes), entry| {
            (count + 1, bytes + entry.bytes)
        })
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
    use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
    use std::io::{self, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Component, Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use rustix::fs::{
        AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, ResolveFlags, Stat, fstat, openat2,
        renameat_with, statat, unlinkat,
    };
    use rustix::io::Errno;
    use serde::Deserialize;
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{UnixListener, UnixStream};

    #[cfg(test)]
    use super::LogLimits;
    use super::{Grants, HOLD_FOR, HeldEntry, StorageHelperConfig, held_index, read_held};

    /// How often PT deletes what has been held `HOLD_FOR`, beside once as the helper starts.
    const PURGE_EVERY: Duration = Duration::from_secs(60 * 60);

    /// The longest request line the helper reads: an id is a path in hexadecimal, and a path is at
    /// most 4 KiB.
    const MAX_LINE: usize = 64 * 1024;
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

    /// One request: `sizes <path or id>`, `holders <id>`, `remove <id> --expect <fingerprint>`,
    /// `hold <id> --expect <fingerprint>`, `held`, or `restore <held id> --expect <fingerprint>`.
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
        /// Moves the entry into the holding folder, from which PT deletes it after `HOLD_FOR`.
        Hold {
            id: String,
            expect: String,
        },
        /// Lists the plugin's held entries.
        Held,
        /// Moves a held entry back where it was, when nothing is there.
        Restore {
            held_id: String,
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

    fn held_refusal() -> Refusal {
        refuse(
            "protected",
            "It's in Prompting Time's holding folder: held lists it, and restore moves it back.",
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
        let purging = Arc::clone(&helper);
        tokio::spawn(async move {
            loop {
                let helper = Arc::clone(&purging);
                let _ = tokio::task::spawn_blocking(move || helper.purge(now())).await;
                tokio::time::sleep(PURGE_EVERY).await;
            }
        });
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
        /// The holding folder (`StorageHelperConfig::held`).
        held: PathBuf,
        /// The record of what each plugin did (`StorageHelperConfig::log`).
        pub(super) log: Mutex<Log>,
        /// Every `remove` the user confirmed, with its result, in a file of its own.
        pub(super) removals: Mutex<Log>,
        /// Every refused request but a confirmed `remove`, in a file of its own.
        pub(super) refused: Mutex<Log>,
        grants: Arc<dyn Grants>,
        /// Held by each walk, `sizes`, `remove`, `hold`, `restore`, and a purge, so one at a time
        /// holds descriptors, at most `MAX_DEPTH` of them, and changes the holding folder's index.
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
            let (dev, ino) = identity(stat);
            format!("{dev:x}.{ino:x}.{}", hex(path))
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

    /// `path`'s bytes in lowercase hexadecimal.
    fn hex(path: &Path) -> String {
        path.as_os_str()
            .as_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// The path whose bytes `hex` spells, as `hex` gave it.
    fn unhex(hex: &str) -> Option<PathBuf> {
        if !hex.len().is_multiple_of(2) || !hex.is_ascii() {
            return None;
        }
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok())
            .collect::<Option<Vec<u8>>>()?;
        Some(PathBuf::from(OsStr::from_bytes(&bytes)))
    }

    /// The day `millis` falls on, in UTC, as `YYYY-MM-DD`, for the holding folder's day folders.
    fn day(millis: i64) -> String {
        let date = time::OffsetDateTime::from_unix_timestamp(millis.div_euclid(1000))
            .map_or(time::Date::MIN, |at| at.date());
        format!(
            "{:04}-{:02}-{:02}",
            date.year(),
            u8::from(date.month()),
            date.day()
        )
    }

    /// What `held` and `hold` say of a held entry.
    fn held_json(entry: &HeldEntry) -> Value {
        let path = unhex(&entry.original).unwrap_or_default();
        json!({
            "held_id": entry.held_id,
            "path": path.to_string_lossy(),
            "lossy": path.to_str().is_none(),
            "bytes": entry.bytes,
            "files": entry.files,
            "held_at": entry.held_at,
            "deletes_at": entry.held_at + HOLD_FOR,
        })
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
            let limits = config.limits;
            let log = Log::new(&config.log, limits.record)?;
            let removals = Log::new(
                &config.log.with_extension("removals.jsonl"),
                limits.removals,
            )?;
            let refused = Log::new(&config.log.with_extension("refused.jsonl"), limits.refused)?;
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
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&config.held)?;
            let made = fs::symlink_metadata(&config.held)?;
            if !made.is_dir() || made.uid() != rustix::process::geteuid().as_raw() {
                return Err(io::Error::other(format!(
                    "{} isn't a folder of this user's",
                    config.held.display()
                )));
            }
            fs::set_permissions(&config.held, Permissions::from_mode(0o700))?;
            Ok(Self {
                roots: config.roots.clone(),
                protected,
                held: config.held.clone(),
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
            let _walk = (!matches!(request, Request::Holders { .. } | Request::Held)).then(|| {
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
                    self.confirm(plugin, &expect, &id)?;
                    *confirmed_remove = true;
                    self.remove(&parsed, before_unlink)
                }
                Request::Hold { id, expect } => {
                    let parsed = Id::parse(&id)?;
                    self.confirm(plugin, &expect, &id)?;
                    *confirmed_remove = true;
                    self.hold(plugin, &parsed, before_unlink)
                }
                Request::Held => Ok(json!({
                    "entries": read_held(&self.held)
                        .map_err(failed)?
                        .iter()
                        .filter(|entry| entry.plugin == plugin)
                        .map(held_json)
                        .collect::<Vec<_>>(),
                })),
                Request::Restore { held_id, expect } => {
                    if held_id.is_empty() {
                        return Err(refuse("bad_request", "That isn't a held id."));
                    }
                    self.confirm(plugin, &expect, &held_id)?;
                    *confirmed_remove = true;
                    self.restore(plugin, &held_id)
                }
            }
        }

        /// Refuses unless the user confirmed `plugin`'s request `expect`, whose text names `id`
        /// whole, and `id` of it wasn't used yet; then uses it up.
        fn confirm(&self, plugin: &str, expect: &str, id: &str) -> Result<(), Refusal> {
            let confirmed = self.grants.confirmed(plugin, expect);
            if !confirmed.is_some_and(|text| names_id(&text, id)) {
                return Err(refuse(
                    "not_confirmed",
                    "The user didn't confirm it: remove, hold, and restore take the fingerprint \
                     of a request the user confirmed in Prompting Time, which names its id.",
                ));
            }
            if !self.grants.spend(plugin, expect, id) {
                return Err(refuse(
                    "not_confirmed",
                    "That confirmation was used for this id already: each confirmed id is used \
                     once, so list it again and ask the user again.",
                ));
            }
            Ok(())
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
            let verb = asked.get("verb").and_then(Value::as_str).filter(|verb| {
                ["sizes", "holders", "remove", "hold", "held", "restore"].contains(verb)
            });
            let mut line =
                json!({ "t": now(), "uid": uid, "pid": pid, "plugin": plugin, "verb": verb });
            if plugin.is_some() {
                for field in ["path", "id", "held_id", "expect"] {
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
                    for field in ["removed", "held", "restored"] {
                        if let Some(done) = value.get(field) {
                            line[field] = done.clone();
                        }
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
            Self::write_line(log, &text);
        }

        fn write_line(log: &Mutex<Log>, text: &[u8]) {
            let mut log = log.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Err(error) = log.write(text) {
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
            if path.starts_with(&self.held) {
                return Err(held_refusal());
            }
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
                "protected": protected.contains(&identity(stat))
                    || own.holds_protected
                    || path.starts_with(&self.held),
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
                tally.check()?;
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

        /// The holding folder, opened.
        fn held_folder(&self) -> Result<OwnedFd, Refusal> {
            rustix::fs::open(&self.held, FOLDER | OFlags::NOFOLLOW, Mode::empty()).map_err(failed)
        }

        /// Writes the holding folder's index whole, through a file beside it renamed over it.
        fn write_held(&self, entries: &[HeldEntry]) -> Result<(), Refusal> {
            let index = held_index(&self.held);
            let temporary = index.with_extension("json.tmp");
            let text = serde_json::to_vec_pretty(entries).map_err(failed)?;
            OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .mode(0o600)
                .custom_flags(OFlags::NOFOLLOW.bits() as i32)
                .open(&temporary)
                .and_then(|mut file| file.write_all(&text).and_then(|()| file.sync_all()))
                .and_then(|()| fs::rename(&temporary, &index))
                .map_err(failed)
        }

        /// Removes a held entry's folders once they're empty: its own, its day's, its plugin's.
        fn tidy(&self, folder: &str) {
            let mut path = self.held.join(folder);
            while path.starts_with(&self.held) && path != self.held {
                if fs::remove_dir(&path).is_err() {
                    break;
                }
                path.pop();
            }
        }

        /// `hold <id>`: moves the entry, checked as `remove` checks it, into
        /// `<held>/<plugin>/<day>/<n>/<its name>` with one `renameat2(RENAME_NOREPLACE)`, and
        /// indexes it. Refused when it's on another mount than the holding folder, so holding is
        /// never a copy. `before_rename` runs between the last check and the rename, for tests.
        fn hold(&self, plugin: &str, id: &Id, before_rename: &dyn Fn()) -> Result<Value, Refusal> {
            let protected = self.protected();
            let found = self.find_id(id)?;
            let Some(name) = found.name else {
                return Err(self.outside());
            };
            let expected = identity(&found.stat);
            if protected.contains(&expected) {
                return Err(protected_refusal());
            }
            let mut tally = Tally::default();
            tally.count(&found.stat, &protected);
            if is_folder(&found.stat) {
                let folder = openat2(
                    &found.parent,
                    name.as_c_str(),
                    FOLDER,
                    Mode::empty(),
                    RESOLVE,
                )
                .map_err(resolve_refusal)?;
                if identity(&fstat(&folder).map_err(failed)?) != expected {
                    return Err(changed());
                }
                measure(&folder, &protected, &mut tally).map_err(failed)?;
                tally.check()?;
            }
            let other_mount = || {
                refuse(
                    "other_mount",
                    "It's on another mount than Prompting Time's holding folder, so holding it \
                     would copy it; remove it instead.",
                )
            };
            let held = self.held_folder()?;
            if identity(&fstat(&held).map_err(failed)?).0 != expected.0 {
                return Err(other_mount());
            }
            let mut entries = read_held(&self.held).map_err(failed)?;
            let held_at = now();
            let n = entries
                .iter()
                .filter_map(|entry| entry.folder.rsplit('/').next()?.parse::<u64>().ok())
                .max()
                .map_or(1, |n| n + 1);
            let folder = format!("{plugin}/{}/{n}", day(held_at));
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(self.held.join(&folder))
                .map_err(failed)?;
            let undo = || self.tidy(&folder);
            let target =
                openat2(&held, &folder, FOLDER, Mode::empty(), RESOLVE).map_err(|errno| {
                    undo();
                    failed(io::Error::from(errno))
                })?;
            before_rename();
            let now_there = statat(&found.parent, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW);
            if !now_there.is_ok_and(|stat| identity(&stat) == expected) {
                undo();
                return Err(changed());
            }
            if let Err(errno) = renameat_with(
                &found.parent,
                name.as_c_str(),
                &target,
                name.as_c_str(),
                RenameFlags::NOREPLACE,
            ) {
                undo();
                return Err(match errno {
                    Errno::XDEV => other_mount(),
                    errno => resolve_refusal(errno),
                });
            }
            // Swapped between the check and the rename: what moved goes back, and isn't held.
            let moved = statat(&target, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW);
            if !moved.is_ok_and(|stat| identity(&stat) == expected) {
                let _ = renameat_with(
                    &target,
                    name.as_c_str(),
                    &found.parent,
                    name.as_c_str(),
                    RenameFlags::NOREPLACE,
                );
                undo();
                return Err(changed());
            }
            let entry = HeldEntry {
                held_id: format!("held-{held_at}-{n}"),
                plugin: plugin.to_owned(),
                original: hex(&found.path),
                dev: expected.0,
                ino: expected.1,
                bytes: tally.bytes,
                files: tally.files,
                held_at,
                folder: folder.clone(),
            };
            entries.push(entry.clone());
            if let Err(refusal) = self.write_held(&entries) {
                let _ = renameat_with(
                    &target,
                    name.as_c_str(),
                    &found.parent,
                    name.as_c_str(),
                    RenameFlags::NOREPLACE,
                );
                undo();
                return Err(refusal);
            }
            Ok(json!({ "held": held_json(&entry) }))
        }

        /// A held entry's folder in the holding folder, opened, and its name there.
        fn held_item(&self, entry: &HeldEntry) -> Result<(OwnedFd, CString, PathBuf), Refusal> {
            let original = unhex(&entry.original).ok_or_else(|| failed("a held entry's path"))?;
            let name = original
                .file_name()
                .and_then(|name| CString::new(name.as_bytes()).ok())
                .ok_or_else(|| failed("a held entry's name"))?;
            let item = openat2(
                self.held_folder()?,
                entry.folder.as_str(),
                FOLDER,
                Mode::empty(),
                RESOLVE,
            )
            .map_err(resolve_refusal)?;
            Ok((item, name, original))
        }

        /// `restore <held id>`: moves the plugin's held entry back to its path, with one
        /// `renameat2(RENAME_NOREPLACE)` into its folder, found again from its root: refused when
        /// something is there now (`occupied`) or its folder is gone.
        fn restore(&self, plugin: &str, held_id: &str) -> Result<Value, Refusal> {
            let mut entries = read_held(&self.held).map_err(failed)?;
            let Some(at) = entries
                .iter()
                .position(|entry| entry.plugin == plugin && entry.held_id == held_id)
            else {
                return Err(refuse(
                    "gone",
                    "Nothing of this plugin's is held under that id.",
                ));
            };
            let entry = entries[at].clone();
            let (item, name, original) = self.held_item(&entry)?;
            let stat = statat(&item, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_err(resolve_refusal)?;
            if identity(&stat) != (entry.dev, entry.ino) {
                return Err(changed());
            }
            let folder_gone = || {
                refuse(
                    "gone",
                    "The folder it was in is gone, so there's nowhere to put it back.",
                )
            };
            let above = self
                .find(original.parent().unwrap_or(Path::new("/")))
                .map_err(|refusal| {
                    if refusal.code == "gone" {
                        folder_gone()
                    } else {
                        refusal
                    }
                })?;
            if !is_folder(&above.stat) {
                return Err(folder_gone());
            }
            let parent = match &above.name {
                None => above.parent,
                Some(folder) => openat2(
                    &above.parent,
                    folder.as_c_str(),
                    FOLDER,
                    Mode::empty(),
                    RESOLVE,
                )
                .map_err(resolve_refusal)?,
            };
            if let Err(errno) = renameat_with(
                &item,
                name.as_c_str(),
                &parent,
                name.as_c_str(),
                RenameFlags::NOREPLACE,
            ) {
                return Err(match errno {
                    Errno::EXIST => refuse(
                        "occupied",
                        "Something is at its path now; move that away first.",
                    ),
                    Errno::XDEV => refuse(
                        "other_mount",
                        "Its folder is on another mount now, so restoring it would copy it.",
                    ),
                    errno => resolve_refusal(errno),
                });
            }
            // Back in place, it's restored even if the index can't be written: the entry left in
            // the index names nothing in the holding folder now, so restore refuses it as gone and
            // the purge drops it. Writing the index first instead could leave the entry held and in
            // no index, if the rename then failed and the index couldn't be written back.
            entries.remove(at);
            if let Err(refusal) = self.write_held(&entries) {
                eprintln!(
                    "prompting-time: the storage helper can't write its holding folder's index: {}",
                    refusal.message
                );
            }
            self.tidy(&entry.folder);
            Ok(json!({
                "restored": {
                    "held_id": entry.held_id,
                    "path": original.to_string_lossy(),
                    "bytes": entry.bytes,
                    "files": entry.files,
                }
            }))
        }

        /// Deletes each held entry held `HOLD_FOR` before `now` or longer, as `remove` deletes:
        /// through the folder holding each file, never following a link, checking each file's
        /// device and inode just before its `unlinkat`. Each purge is a line in the removals file;
        /// one that fails stays held, to be tried again at the next purge.
        pub(super) fn purge(&self, now_ms: i64) {
            let _walk = self
                .walks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entries = match read_held(&self.held) {
                Ok(entries) => entries,
                Err(error) => {
                    eprintln!(
                        "prompting-time: the storage helper can't purge what it holds: {error}"
                    );
                    return;
                }
            };
            if !entries
                .iter()
                .any(|entry| entry.held_at + HOLD_FOR <= now_ms)
            {
                return;
            }
            let protected = self.protected();
            let mut kept = Vec::new();
            for entry in entries {
                if entry.held_at + HOLD_FOR > now_ms {
                    kept.push(entry);
                    continue;
                }
                let outcome = self.delete_held(&entry, &protected);
                let path = unhex(&entry.original).unwrap_or_default();
                let mut line = json!({
                    "t": now(), "plugin": entry.plugin, "verb": "purge", "held_id": entry.held_id,
                    "path": clip(&path.to_string_lossy()), "held_at": entry.held_at,
                });
                match &outcome {
                    Ok(()) => {
                        line["result"] = "allowed".into();
                        line["removed"] = json!({ "bytes": entry.bytes, "files": entry.files });
                        self.tidy(&entry.folder);
                    }
                    Err(refusal) => {
                        line["result"] = "refused".into();
                        line["refused"] = refusal.code.into();
                        line["message"] = clip(&refusal.message).into();
                        if refusal.code != "gone" {
                            kept.push(entry);
                        }
                    }
                }
                let mut text = line.to_string().into_bytes();
                text.push(b'\n');
                Self::write_line(&self.removals, &text);
            }
            if let Err(refusal) = self.write_held(&kept) {
                eprintln!(
                    "prompting-time: the storage helper can't write its holding folder's index: {}",
                    refusal.message
                );
            }
        }

        /// Deletes one held entry and everything below it.
        fn delete_held(
            &self,
            entry: &HeldEntry,
            protected: &HashSet<(u64, u64)>,
        ) -> Result<(), Refusal> {
            let (item, name, _) = self.held_item(entry)?;
            let stat = statat(&item, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW)
                .map_err(resolve_refusal)?;
            if identity(&stat) != (entry.dev, entry.ino) {
                return Err(changed());
            }
            if is_folder(&stat) {
                let folder = openat2(&item, name.as_c_str(), FOLDER, Mode::empty(), RESOLVE)
                    .map_err(resolve_refusal)?;
                if identity(&fstat(&folder).map_err(failed)?) != identity(&stat) {
                    return Err(changed());
                }
                empty(&folder, protected)?;
            }
            unlink_checked(&item, &name, identity(&stat), protected)
        }
    }

    impl Tally {
        /// Refuses a tree that holds something PT keeps, another mount, or folders deeper than
        /// the helper walks, before anything in it is removed or held.
        fn check(&self) -> Result<(), Refusal> {
            if self.holds_protected {
                return Err(refuse("protected", "Prompting Time keeps something in it."));
            }
            if self.holds_mount {
                return Err(refuse(
                    "other_mount",
                    "Another mount is inside it, which the helper never crosses.",
                ));
            }
            if self.too_deep {
                return Err(too_deep());
            }
            Ok(())
        }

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
        use eevee_os::spawn::Spawn;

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
            world_with(LogLimits::default())
        }

        /// The same, with its logs moving aside past `limits`.
        fn world_with(limits: LogLimits) -> World {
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
                held: data.join("held"),
                limits,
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

        /// Holds `path` with a fresh confirmation and returns the reply.
        fn hold(world: &World, path: &Path) -> Value {
            let id = world.id(path);
            let expect = world.confirm(&[&id]);
            world.ask(json!({ "verb": "hold", "id": id, "expect": expect }))
        }

        /// Restores `held_id` with a fresh confirmation and returns the reply.
        fn restore(world: &World, held_id: &str) -> Value {
            let expect = world.confirm(&[held_id]);
            world.ask(json!({ "verb": "restore", "held_id": held_id, "expect": expect }))
        }

        /// A cache folder with one file in `/tmp`.
        fn cache(world: &World, name: &str) -> PathBuf {
            let folder = world.tmp.join(name);
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("blob"), "cached").unwrap();
            folder
        }

        #[test]
        fn hold_moves_an_entry_into_the_holding_folder_and_indexes_it() {
            let world = world();
            let folder = cache(&world, "cache");
            let inode = fs::metadata(&folder).unwrap().ino();
            let reply = hold(&world, &folder);
            assert_eq!(reply["ok"], true, "{reply}");
            let held = &reply["held"];
            assert!(!folder.exists());
            assert_eq!(held["path"], folder.to_str().unwrap());
            assert!(held["bytes"].as_u64().unwrap() > 0);
            assert_eq!(held["files"], 2);
            let held_at = held["held_at"].as_i64().unwrap();
            assert_eq!(held["deletes_at"], held_at + HOLD_FOR);

            // In a folder of root's alone, by the same inode: a rename, not a copy.
            let holding = world.data.join("held");
            assert_eq!(fs::metadata(&holding).unwrap().mode() & 0o777, 0o700);
            let entries = read_held(&holding).unwrap();
            assert_eq!(entries.len(), 1);
            let entry = &entries[0];
            assert_eq!(entry.plugin, "cleaner");
            assert_eq!(entry.held_id, held["held_id"]);
            assert_eq!(unhex(&entry.original).unwrap(), folder);
            assert_eq!(entry.folder, format!("cleaner/{}/1", day(held_at)));
            let moved = holding.join(&entry.folder).join("cache");
            assert_eq!(fs::metadata(&moved).unwrap().ino(), inode);
            assert_eq!(fs::read_to_string(moved.join("blob")).unwrap(), "cached");
            assert_eq!(super::super::held_by(&holding, "cleaner").0, 1);

            // `held` lists it for this plugin, and the hold is in the removals file.
            let listed = world.ask(json!({ "verb": "held" }));
            assert_eq!(listed["entries"], json!([held]));
            let removals = fs::read_to_string(world.log.with_extension("removals.jsonl")).unwrap();
            assert!(removals.contains("\"verb\":\"hold\""), "{removals}");
        }

        #[test]
        fn a_held_entry_can_t_be_listed_removed_or_held_again_but_through_held() {
            let world = world();
            let folder = cache(&world, "cache");
            let old_id = world.id(&folder);
            assert_eq!(hold(&world, &folder)["ok"], true);
            let entry = read_held(&world.data.join("held")).unwrap().remove(0);
            let moved = world.data.join("held").join(&entry.folder).join("cache");

            // By its old id: nothing is there.
            for verb in ["remove", "hold"] {
                let expect = world.confirm(&[&old_id]);
                let asked = json!({ "verb": verb, "id": old_id, "expect": expect });
                assert_eq!(refused(&world.ask(asked)), "gone", "{verb}");
            }
            // By its path or an id of it in the holding folder: Prompting Time keeps it.
            let held_id = Id::of(
                &moved,
                &statat(rustix::fs::CWD, moved.as_path(), AtFlags::SYMLINK_NOFOLLOW).unwrap(),
            );
            for verb in ["remove", "hold"] {
                let expect = world.confirm(&[&held_id]);
                let asked = json!({ "verb": verb, "id": held_id, "expect": expect });
                assert_eq!(refused(&world.ask(asked)), "protected", "{verb}");
            }
            for path in [world.data.join("held"), moved.clone()] {
                let asked = json!({ "verb": "sizes", "path": path });
                assert_eq!(refused(&world.ask(asked)), "protected");
            }
            let listed = world.ask(json!({ "verb": "sizes", "path": world.data }));
            let holding = listed["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|listed| listed["path"] == world.data.join("held").to_str().unwrap())
                .unwrap();
            assert_eq!(holding["protected"], true);
            assert!(moved.join("blob").exists());
        }

        #[test]
        fn restore_puts_it_back_only_where_nothing_is() {
            let world = world();
            let folder = cache(&world, "cache");
            let inode = fs::metadata(&folder).unwrap().ino();
            let held_id = hold(&world, &folder)["held"]["held_id"]
                .as_str()
                .unwrap()
                .to_owned();

            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("new"), "made since").unwrap();
            assert_eq!(refused(&restore(&world, &held_id)), "occupied");
            assert_eq!(
                fs::read_to_string(folder.join("new")).unwrap(),
                "made since"
            );
            assert_eq!(read_held(&world.data.join("held")).unwrap().len(), 1);

            fs::remove_dir_all(&folder).unwrap();
            let reply = restore(&world, &held_id);
            assert_eq!(reply["ok"], true, "{reply}");
            assert_eq!(reply["restored"]["path"], folder.to_str().unwrap());
            assert_eq!(fs::metadata(&folder).unwrap().ino(), inode);
            assert_eq!(fs::read_to_string(folder.join("blob")).unwrap(), "cached");
            assert!(read_held(&world.data.join("held")).unwrap().is_empty());
            assert_eq!(world.ask(json!({ "verb": "held" }))["entries"], json!([]));
            // Its folders in the holding folder go with it.
            assert!(!world.data.join("held/cleaner").exists());
            assert_eq!(refused(&restore(&world, &held_id)), "gone");
        }

        #[test]
        fn a_damaged_index_refuses_hold_restore_and_purge_rather_than_lose_what_is_held() {
            let world = world();
            let folder = cache(&world, "cache");
            let held_id = hold(&world, &folder)["held"]["held_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let holding = world.data.join("held");
            let index = holding.join("index.json");
            fs::write(&index, "[{\"damaged").unwrap();

            let other = cache(&world, "other");
            assert_eq!(refused(&hold(&world, &other)), "failed");
            assert!(other.join("blob").exists());
            assert_eq!(refused(&restore(&world, &held_id)), "failed");
            assert_eq!(refused(&world.ask(json!({ "verb": "held" }))), "failed");
            world.helper.purge(now() + HOLD_FOR);
            // The index stays as it was, and so does what it held.
            assert_eq!(fs::read_to_string(&index).unwrap(), "[{\"damaged");
            assert!(
                fs::read_dir(holding.join("cleaner"))
                    .unwrap()
                    .next()
                    .is_some()
            );
            assert!(!folder.exists());
        }

        #[test]
        fn a_restore_whose_index_can_t_be_written_is_restored_and_purged_as_gone() {
            let world = world();
            let folder = cache(&world, "cache");
            let held_id = hold(&world, &folder)["held"]["held_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let holding = world.data.join("held");
            // `write_held` writes `index.json.tmp` first, which a folder there refuses.
            let blocker = holding.join("index.json.tmp");
            fs::create_dir(&blocker).unwrap();

            let reply = restore(&world, &held_id);
            assert_eq!(reply["ok"], true, "{reply}");
            assert_eq!(fs::read_to_string(folder.join("blob")).unwrap(), "cached");
            let left = read_held(&holding).unwrap();
            assert_eq!(left.len(), 1);
            assert_eq!(refused(&restore(&world, &held_id)), "gone");

            fs::remove_dir(&blocker).unwrap();
            world.helper.purge(left[0].held_at + HOLD_FOR);
            assert!(read_held(&holding).unwrap().is_empty());
            assert_eq!(fs::read_to_string(folder.join("blob")).unwrap(), "cached");
        }

        #[test]
        fn a_purge_deletes_only_what_was_held_seven_days_ago() {
            let world = world();
            let old = cache(&world, "old");
            let new = cache(&world, "new");
            assert_eq!(hold(&world, &old)["ok"], true);
            assert_eq!(hold(&world, &new)["ok"], true);
            let holding = world.data.join("held");
            let mut entries = read_held(&holding).unwrap();
            entries[0].held_at -= HOLD_FOR;
            world.helper.write_held(&entries).unwrap();
            let [old_entry, new_entry] = [entries[0].clone(), entries[1].clone()];

            world.helper.purge(now());
            let left = read_held(&holding).unwrap();
            assert_eq!(left, std::slice::from_ref(&new_entry));
            assert!(!holding.join(&old_entry.folder).exists());
            assert!(holding.join(&new_entry.folder).join("new/blob").exists());
            let removals = fs::read_to_string(world.log.with_extension("removals.jsonl")).unwrap();
            let purged: Vec<Value> = removals
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .filter(|line| line["verb"] == "purge")
                .collect();
            assert_eq!(purged.len(), 1, "{removals}");
            assert_eq!(purged[0]["held_id"], old_entry.held_id);
            assert_eq!(purged[0]["result"], "allowed");
            assert_eq!(purged[0]["removed"]["files"], 2);

            // A moment before its seventh day the other stays; at it, it goes.
            world.helper.purge(new_entry.held_at + HOLD_FOR - 1);
            assert_eq!(read_held(&holding).unwrap().len(), 1);
            world.helper.purge(new_entry.held_at + HOLD_FOR);
            assert!(read_held(&holding).unwrap().is_empty());
            assert!(!holding.join("cleaner").exists());
        }

        #[test]
        fn a_link_swapped_in_before_hold_is_refused() {
            let world = world();
            let folder = cache(&world, "cache");
            let id = world.id(&folder);
            let expect = world.confirm(&[&id]);
            let swap = || {
                fs::rename(&folder, world.tmp.join("cache-moved")).unwrap();
                symlink(world.data.join("secrets"), &folder).unwrap();
            };
            let reply =
                world.ask_swapping(json!({ "verb": "hold", "id": id, "expect": expect }), &swap);
            assert_eq!(refused(&reply), "changed");
            assert!(fs::symlink_metadata(&folder).unwrap().is_symlink());
            assert!(world.data.join("secrets/forge-key").exists());
            assert!(read_held(&world.data.join("held")).unwrap().is_empty());
            assert!(!world.data.join("held/cleaner").exists());

            // Swapped before it's asked: the link isn't what was listed.
            let expect = world.confirm(&[&id]);
            let asked = json!({ "verb": "hold", "id": id, "expect": expect });
            assert_eq!(refused(&world.ask(asked)), "changed");
        }

        #[test]
        fn a_hold_or_restore_confirmation_is_used_once() {
            let world = world();
            let folder = cache(&world, "cache");
            let id = world.id(&folder);
            let expect = world.confirm(&[&id]);
            let asked = json!({ "verb": "hold", "id": id, "expect": expect });
            let held_id = world.ask(asked.clone())["held"]["held_id"]
                .as_str()
                .unwrap()
                .to_owned();
            let back = world.confirm(&[&held_id]);
            let restoring = json!({ "verb": "restore", "held_id": held_id, "expect": back });
            assert_eq!(world.ask(restoring.clone())["ok"], true);
            // The same entry is back where it was, with the same id: the replay is refused.
            assert_eq!(world.id(&folder), id);
            assert_eq!(refused(&world.ask(asked)), "not_confirmed");
            assert!(folder.join("blob").exists());
            assert_eq!(refused(&world.ask(restoring)), "not_confirmed");
            for unconfirmed in [
                json!({ "verb": "hold", "id": id, "expect": "0".repeat(64) }),
                json!({ "verb": "restore", "held_id": "", "expect": back }),
            ] {
                assert_ne!(world.ask(unconfirmed)["ok"], true);
            }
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
            let world = world_with(TINY);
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
            let (replies, _root) = flood(world, b"{\"verb\":\"sizes\"}\n".to_vec()).await;
            assert_eq!(replies.len(), FLOOD);
            assert!(replies.iter().all(|reply| reply["refused"] == "no_access"));
            assert_eq!(fs::read_to_string(&log).unwrap(), record);
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
            under_cap(&refused_log, TINY.refused);
        }

        /// Logs that move aside past a few KiB, which a few hundred requests fill many times over.
        const TINY: LogLimits = LogLimits {
            record: 2048,
            removals: 2048,
            refused: 2048,
        };
        /// How many requests a flood sends: enough to fill a `TINY` log several times.
        const FLOOD: usize = 300;

        /// Sends `line` `FLOOD` times over one connection the helper serves, and returns the replies
        /// and the world's folder, which lasts as long as the caller keeps it.
        async fn flood(world: World, line: Vec<u8>) -> (Vec<Value>, tempfile::TempDir) {
            let World { _root, helper, .. } = world;
            let (client, server) = UnixStream::pair().unwrap();
            tokio::spawn(serve(server, Arc::new(helper)));
            let (mut read, mut write) = client.into_split();
            let writer = tokio::spawn(async move {
                write.write_all(&line.repeat(FLOOD)).await.unwrap();
                write.shutdown().await.unwrap();
            });
            let mut replies = String::new();
            read.read_to_string(&mut replies).await.unwrap();
            writer.await.unwrap();
            let replies = replies
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            (replies, _root)
        }

        /// The log at `path` moved aside at least once, and it and the copy beside it are within
        /// `cap`.
        fn under_cap(path: &Path, cap: u64) {
            let mut rotated = path.as_os_str().to_owned();
            rotated.push(".1");
            assert!(fs::metadata(path).unwrap().len() <= cap);
            assert!(
                fs::metadata(&rotated).unwrap().len() <= cap,
                "it moved aside"
            );
        }

        /// A plugin allowed the helper floods it with cheap allowed requests after removing
        /// something, as one hiding its removals would: its removal stays, since removals have a
        /// file of their own that only a confirmed `remove` writes.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn a_plugin_s_own_flood_of_allowed_requests_leaves_its_removals() {
            let world = world_with(TINY);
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
            let log = world.log.clone();
            let (replies, _root) = flood(world, line).await;
            assert_eq!(replies.len(), FLOOD);
            assert!(replies.iter().all(|reply| reply["ok"] == true));
            // The record moved aside many times over; the removals didn't move.
            under_cap(&log, TINY.record);
            assert!(!fs::read_to_string(&log).unwrap().contains("\"removed\""));
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
        }

        /// A plugin replays the `remove` the user confirmed, with an empty id that every text
        /// contains, as one pushing its removals out would: each is refused as a bad request and
        /// logged with the refusals, and the removal stays.
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn replaying_a_confirmed_remove_leaves_the_removal() {
            let world = world_with(TINY);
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
            let log = world.log.clone();
            let refused_log = world.log.with_extension("refused.jsonl");
            let (replies, _root) = flood(world, line).await;
            assert_eq!(replies.len(), FLOOD);
            assert!(
                replies
                    .iter()
                    .all(|reply| reply["refused"] == "bad_request")
            );
            assert_eq!(fs::read_to_string(&removals_log).unwrap(), removals);
            assert_eq!(fs::read_to_string(&log).unwrap(), record);
            under_cap(&refused_log, TINY.refused);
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
                held: root.path().join(format!("{above}.held")),
                limits: LogLimits::default(),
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
                .spawn_locked()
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

#[cfg(test)]
mod tests {
    use super::{held_index, read_held};

    #[test]
    fn a_missing_index_holds_nothing_but_a_damaged_or_unreadable_one_is_an_error() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(read_held(folder.path()), Ok(Vec::new()));

        std::fs::write(held_index(folder.path()), "[{\"damaged").unwrap();
        let error = read_held(folder.path()).unwrap_err();
        assert!(error.contains("index.json"), "{error}");

        std::fs::remove_file(held_index(folder.path())).unwrap();
        std::fs::create_dir(held_index(folder.path())).unwrap();
        assert!(read_held(folder.path()).is_err());
    }
}
