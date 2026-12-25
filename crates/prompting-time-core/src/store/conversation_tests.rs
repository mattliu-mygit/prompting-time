use super::*;
use crate::runtime::MAX_CONCURRENT_ROOT_RUNS;
use eevee_os::spawn::Spawn;

async fn logical_tree(
    store: &Store,
) -> (Conversation, ProviderRun, Vec<(ConversationId, AgentId)>) {
    let (conversation, run, root) = started_tree(store).await;
    observe(store, &run, &root, "root-native", &["first", "sibling"])
        .await
        .unwrap();
    observe(store, &run, &root, "first", &["grandchild"])
        .await
        .unwrap();
    let mut owners = vec![(conversation.id, root.id)];
    for native in ["first", "sibling", "grandchild"] {
        let (id, agent): (String, String) = sqlx::query_as(
            "SELECT conversations.id, agent_nodes.id FROM conversations JOIN agent_nodes \
             ON agent_nodes.id = conversations.observed_agent_id WHERE agent_nodes.run_id = ? \
             AND agent_nodes.provider_native_id = ?",
        )
        .bind(run.id.to_string())
        .bind(native)
        .fetch_one(&store.pool)
        .await
        .unwrap();
        let agent = AgentId::from(parse_uuid("agent", &agent).unwrap());
        store
            .append_run_event(run.id, agent, ProviderEventRecord::started())
            .await
            .unwrap();
        owners.push((parse_uuid("conversation", &id).unwrap().into(), agent));
    }
    (conversation, run, owners)
}

#[tokio::test]
async fn unified_conversation_display_scopes_before_paging_and_preserves_raw_ownership() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, owners) = logical_tree(&store).await;
    let mut changes = store.subscribe_changes();
    for (id, agent) in &owners {
        for index in 0..5 {
            store
                .append_run_event(
                    run.id,
                    *agent,
                    ProviderEventRecord::message(format!("{id} message {index}")),
                )
                .await
                .unwrap();
            store
                .append_run_event(
                    run.id,
                    *agent,
                    ProviderEventRecord::unrecognized(format!("{id} telemetry {index}")),
                )
                .await
                .unwrap();
        }
    }
    for index in 0..90 {
        store
            .append_run_event(
                run.id,
                owners[0].1,
                ProviderEventRecord::message(format!("new root message {index}")),
            )
            .await
            .unwrap();
    }
    let mut change_count = 0;
    while let Ok(change) = changes.try_recv() {
        assert_eq!(
            change,
            StoreChange {
                conversation_id: conversation.id,
                run_id: Some(run.id)
            }
        );
        change_count += 1;
    }
    assert_eq!(
        change_count, 130,
        "one execution-owner invalidation per recorded event"
    );
    let temp = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    for (id, agent) in &owners {
        let expected: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM events WHERE agent_id = ? AND kind <> 'diagnostic' ORDER BY sequence",
        )
        .bind(agent.to_string())
        .fetch_all(&store.pool)
        .await
        .unwrap();
        let mut cursor = None;
        let mut events = Vec::new();
        loop {
            let page = app
                .load_timeline_snapshot(*id, cursor, 3)
                .await
                .unwrap()
                .events;
            assert!(
                page.items
                    .iter()
                    .all(|row| row.event.conversation_id == *id)
            );
            events.splice(
                0..0,
                page.items.into_iter().map(|row| row.event.id.to_string()),
            );
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(events, expected, "selected {id}");
        let diagnostics = app.load_diagnostics(*id, None, 80).await.unwrap();
        assert_eq!(diagnostics.items.len(), 5);
        assert!(
            diagnostics
                .items
                .iter()
                .all(|row| row.event.agent_id == *agent && row.event.conversation_id == *id)
        );
    }
    let child_id = owners[1].0;
    let expected: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM events WHERE agent_id = ? AND kind <> 'diagnostic' ORDER BY sequence",
    )
    .bind(owners[1].1.to_string())
    .fetch_all(&store.pool)
    .await
    .unwrap();
    let child_page = app
        .load_timeline_snapshot(child_id, None, 80)
        .await
        .unwrap();
    assert_eq!(
        child_page
            .events
            .items
            .iter()
            .map(|row| row.event.id.to_string())
            .collect::<Vec<_>>(),
        expected
    );
    let persisted_owners: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT conversation_id FROM events")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(persisted_owners, vec![conversation.id.to_string()]);
}

#[tokio::test]
async fn unified_conversation_approval_pages_keep_exact_execution_identity() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, owners) = logical_tree(&store).await;
    for (_, agent) in &owners {
        for index in 0..7 {
            for (status, resolution) in
                [("pending", None), ("denied", Some("{\"kind\":\"denied\"}"))]
            {
                sqlx::query("INSERT INTO approvals (id, conversation_id, run_id, agent_id, provider, \
                    provider_request_id, operation, scope, status, resolution_json, created_at, updated_at) \
                    VALUES (?, ?, ?, ?, 'codex', ?, 'review', 'turn', ?, ?, ?, ?)")
                    .bind(ApprovalId::new().to_string()).bind(conversation.id.to_string())
                    .bind(run.id.to_string()).bind(agent.to_string()).bind(format!("{agent}-{index}-{status}"))
                    .bind(status).bind(resolution).bind(index).bind(index)
                    .execute(&store.pool).await.unwrap();
            }
        }
    }
    for (id, agent) in owners {
        for pending in [true, false] {
            let mut cursor = None;
            let mut count = 0;
            loop {
                let page = store.load_approvals(id, cursor, pending, 3).await.unwrap();
                assert!(
                    page.items
                        .iter()
                        .all(|approval| approval.agent_id == agent && approval.run_id == run.id)
                );
                count += page.items.len();
                cursor = page.next_cursor;
                if cursor.is_none() {
                    break;
                }
            }
            assert_eq!(count, 7);
        }
    }
}

