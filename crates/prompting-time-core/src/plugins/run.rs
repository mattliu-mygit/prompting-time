//! Running a plugin's programs: commands PT runs to their end and reads, the start command PT keeps
//! running, and the check for a copy that already holds the plugin's run lock.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use notify::Watcher;
use prompting_time_plugin::RUN_LOCK;
use prompting_time_plugin::run_lock::runs_program;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{Notify, watch};

use super::PluginError;
use super::user::{self, PluginUser};
use crate::owned_process::OwnedProcess;
use crate::providers::child_path;
use crate::spawn::TokioSpawn;

/// How long a plugin's process group gets to clean up after SIGTERM before PT kills it, when PT
/// quits or replaces the plugin. A review's teardown that takes longer is cut short; raise this if
/// plugins report half-finished cleanups.
pub(crate) const STOP_GRACE: Duration = Duration::from_secs(5);
/// The most of a command's stdout PT keeps, from its start, where JSON results begin. A page's
/// `call` gets this output back whole or not at all, and the window holds several copies of it at
/// once (the bytes, the IPC message, the JavaScript string, the parsed value, and the copy posted
/// to the page), so this bounds what one action costs the window: in Node, 8 MiB of JSON taking
/// those steps briefly used about 50 MiB of heap and 76 ms. Raise it if a plugin's page needs a
/// larger reply; a page that needs much more should read its data in parts.
pub const ACTION_OUTPUT_LIMIT: u32 = 8 * 1024 * 1024;
/// The most of a command's stderr PT keeps, from its end, which holds the reason it failed.
const STDERR_LIMIT: u64 = 1024 * 1024;
/// The end of the start command's log PT keeps when the command exits.
pub(crate) const EXIT_LOG_LIMIT: u64 = 4 * 1024;
/// The variable that names the file an action may write its current step to, such as "Committing
/// fix 2 of 4", which the confirmation shows while the action runs.
pub(crate) const PROGRESS_VARIABLE: &str = "PROMPTING_TIME_PROGRESS";
/// How often PT reads an action's progress file even when no change was reported, in case the
/// watch on its folder missed one or could not start.
const PROGRESS_POLL: Duration = Duration::from_millis(250);
/// The most characters of an action's progress line PT passes on; a step is a few words.
const PROGRESS_LIMIT: usize = 200;

/// `program` with `args`, run in the plugin's folder, with the PATH PT gives every CLI it starts,
/// the XDG state home PT watches, so the plugin and PT agree on its state folder, and the XDG cache
/// home, and without the `withheld` variables of PT's own environment. With a `user`, as that user, through eevee's
/// switch, with its home as HOME.
pub(crate) fn plugin_command(
    program: &Path,
    args: &[String],
    folder: &Path,
    state_home: &Path,
    cache_home: &Path,
    withheld: &[&str],
    user: Option<&PluginUser>,
) -> Command {
    let mut command = match user {
        None => {
            let mut command = Command::new(program);
            command.args(args);
            command
        }
        Some(user) => {
            let mut argv = vec![program.to_string_lossy().into_owned()];
            argv.extend_from_slice(args);
            let argv = eevee::user::as_user(user.uid, &[], &argv);
            let mut command = Command::new(&argv[0]);
            command.args(&argv[1..]).env("HOME", &user.home);
            command
        }
    };
    command
        .current_dir(folder)
        .env("PATH", child_path())
        .env("XDG_STATE_HOME", state_home)
        .env("XDG_CACHE_HOME", cache_home);
    for name in withheld {
        command.env_remove(name);
    }
    command
}

pub(crate) struct Finished {
    pub(crate) status: ExitStatus,
    /// The start of what the command printed, at most `ACTION_OUTPUT_LIMIT` bytes.
    pub(crate) stdout: Vec<u8>,
    /// Whether the command printed more than `stdout` holds.
    pub(crate) stdout_truncated: bool,
    pub(crate) stderr: Vec<u8>,
}

