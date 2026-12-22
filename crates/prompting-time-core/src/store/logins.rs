use super::*;

/// A login the cloud instance saved as one of Matt's personal Forge secrets.
#[derive(Clone, Debug, Eq, PartialEq, FromRow)]
pub struct SavedLogin {
    /// The CLI it signs in, as Matt names it: `claude`, `devin` or `github`.
    pub cli: String,
    /// When it was saved, in seconds since the Unix epoch.
    pub saved_at: i64,
    /// Whether Matt was told the login is about to end.
    pub expiry_warned: bool,
    /// Whether Matt was told the login failed.
    pub failure_told: bool,
}

impl Store {
    /// Records that `cli`'s login was saved at `saved_at`, replacing what was known of an earlier
    /// one, so Matt hears again about this one's end.
    pub async fn save_login(&self, cli: &str, saved_at: i64) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO saved_logins (cli, saved_at) VALUES (?, ?) \
             ON CONFLICT (cli) DO UPDATE SET saved_at = excluded.saved_at, expiry_warned = 0, \
             failure_told = 0",
        )
        .bind(cli)
        .bind(saved_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Every saved login, by CLI.
    pub async fn saved_logins(&self) -> Result<Vec<SavedLogin>, StoreError> {
        Ok(
            sqlx::query_as::<_, SavedLogin>("SELECT * FROM saved_logins ORDER BY cli")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    /// Records what Matt was told about `cli`'s login saved at `saved_at`; one saved since keeps
    /// what's known of it.
    pub async fn set_login_told(
        &self,
        cli: &str,
        saved_at: i64,
        expiry_warned: bool,
        failure_told: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE saved_logins SET expiry_warned = ?, failure_told = ? \
             WHERE cli = ? AND saved_at = ?",
        )
        .bind(expiry_warned)
        .bind(failure_told)
        .bind(cli)
        .bind(saved_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saving_a_login_again_forgets_what_matt_was_told_and_a_late_notice_of_the_old_one_leaves_it()
     {
        let store = Store::open_in_memory().await.unwrap();
        store.save_login("claude", 1_700_000_000).await.unwrap();
        store.save_login("github", 1_700_000_100).await.unwrap();
        store
            .set_login_told("claude", 1_700_000_000, true, true)
            .await
            .unwrap();
        let claude = |saved_at, told| SavedLogin {
            cli: "claude".to_owned(),
            saved_at,
            expiry_warned: told,
            failure_told: told,
        };
        let github = SavedLogin {
            cli: "github".to_owned(),
            saved_at: 1_700_000_100,
            expiry_warned: false,
            failure_told: false,
        };
        assert_eq!(
            store.saved_logins().await.unwrap(),
            [claude(1_700_000_000, true), github.clone()]
        );

        store.save_login("claude", 1_731_536_000).await.unwrap();
        store
            .set_login_told("claude", 1_700_000_000, true, true)
            .await
            .unwrap();
        assert_eq!(
            store.saved_logins().await.unwrap(),
            [claude(1_731_536_000, false), github]
        );
    }
}
