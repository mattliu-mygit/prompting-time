//! Matt's agent logins, made in the cloud instance and saved as his personal Forge secrets, where
//! agent sandboxes get them by name (eevee's `Login::Secret`). A sign-in runs the CLI's own login
//! in a temporary home of its own, hands Matt the link and code it prints, passes on what he pastes
//! back, and reads the credential it ends with. The credential is held only in memory, until it's
//! saved; the temporary home goes with the login.
//!
//! What it prints before Matt answers is safe to show him: nothing secret exists yet. Nothing it
//! prints after is shown or logged, since Claude prints its token there.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prompting_time_core::app::PromptingTime;
use prompting_time_core::providers::ProviderId;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

/// W&B's GraphQL API, which saves Matt's personal Forge secrets.
const GRAPHQL_URL: &str = "https://api.wandb.ai/graphql";
const UPSERT_USER_SECRET: &str = "mutation UpsertUserSecret($input: UpsertUserSecretInput!) { \
    upsertUserSecret(input: $input) { clientMutationId } }";
/// How long a sign-in waits for Matt: a GitHub device code lasts 15 minutes, after which `gh`
/// gives up anyway, and that's time enough to open a link on the phone and paste a code back.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How often the instance checks the logins it saved.
pub const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long before a login's known end Matt hears about it.
const WARN_BEFORE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// How long a Claude setup token lasts: a year, as `claude setup-token` says when it prints one.
const CLAUDE_TOKEN_LIFETIME: Duration = Duration::from_secs(365 * 24 * 60 * 60);
/// The width of the terminal a login sees, so no link it prints wraps.
const TERMINAL_COLUMNS: u16 = 4096;
/// Where Devin keeps its login, under its home (eevee's `DEVIN_LOGIN`).
const DEVIN_LOGIN: &str = ".local/share/devin/credentials.toml";
/// Where Codex keeps its login, under its home: `$CODEX_HOME/auth.json`, as eevee's
/// `CODEX_LOGIN_SCRIPT` writes it back.
const CODEX_LOGIN: &str = ".codex/auth.json";
/// How long a device flow's link waits for the code printed after it.
const CODE_WAIT: Duration = Duration::from_secs(3);
/// What a login gets from the instance's environment; everything else, such as the instance's
/// Forge key and Slack tokens, stays out of the CLI's reach.
const PASSED_ON: [&str; 3] = ["PATH", "LANG", "USER"];

/// A CLI Matt signs in from Slack.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cli {
    Claude,
    Codex,
    Devin,
    GitHub,
}

impl Cli {
    /// What "sign in to <cli>" asks for: None for any other message, such as a task that starts
    /// "sign in to" followed by more than one word, and the name Matt gave when it isn't a CLI this
    /// signs in.
    pub fn requested(text: &str) -> Option<Result<Cli, String>> {
        let text = text.trim().trim_end_matches(['.', '!']);
        let name = text
            .get(..11)
            .filter(|start| start.eq_ignore_ascii_case("sign in to "))
            .map(|_| text[11..].trim().to_lowercase())
            .filter(|name| !name.contains(char::is_whitespace))?;
        Some(Self::named(&name).ok_or(name))
    }

    fn named(name: &str) -> Option<Cli> {
        match name {
            "claude" => Some(Cli::Claude),
            "codex" => Some(Cli::Codex),
            "devin" => Some(Cli::Devin),
            "github" => Some(Cli::GitHub),
            _ => None,
        }
    }

