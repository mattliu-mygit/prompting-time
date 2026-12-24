use sha2::{Digest, Sha256};

use super::*;

/// How long a Mac's claim on a refresh lasts: a source's 60-second limit, and the save after it.
pub const LEASE: Duration = Duration::from_secs(5 * 60);
/// How long after it's due a secret with no known expiry turns stale.
pub const STALE_AFTER: i64 = 24 * 60 * 60;

/// Where a secret's value comes from.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// Typed in on a Mac, into a hidden field.
    Paste,
    /// A sign-in from Slack to the CLI Matt names so: `claude`, `codex`, `devin` or `github`.
    SignIn { cli: String },
    /// A command a connected Mac runs without a shell: its output, trimmed, or the string at
    /// `json_field` of its JSON output.
    MacCommand {
        argv: Vec<String>,
        json_field: Option<String>,
    },
    /// The generic password a connected Mac's Keychain holds with this service and account.
    MacKeychain { service: String, account: String },
    /// A script the cloud runs in a sandbox of its own that reaches only `hosts` and gets the
    /// secret and `writes`, its companions, by name; it prints new values of them.
    CloudRefresher {
        script: String,
        hosts: Vec<String>,
        writes: Vec<String>,
    },
    /// One of the cloud instance's own, set when it was deployed.
    Server,
}

impl Source {
    /// What runs, as Matt approves it before it does: the command, the Keychain item, or the
    /// script and what it reaches; None for a source that runs nothing.
    pub fn text(&self) -> Option<String> {
        match self {
            Source::MacCommand { argv, json_field } => {
                let quoted = |arg: &String| match arg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c))
                    && !arg.is_empty()
                {
                    true => arg.clone(),
                    false => format!("'{}'", arg.replace('\'', r"'\''")),
                };
                let command = argv.iter().map(quoted).collect::<Vec<_>>().join(" ");
                Some(match json_field {
                    Some(field) => format!("{command}\n(its JSON's {field})"),
                    None => command,
                })
            }
            Source::MacKeychain { service, account } => Some(format!(
                "the Keychain item with service {service} and account {account}"
            )),
            Source::CloudRefresher {
                script,
                hosts,
                writes,
            } => Some(format!(
                "{script}\n\nreaches: {}\nwrites: {}",
                list(hosts),
                list(writes)
            )),
            Source::Paste | Source::SignIn { .. } | Source::Server => None,
        }
    }

    /// The SHA-256 of the source as stored, which a Mac's approval names, so a changed source
    /// asks again; None for a source that runs nothing. It hashes the JSON rather than `text`,
    /// which two commands can share, such as `a 'b c'` and `a b\ c`.
    pub fn sha256(&self) -> Option<String> {
        self.text()?;
        let json = serde_json::to_string(self).expect("a source encodes as JSON");
        Some(format!("{:x}", Sha256::digest(json)))
    }

    /// Whether a connected Mac makes its value.
    pub fn runs_on_mac(&self) -> bool {
        matches!(self, Source::MacCommand { .. } | Source::MacKeychain { .. })
    }
}

fn list(items: &[String]) -> String {
    match items.is_empty() {
        true => "nothing".to_owned(),
        false => items.join(", "),
    }
}

/// Where a secret stands at a moment.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Status {
    Fresh,
    /// Its schedule passed, or Matt asked for a refresh, and nothing has refreshed it yet.
    Due,
    /// Past its expiry, or a day past due with no expiry known.
    Stale,
    /// Its last refresh failed, or a login's status check did.
    Failing,
}

/// The last state of a secret Matt was told of.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Notice {
    /// A login ends soon.
    Ending,
    Stale,
    Failing,
}

impl Notice {
    fn as_str(self) -> &'static str {
        match self {
            Notice::Ending => "ending",
            Notice::Stale => "stale",
            Notice::Failing => "failing",
        }
    }
}

