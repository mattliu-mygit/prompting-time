//! The Slack bot against a stand-in Slack on 127.0.0.1: the Web API methods it calls and a Socket
//! Mode socket the test sends envelopes on. Nothing reaches Slack, and the agent is a stand-in
//! `claude`. Every ID and token here is invented.

mod support;

use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use prompting_time_server::upkeep::Upkeep;
use serde_json::{Value, json};

use support::*;

/// The stand-in's turn: it answers INVENTED-ANSWER.
const ANSWERS: &str = "assistant([{'type':'text','text':'INVENTED-ANSWER'}])\nresult()";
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
    assert_eq!(question["text"], "Colour: Which colour?");
    let labels = buttons(&question)
        .iter()
        .map(|button| button["text"]["text"].clone())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["BLUE", "GREEN"]);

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
        "Colour: Which colour?\nAnswered: BLUE"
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
            "Colour: Which colour?",
            "Finished:\nINVENTED-DONE"
        ]
    );
    bot.host.shutdown().await;
}

#[tokio::test]
async fn catch_up_handles_a_message_sent_while_disconnected_once() {
    let bot = Bot::start(ANSWERS).await;
    let slack = &bot.slack_stand_in;
    bot.slack.close().await;
    assert_eq!(slack.seen.borrow().sockets_closed, 1);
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
        slack: Some(Arc::clone(&bot.slack)),
    };
    let replaced = upkeep.replace(&bot.host, "example/server:2").await.unwrap();
    assert_eq!(replaced.successor.sandbox_id, "successor-1");
    assert_eq!(bot.slack_stand_in.seen.borrow().sockets_closed, 1);
    drop(replaced);
    bot.host.shutdown().await;
}
