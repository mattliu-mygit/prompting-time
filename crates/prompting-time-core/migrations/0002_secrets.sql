-- The secrets the cloud uses, one row per Forge secret by its name; Forge holds the values. The four
-- CLI logins a sign-in saved become rows whose source is that sign-in, keeping what Matt was told.
CREATE TABLE secrets (
    name TEXT PRIMARY KEY NOT NULL
        CHECK (name GLOB '[A-Z_]*' AND name NOT GLOB '*[^A-Z0-9_]*' AND length(name) <= 128),
    source_json TEXT NOT NULL CHECK (json_valid(source_json)),
    every_seconds INTEGER CHECK (every_seconds IS NULL OR every_seconds >= 3600),
    saved_at INTEGER,
    expires_at INTEGER,
    saves INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    lease_id TEXT UNIQUE,
    lease_until INTEGER,
    notice TEXT CHECK (notice IN ('ending', 'stale', 'failing')),
    refresh_asked_at INTEGER
);

CREATE TABLE secret_approvals (
    name TEXT NOT NULL,
    source_sha256 TEXT NOT NULL,
    approved_at INTEGER NOT NULL,
    PRIMARY KEY (name, source_sha256)
);

INSERT INTO secrets (name, source_json, saved_at, expires_at, saves, notice)
SELECT
    CASE cli
        WHEN 'claude' THEN 'CLAUDE_CODE_OAUTH_TOKEN'
        WHEN 'codex' THEN 'CODEX_AUTH_JSON'
        WHEN 'devin' THEN 'DEVIN_CREDS'
        ELSE 'GH_TOKEN'
    END,
    json_object('kind', 'sign_in', 'cli', cli),
    saved_at,
    CASE cli WHEN 'claude' THEN saved_at + 365 * 24 * 60 * 60 END,
    saves,
    -- Only Claude's login has a known end, and only the others a status command.
    CASE
        WHEN failure_told THEN CASE cli WHEN 'claude' THEN 'stale' ELSE 'failing' END
        WHEN expiry_warned THEN 'ending'
    END
FROM saved_logins
WHERE cli IN ('claude', 'codex', 'devin', 'github');

DROP TABLE saved_logins;