/// Runs `command` in its own process group until it exits, or until PT starts quitting, which stops
/// the group. Its output goes to unlinked files in `scratch` rather than pipes, so a large output
/// never blocks it, and a descendant that keeps a stream open cannot hold up the result. The files
/// belong to `owner`, the user the command runs as, if not PT's.
pub(crate) async fn run_to_end(
    mut command: Command,
    scratch: &Path,
    mut quitting: watch::Receiver<bool>,
    owner: Option<u32>,
) -> Result<Finished, PluginError> {
    let program = Path::new(command.as_std().get_program()).to_path_buf();
    let context = |what: &str| format!("{what} {}", program.display());
    let io_error = |what: &str| {
        let context = context(what);
        move |source| PluginError::Io { context, source }
    };
    let mut stdout = scratch_file(scratch).map_err(io_error("could not capture the output of"))?;
    let mut stderr = scratch_file(scratch).map_err(io_error("could not capture the output of"))?;
    user::give_output(&stdout, owner)
        .and_then(|()| user::give_output(&stderr, owner))
        .map_err(io_error("could not capture the output of"))?;
    command
        .stdin(Stdio::null())
        .stdout(
            stdout
                .try_clone()
                .map_err(io_error("could not capture the output of"))?,
        )
        .stderr(
            stderr
                .try_clone()
                .map_err(io_error("could not capture the output of"))?,
        );
    let mut process = OwnedProcess::spawn(&mut command).map_err(io_error("could not start"))?;
    drop(command);
    let status = tokio::select! {
        status = process.wait() => status.map_err(io_error("could not wait for"))?,
        // The watch's guard is dropped inside, so it is never held across the stop below.
        () = async { let _ = quitting.wait_for(|quitting| *quitting).await; } => {
            process.stop(STOP_GRACE).await.map_err(io_error("could not stop"))?;
            return Err(PluginError::Quitting);
        }
    };
    let ((stdout, stdout_truncated), stderr) = tokio::task::spawn_blocking(move || {
        Ok::<_, io::Error>((
            read_head(&mut stdout, u64::from(ACTION_OUTPUT_LIMIT))?,
            read_tail(&mut stderr, STDERR_LIMIT)?,
        ))
    })
    .await
    .map_err(|_| PluginError::Io {
        context: context("could not read the output of"),
        source: io::Error::other("the reading task stopped"),
    })?
    .map_err(io_error("could not read the output of"))?;
    Ok(Finished {
        status,
        stdout,
        stdout_truncated,
        stderr,
    })
}

/// The progress file of one action run, `progress` in a folder of its own in `scratch`, so the
/// temporary file a plugin renames over it goes away with it. Dropping it removes the folder.
pub(crate) struct ProgressFile {
    folder: PathBuf,
    /// The user the action runs as, who owns the folder, if not PT's.
    owner: Option<u32>,
}

impl ProgressFile {
    pub(crate) fn create(scratch: &Path, owner: Option<u32>) -> io::Result<Self> {
        let folder = scratch.join(format!("progress-{}", uuid::Uuid::now_v7()));
        fs::create_dir(&folder)?;
        let progress = Self { folder, owner };
        if let Some(uid) = owner {
            user::own_folder(&progress.folder, uid)?;
        }
        Ok(progress)
    }

    /// Where the action may write its progress; nothing is there until it does.
    pub(crate) fn path(&self) -> PathBuf {
        self.folder.join("progress")
    }

    /// Runs `run` to its end, reading the progress file each time the system reports a change in
    /// its folder, and every `PROGRESS_POLL` besides, and passing each line that differs from the
    /// last one to `report`.
    pub(crate) async fn watch<T>(
        &self,
        run: impl Future<Output = T>,
        report: &(dyn Fn(String) + Sync),
    ) -> T {
        self.watch_every(PROGRESS_POLL, run, report).await
    }

    /// `watch`, reading the file every `poll` besides; a test passes a poll too long to matter.
    async fn watch_every<T>(
        &self,
        poll: Duration,
        run: impl Future<Output = T>,
        report: &(dyn Fn(String) + Sync),
    ) -> T {
        let path = self.path();
        // A step that the plugin replaces before PT reads it is still lost, as the file holds only
        // the latest one; reading on each change shrinks that window from the poll's 250 ms to the
        // time the system takes to report the change. A burst of changes leaves one stored permit,
        // so it costs one read, and a change during a read leaves a permit for the next one.
        let changed = Arc::new(Notify::new());
        // Without a watch, such as when the system refuses one, the poll alone reads the file.
        let _watcher = watch_folder(&self.folder, Arc::clone(&changed)).ok();
        let mut ticks = tokio::time::interval(poll);
        let mut last = None;
        tokio::pin!(run);
        loop {
            tokio::select! {
                output = &mut run => return output,
                _ = changed.notified() => {}
                _ = ticks.tick() => {}
            }
            if let Some(line) = read_progress(&path, self.owner).await
                && last.as_ref() != Some(&line)
            {
                report(line.clone());
                last = Some(line);
            }
        }
    }
}

