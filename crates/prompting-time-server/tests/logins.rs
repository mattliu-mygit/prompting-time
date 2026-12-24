//! "sign in to <cli>" and the daily check, against the stand-in Slack, stand-in login CLIs that
//! print a link, read what Matt pastes and leave a credential, and a stand-in for W&B's GraphQL API
//! that records each secret saved. Nothing reaches Slack, W&B, or a real CLI's login. Every ID,
//! token and key here is invented.

mod support;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, extract};
use eevee_os::spawn::Spawn;
use prompting_time_api::{
    CommandError, ConversationSummary, ConversationWorkspaceRequest, CreateConversationRequest,
    ProviderId, Request, Response, RoutingProfile, SubmitMessageRequest,
};
use prompting_time_core::forge;
use prompting_time_core::providers::ProviderId as CoreProviderId;
use prompting_time_server::logins::{self, Cli, Login, Logins, Notice};
use prompting_time_server::slack::Slack;
use serde_json::{Value, json};
use tokio::net::TcpListener;

use support::sandboxes::{CODEX_LOGIN_WRITTEN, FakeSandboxes, GITHUB_LOGIN};
use support::*;

const FORGE_KEY: &str = "invented-forge-key";
/// The Forge secrets Claude's, Codex's and GitHub's logins are saved as.
const CLAUDE: &str = "CLAUDE_CODE_OAUTH_TOKEN";
const CODEX: &str = "CODEX_AUTH_JSON";
const GITHUB: &str = "GH_TOKEN";
/// `api:invented-forge-key`, as HTTP basic authentication sends it.
const FORGE_AUTH: &str = "Basic YXBpOmludmVudGVkLWZvcmdlLWtleQ==";
/// The stand-in `claude`'s turn: it answers INVENTED-ANSWER.
const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()";
const DAY: u64 = 24 * 60 * 60;
/// What the bot answers a paste in a sign-in's thread, which it can't delete.
const DELETE_IT: &str = "Delete the message you pasted: it holds your login.";

/// What the GraphQL stand-in quotes of the login when it refuses it: one token of Codex's
/// `auth.json`, escaped as in a JSON string, which removing an exact copy of the login misses.
const REFUSAL: &str =
    r#"invalid secretValue: {\"tokens\":{\"refresh_token\":\"INVENTED-CODEX-REFRESH\"}}"#;
/// The part of the login `REFUSAL` quotes.
const QUOTED: &str = "INVENTED-CODEX-REFRESH";
/// Set in the process `w_and_b_s_error_text_reaches_neither_slack_nor_a_log` starts.
const CHILD: &str = "PT_TEST_REFUSED_SAVE_CHILD";

/// Each GraphQL request's authorization and body.
type Calls = Arc<Mutex<Vec<(String, Value)>>>;

/// A stand-in for W&B's GraphQL API that records each request.
struct Forge {
    url: String,
    calls: Calls,
}

impl Forge {
    async fn start() -> Self {
        Self::answering(false).await
    }

    /// The stand-in, which, when it `refuses`, answers each request 400 with `REFUSAL`.
    async fn answering(refuses: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/graphql", listener.local_addr().unwrap());
        let calls: Calls = Arc::default();
        let app = Router::new()
            .route("/graphql", post(graphql))
            .with_state((Arc::clone(&calls), refuses));
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { url, calls }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

async fn graphql(
    State((calls, refuses)): State<(Calls, bool)>,
    headers: HeaderMap,
    extract::Json(body): extract::Json<Value>,
) -> (StatusCode, Json<Value>) {
    let auth = headers["authorization"].to_str().unwrap().to_owned();
    calls.lock().unwrap().push((auth, body));
    match refuses {
        true => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "errors": [{ "message": REFUSAL }] })),
        ),
        false => (
            StatusCode::OK,
            Json(json!({ "data": { "upsertUserSecret": { "clientMutationId": null } } })),
        ),
    }
}

