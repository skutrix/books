-- When a token last authenticated, to the minute. Lets the owner see which
-- connections are in use before revoking one.
ALTER TABLE api_tokens ADD COLUMN last_used_at TEXT;