    /// As Matt names it, in "sign in to <cli>".
    pub fn name(self) -> &'static str {
        match self {
            Cli::Claude => "claude",
            Cli::Codex => "codex",
            Cli::Devin => "devin",
            Cli::GitHub => "github",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Cli::Claude => "Claude",
            Cli::Codex => "Codex",
            Cli::Devin => "Devin",
            Cli::GitHub => "GitHub",
        }
    }

    /// The personal Forge secret the login is saved as: the names eevee's `Cli::secret` reads for
    /// Claude (the token `claude setup-token` prints), Codex (the text of its `auth.json`) and
    /// Devin (the text of its `credentials.toml`), and GitHub's `GH_TOKEN`, which `gh` reads.
    pub fn secret(self) -> &'static str {
        match self {
            Cli::Claude => "CLAUDE_CODE_OAUTH_TOKEN",
            Cli::Codex => "CODEX_AUTH_JSON",
            Cli::Devin => "DEVIN_CREDS",
            Cli::GitHub => "GH_TOKEN",
        }
    }

    /// Whether the login waits for something Matt pastes back from its page; the others are
    /// device flows, which show a code to enter there instead.
    pub fn reads_reply(self) -> bool {
        matches!(self, Cli::Claude | Cli::Devin)
    }

    /// The agent whose new turns a failed login refuses. GitHub's has none: no task needs it until
    /// phase 7's tasks on a repository, which should then refuse to start while it fails.
    fn provider(self) -> Option<ProviderId> {
        match self {
            Cli::Claude => Some(ProviderId::Claude),
            Cli::Codex => Some(ProviderId::Codex),
            Cli::Devin => Some(ProviderId::Devin),
            Cli::GitHub => None,
        }
    }

    /// How long a login lasts, when that's known: Claude's setup token a year. GitHub's lasts
    /// until it's revoked or unused for a year, Devin's until it's revoked, and Codex's
    /// `auth.json` holds a refresh token with no fixed end.
    fn lifetime(self) -> Option<Duration> {
        (self == Cli::Claude).then_some(CLAUDE_TOKEN_LIFETIME)
    }

    /// The login's command line. `gh` gets GitHub's device flow without a terminal, where it
    /// prints the code and link rather than asking anything, and keeps its token in the home
    /// rather than a system keyring that would outlive it; Codex's device flow likewise keeps its
    /// login in `auth.json`. `claude setup-token` needs a terminal.
    fn login(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Cli::Claude => ("claude", &["setup-token"]),
            Cli::Codex => (
                "codex",
                &[
                    "login",
                    "--device-auth",
                    "-c",
                    "cli_auth_credentials_store=\"file\"",
                ],
            ),
            Cli::Devin => ("devin", &["auth", "login", "--force-manual-token-flow"]),
            Cli::GitHub => (
                "gh",
                &[
                    "auth",
                    "login",
                    "--web",
                    "--hostname",
                    "github.com",
                    "--git-protocol",
                    "https",
                    "--insecure-storage",
                ],
            ),
        }
    }
}

/// Where logins are saved, and how the CLIs are found.
pub struct Logins {
    /// W&B's GraphQL API, or a test's stand-in.
    pub graphql_url: String,
    /// The Forge key secrets are saved with, Matt's (`PT_FORGE_KEY`).
    pub forge_key: String,
    /// The folder holding `claude`, `codex`, `devin` and `gh`, such as a test's stand-ins; None
    /// finds them on PATH.
    pub cli_dir: Option<PathBuf>,
    /// How long a sign-in waits for Matt.
    pub timeout: Duration,
}

impl Logins {
    /// PT_FORGE_KEY, and PT_FORGE_GRAPHQL_URL when set; None without the key.
    pub fn from_environment() -> Option<Self> {
        let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Self {
            graphql_url: set("PT_FORGE_GRAPHQL_URL").unwrap_or_else(|| GRAPHQL_URL.to_owned()),
            forge_key: set("PT_FORGE_KEY")?,
            cli_dir: None,
            timeout: SIGN_IN_TIMEOUT,
        })
    }

    /// Saves `credential` as Matt's personal secret for `cli`, lets `cli`'s agent take new turns
    /// again, and records when. Answers a note for Matt when it saved the login but couldn't
    /// record when.
    ///
    /// The mutation names only the secret and its value; whether W&B also wants the organization
    /// or user is to be seen against the real API.
    pub async fn save(
        &self,
        core: &PromptingTime,
        cli: Cli,
        credential: &str,
    ) -> Result<Option<String>, String> {
        let body = json!({
            "query": UPSERT_USER_SECRET,
            "variables": { "input": { "secretName": cli.secret(), "secretValue": credential } },
        });
        let response = reqwest::Client::new()
            .post(&self.graphql_url)
            .basic_auth("api", Some(&self.forge_key))
            .json(&body)
            .send()
            .await
            .map_err(|error| format!("W&B's API got no answer: {}", error.without_url()))?;
        let status = response.status();
        let answer: Value = response.json().await.unwrap_or_default();
        // An error that quoted the value back would otherwise reach Slack.
        let reason = |text: &str| text.replace(credential, "[the login]");
        if let Some(error) = answer["errors"][0]["message"].as_str() {
            return Err(format!("W&B didn't save it: {}", reason(error)));
        }
        if !status.is_success() || answer["data"]["upsertUserSecret"].is_null() {
            return Err(format!("W&B didn't save it ({status})"));
        }
        // Forge has the new login, so its agent works whether or not the record below lands.
        if let Some(provider) = cli.provider() {
            core.set_login_failed(provider, false);
        }
        let recorded = core
            .store()
            .save_login(cli.name(), unix_seconds(SystemTime::now()))
            .await;
        Ok(recorded.err().map(|error| {
            format!(
                "I couldn't record when, so the daily check may still count from an earlier login and refuse its turns: {error}"
            )
        }))
    }
}

