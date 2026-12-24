//! The storage helper as a plugin's own user reaches it on the cloud instance: the socket in a
//! folder of root's that any user may pass through, the caller known by its uid from the kernel,
//! the grant checked at each request, and `remove` only of an entry a request the user confirmed
//! names. Root only, as `plugin_users.rs`; a file of its own, so no other test in its process runs
//! plugins as the same uids.

mod support;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::Command;

use eevee_os::spawn::Spawn;
use prompting_time_api::{
    Host, HostOptions, InstallPluginRequest, PluginAccessRequest, PluginActionRequest,
    PluginActionResult, PluginNeed, PluginSource, Request, Response,
};
use prompting_time_core::plugins::{StorageHelperConfig, StorageHelperLogLimits};
use prompting_time_server::SECRET_VARIABLES;
use serde_json::Value;

use support::executable;

/// A plugin `name` that asks for `machine_storage`. Its `ask <socket> <request>` action sends one
/// request line to the helper at `$PROMPTING_TIME_STORAGE_HELPER`, else at `<socket>`, and prints
/// which socket it was told of and the reply; its confirm action `clean <id>` saves a request
/// naming `id`, then, confirmed, asks the helper to remove it.
fn write_plugin(folder: &Path, name: &str) {
    fs::create_dir_all(folder.join("page")).unwrap();
    let action = |action: &str, confirm: bool| {
        serde_json::json!({ "name": action, "title": action, "description": "Asks the helper.",
                            "command": [format!("bin/{action}")], "confirm": confirm })
    };
    fs::write(
        folder.join("prompting-time-plugin.json"),
        serde_json::json!({
            "manifest_version": 1, "name": name, "title": name, "version": "0.1.0",
            "description": "An invented plugin that asks the storage helper.",
            "start": ["bin/run"], "prerequisites": [],
            "page": { "entry": "page/index.html", "protocol": 2 }, "settings": "settings.json",
            "actions": [action("ask", false), action("clean", true)],
            "needs": ["machine_storage"]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(folder.join("settings.json"), "{}").unwrap();
    fs::write(folder.join("page/index.html"), "<title>Cleaner</title>").unwrap();
    executable(&folder.join("bin/run"), "#!/bin/sh\nexec sleep 600\n");
    executable(
        &folder.join("bin/ask"),
        r#"#!/bin/sh
echo "told ${PROMPTING_TIME_STORAGE_HELPER:-nothing}"
exec perl -MIO::Socket::UNIX -e '
  my $helper = IO::Socket::UNIX->new(Peer => $ARGV[0]) or do { print "unreachable: $!\n"; exit 0 };
  print $helper "$ARGV[1]\n";
  print scalar <$helper>;
' "${PROMPTING_TIME_STORAGE_HELPER:-$1}" "$2"
"#,
    );
    executable(
        &folder.join("bin/clean"),
        &format!(
            r#"#!/bin/sh
state="$XDG_STATE_HOME/{name}"
if [ "$2" = --print ]; then
  printf '{{"remove":["%s"]}}' "$1" > "$state/clean.json"
  echo "$state/clean.json"
  echo "fingerprint: $(sha256sum "$state/clean.json" | cut -c1-64)"
  exit 0
fi
exec "$(dirname "$0")/ask" none "{{\"verb\":\"remove\",\"id\":\"$1\",\"expect\":\"$3\"}}"
"#
        ),
    );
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

fn owner_and_mode(path: &Path) -> (u32, u32) {
    let metadata = fs::symlink_metadata(path).unwrap();
    (metadata.uid(), metadata.mode() & 0o7777)
}

#[test]
#[ignore = "needs root on Linux; CI's linux job runs it with sudo"]
fn the_storage_helper_answers_a_plugin_s_user_only_while_it_is_allowed() {
    assert!(
        rustix::process::geteuid().is_root(),
        "run this test as root"
    );
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o755)).unwrap();
    let data = root.join("data");
    let tmp = root.join("tmp");
    fs::create_dir_all(tmp.join("build")).unwrap();
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o1777)).unwrap();
    // Root's, which a plugin's user can neither read nor remove itself.
    fs::write(tmp.join("build/output"), vec![7; 8192]).unwrap();
    fs::set_permissions(tmp.join("build"), fs::Permissions::from_mode(0o700)).unwrap();
    let socket = root.join("helper/helper.sock");
    for name in ["cleaner", "other"] {
        write_plugin(&root.join(format!("source/{name}-0.1.0")), name);
    }

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = Host::start(HostOptions {
            data_dir: data.clone(),
            plugin_state_dir: Some(data.join("state")),
            plugin_cache_dir: Some(root.join("cache/plugins")),
            withheld_variables: SECRET_VARIABLES,
            plugin_users: true,
            forge_key_file: Some(data.join("secrets/forge-key")),
            storage_helper: Some(StorageHelperConfig {
                socket: socket.clone(),
                log: data.join("storage-helper.jsonl"),
                roots: vec![data.clone(), tmp.clone()],
                protected: vec![data.join("secrets")],
                held: data.join("held"),
                limits: StorageHelperLogLimits::default(),
            }),
            max_root_runs: 5,
            codex_signed_in: Some(false),
            cli_dir: Some(data.join("no-cli")),
            claude_health: None,
            sandboxes: None,
            cli_home: None,
            forge: None,
        })
        .await;
        let ask = async |request: Request| host.handler().handle(request, &|_| {}).await;
        assert_eq!(owner_and_mode(socket.parent().unwrap()), (0, 0o711));
        assert_eq!(owner_and_mode(&socket), (0, 0o666));

        // `cleaner` is allowed; `other`, which asks the same, was installed without access.
        for (name, access) in [
            ("cleaner", vec![PluginNeed::MachineStorage]),
            ("other", vec![]),
        ] {
            let (path, sha256) = pack(root, &root.join(format!("source/{name}-0.1.0")));
            let installed = ask(Request::InstallPlugin(InstallPluginRequest {
                source: PluginSource::Archive { path, sha256 },
                access: Some(access),
            }))
            .await
            .unwrap();
            assert!(matches!(installed, Response::Plugin(_)), "{installed:?}");
        }
        let run =
            async |plugin: &str, action: &str, args: Vec<String>, confirmed: Option<String>| {
                let output: PluginActionResult = ask(Request::PluginRequest(PluginActionRequest {
                    plugin: plugin.to_owned(),
                    action: action.to_owned(),
                    args,
                    confirmed_fingerprint: confirmed,
                }))
                .await
                .unwrap()
                .try_into()
                .unwrap();
                assert_eq!(output.exit_code, Some(0), "{}", output.stderr);
                output
            };
        let request = async |plugin: &str, request: Value| {
            let socket = socket.display().to_string();
            run(plugin, "ask", vec![socket, request.to_string()], None).await
        };
        let reply = |output: &PluginActionResult| -> Value {
            serde_json::from_str(output.stdout.lines().nth(1).unwrap_or("null")).unwrap()
        };
        let sizes = serde_json::json!({ "verb": "sizes", "path": tmp });

        // The allowed plugin is told where the helper is, and lists what its user can't read.
        let listed = request("cleaner", sizes.clone()).await;
        assert!(
            listed
                .stdout
                .starts_with(&format!("told {}\n", socket.display())),
            "{}",
            listed.stdout
        );
        let listed = reply(&listed);
        assert_eq!(listed["ok"], true, "{listed}");
        let build = listed["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["path"] == tmp.join("build").to_str().unwrap())
            .unwrap()
            .clone();
        assert!(build["bytes"].as_u64().unwrap() >= 8192, "{build}");
        let id = build["id"].as_str().unwrap().to_owned();

        // The other, told nothing, is refused when it finds the socket anyway.
        let refused = request("other", sizes.clone()).await;
        assert!(
            refused.stdout.starts_with("told nothing\n"),
            "{}",
            refused.stdout
        );
        assert_eq!(reply(&refused)["refused"], "no_access");

        // An unconfirmed remove is refused; one the user confirmed removes what its user couldn't.
        let unconfirmed =
            serde_json::json!({ "verb": "remove", "id": id, "expect": "0".repeat(64) });
        assert_eq!(
            reply(&request("cleaner", unconfirmed).await)["refused"],
            "not_confirmed"
        );
        assert!(tmp.join("build/output").exists());
        let shown = run("cleaner", "clean", vec![id.clone()], None).await;
        let fingerprint = shown.fingerprint.unwrap();
        let removed = run("cleaner", "clean", vec![id.clone()], Some(fingerprint)).await;
        assert_eq!(reply(&removed)["ok"], true, "{}", removed.stdout);
        assert!(!tmp.join("build").exists());

        // Access taken back: the next request on the same plugin is refused.
        let taken = ask(Request::RemovePluginAccess(PluginAccessRequest {
            plugin: "cleaner".to_owned(),
            need: PluginNeed::MachineStorage,
        }))
        .await
        .unwrap();
        assert!(matches!(taken, Response::Plugin(_)), "{taken:?}");
        assert_eq!(
            reply(&request("cleaner", sizes.clone()).await)["refused"],
            "no_access"
        );

        // Allowed again from Access: the next request is answered.
        let allowed = ask(Request::AllowPluginAccess(PluginAccessRequest {
            plugin: "cleaner".to_owned(),
            need: PluginNeed::MachineStorage,
        }))
        .await
        .unwrap();
        let Response::Plugin(allowed) = allowed else {
            panic!("{allowed:?}");
        };
        assert_eq!(allowed.grants.len(), 1);
        assert_eq!(reply(&request("cleaner", sizes).await)["ok"], true);

        // The record names each allowed request's uid and plugin, the removals each confirmed
        // remove's, the refused log each refused one's, and only root reads any of them.
        let results = |name: &str| -> Vec<(u64, Value, String)> {
            let log = data.join(name);
            assert_eq!(owner_and_mode(&log), (0, 0o600));
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap())
                .map(|line| {
                    (
                        line["uid"].as_u64().unwrap(),
                        line["plugin"].clone(),
                        line["result"].as_str().unwrap().to_owned(),
                    )
                })
                .collect()
        };
        let allowed = || "allowed".to_owned();
        let refused = || "refused".to_owned();
        assert_eq!(
            results("storage-helper.jsonl"),
            [
                (20001, "cleaner".into(), allowed()),
                (20001, "cleaner".into(), allowed()),
            ]
        );
        assert_eq!(
            results("storage-helper.removals.jsonl"),
            [(20001, "cleaner".into(), allowed())]
        );
        assert_eq!(
            results("storage-helper.refused.jsonl"),
            [
                (20002, Value::Null, refused()),
                (20001, "cleaner".into(), refused()),
                (20001, Value::Null, refused()),
            ]
        );
        host.shutdown().await;
    });
}
