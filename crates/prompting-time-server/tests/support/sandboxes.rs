//! The cloud instance's sandboxes on eevee's fake provider (`prompting-time-fake-provider`), which
//! makes each one a folder under `state/envs/`, its `/` at `$FAKE_PROVIDER_ROOT`. Its commands run
//! on this machine with the stand-ins in `sandbox-bin/`: `claude`, `codex`, and `id`, `setpriv`
//! and `chown` for eevee's switch to the agent's user, which a test can't really make. A repo's
//! origin is a local repository under `origin/`, and its dependency store is built on the same
//! fake by `prompting-time-server eevee-env store build`, with eevee's config and state in
//! `eevee/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use eevee_env::shared::Stores;
use eevee_sandbox::config::Config;

use eevee_os::spawn::Spawn;
use prompting_time_api::{Host, HostOptions};
use prompting_time_core::providers::ProviderId;
use prompting_time_core::providers::eevee::{NotBuilt, Repos, Sandboxes};
use prompting_time_server::GIT_WITHHELD;
use serde_json::Value;

use super::{CLAUDE, executable};

const CODEX: &str = include_str!("../../../prompting-time-core/tests/fixtures/codex_stand_in.py");

/// The instance's own Forge key, which only the provider may get.
pub const INSTANCE_KEY: &str = "invented-instance-forge-key-0123";
/// Matt's Claude login, as the fake holds the Forge secret.
pub const CLAUDE_LOGIN: &str = "invented-claude-login-4567";
/// Matt's Codex login, the text of its `auth.json`, as the fake holds the Forge secret.
pub const CODEX_LOGIN: &str = r#"{"tokens": {"access_token": "invented-codex-access-8901", "refresh_token": "invented-codex-refresh-2345"}}"#;
/// [`CODEX_LOGIN`] as eevee writes it in a sandbox: its refresh token emptied, so a refresh there
/// can't spend the saved login.
pub const CODEX_LOGIN_WRITTEN: &str =
    r#"{"tokens": {"access_token": "invented-codex-access-8901", "refresh_token": ""}}"#;
/// Matt's GitHub login as the fake holds the Forge secret `GH_TOKEN`, which a task on a repo's
/// sandbox gets by name; not the instance's own `GH_TOKEN`.
pub const GITHUB_LOGIN: &str = "invented-forge-github-token-6789";
/// A variable of the instance's own that is no secret, which no sandbox gets either.
pub const INSTANCE_VARIABLE: &str = "INVENTED_INSTANCE_VARIABLE";
/// What each stand-in notes of its environment.
const NOTED: &str = "['CLAUDE_CODE_OAUTH_TOKEN', 'CODEX_AUTH_JSON', 'WANDB_API_KEY', 'PT_FORGE_KEY', \
    'PT_BEARER_TOKEN', 'GH_TOKEN', 'SLACK_APP_TOKEN', 'SLACK_BOT_TOKEN', 'SLACK_USER_ID', \
    'INVENTED_INSTANCE_VARIABLE', 'CLAUDE_CODE_ENTRYPOINT', 'STANDIN_UID']";
/// The stand-in's turn: it answers INVENTED-ANSWER, in a message of its own each turn, as Claude's
/// ids are, since eevee's bridge records a turn's message by Claude's id.
pub const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}], mid='message-' + str(os.getpid()))\nresult()";
pub const IMAGE: &str = "registry.example.com/prompting-time-server:invented";

/// Lines the stand-in `claude` runs before a turn's own: it keeps the session where Claude does,
/// in the project folder named after the folder it runs in, so eevee can save it, and notes the
/// sandbox it ran in and what its environment held.
const IN_SANDBOX: &str = "\
top = os.path.realpath(os.environ['FAKE_PROVIDER_ROOT'])
home = pathlib.Path(top + os.environ['HOME'])
project = home / '.claude/projects' / ''.join(c if c.isascii() and c.isalnum() else '-' for c in os.getcwd()[len(top):])
project.mkdir(parents=True, exist_ok=True)
(project / (session + '.jsonl')).touch()
append('sandboxes', os.environ['FAKE_PROVIDER_ROOT'])
record('env', {name: os.environ.get(name) for name in NOTED})";

/// Lines the stand-in `codex` runs as its app-server starts: it keeps a rollout where Codex does,
/// so eevee can save the session, and notes the sandbox it runs in, its environment, and the
/// login eevee wrote it.
const CODEX_IN_SANDBOX: &str = "\
if '--version' not in sys.argv:
    home = pathlib.Path(os.environ['FAKE_PROVIDER_ROOT'] + os.environ['CODEX_HOME'])
    (home / 'sessions').mkdir(parents=True, exist_ok=True)
    with open(home / 'sessions/rollout-invented.jsonl', 'a') as file:
        file.write('{}\\n')
    with open(root / 'sandboxes', 'a') as file:
        file.write(os.environ['FAKE_PROVIDER_ROOT'] + '\\n')
    (root / 'env').write_text(json.dumps({name: os.environ.get(name) for name in NOTED}))
    (root / 'login').write_text((home / 'auth.json').read_text())";

