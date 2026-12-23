//! What a plugin's commands and the agent CLIs get of the cloud instance's environment: everything
//! but the server's own secrets. This file holds one test because it sets the (invented) secrets
//! for its whole process.

mod support;

use std::fs;
use std::path::Path;
use std::time::Duration;

use prompting_time_api::{
    Host, HostOptions, InstallPluginRequest, PluginActionRequest, PluginActionResult, PluginSource,
    Request,
};
use prompting_time_server::SECRET_VARIABLES;

use support::executable;

const KEPT: &str = "PT_INVENTED_KEPT";

/// A plugin whose start command and `env` action each write their environment to a file in its
/// state folder.
fn write_plugin(folder: &Path) {
    fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1,
            "name": "env-agent",
            "title": "Env agent",
            "version": "0.1.0",
            "description": "An invented plugin that writes down its environment.",
            "start": ["bin/env", "start"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": [{ "name": "env", "title": "Env", "description": "Writes its environment.",
                          "command": ["bin/env", "action"], "confirm": false }]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::create_dir_all(folder.join("page")).unwrap();
    fs::write(folder.join("page/index.html"), "<title>Env agent</title>").unwrap();
    let body = "#!/bin/sh\nmkdir -p \"$XDG_STATE_HOME/env-agent\"\n\
                env > \"$XDG_STATE_HOME/env-agent/$1.tmp\"\n\
                mv \"$XDG_STATE_HOME/env-agent/$1.tmp\" \"$XDG_STATE_HOME/env-agent/$1\"\n";
    executable(&folder.join("bin/env"), body);
}

fn names(environment: &str) -> Vec<&str> {
    environment
        .lines()
        .filter_map(|line| line.split_once('=').map(|(name, _)| name))
        .collect()
}

#[test]
fn plugin_and_agent_commands_get_the_servers_environment_without_its_secrets() {
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        for name in SECRET_VARIABLES {
            std::env::set_var(name, format!("invented-{name}-value-that-is-long-enough"));
        }
        std::env::set_var(KEPT, "kept");
    }
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let cli = root.join("cli");
    // A stand-in `claude` that writes down its environment when the host checks it.
    executable(
        &cli.join("claude"),
        "#!/bin/sh\nenv > \"$0.env\"\necho '2.0.0 (Claude Code)'\n",
    );
    let plugin = root.join("source/env-agent");
    fs::create_dir_all(&plugin).unwrap();
    write_plugin(&plugin);

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = Host::start(HostOptions {
            data_dir: root.join("data"),
            plugin_state_dir: Some(root.join("state")),
            plugin_cache_dir: Some(root.join("cache")),
            withheld_variables: SECRET_VARIABLES,
            plugin_users: false,
            forge_key_file: None,
            storage_helper: None,
            max_root_runs: 5,
            codex_signed_in: Some(false),
            cli_dir: Some(cli),
            claude_health: None,
            sandboxes: None,
            cli_home: None,
            forge: None,
        })
        .await;
        let handler = host.handler();
        handler
            .handle(
                Request::InstallPlugin(InstallPluginRequest {
                    source: PluginSource::Folder {
                        path: plugin.display().to_string(),
                    },
                    access: None,
                }),
                &|_| {},
            )
            .await
            .unwrap();
        let output: PluginActionResult = handler
            .handle(
                Request::PluginRequest(PluginActionRequest {
                    plugin: "env-agent".to_owned(),
                    action: "env".to_owned(),
                    args: Vec::new(),
                    confirmed_fingerprint: None,
                }),
                &|_| {},
            )
            .await
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
        let start = root.join("state/env-agent/start");
        for _ in 0..200 {
            if start.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        for file in [
            "state/env-agent/action",
            "state/env-agent/start",
            "cli/claude.env",
        ] {
            let environment = fs::read_to_string(root.join(file))
                .unwrap_or_else(|error| panic!("the {file} command wrote no environment: {error}"));
            let names = names(&environment);
            for secret in SECRET_VARIABLES {
                assert!(!names.contains(secret), "{file} got {secret}");
                assert!(
                    !environment.contains(&format!("invented-{secret}")),
                    "{file}"
                );
            }
            // The CLI's check runs with eevee's environment for it, which keeps only what the
            // CLI needs; a plugin's commands get the server's own.
            let plugin = file.starts_with("state/");
            let server = plugin
                .then_some([KEPT, "XDG_STATE_HOME"])
                .into_iter()
                .flatten();
            for kept in ["PATH", "HOME"].into_iter().chain(server) {
                assert!(names.contains(&kept), "{file} lacks {kept}: {names:?}");
            }
        }
        host.shutdown().await;
    });
}
