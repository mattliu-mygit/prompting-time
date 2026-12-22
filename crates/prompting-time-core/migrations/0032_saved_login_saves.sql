-- How many times each CLI's login was saved: the daily check tells a login from one saved since
-- by it, which `saved_at`, in whole seconds, can't when two sign-ins land within one second. A
-- row saved before this counts as its first save.
ALTER TABLE saved_logins ADD COLUMN saves INTEGER NOT NULL DEFAULT 1;
