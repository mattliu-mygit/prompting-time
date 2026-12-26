//! Where agent work runs: the eevee config the Settings screen reads and writes, and the providers
//! Prompting Time installs, checks, and gives a key. Every provider here is a stand-in shell script
//! in a temporary folder; nothing reaches a real provider.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use eevee_os::spawn::Spawn;
use prompting_time_core::execution::{
    CHECK_LIMIT, Execution, ExecutionError, ExecutionPaths, ExecutionProduct, ExecutionSettings,
    ExecutionSettingsChange, JobSetting, SettingChange,
};
use prompting_time_core::plugins::{ExecutionConfig, ExecutionJob, ExecutionSetting, PluginSource};
use sha2::{Digest, Sha256};

struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("providers")).unwrap();
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn config(&self) -> PathBuf {
        self.path("config.toml")
    }

    fn providers(&self) -> PathBuf {
        self.path("providers")
    }

    fn execution(&self) -> Execution {
        Execution::new(ExecutionPaths {
            config: self.config(),
            providers_dir: self.providers(),
            // No test downloads; a release install would fail here rather than reach the network.
            downloader: PathBuf::from("/usr/bin/false"),
            check_like_eevee: false,
        })
    }

    /// A provider folder `<at>/<folder>` named `name` at `version`, whose `bin/fake` runs `script`.
    fn provider_folder(
        &self,
        at: &Path,
        folder: &str,
        name: &str,
        version: &str,
        contract_versions: &[u32],
        script: &str,
    ) -> PathBuf {
        let folder = at.join(folder);
        fs::create_dir_all(folder.join("bin")).unwrap();
        fs::write(
            folder.join("provider.json"),
            serde_json::to_vec_pretty(&serde_json::json!({
                "manifest_version": 1,
                "name": name,
                "title": "Fake Cloud",
                "version": version,
                "contract_versions": contract_versions,
                "command": ["bin/fake"],
                "options": {"type": "object"},
                "needs_key": true,
            }))
            .unwrap(),
        )
        .unwrap();
        executable(&folder.join("bin/fake"), script);
        folder
    }

    /// A provider installed by hand in the providers folder.
    fn installed(&self, script: &str) -> PathBuf {
        self.provider_folder(&self.providers(), "fake", "fake", "0.1.0", &[1], script)
    }

    /// Packs `folder` as a release archive does: one folder in a .tar.gz.
    fn archive(&self, folder: &Path, name: &str) -> (PathBuf, String) {
        let archive = self.path(name);
        let status = std::process::Command::new("tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(folder.parent().unwrap())
            .arg(folder.file_name().unwrap())
            .status_locked()
            .unwrap();
        assert!(status.success());
        let sha256 = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
        (archive, sha256)
    }
}

/// Writes `body` to `path` as an executable through `sh`, so this process never holds `path` open
/// for writing: a child another test thread forks meanwhile would inherit it, and Linux refuses to
/// run a file held open for writing ("Text file busy").
fn executable(path: &Path, body: &str) {
    let mut sh = std::process::Command::new("sh")
        .args(["-c", "cat > \"$0\" && chmod 755 \"$0\""])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn_locked()
        .unwrap();
    sh.stdin.take().unwrap().write_all(body.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status_locked()
        .is_ok_and(|status| status.success())
}

const QUIET: &str = "#!/bin/sh\nexit 0\n";

/// A stand-in provider that speaks eevee's contract as `<program> serve`, as eevee's fake
/// provider does: it answers `initialize` with contract version 1, then runs `on_check`, shell
/// with the request's id in `$id`, for each `check`. `log`, when given, gets its arguments, one
/// per line, then each `initialize` request as it came. It reads each request's id with the shell's
/// own expansions, so answering `initialize` starts no process a loaded machine is slow to start.
fn contract_provider(log: Option<&Path>, on_check: &str) -> String {
    let log = log.map_or_else(|| "/dev/null".to_owned(), |log| log.display().to_string());
    format!(
        r#"#!/bin/sh
printf '%s\n' "$@" > '{log}'
while IFS= read -r line; do
  id=${{line##*'"id":'}}
  id=${{id%%[!0-9]*}}
  case "$line" in
    *'"method":"initialize"'*)
      printf '%s\n' "$line" >> '{log}'
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"contract_versions":[1],"capabilities":{{"snapshots":true,"network_allowlist":true,"services":true,"stdin":true,"max_lifetime_seconds":2592000,"max_cpu":null,"max_memory":null}}}}}}\n' "$id" ;;
    *'"method":"check"'*)
      {on_check} ;;
  esac
done
"#
    )
}

/// `check`'s answer that the provider can work.
const READY: &str = r#"printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id""#;

/// The options the stand-in's `initialize` got, from its `log`.
fn initialized_options(log: &Path) -> serde_json::Value {
    let text = fs::read_to_string(log).unwrap();
    let line = text
        .lines()
        .find(|line| line.starts_with('{'))
        .expect("the provider was initialized");
    let request: serde_json::Value = serde_json::from_str(line).unwrap();
    request["params"]["options"].clone()
}

/// The arguments the stand-in got, from its `log`.
fn arguments(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap()
        .lines()
        .take_while(|line| !line.starts_with('{'))
        .map(str::to_owned)
        .collect()
}

fn job(key: &str, label: &str, local_only: bool) -> ExecutionJob {
    ExecutionJob {
        key: key.to_owned(),
        label: label.to_owned(),
        local_only,
    }
}

/// The products the screen lists here: Prompting Time's own, then two invented plugins that
/// declare their jobs as Wooper's and Golem's manifests do.
fn products() -> Vec<ExecutionProduct> {
    vec![
        ExecutionProduct::prompting_time(),
        ExecutionProduct {
            title: "Reviewer".to_owned(),
            execution: ExecutionConfig {
                section: "wooper".to_owned(),
                jobs: vec![
                    job("review", "Reviews", false),
                    job("ask", "Asks", true),
                    job("swarm", "Swarms", true),
                ],
                settings: Vec::new(),
            },
        },
        ExecutionProduct {
            title: "Climber".to_owned(),
            execution: ExecutionConfig {
                section: "golem".to_owned(),
                jobs: vec![
                    job("draft_calls", "Draft calls", false),
                    job("judge_calls", "Judge calls", false),
                    job("tool_calls", "Tool-using calls", false),
                ],
                settings: vec![
                    ExecutionSetting {
                        key: "calls_image".to_owned(),
                        label: "Image for draft and judge calls".to_owned(),
                    },
                    ExecutionSetting {
                        key: "tools_image".to_owned(),
                        label: "Image for tool-using calls".to_owned(),
                    },
                ],
            },
        },
    ]
}

