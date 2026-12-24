//! The Slack bot against a stand-in Slack on 127.0.0.1: the Web API methods it calls and a Socket
//! Mode socket the test sends envelopes on. Nothing reaches Slack, and the agent is a stand-in
//! `claude`. Every ID and token here is invented.

mod support;

use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use eevee_os::spawn::Spawn;
use prompting_time_api::{
    ArchivedConversationPage, ListConversationsRequest, LoadTimelineRequest, MessageRole, Request,
    TimelinePage,
};
use prompting_time_server::slack::Slack;
use prompting_time_server::upkeep::Upkeep;
use serde_json::{Value, json};

use support::*;

/// The stand-in's turn: it answers INVENTED-ANSWER, each turn's message with an id of its own, as
/// Claude's are.
const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}], mid='message-' + str(os.getpid()))\nresult()";
/// The stand-in's turn: it asks a question with two choices, records the answer, and finishes.
const ASKS: &str = "\
permission(rid='question-request',tool='AskUserQuestion',data={'questions':[{'question':'Which colour?','header':'Colour','multiSelect':False,'options':[{'label':'BLUE','description':'Blue'},{'label':'GREEN','description':'Green'}]}]})
record('question-response', receive())
assistant([{'type':'text','text':'INVENTED-DONE'}])
result()";