pub struct FakeSandboxes {
    pub folder: PathBuf,
}

impl FakeSandboxes {
    /// In `folder`, with the stand-in `claude` running `turn` in each sandbox, and the stand-in
    /// `codex` answering each turn as its fixture answers a prompt it finds no word of its own in
    /// (Prompting Time's prompt holds some, such as "file").
    pub fn new(folder: &Path, turn: &str) -> Self {
        let bin = folder.join("sandbox-bin");
        let noted = format!("NOTED = {NOTED}");
        executable(
            &bin.join("claude"),
            &format!("{CLAUDE}\n{noted}\n{IN_SANDBOX}\n{turn}\n"),
        );
        let root = "root = pathlib.Path(__file__).parent\n";
        let codex = CODEX
            .replacen(root, &format!("{root}{noted}\n{CODEX_IN_SANDBOX}\n"), 1)
            .replacen("text = params['input'][0]['text']", "text = ''", 1);
        executable(&bin.join("codex"), &codex);
        executable(
            &bin.join("id"),
            "#!/bin/sh\ncase \"$1\" in -u|-g|-G) echo \"${STANDIN_UID:-0}\" ;; *) exit 1 ;; esac\n",
        );
        // Runs its command as if switched; the check's own pid becomes 0, which no process has, as
        // the real switch keeps the agent out of the step's process.
        executable(
            &bin.join("setpriv"),
            "#!/bin/sh
for arg; do
  shift
  case $arg in --reuid=*) STANDIN_UID=${arg#--reuid=}; export STANDIN_UID ;; --) break ;; esac
done
if [ $# -eq 6 ] && [ \"$1 $2 $4\" = 'sh -c sh' ]; then set -- \"$1\" \"$2\" \"$3\" sh \"$5\" 0; fi
exec \"$@\"
",
        );
        executable(&bin.join("chown"), "#!/bin/sh\nexit 0\n");
        // eevee's store checkout runs from `/workspace`, which the fake puts under its root, so a
        // command that starts there starts there instead, as eevee's own tests rewrite it.
        executable(
            &bin.join("sh"),
            "#!/bin/sh
prefix=\"cd '/workspace' && \"
if [ \"$1\" = -c ] && [ \"${2#\"$prefix\"}\" != \"$2\" ]; then
  command=${2#\"$prefix\"}
  shift 2
  set -- -c \"cd \\\"\\$FAKE_PROVIDER_ROOT/workspace\\\" && $command\" \"$@\"
fi
exec /bin/sh \"$@\"
",
        );
        // The provider notes what it was given, then serves without the key: the fake gives its
        // commands its own environment, where CoreWeave gives a sandbox none of the provider's.
        // /sbin is where macOS keeps the sha256sum eevee's session save runs.
        executable(
            &folder.join("provider"),
            &format!(
                "#!/bin/sh
env | grep -E '^(WANDB_API_KEY|GH_TOKEN|PT_[A-Z_]*|SLACK_[A-Z_]*)=' > '{folder}/provider-env'
export PATH='{bin}:/usr/local/bin:/usr/bin:/bin:/sbin' FAKE_PROVIDER_STATE='{folder}/state'
export FAKE_PROVIDER_SECRET_CLAUDE_CODE_OAUTH_TOKEN='{CLAUDE_LOGIN}'
export FAKE_PROVIDER_SECRET_CODEX_AUTH_JSON='{CODEX_LOGIN}'
export FAKE_PROVIDER_SECRET_GH_TOKEN='{GITHUB_LOGIN}'
exec env -u WANDB_API_KEY -u {INSTANCE_VARIABLE} '{fake}' \"$@\"
",
                folder = folder.display(),
                bin = bin.display(),
                fake = env!("CARGO_BIN_EXE_prompting-time-fake-provider"),
            ),
        );
        fs::create_dir_all(folder.join("eevee")).unwrap();
        fs::write(
            folder.join("eevee/config.toml"),
            format!(
                "[providers.fake]\ncommand = [\"{folder}/provider\"]\n\n[stores]\nbuild = \"fake\"\nremote = \"file://{folder}/origin/{{repo}}\"\n",
                folder = folder.display()
            ),
        )
        .unwrap();
        Self {
            folder: folder.to_owned(),
        }
    }

    /// The machine's stores, as eevee keeps them in `eevee/`.
    pub fn stores(&self) -> Stores {
        let config = Config::load_from(&self.folder.join("eevee/config.toml")).unwrap();
        Stores::new(&self.folder.join("eevee/state"), config).recent_use(0)
    }

    /// Writes `repo`'s environment file.
    pub fn environment(&self, repo: &str, file: &Value) {
        let path = self.stores().environment_path(repo).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.to_string()).unwrap();
    }

    /// Commits `files` to `repo`'s origin on `branch`, made from its default branch, `main`, the
    /// first time; returns the commit.
    pub fn commit(&self, repo: &str, branch: &str, files: &[(&str, &str)]) -> String {
        let origin = self.folder.join("origin").join(repo);
        if !origin.exists() {
            fs::create_dir_all(&origin).unwrap();
            git(&origin, &["init", "-q", "--initial-branch=main"]);
            git(&origin, &["config", "uploadpack.allowFilter", "true"]);
            git(
                &origin,
                &["config", "uploadpack.allowAnySHA1InWant", "true"],
            );
        }
        let started = !git(&origin, &["branch", "--list", "main"]).is_empty();
        if started && branch != "main" {
            match git(&origin, &["branch", "--list", branch]).is_empty() {
                true => git(&origin, &["checkout", "-q", "-b", branch, "main"]),
                false => git(&origin, &["checkout", "-q", branch]),
            };
        }
        for (path, text) in files {
            fs::write(origin.join(path), text).unwrap();
        }
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "invented commit"]);
        git(&origin, &["checkout", "-q", "main"]);
        git(&origin, &["rev-parse", branch])
    }