fn find_job<'a>(settings: &'a ExecutionSettings, section: &str, key: &str) -> &'a JobSetting {
    settings
        .products
        .iter()
        .find(|product| product.section == section)
        .and_then(|product| product.jobs.iter().find(|job| job.key == key))
        .unwrap_or_else(|| panic!("{section}.{key} is listed"))
}

fn setting_value(settings: &ExecutionSettings, section: &str, key: &str) -> Option<String> {
    settings
        .products
        .iter()
        .find(|product| product.section == section)
        .and_then(|product| product.settings.iter().find(|setting| setting.key == key))
        .unwrap_or_else(|| panic!("{section}.{key} is listed"))
        .value
        .clone()
}

fn job_change(section: &str, key: &str, provider: Option<&str>) -> SettingChange {
    SettingChange::Job {
        section: section.to_owned(),
        job: key.to_owned(),
        provider: provider.map(str::to_owned),
    }
}

fn text_change(section: &str, key: &str, value: Option<&str>) -> SettingChange {
    SettingChange::Setting {
        section: section.to_owned(),
        key: key.to_owned(),
        value: value.map(str::to_owned),
    }
}

#[test]
fn a_job_left_on_an_uninstalled_provider_shows_as_not_installed() {
    let fixture = Fixture::new();
    fixture.installed(QUIET);
    fs::write(
        fixture.config(),
        "default = \"local\"\n\n[providers.gone]\ncommand = \"/nowhere/gone\"\n\n[wooper]\nreview = \"gone\"\ndefault = \"elsewhere\"\n\n[golem]\ndraft_calls = \"fake\"\ncalls_image = \"registry.example/golem-calls:1\"\n",
    )
    .unwrap();

    let settings = fixture.execution().load_settings(&products()).unwrap();

    assert_eq!(settings.default.as_deref(), Some("local"));
    // A product's own default, which its unset jobs run on before the top-level one.
    let wooper = settings
        .products
        .iter()
        .find(|product| product.section == "wooper")
        .unwrap();
    assert_eq!(wooper.default.as_deref(), Some("elsewhere"));
    assert!(
        settings
            .products
            .iter()
            .filter(|product| product.section != "wooper")
            .all(|product| product.default.is_none())
    );
    assert!(
        settings
            .providers
            .iter()
            .any(|provider| provider.name == "elsewhere" && !provider.installed)
    );
    let review = find_job(&settings, "wooper", "review");
    assert_eq!(review.provider.as_deref(), Some("gone"));
    assert!(review.editable);
    assert_eq!(review.label, "Reviews");
    let gone = settings
        .providers
        .iter()
        .find(|provider| provider.name == "gone")
        .expect("a provider the config names is listed");
    assert!(!gone.installed);
    let fake = settings
        .providers
        .iter()
        .find(|provider| provider.name == "fake")
        .unwrap();
    assert!(fake.installed);
    assert_eq!(fake.title, "Fake Cloud");
    assert_eq!(fake.version.as_deref(), Some("0.1.0"));
    assert!(fake.needs_key);
    assert_eq!(
        setting_value(&settings, "golem", "calls_image").as_deref(),
        Some("registry.example/golem-calls:1")
    );
    assert_eq!(setting_value(&settings, "golem", "tools_image"), None);

    let listed: Vec<_> = settings
        .products
        .iter()
        .flat_map(|product| {
            product.jobs.iter().map(|job| {
                (
                    product.title.as_str(),
                    product.section.as_str(),
                    job.key.as_str(),
                    job.label.as_str(),
                    job.editable,
                )
            })
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("Prompting Time", "prompting-time", "chats", "Chats", false),
            ("Reviewer", "wooper", "review", "Reviews", true),
            ("Reviewer", "wooper", "ask", "Asks", false),
            ("Reviewer", "wooper", "swarm", "Swarms", false),
            ("Climber", "golem", "draft_calls", "Draft calls", true),
            ("Climber", "golem", "judge_calls", "Judge calls", true),
            ("Climber", "golem", "tool_calls", "Tool-using calls", true),
        ]
    );
}

#[test]
fn only_the_products_given_are_listed_and_a_section_once() {
    let fixture = Fixture::new();
    let mut given = products();
    // A second plugin claiming a table already listed is shown, holding no jobs of its own and
    // naming the product its jobs are listed under, rather than shown twice or dropped quietly.
    given.push(ExecutionProduct {
        title: "Impostor".to_owned(),
        execution: ExecutionConfig {
            section: "wooper".to_owned(),
            jobs: vec![job("review", "Other reviews", false)],
            settings: vec![ExecutionSetting {
                key: "image".to_owned(),
                label: "Image".to_owned(),
            }],
        },
    });
    let settings = fixture.execution().load_settings(&given).unwrap();
    let titles: Vec<_> = settings
        .products
        .iter()
        .map(|product| (product.title.as_str(), product.shares_with.as_deref()))
        .collect();
    assert_eq!(
        titles,
        [
            ("Prompting Time", None),
            ("Reviewer", None),
            ("Climber", None),
            ("Impostor", Some("Reviewer")),
        ]
    );
    let impostor = settings.products.last().unwrap();
    assert_eq!(impostor.section, "wooper");
    assert!(impostor.jobs.is_empty() && impostor.settings.is_empty());
    assert_eq!(find_job(&settings, "wooper", "review").label, "Reviews");

    let settings = fixture
        .execution()
        .load_settings(&[ExecutionProduct::prompting_time()])
        .unwrap();
    assert_eq!(settings.products.len(), 1);
}

#[tokio::test]
async fn check_stops_a_provider_that_doesnt_answer_within_60_seconds() {
    // eevee's contract gives a provider 60 seconds to answer `check`.
    assert_eq!(CHECK_LIMIT, Duration::from_secs(60));
    let fixture = Fixture::new();
    let pid_file = fixture.path("sleeper.pid");
    // It writes its pid before it answers `initialize`, so the pid is whole once Check returns,
    // then stops reading its stdin and never answers `check`.
    fixture.installed(&contract_provider(None, "exec sleep 600").replacen(
        "#!/bin/sh\n",
        &format!("#!/bin/sh\necho $$ > '{}'\n", pid_file.display()),
        1,
    ));
    let execution = fixture.execution().with_check_limit(Duration::from_secs(1));

    let started = Instant::now();
    let error = execution.check_provider("fake").await.unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(error, ExecutionError::NoAnswer { step: "check", .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("didn't answer check within"),
        "{error}"
    );
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(pid), "the provider was stopped");

    // The screen shows the full limit's words.
    let message = ExecutionError::NoAnswer {
        provider: "fake".to_owned(),
        step: "check",
        limit: CHECK_LIMIT,
    }
    .to_string();
    assert!(
        message.contains("didn't answer check within 60 seconds"),
        "{message}"
    );

    // The screen stays usable: the next call runs as usual.
    execution.load_settings(&products()).unwrap();
}

