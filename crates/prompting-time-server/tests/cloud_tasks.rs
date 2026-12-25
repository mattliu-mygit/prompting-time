//! The cloud instance's tasks: each Claude or Codex task runs in a sandbox of its own that eevee's
//! provider makes (here eevee's fake provider, `support::sandboxes`), never as a process of the
//! instance; a task on a repo starts from the repo's dependency store with its branch checked
//! out, a task on a folder is refused, and Devin runs nowhere. The Mac's tasks run as before.
//! Every ID, token, repo and image here is invented.

mod support;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once};
use std::time::Duration;

use eevee_env::from_store::Report;
use eevee_os::spawn::Spawn;
use prompting_time_api::{
    AnswerEnvironmentProposalRequest, ArchiveConversationRequest, CommandError,
    ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    EnvironmentFileCopy, EnvironmentImages, EnvironmentKeyChange, EnvironmentMacSecret,
    EnvironmentProposal, EnvironmentSyncOutcome, EnvironmentSyncReport, Host, InterruptRunRequest,
    LoadConversationRequest, LoadTimelineRequest, MoveDirection, ProviderId, Request, Response,
    RollupStatus, RoutingProfile, SetModelChoiceRequest, SubmitMessageRequest,
    SyncEnvironmentsRequest, ThinkingPreference, TimelinePage,
};
use prompting_time_core::providers::eevee::{NotBuilt, Repos};
use prompting_time_server::stores::{self, StoreSync};
use prompting_time_server::{GIT_WITHHELD, SECRET_VARIABLES};
use serde_json::{Value, json};
use tokio::time::timeout;

use support::sandboxes::*;
use support::{HUNG, executable, until};

/// What the instance's own secrets hold in this test process, as `deploy/sandbox.args` gives them:
/// no sandbox may get a value of theirs. `GH_TOKEN` is Matt's GitHub login as the instance holds
/// it; a sandbox gets Forge's by name instead ([`GITHUB_LOGIN`]).
const INSTANCE_SECRETS: [(&str, &str); 6] = [
    ("PT_FORGE_KEY", INSTANCE_KEY),
    ("PT_BEARER_TOKEN", "invented-bearer-token-0123456789-abcdef"),
    ("GH_TOKEN", "invented-github-token-0123456789"),
    ("SLACK_APP_TOKEN", "xapp-invented-instance-0123"),
    ("SLACK_BOT_TOKEN", "xoxb-invented-instance-4567"),
    ("SLACK_USER_ID", "U0INVENTED8901"),
];
/// What the instance's variable that is no secret holds.
const INSTANCE_VALUE: &str = "invented-instance-value";
/// Two repos with an environment file, and one without, whose file Prompting Time proposes.
const REPO: &str = "example-org/widgets";
const OTHER_REPO: &str = "example-org/gizmos";
const BARE_REPO: &str = "example-org/gadgets";
/// A turn in a repo's checkout: given `COMMIT-SOMETHING` it commits a file and leaves another
/// uncommitted; it notes what the checkout holds, then answers.
const REPO_TURN: &str = r#"
import subprocess
def git(*args):
    return subprocess.run(['git', '-c', 'user.name=Invented', '-c', 'user.email=invented@example.com', *args], capture_output=True, text=True).stdout.strip()
if 'COMMIT-SOMETHING' in json.dumps(prompt):
    pathlib.Path('invented-new.txt').write_text('committed')
    git('add', 'invented-new.txt')
    git('commit', '-qm', 'invented task commit')
    pathlib.Path('invented-edit.txt').write_text('uncommitted')
append('checkouts', {'cwd': os.getcwd(), 'head': git('rev-parse', 'HEAD'), 'branch': git('branch', '--show-current'), 'log': git('log', '--format=%s', '-2').splitlines(), 'files': sorted(os.listdir('.'))})
assistant([{'type':'text','text':'INVENTED-ANSWER'}], mid='message-' + str(os.getpid()))
result()"#;
/// A turn in a repo's checkout that commits a file and pushes its branch to origin; it notes how
/// the push went, whether git's credential helper answers with `GH_TOKEN`, and the files under
/// the checkout's `.git` and the home that hold the token, then answers with the token.
const PUSH_TURN: &str = r#"
import subprocess
def git(*args):
    return subprocess.run(['git', '-c', 'user.name=Invented', '-c', 'user.email=invented@example.com', *args], capture_output=True, text=True).stdout.strip()
pathlib.Path('invented-pushed.txt').write_text('pushed')
git('add', 'invented-pushed.txt')
git('commit', '-qm', 'invented pushed commit')
token = os.environ['GH_TOKEN']
pushed = subprocess.run(['git', 'push', '-q', 'origin', git('branch', '--show-current')], capture_output=True, text=True)
asked = subprocess.run(['git', 'credential', 'fill'], input='protocol=https\nhost=github.com\n\n', capture_output=True, text=True, env=dict(os.environ, GIT_TERMINAL_PROMPT='0'))
home = os.environ['FAKE_PROVIDER_ROOT'] + os.environ['HOME']
stored = subprocess.run(['grep', '-rlF', '--', token, '.git', home], capture_output=True, text=True).stdout.split()
append('pushes', {'status': pushed.returncode, 'said': pushed.stderr, 'head': git('rev-parse', 'HEAD'), 'helper': 'password=' + token in asked.stdout.splitlines(), 'stored': stored})
assistant([{'type':'text','text':'pushed with ' + token}], mid='message-' + str(os.getpid()))
result()"#;

/// Sets the instance's secrets, and a variable of its own, in this process's environment once,
/// before any host starts.
fn instance_secrets() {
    static SET: Once = Once::new();
    // SAFETY: every test calls this before it starts a thread or a process that reads the
    // environment, and `Once` makes the others wait for it.
    SET.call_once(|| unsafe {
        for (name, value) in INSTANCE_SECRETS {
            std::env::set_var(name, value);
        }
        std::env::set_var(INSTANCE_VARIABLE, INSTANCE_VALUE);
    });
}

/// Asserts that no value of the instance's secrets reached a sandbox: neither a sandbox's
/// definition nor the environment the last CLI there had holds one.
fn assert_no_instance_secret(sandboxes: &FakeSandboxes) {
    let live = sandboxes
        .live()
        .into_iter()
        .map(|definition| definition.to_string());
    let seen: Vec<String> = live.chain([sandboxes.read("env")]).collect();
    for (name, value) in INSTANCE_SECRETS {
        assert!(
            seen.iter().all(|text| !text.contains(value)),
            "{name}: {seen:?}"
        );
    }
}

/// A new command's ID.
fn command_id() -> String {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    format!("invented-command-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

async fn call<T: TryFrom<Response, Error = CommandError>>(
    host: &Host,
    request: Request,
) -> Result<T, CommandError> {
    host.handler()
        .handle(request, &|_| {})
        .await
        .map(|response| response.try_into().unwrap())
}

async fn create(
    host: &Host,
    workspace: ConversationWorkspaceRequest,
) -> Result<ConversationSummary, CommandError> {
    let create = Request::CreateConversation(CreateConversationRequest {
        title: "Invented task".to_owned(),
        objective: String::new(),
        constraints: Vec::new(),
        workspace,
        routing_profile: RoutingProfile::Balanced,
    });
    call(host, create).await
}

async fn submit(
    host: &Host,
    conversation_id: &str,
    provider: ProviderId,
    text: &str,
) -> Result<(), CommandError> {
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: conversation_id.to_owned(),
        text: text.to_owned(),
        provider_override: Some(provider),
        command_id: command_id(),
    });
    host.handler().handle(submit, &|_| {}).await.map(|_| ())
}

/// Sends `text` to Claude and waits until the task's turn has ended, as `Completed` or `Failed`.
async fn turn(host: &Host, conversation_id: &str, text: &str) -> RollupStatus {
    turn_on(host, conversation_id, ProviderId::Claude, text).await
}

/// Sends `text` to `provider` and waits until the task's turn has ended.
async fn turn_on(
    host: &Host,
    conversation_id: &str,
    provider: ProviderId,
    text: &str,
) -> RollupStatus {
    submit(host, conversation_id, provider, text).await.unwrap();
    ended(host, conversation_id).await
}

/// Waits until the task's turn has ended, as `Completed` or `Failed`.
async fn ended(host: &Host, conversation_id: &str) -> RollupStatus {
    timeout(HUNG, async {
        loop {
            let request = LoadConversationRequest {
                conversation_id: conversation_id.to_owned(),
            };
            let task: ConversationSummary = call(host, Request::LoadConversation(request))
                .await
                .unwrap();
            match task.rollup_status {
                Some(status @ (RollupStatus::Completed | RollupStatus::Failed)) => return status,
                _ => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    })
    .await
    .expect("the turn never ended")
}

/// The lines of what the stand-ins in the sandboxes wrote as `name`.
fn lines(sandboxes: &FakeSandboxes, name: &str) -> Vec<String> {
    sandboxes.read(name).lines().map(str::to_owned).collect()
}

/// The thread each `thread/resume` the stand-in `codex` read named.
fn codex_resumes(sandboxes: &FakeSandboxes) -> Vec<String> {
    let messages = lines(sandboxes, "log.jsonl").into_iter();
    let messages = messages.map(|line| serde_json::from_str::<Value>(&line).unwrap());
    messages
        .filter(|message| message["method"] == "thread/resume")
        .map(|message| message["params"]["threadId"].as_str().unwrap().to_owned())
        .collect()
}

/// The texts of the task's timeline.
async fn timeline(host: &Host, conversation_id: &str) -> Vec<String> {
    let request = LoadTimelineRequest {
        conversation_id: conversation_id.to_owned(),
        cursor: None,
        limit: 200,
    };
    let page: TimelinePage = call(host, Request::LoadTimeline(request)).await.unwrap();
    page.items.into_iter().map(|item| item.content).collect()
}

/// A cloud instance signed in to Claude and Codex, in a new folder whose sandboxes run `turn`
/// (Claude's) and pause after `idle`.
async fn cloud(
    turn: &str,
    idle: Option<Duration>,
) -> (tempfile::TempDir, FakeSandboxes, std::sync::Arc<Host>) {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), turn);
    let host = host(
        folder.path(),
        turn,
        Some(sandboxes.sandboxes(idle)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    sign_in(&host, ProviderId::Codex.into()).await;
    (folder, sandboxes, host)
}

#[tokio::test]
async fn a_task_with_no_repo_answers_from_a_sandbox_of_its_own_and_its_next_turn_goes_on_there() {
    let (folder, sandboxes, host) = cloud(ANSWERS, None).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    assert!(
        timeline(&host, &task.id)
            .await
            .contains(&"INVENTED-ANSWER".to_owned())
    );
    // The sandbox stays between turns: one, made from the image, given only Claude's login.
    let live = sandboxes.live();
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0]["image"], IMAGE);
    assert_eq!(live[0]["secrets"], json!(["CLAUDE_CODE_OAUTH_TOKEN"]));
    assert_eq!(live[0]["network"]["hosts"], json!(["api.anthropic.com"]));

    assert_eq!(
        turn(&host, &task.id, "Invented follow-up?").await,
        RollupStatus::Completed
    );
    let answers = timeline(&host, &task.id).await;
    assert_eq!(
        answers
            .iter()
            .filter(|text| *text == "INVENTED-ANSWER")
            .count(),
        2
    );
    let roots: Vec<String> = sandboxes
        .read("sandboxes")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0], roots[1], "both turns ran in the one sandbox");
    let argvs: Vec<Value> = (sandboxes.read("argvs").lines())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session = argvs[0].as_array().unwrap().iter().find_map(|arg| {
        arg.as_str()
            .and_then(|arg| arg.strip_prefix("--session-id="))
    });
    let session = session.expect("the first turn starts a session");
    assert!(
        argvs[1]
            .as_array()
            .unwrap()
            .contains(&json!(format!("--resume={session}")))
    );
    // Claude ran as eevee's agent user there, signed in from the Forge secret, and nothing ran here.
    let env: Value = serde_json::from_str(&sandboxes.read("env")).unwrap();
    assert_eq!(env["CLAUDE_CODE_OAUTH_TOKEN"], CLAUDE_LOGIN);
    assert_eq!(env["STANDIN_UID"], "10001");
    assert!(!folder.path().join("cli/local-runs").exists());

    host.shutdown().await;
    // Stopping the instance saves the session and deletes its sandbox.
    assert!(sandboxes.live().is_empty());
    assert!(
        folder
            .path()
            .join(format!("sessions/{session}.tar.gz"))
            .exists()
    );

    // Started again, the instance resumes the task from that archive in a new sandbox.
    let host = support::sandboxes::host(
        folder.path(),
        ANSWERS,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    assert_eq!(
        turn(&host, &task.id, "Invented return?").await,
        RollupStatus::Completed
    );
    let roots: Vec<String> = sandboxes
        .read("sandboxes")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(roots.len(), 3);
    assert_ne!(roots[1], roots[2]);
    let last = sandboxes.read("argvs").lines().last().unwrap().to_owned();
    assert!(last.contains(&format!("--resume={session}")), "{last}");
    host.shutdown().await;
}

