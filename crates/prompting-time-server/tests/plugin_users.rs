//! On Linux, as root, as the cloud instance runs: each plugin's commands run as a user of its own,
//! which can't reach the server's process, files, the Forge key file, or upgrade socket, or another
//! plugin's state or cache, but reads eevee's config and the providers installed for it without
//! changing them, and gets the Forge key only when the user allowed it `forge_key`; no process of a plugin outlives the last command the server runs as its user;
//! and a server that can't keep that user apart starts no plugin and says why. Needs root and
//! Linux, so it's ignored elsewhere; CI's `linux` job runs it with sudo. Every name and value is
//! invented.

mod support;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use eevee_os::spawn::Spawn;
use prompting_time_api::{
    ExecutionSettingChange, Host, HostOptions, InstallExecutionProviderRequest,
    InstallPluginRequest, PluginAccessRequest, PluginActionRequest, PluginActionResult,
    PluginInstall, PluginNameRequest, PluginNeed, PluginProcess, PluginSnapshot, PluginSource,
    ProviderSource, Request, Response, SaveExecutionSettingsRequest,
};
use prompting_time_server::SECRET_VARIABLES;
use prompting_time_server::upkeep::listen_for_upgrades;

use support::executable;

/// Set to the data folder, it runs `the_child_host_that_isnt_root_starts_no_plugin` for the root
/// test, as a user that isn't root.
const CHILD: &str = "PT_PLUGIN_USERS_CHILD";
/// The user the child runs as: nobody.
const NOBODY: u32 = 65534;

/// The Forge key the instance keeps for its CoreWeave provider, invented.
const FORGE_KEY: &str = "invented-forge-key";

/// A plugin `name` whose start command and `probe` action write what they can reach to
/// `<state folder>/<what>`, trying each of `targets` for one byte, and whose start command then
/// leaves `secret` in its state folder, starts a process in a session of its own that takes the
/// run lock and writes its pid to `escaped`, and runs on. It asks for the Forge key.
fn write_plugin(folder: &Path, name: &str, server: u32, targets: &[PathBuf]) {
    fs::create_dir_all(folder.join("page")).unwrap();
    fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1,
            "name": name,
            "title": name,
            "version": "0.1.0",
            "description": "An invented plugin that probes what it can reach.",
            "start": ["bin/probe", "start"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": [{ "name": "probe", "title": "Probe", "description": "Probes.",
                          "command": ["bin/probe", "action"], "confirm": false }],
            "needs": ["forge_key"]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("page/index.html"), "<title>Probe</title>").unwrap();
    let targets: String = targets
        .iter()
        .map(|target| format!(" '{}'", target.display()))
        .collect();
    let body = format!(
        r#"#!/bin/sh
state="$XDG_STATE_HOME/{name}"
{{
  echo "ids $(id -u) $(id -g) $(id -G)"
  echo "home $HOME"
  echo "forge key ${{WANDB_API_KEY:-none}}"
  echo "eevee $EEVEE_CONFIG $EEVEE_PROVIDERS_HOME"
  for target in /proc/{server}/environ{targets}; do
    if head -c 1 "$target" >/dev/null 2>&1; then echo "read $target"; else echo "refused $target"; fi
  done
  if ls "$(dirname "$XDG_STATE_HOME")/../socket" >/dev/null 2>&1; then echo "listed the socket's folder"; fi
  if head -c 1 "$(dirname "$XDG_STATE_HOME")/eevee/config.toml" >/dev/null 2>&1; then echo "read eevee's config"; fi
  if ls "$(dirname "$XDG_STATE_HOME")/eevee" >/dev/null 2>&1; then echo "listed eevee's folder"; fi
  provider="$(dirname "$XDG_STATE_HOME")/eevee/providers/stand-in"
  if ls "$provider/.." >/dev/null 2>&1 && head -c 1 "$provider/provider.json" >/dev/null 2>&1; then echo "read the provider"; fi
  if touch "$provider/planted" 2>/dev/null || touch "$provider/bin/provider" 2>/dev/null; then echo "changed the provider"; fi
  if touch "$(dirname "$XDG_STATE_HOME")/planted" 2>/dev/null; then echo "planted in the data folder"; fi
  touch "$HOME/written" && echo "wrote its home"
  touch "$XDG_CACHE_HOME/{name}/written" && echo "wrote its cache"
  if touch "$XDG_CACHE_HOME/planted" 2>/dev/null; then echo "planted in the cache home"; fi
  if [ -n "$PROMPTING_TIME_PROGRESS" ]; then printf 'Probing\n' > "$PROMPTING_TIME_PROGRESS" && echo "wrote its progress"; fi
}} > "$state/$1.tmp" && mv "$state/$1.tmp" "$state/$1"
if [ "$1" = start ]; then
  printf 'invented' > "$state/secret"
  printf 'invented' > "$XDG_CACHE_HOME/{name}/secret"
  setsid sh -c 'mkdir "$1/run.lock" && echo $$ > "$1/run.lock/pid"; echo $$ > "$1/escaped.tmp" && mv "$1/escaped.tmp" "$1/escaped"; sleep 600' probe "$state" </dev/null >/dev/null 2>&1 &
  exec sleep 600
fi
"#
    );
    executable(&folder.join("bin/probe"), &body);
}

