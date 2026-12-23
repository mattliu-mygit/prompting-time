// The schemas in docs/ that plugins write to: the manifest's, which must accept what Prompting Time
// reads and refuse what it refuses where a schema can say so, and status format 2's, which must
// accept the fields Prompting Time ignores. Each is read as prompting-time-plugin bundles it for
// plugins' own tests.

use prompting_time_core::plugins::{Manifest, Need};
use prompting_time_plugin::schemas;
use serde_json::{Value, json};

fn validator(schema: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&serde_json::from_str(schema).unwrap()).unwrap()
}

fn manifest() -> Value {
    json!({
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
        "page": { "entry": "page/dist/index.html", "protocol": 2,
                  "open_urls": ["https://github.com", "https://git.example.test:8443"],
                  "open_files": ["runs", "exports/pdf"] },
        "status": {
            "format": 2,
            "groups": [{ "id": "failed", "title": "Run failed", "needs_you": true, "order": 1 }],
            "item_actions": ["rerun"]
        },
        "settings": "schemas/settings.json",
        "needs_forge_key": true,
        "needs": ["machine_storage"],
        "execution": {
            "section": "fixture-agent",
            "jobs": [
                { "key": "draft_calls", "label": "Draft calls" },
                { "key": "ask", "label": "Asks", "local_only": true }
            ],
            "settings": [{ "key": "calls_image", "label": "Image for draft calls" }]
        },
        "actions": [
            { "name": "get-settings", "title": "Read settings", "description": "Prints them.",
              "command": ["bin/settings", "get"], "confirm": false },
            { "name": "rerun", "title": "Rerun", "description": "Runs it again.",
              "command": ["bin/rerun"], "confirm": false, "timeout_seconds": 600 }
        ]
    })
}