    /// Builds `repo`'s dependency store on the fake, as `eevee-env store build` does.
    pub fn build(&self, repo: &str) {
        build(&self.folder, repo).unwrap();
    }

    /// The instance's sandboxes on the fake, pausing after `idle` between turns.
    pub fn sandboxes(&self, idle: Option<Duration>) -> Sandboxes {
        let folder = self.folder.clone();
        Sandboxes {
            provider: Some(vec![self.folder.join("provider").display().to_string()]),
            forge_key: Some(INSTANCE_KEY.to_owned()),
            image: Some(IMAGE.to_owned()),
            sessions: self.folder.join("sessions"),
            idle,
            repos: Some(Repos::new(
                self.stores(),
                &self.folder,
                self.folder.join("repos"),
                Some(Arc::new(move |repo: &str, _: &AtomicBool| {
                    build(&folder, repo)
                })),
                GIT_WITHHELD,
            )),
        }
    }

    /// The definition of each sandbox that exists now.
    pub fn live(&self) -> Vec<Value> {
        let envs = fs::read_dir(self.folder.join("state/envs")).into_iter();
        envs.flatten()
            .flatten()
            .filter_map(|env| fs::read(env.path().join("meta.json")).ok())
            .map(|meta| serde_json::from_slice::<Value>(&meta).unwrap()["definition"].clone())
            .collect()
    }

    /// What the stand-in `claude` in the sandboxes wrote as `name`.
    pub fn read(&self, name: &str) -> String {
        fs::read_to_string(self.folder.join("sandbox-bin").join(name)).unwrap_or_default()
    }
}

/// Builds `repo`'s dependency store on the fake in `folder`, as `eevee-env store build` does.
pub fn build(folder: &Path, repo: &str) -> Result<(), NotBuilt> {
    let out = Command::new(env!("CARGO_BIN_EXE_prompting-time-server"))
        .args(["eevee-env", "store", "build", repo])
        .env("EEVEE_CONFIG", folder.join("eevee/config.toml"))
        .env("EEVEE_STATE", folder.join("eevee/state"))
        .env("PATH", "/usr/bin:/bin")
        .output_locked()
        .unwrap();
    match out.status.success() {
        true => Ok(()),
        false => Err(NotBuilt::Failed(format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))),
    }
}

/// A host in `folder`: the cloud instance's with `sandboxes`, the Mac's without. Its own `claude`
/// in `cli/`, which runs `turn`, notes each start in `cli/local-runs`; the Mac runs it, its
/// sessions in `home/`.
pub async fn host(
    folder: &Path,
    turn: &str,
    sandboxes: Option<Sandboxes>,
    withheld_variables: &'static [&'static str],
) -> Arc<Host> {
    let cli = folder.join("cli");
    executable(&cli.join("claude.py"), &format!("{CLAUDE}\n{turn}\n"));
    executable(
        &cli.join("claude"),
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{cli}/local-runs'\nexec python3 '{cli}/claude.py' \"$@\"\n",
            cli = cli.display()
        ),
    );
    Arc::new(
        Host::start(HostOptions {
            data_dir: folder.join("data"),
            plugin_state_dir: None,
            plugin_cache_dir: None,
            withheld_variables,
            plugin_users: false,
            forge_key_file: None,
            storage_helper: None,
            max_root_runs: 5,
            codex_signed_in: Some(false),
            cli_dir: Some(cli),
            claude_health: None,
            sandboxes,
            cli_home: Some(folder.join("home")),
            forge: None,
        })
        .await,
    )
}

/// Records `provider`'s login as saved, as a Slack sign-in does once Forge holds it.
pub async fn sign_in(host: &Host, provider: ProviderId) {
    let core = host.handler().core().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.unwrap().as_secs() as i64;
    let cli = provider.display_name().to_lowercase();
    let secret = match provider {
        ProviderId::Claude => "CLAUDE_CODE_OAUTH_TOKEN",
        ProviderId::Codex => "CODEX_AUTH_JSON",
        ProviderId::Devin => "DEVIN_CREDS",
    };
    core.store()
        .save_login(secret, &cli, now, None)
        .await
        .unwrap();
    core.set_login_failed(provider, false);
}

/// git in `dir`, as an invented user; its output, trimmed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Invented",
            "-c",
            "user.email=invented@example.com",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output_locked()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}