/// The stand-in login CLIs, each recording its home in `<folder>/<name>-home`. `claude` refuses
/// to run without a terminal, as Claude's does, and `codex` fails once `<folder>/codex-fails`
/// exists.
fn login_stand_ins(folder: &Path) -> [(&'static str, String); 4] {
    let folder = folder.display();
    [
        (
            "claude",
            format!(
                r#"#!/bin/sh
echo "$HOME" > '{folder}/claude-home'
[ "$*" = setup-token ] || exit 2
[ -t 0 ] || {{ echo 'Raw mode is not supported'; exit 1; }}
printf '\033[1mBrowser did not open? Use the url below to sign in:\033[22m\n\nhttps://claude.example/oauth/authorize?code=true&state=INVENTED\n\nPaste code here if prompted > '
read -r code
[ "$code" = 'INVENTED&CODE#STATE' ] || {{ echo 'Invalid code'; exit 1; }}
printf '\nYour OAuth token (valid for 1 year):\n\nsk-ant-oat01-INVENTED\n\nStore this token securely.\n'
"#
            ),
        ),
        (
            "codex",
            format!(
                r#"#!/bin/sh
echo "$HOME" > '{folder}/codex-home'
[ "$*" = 'login --device-auth -c cli_auth_credentials_store="file"' ] || exit 2
[ "$CODEX_HOME" = "$HOME/.codex" ] && [ -d "$CODEX_HOME" ] || exit 3
echo 'Follow these steps to sign in with ChatGPT using device code authorization:'
echo '1. Open this link in your browser and sign in to your account'
echo '   https://auth.codex.example/codex/device'
echo '2. Enter this one-time code (expires in 15 minutes)'
echo '   WXYZ-56A8B'
echo 'Continue only if you started this login in Codex.'
[ -e '{folder}/codex-fails' ] && {{ echo 'Error: the invented code expired' >&2; exit 1; }}
printf '{{"auth_mode":"chatgpt","tokens":{{"refresh_token":"INVENTED-CODEX-REFRESH"}}}}\n' > "$CODEX_HOME/auth.json"
echo 'Successfully logged in'
"#
            ),
        ),
        (
            "devin",
            format!(
                r#"#!/bin/sh
echo "$HOME" > '{folder}/devin-home'
[ "$*" = 'auth login --force-manual-token-flow' ] || exit 2
printf 'Open this link to sign in:\nhttps://app.devin.example/cli-auth?invented=1\nPaste your token: '
read -r token
mkdir -p "$XDG_DATA_HOME/devin"
printf 'api_key = "%s"\n' "$token" > "$XDG_DATA_HOME/devin/credentials.toml"
echo 'Logged in.'
"#
            ),
        ),
        (
            "gh",
            format!(
                r#"#!/bin/sh
echo "$HOME" > '{folder}/gh-home'
case "$*" in
'auth login --web --hostname github.com --git-protocol https --insecure-storage')
    echo '! First copy your one-time code: ABCD-1234' >&2
    echo 'Open this URL to continue in your web browser: https://github.example/login/device' >&2
    mkdir -p "$XDG_CONFIG_HOME/gh"
    echo 'oauth_token: gho_INVENTED' > "$XDG_CONFIG_HOME/gh/hosts.yml"
    echo 'Logged in as invented-user' >&2 ;;
'auth token --hostname github.com')
    sed -n 's/^oauth_token: //p' "$XDG_CONFIG_HOME/gh/hosts.yml" ;;
*) exit 2 ;;
esac
"#
            ),
        ),
    ]
}

/// The bot with the stand-in login CLIs and GraphQL API, giving a sign-in `timeout`.
async fn bot_with_logins(timeout: Duration) -> (Bot, Forge) {
    bot_with_forge(timeout, Forge::start().await).await
}

/// The bot with the stand-in login CLIs and `forge`, giving a sign-in `timeout`.
async fn bot_with_forge(timeout: Duration, forge: Forge) -> (Bot, Forge) {
    let (folder, host) = Bot::host(ANSWERS).await;
    let clis = folder.path().join("login-clis");
    for (name, body) in login_stand_ins(folder.path()) {
        executable(&clis.join(name), &body);
    }
    let logins = Logins {
        forge: forge::Forge::new(&forge.url, FORGE_KEY),
        cli_dir: Some(clis),
        timeout,
    };
    (Bot::start_with((folder, host), Some(logins)).await, forge)
}

fn texts(posts: &[Value]) -> Vec<String> {
    let texts = posts.iter().map(|post| post["text"].as_str().unwrap());
    texts.map(str::to_owned).collect()
}

/// Every file under `folder`, as bytes.
fn files(folder: &Path) -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(self::files(&path));
        } else {
            files.push(fs::read(&path).unwrap());
        }
    }
    files
}

