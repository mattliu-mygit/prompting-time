//! The cloud instance's upkeep on CoreWeave, through `pt-cloud`: it snapshots its data folder every
//! hour that something it keeps changed and deletes the snapshots it no longer keeps, and replaces
//! itself with a successor restored from a fresh snapshot on day 28 of CoreWeave's 30-day limit, or
//! when `prompting-time-server upgrade` asks for another image.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{DirBuilder, Permissions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prompting_time_api::{Host, WriteHold, remove_abandoned_uploads};
use prompting_time_core::plugins::PluginProcess;
use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, timeout};

use crate::slack::Slack;

/// How long the instance runs before replacing itself: two days inside CoreWeave's 30.
pub const REPLACE_AFTER: Duration = Duration::from_secs(28 * 24 * 60 * 60);
/// How long `pt-cloud snapshot` may take: CoreWeave's 10 minutes to store it, and starting Node.
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long `pt-cloud replace` may take: a snapshot, starting the successor, and its health check.
const REPLACE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long `pt-cloud delete` may take.
const DELETE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How long one prune's `pt-cloud snapshot-delete`s may take together; the snapshots left wait for
/// the next prune.
const PRUNE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How many of the newest snapshots a prune keeps, the newest among them: a day of hourly ones.
pub const KEEP_NEWEST: usize = 24;
/// How many days back, today included, a prune keeps each day's newest snapshot (in UTC).
pub const KEEP_DAYS: u64 = 7;
/// How long a replacement lets running and queued turns end before it interrupts them: most turns
/// end well within it, and with `REPLACE_TIMEOUT`, the deletion and the snapshot after a failure,
/// an attempt takes at most about 80 minutes, so day 28 still leaves some 35 attempts before
/// CoreWeave's day 30. Requests that change a conversation are refused meanwhile, as during the
/// rest of the replacement, but answers to approvals and interrupts, which help turns end
/// (`Host::hold_writes_to_replace`).
pub const TURNS_WAIT: Duration = Duration::from_secs(30 * 60);
/// The longest line an `upgrade` request may send, its newline included.
const MAX_UPGRADE_LINE: usize = 4096;
/// Where the server records when its sandbox started, under its data folder.
const STARTED_FILE: &str = "sandbox-started.json";
/// Where the server records the snapshots it made, under its data folder.
const SNAPSHOTS_FILE: &str = "snapshots.json";
/// What under the data folder changes with nothing a snapshot needs, which its fingerprint leaves
/// out, a leading `*` standing for the start of a name: the record of the snapshots; the
/// database's log and its index, which the checkpoint before each fingerprint empties into the
/// database's file; plugins' logs; and in eevee's stores (`XDG_STATE_HOME` is `/data/state`) the
/// clones eevee kept there before the instance set `[stores] clones` outside the data folder, and
/// the report of the stores in use and eviction's requests, which each sync writes again. A path
/// that stops matching only costs snapshots.
const UNTRACKED: &[&str] = &[
    SNAPSHOTS_FILE,
    "prompting-time.sqlite3-wal",
    "prompting-time.sqlite3-shm",
    "plugins/*.log",
    "state/eevee/stores/usage",
    "state/eevee/stores/requests",
    "state/eevee/stores/repos/*/clone",
    "state/eevee/stores/repos/*/*/clone",
];
const DAY: u64 = 24 * 60 * 60;

