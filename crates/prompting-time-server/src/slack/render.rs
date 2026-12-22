//! What the bot writes in Slack: each thread's status line, questions and approvals with buttons,
//! results, and the "status" list. Text is Slack's mrkdwn, so what an agent or Matt wrote is escaped.

use prompting_time_api::{
    ApprovalDetailSnapshot, ApprovalQuestionPreview, ApprovalResponse, ConversationSummary,
    RollupStatus, RunStatus, TimelineItem,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

use crate::logins::{Cli, Notice, Prompt};

/// The status line a new thread starts with.
pub(super) const STARTING: &str = "Starting…";
/// The longest title a task gets from Matt's first message.
const TITLE_CHARS: usize = 80;
/// The longest text Slack shows on a button.
const BUTTON_CHARS: usize = 75;

/// What a button carries: the approval or question it answers, and the answer.
#[derive(Deserialize, Serialize)]
pub(super) struct Answer {
    pub approval: String,
    pub response: ApprovalResponse,
}

/// A task's title: the first line of the message that started it.
pub(super) fn title(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("Slack task");
    shorten(line.trim(), TITLE_CHARS)
}

/// The task's state, as the app's list reads it from the rollup and the current turn.
pub(super) fn status_line(task: &ConversationSummary) -> &'static str {
    match (task.rollup_status, task.run_status) {
        (Some(RollupStatus::NeedsAttention), _) => "Waiting for you",
        (_, Some(RunStatus::Queued)) => "Queued until another task finishes",
        (Some(RollupStatus::Active), _) | (_, Some(RunStatus::Running | RunStatus::Waiting)) => {
            "Working…"
        }
        (Some(RollupStatus::Completed), _) => "Finished",
        (Some(RollupStatus::Failed), _) => "Failed",
        (Some(RollupStatus::Interrupted), _) => "Stopped",
        (None, _) => STARTING,
    }
}

