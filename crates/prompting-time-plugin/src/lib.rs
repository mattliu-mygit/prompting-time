//! The plugin side of Prompting Time's plugin contract (`docs/plugin-contract.md`), for plugins
//! written in Rust: confirm actions, the run lock, progress lines, status format 2, the settings
//! file checked against the plugin's schema, and the schemas plugins write to. A plugin takes the
//! rest of what it needs from the operating system from `eevee-os` too, such as its state folder
//! (`eevee_os::dirs::state_dir(name, None)`, which finds `$XDG_STATE_HOME/<name>` as Prompting
//! Time does), signals, and whole-file writes.

pub mod confirm;
pub mod progress;
pub mod schemas;
pub mod settings;
pub mod status;

/// The run lock a running start command holds, as `run_lock::take(&state, RUN_LOCK, program,
/// fill)` takes it, and the rule both sides apply to find its holder (`run_lock::runs_program`).
pub use eevee_os::run_lock;

/// The run lock's name in the plugin's state folder, `<state folder>/run.lock`, whose `pid`
/// Prompting Time reads.
pub const RUN_LOCK: &str = "run.lock";
