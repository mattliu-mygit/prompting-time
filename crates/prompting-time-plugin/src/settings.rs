//! A plugin's `get-settings` and `save-settings`: its settings in `<state folder>/settings.toml`
//! ([`FILE`]), checked against the settings JSON Schema its manifest names, from which Prompting
//! Time draws its Settings form.
//!
//! - A key the file leaves out takes its property's `default` in the schema, and a member a
//!   table leaves out its own property's, however deep.
//! - Every read and every save is checked against the schema, then by the plugin's own check
//!   ([`Schema::with_check`]), if it has one; a refusal names each problem, such as
//!   `poll_minutes: 2 is less than the minimum of 5`.
//! - A number with no fraction, such as `100.0`, reads as that integer: JSON Schema counts it as
//!   an integer, so the schema accepts it, and `serde_json`'s `as_i64` and `as_u64` would not.
//! - A null in a save, as the Settings tab sends for a field it emptied, removes the key from the
//!   file, so it takes its default again.
//! - A save changes only the keys it is given, keeping the file's comments and every other line
//!   (`eevee_os::settings`). Of two saves at once, such as from Prompting Time and a terminal,
//!   neither loses the other's change; of two changes to one key, the later wins.
//! - The first save writes a file that starts with the plugin's header line, a comment saying
//!   what the file is, and only its owner may read it (`0o600`).
//!
//! ```no_run
//! # use std::{path::Path, sync::LazyLock};
//! use prompting_time_plugin::settings::Schema;
//!
//! /// The schema the manifest's `settings` names, such as `schemas/settings.json`.
//! const SCHEMA: &str = include_str!("../../../examples/plugin/schemas/settings.json");
//! const HEADER: &str =
//!     "# Example's settings. Prompting Time's Settings tab saves changes here and keeps your comments.\n";
//! static SETTINGS: LazyLock<Schema> = LazyLock::new(|| Schema::new(SCHEMA, HEADER));
//!
//! # let state = Path::new("/tmp/example");
//! let values = SETTINGS.read(state)?; // get-settings prints these
//! let saved = SETTINGS.save(state, r#"{"poll_minutes": 30}"#)?; // save-settings
//! # Ok::<(), String>(())
//! ```

use std::path::Path;

use eevee_os::settings::Settings;
use jsonschema::Validator;
use serde_json::{Map, Value};

/// The settings file's name in the plugin's state folder.
pub const FILE: &str = "settings.toml";

/// A check a plugin makes beyond its schema, on the settings with their defaults once the schema
/// has accepted them, so it may rely on each value's type. It may also tidy them, such as trim a
/// path: what it leaves is what a read returns and a save writes. An `Err` refuses them, with the
/// reason, which should start with the key it is about, as the schema's problems do.
pub type Check = fn(&mut Map<String, Value>) -> Result<(), String>;

/// A plugin's settings schema, the header its settings file starts with, and its own check.
pub struct Schema {
    json: Value,
    validator: Validator,
    header: String,
    check: Check,
}

impl Schema {
    /// The settings `schema_json`, a JSON Schema whose `properties` are the settings, describes;
    /// `header` is the first line of a file the first save makes, a TOML comment ending in a line
    /// break. Panics when `schema_json` isn't a JSON Schema: a plugin includes it with its code,
    /// so its tests find that.
    pub fn new(schema_json: &str, header: &str) -> Schema {
        let json: Value =
            serde_json::from_str(schema_json).expect("the settings schema should be JSON");
        let validator =
            jsonschema::validator_for(&json).expect("the settings schema should be a JSON Schema");
        Schema {
            json,
            validator,
            header: header.to_owned(),
            check: |_| Ok(()),
        }
    }

    /// The same schema, with `check` run after it on every read and save.
    pub fn with_check(self, check: Check) -> Schema {
        Schema { check, ..self }
    }

    /// The schema as JSON.
    pub fn json(&self) -> &Value {
        &self.json
    }

    /// The settings when the file sets none: each property's `default`, as one JSON object.
    pub fn defaults(&self) -> Value {
        Value::Object(self.with_defaults(&Value::Null))
    }

    /// The settings in `<state>/settings.toml` with the schema's defaults, as one JSON object, for
    /// `get-settings` and for the plugin to run with. A file that doesn't parse, or settings the
    /// schema or the check refuses, are an error naming the file.
    pub fn read(&self, state: &Path) -> Result<Value, String> {
        let path = state.join(FILE);
        let file = Settings::read(&path).map_err(|error| error.to_string())?;
        let mut values = self.with_defaults(&file.json());
        self.checked(&mut values)
            .map_err(|problems| format!("{}: {problems}", path.display()))?;
        Ok(Value::Object(values))
    }