/// Matt sends "sign in to `cli`", pastes `paste` back when given, and the bot saves `value` as
/// `secret`, posting `prompt`, then, after a paste, a request to delete it, then its success in
/// the thread, and nothing else, deleting nothing itself; the value
/// appears in no message, the data folder, or anything but the one GraphQL call, and the login's
/// home is gone.
async fn signs_in(cli: &str, paste: Option<&str>, prompt: &str, secret: &str, value: &str) {
    let (bot, forge) = bot_with_logins(WAIT).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, &format!("sign in to {cli}"), None);
    let in_thread = |count| {
        let thread = thread.clone();
        move |seen: &Seen| {
            let posts = seen.posts.iter();
            posts
                .filter(|post| post["thread_ts"] == thread.as_str())
                .count()
                >= count
        }
    };
    slack.until("the link", in_thread(1)).await;
    if let Some(paste) = paste {
        slack.message(MATT, paste, Some(&thread));
    }
    let posts = 2 + usize::from(paste.is_some());
    slack.until("how it ended", in_thread(posts)).await;
    let title = match cli {
        "claude" => "Claude",
        "codex" => "Codex",
        "devin" => "Devin",
        _ => "GitHub",
    };
    let mut expected = vec![prompt.to_owned()];
    expected.extend(paste.map(|_| DELETE_IT.to_owned()));
    expected.push(format!(
        "Signed in to {title}, and saved as your personal Forge secret {secret}."
    ));
    assert_eq!(texts(&slack.posts_in(&thread)), expected);
    assert!(slack.seen.borrow().deletes.is_empty());

    let calls = forge.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (auth, body) = &calls[0];
    assert_eq!(auth, FORGE_AUTH);
    assert!(
        body["query"]
            .as_str()
            .unwrap()
            .contains("upsertUserSecret(input: $input)")
    );
    assert_eq!(
        body["variables"],
        json!({ "input": { "secretName": secret, "secretValue": value } })
    );

    // Also as it appears in a JSON string, quotes and line breaks escaped.
    let escaped = json!(value).to_string();
    let hidden = [value, escaped.trim_matches('"')];
    let seen = slack.seen.borrow();
    for message in seen.posts.iter().chain(&seen.updates) {
        let message = message.to_string();
        assert!(
            !hidden.iter().any(|value| message.contains(value)),
            "{message}"
        );
    }
    drop(seen);
    let store = bot.host.handler().core().unwrap().store().clone();
    let saved = store.saved_logins().await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].cli, cli);
    bot.host.shutdown().await;
    for file in files(&bot.path("data")) {
        let file = String::from_utf8_lossy(&file);
        let holds = hidden.iter().any(|value| file.contains(value));
        assert!(!holds, "the data folder holds the login");
    }
    let home = fs::read_to_string(bot.path(&format!("{}-home", stand_in_name(cli)))).unwrap();
    assert!(!Path::new(home.trim()).exists(), "{home} is still there");
}

fn stand_in_name(cli: &str) -> &str {
    if cli == "github" { "gh" } else { cli }
}

#[tokio::test]
async fn signing_in_to_claude_relays_its_link_passes_the_pasted_code_and_saves_the_token() {
    signs_in(
        "claude",
        // As Slack sends `INVENTED&CODE#STATE` pasted as code.
        Some("`INVENTED&amp;CODE#STATE`"),
        "Sign in to Claude at <https://claude.example/oauth/authorize?code=true&amp;state=INVENTED>, \
         then paste what the page shows here, in this thread.",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "sk-ant-oat01-INVENTED",
    )
    .await;
}

#[tokio::test]
async fn signing_in_to_claude_types_only_the_code_in_a_code_block() {
    signs_in(
        "claude",
        // As Slack sends `INVENTED&CODE#STATE` pasted as a code block, on a line of its own.
        Some("```\nINVENTED&amp;CODE#STATE\n```"),
        "Sign in to Claude at <https://claude.example/oauth/authorize?code=true&amp;state=INVENTED>, \
         then paste what the page shows here, in this thread.",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "sk-ant-oat01-INVENTED",
    )
    .await;
}

#[tokio::test]
async fn a_claude_sign_in_takes_only_a_token_the_cli_printed_and_succeeded_with() {
    for (after_reading, ended) in [
        // It refuses the paste, which the terminal echoed and which starts like a token.
        (
            "echo 'Invalid code'; exit 1",
            "it stopped without printing a token (exit status: 1)",
        ),
        (
            "echo 'sk-ant-oat01-INVENTED'; exit 1",
            "it failed (exit status: 1)",
        ),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let clis = folder.path().join("login-clis");
        let claude = format!(
            "#!/bin/sh\necho 'Sign in at https://claude.example/oauth'\nread -r code\n{after_reading}\n"
        );
        executable(&clis.join("claude"), &claude);
        let logins = Logins {
            forge: forge::Forge::new("http://127.0.0.1:9/graphql", FORGE_KEY),
            cli_dir: Some(clis),
            timeout: WAIT,
        };
        let mut login = Login::start(Cli::Claude, &logins).unwrap();
        login.prompt().await.unwrap();
        login.answer("sk-ant-oat01-TYPO").await.unwrap();
        assert_eq!(login.credential().await.unwrap_err(), ended);
    }
}

