-- The environment file the cloud instance proposed for a repo with none, kept until Matt approves
-- or cancels it, so a restart shows the same file and an answer naming its hash still takes:
-- its text, the SHA-256 of that text, and when it was proposed, in milliseconds since the epoch.
CREATE TABLE environment_proposals (
    repository TEXT PRIMARY KEY NOT NULL,
    text TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