/// What the upkeep runs `pt-cloud` with, and the sandbox it keeps.
pub struct Upkeep {
    /// The program that runs `pt-cloud`, and its arguments before `pt-cloud`'s own: `node` and
    /// `pt-cloud.mjs` in the image.
    pub program: OsString,
    pub args: Vec<OsString>,
    /// The Forge API key `pt-cloud` gets as `WANDB_API_KEY`.
    pub forge_key: Option<String>,
    /// This sandbox's ID, which CoreWeave sets as `CW_SANDBOX_ID`.
    pub sandbox_id: String,
    /// The image a day-28 successor runs: this instance's own, when it knows it.
    pub image: Option<String>,
    /// `pt-cloud replace`'s options besides `--from` and `--image`.
    pub sandbox: Vec<String>,
    /// When the instance replaces itself unasked.
    pub replace_at: SystemTime,
    /// How often it snapshots, and how soon it tries a failed replacement again: an hour.
    pub every: Duration,
    /// How long a replacement lets running and queued turns end before it interrupts them:
    /// `TURNS_WAIT`.
    pub turns_wait: Duration,
    /// The Slack bot, whose socket a replacement closes before the successor opens its own.
    pub slack: Option<Arc<Slack>>,
    /// The data folder, which holds the record of the snapshots the instance made.
    pub data: PathBuf,
    /// The snapshot this instance's data folder was restored from, which `pt-cloud replace` names
    /// in `RESTORED_FROM_SNAPSHOT`: kept until this instance's own replacement succeeded, after
    /// which its successor prunes it as any other.
    pub restored_from: Option<String>,
}

/// The successor `pt-cloud replace` started, as it printed it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Successor {
    pub sandbox_id: String,
    pub url: String,
}

/// A replacement that succeeded. Its hold keeps writes refused until the process ends, so nothing
/// lands here that the successor's snapshot lacks.
pub struct Replaced {
    pub successor: Successor,
    pub hold: WriteHold,
}

/// An `upgrade` request: the successor's image, and where the outcome goes.
pub struct Upgrade {
    pub image: String,
    pub reply: oneshot::Sender<Result<Successor, String>>,
}

#[derive(Deserialize)]
struct Snapshot {
    snapshot_id: String,
}

/// What the data folder held as a walk read it, but `UNTRACKED`: two equal ones mean nothing a
/// snapshot needs changed between them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fingerprint(u64);

/// A snapshot `Upkeep::snapshot` took: its ID, and the data folder's fingerprint just before,
/// None when the walk failed.
pub struct Taken {
    pub id: String,
    pub fingerprint: Option<Fingerprint>,
}

/// A snapshot the instance made, as its record in the data folder keeps it. A successor restores
/// its predecessor's record with the data folder.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Made {
    pub id: String,
    /// When it was taken, in seconds since the Unix epoch.
    pub taken: u64,
    pub why: Why,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    Hourly,
    Replacement,
}