#[test]
fn the_manifest_schema_agrees_with_what_prompting_time_reads() {
    let schema = validator(schemas::MANIFEST);
    let parses = |value: &Value| Manifest::parse(&serde_json::to_vec(value).unwrap()).is_ok();
    let valid = manifest();
    assert!(schema.is_valid(&valid));
    assert!(parses(&valid));
    let mut no_execution = manifest();
    no_execution.as_object_mut().unwrap().remove("execution");
    assert!(
        schema.is_valid(&no_execution) && parses(&no_execution),
        "execution is optional"
    );
    let mut no_execution_settings = manifest();
    no_execution_settings["execution"]
        .as_object_mut()
        .unwrap()
        .remove("settings");
    assert!(
        schema.is_valid(&no_execution_settings) && parses(&no_execution_settings),
        "execution settings are optional"
    );
    let reads = |value: &Value| Manifest::parse(&serde_json::to_vec(value).unwrap()).unwrap();
    assert!(reads(&valid).needs_forge_key);
    let mut no_forge_key = manifest();
    no_forge_key
        .as_object_mut()
        .unwrap()
        .remove("needs_forge_key");
    assert!(
        schema.is_valid(&no_forge_key) && !reads(&no_forge_key).needs_forge_key,
        "needs_forge_key is optional and false when left out"
    );
    assert_eq!(
        reads(&valid).needs(),
        [Need::MachineStorage, Need::ForgeKey].into(),
        "needs_forge_key joins needs"
    );
    let mut no_needs = manifest();
    no_needs.as_object_mut().unwrap().remove("needs");
    assert!(
        schema.is_valid(&no_needs) && reads(&no_needs).needs.is_empty(),
        "needs is optional and empty when left out"
    );
    let mut unlimited = manifest();
    unlimited["actions"][1]["timeout_seconds"] = Value::Null;
    assert!(
        schema.is_valid(&unlimited) && parses(&unlimited),
        "no time limit on another action"
    );

    type Change = fn(&mut Value);
    let refused: Vec<(&str, Change)> = vec![
        ("an extra field", |m| m["extra"] = true.into()),
        ("manifest version 2", |m| m["manifest_version"] = 2.into()),
        ("an uppercase name", |m| m["name"] = "Fixture".into()),
        ("a two-part version", |m| m["version"] = "1.2".into()),
        ("no start command", |m| m["start"] = json!([])),
        ("an entry at the plugin's top", |m| {
            m["page"]["entry"] = "index.html".into()
        }),
        ("an absolute entry", |m| {
            m["page"]["entry"] = "/page/index.html".into()
        }),
        ("page protocol 1", |m| m["page"]["protocol"] = 1.into()),
        ("an http origin to open", |m| {
            m["page"]["open_urls"] = json!(["http://github.com"])
        }),
        ("an origin to open with a path", |m| {
            m["page"]["open_urls"] = json!(["https://github.com/org"])
        }),
        ("an origin to open with a trailing slash", |m| {
            m["page"]["open_urls"] = json!(["https://github.com/"])
        }),
        ("an origin to open with port 443", |m| {
            m["page"]["open_urls"] = json!(["https://github.com:443"])
        }),
        ("an uppercase origin to open", |m| {
            m["page"]["open_urls"] = json!(["https://GitHub.com"])
        }),
        ("a repeated origin to open", |m| {
            m["page"]["open_urls"] = json!(["https://github.com", "https://github.com"])
        }),
        ("an absolute folder to open files in", |m| {
            m["page"]["open_files"] = json!(["/Users"])
        }),
        (
            "a folder to open files in that leaves the state folder",
            |m| m["page"]["open_files"] = json!(["runs/../.."]),
        ),
        ("a folder to open files in that starts with .", |m| {
            m["page"]["open_files"] = json!(["./runs"])
        }),
        ("an empty folder to open files in", |m| {
            m["page"]["open_files"] = json!([""])
        }),
        ("a repeated folder to open files in", |m| {
            m["page"]["open_files"] = json!(["runs", "runs"])
        }),
        ("a folder to open files in that ends with /", |m| {
            m["page"]["open_files"] = json!(["runs/"])
        }),
        ("a folder to open files in that ends with /.", |m| {
            m["page"]["open_files"] = json!(["runs/."])
        }),
        ("a folder to open files in with an inner .", |m| {
            m["page"]["open_files"] = json!(["runs/./old"])
        }),
        ("a prerequisite path", |m| {
            m["prerequisites"][0]["command"] = "bin/gh".into()
        }),
        ("status format 1", |m| m["status"]["format"] = 1.into()),
        ("no status groups", |m| m["status"]["groups"] = json!([])),
        ("an underscore group", |m| {
            m["status"]["groups"][0]["id"] = "run_failed".into()
        }),
        ("a blank group title", |m| {
            m["status"]["groups"][0]["title"] = " ".into()
        }),
        ("a repeated item action", |m| {
            m["status"]["item_actions"] = json!(["rerun", "rerun"])
        }),
        ("an uppercase action", |m| {
            m["actions"][1]["name"] = "Rerun".into()
        }),
        ("an action without confirm", |m| {
            m["actions"][1].as_object_mut().unwrap().remove("confirm");
        }),
        ("a special action marked confirm", |m| {
            m["actions"][0]["confirm"] = true.into()
        }),
        ("a time limit of 0 seconds", |m| {
            m["actions"][1]["timeout_seconds"] = 0.into()
        }),
        ("a time limit over a day", |m| {
            m["actions"][1]["timeout_seconds"] = 86401.into()
        }),
        ("a fractional time limit", |m| {
            m["actions"][1]["timeout_seconds"] = 1.5.into()
        }),
        ("no time limit on get-settings, which PT waits on", |m| {
            m["actions"][0]["timeout_seconds"] = Value::Null
        }),
        ("an extra execution field", |m| {
            m["execution"]["extra"] = true.into()
        }),
        ("an execution block without a section", |m| {
            m["execution"].as_object_mut().unwrap().remove("section");
        }),
        ("an uppercase execution section", |m| {
            m["execution"]["section"] = "Fixture".into()
        }),
        ("the providers table as an execution section", |m| {
            m["execution"]["section"] = "providers".into()
        }),
        ("the default key as an execution section", |m| {
            m["execution"]["section"] = "default".into()
        }),
        ("Prompting Time's own table as an execution section", |m| {
            m["execution"]["section"] = "prompting-time".into()
        }),
        ("no execution jobs", |m| m["execution"]["jobs"] = json!([])),
        ("a kebab-case job key", |m| {
            m["execution"]["jobs"][0]["key"] = "draft-calls".into()
        }),
        ("a job named default", |m| {
            m["execution"]["jobs"][0]["key"] = "default".into()
        }),
        ("a setting named default", |m| {
            m["execution"]["settings"][0]["key"] = "default".into()
        }),
        ("a blank job label", |m| {
            m["execution"]["jobs"][0]["label"] = " ".into()
        }),
        ("a job without a label", |m| {
            m["execution"]["jobs"][0]
                .as_object_mut()
                .unwrap()
                .remove("label");
        }),
        ("a local_only that isn't true or false", |m| {
            m["execution"]["jobs"][1]["local_only"] = "yes".into()
        }),
        ("an extra job field", |m| {
            m["execution"]["jobs"][0]["editable"] = true.into()
        }),
        ("a need Prompting Time doesn't know", |m| {
            m["needs"] = json!(["root"])
        }),
        ("a need named twice", |m| {
            m["needs"] = json!(["machine_storage", "machine_storage"])
        }),
        ("a needs_forge_key that isn't true or false", |m| {
            m["needs_forge_key"] = "yes".into()
        }),
    ];
    for (what, change) in refused {
        let mut value = manifest();
        change(&mut value);
        assert!(!schema.is_valid(&value), "the schema accepts {what}");
        assert!(!parses(&value), "Prompting Time reads {what}");
    }
}