/// A stand-in provider that runs `on_initialize` before it answers `initialize`, then runs
/// `on_check` for each `check`, as `contract_provider`'s does.
fn slow_provider(on_initialize: &str, on_check: &str) -> String {
    contract_provider(None, on_check).replace(
        "      printf '%s\\n' \"$line\" >> '/dev/null'\n",
        &format!("      printf '%s\\n' \"$line\" >> '/dev/null'\n      {on_initialize}\n"),
    )
}

#[tokio::test]
async fn check_gives_initialize_and_check_each_the_contracts_limit() {
    // eevee gives each request its own limit, so neither counts against the other: a provider
    // that takes most of the limit for each works for jobs and passes Check.
    let fixture = Fixture::new();
    // The provider answers each request once it reads a line from a FIFO the test writes 3 s and
    // 6 s in: whatever it took to start and read a request counts toward its 3 s rather than adding
    // to it, check's limit starts after initialize's answer, and together they pass the limit.
    let gate = fixture.path("gate");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&gate)
            .status_locked()
            .unwrap()
            .success()
    );
    let wait = format!("read -r _ < '{}'", gate.display());
    fixture.installed(&slow_provider(&wait, &format!("{wait}; {READY}")));
    let execution = fixture.execution().with_check_limit(Duration::from_secs(5));
    // Open for reading too, so opening it doesn't wait for the provider.
    let mut gate = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&gate)
        .unwrap();
    let started = tokio::time::Instant::now();
    let opener = tokio::spawn(async move {
        for at in [3, 6] {
            tokio::time::sleep_until(started + Duration::from_secs(at)).await;
            gate.write_all(b"\n").unwrap();
        }
    });
    execution.check_provider("fake").await.unwrap();
    opener.await.unwrap();
    assert!(started.elapsed() >= Duration::from_secs(6));
}

#[tokio::test]
async fn check_says_which_request_the_provider_didnt_answer() {
    let fixture = Fixture::new();
    // It answers `initialize` after the limit, and is stopped once it does.
    fixture.installed(&slow_provider("sleep 3", READY));
    let execution = fixture.execution().with_check_limit(Duration::from_secs(1));
    let started = Instant::now();
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(
            error,
            ExecutionError::NoAnswer {
                step: "initialize",
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "Fake Cloud didn't answer initialize within 1 second"
    );
}

#[tokio::test]
async fn check_reports_the_providers_reason() {
    let fixture = Fixture::new();
    // It answers `check` with the contract's error of another kind than `auth`.
    fixture.installed(&contract_provider(
        None,
        r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"the region is full","data":{"kind":"quota","retry_after_seconds":null}}}\n' "$id""#,
    ));
    let execution = fixture.execution();

    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        matches!(
            error,
            ExecutionError::Failed {
                command: "check",
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("the region is full"), "{error}");

    // An `auth` error says the provider needs its user to sign in, with its message.
    fixture.installed(&contract_provider(
        None,
        r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"the key was refused: run set-key again","data":{"kind":"auth","retry_after_seconds":null}}}\n' "$id""#,
    ));
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        matches!(
            error,
            ExecutionError::NeedsSignIn { ref provider, ref reason }
                if provider == "Fake Cloud" && reason == "the key was refused: run set-key again"
        ),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "Fake Cloud needs sign-in: the key was refused: run set-key again"
    );
    // So does one from `initialize`.
    fixture.installed(&slow_provider(
        r#"printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"sign in with fake login","data":{"kind":"auth","retry_after_seconds":null}}}\n' "$id"; continue"#,
        READY,
    ));
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        matches!(error, ExecutionError::NeedsSignIn { ref reason, .. } if reason == "sign in with fake login"),
        "{error:?}"
    );

    // A program that doesn't serve the contract, such as one with only a one-shot `check`, fails
    // the check as it would fail a job, saying what it wrote as it exited.
    fixture.installed(
        "#!/bin/sh\nif [ \"$1\" = check ]; then exit 0; fi\necho 'usage: fake check' >&2\nexit 2\n",
    );
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        matches!(
            error,
            ExecutionError::Failed {
                command: "check",
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("usage: fake check"), "{error}");

    let error = execution.check_provider("missing").await.unwrap_err();
    assert!(
        matches!(error, ExecutionError::NotInstalled(ref name) if name == "missing"),
        "{error:?}"
    );
}

#[tokio::test]
async fn set_key_sends_the_key_on_stdin_and_a_failure_never_echoes_it() {
    let fixture = Fixture::new();
    let received = fixture.path("received");
    let arguments = fixture.path("arguments");
    fixture.installed(&format!(
        "#!/bin/sh\necho \"$@\" > '{arguments}'\nIFS= read -r key\nprintf '%s' \"$key\" > '{received}'\nif [ \"$key\" = bad-secret-123 ]; then\n  echo \"starting\" >&2\n  echo \"the key bad-secret-123 was refused (bad-secret-123)\" >&2\n  exit 2\nfi\nexit 0\n",
        arguments = arguments.display(),
        received = received.display()
    ));
    let execution = fixture.execution();

    execution
        .set_provider_key("fake", "good-secret-456\n")
        .await
        .unwrap();
    assert_eq!(fs::read_to_string(&received).unwrap(), "good-secret-456");
    assert_eq!(fs::read_to_string(&arguments).unwrap().trim(), "set-key");

    let error = execution
        .set_provider_key("fake", "bad-secret-123")
        .await
        .unwrap_err();
    let message = error.to_string();
    assert!(!message.contains("bad-secret-123"), "{message}");
    assert!(!format!("{error:?}").contains("bad-secret-123"));
    assert!(
        message.contains("the key ••• was refused (•••)"),
        "{message}"
    );
    assert!(!message.contains("starting"), "{message}");

    // Nothing Prompting Time keeps holds the key: only the stand-in provider, whose script names
    // the key it refuses, and the file it wrote the key to.
    let script = fixture.providers().join("fake/bin/fake");
    for entry in walk(fixture.root.path()) {
        if entry == received || entry == script || !entry.is_file() {
            continue;
        }
        let text = fs::read(&entry).unwrap();
        assert!(
            !String::from_utf8_lossy(&text).contains("secret"),
            "{} holds the key",
            entry.display()
        );
    }

    for refused in ["", "  \n", "two\nlines"] {
        assert!(
            matches!(
                execution.set_provider_key("fake", refused).await,
                Err(ExecutionError::Invalid(_))
            ),
            "{refused:?}"
        );
    }
}

