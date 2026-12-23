-- Payment platforms: what each imported line is, and the accounts the owner chose for booking them.
-- Vendors: who the company buys from, and how their documents are fetched.

-- `sale`, `refund`, `fee`, `tax`, `payout` or `adjustment` for a line of a payment platform; empty for a bank's.
ALTER TABLE bank_transactions ADD COLUMN kind TEXT;

-- Stripe lines imported before this say what they are in their first words. Nothing the import read is changed.
DROP TRIGGER bank_transactions_no_update;
UPDATE bank_transactions SET kind = CASE
        WHEN external_id LIKE '%:fee' OR description LIKE 'Stripe fee:%' THEN 'fee'
        WHEN description LIKE 'Charge:%' OR description LIKE 'Payment:%' THEN 'sale'
        WHEN description LIKE 'Refund:%' OR description LIKE 'Payment refund:%' THEN 'refund'
        WHEN description LIKE 'Payout:%' OR description LIKE 'Transfer:%' THEN 'payout'
        ELSE 'adjustment' END
 WHERE bank_account_id IN (SELECT id FROM bank_accounts WHERE feed = 'stripe');
CREATE TRIGGER bank_transactions_no_update BEFORE UPDATE ON bank_transactions
BEGIN SELECT RAISE(ABORT, 'imported bank transactions are immutable'); END;

-- A platform the owner has set up. Its clearing account is the ledger account of the imported account.
CREATE TABLE platform_settings (
    bank_account_id INTEGER PRIMARY KEY REFERENCES bank_accounts(id),
    -- Activity before this day is left out, because the books already have it or begin later.
    start_date      TEXT,
    -- The platform's own choices, as a JSON object of text values.
    options         TEXT NOT NULL DEFAULT '{}',
    set_by          INTEGER NOT NULL REFERENCES api_tokens(id),
    set_at          TEXT NOT NULL
);

CREATE TABLE platform_accounts (
    bank_account_id INTEGER NOT NULL REFERENCES platform_settings(bank_account_id),
    role            TEXT NOT NULL,
    account_id      INTEGER NOT NULL REFERENCES accounts(id),
    PRIMARY KEY (bank_account_id, role)
);

CREATE TABLE vendors (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    name         TEXT NOT NULL COLLATE NOCASE,
    -- The page where the vendor's documents are, and how to find them there. Only the owner sets these,
    -- because an assistant opens the page in the owner's browser.
    website      TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    -- The account its expenses usually go to.
    account_id   INTEGER REFERENCES accounts(id),
    created_by   INTEGER NOT NULL REFERENCES api_tokens(id),
    created_at   TEXT NOT NULL,
    UNIQUE (company_id, name)
);

-- Other names it goes by, on invoices and in the bank's words.
CREATE TABLE vendor_names (
    vendor_id  INTEGER NOT NULL REFERENCES vendors(id) ON DELETE CASCADE,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    name       TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY (company_id, name)
);
CREATE INDEX vendor_names_by_vendor ON vendor_names (vendor_id);

-- A vendor whose documents come through its API. The credentials are in the operating system's secret store.
CREATE TABLE vendor_connections (
    vendor_id          INTEGER PRIMARY KEY REFERENCES vendors(id),
    service            TEXT NOT NULL,
    secret_ref         TEXT NOT NULL UNIQUE,
    credential_hint    TEXT NOT NULL,
    credential_warning TEXT,
    auto_check         INTEGER NOT NULL DEFAULT 1,
    connected_by       INTEGER NOT NULL REFERENCES api_tokens(id),
    connected_at       TEXT NOT NULL,
    last_attempt_at    TEXT,
    last_success_at    TEXT,
    last_error         TEXT,
    -- What the last check brought, as JSON.
    last_summary       TEXT
);

-- What was already taken from a vendor, by the vendor's own id, so that it is not downloaded again.
CREATE TABLE vendor_documents (
    vendor_id   INTEGER NOT NULL REFERENCES vendors(id) ON DELETE CASCADE,
    remote_id   TEXT NOT NULL,
    document_id INTEGER,
    taken_at    TEXT NOT NULL,
    PRIMARY KEY (vendor_id, remote_id)
);
