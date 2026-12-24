// A plugin's settings file, read and saved through its schema (`settings::Schema`).

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Barrier};

use prompting_time_plugin::settings::{FILE, Schema};
use serde_json::{Map, Value, json};

const SCHEMA: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "poll_minutes": { "type": "integer", "minimum": 5, "default": 15 },
    "ai": { "type": "string", "enum": ["claude", "codex"], "default": "claude" },
    "folder": { "type": "string", "default": "" },
    "words": { "type": "array", "items": { "type": "string" } }
  }
}"#;
const HEADER: &str = "# Example's settings.\n";

fn schema() -> Schema {
    Schema::new(SCHEMA, HEADER)
}

fn file(state: &Path) -> String {
    fs::read_to_string(state.join(FILE)).unwrap()
}

#[test]
fn a_missing_file_reads_as_the_schemas_defaults() {
    let state = tempfile::tempdir().unwrap();
    let expected = json!({"poll_minutes": 15, "ai": "claude", "folder": ""});
    assert_eq!(schema().read(state.path()).unwrap(), expected);
    assert_eq!(schema().defaults(), expected);
    assert!(!state.path().join(FILE).exists());
}

#[test]
fn the_first_save_writes_the_header_and_only_its_owner_reads_the_file() {
    let state = tempfile::tempdir().unwrap();
    let saved = schema()
        .save(state.path(), r#"{"poll_minutes": 30}"#)
        .unwrap();
    assert_eq!(
        saved,
        json!({"poll_minutes": 30, "ai": "claude", "folder": ""})
    );
    assert_eq!(file(state.path()), format!("{HEADER}poll_minutes = 30\n"));
    let mode = fs::metadata(state.path().join(FILE))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn a_save_changes_only_its_keys_and_keeps_comments() {
    let state = tempfile::tempdir().unwrap();
    let text = "# Mine.\n# How often.\npoll_minutes = 30 # half an hour\nai = \"codex\"\n";
    fs::write(state.path().join(FILE), text).unwrap();
    schema().save(state.path(), r#"{"ai": "claude"}"#).unwrap();
    assert_eq!(
        file(state.path()),
        "# Mine.\n# How often.\npoll_minutes = 30 # half an hour\nai = \"claude\"\n"
    );
}

#[test]
fn a_save_the_schema_refuses_changes_nothing() {
    let state = tempfile::tempdir().unwrap();
    fs::write(state.path().join(FILE), "poll_minutes = 30\n").unwrap();
    for (changes, says) in [
        (
            r#"{"poll_minutes": 2}"#,
            "poll_minutes: 2 is less than the minimum of 5",
        ),
        (r#"{"ai": "cursor"}"#, "ai: "),
        (r#"{"colour": "red"}"#, "colour"),
        (r#"{"poll_minutes": 12.5}"#, "poll_minutes"),
        (r#"["poll_minutes"]"#, "one JSON object"),
        ("{", "not JSON"),
    ] {
        let refused = schema().save(state.path(), changes).unwrap_err();
        assert!(refused.contains(says), "{changes}: {refused}");
        assert_eq!(file(state.path()), "poll_minutes = 30\n");
    }
}

#[test]
fn a_file_the_schema_refuses_is_an_error_naming_it() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join(FILE);
    for (text, says) in [
        (
            "poll_minutes = 2\n",
            "poll_minutes: 2 is less than the minimum of 5",
        ),
        ("poll_minutes = \"often\"\n", "poll_minutes: "),
        ("[poll_minutes]\nevery = 2\n", "poll_minutes: "),
        ("poll_minutes = \n", "can't parse"),
    ] {
        fs::write(&path, text).unwrap();
        let refused = schema().read(state.path()).unwrap_err();
        assert!(refused.contains(&path.display().to_string()), "{refused}");
        assert!(refused.contains(says), "{text}: {refused}");
        // A save refuses it too, rather than write next to a value the schema refuses.
        assert!(schema().save(state.path(), r#"{"ai": "codex"}"#).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }
}

#[test]
fn a_number_with_no_fraction_reads_and_saves_as_that_integer() {
    let state = tempfile::tempdir().unwrap();
    fs::write(state.path().join(FILE), "poll_minutes = 30.0\n").unwrap();
    assert_eq!(
        schema().read(state.path()).unwrap()["poll_minutes"],
        json!(30)
    );
    let saved = schema()
        .save(state.path(), r#"{"poll_minutes": 45.0}"#)
        .unwrap();
    assert!(saved["poll_minutes"].is_i64());
    assert_eq!(file(state.path()), "poll_minutes = 45\n");
}

/// Trims `folder` and each of `words`, dropping blank ones, and refuses `codex` without words.
fn tidy(values: &mut Map<String, Value>) -> Result<(), String> {
    let folder = values["folder"].as_str().unwrap().trim().to_owned();
    values.insert("folder".into(), json!(folder));
    if let Some(words) = values.get("words") {
        let words: Vec<&str> = (words.as_array().unwrap().iter())
            .map(|word| word.as_str().unwrap().trim())
            .filter(|word| !word.is_empty())
            .collect();
        values.insert("words".into(), json!(words));
    }
    if values["ai"] == "codex" && values.get("words").is_none_or(|words| words == &json!([])) {
        return Err("ai: codex needs words".into());
    }
    Ok(())
}

#[test]
fn the_plugins_check_tidies_what_it_saves_and_refuses_what_the_schema_allows() {
    let state = tempfile::tempdir().unwrap();
    let schema = schema().with_check(tidy);
    let saved = schema
        .save(
            state.path(),
            r#"{"folder": "  /tmp/x ", "words": [" a", "", "b "]}"#,
        )
        .unwrap();
    assert_eq!(saved["folder"], "/tmp/x");
    assert_eq!(saved["words"], json!(["a", "b"]));
    assert_eq!(
        file(state.path()),
        format!("{HEADER}folder = \"/tmp/x\"\nwords = [\"a\", \"b\"]\n")
    );

    // The check sees the settings with the file's values and the defaults, not the change alone.
    schema.save(state.path(), r#"{"ai": "codex"}"#).unwrap();
    let refused = schema.save(state.path(), r#"{"words": []}"#).unwrap_err();
    assert_eq!(refused, "ai: codex needs words");

    // A file the check refuses is an error naming it; one it tidies reads tidied.
    fs::write(state.path().join(FILE), "ai = \"codex\"\n").unwrap();
    let refused = schema.read(state.path()).unwrap_err();
    assert!(refused.ends_with(": ai: codex needs words"), "{refused}");
    fs::write(state.path().join(FILE), "folder = \" /tmp/y\"\n").unwrap();
    assert_eq!(schema.read(state.path()).unwrap()["folder"], "/tmp/y");
}

/// Two programs saving different keys at once, such as Prompting Time's Settings tab and a
/// terminal, each keep their change, the first save, which makes the file, included.
#[test]
fn saves_at_once_keep_each_others_changes() {
    let schema = Arc::new(schema());
    for round in 0..20 {
        // A new folder each round, so the first saves race to make the file too.
        let state = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let minutes = 5 + round;
        let folder = format!("/tmp/{round}");
        let saves: Vec<_> = [
            format!(r#"{{"poll_minutes": {minutes}}}"#),
            format!(r#"{{"folder": "{folder}"}}"#),
        ]
        .into_iter()
        .map(|changes| {
            let (schema, barrier, state) =
                (schema.clone(), barrier.clone(), state.path().to_owned());
            std::thread::spawn(move || {
                barrier.wait();
                schema.save(&state, &changes).unwrap();
            })
        })
        .collect();
        for save in saves {
            save.join().unwrap();
        }
        let values = schema.read(state.path()).unwrap();
        assert_eq!(values["poll_minutes"], json!(minutes), "round {round}");
        assert_eq!(values["folder"], json!(folder), "round {round}");
        assert!(file(state.path()).starts_with(HEADER));
    }
}

const NESTED: &str = r#"{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "jobs": {
      "type": "object",
      "additionalProperties": false,
      "required": ["draft", "judge"],
      "properties": {
        "draft": { "type": "string", "enum": ["claude", "codex"], "default": "claude" },
        "judge": { "type": "string", "enum": ["claude", "codex"], "default": "claude" }
      }
    }
  }
}"#;

#[test]
fn a_tables_change_merges_with_its_other_members_and_defaults() {
    let state = tempfile::tempdir().unwrap();
    let nested = Schema::new(NESTED, HEADER);
    assert_eq!(
        nested.read(state.path()).unwrap(),
        json!({"jobs": {"draft": "claude", "judge": "claude"}})
    );
    fs::write(state.path().join(FILE), "[jobs]\njudge = \"codex\"\n").unwrap();
    // The Settings tab sends only the member that changed.
    let saved = nested
        .save(state.path(), r#"{"jobs": {"draft": "codex"}}"#)
        .unwrap();
    assert_eq!(saved, json!({"jobs": {"draft": "codex", "judge": "codex"}}));
    assert_eq!(
        file(state.path()),
        "[jobs]\njudge = \"codex\"\ndraft = \"codex\"\n"
    );
}

fn drop_blank_folder(values: &mut Map<String, Value>) -> Result<(), String> {
    if values.get("folder").and_then(Value::as_str) == Some("  ") {
        values.remove("folder");
    }
    Ok(())
}

#[test]
fn a_key_the_plugins_check_removes_is_removed_from_the_file() {
    let state = tempfile::tempdir().unwrap();
    fs::write(
        state.path().join(FILE),
        "folder = \"/data\"\npoll_minutes = 30\n",
    )
    .unwrap();
    let checked = schema().with_check(drop_blank_folder);
    let saved = checked.save(state.path(), r#"{"folder": "  "}"#).unwrap();
    assert_eq!(
        saved,
        json!({"poll_minutes": 30, "ai": "claude", "folder": ""})
    );
    assert_eq!(file(state.path()), "poll_minutes = 30\n");
}

#[test]
fn a_null_removes_the_key_so_it_takes_its_default_again() {
    let state = tempfile::tempdir().unwrap();
    fs::write(
        state.path().join(FILE),
        "poll_minutes = 30\nai = \"codex\"\n",
    )
    .unwrap();
    let saved = schema()
        .save(state.path(), r#"{"poll_minutes": null}"#)
        .unwrap();
    assert_eq!(saved["poll_minutes"], 15);
    assert_eq!(file(state.path()), "ai = \"codex\"\n");
}

const OPTIONAL_TABLE: &str = r#"{
  "type": "object",
  "properties": {
    "poll_minutes": { "type": "integer", "default": 15 },
    "proxy": {
      "type": "object",
      "required": ["host"],
      "properties": {
        "host": { "type": "string" },
        "port": { "type": "integer", "default": 8080 }
      }
    }
  }
}"#;

#[test]
fn an_optional_table_the_file_leaves_out_stays_out() {
    let state = tempfile::tempdir().unwrap();
    let optional = Schema::new(OPTIONAL_TABLE, HEADER);
    assert_eq!(
        optional.read(state.path()).unwrap(),
        json!({"poll_minutes": 15})
    );
    let saved = optional
        .save(state.path(), r#"{"proxy": {"host": "example.com"}}"#)
        .unwrap();
    assert_eq!(
        saved,
        json!({"poll_minutes": 15, "proxy": {"host": "example.com", "port": 8080}})
    );
}

#[test]
fn a_required_setting_with_no_default_keeps_the_others_defaults() {
    let required = Schema::new(
        r#"{
          "type": "object",
          "required": ["token"],
          "properties": {
            "token": { "type": "string" },
            "poll_minutes": { "type": "integer", "default": 15 }
          }
        }"#,
        HEADER,
    );
    assert_eq!(required.defaults(), json!({"poll_minutes": 15}));
}
