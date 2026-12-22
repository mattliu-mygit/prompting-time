//! Prompting Time's config file, `config.json` in its Application Support folder, which picks the
//! AI: the provider automatic routing uses for every turn, and each provider's model. It also says
//! how many days an archived chat keeps its app-owned worktree.
//!
//! ```json
//! {"ai": "devin", "agents": {"devin": {"model": "claude-opus-5-5-high-fast"}}, "archivedWorktreeDays": 30}
//! ```
//!
//! `ai` is `"codex"`, `"claude"`, `"devin"`, or `"auto"`; left out or `"auto"`, routing keeps the
//! current provider and balances usage as before. A model left out keeps that CLI's own default.
//! `archivedWorktreeDays` left out is 30. `engine` picks what runs each CLI's chats:
//! `{"engine": {"claude": "eevee", "devin": "eevee", "codex": "eevee"}}` runs Claude's, Devin's,
//! and Codex's on eevee (`providers/eevee.rs`), and `"native"`, or leaving one out, on Prompting
//! Time's own adapter. `{"cloud": {"tag": "prompting-time"}}` has the Mac app find the cloud
//! instance on CoreWeave, as the running sandbox with that tag; `{"cloud": {"url":
//! "ws://127.0.0.1:8443/ws"}}` names its WebSocket instead, for an instance on this Mac, and wins
//! when both are set. Left out, the Mac app lists only its own chats. The file is read when
//! Prompting Time starts.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::providers::ProviderId;

pub const CONFIG_FILE: &str = "config.json";
/// How many days an archived chat keeps its worktree when config.json doesn't say.
pub const DEFAULT_ARCHIVED_WORKTREE_DAYS: u32 = 30;

/// What runs a CLI's chats: Prompting Time's own adapter, or eevee's `Session`.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Native,
    Eevee,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiConfig {
    /// The provider automatic routing picks while it is available; None routes as before.
    pub ai: Option<ProviderId>,
    codex: Option<String>,
    claude: Option<String>,
    devin: Option<String>,
    claude_engine: Engine,
    devin_engine: Engine,
    codex_engine: Engine,
    archived_worktree_days: u32,
    cloud: Option<CloudLocation>,
}

