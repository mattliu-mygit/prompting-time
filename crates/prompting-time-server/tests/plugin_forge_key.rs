//! The Forge key the cloud instance keeps for plugins: Settings → Execution's key for the CoreWeave
//! provider goes to the key file, never to the provider's Keychain-only `set-key`; a plugin whose
//! manifest asks gets it as `WANDB_API_KEY` in every command, read at each start, and no other
//! plugin gets the variable; the provider's check gets it too; and no reply or event carries it.
//! The plugin asks at install, gets the key only once the user allows it, and loses it at its next
//! command when the user takes that back.
//! This file holds one test because it sets (invented) variables for its whole process.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use prompting_time_api::{
    ExecutionProviderRequest, Host, HostOptions, InstallPluginRequest, PluginAccessQuestion,
    PluginAccessRequest, PluginActionRequest, PluginActionResult, PluginNameRequest, PluginNeed,
    PluginSnapshot, PluginSource, Request, Response, SavePluginSettingsRequest,
    SetExecutionProviderKeyRequest,
};
use prompting_time_server::SECRET_VARIABLES;

use support::executable;

const KEYS: [&str; 2] = ["invented-plugin-forge-key-1", "invented-plugin-forge-key-2"];
/// What this process's own WANDB_API_KEY holds, which no plugin may get.
const SERVERS_OWN: &str = "invented-servers-own-wandb-key";

/// A plugin `name` whose start command and actions each write their environment to a file in its
/// state folder named after what ran, and that asks for the Forge key when `asks`.
fn write_plugin(folder: &Path, name: &str, asks: bool) {
    let action = |action: &str| {
        serde_json::json!({ "name": action, "title": action, "description": "Writes its environment.",
                            "command": ["bin/env", action], "confirm": false })
    };
    fs::create_dir_all(folder.join("page")).unwrap();
    fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1,
            "name": name,
            "title": name,
            "version": "0.1.0",
            "description": "An invented plugin that writes down its environment.",
            "start": ["bin/env", "start"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": [action("env"), action("get-settings"), action("save-settings")],
            "needs_forge_key": asks
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("page/index.html"), "<title>Env</title>").unwrap();
    let body = format!(
        "#!/bin/sh\nstate=\"$XDG_STATE_HOME/{name}\"\nmkdir -p \"$state\"\n\
         env > \"$state/$1.tmp\" && mv \"$state/$1.tmp\" \"$state/$1\"\n\
         [ \"$1\" = get-settings ] && echo '{{}}'\nexit 0\n"
    );
    executable(&folder.join("bin/env"), &body);
}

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

