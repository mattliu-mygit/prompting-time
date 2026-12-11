-- When a conversation was archived, so its app-owned worktree can be removed once it has been
-- archived longer than config.json's archivedWorktreeDays. Conversations archived before this
-- migration last changed when they were archived.
ALTER TABLE conversations ADD COLUMN archived_at INTEGER;
UPDATE conversations SET archived_at = updated_at WHERE status = 'archived';

-- When Prompting Time removed the worktree, or why its last attempt kept it.
ALTER TABLE workspaces ADD COLUMN worktree_removed_at INTEGER;
ALTER TABLE workspaces ADD COLUMN worktree_kept_reason TEXT;
