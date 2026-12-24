//! The manifest a plugin ships as `prompting-time-plugin.json`: what Prompting Time reads to
//! install, check, start, and configure it. `docs/prompting-time-plugin.schema.json` is the format's
//! schema; this module applies the same rules and those a schema cannot state, then checks the
//! files the manifest names.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::user;

pub const MANIFEST_FILE: &str = "prompting-time-plugin.json";

/// The action that prints the plugin's settings as one JSON object. A prerequisite with
/// `only_when` reads its setting from this output.
pub const GET_SETTINGS_ACTION: &str = "get-settings";
/// The action that checks and saves settings, given as one JSON argument.
pub const SAVE_SETTINGS_ACTION: &str = "save-settings";
/// The action names with a meaning of their own (`docs/plugin-contract.md`), which PT runs without
/// a confirmation, so none may be marked `confirm`.
const SPECIAL_ACTIONS: [&str; 6] = [
    "status",
    "round",
    "pause",
    "resume",
    GET_SETTINGS_ACTION,
    SAVE_SETTINGS_ACTION,
];

/// The actions PT runs on its own or from a menu, which the window waits on, and which only read or
/// change a file: without `timeout_seconds`, each gets `QUICK_ACTION_LIMIT`.
const QUICK_ACTIONS: [&str; 5] = [
    "status",
    "pause",
    "resume",
    GET_SETTINGS_ACTION,
    SAVE_SETTINGS_ACTION,
];
/// How long a quick action may run. The first run of Whooper's scripts has uv download Python and
/// packages, which can take a minute.
const QUICK_ACTION_LIMIT: Duration = Duration::from_secs(2 * 60);
/// How long any other action without `timeout_seconds` may run: a guard against a hang, not a bound
/// on real work. Whooper's round waits for every review it starts, each allowed 45 minutes, and
/// Monopole's backfill runs as long as its date range needs, so a shorter default would stop real
/// work; a plugin that knows how long an action takes declares it.
const OTHER_ACTION_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);
/// The most `timeout_seconds` may say: a day.
const MAX_TIMEOUT_SECONDS: u32 = 24 * 60 * 60;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub manifest_version: u32,
    /// The plugin's ID: it names the plugin's folder and state folder.
    pub name: String,
    pub title: String,
    pub version: String,
    pub description: String,
    /// The command PT starts when it opens: a path in the plugin's folder, then its arguments.
    pub start: Vec<String>,
    pub prerequisites: Vec<Prerequisite>,
    pub page: Page,
    /// The JSON Schema of the settings, as a path in the plugin's folder.
    pub settings: String,
    pub actions: Vec<Action>,
    /// What the `status` action prints, when it prints status format 2: the groups its items go
    /// in and the actions their rows offer. None for a plugin whose status PT reads another way.
    #[serde(default)]
    pub status: Option<StatusConfig>,
    /// Where the plugin reads, in eevee's config, which provider runs each of its jobs, for the
    /// Settings screen to list. None for a plugin that runs everything on this Mac.
    #[serde(default)]
    pub execution: Option<ExecutionConfig>,
    /// The capabilities the plugin asks for, each of which the user allows or refuses when
    /// installing it (`docs/plugin-contract.md`, Access).
    #[serde(default)]
    pub needs: Vec<Need>,
}

/// A capability a plugin asks for in its manifest's `needs`, which PT gives it only once the user
/// allows it (`Grant`).
#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Need {
    /// Measure and remove files under the cloud instance's /data and /tmp through PT's storage
    /// helper (`storage_helper.rs`), except PT's secrets, database, and sockets.
    MachineStorage,
    /// The user's Forge key, as `WANDB_API_KEY` in every command PT runs for the plugin on the
    /// cloud instance, such as for eevee's CoreWeave provider (`forge_key`).
    ForgeKey,
}

impl Need {
    pub const ALL: [Need; 2] = [Need::MachineStorage, Need::ForgeKey];

    /// The word the manifest uses, such as `machine_storage`.
    pub fn as_str(self) -> &'static str {
        match self {
            Need::MachineStorage => "machine_storage",
            Need::ForgeKey => "forge_key",
        }
    }
}

