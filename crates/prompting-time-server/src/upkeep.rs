//! The cloud instance's upkeep on CoreWeave, through `pt-cloud`: it snapshots its data folder every
//! hour, and replaces itself with a successor restored from a fresh snapshot on day 28 of CoreWeave's
//! 30-day limit, or when `prompting-time-server upgrade` asks for another image.

use std::ffi::OsString;
use std::fs::{DirBuilder, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prompting_time_api::{Host, WriteHold};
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

impl Upkeep {
    /// Snapshots every `every` until `replace_at`, then replaces the instance, trying again each
    /// `every` until it succeeds and snapshotting after each failure; replaces it at once for each
    /// upgrade. Answers once a replacement succeeded, holding writes; a failed one leaves this
    /// instance running as before.
    pub async fn run(&self, host: &Host, mut upgrades: mpsc::Receiver<Upgrade>) -> Replaced {
        // Counted from the end of each attempt, which can take longer than `every`.
        let mut next = Instant::now() + self.every;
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
                                if let Err(error) = self.snapshot(host).await {
                                    eprintln!("prompting-time-server: the hourly snapshot failed: {error}");
                                }
                            }
                        },
                        _ => {
                            if due {
                                eprintln!(
                                    "prompting-time-server: this instance is due for replacement, but doesn't know its image; run `prompting-time-server upgrade --image <ref>`"
                                );
                            }
                            if let Err(error) = self.snapshot(host).await {
                                eprintln!("prompting-time-server: the hourly snapshot failed: {error}");
                            }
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

    /// Holds writes, checkpoints the database, and snapshots the data folder; answers the
    /// snapshot's ID. Writes resume however it ends.
    pub async fn snapshot(&self, host: &Host) -> Result<String, String> {
        let mut hold = host.hold_writes().await;
        hold.checkpoint().await.map_err(|error| error.message)?;
        let taken: Snapshot = self
            .pt_cloud(
                &["snapshot", "--sandbox", &self.sandbox_id],
                SNAPSHOT_TIMEOUT,
            )
            .await?;
        Ok(taken.snapshot_id)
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
            let report = reports.path().join("successor");
            let report_arg = report.to_string_lossy();
            let mut args = vec!["replace", "--from", &self.sandbox_id, "--image", image];
            args.extend(self.sandbox.iter().map(String::as_str));
            args.extend(["--successor-file", &report_arg]);
            let successor = self.pt_cloud(&args, REPLACE_TIMEOUT).await;
            if successor.is_err() {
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
        let Ok(id) = std::fs::read_to_string(report) else {
            return;
        };
        let id = id.trim();
        if id.is_empty() {
            return;
        }
        let deleted = self
            .pt_cloud::<IgnoredAny>(&["delete", "--sandbox", id], DELETE_TIMEOUT)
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
