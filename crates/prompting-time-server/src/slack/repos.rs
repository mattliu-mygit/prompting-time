//! The repo a top-level DM names in plain words, which its task starts on: `owner/name`, perhaps
//! as `github.com/owner/name`, and a branch as `owner/name@branch` or "branch <name>" anywhere in
//! the message. A plain `owner/name` counts only when the instance has an environment file for it,
//! as `src/app` could be a path; one written with `github.com/` or `@branch` always counts, so a
//! repo without a file is refused saying where its file goes.

/// What a message names.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Named {
    /// No repo: the task starts without one.
    Nothing,
    /// One repo, `owner/name`, and its branch when the message names one.
    One {
        repository: String,
        branch: Option<String>,
    },
    /// More than one, which the bot asks about once.
    Several(Vec<String>),
}

/// The repo `text` names, of those `known`, the repos with an environment file, or written so
/// they can only be repos.
pub(super) fn named(text: &str, known: &[String]) -> Named {
    let words: Vec<&str> = text.split_whitespace().map(bare).collect();
    let mut found: Vec<(String, Option<String>)> = Vec::new();
    for word in &words {
        let (written, linked) = match word
            .strip_prefix("https://")
            .unwrap_or(word)
            .strip_prefix("github.com/")
        {
            Some(rest) => (rest.trim_end_matches(".git"), true),
            None => (*word, false),
        };
        let (repository, branch) = match written.split_once('@') {
            Some((repository, branch)) if !branch.is_empty() => {
                (repository, Some(branch.to_owned()))
            }
            _ => (written, None),
        };
        let known = known
            .iter()
            .find(|name| name.eq_ignore_ascii_case(repository));
        if !(repo_shaped(repository) && (known.is_some() || linked || branch.is_some())) {
            continue;
        }
        let repository = known.cloned().unwrap_or_else(|| repository.to_owned());
        match found.iter_mut().find(|(name, _)| *name == repository) {
            Some(seen) => seen.1 = seen.1.take().or(branch),
            None => found.push((repository, branch)),
        }
    }
    match found.len() {
        0 => Named::Nothing,
        1 => {
            let (repository, branch) = found.remove(0);
            let phrase = words
                .windows(2)
                .find(|pair| pair[0].eq_ignore_ascii_case("branch"))
                .map(|pair| pair[1].to_owned());
            Named::One {
                repository,
                branch: branch.or(phrase),
            }
        }
        _ => Named::Several(found.into_iter().map(|(name, _)| name).collect()),
    }
}

/// `word` without the punctuation and Slack's link marks around it: `<https://x|x>` is its text.
fn bare(word: &str) -> &str {
    let word = word.trim_matches(|c: char| "<>()[]\"'`*_,;:!?".contains(c));
    let word = word.rsplit('|').next().unwrap_or(word);
    word.trim_end_matches('.').trim_end_matches('/')
}

/// Whether `name` is `owner/name` as GitHub allows them.
fn repo_shaped(name: &str) -> bool {
    let Some((owner, repo)) = name.split_once('/') else {
        return false;
    };
    let part = |text: &str, extra: &str| {
        !text.is_empty()
            && !text.starts_with(['.', '-'])
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
    };
    part(owner, "-") && part(repo, "-_.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Vec<String> {
        ["example-org/widgets", "example-org/gadgets"]
            .map(str::to_owned)
            .to_vec()
    }

    fn one(repository: &str, branch: Option<&str>) -> Named {
        Named::One {
            repository: repository.to_owned(),
            branch: branch.map(str::to_owned),
        }
    }

    #[test]
    fn a_message_names_a_known_repo_and_its_branch_in_plain_words() {
        let cases = [
            (
                "fix the flaky test in example-org/widgets",
                one("example-org/widgets", None),
            ),
            (
                "In Example-Org/Widgets, on branch fix-login: tidy src/app.ts",
                one("example-org/widgets", Some("fix-login")),
            ),
            (
                "example-org/widgets@release/2.x bump it",
                one("example-org/widgets", Some("release/2.x")),
            ),
            (
                "look at <https://github.com/example-org/new-thing|github.com/example-org/new-thing>",
                one("example-org/new-thing", None),
            ),
            ("why does src/app crash?", Named::Nothing),
            ("what's 2/3 of 9?", Named::Nothing),
            (
                "compare example-org/widgets and example-org/gadgets",
                Named::Several(known()),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(named(text, &known()), expected, "{text}");
        }
    }

    #[test]
    fn an_answer_picks_one_of_the_repos_asked_about() {
        let asked = known();
        assert_eq!(
            named("gadgets? no: example-org/gadgets", &asked),
            one("example-org/gadgets", None)
        );
        assert_eq!(named("the first one", &asked), Named::Nothing);
    }
}
