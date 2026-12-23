-- A Stripe account whose lines are pulled over Stripe's API. The key itself is
-- kept in the operating system's secret store under `secret_ref`, never here.
CREATE TABLE stripe_connections (
    bank_account_id        INTEGER PRIMARY KEY REFERENCES bank_accounts(id),
    secret_ref             TEXT NOT NULL UNIQUE,
    -- The key's last characters and what it allows, to recognize it by.
    key_hint               TEXT NOT NULL,
    key_kind               TEXT NOT NULL CHECK (key_kind IN ('restricted','full_access')),
    auto_sync              INTEGER NOT NULL DEFAULT 1 CHECK (auto_sync IN (0,1)),
    connected_by           INTEGER NOT NULL REFERENCES api_tokens(id),
    connected_at           TEXT NOT NULL,
    last_attempt_at        TEXT,
    last_success_at        TEXT,
    last_error             TEXT,
    -- Creation time of the newest transaction seen, in seconds since 1970.
    newest_created         INTEGER,
    -- Stripe's own balance at the last sync, and what the books expected it to be.
    stripe_balance_cents   INTEGER,
    expected_balance_cents INTEGER
);
