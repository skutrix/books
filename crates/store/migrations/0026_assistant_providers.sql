-- How each agent CLI is used: what pays for it, where it is, and how a chat with it starts.
-- A CLI with no row here has the defaults.
CREATE TABLE assistant_providers (
    provider    TEXT PRIMARY KEY,
    -- 'subscription' withholds API keys found in the environment, so a key set for other work is never charged.
    billing     TEXT NOT NULL DEFAULT 'subscription' CHECK (billing IN ('subscription','api_key')),
    -- NULL means it is found the way a terminal finds it.
    program     TEXT,
    chat_model  TEXT,
    chat_effort TEXT
);