impl Upkeep {
    /// Snapshots, when the data folder changed since the last snapshot, and prunes every `every`
    /// until `replace_at`, then replaces the instance, whose snapshot it always takes, trying again
    /// each `every` until it succeeds and snapshotting after each failure; replaces it at once for
    /// each upgrade. Answers once a replacement succeeded, holding writes; a failed one
    /// leaves this instance running as before.
    pub async fn run(&self, host: &Host, mut upgrades: mpsc::Receiver<Upgrade>) -> Replaced {
        // The predecessor recorded it only after its snapshot, so this copy of the record lacks it.
        if let Some(id) = &self.restored_from {
            self.record(id, Why::Replacement);
        }
        // Counted from the end of each attempt, which can take longer than `every`.
        let mut next = Instant::now() + self.every;
        // None until this process took a snapshot, so its first hour always takes one.
        let mut last = None;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(next) => {
                    let due = SystemTime::now() >= self.replace_at;
                    match (due, &self.image) {
                        (true, Some(image)) => match self.replace(host, image).await {
                            Ok(replaced) => return replaced,
                            Err(error) => {
                                eprintln!(
                                    "prompting-time-server: replacing this instance failed, so it tries again in {} minutes: {error}",
                                    self.every.as_secs() / 60
                                );
                                // `pt-cloud replace` may have failed before its own snapshot.
                                self.hourly(host, &mut last).await;
                            }
                        },
                        _ => {
                            if due {
                                eprintln!(
                                    "prompting-time-server: this instance is due for replacement, but doesn't know its image; run `prompting-time-server upgrade --image <ref>`"
                                );
                            }
                            self.hourly(host, &mut last).await;
                        }
                    }
                    next = Instant::now() + self.every;
                }
                Some(upgrade) = upgrades.recv() => match self.replace(host, &upgrade.image).await {
                    Ok(replaced) => {
                        let _ = upgrade.reply.send(Ok(replaced.successor.clone()));
                        return replaced;
                    }
                    Err(error) => {
                        let _ = upgrade.reply.send(Err(error));
                    }
                },
            }
        }
    }

    /// Removes the plugin uploads abandoned a day ago, so no snapshot keeps them; snapshots the data
    /// folder unless it holds what it did at `last`, the fingerprint of the last snapshot, which it
    /// updates; then prunes the snapshots made before.
    async fn hourly(&self, host: &Host, last: &mut Option<Fingerprint>) {
        if let Ok(plugins) = host.handler().plugins() {
            remove_abandoned_uploads(plugins);
        }
        match self.snapshot(host, *last).await {
            Ok(taken) => {
                if let Some(taken) = taken {
                    *last = taken.fingerprint;
                }
                self.prune().await;
            }
            Err(error) => eprintln!("prompting-time-server: the hourly snapshot failed: {error}"),
        }
    }

    /// Holds writes, checkpoints the database, and unless the data folder's fingerprint is `last`,
    /// snapshots it and records the snapshot; answers it, or None when it took none. Writes resume
    /// however it ends.
    pub async fn snapshot(
        &self,
        host: &Host,
        last: Option<Fingerprint>,
    ) -> Result<Option<Taken>, String> {
        let mut hold = host.hold_writes().await;
        hold.checkpoint().await.map_err(|error| error.message)?;
        let data = self.data.clone();
        let fingerprint = tokio::task::spawn_blocking(move || fingerprint(&data))
            .await
            .ok()
            .flatten();
        if fingerprint.is_some() && fingerprint == last {
            return Ok(None);
        }
        let taken: Snapshot = self
            .pt_cloud(
                &["snapshot", "--sandbox", &self.sandbox_id],
                SNAPSHOT_TIMEOUT,
            )
            .await?;
        self.record(&taken.snapshot_id, Why::Hourly);
        Ok(Some(Taken {
            id: taken.snapshot_id,
            fingerprint,
        }))
    }

    /// Adds the snapshot `id`, taken now, to the record, unless it's there already. A failure is
    /// only logged, and leaves the snapshot unpruned.
    fn record(&self, id: &str, why: Why) {
        let recorded = recorded_snapshots(&self.data).and_then(|mut snapshots| {
            if snapshots.iter().any(|made| made.id == id) {
                return Ok(());
            }
            snapshots.push(Made {
                id: id.to_owned(),
                taken: unix_now(),
                why,
            });
            write_snapshots(&self.data, &snapshots)
        });
        if let Err(error) = recorded {
            eprintln!(
                "prompting-time-server: can't record the snapshot {id}, so it's never deleted: {error}"
            );
        }
    }

    /// Deletes the recorded snapshots that `KEEP_NEWEST`, `KEEP_DAYS` and `restored_from` no longer
    /// keep, oldest first, for up to `PRUNE_TIMEOUT`, and drops each that `pt-cloud` deleted or
    /// found gone from the record. One that fails stays recorded, so the next prune tries again.
    /// A record it can't read deletes nothing.
    pub async fn prune(&self) {
        let mut snapshots = match recorded_snapshots(&self.data) {
            Ok(snapshots) => snapshots,
            Err(error) => {
                eprintln!("prompting-time-server: pruning snapshots failed: {error}");
                return;
            }
        };
        let doomed = to_prune(&snapshots, unix_now(), self.restored_from.as_deref());
        if doomed.is_empty() {
            return;
        }
        let deadline = Instant::now() + PRUNE_TIMEOUT;
        let mut deleted = HashSet::new();
        for id in doomed {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            match self
                .pt_cloud::<IgnoredAny>(&["snapshot-delete", "--snapshot", &id], left)
                .await
            {
                Ok(_) => {
                    deleted.insert(id);
                }
                Err(error) => eprintln!(
                    "prompting-time-server: deleting the snapshot {id} failed, so the next prune tries again: {error}"
                ),
            }
        }
        snapshots.retain(|made| !deleted.contains(&made.id));
        if let Err(error) = write_snapshots(&self.data, &snapshots) {
            eprintln!(
                "prompting-time-server: can't record the deleted snapshots, so the next prune deletes them again: {error}"
            );
        }
    }

    /// Lets running and queued turns end within `turns_wait` and interrupts the rest, holds writes,
    /// checkpoints the database, and starts a successor running `image` from a snapshot of the
    /// data folder. Requests that change a conversation are refused meanwhile, but answers to
    /// approvals and interrupts until writes are held, and from then on every request changing
    /// the data folder and every plugin action. A failure resumes writes; the turns it
    /// interrupted stay interrupted. An `image` that can't be a reference is refused first.
    ///
    /// Slack's socket closes first, and reopens after a failure: Slack hands each event to one of
    /// an app's open sockets, so an event this instance took after the snapshot would be lost to
    /// the successor, which catches up on the DM from the snapshot instead. The plugins this
    /// instance runs stop once writes are held, when none can start, and start again after a
    /// failure: the successor starts its own from the snapshot, and two copies would run the same
    /// rounds at once.
    pub async fn replace(&self, host: &Host, image: &str) -> Result<Replaced, String> {
        check_image(image)?;
        if let Some(slack) = &self.slack {
            slack.close().await;
        }
        let plugins = host.handler().plugins().ok();
        let mut stopped = Vec::new();
        let replaced = async {
            let (mut hold, interrupted) = host.hold_writes_to_replace(self.turns_wait).await;
            if interrupted > 0 {
                eprintln!(
                    "prompting-time-server: interrupted {interrupted} turns still running or queued after {} minutes, so the successor shows them interrupted",
                    self.turns_wait.as_secs() / 60
                );
            }
            if let Some(plugins) = plugins {
                for plugin in plugins.list().await {
                    if matches!(plugin.process, PluginProcess::Started { .. })
                        && plugins.stop(&plugin.manifest.name).await.is_ok()
                    {
                        stopped.push(plugin.manifest.name);
                    }
                }
            }
            hold.checkpoint().await.map_err(|error| error.message)?;
            let reports = tempfile::tempdir()
                .map_err(|error| format!("can't make a folder for pt-cloud's report: {error}"))?;
            let (taken, report) = (reports.path().join("snapshot"), reports.path().join("successor"));
            let (taken_arg, report_arg) = (taken.to_string_lossy(), report.to_string_lossy());
            let mut args = vec!["replace", "--from", &self.sandbox_id, "--image", image];
            args.extend(self.sandbox.iter().map(String::as_str));
            args.extend(["--snapshot-file", &taken_arg, "--successor-file", &report_arg]);
            let successor = self.pt_cloud(&args, REPLACE_TIMEOUT).await;
            // A successful one's snapshot is the successor's to record, as its `restored_from`:
            // nothing lands here once it's taken.
            if successor.is_err() {
                if let Some(id) = reported(&taken) {
                    self.record(&id, Why::Replacement);
                }
                self.delete_successor(&report).await;
            }
            Ok(Replaced {
                successor: successor?,
                hold,
            })
        }
        .await;
        if replaced.is_err() {
            if let Some(slack) = &self.slack {
                slack.reopen();
            }
            if let Some(plugins) = plugins {
                for name in &stopped {
                    let _ = plugins.start(name).await;
                }
            }
        }
        replaced
    }

    /// Deletes the successor that a failed `pt-cloud replace` reported in `report`: one killed or
    /// timed out never deleted it, and `find` would pick it over this instance.
    async fn delete_successor(&self, report: &Path) {
        let Some(id) = reported(report) else {
            return;
        };
        let deleted = self
            .pt_cloud::<IgnoredAny>(&["delete", "--sandbox", &id], DELETE_TIMEOUT)
            .await;
        if let Err(error) = deleted {
            eprintln!(
                "prompting-time-server: the successor {id} of a failed replacement may still run; delete it by hand: {error}"
            );
        }
    }

    /// Runs `pt-cloud <args>` and reads the JSON it prints; a failure says what `pt-cloud` said.
    async fn pt_cloud<T: DeserializeOwned>(
        &self,
        args: &[&str],
        limit: Duration,
    ) -> Result<T, String> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(key) = &self.forge_key {
            command.env("WANDB_API_KEY", key);
        }
        let output = timeout(limit, command.output())
            .await
            .map_err(|_| {
                format!(
                    "pt-cloud {} got no answer within {} minutes",
                    args[0],
                    limit.as_secs() / 60
                )
            })?
            .map_err(|error| format!("can't run pt-cloud: {error}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lines = || {
                stderr
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .rev()
            };
            // pt-cloud's own reason, which its usage follows for a usage error; else what it
            // printed last, such as the SDK's.
            let reason = lines()
                .find_map(|line| line.strip_prefix("pt-cloud: "))
                .or_else(|| lines().next())
                .unwrap_or("it said nothing");
            return Err(format!("pt-cloud {} failed: {reason}", args[0]));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("pt-cloud {} answered with something unreadable", args[0]))
    }
}

