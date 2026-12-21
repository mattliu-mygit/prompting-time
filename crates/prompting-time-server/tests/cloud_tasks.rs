//! The cloud instance's tasks: each Claude task with no repo runs in a sandbox of its own that
//! eevee's provider makes (here eevee's fake provider, `support::sandboxes`), never as a process
//! of the instance, and a task on a repo is refused. The Mac's tasks run as before. Every ID,
//! token and image here is invented.

mod support;

use std::sync::Once;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use prompting_time_api::{
    CommandError, ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    Host, LoadConversationRequest, LoadTimelineRequest, ProviderId, Request, Response,
    RollupStatus, RoutingProfile, SubmitMessageRequest, TimelinePage,
};
use prompting_time_server::SECRET_VARIABLES;
use serde_json::{Value, json};
use tokio::time::timeout;

use support::sandboxes::*;
use support::{WAIT, executable};

/// What the instance's own secrets hold in this test process, as `deploy/sandbox.args` gives them.
const BEARER: &str = "invented-bearer-token-0123456789-abcdef";

/// Sets the instance's secrets in this process's environment once, before any host starts.
fn instance_secrets() {
    static SET: Once = Once::new();
    // SAFETY: every test calls this before it starts a thread or a process that reads the
    // environment, and `Once` makes the others wait for it.
    SET.call_once(|| unsafe {
        std::env::set_var("PT_FORGE_KEY", INSTANCE_KEY);
        std::env::set_var("PT_BEARER_TOKEN", BEARER);
    });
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

async fn submit(host: &Host, conversation_id: &str, text: &str) -> Result<(), CommandError> {
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        conversation_id: conversation_id.to_owned(),
        text: text.to_owned(),
        provider_override: Some(ProviderId::Claude),
        command_id: command_id(),
    });
    host.handler().handle(submit, &|_| {}).await.map(|_| ())
}

/// Sends `text` and waits until the task's turn has ended, as `Completed` or `Failed`.
async fn turn(host: &Host, conversation_id: &str, text: &str) -> RollupStatus {
    submit(host, conversation_id, text).await.unwrap();
    timeout(WAIT * 2, async {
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

/// A signed-in cloud instance in a new folder whose sandboxes run `turn` and pause after `idle`.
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
    sign_in_to_claude(&host).await;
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
    sign_in_to_claude(&host).await;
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
    timeout(WAIT, async {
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
async fn only_the_provider_gets_the_instances_forge_key() {
    let (folder, sandboxes, host) = cloud(ANSWERS, None).await;
    let task = create(&host, ConversationWorkspaceRequest::Projectless)
        .await
        .unwrap();
    assert_eq!(
        turn(&host, &task.id, "Invented question?").await,
        RollupStatus::Completed
    );
    let provider = std::fs::read_to_string(folder.path().join("provider-env")).unwrap();
    assert_eq!(provider.trim(), format!("WANDB_API_KEY={INSTANCE_KEY}"));
    // The sandbox's definition names no key, and Claude there had none of the instance's secrets.
    let live = sandboxes.live().remove(0).to_string();
    assert!(
        !live.contains(INSTANCE_KEY) && !live.contains(BEARER),
        "{live}"
    );
    let env: Value = serde_json::from_str(&sandboxes.read("env")).unwrap();
    for name in ["WANDB_API_KEY", "PT_FORGE_KEY", "PT_BEARER_TOKEN"] {
        assert_eq!(env[name], Value::Null, "{name}");
    }
    host.shutdown().await;
}

#[tokio::test]
async fn a_task_on_a_repo_is_refused_and_codex_and_devin_run_nowhere() {
    let (folder, _sandboxes, host) = cloud(ANSWERS, None).await;
    let repo = folder.path().join("invented-repo");
    std::fs::create_dir(&repo).unwrap();
    let path = repo.display().to_string();
    for workspace in [
        ConversationWorkspaceRequest::Direct { path: path.clone() },
        ConversationWorkspaceRequest::Isolated { path },
    ] {
        let refused = create(&host, workspace).await.unwrap_err();
        assert_eq!(refused.code, "repo-tasks-refused");
        assert_eq!(refused.message, "repo tasks need phase 7");
    }
    let providers = host.handler().providers();
    for provider in providers
        .iter()
        .filter(|p| p.id != ProviderId::Claude.into())
    {
        assert!(!provider.available, "{:?}", provider.id);
    }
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
async fn without_a_saved_claude_login_a_turn_says_to_sign_in() {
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
    let refused = submit(&host, &task.id, "Invented question?")
        .await
        .unwrap_err();
    assert_eq!(refused.message, "Sign in to claude, then try again.");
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
    sign_in_to_claude(&host).await;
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
    host.shutdown().await;
}
