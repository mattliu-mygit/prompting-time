//! The output of a `status` action in format 2 (`docs/plugin-status-v2.schema.json`).

use serde::Serialize;

/// The most items Prompting Time lists; a plugin's page holds the rest.
pub const MAX_ITEMS: usize = 50;

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    format: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<Agent>,
    pub blockers: Vec<Blocker>,
    items: Vec<Item>,
    truncated: bool,
    /// Written only when true, so Prompting Time offers Resume.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    paused: bool,
}

impl Status {
    /// Keeps the first `MAX_ITEMS` of `items`, so list current items first, and sets `truncated`
    /// when it leaves some out. `paused` says the plugin's scheduled work is paused.
    pub fn new(
        agent: Option<Agent>,
        blockers: Vec<Blocker>,
        mut items: Vec<Item>,
        paused: bool,
    ) -> Self {
        let truncated = items.len() > MAX_ITEMS;
        items.truncate(MAX_ITEMS);
        Self {
            format: 2,
            agent,
            blockers,
            items,
            truncated,
            paused,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Dot {
    Error,
    Attention,
    Success,
    Running,
    Idle,
}

/// The plugin's row, such as "Polling every 10 min".
#[derive(Clone, Debug, Serialize)]
pub struct Agent {
    pub words: String,
    pub dot: Dot,
}

#[derive(Clone, Debug, Serialize)]
pub struct Blocker {
    pub id: String,
    pub title: String,
    pub dot: Dot,
    /// Where the plugin's page shows it, starting with `/`.
    pub route: String,
    /// The manifest action that fixes or rechecks it, run with no arguments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Item {
    /// Unique among the items; row actions get it as `--item <id>`.
    pub id: String,
    /// One of the manifest's `status.groups` ids.
    pub group: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub dot: Dot,
    /// An absolute path of the project the item belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// ISO 8601 with an offset, such as `2026-12-18T13:40:00-08:00`.
    pub updated_at: String,
    pub route: String,
    /// Row actions for this item, each among the manifest's `status.item_actions`.
    pub actions: Vec<String>,
}