fn walk(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                folders.push(path.clone());
            }
            found.push(path);
        }
    }
    found
}

#[tokio::test]
async fn installing_over_a_provider_replaces_it_and_a_bad_checksum_leaves_the_old_one() {
    let fixture = Fixture::new();
    fs::write(fixture.config(), "# My providers\n[wooper]\nfoo = 1\n").unwrap();
    let build = fixture.path("build");
    let execution = fixture.execution();

    let first = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
    fs::write(first.join("only-in-0.1.0"), "old").unwrap();
    let (archive, sha256) = fixture.archive(&first, "fake-0.1.0.tar.gz");
    let entry = execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256: sha256.to_ascii_uppercase(),
        })
        .await
        .unwrap();
    assert_eq!(entry.name, "fake");
    assert_eq!(entry.version.as_deref(), Some("0.1.0"));
    assert!(entry.installed);
    let installed = fixture.providers().join("fake");
    assert!(installed.join("only-in-0.1.0").is_file());

    let second = fixture.provider_folder(&build, "fake-0.2.0", "fake", "0.2.0", &[1, 2], QUIET);
    let (archive, sha256) = fixture.archive(&second, "fake-0.2.0.tar.gz");
    let entry = execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();
    assert_eq!(entry.version.as_deref(), Some("0.2.0"));
    assert!(!installed.join("only-in-0.1.0").exists(), "replaced whole");
    let config = fs::read_to_string(fixture.config()).unwrap();
    assert!(
        config.starts_with("# My providers\n[wooper]\nfoo = 1\n"),
        "{config}"
    );
    let command = installed.join("bin/fake").display().to_string();
    assert!(
        config.contains(&format!("[providers.fake]\ncommand = \"{command}\"")),
        "{config}"
    );

    let third = fixture.provider_folder(&build, "fake-0.3.0", "fake", "0.3.0", &[1], QUIET);
    let (archive, sha256) = fixture.archive(&third, "fake-0.3.0.tar.gz");
    let error = execution
        .install_provider(PluginSource::Archive {
            path: archive.clone(),
            sha256: "0".repeat(64),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(error, ExecutionError::ChecksumMismatch { ref actual, .. } if *actual == sha256),
        "{error:?}"
    );
    let settings = execution.load_settings(&products()).unwrap();
    assert_eq!(settings.providers.len(), 1);
    assert_eq!(settings.providers[0].version.as_deref(), Some("0.2.0"));
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), config);
    let staging: Vec<_> = fs::read_dir(fixture.providers().join(".staging"))
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(staging.is_empty(), "nothing is left in the staging folder");

    // A folder isn't a provider source.
    assert!(matches!(
        execution
            .install_provider(PluginSource::Folder { path: third })
            .await,
        Err(ExecutionError::Invalid(_))
    ));
}

#[tokio::test]
async fn an_install_with_a_config_it_cant_read_leaves_the_old_provider() {
    let fixture = Fixture::new();
    let build = fixture.path("build");
    let execution = fixture.execution();
    let first = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
    let (archive, sha256) = fixture.archive(&first, "fake-0.1.0.tar.gz");
    execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();
    let installed = fixture.providers().join("fake");
    let manifest = fs::read_to_string(installed.join("provider.json")).unwrap();

    // The config stops parsing; installing 0.2.0 fails and leaves 0.1.0 and the config as they were.
    fs::write(fixture.config(), "[wooper\n").unwrap();
    let second = fixture.provider_folder(&build, "fake-0.2.0", "fake", "0.2.0", &[1], QUIET);
    let (archive, sha256) = fixture.archive(&second, "fake-0.2.0.tar.gz");
    let error = execution
        .install_provider(PluginSource::Archive {
            path: archive.clone(),
            sha256: sha256.clone(),
        })
        .await
        .unwrap_err();
    assert!(matches!(error, ExecutionError::Config(_)), "{error:?}");
    assert_eq!(
        fs::read_to_string(installed.join("provider.json")).unwrap(),
        manifest
    );
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), "[wooper\n");
    let staging: Vec<_> = fs::read_dir(fixture.providers().join(".staging"))
        .map(|entries| entries.flatten().collect())
        .unwrap_or_default();
    assert!(staging.is_empty(), "nothing is left in the staging folder");

    // A first install, with nothing to leave, installs nothing either.
    fs::remove_dir_all(&installed).unwrap();
    execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap_err();
    assert!(!installed.exists());
}

#[tokio::test]
async fn a_provider_that_doesnt_speak_contract_version_1_is_refused() {
    let fixture = Fixture::new();
    let build = fixture.path("build");
    let folder = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[2], QUIET);
    let (archive, sha256) = fixture.archive(&folder, "fake.tar.gz");

    let error = fixture
        .execution()
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap_err();

    assert!(matches!(error, ExecutionError::Manifest(_)), "{error:?}");
    assert!(error.to_string().contains("contract version 1"), "{error}");
    assert!(!fixture.providers().join("fake").exists());
    assert!(!fixture.config().exists());
}

#[tokio::test]
async fn an_archive_link_pointing_outside_its_folder_is_refused() {
    for target in ["/etc/hosts", "../../outside", "../.."] {
        let fixture = Fixture::new();
        let build = fixture.path("build");
        let folder = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
        fs::write(build.join("outside"), "outside").unwrap();
        std::os::unix::fs::symlink(target, folder.join("bin/link")).unwrap();
        // A link that stays inside is fine.
        std::os::unix::fs::symlink("fake", folder.join("bin/alias")).unwrap();
        let (archive, sha256) = fixture.archive(&folder, "fake.tar.gz");

        let error = fixture
            .execution()
            .install_provider(PluginSource::Archive {
                path: archive,
                sha256,
            })
            .await
            .unwrap_err();

        assert!(
            matches!(error, ExecutionError::Archive(_)),
            "{target}: {error:?}"
        );
        assert!(error.to_string().contains("bin/link"), "{error}");
        assert!(!fixture.providers().join("fake").exists());
    }
}

