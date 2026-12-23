//! Matt's personal Forge secrets, through W&B's GraphQL API: saved by name, listed by name, and
//! deleted. W&B never returns a value. Its own error text is never shown, neither to Matt nor in a
//! log, since it can quote part of the value it refused.

use std::fmt;

use serde::Deserialize;
use serde_json::{Value, json};

/// W&B's GraphQL API, which keeps Matt's personal Forge secrets.
pub const GRAPHQL_URL: &str = "https://api.wandb.ai/graphql";
const UPSERT: &str = "mutation UpsertUserSecret($input: UpsertUserSecretInput!) { \
    upsertUserSecret(input: $input) { clientMutationId } }";
const DELETE: &str = "mutation DeleteUserSecret($input: DeleteUserSecretInput!) { \
    deleteUserSecret(input: $input) { success } }";
const NAMES: &str = "query { viewer { secrets { name createdAt } } }";

/// Where secrets are saved, and the Forge key they're saved with, Matt's (`PT_FORGE_KEY`).
#[derive(Clone)]
pub struct Forge {
    graphql_url: String,
    key: String,
}

impl fmt::Debug for Forge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Forge")
            .field("graphql_url", &self.graphql_url)
            .finish_non_exhaustive()
    }
}

/// A secret Forge holds, as it lists it: its name and when it was made.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ForgeSecret {
    pub name: String,
    pub created_at: String,
}

impl Forge {
    /// `graphql_url` is W&B's GraphQL API, or a test's stand-in.
    pub fn new(graphql_url: impl Into<String>, key: impl Into<String>) -> Forge {
        Forge {
            graphql_url: graphql_url.into(),
            key: key.into(),
        }
    }

    /// PT_FORGE_KEY, and PT_FORGE_GRAPHQL_URL when set; None without the key.
    pub fn from_environment() -> Option<Forge> {
        let set = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
        Some(Forge::new(
            set("PT_FORGE_GRAPHQL_URL").unwrap_or_else(|| GRAPHQL_URL.to_owned()),
            set("PT_FORGE_KEY")?,
        ))
    }

    /// Saves `value` as Matt's personal secret `name`, in place of any value it had.
    ///
    /// The mutation names only the secret and its value; whether W&B also wants the organization
    /// or user is to be seen against the real API.
    pub async fn save(&self, name: &str, value: &str) -> Result<(), String> {
        let input = json!({ "secretName": name, "secretValue": value });
        self.call(
            UPSERT,
            json!({ "input": input }),
            "upsertUserSecret",
            "save it",
        )
        .await
        .map(drop)
    }

    /// Every personal secret Forge holds, by name.
    pub async fn names(&self) -> Result<Vec<ForgeSecret>, String> {
        let viewer = self.call(NAMES, json!({}), "viewer", "list them").await?;
        serde_json::from_value(viewer["secrets"].clone())
            .map_err(|_| "W&B listed the secrets in a shape this doesn't read".to_owned())
    }

    /// Deletes Matt's personal secret `name`.
    pub async fn delete(&self, name: &str) -> Result<(), String> {
        let input = json!({ "secretName": name });
        let deleted = self.call(
            DELETE,
            json!({ "input": input }),
            "deleteUserSecret",
            "delete it",
        );
        match deleted.await?["success"].as_bool() {
            Some(true) => Ok(()),
            _ => Err("W&B didn't delete it".to_owned()),
        }
    }

    /// The `field` of the answer to `query`; when W&B answers with errors or without it, says it
    /// didn't do `what` and its HTTP status alone.
    async fn call(
        &self,
        query: &str,
        variables: Value,
        field: &str,
        what: &str,
    ) -> Result<Value, String> {
        let body = json!({ "query": query, "variables": variables });
        let response = reqwest::Client::new()
            .post(&self.graphql_url)
            .basic_auth("api", Some(&self.key))
            .json(&body)
            .send()
            .await
            .map_err(|error| format!("W&B's API got no answer: {}", error.without_url()))?;
        let status = response.status();
        let mut answer: Value = response.json().await.unwrap_or_default();
        if !status.is_success() || !answer["errors"].is_null() || answer["data"][field].is_null() {
            return Err(format!("W&B didn't {what} ({status})"));
        }
        Ok(answer["data"][field].take())
    }
}