/// Where the Mac app finds the cloud instance.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloudLocation {
    /// Its WebSocket's URL, for an instance this Mac reaches directly.
    Url(String),
    /// The tag of the CoreWeave sandbox it runs in, which `pt-cloud find` looks up.
    Tag(String),
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            ai: None,
            codex: None,
            claude: None,
            devin: None,
            claude_engine: Engine::Native,
            devin_engine: Engine::Native,
            codex_engine: Engine::Native,
            archived_worktree_days: DEFAULT_ARCHIVED_WORKTREE_DAYS,
            cloud: None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct File {
    #[serde(default)]
    ai: Option<String>,
    #[serde(default)]
    agents: Agents,
    #[serde(default)]
    engine: Engines,
    #[serde(default = "default_archived_worktree_days")]
    archived_worktree_days: u32,
    #[serde(default)]
    cloud: Option<Cloud>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cloud {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    tag: Option<String>,
}

fn default_archived_worktree_days() -> u32 {
    DEFAULT_ARCHIVED_WORKTREE_DAYS
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Agents {
    #[serde(default)]
    codex: Agent,
    #[serde(default)]
    claude: Agent,
    #[serde(default)]
    devin: Agent,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Engines {
    #[serde(default)]
    claude: Engine,
    #[serde(default)]
    devin: Engine,
    #[serde(default)]
    codex: Engine,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Agent {
    #[serde(default)]
    model: Option<String>,
}

impl AiConfig {
    /// The config in `folder`, or the defaults when it has no config file. Err says what is wrong.
    pub fn load(folder: &Path) -> Result<Self, String> {
        let path = folder.join(CONFIG_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(format!("{CONFIG_FILE} could not be read: {error}")),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File = serde_json::from_str(text)
            .map_err(|error| format!("{CONFIG_FILE} is not valid: {error}"))?;
        let ai = match file.ai.as_deref().map(str::trim) {
            None | Some("" | "auto") => None,
            Some("codex") => Some(ProviderId::Codex),
            Some("claude") => Some(ProviderId::Claude),
            Some("devin") => Some(ProviderId::Devin),
            Some(other) => {
                return Err(format!(
                    "{CONFIG_FILE}: ai is \"{other}\"; use \"codex\", \"claude\", \"devin\", or \"auto\""
                ));
            }
        };
        let model = |name: &str, agent: Agent| -> Result<Option<String>, String> {
            match agent.model.as_deref().map(str::trim) {
                None | Some("") => Ok(None),
                Some(model)
                    if model.len() <= 256
                        && model.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric()
                                || matches!(byte, b'-' | b'_' | b'.' | b'/' | b':')
                        }) =>
                {
                    Ok(Some(model.to_owned()))
                }
                Some(model) => Err(format!(
                    "{CONFIG_FILE}: agents.{name}.model \"{model}\" is not a model name"
                )),
            }
        };
        Ok(Self {
            ai,
            codex: model("codex", file.agents.codex)?,
            claude: model("claude", file.agents.claude)?,
            devin: model("devin", file.agents.devin)?,
            claude_engine: file.engine.claude,
            devin_engine: file.engine.devin,
            codex_engine: file.engine.codex,
            archived_worktree_days: file.archived_worktree_days,
            cloud: file.cloud.and_then(|cloud| {
                let set = |value: Option<String>| {
                    value
                        .map(|value| value.trim().to_owned())
                        .filter(|value| !value.is_empty())
                };
                set(cloud.url)
                    .map(CloudLocation::Url)
                    .or_else(|| set(cloud.tag).map(CloudLocation::Tag))
            }),
        })
    }

    /// How long an archived chat keeps its app-owned worktree before Prompting Time removes it.
    pub fn archived_worktree_ttl(&self) -> Duration {
        Duration::from_secs(u64::from(self.archived_worktree_days) * 24 * 60 * 60)
    }

    /// Where the cloud instance is, or None when no cloud instance is set up.
    pub fn cloud(&self) -> Option<&CloudLocation> {
        self.cloud.as_ref()
    }

    /// What runs `provider`'s chats.
    pub fn engine(&self, provider: ProviderId) -> Engine {
        match provider {
            ProviderId::Claude => self.claude_engine,
            ProviderId::Devin => self.devin_engine,
            ProviderId::Codex => self.codex_engine,
        }
    }

    /// The model `provider` runs, or None for the CLI's default.
    pub fn model(&self, provider: ProviderId) -> Option<&str> {
        match provider {
            ProviderId::Codex => self.codex.as_deref(),
            ProviderId::Claude => self.claude.as_deref(),
            ProviderId::Devin => self.devin.as_deref(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_file_or_empty_object_keeps_todays_routing_and_cli_defaults() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(AiConfig::load(folder.path()), Ok(AiConfig::default()));
        let empty = AiConfig::parse("{}").unwrap();
        assert_eq!(empty.ai, None);
        assert_eq!(empty.model(ProviderId::Claude), None);
        assert_eq!(empty.engine(ProviderId::Claude), Engine::Native);
        assert_eq!(AiConfig::parse(r#"{"ai":"auto"}"#).unwrap().ai, None);
        assert_eq!(
            empty.archived_worktree_ttl(),
            Duration::from_secs(30 * 86_400)
        );
    }

    #[test]
    fn archived_worktree_days_sets_how_long_an_archived_chat_keeps_its_worktree() {
        let config = AiConfig::parse(r#"{"archivedWorktreeDays":7}"#).unwrap();
        assert_eq!(
            config.archived_worktree_ttl(),
            Duration::from_secs(7 * 86_400)
        );
        assert_eq!(
            AiConfig::parse(r#"{"archivedWorktreeDays":0}"#)
                .unwrap()
                .archived_worktree_ttl(),
            Duration::ZERO
        );
        for text in [
            r#"{"archivedWorktreeDays":-1}"#,
            r#"{"archivedWorktreeDays":"30"}"#,
        ] {
            assert!(AiConfig::parse(text).is_err(), "accepted {text}");
        }
    }

    #[test]
    fn ai_picks_the_provider_and_each_agent_its_model() {
        let config = AiConfig::parse(
            r#"{"ai":"devin","agents":{"devin":{"model":"claude-opus-5-5-high-fast"},"claude":{"model":" sonnet "},"codex":{}}}"#,
        )
        .unwrap();
        assert_eq!(config.ai, Some(ProviderId::Devin));
        assert_eq!(
            config.model(ProviderId::Devin),
            Some("claude-opus-5-5-high-fast")
        );
        assert_eq!(config.model(ProviderId::Claude), Some("sonnet"));
        assert_eq!(config.model(ProviderId::Codex), None);
    }

    #[test]
    fn engine_picks_what_runs_each_clis_chats() {
        let eevee = AiConfig::parse(r#"{"engine":{"claude":"eevee"}}"#).unwrap();
        assert_eq!(eevee.engine(ProviderId::Claude), Engine::Eevee);
        assert_eq!(eevee.engine(ProviderId::Devin), Engine::Native);
        assert_eq!(eevee.engine(ProviderId::Codex), Engine::Native);
        let both = AiConfig::parse(r#"{"engine":{"claude":"eevee","devin":"eevee"}}"#).unwrap();
        assert_eq!(both.engine(ProviderId::Claude), Engine::Eevee);
        assert_eq!(both.engine(ProviderId::Devin), Engine::Eevee);
        assert_eq!(both.engine(ProviderId::Codex), Engine::Native);
        let codex = AiConfig::parse(r#"{"engine":{"codex":"eevee"}}"#).unwrap();
        assert_eq!(codex.engine(ProviderId::Codex), Engine::Eevee);
        assert_eq!(codex.engine(ProviderId::Claude), Engine::Native);
        let native = AiConfig::parse(r#"{"engine":{"claude":"native"}}"#).unwrap();
        assert_eq!(native.engine(ProviderId::Claude), Engine::Native);
        for (text, message) in [
            (r#"{"engine":{"claude":"fast"}}"#, "unknown variant `fast`"),
            (r#"{"engine":{"cursor":"eevee"}}"#, "unknown field `cursor`"),
        ] {
            let error = AiConfig::parse(text).unwrap_err();
            assert!(error.contains(message), "{text}: {error}");
        }
    }

    #[test]
    fn cloud_names_the_cloud_instances_url_or_its_sandboxs_tag() {
        assert_eq!(AiConfig::default().cloud(), None);
        let cloud = |text: &str| AiConfig::parse(text).unwrap().cloud().cloned();
        let url = CloudLocation::Url("ws://127.0.0.1:8443/ws".to_owned());
        let tag = CloudLocation::Tag("prompting-time".to_owned());
        assert_eq!(
            cloud(r#"{"cloud":{"url":" ws://127.0.0.1:8443/ws "}}"#),
            Some(url.clone())
        );
        assert_eq!(
            cloud(r#"{"cloud":{"tag":"prompting-time"}}"#),
            Some(tag.clone())
        );
        // The URL, a developer's override, wins over the tag.
        assert_eq!(
            cloud(r#"{"cloud":{"tag":"prompting-time","url":"ws://127.0.0.1:8443/ws"}}"#),
            Some(url)
        );
        assert_eq!(
            cloud(r#"{"cloud":{"tag":"prompting-time","url":" "}}"#),
            Some(tag)
        );
        for empty in [
            r#"{"cloud":{"url":""}}"#,
            r#"{"cloud":{"tag":""}}"#,
            r#"{"cloud":{}}"#,
        ] {
            assert_eq!(cloud(empty), None, "{empty}");
        }
        let error = AiConfig::parse(r#"{"cloud":{"host":"x"}}"#).unwrap_err();
        assert!(error.contains("unknown field `host`"), "{error}");
    }

    #[test]
    fn mistakes_are_refused_with_what_is_wrong() {
        for (text, message) in [
            (
                r#"{"ai":"gemini"}"#,
                "use \"codex\", \"claude\", \"devin\", or \"auto\"",
            ),
            (r#"{"agents":{"cursor":{}}}"#, "unknown field `cursor`"),
            (
                r#"{"agents":{"devin":{"model":"two words"}}}"#,
                "agents.devin.model",
            ),
            (r#"{"agent":{}}"#, "unknown field `agent`"),
            ("{", "is not valid"),
        ] {
            let error = AiConfig::parse(text).unwrap_err();
            assert!(error.contains(message), "{text}: {error}");
        }
    }
}