#[tokio::test]
async fn saving_changes_only_declared_editable_jobs_and_settings() {
    let fixture = Fixture::new();
    fixture.installed(QUIET);
    let original = "# Where my agents run\ndefault = \"local\"\n\n[providers.fake]\ncommand = \"/somewhere/fake\" # by hand\n\n[wooper]\n# reviews go local for now\nreview = \"local\"\nfoo = 1\n";
    fs::write(fixture.config(), original).unwrap();
    let execution = fixture.execution();
    let products = products();

    let settings = execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![
                    job_change("wooper", "review", Some("fake")),
                    job_change("golem", "tool_calls", Some("local")),
                    text_change(
                        "golem",
                        "calls_image",
                        Some(" registry.example/golem-calls:1 "),
                    ),
                ],
            },
        )
        .await
        .unwrap();

    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(saved.contains("# Where my agents run\n"), "{saved}");
    assert!(
        saved.contains("# reviews go local for now\nreview = \"fake\""),
        "{saved}"
    );
    assert!(saved.contains("foo = 1"), "{saved}");
    assert!(
        saved.contains("command = \"/somewhere/fake\" # by hand"),
        "{saved}"
    );
    assert!(saved.contains("tool_calls = \"local\""), "{saved}");
    assert!(
        saved.contains("calls_image = \"registry.example/golem-calls:1\""),
        "{saved}"
    );
    assert_eq!(
        find_job(&settings, "wooper", "review").provider.as_deref(),
        Some("fake")
    );

    let refused = [
        job_change("wooper", "ask", Some("fake")),
        job_change("prompting-time", "chats", None),
        job_change("wooper", "foo", Some("local")),
        job_change("monopole", "review", Some("local")),
        job_change("golem", "draft_calls", Some("nowhere")),
        SettingChange::Default(Some("fake\nlocal".to_owned())),
        text_change("golem", "tools_image", Some("registry.example/x:1\t")),
        text_change("golem", "draft_calls", Some("local")),
        text_change("wooper", "foo", Some("2")),
    ];
    for change in refused {
        let described = format!("{change:?}");
        let error = execution
            .save_settings(
                &products,
                &ExecutionSettingsChange {
                    // A good change beside a refused one isn't written either.
                    changes: vec![SettingChange::Default(None), change],
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, ExecutionError::Invalid(_)),
            "{described}: {error:?}"
        );
        assert_eq!(
            fs::read_to_string(fixture.config()).unwrap(),
            saved,
            "{described}"
        );
    }

    // Clearing a job lets it fall back to the defaults.
    execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![
                    SettingChange::Default(Some("fake".to_owned())),
                    job_change("wooper", "review", None),
                    text_change("golem", "calls_image", Some("  ")),
                ],
            },
        )
        .await
        .unwrap();
    let settings = execution.load_settings(&products).unwrap();
    assert_eq!(settings.default.as_deref(), Some("fake"));
    assert_eq!(find_job(&settings, "wooper", "review").provider, None);
    assert_eq!(setting_value(&settings, "golem", "calls_image"), None);
    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(saved.contains("foo = 1"), "{saved}");
    assert!(saved.contains("# reviews go local for now"), "{saved}");
}

fn product_default_change(section: &str, provider: Option<&str>) -> SettingChange {
    SettingChange::ProductDefault {
        section: section.to_owned(),
        provider: provider.map(str::to_owned),
    }
}

fn product_default(settings: &ExecutionSettings, section: &str) -> Option<String> {
    settings
        .products
        .iter()
        .find(|product| product.section == section)
        .unwrap_or_else(|| panic!("{section} is listed"))
        .default
        .clone()
}

#[tokio::test]
async fn saving_a_products_default_sets_and_clears_its_key() {
    let fixture = Fixture::new();
    fixture.installed(QUIET);
    let original = "[providers.fake]\ncommand = \"/somewhere/fake\"\n\n[wooper]\n# mine\nfoo = 1\n";
    fs::write(fixture.config(), original).unwrap();
    let execution = fixture.execution();
    let products = products();

    let settings = execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![product_default_change("wooper", Some(" fake "))],
            },
        )
        .await
        .unwrap();
    assert_eq!(
        product_default(&settings, "wooper").as_deref(),
        Some("fake")
    );
    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(
        saved.contains("[wooper]\n# mine\nfoo = 1\ndefault = \"fake\"\n"),
        "{saved}"
    );

    let refused = [
        // Prompting Time's chats run only on this Mac, so its default has nothing to send.
        product_default_change("prompting-time", Some("local")),
        product_default_change("monopole", Some("local")),
        product_default_change("golem", Some("nowhere")),
        product_default_change("golem", Some("fake\nlocal")),
    ];
    for change in refused {
        let described = format!("{change:?}");
        let error = execution
            .save_settings(
                &products,
                &ExecutionSettingsChange {
                    changes: vec![change],
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, ExecutionError::Invalid(_)),
            "{described}: {error:?}"
        );
        assert_eq!(
            fs::read_to_string(fixture.config()).unwrap(),
            saved,
            "{described}"
        );
    }

    let settings = execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![product_default_change("wooper", None)],
            },
        )
        .await
        .unwrap();
    assert_eq!(product_default(&settings, "wooper"), None);
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), original);
}

#[tokio::test]
async fn each_save_lets_plugin_users_read_the_config_and_otherwise_keeps_its_mode() {
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    for plugin_users in [true, false] {
        let fixture = Fixture::new();
        fixture.installed(QUIET);
        let folder = fixture.path("eevee");
        let config = folder.join("config.toml");
        fs::create_dir(&folder).unwrap();
        fs::write(&config, "[providers.fake]\ncommand = \"/somewhere/fake\"\n").unwrap();
        // As the first save under the cloud server's umask, 077, leaves them.
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let execution = Execution::new(ExecutionPaths {
            config: config.clone(),
            providers_dir: fixture.providers(),
            downloader: PathBuf::from("/usr/bin/false"),
            check_like_eevee: false,
        })
        .with_plugin_users(plugin_users);
        let expected = if plugin_users {
            (0o711, 0o644)
        } else {
            (0o700, 0o600)
        };
        for provider in [Some("fake"), None] {
            execution
                .save_settings(
                    &products(),
                    &ExecutionSettingsChange {
                        changes: vec![product_default_change("wooper", provider)],
                    },
                )
                .await
                .unwrap();
            assert_eq!(
                (mode(&folder), mode(&config)),
                expected,
                "plugin users: {plugin_users}"
            );
        }
    }
}