#[tokio::test]
async fn signing_in_to_devin_saves_the_credentials_file_it_writes() {
    signs_in(
        "devin",
        Some("INVENTED-DEVIN-TOKEN"),
        "Sign in to Devin at <https://app.devin.example/cli-auth?invented=1>, then paste what the \
         page shows here, in this thread.",
        "DEVIN_CREDS",
        "api_key = \"INVENTED-DEVIN-TOKEN\"\n",
    )
    .await;
}

#[tokio::test]
async fn signing_in_to_github_relays_the_device_code_and_saves_gh_auth_token() {
    signs_in(
        "github",
        None,
        "Sign in to GitHub at <https://github.example/login/device> with the code ABCD-1234. I'll \
         save the login once it's done.",
        "GH_TOKEN",
        "gho_INVENTED",
    )
    .await;
}

#[tokio::test]
async fn signing_in_to_codex_relays_the_device_code_printed_after_its_link_and_saves_auth_json() {
    signs_in(
        "codex",
        None,
        "Sign in to Codex at <https://auth.codex.example/codex/device> with the code WXYZ-56A8B. \
         I'll save the login once it's done.",
        "CODEX_AUTH_JSON",
        "{\"auth_mode\":\"chatgpt\",\"tokens\":{\"refresh_token\":\"INVENTED-CODEX-REFRESH\"}}\n",
    )
    .await;
}

#[tokio::test]
async fn a_failed_codex_sign_in_says_so_saves_nothing_and_removes_its_home() {
    let (bot, forge) = bot_with_logins(WAIT).await;
    fs::write(bot.path("codex-fails"), "").unwrap();
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "sign in to codex", None);
    slack
        .until("how it ended", |seen| {
            let posts = seen.posts.iter();
            posts
                .filter(|post| post["thread_ts"] == thread.as_str())
                .count()
                >= 2
        })
        .await;
    assert_eq!(
        texts(&slack.posts_in(&thread)),
        [
            "Sign in to Codex at <https://auth.codex.example/codex/device> with the code \
             WXYZ-56A8B. I'll save the login once it's done.",
            "Couldn't sign in to Codex: it failed (exit status: 1)",
        ]
    );
    assert!(forge.calls().is_empty());
    let store = bot.host.handler().core().unwrap().store().clone();
    assert!(store.saved_logins().await.unwrap().is_empty());
    bot.host.shutdown().await;
    let home = fs::read_to_string(bot.path("codex-home")).unwrap();
    assert!(!Path::new(home.trim()).exists(), "{home} is still there");
}

#[test]
fn w_and_b_s_error_text_reaches_neither_slack_nor_a_log() {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "a_refused_save_says_only_w_and_b_s_status",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .output_locked()
        .unwrap();
    let printed = String::from_utf8_lossy(&child.stdout).into_owned()
        + &String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
    assert!(!printed.contains(QUOTED), "{printed}");
}

