use super::*;

/// An environment file proposed for a repo with none, as the instance keeps it until Matt answers.
#[derive(Clone, Debug, Eq, PartialEq, FromRow)]
pub struct StoredProposal {
    pub text: String,
    pub sha256: String,
}

impl Store {
    /// Keeps `text`, whose hash is `sha256`, as `repository`'s proposed environment file, unless
    /// one is kept already, and answers the one kept.
    pub async fn propose_environment(
        &self,
        repository: &str,
        text: &str,
        sha256: &str,
    ) -> Result<StoredProposal, StoreError> {
        sqlx::query(
            "INSERT INTO environment_proposals (repository, text, sha256, created_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT (repository) DO NOTHING",
        )
        .bind(repository)
        .bind(text)
        .bind(sha256)
        .bind(now_millis())
        .execute(&self.pool)
        .await?;
        let kept = self.environment_proposal(repository).await?;
        kept.ok_or_else(|| StoreError::NotFound {
            entity: "environment proposal",
            id: repository.to_owned(),
        })
    }

    /// The environment file kept as proposed for `repository`.
    pub async fn environment_proposal(
        &self,
        repository: &str,
    ) -> Result<Option<StoredProposal>, StoreError> {
        Ok(
            sqlx::query_as("SELECT text, sha256 FROM environment_proposals WHERE repository = ?")
                .bind(repository)
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// Forgets `repository`'s proposed environment file whose hash is `sha256`, as Matt answered it.
    pub async fn forget_environment_proposal(
        &self,
        repository: &str,
        sha256: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM environment_proposals WHERE repository = ? AND sha256 = ?")
            .bind(repository)
            .bind(sha256)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_repos_first_proposal_is_kept_until_an_answer_names_its_hash() {
        let store = Store::open_in_memory().await.unwrap();
        let repo = "example-org/gadgets";
        let first = StoredProposal {
            text: "{\"image\": \"invented\"}\n".to_owned(),
            sha256: "invented-first-hash".to_owned(),
        };
        let kept = store.propose_environment(repo, &first.text, &first.sha256);
        assert_eq!(kept.await.unwrap(), first);
        let kept = store.propose_environment(repo, "{}\n", "invented-other-hash");
        assert_eq!(kept.await.unwrap(), first);
        assert_eq!(
            store
                .environment_proposal("example-org/widgets")
                .await
                .unwrap(),
            None
        );

        let other = store.forget_environment_proposal(repo, "invented-other-hash");
        other.await.unwrap();
        assert_eq!(store.environment_proposal(repo).await.unwrap(), Some(first));
        store
            .forget_environment_proposal(repo, "invented-first-hash")
            .await
            .unwrap();
        assert_eq!(store.environment_proposal(repo).await.unwrap(), None);
    }
}
