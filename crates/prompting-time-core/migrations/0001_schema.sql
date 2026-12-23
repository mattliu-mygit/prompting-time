-- Prompting Time's schema. Every database starts from this file; a change to the schema is a new
-- migration after it, never an edit here.

CREATE TABLE conversations (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    workspace_id TEXT UNIQUE,
    status TEXT NOT NULL CHECK (status IN ('active', 'archived')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    observed_agent_id TEXT REFERENCES agent_nodes(id) ON DELETE CASCADE,
    parent_id TEXT REFERENCES conversations(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED
        CHECK ((parent_id IS NULL) = (observed_agent_id IS NULL))
        CHECK (parent_id IS NULL OR workspace_id IS NULL),
    thinking_preference_json TEXT NOT NULL DEFAULT '{"kind":"auto"}'
        CHECK (length(CAST(thinking_preference_json AS BLOB)) <= 256),
    context_budget_json TEXT NOT NULL DEFAULT '{"kind":"tokens","tokens":300000}'
        CHECK (length(CAST(context_budget_json AS BLOB)) <= 256),
    archived_at INTEGER,
    handoff_state TEXT CHECK (handoff_state IN ('moving', 'moved')),
    handoff_to TEXT CHECK (handoff_to IN ('cloud', 'mac')),
    FOREIGN KEY (workspace_id, id) REFERENCES workspaces(id, conversation_id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE workspaces (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL UNIQUE REFERENCES conversations(id) ON DELETE CASCADE DEFERRABLE INITIALLY DEFERRED,
    project_root TEXT,
    execution_path TEXT NOT NULL,
    owned_worktree INTEGER NOT NULL CHECK (owned_worktree IN (0, 1)),
    worktree_base_commit TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    worktree_removed_at INTEGER,
    worktree_kept_reason TEXT,
    remote_repository TEXT
        CHECK (remote_repository IS NULL OR (project_root IS NULL AND owned_worktree = 0)),
    remote_git_ref TEXT CHECK (remote_git_ref IS NULL OR remote_repository IS NOT NULL),
    CHECK (
        (owned_worktree = 1 AND project_root IS NOT NULL AND worktree_base_commit IS NOT NULL)
        OR (owned_worktree = 0 AND worktree_base_commit IS NULL)
    ),
    UNIQUE (id, conversation_id)
);

CREATE TABLE messages (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    run_id TEXT,
    role TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
    content TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    native_item_id TEXT,
    FOREIGN KEY (run_id, conversation_id) REFERENCES provider_runs(id, conversation_id)
);

CREATE INDEX idx_conversations_status_updated ON conversations(status, updated_at DESC, id DESC);

CREATE INDEX idx_conversations_workspace_updated ON conversations(workspace_id, updated_at DESC, id DESC);

CREATE INDEX idx_conversations_updated ON conversations(updated_at DESC, id DESC);

CREATE INDEX idx_messages_run_ownership ON messages(run_id, conversation_id);

CREATE TABLE staged_provider_events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('message', 'progress', 'tool', 'diagnostic')),
    content TEXT NOT NULL,
    mutation_state TEXT CHECK (
        mutation_state IS NULL OR mutation_state IN ('none_observed', 'observed', 'unknown')
    ),
    overflowed_kind TEXT CHECK (
        overflowed_kind IS NULL OR overflowed_kind IN ('message', 'progress', 'tool')
    ),
    created_at INTEGER NOT NULL,
    payload_json TEXT CHECK (payload_json IS NULL OR json_valid(payload_json)),
    native_item_id TEXT,
    CHECK (
        (overflowed_kind IS NOT NULL AND kind = 'diagnostic' AND mutation_state = 'unknown')
        OR
        (
            overflowed_kind IS NULL
            AND (
                (kind = 'tool' AND mutation_state IS NOT NULL)
                OR (kind IN ('message', 'progress') AND mutation_state IS NULL)
            )
        )
    ),
    FOREIGN KEY (run_id, conversation_id) REFERENCES provider_runs(id, conversation_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id, run_id) REFERENCES agent_nodes(id, run_id) ON DELETE CASCADE
);

CREATE INDEX idx_staged_provider_events_run_sequence
ON staged_provider_events(run_id, sequence);

CREATE UNIQUE INDEX idx_staged_provider_events_native_message
ON staged_provider_events(run_id, agent_id, native_item_id)
WHERE kind = 'message' AND native_item_id IS NOT NULL;

CREATE TABLE conversation_settings (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    objective TEXT NOT NULL,
    constraints_json TEXT NOT NULL CHECK (json_valid(constraints_json)),
    routing_profile TEXT NOT NULL CHECK (routing_profile IN ('balanced', 'best_fit', 'usage_balance'))
);

CREATE TABLE submitted_commands (
    command_id TEXT PRIMARY KEY NOT NULL,
    request_hash TEXT NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    run_id TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    FOREIGN KEY (run_id, conversation_id) REFERENCES provider_runs(id, conversation_id) ON DELETE CASCADE
);

CREATE INDEX idx_messages_conversation_sequence
ON messages(conversation_id, sequence);

CREATE UNIQUE INDEX idx_messages_native_item
ON messages(run_id, native_item_id)
WHERE role = 'assistant' AND native_item_id IS NOT NULL;

CREATE TABLE approval_questions (
    approval_id TEXT NOT NULL REFERENCES approvals(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    header TEXT NOT NULL,
    question TEXT NOT NULL,
    options_json TEXT,
    is_other INTEGER NOT NULL CHECK (is_other IN (0, 1)),
    is_secret INTEGER NOT NULL CHECK (is_secret IN (0, 1)),
    source_bytes INTEGER NOT NULL CHECK (source_bytes >= 0),
    header_bytes INTEGER NOT NULL CHECK (header_bytes >= 0),
    question_bytes INTEGER NOT NULL CHECK (question_bytes >= 0),
    PRIMARY KEY (approval_id, ordinal)
) WITHOUT ROWID;

CREATE TABLE events (
    sequence INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    conversation_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('message', 'tool', 'progress', 'diagnostic', 'lifecycle')),
    content TEXT NOT NULL,
    payload_json TEXT CHECK (payload_json IS NULL OR json_valid(payload_json)),
    created_at INTEGER NOT NULL,
    native_item_id TEXT,
    role TEXT CHECK (role IS NULL OR role IN ('user', 'assistant')),
    operation_json TEXT,
    operation_revision INTEGER NOT NULL DEFAULT 0,
    native_turn_id TEXT,
    compaction_key TEXT,
    FOREIGN KEY (run_id, conversation_id) REFERENCES provider_runs(id, conversation_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id, run_id) REFERENCES agent_nodes(id, run_id) ON DELETE CASCADE
);

CREATE INDEX idx_events_conversation_sequence ON events(conversation_id, sequence);

CREATE INDEX idx_events_run_sequence ON events(run_id, sequence DESC);

CREATE UNIQUE INDEX idx_events_native_message
ON events(run_id, agent_id, native_item_id)
WHERE kind = 'message' AND native_item_id IS NOT NULL;

CREATE TABLE native_child_turns (
    agent_id TEXT NOT NULL REFERENCES agent_nodes(id) ON DELETE CASCADE,
    native_turn_id TEXT NOT NULL CHECK(length(native_turn_id) BETWEEN 1 AND 256),
    started_event_id TEXT NOT NULL REFERENCES events(id) ON DELETE CASCADE,
    ended INTEGER NOT NULL DEFAULT 0 CHECK(ended IN (0, 1)),
    PRIMARY KEY (agent_id, native_turn_id)
);

CREATE UNIQUE INDEX idx_native_child_turn_active
ON native_child_turns(agent_id) WHERE ended = 0;

CREATE TABLE native_child_controls (
    approval_id TEXT PRIMARY KEY,
    agent_id TEXT NOT NULL,
    native_turn_id TEXT NOT NULL,
    FOREIGN KEY (approval_id, agent_id)
        REFERENCES approvals(id, agent_id) ON DELETE CASCADE,
    FOREIGN KEY (agent_id, native_turn_id)
        REFERENCES native_child_turns(agent_id, native_turn_id) ON DELETE CASCADE
);

CREATE UNIQUE INDEX idx_events_tool_operation
ON events(run_id, agent_id, coalesce(native_turn_id, ''), native_item_id)
WHERE operation_json IS NOT NULL;

CREATE UNIQUE INDEX idx_conversations_observed_agent ON conversations(observed_agent_id)
WHERE observed_agent_id IS NOT NULL;

CREATE INDEX idx_conversations_children
ON conversations(parent_id, created_at DESC, id DESC) WHERE status = 'active';

CREATE INDEX idx_events_agent_sequence ON events(agent_id, sequence DESC);

CREATE TRIGGER immutable_conversation_binding
BEFORE UPDATE OF id, parent_id, observed_agent_id ON conversations
WHEN NEW.id IS NOT OLD.id OR NEW.parent_id IS NOT OLD.parent_id
  OR NEW.observed_agent_id IS NOT OLD.observed_agent_id
BEGIN SELECT RAISE(ABORT, 'conversation binding is immutable'); END;

CREATE TRIGGER validate_conversation_binding
BEFORE INSERT ON conversations WHEN NEW.parent_id IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'conversation execution parent mismatch') WHERE NOT EXISTS (
        SELECT 1 FROM agent_nodes AS agent
        JOIN agent_nodes AS parent ON parent.id = agent.parent_id AND parent.run_id = agent.run_id
        JOIN provider_runs AS run ON run.id = agent.run_id
        JOIN conversations AS parent_conversation ON parent_conversation.id = NEW.parent_id
        WHERE agent.id = NEW.observed_agent_id AND agent.provider = run.provider
          AND ((parent.parent_id IS NULL AND parent_conversation.id = run.conversation_id
                AND parent_conversation.parent_id IS NULL)
               OR parent_conversation.observed_agent_id = parent.id)
    );
END;

CREATE UNIQUE INDEX idx_events_compaction_key
ON events(conversation_id, compaction_key) WHERE compaction_key IS NOT NULL;

CREATE TABLE provider_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    native_session_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    native_group_id TEXT,
    context_through_sequence INTEGER NOT NULL DEFAULT 0 CHECK (context_through_sequence >= 0),
    UNIQUE (conversation_id, provider),
    UNIQUE (id, conversation_id, provider)
);