/// The ID `pt-cloud replace` reported in the file `report`, if it got that far.
fn reported(report: &Path) -> Option<String> {
    let id = std::fs::read_to_string(report).ok()?;
    Some(id.trim().to_owned()).filter(|id| !id.is_empty())
}

/// The snapshots recorded in the data folder `data`, in the order they were made: none before the
/// first.
pub fn recorded_snapshots(data: &Path) -> Result<Vec<Made>, String> {
    let file = data.join(SNAPSHOTS_FILE);
    match std::fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| format!("{} is unreadable: {error}", file.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("can't read {}: {error}", file.display())),
    }
}

/// Replaces the record at once, so a crash leaves the old one or the new one.
fn write_snapshots(data: &Path, snapshots: &[Made]) -> Result<(), String> {
    let file = data.join(SNAPSHOTS_FILE);
    let failed = |error: std::io::Error| format!("can't write {}: {error}", file.display());
    let mut temporary = tempfile::NamedTempFile::new_in(data).map_err(failed)?;
    temporary
        .write_all(&serde_json::to_vec(snapshots).unwrap_or_default())
        .map_err(failed)?;
    temporary
        .persist(&file)
        .map_err(|error| failed(error.error))?;
    Ok(())
}

/// The IDs of the recorded snapshots a prune at `now` deletes, oldest first: all but the newest
/// `KEEP_NEWEST`, each day's newest of the last `KEEP_DAYS`, and `restored_from`.
fn to_prune(snapshots: &[Made], now: u64, restored_from: Option<&str>) -> Vec<String> {
    let mut newest_first: Vec<&Made> = snapshots.iter().collect();
    newest_first.sort_by_key(|made| Reverse(made.taken));
    let mut days = HashSet::new();
    let mut doomed: Vec<String> = newest_first
        .into_iter()
        .enumerate()
        .filter(|(rank, made)| {
            let day = made.taken / DAY;
            let daily = (now / DAY).saturating_sub(day) < KEEP_DAYS && days.insert(day);
            *rank >= KEEP_NEWEST && !daily && Some(made.id.as_str()) != restored_from
        })
        .map(|(_, made)| made.id.clone())
        .collect();
    doomed.reverse();
    doomed
}