/// A plugin `name` whose start command and `hold` action each start a process in a session of its
/// own, which writes its pid to `<state folder>/<start or hold>-escaped`, then end once
/// `<state folder>/<start or hold>-ends` appears; its `noop` action ends at once.
fn write_exiting_plugin(folder: &Path, name: &str) {
    let action = |action: &str| {
        serde_json::json!({ "name": action, "title": action, "description": "Holds or not.",
                            "command": ["bin/run", action], "confirm": false })
    };
    fs::create_dir_all(folder.join("page")).unwrap();
    fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1,
            "name": name,
            "title": name,
            "version": "0.1.0",
            "description": "An invented plugin whose start command exits on its own.",
            "start": ["bin/run", "start"],
            "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 },
            "settings": "settings.json",
            "actions": [action("hold"), action("noop")]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("page/index.html"), "<title>Exiting</title>").unwrap();
    let body = format!(
        r#"#!/bin/sh
[ "$1" = noop ] && exit 0
state="$XDG_STATE_HOME/{name}"
setsid sh -c 'echo $$ > "$1.tmp" && mv "$1.tmp" "$1"; exec sleep 600' escaped "$state/$1-escaped" </dev/null >/dev/null 2>&1 &
until [ -e "$state/$1-ends" ]; do sleep 0.05; done
rm -f "$state/$1-ends"
"#
    );
    executable(&folder.join("bin/run"), &body);
}

/// Packs `folder` as a release archive, returning it and its SHA-256.
fn pack(root: &Path, folder: &Path) -> (String, String) {
    let archive = root.join(format!(
        "{}.tar.gz",
        folder.file_name().unwrap().to_string_lossy()
    ));
    let packed = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(folder.parent().unwrap())
        .arg(folder.file_name().unwrap())
        .status_locked()
        .unwrap();
    assert!(packed.success());
    let sum = Command::new("sha256sum")
        .arg(&archive)
        .output_locked()
        .unwrap();
    let sha256 = String::from_utf8(sum.stdout).unwrap()[..64].to_owned();
    (archive.display().to_string(), sha256)
}

/// Installs a stand-in execution provider whose files belong to `owner` in its archive, as tar,
/// run as root, would keep them.
async fn install_provider(host: &Host, root: &Path, owner: u32) {
    let folder = root.join("source/stand-in");
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("provider.json"),
        serde_json::json!({
            "manifest_version": 1, "name": "stand-in", "title": "Invented Sandboxes",
            "version": "0.1.0", "contract_versions": [1], "command": ["bin/provider"],
            "options": { "type": "object" }, "needs_key": false
        })
        .to_string(),
    )
    .unwrap();
    executable(&folder.join("bin/provider"), "#!/bin/sh\nexit 1\n");
    let chown = Command::new("chown")
        .args(["-R", &format!("{owner}:{owner}")])
        .arg(&folder)
        .status_locked()
        .unwrap();
    assert!(chown.success());
    let (path, sha256) = pack(root, &folder);
    let request = Request::InstallExecutionProvider(InstallExecutionProviderRequest {
        source: ProviderSource::Archive { path, sha256 },
    });
    let installed = host.handler().handle(request, &|_| {}).await;
    assert!(
        matches!(installed, Ok(Response::ExecutionProvider(_))),
        "{installed:?}"
    );
}