CREATE TABLE provider_runs (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    provider_session_id TEXT,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    native_session_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'interrupted', 'failed')),
    mutation_state TEXT NOT NULL CHECK (mutation_state IN ('none_observed', 'observed', 'unknown')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    fallback_from_run_id TEXT REFERENCES provider_runs(id) ON DELETE CASCADE,
    dispatch_certainty TEXT CHECK (
        dispatch_certainty IS NULL
        OR dispatch_certainty IN ('not_dispatched', 'may_have_dispatched')
    ),
    handoff_rendered TEXT,
    handoff_hash TEXT,
    context_through_sequence INTEGER
        CHECK (context_through_sequence IS NULL OR context_through_sequence >= 0),
    application_managed INTEGER NOT NULL DEFAULT 0 CHECK (application_managed IN (0, 1)),
    fallback_pending INTEGER NOT NULL DEFAULT 0 CHECK (fallback_pending IN (0, 1)),
    turn_prompt TEXT,
    agent_total_count INTEGER NOT NULL DEFAULT 0 CHECK (agent_total_count >= 0),
    active_descendant_count INTEGER NOT NULL DEFAULT 0 CHECK (active_descendant_count >= 0),
    waiting_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (waiting_agent_count >= 0),
    active_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (active_agent_count >= 0),
    failed_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (failed_agent_count >= 0),
    interrupted_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (interrupted_agent_count >= 0),
    dispatch_owner_id TEXT,
    dispatch_lease_expires_at INTEGER,
    thinking_decision_json TEXT NOT NULL
        DEFAULT '{"preference":{"kind":"providerDefault"},"requestedEffort":null,"reason":"Uses the provider''s configured/default effort."}'
        CHECK (length(CAST(thinking_decision_json AS BLOB)) <= 1024),
    thinking_configuration_json TEXT
        CHECK (length(CAST(thinking_configuration_json AS BLOB)) <= 8192),
    context_budget_json TEXT NOT NULL DEFAULT '{"kind":"providerDefault"}'
        CHECK (length(CAST(context_budget_json AS BLOB)) <= 256),
    UNIQUE (id, conversation_id),
    FOREIGN KEY (provider_session_id, conversation_id, provider) REFERENCES provider_sessions(id, conversation_id, provider)
);