#[tokio::test]
async fn an_idle_task_gives_up_its_sandbox_and_its_next_turn_resumes_in_a_new_one() {
    let (folder, sandboxes, host) = cloud(ANSWERS, Some(Duration::from_secs(1))).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    timeout(HUNG, async {
        while !sandboxes.live().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the idle sandbox was never deleted");
    let archives: Vec<_> = std::fs::read_dir(folder.path().join("sessions"))
        .unwrap()
        .collect();
    assert_eq!(archives.len(), 1);

    assert_eq!(
        turn(&host, &task.id, "Invented follow-up?").await,
        RollupStatus::Completed
    );
    let roots: Vec<String> = sandboxes
        .read("sandboxes")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(roots.len(), 2);
    assert_ne!(
        roots[0], roots[1],
        "the second turn resumed in a new sandbox"
    );
    let last = sandboxes.read("argvs").lines().last().unwrap().to_owned();
    assert!(last.contains("--resume="), "{last}");
    assert_eq!(
        timeline(&host, &task.id)
            .await
            .iter()
            .filter(|text| *text == "INVENTED-ANSWER")
            .count(),
        2
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_codex_task_answers_from_a_sandbox_of_its_own_and_resumes_there_after_a_restart() {
    let (folder, sandboxes, host) = cloud(ANSWERS, None).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    for text in ["Invented question?", "Invented follow-up?"] {
        let ended = turn_on(&host, &task.id, ProviderId::Codex, text).await;
        assert_eq!(ended, RollupStatus::Completed, "{text}");
    }
    let said = timeline(&host, &task.id).await;
    assert_eq!(said.iter().filter(|text| *text == "Hello.").count(), 2);
    // Both turns ran on one app-server in one sandbox, made from the image, given only Codex's
    // login, which eevee wrote as its auth.json for Codex there with its refresh token emptied,
    // run as eevee's agent user.
    let live = sandboxes.live();
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(live[0]["image"], IMAGE);
    assert_eq!(live[0]["secrets"], json!(["CODEX_AUTH_JSON"]));
    assert_eq!(
        live[0]["network"]["hosts"],
        json!(["api.openai.com", "chatgpt.com"])
    );
    assert_eq!(lines(&sandboxes, "sandboxes").len(), 1);
    assert_eq!(sandboxes.read("login"), CODEX_LOGIN_WRITTEN);
    let env: Value = serde_json::from_str(&sandboxes.read("env")).unwrap();
    assert_eq!(env["STANDIN_UID"], "10001");

    host.shutdown().await;
    // Stopping the instance saves the session, under the task's name, and deletes its sandbox.
    assert!(sandboxes.live().is_empty());
    let archive = format!("sessions/codex-{}.tar.gz", task.id);
    assert!(folder.path().join(archive).exists());

    // Started again, the instance resumes the thread from that archive in a new sandbox.
    let host = support::sandboxes::host(
        folder.path(),
        ANSWERS,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Codex.into()).await;
    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented return?").await;
    assert_eq!(ended, RollupStatus::Completed);
    let roots = lines(&sandboxes, "sandboxes");
    assert_eq!(roots.len(), 2);
    assert_ne!(roots[0], roots[1]);
    assert_eq!(codex_resumes(&sandboxes), ["thread-1"]);
    host.shutdown().await;
}

#[tokio::test]
async fn an_idle_codex_task_gives_up_its_sandbox_and_its_next_turn_resumes_in_a_new_one() {
    let (folder, sandboxes, host) = cloud(ANSWERS, Some(Duration::from_secs(1))).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented question?").await;
    assert_eq!(ended, RollupStatus::Completed);
    timeout(HUNG, async {
        while !sandboxes.live().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the idle sandbox was never deleted");
    let archive = format!("sessions/codex-{}.tar.gz", task.id);
    assert!(folder.path().join(archive).exists());

    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented follow-up?").await;
    assert_eq!(ended, RollupStatus::Completed);
    let roots = lines(&sandboxes, "sandboxes");
    assert_eq!(roots.len(), 2);
    assert_ne!(
        roots[0], roots[1],
        "the second turn resumed in a new sandbox"
    );
    assert_eq!(codex_resumes(&sandboxes), ["thread-1"]);
    let said = timeline(&host, &task.id).await;
    assert_eq!(said.iter().filter(|text| *text == "Hello.").count(), 2);
    host.shutdown().await;
}

/// A Codex task whose thread fails to open again on a newly chosen model goes on: that turn
/// fails, and the next opens the thread on the model, rather than every later turn being refused.
#[tokio::test]
async fn a_codex_task_whose_thread_failed_to_reopen_on_a_new_model_opens_it_on_the_next_turn() {
    let (_folder, sandboxes, host) = cloud(ANSWERS, None).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented question?").await;
    assert_eq!(ended, RollupStatus::Completed);
    let choose = Request::SetModelChoice(SetModelChoiceRequest {
        conversation_id: task.id.clone(),
        provider: ProviderId::Codex,
        model: Some("invented-codex-model".to_owned()),
    });
    call::<()>(&host, choose).await.unwrap();
    std::fs::write(sandboxes.folder.join("sandbox-bin/resume.refuse"), "").unwrap();
    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented follow-up?").await;
    assert_eq!(ended, RollupStatus::Failed);

    let ended = turn_on(&host, &task.id, ProviderId::Codex, "Invented return?").await;
    assert_eq!(ended, RollupStatus::Completed);
    assert_eq!(codex_resumes(&sandboxes), ["thread-1", "thread-1"]);
    let argvs = lines(&sandboxes, "argvs");
    assert!(
        argvs.last().unwrap().contains("invented-codex-model"),
        "{argvs:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_codex_turn_in_a_sandbox_picks_its_effort_from_the_sandboxs_model_list_and_reports_it() {
    let (_folder, sandboxes, host) = cloud(ANSWERS, None).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    let manual = |level: &str| ThinkingPreference::Manual {
        level: level.to_owned(),
    };
    let sent = |method: &str| -> Vec<Value> {
        let log = lines(&sandboxes, "log.jsonl").into_iter();
        log.map(|line| serde_json::from_str::<Value>(&line).unwrap())
            .filter(|message| message["method"] == method)
            .map(|message| message["params"].clone())
            .collect()
    };
    // Provider default is the model's own default, as no Codex config is loaded there; every
    // turn sends its effort.
    for (thinking, effort) in [
        (ThinkingPreference::ProviderDefault, "medium"),
        (manual("low"), "low"),
        (manual("ultra"), "ultra"),
    ] {
        let submit = Request::SubmitMessage(SubmitMessageRequest {
            context_budget: None,
            thinking: Some(thinking),
            conversation_id: task.id.clone(),
            text: "Invented question?".to_owned(),
            provider_override: Some(ProviderId::Codex),
            command_id: command_id(),
        });
        host.handler().handle(submit, &|_| {}).await.unwrap();
        assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
        assert_eq!(sent("turn/start").last().unwrap()["effort"], effort);
        let request = LoadConversationRequest {
            conversation_id: task.id.clone(),
        };
        let summary: ConversationSummary = call(&host, Request::LoadConversation(request))
            .await
            .unwrap();
        let reported = summary.thinking_configuration.unwrap();
        assert_eq!(reported.model, "stand-in-model");
        assert_eq!(
            reported.supported_efforts,
            ["low", "medium", "high", "xhigh", "ultra"]
        );
        assert_eq!(reported.configured_effort.as_deref(), Some(effort));
    }
    // The list came from the sandbox's own app-server, and no config was read there.
    assert!(!sent("model/list").is_empty());
    assert!(sent("config/read").is_empty());

    // An effort the model doesn't list is refused before the turn.
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: Some(manual("max")),
        conversation_id: task.id.clone(),
        text: "Invented question?".to_owned(),
        provider_override: Some(ProviderId::Codex),
        command_id: command_id(),
    });
    host.handler().handle(submit, &|_| {}).await.unwrap();
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Failed);
    assert_eq!(sent("turn/start").len(), 3);
    let said = timeline(&host, &task.id).await;
    assert!(
        said.iter()
            .any(|text| text.starts_with("The requested thinking effort is unavailable")),
        "{said:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn only_the_provider_gets_the_instances_forge_key_and_no_sandbox_its_environment() {
    let (folder, sandboxes, host) = cloud(ANSWERS, None).await;
    for (provider, entrypoint) in [
        (ProviderId::Claude, json!("prompting-time")),
        (ProviderId::Codex, Value::Null),
    ] {
        let task = create(&host, ConversationWorkspaceRequest::Projectless)
            .await
            .unwrap();
        let ended = turn_on(&host, &task.id, provider, "Invented question?").await;
        assert_eq!(ended, RollupStatus::Completed, "{provider:?}");
        // The CLI there had none of the instance's environment, secret or not, nor Codex its
        // login's variable, nor GitHub's with no repo; Claude has only the entrypoint name it
        // has on the Mac.
        let env: Value = serde_json::from_str(&sandboxes.read("env")).unwrap();
        for name in [
            "WANDB_API_KEY",
            "PT_FORGE_KEY",
            "PT_BEARER_TOKEN",
            "GH_TOKEN",
            INSTANCE_VARIABLE,
            "CODEX_AUTH_JSON",
        ] {
            assert_eq!(env[name], Value::Null, "{provider:?}: {name}");
        }
        assert_eq!(env["CLAUDE_CODE_ENTRYPOINT"], entrypoint, "{provider:?}");
        assert_no_instance_secret(&sandboxes);
    }
    let provider = std::fs::read_to_string(folder.path().join("provider-env")).unwrap();
    assert_eq!(provider.trim(), format!("WANDB_API_KEY={INSTANCE_KEY}"));
    // The sandboxes' definitions name nothing of the instance's.
    let live = sandboxes.live();
    assert_eq!(live.len(), 2);
    for definition in live.iter().map(Value::to_string) {
        assert!(!definition.contains(INSTANCE_VALUE), "{definition}");
    }
    host.shutdown().await;
}

#[tokio::test]
async fn a_task_on_a_folder_or_a_repo_not_named_owner_name_is_refused_and_devin_runs_nowhere() {
    let (folder, _sandboxes, host) = cloud(ANSWERS, None).await;
    let repo = folder.path().join("invented-repo");
    std::fs::create_dir(&repo).unwrap();
    let path = repo.display().to_string();
    for workspace in [
        ConversationWorkspaceRequest::Direct { path: path.clone() },
        ConversationWorkspaceRequest::Isolated { path },
    ] {
        let refused = create(&host, workspace).await.unwrap_err();
        assert_eq!(refused.code, "folder-tasks-refused");
    }
    for (repository, branch) in [("widgets", None), (REPO, Some("--upload-pack=x"))] {
        let refused = create(&host, on(repository, branch)).await.unwrap_err();
        assert_eq!(refused.code, "invalid-repo", "{repository} {branch:?}");
    }
    let providers = host.handler().providers();
    let available = |id: ProviderId| {
        let id = id.into();
        providers.iter().find(|p| p.id == id).unwrap().available
    };
    assert!(available(ProviderId::Claude) && available(ProviderId::Codex));
    assert!(!available(ProviderId::Devin));
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    let request = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: task.id.clone(),
        text: "Invented question?".to_owned(),
        provider_override: Some(ProviderId::Devin),
        command_id: command_id(),
    });
    assert!(host.handler().handle(request, &|_| {}).await.is_err());
    host.shutdown().await;
}

#[tokio::test]
async fn without_a_saved_login_a_turn_says_to_sign_in() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), ANSWERS);
    let host = host(
        folder.path(),
        ANSWERS,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    for (provider, cli) in [(ProviderId::Claude, "claude"), (ProviderId::Codex, "codex")] {
        let refused = submit(&host, &task.id, provider, "Invented question?")
            .await
            .unwrap_err();
        assert_eq!(
            refused.message,
            format!("Sign in to {cli}, then try again.")
        );
    }
    assert!(
        !folder.path().join("provider-env").exists(),
        "no provider started"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_sandbox_that_cant_start_fails_the_turn_saying_why_and_nothing_runs_here() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let fake = FakeSandboxes::new(folder.path(), ANSWERS);
    let mut sandboxes = fake.sandboxes(None);
    sandboxes.forge_key = None;
    let host = host(folder.path(), ANSWERS, Some(sandboxes), SECRET_VARIABLES).await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Failed
    );
    let said = timeline(&host, &task.id).await;
    assert!(
        said.iter()
            .any(|text| text.contains("no Forge key (PT_FORGE_KEY)")),
        "{said:?}"
    );
    assert!(!folder.path().join("cli/local-runs").exists());
    host.shutdown().await;
}

#[tokio::test]
async fn a_refused_sandbox_fails_the_turn_saying_coreweave_refused_it() {
    let (folder, sandboxes, host) = cloud(ANSWERS, None).await;
    // The fake refuses a sandbox whose login secret it doesn't hold, as CoreWeave does.
    let provider = folder.path().join("provider");
    let script = std::fs::read_to_string(&provider).unwrap();
    executable(
        &provider,
        &script.replace(
            "FAKE_PROVIDER_SECRET_CLAUDE_CODE_OAUTH_TOKEN",
            "FAKE_PROVIDER_SECRET_NONE",
        ),
    );
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Failed
    );
    let said = timeline(&host, &task.id).await;
    assert!(
        said.iter()
            .any(|text| text.contains("CoreWeave refused or lost Claude's sandbox")),
        "{said:?}"
    );
    assert!(sandboxes.live().is_empty());
    host.shutdown().await;
}

