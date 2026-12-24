//! On the cloud instance eevee's providers folder is under the data folder, which a replacement
//! restores, so a provider installed from Settings outlives the instance it was installed on, and
//! each start copies the image's own providers in beside it. This file holds one test because it
//! sets (invented) variables for its whole process.

mod support;

use std::fs;
use std::path::Path;
use std::process::Command;

use eevee_os::spawn::Spawn;
use prompting_time_api::transfer::sha256;
use prompting_time_api::{
    Host, HostOptions, InstallExecutionProviderRequest, ProviderSource, Request, Response,
};
use prompting_time_core::execution::copy_builtin_providers;
use prompting_time_server::SECRET_VARIABLES;

use support::executable;

/// A stand-in provider `name` at `version` in `<at>/<name>`, which no test runs.
fn write_provider(at: &Path, name: &str, version: &str) {
    let folder = at.join(name);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("provider.json"),
        serde_json::json!({
            "manifest_version": 1, "name": name, "title": "Invented Sandboxes",
            "version": version, "contract_versions": [1], "command": ["bin/provider"],
            "options": { "type": "object" }, "needs_key": false
        })
        .to_string(),
    )
    .unwrap();
    executable(&folder.join("bin/provider"), "#!/bin/sh\nexit 1\n");
}

/// What the server does as it starts in the image: it copies the image's providers in, then
/// starts the host on the data folder.
async fn start(root: &Path) -> Host {
    copy_builtin_providers(&root.join("image"), &root.join("data/eevee/providers")).unwrap();
    Host::start(HostOptions {
        data_dir: root.join("data"),
        plugin_state_dir: None,
        plugin_cache_dir: None,
        withheld_variables: SECRET_VARIABLES,
        plugin_users: false,
        forge_key_file: None,
        storage_helper: None,
        max_root_runs: 5,
        codex_signed_in: Some(false),
        cli_dir: Some(root.join("no-cli")),
        claude_health: None,
        sandboxes: None,
        cli_home: None,
        forge: None,
    })
    .await
}

/// The installed providers Settings → Execution lists, with their versions.
async fn providers(host: &Host) -> Vec<(String, String)> {
    match host
        .handler()
        .handle(Request::LoadExecutionSettings, &|_| {})
        .await
    {
        Ok(Response::ExecutionSettings(settings)) => (settings.providers.into_iter())
            .map(|provider| (provider.name, provider.version.unwrap_or_default()))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn listed(providers: &[(&str, &str)]) -> Vec<(String, String)> {
    (providers.iter())
        .map(|(name, version)| ((*name).to_owned(), (*version).to_owned()))
        .collect()
}

#[test]
fn a_provider_installed_from_settings_outlives_a_replacement_beside_the_images_own() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let image = root.join("image");
    write_provider(&image, "alpha", "0.1.0");
    write_provider(&image, "beta", "0.1.0");
    // SAFETY: this test is alone in its process and sets the variables before starting a thread.
    unsafe {
        std::env::set_var("EEVEE_CONFIG", root.join("data/eevee/config.toml"));
        std::env::set_var("EEVEE_PROVIDERS_HOME", root.join("data/eevee/providers"));
    }

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let host = start(root).await;
        assert_eq!(
            providers(&host).await,
            listed(&[("alpha", "0.1.0"), ("beta", "0.1.0")])
        );
        // From Settings: a provider of its own, and one in place of the image's beta.
        for (name, version) in [("beta", "0.2.0"), ("gamma", "0.2.0")] {
            let release = root.join("release");
            write_provider(&release, name, version);
            let archive = root.join(format!("{name}.tar.gz"));
            let packed = Command::new("tar")
                .env("COPYFILE_DISABLE", "1")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(&release)
                .arg(name)
                .status_locked()
                .unwrap();
            assert!(packed.success());
            let request = Request::InstallExecutionProvider(InstallExecutionProviderRequest {
                source: ProviderSource::Archive {
                    path: archive.display().to_string(),
                    sha256: sha256(&fs::read(&archive).unwrap()),
                },
            });
            let installed = host.handler().handle(request, &|_| {}).await;
            assert!(
                matches!(installed, Ok(Response::ExecutionProvider(_))),
                "{installed:?}"
            );
        }
        host.shutdown().await;

        // A successor on the same data folder, as a replacement restores it, from the image's
        // next version: the image's alpha is its new one, and what Settings installed stays.
        write_provider(&image, "alpha", "0.3.0");
        write_provider(&image, "beta", "0.3.0");
        let successor = start(root).await;
        assert_eq!(
            providers(&successor).await,
            listed(&[("alpha", "0.3.0"), ("beta", "0.2.0"), ("gamma", "0.2.0")])
        );
        successor.shutdown().await;
    });
}