/// The "status" list: each task with its state, linked to its thread when it has one.
pub(super) fn status_list(tasks: &[(ConversationSummary, Option<String>)]) -> String {
    if tasks.is_empty() {
        return "No cloud tasks.".to_owned();
    }
    tasks
        .iter()
        .map(|(task, link)| {
            let title = escape(&task.title).replace('|', "¦");
            let name = match link {
                Some(link) => format!("<{link}|{title}>"),
                None => format!("{title} (started in the app)"),
            };
            format!("• {name}: {}", status_line(task))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A question or approval as a thread reply: its text, for the notification, and its blocks.
/// An approval gets Allow and Deny; a question with choices, a button per choice.
pub(super) fn approval(
    detail: &ApprovalDetailSnapshot,
    questions: &[ApprovalQuestionPreview],
) -> (String, Value) {
    let button = |label: &str, response: ApprovalResponse| {
        let answer = Answer {
            approval: detail.id.clone(),
            response,
        };
        json!({
            "type": "button",
            "text": { "type": "plain_text", "text": shorten(label, BUTTON_CHARS) },
            "value": serde_json::to_string(&answer).expect("an answer encodes as JSON"),
        })
    };
    let (text, buttons) = match questions {
        [] => (
            format!("Allow {}?\n{}", detail.operation, detail.scope),
            vec![
                button("Allow", ApprovalResponse::Approved),
                button("Deny", ApprovalResponse::Denied),
            ],
        ),
        [question]
            if question
                .options
                .as_ref()
                .is_some_and(|options| !options.is_empty()) =>
        {
            let options = question.options.as_deref().unwrap_or_default();
            let buttons = options
                .iter()
                .map(|option| {
                    let answers = [(question.id.clone(), vec![option.label.clone()])];
                    button(&option.label, ApprovalResponse::Answers(answers.into()))
                })
                .collect();
            (question_text(question), buttons)
        }
        // Slack answers one question with choices for now; answering several, or in Matt's own
        // words, needs the answers gathered across taps or parsed from a reply. Add that once Matt
        // meets such a question away from the Mac.
        questions => {
            let mut text = questions
                .iter()
                .map(question_text)
                .collect::<Vec<_>>()
                .join("\n");
            text.push_str("\nAnswer these in Prompting Time on the Mac.");
            (text, Vec::new())
        }
    };
    let text = escape(&text);
    let mut blocks = vec![json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })];
    let buttons = buttons
        .into_iter()
        .enumerate()
        .map(|(index, mut button)| {
            button["action_id"] = json!(format!("answer-{index}"));
            button
        })
        .collect::<Vec<_>>();
    if !buttons.is_empty() {
        blocks.push(json!({ "type": "actions", "elements": buttons }));
    }
    (text, Value::Array(blocks))
}

fn question_text(question: &ApprovalQuestionPreview) -> String {
    match question.header.trim() {
        "" => question.question.clone(),
        header => format!("{header}: {}", question.question),
    }
}

/// What a question or approval reads once a button answered it: `posted`, the text the bot posted
/// it with, and the choice.
pub(super) fn answered(posted: &str, choice: &str) -> String {
    format!("{posted}\nAnswered: {}", escape(choice))
}

/// A finished task's reply: the agent's last message in the turn.
pub(super) fn finished(message: Option<&TimelineItem>) -> String {
    match message {
        Some(message) if message.truncated => format!(
            "Finished:\n{}\n(cut short; the whole answer is in Prompting Time)",
            escape(&message.content)
        ),
        Some(message) => format!("Finished:\n{}", escape(&message.content)),
        None => "Finished.".to_owned(),
    }
}

/// A failed task's reply: the turn's failure.
pub(super) fn failed(failure: Option<&TimelineItem>) -> String {
    match failure {
        Some(failure) => format!("Failed: {}", escape(&failure.content)),
        None => "Failed.".to_owned(),
    }
}

/// A request the bot couldn't carry out.
pub(super) fn error(message: &str) -> String {
    format!("Couldn't do that: {}", escape(message))
}

/// The question a message naming several repos gets in its thread.
pub(super) fn which_repo(repos: &[String]) -> String {
    format!(
        "Which repo should this task work on: {}? Reply with one.",
        or_list(repos)
    )
}

/// What the bot says to an answer that names none of the repos it asked about.
pub(super) fn still_which_repo(repos: &[String]) -> String {
    format!(
        "I still can't tell which of {} you mean, so send the task again naming one",
        or_list(repos)
    )
}

/// `repos` as `a`, `a or b`, or `a, b or c`, each in code marks.
fn or_list(repos: &[String]) -> String {
    let names: Vec<String> = repos
        .iter()
        .map(|repo| format!("`{}`", escape(repo)))
        .collect();
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// A sign-in's link, and its code, with what Matt does next.
pub(super) fn sign_in_prompt(cli: Cli, prompt: &Prompt) -> String {
    let mut text = format!("Sign in to {} at <{}>", cli.title(), escape(&prompt.link));
    if let Some(code) = &prompt.code {
        text.push_str(&format!(" with the code {}", escape(code)));
    }
    text.push_str(if cli.reads_reply() {
        ", then paste what the page shows here, in this thread."
    } else {
        ". I'll save the login once it's done."
    });
    text
}

/// What Matt pasted, as the login takes it: Slack escapes `&`, `<` and `>`, and a paste may come
/// as code.
pub(super) fn pasted(reply: &str) -> String {
    reply
        .trim()
        .trim_matches('`')
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// `unrecorded` says why the instance couldn't record when, if it couldn't.
pub(super) fn signed_in(cli: Cli, unrecorded: Option<&str>) -> String {
    let saved = format!(
        "Signed in to {}, and saved as your personal Forge secret {}.",
        cli.title(),
        cli.secret()
    );
    match unrecorded {
        Some(note) => format!("{saved} {}", escape(note)),
        None => saved,
    }
}

pub(super) fn sign_in_failed(cli: Cli, error: &str) -> String {
    format!("Couldn't sign in to {}: {}", cli.title(), escape(error))
}

pub(super) fn sign_in_timed_out(cli: Cli, limit: Duration) -> String {
    format!(
        "The sign-in to {} stopped after {} minutes without finishing. Send \"sign in to {}\" to start again.",
        cli.title(),
        limit.as_secs().div_ceil(60),
        cli.name()
    )
}

pub(super) fn sign_in_restarting(cli: Cli) -> String {
    format!(
        "The sign-in to {} stopped, since Prompting Time's cloud instance is restarting. Send \"sign in to {}\" again in a few minutes.",
        cli.title(),
        cli.name()
    )
}

/// The daily check's DM about a login.
pub(super) fn login_notice(notice: &Notice) -> String {
    match notice {
        Notice::Ending { cli, days } => format!(
            "{}'s login ends in {days} day{}. Send \"sign in to {}\" to renew it.",
            cli.title(),
            if *days == 1 { "" } else { "s" },
            cli.name()
        ),
        Notice::Ended { cli } => format!(
            "{}'s login has ended, so cloud tasks can't start {} turns. Send \"sign in to {}\" to sign in again.",
            cli.title(),
            cli.title(),
            cli.name()
        ),
    }
}

/// `text` cut to `chars` characters, the last an ellipsis.
fn shorten(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let mut short = text.chars().take(chars - 1).collect::<String>();
    short.push('…');
    short
}

/// `text` with the characters mrkdwn reads as markup escaped.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_the_first_line_cut_to_length_and_text_is_escaped() {
        assert_eq!(title("\n  fix CI  \nmore"), "fix CI");
        let long = "é".repeat(100);
        let short = title(&long);
        assert_eq!(short.chars().count(), TITLE_CHARS);
        assert!(short.ends_with('…'));
        assert_eq!(escape("a < b && c > d"), "a &lt; b &amp;&amp; c &gt; d");
    }
}