/// What a login asks Matt to open.
pub struct Prompt {
    pub link: String,
    /// A device code to enter there, as GitHub's and Codex's.
    pub code: Option<String>,
}

/// A CLI's login running in a temporary home. Dropping it kills the CLI, then removes the home.
pub struct Login {
    cli: Cli,
    program: PathBuf,
    /// Before `home`, so the CLI is killed before its home is removed.
    child: Child,
    home: TempDir,
    input: Box<dyn AsyncWrite + Send + Unpin>,
    output: mpsc::UnboundedReceiver<Vec<u8>>,
    /// Everything it printed, kept only here.
    printed: Vec<u8>,
    /// How much it had printed when Matt's reply reached it.
    answered: usize,
    /// What the reply typed, which the terminal echoes back.
    typed: String,
}

impl Login {
    /// Starts `cli`'s login in a new temporary home, with `CODEX_HOME`, `XDG_*` folders and
    /// `TMPDIR` inside it.
    pub fn start(cli: Cli, logins: &Logins) -> Result<Login, String> {
        let (name, args) = cli.login();
        let program = logins
            .cli_dir
            .as_ref()
            .map_or_else(|| PathBuf::from(name), |folder| folder.join(name));
        let home = tempfile::Builder::new()
            .prefix("pt-login-")
            .tempdir()
            .map_err(|error| format!("can't make a temporary home: {error}"))?;
        // Codex refuses a `CODEX_HOME` that doesn't exist.
        for folder in ["tmp", ".codex"] {
            std::fs::create_dir(home.path().join(folder))
                .map_err(|error| format!("can't make a temporary home: {error}"))?;
        }
        let mut command = command(&program, home.path());
        command.args(args);
        let shown = format!("`{name} {}`", args.join(" "));
        let cant_run = |error: &dyn std::fmt::Display| format!("can't run {shown}: {error}");
        let (sender, output) = mpsc::unbounded_channel();
        let (child, input): (Child, Box<dyn AsyncWrite + Send + Unpin>) = if cli.reads_reply() {
            let (pty, pts) = pty_process::open().map_err(|error| cant_run(&error))?;
            pty.resize(pty_process::Size::new(24, TERMINAL_COLUMNS))
                .map_err(|error| cant_run(&error))?;
            let child = pty_process::Command::from(command)
                .spawn(pts)
                .map_err(|error| cant_run(&error))?;
            let (read, write) = pty.into_split();
            tokio::spawn(forward(read, sender));
            (child, Box::new(write))
        } else {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = command.spawn().map_err(|error| cant_run(&error))?;
            let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
            tokio::spawn(forward(stdout.expect("stdout is piped"), sender.clone()));
            tokio::spawn(forward(stderr.expect("stderr is piped"), sender));
            (child, Box::new(tokio::io::sink()))
        };
        Ok(Login {
            cli,
            program,
            child,
            home,
            input,
            output,
            printed: Vec::new(),
            answered: 0,
            typed: String::new(),
        })
    }

    /// Waits for the link the login prints, and a device code printed with it: before it, or for
    /// a device flow up to `CODE_WAIT` after it.
    pub async fn prompt(&mut self) -> Result<Prompt, String> {
        loop {
            let text = whole_lines(&self.printed);
            let mut words = text.split_whitespace();
            if let Some(link) = words.clone().find(|word| word.starts_with("https://")) {
                let code = words.find(|word| is_device_code(word));
                if code.is_none()
                    && !self.cli.reads_reply()
                    && matches!(tokio::time::timeout(CODE_WAIT, self.read()).await, Ok(true))
                {
                    continue;
                }
                return Ok(Prompt {
                    link: link.to_owned(),
                    code: code.map(str::to_owned),
                });
            }
            if !self.read().await {
                let said = plain(&self.printed);
                let said = said.lines().rev().find(|line| !line.trim().is_empty());
                return Err(match said {
                    Some(line) => format!("it stopped before showing a link: {}", line.trim()),
                    None => format!("it stopped before showing a link ({})", self.status().await),
                });
            }
        }
    }

    /// Types the first line of Matt's reply with text on it into the login and presses Enter: a code
    /// pasted as a Slack code block arrives between line breaks, each of which would press Enter.
    pub async fn answer(&mut self, reply: &str) -> Result<(), String> {
        self.answered = self.printed.len();
        let mut lines = reply.lines().map(str::trim);
        self.typed = lines
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        let typed = format!("{}\r", self.typed);
        let written = self.input.write_all(typed.as_bytes()).await;
        written.and(self.input.flush().await).map_err(|_| {
            format!(
                "it stopped before taking your reply ({})",
                self.status_now()
            )
        })
    }

