//! The form a question's Answer button opens, a Slack modal with an input per question: a choice
//! list for a question with choices, and a text box for one Matt may answer in his own words. Slack
//! submits it over the socket, which checks it before acknowledging, so Slack shows a missing or
//! doubled answer in the form (`errors`); the bot then reads it into the request's answers.
//!
//! A modal rather than a reply in the thread: one form answers several questions at once, each
//! answer arrives with its question rather than parsed out of a message, and nothing typed in it
//! stays in the DM. Slack needs no scope for it, only interactivity, which the buttons already use.

use std::collections::BTreeMap;

use prompting_time_api::ApprovalQuestionPreview;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::render::{question_text, shorten};

/// The form's callback_id, which says a submission is this form's.
const CALLBACK: &str = "answers";
/// What the block_id of a question's own-words box beside its choices ends with.
const OTHER: &str = ":other";
/// The most blocks Slack takes in a modal.
const BLOCKS: usize = 100;
/// The most options Slack takes in a select menu.
const OPTIONS: usize = 100;
/// The longest text Slack shows on an option.
const OPTION_CHARS: usize = 75;
/// The longest label Slack takes on an input.
const LABEL_CHARS: usize = 2000;
/// The longest text Slack's text box takes.
const ANSWER_CHARS: usize = 3000;

/// What the Answer button carries: the request whose questions the form asks.
#[derive(Deserialize, Serialize)]
pub(super) struct Open {
    pub form: String,
}

/// What the opened form carries: the request, and the message whose button opened it.
#[derive(Deserialize, Serialize)]
pub(super) struct Opened {
    pub approval: String,
    pub message_ts: String,
}

/// What Matt gave for a question: a choice, by its place, or his own words.
enum Given {
    Choice(usize),
    Text(String),
}

/// The form asking `questions`, or None when Slack can't ask them all: one is cut short; or
/// secret, since Slack's text box shows what's typed; or has nothing to answer with; or they need
/// more than a modal takes.
pub(super) fn view(questions: &[ApprovalQuestionPreview]) -> Option<Value> {
    let mut blocks = Vec::new();
    for question in questions {
        let choices = question.options.as_deref().unwrap_or_default();
        let own_words = question.options.is_none() || question.is_other;
        if question.truncated || question.is_secret || choices.len() > OPTIONS {
            return None;
        }
        let label = shorten(&question_text(question), LABEL_CHARS);
        let text_box = json!({
            "type": "plain_text_input", "action_id": "text", "multiline": true,
            "max_length": ANSWER_CHARS,
        });
        if choices.is_empty() {
            if !own_words {
                return None;
            }
            blocks.push(input(&question.id, &label, false, text_box));
            continue;
        }
        let options = choices.iter().enumerate().map(|(index, option)| {
            json!({ "text": plain(&shorten(&option.label, OPTION_CHARS)), "value": index.to_string() })
        });
        let menu = json!({
            "type": "static_select", "action_id": "choice", "options": options.collect::<Vec<_>>(),
        });
        blocks.push(input(&question.id, &label, own_words, menu));
        if own_words {
            let block = format!("{}{OTHER}", question.id);
            blocks.push(input(&block, "Or in your own words", true, text_box));
        }
    }
    (!blocks.is_empty() && blocks.len() <= BLOCKS).then(|| {
        json!({
            "type": "modal", "callback_id": CALLBACK, "title": plain("Answer"),
            "submit": plain("Send"), "close": plain("Cancel"), "blocks": blocks,
        })
    })
}

/// What the socket acknowledges a submission of the form with when a question has no answer, or
/// both a choice and words: the errors Slack shows in the form, which stays open. None otherwise.
pub(super) fn errors(payload: &Value) -> Option<Value> {
    if !is_submission(payload) {
        return None;
    }
    let errors = given(&payload["view"]).err()?;
    Some(json!({ "response_action": "errors", "errors": errors }))
}

/// Whether `payload` submits this form.
pub(super) fn is_submission(payload: &Value) -> bool {
    payload["type"] == "view_submission" && payload["view"]["callback_id"] == CALLBACK
}

/// The submitted form `view`'s answers to `questions`, by question, as the request takes them.
pub(super) fn answers(
    view: &Value,
    questions: &[ApprovalQuestionPreview],
) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut given = given(view).map_err(|_| "the form came back incomplete".to_owned())?;
    let answer = |question: &ApprovalQuestionPreview, given: Option<Given>| match given? {
        Given::Choice(index) => Some(question.options.as_ref()?.get(index)?.label.clone()),
        Given::Text(text) => (question.options.is_none() || question.is_other).then_some(text),
    };
    questions
        .iter()
        .map(|question| {
            let answer = answer(question, given.remove(&question.id))
                .ok_or_else(|| format!("the form has no answer to “{}”", question.question))?;
            Ok((question.id.clone(), vec![answer]))
        })
        .collect()
}

