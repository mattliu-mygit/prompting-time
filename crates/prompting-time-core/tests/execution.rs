//! Where agent work runs: the eevee config the Settings screen reads and writes, and the providers
//! Prompting Time installs, checks, and gives a key. Every provider here is a stand-in shell script
//! in a temporary folder; nothing reaches a real provider.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use prompting_time_core::execution::{
    CHECK_LIMIT, Execution, ExecutionError, ExecutionPaths, ExecutionSettingsChange, GolemImage,
    SettingChange,
};
use prompting_time_core::plugins::PluginSource;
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
        let status = std::process::Command::new("/usr/bin/tar")
            .env("COPYFILE_DISABLE", "1")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(folder.parent().unwrap())
            .arg(folder.file_name().unwrap())
            .status()
            .unwrap();
        assert!(status.success());
        let sha256 = format!("{:x}", Sha256::digest(fs::read(&archive).unwrap()));
        (archive, sha256)
    }
}

fn executable(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn alive(pid: u32) -> bool {
    std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

const QUIET: &str = "#!/bin/sh\nexit 0\n";

#[test]
fn a_job_left_on_an_uninstalled_provider_shows_as_not_installed() {
    let fixture = Fixture::new();
    fixture.installed(QUIET);
    fs::write(
        fixture.config(),
        "default = \"local\"\n\n[providers.gone]\ncommand = \"/nowhere/gone\"\n\n[whooper]\nreview = \"gone\"\n\n[golem]\ndraft_calls = \"fake\"\ncalls_image = \"registry.example/golem-calls:1\"\n",
    )
    .unwrap();

    let settings = fixture.execution().load_settings().unwrap();

    assert_eq!(settings.default.as_deref(), Some("local"));
    let review = settings
        .jobs
        .iter()
        .find(|job| job.product == "whooper" && job.job == "review")
        .unwrap();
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
        settings.golem_images.calls_image.as_deref(),
        Some("registry.example/golem-calls:1")
    );
    assert_eq!(settings.golem_images.tools_image, None);

    let jobs: Vec<_> = settings
        .jobs
        .iter()
        .map(|job| {
            (
                job.product.as_str(),
                job.job.as_str(),
                job.label.as_str(),
                job.editable,
            )
        })
        .collect();
    assert_eq!(
        jobs,
        [
            ("whooper", "review", "Reviews", true),
            ("whooper", "ask", "Asks", false),
            ("whooper", "swarm", "Swarms", false),
            ("golem", "draft_calls", "Draft calls", true),
            ("golem", "judge_calls", "Judge calls", true),
            ("golem", "tool_calls", "Tool-using calls", true),
            ("prompting-time", "chats", "Chats", false),
        ]
    );
}

#[tokio::test]
async fn check_stops_a_provider_that_doesnt_answer_within_30_seconds() {
    assert_eq!(CHECK_LIMIT, Duration::from_secs(30));
    let fixture = Fixture::new();
    let pid_file = fixture.path("sleeper.pid");
    fixture.installed(&format!(
        "#!/bin/sh\nif [ \"$1\" = check ]; then\n  sleep 600 &\n  echo $! > '{}'\n  wait\nfi\nexit 0\n",
        pid_file.display()
    ));
    let execution = fixture.execution().with_check_limit(Duration::from_secs(1));

    let started = Instant::now();
    let error = execution.check_provider("fake").await.unwrap_err();

    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        matches!(error, ExecutionError::NoAnswer { .. }),
        "{error:?}"
    );
    assert!(
        error.to_string().contains("didn't answer within"),
        "{error}"
    );
    let pid: u32 = fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(pid), "the provider's process group was stopped");

    // The screen shows the full limit's words.
    let message = ExecutionError::NoAnswer {
        provider: "fake".to_owned(),
        limit: CHECK_LIMIT,
    }
    .to_string();
    assert!(
        message.contains("didn't answer within 30 seconds"),
        "{message}"
    );

    // The screen stays usable: the next call runs as usual.
    execution.load_settings().unwrap();
}