    /// Saves `changes_json`, the settings to change as one JSON object, such as
    /// `{"poll_minutes": 15}`, for `save-settings`, once the settings they give fit the schema
    /// and the check; returns the settings saved, as [`Schema::read`] would. A value the check
    /// tidies is saved tidied.
    pub fn save(&self, state: &Path, changes_json: &str) -> Result<Value, String> {
        let changes: Value = serde_json::from_str(changes_json)
            .map_err(|error| format!("the settings are not JSON: {error}"))?;
        let Value::Object(changes) = changes else {
            return Err("the settings must be one JSON object".into());
        };
        let path = state.join(FILE);
        let mut file = Settings::read(&path).map_err(|error| error.to_string())?;
        // Set first, so a table's change, such as `{"jobs": {"draft": "codex"}}` from the
        // Settings tab, merges with the table's other members before the check sees it.
        file.set(&[], &whole(&Value::Object(changes.clone())))?;
        let mut values = self.with_defaults(&file.json());
        let unchecked = values.clone();
        self.checked(&mut values)?;
        // What the check tidied among the changed keys is saved tidied; a key it removed is
        // removed from the file, so it takes its default.
        let tidied: Map<String, Value> = (changes.keys())
            .filter(|key| values.get(*key) != unchecked.get(*key))
            .map(|key| (key.clone(), values.get(key).cloned().unwrap_or(Value::Null)))
            .collect();
        if !tidied.is_empty() {
            file.set(&[], &Value::Object(tidied))?;
        }
        // The first save writes a file that says what it is; when another save made one
        // meanwhile, this one saves to it as to any other.
        let made = !path.exists()
            && eevee_os::fs::write_new(&path, format!("{}{file}", self.header).as_bytes(), 0o600)
                .is_ok();
        if !made {
            // Checked again as the file is when saving, with what another save changed.
            file.save(&path, |values| {
                self.checked(&mut self.with_defaults(values)).map(|_| ())
            })
            .map_err(|error| error.to_string())?;
        }
        let mut saved = self.with_defaults(&file.json());
        self.checked(&mut saved)?;
        Ok(Value::Object(saved))
    }

    /// The schema's defaults under `file`'s values, a table's members over its own properties'
    /// defaults however deep, each number passed through [`whole`]. A value the schema doesn't
    /// allow, such as a date (its TOML text), is refused by the check.
    fn with_defaults(&self, file: &Value) -> Map<String, Value> {
        // The settings themselves are a table that is always there, even with no file, so the rule
        // for a table the file leaves out applies only to tables inside them.
        let none = Value::Object(Map::new());
        let file = if file.is_object() { file } else { &none };
        match filled(&self.json, Some(file)) {
            Some(Value::Object(values)) => values,
            _ => Map::new(),
        }
    }

    /// Refuses `values` unless they fit the schema, naming each problem, such as
    /// `poll_minutes: 2 is less than the minimum of 5`, then runs the plugin's check on them.
    fn checked(&self, values: &mut Map<String, Value>) -> Result<(), String> {
        let instance = Value::Object(values.clone());
        let problems: Vec<String> = (self.validator.iter_errors(&instance))
            .map(|error| {
                let path = error.instance_path().to_string();
                match path.trim_start_matches('/') {
                    "" => error.to_string(),
                    key => format!("{key}: {error}"),
                }
            })
            .collect();
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        (self.check)(values)
    }
}

/// `value` over what `schema` gives when it is missing: for a table whose schema has
/// `properties`, its members over theirs, however deep; else `value`, or the schema's `default`
/// when it is missing, or nothing. Numbers pass through [`whole`].
fn filled(schema: &Value, value: Option<&Value>) -> Option<Value> {
    let properties = schema.get("properties").and_then(Value::as_object);
    let default = schema.get("default");
    let Some(properties) = properties else {
        return value.or(default).map(whole);
    };
    let mut table = match default {
        Some(Value::Object(members)) => members.clone(),
        _ => (properties.iter())
            .filter_map(|(key, property)| Some((key.clone(), filled(property, None)?)))
            .collect(),
    };
    match value {
        Some(Value::Object(members)) => {
            for (key, member) in members {
                let property = properties.get(key).unwrap_or(&Value::Null);
                if let Some(member) = filled(property, Some(member)) {
                    table.insert(key.clone(), member);
                }
            }
        }
        Some(other) => return Some(whole(other)),
        // A table the file leaves out, with no default of its own, is made from its members'
        // defaults only when they give every member it requires; else it stays out, as an
        // optional table the user hasn't set.
        None if default.is_none() && (table.is_empty() || !has_required(schema, &table)) => {
            return None;
        }
        None => {}
    }
    Some(Value::Object(table))
}

/// Whether `table` has every member `schema` requires.
fn has_required(schema: &Value, table: &Map<String, Value>) -> bool {
    (schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten())
    .filter_map(Value::as_str)
    .all(|member| table.contains_key(member))
}

/// `value` with every number with no fraction, such as `100.0`, that an `i64` holds exactly made
/// that integer, however deep in arrays and tables.
fn whole(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(whole).collect()),
        Value::Object(members) => Value::Object(
            (members.iter())
                .map(|(key, member)| (key.clone(), whole(member)))
                .collect(),
        ),
        _ => match value.as_f64() {
            Some(number)
                if !value.is_i64()
                    && !value.is_u64()
                    && number.fract() == 0.0
                    && number.abs() < 9.0e15 =>
            {
                Value::from(number as i64)
            }
            _ => value.clone(),
        },
    }
}
