-- no-transaction
-- Lets the provider columns hold 'devin'. SQLite can't change a CHECK constraint in place, so each
-- table that names the providers is rebuilt with its rows, indexes, and triggers, inside one
-- transaction. Foreign keys are off meanwhile, so dropping an old table deletes nothing that
-- references it, and legacy_alter_table keeps the rename from rewriting other tables' references.
PRAGMA foreign_keys = OFF;
PRAGMA legacy_alter_table = ON;
BEGIN IMMEDIATE;
CREATE TABLE provider_sessions_v23 (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    native_session_id TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL, native_group_id TEXT, context_through_sequence INTEGER NOT NULL DEFAULT 0
CHECK (context_through_sequence >= 0),
    UNIQUE (conversation_id, provider),
    UNIQUE (id, conversation_id, provider)
);
INSERT INTO provider_sessions_v23 SELECT * FROM provider_sessions;
DROP TABLE provider_sessions;
ALTER TABLE provider_sessions_v23 RENAME TO provider_sessions;

CREATE TABLE provider_runs_v23 (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    provider_session_id TEXT,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    native_session_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'interrupted', 'failed')),
    mutation_state TEXT NOT NULL CHECK (mutation_state IN ('none_observed', 'observed', 'unknown')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL, fallback_from_run_id TEXT REFERENCES provider_runs(id) ON DELETE CASCADE, dispatch_certainty TEXT CHECK (
    dispatch_certainty IS NULL
    OR dispatch_certainty IN ('not_dispatched', 'may_have_dispatched')
), handoff_rendered TEXT, handoff_hash TEXT, context_through_sequence INTEGER
CHECK (context_through_sequence IS NULL OR context_through_sequence >= 0), application_managed INTEGER NOT NULL DEFAULT 0
CHECK (application_managed IN (0, 1)), fallback_pending INTEGER NOT NULL DEFAULT 0
CHECK (fallback_pending IN (0, 1)), turn_prompt TEXT, agent_total_count INTEGER NOT NULL DEFAULT 0 CHECK (agent_total_count >= 0), active_descendant_count INTEGER NOT NULL DEFAULT 0 CHECK (active_descendant_count >= 0), waiting_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (waiting_agent_count >= 0), active_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (active_agent_count >= 0), failed_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (failed_agent_count >= 0), interrupted_agent_count INTEGER NOT NULL DEFAULT 0 CHECK (interrupted_agent_count >= 0), dispatch_owner_id TEXT, dispatch_lease_expires_at INTEGER, thinking_decision_json TEXT NOT NULL
DEFAULT '{"preference":{"kind":"providerDefault"},"requestedEffort":null,"reason":"Uses the provider''s configured/default effort."}'
CHECK (length(CAST(thinking_decision_json AS BLOB)) <= 1024), thinking_configuration_json TEXT
CHECK (length(CAST(thinking_configuration_json AS BLOB)) <= 8192), context_budget_json TEXT NOT NULL
DEFAULT '{"kind":"providerDefault"}'
CHECK (length(CAST(context_budget_json AS BLOB)) <= 256),
    UNIQUE (id, conversation_id),
    FOREIGN KEY (provider_session_id, conversation_id, provider) REFERENCES provider_sessions(id, conversation_id, provider)
);
INSERT INTO provider_runs_v23 SELECT * FROM provider_runs;
DROP TABLE provider_runs;
ALTER TABLE provider_runs_v23 RENAME TO provider_runs;

CREATE TABLE agent_nodes_v23 (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL REFERENCES provider_runs(id) ON DELETE CASCADE,
    parent_id TEXT,
    provider TEXT NOT NULL CHECK (provider IN ('codex', 'claude', 'devin')),
    label TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'interrupted', 'failed')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL, provider_native_id TEXT, provider_native_path TEXT, summary TEXT, depth INTEGER NOT NULL DEFAULT 0 CHECK (depth >= 0),
    UNIQUE (id, run_id),
    FOREIGN KEY (parent_id, run_id) REFERENCES agent_nodes(id, run_id) ON DELETE CASCADE
);
INSERT INTO agent_nodes_v23 SELECT * FROM agent_nodes;
DROP TABLE agent_nodes;
ALTER TABLE agent_nodes_v23 RENAME TO agent_nodes;

CREATE TABLE approvals_v23 (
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
    updated_at INTEGER NOT NULL, details_json TEXT
CHECK (details_json IS NULL OR json_valid(details_json)), question_count INTEGER NOT NULL DEFAULT 0 CHECK (question_count >= 0), conversation_id TEXT REFERENCES conversations(id) ON DELETE CASCADE,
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
INSERT INTO approvals_v23 SELECT * FROM approvals;
DROP TABLE approvals;
ALTER TABLE approvals_v23 RENAME TO approvals;

CREATE TABLE routing_decisions_v23 (
    id TEXT PRIMARY KEY NOT NULL,
    run_id TEXT NOT NULL UNIQUE REFERENCES provider_runs(id) ON DELETE CASCADE,
    chosen_provider TEXT NOT NULL CHECK (chosen_provider IN ('codex', 'claude', 'devin')),
    details_json TEXT NOT NULL CHECK (json_valid(details_json)),
    created_at INTEGER NOT NULL
, reason TEXT, task_kind TEXT);
INSERT INTO routing_decisions_v23 SELECT * FROM routing_decisions;
DROP TABLE routing_decisions;
ALTER TABLE routing_decisions_v23 RENAME TO routing_decisions;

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

COMMIT;
PRAGMA legacy_alter_table = OFF;
PRAGMA foreign_keys = ON;
