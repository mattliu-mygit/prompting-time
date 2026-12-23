use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};
use sqlx::sqlite::SqliteRow;
use sqlx::{Column, Row, TypeInfo, ValueRef};

use super::*;

/// A task's rows as a backup carries them, by table: each row its columns' values by name.
pub type BackupRows = BTreeMap<String, Vec<Map<String, Value>>>;

/// The backup format this Prompting Time writes, and the newest it reads; an older one's rows go
/// through `UPGRADES`. A migration that changes a table a backup carries (`TABLES`) fails the test
/// `the_tables_a_backup_carries_are_as_backup_schema_sql_holds` until it:
/// 1. bumps this, so an earlier Prompting Time refuses the new format rather than failing to
///    insert it;
/// 2. adds the step from the previous format to `UPGRADES`, which the array's length asks for:
///    it renames or drops the columns the migration renamed or dropped, and fills a new column the
///    migration filled other than by its default, as the migration's `UPDATE` does. A new column
///    with a default needs nothing, as a restore inserts only the columns a row has;
/// 3. adds a task of the previous format, as an export wrote it, as the api crate's
///    `tests/fixtures/backup-format-<version>.json`, which its backups test restores;
/// 4. regenerates `backup-schema.sql`.
///
/// Format 2 adds the newest CLI's saved session and its provider session.
pub const BACKUP_FORMAT_VERSION: u32 = 2;

/// The steps that bring an older backup's rows to the current format: the first takes format 1
/// to 2, the next 2 to 3, and so on.
const UPGRADES: [fn(&mut BackupRows); BACKUP_FORMAT_VERSION as usize - 1] = [
    // Format 1 holds no provider session, so its copy continues from the chat's messages.
    |_| {},
];

/// `rows`, a task of backup format `version`, as the current format holds them.
pub fn upgrade_backup(rows: &mut BackupRows, version: u32) {
    let from = version.saturating_sub(1) as usize;
    UPGRADES.iter().skip(from).for_each(|upgrade| upgrade(rows));
}

/// A table a copy carries: its name, the query for its rows (`?1` is the chat), and the columns
/// left out.
pub(super) type Table = (&'static str, &'static str, &'static [&'static str]);