    /// The login's credential once it has one and succeeded: the token Claude prints, the
    /// `auth.json` Codex writes, the `credentials.toml` Devin writes, or the token `gh auth token`
    /// prints once `gh auth login` succeeded.
    pub async fn credential(&mut self) -> Result<String, String> {
        match self.cli {
            Cli::Claude => {
                let token = loop {
                    let text = whole_lines(&self.printed[self.answered..]);
                    // The echo of a paste that starts like a token isn't one the CLI printed.
                    let printed = text
                        .split_whitespace()
                        .find(|word| word.starts_with("sk-ant-") && !self.typed.contains(word));
                    if let Some(token) = printed {
                        break token.to_owned();
                    }
                    if !self.read().await {
                        return Err(format!(
                            "it stopped without printing a token ({})",
                            self.status().await
                        ));
                    }
                };
                self.succeeded().await?;
                Ok(token)
            }
            Cli::Codex | Cli::Devin => {
                self.succeeded().await?;
                let (path, file) = match self.cli {
                    Cli::Codex => (CODEX_LOGIN, "auth.json"),
                    _ => (DEVIN_LOGIN, "credentials.toml"),
                };
                std::fs::read_to_string(self.home.path().join(path))
                    .ok()
                    .filter(|login| !login.trim().is_empty())
                    .ok_or_else(|| format!("it finished without writing its {file}"))
            }
            Cli::GitHub => {
                self.succeeded().await?;
                let mut command = command(&self.program, self.home.path());
                command
                    .args(["auth", "token", "--hostname", "github.com"])
                    .stdin(Stdio::null());
                let output = command
                    .output()
                    .await
                    .map_err(|error| format!("can't run `gh auth token`: {error}"))?;
                let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                if !output.status.success() || token.is_empty() {
                    return Err(format!("`gh auth token` gave no token ({})", output.status));
                }
                Ok(token)
            }
        }
    }

    /// Adds the next of the login's output; false once it has no more.
    async fn read(&mut self) -> bool {
        match self.output.recv().await {
            Some(chunk) => {
                self.printed.extend(chunk);
                true
            }
            None => false,
        }
    }

    async fn succeeded(&mut self) -> Result<(), String> {
        let status = self
            .child
            .wait()
            .await
            .map_err(|error| format!("lost track of it: {error}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("it failed ({status})"))
        }
    }

    /// How the login ended, once its output has.
    async fn status(&mut self) -> String {
        match self.child.wait().await {
            Ok(status) => status.to_string(),
            Err(error) => format!("lost track of it: {error}"),
        }
    }

    fn status_now(&mut self) -> String {
        match self.child.try_wait() {
            Ok(Some(status)) => status.to_string(),
            _ => "still running".to_owned(),
        }
    }
}

/// The login's command: `program` with only `PASSED_ON` from this environment, and its home,
/// `CODEX_HOME`, `XDG_*` folders and `TMPDIR` in `home`, so everything it writes goes with the
/// home.
fn command(program: &Path, home: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(std::env::vars_os().filter(|(name, _)| PASSED_ON.iter().any(|kept| name == kept)))
        .env("HOME", home)
        .env("CODEX_HOME", home.join(".codex"))
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .env("XDG_STATE_HOME", home.join(".local/state"))
        .env("XDG_CACHE_HOME", home.join(".cache"))
        .env("TMPDIR", home.join("tmp"))
        .env("TERM", "xterm-256color")
        .env("NO_COLOR", "1")
        .current_dir(home)
        .kill_on_drop(true);
    command
}

/// Sends what `from` reads until it ends or fails, as a terminal does once its program exits.
async fn forward(mut from: impl AsyncRead + Unpin, to: mpsc::UnboundedSender<Vec<u8>>) {
    let mut buffer = vec![0; 8192];
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        if to.send(buffer[..read].to_vec()).is_err() {
            return;
        }
    }
}

/// `printed` up to its last line break, as plain text.
fn whole_lines(printed: &[u8]) -> String {
    let end = printed
        .iter()
        .rposition(|byte| matches!(byte, b'\n' | b'\r'))
        .map_or(0, |last| last + 1);
    plain(&printed[..end])
}

