//! Prompting Time's schemas, for plugins' own tests: a plugin's `prompting-time-plugin.json` should
//! validate against `MANIFEST`, and its `status` output against `STATUS_V2`.

pub const MANIFEST: &str = include_str!("../../../docs/prompting-time-plugin.schema.json");
pub const STATUS_V2: &str = include_str!("../../../docs/plugin-status-v2.schema.json");
