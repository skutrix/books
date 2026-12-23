-- aibooks schema, milestone 1.
-- Integrity rules that must never be bypassed live here as constraints and
-- triggers, so they hold no matter which code path writes to the database.

CREATE TABLE companies (
    id             INTEGER PRIMARY KEY,
    name           TEXT NOT NULL,
    entity_type    TEXT NOT NULL CHECK (entity_type IN ('c_corp','s_corp','partnership','sole_prop','llc_single','llc_multi')),
    tax_basis      TEXT NOT NULL CHECK (tax_basis IN ('cash','accrual')),
    base_currency  TEXT NOT NULL DEFAULT 'USD',
    -- Entries dated on or before this day are rejected.
    locked_through TEXT,
    created_at     TEXT NOT NULL
);

-- Every write is stamped with the token that made it; tokens are the actors.
CREATE TABLE api_tokens (
    id          INTEGER PRIMARY KEY,
    token_hash  TEXT NOT NULL UNIQUE,
    role        TEXT NOT NULL CHECK (role IN ('human','maker','reviewer','interactive','system')),
    label       TEXT NOT NULL,
    agent_cli   TEXT,
    agent_model TEXT,
    job_id      TEXT,
    expires_at  TEXT,
    revoked_at  TEXT,
    created_at  TEXT NOT NULL
);

-- The built-in actor for rule-driven postings. Its hash can never match a real token.
INSERT INTO api_tokens (id, token_hash, role, label, created_at)
VALUES (1, 'system', 'system', 'rules engine', strftime('%Y-%m-%dT%H:%M:%SZ','now'));

CREATE TABLE accounts (
    id         INTEGER PRIMARY KEY,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    code       TEXT NOT NULL,
    name       TEXT NOT NULL,
    type       TEXT NOT NULL CHECK (type IN ('asset','liability','equity','income','expense')),
    is_active  INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
    UNIQUE (company_id, code)
);

CREATE TABLE bank_accounts (
    id                INTEGER PRIMARY KEY,
    company_id        INTEGER NOT NULL REFERENCES companies(id),
    name              TEXT NOT NULL,
    institution       TEXT NOT NULL DEFAULT '',
    ledger_account_id INTEGER NOT NULL REFERENCES accounts(id),
    UNIQUE (company_id, name)
);

CREATE TABLE import_batches (
    id              INTEGER PRIMARY KEY,
    company_id      INTEGER NOT NULL REFERENCES companies(id),
    bank_account_id INTEGER NOT NULL REFERENCES bank_accounts(id),
    filename        TEXT NOT NULL,
    file_sha256     TEXT NOT NULL,
    row_count       INTEGER NOT NULL,
    new_count       INTEGER NOT NULL,
    duplicate_count INTEGER NOT NULL,
    imported_by     INTEGER NOT NULL REFERENCES api_tokens(id),
    imported_at     TEXT NOT NULL
);

-- Raw bank lines: evidence, never edited. positive amount = money in.
CREATE TABLE bank_transactions (
    id              INTEGER PRIMARY KEY,
    company_id      INTEGER NOT NULL REFERENCES companies(id),
    bank_account_id INTEGER NOT NULL REFERENCES bank_accounts(id),
    batch_id        INTEGER NOT NULL REFERENCES import_batches(id),
    dedup_key       TEXT NOT NULL,
    external_id     TEXT,
    posted_date     TEXT NOT NULL,
    amount_cents    INTEGER NOT NULL CHECK (amount_cents <> 0),
    description     TEXT NOT NULL,
    raw             TEXT NOT NULL,
    UNIQUE (bank_account_id, dedup_key)
);

CREATE TRIGGER bank_transactions_no_update BEFORE UPDATE ON bank_transactions
BEGIN SELECT RAISE(ABORT, 'imported bank transactions are immutable'); END;

CREATE TRIGGER bank_transactions_no_delete BEFORE DELETE ON bank_transactions
BEGIN SELECT RAISE(ABORT, 'imported bank transactions are immutable'); END;