#[tokio::test]
async fn unified_conversation_overviews_use_bound_child_status_after_later_parent_run() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, owners) = logical_tree(&store).await;
    sqlx::query("UPDATE agent_nodes SET summary = ? WHERE id = ?")
        .bind("child result ".repeat(500))
        .bind(owners[1].1.to_string())
        .execute(&store.pool)
        .await
        .unwrap();
    store
        .fail_run_if_active(
            run.id,
            owners[0].1,
            ProviderErrorCategory::Protocol,
            MutationState::NoneObserved,
            DispatchCertainty::MayHaveDispatched,
        )
        .await
        .unwrap();
    let (next_run, _) = started_run(&store, conversation.id).await;
    let temp = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    let root = app
        .load_conversation_overview(conversation.id)
        .await
        .unwrap();
    assert!(root.has_children && root.capabilities.can_send && root.capabilities.can_archive);
    assert_eq!(root.run.unwrap().id, next_run.id);
    let root_history = app
        .load_timeline_snapshot(conversation.id, None, 80)
        .await
        .unwrap();
    assert!(
        root_history
            .events
            .items
            .iter()
            .any(|row| row.event.run_id == run.id)
    );
    assert!(
        root_history
            .events
            .items
            .iter()
            .any(|row| row.event.run_id == next_run.id)
    );
    let child = app.load_conversation_overview(owners[1].0).await.unwrap();
    assert_eq!(child.run.unwrap().id, run.id);
    assert_eq!(child.run.unwrap().status, RunStatus::Failed);
    assert!(child.has_children);
    assert_eq!(
        child.summary.unwrap().len(),
        MAX_AGENT_SUMMARY_PREVIEW_BYTES
    );
    assert!(
        !child.capabilities.can_send
            && !child.capabilities.can_interrupt
            && !child.capabilities.can_archive
            && !child.capabilities.can_route
    );
    assert_eq!(
        child.capabilities.unavailable_reason.as_deref(),
        Some(
            "This provider exposes recorded child activity, not an independently controllable chat."
        )
    );
    let siblings = app
        .list_child_conversation_overviews(conversation.id, None, 1)
        .await
        .unwrap();
    let next = app
        .list_child_conversation_overviews(conversation.id, siblings.next_cursor, 1)
        .await
        .unwrap();
    assert_eq!(siblings.items.len() + next.items.len(), 2);
    assert!(
        siblings
            .items
            .iter()
            .chain(next.items.iter())
            .all(|item| item.conversation.parent_id == Some(conversation.id))
    );
    let path = app.load_conversation_path(owners[3].0).await.unwrap();
    assert_eq!(
        path.items
            .iter()
            .map(|item| item.conversation.id)
            .collect::<Vec<_>>(),
        vec![conversation.id, owners[1].0, owners[3].0]
    );
    assert_eq!(path.owner_conversation_id, conversation.id);
    assert!(!path.truncated);
}

#[tokio::test]
async fn unified_conversation_rollup_includes_own_descendants_but_excludes_siblings() {
    let store = Store::open_in_memory().await.unwrap();
    let (_, run, owners) = logical_tree(&store).await;
    let temp = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    store
        .append_run_event(run.id, owners[3].1, ProviderEventRecord::waiting())
        .await
        .unwrap();
    let child = app.load_conversation_overview(owners[1].0).await.unwrap();
    assert_eq!(
        child.run.unwrap().status,
        RunStatus::Running,
        "own execution stays running"
    );
    assert_eq!(
        child.rollup_status,
        Some(crate::domain::RollupStatus::NeedsAttention)
    );
    assert_eq!(
        app.load_conversation_overview(owners[2].0)
            .await
            .unwrap()
            .rollup_status,
        Some(crate::domain::RollupStatus::Active)
    );
    store
        .append_run_event(run.id, owners[3].1, ProviderEventRecord::resumed())
        .await
        .unwrap();
    store
        .append_run_event(run.id, owners[2].1, ProviderEventRecord::waiting())
        .await
        .unwrap();
    assert_eq!(
        app.load_conversation_overview(owners[1].0)
            .await
            .unwrap()
            .rollup_status,
        Some(crate::domain::RollupStatus::Active),
        "a waiting sibling must not affect this branch"
    );
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN WITH RECURSIVE subtree(id, status) AS ( \
             SELECT id, status FROM agent_nodes WHERE id = ? \
             UNION ALL SELECT child.id, child.status FROM subtree CROSS JOIN agent_nodes AS child \
             WHERE child.parent_id = subtree.id AND child.run_id = ? \
         ) SELECT MAX(CASE status WHEN 'waiting' THEN 5 ELSE 1 END) FROM subtree",
    )
    .bind(owners[1].1.to_string())
    .bind(run.id.to_string())
    .fetch_all(&store.pool)
    .await
    .unwrap();
    assert!(
        plan.iter().any(|row| row
            .3
            .contains("SEARCH child USING INDEX idx_agents_run_parent")),
        "{plan:?}"
    );
    assert!(
        !plan.iter().any(|row| row.3.contains("SCAN child")),
        "{plan:?}"
    );
}

#[tokio::test]
async fn unified_conversation_path_is_contiguous_bounded_and_rejects_archived_ancestry() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    let mut native = "root-native".to_owned();
    for depth in 0..70 {
        let child = format!("native-{depth}");
        observe(&store, &run, &root, &native, &[&child])
            .await
            .unwrap();
        native = child;
    }
    let selected: String = sqlx::query_scalar(
        "SELECT conversations.id FROM conversations JOIN agent_nodes
        ON agent_nodes.id = conversations.observed_agent_id WHERE provider_native_id = ?",
    )
    .bind(native)
    .fetch_one(&store.pool)
    .await
    .unwrap();
    let selected = ConversationId::from(parse_uuid("conversation", &selected).unwrap());
    let temp = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    let path = app.load_conversation_path(selected).await.unwrap();
    assert_eq!(path.items.len(), 64);
    assert!(path.truncated);
    assert_eq!(path.owner_conversation_id, conversation.id);
    assert_eq!(path.items.last().unwrap().conversation.id, selected);
    assert!(path.items.first().unwrap().conversation.parent_id.is_some());
    for pair in path.items.windows(2) {
        assert_eq!(
            pair[1].conversation.parent_id,
            Some(pair[0].conversation.id)
        );
    }
    store
        .fail_run_if_active(
            run.id,
            root.id,
            ProviderErrorCategory::Protocol,
            MutationState::NoneObserved,
            DispatchCertainty::MayHaveDispatched,
        )
        .await
        .unwrap();
    app.archive(conversation.id).await.unwrap();
    assert!(matches!(app.load_conversation_path(selected).await,
        Err(crate::app::AppError::Store(StoreError::ConversationArchived(id))) if id == conversation.id));
}

async fn started_tree(store: &Store) -> (Conversation, ProviderRun, AgentNode) {
    let conversation = store
        .create_conversation(NewConversation::projectless("owner"))
        .await
        .unwrap();
    let (run, root) = started_run(store, conversation.id).await;
    (conversation, run, root)
}

async fn started_run(store: &Store, id: ConversationId) -> (ProviderRun, AgentNode) {
    let (run, root) = store.create_run(id, ProviderId::Codex).await.unwrap();
    store
        .bind_native_session(run.id, "root-native")
        .await
        .unwrap();
    store
        .append_run_event(run.id, root.id, ProviderEventRecord::started())
        .await
        .unwrap();
    (run, root)
}

async fn observe(
    store: &Store,
    run: &ProviderRun,
    root: &AgentNode,
    parent: &str,
    children: &[&str],
) -> Result<TimelineEvent, StoreError> {
    store
        .append_run_event(
            run.id,
            root.id,
            ProviderEventRecord::child_agent(
                Uuid::now_v7().to_string(),
                parent,
                children.iter().map(|id| (*id).to_owned()).collect(),
                vec![],
                "spawn",
                "completed",
            ),
        )
        .await
}