/// Packs `folder` as a release archive and installs it with `access`, returning the snapshot.
async fn install(host: &Host, root: &Path, folder: &Path, access: &[PluginNeed]) -> PluginSnapshot {
    let (path, sha256) = pack(root, folder);
    let request = Request::InstallPlugin(InstallPluginRequest {
        source: PluginSource::Archive { path, sha256 },
        access: Some(access.to_vec()),
    });
    match host.handler().handle(request, &|_| {}).await.unwrap() {
        Response::Plugin(snapshot) => snapshot,
        other => panic!("{other:?}"),
    }
}

async fn list(host: &Host) -> Vec<PluginSnapshot> {
    match host
        .handler()
        .handle(Request::ListPlugins, &|_| {})
        .await
        .unwrap()
    {
        Response::Plugins(plugins) => plugins,
        other => panic!("{other:?}"),
    }
}

/// What `<state folder>/<what>` holds once the plugin has written it.
async fn report(file: &Path) -> String {
    for _ in 0..200 {
        if let Ok(text) = fs::read_to_string(file) {
            return text;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} never appeared", file.display());
}

fn options(data: &Path) -> HostOptions {
    HostOptions {
        data_dir: data.to_path_buf(),
        plugin_state_dir: Some(data.join("state")),
        plugin_cache_dir: Some(data.parent().unwrap().join("cache/plugins")),
        withheld_variables: SECRET_VARIABLES,
        plugin_users: true,
        forge_key_file: Some(data.join("secrets/forge-key")),
        storage_helper: None,
        max_root_runs: 5,
        codex_signed_in: Some(false),
        cli_dir: Some(data.join("no-cli")),
        claude_health: None,
        sandboxes: None,
        cli_home: None,
        forge: None,
    }
}

/// The pid in `file`, written by a plugin's process that left its group, once it leads a session
/// of its own.
async fn escaped(file: &Path) -> u32 {
    let pid: u32 = report(file).await.trim().parse().unwrap();
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    assert_eq!(fields[3], pid.to_string(), "its session: {stat}");
    pid
}

/// Waits until process `pid` no longer runs.
async fn ended(pid: u32) {
    for _ in 0..200 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("process {pid} still runs");
}

/// Whether process `pid` runs, not counting a zombie.
fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .is_ok_and(|status| !status.lines().any(|line| line.starts_with("State:\tZ")))
}

fn owner_and_mode(path: &Path) -> (u32, u32) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.uid(), metadata.mode() & 0o7777)
}