/// The fingerprint of the data folder `data`: each entry's path, type, mode and owner, and each
/// file's or link's size, inode and change time, but what `UNTRACKED` names. None when the walk
/// fails, such as on a file removed while it runs.
///
/// Every change to a file, its modification time's included, sets its change time, which nothing
/// sets back. A change in the clock tick the walk read the file in may not show, but it lands
/// before the snapshot that follows the walk. A walk that matches the last snapshot's is followed
/// by none, but then each change time is as that snapshot's walk read it, so whatever that walk
/// may have missed landed before that snapshot.
fn fingerprint(data: &Path) -> Option<Fingerprint> {
    let mut hasher = DefaultHasher::new();
    let mut folders = vec![PathBuf::new()];
    while let Some(folder) = folders.pop() {
        let mut names = std::fs::read_dir(data.join(&folder))
            .ok()?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        names.sort();
        for path in names.into_iter().map(|name| folder.join(name)) {
            if untracked(&path) {
                continue;
            }
            let meta = std::fs::symlink_metadata(data.join(&path)).ok()?;
            (&path, meta.mode(), meta.uid(), meta.gid()).hash(&mut hasher);
            if meta.is_dir() {
                folders.push(path);
            } else {
                (meta.len(), meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(&mut hasher);
            }
        }
    }
    Some(Fingerprint(hasher.finish()))
}

/// Whether `path`, relative to the data folder, is one `UNTRACKED` names or under one.
fn untracked(path: &Path) -> bool {
    UNTRACKED.iter().any(|pattern| {
        let mut names = path.components().map(|name| name.as_os_str().as_bytes());
        pattern.split('/').all(|part| {
            names
                .next()
                .is_some_and(|name| match part.strip_prefix('*') {
                    Some(end) => name.ends_with(end.as_bytes()),
                    None => name == part.as_bytes(),
                })
        })
    })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// When the sandbox `sandbox_id` started, kept in the data folder so a restarted server counts
/// from the same moment: the time this is first asked in that sandbox. A successor restores its
/// predecessor's record, under the other ID, and starts its own.
pub fn sandbox_started(data: &Path, sandbox_id: &str) -> SystemTime {
    #[derive(Deserialize, Serialize)]
    struct Started {
        sandbox_id: String,
        started: u64,
    }
    let file = data.join(STARTED_FILE);
    let recorded = std::fs::read(&file)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Started>(&bytes).ok())
        .filter(|recorded| recorded.sandbox_id == sandbox_id);
    let now = SystemTime::now();
    if let Some(recorded) = recorded {
        // A start ahead of now can't be trusted, and counting from now could run past day 30.
        return UNIX_EPOCH
            .checked_add(Duration::from_secs(recorded.started))
            .filter(|started| *started <= now)
            .unwrap_or_else(|| {
                eprintln!(
                    "prompting-time-server: {} records a start ahead of now, so this instance is due for replacement",
                    file.display()
                );
                UNIX_EPOCH
            });
    }
    let started = Started {
        sandbox_id: sandbox_id.to_owned(),
        started: now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
    };
    if let Err(error) = std::fs::write(&file, serde_json::to_vec(&started).unwrap_or_default()) {
        eprintln!(
            "prompting-time-server: can't record when this sandbox started in {}: {error}",
            file.display()
        );
    }
    now
}

/// Listens for `upgrade` requests on the Unix socket at `path`, which only this user may open:
/// one line naming the image, answered with one line, the successor as JSON or `error: <reason>`.
/// Anyone who can open it can make the instance run an image of their choosing with its secrets,
/// which is why it isn't on the network. The socket's folder is made private first, since a
/// socket is open to everyone between its bind and its chmod; listening fails when the folder is a
/// link or another user's, such as a plugin's user's, which even root's chmod would leave theirs.
pub fn listen_for_upgrades(path: &Path) -> std::io::Result<mpsc::Receiver<Upgrade>> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    if let Err(error) = DirBuilder::new().mode(0o700).create(folder)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    let made = std::fs::symlink_metadata(folder)?;
    if !made.is_dir() || made.uid() != rustix::process::geteuid().as_raw() {
        return Err(std::io::Error::other(format!(
            "{} isn't a folder of this user's",
            folder.display()
        )));
    }
    std::fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, Permissions::from_mode(0o600))?;
    let (upgrades, received) = mpsc::channel(1);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(answer_upgrade(stream, upgrades.clone()));
        }
    });
    Ok(received)
}

