//! `prompting-time-server`: a Prompting Time instance without a window, serving the app's commands
//! and changes to a client over a WebSocket.

mod auth;
mod client;
pub mod logins;
pub mod private_args;
pub mod secrets;
pub mod slack;
pub mod stores;
pub mod upkeep;
mod web;

pub use auth::MIN_TOKEN_LENGTH;
pub use web::serve;

/// The server's own secrets (deploy/sandbox.args), which the plugins and agent CLIs it runs don't
/// get in their environment. `GH_TOKEN`, Matt's GitHub login, is what the instance clones and
/// fetches repos with, and what eevee's stores' sync gets alone of them. This keeps them out of what a plugin or an agent logs or hands its own
/// children. On Linux each plugin runs as a user of its own, which can't read them from /proc
/// either. In a CoreWeave sandbox no agent CLI runs as the server's user: each runs in a sandbox of
/// its own, which holds none of them (`main.rs`'s `sandboxes`) but, on a repo, the Forge secret
/// `GH_TOKEN` "sign in to github" saved, which the provider resolves by name, to push; `PT_FORGE_KEY` reaches only the
/// provider making those sandboxes, as `WANDB_API_KEY`. A server run elsewhere runs its agent CLIs
/// as its own user, who can still read them, so there it isn't a boundary against a
/// prompt-injected agent.
pub const SECRET_VARIABLES: &[&str] = &[
    "PT_BEARER_TOKEN",
    "PT_FORGE_KEY",
    "SLACK_APP_TOKEN",
    "SLACK_BOT_TOKEN",
    "SLACK_USER_ID",
    "GH_TOKEN",
];

/// The secrets the git this server runs doesn't get, nor the credential helper and hooks git runs:
/// every one of [`SECRET_VARIABLES`] but `GH_TOKEN`, which the credential helper
/// (`CREDENTIAL_HELPER`) clones and fetches with.
pub const GIT_WITHHELD: &[&str] = &[
    "PT_BEARER_TOKEN",
    "PT_FORGE_KEY",
    "SLACK_APP_TOKEN",
    "SLACK_BOT_TOKEN",
    "SLACK_USER_ID",
];

#[cfg(test)]
mod tests {
    /// Every secret the sandbox is given is one plugins don't get.
    #[test]
    fn the_withheld_variables_are_the_secrets_the_sandbox_is_given() {
        let words: Vec<&str> = include_str!("../../../deploy/sandbox.args")
            .lines()
            .filter(|line| !line.starts_with('#'))
            .flat_map(str::split_whitespace)
            .collect();
        let given: Vec<&str> = words
            .windows(2)
            .filter(|pair| pair[0] == "--secret")
            .map(|pair| pair[1])
            .collect();
        assert_eq!(given, super::SECRET_VARIABLES);
    }

    #[test]
    fn git_gets_no_secret_but_the_github_token() {
        let others: Vec<&str> = (super::SECRET_VARIABLES.iter().copied())
            .filter(|name| *name != "GH_TOKEN")
            .collect();
        assert_eq!(others, super::GIT_WITHHELD);
    }

    /// The variables `examples/cloud-server.env.example` names, each with the value it shows.
    fn example_variables() -> Vec<(&'static str, &'static str)> {
        include_str!("../../../examples/cloud-server.env.example")
            .lines()
            .map(|line| line.strip_prefix("# ").unwrap_or(line))
            .filter_map(|line| line.split_once('='))
            .filter(|(name, _)| {
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            })
            .collect()
    }

    /// Every variable the server reads is in the example, and no secret has a value there.
    #[test]
    fn the_environment_example_names_every_variable_and_no_secret_value() {
        let named: Vec<&str> = example_variables().iter().map(|(name, _)| *name).collect();
        let sources = [
            include_str!("main.rs"),
            include_str!("slack/mod.rs"),
            include_str!("../../prompting-time-core/src/forge.rs"),
        ];
        let read: Vec<&str> = sources
            .iter()
            .flat_map(|source| {
                ["set(\"", "var(\""]
                    .into_iter()
                    .flat_map(move |call| source.split(call).skip(1))
            })
            .filter_map(|rest| rest.split_once('"').map(|(name, _)| name))
            .filter(|name| name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
            .collect();
        assert!(read.contains(&"SLACK_API_URL"), "{read:?}");
        for name in read.iter().chain(super::SECRET_VARIABLES) {
            assert!(named.contains(name), "{name} is not in the example");
        }
        for (name, value) in example_variables() {
            if super::SECRET_VARIABLES.contains(&name) {
                assert_eq!(value, "", "{name} holds a value");
            }
        }
    }
}
