//! The dependency stores' sync on the cloud instance, against a stand-in `eevee-env` that notes
//! each run and what its environment held. Nothing reaches GitHub or CoreWeave; every value is
//! invented.

mod support;

use std::time::Duration;

use prompting_time_core::providers::eevee::CREDENTIAL_HELPER;
use prompting_time_server::stores::{StoreSync, configure};
use tokio::time::timeout;

use support::{HUNG, executable};

#[tokio::test]
async fn the_stores_sync_on_their_schedule_with_githubs_token_and_the_forge_key_alone() {
    // SAFETY: the only test in this file, before it starts a thread or a process.
    unsafe { std::env::set_var("INVENTED_WITHHELD", "invented-withheld-value") };
    let folder = tempfile::tempdir().unwrap();
    let runs = folder.path().join("runs");
    let program = folder.path().join("eevee-env");
    executable(
        &program,
        &format!(
            "#!/bin/sh\necho \"$*|$WANDB_API_KEY|$GH_TOKEN|$INVENTED_WITHHELD|$GIT_CONFIG_VALUE_0\" >> '{}'\n",
            runs.display()
        ),
    );
    let sync = tokio::spawn(
        StoreSync {
            command: [&program.display().to_string(), "store", "sync", "--quiet"]
                .map(str::to_owned)
                .to_vec(),
            withheld: &["INVENTED_WITHHELD"],
            forge_key: Some("invented-forge-key".to_owned()),
            github_token: Some("invented-github-token".to_owned()),
            repos: None,
            every: Duration::from_millis(200),
        }
        .run(),
    );
    let read = || std::fs::read_to_string(&runs).unwrap_or_default();
    timeout(HUNG, async {
        while read().lines().count() < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the sync didn't run every 200 ms");
    sync.abort();
    for line in read().lines() {
        assert_eq!(
            line,
            format!(
                "store sync --quiet|invented-forge-key|invented-github-token||{CREDENTIAL_HELPER}"
            )
        );
    }
}

#[test]
fn the_instance_adds_the_stores_settings_eevees_config_lacks_and_keeps_matts() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("config.toml");
    let provider = ["/opt/invented/coreweave-provider".to_owned()];
    configure(&path, Some(&provider)).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    for line in [
        "command = \"/opt/invented/coreweave-provider\"",
        "build = \"coreweave\"",
        "remote = \"https://github.com/{repo}.git\"",
        "clones = \"/var/cache/prompting-time/eevee-clones\"",
    ] {
        assert!(written.contains(line), "{written}");
    }
    std::fs::write(
        &path,
        "[providers.coreweave]\ncommand = \"/opt/matts/provider\"\n\n[stores]\nbuild = \"coreweave\"\nremote = \"https://example.com/{repo}.git\"\n",
    )
    .unwrap();
    configure(&path, Some(&provider)).unwrap();
    let kept = std::fs::read_to_string(&path).unwrap();
    assert!(kept.contains("/opt/matts/provider") && kept.contains("https://example.com/"));
    assert!(!kept.contains("/opt/invented/"), "{kept}");
}
