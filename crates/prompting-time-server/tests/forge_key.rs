//! The Forge key the cloud instance keeps for its CoreWeave provider: Settings → Execution's key
//! goes to the key file, never to the provider's Keychain-only `set-key`; the provider's check gets
//! it, the latest one; and no reply or event carries it. This file holds one test because it sets
//! (invented) variables for its whole process.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use prompting_time_api::{
    ExecutionProviderRequest, Host, HostOptions, Request, SetExecutionProviderKeyRequest,
};
use prompting_time_server::SECRET_VARIABLES;

use support::executable;

const KEYS: [&str; 2] = ["invented-forge-key-1", "invented-forge-key-2"];

/// A stand-in CoreWeave provider: `set-key` leaves a mark, which the cloud instance never runs,
/// and `serve` writes down its WANDB_API_KEY, then answers `initialize` and `check` as eevee's
/// contract says.
fn write_provider(providers: &Path, marks: &Path) {
    let folder = providers.join("coreweave");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("provider.json"),
        serde_json::json!({
            "manifest_version": 1, "name": "coreweave", "title": "Invented Sandboxes",
            "version": "0.1.0", "contract_versions": [1], "command": ["bin/provider"],
            "options": { "type": "object" }, "needs_key": true
        })
        .to_string(),
    )
    .unwrap();
    let marks = marks.display();
    executable(
        &folder.join("bin/provider"),
        &format!(
            r#"#!/bin/sh
if [ "$1" = set-key ]; then touch '{marks}/set-key-ran'; exit 0; fi
printf '%s' "${{WANDB_API_KEY:-none}}" > '{marks}/check-key'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"contract_versions":[1],"capabilities":{{"snapshots":true,"network_allowlist":true,"services":true,"stdin":true,"max_lifetime_seconds":2592000,"max_cpu":null,"max_memory":null}}}}}}\n' "$id" ;;
    *'"method":"check"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id" ;;
  esac
done
"#
        ),
    );
}

#[test]
fn the_coreweave_key_goes_to_the_instances_file_and_reaches_the_providers_check() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let marks = root.join("marks");
    fs::create_dir_all(&marks).unwrap();
    write_provider(&root.join("providers"), &marks);
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        std::env::set_var("EEVEE_CONFIG", root.join("eevee/config.toml"));
        std::env::set_var("EEVEE_PROVIDERS_HOME", root.join("providers"));
    }
    let key_file = root.join("data/secrets/forge-key");

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = Host::start(HostOptions {
            data_dir: root.join("data"),
            plugin_state_dir: None,
            plugin_cache_dir: None,
            withheld_variables: SECRET_VARIABLES,
            plugin_users: false,
            forge_key_file: Some(key_file.clone()),
            storage_helper: None,
            max_root_runs: 5,
            codex_signed_in: Some(false),
            cli_dir: Some(root.join("no-cli")),
            claude_health: None,
            sandboxes: None,
            cli_home: None,
            forge: None,
        })
        .await;
        let mut events = host.subscribe();
        let replies = std::sync::Mutex::new(Vec::new());
        let ask = async |request: Request| {
            let response = host.handler().handle(request, &|_| {}).await.unwrap();
            replies
                .lock()
                .unwrap()
                .push(serde_json::to_string(&response).unwrap());
            response
        };
        let set_key = async |key: String| {
            ask(Request::SetExecutionProviderKey(
                SetExecutionProviderKeyRequest {
                    provider: "coreweave".to_owned(),
                    key,
                },
            ))
            .await
        };
        let check = async || {
            ask(Request::CheckExecutionProvider(ExecutionProviderRequest {
                provider: "coreweave".to_owned(),
            }))
            .await;
            fs::read_to_string(marks.join("check-key")).unwrap()
        };

        // The key goes to the file, root's alone, and the provider's `set-key` never runs.
        set_key(format!("{}\n", KEYS[0])).await;
        assert_eq!(
            fs::read_to_string(&key_file).unwrap(),
            format!("{}\n", KEYS[0])
        );
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&key_file), 0o600);
        assert_eq!(mode(key_file.parent().unwrap()), 0o700);
        assert!(!marks.join("set-key-ran").exists());

        // The provider's check gets the key, and a new key reaches the next check.
        assert_eq!(check().await, KEYS[0]);
        set_key(KEYS[1].to_owned()).await;
        assert_eq!(check().await, KEYS[1]);

        // No reply or event carries a key.
        let settings = serde_json::to_string(&ask(Request::LoadExecutionSettings).await).unwrap();
        assert!(settings.contains(r#""forgeKeySet":true"#), "{settings}");
        let mut seen = replies.lock().unwrap().clone();
        while let Ok(event) = events.try_recv() {
            seen.push(serde_json::to_string(&event).unwrap());
        }
        for text in &seen {
            for key in KEYS {
                assert!(!text.contains(key), "{text}");
            }
        }
        host.shutdown().await;
    });
}
