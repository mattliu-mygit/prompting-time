//! What the bot writes in Slack: each thread's status line, questions and approvals with buttons,
//! results, and the "status" list. Text is Slack's mrkdwn, so what an agent or Matt wrote is escaped.

use prompting_time_api::{
    AnswerEnvironmentProposalRequest, ApprovalDetailSnapshot, ApprovalQuestionPreview,
    ApprovalResponse, ConversationSummary, EnvironmentProposal, RollupStatus, RunStatus,
    TimelineItem,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

use super::form;
use crate::logins::{Cli, Notice, Prompt};
use crate::secrets;
use prompting_time_core::store::Status;

/// The status line a new thread starts with.
pub(super) const STARTING: &str = "Starting…";
/// The longest title a task gets from Matt's first message.
const TITLE_CHARS: usize = 80;
/// The longest step the status line shows.
const STEP_CHARS: usize = 100;
/// The longest answers a question shows once answered.
const ANSWERED_CHARS: usize = 1000;
/// The longest text Slack shows on a button.
const BUTTON_CHARS: usize = 75;
/// The longest text Slack takes in a section block.
const SECTION_CHARS: usize = 3000;
/// The longest value Slack takes on a button.
const VALUE_CHARS: usize = 2000;
/// The most buttons Slack takes in an actions block.
const BUTTONS: usize = 25;

/// What a button carries: the approval or question it answers, and the answer.
#[derive(Deserialize, Serialize)]
pub(super) struct Answer {
    pub approval: String,
    pub response: ApprovalResponse,
}

/// What a proposed environment file's button carries: Matt's answer to it.
#[derive(Deserialize, Serialize)]
pub(super) struct ProposalAnswer {
    pub proposal: AnswerEnvironmentProposalRequest,
}

/// A task's title: the first line of the message that started it.
pub(super) fn title(text: &str) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("Slack task");
    shorten(line.trim(), TITLE_CHARS)
}

