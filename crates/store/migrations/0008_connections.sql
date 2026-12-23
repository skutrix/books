-- Connections are no longer particular to Stripe: any source with an API
-- connector keeps its sync state here. Credentials stay in the operating
-- system's secret store under `secret_ref`, never in the books.
CREATE TABLE connections (
    bank_account_id        INTEGER PRIMARY KEY REFERENCES bank_accounts(id),
    secret_ref             TEXT NOT NULL UNIQUE,
    -- What the owner can recognize the credentials by, such as "restricted key ending 4242".
    credential_hint        TEXT NOT NULL,
    -- Something the owner should know about the credentials, such as that they allow too much.
    credential_warning     TEXT,
    auto_sync              INTEGER NOT NULL DEFAULT 1 CHECK (auto_sync IN (0,1)),
    connected_by           INTEGER NOT NULL REFERENCES api_tokens(id),
    connected_at           TEXT NOT NULL,
    last_attempt_at        TEXT,
    last_success_at        TEXT,
    last_error             TEXT,
    -- Where the next sync resumes, in the connector's own terms.
    cursor                 TEXT,
    -- The source's own balance at the last sync, where it reports one, and what the books expected.
    remote_balance_cents   INTEGER,
    expected_balance_cents INTEGER
);

INSERT INTO connections (bank_account_id, secret_ref, credential_hint, credential_warning, auto_sync, connected_by, connected_at,
                         last_attempt_at, last_success_at, last_error, cursor, remote_balance_cents, expected_balance_cents)
SELECT bank_account_id, secret_ref,
       CASE key_kind WHEN 'restricted' THEN 'restricted key ending ' ELSE 'full-access key ending ' END || replace(key_hint, '…', ''),
       CASE key_kind WHEN 'full_access' THEN 'This key can move money in your Stripe account. Replace it with a restricted, read-only key.' END,
       auto_sync, connected_by, connected_at, last_attempt_at, last_success_at, last_error,
       CAST(newest_created AS TEXT), stripe_balance_cents, expected_balance_cents
FROM stripe_connections;

DROP TABLE stripe_connections;

-- Which feeds exist is decided by the connectors in the code, not by a list here.
ALTER TABLE bank_accounts ADD COLUMN feed_open TEXT NOT NULL DEFAULT 'bank';
UPDATE bank_accounts SET feed_open = feed;
ALTER TABLE bank_accounts DROP COLUMN feed;
ALTER TABLE bank_accounts RENAME COLUMN feed_open TO feed;
