//! The models Prompting Time offers for each provider, read from eevee-chat's lists. This file
//! holds one test because it sets PATH for its whole process: eevee-chat finds the CLI there.

#[path = "support/executable.rs"]
mod executable;

use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use executable::executable;
use prompting_time_core::app::PromptingTime;
use prompting_time_core::providers::ProviderId;
use prompting_time_core::router::Router;
use prompting_time_core::runtime::MAX_CONCURRENT_ROOT_RUNS;
use prompting_time_core::store::Store;
use prompting_time_core::workspace::WorkspaceManager;
use serde_json::json;

/// A list eevee-chat kept for the installed CLI's version, read within the hour, comes back as
/// kept, without asking the CLI for its models.
#[test]
fn model_choices_reads_eevee_chats_list() {
    let folder = tempfile::tempdir().unwrap();
    let bin = folder.path().join("bin");
    fs::create_dir(&bin).unwrap();
    // A `devin` that only says its version: listing its models would fail.
    executable(
        &bin.join("devin"),
        "#!/bin/sh\n[ \"$1\" = --version ] && echo 'devin 3000.11.234 (invented)' && exit 0\nexit 1\n",
    );
    // SAFETY: this test is alone in its process and sets the variable before starting a thread.
    unsafe { std::env::set_var("PATH", &bin) };
    let data = folder.path().join("data");
    let lists = data.join("model-choices");
    fs::create_dir_all(&lists).unwrap();
    let families = json!([{
        "id": "invented-family",
        "label": "Invented Family",
        "options": [
            {"model": "invented-family-high", "effort": "high", "fast": false,
             "label": "Invented Family High", "window": 200000},
            {"model": "invented-family-high-fast", "effort": "high", "fast": true,
             "label": "Invented Family High Fast", "window": null},
        ],
    }]);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    fs::write(
        lists.join("devin.json"),
        json!({"version": "3000.11.234", "fetchedMs": now, "families": families}).to_string(),
    )
    .unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let app = PromptingTime::new(
            Store::open_in_memory().await.unwrap(),
            Router::default(),
            WorkspaceManager::new(&data),
            vec![],
            MAX_CONCURRENT_ROOT_RUNS,
        )
        .unwrap();
        let choices = app.model_choices(ProviderId::Devin, false).await.unwrap();
        let choices = serde_json::to_value(&choices).unwrap();
        assert_eq!(choices["ai"], "devin");
        assert_eq!(choices["stale"], false);
        assert_eq!(choices["families"], families);
        app.shutdown().await.unwrap();
    });
}