#[tokio::test]
async fn unified_conversation_materializes_one_child_per_execution_and_preserves_workspace() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    let workspace_id = Uuid::now_v7().to_string();
    let mut transaction = store.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, conversation_id, execution_path, owned_worktree, created_at, updated_at) VALUES (?, ?, '/invented/workspace', 0, 1, 1)")
        .bind(&workspace_id).bind(conversation.id.to_string())
        .execute(&mut *transaction).await.unwrap();
    sqlx::query("UPDATE conversations SET workspace_id = ? WHERE id = ?")
        .bind(&workspace_id)
        .bind(conversation.id.to_string())
        .execute(&mut *transaction)
        .await
        .unwrap();
    transaction.commit().await.unwrap();

    observe(&store, &run, &root, "root-native", &["child"])
        .await
        .unwrap();
    observe(&store, &run, &root, "child", &["grandchild"])
        .await
        .unwrap();
    observe(&store, &run, &root, "root-native", &["child"])
        .await
        .unwrap();
    store
        .append_run_event(
            run.id,
            root.id,
            ProviderEventRecord::sub_agent(
                "child-start",
                "child",
                "/child",
                NativeSubAgentActivityKind::Started,
            ),
        )
        .await
        .unwrap();

    let children = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap();
    assert_eq!(children.items.len(), 1);
    let child = &children.items[0];
    assert_eq!(child.parent_id, Some(conversation.id));
    assert_ne!(child.id, conversation.id);
    assert_eq!(child.workspace_id, None);
    let grandchildren = store
        .list_child_conversations(child.id, None, 20)
        .await
        .unwrap();
    assert_eq!(grandchildren.items.len(), 1);
    assert_eq!(grandchildren.items[0].parent_id, Some(child.id));
    assert_eq!(
        store.conversation_binding(conversation.id).await.unwrap(),
        ConversationBinding::Managed
    );
    let agent_id: String = sqlx::query_scalar(
        "SELECT id FROM agent_nodes WHERE run_id = ? AND provider_native_id = 'child'",
    )
    .bind(run.id.to_string())
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(
        store.conversation_binding(child.id).await.unwrap(),
        ConversationBinding::Observed {
            owner_conversation_id: conversation.id,
            run_id: run.id,
            agent_id: parse_uuid("agent", &agent_id).unwrap().into(),
        }
    );
    assert_eq!(
        store
            .list_active_conversations(None, 20)
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    let workspaces: Vec<(String, String)> =
        sqlx::query_as("SELECT id, conversation_id FROM workspaces")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(
        workspaces,
        vec![(workspace_id, conversation.id.to_string())]
    );
    for query in [
        "SELECT count(*) FROM provider_sessions WHERE conversation_id = ?",
        "SELECT count(*) FROM conversation_settings WHERE conversation_id = ?",
        "SELECT count(*) FROM provider_runs WHERE conversation_id = ?",
    ] {
        let count: i64 = sqlx::query_scalar(query)
            .bind(child.id.to_string())
            .fetch_one(&store.pool)
            .await
            .unwrap();
        assert_eq!(
            count, 0,
            "observed child must not acquire execution resources: {query}"
        );
    }
}

#[tokio::test]
async fn unified_conversation_observation_rollback_leaves_no_child() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    observe(&store, &run, &root, "root-native", &["a", "b"])
        .await
        .unwrap();
    assert!(matches!(
        observe(&store, &run, &root, "a", &["stray", "b"]).await,
        Err(StoreError::NativeAgentIdentityConflict)
    ));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM conversations")
        .fetch_one(&store.pool)
        .await
        .unwrap();
    assert_eq!(count, 3);
    let child = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap()
        .items
        .remove(0);
    assert!(
        store
            .list_child_conversations(child.id, None, 20)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_nodes WHERE provider_native_id = 'stray'")
            .fetch_one(&store.pool)
            .await
            .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn unified_conversation_children_survive_new_runs_and_archive_hides_subtree() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    observe(&store, &run, &root, "root-native", &["same-native"])
        .await
        .unwrap();
    observe(&store, &run, &root, "same-native", &["grandchild"])
        .await
        .unwrap();
    let old_child = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap()
        .items
        .remove(0);
    store
        .fail_run_if_active(
            run.id,
            root.id,
            ProviderErrorCategory::Protocol,
            MutationState::NoneObserved,
            DispatchCertainty::MayHaveDispatched,
        )
        .await
        .unwrap();
    let (next_run, next_root) = started_run(&store, conversation.id).await;
    observe(
        &store,
        &next_run,
        &next_root,
        "root-native",
        &["same-native"],
    )
    .await
    .unwrap();
    let children = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap();
    assert_eq!(children.items.len(), 2);
    assert!(children.items.iter().any(|item| item.id == old_child.id));
    assert!(
        matches!(store.conversation_binding(old_child.id).await.unwrap(),
        ConversationBinding::Observed { run_id, .. } if run_id == run.id)
    );
    store
        .fail_run_if_active(
            next_run.id,
            next_root.id,
            ProviderErrorCategory::Protocol,
            MutationState::NoneObserved,
            DispatchCertainty::MayHaveDispatched,
        )
        .await
        .unwrap();
    let before: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM agent_nodes ORDER BY id")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    store.archive_conversation(conversation.id).await.unwrap();
    assert!(
        store
            .list_active_conversations(None, 20)
            .await
            .unwrap()
            .items
            .is_empty()
    );
    for id in [conversation.id, old_child.id] {
        assert!(matches!(
            store.list_child_conversations(id, None, 20).await,
            Err(StoreError::ConversationArchived(_))
        ));
    }
    assert!(
        !store
            .load_conversation(old_child.id)
            .await
            .unwrap()
            .archived
    );
    let after: Vec<(String, String)> =
        sqlx::query_as("SELECT id, status FROM agent_nodes ORDER BY id")
            .fetch_all(&store.pool)
            .await
            .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn unified_conversation_child_pages_are_stable_and_scoped_to_visible_parent() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    observe(
        &store,
        &run,
        &root,
        "root-native",
        &["a", "b", "c", "d", "e"],
    )
    .await
    .unwrap();
    // All siblings deliberately share a timestamp; the ID tie-breaker must cover every row.
    sqlx::query("UPDATE conversations SET created_at = 1 WHERE parent_id = ?")
        .bind(conversation.id.to_string())
        .execute(&store.pool)
        .await
        .unwrap();
    let first = store
        .list_child_conversations(conversation.id, None, 2)
        .await
        .unwrap();
    let cursor = first.next_cursor.clone().unwrap();
    let sibling = first.items[0].id;
    assert!(matches!(
        store
            .list_child_conversations(sibling, Some(cursor), 2)
            .await,
        Err(StoreError::InvalidCursor)
    ));
    let mut ids: Vec<_> = first.items.iter().map(|item| item.id).collect();
    let mut cursor = first.next_cursor;
    while let Some(next) = cursor {
        let page = store
            .list_child_conversations(conversation.id, Some(next), 2)
            .await
            .unwrap();
        ids.extend(page.items.into_iter().map(|item| item.id));
        cursor = page.next_cursor;
    }
    assert_eq!(ids.len(), 5);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 5);
    assert!(
        ids.windows(2)
            .all(|pair| pair[0].to_string() > pair[1].to_string())
    );
    observe(&store, &run, &root, "root-native", &["newest"])
        .await
        .unwrap();
    let refreshed = store
        .list_child_conversations(conversation.id, None, 2)
        .await
        .unwrap();
    assert!(refreshed.items.iter().any(|item| !ids.contains(&item.id)));
    assert!(matches!(
        store
            .list_child_conversations(ConversationId::new(), None, 2)
            .await,
        Err(StoreError::NotFound { .. })
    ));
    assert!(matches!(
        store.conversation_binding(ConversationId::new()).await,
        Err(StoreError::NotFound { .. })
    ));
    assert!(matches!(
        store
            .list_child_conversations(conversation.id, None, 0)
            .await,
        Err(StoreError::InvalidPageLimit(0))
    ));
}