/// A secret the cloud uses, as its row keeps it. Forge holds its value; the row never does.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Secret {
    /// Its Forge name, such as `EXAMPLE_TOKEN`.
    pub name: String,
    pub source: Source,
    /// How often it's refreshed; None only by hand.
    pub every_seconds: Option<i64>,
    /// When a value was last saved, in seconds since the Unix epoch.
    pub saved_at: Option<i64>,
    pub expires_at: Option<i64>,
    /// How many values were saved: what tells a value from one saved since, also within a second.
    pub saves: i64,
    /// Why the last refresh failed, without any value.
    pub error: Option<String>,
    /// Until when a Mac's claim on its refresh lasts.
    pub lease_until: Option<i64>,
    pub notice: Option<Notice>,
    /// When Matt asked for a refresh, or its source changed, until a value is saved.
    pub refresh_asked_at: Option<i64>,
}

impl Secret {
    /// When it's due: when Matt asked, or its schedule's next refresh, whichever is first.
    pub fn due_at(&self) -> Option<i64> {
        let scheduled = (self.saved_at)
            .zip(self.every_seconds)
            .map(|(saved, every)| saved.saturating_add(every));
        [self.refresh_asked_at, scheduled]
            .into_iter()
            .flatten()
            .min()
    }

    pub fn status(&self, now: i64) -> Status {
        if self.error.is_some() || self.notice == Some(Notice::Failing) {
            return Status::Failing;
        }
        if self.expires_at.is_some_and(|expires| now >= expires) {
            return Status::Stale;
        }
        match self.due_at() {
            Some(due) if now >= due.saturating_add(STALE_AFTER) && self.expires_at.is_none() => {
                Status::Stale
            }
            Some(due) if now >= due => Status::Due,
            _ => Status::Fresh,
        }
    }
}

/// What a Mac's claim on a refresh got.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Claim {
    /// The refresh is this Mac's until the lease ends.
    Claimed { lease_id: String },
    /// Another Mac's lease holds it, or it isn't due: another Mac refreshed it, or its last
    /// refresh failed.
    Taken,
    /// The source isn't the one the Mac approved, or the secret is gone.
    Changed,
}

/// A login the cloud instance saved as one of Matt's personal Forge secrets: a secret whose source
/// is a sign-in.
#[derive(Clone, Debug, Eq, PartialEq, FromRow)]
pub struct SavedLogin {
    /// The CLI it signs in, as Matt names it: `claude`, `devin` or `github`.
    pub cli: String,
    /// When it was saved, in seconds since the Unix epoch.
    pub saved_at: i64,
    /// How many times a login of this CLI was saved, this one included: what tells it from one
    /// saved since, also within the same second.
    pub saves: i64,
    /// Whether Matt was told the login is about to end.
    pub expiry_warned: bool,
    /// Whether Matt was told the login failed.
    pub failure_told: bool,
}

#[derive(FromRow)]
struct SecretRow {
    name: String,
    source_json: String,
    every_seconds: Option<i64>,
    saved_at: Option<i64>,
    expires_at: Option<i64>,
    saves: i64,
    error: Option<String>,
    lease_until: Option<i64>,
    notice: Option<String>,
    refresh_asked_at: Option<i64>,
}

impl SecretRow {
    fn into_secret(self) -> Result<Secret, StoreError> {
        let invalid = |detail: String| StoreError::InvalidData {
            entity: "secret",
            detail,
        };
        let notice = match self.notice.as_deref() {
            None => None,
            Some("ending") => Some(Notice::Ending),
            Some("stale") => Some(Notice::Stale),
            Some("failing") => Some(Notice::Failing),
            Some(other) => return Err(invalid(format!("notice {other}"))),
        };
        Ok(Secret {
            source: serde_json::from_str(&self.source_json)
                .map_err(|error| invalid(format!("{}'s source: {error}", self.name)))?,
            name: self.name,
            every_seconds: self.every_seconds,
            saved_at: self.saved_at,
            expires_at: self.expires_at,
            saves: self.saves,
            error: self.error,
            lease_until: self.lease_until,
            notice,
            refresh_asked_at: self.refresh_asked_at,
        })
    }
}

fn source_json(source: &Source) -> String {
    serde_json::to_string(source).expect("a source encodes as JSON")
}

impl Store {
    /// Every secret, by name.
    pub async fn secrets(&self) -> Result<Vec<Secret>, StoreError> {
        let rows = sqlx::query_as::<_, SecretRow>("SELECT * FROM secrets ORDER BY name")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter().map(SecretRow::into_secret).collect()
    }