#[tokio::test]
async fn every_envelope_is_acknowledged_and_another_users_message_changes_nothing() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let mut sent = vec![
        slack.deliver(&slack.history_message(SOMEONE_ELSE, "Invented stranger's task", None)),
        slack.envelope("slash_commands", json!({ "command": "/invented" })),
        slack.envelope(
            "interactive",
            json!({ "type": "block_actions", "user": { "id": SOMEONE_ELSE }, "actions": [] }),
        ),
    ];
    assert_eq!(slack.status().await, "No cloud tasks.");
    // The answer can post before the stand-in records the acks.
    slack.until("every ack", |seen| seen.acks.len() >= 4).await;
    sent.push(slack.seen.borrow().acks.last().unwrap().clone());
    let acks = slack.seen.borrow().acks.clone();
    assert_eq!(acks, sent);
    assert!(bot.tasks().await.items.is_empty());
    assert_eq!(slack.seen.borrow().posts.len(), 1, "only the status list");
    assert!(slack.seen.borrow().updates.is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn the_bot_answers_only_the_member_its_config_names() {
    let bot = Bot::start_configured(Bot::host(ANSWERS).await, |config| {
        config.user_id = SOMEONE_ELSE.to_owned();
    })
    .await;
    let slack = &bot.slack_stand_in;
    slack.message(MATT, "Invented task", None);
    slack.message(MATT, "status", None);
    slack.message(SOMEONE_ELSE, "status", None);
    slack
        .until("the status list", |seen| !seen.posts.is_empty())
        .await;
    let seen = slack.seen.borrow();
    assert_eq!(seen.dms, [SOMEONE_ELSE]);
    assert_eq!(seen.posts.len(), 1, "{:?}", seen.posts);
    assert_eq!(seen.posts[0]["text"], "No cloud tasks.");
    drop(seen);
    assert!(bot.tasks().await.items.is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_slack_user_id_that_isnt_a_member_id_is_refused_at_start() {
    let (folder, host) = Bot::host(ANSWERS).await;
    let slack = StandIn::start(folder.path()).await;
    for id in [
        "",
        "matt",
        "u0inventedmatt",
        "U0INV",
        "U0INVENTED MATT",
        "C0INVENTEDCHAN",
        "xoxp-invented",
    ] {
        let mut config = slack.config(None);
        config.user_id = id.to_owned();
        let Err(error) = Slack::start(Arc::clone(&host), config).await else {
            panic!("{id:?} was taken");
        };
        assert_eq!(
            error,
            format!("SLACK_USER_ID {id:?} isn't a Slack member ID, such as U0123ABCD")
        );
    }
    let seen = slack.seen.borrow();
    assert!(seen.dms.is_empty() && seen.sockets_opened == 0);
    drop(seen);
    host.shutdown().await;
}

#[tokio::test]
async fn a_top_level_dm_starts_a_task_in_a_thread_and_a_reply_reaches_it() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Invented task");

    slack.message(MATT, "INVENTED-REPLY", Some(&thread));
    slack
        .until("the second answer", |seen| {
            let answers = seen
                .posts
                .iter()
                .filter(|post| post["text"] == "Finished:\nINVENTED-ANSWER");
            answers.count() == 2
        })
        .await;
    let prompts = fs::read_to_string(bot.path("cli/prompts")).unwrap();
    assert!(
        prompts.lines().last().unwrap().contains("INVENTED-REPLY"),
        "{prompts}"
    );
    assert_eq!(bot.tasks().await.items.len(), 1);
    let list = slack.status().await;
    let link = format!(
        "https://invented.slack.com/archives/{CHANNEL}/p{}",
        thread.replace('.', "")
    );
    assert_eq!(list, format!("• <{link}|Invented task>: Finished"));
    bot.host.shutdown().await;
}

#[tokio::test]
async fn on_the_cloud_instance_a_dms_task_answers_from_its_sandbox() {
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = sandboxes::FakeSandboxes::new(folder.path(), sandboxes::ANSWERS);
    let host = sandboxes::host(
        folder.path(),
        sandboxes::ANSWERS,
        Some(sandboxes.sandboxes(None)),
        &[],
    )
    .await;
    sandboxes::sign_in(&host, prompting_time_core::providers::ProviderId::Claude).await;
    let bot = Bot::start_with((folder, host), None).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    slack.message(MATT, "INVENTED-REPLY", Some(&thread));
    slack
        .until("the second answer", |seen| {
            let answers = seen
                .posts
                .iter()
                .filter(|post| post["text"] == "Finished:\nINVENTED-ANSWER");
            answers.count() == 2
        })
        .await;
    // Both turns ran in the task's one sandbox, and no claude ran in the instance.
    let roots: Vec<String> = sandboxes
        .read("sandboxes")
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(roots.len(), 2);
    assert_eq!(roots[0], roots[1]);
    assert!(
        sandboxes
            .read("prompts")
            .lines()
            .last()
            .unwrap()
            .contains("INVENTED-REPLY")
    );
    assert!(!bot.path("cli/local-runs").exists());
    bot.host.shutdown().await;
    assert!(sandboxes.live().is_empty());
}

#[tokio::test]
async fn on_the_cloud_instance_a_dm_naming_two_repos_asks_which_and_the_answer_starts_the_task() {
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = sandboxes::FakeSandboxes::new(folder.path(), sandboxes::ANSWERS);
    for repo in ["example-org/widgets", "example-org/gadgets"] {
        sandboxes.environment(repo, &json!({"image": sandboxes::IMAGE}));
    }
    let host = sandboxes::host(
        folder.path(),
        sandboxes::ANSWERS,
        Some(sandboxes.sandboxes(None)),
        &[],
    )
    .await;
    let bot = Bot::start_with((folder, host), None).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(
        MATT,
        "Compare example-org/widgets with example-org/gadgets",
        None,
    );
    let asked = "Which repo should this task work on: `example-org/widgets` or `example-org/gadgets`? Reply with one.";
    slack
        .until("the question", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str() && post["text"] == asked)
        })
        .await;
    slack.message(MATT, "example-org/gadgets@invented-branch", Some(&thread));
    let core = bot.host.handler().core().unwrap();
    let task = tokio::time::timeout(HUNG, async {
        loop {
            if let Some(task) = core.store().slack_thread(&thread).await.unwrap() {
                return task;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the answer started no task");
    let workspace = core
        .store()
        .load_workspace(task.conversation_id)
        .await
        .unwrap();
    assert_eq!(
        workspace.remote,
        Some(prompting_time_core::domain::RemoteRepo {
            repository: "example-org/gadgets".to_owned(),
            git_ref: Some("invented-branch".to_owned()),
        })
    );
    bot.host.shutdown().await;
}

/// A bot on the cloud instance, signed in to Claude, whose DMs name `example-org/gadgets`, which
/// has a Go module on its default branch and no environment file.
async fn on_gadgets() -> (Bot, sandboxes::FakeSandboxes, String) {
    let folder = tempfile::tempdir().unwrap();
    let sandboxes = sandboxes::FakeSandboxes::new(folder.path(), sandboxes::ANSWERS);
    sandboxes.commit(
        "example-org/gadgets",
        "main",
        &[
            ("go.mod", "module example.org/gadgets\n\ngo 1.13\n"),
            ("go.sum", ""),
        ],
    );
    let host = sandboxes::host(
        folder.path(),
        sandboxes::ANSWERS,
        Some(sandboxes.sandboxes(None)),
        &[],
    )
    .await;
    sandboxes::sign_in(&host, prompting_time_core::providers::ProviderId::Claude).await;
    let bot = Bot::start_with((folder, host), None).await;
    let thread = (bot.slack_stand_in).message(
        MATT,
        "Fix the build in github.com/example-org/gadgets",
        None,
    );
    (bot, sandboxes, thread)
}

/// Waits for the environment file proposed in `thread`, and returns its post.
async fn proposal_in(slack: &StandIn, thread: &str) -> Value {
    slack
        .until("the proposed file", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread && !buttons(post).is_empty())
        })
        .await;
    let posts = slack.posts_in(thread).into_iter();
    posts
        .into_iter()
        .find(|post| !buttons(post).is_empty())
        .unwrap()
}

#[tokio::test]
async fn a_task_on_a_repo_with_no_environment_file_posts_the_proposed_one_and_starts_once_matt_approves()
 {
    let (bot, sandboxes, thread) = on_gadgets().await;
    let slack = &bot.slack_stand_in;
    let proposal = proposal_in(slack, &thread).await;
    assert_eq!(
        proposal["text"],
        "example-org/gadgets has no environment file. Prompting Time proposes this one:"
    );
    let shown = proposal["blocks"][0]["text"]["text"].as_str().unwrap();
    assert!(
        shown.contains("```\n{") && shown.contains("\"uses\": \"go\""),
        "{shown}"
    );
    let labels: Vec<Value> = (buttons(&proposal).iter())
        .map(|button| button["text"]["text"].clone())
        .collect();
    assert_eq!(labels, ["Approve", "Cancel"]);
    let waiting = "Waiting for you to approve the repo's environment file";
    // The status line changes at most every few seconds, so it can follow the proposal.
    slack
        .until("the status line waiting", |seen| {
            seen.updates.iter().any(|update| update["text"] == waiting)
        })
        .await;
    // Only Matt's tap answers it; nothing ran meanwhile.
    let path = sandboxes
        .stores()
        .environment_path("example-org/gadgets")
        .unwrap();
    slack.tap(SOMEONE_ELSE, &proposal, 0);
    slack.status().await;
    assert!(!path.exists() && sandboxes.live().is_empty());

    slack.tap(MATT, &proposal, 0);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    assert!(path.exists());
    let answered = slack.seen.borrow().updates.clone();
    let answered = answered
        .iter()
        .find(|update| update["ts"] == proposal["ts"])
        .unwrap();
    assert_eq!(
        answered["text"],
        format!("{}\nAnswered: Approve", proposal["text"].as_str().unwrap())
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn cancelling_the_proposed_environment_file_in_slack_writes_none_and_fails_the_task() {
    let (bot, sandboxes, thread) = on_gadgets().await;
    let slack = &bot.slack_stand_in;
    let proposal = proposal_in(slack, &thread).await;
    slack.tap(MATT, &proposal, 1);
    slack
        .until("the failure", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str()
                    && post["text"]
                        .as_str()
                        .unwrap()
                        .contains("proposed for the repo was cancelled")
            })
        })
        .await;
    let path = sandboxes
        .stores()
        .environment_path("example-org/gadgets")
        .unwrap();
    assert!(!path.exists() && sandboxes.live().is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn progress_edits_one_message_and_only_the_result_posts_a_new_reply() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the status line at Finished, and the answer", |seen| {
            seen.updates
                .last()
                .is_some_and(|update| update["text"] == "Finished")
                && seen
                    .posts
                    .iter()
                    .any(|post| post["text"] == "Finished:\nINVENTED-ANSWER")
        })
        .await;
    let posts = slack.posts_in(&thread);
    let texts = posts
        .iter()
        .map(|post| post["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(texts, ["Starting…", "Finished:\nINVENTED-ANSWER"]);
    let updates = slack.seen.borrow().updates.clone();
    assert!(
        updates.iter().all(|update| update["ts"] == posts[0]["ts"]),
        "{updates:?}"
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_question_posts_buttons_a_tap_answers_it_and_a_second_tap_is_ignored() {
    let bot = Bot::start(ASKS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented question", None);
    slack
        .until("the question", |seen| {
            seen.posts.iter().any(|post| !buttons(post).is_empty())
        })
        .await;
    let question = slack
        .posts_in(&thread)
        .into_iter()
        .find(|post| !buttons(post).is_empty())
        .unwrap();
    // eevee's events carry no question's header, so every question shows "Question".
    assert_eq!(question["text"], "Question: Which colour?");
    let labels = buttons(&question)
        .iter()
        .map(|button| button["text"]["text"].clone())
        .collect::<Vec<_>>();
    // eevee lets every question be answered in words too.
    assert_eq!(labels, ["BLUE", "GREEN", "Other answer…"]);

    slack.tap(MATT, &question, 0);
    slack
        .until("the result", |seen| {
            seen.posts
                .iter()
                .any(|post| post["text"] == "Finished:\nINVENTED-DONE")
        })
        .await;
    let answer = fs::read_to_string(bot.path("cli/question-response")).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    let answers = &answer["response"]["response"]["updatedInput"]["answers"];
    assert_eq!(answers, &json!({ "Which colour?": "BLUE" }));
    let answered = |seen: &Seen| {
        let edits = seen
            .updates
            .iter()
            .filter(|update| update["ts"] == question["ts"]);
        edits.cloned().collect::<Vec<_>>()
    };
    assert_eq!(
        answered(&slack.seen.borrow())[0]["text"],
        "Question: Which colour?\nAnswered: BLUE"
    );

    slack.tap(MATT, &question, 1);
    slack.status().await;
    assert_eq!(
        answered(&slack.seen.borrow()).len(),
        1,
        "the second tap changed the question"
    );
    let posts = slack.posts_in(&thread);
    let texts = posts
        .iter()
        .map(|post| post["text"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Starting…",
            "Question: Which colour?",
            "Finished:\nINVENTED-DONE"
        ]
    );
    bot.host.shutdown().await;
}

const COLOUR: &str = "{'question':'Which colour?','header':'Colour','multiSelect':False,'options':[{'label':'BLUE','description':'Blue'},{'label':'GREEN','description':'Green'}]}";
const NAME: &str = "{'question':'What name?','header':'Name','multiSelect':False}";

/// A bot whose task asks `questions`, its thread, and the question's post once it's there.
async fn asked(questions: &str) -> (Bot, String, Value) {
    let bot = Bot::start(&ASKS.replacen(COLOUR, questions, 1)).await;
    let thread = bot.slack_stand_in.message(MATT, "Invented question", None);
    bot.slack_stand_in
        .until("the question", |seen| {
            seen.posts.iter().any(|post| !buttons(post).is_empty())
        })
        .await;
    let question = (bot.slack_stand_in.posts_in(&thread).into_iter())
        .find(|post| !buttons(post).is_empty())
        .unwrap();
    (bot, thread, question)
}

/// Taps `post`'s last button, the one opening its form, as `user`, and answers the form opened,
/// if any.
async fn open_form(slack: &StandIn, user: &str, post: &Value) -> Option<Value> {
    let opened = slack.seen.borrow().views.len();
    slack.tap(user, post, buttons(post).len() - 1);
    slack.status().await;
    slack
        .seen
        .borrow()
        .views
        .get(opened)
        .map(|body| body["view"].clone())
}

/// What the stand-in recorded as the question's answers.
fn recorded_answers(bot: &Bot) -> Value {
    let answer = fs::read_to_string(bot.path("cli/question-response")).unwrap();
    let answer: Value = serde_json::from_str(&answer).unwrap();
    answer["response"]["response"]["updatedInput"]["answers"].clone()
}

async fn finished(slack: &StandIn) {
    slack
        .until("the result", |seen| {
            seen.posts
                .iter()
                .any(|post| post["text"] == "Finished:\nINVENTED-DONE")
        })
        .await;
}

#[tokio::test]
async fn a_question_answered_in_words_is_answered_in_a_form() {
    let (bot, _, question) = asked(NAME).await;
    let slack = &bot.slack_stand_in;
    assert_eq!(question["text"], "Question: What name?");
    assert_eq!(buttons(&question)[0]["text"]["text"], "Answer");
    let view = open_form(slack, MATT, &question).await.expect("a form");
    assert_eq!(view["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(view["blocks"][0]["label"]["text"], "Question: What name?");
    assert_eq!(view["blocks"][0]["element"]["type"], "plain_text_input");

    // An answer of only spaces keeps the form open, saying so, and answers nothing.
    let blank = json!({ "question-1": { "text": { "type": "plain_text_input", "value": "  " } } });
    let sent = slack.submit(MATT, &view, blank);
    slack.status().await;
    let payloads = slack.seen.borrow().ack_payloads.clone();
    assert_eq!(
        payloads,
        [(
            sent,
            json!({ "response_action": "errors", "errors": { "question-1": "Answer this question" } })
        )]
    );
    assert!(!bot.path("cli/question-response").exists());

    let named = json!({ "question-1": { "text": { "type": "plain_text_input", "value": "INVENTED-NAME" } } });
    slack.submit(MATT, &view, named);
    finished(slack).await;
    assert_eq!(
        recorded_answers(&bot),
        json!({ "What name?": "INVENTED-NAME" })
    );
    let updates = slack.seen.borrow().updates.clone();
    let answered = updates
        .iter()
        .find(|update| update["ts"] == question["ts"])
        .unwrap();
    assert_eq!(
        answered["text"],
        "Question: What name?\nAnswered: INVENTED-NAME"
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn several_questions_are_answered_together_in_one_form() {
    let (bot, _, question) = asked(&format!("{COLOUR},{NAME}")).await;
    let slack = &bot.slack_stand_in;
    assert_eq!(
        question["text"],
        "Question: Which colour?\nQuestion: What name?"
    );
    let labels: Vec<Value> = (buttons(&question).iter())
        .map(|button| button["text"]["text"].clone())
        .collect();
    assert_eq!(labels, ["Answer"]);
    let view = open_form(slack, MATT, &question).await.expect("a form");
    let blocks: Vec<(Value, Value)> = (view["blocks"].as_array().unwrap().iter())
        .map(|block| (block["block_id"].clone(), block["element"]["type"].clone()))
        .collect();
    assert_eq!(
        blocks,
        [
            (json!("question-1"), json!("static_select")),
            (json!("question-1:other"), json!("plain_text_input")),
            (json!("question-2"), json!("plain_text_input")),
        ]
    );
    let green = json!({ "type": "static_select", "selected_option": { "value": "1" } });
    let name = json!({ "text": { "type": "plain_text_input", "value": "INVENTED-NAME" } });

    // A choice and words for one question keep the form open.
    let both = json!({
        "question-1": { "choice": green },
        "question-1:other": { "text": { "type": "plain_text_input", "value": "PURPLE" } },
        "question-2": name,
    });
    let sent = slack.submit(MATT, &view, both);
    slack.status().await;
    let payloads = slack.seen.borrow().ack_payloads.clone();
    assert_eq!(payloads[0].0, sent);
    assert_eq!(
        payloads[0].1["errors"],
        json!({ "question-1:other": "Pick a choice or write your own, not both" })
    );

    let answers = json!({
        "question-1": { "choice": green },
        "question-1:other": { "text": { "type": "plain_text_input", "value": null } },
        "question-2": name,
    });
    slack.submit(MATT, &view, answers);
    finished(slack).await;
    assert_eq!(
        recorded_answers(&bot),
        json!({ "Which colour?": "GREEN", "What name?": "INVENTED-NAME" })
    );
    let updates = slack.seen.borrow().updates.clone();
    let answered = updates
        .iter()
        .find(|update| update["ts"] == question["ts"])
        .unwrap();
    assert_eq!(
        answered["text"],
        "Question: Which colour?\nQuestion: What name?\nAnswered: GREEN; INVENTED-NAME"
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_strangers_tap_opens_no_form_and_their_submitted_form_answers_nothing() {
    let (bot, _, question) = asked(NAME).await;
    let slack = &bot.slack_stand_in;
    assert!(open_form(slack, SOMEONE_ELSE, &question).await.is_none());
    let view = open_form(slack, MATT, &question).await.expect("a form");
    let named = json!({ "question-1": { "text": { "type": "plain_text_input", "value": "INVENTED-STRANGER" } } });
    slack.submit(SOMEONE_ELSE, &view, named);
    slack.status().await;
    assert!(!bot.path("cli/question-response").exists());
    assert!(
        (slack.seen.borrow().updates.iter()).all(|update| update["ts"] != question["ts"]),
        "the stranger's answer changed the question"
    );

    let named = json!({ "question-1": { "text": { "type": "plain_text_input", "value": "INVENTED-NAME" } } });
    slack.submit(MATT, &view, named);
    finished(slack).await;
    assert_eq!(
        recorded_answers(&bot),
        json!({ "What name?": "INVENTED-NAME" })
    );
    bot.host.shutdown().await;
}

/// The stand-in's turn: three steps at once, the last on a long path, then it waits for
/// `steps.release` and finishes.
const STEPS: &str = "\
assistant([{'type':'tool_use','id':'tool-1','name':'Bash','input':{'command':'cargo test'}}], mid='message-1')
tool_result('tool-1')
assistant([{'type':'tool_use','id':'tool-2','name':'Edit','input':{'file_path':'src/lib.rs','old_string':'a','new_string':'b'}}], mid='message-2')
tool_result('tool-2')
assistant([{'type':'tool_use','id':'tool-3','name':'Read','input':{'file_path':'src/&' + 'x' * 200}}], mid='message-3')
barrier('steps')
tool_result('tool-3')
assistant([{'type':'text','text':'INVENTED-ANSWER'}], mid='message-4')
result()";

#[tokio::test]
async fn working_threads_share_one_status_edit_a_second_and_each_line_ends_on_its_newest_step() {
    let bot = Bot::start(STEPS).await;
    let slack = &bot.slack_stand_in;
    let threads: Vec<String> = (1..=3)
        .map(|task| slack.message(MATT, &format!("Invented steps {task}"), None))
        .collect();
    // Each thread's newest step shows though the threads' steps came at once: the bot holds the
    // lines back, then shows each thread's newest, escaped and cut short.
    let newest = format!("Working: Read src/&amp;{}…", "x".repeat(76));
    assert_eq!(newest.chars().count(), 100);
    let all_at = |line: &str, seen: &Seen| {
        (threads.iter())
            .all(|thread| status_lines(seen, thread).last().map(String::as_str) == Some(line))
    };
    slack
        .until("each thread's newest step", |seen| all_at(&newest, seen))
        .await;
    fs::write(bot.path("cli/steps.release"), "").unwrap();
    slack
        .until("each status line at Finished", |seen| {
            all_at("Finished", seen)
        })
        .await;
    let seen = slack.seen.borrow();
    for thread in &threads {
        let lines = status_lines(&seen, thread);
        assert!(lines.windows(2).all(|pair| pair[0] != pair[1]), "{lines:?}");
    }
    // 1 s apart across the DM as the bot sends them, less what the requests' timing moves them.
    let gaps = seen.updated_at.windows(2).map(|pair| pair[1] - pair[0]);
    assert!(
        gaps.clone().all(|gap| gap >= Duration::from_millis(800)),
        "{:?}",
        gaps.collect::<Vec<_>>()
    );
    drop(seen);
    bot.host.shutdown().await;
}

/// The lines the bot edited the status line of `thread` to, in order: none before it's posted.
fn status_lines(seen: &Seen, thread: &str) -> Vec<String> {
    let status = seen.posts.iter().find(|post| post["thread_ts"] == thread);
    (seen.updates.iter())
        .filter(|update| status.is_some_and(|status| update["ts"] == status["ts"]))
        .map(|update| update["text"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn catch_up_handles_a_message_sent_while_disconnected_once() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    bot.slack.close().await;
    slack
        .until("the socket closed", |seen| seen.sockets_closed == 1)
        .await;
    let missed = slack.history_message(MATT, "Invented offline task", None);
    let thread = missed["ts"].as_str().unwrap().to_owned();

    bot.slack.reopen();
    slack
        .until("a second socket", |seen| seen.sockets_opened == 2)
        .await;
    // Slack may still send the event once a socket is open again.
    slack.deliver(&missed);
    slack.status().await;
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].title, "Invented offline task");
    let starts = slack
        .posts_in(&thread)
        .into_iter()
        .filter(|post| post["text"] == "Starting…");
    assert_eq!(starts.count(), 1);
    bot.host.shutdown().await;
}

/// A stand-in `pt-cloud` whose `replace` succeeds only once the bot's socket has closed.
const PT_CLOUD: &str = r#"#!/bin/sh
folder="$1"; shift
case "$1" in
replace)
    if [ -e "$folder/slack-closed" ]; then
        echo '{"sandbox_id": "successor-1", "url": "https://successor.test"}'
    else
        echo "pt-cloud: the old instance's Slack socket is still open" >&2
        exit 1
    fi ;;
*) exit 1 ;;
esac
"#;

#[tokio::test]
async fn the_socket_closes_before_the_instance_is_replaced() {
    let bot = Bot::start(ANSWERS).await;
    executable(&bot.path("pt-cloud"), PT_CLOUD);
    let upkeep = Upkeep {
        program: bot.path("pt-cloud").into(),
        args: vec![bot.folder.path().into()],
        forge_key: None,
        sandbox_id: "sandbox-old".to_owned(),
        image: None,
        sandbox: Vec::new(),
        replace_at: SystemTime::now(),
        every: Duration::from_secs(3600),
        turns_wait: WAIT,
        slack: Some(Arc::clone(&bot.slack)),
        data: bot.path("data"),
        restored_from: None,
    };
    let replaced = upkeep.replace(&bot.host, "example/server:2").await.unwrap();
    assert_eq!(replaced.successor.sandbox_id, "successor-1");
    bot.slack_stand_in
        .until("the socket closed", |seen| seen.sockets_closed == 1)
        .await;
    drop(replaced);
    bot.host.shutdown().await;
}

#[tokio::test]
async fn close_returns_while_a_socket_hangs_in_its_upgrade() {
    let bot = Bot::start(ANSWERS).await;
    bot.slack.close().await;
    // Accepts the connection and never answers the WebSocket upgrade.
    let hanging = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/socket", hanging.local_addr().unwrap());
    let slack = &bot.slack_stand_in;
    slack.seen.send_modify(|seen| seen.socket_url = Some(url));
    bot.slack.reopen();
    let (_held, _) = tokio::time::timeout(HUNG, hanging.accept())
        .await
        .expect("the bot never tried the socket")
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), bot.slack.close())
        .await
        .expect("close waited on the hanging socket");
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_message_dated_in_the_future_is_skipped_and_the_bot_keeps_listening() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    // Once the bot has caught up, which it does as it connects.
    slack.status().await;
    let future = json!({ "type": "message", "user": MATT, "text": "Invented task",
                         "ts": "99999999999.999999" });
    slack.deliver(&future);
    slack.status().await;
    assert!(bot.tasks().await.items.is_empty());
    let store = bot.host.handler().core().unwrap().store().clone();
    let handled = store.last_handled_slack_ts().await.unwrap().unwrap();
    assert!(handled.starts_with(&slack.seconds.to_string()), "{handled}");
    bot.host.shutdown().await;
}

/// Closes the bot's socket, has conversations.history answer with `next_cursor` and serve
/// `history`, opens it again, and waits until the bot has answered a "status"; answers how many
/// times the bot called conversations.history meanwhile.
async fn reconnect_with(
    bot: &Bot,
    next_cursor: Option<fn(usize) -> String>,
    history: &[Value],
) -> usize {
    bot.slack.close().await;
    let slack = &bot.slack_stand_in;
    let (opened, calls) = {
        let seen = slack.seen.borrow();
        (seen.sockets_opened, seen.history_calls)
    };
    slack.seen.send_modify(|seen| {
        seen.next_cursor = next_cursor;
        seen.history.extend_from_slice(history);
    });
    bot.slack.reopen();
    slack
        .until("another socket", |seen| seen.sockets_opened > opened)
        .await;
    slack.status().await;
    slack.seen.borrow().history_calls - calls
}

#[tokio::test]
async fn catch_up_skips_a_message_it_cant_read_and_handles_the_rest() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    // Once the bot has caught up, which it does as it connects.
    slack.status().await;
    let missed = slack.history_message(MATT, "Invented offline task", None);
    let unreadable = json!({ "type": "message", "user": MATT, "text": "Invented",
                             "ts": slack.next_ts(), "thread_ts": 42 });
    reconnect_with(&bot, None, &[unreadable]).await;
    let thread = missed["ts"].as_str().unwrap();
    slack
        .until("the missed task's answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    bot.host.shutdown().await;
}

#[tokio::test]
async fn catch_up_stops_at_a_repeated_cursor_and_after_a_bounded_number_of_pages() {
    let bot = Bot::start(ANSWERS).await;
    let repeated = reconnect_with(&bot, Some(|_| "invented-cursor".to_owned()), &[]).await;
    assert_eq!(repeated, 2, "the first page, then the one its cursor names");
    let endless = reconnect_with(&bot, Some(|call| format!("invented-cursor-{call}")), &[]).await;
    assert_eq!(endless, 50, "the most pages one catch-up reads");
    bot.host.shutdown().await;
}

/// What Matt sent the task `conversation_id`, as its timeline shows it.
async fn sent(bot: &Bot, conversation_id: &str) -> Vec<String> {
    let request = Request::LoadTimeline(LoadTimelineRequest {
        conversation_id: conversation_id.to_owned(),
        cursor: None,
        limit: 50,
    });
    let page: TimelinePage = bot
        .host
        .handler()
        .handle(request, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap();
    page.items
        .into_iter()
        .filter(|item| item.role == Some(MessageRole::User))
        .map(|item| item.content)
        .collect()
}

#[tokio::test]
async fn a_failed_status_post_still_starts_the_task() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    slack.seen.send_modify(|seen| seen.post_failures = 1);
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts.iter().any(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            })
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(sent(&bot, &tasks[0].id).await, ["Invented task"]);
    bot.host.shutdown().await;
}

#[tokio::test]
async fn status_with_an_exclamation_mark_lists_the_tasks_and_starts_none() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    slack.message(MATT, "Status!", None);
    slack
        .until("the status list", |seen| {
            seen.posts.iter().any(|post| post["thread_ts"].is_null())
        })
        .await;
    assert_eq!(slack.seen.borrow().posts[0]["text"], "No cloud tasks.");
    assert!(bot.tasks().await.items.is_empty());
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_task_whose_thread_cant_be_recorded_is_archived_and_matt_hears_so() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    // A store failure the code can't tell from a real one.
    let refused = std::process::Command::new("sqlite3")
        .arg(bot.path("data/prompting-time.sqlite3"))
        .arg("CREATE TRIGGER refuse BEFORE INSERT ON slack_threads BEGIN SELECT RAISE(ABORT, 'invented store failure'); END;")
        .status_locked()
        .unwrap();
    assert!(refused.success());
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the error reply", |seen| {
            seen.posts
                .iter()
                .any(|post| post["thread_ts"] == thread.as_str())
        })
        .await;
    assert_eq!(
        slack.posts_in(&thread)[0]["text"],
        "Couldn't do that: couldn't keep track of the task (SQLite operation failed), so I \
         archived it; send it again"
    );
    assert!(bot.tasks().await.items.is_empty());
    let request = Request::ListArchivedConversations(ListConversationsRequest {
        cursor: None,
        limit: 20,
    });
    let archived: ArchivedConversationPage = bot
        .host
        .handler()
        .handle(request, &|_| {})
        .await
        .unwrap()
        .try_into()
        .unwrap();
    let titles: Vec<_> = archived
        .items
        .iter()
        .map(|task| task.title.as_str())
        .collect();
    assert_eq!(titles, ["Invented task"]);
    bot.host.shutdown().await;
}

#[tokio::test]
async fn catch_up_handles_a_thread_reply_sent_while_disconnected_once() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    let answers = |count: usize| {
        let thread = thread.clone();
        move |seen: &Seen| {
            let answers = seen.posts.iter().filter(|post| {
                post["thread_ts"] == thread.as_str() && post["text"] == "Finished:\nINVENTED-ANSWER"
            });
            answers.count() == count
        }
    };
    slack.until("the answer", answers(1)).await;
    bot.slack.close().await;
    slack.history_message(MATT, "Invented follow-up", Some(&thread));
    // A top-level message after it, which catch-up reads first and mustn't skip the reply for.
    slack.history_message(MATT, "Invented second task", None);

    bot.slack.reopen();
    slack.until("the follow-up's answer", answers(2)).await;
    let tasks = bot.tasks().await.items;
    let first = tasks
        .iter()
        .find(|task| task.title == "Invented task")
        .unwrap();
    assert_eq!(
        sent(&bot, &first.id).await,
        ["Invented task", "Invented follow-up"]
    );
    // Catching up again hands it on no more.
    bot.slack.close().await;
    bot.slack.reopen();
    slack
        .until("a third socket", |seen| seen.sockets_opened == 3)
        .await;
    slack.status().await;
    assert_eq!(sent(&bot, &first.id).await.len(), 2);
    bot.host.shutdown().await;
}

#[tokio::test]
async fn a_thread_reply_also_sent_to_the_dm_reaches_the_task() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    let thread = slack.message(MATT, "Invented task", None);
    slack
        .until("the answer", |seen| {
            seen.posts
                .iter()
                .any(|post| post["text"] == "Finished:\nINVENTED-ANSWER")
        })
        .await;
    // "Also send to" the DM: Slack marks the reply a thread_broadcast.
    let mut reply = slack.history_message(MATT, "Invented broadcast reply", Some(&thread));
    reply["subtype"] = json!("thread_broadcast");
    slack.deliver(&reply);
    slack
        .until("the second answer", |seen| {
            let answers = seen
                .posts
                .iter()
                .filter(|post| post["text"] == "Finished:\nINVENTED-ANSWER");
            answers.count() == 2
        })
        .await;
    let tasks = bot.tasks().await.items;
    assert_eq!(
        sent(&bot, &tasks[0].id).await,
        ["Invented task", "Invented broadcast reply"]
    );
    bot.host.shutdown().await;
}