CREATE TABLE agent_nodes (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES provider_runs(id) ON DELETE CASCADE,
    parent_id TEXT,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    label TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'interrupted', 'failed')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    provider_native_id TEXT,
    provider_native_path TEXT,
    summary TEXT,
    depth INTEGER NOT NULL DEFAULT 0 CHECK (depth >= 0),
    UNIQUE (id, run_id),
    FOREIGN KEY (parent_id, run_id) REFERENCES agent_nodes(id, run_id) ON DELETE CASCADE
);

CREATE TABLE approvals (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    provider_request_id TEXT,
    operation TEXT NOT NULL,
    scope TEXT NOT NULL,
    request_json TEXT CHECK (request_json IS NULL OR json_valid(request_json)),
    status TEXT NOT NULL CHECK (
        status IN ('pending', 'approved', 'denied', 'answered', 'cancelled', 'failed')
    ),
    resolution_json TEXT CHECK (resolution_json IS NULL OR json_valid(resolution_json)),
    response_intent_json TEXT CHECK (
        response_intent_json IS NULL OR json_valid(response_intent_json)
    ),
    response_intent_status TEXT CHECK (
        response_intent_status IS NULL
        OR response_intent_status IN ('recorded', 'acknowledged', 'rejected', 'dispatch_unknown')
    ),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    details_json TEXT CHECK (details_json IS NULL OR json_valid(details_json)),
    question_count INTEGER NOT NULL DEFAULT 0 CHECK (question_count >= 0),
    conversation_id TEXT REFERENCES conversations(id) ON DELETE CASCADE,
    CHECK (
        (status = 'pending' AND resolution_json IS NULL)
        OR
        (
            status != 'pending'
            AND resolution_json IS NOT NULL
            AND (
                (status = 'answered' AND json_extract(resolution_json, '$.kind') IN ('answer', 'answers'))
                OR (status != 'answered' AND json_extract(resolution_json, '$.kind') = status)
            )
        )
    ),
    CHECK (
        (response_intent_json IS NULL AND response_intent_status IS NULL)
        OR (response_intent_json IS NOT NULL AND response_intent_status IS NOT NULL)
    ),
    CHECK (
        response_intent_status != 'acknowledged'
        OR (status != 'pending' AND resolution_json = response_intent_json)
    ),
    FOREIGN KEY (agent_id, run_id) REFERENCES agent_nodes(id, run_id) ON DELETE CASCADE
);

