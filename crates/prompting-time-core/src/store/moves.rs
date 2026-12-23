//! Moving a chat to the other instance (handoff): its rows with the same IDs, the state that keeps
//! it read-only while it moves and marks it once it moved, and each instance's record of the moves
//! it takes part in. The steps are idempotent, so a move cut off goes on from where it stopped.

use std::collections::HashMap;

use serde_json::Value;

use super::backups::{
    Table, checked_root, damaged, insert_root, insert_tables, keep_sessions, seen_through,
};
use super::*;

/// The run columns a moved chat leaves behind: the supervisor's leases and the agent counts the
/// triggers keep. Unlike a backup's copy, it keeps its runs' handoff capsules.
const RUN_LEFT_OUT: &[&str] = &[
    "dispatch_owner_id",
    "dispatch_lease_expires_at",
    "agent_total_count",
    "active_descendant_count",
    "waiting_agent_count",
    "active_agent_count",
    "failed_agent_count",
    "interrupted_agent_count",
];

/// The tables a move carries: a backup's, with its runs' handoff capsules. Its provider sessions
/// count the messages they had seen, as a backup's do, since the destination gives each message
/// a new sequence.
fn moved_tables() -> Vec<Table> {
    (backups::TABLES.iter())
        .map(|&(table, query, left_out)| match table {
            "provider_runs" => (table, query, RUN_LEFT_OUT),
            _ => (table, query, left_out),
        })
        .collect()
}

/// The instance a chat moves to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    Cloud,
    Mac,
}

impl Place {
    fn label(self) -> &'static str {
        match self {
            Place::Cloud => "cloud",
            Place::Mac => "mac",
        }
    }

    fn parse(value: &str) -> Result<Self, StoreError> {
        match value {
            "cloud" => Ok(Place::Cloud),
            "mac" => Ok(Place::Mac),
            other => Err(invalid_move(format!("unknown place {other}"))),
        }
    }
}

/// A chat moving to `to`, read-only until the move ends, or one that moved there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConversationMove {
    pub moved: bool,
    pub to: Place,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffRole {
    Source,
    Destination,
}

/// How far a move has come here: the source's exported, then finished or aborted; the
/// destination's receiving, then accepted or aborted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandoffStep {
    Exported,
    Receiving,
    Accepted,
    Finished,
    Aborted,
}

impl HandoffStep {
    fn label(self) -> &'static str {
        match self {
            HandoffStep::Exported => "exported",
            HandoffStep::Receiving => "receiving",
            HandoffStep::Accepted => "accepted",
            HandoffStep::Finished => "finished",
            HandoffStep::Aborted => "aborted",
        }
    }
}

/// A move this instance takes part in.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandoffRecord {
    pub id: String,
    pub conversation_id: ConversationId,
    pub role: HandoffRole,
    pub step: HandoffStep,
    /// Its bundle's manifest's SHA-256; None until the source has built it.
    pub bundle_sha256: Option<String>,
}

/// A move the Mac drives, until it is finished or called off.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HandoffDrive {
    pub id: String,
    pub conversation_id: ConversationId,
    pub to: Place,
    pub cancelled: bool,
    /// The Mac's clone a task on a repo moving to the Mac lands in.
    pub repo_folder: Option<PathBuf>,
}

/// Why a chat can't move, or can't take a turn while it moves or after it moved.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum MoveRefusal {
    #[error("the chat is moving")]
    Moving(Place),
    #[error("the chat moved")]
    Moved(Place),
    #[error("the chat hasn't run on its folder or repo")]
    NotStarted,
    #[error("the chat is archived or a sub-agent's")]
    NotMovable,
    #[error("the chat has a turn running")]
    TurnRunning,
    #[error("the chat's agent is Devin")]
    Devin,
    #[error("the chat is already here")]
    AlreadyHere,
}

/// What the source moves: the chat's newest provider and its native session, if it ran, and the
/// chat's workspace: its folder, and its repo.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoveSource {
    pub provider: Option<ProviderId>,
    pub native_session_id: Option<String>,
    pub workspace: Workspace,
}

fn invalid_move(detail: String) -> StoreError {
    StoreError::InvalidData {
        entity: "handoff",
        detail,
    }
}

