-- A chat moving to the other instance, read-only until the move finishes or is called off, or one
-- that moved there, which stays here as a marker; and where it goes: 'cloud' or 'mac'.
ALTER TABLE conversations ADD COLUMN handoff_state TEXT CHECK (handoff_state IN ('moving', 'moved'));
ALTER TABLE conversations ADD COLUMN handoff_to TEXT CHECK (handoff_to IN ('cloud', 'mac'));

-- Each move this instance takes part in, as the source or the destination: the source's steps are
-- exported, then finished or aborted; the destination's receiving, then accepted or aborted. The
-- bundle's SHA-256 is its manifest's, NULL until the source has built it.
CREATE TABLE handoffs (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('source', 'destination')),
    step TEXT NOT NULL CHECK (step IN ('exported', 'receiving', 'accepted', 'finished', 'aborted')),
    bundle_sha256 TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

-- The moves the Mac drives, kept until each is finished or called off, so a start or a reconnect
-- takes up one that was cut off.
CREATE TABLE handoff_drives (
    id TEXT PRIMARY KEY NOT NULL,
    conversation_id TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('to_cloud', 'to_mac')),
    cancelled INTEGER NOT NULL DEFAULT 0 CHECK (cancelled IN (0, 1)),
    created_at INTEGER NOT NULL
);