#[tokio::test]
async fn unified_conversation_reopen_reuses_observed_execution_binding() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("observed.sqlite");
    let store = Store::open(&path).await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    observe(&store, &run, &root, "root-native", &["child"])
        .await
        .unwrap();
    let children = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap()
        .items;
    store.close().await;
    let reopened = Store::open(&path).await.unwrap();
    observe(&reopened, &run, &root, "root-native", &["child"])
        .await
        .unwrap();
    assert_eq!(
        reopened
            .list_child_conversations(conversation.id, None, 20)
            .await
            .unwrap()
            .items,
        children
    );
}

#[tokio::test]
async fn unified_conversation_database_rejects_immutable_binding_and_invalid_parentage() {
    let store = Store::open_in_memory().await.unwrap();
    let (conversation, run, root) = started_tree(&store).await;
    observe(&store, &run, &root, "root-native", &["child"])
        .await
        .unwrap();
    let child = store
        .list_child_conversations(conversation.id, None, 20)
        .await
        .unwrap()
        .items
        .remove(0);
    let other = store
        .create_conversation(NewConversation::projectless("other owner"))
        .await
        .unwrap();
    let (other_run, _) = store
        .create_run(other.id, ProviderId::Claude)
        .await
        .unwrap();
    for (statement, value, id) in [
        (
            "UPDATE conversations SET parent_id = ? WHERE id = ?",
            child.id.to_string(),
            conversation.id.to_string(),
        ),
        (
            "UPDATE conversations SET parent_id = ? WHERE id = ?",
            other.id.to_string(),
            child.id.to_string(),
        ),
        (
            "UPDATE conversations SET observed_agent_id = ? WHERE id = ?",
            root.id.to_string(),
            child.id.to_string(),
        ),
        (
            "UPDATE agent_nodes SET parent_id = ? WHERE provider_native_id = ?",
            root.id.to_string(),
            "root-native".into(),
        ),
        (
            "UPDATE provider_runs SET conversation_id = ? WHERE id = ?",
            other.id.to_string(),
            run.id.to_string(),
        ),
        (
            "UPDATE provider_runs SET provider = ? WHERE id = ?",
            "claude".into(),
            run.id.to_string(),
        ),
        (
            "UPDATE agent_nodes SET provider = ? WHERE id = ?",
            "claude".into(),
            root.id.to_string(),
        ),
        (
            "UPDATE agent_nodes SET run_id = ? WHERE id = ?",
            other_run.id.to_string(),
            root.id.to_string(),
        ),
        (
            "INSERT INTO conversations (id, parent_id, title, status, created_at, updated_at) VALUES (?, ?, 'invalid', 'active', 1, 1)",
            ConversationId::new().to_string(),
            ConversationId::new().to_string(),
        ),
    ] {
        let mut transaction = store.pool.begin().await.unwrap();
        assert!(
            sqlx::query(statement)
                .bind(value)
                .bind(id)
                .execute(&mut *transaction)
                .await
                .is_err(),
            "accepted {statement}"
        );
        transaction.rollback().await.unwrap();
    }
    assert_eq!(
        store.load_conversation(child.id).await.unwrap().parent_id,
        Some(conversation.id)
    );
}

#[tokio::test]
async fn unified_conversation_exact_owner_reads_have_bounded_indexes() {
    let store = Store::open_in_memory().await.unwrap();
    for (query, index) in [
        (
            "EXPLAIN QUERY PLAN SELECT id FROM events WHERE agent_id = 'fixture' AND sequence < 100 ORDER BY sequence DESC LIMIT 21",
            "idx_events_agent_sequence",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT id FROM approvals WHERE agent_id = 'fixture' AND status = 'pending' ORDER BY created_at DESC, id DESC LIMIT 21",
            "idx_approvals_agent_status_created",
        ),
        (
            "EXPLAIN QUERY PLAN SELECT id FROM conversations WHERE parent_id = 'fixture' AND status = 'active' AND (created_at, id) < (100, 'fixture') ORDER BY created_at DESC, id DESC LIMIT 21",
            "idx_conversations_children",
        ),
    ] {
        let plan: Vec<(i64, i64, i64, String)> =
            sqlx::query_as(query).fetch_all(&store.pool).await.unwrap();
        assert!(
            plan.iter().any(|row| row.3.contains(index)),
            "missing {index}: {plan:?}"
        );
        assert!(
            !plan.iter().any(|row| row.3.contains("TEMP B-TREE")),
            "unbounded sorting: {plan:?}"
        );
    }
}

#[tokio::test]
async fn overview_names_the_newest_pending_request_in_its_own_branch() {
    let store = Store::open_in_memory().await.unwrap();
    let (_, run, owners) = logical_tree(&store).await;
    let temp = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    let request = |agent: AgentId, request_id: &'static str| {
        let store = store.clone();
        async move {
            store
                .append_run_event(
                    run.id,
                    agent,
                    ProviderEventRecord::approval_requested(
                        ProviderId::Codex,
                        request_id,
                        "command execution",
                        "workspace",
                    ),
                )
                .await
                .unwrap();
            let id: String =
                sqlx::query_scalar("SELECT id FROM approvals WHERE provider_request_id = ?")
                    .bind(request_id)
                    .fetch_one(&store.pool)
                    .await
                    .unwrap();
            ApprovalId::from(parse_uuid("approval", &id).unwrap())
        }
    };
    let newest = |id: ConversationId| {
        let app = &app;
        async move {
            app.load_conversation_overview(id)
                .await
                .unwrap()
                .newest_pending_approval_id
        }
    };
    let (root, first, sibling, grandchild) = (owners[0].0, owners[1].0, owners[2].0, owners[3].0);
    assert_eq!(newest(root).await, None);

    let older = request(owners[3].1, "grandchild-request").await;
    assert_eq!(newest(root).await, Some(older));
    assert_eq!(newest(first).await, Some(older));
    assert_eq!(newest(grandchild).await, Some(older));
    assert_eq!(
        newest(sibling).await,
        None,
        "a sibling's branch has no request"
    );

    // The later request is the newest even when the clock gives it an earlier time.
    let newer = request(owners[2].1, "sibling-request").await;
    sqlx::query("UPDATE approvals SET created_at = created_at - 60000 WHERE id = ?")
        .bind(newer.to_string())
        .execute(&store.pool)
        .await
        .unwrap();
    assert_eq!(newest(root).await, Some(newer));
    assert_eq!(newest(first).await, Some(older));
    assert_eq!(newest(sibling).await, Some(newer));

    store
        .record_response_intent(
            run.id,
            owners[2].1,
            "sibling-request",
            ApprovalResolution::Approved,
        )
        .await
        .unwrap();
    store
        .acknowledge_response_intent(run.id, owners[2].1, "sibling-request")
        .await
        .unwrap();
    assert_eq!(newest(root).await, Some(older));
    assert_eq!(newest(sibling).await, None);
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output_locked()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap()
}

