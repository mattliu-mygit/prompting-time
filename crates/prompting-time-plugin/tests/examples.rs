// examples/plugin fits the manifest schema plugins test against, and its settings schema is a
// JSON Schema.

use std::path::{Path, PathBuf};

use prompting_time_plugin::schemas;
use serde_json::Value;

fn example(path: &str) -> Value {
    let path: PathBuf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/plugin")
        .join(path);
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn the_example_manifest_fits_the_schema() {
    let schema: Value = serde_json::from_str(schemas::MANIFEST).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let manifest = example("prompting-time-plugin.json");
    let problems: Vec<String> = validator
        .iter_errors(&manifest)
        .map(|error| format!("{}: {error}", error.instance_path()))
        .collect();
    assert_eq!(problems, Vec::<String>::new());
    let settings = example(manifest["settings"].as_str().unwrap());
    assert!(settings.is_object());
    jsonschema::validator_for(&settings).unwrap();
}
