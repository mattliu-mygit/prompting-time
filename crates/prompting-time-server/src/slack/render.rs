//! What the bot writes in Slack: each thread's status line, questions and approvals with buttons,
//! results, and the "status" list. Text is Slack's mrkdwn, so what an agent or Matt wrote is escaped.

use prompting_time_api::{
    ApprovalDetailSnapshot, ApprovalQuestionPreview, ApprovalResponse, ConversationSummary,
    RollupStatus, RunStatus, TimelineItem,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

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