/// A Git repository with one commit in `temp`, and an app that keeps archived worktrees 30 days.
async fn repository_and_app(temp: &Path) -> (PathBuf, Store, crate::app::PromptingTime) {
    let repository = temp.join("repository");
    std::fs::create_dir(&repository).unwrap();
    git(&repository, &["init", "--initial-branch=main"]);
    git(&repository, &["config", "user.name", "Prompting Time Test"]);
    git(
        &repository,
        &["config", "user.email", "prompting-time@example.test"],
    );
    std::fs::write(repository.join("tracked.txt"), "initial\n").unwrap();
    git(&repository, &["add", "tracked.txt"]);
    git(&repository, &["commit", "-m", "initial"]);
    let store = Store::open_in_memory().await.unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(temp.join("app-data")),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap()
    .with_archived_worktree_ttl(Duration::from_secs(30 * 86_400));
    (repository, store, app)
}

/// Moves every archived chat's archive time 31 days back, past the 30-day TTL.
async fn age_archived_chats(store: &Store) {
    sqlx::query("UPDATE conversations SET archived_at = archived_at - ? WHERE status = 'archived'")
        .bind(31 * 86_400_000_i64)
        .execute(&store.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn archived_worktrees_stay_for_their_ttl_then_go_unless_changed_or_in_use() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let create = |title: &str, workspace: ConversationWorkspace| {
        let app = &app;
        let mut request = ConversationRequest::projectless(title);
        request.workspace = workspace;
        async move { app.create_conversation(request).await.unwrap().id }
    };
    let mut chats = Vec::new();
    for title in ["clean", "changed", "shared", "active"] {
        let id = create(title, ConversationWorkspace::Isolated(repository.clone())).await;
        chats.push((id, store.load_workspace(id).await.unwrap()));
    }
    let [clean, changed, shared, active] = chats.as_slice() else {
        unreachable!()
    };
    std::fs::write(changed.1.execution_path.join("notes.txt"), "keep me\n").unwrap();
    create(
        "works in the shared worktree",
        ConversationWorkspace::Direct(shared.1.execution_path.clone()),
    )
    .await;
    for (id, _) in [clean, changed, shared] {
        app.archive(*id).await.unwrap();
    }
    let kept_reason = |workspace: &Workspace| {
        let store = store.clone();
        let id = workspace.id.to_string();
        async move {
            sqlx::query_as::<_, (Option<i64>, Option<String>)>(
                "SELECT worktree_removed_at, worktree_kept_reason FROM workspaces WHERE id = ?",
            )
            .bind(id)
            .fetch_one(&store.pool)
            .await
            .unwrap()
        }
    };

    assert_eq!(
        app.remove_expired_worktrees().await.unwrap(),
        0,
        "before the TTL"
    );
    assert!(
        chats
            .iter()
            .all(|(_, workspace)| workspace.execution_path.exists())
    );
    assert_eq!(kept_reason(&clean.1).await, (None, None));

    age_archived_chats(&store).await;
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 1);

    assert!(!clean.1.execution_path.exists());
    let (removed_at, reason) = kept_reason(&clean.1).await;
    assert!(removed_at.is_some() && reason.is_none());
    let references = git(
        &repository,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/prompting-time",
            "refs/prompting-time",
        ],
    );
    assert!(!references.contains(&clean.0.to_string()), "{references}");
    assert!(references.contains(&changed.0.to_string()), "{references}");

    assert_eq!(
        std::fs::read_to_string(changed.1.execution_path.join("notes.txt")).unwrap(),
        "keep me\n"
    );
    let (removed_at, reason) = kept_reason(&changed.1).await;
    assert!(removed_at.is_none());
    assert_eq!(reason.as_deref(), Some("untracked files"));
    // The Archived list says why, so a stray file doesn't keep a worktree out of sight.
    let archived = app.list_archived_conversations(None, 10).await.unwrap();
    let listed = archived.items.iter().find(|c| c.id == changed.0).unwrap();
    assert_eq!(
        listed.worktree_kept_reason.as_deref(),
        Some("untracked files")
    );

    assert!(shared.1.execution_path.exists());
    assert_eq!(
        kept_reason(&shared.1).await.1.as_deref(),
        Some("a chat that is not archived works in it")
    );
    assert!(active.1.execution_path.exists());
    assert_eq!(kept_reason(&active.1).await, (None, None));

    assert_eq!(
        app.remove_expired_worktrees().await.unwrap(),
        0,
        "removed once"
    );
}

#[tokio::test]
async fn the_sweep_keeps_a_changed_worktree_in_place_without_moving_it() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("changed");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    std::fs::write(workspace.execution_path.join("notes.txt"), "keep me\n").unwrap();
    app.archive(id).await.unwrap();
    age_archived_chats(&store).await;

    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 0);

    assert_eq!(
        std::fs::read_to_string(workspace.execution_path.join("notes.txt")).unwrap(),
        "keep me\n"
    );
    // The changes never left their folder, so a quit during the sweep can't strand them.
    assert!(!temp.path().join("app-data/worktree-quarantine").exists());

    // Restored and archived again, the chat has no reason to show until a sweep looks again.
    let listed = app.list_archived_conversations(None, 10).await.unwrap();
    assert_eq!(
        listed.items[0].worktree_kept_reason.as_deref(),
        Some("untracked files")
    );
    app.restore(id).await.unwrap();
    app.archive(id).await.unwrap();
    let listed = app.list_archived_conversations(None, 10).await.unwrap();
    assert_eq!(listed.items[0].worktree_kept_reason, None);
}

#[tokio::test]
async fn a_removed_worktree_whose_branch_could_not_be_deleted_is_recorded_as_removed() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    age_archived_chats(&store).await;
    // A lock on the chat's branch, as a concurrent git gc or fetch holds, fails the branch's delete.
    let lock = repository.join(format!(".git/refs/heads/prompting-time/{id}.lock"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();

    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 1);

    assert!(!workspace.execution_path.exists());
    let (removed_at, reason): (Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT worktree_removed_at, worktree_kept_reason FROM workspaces WHERE id = ?",
    )
    .bind(workspace.id.to_string())
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert!(removed_at.is_some(), "{reason:?}");
    assert_eq!(reason, None);

    // The chat's branch stayed at its base commit, so restoring rebuilds the worktree on it.
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );
    assert!(workspace.execution_path.join("tracked.txt").exists());
}

#[tokio::test]
async fn restore_rebuilds_a_worktree_whose_folder_was_deleted_by_hand() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    // Someone deleted the folder; git keeps its entry, listed as prunable.
    std::fs::remove_dir_all(&workspace.execution_path).unwrap();
    age_archived_chats(&store).await;
    app.remove_expired_worktrees().await.unwrap();

    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );
    assert!(workspace.execution_path.join("tracked.txt").exists());
}

