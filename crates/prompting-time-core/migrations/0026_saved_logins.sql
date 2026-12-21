-- The logins the cloud instance saved as Matt's personal Forge secrets, one row per CLI ('claude',
-- 'devin', 'github'): when it last saved one, so the daily check knows when a login with a known
-- lifetime ends, and whether it has told Matt that the login is about to end or has failed. Saving
-- the login again starts the row afresh. The secret itself is only in Forge.
CREATE TABLE saved_logins (
    cli TEXT PRIMARY KEY NOT NULL,
    saved_at INTEGER NOT NULL,
    expiry_warned INTEGER NOT NULL DEFAULT 0 CHECK (expiry_warned IN (0, 1)),
    failure_told INTEGER NOT NULL DEFAULT 0 CHECK (failure_told IN (0, 1))
);