/// Watches `folder`, the progress file's own, and wakes `changed` on every change in it. An error
/// from the watch wakes it too, so the file is read at once.
fn watch_folder(folder: &Path, changed: Arc<Notify>) -> notify::Result<notify::RecommendedWatcher> {
    let mut watcher = notify::RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            if !matches!(&event, Ok(event) if matches!(event.kind, notify::EventKind::Access(_))) {
                changed.notify_one();
            }
        },
        notify::Config::default().with_follow_symlinks(false),
    )?;
    watcher.watch(folder, notify::RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

impl Drop for ProgressFile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// The first line of the progress file, trimmed and cut to `PROGRESS_LIMIT` characters; None when
/// the file is missing or blank. A file `user::open_own` refuses, such as a pipe, or, with an
/// `owner`, a link or another user's file, counts as missing.
async fn read_progress(path: &Path, owner: Option<u32>) -> Option<String> {
    let file = tokio::fs::File::from_std(user::open_own(path, owner).ok()?);
    let mut bytes = Vec::new();
    // Four bytes per character is the most UTF-8 takes, so this holds any line PT passes on.
    file.take(PROGRESS_LIMIT as u64 * 4)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    progress_line(&bytes)
}

fn progress_line(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.trim().lines().next()?.trim();
    Some(line.chars().take(PROGRESS_LIMIT).collect())
}

/// Starts the start command in its own process group, writing its output to `log`, which each start
/// empties and gives to `owner`, the user the command runs as, if not PT's.
pub(crate) fn spawn_start(
    mut command: Command,
    log: &Path,
    owner: Option<u32>,
) -> io::Result<OwnedProcess> {
    let file = File::create(log)?;
    user::give_output(&file, owner)?;
    command
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file);
    OwnedProcess::spawn(&mut command)
}

/// The last `limit` bytes of the start command's log, from its first whole line, and whether the
/// file holds more. Empty when the file cannot be read, such as before the first start, or isn't a
/// regular file.
pub(crate) fn log_tail(log: &Path, limit: u64) -> (String, bool) {
    // A plugin can put no link or pipe in PT's folder, where the log is, so its owner isn't checked.
    let Ok(mut file) = user::open_own(log, None) else {
        return (String::new(), false);
    };
    let length = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    let Ok(tail) = read_tail(&mut file, limit) else {
        return (String::new(), false);
    };
    let truncated = length > limit;
    let text = String::from_utf8_lossy(&tail);
    let whole_lines = match text.split_once('\n') {
        Some((_, rest)) if truncated => rest,
        _ => &text,
    };
    (whole_lines.trim().to_owned(), truncated)
}

/// The process holding `<state folder>/run.lock/pid`, the lock a running start command holds,
/// when that process is alive and still runs `start_program`: a plugin's start command applies
/// the same rule to a lock it finds (`prompting_time_plugin::run_lock`), since a lock outlives a
/// `kill -9`, and its process ID can later belong to any program. It reads the lock without the
/// guard a taker holds: the pid is written last, whole, so a lock still being made has none. The pid file is read as `user::open_own` opens it for `owner`, the
/// plugin's user, if not PT's.
pub(crate) async fn run_lock_holder(
    state_dir: &Path,
    start_program: &str,
    owner: Option<u32>,
) -> Option<u32> {
    let file = user::open_own(&state_dir.join(RUN_LOCK).join("pid"), owner).ok()?;
    let mut text = String::new();
    // A pid has at most 10 digits.
    tokio::fs::File::from_std(file)
        .take(64)
        .read_to_string(&mut text)
        .await
        .ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    if pid <= 1 {
        return None;
    }
    let output = Command::new("ps")
        .args([OsStr::new("-o"), OsStr::new("command="), OsStr::new("-p")])
        .env("PATH", child_path())
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output_locked()
        .await
        .ok()?;
    runs_program(
        String::from_utf8_lossy(&output.stdout).trim(),
        start_program,
    )
    .then_some(pid)
}

fn scratch_file(scratch: &Path) -> io::Result<File> {
    let path = scratch.join(format!("output-{}", uuid::Uuid::now_v7()));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    // The open file stays usable without its name, so nothing is left to clean up.
    fs::remove_file(&path)?;
    Ok(file)
}

