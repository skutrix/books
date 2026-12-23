-- What kind of file an account's lines come from.
ALTER TABLE bank_accounts ADD COLUMN feed TEXT NOT NULL DEFAULT 'bank' CHECK (feed IN ('bank','stripe'));

-- A bank line that is already in the ledger: it is linked to the posted entry
-- instead of getting an entry of its own. Used for history brought over from
-- another system and for transfers between two imported accounts.
CREATE TABLE bank_matches (
    bank_transaction_id INTEGER PRIMARY KEY REFERENCES bank_transactions(id),
    entry_id            INTEGER NOT NULL REFERENCES journal_entries(id),
    bank_account_id     INTEGER NOT NULL REFERENCES bank_accounts(id),
    matched_by          INTEGER NOT NULL REFERENCES api_tokens(id),
    matched_at          TEXT NOT NULL,
    note                TEXT NOT NULL DEFAULT '',
    -- One entry accounts for at most one line of a given bank account.
    UNIQUE (entry_id, bank_account_id)
);

CREATE TRIGGER bank_matches_no_update BEFORE UPDATE ON bank_matches
BEGIN SELECT RAISE(ABORT, 'a match is removed and made again, never edited'); END;

-- A statement balance that the books were shown to agree with.
CREATE TABLE reconciliations (
    id                      INTEGER PRIMARY KEY,
    company_id              INTEGER NOT NULL REFERENCES companies(id),
    bank_account_id         INTEGER NOT NULL REFERENCES bank_accounts(id),
    statement_date          TEXT NOT NULL,
    statement_balance_cents INTEGER NOT NULL,
    ledger_balance_cents    INTEGER NOT NULL,
    note                    TEXT NOT NULL DEFAULT '',
    recorded_by             INTEGER NOT NULL REFERENCES api_tokens(id),
    recorded_at             TEXT NOT NULL
);

CREATE TRIGGER reconciliations_no_update BEFORE UPDATE ON reconciliations
BEGIN SELECT RAISE(ABORT, 'reconciliations are a record and are never edited'); END;

CREATE TRIGGER reconciliations_no_delete BEFORE DELETE ON reconciliations
BEGIN SELECT RAISE(ABORT, 'reconciliations are a record and are never deleted'); END;