#[derive(FromRow)]
struct ChatState {
    status: String,
    parent_id: Option<String>,
    handoff_state: Option<String>,
    handoff_to: Option<String>,
}

#[derive(FromRow)]
struct HandoffRow {
    id: String,
    conversation_id: String,
    role: String,
    step: String,
    bundle_sha256: Option<String>,
}

impl TryFrom<HandoffRow> for HandoffRecord {
    type Error = StoreError;

    fn try_from(row: HandoffRow) -> Result<Self, StoreError> {
        Ok(Self {
            conversation_id: parse_uuid("conversation", &row.conversation_id)?.into(),
            role: match row.role.as_str() {
                "source" => HandoffRole::Source,
                "destination" => HandoffRole::Destination,
                other => return Err(invalid_move(format!("unknown role {other}"))),
            },
            step: match row.step.as_str() {
                "exported" => HandoffStep::Exported,
                "receiving" => HandoffStep::Receiving,
                "accepted" => HandoffStep::Accepted,
                "finished" => HandoffStep::Finished,
                "aborted" => HandoffStep::Aborted,
                other => return Err(invalid_move(format!("unknown step {other}"))),
            },
            id: row.id,
            bundle_sha256: row.bundle_sha256,
        })
    }
}

impl Store {
    /// Whether the chat is moving or moved, and where to.
    pub async fn conversation_move(
        &self,
        conversation_id: ConversationId,
    ) -> Result<Option<ConversationMove>, StoreError> {
        let row: Option<(Option<String>, Option<String>)> =
            sqlx::query_as("SELECT handoff_state, handoff_to FROM conversations WHERE id = ?")
                .bind(conversation_id.to_string())
                .fetch_optional(&self.pool)
                .await?;
        match row {
            Some((Some(state), Some(to))) => Ok(Some(ConversationMove {
                moved: state == "moved",
                to: Place::parse(&to)?,
            })),
            _ => Ok(None),
        }
    }

    pub async fn handoff(&self, handoff_id: &str) -> Result<Option<HandoffRecord>, StoreError> {
        sqlx::query_as::<_, HandoffRow>(
            "SELECT id, conversation_id, role, step, bundle_sha256 FROM handoffs WHERE id = ?",
        )
        .bind(handoff_id)
        .fetch_optional(&self.pool)
        .await?
        .map(TryInto::try_into)
        .transpose()
    }