/// The tables a backup carries for a root chat, in the order a restore inserts them: each with the
/// query for its rows (`?1` is the chat) and the columns left out. Left out are the run
/// supervisor's leases, the handoff capsules (they name the task folder), the agent counts the
/// triggers keep, the row sequences, and a move's state. The provider sessions are those of the
/// chat's newest CLI alone, kept with its saved session (`keep_sessions`), and count the messages
/// they had seen rather than naming a message's sequence, which a restore gives anew. Not
/// carried: the folder, the commands' idempotency keys, staged events, Slack threads and saved
/// logins.
pub(super) const TABLES: &[Table] = &[
    (
        "conversations",
        "SELECT * FROM conversations WHERE id = ?1 AND parent_id IS NULL",
        &["workspace_id", "handoff_state", "handoff_to"],
    ),
    (
        "conversation_settings",
        "SELECT * FROM conversation_settings WHERE conversation_id = ?1",
        &[],
    ),
    (
        "provider_sessions",
        "SELECT id, conversation_id, provider, native_session_id, created_at, updated_at, \
         native_group_id, (SELECT count(*) FROM messages WHERE messages.conversation_id = ?1 \
             AND messages.sequence <= provider_sessions.context_through_sequence) \
             AS context_through_sequence \
         FROM provider_sessions WHERE conversation_id = ?1 ORDER BY created_at, id",
        &[],
    ),
    (
        "provider_runs",
        "SELECT * FROM provider_runs WHERE conversation_id = ?1 ORDER BY created_at, id",
        &[
            "dispatch_owner_id",
            "dispatch_lease_expires_at",
            "handoff_rendered",
            "handoff_hash",
            "agent_total_count",
            "active_descendant_count",
            "waiting_agent_count",
            "active_agent_count",
            "failed_agent_count",
            "interrupted_agent_count",
        ],
    ),
    (
        "routing_decisions",
        "SELECT routing_decisions.* FROM routing_decisions \
         JOIN provider_runs ON provider_runs.id = routing_decisions.run_id \
         WHERE provider_runs.conversation_id = ?1 ORDER BY routing_decisions.created_at, routing_decisions.id",
        &[],
    ),
    (
        "agent_nodes",
        "SELECT agent_nodes.* FROM agent_nodes JOIN provider_runs ON provider_runs.id = agent_nodes.run_id \
         WHERE provider_runs.conversation_id = ?1 \
         ORDER BY agent_nodes.depth, agent_nodes.created_at, agent_nodes.id",
        &[],
    ),
    (
        "messages",
        "SELECT * FROM messages WHERE conversation_id = ?1 ORDER BY sequence",
        &["sequence"],
    ),
    (
        "events",
        "SELECT * FROM events WHERE conversation_id = ?1 ORDER BY sequence",
        &["sequence"],
    ),
    (
        "approvals",
        "SELECT approvals.* FROM approvals JOIN provider_runs ON provider_runs.id = approvals.run_id \
         WHERE provider_runs.conversation_id = ?1 ORDER BY approvals.created_at, approvals.id",
        &[],
    ),
    (
        "approval_questions",
        "SELECT approval_questions.* FROM approval_questions \
         JOIN approvals ON approvals.id = approval_questions.approval_id \
         JOIN provider_runs ON provider_runs.id = approvals.run_id \
         WHERE provider_runs.conversation_id = ?1 \
         ORDER BY approval_questions.approval_id, approval_questions.ordinal",
        &[],
    ),
    (
        "native_child_turns",
        "SELECT native_child_turns.* FROM native_child_turns \
         JOIN agent_nodes ON agent_nodes.id = native_child_turns.agent_id \
         JOIN provider_runs ON provider_runs.id = agent_nodes.run_id \
         WHERE provider_runs.conversation_id = ?1 \
         ORDER BY native_child_turns.agent_id, native_child_turns.native_turn_id",
        &[],
    ),
    (
        "native_child_controls",
        "SELECT native_child_controls.* FROM native_child_controls \
         JOIN approvals ON approvals.id = native_child_controls.approval_id \
         JOIN provider_runs ON provider_runs.id = approvals.run_id \
         WHERE provider_runs.conversation_id = ?1 ORDER BY native_child_controls.approval_id",
        &[],
    ),
];

/// What an answer to a secret question reads as in a backup.
const SECRET_ANSWER: &str = "[secret answer not kept]";

/// Where a restored copy came from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoredOrigin {
    pub backup_id: String,
    /// The cloud task it copies.
    pub source_id: String,
    pub content_hash: String,
}

/// A backup "Sync with cloud" stored on this Mac.
#[derive(Clone, Debug, Eq, PartialEq, FromRow)]
pub struct StoredBackup {
    /// The cloud's ID for it.
    pub id: String,
    /// Its folder under `<app data>/backups`.
    pub folder: String,
    /// When the cloud made it, in milliseconds by the cloud's clock.
    pub created_at: i64,
    pub task_count: i64,
}

/// A local copy, not archived, of a cloud task, and whether a turn of it is queued or running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RestoredCopy {
    pub conversation_id: ConversationId,
    pub content_hash: String,
    pub running: bool,
}

