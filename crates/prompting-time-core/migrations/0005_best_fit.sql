-- Balanced routed as Best fit does, so it is gone: each conversation that chose it now says Best
-- fit. The column's CHECK still allows 'balanced', since a backup an older Prompting Time made
-- carries it and changing the CHECK would change the backup format; the store reads it as Best
-- fit. Runs' recorded routing decisions keep the profile they were made with, which reads as Best
-- fit too (RoutingProfile's serde alias).
UPDATE conversation_settings SET routing_profile = 'best_fit' WHERE routing_profile = 'balanced';
