use super::*;

/// A Slack thread in Matt's DM with the bot, and the task it follows.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlackThread {
    /// The thread's first message, Matt's, which started the task.
    pub thread_ts: String,
    pub conversation_id: ConversationId,
    /// The bot's first reply, which it edits as the task's status; None until it's posted.
    pub status_ts: Option<String>,
}

#[derive(FromRow)]
struct SlackThreadRow {
    thread_ts: String,
    conversation_id: String,
    status_ts: Option<String>,
}

impl SlackThreadRow {
    fn into_thread(self) -> Result<SlackThread, StoreError> {
        Ok(SlackThread {
            conversation_id: parse_uuid("conversation", &self.conversation_id)?.into(),
            thread_ts: self.thread_ts,
            status_ts: self.status_ts,
        })
    }
}

impl Store {
    /// Records that the thread `thread_ts` follows `conversation_id`; a thread already recorded
    /// keeps its task.
    pub async fn save_slack_thread(
        &self,
        thread_ts: &str,
        conversation_id: ConversationId,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT OR IGNORE INTO slack_threads (thread_ts, conversation_id) VALUES (?, ?)",
        )
        .bind(thread_ts)
        .bind(conversation_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_slack_status_ts(
        &self,
        thread_ts: &str,
        status_ts: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE slack_threads SET status_ts = ? WHERE thread_ts = ?")
            .bind(status_ts)
            .bind(thread_ts)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn slack_thread(&self, thread_ts: &str) -> Result<Option<SlackThread>, StoreError> {
        sqlx::query_as::<_, SlackThreadRow>("SELECT * FROM slack_threads WHERE thread_ts = ?")
            .bind(thread_ts)
            .fetch_optional(&self.pool)
            .await?
            .map(SlackThreadRow::into_thread)
            .transpose()
    }

    pub async fn slack_thread_for(
        &self,
        conversation_id: ConversationId,
    ) -> Result<Option<SlackThread>, StoreError> {
        sqlx::query_as::<_, SlackThreadRow>("SELECT * FROM slack_threads WHERE conversation_id = ?")
            .bind(conversation_id.to_string())
            .fetch_optional(&self.pool)
            .await?
            .map(SlackThreadRow::into_thread)
            .transpose()
    }

    /// Every thread, oldest first.
    pub async fn slack_threads(&self) -> Result<Vec<SlackThread>, StoreError> {
        sqlx::query_as::<_, SlackThreadRow>("SELECT * FROM slack_threads ORDER BY rowid")
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(SlackThreadRow::into_thread)
            .collect()
    }

    /// The newest message of Matt's the bot has handled, or None before it handled any.
    pub async fn last_handled_slack_ts(&self) -> Result<Option<String>, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT ts FROM slack_last_handled WHERE id = 1")
                .fetch_optional(&self.pool)
                .await?,
        )
    }

    pub async fn set_last_handled_slack_ts(&self, ts: &str) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO slack_last_handled (id, ts) VALUES (1, ?) \
             ON CONFLICT (id) DO UPDATE SET ts = excluded.ts",
        )
        .bind(ts)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_thread_keeps_its_task_and_the_last_handled_ts_is_one_row() {
        let store = Store::open_in_memory().await.unwrap();
        let first = store
            .create_conversation(NewConversation::projectless("Invented task"))
            .await
            .unwrap();
        let second = store
            .create_conversation(NewConversation::projectless("Another invented task"))
            .await
            .unwrap();
        store
            .save_slack_thread("1700000000.000100", first.id)
            .await
            .unwrap();
        store
            .save_slack_thread("1700000000.000100", second.id)
            .await
            .unwrap();
        store
            .set_slack_status_ts("1700000000.000100", "1700000000.000200")
            .await
            .unwrap();
        let thread = SlackThread {
            thread_ts: "1700000000.000100".to_owned(),
            conversation_id: first.id,
            status_ts: Some("1700000000.000200".to_owned()),
        };
        assert_eq!(
            store.slack_thread("1700000000.000100").await.unwrap(),
            Some(thread.clone())
        );
        assert_eq!(
            store.slack_thread_for(first.id).await.unwrap(),
            Some(thread.clone())
        );
        assert_eq!(store.slack_thread_for(second.id).await.unwrap(), None);
        assert_eq!(store.slack_threads().await.unwrap(), [thread]);

        assert_eq!(store.last_handled_slack_ts().await.unwrap(), None);
        for ts in ["1700000000.000100", "1700000000.000300"] {
            store.set_last_handled_slack_ts(ts).await.unwrap();
        }
        assert_eq!(
            store.last_handled_slack_ts().await.unwrap().as_deref(),
            Some("1700000000.000300")
        );
    }
}