/// `printed` without terminal escape sequences, with carriage returns as line breaks.
fn plain(printed: &[u8]) -> String {
    let text = String::from_utf8_lossy(printed);
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                // CSI: parameters, then a final byte from @ to ~.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                // OSC, such as a hyperlink: up to BEL or ESC \.
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next().is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => plain.push('\n'),
            c => plain.push(c),
        }
    }
    plain
}

/// A device code as GitHub shows it, such as `ABCD-1234`.
fn is_device_code(word: &str) -> bool {
    // GitHub's is XXXX-XXXX and Codex's XXXX-XXXXX.
    let code = |part: &str| {
        (4..=8).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric())
    };
    word.split_once('-')
        .is_some_and(|(first, second)| code(first) && code(second))
        && word == word.to_ascii_uppercase()
}

/// Something the daily check tells Matt.
#[derive(Debug, Eq, PartialEq)]
pub enum Notice {
    /// The login ends in this many days.
    Ending { cli: Cli, days: u64 },
    /// The login ended, so its agent's new turns are refused.
    Ended { cli: Cli },
}

/// Checks each saved login against what's known of its life without the login itself, which only
/// Forge holds: a login past its known end fails, and its agent's new turns are refused until Matt
/// signs in again. Answers what Matt hasn't been told yet; `told` records it once he has.
///
/// It can't tell that a login was revoked, or GitHub's left unused for a year: that needs the
/// value, in a sandbox Forge gives it to. Check there, by running the CLI's status command, once
/// cloud tasks run in sandboxes (phase 7) or a revoked login goes unnoticed.
pub async fn check(core: &PromptingTime, now: SystemTime) -> Result<Vec<Notice>, String> {
    let saved = core
        .store()
        .saved_logins()
        .await
        .map_err(|error| format!("can't read the saved logins: {error}"))?;
    let mut notices = Vec::new();
    for login in saved {
        let Some(cli) = Cli::named(&login.cli) else {
            continue;
        };
        let Some(lifetime) = cli.lifetime() else {
            continue;
        };
        // A saved date past what `SystemTime` holds counts as ended, which asks Matt to sign in
        // again and so records a sane one.
        let ends = UNIX_EPOCH
            .checked_add(Duration::from_secs(login.saved_at.max(0) as u64))
            .and_then(|saved| saved.checked_add(lifetime));
        let left = ends
            .and_then(|ends| ends.duration_since(now).ok())
            .filter(|left| !left.is_zero());
        if let Some(provider) = cli.provider() {
            core.set_login_failed(provider, left.is_none());
        }
        match left {
            None if !login.failure_told => notices.push(Notice::Ended { cli }),
            Some(left) if left <= WARN_BEFORE && !login.expiry_warned => {
                let days = left.as_secs().div_ceil(24 * 60 * 60);
                notices.push(Notice::Ending { cli, days });
            }
            _ => {}
        }
    }
    Ok(notices)
}

/// Records that Matt was told `notice`, so the check doesn't tell him again.
pub async fn told(core: &PromptingTime, notice: &Notice) -> Result<(), String> {
    let (cli, ended) = match notice {
        Notice::Ending { cli, .. } => (cli, false),
        Notice::Ended { cli } => (cli, true),
    };
    core.store()
        .set_login_told(cli.name(), true, ended)
        .await
        .map_err(|error| format!("can't record what Matt was told: {error}"))
}

fn unix_seconds(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_in_requests_name_a_cli_and_output_reads_as_plain_text() {
        assert_eq!(Cli::requested("Sign in to Claude."), Some(Ok(Cli::Claude)));
        assert_eq!(Cli::requested(" sign in to github "), Some(Ok(Cli::GitHub)));
        assert_eq!(Cli::requested("sign in to codex"), Some(Ok(Cli::Codex)));
        assert_eq!(
            Cli::requested("sign in to cursor"),
            Some(Err("cursor".to_owned()))
        );
        assert_eq!(Cli::requested("fix CI"), None);
        assert_eq!(
            Cli::requested("Sign in to staging and check the dashboard"),
            None
        );
        assert_eq!(Cli::requested("sign in é"), None);

        let printed =
            b"\x1b[1mOpen\x1b[22m \x1b]8;;https://a.example\x1b\\https://a.example\x1b]8;;\x07\r\n\
            code: ABCD-1234\r\npartial https://b.exa";
        assert_eq!(
            whole_lines(printed),
            "Open https://a.example\n\ncode: ABCD-1234\n\n"
        );
        assert!(is_device_code("ABCD-1234"));
        assert!(is_device_code("FPPX-0I3DD"));
        assert!(!is_device_code("ABC-1234"));
        assert!(!is_device_code("abcd-1234"));
        assert!(!is_device_code("sk-ant-oat01"));
    }
}