#[tokio::test]
async fn an_install_lets_plugin_users_read_the_provider_and_otherwise_keeps_its_modes() {
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    for plugin_users in [true, false] {
        let fixture = Fixture::new();
        let build = fixture.path("build");
        let folder = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
        // As an archive made under a private umask names them, which tar, run as root, keeps.
        fs::set_permissions(
            folder.join("provider.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::set_permissions(folder.join("bin"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::set_permissions(fixture.providers(), fs::Permissions::from_mode(0o700)).unwrap();
        let (archive, sha256) = fixture.archive(&folder, "fake-0.1.0.tar.gz");
        let execution = fixture.execution().with_plugin_users(plugin_users);
        execution
            .install_provider(PluginSource::Archive {
                path: archive,
                sha256,
            })
            .await
            .unwrap();
        let installed = fixture.providers().join("fake");
        let expected = if plugin_users {
            [0o755, 0o755, 0o644, 0o755]
        } else {
            [0o700, 0o700, 0o600, 0o755]
        };
        assert_eq!(
            [
                fixture.providers(),
                installed.join("bin"),
                installed.join("provider.json"),
                installed.join("bin/fake"),
            ]
            .map(|path| mode(&path)),
            expected,
            "plugin users: {plugin_users}"
        );
    }
}

#[tokio::test]
async fn saving_a_job_on_an_installed_provider_without_a_table_writes_its_command() {
    let fixture = Fixture::new();
    let folder = fixture.installed(QUIET);
    // An install that swapped the folder in but couldn't write the config leaves no table.
    fs::write(fixture.config(), "# mine\n[wooper]\nfoo = 1\n").unwrap();
    let execution = fixture.execution();
    let products = products();

    execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![job_change("wooper", "review", Some("fake"))],
            },
        )
        .await
        .unwrap();

    // eevee finds the provider through the table Save wrote.
    let config = eevee_sandbox::config::Config::load_from(&fixture.config()).unwrap();
    let spec = config.provider_for("wooper", "review").unwrap().unwrap();
    assert_eq!(spec.name, "fake");
    let program = folder.join("bin/fake").canonicalize().unwrap();
    assert_eq!(
        spec.command
            .iter()
            .map(|word| Path::new(word).canonicalize().unwrap())
            .collect::<Vec<_>>(),
        vec![program]
    );
    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(saved.contains("# mine\n"), "{saved}");
    assert!(saved.contains("foo = 1"), "{saved}");

    // A table already there is left as it is.
    fs::write(
        fixture.config(),
        "[providers.fake]\ncommand = \"/somewhere/fake\" # by hand\n",
    )
    .unwrap();
    execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![SettingChange::Default(Some("fake".to_owned()))],
            },
        )
        .await
        .unwrap();
    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(
        saved.contains("command = \"/somewhere/fake\" # by hand"),
        "{saved}"
    );

    // A provider neither installed nor configured is refused by name, and nothing is written.
    let error = execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![job_change("wooper", "review", Some("nowhere"))],
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(error, ExecutionError::Invalid(_)), "{error:?}");
    assert!(error.to_string().contains("nowhere"), "{error}");
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), saved);
}

#[tokio::test]
async fn a_change_the_config_refuses_is_a_save_error_and_writes_nothing() {
    let fixture = Fixture::new();
    // A table with an empty name passes the check that a provider is configured, so eevee's
    // config is what refuses the empty name.
    let original = "[providers.\"\"]\ncommand = \"/somewhere/fake\"\n\n[wooper]\nfoo = 1\n";
    fs::write(fixture.config(), original).unwrap();
    let execution = fixture.execution();
    let products = products();

    for change in [
        job_change("wooper", "review", Some("")),
        job_change("wooper", "review", Some("  ")),
        SettingChange::Default(Some(String::new())),
    ] {
        let described = format!("{change:?}");
        let error = execution
            .save_settings(
                &products,
                &ExecutionSettingsChange {
                    changes: vec![text_change("golem", "calls_image", Some("x")), change],
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, ExecutionError::Invalid(_)),
            "{described}: {error:?}"
        );
        assert!(error.to_string().contains("empty"), "{described}: {error}");
        assert_eq!(
            fs::read_to_string(fixture.config()).unwrap(),
            original,
            "{described}"
        );
    }
}

#[tokio::test]
async fn check_initializes_the_provider_with_its_config_table_as_eevee_does() {
    let fixture = Fixture::new();
    let log = fixture.path("log");
    let folder = fixture.installed(&contract_provider(Some(&log), READY));
    fs::write(
        fixture.config(),
        format!(
            "[providers.fake]\ncommand = \"{}\"\nteam = \"my-team\"\nspot = true\nlimits = {{ cpu = 2 }}\n",
            folder.join("bin/fake").display()
        ),
    )
    .unwrap();

    fixture.execution().check_provider("fake").await.unwrap();

    // Started as `<command> serve` and initialized with the whole table but its command, as
    // eevee's provider_for gives a job's provider its options; the provider picks what it reads.
    assert_eq!(arguments(&log), ["serve"]);
    assert_eq!(
        initialized_options(&log),
        serde_json::json!({"team": "my-team", "spot": true, "limits": {"cpu": 2}})
    );

    // Without a config table, an installed provider's check gets no options.
    fs::remove_file(fixture.config()).unwrap();
    fixture.execution().check_provider("fake").await.unwrap();
    assert_eq!(initialized_options(&log), serde_json::json!({}));
}

#[tokio::test]
async fn check_runs_the_command_the_config_table_names_rather_than_the_manifests() {
    let fixture = Fixture::new();
    let ran = fixture.path("ran");
    let manifest_log = fixture.path("manifest-log");
    fixture.installed(&contract_provider(Some(&manifest_log), READY));
    // The command eevee runs for jobs on `fake`, set by hand to a program outside its folder.
    let elsewhere = fixture.path("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let program = elsewhere.join("fake-from-the-config");
    executable(&program, &contract_provider(Some(&ran), READY));
    fs::write(
        fixture.config(),
        format!(
            "[providers.fake]\ncommand = [\"{}\", \"--verbose\"]\n",
            program.display()
        ),
    )
    .unwrap();
    let execution = fixture.execution();

    execution.check_provider("fake").await.unwrap();
    assert_eq!(arguments(&ran), ["--verbose", "serve"]);
    assert!(!manifest_log.exists(), "the manifest's command didn't run");

    // A table naming a program that isn't there fails the check, as the job would fail, rather
    // than pass by running the manifest's.
    fs::remove_file(&ran).unwrap();
    fs::write(
        fixture.config(),
        "[providers.fake]\ncommand = \"/nowhere/fake\"\n",
    )
    .unwrap();
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(error.to_string().contains("/nowhere/fake"), "{error}");
    assert!(!manifest_log.exists(), "the manifest's command didn't run");

    // A command eevee can't read is the config's error, as it is for the job.
    fs::write(fixture.config(), "[providers.fake]\ncommand = 7\n").unwrap();
    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        matches!(error, ExecutionError::Config(ref message) if message.contains("providers.fake.command")),
        "{error:?}"
    );
    assert!(!manifest_log.exists(), "the manifest's command didn't run");

    // Only without a table does the manifest's command run.
    fs::remove_file(fixture.config()).unwrap();
    execution.check_provider("fake").await.unwrap();
    assert_eq!(arguments(&manifest_log), ["serve"]);
}

