-- The Slack bot's threads in Matt's DM with it, one per cloud task: the thread's first message
-- (Matt's, which started the task), the task, and the bot's first reply in the thread, which it
-- edits as the task's status. status_ts is NULL until that reply is posted.
CREATE TABLE slack_threads (
    thread_ts TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL UNIQUE REFERENCES conversations(id) ON DELETE CASCADE,
    status_ts TEXT
);

-- The newest message of Matt's the bot has handled, from which it catches up on the DM after it
-- was disconnected. One row.
CREATE TABLE slack_last_handled (
    id INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
    ts TEXT NOT NULL
);