#[test]
fn the_status_schema_accepts_the_fields_prompting_time_ignores() {
    let schema = validator(schemas::STATUS_V2);
    let status = json!({
        "format": 2,
        "agent": { "words": "Polling every 10 min", "dot": "running", "since": "10:00" },
        "blockers": [
            { "id": "signed-out", "title": "Codex is signed out", "dot": "error", "route": "/",
              "action": null, "hint": "codex login" }
        ],
        "items": [
            { "id": "run-1", "group": "failed", "title": "Review failed", "dot": "error",
              "updated_at": "2026-11-27T10:00:00Z", "route": "/runs/run-1", "detail": null,
              "project": null, "actions": ["rerun"], "pr": 74 }
        ],
        "truncated": false,
        "paused": false,
        "overview": { "for": "the plugin's page" }
    });
    assert!(schema.is_valid(&status));
    let mut without_agent = status.clone();
    without_agent.as_object_mut().unwrap().remove("agent");
    assert!(schema.is_valid(&without_agent), "agent is optional");

    type Change = fn(&mut Value);
    let refused: Vec<(&str, Change)> = vec![
        ("format 1", |s| s["format"] = 1.into()),
        ("no items", |s| {
            s.as_object_mut().unwrap().remove("items");
        }),
        ("an item without a route", |s| {
            s["items"][0].as_object_mut().unwrap().remove("route");
        }),
        ("a relative route", |s| {
            s["items"][0]["route"] = "runs/run-1".into()
        }),
        ("an unknown dot", |s| s["blockers"][0]["dot"] = "red".into()),
        ("an agent without words", |s| {
            s["agent"].as_object_mut().unwrap().remove("words");
        }),
    ];
    for (what, change) in refused {
        let mut value = status.clone();
        change(&mut value);
        assert!(!schema.is_valid(&value), "the schema accepts {what}");
    }
}