#[tokio::test]
async fn check_reports_the_providers_reason() {
    let fixture = Fixture::new();
    fixture.installed(
        "#!/bin/sh\necho 'starting' >&2\necho 'the key was refused: run set-key again' >&2\nexit 1\n",
    );
    let execution = fixture.execution();

    let error = execution.check_provider("fake").await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("the key was refused: run set-key again"),
        "{error}"
    );
    assert!(!error.to_string().contains("starting"), "{error}");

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
    fs::write(fixture.config(), "# My providers\n[whooper]\nfoo = 1\n").unwrap();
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
        config.starts_with("# My providers\n[whooper]\nfoo = 1\n"),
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
    let settings = execution.load_settings().unwrap();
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
async fn saving_changes_only_editable_jobs_and_golem_images() {
    let fixture = Fixture::new();
    fixture.installed(QUIET);
    let original = "# Where my agents run\ndefault = \"local\"\n\n[providers.fake]\ncommand = \"/somewhere/fake\" # by hand\n\n[whooper]\n# reviews go local for now\nreview = \"local\"\nfoo = 1\n";
    fs::write(fixture.config(), original).unwrap();
    let execution = fixture.execution();

    let settings = execution
        .save_settings(&ExecutionSettingsChange {
            changes: vec![
                SettingChange::Job {
                    product: "whooper".to_owned(),
                    job: "review".to_owned(),
                    provider: Some("fake".to_owned()),
                },
                SettingChange::Job {
                    product: "golem".to_owned(),
                    job: "tool_calls".to_owned(),
                    provider: Some("local".to_owned()),
                },
                SettingChange::GolemImage {
                    image: GolemImage::Calls,
                    value: Some(" registry.example/golem-calls:1 ".to_owned()),
                },
            ],
        })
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
    let review = settings
        .jobs
        .iter()
        .find(|job| job.job == "review")
        .unwrap();
    assert_eq!(review.provider.as_deref(), Some("fake"));

    let refused = [
        SettingChange::Job {
            product: "whooper".to_owned(),
            job: "ask".to_owned(),
            provider: Some("fake".to_owned()),
        },
        SettingChange::Job {
            product: "prompting-time".to_owned(),
            job: "chats".to_owned(),
            provider: None,
        },
        SettingChange::Job {
            product: "whooper".to_owned(),
            job: "foo".to_owned(),
            provider: Some("local".to_owned()),
        },
        SettingChange::Job {
            product: "golem".to_owned(),
            job: "draft_calls".to_owned(),
            provider: Some("nowhere".to_owned()),
        },
        SettingChange::Default(Some("fake\nlocal".to_owned())),
        SettingChange::GolemImage {
            image: GolemImage::Tools,
            value: Some("registry.example/x:1\t".to_owned()),
        },
    ];
    for change in refused {
        let described = format!("{change:?}");
        let error = execution
            .save_settings(&ExecutionSettingsChange {
                // A good change beside a refused one isn't written either.
                changes: vec![SettingChange::Default(None), change],
            })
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
        .save_settings(&ExecutionSettingsChange {
            changes: vec![
                SettingChange::Default(Some("fake".to_owned())),
                SettingChange::Job {
                    product: "whooper".to_owned(),
                    job: "review".to_owned(),
                    provider: None,
                },
                SettingChange::GolemImage {
                    image: GolemImage::Calls,
                    value: Some("  ".to_owned()),
                },
            ],
        })
        .await
        .unwrap();
    let settings = execution.load_settings().unwrap();
    assert_eq!(settings.default.as_deref(), Some("fake"));
    let review = settings
        .jobs
        .iter()
        .find(|job| job.job == "review")
        .unwrap();
    assert_eq!(review.provider, None);
    assert_eq!(settings.golem_images.calls_image, None);
    let saved = fs::read_to_string(fixture.config()).unwrap();
    assert!(saved.contains("foo = 1"), "{saved}");
    assert!(saved.contains("# reviews go local for now"), "{saved}");
}