#[test]
#[ignore = "needs root on Linux; CI's linux job runs it with sudo"]
fn each_plugin_runs_as_its_own_user_kept_from_the_server_and_other_plugins() {
    assert!(
        rustix::process::geteuid().is_root(),
        "run this test as root"
    );
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    // The way to /data, as / is in the image.
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
    let data = root.join("data");
    let eevee = data.join("eevee");
    fs::create_dir_all(&eevee).unwrap();
    // As a save under the server's umask left them, beside a file plugins mustn't read.
    for (file, mode) in [("config.toml", 0o600), ("other", 0o644)] {
        fs::write(eevee.join(file), "# invented\n").unwrap();
        fs::set_permissions(eevee.join(file), fs::Permissions::from_mode(mode)).unwrap();
    }
    // SAFETY: the only other test in this process reads the environment through std alone, which
    // locks it.
    unsafe {
        std::env::set_var("EEVEE_CONFIG", eevee.join("config.toml"));
        std::env::set_var("EEVEE_PROVIDERS_HOME", eevee.join("providers"));
    }
    let server = std::process::id();
    let a_folder = root.join("source/probe-a-0.1.0");
    let b_folder = root.join("source/probe-b-0.1.0");
    let c_folder = root.join("source/probe-c-0.1.0");
    let socket = root.join("socket/upgrade.sock");
    let targets = [
        data.join("prompting-time.sqlite3"),
        data.join("plugins/probe-b.json"),
        data.join("state/probe-b/secret"),
        root.join("cache/plugins/probe-b/secret"),
        data.join("secrets/forge-key"),
        eevee.join("other"),
        socket.clone(),
    ];
    write_plugin(&a_folder, "probe-a", server, &targets);
    write_plugin(&b_folder, "probe-b", server, &[]);
    write_exiting_plugin(&c_folder, "probe-c");
    prompting_time_core::forge_key::write(&data.join("secrets/forge-key"), FORGE_KEY).unwrap();

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let _upgrades = listen_for_upgrades(&socket).unwrap();
        let host = Host::start(options(&data)).await;
        assert!(data.join("prompting-time.sqlite3").exists());
        // A save of the execution settings, which plugins read again after.
        let saved = host
            .handler()
            .handle(
                Request::SaveExecutionSettings(SaveExecutionSettingsRequest {
                    changes: vec![ExecutionSettingChange::Default {
                        provider: Some("local".to_owned()),
                    }],
                }),
                &|_| {},
            )
            .await;
        assert!(
            matches!(saved, Ok(Response::ExecutionSettings(_))),
            "{saved:?}"
        );
        // A provider whose archive gives its files to the first plugin's uid.
        install_provider(&host, root, 20001).await;

        // Each install gets the next uid; the start command runs as it.
        let a = install(&host, root, &a_folder, &[PluginNeed::ForgeKey]).await;
        let b = install(&host, root, &b_folder, &[]).await;
        for snapshot in [&a, &b] {
            assert!(
                matches!(snapshot.process, PluginProcess::Started { .. }),
                "{snapshot:?}"
            );
        }
        let start = report(&data.join("state/probe-a/start")).await;
        assert!(start.contains("ids 20001 20001 20001\n"), "{start}");
        assert!(
            start.contains(&format!(
                "home {}\n",
                data.join("plugins/probe-a.home").display()
            )),
            "{start}"
        );
        let b_start = report(&data.join("state/probe-b/start")).await;
        assert!(b_start.contains("ids 20002 20002 20002\n"), "{b_start}");
        report(&data.join("state/probe-b/secret")).await;
        // Only the plugin the user allowed `forge_key` gets the key; both find eevee's files.
        assert!(
            start.contains(&format!("forge key {FORGE_KEY}\n")),
            "{start}"
        );
        assert!(b_start.contains("forge key none\n"), "{b_start}");
        let eevee_paths = format!(
            "eevee {} {}\n",
            eevee.join("config.toml").display(),
            eevee.join("providers").display()
        );
        assert!(start.contains(&eevee_paths), "{start}");

        // An action runs as the plugin's user too, and writes its progress.
        let output: PluginActionResult = host
            .handler()
            .handle(
                Request::PluginRequest(PluginActionRequest {
                    plugin: "probe-a".to_owned(),
                    action: "probe".to_owned(),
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
        let action = report(&data.join("state/probe-a/action")).await;
        assert!(action.contains("ids 20001 20001 20001\n"), "{action}");
        assert!(action.contains("wrote its progress\n"), "{action}");
        for text in [&start, &action] {
            assert!(text.contains("wrote its home\n"), "{text}");
            assert!(text.contains("wrote its cache\n"), "{text}");
            assert!(!text.contains("planted in the cache home"), "{text}");
            assert!(!text.contains("listed the socket's folder"), "{text}");
            assert!(text.contains("read eevee's config\n"), "{text}");
            assert!(!text.contains("listed eevee's folder"), "{text}");
            assert!(text.contains("read the provider\n"), "{text}");
            assert!(!text.contains("changed the provider"), "{text}");
            assert!(!text.contains("planted"), "{text}");
            assert!(
                text.contains(&format!("refused /proc/{server}/environ\n")),
                "{text}"
            );
            for target in &targets {
                assert!(
                    text.contains(&format!("refused {}\n", target.display())),
                    "{text}"
                );
            }
        }

        // Who owns what under the data folder and the cache home.
        for (path, expected) in [
            (data.clone(), (0, 0o711)),
            (data.join("plugins"), (0, 0o711)),
            (data.join("state"), (0, 0o711)),
            (data.join("prompting-time.sqlite3"), (0, 0o600)),
            (data.join("secrets"), (0, 0o700)),
            (data.join("secrets/forge-key"), (0, 0o600)),
            (eevee.clone(), (0, 0o711)),
            (eevee.join("config.toml"), (0, 0o644)),
            (eevee.join("other"), (0, 0o600)),
            (eevee.join("providers"), (0, 0o755)),
            (eevee.join("providers/stand-in/provider.json"), (0, 0o644)),
            (eevee.join("providers/stand-in/bin/provider"), (0, 0o755)),
            (data.join("plugins/probe-a.json"), (0, 0o600)),
            (data.join("plugins/probe-a"), (20001, 0o700)),
            (data.join("plugins/probe-a.home"), (20001, 0o700)),
            (data.join("state/probe-a"), (20001, 0o700)),
            (data.join("state/probe-b"), (20002, 0o700)),
            (root.join("cache"), (0, 0o711)),
            (root.join("cache/plugins"), (0, 0o711)),
            (root.join("cache/plugins/probe-a"), (20001, 0o700)),
            (root.join("cache/plugins/probe-b"), (20002, 0o700)),
            (socket.parent().unwrap().to_path_buf(), (0, 0o700)),
        ] {
            assert_eq!(owner_and_mode(&path), expected, "{}", path.display());
        }

        assert!(
            action.contains(&format!("forge key {FORGE_KEY}\n")),
            "{action}"
        );

        // Taking the key back stops every process of the plugin, which holds it, and starts it
        // again without.
        let a_state = data.join("state/probe-a");
        let holder = escaped(&a_state.join("escaped")).await;
        for file in ["start", "escaped"] {
            fs::remove_file(a_state.join(file)).unwrap();
        }
        let request = Request::RemovePluginAccess(PluginAccessRequest {
            plugin: "probe-a".to_owned(),
            need: PluginNeed::ForgeKey,
        });
        let removed = host.handler().handle(request, &|_| {}).await;
        let Ok(Response::Plugin(removed)) = removed else {
            panic!("{removed:?}");
        };
        assert!(removed.grants.is_empty(), "{removed:?}");
        assert!(!alive(holder));
        let start = report(&a_state.join("start")).await;
        assert!(start.contains("forge key none\n"), "{start}");

        // A process that left the start command's group, holding the run lock, is gone after a
        // stop, as every process of the plugin's user is; the other plugin's runs on until the
        // host stops.
        let a_escaped = escaped(&data.join("state/probe-a/escaped")).await;
        let b_escaped = escaped(&data.join("state/probe-b/escaped")).await;
        let stopped = host
            .handler()
            .handle(
                Request::StopPlugin(PluginNameRequest {
                    plugin: "probe-a".to_owned(),
                }),
                &|_| {},
            )
            .await;
        let Ok(Response::Plugin(stopped)) = stopped else {
            panic!("{stopped:?}");
        };
        assert!(
            matches!(stopped.process, PluginProcess::NotRunning { .. }),
            "{stopped:?}"
        );
        assert!(!alive(a_escaped));
        assert!(alive(b_escaped));

        // A replacement uploaded from the Mac keeps the plugin's uid; its parts wait where only
        // the server reads them, and are gone once it's installed.
        let (path, sha256) = pack(root, &a_folder);
        let uploads = data.join(format!("plugins/.staging/upload-{sha256}"));
        let uploaded = prompting_time_api::upload_plugin(
            Path::new(&path),
            &sha256,
            Some(Vec::new()),
            async |request| {
                if matches!(request, Request::InstallPluginUpload(_)) {
                    assert_eq!(owner_and_mode(&uploads), (0, 0o700));
                }
                host.handler().handle(request, &|_| {}).await
            },
            &|_| {},
        )
        .await
        .unwrap();
        let PluginInstall::Installed { plugin: uploaded } = uploaded else {
            panic!("{uploaded:?}");
        };
        assert!(
            matches!(uploaded.process, PluginProcess::Started { .. }),
            "{uploaded:?}"
        );
        assert!(!uploads.exists());
        let record = fs::read_to_string(data.join("plugins/probe-a.json")).unwrap();
        assert!(record.contains("\"uid\": 20001"), "{record}");
        assert_eq!(
            owner_and_mode(&data.join("plugins/probe-a")),
            (20001, 0o700)
        );

        // A start command that exits on its own while no action runs takes what it left with it.
        let c_state = data.join("state/probe-c");
        install(&host, root, &c_folder, &[]).await;
        let left = escaped(&c_state.join("start-escaped")).await;
        fs::write(c_state.join("start-ends"), "").unwrap();
        ended(left).await;
        assert!(alive(b_escaped), "another plugin's process runs on");

        // While an action runs, what the start command and the action left runs on, until the
        // last action ends.
        fs::remove_file(c_state.join("start-escaped")).unwrap();
        let run = async |action: &str| {
            let request = Request::PluginRequest(PluginActionRequest {
                plugin: "probe-c".to_owned(),
                action: action.to_owned(),
                args: Vec::new(),
                confirmed_fingerprint: None,
            });
            host.handler().handle(request, &|_| {}).await
        };
        let started = host
            .handler()
            .handle(
                Request::StartPlugin(PluginNameRequest {
                    plugin: "probe-c".to_owned(),
                }),
                &|_| {},
            )
            .await;
        assert!(matches!(started, Ok(Response::Plugin(_))), "{started:?}");
        let left = escaped(&c_state.join("start-escaped")).await;
        let (held, ()) = tokio::join!(run("hold"), async {
            let held_left = escaped(&c_state.join("hold-escaped")).await;
            fs::write(c_state.join("start-ends"), "").unwrap();
            while list(&host).await.iter().any(|plugin| {
                plugin.name == "probe-c" && matches!(plugin.process, PluginProcess::Started { .. })
            }) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            // Another action's end, after the start command's, kills nothing while one runs.
            assert!(run("noop").await.is_ok());
            assert!(alive(left) && alive(held_left));
            fs::write(c_state.join("hold-ends"), "").unwrap();
            ended(left).await;
            ended(held_left).await;
        });
        assert!(held.is_ok(), "{held:?}");

        host.shutdown().await;
        assert!(!alive(b_escaped));
    });

    // A server that isn't root can't keep a plugin's user apart, so it starts no plugin and says
    // why: a copy of this binary that the user nobody can run runs the child test as nobody.
    let chown = Command::new("chown")
        .args(["-R", &format!("{NOBODY}:{NOBODY}")])
        .arg(&data)
        .arg(root.join("cache"))
        .status_locked()
        .unwrap();
    assert!(chown.success());
    // The records name nobody, who now owns the plugins' files, as their user: PT reads a plugin's
    // manifest only when it's its user's own.
    for name in ["probe-a", "probe-b", "probe-c"] {
        let record = data.join(format!("plugins/{name}.json"));
        let mut value: serde_json::Value =
            serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        value["uid"] = NOBODY.into();
        fs::write(&record, value.to_string()).unwrap();
    }
    let binary = root.join("plugin_users");
    assert!(
        Command::new("cp")
            .arg(std::env::current_exe().unwrap())
            .arg(&binary)
            .status_locked()
            .unwrap()
            .success()
    );
    // The host set this process's umask to 077.
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    let child = Command::new("setpriv")
        .args([
            &format!("--reuid={NOBODY}"),
            &format!("--regid={NOBODY}"),
            "--clear-groups",
        ])
        .arg(&binary)
        .args([
            "--ignored",
            "--exact",
            "the_child_host_that_isnt_root_starts_no_plugin",
            "--nocapture",
        ])
        .env(CHILD, &data)
        .env("HOME", &data)
        .output_locked()
        .unwrap();
    let printed = String::from_utf8_lossy(&child.stdout).into_owned()
        + &String::from_utf8_lossy(&child.stderr);
    assert!(child.status.success(), "{printed}");
    assert!(printed.contains("1 passed"), "{printed}");
}

/// Run by the root test as nobody, with the data folder it left; passes at once otherwise.
#[test]
#[ignore = "run by each_plugin_runs_as_its_own_user_kept_from_the_server_and_other_plugins"]
fn the_child_host_that_isnt_root_starts_no_plugin() {
    let Some(data) = std::env::var_os(CHILD).map(PathBuf::from) else {
        return;
    };
    assert!(!rustix::process::geteuid().is_root());
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = Host::start(options(&data)).await;
        let mut plugins = Vec::new();
        for _ in 0..200 {
            plugins = list(&host).await;
            let refused = plugins.iter().filter(|plugin| {
                matches!(&plugin.process, PluginProcess::NotRunning { exit: Some(exit) }
                    if exit.output.contains("isn't kept apart") && exit.output.contains("root"))
            });
            if refused.count() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(plugins.len(), 3, "{plugins:?}");
        for plugin in &plugins {
            let PluginProcess::NotRunning { exit: Some(exit) } = &plugin.process else {
                panic!("{} started: {:?}", plugin.name, plugin.process);
            };
            assert!(
                exit.output.contains("isn't kept apart") && exit.output.contains("root"),
                "{}",
                exit.output
            );
        }
        let refused = host
            .handler()
            .handle(
                Request::PluginRequest(PluginActionRequest {
                    plugin: "probe-a".to_owned(),
                    action: "probe".to_owned(),
                    args: Vec::new(),
                    confirmed_fingerprint: None,
                }),
                &|_| {},
            )
            .await
            .unwrap_err();
        assert_eq!(refused.code, "plugin-user-refused", "{refused:?}");
        host.shutdown().await;
    });
}
