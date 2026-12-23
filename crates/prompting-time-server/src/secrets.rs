//! The cloud's secrets as time passes. Every 15 minutes, and when Matt saves a refresher or asks
//! for a refresh, the instance runs each cloud refresher that's due, in a sandbox of its own, and
//! tells the Macs when a secret's status changed, so one that approved a due source claims it and
//! each shows a stale or failing one. The Slack bot DMs Matt once per new stale or failing state
//! (`notices`, `told`), as it does about logins.
//!
//! A refresher's script gets its secret and the companions it lists by name, reaches only its
//! hosts, and prints `{"values": {"NAME": "…"}, "expires_in": seconds}`: each value is saved to
//! Forge, and only names the row lists. What it prints is kept in memory, never logged; on a
//! non-zero exit the first line of its standard error is kept, every value the instance knows
//! removed.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eevee_sandbox::types::{
    CreateRequest, EnvironmentDefinition, ExecRequest, Network, Resources, Stream,
};
use prompting_time_api::{Host, first_line, keep_out_of_backups, unix_now, without_known_secrets};
use prompting_time_core::app::PromptingTime;
use prompting_time_core::forge::Forge;
use prompting_time_core::providers::eevee::Sandboxes;
use prompting_time_core::store::{self, Secret, Source, Status};
use serde::Deserialize;

/// How often the instance looks at its secrets.
pub const TICK_EVERY: Duration = Duration::from_secs(15 * 60);
/// Where a refresher's script starts, in its sandbox.
const REFRESHER_FOLDER: &str = "/workspace";
/// How long a refresher's sandbox may live, should deleting it fail.
const REFRESHER_LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long a refresher's script may run.
const REFRESHER_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// The most a refresher may print on its standard output.
const MOST_OUTPUT: usize = 64 * 1024;
/// The most of its standard error kept, for its first line.
const MOST_ERROR: usize = 4 * 1024;

/// What looks at the secrets: the instance's sandboxes, where refreshers run, and Forge.
pub struct SecretUpkeep {
    pub sandboxes: Option<Sandboxes>,
    pub forge: Forge,
    pub every: Duration,
}

impl SecretUpkeep {
    /// Ticks at once, then every `every` and each time a refresh is asked for, until the host
    /// stops.
    pub async fn run(self, host: Arc<Host>) {
        let asked = host.handler().refresh_asked();
        let mut ticks = tokio::time::interval(self.every);
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last = HashMap::new();
        loop {
            tokio::select! {
                _ = ticks.tick() => {}
                () = asked.notified() => {}
            }
            tick(&host, self.sandboxes.as_ref(), &self.forge, &mut last).await;
        }
    }
}

/// Runs each cloud refresher that's due, one at a time, and tells the Macs when a secret's status
/// differs from `last`, which it updates.
pub async fn tick(
    host: &Host,
    sandboxes: Option<&Sandboxes>,
    forge: &Forge,
    last: &mut HashMap<String, Status>,
) {
    let Ok(core) = host.handler().core() else {
        return;
    };
    let secrets = match core.store().secrets().await {
        Ok(secrets) => secrets,
        Err(error) => return eprintln!("prompting-time-server: can't read the secrets: {error}"),
    };
    let mut changed = false;
    for secret in &secrets {
        if matches!(secret.source, Source::CloudRefresher { .. })
            && matches!(secret.status(unix_now()), Status::Due | Status::Stale)
        {
            refresh(&core, sandboxes, forge, secret).await;
            changed = true;
        }
    }
    let now = unix_now();
    let statuses: HashMap<String, Status> = match core.store().secrets().await {
        Ok(secrets) => (secrets.iter())
            .map(|secret| (secret.name.clone(), secret.status(now)))
            .collect(),
        Err(_) => return,
    };
    if changed || statuses != *last {
        host.handler().secrets_changed();
        *last = statuses;
    }
}

/// Runs `secret`'s refresher and saves what it printed, or records why not.
async fn refresh(
    core: &PromptingTime,
    sandboxes: Option<&Sandboxes>,
    forge: &Forge,
    secret: &Secret,
) {
    let Source::CloudRefresher {
        script,
        hosts,
        writes,
    } = &secret.source
    else {
        return;
    };
    let mut names = vec![secret.name.clone()];
    names.extend(writes.iter().cloned());
    let ran = match sandboxes.cloned() {
        None => Err("the cloud runs refreshers only in its CoreWeave sandbox".to_owned()),
        Some(sandboxes) => {
            let (script, hosts, names) = (script.clone(), hosts.clone(), names.clone());
            tokio::task::spawn_blocking(move || run_refresher(&sandboxes, &script, &hosts, &names))
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        }
    };
    let saved = match ran {
        Ok(refreshed) => save(core, forge, secret, refreshed).await,
        Err(error) => Err(error),
    };
    if let Err(error) = saved
        && let Err(error) = core.store().secret_failed(&secret.name, &error).await
    {
        eprintln!(
            "prompting-time-server: can't record {}'s refresh: {error}",
            secret.name
        );
    }
}

/// What a refresher printed: each value by name, and how long the secret's lasts.
#[derive(Deserialize)]
struct Refreshed {
    values: BTreeMap<String, String>,
    expires_in: Option<u64>,
}

/// Saves each of `refreshed`'s values to Forge and records it, the secret's own with its expiry.
async fn save(
    core: &PromptingTime,
    forge: &Forge,
    secret: &Secret,
    refreshed: Refreshed,
) -> Result<(), String> {
    for (name, value) in &refreshed.values {
        forge.save(name, value).await?;
        let now = unix_now();
        let (source, expires_at) = match *name == secret.name {
            true => (
                &secret.source,
                refreshed
                    .expires_in
                    .map(|seconds| now.saturating_add(seconds as i64)),
            ),
            false => (&Source::Paste, None),
        };
        (core
            .store()
            .secret_saved(name, source, now, expires_at)
            .await)
            .map_err(|error| {
                format!("Forge has its new value, but it couldn't be recorded: {error}")
            })?;
    }
    Ok(())
}