CREATE TABLE routing_decisions (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL UNIQUE REFERENCES provider_runs(id) ON DELETE CASCADE,
    chosen_provider TEXT NOT NULL CHECK (chosen_provider IN ('codex', 'claude', 'devin')),
    details_json TEXT NOT NULL CHECK (json_valid(details_json)),
    created_at INTEGER NOT NULL,
    reason TEXT,
    task_kind TEXT
);

CREATE TRIGGER clear_provider_session_from_runs
BEFORE DELETE ON provider_sessions
FOR EACH ROW
BEGIN
    UPDATE provider_runs SET provider_session_id = NULL WHERE provider_session_id = OLD.id;
END;

CREATE TRIGGER clear_run_from_messages
BEFORE DELETE ON provider_runs
FOR EACH ROW
BEGIN
    UPDATE messages SET run_id = NULL WHERE run_id = OLD.id;
END;

CREATE TRIGGER immutable_run_owner
BEFORE UPDATE OF id, conversation_id, provider ON provider_runs
WHEN NEW.id IS NOT OLD.id OR NEW.conversation_id IS NOT OLD.conversation_id
  OR NEW.provider IS NOT OLD.provider
BEGIN SELECT RAISE(ABORT, 'execution owner is immutable'); END;

CREATE INDEX idx_provider_runs_dispatch_lease
ON provider_runs(status, dispatch_lease_expires_at)
WHERE dispatch_owner_id IS NOT NULL;

CREATE INDEX idx_runs_conversation_created ON provider_runs(conversation_id, created_at, id);

CREATE INDEX idx_runs_conversation_latest
ON provider_runs(conversation_id, created_at DESC, id DESC);

CREATE UNIQUE INDEX idx_runs_fallback_from ON provider_runs(fallback_from_run_id);

CREATE UNIQUE INDEX idx_runs_one_application_turn
ON provider_runs(conversation_id)
WHERE application_managed = 1 AND status IN ('queued', 'running', 'waiting');

