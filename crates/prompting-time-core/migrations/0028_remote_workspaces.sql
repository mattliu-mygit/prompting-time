-- The repo a cloud task works on, `owner/name`, and the branch it starts from (NULL is the repo's
-- default branch). Such a task runs in a sandbox of its own, so it has no folder on the instance
-- but its scratch folder, `execution_path`, and no project root or worktree there.
ALTER TABLE workspaces ADD COLUMN remote_repository TEXT
    CHECK (remote_repository IS NULL OR (project_root IS NULL AND owned_worktree = 0));
ALTER TABLE workspaces ADD COLUMN remote_git_ref TEXT
    CHECK (remote_git_ref IS NULL OR remote_repository IS NOT NULL);