/// The first `limit` bytes of `file`, and whether it holds more.
fn read_head(file: &mut File, limit: u64) -> io::Result<(Vec<u8>, bool)> {
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok((bytes, length > limit))
}

fn read_tail(file: &mut File, limit: u64) -> io::Result<Vec<u8>> {
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(limit)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::process::{Child, Command as StdCommand};

    use super::user::tests::{fifo, promptly};
    use super::*;
    use eevee_os::spawn::Spawn;

    struct Killed(Child);

    impl Drop for Killed {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn lock(state_dir: &Path, pid: u32) {
        fs::create_dir_all(state_dir.join("run.lock")).unwrap();
        fs::write(state_dir.join("run.lock/pid"), pid.to_string()).unwrap();
    }

    #[test]
    fn a_plugin_command_runs_as_its_user_with_its_home_through_eevees_switch() {
        let get = |command: &Command| {
            let command = command.as_std();
            let envs: Vec<(String, Option<String>)> = (command.get_envs())
                .map(|(name, value)| {
                    let text = |text: &OsStr| text.to_string_lossy().into_owned();
                    (text(name), value.map(text))
                })
                .collect();
            let argv: Vec<String> = std::iter::once(command.get_program())
                .chain(command.get_args())
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            (argv, envs, command.get_current_dir().map(Path::to_path_buf))
        };
        let program = Path::new("/data/plugins/fake/bin/run");
        let args = ["--json".to_owned()];
        let folder = Path::new("/data/plugins/fake");
        let state = Path::new("/data/state");
        let cache = Path::new("/var/cache/prompting-time/plugins");
        let withheld = ["PT_BEARER_TOKEN"];

        let (argv, envs, dir) = get(&plugin_command(
            program, &args, folder, state, cache, &withheld, None,
        ));
        assert_eq!(argv, ["/data/plugins/fake/bin/run", "--json"]);
        assert!(!envs.iter().any(|(name, _)| name == "HOME"), "{envs:?}");
        assert_eq!(dir.as_deref(), Some(folder));

        let user = PluginUser {
            uid: 20001,
            home: PathBuf::from("/data/plugins/fake.home"),
        };
        let (argv, envs, dir) = get(&plugin_command(
            program,
            &args,
            folder,
            state,
            cache,
            &withheld,
            Some(&user),
        ));
        let switched = eevee::user::as_user(
            20001,
            &[],
            &[program.display().to_string(), "--json".to_owned()],
        );
        assert_eq!(argv, switched);
        assert_eq!(&argv[..2], ["perl", "-e"]);
        assert_eq!(
            &argv[argv.len() - 3..],
            ["20001", "/data/plugins/fake/bin/run", "--json"]
        );
        assert_eq!(dir.as_deref(), Some(folder));
        for (name, value) in [
            ("HOME", Some("/data/plugins/fake.home")),
            ("XDG_STATE_HOME", Some("/data/state")),
            ("XDG_CACHE_HOME", Some("/var/cache/prompting-time/plugins")),
            ("PT_BEARER_TOKEN", None),
        ] {
            assert!(
                envs.contains(&(name.to_owned(), value.map(str::to_owned))),
                "{name}: {envs:?}"
            );
        }
    }

    /// Each step is written as the contract asks, and the next only once PT reported it. With a poll
    /// too long to matter, only the watch on the folder can read them, so this fails without it.
    #[tokio::test]
    async fn each_change_to_the_progress_file_is_read_without_waiting_for_the_poll() {
        let scratch = tempfile::tempdir().unwrap();
        let progress = ProgressFile::create(scratch.path(), None).unwrap();
        let path = progress.path();
        let (reported, mut heard) = tokio::sync::mpsc::unbounded_channel();
        let steps = ["Committing fix 1 of 2", "Committing fix 2 of 2", "Pushing"];
        let run = async {
            for step in steps {
                let temporary = path.with_extension("tmp");
                fs::write(&temporary, format!("{step}\n")).unwrap();
                fs::rename(&temporary, &path).unwrap();
                assert_eq!(heard.recv().await.as_deref(), Some(step));
            }
        };
        let report = |line| reported.send(line).unwrap();
        let watched = progress.watch_every(Duration::from_secs(3600), run, &report);
        // Only a bound on a failing run, which would otherwise wait forever.
        tokio::time::timeout(Duration::from_secs(30), watched)
            .await
            .expect("every step was read as it was written");
    }

    #[test]
    fn a_progress_line_is_the_first_line_trimmed_and_cut_short() {
        assert_eq!(
            progress_line(b"  Committing fix 2 of 4  \nleft out\n").as_deref(),
            Some("Committing fix 2 of 4")
        );
        assert_eq!(progress_line(b" \n\t").as_deref(), None);
        assert_eq!(
            progress_line("é".repeat(300).as_bytes()),
            Some("é".repeat(PROGRESS_LIMIT))
        );
    }

    #[test]
    fn a_pipe_where_pt_reads_the_run_lock_progress_or_log_is_refused_at_once() {
        let root = tempfile::tempdir().unwrap();
        let uid = fs::metadata(root.path()).unwrap().uid();
        let state_dir = root.path().join("state");
        fs::create_dir_all(state_dir.join("run.lock")).unwrap();
        let progress = root.path().join("progress");
        let log = root.path().join("fake.log");
        for path in [&state_dir.join("run.lock/pid"), &progress, &log] {
            fifo(path);
        }
        let read = promptly(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let mut read = Vec::new();
                for owner in [None, Some(uid)] {
                    read.push((
                        run_lock_holder(&state_dir, "sh", owner).await,
                        read_progress(&progress, owner).await,
                    ));
                }
                (read, log_tail(&log, EXIT_LOG_LIMIT))
            })
        });
        assert_eq!(read, (vec![(None, None); 2], (String::new(), false)));
    }

    #[tokio::test]
    async fn a_link_at_the_run_lock_or_progress_is_followed_only_on_the_mac() {
        let root = tempfile::tempdir().unwrap();
        let uid = fs::metadata(root.path()).unwrap().uid();
        // This test's own process holds the lock: a live process that runs its program.
        let program = std::env::current_exe().unwrap();
        let program = program.file_name().unwrap().to_str().unwrap();
        let pid = root.path().join("pid");
        fs::write(&pid, std::process::id().to_string()).unwrap();
        let state_dir = root.path().join("state");
        fs::create_dir_all(state_dir.join("run.lock")).unwrap();
        std::os::unix::fs::symlink(&pid, state_dir.join("run.lock/pid")).unwrap();
        let line = root.path().join("line");
        fs::write(&line, "Committing fix 1 of 2\n").unwrap();
        let progress = root.path().join("progress");
        std::os::unix::fs::symlink(&line, &progress).unwrap();

        assert_eq!(
            run_lock_holder(&state_dir, program, None).await,
            Some(std::process::id())
        );
        assert_eq!(run_lock_holder(&state_dir, program, Some(uid)).await, None);
        assert_eq!(
            read_progress(&progress, None).await.as_deref(),
            Some("Committing fix 1 of 2")
        );
        assert_eq!(read_progress(&progress, Some(uid)).await, None);
    }

    #[tokio::test]
    async fn the_run_lock_holder_is_a_live_process_running_the_start_program() {
        let root = tempfile::tempdir().unwrap();
        let state_dir = root.path().join("state");
        assert_eq!(
            run_lock_holder(&state_dir, "fake-run", None).await,
            None,
            "no lock"
        );

        // A script under a folder whose name holds a space, as Application Support's does.
        let script = root.path().join("Application Support/bin/fake-run");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let holder = Killed(StdCommand::new(&script).spawn_locked().unwrap());
        lock(&state_dir, holder.0.id());
        assert_eq!(
            run_lock_holder(&state_dir, "fake-run", None).await,
            Some(holder.0.id())
        );
        assert_eq!(run_lock_holder(&state_dir, "other-run", None).await, None);

        // A reused process ID whose command line merely contains the program's name.
        let reused = Killed(
            StdCommand::new("/bin/sh")
                .args(["-c", "sleep 30", "fake-run-helper"])
                .spawn_locked()
                .unwrap(),
        );
        lock(&state_dir, reused.0.id());
        assert_eq!(run_lock_holder(&state_dir, "fake-run", None).await, None);

        for pid in ["1", "0", "not a pid"] {
            fs::write(state_dir.join("run.lock/pid"), pid).unwrap();
            assert_eq!(
                run_lock_holder(&state_dir, "launchd", None).await,
                None,
                "{pid}"
            );
        }
    }
}
