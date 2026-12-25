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
//! `archivedWorktreeDays` left out is 30. `{"cloud": {"tag": "prompting-time"}}` has the Mac app find the cloud
//! instance on CoreWeave, as the running sandbox with that tag; `{"cloud": {"url":
//! "ws://127.0.0.1:8443/ws"}}` names its WebSocket instead, for an instance on this Mac, and wins
//! when both are set. Left out, the Mac app lists only its own chats. Settings' Set Up Cloud… writes
//! either (`save_cloud`). The file is read when Prompting Time starts. `{"cloud": {"defaultImage": "registry.example.com/tools:1",
//! "imagesByOwner": {"example-org": "registry.example.com/org-tools:2"}}}` names the images the
//! cloud instance's proposed environment files start from, which "Sync environment files" sends it,
//! reading them then.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::providers::ProviderId;
use crate::providers::eevee::ProposalImages;

pub const CONFIG_FILE: &str = "config.json";
/// How many days an archived chat keeps its worktree when config.json doesn't say.
pub const DEFAULT_ARCHIVED_WORKTREE_DAYS: u32 = 30;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AiConfig {
    /// The provider automatic routing picks while it is available; None routes as before.
    pub ai: Option<ProviderId>,
    codex: Option<String>,
    claude: Option<String>,
    devin: Option<String>,
    archived_worktree_days: u32,
    cloud: Option<CloudLocation>,
    proposal_images: ProposalImages,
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
            archived_worktree_days: DEFAULT_ARCHIVED_WORKTREE_DAYS,
            cloud: None,
            proposal_images: ProposalImages::default(),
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
    #[serde(default = "default_archived_worktree_days")]
    archived_worktree_days: u32,
    #[serde(default)]
    cloud: Option<Cloud>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Cloud {
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    tag: Option<String>,
    #[serde(default)]
    default_image: Option<String>,
    #[serde(default)]
    images_by_owner: std::collections::BTreeMap<String, String>,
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
struct Agent {
    #[serde(default)]
    model: Option<String>,
}

/// Saves `location` as the cloud instance in `folder`'s config file, which Prompting Time connects
/// to from its next start, keeping the file's other settings: a tag clears a URL, which would win
/// over it, and a URL clears a tag. The file is written whole, two-space indented with its keys in
/// order, so a hand-written file's layout isn't kept. Err says what to fix, and the file stays.
pub fn save_cloud(folder: &Path, location: &CloudLocation) -> Result<(), String> {
    let (key, value) = match location {
        CloudLocation::Tag(tag) => {
            let tag = tag.trim();
            if tag.is_empty() {
                return Err("Enter the tag of the sandbox the cloud instance runs in.".to_owned());
            }
            if tag.chars().any(char::is_whitespace) {
                return Err("A sandbox's tag is one word, without spaces.".to_owned());
            }
            ("tag", tag)
        }
        CloudLocation::Url(url) => {
            let url = url.trim();
            if !(url.starts_with("ws://") || url.starts_with("wss://")) {
                return Err(
                    "The cloud instance's address is its WebSocket's URL, starting with ws:// or wss://."
                        .to_owned(),
                );
            }
            ("url", url)
        }
    };
    let path = folder.join(CONFIG_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => "{}".to_owned(),
        Err(error) => return Err(format!("{CONFIG_FILE} could not be read: {error}")),
    };
    let mut file: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("{CONFIG_FILE} is not valid: {error}"))?;
    let root = file
        .as_object_mut()
        .ok_or_else(|| format!("{CONFIG_FILE} is not a JSON object."))?;
    let cloud = root
        .entry("cloud")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| format!("{CONFIG_FILE}'s cloud is not a JSON object."))?;
    cloud.remove("url");
    cloud.remove("tag");
    cloud.insert(key.to_owned(), value.into());
    let mut text = serde_json::to_string_pretty(&file).map_err(|error| error.to_string())?;
    text.push('\n');
    // What Prompting Time wouldn't start with stays out of the file.
    AiConfig::parse(&text)?;
    std::fs::create_dir_all(folder)
        .and_then(|()| eevee_os::fs::write_atomic(&path, text.as_bytes(), 0o644))
        .map_err(|error| format!("{CONFIG_FILE} could not be written: {error}"))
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
        let set = |value: Option<String>| {
            value
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        Ok(Self {
            ai,
            codex: model("codex", file.agents.codex)?,
            claude: model("claude", file.agents.claude)?,
            devin: model("devin", file.agents.devin)?,
            archived_worktree_days: file.archived_worktree_days,
            proposal_images: (file.cloud.as_ref())
                .map(|cloud| ProposalImages {
                    default_image: set(cloud.default_image.clone()),
                    images_by_owner: cloud.images_by_owner.clone(),
                })
                .unwrap_or_default(),
            cloud: file.cloud.and_then(|cloud| {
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

    /// The images the cloud instance's proposed environment files start from.
    pub fn proposal_images(&self) -> &ProposalImages {
        &self.proposal_images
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
    fn saving_the_cloud_instance_keeps_the_rest_of_the_config_and_reads_back() {
        let folder = tempfile::tempdir().unwrap();
        // No config file yet: saving makes one.
        save_cloud(
            folder.path(),
            &CloudLocation::Tag(" prompting-time ".to_owned()),
        )
        .unwrap();
        assert_eq!(
            AiConfig::load(folder.path()).unwrap().cloud(),
            Some(&CloudLocation::Tag("prompting-time".to_owned()))
        );
        std::fs::write(
            folder.path().join(CONFIG_FILE),
            r#"{"ai": "claude", "cloud": {"tag": "old", "defaultImage": "registry.example.com/tools:1"}}"#,
        )
        .unwrap();
        // A URL replaces the tag, and the images and the AI stay.
        save_cloud(
            folder.path(),
            &CloudLocation::Url("wss://cloud.example.com/ws".to_owned()),
        )
        .unwrap();
        let config = AiConfig::load(folder.path()).unwrap();
        assert_eq!(
            config.cloud(),
            Some(&CloudLocation::Url("wss://cloud.example.com/ws".to_owned()))
        );
        assert_eq!(config.ai, Some(ProviderId::Claude));
        assert_eq!(
            config.proposal_images().default_image.as_deref(),
            Some("registry.example.com/tools:1")
        );
        let text = std::fs::read_to_string(folder.path().join(CONFIG_FILE)).unwrap();
        assert!(!text.contains("\"old\""), "{text}");
        // A tag replaces the URL, which would otherwise win.
        save_cloud(folder.path(), &CloudLocation::Tag("next".to_owned())).unwrap();
        assert_eq!(
            AiConfig::load(folder.path()).unwrap().cloud(),
            Some(&CloudLocation::Tag("next".to_owned()))
        );
    }

    #[test]
    fn saving_the_cloud_instance_refuses_what_wouldn_t_connect_and_leaves_the_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join(CONFIG_FILE);
        std::fs::write(&path, r#"{"ai": "codex"}"#).unwrap();
        for (location, refusal) in [
            (CloudLocation::Tag(" ".to_owned()), "Enter the tag"),
            (CloudLocation::Tag("two words".to_owned()), "one word"),
            (
                CloudLocation::Url("https://cloud.example.com".to_owned()),
                "ws:// or wss://",
            ),
        ] {
            let error = save_cloud(folder.path(), &location).unwrap_err();
            assert!(error.contains(refusal), "{error}");
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"ai": "codex"}"#
        );
        std::fs::write(&path, "[1]").unwrap();
        let error = save_cloud(folder.path(), &CloudLocation::Tag("x".to_owned())).unwrap_err();
        assert!(error.contains("is not a JSON object"), "{error}");
    }

    #[test]
    fn cloud_names_the_images_proposed_files_start_from_by_owner_else_by_default() {
        let config = AiConfig::parse(
            r#"{"cloud":{"defaultImage":" registry.example.com/tools:1 ","imagesByOwner":{"example-org":"registry.example.com/org-tools:2"}}}"#,
        )
        .unwrap();
        assert_eq!(config.cloud(), None);
        let images = config.proposal_images();
        let own = "registry.example.com/instance:3";
        assert_eq!(
            images.for_repo("example-org/widgets", own),
            "registry.example.com/org-tools:2"
        );
        assert_eq!(
            images.for_repo("someone/gadgets", own),
            "registry.example.com/tools:1"
        );
        let none = AiConfig::parse(r#"{"cloud":{"defaultImage":" "}}"#).unwrap();
        assert_eq!(none.proposal_images(), &ProposalImages::default());
        assert_eq!(none.proposal_images().for_repo("someone/gadgets", own), own);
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

    #[test]
    fn the_example_config_reads() {
        let config =
            AiConfig::parse(include_str!("../../../examples/config.example.json")).unwrap();
        assert_eq!(config.ai, Some(ProviderId::Devin));
        assert_eq!(
            config.model(ProviderId::Devin),
            Some("claude-opus-5-5-high-fast")
        );
        assert_eq!(config.model(ProviderId::Claude), Some("sonnet"));
        assert_eq!(config.model(ProviderId::Codex), Some("gpt-5.6-sol"));
        assert_eq!(
            config.archived_worktree_ttl(),
            Duration::from_secs(u64::from(DEFAULT_ARCHIVED_WORKTREE_DAYS) * 24 * 60 * 60)
        );
        assert_eq!(
            config.cloud(),
            Some(&CloudLocation::Tag("prompting-time".into()))
        );
        let own = "registry.example.com/own:1";
        let images = config.proposal_images();
        assert_eq!(
            images.for_repo("example-org/app", own),
            "registry.example.com/example-org/org-tools:2"
        );
        assert_eq!(
            images.for_repo("someone/gadgets", own),
            "registry.example.com/example-org/agent-tools:1"
        );
    }
}