#[tokio::test]
async fn the_mac_runs_its_tasks_here_as_before_repo_tasks_included() {
    let folder = tempfile::tempdir().unwrap();
    let host = host(folder.path(), ANSWERS, None, &[]).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    assert!(
        timeline(&host, &task.id)
            .await
            .contains(&"INVENTED-ANSWER".to_owned())
    );
    // The turn's Claude ran here, as the stand-in's record of its arguments beside it says.
    assert!(folder.path().join("cli/args").exists());
    let repo = folder.path().join("invented-repo");
    std::fs::create_dir(&repo).unwrap();
    let path = repo.display().to_string();
    create(&host, ConversationWorkspaceRequest::Direct { path })
        .await
        .unwrap();
    let refused = create(&host, on(REPO, None)).await.unwrap_err();
    assert_eq!(refused.code, "repo-tasks-on-cloud");
    host.shutdown().await;
}

/// A task on `repository` at `branch`.
fn on(repository: &str, branch: Option<&str>) -> ConversationWorkspaceRequest {
    ConversationWorkspaceRequest::Remote {
        repository: repository.to_owned(),
        git_ref: branch.map(str::to_owned),
    }
}

/// [`REPO`] with an environment file whose store's setup installs `deps/x` beside the checkout,
/// a store built from `main`, and a branch `feature` one commit past it; returns that commit.
fn widgets(sandboxes: &FakeSandboxes, build: bool) -> String {
    sandboxes.commit(
        REPO,
        "main",
        &[("go.sum", "invented\n"), ("README", "widgets\n")],
    );
    environment(sandboxes, REPO, "installed");
    if build {
        sandboxes.build(REPO);
    }
    sandboxes.commit(REPO, "feature", &[("feature.txt", "invented feature\n")])
}

/// Writes `repo`'s environment file, whose store's setup writes `installed` to `deps/x`.
fn environment(sandboxes: &FakeSandboxes, repo: &str, installed: &str) {
    let setup = format!("cd head && mkdir -p deps && echo {installed} > deps/x");
    sandboxes.environment(
        repo,
        &json!({"image": IMAGE, "setup": setup, "store": {"lockfiles": ["go.sum"]}}),
    );
}

/// What the stand-in noted of each checkout it ran in.
fn checkouts(sandboxes: &FakeSandboxes) -> Vec<Value> {
    let lines = lines(sandboxes, "checkouts").into_iter();
    lines
        .map(|line| serde_json::from_str(&line).unwrap())
        .collect()
}

#[tokio::test]
async fn a_task_on_a_repo_starts_from_its_store_with_its_branch_checked_out() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    let feature = widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    let checkout = &checkouts(&sandboxes)[0];
    assert!(
        checkout["cwd"]
            .as_str()
            .unwrap()
            .ends_with("/workspace/head"),
        "{checkout}"
    );
    assert_eq!(checkout["head"], feature.as_str());
    assert_eq!(checkout["branch"], "feature");
    // The store's dependencies, which only its snapshot holds, are there, untracked, beside the
    // branch's files.
    let files = checkout["files"].as_array().unwrap();
    for file in ["deps", "feature.txt", "go.sum"] {
        assert!(files.contains(&json!(file)), "{file}: {checkout}");
    }
    // eevee placed the session on the store (`session_from`): the branch's pack is kept in parts
    // beside the task's carry folder, for each sandbox the session opens.
    let sessions = std::fs::read_dir(folder.path().join("sessions")).unwrap();
    let packs: Vec<_> = (sessions.flatten())
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".store-pack"))
        .map(|entry| entry.path().join("part-0000"))
        .collect();
    assert!(
        matches!(packs.as_slice(), [part] if part.is_file()),
        "{packs:?}"
    );
    let live = sandboxes.live();
    assert_eq!(live.len(), 1, "{live:?}");
    // The sandbox gets GitHub's Forge secret by name, and may reach GitHub, to push; nothing of
    // the instance's own reaches it, its GitHub token included.
    assert_eq!(
        live[0]["secrets"],
        json!(["CLAUDE_CODE_OAUTH_TOKEN", "GH_TOKEN"])
    );
    assert_eq!(
        live[0]["network"]["hosts"],
        json!(["api.anthropic.com", "github.com", "api.github.com"])
    );
    let env: Value = serde_json::from_str(&sandboxes.read("env")).unwrap();
    assert_eq!(env["GH_TOKEN"], GITHUB_LOGIN);
    for name in ["PT_FORGE_KEY", "PT_BEARER_TOKEN", "WANDB_API_KEY"] {
        assert_eq!(env[name], Value::Null, "{name}");
    }
    assert_no_instance_secret(&sandboxes);
    let provider = std::fs::read_to_string(folder.path().join("provider-env")).unwrap();
    assert_eq!(provider.trim(), format!("WANDB_API_KEY={INSTANCE_KEY}"));
    host.shutdown().await;
}

#[tokio::test]
async fn a_task_on_a_repo_whose_file_has_no_store_yet_builds_its_first_store_and_starts_from_it() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    // The file is there, as one the Mac synced, and no store is.
    widgets(&sandboxes, false);
    let task = create(&host, on(REPO, None)).await.unwrap();
    let ended = turn(&host, &task.id, "Invented question?").await;
    let said = timeline(&host, &task.id).await;
    assert_eq!(ended, RollupStatus::Completed, "{said:?}");
    assert_eq!(stores_of(&sandboxes, REPO).len(), 1);
    let files = checkouts(&sandboxes)[0]["files"].clone();
    assert!(
        files.as_array().unwrap().contains(&json!("deps")),
        "{files}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn an_approved_files_first_store_is_built_by_the_next_task_after_a_restart() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    gadgets(&sandboxes);
    // Before the restart, the first build fails, so the approved file has no store.
    let mut failing = sandboxes.sandboxes(None);
    failing.repos = Some(Repos::new(
        sandboxes.stores(),
        &sandboxes.folder,
        sandboxes.folder.join("repos"),
        Some(Arc::new(|_: &str, _: &AtomicBool| {
            Err(NotBuilt::Failed("invented build failure".to_owned()))
        })),
        GIT_WITHHELD,
    ));
    let host =
        support::sandboxes::host(folder.path(), REPO_TURN, Some(failing), SECRET_VARIABLES).await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    answer(&host, &proposal, &proposal.sha256, true)
        .await
        .unwrap();
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Failed);
    assert!(stores_of(&sandboxes, BARE_REPO).is_empty());
    host.shutdown().await;

    let host = support::sandboxes::host(
        folder.path(),
        REPO_TURN,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let ended = turn(&host, &task.id, "Invented question again?").await;
    let said = timeline(&host, &task.id).await;
    assert_eq!(ended, RollupStatus::Completed, "{said:?}");
    assert_eq!(stores_of(&sandboxes, BARE_REPO).len(), 1);
    host.shutdown().await;
}

#[tokio::test]
async fn a_repo_tasks_commits_and_edits_survive_a_pause_and_resume_in_a_new_sandbox() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, Some(Duration::from_secs(1))).await;
    let feature = widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented change: COMMIT-SOMETHING").await,
        RollupStatus::Completed
    );
    timeout(HUNG, async {
        while !sandboxes.live().is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the idle sandbox was never deleted");
    let bundles = std::fs::read_dir(folder.path().join("sessions")).unwrap();
    let bundles = bundles
        .flatten()
        .filter(|entry| entry.path().join("task.bundle").is_file());
    assert_eq!(bundles.count(), 1, "the pause brought the task's work back");

    assert_eq!(
        turn(&host, &task.id, "Invented follow-up?").await,
        RollupStatus::Completed
    );
    let checkouts = checkouts(&sandboxes);
    assert_eq!(checkouts.len(), 2);
    let resumed = &checkouts[1];
    assert_ne!(checkouts[0]["cwd"], resumed["cwd"], "a new sandbox");
    assert_eq!(resumed["branch"], "feature");
    assert_eq!(resumed["head"], checkouts[0]["head"]);
    assert_ne!(resumed["head"], feature.as_str());
    assert_eq!(resumed["log"][0], "invented task commit");
    let files = resumed["files"].as_array().unwrap();
    for file in ["invented-new.txt", "invented-edit.txt", "deps"] {
        assert!(files.contains(&json!(file)), "{file}: {resumed}");
    }
    host.shutdown().await;
}

#[tokio::test]
async fn a_repo_task_resumes_after_a_restore_that_lost_the_instances_clones() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    let feature = widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    host.shutdown().await;

    // A successor's snapshot holds no clones; and the task's branch, which held the commit it
    // started from, was deleted from origin meanwhile: the new blob-less clone fetches that commit
    // when it's asked for it, as it does a blob.
    let clones = folder.path().join("repos");
    std::fs::remove_dir_all(&clones).unwrap();
    let origin = folder.path().join("origin").join(REPO);
    git(&origin, &["branch", "-qD", "feature"]);
    let host = support::sandboxes::host(
        folder.path(),
        REPO_TURN,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    assert_eq!(
        turn(&host, &task.id, "Invented follow-up?").await,
        RollupStatus::Completed
    );

    let checkouts = checkouts(&sandboxes);
    assert_eq!(checkouts.len(), 2);
    assert_eq!(checkouts[1]["head"], feature.as_str());
    assert_eq!(checkouts[1]["branch"], "feature");
    assert!(clones.join("example-org/widgets.git/HEAD").is_file());
    host.shutdown().await;
}

#[tokio::test]
async fn a_repo_tasks_agent_pushes_its_branch_with_githubs_forge_secret_kept_in_no_file() {
    let (_folder, sandboxes, host) = cloud(PUSH_TURN, None).await;
    widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented change, pushed?").await,
        RollupStatus::Completed
    );
    let pushes = lines(&sandboxes, "pushes");
    let push: Value = serde_json::from_str(&pushes[0]).unwrap();
    assert_eq!(push["status"], 0, "{push}");
    // origin's branch is the task's commit.
    let origin = sandboxes.folder.join("origin").join(REPO);
    assert_eq!(
        git(&origin, &["rev-parse", "feature"]),
        push["head"].as_str().unwrap()
    );
    assert_eq!(
        git(&origin, &["log", "--format=%s", "-1", "feature"]),
        "invented pushed commit"
    );
    // The checkout's credential helper answers with the variable, and no file holds the token.
    assert_eq!(push["helper"], true, "{push}");
    assert_eq!(push["stored"], json!([]), "{push}");
    // What the agent said with the token comes back with it replaced.
    let said = timeline(&host, &task.id).await;
    assert!(
        said.contains(&"pushed with [redacted]".to_owned()),
        "{said:?}"
    );
    assert!(
        said.iter().all(|text| !text.contains(GITHUB_LOGIN)),
        "{said:?}"
    );
    assert_no_instance_secret(&sandboxes);
    host.shutdown().await;
}

/// [`BARE_REPO`], which has no environment file, with a Go module on its default branch.
fn gadgets(sandboxes: &FakeSandboxes) {
    sandboxes.commit(
        BARE_REPO,
        "main",
        &[
            ("go.mod", "module example.org/gadgets\n\ngo 1.13\n"),
            ("go.sum", ""),
        ],
    );
}

/// The task as the instance shows it.
async fn task_now(host: &Host, conversation_id: &str) -> ConversationSummary {
    let request = LoadConversationRequest {
        conversation_id: conversation_id.to_owned(),
    };
    call(host, Request::LoadConversation(request))
        .await
        .unwrap()
}