    pub async fn secret(&self, name: &str) -> Result<Option<Secret>, StoreError> {
        let row = sqlx::query_as::<_, SecretRow>("SELECT * FROM secrets WHERE name = ?")
            .bind(name)
            .fetch_optional(&self.pool)
            .await?;
        row.map(SecretRow::into_secret).transpose()
    }

    /// Adds the secret `name` from `source`, or gives one its source and schedule. A new or
    /// changed source forgets the last failure and any Mac's claim, and one that runs asks for a
    /// refresh at `now`.
    pub async fn save_secret_source(
        &self,
        name: &str,
        source: &Source,
        every_seconds: Option<i64>,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO secrets (name, source_json, every_seconds, refresh_asked_at) \
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (name) DO UPDATE SET \
             every_seconds = excluded.every_seconds, source_json = excluded.source_json, \
             error = iif(source_json = excluded.source_json, error, NULL), \
             notice = iif(source_json = excluded.source_json, notice, NULL), \
             lease_id = iif(source_json = excluded.source_json, lease_id, NULL), \
             lease_until = iif(source_json = excluded.source_json, lease_until, NULL), \
             refresh_asked_at = iif(source_json = excluded.source_json, refresh_asked_at, \
                 excluded.refresh_asked_at)",
        )
        .bind(name)
        .bind(source_json(source))
        .bind(every_seconds)
        .bind(source.text().map(|_| now))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records that Forge holds a new value of `name`, saved at `saved_at`: counts the save and
    /// forgets the last failure, what Matt was told, any claim and any refresh asked for. A secret
    /// without a row gets one from `source`, as an unmanaged one Matt adopts by pasting a value.
    pub async fn secret_saved(
        &self,
        name: &str,
        source: &Source,
        saved_at: i64,
        expires_at: Option<i64>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO secrets (name, source_json, saved_at, expires_at, saves) \
             VALUES (?, ?, ?, ?, 1) ON CONFLICT (name) DO UPDATE SET \
             saved_at = excluded.saved_at, expires_at = excluded.expires_at, saves = saves + 1, \
             error = NULL, notice = NULL, lease_id = NULL, lease_until = NULL, \
             refresh_asked_at = NULL",
        )
        .bind(name)
        .bind(source_json(source))
        .bind(saved_at)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Records that the refresh of `name` failed, why, without any value, and lets go of its claim.
    pub async fn secret_failed(&self, name: &str, error: &str) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE secrets SET error = ?, lease_id = NULL, lease_until = NULL WHERE name = ?",
        )
        .bind(error)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Asks for a refresh of `name` at `now`, forgetting its last failure and what Matt was told
    /// of it, so a refresh that fails again tells him again; false when there's no such secret.
    pub async fn ask_secret_refresh(&self, name: &str, now: i64) -> Result<bool, StoreError> {
        let asked = sqlx::query(
            "UPDATE secrets SET refresh_asked_at = ?, error = NULL, notice = NULL WHERE name = ?",
        )
        .bind(now)
        .bind(name)
        .execute(&self.pool)
        .await?;
        Ok(asked.rows_affected() > 0)
    }

    /// Forgets the secret `name`; false when there was none.
    pub async fn delete_secret(&self, name: &str) -> Result<bool, StoreError> {
        let deleted = sqlx::query("DELETE FROM secrets WHERE name = ?")
            .bind(name)
            .execute(&self.pool)
            .await?;
        Ok(deleted.rows_affected() > 0)
    }

    /// Claims the refresh of `name` for a Mac that approved the source of hash `sha256`, until
    /// `LEASE` after `now`, while it's due or stale at `now` (`Secret::status`) and no other claim
    /// holds it. A Mac working from a list read before another Mac's refresh or failure gets
    /// `Taken`, so a command that rotates a token doesn't run twice in a row.
    pub async fn claim_secret_refresh(
        &self,
        name: &str,
        sha256: &str,
        now: i64,
    ) -> Result<Claim, StoreError> {
        let Some(secret) = self.secret(name).await? else {
            return Ok(Claim::Changed);
        };
        if secret.source.sha256().as_deref() != Some(sha256) {
            return Ok(Claim::Changed);
        }
        let lease_id = Uuid::new_v4().to_string();
        // Due or stale, as `Secret::status` judges: asked for, past its schedule, or past its
        // expiry, and not failing. A comparison with a NULL column matches nothing.
        let claimed = sqlx::query(
            "UPDATE secrets SET lease_id = ?1, lease_until = ?2 \
             WHERE name = ?3 AND source_json = ?4 AND (lease_until IS NULL OR lease_until <= ?5) \
             AND error IS NULL AND notice IS NOT 'failing' \
             AND (refresh_asked_at <= ?5 OR saved_at + every_seconds <= ?5 OR expires_at <= ?5)",
        )
        .bind(&lease_id)
        .bind(now.saturating_add(LEASE.as_secs() as i64))
        .bind(name)
        .bind(source_json(&secret.source))
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(match claimed.rows_affected() {
            0 => Claim::Taken,
            _ => Claim::Claimed { lease_id },
        })
    }

    /// Takes the claim `lease_id` back to complete its refresh: the secret it holds, unless the
    /// claim ended before `now` or was completed already. The lease's end stays, so no other Mac
    /// claims the secret while its new value is saved to Forge: `secret_saved` or `secret_failed`
    /// clears it, and a save cut off frees it when the lease ends.
    pub async fn complete_secret_refresh(
        &self,
        lease_id: &str,
        now: i64,
    ) -> Result<Option<Secret>, StoreError> {
        let row = sqlx::query_as::<_, SecretRow>(
            "UPDATE secrets SET lease_id = NULL \
             WHERE lease_id = ? AND lease_until > ? RETURNING *",
        )
        .bind(lease_id)
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        row.map(SecretRow::into_secret).transpose()
    }

    /// Records that Matt was told `notice` about the value of `name` of `saves` saves; one saved
    /// since keeps what's known of it.
    pub async fn set_secret_notice(
        &self,
        name: &str,
        saves: i64,
        notice: Notice,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE secrets SET notice = ? WHERE name = ? AND saves = ?")
            .bind(notice.as_str())
            .bind(name)
            .bind(saves)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Records, on a Mac, that Matt approved the source of hash `sha256` for `name` here.
    pub async fn approve_secret(
        &self,
        name: &str,
        sha256: &str,
        now: i64,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR IGNORE INTO secret_approvals (name, source_sha256, approved_at) \
             VALUES (?, ?, ?)",
        )
        .bind(name)
        .bind(sha256)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The sources Matt approved on this Mac, as (name, SHA-256).
    pub async fn secret_approvals(&self) -> Result<Vec<(String, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT name, source_sha256 FROM secret_approvals ORDER BY name, source_sha256",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Records that `cli`'s login was saved as the secret `name` at `saved_at`, ending at
    /// `expires_at` when that's known, replacing what was known of an earlier one and counting the
    /// save, so Matt hears again about this one's end.
    pub async fn save_login(
        &self,
        name: &str,
        cli: &str,
        saved_at: i64,
        expires_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let source = Source::SignIn {
            cli: cli.to_owned(),
        };
        sqlx::query(
            "INSERT INTO secrets (name, source_json, saved_at, expires_at, saves) \
             VALUES (?, ?, ?, ?, 1) ON CONFLICT (name) DO UPDATE SET \
             source_json = excluded.source_json, saved_at = excluded.saved_at, \
             expires_at = excluded.expires_at, saves = saves + 1, error = NULL, notice = NULL, \
             lease_id = NULL, lease_until = NULL, refresh_asked_at = NULL",
        )
        .bind(name)
        .bind(source_json(&source))
        .bind(saved_at)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Every saved login, by CLI.
    pub async fn saved_logins(&self) -> Result<Vec<SavedLogin>, StoreError> {
        Ok(sqlx::query_as::<_, SavedLogin>(
            "SELECT source_json ->> '$.cli' AS cli, saved_at, saves, \
             notice IS NOT NULL AS expiry_warned, \
             coalesce(notice IN ('stale', 'failing'), 0) AS failure_told \
             FROM secrets WHERE source_json ->> '$.kind' = 'sign_in' AND saved_at IS NOT NULL \
             ORDER BY cli",
        )
        .fetch_all(&self.pool)
        .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(cli: &str, saved_at: i64, saves: i64, told: bool) -> SavedLogin {
        SavedLogin {
            cli: cli.to_owned(),
            saved_at,
            saves,
            expiry_warned: told,
            failure_told: told,
        }
    }

    fn command(argv: &[&str]) -> Source {
        Source::MacCommand {
            argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
            json_field: None,
        }
    }

    #[tokio::test]
    async fn saving_a_login_again_forgets_what_matt_was_told_and_a_late_notice_of_the_old_one_leaves_it()
     {
        let store = Store::open_in_memory().await.unwrap();
        let claude = "CLAUDE_CODE_OAUTH_TOKEN";
        store
            .save_login(claude, "claude", 1_700_000_000, None)
            .await
            .unwrap();
        store
            .save_login("GH_TOKEN", "github", 1_700_000_100, None)
            .await
            .unwrap();
        store
            .set_secret_notice(claude, 1, Notice::Stale)
            .await
            .unwrap();
        let github = login("github", 1_700_000_100, 1, false);
        assert_eq!(
            store.saved_logins().await.unwrap(),
            [login("claude", 1_700_000_000, 1, true), github.clone()]
        );

        // Saved again within the same second, so only the count of saves tells them apart.
        store
            .save_login(claude, "claude", 1_700_000_000, None)
            .await
            .unwrap();
        store
            .set_secret_notice(claude, 1, Notice::Stale)
            .await
            .unwrap();
        assert_eq!(
            store.saved_logins().await.unwrap(),
            [login("claude", 1_700_000_000, 2, false), github]
        );
    }

    #[tokio::test]
    async fn the_saved_logins_become_sign_in_secrets_keeping_what_matt_was_told() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("prompting-time.sqlite3");
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(options).await.unwrap();
        MIGRATOR.run_to(1, &pool).await.unwrap();
        sqlx::query(
            "INSERT INTO saved_logins (cli, saved_at, expiry_warned, failure_told, saves) VALUES \
             ('claude', 1700000000, 1, 1, 3), ('codex', 1700000100, 0, 1, 1), \
             ('devin', 1700000200, 1, 0, 2), ('github', 1700000300, 0, 0, 1), \
             ('cursor', 1700000400, 0, 0, 1)",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        let store = Store::open(&path).await.unwrap();
        let secrets = store.secrets().await.unwrap();
        let sign_in = |cli: &str| Source::SignIn {
            cli: cli.to_owned(),
        };
        let found: Vec<_> = (secrets.iter())
            .map(|secret| {
                (
                    secret.name.as_str(),
                    secret.source.clone(),
                    secret.saved_at,
                    secret.expires_at,
                    secret.saves,
                    secret.notice,
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                (
                    "CLAUDE_CODE_OAUTH_TOKEN",
                    sign_in("claude"),
                    Some(1_700_000_000),
                    Some(1_700_000_000 + 365 * 24 * 60 * 60),
                    3,
                    Some(Notice::Stale)
                ),
                (
                    "CODEX_AUTH_JSON",
                    sign_in("codex"),
                    Some(1_700_000_100),
                    None,
                    1,
                    Some(Notice::Failing)
                ),
                (
                    "DEVIN_CREDS",
                    sign_in("devin"),
                    Some(1_700_000_200),
                    None,
                    2,
                    Some(Notice::Ending)
                ),
                (
                    "GH_TOKEN",
                    sign_in("github"),
                    Some(1_700_000_300),
                    None,
                    1,
                    None
                ),
            ]
        );
        assert_eq!(
            store.saved_logins().await.unwrap(),
            [
                login("claude", 1_700_000_000, 3, true),
                login("codex", 1_700_000_100, 1, true),
                SavedLogin {
                    expiry_warned: true,
                    failure_told: false,
                    ..login("devin", 1_700_000_200, 2, false)
                },
                login("github", 1_700_000_300, 1, false),
            ]
        );
        let now = 1_700_000_500;
        let statuses: Vec<_> = secrets.iter().map(|secret| secret.status(now)).collect();
        assert_eq!(
            statuses,
            [Status::Fresh, Status::Failing, Status::Fresh, Status::Fresh]
        );
    }

    #[tokio::test]
    async fn a_second_claim_is_taken_until_the_lease_ends_and_a_changed_source_refuses_it() {
        let store = Store::open_in_memory().await.unwrap();
        let source = command(&["example-cli", "token", "print"]);
        let sha = source.sha256().unwrap();
        let now = 1_700_000_000;
        store
            .save_secret_source("EXAMPLE_TOKEN", &source, Some(7 * 24 * 60 * 60), now)
            .await
            .unwrap();
        let secret = store.secret("EXAMPLE_TOKEN").await.unwrap().unwrap();
        assert_eq!(secret.status(now), Status::Due, "a new source runs at once");

        let Claim::Claimed { lease_id } = store
            .claim_secret_refresh("EXAMPLE_TOKEN", &sha, now)
            .await
            .unwrap()
        else {
            panic!("the first claim was refused");
        };
        assert_eq!(
            store
                .claim_secret_refresh("EXAMPLE_TOKEN", &sha, now + 10)
                .await
                .unwrap(),
            Claim::Taken
        );
        let other = command(&["example-cli", "token", "print", "--other"]);
        assert_eq!(
            (store.claim_secret_refresh("EXAMPLE_TOKEN", &other.sha256().unwrap(), now))
                .await
                .unwrap(),
            Claim::Changed
        );
        assert_eq!(
            store
                .claim_secret_refresh("MISSING_TOKEN", &sha, now)
                .await
                .unwrap(),
            Claim::Changed
        );

        // The lease ended, so another Mac claims it, and the first can't complete.
        let later = now + LEASE.as_secs() as i64;
        let Claim::Claimed { lease_id: second } = store
            .claim_secret_refresh("EXAMPLE_TOKEN", &sha, later)
            .await
            .unwrap()
        else {
            panic!("an ended lease kept its claim");
        };
        assert_eq!(
            store
                .complete_secret_refresh(&lease_id, later)
                .await
                .unwrap(),
            None
        );
        let completed = store.complete_secret_refresh(&second, later + 1).await;
        assert_eq!(completed.unwrap().unwrap().name, "EXAMPLE_TOKEN");
        assert_eq!(
            store
                .complete_secret_refresh(&second, later + 2)
                .await
                .unwrap(),
            None,
            "a lease completes once"
        );
        assert_eq!(
            store
                .claim_secret_refresh("EXAMPLE_TOKEN", &sha, later + 2)
                .await
                .unwrap(),
            Claim::Taken,
            "a refresh whose value is being saved can't be claimed"
        );
        store
            .secret_saved("EXAMPLE_TOKEN", &Source::Paste, later + 2, None)
            .await
            .unwrap();
        let saved = store.secret("EXAMPLE_TOKEN").await.unwrap().unwrap();
        assert_eq!((&saved.source, saved.saves), (&source, 1));
        assert_eq!(saved.status(later + 3), Status::Fresh);
        assert_eq!(
            saved.status(later + 2 + 7 * 24 * 60 * 60),
            Status::Due,
            "due a week after its save"
        );
        assert_eq!(
            saved.status(later + 2 + 8 * 24 * 60 * 60),
            Status::Stale,
            "stale a day after it's due"
        );

        // Changing the source refuses a claim of the old one and asks for a refresh.
        store
            .save_secret_source("EXAMPLE_TOKEN", &other, None, later + 5)
            .await
            .unwrap();
        assert_eq!(
            (store.claim_secret_refresh("EXAMPLE_TOKEN", &sha, later + 5))
                .await
                .unwrap(),
            Claim::Changed
        );
        let changed = store.secret("EXAMPLE_TOKEN").await.unwrap().unwrap();
        assert_eq!(changed.refresh_asked_at, Some(later + 5));
    }

    /// A Mac working from a list it read before another Mac's refresh can't run the refresh again:
    /// a claim needs the secret still due, as the Macs judge it (`Secret::status`).
    #[tokio::test]
    async fn a_claim_after_another_macs_refresh_or_failure_is_taken_until_it_is_due_again() {
        let store = Store::open_in_memory().await.unwrap();
        let source = command(&["example-cli", "token", "rotate"]);
        let sha = source.sha256().unwrap();
        let (now, week) = (1_700_000_000, 7 * 24 * 60 * 60);
        store
            .save_secret_source("EXAMPLE_TOKEN", &source, Some(week), now)
            .await
            .unwrap();
        let claim = async |at: i64| store.claim_secret_refresh("EXAMPLE_TOKEN", &sha, at).await;
        let Claim::Claimed { lease_id } = claim(now).await.unwrap() else {
            panic!("the first claim was refused");
        };
        assert!(
            (store.complete_secret_refresh(&lease_id, now + 1))
                .await
                .unwrap()
                .is_some()
        );
        store
            .secret_saved("EXAMPLE_TOKEN", &source, now + 1, None)
            .await
            .unwrap();
        assert_eq!(claim(now + 2).await.unwrap(), Claim::Taken);

        // Due again on its schedule, and taken again once that refresh fails.
        let due = now + 1 + week;
        let Claim::Claimed { lease_id } = claim(due).await.unwrap() else {
            panic!("a claim of a refresh due on its schedule was refused");
        };
        assert!(
            (store.complete_secret_refresh(&lease_id, due))
                .await
                .unwrap()
                .is_some()
        );
        store
            .secret_failed("EXAMPLE_TOKEN", "the token was revoked")
            .await
            .unwrap();
        assert_eq!(claim(due + 1).await.unwrap(), Claim::Taken);

        // Matt asking for a refresh makes it due at once.
        store
            .ask_secret_refresh("EXAMPLE_TOKEN", due + 2)
            .await
            .unwrap();
        assert!(matches!(
            claim(due + 2).await.unwrap(),
            Claim::Claimed { .. }
        ));
    }

    /// A secret past its expiry is stale, so a Mac claims its refresh before its schedule says so.
    #[tokio::test]
    async fn a_secret_past_its_expiry_can_be_claimed_before_its_schedule() {
        let store = Store::open_in_memory().await.unwrap();
        let source = command(&["example-cli", "token", "print"]);
        let now = 1_700_000_000;
        store
            .save_secret_source("EXAMPLE_TOKEN", &source, Some(7 * 24 * 60 * 60), now)
            .await
            .unwrap();
        store
            .secret_saved("EXAMPLE_TOKEN", &source, now, Some(now + 60))
            .await
            .unwrap();
        let claim = async |at: i64| {
            let sha = source.sha256().unwrap();
            store.claim_secret_refresh("EXAMPLE_TOKEN", &sha, at).await
        };
        assert_eq!(claim(now + 59).await.unwrap(), Claim::Taken);
        assert!(matches!(
            claim(now + 60).await.unwrap(),
            Claim::Claimed { .. }
        ));
    }

    #[test]
    fn a_source_s_hash_tells_apart_what_its_text_shows_alike() {
        let spaced = command(&["example-cli", "a b"]);
        let split = command(&["example-cli", "a", "b"]);
        assert_eq!(spaced.text().unwrap(), "example-cli 'a b'");
        assert_eq!(split.text().unwrap(), "example-cli a b");
        assert_ne!(spaced.sha256(), split.sha256());
        assert_eq!(spaced.sha256(), command(&["example-cli", "a b"]).sha256());
        assert_eq!(
            spaced.sha256().unwrap(),
            format!(
                "{:x}",
                Sha256::digest(
                    r#"{"kind":"mac_command","argv":["example-cli","a b"],"json_field":null}"#
                )
            )
        );
        let field = Source::MacCommand {
            argv: vec!["example-cli".to_owned()],
            json_field: Some("token".to_owned()),
        };
        assert_ne!(field.sha256(), command(&["example-cli"]).sha256());
        let refresher = Source::CloudRefresher {
            script: "printf '{}'".to_owned(),
            hosts: vec!["tokens.example.com".to_owned()],
            writes: vec![],
        };
        assert_eq!(
            refresher.text().unwrap(),
            "printf '{}'\n\nreaches: tokens.example.com\nwrites: nothing"
        );
        for runs_nothing in [
            Source::Paste,
            Source::Server,
            Source::SignIn {
                cli: "github".to_owned(),
            },
        ] {
            assert_eq!(runs_nothing.sha256(), None);
        }
    }
}