CREATE INDEX idx_runs_session_ownership ON provider_runs(provider_session_id, conversation_id, provider);

CREATE INDEX idx_runs_status_created ON provider_runs(status, created_at, id);

CREATE TRIGGER bind_agent_conversation AFTER INSERT ON agent_nodes
BEGIN
    SELECT RAISE(ABORT, 'execution conversation owner mismatch') WHERE NOT EXISTS (
        SELECT 1 FROM provider_runs AS run JOIN conversations AS owner ON owner.id = run.conversation_id
        WHERE run.id = NEW.run_id AND run.provider = NEW.provider AND owner.parent_id IS NULL
    );
    SELECT RAISE(ABORT, 'execution parent is missing or unbound')
    WHERE NEW.parent_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM agent_nodes AS parent
        WHERE parent.id = NEW.parent_id AND parent.id <> NEW.id AND parent.run_id = NEW.run_id
          AND (parent.parent_id IS NULL OR EXISTS (
              SELECT 1 FROM conversations WHERE observed_agent_id = parent.id
          ))
    );
    INSERT INTO conversations (id, parent_id, observed_agent_id, title, status, created_at, updated_at)
    SELECT lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' ||
           substr(hex(randomblob(2)), 2) || '-' || substr('89ab', 1 + (random() & 3), 1) ||
           substr(hex(randomblob(2)), 2) || '-' || hex(randomblob(6))),
           CASE WHEN parent.parent_id IS NULL THEN run.conversation_id
                ELSE (SELECT id FROM conversations WHERE observed_agent_id = parent.id) END,
           NEW.id, NEW.label, 'active', NEW.created_at, NEW.updated_at
    FROM agent_nodes AS parent JOIN provider_runs AS run ON run.id = NEW.run_id
    WHERE parent.id = NEW.parent_id;
END;

CREATE TRIGGER immutable_agent_ancestry
BEFORE UPDATE OF id, run_id, parent_id, provider ON agent_nodes
WHEN NEW.id IS NOT OLD.id OR NEW.run_id IS NOT OLD.run_id OR NEW.parent_id IS NOT OLD.parent_id
  OR NEW.provider IS NOT OLD.provider
BEGIN SELECT RAISE(ABORT, 'execution ancestry is immutable'); END;

CREATE TRIGGER rollup_agent_delete AFTER DELETE ON agent_nodes BEGIN
    UPDATE provider_runs SET
        agent_total_count = agent_total_count - 1,
        active_descendant_count = active_descendant_count - (OLD.parent_id IS NOT NULL AND OLD.status IN ('queued', 'running', 'waiting')),
        waiting_agent_count = waiting_agent_count - (OLD.status = 'waiting'),
        active_agent_count = active_agent_count - (OLD.status IN ('queued', 'running')),
        failed_agent_count = failed_agent_count - (OLD.status = 'failed'),
        interrupted_agent_count = interrupted_agent_count - (OLD.status = 'interrupted')
    WHERE id = OLD.run_id;
END;

CREATE TRIGGER rollup_agent_insert AFTER INSERT ON agent_nodes BEGIN
    UPDATE provider_runs SET
        agent_total_count = agent_total_count + 1,
        active_descendant_count = active_descendant_count + (NEW.parent_id IS NOT NULL AND NEW.status IN ('queued', 'running', 'waiting')),
        waiting_agent_count = waiting_agent_count + (NEW.status = 'waiting'),
        active_agent_count = active_agent_count + (NEW.status IN ('queued', 'running')),
        failed_agent_count = failed_agent_count + (NEW.status = 'failed'),
        interrupted_agent_count = interrupted_agent_count + (NEW.status = 'interrupted')
    WHERE id = NEW.run_id;
END;

CREATE TRIGGER rollup_agent_update AFTER UPDATE OF status, parent_id ON agent_nodes BEGIN
    UPDATE provider_runs SET
        active_descendant_count = active_descendant_count
            - (OLD.parent_id IS NOT NULL AND OLD.status IN ('queued', 'running', 'waiting'))
            + (NEW.parent_id IS NOT NULL AND NEW.status IN ('queued', 'running', 'waiting')),
        waiting_agent_count = waiting_agent_count - (OLD.status = 'waiting') + (NEW.status = 'waiting'),
        active_agent_count = active_agent_count - (OLD.status IN ('queued', 'running')) + (NEW.status IN ('queued', 'running')),
        failed_agent_count = failed_agent_count - (OLD.status = 'failed') + (NEW.status = 'failed'),
        interrupted_agent_count = interrupted_agent_count - (OLD.status = 'interrupted') + (NEW.status = 'interrupted')
    WHERE id = NEW.run_id;