/// Waits until the task shows the environment file proposed for its repo, and returns it.
async fn proposed(host: &Host, conversation_id: &str) -> EnvironmentProposal {
    timeout(HUNG, async {
        loop {
            match task_now(host, conversation_id).await.environment_proposal {
                Some(proposal) => return proposal,
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("no environment file was proposed")
}

async fn answer(
    host: &Host,
    proposal: &EnvironmentProposal,
    sha256: &str,
    approve: bool,
) -> Result<(), CommandError> {
    let request = AnswerEnvironmentProposalRequest {
        repository: proposal.repository.clone(),
        sha256: sha256.to_owned(),
        approve,
    };
    call(host, Request::AnswerEnvironmentProposal(request)).await
}

#[tokio::test]
async fn a_repo_with_no_environment_file_gets_one_proposed_and_its_tasks_start_once_matt_approves_it()
 {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let path = sandboxes.stores().environment_path(BARE_REPO).unwrap();
    let first = create(&host, on(BARE_REPO, None)).await.unwrap();
    let second = create(&host, on(BARE_REPO, None)).await.unwrap();
    for task in [&first, &second] {
        submit(&host, &task.id, ProviderId::Claude, "Invented question?")
            .await
            .unwrap();
    }
    // Both tasks show the one file proposed: a starter from the default branch's lockfiles,
    // naming the instance's own image.
    let proposal = proposed(&host, &first.id).await;
    assert_eq!(proposed(&host, &second.id).await, proposal);
    assert_eq!(proposal.repository, BARE_REPO);
    let file: Value = serde_json::from_str(&proposal.text).unwrap();
    assert_eq!(file["image"], IMAGE);
    assert_eq!(file["setup"], json!({"steps": [{"uses": "go"}]}));
    assert!(
        file["generated"]["note"]
            .as_str()
            .unwrap()
            .starts_with("Prompting Time wrote")
    );
    // Nothing runs from it before Matt approves it: no file, no store, no sandbox.
    assert!(!path.exists());
    assert!(stores_of(&sandboxes, BARE_REPO).is_empty());
    assert!(sandboxes.live().is_empty() && checkouts(&sandboxes).is_empty());
    assert_eq!(
        task_now(&host, &first.id).await.rollup_status,
        Some(RollupStatus::Active)
    );
    let refused = answer(&host, &proposal, "invented-other-hash", true).await;
    assert_eq!(refused.unwrap_err().code, "environment-proposal");
    assert!(!path.exists());

    answer(&host, &proposal, &proposal.sha256, true)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), proposal.text);
    for task in [&first, &second] {
        assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
        assert_eq!(task_now(&host, &task.id).await.environment_proposal, None);
    }
    // The repo's first store was built once, and both tasks started from it.
    assert_eq!(stores_of(&sandboxes, BARE_REPO).len(), 1);
    assert_eq!(checkouts(&sandboxes).len(), 2);
    let answered = answer(&host, &proposal, &proposal.sha256, true).await;
    assert_eq!(answered.unwrap_err().code, "environment-proposal");
    host.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_proposed_environment_file_writes_none_and_fails_the_waiting_turn() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    answer(&host, &proposal, &proposal.sha256, false)
        .await
        .unwrap();
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Failed);
    let said = timeline(&host, &task.id).await;
    assert!(
        said.iter()
            .any(|text| text.contains("proposed for the repo was cancelled")),
        "{said:?}"
    );
    assert!(
        !sandboxes
            .stores()
            .environment_path(BARE_REPO)
            .unwrap()
            .exists()
    );
    assert!(stores_of(&sandboxes, BARE_REPO).is_empty() && sandboxes.live().is_empty());
    assert_eq!(task_now(&host, &task.id).await.environment_proposal, None);
    // The instance's store forgot it: approving it now is refused.
    let approved = answer(&host, &proposal, &proposal.sha256, true).await;
    assert_eq!(approved.unwrap_err().code, "environment-proposal");
    host.shutdown().await;
}

#[tokio::test]
async fn a_proposed_environment_file_survives_a_restart_and_approves_with_its_hash() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    host.shutdown().await;
    // A Cargo lockfile on the default branch meanwhile: a starter made again would differ.
    sandboxes.commit(BARE_REPO, "main", &[("Cargo.lock", "# invented\n")]);

    let host = support::sandboxes::host(
        folder.path(),
        REPO_TURN,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    submit(
        &host,
        &task.id,
        ProviderId::Claude,
        "Invented question again?",
    )
    .await
    .unwrap();
    assert_eq!(proposed(&host, &task.id).await, proposal);
    answer(&host, &proposal, &proposal.sha256, true)
        .await
        .unwrap();
    let path = sandboxes.stores().environment_path(BARE_REPO).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), proposal.text);
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    host.shutdown().await;
}

#[tokio::test]
async fn approving_two_repos_files_builds_both_at_once_and_each_repos_tasks_share_one_build() {
    const SPARE_REPO: &str = "example-org/doohickeys";
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    gadgets(&sandboxes);
    sandboxes.commit(
        SPARE_REPO,
        "main",
        &[
            ("go.mod", "module example.org/doohickeys\n"),
            ("go.sum", ""),
        ],
    );
    // Each first build waits until another repo's has started, and fails if none does.
    let started = Arc::new((Mutex::new(Vec::<String>::new()), Condvar::new()));
    let (built, root) = (Arc::clone(&started), sandboxes.folder.clone());
    let mut placed = sandboxes.sandboxes(None);
    placed.repos = Some(Repos::new(
        sandboxes.stores(),
        &sandboxes.folder,
        sandboxes.folder.join("repos"),
        Some(Arc::new(move |repo: &str, _: &AtomicBool| {
            let (lock, changed) = &*built;
            let mut repos = lock.lock().unwrap();
            repos.push(repo.to_owned());
            changed.notify_all();
            let others = |repos: &mut Vec<String>| repos.iter().all(|other| other == repo);
            let (repos, waited) = changed.wait_timeout_while(repos, HUNG, others).unwrap();
            if waited.timed_out() {
                return Err(NotBuilt::Failed(format!("{repo} was built alone")));
            }
            drop(repos);
            support::sandboxes::build(&root, repo)
        })),
        GIT_WITHHELD,
    ));
    let host =
        support::sandboxes::host(folder.path(), REPO_TURN, Some(placed), SECRET_VARIABLES).await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let mut tasks = Vec::new();
    for repo in [BARE_REPO, BARE_REPO, SPARE_REPO] {
        let task = create(&host, on(repo, None)).await.unwrap();
        submit(&host, &task.id, ProviderId::Claude, "Invented question?")
            .await
            .unwrap();
        tasks.push(task);
    }
    for task in [&tasks[0], &tasks[2]] {
        let proposal = proposed(&host, &task.id).await;
        answer(&host, &proposal, &proposal.sha256, true)
            .await
            .unwrap();
    }
    for task in &tasks {
        assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    }
    let mut builds = started.0.lock().unwrap().clone();
    builds.sort();
    assert_eq!(builds, [SPARE_REPO, BARE_REPO]);
    host.shutdown().await;
}

/// Sends the Mac's `files`, each `(repo, text, replaces)`, and `images` when given.
async fn sync(
    host: &Host,
    files: &[(&str, &str, Option<&str>)],
    images: Option<EnvironmentImages>,
) -> EnvironmentSyncReport {
    let files = files
        .iter()
        .map(|(repository, text, replaces)| EnvironmentFileCopy {
            repository: (*repository).to_owned(),
            text: (*text).to_owned(),
            replaces: replaces.map(str::to_owned),
            without: Vec::new(),
        });
    let request = SyncEnvironmentsRequest {
        files: files.collect(),
        images,
    };
    call(host, Request::SyncEnvironments(request))
        .await
        .unwrap()
}

/// Each file's outcome in `report`.
fn outcomes(report: &EnvironmentSyncReport) -> Vec<&EnvironmentSyncOutcome> {
    report.files.iter().map(|file| &file.outcome).collect()
}

#[tokio::test]
async fn the_macs_environment_files_sync_unless_eevee_cant_read_them_or_their_secrets_are_the_macs()
{
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    let stores = sandboxes.stores();
    let named = json!({"image": IMAGE, "setup_secrets": ["INVENTED_READ_TOKEN"], "store": {"lockfiles": ["go.sum"]}}).to_string();
    let keychain = json!({"image": IMAGE, "setup_secrets": [
        "INVENTED_READ_TOKEN",
        {"name": "INVENTED_NPM_TOKEN", "from": "keychain", "service": "invented-service", "account": "invented"},
        {"name": "INVENTED_PIP_TOKEN", "command": ["invented-cli", "token"]},
    ]})
    .to_string();
    let invalid = json!({"setup": "make"}).to_string();
    let files = [
        (REPO, named.as_str(), None),
        (OTHER_REPO, keychain.as_str(), None),
        (BARE_REPO, invalid.as_str(), None),
    ];
    let report = sync(&host, &files, None).await;
    let EnvironmentSyncOutcome::Refused {
        reason,
        forge_secrets,
        ..
    } = outcomes(&report)[1]
    else {
        panic!("{report:?}");
    };
    assert_eq!(forge_secrets, &["INVENTED_NPM_TOKEN", "INVENTED_PIP_TOKEN"]);
    assert!(reason.contains("INVENTED_NPM_TOKEN (the Keychain item with service invented-service and account invented)"), "{reason}");
    assert!(reason.contains("only Forge secrets"), "{reason}");
    let EnvironmentSyncOutcome::Refused { reason, .. } = outcomes(&report)[2] else {
        panic!("{report:?}");
    };
    assert!(
        reason.starts_with("eevee can't read it: it names no image"),
        "{reason}"
    );
    assert_eq!(
        outcomes(&report)[0],
        &EnvironmentSyncOutcome::Synced {
            replaced: false,
            without: vec![]
        }
    );
    let path = |repo| stores.environment_path(repo).unwrap();
    assert_eq!(std::fs::read_to_string(path(REPO)).unwrap(), named);
    assert!(!path(OTHER_REPO).exists() && !path(BARE_REPO).exists());

    // The same file again, laid out otherwise, is unchanged.
    let pretty = serde_json::to_string_pretty(&serde_json::from_str::<Value>(&named).unwrap());
    let report = sync(&host, &[(REPO, &pretty.unwrap(), None)], None).await;
    assert_eq!(
        outcomes(&report),
        [&EnvironmentSyncOutcome::Unchanged { without: vec![] }]
    );
    assert_eq!(std::fs::read_to_string(path(REPO)).unwrap(), named);

    // A changed file isn't written until it names the cloud's file it replaces.
    let changed = json!({"image": "registry.example.com/invented-other:2", "setup_secrets": ["INVENTED_READ_TOKEN"], "store": {"lockfiles": ["go.sum"]}}).to_string();
    let report = sync(&host, &[(REPO, &changed, None)], None).await;
    let EnvironmentSyncOutcome::Differs {
        text,
        replaces,
        changes,
        ..
    } = outcomes(&report)[0].clone()
    else {
        panic!("{report:?}");
    };
    assert_eq!(text, changed);
    assert_eq!(
        changes,
        [EnvironmentKeyChange {
            key: "image".to_owned(),
            before: Some(json!(IMAGE).to_string()),
            after: Some(json!("registry.example.com/invented-other:2").to_string()),
        }]
    );
    assert_eq!(std::fs::read_to_string(path(REPO)).unwrap(), named);
    let wrong = sync(
        &host,
        &[(REPO, &changed, Some("invented-other-hash"))],
        None,
    )
    .await;
    assert!(matches!(
        outcomes(&wrong)[0],
        EnvironmentSyncOutcome::Differs { .. }
    ));
    let report = sync(&host, &[(REPO, &text, Some(&replaces))], None).await;
    assert_eq!(
        outcomes(&report),
        [&EnvironmentSyncOutcome::Synced {
            replaced: true,
            without: vec![]
        }]
    );
    assert_eq!(std::fs::read_to_string(path(REPO)).unwrap(), changed);
    host.shutdown().await;
}

#[tokio::test]
async fn a_file_whose_setup_secrets_are_the_macs_syncs_without_them_once_confirmed_and_is_unchanged_after()
 {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    let path = sandboxes.stores().environment_path(REPO).unwrap();
    let command = json!({"name": "INVENTED_NPM_TOKEN", "from": "command", "command": ["invented-cli", "token"], "fix": "sign in with invented-cli login"});
    let file = |image: &str| {
        json!({"image": image, "setup": "test -n \"$INVENTED_NPM_TOKEN\" || echo skipped", "setup_secrets": ["INVENTED_READ_TOKEN", command], "store": {"lockfiles": ["go.sum"]}}).to_string()
    };
    let send = |text: String, replaces: Option<String>, without: &[&str]| {
        let file = EnvironmentFileCopy {
            repository: REPO.to_owned(),
            text,
            replaces,
            without: without.iter().map(|name| (*name).to_owned()).collect(),
        };
        let request = SyncEnvironmentsRequest {
            files: vec![file],
            images: None,
        };
        let host = &host;
        async move {
            let report: EnvironmentSyncReport = (call(host, Request::SyncEnvironments(request)))
                .await
                .unwrap();
            report.files[0].outcome.clone()
        }
    };
    let dropped = vec![EnvironmentMacSecret {
        name: "INVENTED_NPM_TOKEN".to_owned(),
        fix: Some("sign in with invented-cli login".to_owned()),
    }];

    let EnvironmentSyncOutcome::Refused {
        forge_secrets,
        without,
        text,
        ..
    } = send(file(IMAGE), None, &[]).await
    else {
        panic!("not refused");
    };
    assert_eq!(forge_secrets, ["INVENTED_NPM_TOKEN"]);
    assert_eq!(without, dropped);
    assert!(!path.exists());
    assert_eq!(
        send(text.unwrap(), None, &["INVENTED_NPM_TOKEN"]).await,
        EnvironmentSyncOutcome::Synced {
            replaced: false,
            without: dropped.clone()
        }
    );
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let mut expected: Value = serde_json::from_str(&file(IMAGE)).unwrap();
    expected["setup_secrets"] = json!(["INVENTED_READ_TOKEN"]);
    assert_eq!(written, expected);
    assert_eq!(
        send(file(IMAGE), None, &[]).await,
        EnvironmentSyncOutcome::Unchanged {
            without: dropped.clone()
        }
    );

    // A changed file goes without them once confirmed, and replaces the cloud's file it names.
    let changed = file("registry.example.com/invented-other:2");
    assert!(matches!(
        send(changed.clone(), None, &[]).await,
        EnvironmentSyncOutcome::Refused { .. }
    ));
    let EnvironmentSyncOutcome::Differs {
        text,
        replaces,
        without,
        ..
    } = send(changed, None, &["INVENTED_NPM_TOKEN"]).await
    else {
        panic!("doesn't differ");
    };
    assert_eq!(without, ["INVENTED_NPM_TOKEN"]);
    let names: Vec<&str> = without.iter().map(String::as_str).collect();
    assert_eq!(
        send(text, Some(replaces), &names).await,
        EnvironmentSyncOutcome::Synced {
            replaced: true,
            without: dropped.clone()
        }
    );

    // A secret Matt didn't confirm, or one a step takes as its token, keeps the file from syncing.
    let mut more: Value = serde_json::from_str(&file(IMAGE)).unwrap();
    (more["setup_secrets"].as_array_mut().unwrap())
        .push(json!({"name": "INVENTED_PIP_TOKEN", "from": "env", "variable": "INVENTED_PIP"}));
    let EnvironmentSyncOutcome::Refused { without, .. } =
        send(more.to_string(), None, &["INVENTED_NPM_TOKEN"]).await
    else {
        panic!("not refused");
    };
    assert_eq!(without.len(), 2);
    let token = json!({"image": IMAGE, "setup": {"steps": [{"uses": "npm", "token": "INVENTED_NPM_TOKEN"}]}, "setup_secrets": [command]});
    let EnvironmentSyncOutcome::Refused {
        reason,
        without,
        text,
        ..
    } = send(token.to_string(), None, &["INVENTED_NPM_TOKEN"]).await
    else {
        panic!("not refused");
    };
    assert!(
        reason.contains(
            "eevee can't read it without them: setup's step 1 takes token INVENTED_NPM_TOKEN"
        ),
        "{reason}"
    );
    assert_eq!((without, text), (vec![], None));
    let written: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["image"], "registry.example.com/invented-other:2");
    host.shutdown().await;
}

