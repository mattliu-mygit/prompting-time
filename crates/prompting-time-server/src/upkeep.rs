//! The cloud instance's upkeep on CoreWeave, through `pt-cloud`: it snapshots its data folder every
//! hour, and replaces itself with a successor restored from a fresh snapshot on day 28 of CoreWeave's
//! 30-day limit, or when `prompting-time-server upgrade` asks for another image.

use std::ffi::OsString;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prompting_time_api::{Host, WriteHold};
use prompting_time_core::plugins::PluginProcess;
use serde::de::DeserializeOwned;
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
    /// The Slack bot, whose socket a replacement closes before the successor opens its own.
    pub slack: Option<Arc<Slack>>,
}

/// The successor `pt-cloud replace` started, as it printed it.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Successor {
    pub sandbox_id: String,
    pub url: String,
}

/// A replacement that succeeded. Its hold keeps writes held until the process ends, so nothing lands
/// here that the successor's snapshot lacks.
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
    /// `every` until it succeeds; replaces it at once for each upgrade. Answers once a replacement
    /// succeeded, holding writes; a failed one leaves this instance running as before.
    pub async fn run(&self, host: &Host, mut upgrades: mpsc::Receiver<Upgrade>) -> Replaced {
        let mut ticks = tokio::time::interval_at(Instant::now() + self.every, self.every);
        loop {
            tokio::select! {
                _ = ticks.tick() => {
                    let due = SystemTime::now() >= self.replace_at;
                    match (due, &self.image) {
                        (true, Some(image)) => match self.replace(host, image).await {
                            Ok(replaced) => return replaced,
                            Err(error) => eprintln!(
                                "prompting-time-server: replacing this instance failed, so it tries again in {} minutes: {error}",
                                self.every.as_secs() / 60
                            ),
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

    /// Holds writes, checkpoints the database, and starts a successor running `image` from a
    /// snapshot of the data folder. A failure resumes writes.
    ///
    /// Slack's socket closes first, and reopens after a failure: Slack hands each event to one of
    /// an app's open sockets, so an event this instance took after the snapshot would be lost to
    /// the successor, which catches up on the DM from the snapshot instead. The plugins this
    /// instance started stop first too, and start again after a failure: the successor starts its
    /// own from the snapshot, and two copies would run the same rounds at once.
    pub async fn replace(&self, host: &Host, image: &str) -> Result<Replaced, String> {
        if let Some(slack) = &self.slack {
            slack.close().await;
        }
        let plugins = host.handler().plugins().ok();
        let mut stopped = Vec::new();
        if let Some(plugins) = plugins {
            for plugin in plugins.list().await {
                if matches!(plugin.process, PluginProcess::Started { .. })
                    && plugins.stop(&plugin.manifest.name).await.is_ok()
                {
                    stopped.push(plugin.manifest.name);
                }
            }
        }
        let replaced = async {
            let mut hold = host.hold_writes().await;
            hold.checkpoint().await.map_err(|error| error.message)?;
            let mut args = vec!["replace", "--from", &self.sandbox_id, "--image", image];
            args.extend(self.sandbox.iter().map(String::as_str));
            let successor = self.pt_cloud(&args, REPLACE_TIMEOUT).await?;
            Ok(Replaced { successor, hold })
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
            let reason = stderr
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .map_or("it said nothing", |line| {
                    line.trim().trim_start_matches("pt-cloud: ")
                });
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
    if let Some(recorded) = recorded {
        return UNIX_EPOCH + Duration::from_secs(recorded.started);
    }
    let now = SystemTime::now();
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
/// which is why it isn't on the network.
pub fn listen_for_upgrades(path: &Path) -> std::io::Result<mpsc::Receiver<Upgrade>> {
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
    let mut image = String::new();
    if BufReader::new(read.take(4096))
        .read_line(&mut image)
        .await
        .is_err()
    {
        return;
    }
    let (reply, outcome) = oneshot::channel();
    let upgrade = Upgrade {
        image: image.trim().to_owned(),
        reply,
    };
    let line = match upgrades.send(upgrade).await {
        Ok(()) => match outcome.await {
            Ok(Ok(successor)) => serde_json::to_string(&successor).unwrap_or_default(),
            Ok(Err(error)) => format!("error: {error}"),
            Err(_) => "error: the server stopped before replacing itself".to_owned(),
        },
        Err(_) => "error: the server isn't taking upgrades".to_owned(),
    };
    let _ = write.write_all(format!("{line}\n").as_bytes()).await;
}

/// Asks the server listening at `path` to replace itself with a successor running `image`, and
/// answers the successor.
pub async fn request_upgrade(path: &Path, image: &str) -> Result<Successor, String> {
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