impl Store {
    /// The root chats changed after `since` (all when None) that have run at least once, oldest
    /// change first: the chats a backup may carry once they've finished.
    pub async fn backup_candidates(
        &self,
        since: Option<i64>,
    ) -> Result<Vec<ConversationId>, StoreError> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM conversations WHERE parent_id IS NULL AND updated_at > ? \
             AND handoff_state IS NULL \
             AND EXISTS (SELECT 1 FROM provider_runs WHERE provider_runs.conversation_id = conversations.id) \
             ORDER BY updated_at, id",
        )
        .bind(since.unwrap_or(i64::MIN))
        .fetch_all(&self.pool)
        .await?;
        ids.iter()
            .map(|id| parse_uuid("conversation", id).map(Into::into))
            .collect()
    }

    /// The rows a copy of the root chat `conversation_id` needs to show it and continue it, with
    /// the answers to secret questions replaced, and the provider sessions of `provider` alone,
    /// its newest CLI's, when the copy carries that CLI's saved session.
    pub async fn export_conversation(
        &self,
        conversation_id: ConversationId,
        provider: Option<ProviderId>,
    ) -> Result<BackupRows, StoreError> {
        let mut rows = self.export_tables(conversation_id, TABLES).await?;
        keep_sessions(&mut rows, provider);
        Ok(rows)
    }

    /// Whether a chat here, archived and moved ones included, has the CLI session `native_id`,
    /// leaving out the copies of the cloud task `taken_from` when given, which a replacing copy
    /// takes the session from.
    pub async fn native_session_held(
        &self,
        native_id: &str,
        taken_from: Option<&str>,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM (SELECT conversation_id FROM provider_sessions \
             WHERE native_session_id = ?1 UNION ALL SELECT conversation_id FROM provider_runs \
             WHERE native_session_id = ?1) WHERE conversation_id NOT IN \
             (SELECT conversation_id FROM restored_conversations WHERE source_id = ?2))",
        )
        .bind(native_id)
        .bind(taken_from)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether a turn of `conversation_id` is queued, running or waiting.
    pub async fn turn_on(&self, conversation_id: ConversationId) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM provider_runs WHERE conversation_id = ? \
             AND status IN ('queued', 'running', 'waiting'))",
        )
        .bind(conversation_id.to_string())
        .fetch_one(&self.pool)
        .await?)
    }

    /// The rows `tables` name of the root chat `conversation_id`, with the answers to secret
    /// questions replaced.
    pub(super) async fn export_tables(
        &self,
        conversation_id: ConversationId,
        tables_carried: &[Table],
    ) -> Result<BackupRows, StoreError> {
        let mut transaction = self.pool.begin().await?;
        let mut tables = BackupRows::new();
        for (table, query, left_out) in tables_carried {
            let rows = sqlx::query(*query)
                .bind(conversation_id.to_string())
                .fetch_all(&mut *transaction)
                .await?;
            let rows = rows
                .iter()
                .map(|row| {
                    let mut values = row_values(row)?;
                    left_out.iter().for_each(|column| {
                        values.remove(*column);
                    });
                    Ok(values)
                })
                .collect::<Result<Vec<_>, StoreError>>()?;
            tables.insert((*table).to_owned(), rows);
        }
        transaction.commit().await?;
        // Approvals from before they named their chat name it now, as a restore's trigger wants.
        for approval in tables.get_mut("approvals").into_iter().flatten() {
            approval.insert(
                "conversation_id".to_owned(),
                conversation_id.to_string().into(),
            );
        }
        if tables["conversations"].is_empty() {
            return Err(StoreError::NotFound {
                entity: "conversation",
                id: conversation_id.to_string(),
            });
        }
        hide_secret_answers(&mut tables);
        Ok(tables)
    }

    /// Inserts `rows`, a backup's copy of a chat, as the new active chat `conversation_id` in
    /// `workspace`, every ID in them replaced with a new one, and records where it came from. It
    /// keeps the provider session `rows` hold when `resumes`, as the CLI's saved session is in
    /// place, taking it from the task's other copies here, which then continue from their messages;
    /// else it continues with the chat's messages as context, as after a provider switch.
    pub async fn restore_copy(
        &self,
        conversation_id: ConversationId,
        workspace: &Workspace,
        mut rows: BackupRows,
        origin: &RestoredOrigin,
        resumes: bool,
    ) -> Result<(), StoreError> {
        if !resumes {
            keep_sessions(&mut rows, None);
        }
        let rows = &rows;
        let root = checked_root(rows, TABLES)?;
        let source = (root.get("id").and_then(Value::as_str))
            .ok_or_else(|| damaged("the chat has no ID"))?;
        let mut ids = HashMap::from([(source.to_owned(), conversation_id.to_string())]);
        for row in rows.values().flatten() {
            if let Some(id) = row.get("id").and_then(Value::as_str) {
                ids.entry(id.to_owned())
                    .or_insert_with(|| Uuid::new_v4().to_string());
            }
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        insert_root(&mut transaction, conversation_id, root, workspace).await?;
        insert_tables(&mut transaction, &TABLES[1..], rows, &ids).await?;
        seen_through(&mut transaction, conversation_id, rows).await?;
        if let Some((_, native)) = backup_session(rows) {
            sqlx::query(
                "UPDATE provider_sessions SET native_session_id = NULL, native_group_id = NULL, \
                 context_through_sequence = 0 WHERE native_session_id = ? AND conversation_id IN \
                 (SELECT conversation_id FROM restored_conversations WHERE source_id = ?)",
            )
            .bind(native)
            .bind(&origin.source_id)
            .execute(&mut *transaction)
            .await?;
        }
        sqlx::query(
            "INSERT INTO restored_conversations (conversation_id, backup_id, source_id, content_hash) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(conversation_id.to_string())
        .bind(&origin.backup_id)
        .bind(&origin.source_id)
        .bind(&origin.content_hash)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        self.notify_conversation_change(conversation_id);
        Ok(())
    }

    pub async fn record_backup(&self, backup: &StoredBackup) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO backups (id, folder, created_at, task_count) VALUES (?, ?, ?, ?)")
            .bind(&backup.id)
            .bind(&backup.folder)
            .bind(backup.created_at)
            .bind(backup.task_count)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The stored backups, newest first.
    pub async fn backups(&self) -> Result<Vec<StoredBackup>, StoreError> {
        Ok(sqlx::query_as::<_, StoredBackup>(
            "SELECT * FROM backups ORDER BY created_at DESC, id DESC",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// When the cloud made the backup stored last, by its clock: the next sync asks for the tasks
    /// changed since. The one stored last rather than the newest, so a backup dated ahead of the
    /// cloud's clock holds back only the sync after it, which the cloud answers with everything.
    pub async fn last_backup_created_at(&self) -> Result<Option<i64>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT created_at FROM backups ORDER BY rowid DESC LIMIT 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    /// The local copies of the cloud task `source_id` that aren't archived.
    pub async fn restored_copies(&self, source_id: &str) -> Result<Vec<RestoredCopy>, StoreError> {
        let rows: Vec<(String, String, bool)> = sqlx::query_as(
            "SELECT restored_conversations.conversation_id, restored_conversations.content_hash, \
             EXISTS(SELECT 1 FROM provider_runs WHERE provider_runs.conversation_id = conversations.id \
                    AND provider_runs.status IN ('queued', 'running', 'waiting')) \
             FROM restored_conversations \
             JOIN conversations ON conversations.id = restored_conversations.conversation_id \
             WHERE restored_conversations.source_id = ? AND conversations.status = 'active' \
             ORDER BY conversations.created_at, conversations.id",
        )
        .bind(source_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, content_hash, running)| {
                Ok(RestoredCopy {
                    conversation_id: parse_uuid("conversation", &id)?.into(),
                    content_hash,
                    running,
                })
            })
            .collect()
    }
}

/// The provider session a backup's `rows` keep, by its CLI and ID: its newest CLI's, whose saved
/// session the backup carries.
pub fn backup_session(rows: &BackupRows) -> Option<(ProviderId, &str)> {
    let session = rows.get("provider_sessions")?.first()?;
    let provider = parse_provider(session.get("provider")?.as_str()?).ok()?;
    Some((provider, session.get("native_session_id")?.as_str()?))
}

/// Keeps in `rows` the provider sessions of `provider` alone, the chat's newest CLI, whose saved
/// session goes with them; the other CLIs' stay on the machine that ran them, and the runs
/// on them name none.
pub(super) fn keep_sessions(rows: &mut BackupRows, provider: Option<ProviderId>) {
    let kept = provider.map(|provider| Value::from(provider_label(provider)));
    if let Some(sessions) = rows.get_mut("provider_sessions") {
        sessions.retain(|session| session.get("provider") == kept.as_ref());
    }
    for run in rows.get_mut("provider_runs").into_iter().flatten() {
        if run.get("provider") != kept.as_ref() {
            run.insert("provider_session_id".to_owned(), Value::Null);
            run.insert("native_session_id".to_owned(), Value::Null);
        }
    }
}

/// What a copy that can't be inserted is: damaged.
pub(super) fn damaged(detail: &str) -> StoreError {
    StoreError::InvalidData {
        entity: "backup",
        detail: detail.to_owned(),
    }
}

/// The one chat of `rows`, once every table is one of `tables` and every value reads as its
/// column's.
pub(super) fn checked_root<'a>(
    rows: &'a BackupRows,
    tables: &[Table],
) -> Result<&'a Map<String, Value>, StoreError> {
    if let Some(table) = rows
        .keys()
        .find(|table| tables.iter().all(|(name, ..)| name != table))
    {
        return Err(damaged(&format!("unknown table {table}")));
    }
    let [root] = rows
        .get("conversations")
        .map(Vec::as_slice)
        .unwrap_or_default()
    else {
        return Err(damaged("it doesn't hold one chat"));
    };
    for (table, row) in rows
        .iter()
        .flat_map(|(table, rows)| rows.iter().map(move |row| (table, row)))
    {
        for (column, value) in row {
            if let Some(text) = value.as_str()
                && !readable(column, text)
            {
                return Err(damaged(&format!("{table}.{column} can't be read")));
            }
        }
    }
    Ok(root)
}

/// Inserts `root` as the active chat `conversation_id` in `workspace`, changed now.
pub(super) async fn insert_root(
    transaction: &mut Transaction<'_, Sqlite>,
    conversation_id: ConversationId,
    root: &Map<String, Value>,
    workspace: &Workspace,
) -> Result<(), StoreError> {
    let text = |name: &str| root.get(name).and_then(Value::as_str).map(str::to_owned);
    let now = now_millis();
    sqlx::query(
        "INSERT INTO conversations (id, title, workspace_id, status, created_at, updated_at, \
         thinking_preference_json, context_budget_json) \
         VALUES (?, ?, NULL, 'active', ?, ?, \
                 coalesce(?, '{\"kind\":\"auto\"}'), coalesce(?, '{\"kind\":\"tokens\",\"tokens\":300000}'))",
    )
    .bind(conversation_id.to_string())
    .bind(normalize_conversation_title(text("title").unwrap_or_default())?)
    .bind(root.get("created_at").and_then(Value::as_i64).unwrap_or(now))
    .bind(now)
    .bind(text("thinking_preference_json"))
    .bind(text("context_budget_json"))
    .execute(&mut **transaction)
    .await?;
    insert_workspace(transaction, workspace, now).await?;
    sqlx::query("UPDATE conversations SET workspace_id = ? WHERE id = ?")
        .bind(workspace.id.to_string())
        .bind(conversation_id.to_string())
        .execute(&mut **transaction)
        .await?;
    Ok(())
}

/// Turns the count of messages each provider session of `rows` had seen into the sequence here of
/// the last of them, as the chat `conversation_id`'s messages, inserted from `rows`, have new
/// sequences here.
pub(super) async fn seen_through(
    transaction: &mut Transaction<'_, Sqlite>,
    conversation_id: ConversationId,
    rows: &BackupRows,
) -> Result<(), StoreError> {
    for session in rows.get("provider_sessions").into_iter().flatten() {
        sqlx::query(
            "UPDATE provider_sessions SET context_through_sequence = coalesce((SELECT \
             max(sequence) FROM (SELECT sequence FROM messages WHERE conversation_id = ?1 \
             ORDER BY sequence LIMIT ?2)), 0) WHERE conversation_id = ?1 AND provider = ?3",
        )
        .bind(conversation_id.to_string())
        .bind(
            session
                .get("context_through_sequence")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        )
        .bind(session.get("provider").and_then(Value::as_str))
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}

/// Inserts `rows`' rows of `tables`, in order, each ID that `ids` names replaced by its new one.
pub(super) async fn insert_tables(
    transaction: &mut Transaction<'_, Sqlite>,
    tables: &[Table],
    rows: &BackupRows,
    ids: &HashMap<String, String>,
) -> Result<(), StoreError> {
    for (table, _, left_out) in tables {
        let columns: HashMap<String, String> =
            sqlx::query_as("SELECT name, type FROM pragma_table_info(?)")
                .bind(*table)
                .fetch_all(&mut **transaction)
                .await?
                .into_iter()
                .collect();
        for row in rows.get(*table).into_iter().flatten() {
            for (column, value) in row {
                match columns.get(column) {
                    // One a backup leaves out, such as the lease of the instance that ran it,
                    // is never this Mac's to take.
                    _ if left_out.contains(&column.as_str()) => {
                        return Err(damaged(&format!("{table}.{column} is left out of backups")));
                    }
                    None => return Err(damaged(&format!("unknown column {table}.{column}"))),
                    // The readers decode an INTEGER column as an i64, which a REAL or TEXT
                    // value there fails, failing every list that shows the chat.
                    Some(kind) if kind == "INTEGER" && !value.is_null() && !value.is_i64() => {
                        return Err(damaged(&format!("{table}.{column} isn't an integer")));
                    }
                    Some(_) => {}
                }
            }
            let mut insert = QueryBuilder::<Sqlite>::new(format!("INSERT INTO {table} ("));
            let mut names = insert.separated(", ");
            row.keys().for_each(|column| {
                names.push(column);
            });
            insert.push(") VALUES (");
            let mut values = insert.separated(", ");
            for value in row.values() {
                match value {
                    Value::Null => values.push_bind(None::<String>),
                    Value::Number(number) => match number.as_i64() {
                        Some(integer) => values.push_bind(integer),
                        None => values.push_bind(number.as_f64()),
                    },
                    Value::String(text) => values.push_bind(new_ids(text, ids)),
                    _ => return Err(damaged(&format!("a value in {table} isn't a column's"))),
                };
            }
            insert.push(")");
            // A value the schema refuses, such as a status it doesn't know, is damage too.
            insert
                .build()
                .execute(&mut **transaction)
                .await
                .map_err(
                    |error| match error.as_database_error().map(|error| error.kind()) {
                        Some(sqlx::error::ErrorKind::Other) | None => StoreError::from(error),
                        Some(_) => damaged(&format!("a row of {table} breaks a rule of its table")),
                    },
                )?;
        }
    }
    Ok(())
}

/// Whether `text`, a restored `column`'s value, reads as what Prompting Time parses there: JSON in
/// every `_json` column, and in those the task list parses for each chat it shows, the value it
/// wants, since one it can't read fails the whole list rather than one chat.
fn readable(column: &str, text: &str) -> bool {
    fn reads<T: serde::de::DeserializeOwned>(text: &str) -> bool {
        serde_json::from_str::<T>(text).is_ok()
    }
    match column {
        "context_budget_json" => serde_json::from_str::<ContextBudget>(text)
            .is_ok_and(|budget| budget.validate().is_ok()),
        "thinking_preference_json" => reads::<ThinkingPreference>(text),
        "thinking_decision_json" => reads::<ThinkingDecision>(text),
        "thinking_configuration_json" => reads::<ThinkingConfiguration>(text),
        column => !column.ends_with("_json") || reads::<serde::de::IgnoredAny>(text),
    }
}

fn row_values(row: &SqliteRow) -> Result<Map<String, Value>, StoreError> {
    let mut values = Map::new();
    for column in row.columns() {
        let index = column.ordinal();
        let raw = row.try_get_raw(index)?;
        let value = if raw.is_null() {
            Value::Null
        } else {
            match raw.type_info().name() {
                "INTEGER" => Value::from(row.try_get::<i64, _>(index)?),
                "REAL" => Value::from(row.try_get::<f64, _>(index)?),
                "TEXT" => Value::from(row.try_get::<String, _>(index)?),
                other => {
                    return Err(StoreError::InvalidData {
                        entity: "backup",
                        detail: format!("{} holds a {other}", column.name()),
                    });
                }
            }
        };
        values.insert(column.name().to_owned(), value);
    }
    Ok(values)
}

/// Replaces every string but `kind` in the resolutions of approvals that asked a secret question.
fn hide_secret_answers(tables: &mut BackupRows) {
    let secret: Vec<String> = tables["approval_questions"]
        .iter()
        .filter(|question| question.get("is_secret") == Some(&Value::from(1)))
        .filter_map(|question| question.get("approval_id")?.as_str().map(str::to_owned))
        .collect();
    fn hide(value: &mut Value) {
        match value {
            Value::String(text) => *text = SECRET_ANSWER.to_owned(),
            Value::Array(values) => values.iter_mut().for_each(hide),
            Value::Object(fields) => fields
                .iter_mut()
                .filter(|(key, _)| *key != "kind")
                .for_each(|(_, value)| hide(value)),
            _ => {}
        }
    }
    for approval in tables.get_mut("approvals").into_iter().flatten() {
        let asks_secret = approval
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| secret.iter().any(|secret| secret == id))
            || approval
                .get("request_json")
                .and_then(Value::as_str)
                .is_some_and(|request| request.contains("\"isSecret\":true"));
        if !asks_secret {
            continue;
        }
        for column in ["resolution_json", "response_intent_json"] {
            if let Some(Value::String(json)) = approval.get_mut(column)
                && let Ok(mut resolution) = serde_json::from_str::<Value>(json)
            {
                hide(&mut resolution);
                *json = resolution.to_string();
            }
        }
    }
}

/// `text` with each ID that `ids` names replaced by its new one, wherever it appears, as in a
/// payload's JSON.
fn new_ids(text: &str, ids: &HashMap<String, String>) -> String {
    let bytes = text.as_bytes();
    let mut replaced = String::with_capacity(text.len());
    let (mut copied, mut at) = (0, 0);
    while at + 36 <= bytes.len() {
        let candidate = &bytes[at..at + 36];
        let uuid = candidate
            .iter()
            .enumerate()
            .all(|(index, byte)| match index {
                8 | 13 | 18 | 23 => *byte == b'-',
                _ => byte.is_ascii_hexdigit(),
            });
        // A candidate of ASCII only starts and ends on character boundaries.
        match uuid.then(|| ids.get(&text[at..at + 36])).flatten() {
            Some(new) => {
                replaced.push_str(&text[copied..at]);
                replaced.push_str(new);
                at += 36;
                copied = at;
            }
            None => at += 1,
        }
    }
    replaced.push_str(&text[copied..]);
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn answers_to_secret_questions_are_left_out_and_others_kept() {
        let answers =
            json!({"kind": "answers", "value": {"q1": ["INVENTED-PASSWORD"]}}).to_string();
        let mut tables = BackupRows::from([
            (
                "approvals".to_owned(),
                vec![
                    row(
                        json!({"id": "secret", "resolution_json": answers, "response_intent_json": answers}),
                    ),
                    row(
                        json!({"id": "plain", "resolution_json": json!({"kind": "answer", "value": "BLUE"}).to_string()}),
                    ),
                ],
            ),
            (
                "approval_questions".to_owned(),
                vec![row(json!({"approval_id": "secret", "is_secret": 1}))],
            ),
        ]);
        hide_secret_answers(&mut tables);
        let hidden = json!({"kind": "answers", "value": {"q1": [SECRET_ANSWER]}}).to_string();
        assert_eq!(tables["approvals"][0]["resolution_json"], hidden);
        assert_eq!(tables["approvals"][0]["response_intent_json"], hidden);
        assert!(
            tables["approvals"][1]["resolution_json"]
                .as_str()
                .unwrap()
                .contains("BLUE")
        );
    }

    #[tokio::test]
    async fn a_restored_session_counts_seen_messages_here_and_is_taken_from_other_copies() {
        let store = Store::open_in_memory().await.unwrap();
        let source = "019b0000-0000-7000-8000-00000000000a";
        let message = |id: &str, content: &str| {
            row(
                json!({"id": id, "conversation_id": source, "role": "user", "content": content, "created_at": 1}),
            )
        };
        let rows = BackupRows::from([
            (
                "conversations".to_owned(),
                vec![row(
                    json!({"id": source, "title": "Invented", "created_at": 1}),
                )],
            ),
            (
                "provider_sessions".to_owned(),
                vec![row(json!({
                    "id": "019b0000-0000-7000-8000-00000000000b", "conversation_id": source,
                    "provider": "claude", "native_session_id": "invented-native",
                    "created_at": 1, "updated_at": 1, "context_through_sequence": 1,
                }))],
            ),
            (
                "messages".to_owned(),
                vec![
                    message("019b0000-0000-7000-8000-00000000000c", "SEEN"),
                    message("019b0000-0000-7000-8000-00000000000d", "UNSEEN"),
                ],
            ),
        ]);
        let origin = RestoredOrigin {
            backup_id: "invented-backup".to_owned(),
            source_id: source.to_owned(),
            content_hash: "invented-hash".to_owned(),
        };
        let backup = StoredBackup {
            id: origin.backup_id.clone(),
            folder: "invented-folder".to_owned(),
            created_at: 1,
            task_count: 1,
        };
        store.record_backup(&backup).await.unwrap();
        let mut copies = Vec::new();
        for resumes in [false, true, true] {
            let conversation_id = ConversationId::new();
            let workspace = Workspace {
                id: WorkspaceId::new(),
                conversation_id,
                project_root: None,
                execution_path: format!("/invented/{conversation_id}").into(),
                owned_worktree: false,
                worktree_base_commit: None,
                remote: None,
            };
            (store.restore_copy(conversation_id, &workspace, rows.clone(), &origin, resumes))
                .await
                .unwrap();
            copies.push(conversation_id);
        }
        // The earlier copies' messages took the first sequences: the third's seen one is the fifth.
        let store = &store;
        let unseen = |conversation_id| async move {
            let through = (store.provider_context_boundary(conversation_id, ProviderId::Claude))
                .await
                .unwrap();
            let after = store
                .load_messages_after(conversation_id, through, 1_000)
                .await;
            (
                through,
                after
                    .unwrap()
                    .into_iter()
                    .map(|message| message.content)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(unseen(copies[2]).await, (5, vec!["UNSEEN".to_owned()]));
        let first = store
            .load_provider_session(copies[0], ProviderId::Claude)
            .await;
        assert_eq!(
            first.unwrap(),
            None,
            "a copy that doesn't resume keeps no session"
        );
        // The third copy took the session from the second, which continues from every message.
        let second = store.load_provider_session(copies[1], ProviderId::Claude);
        assert_eq!(second.await.unwrap(), None);
        assert_eq!(unseen(copies[1]).await.0, 0);
        let held = |native, taken_from| store.native_session_held(native, taken_from);
        assert!(held("invented-native", None).await.unwrap());
        assert!(!held("invented-other", None).await.unwrap());
        assert!(!held("invented-native", Some(source)).await.unwrap());

        // Exported again, the session counts the messages it had seen, and only with its CLI's.
        let exported = store.export_conversation(copies[2], Some(ProviderId::Claude));
        let sessions = &exported.await.unwrap()["provider_sessions"];
        assert_eq!(sessions[0]["context_through_sequence"], 1);
        let exported = store.export_conversation(copies[2], None).await.unwrap();
        assert_eq!(
            exported["provider_sessions"],
            Vec::<Map<String, Value>>::new()
        );
    }

    /// Each table a backup carries, as the migrations leave it: its statement, and its indexes'
    /// and triggers'.
    #[tokio::test]
    async fn the_tables_a_backup_carries_are_as_backup_schema_sql_holds() {
        let store = Store::open_in_memory().await.unwrap();
        let mut generated = format!("-- BACKUP_FORMAT_VERSION {BACKUP_FORMAT_VERSION}\n");
        for (table, ..) in TABLES {
            let statements: Vec<String> = sqlx::query_scalar(
                "SELECT sql FROM sqlite_master WHERE tbl_name = ? AND sql IS NOT NULL \
                 ORDER BY type <> 'table', type, name",
            )
            .bind(table)
            .fetch_all(&store.pool)
            .await
            .unwrap();
            statements
                .iter()
                .for_each(|statement| generated.push_str(&format!("\n{statement};\n")));
        }
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("backup-schema.sql");
        if std::env::var_os("PROMPTING_TIME_UPDATE_BINDINGS").is_some() {
            std::fs::write(&path, generated).unwrap();
            return;
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            generated == committed,
            "A migration changed a table a backup carries. Do what BACKUP_FORMAT_VERSION's doc \
             says: bump it, add the step from the previous format to UPGRADES and that format's \
             fixture, then regenerate crates/prompting-time-core/backup-schema.sql with \
             PROMPTING_TIME_UPDATE_BINDINGS=1 cargo test -p prompting-time-core --lib \
             backup_schema. An index that changes no row a backup holds needs only the last."
        );
    }

    #[test]
    fn ids_are_replaced_wherever_they_appear_and_other_text_is_kept() {
        let old = "019b0000-0000-7000-8000-00000000000a";
        let other = "019b0000-0000-7000-8000-00000000000b";
        let ids = HashMap::from([(old.to_owned(), "NEW".to_owned())]);
        assert_eq!(
            new_ids(
                &format!("é{{\"run\":\"{old}\",\"x\":\"{other}\"}}{old}"),
                &ids
            ),
            format!("é{{\"run\":\"NEW\",\"x\":\"{other}\"}}NEW")
        );
    }
}