#[tokio::test]
async fn a_synced_file_answers_the_proposal_for_its_repo_and_the_waiting_task_starts_with_it() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    let file = json!({"image": IMAGE, "setup": "cd head && mkdir -p deps && echo synced > deps/x", "store": {"lockfiles": ["go.sum"]}}).to_string();
    let report = sync(&host, &[(BARE_REPO, &file, None)], None).await;
    assert_eq!(
        outcomes(&report),
        [&EnvironmentSyncOutcome::Synced {
            replaced: false,
            without: vec![]
        }]
    );
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    assert_eq!(task_now(&host, &task.id).await.environment_proposal, None);
    // The task started from the store the synced file built, and the proposal is gone.
    assert_eq!(stores_of(&sandboxes, BARE_REPO).len(), 1);
    assert_eq!(checkouts(&sandboxes).len(), 1);
    let path = sandboxes.stores().environment_path(BARE_REPO).unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), file);
    // The instance's store forgot the proposal too.
    let answered = answer(&host, &proposal, &proposal.sha256, true).await;
    let refused = answered.unwrap_err();
    assert_eq!(refused.code, "environment-proposal");
    assert!(
        refused.message.starts_with("No environment file proposed"),
        "{refused:?}"
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_file_synced_in_another_case_answers_the_proposal_and_is_kept_as_the_task_names_the_repo()
{
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    proposed(&host, &task.id).await;
    // The Mac's disk ignores case, so its file may be named otherwise than the task's repo.
    let file = json!({"image": IMAGE, "setup": "cd head && mkdir -p deps && echo synced > deps/x", "store": {"lockfiles": ["go.sum"]}}).to_string();
    let report = sync(&host, &[("Example-Org/Gadgets", &file, None)], None).await;
    assert_eq!(
        outcomes(&report),
        [&EnvironmentSyncOutcome::Synced {
            replaced: false,
            without: vec![]
        }]
    );
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    assert_eq!(task_now(&host, &task.id).await.environment_proposal, None);
    assert_eq!(sandboxes.stores().repos(), [BARE_REPO]);
    // A task naming the repo in another case starts from the same file and store.
    let again = create(&host, on("EXAMPLE-ORG/gadgets", None))
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &again.id, "Invented question?").await,
        RollupStatus::Completed
    );
    assert_eq!(stores_of(&sandboxes, BARE_REPO).len(), 1);
    host.shutdown().await;
}