#[tokio::test]
async fn restore_rebuilds_a_worktree_deleted_by_hand_before_any_sweep() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    std::fs::remove_dir_all(&workspace.execution_path).unwrap();

    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );
    assert!(workspace.execution_path.join("tracked.txt").exists());
}

#[tokio::test]
async fn restore_rebuilds_on_a_leftover_branch_with_commits_of_its_own_at_its_tip() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    age_archived_chats(&store).await;
    let lock = repository.join(format!(".git/refs/heads/prompting-time/{id}.lock"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(&lock, "").unwrap();
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 1);
    std::fs::remove_file(&lock).unwrap();
    // Commits on the leftover branch, which still descends from the chat's base, are the chat's
    // to go on from, so the rebuild checks the branch out at its tip.
    let branch = format!("prompting-time/{id}");
    git(&repository, &["checkout", "-q", &branch]);
    std::fs::write(repository.join("theirs.txt"), "theirs\n").unwrap();
    git(&repository, &["add", "theirs.txt"]);
    git(&repository, &["commit", "-q", "-m", "theirs"]);
    git(&repository, &["checkout", "-q", "main"]);

    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );
    assert!(workspace.execution_path.join("theirs.txt").exists());
    assert!(git(&repository, &["log", "--format=%s", "-1", &branch]).contains("theirs"));
}

#[tokio::test]
async fn restore_does_not_rebuild_on_a_branch_that_no_longer_descends_from_the_chats_base() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    std::fs::remove_dir_all(&workspace.execution_path).unwrap();
    git(&repository, &["worktree", "prune"]);
    // Someone pointed the branch at unrelated history: that isn't the chat's work.
    let branch = format!("prompting-time/{id}");
    git(&repository, &["checkout", "-q", "--orphan", "elsewhere"]);
    std::fs::write(repository.join("other.txt"), "other\n").unwrap();
    git(&repository, &["add", "other.txt"]);
    git(&repository, &["commit", "-q", "-m", "other"]);
    git(&repository, &["branch", "-f", &branch, "elsewhere"]);
    git(&repository, &["checkout", "-q", "main"]);

    assert!(matches!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::NotRebuilt { .. }
    ));
    assert!(git(&repository, &["log", "--format=%s", "-1", &branch]).contains("other"));
}

#[tokio::test]
async fn a_hand_deleted_worktree_whose_branch_has_the_chats_commits_is_rebuilt_on_its_tip() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut request = ConversationRequest::projectless("clean");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    // The chat committed its work on its branch before the folder went.
    std::fs::write(workspace.execution_path.join("work.txt"), "work\n").unwrap();
    git(&workspace.execution_path, &["add", "work.txt"]);
    git(&workspace.execution_path, &["commit", "-q", "-m", "work"]);
    app.archive(id).await.unwrap();
    std::fs::remove_dir_all(&workspace.execution_path).unwrap();

    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );
    assert!(workspace.execution_path.join("work.txt").exists());
    let overview = app.load_conversation_overview(id).await.unwrap();
    assert!(overview.capabilities.can_send);
}

#[tokio::test]
async fn restoring_an_archived_chat_returns_it_with_its_worktree_and_stops_the_sweep() {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app) = repository_and_app(temp.path()).await;
    let mut ids = Vec::new();
    for title in ["first", "second", "third"] {
        let mut request = ConversationRequest::projectless(title);
        request.workspace = ConversationWorkspace::Isolated(repository.clone());
        ids.push(app.create_conversation(request).await.unwrap().id);
    }
    for id in &ids {
        app.archive(*id).await.unwrap();
    }
    let workspace = store.load_workspace(ids[1]).await.unwrap();

    let page = app.list_archived_conversations(None, 2).await.unwrap();
    let titles = |page: &Page<ArchivedConversation>| {
        page.items
            .iter()
            .map(|chat| chat.title.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        titles(&page),
        ["third", "second"],
        "most recently archived first"
    );
    assert_eq!(
        page.items[1].project_root.as_deref(),
        workspace.project_root.as_deref()
    );
    assert!(!page.items[1].worktree_removed);
    let rest = app
        .list_archived_conversations(page.next_cursor, 2)
        .await
        .unwrap();
    assert_eq!(titles(&rest), ["first"]);
    assert_eq!(rest.next_cursor, None);

    let mut changes = store.subscribe_changes();
    let restored = app.restore(ids[1]).await.unwrap();
    assert_eq!(restored, crate::app::RestoredWorktree::Kept);
    assert!(
        changes.try_recv().is_ok(),
        "the sidebar hears of the restore"
    );
    let active = store.list_active_conversations(None, 10).await.unwrap();
    assert_eq!(active.items.len(), 1);
    assert_eq!(active.items[0].id, ids[1]);
    assert_eq!(
        titles(&app.list_archived_conversations(None, 10).await.unwrap()),
        ["third", "first"]
    );
    assert!(
        app.restore(ids[1]).await.unwrap() == restored,
        "restoring again changes nothing"
    );

    // A sweep after the TTL removes the archived chats' worktrees but not the restored one's.
    age_archived_chats(&store).await;
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 2);
    assert!(workspace.execution_path.join("tracked.txt").exists());
    let (removed_at, reason): (Option<i64>, Option<String>) = sqlx::query_as(
        "SELECT worktree_removed_at, worktree_kept_reason FROM workspaces WHERE id = ?",
    )
    .bind(workspace.id.to_string())
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!((removed_at, reason), (None, None));
    // Archiving it again starts its 30 days over.
    app.archive(ids[1]).await.unwrap();
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 0);
    assert!(workspace.execution_path.exists());
}

/// An isolated chat in a fresh repository, archived past the TTL so the sweep removed its
/// worktree, and the workspace it had.
async fn chat_with_removed_worktree(
    temp: &Path,
) -> (
    PathBuf,
    Store,
    crate::app::PromptingTime,
    ConversationId,
    Workspace,
) {
    use crate::app::{ConversationRequest, ConversationWorkspace};
    let (repository, store, app) = repository_and_app(temp).await;
    let mut request = ConversationRequest::projectless("removed");
    request.workspace = ConversationWorkspace::Isolated(repository.clone());
    let id = app.create_conversation(request).await.unwrap().id;
    let workspace = store.load_workspace(id).await.unwrap();
    app.archive(id).await.unwrap();
    age_archived_chats(&store).await;
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 1);
    assert!(!workspace.execution_path.exists());
    (repository, store, app, id, workspace)
}

