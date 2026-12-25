-- The model a conversation chose for each provider, as `{"claude": "opus"}`: a new session on that
-- provider starts with it; a provider with no entry runs the model its CLI is configured with.
ALTER TABLE conversations ADD COLUMN model_choices_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(model_choices_json) AND length(CAST(model_choices_json AS BLOB)) <= 1024);