/// The value of `name` in the environment `<state>/<plugin>/<what>` holds once written, if any.
async fn variable(state: &Path, plugin: &str, what: &str, name: &str) -> Option<String> {
    let file = state.join(plugin).join(what);
    for _ in 0..200 {
        if let Ok(environment) = fs::read_to_string(&file) {
            return environment
                .lines()
                .find_map(|line| line.strip_prefix(&format!("{name}=")))
                .map(str::to_owned);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} never appeared", file.display());
}

#[test]
fn only_a_plugin_that_asks_gets_the_forge_key_the_instance_keeps_for_plugins() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let marks = root.join("marks");
    fs::create_dir_all(&marks).unwrap();
    write_provider(&root.join("providers"), &marks);
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        for name in SECRET_VARIABLES {
            std::env::set_var(name, format!("invented-{name}-value-that-is-long-enough"));
        }
        std::env::set_var("WANDB_API_KEY", SERVERS_OWN);
        std::env::set_var("EEVEE_CONFIG", root.join("eevee/config.toml"));
        std::env::set_var("EEVEE_PROVIDERS_HOME", root.join("providers"));
    }
    for (name, asks) in [("asks-agent", true), ("plain-agent", false)] {
        write_plugin(&root.join("source").join(name), name, asks);
    }
    let state = root.join("state");
    let key_file = root.join("data/secrets/forge-key");

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = Host::start(HostOptions {
            data_dir: root.join("data"),
            plugin_state_dir: Some(state.clone()),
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
        let run = async |plugin: &str, action: &str| {
            let output: PluginActionResult = ask(Request::PluginRequest(PluginActionRequest {
                plugin: plugin.to_owned(),
                action: action.to_owned(),
                args: Vec::new(),
                confirmed_fingerprint: None,
            }))
            .await
            .try_into()
            .unwrap();
            assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
        };
        let plugins = async || match ask(Request::ListPlugins).await {
            Response::Plugins(plugins) => plugins,
            other => panic!("{other:?}"),
        };
        let flags = |plugins: &[PluginSnapshot]| {
            plugins
                .iter()
                .map(|plugin| (plugin.uses_forge_key, plugin.forge_key_missing))
                .collect::<Vec<_>>()
        };
        let source = |name: &str| PluginSource::Folder {
            path: root.join("source").join(name).display().to_string(),
        };
        // Unasked, the plugin that asks for the key installs nothing and asks.
        let asked = ask(Request::InstallPlugin(InstallPluginRequest {
            source: source("asks-agent"),
            access: None,
            ask: true,
        }))
        .await;
        let Response::PluginAccessQuestion(PluginAccessQuestion { asks, replaces, .. }) = asked
        else {
            panic!("{asked:?}");
        };
        assert_eq!((asks, replaces), (vec![PluginNeed::ForgeKey], None));
        assert!(plugins().await.is_empty());
        for name in ["asks-agent", "plain-agent"] {
            ask(Request::InstallPlugin(InstallPluginRequest {
                source: source(name),
                access: Some(vec![PluginNeed::ForgeKey]),
                ask: false,
            }))
            .await;
        }

        // Without a key set, the plugin that asks starts anyway and says the key is missing.
        assert_eq!(
            variable(&state, "asks-agent", "start", "WANDB_API_KEY").await,
            None
        );
        assert_eq!(flags(&plugins().await), [(true, true), (false, false)]);

        // The key goes to the file, root's alone, and the provider's `set-key` never runs.
        ask(Request::SetExecutionProviderKey(
            SetExecutionProviderKeyRequest {
                provider: "coreweave".to_owned(),
                key: format!("{}\n", KEYS[0]),
            },
        ))
        .await;
        assert_eq!(
            fs::read_to_string(&key_file).unwrap(),
            format!("{}\n", KEYS[0])
        );
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(&key_file), 0o600);
        assert_eq!(mode(key_file.parent().unwrap()), 0o700);
        assert!(!marks.join("set-key-ran").exists());
        assert_eq!(flags(&plugins().await), [(true, false), (false, false)]);

        // Each command of the plugin that asks gets the key; the other plugin gets none.
        for name in ["asks-agent", "plain-agent"] {
            run(name, "env").await;
            run(name, "get-settings").await;
            let saved: PluginActionResult =
                ask(Request::SavePluginSettings(SavePluginSettingsRequest {
                    plugin: name.to_owned(),
                    values: "{}".to_owned(),
                }))
                .await
                .try_into()
                .unwrap();
            assert_eq!(saved.exit_code, Some(0), "{}", saved.stderr);
        }
        for what in ["env", "get-settings", "save-settings"] {
            assert_eq!(
                variable(&state, "asks-agent", what, "WANDB_API_KEY")
                    .await
                    .as_deref(),
                Some(KEYS[0]),
                "{what}"
            );
            assert_eq!(
                variable(&state, "plain-agent", what, "WANDB_API_KEY").await,
                None
            );
        }

        // A new key reaches the next command, and a restarted start command.
        ask(Request::SetExecutionProviderKey(
            SetExecutionProviderKeyRequest {
                provider: "coreweave".to_owned(),
                key: KEYS[1].to_owned(),
            },
        ))
        .await;
        run("asks-agent", "env").await;
        assert_eq!(
            variable(&state, "asks-agent", "env", "WANDB_API_KEY")
                .await
                .as_deref(),
            Some(KEYS[1])
        );
        fs::remove_file(state.join("asks-agent/start")).unwrap();
        let name = || PluginNameRequest {
            plugin: "asks-agent".to_owned(),
        };
        ask(Request::StopPlugin(name())).await;
        ask(Request::StartPlugin(name())).await;
        assert_eq!(
            variable(&state, "asks-agent", "start", "WANDB_API_KEY")
                .await
                .as_deref(),
            Some(KEYS[1])
        );

        // The provider's check gets the key too.
        ask(Request::CheckExecutionProvider(ExecutionProviderRequest {
            provider: "coreweave".to_owned(),
        }))
        .await;
        assert_eq!(
            fs::read_to_string(marks.join("check-key")).unwrap(),
            KEYS[1]
        );

        // Neither the instance's own secrets nor this process's WANDB_API_KEY reach a plugin.
        for (plugin, what) in [
            ("asks-agent", "env"),
            ("plain-agent", "env"),
            ("plain-agent", "start"),
        ] {
            let environment = fs::read_to_string(state.join(plugin).join(what)).unwrap();
            assert!(!environment.contains(SERVERS_OWN), "{plugin} {what}");
            for secret in SECRET_VARIABLES {
                assert!(
                    !environment.contains(&format!("{secret}=")),
                    "{plugin} {what}"
                );
            }
        }

        // Access taken back: the next command gets no key, and the list shows no grant.
        let removed = ask(Request::RemovePluginAccess(PluginAccessRequest {
            plugin: "asks-agent".to_owned(),
            need: PluginNeed::ForgeKey,
        }))
        .await;
        let Response::Plugin(removed) = removed else {
            panic!("{removed:?}");
        };
        assert!(removed.grants.is_empty());
        run("asks-agent", "env").await;
        assert_eq!(
            variable(&state, "asks-agent", "env", "WANDB_API_KEY").await,
            None
        );

        // Allowed again from Access: the next command gets the key.
        let allowed = ask(Request::AllowPluginAccess(PluginAccessRequest {
            plugin: "asks-agent".to_owned(),
            need: PluginNeed::ForgeKey,
        }))
        .await;
        let Response::Plugin(allowed) = allowed else {
            panic!("{allowed:?}");
        };
        assert_eq!(allowed.grants.len(), 1);
        run("asks-agent", "env").await;
        assert!(
            variable(&state, "asks-agent", "env", "WANDB_API_KEY")
                .await
                .is_some()
        );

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