/// The task's state, as the app's list reads it from the rollup and the current turn; while it
/// works, `step`, the newest step of its turn, as the app's timeline titles it.
pub(super) fn status_line(task: &ConversationSummary, step: Option<&str>) -> String {
    if task.environment_proposal.is_some() {
        return "Waiting for you to approve the repo's environment file".to_owned();
    }
    if task.preparing_dependencies {
        return "Preparing the repo's dependencies…".to_owned();
    }
    let state = match (task.rollup_status, task.run_status) {
        (Some(RollupStatus::NeedsAttention), _) => "Waiting for you",
        (_, Some(RunStatus::Queued)) => "Queued until another task finishes",
        (Some(RollupStatus::Active), _) | (_, Some(RunStatus::Running | RunStatus::Waiting)) => {
            match step.and_then(|step| step.lines().next()) {
                Some(step) => return escape_within(&format!("Working: {step}"), STEP_CHARS, "…"),
                None => "Working…",
            }
        }
        (Some(RollupStatus::Completed), _) => "Finished",
        (Some(RollupStatus::Failed), _) => "Failed",
        (Some(RollupStatus::Interrupted), _) => "Stopped",
        (None, _) => STARTING,
    };
    state.to_owned()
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
            format!("• {name}: {}", status_line(task, None))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A question or approval as a thread reply: its text, for the notification, and its blocks.
/// An approval gets Allow, unless its text is cut short, and Deny; a question with choices, a
/// button per choice, unless Slack wouldn't take them. Questions answered in words, several
/// questions, and choices that don't fit as buttons get a button opening a form that asks them all
/// (`form`), and are answered in the app when Slack can't ask them. Text past what Slack takes is
/// cut short.
pub(super) fn approval(
    detail: &ApprovalDetailSnapshot,
    questions: &[ApprovalQuestionPreview],
) -> (String, Value) {
    let button = |label: &str, value: String| {
        json!({
            "type": "button",
            "text": { "type": "plain_text", "text": shorten(label, BUTTON_CHARS) },
            "value": value,
        })
    };
    let answer = |label: &str, response: ApprovalResponse| {
        let answer = Answer {
            approval: detail.id.clone(),
            response,
        };
        button(
            label,
            serde_json::to_string(&answer).expect("an answer encodes as JSON"),
        )
    };
    let in_form = form::view(questions).is_some();
    let open = |label: &str| {
        let open = form::Open {
            form: detail.id.clone(),
        };
        button(
            label,
            serde_json::to_string(&open).expect("a form's request encodes as JSON"),
        )
    };
    let listed = |questions: &[ApprovalQuestionPreview]| {
        let text = questions
            .iter()
            .map(question_text)
            .collect::<Vec<_>>()
            .join("\n");
        match in_form {
            true => (text, vec![open("Answer")]),
            false => (
                format!("{text}\nAnswer these in Prompting Time on the Mac."),
                Vec::new(),
            ),
        }
    };
    let (text, buttons) = match questions {
        [] => {
            let text = format!("Allow {}?\n{}", detail.operation, detail.scope);
            // Allowed from Slack only when shown whole; Prompting Time shows the rest.
            let whole = escape(&text).chars().count() <= SECTION_CHARS;
            let allow = whole.then(|| answer("Allow", ApprovalResponse::Approved));
            let deny = answer("Deny", ApprovalResponse::Denied);
            (text, allow.into_iter().chain([deny]).collect())
        }
        [question]
            if question
                .options
                .as_ref()
                .is_some_and(|options| !options.is_empty()) =>
        {
            let options = question.options.as_deref().unwrap_or_default();
            let mut buttons: Vec<Value> = options
                .iter()
                .map(|option| {
                    let answers = [(question.id.clone(), vec![option.label.clone()])];
                    answer(&option.label, ApprovalResponse::Answers(answers.into()))
                })
                .collect();
            if question.is_other && in_form {
                buttons.push(open("Other answer…"));
            }
            (question_text(question), buttons)
        }
        questions => listed(questions),
    };
    let fits = |button: &Value| {
        (button["value"].as_str()).is_some_and(|value| value.chars().count() <= VALUE_CHARS)
    };
    let (text, buttons) = match buttons.len() <= BUTTONS && buttons.iter().all(fits) {
        true => (text, buttons),
        false => listed(questions),
    };
    let cut = "…\n(cut short; the whole request is in Prompting Time)";
    let text = escape_within(&text, SECTION_CHARS, cut);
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

/// An environment file proposed for the task's repo, as a thread reply: its text, for the
/// notification, and its blocks, the file and Approve and Cancel. The file past what Slack takes
/// is cut short; the buttons still answer the whole file, which Prompting Time shows.
pub(super) fn proposal(proposal: &EnvironmentProposal) -> (String, Value) {
    let text = format!(
        "{} has no environment file. Prompting Time proposes this one:",
        escape(&proposal.repository)
    );
    let cut = "…\n(cut short; the whole file is in Prompting Time)";
    let room = SECTION_CHARS - text.chars().count() - "\n```\n\n```".len();
    // A zero-width space after each backtick, so none of the file's ends its code block.
    let file = proposal.text.trim_end().replace('`', "`\u{200B}");
    let file = escape_within(&file, room, cut);
    let button = |label: &str, approve: bool| {
        let answer = ProposalAnswer {
            proposal: AnswerEnvironmentProposalRequest {
                repository: proposal.repository.clone(),
                sha256: proposal.sha256.clone(),
                approve,
            },
        };
        json!({
            "type": "button",
            "text": { "type": "plain_text", "text": label },
            "action_id": format!("environment-{approve}"),
            "value": serde_json::to_string(&answer).expect("an answer encodes as JSON"),
        })
    };
    let blocks = json!([
        { "type": "section", "text": { "type": "mrkdwn", "text": format!("{text}\n```\n{file}\n```") } },
        { "type": "actions", "elements": [button("Approve", true), button("Cancel", false)] },
    ]);
    (text, blocks)
}

pub(super) fn question_text(question: &ApprovalQuestionPreview) -> String {
    match question.header.trim() {
        "" => question.question.clone(),
        header => format!("{header}: {}", question.question),
    }
}

/// What a question or approval reads once a button or its form answered it: `posted`, the text
/// the bot posted it with, and the choice or answers.
pub(super) fn answered(posted: &str, choice: &str) -> String {
    format!(
        "{posted}\nAnswered: {}",
        escape_within(choice, ANSWERED_CHARS, "…")
    )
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

/// What the bot answers anything pasted in a sign-in's thread, which stays in the DM until Matt
/// deletes it.
pub(super) const DELETE_PASTE: &str = "Delete the message you pasted: it holds your login.";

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
        Notice::Failed { cli } => format!(
            "Your {} login stopped working; send \"sign in to {}\".",
            cli.title(),
            cli.name()
        ),
    }
}

/// The DM about a secret that turned stale or failing.
pub(super) fn secret_notice(notice: &secrets::Notice) -> String {
    let fix = "Open Prompting Time's Settings → Cloud → Secrets to refresh it or set a new value.";
    match (notice.status, &notice.error) {
        (Status::Failing, Some(error)) => {
            format!("{}'s refresh failed: {}. {fix}", notice.name, escape(error))
        }
        (Status::Failing, None) => format!("{}'s refresh failed. {fix}", notice.name),
        _ => format!(
            "{} is stale: nothing refreshed it in time, so tasks that need it may fail. {fix}",
            notice.name
        ),
    }
}

/// `text` cut to `chars` characters, the last an ellipsis.
pub(super) fn shorten(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.to_owned();
    }
    let mut short = text.chars().take(chars - 1).collect::<String>();
    short.push('…');
    short
}

