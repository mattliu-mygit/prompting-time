//! The cloud instance's sandboxes on eevee's fake provider (`prompting-time-fake-provider`), which
//! makes each one a folder under `state/envs/`, its `/` at `$FAKE_PROVIDER_ROOT`. Its commands run
//! on this machine with the stand-ins in `sandbox-bin/`: `claude`, and `id`, `setpriv` and `chown`
//! for eevee's switch to the agent's user, which a test can't really make.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use prompting_time_api::{Host, HostOptions};
use prompting_time_core::providers::ProviderId;
use prompting_time_core::providers::eevee::Sandboxes;
use serde_json::Value;

use super::{CLAUDE, executable};

/// The instance's own Forge key, which only the provider may get.
pub const INSTANCE_KEY: &str = "invented-instance-forge-key-0123";
/// Matt's Claude login, as the fake holds the Forge secret.
pub const CLAUDE_LOGIN: &str = "invented-claude-login-4567";
/// The stand-in's turn: it answers INVENTED-ANSWER, in a message of its own each turn, as Claude's
/// ids are, since eevee's bridge records a turn's message by Claude's id.
pub const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}], mid='message-' + str(os.getpid()))\nresult()";
pub const IMAGE: &str = "registry.example.com/prompting-time-server:invented";

/// Lines the stand-in `claude` runs before a turn's own: it keeps the session where Claude does,
/// so eevee can save it, and notes the sandbox it ran in and what its environment held.
const IN_SANDBOX: &str = "\
home = pathlib.Path(os.environ['FAKE_PROVIDER_ROOT'] + os.environ['HOME'])
project = home / '.claude/projects/invented'
project.mkdir(parents=True, exist_ok=True)
with open(project / (session + '.jsonl'), 'a') as file:
    file.write('{}\\n')
append('sandboxes', os.environ['FAKE_PROVIDER_ROOT'])
record('env', {name: os.environ.get(name) for name in ['CLAUDE_CODE_OAUTH_TOKEN', 'WANDB_API_KEY', 'PT_FORGE_KEY', 'PT_BEARER_TOKEN', 'STANDIN_UID']})";

pub struct FakeSandboxes {
    pub folder: PathBuf,
}

impl FakeSandboxes {
    /// In `folder`, with the stand-in `claude` running `turn` in each sandbox.
    pub fn new(folder: &Path, turn: &str) -> Self {
        let bin = folder.join("sandbox-bin");
        executable(
            &bin.join("claude"),
            &format!("{CLAUDE}\n{IN_SANDBOX}\n{turn}\n"),
        );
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
        // The provider notes what it was given, then serves without the key: the fake gives its
        // commands its own environment, where CoreWeave gives a sandbox none of the provider's.
        executable(
            &folder.join("provider"),
            &format!(
                "#!/bin/sh
env | grep -E '^(WANDB_API_KEY|PT_[A-Z_]*|SLACK_[A-Z_]*)=' > '{folder}/provider-env'
export PATH='{bin}:/usr/local/bin:/usr/bin:/bin' FAKE_PROVIDER_STATE='{folder}/state'
export FAKE_PROVIDER_SECRET_CLAUDE_CODE_OAUTH_TOKEN='{CLAUDE_LOGIN}'
exec env -u WANDB_API_KEY '{fake}' \"$@\"
",
                folder = folder.display(),
                bin = bin.display(),
                fake = env!("CARGO_BIN_EXE_prompting-time-fake-provider"),
            ),
        );
        Self {
            folder: folder.to_owned(),
        }
    }

    /// The instance's sandboxes on the fake, pausing after `idle` between turns.
    pub fn sandboxes(&self, idle: Option<Duration>) -> Sandboxes {
        Sandboxes {
            provider: Some(vec![self.folder.join("provider").display().to_string()]),
            forge_key: Some(INSTANCE_KEY.to_owned()),
            image: Some(IMAGE.to_owned()),
            sessions: self.folder.join("sessions"),
            idle,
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

/// A host in `folder`: the cloud instance's with `sandboxes`, the Mac's without. Its own `claude`
/// in `cli/`, which runs `turn`, notes each start in `cli/local-runs`; the Mac runs it.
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
            withheld_variables,
            plugin_users: false,
            forge_key_file: None,
            max_root_runs: 5,
            codex_signed_in: Some(false),
            cli_dir: Some(cli),
            sandboxes,
        })
        .await,
    )
}

/// Records Claude's login as saved, as a Slack sign-in does once Forge holds it.
pub async fn sign_in_to_claude(host: &Host) {
    let core = host.handler().core().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let now = now.unwrap().as_secs() as i64;
    core.store().save_login("claude", now).await.unwrap();
    core.set_login_failed(ProviderId::Claude, false);
}
