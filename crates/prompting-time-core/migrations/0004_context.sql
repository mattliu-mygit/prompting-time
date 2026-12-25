-- How full the conversation's context is, as its provider's session last reported it, in
-- eevee-chat's ContextTokens shape: `{"used", "window", "compacts_at", "last_turn",
-- "turns_total"}`. NULL until the session reports, and again when the conversation moves to
-- another session.
ALTER TABLE conversations ADD COLUMN context_json TEXT CHECK (context_json IS NULL OR (json_valid(context_json) AND length(CAST(context_json AS BLOB)) <= 1024));