#[tokio::test]
async fn an_install_first_clears_what_an_interrupted_install_left_in_staging() {
    let fixture = Fixture::new();
    let leftover = fixture.providers().join(".staging/0123-crashed/fake");
    fs::create_dir_all(&leftover).unwrap();
    fs::write(leftover.join("provider.json"), "{}").unwrap();
    let build = fixture.path("build");
    let folder = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
    let (archive, sha256) = fixture.archive(&folder, "fake.tar.gz");

    fixture
        .execution()
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();

    let staging: Vec<_> = fs::read_dir(fixture.providers().join(".staging"))
        .unwrap()
        .flatten()
        .collect();
    assert!(staging.is_empty(), "{staging:?}");
}

#[tokio::test]
async fn quitting_stops_a_provider_download_and_clears_its_staging_folder() {
    let fixture = Fixture::new();
    let pid_file = fixture.path("download.pid");
    // A stand-in downloader that writes part of the archive, then hangs as a slow download does.
    // It renames the pid file into place, so the test never reads it half written.
    let downloader = fixture.path("slow-curl");
    executable(
        &downloader,
        &format!(
            "#!/bin/sh\nwhile [ \"$1\" != --output ]; do shift; done\necho partial > \"$2\"\nsleep 600 &\necho $! > '{0}.tmp' && mv '{0}.tmp' '{0}'\nwait\n",
            pid_file.display()
        ),
    );
    let execution = Execution::new(ExecutionPaths {
        config: fixture.config(),
        providers_dir: fixture.providers(),
        downloader,
        check_like_eevee: false,
    });

    let install = execution.install_provider(PluginSource::Release {
        url: "https://example.test/fake-provider-0.1.0.tar.gz".to_owned(),
        sha256: "a".repeat(64),
    });
    let quit = async {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !pid_file.exists() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(pid_file.exists(), "the download started");
        execution.shutdown().await;
    };
    let (installed, ()) = tokio::time::timeout(Duration::from_secs(20), async {
        tokio::join!(install, quit)
    })
    .await
    .expect("quitting stops the install");

    assert!(
        matches!(installed, Err(ExecutionError::Quitting)),
        "{installed:?}"
    );
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!alive(pid), "the download's process group was stopped");
    assert!(
        !fixture.providers().join(".staging").exists(),
        "the staging folder is removed"
    );

    // An install asked for once Prompting Time is quitting doesn't start.
    let error = execution
        .install_provider(PluginSource::Release {
            url: "https://example.test/fake-provider-0.1.0.tar.gz".to_owned(),
            sha256: "a".repeat(64),
        })
        .await
        .unwrap_err();
    assert!(matches!(error, ExecutionError::Quitting), "{error:?}");
    assert!(!fixture.providers().join(".staging").exists());
}

#[tokio::test]
async fn a_provider_set_up_by_hand_in_the_config_can_be_picked_and_checked() {
    let fixture = Fixture::new();
    // As eevee's README sets one up: a command outside the providers folder, with an option.
    let checkout = fixture.path("checkout/bin");
    fs::create_dir_all(&checkout).unwrap();
    let log = fixture.path("log");
    let program = checkout.join("by-hand-provider");
    executable(&program, &contract_provider(Some(&log), READY));
    fs::write(
        fixture.config(),
        format!(
            "[providers.byhand]\ncommand = [\"{}\", \"--verbose\"]\nteam = \"my-team\"\n\n[providers.gone]\ncommand = \"/nowhere/gone\"\n",
            program.display()
        ),
    )
    .unwrap();
    let execution = fixture.execution();

    let settings = execution.load_settings(&products()).unwrap();
    let byhand = settings
        .providers
        .iter()
        .find(|provider| provider.name == "byhand")
        .unwrap();
    assert!(!byhand.installed);
    assert!(byhand.configured, "{byhand:?}");
    // A table whose command is gone, as a removed provider's folder leaves it, isn't usable.
    let gone = settings
        .providers
        .iter()
        .find(|provider| provider.name == "gone")
        .unwrap();
    assert!(!gone.installed && !gone.configured, "{gone:?}");

    execution
        .save_settings(
            &products(),
            &ExecutionSettingsChange {
                changes: vec![job_change("wooper", "review", Some("byhand"))],
            },
        )
        .await
        .unwrap();

    // Its check serves the configured command and initializes it with the table's options, as
    // eevee does for a job.
    execution.check_provider("byhand").await.unwrap();
    assert_eq!(arguments(&log), ["--verbose", "serve"]);
    assert_eq!(
        initialized_options(&log),
        serde_json::json!({"team": "my-team"})
    );
    assert!(matches!(
        execution.check_provider("gone").await,
        Err(ExecutionError::NotInstalled(_))
    ));
}

#[tokio::test]
async fn set_key_gives_the_key_to_the_command_the_config_table_names() {
    let fixture = Fixture::new();
    let ran = fixture.path("ran");
    fixture.installed(&format!(
        "#!/bin/sh\nIFS= read -r key\necho \"manifest $* $key\" >> '{}'\nexit 0\n",
        ran.display()
    ));
    // The command eevee runs for jobs on `fake`, set by hand to a program outside its folder.
    let elsewhere = fixture.path("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let program = elsewhere.join("fake-from-the-config");
    executable(
        &program,
        &format!(
            "#!/bin/sh\nIFS= read -r key\necho \"table $* $key\" >> '{}'\nexit 0\n",
            ran.display()
        ),
    );
    fs::write(
        fixture.config(),
        format!(
            "[providers.fake]\ncommand = [\"{}\", \"--verbose\"]\nteam = \"my-team\"\n",
            program.display()
        ),
    )
    .unwrap();
    let execution = fixture.execution();

    execution.set_provider_key("fake", "key-1").await.unwrap();
    assert_eq!(
        fs::read_to_string(&ran).unwrap(),
        "table --verbose set-key key-1\n"
    );

    // A table naming a program that isn't there fails, and the installed program gets no key.
    fs::remove_file(&ran).unwrap();
    fs::write(
        fixture.config(),
        "[providers.fake]\ncommand = \"/nowhere/fake\"\n",
    )
    .unwrap();
    let error = execution
        .set_provider_key("fake", "key-2")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("/nowhere/fake"), "{error}");
    assert!(!ran.exists(), "the manifest's command didn't run");

    // A command eevee can't read is the config's error.
    fs::write(fixture.config(), "[providers.fake]\ncommand = 7\n").unwrap();
    let error = execution
        .set_provider_key("fake", "key-3")
        .await
        .unwrap_err();
    assert!(
        matches!(error, ExecutionError::Config(ref message) if message.contains("providers.fake.command")),
        "{error:?}"
    );
    assert!(!ran.exists(), "the manifest's command didn't run");

    // Only without a table does the manifest's command get the key.
    fs::remove_file(fixture.config()).unwrap();
    execution.set_provider_key("fake", "key-4").await.unwrap();
    assert_eq!(
        fs::read_to_string(&ran).unwrap(),
        "manifest set-key key-4\n"
    );
}