/// The plugin's part of eevee's config (`~/.config/eevee/config.toml`): its table, the jobs whose
/// provider the Settings screen chooses, and the text settings it shows beside them, such as the
/// image a job's environment starts from. PT keeps no plugin's jobs of its own.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionConfig {
    /// The table the plugin reads its jobs and settings from, such as `whooper`.
    pub section: String,
    pub jobs: Vec<ExecutionJob>,
    #[serde(default)]
    pub settings: Vec<ExecutionSetting>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionJob {
    /// The job's key in the table, such as `review`.
    pub key: String,
    /// What the Settings screen calls it, such as "Reviews".
    pub label: String,
    /// The plugin runs it only on this Mac for now, so the screen shows it and can't change it.
    #[serde(default)]
    pub local_only: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSetting {
    /// The setting's key in the table, such as `calls_image`.
    pub key: String,
    /// What the Settings screen calls it.
    pub label: String,
}

/// The vocabulary of a plugin's status format 2, which its `status` action fills in. PT keeps no
/// group names of its own: it places and orders items by the groups declared here.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StatusConfig {
    /// The status format the `status` action prints; PT reads format 2.
    pub format: u32,
    pub groups: Vec<StatusGroup>,
    /// The actions an item's row may offer. PT runs one as `<command> --item <id>`, with the same
    /// confirmation as any other action.
    #[serde(default)]
    pub item_actions: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StatusGroup {
    /// What each item names as its `group`.
    pub id: String,
    pub title: String,
    /// Whether the group's items wait on the user, which lists them under Needs you.
    pub needs_you: bool,
    /// Where the group lists among the plugin's groups, lowest first.
    pub order: u32,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Prerequisite {
    /// A program PT looks for on the PATH it gives plugin commands.
    pub command: String,
    /// Why the plugin needs it, for the message when it is missing.
    pub purpose: String,
    #[serde(default)]
    pub only_when: Option<SettingCondition>,
}

/// The program is needed only when one of the values in the settings object `setting` is
/// `value`: `{"setting": "jobs", "value": "devin"}` holds for `{"jobs": {"review": "devin"}}`.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SettingCondition {
    pub setting: String,
    pub value: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub entry: String,
    /// The page protocol the page speaks. PT speaks only protocol 2, in which the page runs the
    /// manifest's actions itself.
    pub protocol: u32,
    /// The origins, such as `https://github.com`, whose URLs the page may ask PT to open in the
    /// user's browser. PT opens no other URL for the page.
    #[serde(default)]
    pub open_urls: Vec<String>,
    /// Folders in the plugin's state folder, such as `runs`, whose image and PDF files the page may
    /// ask PT to open in the Mac's default app for them. PT opens no file for a page without them.
    #[serde(default)]
    pub open_files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    pub title: String,
    pub description: String,
    /// A path in the plugin's folder and its fixed arguments; PT adds the rest, such as a run ID.
    pub command: Vec<String>,
    /// PT runs the action only after the user confirms what it will do.
    pub confirm: bool,
    /// How long PT lets the action run before it stops its process group: None when the manifest
    /// leaves it out, which takes PT's default (`Action::time_limit`), and Some(None) for `null`,
    /// no limit.
    #[serde(default, deserialize_with = "present")]
    pub timeout_seconds: Option<Option<u32>>,
}

/// A field that is there, even as `null`, as Some, so a missing one (serde's default, None) and
/// `null` differ.
fn present<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<u32>>, D::Error> {
    Option::<u32>::deserialize(deserializer).map(Some)
}

impl Action {
    /// How long PT lets the action run: its `timeout_seconds`, None for `null`, no limit, else two
    /// minutes for an action PT runs on its own, such as status, and six hours for any other.
    pub fn time_limit(&self) -> Option<Duration> {
        match self.timeout_seconds {
            Some(seconds) => seconds.map(|seconds| Duration::from_secs(seconds.into())),
            None if QUICK_ACTIONS.contains(&self.name.as_str()) => Some(QUICK_ACTION_LIMIT),
            None => Some(OTHER_ACTION_LIMIT),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("{0}")]
pub struct ManifestError(pub String);

impl Page {
    /// The folder of the page's files, relative to the plugin's folder: the entry's folder, such as
    /// `page/dist` for `page/dist/index.html`, never the plugin's folder itself.
    pub fn folder(&self) -> &Path {
        Path::new(&self.entry)
            .parent()
            .expect("validated entries are in a folder")
    }

    /// The entry's path in the page's folder, such as `index.html`.
    pub fn file_name(&self) -> &str {
        Path::new(&self.entry)
            .file_name()
            .and_then(|name| name.to_str())
            .expect("validated paths end in a normal component")
    }
}

impl Manifest {
    /// Reads a manifest and checks the rules of manifest version 1.
    pub fn parse(bytes: &[u8]) -> Result<Self, ManifestError> {
        let manifest: Self = serde_json::from_slice(bytes).map_err(|error| {
            ManifestError(format!(
                "{MANIFEST_FILE} does not fit the manifest format: {error}"
            ))
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if self.manifest_version != 1 {
            return invalid(format!(
                "manifest_version is {}, and Prompting Time reads version 1",
                self.manifest_version
            ));
        }
        if !is_id(&self.name) {
            return invalid(format!(
                "the name {:?} must start with a lowercase letter and hold only lowercase letters, digits, and hyphens",
                self.name
            ));
        }
        if !is_version(&self.version) {
            return invalid(format!(
                "the version {:?} must be three numbers, such as 1.2.3",
                self.version
            ));
        }
        check_command("start", &self.start)?;
        if self.needs.len() != self.needs.iter().collect::<HashSet<_>>().len() {
            return invalid("needs names a capability twice".to_owned());
        }
        for prerequisite in &self.prerequisites {
            if prerequisite.command.is_empty()
                || !prerequisite
                    .command
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
            {
                return invalid(format!(
                    "the prerequisite {:?} must be a program name, such as gh",
                    prerequisite.command
                ));
            }
        }
        if self.page.protocol != 2 {
            return invalid(format!(
                "page.protocol is {}, and Prompting Time speaks page protocol 2",
                self.page.protocol
            ));
        }
        check_relative("page.entry", &self.page.entry)?;
        // PT serves every file in the entry's folder to the page, so that folder cannot be the
        // plugin's own, which holds its commands and manifest.
        if Path::new(&self.page.entry).components().count() < 2 {
            return invalid(format!(
                "page.entry names {:?}, which must be in a folder of its own inside the plugin's folder, such as page/dist/index.html",
                self.page.entry
            ));
        }
        let mut origins = HashSet::new();
        for origin in &self.page.open_urls {
            if !is_https_origin(origin) {
                return invalid(format!(
                    "page.open_urls names {origin:?}, which must be an https origin with nothing after the host or port, such as https://github.com"
                ));
            }
            if !origins.insert(origin.as_str()) {
                return invalid(format!("page.open_urls names {origin} twice"));
            }
        }
        let mut folders = HashSet::new();
        for folder in &self.page.open_files {
            // Split on "/" as the schema does: Path::components drops a trailing "/" and an inner
            // ".", so it would read "runs/" and "runs/." that the schema refuses.
            let inside = folder
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != "..");
            if !inside {
                return invalid(format!(
                    "page.open_files names {folder:?}, which must be a folder inside the plugin's state folder, such as runs"
                ));
            }
            if !folders.insert(folder.as_str()) {
                return invalid(format!("page.open_files names {folder} twice"));
            }
        }
        check_relative("settings", &self.settings)?;
        let mut names = HashSet::new();
        for action in &self.actions {
            if !is_id(&action.name) {
                return invalid(format!(
                    "the action name {:?} must start with a lowercase letter and hold only lowercase letters, digits, and hyphens",
                    action.name
                ));
            }
            if !names.insert(action.name.as_str()) {
                return invalid(format!("two actions are named {}", action.name));
            }
            check_command(&format!("the action {}", action.name), &action.command)?;
            if let Some(Some(seconds)) = action.timeout_seconds
                && !(1..=MAX_TIMEOUT_SECONDS).contains(&seconds)
            {
                return invalid(format!(
                    "the action {} has timeout_seconds {seconds}, which must be from 1 to {MAX_TIMEOUT_SECONDS}",
                    action.name
                ));
            }
            if action.timeout_seconds == Some(None) && QUICK_ACTIONS.contains(&action.name.as_str())
            {
                return invalid(format!(
                    "the action {} is one Prompting Time runs on its own and waits on, so its timeout_seconds may not be null",
                    action.name
                ));
            }
            if action.confirm && SPECIAL_ACTIONS.contains(&action.name.as_str()) {
                return invalid(format!(
                    "the action {} has a meaning of its own, which Prompting Time runs without a confirmation, so it may not be marked confirm",
                    action.name
                ));
            }
        }
        if self
            .prerequisites
            .iter()
            .any(|prerequisite| prerequisite.only_when.is_some())
            && !names.contains(GET_SETTINGS_ACTION)
        {
            return invalid(format!(
                "a prerequisite depends on a setting, so the manifest needs a {GET_SETTINGS_ACTION} action"
            ));
        }
        if let Some(status) = &self.status {
            check_status(status, &names)?;
        }
        if let Some(execution) = &self.execution {
            check_execution(execution)?;
        }
        Ok(())
    }

    pub fn action(&self, name: &str) -> Option<&Action> {
        self.actions.iter().find(|action| action.name == name)
    }

    /// The start command's file name, such as `whooper-run`, which a running copy's command line
    /// holds.
    /// What stands for the manifest of installed plugin `name` when PT can't read it, so the
    /// plugin still lists: the name as its title, no actions or prerequisites, and a start command
    /// that never runs (`Installed::unreadable`). None for a name that isn't a plugin's.
    pub(crate) fn unreadable(name: &str) -> Option<Self> {
        is_id(name).then(|| Self {
            manifest_version: 1,
            name: name.to_owned(),
            title: name.to_owned(),
            version: "unknown".to_owned(),
            description: String::new(),
            start: vec![name.to_owned()],
            prerequisites: Vec::new(),
            page: Page {
                entry: "page/index.html".to_owned(),
                protocol: 2,
                open_urls: Vec::new(),
                open_files: Vec::new(),
            },
            settings: String::new(),
            actions: Vec::new(),
            status: None,
            execution: None,
            needs: Vec::new(),
        })
    }

    /// What the plugin asks for: its `needs`.
    pub fn needs(&self) -> BTreeSet<Need> {
        self.needs.iter().copied().collect()
    }

    pub fn start_program(&self) -> &str {
        Path::new(&self.start[0])
            .file_name()
            .and_then(|name| name.to_str())
            .expect("validated start paths end in a normal component")
    }
}

/// Reads and checks the manifest in `folder` and the files it names. Returns the manifest and the
/// settings schema's text, which holds a JSON object. Both files are read as `user::open_own`
/// opens them for `owner`, the user the folder was given to, if not PT's.
pub fn load(folder: &Path, owner: Option<u32>) -> Result<(Manifest, String), ManifestError> {
    let read = |name: &str| {
        let mut bytes = Vec::new();
        user::open_own(&folder.join(name), owner)?.read_to_end(&mut bytes)?;
        io::Result::Ok(bytes)
    };
    let bytes = read(MANIFEST_FILE).map_err(|error| {
        ManifestError(format!(
            "{} has no readable {MANIFEST_FILE}: {error}",
            folder.display()
        ))
    })?;
    let manifest = Manifest::parse(&bytes)?;
    check_executable(folder, "the start command", &manifest.start[0])?;
    for action in &manifest.actions {
        check_executable(
            folder,
            &format!("the action {}", action.name),
            &action.command[0],
        )?;
    }
    let schema = read(&manifest.settings)
        .and_then(|bytes| String::from_utf8(bytes).map_err(io::Error::other))
        .map_err(|error| {
            ManifestError(format!(
                "the settings schema {} is not readable: {error}",
                manifest.settings
            ))
        })?;
    if !serde_json::from_str::<serde_json::Value>(&schema).is_ok_and(|value| value.is_object()) {
        return invalid(format!(
            "the settings schema {} is not a JSON object",
            manifest.settings
        ));
    }
    Ok((manifest, schema))
}

fn invalid<T>(message: String) -> Result<T, ManifestError> {
    Err(ManifestError(message))
}

/// The rules of the manifest's `status` key: format 2, at least one group, group IDs unique and
/// lowercase-kebab, titles not empty, and item actions that name declared actions, each once.
fn check_status(status: &StatusConfig, actions: &HashSet<&str>) -> Result<(), ManifestError> {
    if status.format != 2 {
        return invalid(format!(
            "status.format is {}, and Prompting Time reads status format 2",
            status.format
        ));
    }
    if status.groups.is_empty() {
        return invalid("status.groups declares no group for items to go in".to_owned());
    }
    let mut ids = HashSet::new();
    for group in &status.groups {
        if !is_id(&group.id) {
            return invalid(format!(
                "the status group {:?} must start with a lowercase letter and hold only lowercase letters, digits, and hyphens",
                group.id
            ));
        }
        if !ids.insert(group.id.as_str()) {
            return invalid(format!("two status groups are named {}", group.id));
        }
        if group.title.trim().is_empty() {
            return invalid(format!("the status group {} has no title", group.id));
        }
    }
    let mut item_actions = HashSet::new();
    for name in &status.item_actions {
        if !actions.contains(name.as_str()) {
            return invalid(format!(
                "status.item_actions names {name}, which is not one of the manifest's actions"
            ));
        }
        if !item_actions.insert(name.as_str()) {
            return invalid(format!("status.item_actions names {name} twice"));
        }
    }
    Ok(())
}

/// The rules of the manifest's `execution` key: a lowercase-kebab table other than eevee's own
/// `providers` and `default` and Prompting Time's own `prompting-time`, at least one job, and job and setting keys that are snake_case TOML keys, each
/// once, none of them `default`, which names the product's default provider, each with a label.
fn check_execution(execution: &ExecutionConfig) -> Result<(), ManifestError> {
    if !is_id(&execution.section) {
        return invalid(format!(
            "execution.section {:?} must start with a lowercase letter and hold only lowercase letters, digits, and hyphens",
            execution.section
        ));
    }
    if execution.section == "providers" {
        return invalid(
            "execution.section can't be providers, which is eevee's own table of providers"
                .to_owned(),
        );
    }
    if execution.section == "default" {
        return invalid(
            "execution.section can't be default, which is eevee's own key naming the default provider"
                .to_owned(),
        );
    }
    if execution.section == "prompting-time" {
        return invalid(
            "execution.section can't be prompting-time, which is Prompting Time's own table"
                .to_owned(),
        );
    }
    if execution.jobs.is_empty() {
        return invalid("execution.jobs declares no job".to_owned());
    }
    let mut keys = HashSet::new();
    let entries = execution
        .jobs
        .iter()
        .map(|job| ("job", &job.key, &job.label))
        .chain(
            execution
                .settings
                .iter()
                .map(|setting| ("setting", &setting.key, &setting.label)),
        );
    for (kind, key, label) in entries {
        let mut characters = key.chars();
        let snake = characters.next().is_some_and(|c| c.is_ascii_lowercase())
            && characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !snake {
            return invalid(format!(
                "the execution {kind} {key:?} must start with a lowercase letter and hold only lowercase letters, digits, and underscores"
            ));
        }
        if key == "default" {
            return invalid(format!(
                "the execution {kind} can't be default, which names the product's default provider"
            ));
        }
        if !keys.insert(key.as_str()) {
            return invalid(format!("execution names {key} twice"));
        }
        if label.trim().is_empty() {
            return invalid(format!("the execution {kind} {key} has no label"));
        }
    }
    Ok(())
}

fn is_id(text: &str) -> bool {
    let mut characters = text.chars();
    characters.next().is_some_and(|c| c.is_ascii_lowercase())
        && characters.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// An origin as a browser writes it, so the page's URLs compare to it exactly: `https://`, a
/// lowercase host of dot-separated labels, and an optional port other than 443, which a browser
/// leaves out. No user, path, query, or trailing slash.
fn is_https_origin(text: &str) -> bool {
    let Some(rest) = text.strip_prefix("https://") else {
        return false;
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    let label = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    };
    let port_ok = port.is_none_or(|port| {
        !port.is_empty()
            && !port.starts_with('0')
            && port.chars().all(|c| c.is_ascii_digit())
            && port.parse::<u16>().is_ok_and(|number| number != 443)
    });
    host.split('.').all(label) && port_ok
}

fn is_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn check_command(label: &str, command: &[String]) -> Result<(), ManifestError> {
    match command.first() {
        Some(program) => check_relative(label, program),
        None => invalid(format!("{label} names no command")),
    }
}

/// Paths in a manifest stay inside the plugin's folder: relative, with no `..` or `.`.
fn check_relative(label: &str, path: &str) -> Result<(), ManifestError> {
    let inside = !path.is_empty()
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
    if inside {
        Ok(())
    } else {
        invalid(format!(
            "{label} names {path:?}, which is not a path inside the plugin's folder"
        ))
    }
}

fn check_executable(folder: &Path, label: &str, path: &str) -> Result<(), ManifestError> {
    let executable = fs::metadata(folder.join(path))
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0);
    if executable {
        Ok(())
    } else {
        invalid(format!(
            "{label} names {path}, which is not an executable file in the plugin's folder"
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt;

    use super::*;

    fn whooper_like() -> serde_json::Value {
        serde_json::json!({
            "manifest_version": 1,
            "name": "fixture-agent",
            "title": "Fixture agent",
            "version": "0.1.0",
            "description": "An invented plugin.",
            "start": ["bin/run"],
            "prerequisites": [
                { "command": "gh", "purpose": "Reads pull requests." },
                { "command": "devin", "purpose": "Runs jobs.",
                  "only_when": { "setting": "jobs", "value": "devin" } }
            ],
            "page": { "entry": "page/dist/index.html", "protocol": 2 },
            "settings": "schemas/settings.json",
            "actions": [
                { "name": "get-settings", "title": "Read settings", "description": "Prints them.",
                  "command": ["bin/settings", "get"], "confirm": false },
                { "name": "submit", "title": "Submit", "description": "Posts.",
                  "command": ["bin/submit"], "confirm": true }
            ]
        })
    }

    fn parse(value: &serde_json::Value) -> Result<Manifest, ManifestError> {
        Manifest::parse(&serde_json::to_vec(value).unwrap())
    }

    /// The whooper-like plugin's folder, with its programs, and its settings schema as `settings`
    /// makes it.
    fn folder(settings: impl FnOnce(&Path)) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        let manifest = serde_json::to_vec(&whooper_like()).unwrap();
        fs::write(folder.join(MANIFEST_FILE), manifest).unwrap();
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::create_dir_all(folder.join("schemas")).unwrap();
        // Never run, so written plainly.
        for program in ["bin/run", "bin/settings", "bin/submit"] {
            fs::write(folder.join(program), "#!/bin/sh\n").unwrap();
            fs::set_permissions(folder.join(program), fs::Permissions::from_mode(0o755)).unwrap();
        }
        settings(&folder.join("schemas/settings.json"));
        root
    }

    #[test]
    fn a_pipe_in_the_plugins_folder_is_refused_at_once_and_a_link_with_a_user() {
        let plain = folder(|path| fs::write(path, "{}").unwrap());
        let uid = fs::metadata(plain.path()).unwrap().uid();
        assert!(load(plain.path(), Some(uid)).is_ok());
        assert!(load(plain.path(), Some(uid + 1)).is_err(), "another user's");

        let piped = folder(user::tests::fifo);
        let path = piped.path().to_path_buf();
        let error = user::tests::promptly(move || load(&path, None)).unwrap_err();
        assert!(error.0.contains("isn't a regular file"), "{error}");

        let linked = folder(|path| {
            fs::write(path.with_file_name("real.json"), "{}").unwrap();
            std::os::unix::fs::symlink("real.json", path).unwrap();
        });
        assert!(load(linked.path(), None).is_ok(), "the Mac follows a link");
        assert!(load(linked.path(), Some(uid)).is_err());
    }

    #[test]
    fn a_whooper_like_manifest_parses() {
        let manifest = parse(&whooper_like()).unwrap();
        assert_eq!(manifest.name, "fixture-agent");
        assert_eq!(manifest.start_program(), "run");
        assert_eq!(
            manifest.prerequisites[1].only_when,
            Some(SettingCondition {
                setting: "jobs".into(),
                value: "devin".into()
            })
        );
        assert_eq!(manifest.page.folder(), Path::new("page/dist"));
        assert_eq!(manifest.page.file_name(), "index.html");
        assert!(manifest.action("submit").unwrap().confirm);
        assert!(manifest.action("missing").is_none());
    }

    /// `examples/plugin`, for plugin authors, loads once its folder holds the programs and page
    /// the example leaves out.
    #[test]
    fn the_example_plugin_loads() {
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugin");
        let root = tempfile::tempdir().unwrap();
        let folder = root.path();
        for file in [MANIFEST_FILE, "schemas/settings.json"] {
            fs::create_dir_all(folder.join(file).parent().unwrap()).unwrap();
            fs::copy(example.join(file), folder.join(file)).unwrap();
        }
        let manifest = Manifest::parse(&fs::read(folder.join(MANIFEST_FILE)).unwrap()).unwrap();
        // Never run, so written plainly.
        for program in std::iter::once(&manifest.start[0])
            .chain(manifest.actions.iter().map(|action| &action.command[0]))
        {
            fs::create_dir_all(folder.join(program).parent().unwrap()).unwrap();
            fs::write(folder.join(program), "#!/bin/sh\n").unwrap();
            fs::set_permissions(folder.join(program), fs::Permissions::from_mode(0o755)).unwrap();
        }
        let (manifest, settings) = load(folder, None).unwrap();
        assert_eq!(manifest.name, "example-plugin");
        assert_eq!(
            settings,
            fs::read_to_string(example.join("schemas/settings.json")).unwrap()
        );
        assert!(manifest.action("send").unwrap().confirm);
        assert_eq!(
            manifest.execution.unwrap().section,
            "example-plugin",
            "Settings → Execution lists its jobs"
        );
    }

    #[test]
    fn an_action_runs_for_its_declared_time_or_pt_s_default() {
        let mut manifest = whooper_like();
        manifest["actions"][1]["timeout_seconds"] = 900.into();
        manifest["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "name": "status", "title": "Status",
                "description": "Prints status.", "command": ["bin/status"], "confirm": false }));
        manifest["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "name": "trends", "title": "Trends",
                "description": "Reads for minutes.", "command": ["bin/trends"], "confirm": false }));
        let manifest = parse(&manifest).unwrap();
        let limit = |name| {
            manifest
                .action(name)
                .unwrap()
                .time_limit()
                .unwrap()
                .as_secs()
        };
        assert_eq!(limit("submit"), 900, "declared");
        assert_eq!(limit("status"), 120, "an action PT runs on its own");
        assert_eq!(limit("get-settings"), 120, "an action PT runs on its own");
        assert_eq!(limit("trends"), 6 * 60 * 60, "any other action");

        // null: no limit, as for a backfill that runs as long as its date range needs.
        let mut unlimited = whooper_like();
        unlimited["actions"][1]["timeout_seconds"] = serde_json::Value::Null;
        let unlimited = parse(&unlimited).unwrap();
        assert_eq!(unlimited.action("submit").unwrap().time_limit(), None);
        // An action PT runs on its own and waits on can't go without one.
        let mut quick = whooper_like();
        quick["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "name": "status",
            "title": "Status", "description": "Prints status.", "command": ["bin/status"],
            "confirm": false, "timeout_seconds": null }));
        assert!(parse(&quick).unwrap_err().0.contains("timeout_seconds"));

        for seconds in [0, MAX_TIMEOUT_SECONDS + 1] {
            let mut manifest = whooper_like();
            manifest["actions"][1]["timeout_seconds"] = seconds.into();
            let error = parse(&manifest).unwrap_err();
            assert!(error.0.contains("timeout_seconds"), "{error}");
        }
    }

    #[test]
    fn a_page_speaks_protocol_2() {
        assert_eq!(parse(&whooper_like()).unwrap().page.protocol, 2);
    }

    #[test]
    fn a_page_opens_only_the_origins_it_declares() {
        assert!(parse(&whooper_like()).unwrap().page.open_urls.is_empty());
        let mut manifest = whooper_like();
        manifest["page"]["open_urls"] =
            serde_json::json!(["https://github.com", "https://git.example-1.test:8443"]);
        assert_eq!(
            parse(&manifest).unwrap().page.open_urls,
            vec!["https://github.com", "https://git.example-1.test:8443"]
        );
    }

    #[test]
    fn a_page_opens_files_only_in_the_folders_it_declares() {
        assert!(parse(&whooper_like()).unwrap().page.open_files.is_empty());
        let mut manifest = whooper_like();
        manifest["page"]["open_files"] = serde_json::json!(["runs", "exports/pdf"]);
        assert_eq!(
            parse(&manifest).unwrap().page.open_files,
            vec!["runs", "exports/pdf"]
        );
    }

    #[test]
    fn manifests_that_break_a_rule_are_refused_with_the_rule() {
        type Change = fn(&mut serde_json::Value);
        let cases: Vec<(&str, Change)> = vec![
            ("does not fit", |m| m["extra"] = "field".into()),
            ("does not fit", |m| {
                m["prerequisites"][0]["path"] = "/bin".into()
            }),
            ("version 1", |m| m["manifest_version"] = 2.into()),
            ("lowercase letter", |m| m["name"] = "Fixture".into()),
            ("lowercase letter", |m| m["name"] = "../escape".into()),
            ("three numbers", |m| m["version"] = "1.2".into()),
            ("three numbers", |m| m["version"] = "1.2.x".into()),
            ("names no command", |m| m["start"] = serde_json::json!([])),
            ("inside the plugin's folder", |m| {
                m["start"] = serde_json::json!(["../run"])
            }),
            ("inside the plugin's folder", |m| {
                m["start"] = serde_json::json!(["/bin/sh"])
            }),
            ("inside the plugin's folder", |m| {
                m["start"] = serde_json::json!(["./run"])
            }),
            ("inside the plugin's folder", |m| {
                m["settings"] = "../settings.json".into()
            }),
            ("program name", |m| {
                m["prerequisites"][0]["command"] = "bin/gh".into()
            }),
            ("folder of its own", |m| {
                m["page"]["entry"] = "index.html".into()
            }),
            ("inside the plugin's folder", |m| {
                m["page"]["entry"] = "page/../index.html".into()
            }),
            ("page protocol 2", |m| m["page"]["protocol"] = 0.into()),
            ("page protocol 2", |m| m["page"]["protocol"] = 1.into()),
            ("page protocol 2", |m| m["page"]["protocol"] = 3.into()),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["http://github.com"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://github.com/"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://github.com/org"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://GitHub.com"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://user@github.com"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://github.com:443"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://github..com"])
            }),
            ("https origin", |m| {
                m["page"]["open_urls"] = serde_json::json!(["https://"])
            }),
            ("twice", |m| {
                m["page"]["open_urls"] =
                    serde_json::json!(["https://github.com", "https://github.com"])
            }),
            ("inside the plugin's state folder", |m| {
                m["page"]["open_files"] = serde_json::json!([""])
            }),
            ("inside the plugin's state folder", |m| {
                m["page"]["open_files"] = serde_json::json!(["/Users"])
            }),
            ("inside the plugin's state folder", |m| {
                m["page"]["open_files"] = serde_json::json!(["runs/.."])
            }),
            ("inside the plugin's state folder", |m| {
                m["page"]["open_files"] = serde_json::json!(["../monopole"])
            }),
            ("inside the plugin's state folder", |m| {
                m["page"]["open_files"] = serde_json::json!(["./runs"])
            }),
            ("twice", |m| {
                m["page"]["open_files"] = serde_json::json!(["runs", "runs"])
            }),
            ("two actions", |m| {
                let copy = m["actions"][0].clone();
                m["actions"].as_array_mut().unwrap().push(copy);
            }),
            ("action name", |m| m["actions"][1]["name"] = "Submit".into()),
            ("needs a get-settings action", |m| {
                m["actions"].as_array_mut().unwrap().remove(0);
            }),
        ];
        for (expected, change) in cases {
            let mut manifest = whooper_like();
            change(&mut manifest);
            let error = parse(&manifest).unwrap_err();
            assert!(error.0.contains(expected), "{expected}: {error}");
        }
    }

    /// The fixture with a `status` key in format 2: two groups and one row action.
    fn with_status() -> serde_json::Value {
        let mut manifest = whooper_like();
        manifest["actions"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "name": "rerun", "title": "Rerun", "description": "Runs it again.",
                "command": ["bin/rerun"], "confirm": false
            }));
        manifest["status"] = serde_json::json!({
            "format": 2,
            "groups": [
                { "id": "failed", "title": "Run failed", "needs_you": true, "order": 1 },
                { "id": "done", "title": "Done", "needs_you": false, "order": 2 }
            ],
            "item_actions": ["rerun", "submit"]
        });
        manifest
    }

    #[test]
    fn a_status_key_declares_the_groups_and_row_actions() {
        assert_eq!(parse(&whooper_like()).unwrap().status, None);
        let status = parse(&with_status()).unwrap().status.unwrap();
        assert_eq!(status.format, 2);
        assert_eq!(
            status.groups,
            vec![
                StatusGroup {
                    id: "failed".into(),
                    title: "Run failed".into(),
                    needs_you: true,
                    order: 1,
                },
                StatusGroup {
                    id: "done".into(),
                    title: "Done".into(),
                    needs_you: false,
                    order: 2,
                },
            ]
        );
        assert_eq!(status.item_actions, vec!["rerun", "submit"]);
        let mut no_actions = with_status();
        no_actions["status"]
            .as_object_mut()
            .unwrap()
            .remove("item_actions");
        assert!(
            parse(&no_actions)
                .unwrap()
                .status
                .unwrap()
                .item_actions
                .is_empty()
        );
    }

    #[test]
    fn status_keys_that_break_a_rule_are_refused_with_the_rule() {
        type Change = fn(&mut serde_json::Value);
        let cases: Vec<(&str, Change)> = vec![
            ("does not fit", |m| m["status"]["extra"] = true.into()),
            ("does not fit", |m| {
                m["status"]["groups"][0]["color"] = "red".into()
            }),
            ("does not fit", |m| {
                m["status"]["groups"][1]["folded"] = true.into()
            }),
            ("does not fit", |m| {
                m["status"]["groups"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("needs_you");
            }),
            ("status format 2", |m| m["status"]["format"] = 1.into()),
            ("declares no group", |m| {
                m["status"]["groups"] = serde_json::json!([])
            }),
            ("lowercase letter", |m| {
                m["status"]["groups"][0]["id"] = "Failed".into()
            }),
            ("lowercase letter", |m| {
                m["status"]["groups"][0]["id"] = "run_failed".into()
            }),
            ("two status groups", |m| {
                m["status"]["groups"][1]["id"] = "failed".into()
            }),
            ("has no title", |m| {
                m["status"]["groups"][0]["title"] = " ".into()
            }),
            ("not one of the manifest's actions", |m| {
                m["status"]["item_actions"] = serde_json::json!(["delete"])
            }),
            ("twice", |m| {
                m["status"]["item_actions"] = serde_json::json!(["rerun", "rerun"])
            }),
        ];
        for (expected, change) in cases {
            let mut manifest = with_status();
            change(&mut manifest);
            let error = parse(&manifest).unwrap_err();
            assert!(error.0.contains(expected), "{expected}: {error}");
        }
    }

    /// The fixture with an `execution` block: two jobs, one local only, and one setting.
    fn with_execution() -> serde_json::Value {
        let mut manifest = whooper_like();
        manifest["execution"] = serde_json::json!({
            "section": "fixture-agent",
            "jobs": [
                { "key": "review", "label": "Reviews" },
                { "key": "ask", "label": "Asks", "local_only": true }
            ],
            "settings": [{ "key": "review_image", "label": "Image for reviews" }]
        });
        manifest
    }

    #[test]
    fn an_execution_block_declares_where_jobs_run() {
        assert_eq!(parse(&whooper_like()).unwrap().execution, None);
        let execution = parse(&with_execution()).unwrap().execution.unwrap();
        assert_eq!(execution.section, "fixture-agent");
        assert_eq!(
            execution.jobs,
            vec![
                ExecutionJob {
                    key: "review".into(),
                    label: "Reviews".into(),
                    local_only: false,
                },
                ExecutionJob {
                    key: "ask".into(),
                    label: "Asks".into(),
                    local_only: true,
                },
            ]
        );
        assert_eq!(
            execution.settings,
            vec![ExecutionSetting {
                key: "review_image".into(),
                label: "Image for reviews".into(),
            }]
        );
        let mut no_settings = with_execution();
        no_settings["execution"]
            .as_object_mut()
            .unwrap()
            .remove("settings");
        assert!(
            parse(&no_settings)
                .unwrap()
                .execution
                .unwrap()
                .settings
                .is_empty()
        );
    }

    #[test]
    fn execution_blocks_that_break_a_rule_are_refused_with_the_rule() {
        type Change = fn(&mut serde_json::Value);
        let cases: Vec<(&str, Change)> = vec![
            ("does not fit", |m| m["execution"]["extra"] = true.into()),
            ("does not fit", |m| {
                m["execution"]["jobs"][0]["editable"] = true.into()
            }),
            ("does not fit", |m| {
                m["execution"].as_object_mut().unwrap().remove("section");
            }),
            ("lowercase letter", |m| {
                m["execution"]["section"] = "Fixture".into()
            }),
            ("lowercase letter", |m| {
                m["execution"]["section"] = "fixture.agent".into()
            }),
            ("eevee's own", |m| {
                m["execution"]["section"] = "providers".into()
            }),
            ("eevee's own", |m| {
                m["execution"]["section"] = "default".into()
            }),
            ("Prompting Time's own", |m| {
                m["execution"]["section"] = "prompting-time".into()
            }),
            ("declares no job", |m| {
                m["execution"]["jobs"] = serde_json::json!([])
            }),
            ("lowercase letters, digits, and underscores", |m| {
                m["execution"]["jobs"][0]["key"] = "draft-calls".into()
            }),
            ("lowercase letters, digits, and underscores", |m| {
                m["execution"]["settings"][0]["key"] = "Image".into()
            }),
            ("product's default", |m| {
                m["execution"]["jobs"][0]["key"] = "default".into()
            }),
            ("product's default", |m| {
                m["execution"]["settings"][0]["key"] = "default".into()
            }),
            ("twice", |m| {
                m["execution"]["jobs"][1]["key"] = "review".into()
            }),
            ("twice", |m| {
                m["execution"]["settings"][0]["key"] = "ask".into()
            }),
            ("has no label", |m| {
                m["execution"]["jobs"][0]["label"] = " ".into()
            }),
            ("has no label", |m| {
                m["execution"]["settings"][0]["label"] = "".into()
            }),
        ];
        for (expected, change) in cases {
            let mut manifest = with_execution();
            change(&mut manifest);
            let error = parse(&manifest).unwrap_err();
            assert!(error.0.contains(expected), "{expected}: {error}");
        }
    }
}