#[tokio::test]
async fn restoring_a_chat_whose_worktree_was_removed_rebuilds_it_at_its_base_commit() {
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app, id, workspace) = chat_with_removed_worktree(temp.path()).await;
    // The project moves on while the chat sits archived; the rebuilt worktree still starts where
    // the chat's did.
    std::fs::write(repository.join("tracked.txt"), "later\n").unwrap();
    git(&repository, &["commit", "-am", "later"]);

    let archived = app.list_archived_conversations(None, 10).await.unwrap();
    assert!(archived.items[0].worktree_removed);
    assert_eq!(
        app.restore(id).await.unwrap(),
        crate::app::RestoredWorktree::Rebuilt
    );

    assert_eq!(store.load_workspace(id).await.unwrap(), workspace);
    let base = workspace.worktree_base_commit.as_deref().unwrap();
    assert_eq!(
        git(&workspace.execution_path, &["rev-parse", "HEAD"]).trim(),
        base
    );
    assert_eq!(
        git(&workspace.execution_path, &["symbolic-ref", "HEAD"]).trim(),
        format!("refs/heads/prompting-time/{id}")
    );
    assert_eq!(
        std::fs::read_to_string(workspace.execution_path.join("tracked.txt")).unwrap(),
        "initial\n"
    );
    assert_eq!(
        git(
            &repository,
            &["rev-parse", &format!("refs/prompting-time/bases/{id}")]
        )
        .trim(),
        base
    );
    let overview = app.load_conversation_overview(id).await.unwrap();
    assert!(!overview.conversation.archived);
    assert_eq!(overview.conversation.title, "removed");
    assert!(overview.capabilities.can_send);
    assert_eq!(overview.capabilities.unavailable_reason, None);
    assert!(
        !app.list_archived_conversations(None, 10)
            .await
            .unwrap()
            .items
            .iter()
            .any(|chat| chat.id == id)
    );

    // The rebuilt worktree is the chat's own again: archiving and sweeping removes it as before.
    app.archive(id).await.unwrap();
    age_archived_chats(&store).await;
    assert_eq!(app.remove_expired_worktrees().await.unwrap(), 1);
    assert!(!workspace.execution_path.exists());
}

#[tokio::test]
async fn a_restored_chat_whose_worktree_cannot_be_rebuilt_is_read_only_with_the_reason() {
    use crate::app::{AppError, RestoredWorktree, SubmitRequest};
    use crate::workspace::{RebuildBlocker, WorkspaceError};
    let temp = tempfile::tempdir().unwrap();
    let (_repository, _store, app, id, workspace) = chat_with_removed_worktree(temp.path()).await;
    std::fs::create_dir(&workspace.execution_path).unwrap();
    std::fs::write(workspace.execution_path.join("someone-else.txt"), "mine\n").unwrap();

    let RestoredWorktree::NotRebuilt { reason } = app.restore(id).await.unwrap() else {
        panic!("rebuilt over a folder in use");
    };
    assert_eq!(reason, RebuildBlocker::InUse.to_string());
    let overview = app.load_conversation_overview(id).await.unwrap();
    assert!(!overview.conversation.archived, "restored all the same");
    assert!(!overview.capabilities.can_send && !overview.capabilities.can_route);
    assert!(overview.capabilities.can_archive);
    assert!(
        overview
            .capabilities
            .unavailable_reason
            .unwrap()
            .contains("could not rebuild")
    );
    assert!(
        app.load_conversation_overview(id)
            .await
            .unwrap()
            .capabilities
            .can_rebuild_worktree,
        "the composer offers Try again"
    );
    // Try again while the folder is still in the way says why, and leaves the chat read-only.
    assert!(matches!(
        app.rebuild_worktree(id).await.unwrap(),
        RestoredWorktree::NotRebuilt { .. }
    ));
    assert_eq!(
        std::fs::read_to_string(workspace.execution_path.join("someone-else.txt")).unwrap(),
        "mine\n",
        "the folder in the way is untouched"
    );

    let send = |command: &str| SubmitRequest {
        context_budget: None,
        thinking: None,
        command_id: command.to_owned(),
        conversation_id: id,
        content: "carry on".to_owned(),
        provider_override: None,
    };
    let error = app.submit(send("blocked")).await.err().unwrap();
    assert!(
        matches!(
            &error,
            AppError::WorktreeNotRebuilt(WorkspaceError::RebuildBlocked {
                blocker: RebuildBlocker::InUse
            })
        ),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .contains("could not rebuild it: something else now uses")
    );

    // Once the folder is free, the next send rebuilds the worktree before it runs.
    std::fs::remove_dir_all(&workspace.execution_path).unwrap();
    let error = app.submit(send("free")).await.err().unwrap();
    assert!(
        !matches!(error, AppError::WorktreeNotRebuilt(_)),
        "{error:?}"
    );
    assert!(workspace.execution_path.join("tracked.txt").exists());
    let capabilities = app
        .load_conversation_overview(id)
        .await
        .unwrap()
        .capabilities;
    assert!(capabilities.can_send && !capabilities.can_rebuild_worktree);
    // Try again on a chat whose worktree is back has nothing to do.
    assert_eq!(
        app.rebuild_worktree(id).await.unwrap(),
        RestoredWorktree::Kept
    );
}

#[tokio::test]
async fn restore_does_not_rebuild_from_a_base_commit_the_repository_lost() {
    use crate::app::RestoredWorktree;
    use crate::workspace::RebuildBlocker;
    let temp = tempfile::tempdir().unwrap();
    let (repository, store, app, id, workspace) = chat_with_removed_worktree(temp.path()).await;
    sqlx::query("UPDATE workspaces SET worktree_base_commit = ? WHERE id = ?")
        .bind("0123456789abcdef0123456789abcdef01234567")
        .bind(workspace.id.to_string())
        .execute(&store.pool)
        .await
        .unwrap();

    assert_eq!(
        app.restore(id).await.unwrap(),
        RestoredWorktree::NotRebuilt {
            reason: RebuildBlocker::BaseCommitMissing.to_string()
        }
    );
    assert!(!workspace.execution_path.exists());
    let references = git(
        &repository,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads/prompting-time",
            "refs/prompting-time",
        ],
    );
    assert!(!references.contains(&id.to_string()), "{references}");
}