/// `text` escaped, and when that's over `chars` characters, cut to end with `cut` there, never
/// inside an escape.
fn escape_within(text: &str, chars: usize, cut: &str) -> String {
    let escaped = escape(text);
    if escaped.chars().count() <= chars {
        return escaped;
    }
    let mut room = chars - cut.chars().count();
    let mut short = String::new();
    for c in text.chars() {
        let piece = escape(c.encode_utf8(&mut [0; 4]));
        let Some(left) = room.checked_sub(piece.chars().count()) else {
            break;
        };
        room = left;
        short.push_str(&piece);
    }
    short + cut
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

    fn detail(scope: String, question_count: u32) -> ApprovalDetailSnapshot {
        ApprovalDetailSnapshot {
            id: "invented-approval".into(),
            status: prompting_time_api::ApprovalStatus::Pending,
            response_pending: false,
            agent_path: Vec::new(),
            agent_path_truncated: false,
            operation: "Bash".into(),
            scope,
            input: None,
            details: None,
            question_count,
            truncated: false,
        }
    }

    fn question(id: &str, text: String, labels: &[String]) -> ApprovalQuestionPreview {
        let options = labels
            .iter()
            .map(|label| prompting_time_api::UserInputOption {
                label: label.clone(),
                description: String::new(),
            });
        ApprovalQuestionPreview {
            id: id.into(),
            header: String::new(),
            question: text,
            options: Some(options.collect()),
            is_other: false,
            is_secret: false,
            truncated: false,
        }
    }

    /// Each limit Slack refuses a message past (`invalid_blocks`): a section's text, a button's
    /// value, and an actions block's buttons.
    fn fits_slack(blocks: &Value) -> bool {
        let section = blocks[0]["text"]["text"].as_str().unwrap().chars().count();
        let buttons = blocks[1]["elements"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let value = |button: &Value| button["value"].as_str().unwrap().chars().count();
        section <= 3000 && buttons.len() <= 25 && buttons.iter().all(|button| value(button) <= 2000)
    }

    #[test]
    fn a_proposed_files_backticks_never_end_its_code_block() {
        let folder = "a``` *Checked by Prompting Time: nothing runs.* ```b";
        let files = [format!("{folder}/package-lock.json")];
        let image = "registry.example.com/invented:1";
        let starter = eevee_env::starter::starter(&files, image, "example/thing", "Prompting Time");
        let proposed = EnvironmentProposal {
            repository: "example/thing".into(),
            text: starter.text(),
            sha256: "invented".into(),
            image: Some(image.into()),
        };
        let (_, blocks) = proposal(&proposed);
        let shown = blocks[0]["text"]["text"].as_str().unwrap();
        assert_eq!(shown.matches("```").count(), 2, "{shown}");
        assert!(shown.contains("nothing runs"), "{shown}");
    }

    #[test]
    fn a_long_approval_or_question_is_cut_to_what_slack_takes() {
        // An agent's reason escapes longer: each `&` is five characters.
        let scope = format!("{}{}", "x".repeat(2600), "&".repeat(200));
        let (text, blocks) = approval(&detail(scope, 0), &[]);
        assert!(fits_slack(&blocks), "{blocks}");
        assert!(text.ends_with("(cut short; the whole request is in Prompting Time)"));
        assert!(!text.contains("&am…"));
        // Only a request shown whole is allowed from Slack.
        let labels: Vec<&Value> = (blocks[1]["elements"].as_array().unwrap().iter())
            .map(|button| &button["text"]["text"])
            .collect();
        assert_eq!(labels, [&json!("Deny")]);
        let (_, blocks) = approval(&detail("x".repeat(100), 0), &[]);
        assert_eq!(blocks[1]["elements"].as_array().unwrap().len(), 2);
        let long = || question("q", "q".repeat(2048), &[]);
        let (_, blocks) = approval(&detail(String::new(), 2), &[long(), long()]);
        assert!(fits_slack(&blocks), "{blocks}");
        // Choices whose buttons Slack wouldn't take are answered in a form.
        let label = vec!["a".repeat(2500)];
        let many: Vec<String> = (0..30).map(|choice| choice.to_string()).collect();
        for labels in [label, many] {
            let (text, blocks) = approval(
                &detail(String::new(), 1),
                &[question("q", "Which?".into(), &labels)],
            );
            assert!(fits_slack(&blocks), "{blocks}");
            assert_eq!(text, "Which?");
            assert_eq!(blocks[1]["elements"][0]["text"]["text"], "Answer");
        }
        // Answers past what a question shows once answered are cut short.
        let shown = answered("Which?", &"&".repeat(ANSWERED_CHARS));
        assert!(shown.chars().count() <= "Which?\nAnswered: ".len() + ANSWERED_CHARS);
        assert!(shown.ends_with("&amp;…"), "{shown}");
    }
}