/// Run by `w_and_b_s_error_text_reaches_neither_slack_nor_a_log` in a process of its own, whose
/// output holds everything the server logs; passes at once otherwise.
#[tokio::test]
#[ignore = "run by w_and_b_s_error_text_reaches_neither_slack_nor_a_log"]
async fn a_refused_save_says_only_w_and_b_s_status() {
    if std::env::var_os(CHILD).is_none() {
        return;
    }
    let (bot, forge) = bot_with_forge(WAIT, Forge::answering(true).await).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Sign into Codex CLI", None);
    slack
        .until("how it ended", |seen| {
            let posts = seen.posts.iter();
            posts
                .filter(|post| post["thread_ts"] == thread.as_str())
                .count()
                >= 2
        })
        .await;
    assert_eq!(
        texts(&slack.posts_in(&thread)),
        [
            "Sign in to Codex at <https://auth.codex.example/codex/device> with the code \
             WXYZ-56A8B. I'll save the login once it's done.",
            "Couldn't sign in to Codex: W&amp;B didn't save it (400 Bad Request)",
        ]
    );
    assert_eq!(forge.calls().len(), 1);
    let seen = slack.seen.borrow();
    for message in seen.posts.iter().chain(&seen.updates) {
        assert!(!message.to_string().contains(QUOTED));
    }
    drop(seen);
    let store = bot.host.handler().core().unwrap().store().clone();
    assert!(store.saved_logins().await.unwrap().is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_codex_login_waits_for_a_code_printed_after_its_link_and_fails_without_auth_json() {
    let folder = tempfile::tempdir().unwrap();
    let clis = folder.path().join("login-clis");
    // The code comes only once the link is out and the test says go, so it's read on its own.
    let codex = "#!/bin/sh\necho 'Open https://auth.codex.example/codex/device'\ntouch \"$0.linked\"\n\
        while [ ! -e \"$0.go\" ]; do sleep 0.01; done\necho 'WXYZ-5678'\n";
    executable(&clis.join("codex"), codex);
    let logins = Logins {
        forge: forge::Forge::new("http://127.0.0.1:9/graphql", FORGE_KEY),
        cli_dir: Some(clis.clone()),
        timeout: WAIT,
    };
    let mut login = Login::start(Cli::Codex, &logins).unwrap();
    let go = async {
        while !clis.join("codex.linked").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        fs::write(clis.join("codex.go"), "").unwrap();
    };
    let (prompt, ()) = tokio::join!(login.prompt(), go);
    assert_eq!(prompt.unwrap().code.as_deref(), Some("WXYZ-5678"));
    assert_eq!(
        login.credential().await.unwrap_err(),
        "it finished without writing its auth.json"
    );
}

#[tokio::test]
async fn an_abandoned_sign_in_stops_at_its_limit_and_removes_its_home() {
    let (bot, forge) = bot_with_logins(Duration::from_secs(2)).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "sign in to claude", None);
    slack
        .until("the sign-in to stop", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str()
                    && post["text"]
                        .as_str()
                        .unwrap()
                        .starts_with("The sign-in to Claude stopped after")
            })
        })
        .await;
    let home = fs::read_to_string(bot.path("claude-home")).unwrap();
    assert!(!Path::new(home.trim()).exists(), "{home} is still there");
    assert!(forge.calls().is_empty());

    // The first late paste meets the ended sign-in; the second, a thread the bot no longer
    // tracks, as after a restart. Matt hears to delete both, since a paste can be the login itself.
    slack.message(MATT, "INVENTED&amp;CODE#STATE", Some(&thread));
    slack.message(MATT, "INVENTED-LATER", Some(&thread));
    slack.status().await;
    let ended =
        "Couldn't do that: that sign-in has ended; send \"sign in to claude\" to start another";
    let posts = texts(&slack.posts_in(&thread));
    assert_eq!(
        posts[posts.len() - 4..],
        [DELETE_IT, ended, DELETE_IT, ended]
    );
    assert!(slack.seen.borrow().deletes.is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn closing_the_bot_ends_a_running_sign_in_and_asks_for_it_again() {
    let (bot, forge) = bot_with_logins(WAIT).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "sign in to claude", None);
    slack
        .until("the link", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str())
        })
        .await;

    // As a replacement closes it: Slack keeps the paste for the successor, which has no such
    // sign-in, so this one ends now and Matt starts another there.
    tokio::time::timeout(Duration::from_secs(5), bot.slack.close())
        .await
        .expect("close waited on the sign-in");
    let posts = texts(&slack.posts_in(&thread));
    assert_eq!(
        posts.last().unwrap(),
        "The sign-in to Claude stopped, since Prompting Time's cloud instance is restarting. \
         Send \"sign in to claude\" again in a few minutes."
    );
    let home = fs::read_to_string(bot.path("claude-home")).unwrap();
    assert!(!Path::new(home.trim()).exists(), "{home} is still there");
    assert!(forge.calls().is_empty());
    let store = bot.host.handler().core().unwrap().store().clone();
    assert!(store.saved_logins().await.unwrap().is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_paste_sent_while_the_bot_was_disconnected_reaches_its_sign_in() {
    let (bot, forge) = bot_with_logins(WAIT).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "sign in to claude", None);
    slack
        .until("the link", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str())
        })
        .await;

    // Slack drops the socket, as when it moves it, and Matt pastes before the bot reconnects.
    slack.history_message(MATT, "`INVENTED&amp;CODE#STATE`", Some(&thread));
    slack.envelope("disconnect", json!({}));
    slack
        .until("the login saved", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str()
                    && post["text"]
                        .as_str()
                        .unwrap()
                        .starts_with("Signed in to Claude")
            })
        })
        .await;
    assert_eq!(slack.seen.borrow().sockets_opened, 2);
    assert_eq!(texts(&slack.posts_in(&thread))[1], DELETE_IT);
    assert_eq!(forge.calls().len(), 1);
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_paste_caught_up_after_a_restart_ended_its_sign_in_is_to_be_deleted() {
    let (bot, _forge) = bot_with_logins(WAIT).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "sign in to claude", None);
    slack
        .until("the link", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str())
        })
        .await;
    bot.slack.close().await;

    // Matt pastes while the instance restarts; a new bot on its data knows nothing of the
    // sign-in, but finds the thread as it catches up.
    slack.history_message(MATT, "INVENTED-DEVIN-TOKEN", Some(&thread));
    let _restarted = Slack::start(Arc::clone(&bot.host), slack.config(None))
        .await
        .unwrap();
    slack
        .until("a second socket", |seen| seen.sockets_opened == 2)
        .await;
    slack.status().await;
    assert!(slack.seen.borrow().deletes.is_empty());
    let posts = texts(&slack.posts_in(&thread));
    assert_eq!(
        posts[posts.len() - 2..],
        [
            DELETE_IT,
            "Couldn't do that: that sign-in has ended; send \"sign in to claude\" to start another"
        ]
    );
    bot.host.shutdown().await;
}