    /// The source's first step: once the root chat `conversation_id` has no turn queued or
    /// running, its newest agent isn't Devin, and, on a folder or a repo, it has a session to
    /// carry, records the move `handoff_id` as exported and makes the chat read-only, moving `to`,
    /// and says what it moves.
    pub(crate) async fn begin_move(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        to: Place,
    ) -> Result<MoveSource, StoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let id = conversation_id.to_string();
        let chat: Option<ChatState> = sqlx::query_as(
            "SELECT status, parent_id, handoff_state, handoff_to FROM conversations WHERE id = ?",
        )
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(ChatState {
            status,
            parent_id: parent,
            handoff_state: state,
            handoff_to: place,
        }) = chat
        else {
            return Err(StoreError::NotFound {
                entity: "conversation",
                id,
            });
        };
        if let (Some(state), Some(place)) = (state, place) {
            let place = Place::parse(&place)?;
            return Err(StoreError::MoveRefused(match state.as_str() {
                "moved" => MoveRefusal::Moved(place),
                _ => MoveRefusal::Moving(place),
            }));
        }
        if status != "active" || parent.is_some() {
            return Err(StoreError::MoveRefused(MoveRefusal::NotMovable));
        }
        let on_repo: bool = sqlx::query_scalar(
            "SELECT project_root IS NOT NULL OR remote_repository IS NOT NULL \
             FROM workspaces WHERE conversation_id = ?",
        )
        .bind(&id)
        .fetch_one(&mut *transaction)
        .await?;
        let running: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM provider_runs WHERE conversation_id = ? \
             AND status IN ('queued', 'running', 'waiting'))",
        )
        .bind(&id)
        .fetch_one(&mut *transaction)
        .await?;
        if running {
            return Err(StoreError::MoveRefused(MoveRefusal::TurnRunning));
        }
        let provider: Option<String> = sqlx::query_scalar(
            "SELECT provider FROM provider_runs WHERE conversation_id = ? \
             ORDER BY created_at DESC, id DESC LIMIT 1",
        )
        .bind(&id)
        .fetch_optional(&mut *transaction)
        .await?;
        let provider = provider.map(|value| parse_provider(&value)).transpose()?;
        if provider == Some(ProviderId::Devin) {
            return Err(StoreError::MoveRefused(MoveRefusal::Devin));
        }
        let native_session_id: Option<String> = match provider {
            Some(provider) => sqlx::query_scalar(
                "SELECT native_session_id FROM provider_sessions \
                 WHERE conversation_id = ? AND provider = ?",
            )
            .bind(&id)
            .bind(provider_label(provider))
            .fetch_optional(&mut *transaction)
            .await?
            .flatten(),
            None => None,
        };
        if on_repo && native_session_id.is_none() {
            return Err(StoreError::MoveRefused(MoveRefusal::NotStarted));
        }
        let now = now_millis();
        sqlx::query(
            "INSERT INTO handoffs (id, conversation_id, role, step, created_at, updated_at) \
             VALUES (?, ?, 'source', 'exported', ?, ?)",
        )
        .bind(handoff_id)
        .bind(&id)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "UPDATE conversations SET handoff_state = 'moving', handoff_to = ?, updated_at = ? \
             WHERE id = ?",
        )
        .bind(to.label())
        .bind(now)
        .bind(&id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        self.notify_conversation_change(conversation_id);
        Ok(MoveSource {
            provider,
            native_session_id,
            workspace: self.load_workspace(conversation_id).await?,
        })
    }

    /// What the source moves of the chat `conversation_id`, as `begin_move` said, for a bundle
    /// built again.
    pub async fn move_source(
        &self,
        conversation_id: ConversationId,
    ) -> Result<MoveSource, StoreError> {
        let provider = self.latest_provider(conversation_id).await?;
        let native_session_id = match provider {
            Some(provider) => self
                .load_provider_session(conversation_id, provider)
                .await?
                .map(|session| session.native_id),
            None => None,
        };
        Ok(MoveSource {
            provider,
            native_session_id,
            workspace: self.load_workspace(conversation_id).await?,
        })
    }

    /// The rows a move carries of the root chat `conversation_id`, with the same IDs: the sessions
    /// of its newest provider `provider` only, since the other CLIs' stay here, with the answers
    /// to secret questions replaced.
    pub async fn export_move(
        &self,
        conversation_id: ConversationId,
        provider: Option<ProviderId>,
    ) -> Result<BackupRows, StoreError> {
        let mut rows = self.export_tables(conversation_id, &moved_tables()).await?;
        keep_sessions(&mut rows, provider);
        Ok(rows)
    }

    /// Records the bundle the source built for the move `handoff_id`.
    pub async fn set_handoff_bundle(
        &self,
        handoff_id: &str,
        sha256: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE handoffs SET bundle_sha256 = ?, updated_at = ? WHERE id = ?")
            .bind(sha256)
            .bind(now_millis())
            .bind(handoff_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The destination's first step: records the move `handoff_id` of `conversation_id`, whose
    /// bundle's manifest has the SHA-256 `sha256`, as receiving. Refused when the chat is here
    /// other than as the marker of a move away.
    pub async fn receive_move(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        sha256: &str,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let state: Option<Option<String>> =
            sqlx::query_scalar("SELECT handoff_state FROM conversations WHERE id = ?")
                .bind(conversation_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
        if state.is_some_and(|state| state.as_deref() != Some("moved")) {
            return Err(StoreError::MoveRefused(MoveRefusal::AlreadyHere));
        }
        let now = now_millis();
        sqlx::query(
            "INSERT INTO handoffs (id, conversation_id, role, step, bundle_sha256, created_at, \
             updated_at) VALUES (?, ?, 'destination', 'receiving', ?, ?, ?)",
        )
        .bind(handoff_id)
        .bind(conversation_id.to_string())
        .bind(sha256)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// The destination's commit: inserts `rows`, a moved chat, with the same IDs as the active chat
    /// `conversation_id` in `workspace`, replacing the marker of its earlier move away, if there
    /// is one, and records the move `handoff_id` as accepted, all at once.
    pub async fn accept_move(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        workspace: &Workspace,
        rows: &BackupRows,
    ) -> Result<(), StoreError> {
        let tables = moved_tables();
        let root = checked_root(rows, &tables)?;
        if root.get("id").and_then(Value::as_str) != Some(conversation_id.to_string().as_str()) {
            return Err(damaged("it holds another chat"));
        }
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM conversations WHERE id = ? AND handoff_state = 'moved'")
            .bind(conversation_id.to_string())
            .execute(&mut *transaction)
            .await?;
        insert_root(&mut transaction, conversation_id, root, workspace).await?;
        insert_tables(&mut transaction, &tables[1..], rows, &HashMap::new()).await?;
        seen_through(&mut transaction, conversation_id, rows).await?;
        let accepted = sqlx::query(
            "UPDATE handoffs SET step = 'accepted', updated_at = ? \
             WHERE id = ? AND role = 'destination' AND step = 'receiving'",
        )
        .bind(now_millis())
        .bind(handoff_id)
        .execute(&mut *transaction)
        .await?;
        if accepted.rows_affected() != 1 {
            return Err(invalid_move(format!("{handoff_id} isn't receiving")));
        }
        transaction.commit().await?;
        self.notify_conversation_change(conversation_id);
        Ok(())
    }

    /// Moves `handoff_id` here from step `from` to `to`; on the source also the chat's state:
    /// finished marks it moved, aborted makes it writable again. Returns whether it was at `from`.
    pub async fn step_handoff(
        &self,
        handoff_id: &str,
        from: HandoffStep,
        to: HandoffStep,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let stepped =
            sqlx::query("UPDATE handoffs SET step = ?, updated_at = ? WHERE id = ? AND step = ?")
                .bind(to.label())
                .bind(now_millis())
                .bind(handoff_id)
                .bind(from.label())
                .execute(&mut *transaction)
                .await?;
        if stepped.rows_affected() == 0 {
            return Ok(false);
        }
        let state = match (from, to) {
            (HandoffStep::Exported, HandoffStep::Finished) => Some("moved"),
            (HandoffStep::Exported, HandoffStep::Aborted) => None,
            _ => {
                transaction.commit().await?;
                return Ok(true);
            }
        };
        let conversation_id: String =
            sqlx::query_scalar("SELECT conversation_id FROM handoffs WHERE id = ?")
                .bind(handoff_id)
                .fetch_one(&mut *transaction)
                .await?;
        sqlx::query(
            "UPDATE conversations SET handoff_state = ?1, \
             handoff_to = CASE WHEN ?1 IS NULL THEN NULL ELSE handoff_to END, updated_at = ?2 \
             WHERE id = ?3 AND handoff_state = 'moving'",
        )
        .bind(state)
        .bind(now_millis())
        .bind(&conversation_id)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        self.notify_conversation_change(parse_uuid("conversation", &conversation_id)?.into());
        Ok(true)
    }

    /// Records that the Mac drives the move `handoff_id` of `conversation_id` `to` the other
    /// instance, a task on a repo landing in the clone `repo_folder`.
    pub async fn start_drive(
        &self,
        handoff_id: &str,
        conversation_id: ConversationId,
        to: Place,
        repo_folder: Option<&Path>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO handoff_drives (id, conversation_id, direction, created_at, repo_folder) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(handoff_id)
        .bind(conversation_id.to_string())
        .bind(match to {
            Place::Cloud => "to_cloud",
            Place::Mac => "to_mac",
        })
        .bind(now_millis())
        .bind(repo_folder.map(|folder| folder.to_string_lossy().into_owned()))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The moves the Mac drives that haven't ended, oldest first.
    pub async fn drives(&self) -> Result<Vec<HandoffDrive>, StoreError> {
        let rows: Vec<(String, String, String, bool, Option<String>)> = sqlx::query_as(
            "SELECT id, conversation_id, direction, cancelled, repo_folder FROM handoff_drives \
             ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(id, conversation_id, direction, cancelled, repo_folder)| {
                Ok(HandoffDrive {
                    id,
                    conversation_id: parse_uuid("conversation", &conversation_id)?.into(),
                    to: match direction.as_str() {
                        "to_cloud" => Place::Cloud,
                        _ => Place::Mac,
                    },
                    cancelled,
                    repo_folder: repo_folder.map(PathBuf::from),
                })
            })
            .collect()
    }

    /// The project folders of this instance's chats, the most recently used first: where a task on
    /// a repo moving here looks for its clone.
    pub async fn project_roots(&self) -> Result<Vec<PathBuf>, StoreError> {
        let roots: Vec<String> = sqlx::query_scalar(
            "SELECT project_root FROM workspaces WHERE project_root IS NOT NULL \
             GROUP BY project_root ORDER BY MAX(updated_at) DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(roots.into_iter().map(PathBuf::from).collect())
    }

    /// Marks the Mac's moves of `conversation_id` as called off.
    pub async fn cancel_drives(&self, conversation_id: ConversationId) -> Result<(), StoreError> {
        sqlx::query("UPDATE handoff_drives SET cancelled = 1 WHERE conversation_id = ?")
            .bind(conversation_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Marks the Mac's move `handoff_id` as called off.
    pub async fn cancel_drive(&self, handoff_id: &str) -> Result<(), StoreError> {
        sqlx::query("UPDATE handoff_drives SET cancelled = 1 WHERE id = ?")
            .bind(handoff_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Whether the Mac's move `handoff_id` was called off.
    pub async fn drive_cancelled(&self, handoff_id: &str) -> Result<bool, StoreError> {
        let cancelled: Option<bool> =
            sqlx::query_scalar("SELECT cancelled FROM handoff_drives WHERE id = ?")
                .bind(handoff_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(cancelled.unwrap_or(false))
    }

    pub async fn end_drive(&self, handoff_id: &str) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM handoff_drives WHERE id = ?")
            .bind(handoff_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(conversation_id: ConversationId, folder: &str) -> Workspace {
        Workspace {
            id: WorkspaceId::new(),
            conversation_id,
            project_root: None,
            execution_path: PathBuf::from(folder),
            owned_worktree: false,
            worktree_base_commit: None,
            remote: None,
        }
    }

    /// A chat that finished one turn of `provider` on an invented session.
    async fn finished_chat(store: &Store, provider: ProviderId) -> (ConversationId, RunId) {
        let conversation_id = ConversationId::new();
        let settings = ConversationSettings {
            objective: String::new(),
            constraints: Vec::new(),
            routing_profile: RoutingProfile::Balanced,
        };
        store
            .create_configured_conversation(
                conversation_id,
                "Invented chat".to_owned(),
                &workspace(conversation_id, "/invented/source"),
                &settings,
            )
            .await
            .unwrap();
        let (run, root) = store.create_run(conversation_id, provider).await.unwrap();
        store
            .bind_native_session(run.id, "invented-session")
            .await
            .unwrap();
        for record in [
            ProviderEventRecord::started(),
            ProviderEventRecord::message("INVENTED-ANSWER"),
            ProviderEventRecord::completed(),
        ] {
            store
                .append_run_event(run.id, root.id, record)
                .await
                .unwrap();
        }
        (conversation_id, run.id)
    }

    async fn ids(store: &Store, table: &str, conversation_id: ConversationId) -> Vec<String> {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT id FROM {table} WHERE conversation_id = ? ORDER BY id"
        )))
        .bind(conversation_id.to_string())
        .fetch_all(&store.pool)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_moved_chat_keeps_its_ids_and_its_session_and_moves_back_over_its_marker() {
        let (mac, cloud) = (
            Store::open_in_memory().await.unwrap(),
            Store::open_in_memory().await.unwrap(),
        );
        let (conversation_id, run_id) = finished_chat(&mac, ProviderId::Claude).await;
        let handoff = Uuid::new_v4().to_string();
        let source = mac
            .begin_move(&handoff, conversation_id, Place::Cloud)
            .await
            .unwrap();
        assert_eq!(source.provider, Some(ProviderId::Claude));
        assert_eq!(
            source.native_session_id.as_deref(),
            Some("invented-session")
        );
        assert_eq!(
            mac.conversation_move(conversation_id).await.unwrap(),
            Some(ConversationMove {
                moved: false,
                to: Place::Cloud
            })
        );
        let rows = mac
            .export_move(conversation_id, source.provider)
            .await
            .unwrap();

        cloud
            .receive_move(&handoff, conversation_id, "invented-sha")
            .await
            .unwrap();
        cloud
            .accept_move(
                &handoff,
                conversation_id,
                &workspace(conversation_id, "/invented/destination"),
                &rows,
            )
            .await
            .unwrap();
        for table in ["provider_runs", "provider_sessions", "messages", "events"] {
            assert_eq!(
                ids(&cloud, table, conversation_id).await,
                ids(&mac, table, conversation_id).await,
                "{table}"
            );
        }
        assert_eq!(
            cloud.load_run(run_id).await.unwrap().conversation_id,
            conversation_id
        );
        let session = cloud
            .load_provider_session(conversation_id, ProviderId::Claude)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(session.native_id, "invented-session");
        assert_eq!(
            cloud.conversation_move(conversation_id).await.unwrap(),
            None
        );
        let accepted = cloud.handoff(&handoff).await.unwrap().unwrap();
        assert_eq!(
            (accepted.role, accepted.step),
            (HandoffRole::Destination, HandoffStep::Accepted)
        );
        // A second accept finds nothing receiving.
        assert!(
            cloud
                .accept_move(
                    &handoff,
                    conversation_id,
                    &workspace(conversation_id, "/invented/again"),
                    &rows
                )
                .await
                .is_err()
        );

        assert!(
            mac.step_handoff(&handoff, HandoffStep::Exported, HandoffStep::Finished)
                .await
                .unwrap()
        );
        assert_eq!(
            mac.conversation_move(conversation_id).await.unwrap(),
            Some(ConversationMove {
                moved: true,
                to: Place::Cloud
            })
        );

        // Back to the Mac, over the marker the move away left.
        let back = Uuid::new_v4().to_string();
        cloud
            .begin_move(&back, conversation_id, Place::Mac)
            .await
            .unwrap();
        let rows = cloud
            .export_move(conversation_id, Some(ProviderId::Claude))
            .await
            .unwrap();
        mac.receive_move(&back, conversation_id, "invented-sha-2")
            .await
            .unwrap();
        let marker = mac.load_workspace(conversation_id).await.unwrap();
        mac.accept_move(&back, conversation_id, &marker, &rows)
            .await
            .unwrap();
        assert_eq!(mac.conversation_move(conversation_id).await.unwrap(), None);
        assert_eq!(
            ids(&mac, "provider_runs", conversation_id).await,
            [run_id.to_string()]
        );
    }

    /// The messages of `conversation_id` its Claude session hasn't seen, by their text.
    async fn unseen(store: &Store, conversation_id: ConversationId) -> Vec<String> {
        let through = (store.provider_context_boundary(conversation_id, ProviderId::Claude))
            .await
            .unwrap();
        let after = store.load_messages_after(conversation_id, through, 1_000);
        (after.await.unwrap().into_iter())
            .map(|message| message.content)
            .collect()
    }

    #[tokio::test]
    async fn a_moved_session_has_seen_the_messages_it_had_seen_by_their_sequences_there() {
        let (mac, cloud) = (
            Store::open_in_memory().await.unwrap(),
            Store::open_in_memory().await.unwrap(),
        );
        // The cloud's own chats took its first sequences, so the moved messages get later ones.
        for _ in 0..3 {
            finished_chat(&cloud, ProviderId::Claude).await;
        }
        let (conversation_id, _) = finished_chat(&mac, ProviderId::Claude).await;
        let (run, root) = (mac.create_run(conversation_id, ProviderId::Claude))
            .await
            .unwrap();
        mac.bind_native_session(run.id, "invented-session")
            .await
            .unwrap();
        for record in [
            ProviderEventRecord::started(),
            ProviderEventRecord::message("INVENTED-UNSEEN"),
            ProviderEventRecord::completed(),
        ] {
            mac.append_run_event(run.id, root.id, record).await.unwrap();
        }
        // The session saw the first answer alone.
        sqlx::query(
            "UPDATE provider_sessions SET context_through_sequence = \
             (SELECT min(sequence) FROM messages WHERE conversation_id = ?1) \
             WHERE conversation_id = ?1",
        )
        .bind(conversation_id.to_string())
        .execute(&mac.pool)
        .await
        .unwrap();
        assert_eq!(unseen(&mac, conversation_id).await, ["INVENTED-UNSEEN"]);

        let handoff = Uuid::new_v4().to_string();
        mac.begin_move(&handoff, conversation_id, Place::Cloud)
            .await
            .unwrap();
        let rows = mac
            .export_move(conversation_id, Some(ProviderId::Claude))
            .await
            .unwrap();
        cloud
            .receive_move(&handoff, conversation_id, "invented-sha")
            .await
            .unwrap();
        let destination = workspace(conversation_id, "/invented/destination");
        (cloud.accept_move(&handoff, conversation_id, &destination, &rows))
            .await
            .unwrap();
        assert_eq!(unseen(&cloud, conversation_id).await, ["INVENTED-UNSEEN"]);
    }

    #[tokio::test]
    async fn a_chat_with_a_turn_running_or_on_devin_is_refused_and_a_moving_one_takes_no_turn() {
        let store = Store::open_in_memory().await.unwrap();
        let (conversation_id, _) = finished_chat(&store, ProviderId::Claude).await;
        store
            .create_run(conversation_id, ProviderId::Devin)
            .await
            .unwrap();
        let refusal = |error| match error {
            StoreError::MoveRefused(refusal) => refusal,
            other => panic!("{other:?}"),
        };
        let handoff = Uuid::new_v4().to_string();
        let error = store
            .begin_move(&handoff, conversation_id, Place::Cloud)
            .await
            .unwrap_err();
        assert_eq!(refusal(error), MoveRefusal::TurnRunning);
        assert_eq!(store.handoff(&handoff).await.unwrap(), None);

        let (devin, _) = finished_chat(&store, ProviderId::Devin).await;
        let error = store
            .begin_move(&handoff, devin, Place::Cloud)
            .await
            .unwrap_err();
        assert_eq!(refusal(error), MoveRefusal::Devin);
        let (third, _) = finished_chat(&store, ProviderId::Claude).await;
        store
            .begin_move(&handoff, third, Place::Cloud)
            .await
            .unwrap();
        let error = store
            .begin_move(&Uuid::new_v4().to_string(), third, Place::Cloud)
            .await
            .unwrap_err();
        assert_eq!(refusal(error), MoveRefusal::Moving(Place::Cloud));
        assert!(
            store
                .receive_move(&Uuid::new_v4().to_string(), third, "invented-sha")
                .await
                .is_err()
        );
        assert!(
            store
                .step_handoff(&handoff, HandoffStep::Exported, HandoffStep::Aborted)
                .await
                .unwrap()
        );
        assert_eq!(store.conversation_move(third).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_task_on_a_repo_moves_with_its_repo_once_it_has_a_session_to_carry() {
        let store = Store::open_in_memory().await.unwrap();
        let (started, _) = finished_chat(&store, ProviderId::Claude).await;
        let unstarted = ConversationId::new();
        let settings = ConversationSettings {
            objective: String::new(),
            constraints: Vec::new(),
            routing_profile: RoutingProfile::Balanced,
        };
        let scratch = workspace(unstarted, "/invented/scratch");
        store
            .create_configured_conversation(
                unstarted,
                "Invented task".to_owned(),
                &scratch,
                &settings,
            )
            .await
            .unwrap();
        for id in [started, unstarted] {
            sqlx::query("UPDATE workspaces SET remote_repository = 'example-org/example' WHERE conversation_id = ?")
                .bind(id.to_string())
                .execute(&store.pool)
                .await
                .unwrap();
        }
        let error = store
            .begin_move(&Uuid::new_v4().to_string(), unstarted, Place::Mac)
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreError::MoveRefused(MoveRefusal::NotStarted)),
            "{error:?}"
        );
        assert_eq!(store.conversation_move(unstarted).await.unwrap(), None);
        let source = store
            .begin_move(&Uuid::new_v4().to_string(), started, Place::Mac)
            .await
            .unwrap();
        assert_eq!(
            source.native_session_id.as_deref(),
            Some("invented-session")
        );
        assert_eq!(
            source
                .workspace
                .remote
                .map(|remote| remote.repository)
                .as_deref(),
            Some("example-org/example")
        );
    }
}