async fn answer_upgrade(stream: UnixStream, upgrades: mpsc::Sender<Upgrade>) {
    let (read, mut write) = stream.into_split();
    let mut line = Vec::new();
    if BufReader::new(read.take(MAX_UPGRADE_LINE as u64))
        .read_until(b'\n', &mut line)
        .await
        .is_err()
    {
        return;
    }
    let image = if line.len() == MAX_UPGRADE_LINE && line.last() != Some(&b'\n') {
        Err(format!(
            "the image is longer than {} bytes",
            MAX_UPGRADE_LINE - 1
        ))
    } else {
        String::from_utf8(line).map_err(|_| "the image isn't UTF-8 text".to_owned())
    };
    let line = match image {
        Err(error) => format!("error: {error}"),
        Ok(image) => {
            let (reply, outcome) = oneshot::channel();
            let upgrade = Upgrade {
                image: image.trim().to_owned(),
                reply,
            };
            match upgrades.send(upgrade).await {
                Ok(()) => match outcome.await {
                    Ok(Ok(successor)) => serde_json::to_string(&successor).unwrap_or_default(),
                    Ok(Err(error)) => format!("error: {error}"),
                    Err(_) => "error: the server stopped before replacing itself".to_owned(),
                },
                Err(_) => "error: the server isn't taking upgrades".to_owned(),
            }
        }
    };
    let _ = write.write_all(format!("{line}\n").as_bytes()).await;
}