CREATE TABLE rules (
    id          INTEGER PRIMARY KEY,
    company_id  INTEGER NOT NULL REFERENCES companies(id),
    pattern     TEXT NOT NULL,
    account_id  INTEGER NOT NULL REFERENCES accounts(id),
    memo        TEXT NOT NULL DEFAULT '',
    is_active   INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
    proposal_id INTEGER,
    created_at  TEXT NOT NULL,
    UNIQUE (company_id, pattern)
);

CREATE TABLE proposals (
    id                  INTEGER PRIMARY KEY,
    company_id          INTEGER NOT NULL REFERENCES companies(id),
    kind                TEXT NOT NULL CHECK (kind IN ('journal_entry','rule','account','journal_batch')),
    status              TEXT NOT NULL CHECK (status IN ('proposed','posted','rejected','escalated','withdrawn')),
    payload             TEXT NOT NULL,
    rationale           TEXT NOT NULL,
    bank_transaction_id INTEGER REFERENCES bank_transactions(id),
    origin_rule_id      INTEGER REFERENCES rules(id),
    revision            INTEGER NOT NULL DEFAULT 0,
    proposed_by         INTEGER NOT NULL REFERENCES api_tokens(id),
    proposed_at         TEXT NOT NULL,
    reviewed_by         INTEGER REFERENCES api_tokens(id),
    reviewed_at         TEXT,
    review_note         TEXT,
    result_entry_id     INTEGER,
    result_rule_id      INTEGER
);

CREATE INDEX proposals_by_status ON proposals (company_id, status);

-- A bank transaction can have only one proposal that is pending or posted.
CREATE UNIQUE INDEX proposals_one_live_per_bank_transaction ON proposals (bank_transaction_id)
WHERE bank_transaction_id IS NOT NULL AND status IN ('proposed','escalated','posted');

CREATE TRIGGER proposals_final_states_are_immutable BEFORE UPDATE ON proposals
WHEN OLD.status IN ('posted','withdrawn')
BEGIN SELECT RAISE(ABORT, 'posted and withdrawn proposals are immutable'); END;

CREATE TRIGGER proposals_no_delete BEFORE DELETE ON proposals
BEGIN SELECT RAISE(ABORT, 'proposals are never deleted'); END;

-- Separation of duties, enforced below the application: an agent cannot
-- review its own proposal, nor one made by the same job run.
CREATE TRIGGER proposals_no_self_review BEFORE UPDATE OF reviewed_by ON proposals
WHEN NEW.reviewed_by IS NOT NULL
 AND (SELECT role FROM api_tokens WHERE id = NEW.reviewed_by) NOT IN ('human','system')
 AND (
        NEW.reviewed_by = NEW.proposed_by
     OR (SELECT role FROM api_tokens WHERE id = NEW.reviewed_by) <> 'reviewer'
     OR EXISTS (
            SELECT 1 FROM api_tokens r, api_tokens p
            WHERE r.id = NEW.reviewed_by AND p.id = NEW.proposed_by
              AND r.job_id IS NOT NULL AND r.job_id = p.job_id)
     )
BEGIN SELECT RAISE(ABORT, 'separation of duties: this actor may not review this proposal'); END;

CREATE TABLE proposal_events (
    id          INTEGER PRIMARY KEY,
    proposal_id INTEGER NOT NULL REFERENCES proposals(id),
    at          TEXT NOT NULL,
    actor_id    INTEGER NOT NULL REFERENCES api_tokens(id),
    action      TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT ''
);

CREATE TRIGGER proposal_events_no_update BEFORE UPDATE ON proposal_events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

CREATE TRIGGER proposal_events_no_delete BEFORE DELETE ON proposal_events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

-- The ledger. Entries are written unposted, given their lines, then posted
-- in the same transaction; posting is the point where the rules are checked.
CREATE TABLE journal_entries (
    id                  INTEGER PRIMARY KEY,
    company_id          INTEGER NOT NULL REFERENCES companies(id),
    seq                 INTEGER,
    entry_date          TEXT NOT NULL,
    memo                TEXT NOT NULL DEFAULT '',
    proposal_id         INTEGER REFERENCES proposals(id),
    bank_transaction_id INTEGER REFERENCES bank_transactions(id),
    reverses_entry_id   INTEGER REFERENCES journal_entries(id),
    posted              INTEGER NOT NULL DEFAULT 0 CHECK (posted IN (0,1)),
    posted_at           TEXT,
    posted_by           INTEGER REFERENCES api_tokens(id),
    prev_hash           TEXT,
    hash                TEXT,
    UNIQUE (company_id, seq)
);