#[tokio::test]
async fn installing_leaves_a_command_set_by_hand_and_the_row_says_so() {
    let fixture = Fixture::new();
    let build = fixture.path("build");
    let elsewhere = fixture.path("dev/fake");
    fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
    executable(&elsewhere, QUIET);
    let config = format!(
        "# Mine\n[wooper]\nreview = \"fake\"\n\n[providers.fake]\ncommand = \"{}\"\nteam = \"my-team\"\n",
        elsewhere.display()
    );
    fs::write(fixture.config(), &config).unwrap();
    let execution = fixture.execution();

    let release = fixture.provider_folder(&build, "fake-0.1.0", "fake", "0.1.0", &[1], QUIET);
    let (archive, sha256) = fixture.archive(&release, "fake-0.1.0.tar.gz");
    let entry = execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();

    // Jobs keep running the program set by hand, and the row says the config runs another one.
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), config);
    assert!(entry.installed && entry.runs_other_program, "{entry:?}");
    let settings = execution.load_settings(&products()).unwrap();
    let row = settings
        .providers
        .iter()
        .find(|provider| provider.name == "fake")
        .unwrap();
    assert!(row.installed && row.runs_other_program, "{row:?}");

    // A table whose command points into the provider's installed folder, as an earlier install
    // writes it, gets the new command; its other keys stay.
    let installed = fixture.providers().join("fake");
    fs::write(
        fixture.config(),
        format!(
            "[providers.fake]\ncommand = \"{}\"\nteam = \"my-team\"\n",
            installed.join("bin/old-fake").display()
        ),
    )
    .unwrap();
    let (archive, sha256) = fixture.archive(&release, "fake-0.1.0.tar.gz");
    let entry = execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();
    assert!(!entry.runs_other_program, "{entry:?}");
    let written = fs::read_to_string(fixture.config()).unwrap();
    assert!(
        written.contains(&format!(
            "command = \"{}\"",
            installed.join("bin/fake").display()
        )),
        "{written}"
    );
    assert!(written.contains("team = \"my-team\""), "{written}");
    let settings = execution.load_settings(&products()).unwrap();
    assert!(!settings.providers[0].runs_other_program);

    // A command that only looks inside the folder, through `..`, is set by hand too.
    let sneaky = format!(
        "[providers.fake]\ncommand = \"{}/../../dev/fake\"\n",
        installed.display()
    );
    fs::write(fixture.config(), &sneaky).unwrap();
    let (archive, sha256) = fixture.archive(&release, "fake-0.1.0.tar.gz");
    let entry = execution
        .install_provider(PluginSource::Archive {
            path: archive,
            sha256,
        })
        .await
        .unwrap();
    assert!(entry.runs_other_program, "{entry:?}");
    assert_eq!(fs::read_to_string(fixture.config()).unwrap(), sneaky);
}

#[tokio::test]
async fn set_key_runs_only_for_an_installed_provider_whose_manifest_takes_a_key() {
    // eevee's contract has no `set-key`; a provider's manifest says it takes one, with
    // `needs_key`, so only an installed provider whose manifest says so gets the key.
    let fixture = Fixture::new();
    let ran = fixture.path("ran");
    let script = format!(
        "#!/bin/sh\nIFS= read -r key\necho \"$* $key\" >> '{}'\nexit 0\n",
        ran.display()
    );
    let folder = fixture.installed(&script);
    let manifest = folder.join("provider.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["needs_key"] = serde_json::json!(false);
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    // A provider set up by hand has no manifest to say it takes a key.
    let program = fixture.path("by-hand-provider");
    executable(&program, &script);
    fs::write(
        fixture.config(),
        format!("[providers.byhand]\ncommand = \"{}\"\n", program.display()),
    )
    .unwrap();
    let execution = fixture.execution();

    for name in ["fake", "byhand"] {
        let error = execution.set_provider_key(name, "key-1").await.unwrap_err();
        assert!(matches!(error, ExecutionError::Invalid(_)), "{error:?}");
        assert!(error.to_string().contains("key"), "{error}");
        assert!(!ran.exists(), "{name}'s program got no key");
    }
    let settings = execution.load_settings(&products()).unwrap();
    assert!(
        settings
            .providers
            .iter()
            .all(|provider| !provider.needs_key)
    );
}

#[tokio::test]
async fn saving_a_job_on_a_provider_whose_table_has_no_command() {
    let fixture = Fixture::new();
    let folder = fixture.installed(QUIET);
    // A table that sets only an option, as one written by hand before the install, or by an
    // install that couldn't write the config, leaves it.
    fs::write(
        fixture.config(),
        "[providers.fake]\nteam = \"my-team\"\n\n[providers.nocommand]\nteam = \"my-team\"\n",
    )
    .unwrap();
    let execution = fixture.execution();
    let products = products();

    // An installed provider's table gets the command its manifest names, and keeps its options.
    execution
        .save_settings(
            &products,
            &ExecutionSettingsChange {
                changes: vec![job_change("wooper", "review", Some("fake"))],
            },
        )
        .await
        .unwrap();
    let config = eevee_sandbox::config::Config::load_from(&fixture.config()).unwrap();
    let spec = config.provider_for("wooper", "review").unwrap().unwrap();
    assert_eq!(
        spec.command
            .iter()
            .map(|word| Path::new(word).canonicalize().unwrap())
            .collect::<Vec<_>>(),
        vec![folder.join("bin/fake").canonicalize().unwrap()]
    );
    assert_eq!(spec.options, serde_json::json!({"team": "my-team"}));

    // One that isn't installed is refused by name, and nothing is written.
    let saved = fs::read_to_string(fixture.config()).unwrap();
    for change in [
        job_change("golem", "draft_calls", Some("nocommand")),
        SettingChange::Default(Some("nocommand".to_owned())),
    ] {
        let error = execution
            .save_settings(
                &products,
                &ExecutionSettingsChange {
                    changes: vec![change],
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(error, ExecutionError::Invalid(_)), "{error:?}");
        assert!(error.to_string().contains("nocommand"), "{error}");
        assert_eq!(fs::read_to_string(fixture.config()).unwrap(), saved);
    }
}