/// Asks the server listening at `path` to replace itself with a successor running `image`, and
/// answers the successor. An `image` with a line break is refused here, as the server reads one
/// line.
pub async fn request_upgrade(path: &Path, image: &str) -> Result<Successor, String> {
    check_image(image)?;
    let stream = UnixStream::connect(path)
        .await
        .map_err(|error| format!("no server answers at {}: {error}", path.display()))?;
    let (read, mut write) = stream.into_split();
    write
        .write_all(format!("{image}\n").as_bytes())
        .await
        .map_err(|error| format!("can't ask the server: {error}"))?;
    let mut line = String::new();
    BufReader::new(read)
        .read_line(&mut line)
        .await
        .map_err(|error| format!("can't read the server's answer: {error}"))?;
    match line.trim() {
        "" => Err("the server closed the connection without an answer".to_owned()),
        line => match line.strip_prefix("error: ") {
            Some(error) => Err(error.to_owned()),
            None => serde_json::from_str(line)
                .map_err(|_| format!("the server answered with something unreadable: {line}")),
        },
    }
}

/// Refuses an `image` no image reference can be: empty, or holding a space, a line break or another
/// control character.
fn check_image(image: &str) -> Result<(), String> {
    if image.is_empty()
        || image
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(format!("{image:?} isn't an image reference"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: u64 = 60 * 60;

    /// Snapshots taken every hour for `hours` hours up to `newest`, oldest first, as the record
    /// keeps them; `hour-0` is the newest.
    fn hourly(hours: u64, newest: u64) -> Vec<Made> {
        (0..hours)
            .rev()
            .map(|hour| Made {
                id: format!("hour-{hour}"),
                taken: newest - hour * HOUR,
                why: Why::Hourly,
            })
            .collect()
    }

    #[test]
    fn a_month_of_hourly_snapshots_keeps_the_newest_24_and_each_days_newest_for_7_days() {
        assert_eq!((KEEP_NEWEST, KEEP_DAYS), (24, 7));
        // Noon, so today holds hours 0 to 12 and each earlier day's newest is hour 13 + 24 * n.
        let now = 20_000 * DAY + 12 * HOUR;
        let month = hourly(30 * 24, now);
        let kept = |hour: u64| hour < 24 || (hour % 24 == 13 && hour / 24 < 6);
        let doomed: Vec<String> = (0..30 * 24)
            .rev()
            .filter(|hour| !kept(*hour))
            .map(|hour| format!("hour-{hour}"))
            .collect();
        // The newest 24, and today's and the 6 days' before it newest, 2 of which are among the 24.
        assert_eq!(30 * 24 - doomed.len(), 24 + 7 - 2);
        assert_eq!(to_prune(&month, now, None), doomed, "oldest first");

        // Each hour of the month after, a snapshot and a prune: 24 hourly and 7 daily stay.
        let mut snapshots: Vec<Made> = month
            .into_iter()
            .filter(|made| !doomed.contains(&made.id))
            .collect();
        for hour in 1..=30 * 24 {
            let now = now + hour * HOUR;
            snapshots.push(Made {
                id: format!("next-{hour}"),
                taken: now,
                why: Why::Hourly,
            });
            let doomed = to_prune(&snapshots, now, None);
            snapshots.retain(|made| !doomed.contains(&made.id));
            let days: HashSet<u64> = snapshots.iter().map(|made| made.taken / DAY).collect();
            assert_eq!(days.len(), 7, "hour {hour}");
            assert!(
                snapshots.len() <= 24 + 6,
                "hour {hour}: {}",
                snapshots.len()
            );
        }
        // At noon again: the newest 24, which hold today's and yesterday's newest, and the newest of
        // each of the 5 days before.
        assert_eq!(snapshots.len(), 24 + 5);
        assert_eq!(snapshots.last().unwrap().id, "next-720");
    }

    #[test]
    fn the_fingerprint_changes_with_what_a_snapshot_needs_and_only_with_that() {
        let data = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = data.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("prompting-time.sqlite3", "invented");
        write("state/eevee/stores/repos/example-widgets/build.json", "{}");
        std::fs::create_dir(data.path().join("plugins")).unwrap();
        let first = fingerprint(data.path()).unwrap();
        assert_eq!(fingerprint(data.path()), Some(first));

        for untracked in [
            "snapshots.json",
            "prompting-time.sqlite3-wal",
            "plugins/whooper.log",
            "state/eevee/stores/usage/prompting-time.json",
            "state/eevee/stores/repos/example-widgets/clone/HEAD",
        ] {
            write(untracked, "invented change");
            assert_eq!(fingerprint(data.path()), Some(first), "{untracked}");
        }
        write("plugins/whooper.json", "{}");
        let plugin = fingerprint(data.path()).unwrap();
        assert_ne!(plugin, first, "a new file");
        write("prompting-time.sqlite3", "invented, changed");
        let changed = fingerprint(data.path()).unwrap();
        assert_ne!(changed, plugin, "a changed file");
        std::fs::remove_file(data.path().join("plugins/whooper.json")).unwrap();
        assert_ne!(fingerprint(data.path()), Some(changed), "a removed file");
    }

    #[test]
    fn the_snapshot_the_instance_was_restored_from_is_kept_however_old() {
        let now = 20_000 * DAY;
        let snapshots = hourly(26, now - 40 * DAY);
        assert_eq!(to_prune(&snapshots, now, None), ["hour-25", "hour-24"]);
        assert_eq!(to_prune(&snapshots, now, Some("hour-25")), ["hour-24"]);
        // The newest stays when it's all there is, however old.
        assert!(to_prune(&hourly(1, now - 40 * DAY), now, None).is_empty());
    }
}