/// What the form `view` gave, by question; or, by block, what Slack is to show as missing or
/// doubled.
fn given(view: &Value) -> Result<BTreeMap<String, Given>, Map<String, Value>> {
    let mut found = BTreeMap::<String, (Option<usize>, Option<String>)>::new();
    for (block, inputs) in view["state"]["values"].as_object().into_iter().flatten() {
        let entry = found
            .entry(block.strip_suffix(OTHER).unwrap_or(block).to_owned())
            .or_default();
        if let Some(choice) = inputs["choice"]["selected_option"]["value"].as_str() {
            entry.0 = choice.parse().ok();
        }
        if let Some(text) = inputs["text"]["value"].as_str()
            && !text.trim().is_empty()
        {
            entry.1 = Some(text.to_owned());
        }
    }
    let mut errors = Map::new();
    let mut given = BTreeMap::new();
    for (question, found) in found {
        let (block, error) = match found {
            (Some(choice), None) => {
                given.insert(question, Given::Choice(choice));
                continue;
            }
            (None, Some(text)) => {
                given.insert(question, Given::Text(text));
                continue;
            }
            (Some(_), Some(_)) => (
                format!("{question}{OTHER}"),
                "Pick a choice or write your own, not both",
            ),
            (None, None) => (question, "Answer this question"),
        };
        errors.insert(block, json!(error));
    }
    if errors.is_empty() {
        Ok(given)
    } else {
        Err(errors)
    }
}

fn input(block: &str, label: &str, optional: bool, element: Value) -> Value {
    json!({
        "type": "input", "block_id": block, "label": plain(label), "optional": optional,
        "element": element,
    })
}

fn plain(text: &str) -> Value {
    json!({ "type": "plain_text", "text": text })
}

#[cfg(test)]
mod tests {
    use super::*;
    use prompting_time_api::UserInputOption;

    fn question(id: &str, text: String, labels: Option<&[String]>) -> ApprovalQuestionPreview {
        let option = |label: &String| UserInputOption {
            label: label.clone(),
            description: String::new(),
        };
        ApprovalQuestionPreview {
            id: id.into(),
            header: String::new(),
            question: text,
            options: labels.map(|labels| labels.iter().map(option).collect()),
            is_other: false,
            is_secret: false,
            truncated: false,
        }
    }

    fn submitted(values: Value) -> Value {
        json!({ "type": "view_submission", "view": { "callback_id": CALLBACK, "state": { "values": values } } })
    }

    #[test]
    fn long_text_is_cut_to_what_a_modal_takes_and_a_choice_answers_with_its_whole_label() {
        let label = "b".repeat(500);
        let questions = [question(
            "question-1",
            "q".repeat(2048),
            Some(std::slice::from_ref(&label)),
        )];
        let view = view(&questions).unwrap();
        let block = &view["blocks"][0];
        assert_eq!(
            block["label"]["text"].as_str().unwrap().chars().count(),
            LABEL_CHARS
        );
        let option = &block["element"]["options"][0];
        assert_eq!(
            option["text"]["text"].as_str().unwrap().chars().count(),
            OPTION_CHARS
        );
        let values = json!({ "question-1": { "choice": { "selected_option": { "value": "0" } } } });
        let answers = answers(&submitted(values)["view"], &questions).unwrap();
        assert_eq!(answers["question-1"], [label]);
    }

    #[test]
    fn slack_asks_in_the_app_what_a_form_cant_ask() {
        let words = || question("question-1", "Why?".into(), None);
        assert!(view(&[words()]).is_some());
        let secret = ApprovalQuestionPreview {
            is_secret: true,
            ..words()
        };
        let cut = ApprovalQuestionPreview {
            truncated: true,
            ..words()
        };
        let nothing = question("question-1", "Which?".into(), Some(&[]));
        let many: Vec<String> = (0..=OPTIONS).map(|choice| choice.to_string()).collect();
        let too_many = question("question-1", "Which?".into(), Some(&many));
        for questions in [
            vec![secret],
            vec![cut],
            vec![nothing],
            vec![too_many],
            vec![],
        ] {
            assert!(view(&questions).is_none());
        }
        let blocks: Vec<_> = (0..=BLOCKS).map(|_| words()).collect();
        assert!(view(&blocks).is_none());
    }

    #[test]
    fn a_form_missing_an_answer_or_with_two_for_one_question_stays_open() {
        let both = json!({
            "question-1": { "choice": { "selected_option": { "value": "0" } } },
            "question-1:other": { "text": { "value": "mine" } },
            "question-2": { "text": { "value": " " } },
        });
        assert_eq!(
            errors(&submitted(both)).unwrap()["errors"],
            json!({
                "question-1:other": "Pick a choice or write your own, not both",
                "question-2": "Answer this question",
            })
        );
        let words = json!({ "question-1": { "text": { "value": "mine" } } });
        assert!(errors(&submitted(words.clone())).is_none());
        // Words for a question that takes only a choice don't answer it.
        let choice_only = [question("question-1", "Which?".into(), Some(&["a".into()]))];
        assert!(answers(&submitted(words)["view"], &choice_only).is_err());
    }
}
