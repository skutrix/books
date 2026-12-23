-- Jobs are named in code from here on, so that adding one needs no table change.
CREATE TABLE job_settings_new (
    company_id       INTEGER NOT NULL REFERENCES companies(id),
    job_key          TEXT NOT NULL,
    auto             INTEGER NOT NULL DEFAULT 0 CHECK (auto IN (0,1)),
    cli              TEXT NOT NULL DEFAULT 'claude',
    model            TEXT,
    cooldown_minutes INTEGER NOT NULL DEFAULT 15 CHECK (cooldown_minutes >= 1),
    timeout_minutes  INTEGER NOT NULL DEFAULT 15 CHECK (timeout_minutes BETWEEN 1 AND 120),
    effort           TEXT,
    PRIMARY KEY (company_id, job_key)
);
INSERT INTO job_settings_new (company_id, job_key, auto, cli, model, cooldown_minutes, timeout_minutes, effort)
    SELECT company_id, job_key, auto, cli, model, cooldown_minutes, timeout_minutes, effort FROM job_settings;
DROP TABLE job_settings;
ALTER TABLE job_settings_new RENAME TO job_settings;

CREATE TABLE job_runs_new (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    job_key      TEXT NOT NULL,
    role         TEXT NOT NULL CHECK (role IN ('maker','reviewer')),
    trigger      TEXT NOT NULL CHECK (trigger IN ('manual','auto','requested')),
    requested_by INTEGER REFERENCES api_tokens(id),
    status       TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','timed_out')),
    cli          TEXT NOT NULL,
    model        TEXT,
    token_id     INTEGER REFERENCES api_tokens(id),
    queued_at    TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    exit_code    INTEGER,
    work_before  INTEGER,
    work_after   INTEGER,
    summary      TEXT,
    error        TEXT,
    transcript   TEXT,
    effort       TEXT
);
INSERT INTO job_runs_new (id, company_id, job_key, role, trigger, requested_by, status, cli, model, token_id, queued_at, started_at, finished_at,
                          exit_code, work_before, work_after, summary, error, transcript, effort)
    SELECT id, company_id, job_key, role, trigger, requested_by, status, cli, model, token_id, queued_at, started_at, finished_at,
           exit_code, work_before, work_after, summary, error, transcript, effort FROM job_runs;
DROP TABLE job_runs;
ALTER TABLE job_runs_new RENAME TO job_runs;
CREATE INDEX job_runs_by_company ON job_runs (company_id, id);
CREATE UNIQUE INDEX job_runs_one_active ON job_runs (company_id, job_key) WHERE status IN ('queued','running');

-- Where each statement that has been read stands against the books.
CREATE TABLE statement_reconciliations (
    document_id       INTEGER PRIMARY KEY REFERENCES documents(id),
    company_id        INTEGER NOT NULL REFERENCES companies(id),
    bank_account_id   INTEGER NOT NULL REFERENCES bank_accounts(id),
    period_start      TEXT NOT NULL,
    period_end        TEXT NOT NULL,
    closing_cents     INTEGER NOT NULL,
    -- open: the books disagree and nobody has dealt with it. waiting: an agent proposed a fix that awaits review.
    -- escalated: the owner must look. reconciled: the books agree.
    status            TEXT NOT NULL CHECK (status IN ('open','waiting','escalated','reconciled')),
    -- Statement balance less what the books expect, when last checked.
    difference_cents  INTEGER NOT NULL DEFAULT 0,
    -- How many times an agent has tried to fix it since it was last opened.
    attempts          INTEGER NOT NULL DEFAULT 0,
    -- What the agent found, in its words, for the owner.
    explanation       TEXT NOT NULL DEFAULT '',
    reconciliation_id INTEGER REFERENCES reconciliations(id),
    updated_at        TEXT NOT NULL
);

CREATE INDEX statement_reconciliations_by_account ON statement_reconciliations (bank_account_id, period_end);

INSERT INTO statement_reconciliations (document_id, company_id, bank_account_id, period_start, period_end, closing_cents, status, reconciliation_id, updated_at)
    SELECT d.id, d.company_id, d.bank_account_id, d.period_start, d.period_end, d.amount_cents,
           CASE WHEN r.id IS NULL THEN 'open' ELSE 'reconciled' END, r.id, d.added_at
    FROM documents d
    LEFT JOIN reconciliations r ON r.bank_account_id = d.bank_account_id AND r.statement_date = d.period_end AND r.statement_balance_cents = d.amount_cents
    WHERE d.kind = 'statement' AND d.bank_account_id IS NOT NULL AND d.period_start IS NOT NULL AND d.period_end IS NOT NULL AND d.amount_cents IS NOT NULL
    GROUP BY d.id;