/// Runs `script` with `sh -c` in a sandbox on `sandboxes` that gets the secrets `names` by name
/// and reaches only `hosts`, then deletes it; answers what it printed on its standard output,
/// refused unless that's a refresher's JSON naming only `names`. Blocks while the sandbox starts
/// and the script runs.
fn run_refresher(
    sandboxes: &Sandboxes,
    script: &str,
    hosts: &[String],
    names: &[String],
) -> Result<Refreshed, String> {
    let image = (sandboxes.image.clone()).ok_or("the sandboxes' image isn't known")?;
    let provider = (sandboxes.start_provider())
        .map_err(|code| format!("can't start the sandboxes' provider: {code}"))?;
    let network = match hosts.is_empty() {
        true => Network::Off,
        false => Network::Allow {
            hosts: hosts.to_vec(),
        },
    };
    let env: BTreeMap<String, String> = network.dead_proxy().into_iter().collect();
    let request = CreateRequest {
        definition: EnvironmentDefinition {
            image,
            install: None,
            workdir: REFRESHER_FOLDER.to_owned(),
            // The least the provider conformance suite makes.
            resources: Resources {
                cpu: "1".to_owned(),
                memory: "1Gi".to_owned(),
            },
            lifetime_seconds: REFRESHER_LIFETIME.as_secs(),
            network,
            secrets: names.to_vec(),
            services: None,
        },
        labels: BTreeMap::from([("product".to_owned(), "prompting-time".to_owned())]),
        idempotency_key: format!(
            "prompting-time-refresher-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ),
        from_snapshot: None,
    };
    let id = (provider.create(&request))
        .map_err(|error| format!("can't make the refresher's sandbox: {error}"))?;
    let run = ExecRequest {
        argv: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
        cwd: None,
        env,
        timeout_seconds: REFRESHER_TIMEOUT.as_secs(),
        stdin: false,
    };
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let ran = provider.exec(
        &id,
        &run,
        &mut |stream, data| {
            let (kept, most) = match stream {
                Stream::Stdout => (&mut stdout, MOST_OUTPUT + 1),
                Stream::Stderr => (&mut stderr, MOST_ERROR),
            };
            kept.extend_from_slice(&data[..data.len().min(most.saturating_sub(kept.len()))]);
        },
        &|| false,
    );
    if let Err(error) = provider.delete(&id) {
        eprintln!("prompting-time-server: can't delete a refresher's sandbox: {error}");
    }
    let code = ran.map_err(|error| format!("the refresher couldn't run: {error}"))?;
    let refreshed = serde_json::from_slice::<Refreshed>(&stdout);
    if let Ok(refreshed) = &refreshed {
        refreshed
            .values
            .values()
            .for_each(|value| keep_out_of_backups(value));
    }
    if code != 0 {
        let said = without_known_secrets(&first_line(&String::from_utf8_lossy(&stderr)));
        return Err(format!("it exited {code}: {said}"));
    }
    if stdout.len() > MOST_OUTPUT {
        return Err(format!("it printed more than {} KiB", MOST_OUTPUT / 1024));
    }
    let refreshed = refreshed.map_err(|_| {
        "it didn't print {\"values\": {\"NAME\": \"…\"}, \"expires_in\": seconds}".to_owned()
    })?;
    if let Some(other) = (refreshed.values.keys()).find(|name| !names.contains(name)) {
        return Err(format!(
            "it printed {other}, which isn't its own secret or one it lists"
        ));
    }
    if let Some((name, _)) = (refreshed.values.iter()).find(|(_, value)| value.trim().is_empty()) {
        return Err(format!("it printed an empty {name}"));
    }
    Ok(refreshed)
}

/// A stale or failing secret Matt hasn't been told of.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notice {
    pub name: String,
    /// Stale or failing.
    pub status: Status,
    /// Why its refresh failed, without any value.
    pub error: Option<String>,
    /// The saves of the value it's about (`Secret::saves`).
    pub saves: i64,
}

/// The secrets that turned stale or failing since Matt was last told of them. Logins are told of
/// by the daily login check (`crate::logins::check`), and the instance's own aren't checked.
pub async fn notices(core: &PromptingTime, now: i64) -> Result<Vec<Notice>, String> {
    let secrets = (core.store().secrets().await)
        .map_err(|error| format!("can't read the secrets: {error}"))?;
    let notices = secrets.into_iter().filter_map(|secret| {
        if matches!(secret.source, Source::SignIn { .. } | Source::Server) {
            return None;
        }
        let (status, notice) = match secret.status(now) {
            Status::Stale => (Status::Stale, store::Notice::Stale),
            Status::Failing => (Status::Failing, store::Notice::Failing),
            Status::Fresh | Status::Due => return None,
        };
        (secret.notice != Some(notice)).then_some(Notice {
            name: secret.name,
            status,
            error: secret.error,
            saves: secret.saves,
        })
    });
    Ok(notices.collect())
}

/// Records that Matt was told `notice`, so he isn't told again of the same state.
pub async fn told(core: &PromptingTime, notice: &Notice) -> Result<(), String> {
    let told = match notice.status {
        Status::Failing => store::Notice::Failing,
        _ => store::Notice::Stale,
    };
    (core
        .store()
        .set_secret_notice(&notice.name, notice.saves, told)
        .await)
        .map_err(|error| format!("can't record what Matt was told: {error}"))
}