#[tokio::test]
async fn restore_refuses_a_child_conversation() {
    let store = Store::open_in_memory().await.unwrap();
    let (_conversation, _run, owners) = logical_tree(&store).await;
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(tempfile::tempdir().unwrap().path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    assert!(matches!(
        app.restore(owners[1].0).await,
        Err(crate::app::AppError::UnsupportedConversationControl { .. })
    ));
}

/// An app on an in-memory store with no providers, for settings that need none.
async fn settings_app() -> (Store, crate::app::PromptingTime, tempfile::TempDir) {
    let store = Store::open_in_memory().await.unwrap();
    let data = tempfile::tempdir().unwrap();
    let app = crate::app::PromptingTime::new(
        store.clone(),
        crate::router::Router::default(),
        crate::workspace::WorkspaceManager::new(data.path()),
        vec![],
        MAX_CONCURRENT_ROOT_RUNS,
    )
    .unwrap();
    (store, app, data)
}

#[tokio::test]
async fn set_model_choice_saves_per_provider_and_removes_on_none() {
    let (store, app, _data) = settings_app().await;
    let conversation = app
        .create_conversation(crate::app::ConversationRequest::projectless("Models"))
        .await
        .unwrap();
    let id = conversation.id;
    assert!(store.load_model_choices(id).await.unwrap().is_empty());
    app.set_model_choice(id, ProviderId::Claude, Some("opus".into()))
        .await
        .unwrap();
    app.set_model_choice(
        id,
        ProviderId::Devin,
        Some("claude-opus-5-5-medium-fast".into()),
    )
    .await
    .unwrap();
    app.set_model_choice(id, ProviderId::Claude, Some("sonnet".into()))
        .await
        .unwrap();
    let overview = app.load_conversation_overview(id).await.unwrap();
    assert_eq!(
        overview.model_choices,
        crate::domain::ModelChoices::from([
            (ProviderId::Claude, "sonnet".to_owned()),
            (ProviderId::Devin, "claude-opus-5-5-medium-fast".to_owned()),
        ])
    );
    // None takes the provider back to the model its CLI is configured with.
    app.set_model_choice(id, ProviderId::Claude, None)
        .await
        .unwrap();
    app.set_model_choice(id, ProviderId::Codex, None)
        .await
        .unwrap();
    assert_eq!(
        store.load_model_choices(id).await.unwrap(),
        crate::domain::ModelChoices::from([(
            ProviderId::Devin,
            "claude-opus-5-5-medium-fast".to_owned()
        )])
    );
    // A name a CLI's `--model` couldn't take as one argument is refused, and nothing changes.
    for name in ["", " opus", "op us", "opus\n", "-opus", &"m".repeat(129)] {
        assert!(
            matches!(
                app.set_model_choice(id, ProviderId::Claude, Some(name.into()))
                    .await,
                Err(crate::app::AppError::InvalidModelChoice)
            ),
            "{name:?}"
        );
    }
    assert_eq!(store.load_model_choices(id).await.unwrap().len(), 1);
    // The store refuses such a name too.
    assert!(matches!(
        store
            .set_model_choice(id, ProviderId::Claude, Some("op us"))
            .await,
        Err(StoreError::InvalidData { .. })
    ));
}

#[tokio::test]
async fn set_routing_profile_updates_the_conversation() {
    let (store, app, _data) = settings_app().await;
    let conversation = app
        .create_conversation(crate::app::ConversationRequest::projectless("Routes"))
        .await
        .unwrap();
    let before = store.load_conversation(conversation.id).await.unwrap();
    app.set_routing_profile(conversation.id, RoutingProfile::UsageBalance)
        .await
        .unwrap();
    let overview = app
        .load_conversation_overview(conversation.id)
        .await
        .unwrap();
    assert_eq!(overview.routing_profile, RoutingProfile::UsageBalance);
    let settings = store
        .load_conversation_settings(conversation.id)
        .await
        .unwrap();
    assert_eq!(settings.routing_profile, RoutingProfile::UsageBalance);
    // The objective and constraints a handoff carries stay as they were.
    assert_eq!(settings.objective, "Routes");
    assert!(overview.conversation.updated_at >= before.updated_at);
}

#[tokio::test]
async fn model_and_routing_settings_are_refused_on_archived_and_observed_conversations() {
    let (store, app, _data) = settings_app().await;
    let archived = app
        .create_conversation(crate::app::ConversationRequest::projectless("Archived"))
        .await
        .unwrap();
    app.archive(archived.id).await.unwrap();
    assert!(matches!(
        app.set_model_choice(archived.id, ProviderId::Claude, Some("opus".into()))
            .await,
        Err(crate::app::AppError::Store(StoreError::ConversationArchived(id))) if id == archived.id
    ));
    assert!(matches!(
        app.set_routing_profile(archived.id, RoutingProfile::UsageBalance)
            .await,
        Err(crate::app::AppError::Store(StoreError::ConversationArchived(id))) if id == archived.id
    ));
    assert!(
        store
            .load_model_choices(archived.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .load_conversation_settings(archived.id)
            .await
            .unwrap()
            .routing_profile,
        RoutingProfile::BestFit
    );

    // An observed agent's chat records what its parent ran: the app refuses it as a control it
    // doesn't take, and the store refuses it too.
    let (_root, _run, owners) = logical_tree(&store).await;
    let child = owners[1].0;
    assert!(matches!(
        app.set_model_choice(child, ProviderId::Claude, Some("opus".into()))
            .await,
        Err(crate::app::AppError::UnsupportedConversationControl { .. })
    ));
    assert!(matches!(
        app.set_routing_profile(child, RoutingProfile::UsageBalance)
            .await,
        Err(crate::app::AppError::UnsupportedConversationControl { .. })
    ));
    assert!(matches!(
        store
            .set_model_choice(child, ProviderId::Claude, Some("opus"))
            .await,
        Err(StoreError::InvalidData { .. })
    ));
    assert!(matches!(
        store
            .set_routing_profile(child, RoutingProfile::UsageBalance)
            .await,
        Err(StoreError::InvalidData { .. })
    ));
    assert!(store.load_model_choices(child).await.unwrap().is_empty());
}

/// Balanced routed as Best fit does, so migration 0005 makes each stored Balanced Best fit: the
/// conversation's setting and its runs' recorded decisions.
#[tokio::test]
async fn migration_0005_makes_each_stored_balanced_profile_best_fit() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("prompting-time.sqlite3");
    let options = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .foreign_keys(true);
    let pool = SqlitePool::connect_with(options).await.unwrap();
    MIGRATOR.run_to(4, &pool).await.unwrap();
    for (id, profile) in [
        ("019b0000-0000-7000-8000-000000000001", "balanced"),
        ("019b0000-0000-7000-8000-000000000002", "usage_balance"),
    ] {
        sqlx::query(
            "INSERT INTO conversations (id, title, status, created_at, updated_at) \
             VALUES (?, 'chat', 'active', 1, 1)",
        )
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO conversation_settings \
             (conversation_id, objective, constraints_json, routing_profile) VALUES (?, 'chat', '[]', ?)",
        )
        .bind(id)
        .bind(profile)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let profile = |id: &'static str| {
        let store = &store;
        async move {
            let id = ConversationId::from(parse_uuid("conversation", id).unwrap());
            store
                .load_conversation_settings(id)
                .await
                .unwrap()
                .routing_profile
        }
    };
    assert_eq!(
        profile("019b0000-0000-7000-8000-000000000001").await,
        RoutingProfile::BestFit
    );
    assert_eq!(
        profile("019b0000-0000-7000-8000-000000000002").await,
        RoutingProfile::UsageBalance
    );
    let balanced: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM conversation_settings WHERE routing_profile = 'balanced'",
    )
    .fetch_one(&store.pool)
    .await
    .unwrap();
    assert_eq!(balanced, 0);
}

/// A backup an older Prompting Time made, or a chat moved from an older cloud instance, carries
/// the stored text "balanced", which reads as Best fit.
#[tokio::test]
async fn a_restored_balanced_profile_reads_as_best_fit() {
    let store = Store::open_in_memory().await.unwrap();
    let restored = store
        .create_conversation(NewConversation::projectless("restored"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO conversation_settings \
         (conversation_id, objective, constraints_json, routing_profile) \
         VALUES (?, 'restored', '[]', 'balanced')",
    )
    .bind(restored.id.to_string())
    .execute(&store.pool)
    .await
    .unwrap();
    assert_eq!(
        store
            .load_conversation_settings(restored.id)
            .await
            .unwrap()
            .routing_profile,
        RoutingProfile::BestFit
    );
}
