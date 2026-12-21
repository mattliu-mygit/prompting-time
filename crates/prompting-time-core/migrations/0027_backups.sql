-- The backups "Sync with cloud" stored on this Mac, one per sync: the cloud's ID for it, its
-- folder under <app data>/backups (manifest.json and one <task-id>.zst per task, read-only), when
-- the cloud made it, in milliseconds by the cloud's clock (the next sync asks for the tasks that
-- changed since), and how many tasks it holds.
CREATE TABLE backups (
    id TEXT PRIMARY KEY NOT NULL,
    folder TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    task_count INTEGER NOT NULL CHECK (task_count >= 0)
);

-- Local tasks restored from a backup, which say "restored from cloud, <the backup's date>": the
-- backup, the cloud task it copies, and that task's content hash in the backup, which tells a
-- later restore of the same task whether it changed.
CREATE TABLE restored_conversations (
    conversation_id TEXT PRIMARY KEY NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    backup_id TEXT NOT NULL REFERENCES backups(id),
    source_id TEXT NOT NULL,
    content_hash TEXT NOT NULL
);

CREATE INDEX idx_restored_conversations_source ON restored_conversations(source_id);