/// The bot on a host whose store says Claude's login was saved `claude_age` ago and GitHub's 400
/// days ago, which has no known end.
async fn bot_with_saved_logins(claude_age: Duration) -> Bot {
    let (folder, host) = Bot::host(ANSWERS).await;
    let store = host.handler().core().unwrap().store().clone();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let saved = |age: Duration| (now - age).as_secs() as i64;
    store
        .save_login(CLAUDE, "claude", saved(claude_age), None)
        .await
        .unwrap();
    store
        .save_login(
            GITHUB,
            "github",
            saved(Duration::from_secs(400 * DAY)),
            None,
        )
        .await
        .unwrap();
    Bot::start_with((folder, host), None).await
}

/// Reconnects the bot, which checks the logins again, and waits until it's handled a "status".
async fn reconnect(bot: &Bot) {
    bot.slack.close().await;
    bot.slack.reopen();
    let slack = &bot.slack_stand_in;
    slack
        .until("a second socket", |seen| seen.sockets_opened == 2)
        .await;
    slack.status().await;
}

fn top_level(slack: &StandIn) -> Vec<String> {
    let seen = slack.seen.borrow();
    let posts = seen.posts.iter().filter(|post| post["thread_ts"].is_null());
    texts(&posts.cloned().collect::<Vec<_>>())
}

