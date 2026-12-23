//! The repo a top-level DM names in plain words, which its task starts on: `owner/name`, perhaps
//! as `github.com/owner/name` or a link to a page in it, and a branch as `owner/name@branch` or
//! "branch <name>" anywhere in the message. A plain `owner/name` counts only when the instance has
//! an environment file for it, as `src/app` could be a path; one written with `github.com/` or
//! `@branch` always counts, so a repo without a file is refused saying where its file goes.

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
    // A Slack link `<target|text>` splits at `|`, so its text's spaces don't hide its target.
    let words: Vec<&str> = (text.split(|c: char| c.is_whitespace() || c == '|'))
        .filter(|word| !word.is_empty())
        .map(bare)
        .collect();
    let mut found: Vec<(String, Option<String>)> = Vec::new();
    for word in &words {
        let address = ["https://", "http://", "www."]
            .iter()
            .fold(*word, |address, prefix| {
                address.strip_prefix(prefix).unwrap_or(address)
            });
        let (written, linked) = match address.strip_prefix("github.com/") {
            Some(rest) => (rest, true),
            None => (*word, false),
        };
        // `@` names a branch right after `owner/name`, not in a link's path or query.
        let at = written.split_once('@').filter(|(repository, _)| {
            repository.matches('/').count() == 1 && !repository.contains(['?', '#'])
        });
        let (repository, branch) = match at {
            Some((repository, branch)) => {
                (repository, (!branch.is_empty()).then(|| branch.to_owned()))
            }
            None => (written, None),
        };
        // A link to a page in a repo, such as `github.com/owner/name/pull/12`, names the repo.
        let repository = match linked {
            true => {
                let path = repository.split(['?', '#']).next().unwrap_or_default();
                let end = path
                    .match_indices('/')
                    .nth(1)
                    .map_or(path.len(), |(end, _)| end);
                &path[..end]
            }
            false => repository,
        };
        let repository = repository.trim_end_matches(".git");
        let known = known
            .iter()
            .find(|name| name.eq_ignore_ascii_case(repository));
        if !(repo_shaped(repository) && (known.is_some() || linked || branch.is_some())) {
            continue;
        }
        let repository = known.cloned().unwrap_or_else(|| repository.to_owned());
        match found
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case(&repository))
        {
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

/// `word` without the punctuation and Slack's link marks around it.
fn bare(word: &str) -> &str {
    let word = word.trim_matches(|c: char| "<>()[]\"'`*_,;:!?".contains(c));
    word.trim_end_matches('.').trim_end_matches('/')
}

/// The first part of GitHub's own pages' paths, which GitHub names no owner.
const GITHUB_PAGES: &[&str] = &[
    "about",
    "apps",
    "codespaces",
    "collections",
    "enterprise",
    "enterprises",
    "events",
    "explore",
    "features",
    "issues",
    "login",
    "logout",
    "marketplace",
    "new",
    "notifications",
    "orgs",
    "organizations",
    "pricing",
    "pulls",
    "search",
    "security",
    "settings",
    "site",
    "sponsors",
    "topics",
    "trending",
    "users",
];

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
    let page = GITHUB_PAGES
        .iter()
        .any(|page| owner.eq_ignore_ascii_case(page));
    !page && part(owner, "-") && part(repo, "-_.")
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
    fn a_pasted_link_names_its_repo() {
        let cases = [
            (
                "fix <https://github.com/example-org/widgets/pull/12>",
                one("example-org/widgets", None),
            ),
            (
                "fix <https://github.com/example-org/widgets/tree/main/src?plain=1#L3>",
                one("example-org/widgets", None),
            ),
            (
                "fix <https://github.com/example-org/widgets|the widgets repo>",
                one("example-org/widgets", None),
            ),
            (
                "fix <http://github.com/example-org/new-thing>",
                one("example-org/new-thing", None),
            ),
            (
                "fix https://www.github.com/example-org/new-thing",
                one("example-org/new-thing", None),
            ),
            (
                "fix github.com/example-org/new-thing@release/2.x",
                one("example-org/new-thing", Some("release/2.x")),
            ),
            (
                "fix example-org/widgets.git",
                one("example-org/widgets", None),
            ),
            ("fix example-org/widgets@", one("example-org/widgets", None)),
            (
                "fix github.com/Example-Org/new-thing and github.com/example-org/new-thing",
                one("Example-Org/new-thing", None),
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(named(text, &known()), expected, "{text}");
        }
    }

    #[test]
    fn an_at_in_a_links_path_or_query_is_no_branch_and_githubs_own_pages_are_no_repo() {
        let cases = [
            (
                "fix <https://github.com/example-org/widgets/tree/main/node_modules/@types/node>",
                one("example-org/widgets", None),
            ),
            (
                "see <https://github.com/example-org/widgets/commits?author=matt@example.com>",
                one("example-org/widgets", None),
            ),
            (
                "fix <https://github.com/example-org/widgets/blob/main/packages/@scope/pkg/index.ts#L3>",
                one("example-org/widgets", None),
            ),
            (
                "make a token at <https://github.com/settings/personal-access-tokens/new> then go",
                Named::Nothing,
            ),
            (
                "see <https://github.com/orgs/example-org/projects/3>",
                Named::Nothing,
            ),
            ("see github.com/Sponsors/example-org", Named::Nothing),
            (
                "fix <https://github.com/example-org/widgets/pull/12|example-org/widgets#12> on branch dev",
                one("example-org/widgets", Some("dev")),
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