-- Amounts are signed: debit positive, credit negative.
CREATE TABLE journal_lines (
    id           INTEGER PRIMARY KEY,
    entry_id     INTEGER NOT NULL REFERENCES journal_entries(id),
    line_no      INTEGER NOT NULL,
    account_id   INTEGER NOT NULL REFERENCES accounts(id),
    amount_cents INTEGER NOT NULL CHECK (amount_cents <> 0),
    memo         TEXT NOT NULL DEFAULT '',
    UNIQUE (entry_id, line_no)
);

CREATE INDEX journal_lines_by_account ON journal_lines (account_id);

CREATE TRIGGER journal_entries_insert_unposted BEFORE INSERT ON journal_entries
WHEN NEW.posted <> 0
BEGIN SELECT RAISE(ABORT, 'entries must be inserted unposted and then posted'); END;

CREATE TRIGGER journal_entries_posted_are_immutable BEFORE UPDATE ON journal_entries
WHEN OLD.posted = 1
BEGIN SELECT RAISE(ABORT, 'posted journal entries are immutable; post a reversal instead'); END;

CREATE TRIGGER journal_entries_posted_no_delete BEFORE DELETE ON journal_entries
WHEN OLD.posted = 1
BEGIN SELECT RAISE(ABORT, 'posted journal entries are immutable; post a reversal instead'); END;

CREATE TRIGGER journal_entries_check_on_post BEFORE UPDATE ON journal_entries
WHEN OLD.posted = 0 AND NEW.posted = 1
BEGIN
    SELECT RAISE(ABORT, 'posting requires seq, hash, posted_at and posted_by')
    WHERE NEW.seq IS NULL OR NEW.hash IS NULL OR NEW.prev_hash IS NULL OR NEW.posted_at IS NULL OR NEW.posted_by IS NULL;

    SELECT RAISE(ABORT, 'an entry cannot change company or date when posted')
    WHERE NEW.company_id <> OLD.company_id OR NEW.entry_date <> OLD.entry_date;

    SELECT RAISE(ABORT, 'a journal entry needs at least two lines')
    WHERE (SELECT COUNT(*) FROM journal_lines WHERE entry_id = NEW.id) < 2;

    SELECT RAISE(ABORT, 'journal entry does not balance')
    WHERE (SELECT COALESCE(SUM(amount_cents), 0) FROM journal_lines WHERE entry_id = NEW.id) <> 0;

    SELECT RAISE(ABORT, 'journal entry uses an account that is inactive or belongs to another company')
    WHERE EXISTS (
        SELECT 1 FROM journal_lines l JOIN accounts a ON a.id = l.account_id
        WHERE l.entry_id = NEW.id AND (a.company_id <> NEW.company_id OR a.is_active = 0));

    SELECT RAISE(ABORT, 'the period is locked for this entry date')
    WHERE EXISTS (
        SELECT 1 FROM companies c
        WHERE c.id = NEW.company_id AND c.locked_through IS NOT NULL AND NEW.entry_date <= c.locked_through);

    SELECT RAISE(ABORT, 'journal sequence must continue from the previous entry')
    WHERE NEW.seq <> (SELECT COALESCE(MAX(seq), 0) + 1 FROM journal_entries WHERE company_id = NEW.company_id AND posted = 1);
END;

CREATE TRIGGER journal_lines_no_insert_after_post BEFORE INSERT ON journal_lines
WHEN (SELECT posted FROM journal_entries WHERE id = NEW.entry_id) = 1
BEGIN SELECT RAISE(ABORT, 'posted journal entries are immutable; post a reversal instead'); END;

CREATE TRIGGER journal_lines_no_update BEFORE UPDATE ON journal_lines
BEGIN SELECT RAISE(ABORT, 'journal lines are never edited'); END;

CREATE TRIGGER journal_lines_no_delete_after_post BEFORE DELETE ON journal_lines
WHEN (SELECT posted FROM journal_entries WHERE id = OLD.entry_id) = 1
BEGIN SELECT RAISE(ABORT, 'posted journal entries are immutable; post a reversal instead'); END;