#[tokio::test]
async fn an_ended_login_refuses_its_agents_turns_and_dms_matt_once() {
    let bot = bot_with_saved_logins(Duration::from_secs(366 * DAY)).await;
    let slack = &bot.slack_stand_in;
    let ended = "Claude's login has ended, so cloud tasks can't start Claude turns. Send \
                 \"sign in to claude\" to sign in again.";
    slack
        .until("the DM", |seen| {
            seen.posts.iter().any(|post| post["text"] == ended)
        })
        .await;

    let thread = slack.message(MATT, "Invented task", None);
    let refused = "Couldn't do that: Sign in to claude, then try again.";
    slack
        .until("the refusal", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str() && post["text"] == refused)
        })
        .await;

    reconnect(&bot).await;
    let dms = top_level(slack);
    assert_eq!(dms.iter().filter(|dm| *dm == ended).count(), 1, "{dms:?}");
    assert!(!dms.iter().any(|dm| dm.contains("GitHub")), "{dms:?}");
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_login_ending_within_a_week_is_dmed_once_and_its_agent_keeps_working() {
    let bot = bot_with_saved_logins(Duration::from_secs(360 * DAY)).await;
    let slack = &bot.slack_stand_in;
    let ending = "Claude's login ends in 5 days. Send \"sign in to claude\" to renew it.";
    slack
        .until("the DM", |seen| {
            seen.posts.iter().any(|post| post["text"] == ending)
        })
        .await;

    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;

    reconnect(&bot).await;
    let dms = top_level(slack);
    assert_eq!(dms.iter().filter(|dm| *dm == ending).count(), 1, "{dms:?}");
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_login_saved_to_forge_but_unrecorded_lets_its_agent_work_and_says_so() {
    let (folder, host) = Bot::host(ANSWERS).await;
    // A store failure the code can't tell from a real one.
    let refused = std::process::Command::new("sqlite3")
        .arg(folder.path().join("data/prompting-time.sqlite3"))
        .arg("CREATE TRIGGER refuse BEFORE INSERT ON secrets BEGIN SELECT RAISE(ABORT, 'invented store failure'); END;")
        .status_locked()
        .unwrap();
    assert!(refused.success());
    let forge = Forge::start().await;
    let core = host.handler().core().unwrap();
    core.set_login_failed(CoreProviderId::Claude, true);
    let logins = Logins {
        forge: forge::Forge::new(&forge.url, FORGE_KEY),
        cli_dir: None,
        timeout: WAIT,
    };

    let note = logins
        .save(&core, Cli::Claude, "sk-ant-invented")
        .await
        .unwrap();
    assert!(
        note.as_deref()
            .is_some_and(|note| note.contains("couldn't record when")),
        "{note:?}"
    );
    assert_eq!(forge.calls().len(), 1);
    let conversation: ConversationSummary = host
        .handler()
        .handle(
            Request::CreateConversation(CreateConversationRequest {
                title: "Invented chat".to_owned(),
                objective: String::new(),
                constraints: Vec::new(),
                workspace: ConversationWorkspaceRequest::Projectless,
                routing_profile: RoutingProfile::Balanced,
            }),
            &|_| {},
        )
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let submitted = host
        .handler()
        .handle(
            Request::SubmitMessage(SubmitMessageRequest {
                context_budget: None,
                thinking: None,
                conversation_id: conversation.id,
                text: "Hello?".to_owned(),
                provider_override: Some(ProviderId::Claude),
                command_id: "019b0000-0000-7000-8000-000000000042".to_owned(),
            }),
            &|_| {},
        )
        .await;
    assert!(submitted.is_ok(), "{submitted:?}");
    host.shutdown().await;
}

#[tokio::test]
async fn a_login_saved_past_system_times_range_counts_as_ended() {
    let (_folder, host) = Bot::host(ANSWERS).await;
    let core = host.handler().core().unwrap();
    core.store()
        .save_login(CLAUDE, "claude", i64::MAX, None)
        .await
        .unwrap();
    let notices = logins::check(&core, SystemTime::now(), &[]).await.unwrap();
    assert_eq!(notices, [(Notice::Ended { cli: Cli::Claude }, 1)]);
    host.shutdown().await;
}

#[tokio::test]
async fn a_failed_check_says_nothing_of_a_login_saved_again_within_the_same_second() {
    let (_folder, host) = Bot::host(ANSWERS).await;
    let core = host.handler().core().unwrap();
    let now = SystemTime::now();
    let second = now.duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
    core.store()
        .save_login(CODEX, "codex", second, None)
        .await
        .unwrap();
    let checked = core.store().saved_logins().await.unwrap();
    core.store()
        .save_login(CODEX, "codex", second, None)
        .await
        .unwrap();

    let notices = logins::check(&core, now, &checked).await.unwrap();

    assert_eq!(notices, []);
    let failing = core.store().saved_logins().await.unwrap();
    let notices = logins::check(&core, now, &failing).await.unwrap();
    assert_eq!(notices, [(Notice::Failed { cli: Cli::Codex }, 2)]);
    host.shutdown().await;
}

/// The status commands' stand-ins in `fake`'s sandboxes, `codex login status` and `gh auth
/// status`: each checks it got its login by name, as eevee writes it, in a home of its own, notes
/// the sandbox it ran in in `sandbox-bin/<name>.checked`, and fails once `sandbox-bin/<name>-revoked`
/// exists. `codex` runs the tasks' stand-in otherwise.
fn status_stand_ins(fake: &FakeSandboxes) {
    let bin = fake.folder.join("sandbox-bin");
    fs::rename(bin.join("codex"), bin.join("codex-app")).unwrap();
    executable(
        &bin.join("codex"),
        &format!(
            r#"#!/bin/sh
[ "$*" = 'login status' ] || exec "$0-app" "$@"
[ "$HOME" = "$PWD/codex" ] && [ "$(cat "$CODEX_HOME/auth.json")" = '{CODEX_LOGIN_WRITTEN}' ] || exit 2
echo "$FAKE_PROVIDER_ROOT" >> "$0.checked"
[ ! -e "$0-revoked" ] || {{ echo 'Not logged in'; exit 1; }}
echo 'Logged in using ChatGPT'
"#
        ),
    );
    executable(
        &bin.join("gh"),
        &format!(
            r#"#!/bin/sh
[ "$*" = 'auth status --hostname github.com' ] && [ "$GH_TOKEN" = '{GITHUB_LOGIN}' ] && [ "$HOME" = "$PWD/github" ] || exit 2
echo "$FAKE_PROVIDER_ROOT" >> "$0.checked"
[ ! -e "$0-revoked" ] || {{ echo 'The token in GH_TOKEN is invalid.' >&2; exit 1; }}
"#
        ),
    );
}

/// Submits a turn for Codex in a new task on `host`.
async fn submit_to_codex(host: &prompting_time_api::Host) -> Result<Response, CommandError> {
    let create = Request::CreateConversation(CreateConversationRequest {
        title: "Invented task".to_owned(),
        objective: String::new(),
        constraints: Vec::new(),
        workspace: ConversationWorkspaceRequest::Projectless,
        routing_profile: RoutingProfile::Balanced,
    });
    let task: ConversationSummary = (host.handler().handle(create, &|_| {}).await)
        .unwrap()
        .try_into()
        .unwrap();
    let submit = Request::SubmitMessage(SubmitMessageRequest {
        context_budget: None,
        thinking: None,
        command_id: format!("invented-turn-in-{}", task.id),
        conversation_id: task.id,
        text: "Hello?".to_owned(),
        provider_override: Some(ProviderId::Codex),
    });
    host.handler().handle(submit, &|_| {}).await
}

#[tokio::test]
async fn the_daily_check_runs_codex_s_and_github_s_status_in_a_sandbox_and_a_failure_lasts_until_a_sign_in()
 {
    let folder = tempfile::tempdir().unwrap();
    let fake = FakeSandboxes::new(folder.path(), sandboxes::ANSWERS);
    status_stand_ins(&fake);
    let in_sandboxes = fake.sandboxes(None);
    let host = sandboxes::host(
        folder.path(),
        sandboxes::ANSWERS,
        Some(in_sandboxes.clone()),
        &[],
    )
    .await;
    sandboxes::sign_in(&host, CoreProviderId::Codex).await;
    let core = host.handler().core().unwrap();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    core.store()
        .save_login(GITHUB, "github", now.as_secs() as i64, None)
        .await
        .unwrap();
    let bot = Bot::start_configured((folder, host), |config| {
        config.sandboxes = Some(in_sandboxes);
        config.check_every = Duration::from_millis(200);
    })
    .await;
    let slack = &bot.slack_stand_in;
    let checked = |name: &str| {
        let checked = fake.read(&format!("{name}.checked"));
        checked.lines().map(str::to_owned).collect::<Vec<_>>()
    };
    let told = || {
        let dms = top_level(slack).into_iter();
        dms.filter(|dm| dm.contains("login")).collect::<Vec<_>>()
    };

    // Each check starts a provider and runs two commands, which a loaded machine makes slow.
    let limit = WAIT * 3;

    // Passing checks tell Matt nothing; each runs both commands in one sandbox, gone once done.
    until_within(limit, "two checks", || checked("gh").len() >= 2).await;
    assert_eq!(checked("codex")[..2], checked("gh")[..2]);
    assert_ne!(checked("gh")[0], checked("gh")[1]);
    assert!(!Path::new(&checked("gh")[0]).exists());
    assert_eq!(told(), Vec::<String>::new());

    // A failing check DMs Matt once and refuses Codex's turns until he signs in again; GitHub's
    // still passes, and Codex's isn't checked meanwhile.
    fs::write(fake.folder.join("sandbox-bin/codex-revoked"), "").unwrap();
    let failed = "Your Codex login stopped working; send \"sign in to codex\".";
    until_within(limit, "the DM", || told().contains(&failed.to_owned())).await;
    let refused = submit_to_codex(&bot.host).await.unwrap_err();
    assert_eq!(refused.message, "Sign in to codex, then try again.");
    // Every check from here on started after Matt was told.
    let (codex_runs, gh_runs) = (checked("codex").len(), checked("gh").len());
    until_within(limit, "another check", || checked("gh").len() > gh_runs).await;
    assert_eq!(checked("codex").len(), codex_runs);
    assert_eq!(told(), [failed]);

    // A sign-in clears it, and Codex's login is checked again, passing.
    fs::remove_file(fake.folder.join("sandbox-bin/codex-revoked")).unwrap();
    let forge = Forge::start().await;
    let logins = Logins {
        forge: forge::Forge::new(&forge.url, FORGE_KEY),
        cli_dir: None,
        timeout: WAIT,
    };
    logins
        .save(&core, Cli::Codex, sandboxes::CODEX_LOGIN)
        .await
        .unwrap();
    assert!(submit_to_codex(&bot.host).await.is_ok());
    // The second check of Codex's new login starts once the first one's answer was handled.
    until_within(limit, "two checks of the new login", || {
        checked("codex").len() >= codex_runs + 2
    })
    .await;
    assert_eq!(told(), [failed]);
    bot.host.shutdown().await;
}