/// Runs `sql` on the SQLite database at `database`, beside the instance's own connections.
fn sqlite(database: &Path, sql: &str) {
    let script = "import sqlite3, sys\nc = sqlite3.connect(sys.argv[1], timeout=30)\nc.execute(sys.argv[2])\nc.commit()";
    let out = std::process::Command::new("python3")
        .args(["-c", script])
        .arg(database)
        .arg(sql)
        .output_locked()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
async fn an_approval_the_store_fails_to_forget_still_starts_the_waiting_task_and_takes_again() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let path = sandboxes.stores().environment_path(BARE_REPO).unwrap();
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    let database = folder.path().join("data/prompting-time.sqlite3");
    sqlite(
        &database,
        "CREATE TRIGGER kept BEFORE DELETE ON environment_proposals BEGIN SELECT RAISE(FAIL, 'invented failure'); END",
    );
    assert!(
        answer(&host, &proposal, &proposal.sha256, true)
            .await
            .is_err()
    );
    // The file is whole, so the task starts with it.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), proposal.text);
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    assert_eq!(task_now(&host, &task.id).await.environment_proposal, None);
    // Approving it again, with the file there already, forgets it.
    sqlite(&database, "DROP TRIGGER kept");
    answer(&host, &proposal, &proposal.sha256, true)
        .await
        .unwrap();
    let answered = answer(&host, &proposal, &proposal.sha256, true).await;
    assert!(
        answered
            .unwrap_err()
            .message
            .starts_with("No environment file proposed")
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_task_started_while_the_approved_files_first_store_builds_waits_for_it() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    gadgets(&sandboxes);
    // The first build waits until the test lets it go, as a real one takes minutes.
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    let (held, root) = (Arc::clone(&gate), sandboxes.folder.clone());
    let mut placed = sandboxes.sandboxes(None);
    placed.repos = Some(Repos::new(
        sandboxes.stores(),
        &sandboxes.folder,
        sandboxes.folder.join("repos"),
        Some(Arc::new(move |repo: &str, _: &AtomicBool| {
            let (lock, changed) = &*held;
            let mut state = lock.lock().unwrap();
            state.0 = true;
            changed.notify_all();
            let (_state, _) = changed.wait_timeout_while(state, HUNG, |s| !s.1).unwrap();
            support::sandboxes::build(&root, repo)
        })),
        GIT_WITHHELD,
    ));
    let host =
        support::sandboxes::host(folder.path(), REPO_TURN, Some(placed), SECRET_VARIABLES).await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let first = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &first.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &first.id).await;
    answer(&host, &proposal, &proposal.sha256, true)
        .await
        .unwrap();
    let (lock, changed) = &*gate;
    drop(
        changed
            .wait_timeout_while(lock.lock().unwrap(), HUNG, |s| !s.0)
            .unwrap(),
    );
    // A task started while the first store builds waits for that build.
    let second = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &second.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let waits = async {
        loop {
            let now = task_now(&host, &second.id).await;
            if now.preparing_dependencies || now.rollup_status == Some(RollupStatus::Failed) {
                return now.preparing_dependencies;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = timeout(HUNG, waits).await;
    lock.lock().unwrap().1 = true;
    changed.notify_all();
    let said = timeline(&host, &second.id).await;
    assert_eq!(waited, Ok(true), "{said:?}");
    for task in [&first, &second] {
        let said = timeline(&host, &task.id).await;
        assert_eq!(
            ended(&host, &task.id).await,
            RollupStatus::Completed,
            "{said:?}"
        );
    }
    assert_eq!(stores_of(&sandboxes, BARE_REPO).len(), 1);
    host.shutdown().await;
}

/// A host whose first builds of a repo's store count themselves in the returned count, then run
/// `build`.
async fn counting(
    folder: &Path,
    sandboxes: &FakeSandboxes,
    build: impl Fn(&str, &AtomicBool) -> Result<(), NotBuilt> + Send + Sync + 'static,
) -> (Arc<Host>, Arc<AtomicUsize>) {
    let builds = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&builds);
    let mut placed = sandboxes.sandboxes(None);
    placed.repos = Some(Repos::new(
        sandboxes.stores(),
        &sandboxes.folder,
        sandboxes.folder.join("repos"),
        Some(Arc::new(move |repo: &str, stop: &AtomicBool| {
            counted.fetch_add(1, Ordering::SeqCst);
            build(repo, stop)
        })),
        GIT_WITHHELD,
    ));
    let host = support::sandboxes::host(folder, REPO_TURN, Some(placed), SECRET_VARIABLES).await;
    sign_in(&host, ProviderId::Claude.into()).await;
    (host, builds)
}

/// Cuts the index of stores short, as a full disk would: eevee refuses to read or write it.
fn cut_index(sandboxes: &FakeSandboxes) {
    let index = sandboxes.stores().index().path().to_owned();
    std::fs::write(index, "{\"format\": 1, \"stores\": [").unwrap();
}

#[tokio::test]
async fn tasks_waiting_on_a_first_build_that_fails_share_its_failure() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, false);
    // The build fails once the test lets it go, after every task waits on it.
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let held = Arc::clone(&gate);
    let (host, builds) = counting(folder.path(), &sandboxes, move |_: &str, _: &AtomicBool| {
        let (lock, changed) = &*held;
        drop(
            changed
                .wait_timeout_while(lock.lock().unwrap(), HUNG, |go| !*go)
                .unwrap(),
        );
        Err(NotBuilt::Failed("invented build failure".to_owned()))
    })
    .await;
    let mut tasks = Vec::new();
    for _ in 0..3 {
        let task = create(&host, on(REPO, None)).await.unwrap();
        submit(&host, &task.id, ProviderId::Claude, "Invented question?")
            .await
            .unwrap();
        tasks.push(task);
    }
    let waiting = async {
        for task in &tasks {
            while !task_now(&host, &task.id).await.preparing_dependencies {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    timeout(HUNG, waiting)
        .await
        .expect("the tasks never waited");
    let (lock, changed) = &*gate;
    *lock.lock().unwrap() = true;
    changed.notify_all();
    for task in &tasks {
        assert_eq!(ended(&host, &task.id).await, RollupStatus::Failed);
    }
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    host.shutdown().await;
}

/// A stand-in `eevee-env` a host's first builds run as the instance's do (`stores::builder`),
/// before they build the store on the fake: it notes its arguments, holds off after a failure as
/// eevee-env does, starts a child, notes its own and the child's process IDs and each SIGTERM, on
/// which it stops, and waits for the test to let it go, failing once [`GatedBuild::fail`] says.
struct GatedBuild {
    script: PathBuf,
}

impl GatedBuild {
    fn path(&self, suffix: &str) -> PathBuf {
        PathBuf::from(format!("{}.{suffix}", self.script.display()))
    }

    /// Lets the build that waits, and each one after it, go on.
    fn go(&self) {
        std::fs::write(self.path("gate"), "").unwrap();
    }

    /// Fails each build let go after this.
    fn fail(&self) {
        std::fs::write(self.path("fail"), "").unwrap();
    }

    /// The builds that started, past eevee-env's hold.
    fn ran(&self) -> usize {
        std::fs::read_to_string(self.path("ran")).map_or(0, |ran| ran.lines().count())
    }

    /// The process IDs of the build that waits and its child, once it started.
    async fn started(&self) -> Vec<String> {
        until("a build started", || self.path("ids").exists()).await;
        let ids = std::fs::read_to_string(self.path("ids")).unwrap();
        ids.split_whitespace().map(str::to_owned).collect()
    }

    /// Each build's arguments, a line each.
    fn args(&self) -> String {
        std::fs::read_to_string(self.path("args")).unwrap_or_default()
    }

    /// The SIGTERMs the builds got.
    fn signals(&self) -> String {
        std::fs::read_to_string(self.path("signals")).unwrap_or_default()
    }
}

/// Whether process `id` still runs: a zombie counts as gone once reaped.
fn runs(id: &str) -> bool {
    std::process::Command::new("kill")
        .args(["-0", id])
        .stderr(std::process::Stdio::null())
        .status_locked()
        .unwrap()
        .success()
}

/// A host whose first builds count themselves and run a [`GatedBuild`].
async fn gated(
    folder: &Path,
    sandboxes: &FakeSandboxes,
) -> (Arc<Host>, Arc<AtomicUsize>, GatedBuild) {
    let build = GatedBuild {
        script: folder.join("stand-in-eevee-env"),
    };
    executable(
        &build.script,
        r#"#!/bin/sh
echo "$@" >> "$0.args"
if [ -e "$0.failed" ]; then
  echo "eevee-env: held off: $3: its last build (invented-run) failed 1 second ago, from the same environment file, so it builds again in 6 hours, or now with eevee-env store build --force; it failed with: invented build failure" >&2
  exit 3
fi
echo "$3" >> "$0.ran"
trap 'echo TERM >> "$0.signals"; echo "eevee-env: stopped: invented stop" >&2; exit 4' TERM
sleep 600 &
echo "$$ $!" > "$0.ids"
while [ ! -e "$0.gate" ]; do sleep 0.05; done
if [ -e "$0.fail" ]; then
  touch "$0.failed"
  echo "eevee-env: invented build failure" >&2
  exit 1
fi
"#,
    );
    let script = vec![build.script.display().to_string()];
    let (stand_in, root) = (
        stores::builder(script, &[], None, None),
        sandboxes.folder.clone(),
    );
    let built = move |repo: &str, stop: &AtomicBool| {
        stand_in(repo, stop)?;
        support::sandboxes::build(&root, repo)
    };
    let (host, builds) = counting(folder, sandboxes, built).await;
    (host, builds, build)
}

/// Stops the task's turn once it runs, as Matt's Stop does, and waits until it ended.
async fn stop(host: &Host, conversation_id: &str) {
    let run_id = timeout(HUNG, async {
        loop {
            match task_now(host, conversation_id).await.current_run_id {
                Some(run_id) => return run_id,
                None => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("the turn never ran");
    let interrupt = Request::InterruptRun(InterruptRunRequest {
        conversation_id: conversation_id.to_owned(),
        run_id,
    });
    host.handler().handle(interrupt, &|_| {}).await.unwrap();
    let stopped = async {
        while task_now(host, conversation_id).await.rollup_status != Some(RollupStatus::Interrupted)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    timeout(HUNG, stopped)
        .await
        .expect("the turn never stopped");
}

/// Waits until each task's dependencies are being prepared.
async fn preparing(host: &Host, tasks: &[&ConversationSummary]) {
    let waiting = async {
        for task in tasks {
            while !task_now(host, &task.id).await.preparing_dependencies {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    timeout(HUNG, waiting)
        .await
        .expect("the tasks never waited");
}

#[tokio::test]
async fn a_task_stopped_while_its_repos_first_store_builds_stops_the_build() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, false);
    let (host, builds, build) = gated(folder.path(), &sandboxes).await;
    let task = create(&host, on(REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let ids = build.started().await;
    preparing(&host, &[&task]).await;
    stop(&host, &task.id).await;
    // eevee-env got the SIGTERM it stops on, and its process group, its child included, ended.
    until("the build's processes ended", || {
        !ids.iter().any(|id| runs(id))
    })
    .await;
    assert_eq!(build.signals(), "TERM\n");
    let said = timeline(&host, &task.id).await;
    assert_eq!(said, ["Invented question?", "Provider run interrupted"]);
    assert!(!task_now(&host, &task.id).await.preparing_dependencies);
    assert!(stores_of(&sandboxes, REPO).is_empty());
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    host.shutdown().await;
}

#[tokio::test]
async fn a_first_build_goes_on_while_another_task_waits_on_it() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, false);
    let (host, builds, build) = gated(folder.path(), &sandboxes).await;
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let task = create(&host, on(REPO, None)).await.unwrap();
        submit(&host, &task.id, ProviderId::Claude, "Invented question?")
            .await
            .unwrap();
        tasks.push(task);
    }
    let ids = build.started().await;
    preparing(&host, &[&tasks[0], &tasks[1]]).await;
    stop(&host, &tasks[0].id).await;
    assert!(ids.iter().all(|id| runs(id)), "the build ended");
    build.go();
    let said = timeline(&host, &tasks[1].id).await;
    assert_eq!(
        ended(&host, &tasks[1].id).await,
        RollupStatus::Completed,
        "{said:?}"
    );
    assert_eq!(build.signals(), "");
    assert_eq!(stores_of(&sandboxes, REPO).len(), 1);
    assert_eq!(builds.load(Ordering::SeqCst), 1);
    host.shutdown().await;
}

#[tokio::test]
async fn the_next_task_after_a_stopped_first_build_builds_again_at_once() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, false);
    let (host, builds, build) = gated(folder.path(), &sandboxes).await;
    let stopped = create(&host, on(REPO, None)).await.unwrap();
    submit(&host, &stopped.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let ids = build.started().await;
    stop(&host, &stopped.id).await;
    until("the build's processes ended", || {
        !ids.iter().any(|id| runs(id))
    })
    .await;
    build.go();
    let next = create(&host, on(REPO, None)).await.unwrap();
    let ended = turn(&host, &next.id, "Invented question?").await;
    let said = timeline(&host, &next.id).await;
    assert_eq!(ended, RollupStatus::Completed, "{said:?}");
    assert_eq!(stores_of(&sandboxes, REPO).len(), 1);
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    // A stop holds nothing off, so eevee-env builds without --force.
    assert_eq!(
        build.args(),
        format!("store build {REPO}\nstore build {REPO}\n")
    );
    assert_eq!(build.ran(), 2);
    host.shutdown().await;
}

#[tokio::test]
async fn the_next_task_after_a_failed_first_build_is_held_off_without_a_build() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, false);
    let (host, builds, build) = gated(folder.path(), &sandboxes).await;
    build.fail();
    build.go();
    // The first task's build fails; eevee-env holds the next one's off, building nothing.
    for shown in ["store failed. Check", "failed less than 6 hours ago"] {
        let task = create(&host, on(REPO, None)).await.unwrap();
        let ended = turn(&host, &task.id, "Invented question?").await;
        let said = timeline(&host, &task.id).await;
        assert_eq!(ended, RollupStatus::Failed, "{said:?}");
        assert!(said.iter().any(|line| line.contains(shown)), "{said:?}");
    }
    assert_eq!(
        build.args(),
        format!("store build {REPO}\nstore build {REPO}\n")
    );
    assert_eq!(build.ran(), 1);
    assert!(stores_of(&sandboxes, REPO).is_empty());
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    host.shutdown().await;
}

#[tokio::test]
async fn an_unreadable_index_of_stores_fails_each_task_at_once_and_builds_nothing() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, true);
    cut_index(&sandboxes);
    let (host, builds) = counting(folder.path(), &sandboxes, |_: &str, _: &AtomicBool| {
        Err(NotBuilt::Failed("invented build".to_owned()))
    })
    .await;
    for _ in 0..2 {
        let task = create(&host, on(REPO, None)).await.unwrap();
        assert_eq!(
            turn(&host, &task.id, "Invented question?").await,
            RollupStatus::Failed
        );
        let said = timeline(&host, &task.id).await;
        assert!(
            said.iter()
                .any(|line| line.contains("index of dependency stores")),
            "{said:?}"
        );
    }
    assert_eq!(builds.load(Ordering::SeqCst), 0);
    host.shutdown().await;
}

#[tokio::test]
async fn a_topped_up_task_reopened_with_an_unreadable_index_resumes_without_a_build() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    widgets(&sandboxes, true);
    // A branch that changes the lockfile is a near miss, topped up for its task.
    sandboxes.commit(REPO, "locked", &[("go.sum", "changed\n")]);
    let host = support::sandboxes::host(
        folder.path(),
        REPO_TURN,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    let task = create(&host, on(REPO, Some("locked"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    host.shutdown().await;

    // Opened again after a restart, it resumes from its own topped-up snapshot, needing no store.
    cut_index(&sandboxes);
    let built = |_: &str, _: &AtomicBool| Err(NotBuilt::Failed("invented build".to_owned()));
    let (host, builds) = counting(folder.path(), &sandboxes, built).await;
    let ended = turn(&host, &task.id, "Invented question again?").await;
    let said = timeline(&host, &task.id).await;
    assert_eq!(ended, RollupStatus::Completed, "{said:?}");
    assert_eq!(builds.load(Ordering::SeqCst), 0);
    host.shutdown().await;
}

#[tokio::test]
async fn two_repos_whose_names_differ_only_at_the_slash_each_have_a_clone_of_their_own() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    widgets(&sandboxes, true);
    let task = create(&host, on(REPO, None)).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    // The other repo's file is proposed from its own default branch, an npm project's, not from
    // the Go one of the repo cloned first.
    let other = "example/org-widgets";
    sandboxes.commit(other, "main", &[("package-lock.json", "{}\n")]);
    let task = create(&host, on(other, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let proposal = proposed(&host, &task.id).await;
    let file: Value = serde_json::from_str(&proposal.text).unwrap();
    assert_eq!(file["setup"], json!({"steps": [{"uses": "npm"}]}));
    host.shutdown().await;
}

#[tokio::test]
async fn a_lockfile_in_a_folder_whose_name_has_a_control_character_is_left_out_of_the_proposal() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    let odd = "example-org/odd";
    sandboxes.commit(odd, "main", &[("package-lock.json", "{}\n")]);
    std::fs::create_dir_all(sandboxes.folder.join("origin").join(odd).join("a\nb")).unwrap();
    sandboxes.commit(odd, "main", &[("a\nb/package-lock.json", "{}\n")]);
    let task = create(&host, on(odd, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    let file: Value = serde_json::from_str(&proposed(&host, &task.id).await.text).unwrap();
    assert_eq!(
        file["store"]["archive"],
        json!([".cache", "head/node_modules"])
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_proposed_file_names_its_owners_image_else_the_default_else_the_instances_own() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    gadgets(&sandboxes);
    let elsewhere = "invented-owner/doohickeys";
    sandboxes.commit(
        elsewhere,
        "main",
        &[
            ("go.mod", "module example.org/doohickeys\n\ngo 1.13\n"),
            ("go.sum", ""),
        ],
    );
    let (default, owners) = (
        "registry.example.com/invented-default:1",
        "registry.example.com/invented-org:2",
    );
    let images = EnvironmentImages {
        default_image: Some(default.to_owned()),
        images_by_owner: [("example-org".to_owned(), owners.to_owned())].into(),
    };
    let report = sync(&host, &[], Some(images.clone())).await;
    assert_eq!(report.images, images);
    // A restart keeps them.
    assert_eq!(
        sandboxes.sandboxes(None).repos.unwrap().images(),
        images.clone().into()
    );
    let mut proposals = Vec::new();
    for repo in [BARE_REPO, elsewhere] {
        let task = create(&host, on(repo, None)).await.unwrap();
        submit(&host, &task.id, ProviderId::Claude, "Invented question?")
            .await
            .unwrap();
        let proposal = proposed(&host, &task.id).await;
        answer(&host, &proposal, &proposal.sha256, false)
            .await
            .unwrap();
        assert_eq!(ended(&host, &task.id).await, RollupStatus::Failed);
        proposals.push(proposal);
    }
    let named = |proposal: &EnvironmentProposal| {
        let file: Value = serde_json::from_str(&proposal.text).unwrap();
        assert_eq!(file["image"].as_str(), proposal.image.as_deref());
        proposal.image.clone().unwrap()
    };
    assert_eq!(named(&proposals[0]), owners);
    assert_eq!(named(&proposals[1]), default);

    let report = sync(&host, &[], Some(EnvironmentImages::default())).await;
    assert_eq!(report.images, EnvironmentImages::default());
    let task = create(&host, on(BARE_REPO, None)).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    assert_eq!(named(&proposed(&host, &task.id).await), IMAGE);
    host.shutdown().await;
}

/// The snapshots of `repo`'s stores.
fn stores_of(sandboxes: &FakeSandboxes, repo: &str) -> Vec<String> {
    let stores = sandboxes.stores().read().unwrap().into_iter();
    stores
        .filter(|store| store.repo == repo)
        .map(|store| store.snapshot)
        .collect()
}

/// The stores the instance holds, and those its last report says its tasks use, as its usage
/// file, which eviction reads, says.
fn usage(sandboxes: &FakeSandboxes) -> (Vec<String>, Vec<String>) {
    let path = sandboxes
        .stores()
        .folder()
        .join("usage/prompting-time.json");
    let file: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let snapshots = |values: &Value, read: fn(&Value) -> &Value| {
        let values = values.as_array().into_iter().flatten();
        values
            .map(|value| read(value).as_str().unwrap().to_owned())
            .collect()
    };
    (
        snapshots(&file["held"], |held| &held["snapshot"]),
        snapshots(&file["in_use"], |snapshot| snapshot),
    )
}

async fn archive(host: &Host, conversation_id: &str) {
    let request = Request::ArchiveConversation(ArchiveConversationRequest {
        conversation_id: conversation_id.to_owned(),
    });
    host.handler().handle(request, &|_| {}).await.unwrap();
}

#[tokio::test]
async fn archiving_the_only_task_on_a_store_releases_it_so_eviction_can_delete_it() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    let [store] = stores_of(&sandboxes, REPO).try_into().unwrap();
    assert_eq!(
        usage(&sandboxes),
        (vec![store.clone()], vec![store.clone()])
    );
    // A store of a new recipe replaces it, which eviction would delete but for the task.
    environment(&sandboxes, REPO, "renewed");
    sandboxes.build(REPO);
    sandboxes.stores().evict().unwrap();
    assert!(stores_of(&sandboxes, REPO).contains(&store));

    archive(&host, &task.id).await;
    assert!(sandboxes.live().is_empty(), "the task's sandbox stopped");
    assert_eq!(usage(&sandboxes), (vec![], vec![]));
    sandboxes.stores().evict().unwrap();
    let left = stores_of(&sandboxes, REPO);
    assert!(!left.contains(&store), "{left:?}");
    host.shutdown().await;
}

#[tokio::test]
async fn a_store_two_tasks_use_stays_held_until_both_are_archived() {
    let (_folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    widgets(&sandboxes, true);
    let first = create(&host, on(REPO, Some("feature"))).await.unwrap();
    let second = create(&host, on(REPO, None)).await.unwrap();
    for task in [&first, &second] {
        assert_eq!(
            turn(&host, &task.id, "Invented question?").await,
            RollupStatus::Completed
        );
    }
    let [store] = stores_of(&sandboxes, REPO).try_into().unwrap();
    let in_use = (vec![store.clone()], vec![store.clone()]);
    assert_eq!(usage(&sandboxes), in_use, "held once for both");

    archive(&host, &first.id).await;
    assert_eq!(sandboxes.live().len(), 1);
    assert_eq!(usage(&sandboxes), in_use);
    archive(&host, &second.id).await;
    assert_eq!(usage(&sandboxes), (vec![], vec![]));
    host.shutdown().await;
}

#[tokio::test]
async fn a_restart_holds_again_the_stores_of_the_tasks_not_archived() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    widgets(&sandboxes, true);
    sandboxes.commit(OTHER_REPO, "main", &[("go.sum", "invented\n")]);
    environment(&sandboxes, OTHER_REPO, "installed");
    sandboxes.build(OTHER_REPO);
    let open = create(&host, on(REPO, Some("feature"))).await.unwrap();
    let archived = create(&host, on(OTHER_REPO, None)).await.unwrap();
    for task in [&open, &archived] {
        assert_eq!(
            turn(&host, &task.id, "Invented question?").await,
            RollupStatus::Completed
        );
    }
    archive(&host, &archived.id).await;
    let [store] = stores_of(&sandboxes, REPO).try_into().unwrap();
    let in_use = (vec![store.clone()], vec![store.clone()]);
    assert_eq!(usage(&sandboxes), in_use);
    // The holds end with the instance; the report stands until it lapses.
    host.shutdown().await;
    assert_eq!(usage(&sandboxes), (vec![], vec![store.clone()]));

    let host = support::sandboxes::host(
        folder.path(),
        REPO_TURN,
        Some(sandboxes.sandboxes(None)),
        SECRET_VARIABLES,
    )
    .await;
    assert_eq!(usage(&sandboxes), in_use, "held again before any turn");
    host.shutdown().await;
}

/// The snapshots of its own the instance's last report says it keeps, and whether each is in use.
fn kept(sandboxes: &FakeSandboxes) -> Vec<(String, bool)> {
    let path = sandboxes
        .stores()
        .folder()
        .join("usage/prompting-time.json");
    let file: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let kept = file["kept"].as_array().into_iter().flatten();
    kept.map(|kept| {
        let snapshot = kept["snapshot"].as_str().unwrap().to_owned();
        (snapshot, kept["in_use"].as_bool().unwrap())
    })
    .collect()
}

#[tokio::test]
async fn a_near_miss_is_topped_up_for_its_task_kept_while_it_is_open_and_deleted_once_archived() {
    let (folder, sandboxes, host) = cloud(REPO_TURN, None).await;
    // The setup notes how it ran: a top-up, which sets EEVEE_STORE_COMMIT, waits for the test.
    let topping = folder.path().join("topping");
    let go_on = folder.path().join("go-on");
    let setup = format!(
        "cd head && mkdir -p deps && cat go.sum > deps/x && if [ -n \"$EEVEE_STORE_COMMIT\" ]; then \
         touch '{}'; while [ ! -e '{}' ]; do sleep 0.05; done; fi",
        topping.display(),
        go_on.display()
    );
    sandboxes.commit(REPO, "main", &[("go.sum", "invented\n")]);
    sandboxes.environment(
        REPO,
        &json!({"image": IMAGE, "setup": setup, "store": {"lockfiles": ["go.sum"]}}),
    );
    sandboxes.build(REPO);
    // A branch that changes the lockfile: a near miss.
    let locked = sandboxes.commit(REPO, "locked", &[("go.sum", "changed\n")]);
    let task = create(&host, on(REPO, Some("locked"))).await.unwrap();
    submit(&host, &task.id, ProviderId::Claude, "Invented question?")
        .await
        .unwrap();
    until("the top-up", || topping.exists()).await;
    let load = || {
        let request = LoadConversationRequest {
            conversation_id: task.id.clone(),
        };
        call::<ConversationSummary>(&host, Request::LoadConversation(request))
    };
    assert!(load().await.unwrap().preparing_dependencies);
    std::fs::write(&go_on, "").unwrap();
    assert_eq!(ended(&host, &task.id).await, RollupStatus::Completed);
    assert!(!load().await.unwrap().preparing_dependencies);
    // The task's branch with the dependencies its lockfile names, from the topped-up snapshot.
    let checkout = &checkouts(&sandboxes)[0];
    assert_eq!(checkout["head"], locked.as_str());
    let installed = folder.path().join("state/envs");
    let deps = std::fs::read_dir(&installed).unwrap().flatten();
    let deps: Vec<String> = deps
        .filter_map(|env| {
            std::fs::read_to_string(env.path().join("root/workspace/head/deps/x")).ok()
        })
        .collect();
    assert_eq!(deps, ["changed\n"]);
    // The store stays as it was, unheld, and the snapshot topped up from it is the instance's.
    let [store] = stores_of(&sandboxes, REPO).try_into().unwrap();
    let topped = kept(&sandboxes);
    let [(snapshot, true)] = topped.as_slice() else {
        panic!("{topped:?}");
    };
    assert_ne!(snapshot, &store);
    assert_eq!(usage(&sandboxes), (vec![], vec![]));
    let snapshots = folder.path().join("state/snapshots");
    assert!(snapshots.join(snapshot).exists());

    archive(&host, &task.id).await;
    assert_eq!(kept(&sandboxes), []);
    assert!(!snapshots.join(snapshot).exists());
    assert!(snapshots.join(&store).exists());
    host.shutdown().await;
}

#[tokio::test]
async fn the_store_sync_reports_again_the_stores_the_tasks_use_before_it_evicts() {
    instance_secrets();
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = FakeSandboxes::new(folder.path(), REPO_TURN);
    let placed = sandboxes.sandboxes(None);
    let host = host(
        folder.path(),
        REPO_TURN,
        Some(placed.clone()),
        SECRET_VARIABLES,
    )
    .await;
    sign_in(&host, ProviderId::Claude.into()).await;
    widgets(&sandboxes, true);
    let task = create(&host, on(REPO, Some("feature"))).await.unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    let [store] = stores_of(&sandboxes, REPO).try_into().unwrap();
    // As if the report had lapsed.
    let stores = sandboxes.stores();
    stores.report("prompting-time", &Report::default()).unwrap();
    assert_eq!(usage(&sandboxes).1, Vec::<String>::new());

    // The stand-in sync keeps the usage file its eviction would read.
    let seen = folder.path().join("seen-by-sync.json");
    let program = folder.path().join("eevee-env");
    executable(
        &program,
        &format!(
            "#!/bin/sh\ncp '{}' '{}'\n",
            stores.folder().join("usage/prompting-time.json").display(),
            seen.display()
        ),
    );
    let sync = tokio::spawn(
        StoreSync {
            command: vec![program.display().to_string()],
            withheld: SECRET_VARIABLES,
            forge_key: None,
            github_token: None,
            repos: placed.repos,
            every: Duration::from_secs(3600),
        }
        .run(),
    );
    timeout(HUNG, async {
        while !seen.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the sync never ran");
    sync.abort();
    let file: Value = serde_json::from_slice(&std::fs::read(&seen).unwrap()).unwrap();
    assert_eq!(file["in_use"], json!([store]));
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let reported = now.unwrap().as_secs() as i64 - file["reported_at"].as_i64().unwrap();
    assert!(reported < 60, "{file}");
    host.shutdown().await;
}

/// A turn that reads the session's transcript where Claude keeps it, in `<root><home>/.claude/
/// projects` in the folder named after the one it runs in less `root` (Python expressions; the
/// fake provider's root is a sandbox's `/`), adds the prompt, and answers EARLIER and how many
/// lines it found.
fn remembering(root: &str, home: &str) -> String {
    format!(
        "\
base = {root}
work = os.getcwd()[len(os.path.realpath(base)) if base else 0:]
project = pathlib.Path(base + {home}) / '.claude/projects' / ''.join(c if c.isascii() and c.isalnum() else '-' for c in work)
project.mkdir(parents=True, exist_ok=True)
transcript = project / (session + '.jsonl')
earlier = transcript.read_text().splitlines() if transcript.exists() else []
with open(transcript, 'a') as file:
    file.write(json.dumps(prompt['message']['content']) + '\\n')
assistant([{{'type':'text','text':'EARLIER %d' % len(earlier)}}], mid='message-' + str(os.getpid()))
result()"
    )
}

/// Moves `conversation_id` with the Mac's handler driving, `cloud` answering its calls; a task on
/// a repo moving to the Mac lands in `repo_folder` when given.
async fn move_chat(
    mac: &Host,
    cloud: &Host,
    conversation_id: &str,
    direction: MoveDirection,
    repo_folder: Option<&Path>,
) -> Result<ConversationSummary, CommandError> {
    prompting_time_api::move_conversation(
        mac.handler(),
        |request| cloud.handler().handle(request, &|_| {}),
        conversation_id,
        direction,
        repo_folder,
    )
    .await
}

#[tokio::test]
async fn a_mac_chat_moved_to_the_cloud_resumes_in_its_sandbox_and_moved_back_resumes_on_the_mac() {
    let (_cloud_folder, sandboxes, cloud) = cloud(
        &remembering("os.environ['FAKE_PROVIDER_ROOT']", "os.environ['HOME']"),
        None,
    )
    .await;
    let mac_folder = tempfile::tempdir().unwrap();
    let home = mac_folder.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mac = support::sandboxes::host(
        mac_folder.path(),
        &remembering("''", &format!("'{}'", home.display())),
        None,
        &[],
    )
    .await;
    let task = create(&mac, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&mac, &task.id, "Hello?").await,
        RollupStatus::Completed
    );
    assert!(
        timeline(&mac, &task.id)
            .await
            .contains(&"EARLIER 0".to_owned())
    );

    let moved = move_chat(&mac, &cloud, &task.id, MoveDirection::ToCloud, None)
        .await
        .unwrap();
    assert_eq!(moved.id, task.id);
    // The archive the sandbox restores is the Mac's session, packed by eevee, in the project
    // folder Claude finds in the sandbox's work folder.
    let archives: Vec<_> = std::fs::read_dir(sandboxes.folder.join("sessions"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let [archive] = archives.as_slice() else {
        panic!("{archives:?}");
    };
    let listed = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(archive)
        .output_locked()
        .unwrap();
    let listed = String::from_utf8(listed.stdout).unwrap();
    assert!(
        listed.contains(".claude/projects/-tmp-eevee-run-session-work/"),
        "{listed}"
    );
    assert_eq!(
        turn(&cloud, &task.id, "And now?").await,
        RollupStatus::Completed
    );
    let said = timeline(&cloud, &task.id).await;
    assert!(said.contains(&"EARLIER 1".to_owned()), "{said:?}");

    let back = move_chat(&mac, &cloud, &task.id, MoveDirection::ToMac, None)
        .await
        .unwrap();
    assert_eq!(back.handoff, None);
    assert!(sandboxes.live().is_empty());
    assert_eq!(turn(&mac, &task.id, "Back?").await, RollupStatus::Completed);
    let said = timeline(&mac, &task.id).await;
    assert!(said.contains(&"EARLIER 2".to_owned()), "{said:?}");
    let refused = submit(&cloud, &task.id, ProviderId::Claude, "Still there?")
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-moved");
    tokio::join!(mac.shutdown(), cloud.shutdown());
}

/// Lines a turn in a repo's checkout runs before it answers: for each `COMMIT-<name>` in the
/// prompt it commits `<name>.txt`; given `EDIT` it leaves `invented-edit.txt` uncommitted; then it
/// notes what the checkout holds.
const REPO_WORK: &str = r#"
import re, subprocess
def git(*args):
    return subprocess.run(['git', '-c', 'user.name=Invented', '-c', 'user.email=invented@example.com', *args], capture_output=True, text=True).stdout.strip()
for name in re.findall(r'COMMIT-(\w+)', json.dumps(prompt)):
    pathlib.Path(name + '.txt').write_text(name)
    git('add', name + '.txt')
    git('commit', '-qm', 'invented ' + name)
if 'EDIT' in json.dumps(prompt):
    pathlib.Path('invented-edit.txt').write_text('uncommitted')
append('checkouts', {'cwd': os.getcwd(), 'head': git('rev-parse', 'HEAD'), 'branch': git('branch', '--show-current'), 'log': git('log', '--format=%s', '-3').splitlines(), 'files': sorted(os.listdir('.')), 'status': git('status', '--porcelain')})"#;

/// A cloud instance whose sandboxes' Claude does [`REPO_WORK`] and remembers its session, with
/// [`REPO`]'s store built from `main`, and a Mac whose Claude does the same, its sessions in its
/// `home/`; returns the commit `feature` is at.
async fn repo_pair() -> (
    tempfile::TempDir,
    FakeSandboxes,
    std::sync::Arc<Host>,
    tempfile::TempDir,
    std::sync::Arc<Host>,
    String,
) {
    let turn = |root: &str, home: &str| format!("{REPO_WORK}\n{}", remembering(root, home));
    let in_sandbox = turn("os.environ['FAKE_PROVIDER_ROOT']", "os.environ['HOME']");
    let (cloud_folder, sandboxes, cloud) = cloud(&in_sandbox, None).await;
    let feature = widgets(&sandboxes, true);
    let mac_folder = tempfile::tempdir().unwrap();
    let home = mac_folder.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let on_mac = turn("''", &format!("'{}'", home.display()));
    let mac = support::sandboxes::host(mac_folder.path(), &on_mac, None, &[]).await;
    (cloud_folder, sandboxes, cloud, mac_folder, mac, feature)
}

/// Matt's clone of [`REPO`] in `folder`, of `main` alone: its origin is GitHub's, which git
/// rewrites to the local origin, so nothing reaches GitHub.
fn mac_clone(sandboxes: &FakeSandboxes, folder: &Path) -> PathBuf {
    let origin = sandboxes.folder.join("origin").join(REPO);
    let clone = folder.join("widgets");
    let local = format!("file://{}", origin.display());
    git(
        folder,
        &[
            "clone",
            "-q",
            "--single-branch",
            "--branch",
            "main",
            &local,
            "widgets",
        ],
    );
    let github = format!("https://github.com/{REPO}.git");
    git(&clone, &["config", "remote.origin.url", &github]);
    git(
        &clone,
        &["config", &format!("url.{local}.insteadOf"), &github],
    );
    clone
}

/// The Mac's workspace of `conversation_id`.
async fn mac_workspace(
    mac: &Host,
    conversation_id: &str,
) -> prompting_time_core::domain::Workspace {
    let id = prompting_time_api::parse_conversation_id(conversation_id).unwrap();
    let core = mac.handler().core().unwrap();
    core.store().load_workspace(id).await.unwrap()
}

/// Asserts that git's short status `status` shows the uncommitted `invented-edit.txt`, and that
/// nothing is staged: the store's `deps`, which the repo doesn't ignore, is untracked too.
fn assert_edit_unstaged(status: &str) {
    assert!(
        status.lines().any(|line| line == "?? invented-edit.txt"),
        "{status}"
    );
    assert!(
        status.lines().all(|line| line.starts_with("?? ")),
        "{status}"
    );
}

/// What the Claude of the sandboxes, or of the Mac, noted of its last checkout.
fn last_checkout(noted: &str) -> Value {
    let line = noted.lines().last().expect("no turn noted its checkout");
    serde_json::from_str(line).unwrap()
}

#[tokio::test]
async fn a_cloud_task_on_a_repo_moves_to_a_mac_worktree_with_its_commits_and_edit_and_resumes() {
    let (_cloud_folder, sandboxes, cloud, mac_folder, mac, feature) = repo_pair().await;
    let task = create(&cloud, on(REPO, Some("feature"))).await.unwrap();
    for text in ["Invented change: COMMIT-one", "And COMMIT-two, then EDIT"] {
        assert_eq!(turn(&cloud, &task.id, text).await, RollupStatus::Completed);
    }

    // The Mac knows no clone of the repo yet, so the move doesn't start until Matt names one.
    let needed = move_chat(&mac, &cloud, &task.id, MoveDirection::ToMac, None)
        .await
        .unwrap_err();
    assert_eq!(needed.code, "repo-folder-needed");
    assert_eq!(task_now(&cloud, &task.id).await.handoff, None);
    let clone = mac_clone(&sandboxes, mac_folder.path());
    let moved = move_chat(&mac, &cloud, &task.id, MoveDirection::ToMac, Some(&clone))
        .await
        .unwrap();
    assert_eq!((moved.id.as_str(), moved.handoff), (task.id.as_str(), None));
    assert_eq!(moved.remote, None);
    assert!(sandboxes.live().is_empty());

    // A worktree Prompting Time owns, on the chat's own branch from the commit the task started
    // from, which the clone fetched: both commits, and the edit, unstaged.
    let workspace = mac_workspace(&mac, &task.id).await;
    assert!(workspace.owned_worktree);
    assert_eq!(workspace.project_root, Some(clone.canonicalize().unwrap()));
    assert_eq!(
        workspace.worktree_base_commit.as_deref(),
        Some(feature.as_str())
    );
    let worktree = &workspace.execution_path;
    assert_eq!(
        git(worktree, &["branch", "--show-current"]),
        format!("prompting-time/{}", task.id)
    );
    assert_eq!(
        git(worktree, &["log", "--format=%s", "-3"]),
        "invented two\ninvented one\ninvented commit"
    );
    assert_edit_unstaged(&git(worktree, &["status", "--porcelain"]));
    assert_eq!(
        std::fs::read_to_string(worktree.join("invented-edit.txt")).unwrap(),
        "uncommitted"
    );
    assert_eq!(
        git(&clone, &["for-each-ref", "refs/prompting-time/wip"]),
        ""
    );

    // Claude resumes the session the cloud kept, in the worktree.
    assert_eq!(
        turn(&mac, &task.id, "And now?").await,
        RollupStatus::Completed
    );
    let said = timeline(&mac, &task.id).await;
    assert!(said.contains(&"EARLIER 2".to_owned()), "{said:?}");
    let checkout =
        last_checkout(&std::fs::read_to_string(mac_folder.path().join("cli/checkouts")).unwrap());
    assert_eq!(
        Path::new(checkout["cwd"].as_str().unwrap()),
        worktree.canonicalize().unwrap()
    );
    let refused = submit(&cloud, &task.id, ProviderId::Claude, "Still there?")
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-moved");
    // The cloud let go of the task's store and of its carry folder.
    let carried = std::fs::read_dir(sandboxes.folder.join("sessions")).unwrap();
    assert!(
        carried
            .flatten()
            .all(|entry| !entry.path().join("task.bundle").exists()),
        "a carry folder stayed"
    );
    assert_eq!(usage(&sandboxes).1, Vec::<String>::new());
    tokio::join!(mac.shutdown(), cloud.shutdown());
}

#[tokio::test]
async fn a_mac_task_on_a_repo_moves_to_the_cloud_with_its_commit_and_edit_and_back_to_its_worktree()
{
    let (_cloud_folder, sandboxes, cloud, mac_folder, mac, _) = repo_pair().await;
    let clone = mac_clone(&sandboxes, mac_folder.path());
    let path = clone.display().to_string();
    let task = create(&mac, ConversationWorkspaceRequest::Isolated { path })
        .await
        .unwrap();
    let text = "Invented change: COMMIT-mac and EDIT";
    assert_eq!(turn(&mac, &task.id, text).await, RollupStatus::Completed);
    let worktree = mac_workspace(&mac, &task.id).await.execution_path;
    let branch = format!("prompting-time/{}", task.id);

    let moved = move_chat(&mac, &cloud, &task.id, MoveDirection::ToCloud, None)
        .await
        .unwrap();
    let remote = moved.remote.expect("a cloud task on the repo");
    assert_eq!(remote.repository, REPO);
    assert_eq!(remote.git_ref.as_deref(), Some(branch.as_str()));
    // The Mac's clone and worktree are as they were.
    assert_edit_unstaged(&git(&worktree, &["status", "--porcelain"]));
    assert_eq!(
        git(&clone, &["for-each-ref", "refs/prompting-time/wip"]),
        ""
    );

    // The sandbox starts on the store at main, puts the Mac's commit and edit over it, and Claude
    // resumes the Mac's session there.
    assert_eq!(
        turn(&cloud, &task.id, "And now?").await,
        RollupStatus::Completed
    );
    let said = timeline(&cloud, &task.id).await;
    assert!(said.contains(&"EARLIER 1".to_owned()), "{said:?}");
    let checkout = last_checkout(&sandboxes.read("checkouts"));
    assert!(
        checkout["cwd"]
            .as_str()
            .unwrap()
            .ends_with("/workspace/head"),
        "{checkout}"
    );
    assert_eq!(checkout["branch"], branch.as_str());
    assert_eq!(checkout["log"][0], "invented mac");
    assert_edit_unstaged(checkout["status"].as_str().unwrap());
    let files = checkout["files"].as_array().unwrap();
    for file in ["mac.txt", "invented-edit.txt", "deps"] {
        assert!(files.contains(&json!(file)), "{file}: {checkout}");
    }
    let refused = submit(&mac, &task.id, ProviderId::Claude, "Still here?")
        .await
        .unwrap_err();
    assert_eq!(refused.code, "conversation-moved");

    // Back to the Mac: its own worktree again, at what the cloud saved.
    let text = "One more: COMMIT-cloud";
    assert_eq!(turn(&cloud, &task.id, text).await, RollupStatus::Completed);
    move_chat(&mac, &cloud, &task.id, MoveDirection::ToMac, None)
        .await
        .unwrap();
    assert_eq!(mac_workspace(&mac, &task.id).await.execution_path, worktree);
    assert_eq!(
        git(&worktree, &["log", "--format=%s", "-2"]),
        "invented cloud\ninvented mac"
    );
    assert_edit_unstaged(&git(&worktree, &["status", "--porcelain"]));
    assert_eq!(turn(&mac, &task.id, "Back?").await, RollupStatus::Completed);
    let said = timeline(&mac, &task.id).await;
    assert!(said.contains(&"EARLIER 3".to_owned()), "{said:?}");
    tokio::join!(mac.shutdown(), cloud.shutdown());
}

#[tokio::test]
async fn a_mac_task_on_a_repo_moving_to_the_cloud_called_off_mid_upload_stays_as_it_was() {
    let (_cloud_folder, sandboxes, cloud, mac_folder, mac, _) = repo_pair().await;
    let clone = mac_clone(&sandboxes, mac_folder.path());
    let path = clone.display().to_string();
    let task = create(&mac, ConversationWorkspaceRequest::Isolated { path })
        .await
        .unwrap();
    let text = "Invented change: COMMIT-mac and EDIT";
    assert_eq!(turn(&mac, &task.id, text).await, RollupStatus::Completed);
    let core = mac.handler().core().unwrap();
    let handoff = std::sync::Mutex::new(None);
    // Each part waits until Matt has called the move off.
    let moving = prompting_time_api::move_conversation(
        mac.handler(),
        |request| {
            let (cloud, core, handoff) = (&cloud, &core, &handoff);
            async move {
                if let Request::ReceiveHandoff(manifest) = &request {
                    *handoff.lock().unwrap() = Some(manifest.handoff_id.clone());
                }
                if matches!(request, Request::WriteHandoffPart(_)) {
                    while !core.store().drives().await.unwrap()[0].cancelled {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }
                cloud.handler().handle(request, &|_| {}).await
            }
        },
        &task.id,
        MoveDirection::ToCloud,
        None,
    );
    let calling_off = async {
        while core.store().drives().await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        prompting_time_api::cancel_move(
            mac.handler(),
            |request| cloud.handler().handle(request, &|_| {}),
            &task.id,
        )
        .await
    };
    let (moved, called_off) = timeout(HUNG, async { tokio::join!(moving, calling_off) })
        .await
        .unwrap();
    assert_eq!(moved.unwrap_err().code, "move-cancelled");
    called_off.unwrap();
    let handoff_id = handoff
        .lock()
        .unwrap()
        .clone()
        .expect("the cloud heard of the move");
    for host in [&mac, &cloud] {
        let status: prompting_time_api::HandoffStatus = call(
            host,
            Request::HandoffStatus(prompting_time_api::HandoffRequest {
                handoff_id: handoff_id.clone(),
            }),
        )
        .await
        .unwrap();
        assert_eq!(status, prompting_time_api::HandoffStatus::Aborted);
    }
    let load = Request::LoadConversation(LoadConversationRequest {
        conversation_id: task.id.clone(),
    });
    assert!(call::<ConversationSummary>(&cloud, load).await.is_err());
    let kept = task_now(&mac, &task.id).await;
    assert_eq!((kept.handoff, kept.remote), (None, None));
    let worktree = mac_workspace(&mac, &task.id).await.execution_path;
    assert_edit_unstaged(&git(&worktree, &["status", "--porcelain"]));
    assert_eq!(
        git(&clone, &["for-each-ref", "refs/prompting-time/wip"]),
        ""
    );
    assert_eq!(
        turn(&mac, &task.id, "Still here?").await,
        RollupStatus::Completed
    );
    tokio::join!(mac.shutdown(), cloud.shutdown());
}