END;

CREATE UNIQUE INDEX idx_agent_nodes_native_identity
ON agent_nodes(run_id, provider_native_id)
WHERE provider_native_id IS NOT NULL;

CREATE INDEX idx_agents_recovery_depth
ON agent_nodes(depth DESC, created_at, id)
WHERE status IN ('queued', 'running', 'waiting');

CREATE INDEX idx_agents_run_created ON agent_nodes(run_id, created_at, id);

CREATE INDEX idx_agents_run_parent ON agent_nodes(run_id, parent_id);

CREATE TRIGGER approval_conversation_required_on_insert
BEFORE INSERT ON approvals
WHEN NEW.conversation_id IS NULL
  OR NOT EXISTS (
      SELECT 1 FROM provider_runs
      WHERE provider_runs.id = NEW.run_id
        AND provider_runs.conversation_id = NEW.conversation_id
  )
BEGIN
    SELECT RAISE(ABORT, 'approval conversation ownership mismatch');
END;

CREATE TRIGGER approval_conversation_required_on_update
BEFORE UPDATE OF conversation_id, run_id ON approvals
WHEN NEW.conversation_id IS NULL
  OR NOT EXISTS (
      SELECT 1 FROM provider_runs
      WHERE provider_runs.id = NEW.run_id
        AND provider_runs.conversation_id = NEW.conversation_id
  )
BEGIN
    SELECT RAISE(ABORT, 'approval conversation ownership mismatch');
END;

CREATE INDEX idx_approvals_agent_status_created
ON approvals(agent_id, status, created_at DESC, id DESC);

CREATE INDEX idx_approvals_conversation_history
ON approvals(conversation_id, created_at DESC, id DESC)
WHERE status <> 'pending';

CREATE INDEX idx_approvals_conversation_pending
ON approvals(conversation_id, created_at DESC, id DESC)
WHERE status = 'pending';

CREATE UNIQUE INDEX idx_approvals_native_child_owner ON approvals(id, agent_id);

CREATE UNIQUE INDEX idx_approvals_provider_request
ON approvals(run_id, provider_request_id)
WHERE provider_request_id IS NOT NULL;

CREATE TABLE slack_threads (
    thread_ts TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL UNIQUE REFERENCES conversations(id) ON DELETE CASCADE,
    status_ts TEXT
);

CREATE TABLE slack_last_handled (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    ts TEXT NOT NULL
);

CREATE TABLE saved_logins (
    cli TEXT PRIMARY KEY NOT NULL,
    saved_at INTEGER NOT NULL,
    expiry_warned INTEGER NOT NULL DEFAULT 0 CHECK (expiry_warned IN (0, 1)),
    failure_told INTEGER NOT NULL DEFAULT 0 CHECK (failure_told IN (0, 1)),
    saves INTEGER NOT NULL DEFAULT 1
);

CREATE TABLE backups (
    id TEXT PRIMARY KEY NOT NULL,
    folder TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    task_count INTEGER NOT NULL CHECK (task_count >= 0)
);

CREATE TABLE restored_conversations (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    backup_id TEXT NOT NULL REFERENCES backups(id),
    source_id TEXT NOT NULL,
    content_hash TEXT NOT NULL
);

CREATE INDEX idx_restored_conversations_source ON restored_conversations(source_id);

CREATE TABLE handoffs (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('source', 'destination')),
    step TEXT NOT NULL CHECK (step IN ('exported', 'receiving', 'accepted', 'finished', 'aborted')),
    bundle_sha256 TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE handoff_drives (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('to_cloud', 'to_mac')),
    cancelled INTEGER NOT NULL DEFAULT 0 CHECK (cancelled IN (0, 1)),
    created_at INTEGER NOT NULL,
    repo_folder TEXT
);

CREATE TABLE environment_proposals (
    repository TEXT PRIMARY KEY NOT NULL,
    text TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
