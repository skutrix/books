-- Agent jobs run by the harness.

CREATE TABLE job_settings (
    company_id       INTEGER NOT NULL REFERENCES companies(id),
    job_key          TEXT NOT NULL CHECK (job_key IN ('categorize','review')),
    -- When on, the scheduler starts the job whenever work is waiting.
    auto             INTEGER NOT NULL DEFAULT 0 CHECK (auto IN (0,1)),
    cli              TEXT NOT NULL DEFAULT 'claude',
    -- NULL means the CLI's own default model.
    model            TEXT,
    cooldown_minutes INTEGER NOT NULL DEFAULT 15 CHECK (cooldown_minutes >= 1),
    timeout_minutes  INTEGER NOT NULL DEFAULT 15 CHECK (timeout_minutes BETWEEN 1 AND 120),
    PRIMARY KEY (company_id, job_key)
);

CREATE TABLE job_runs (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    job_key      TEXT NOT NULL CHECK (job_key IN ('categorize','review')),
    role         TEXT NOT NULL CHECK (role IN ('maker','reviewer')),
    trigger      TEXT NOT NULL CHECK (trigger IN ('manual','auto','requested')),
    requested_by INTEGER REFERENCES api_tokens(id),
    status       TEXT NOT NULL CHECK (status IN ('queued','running','succeeded','failed','timed_out')),
    cli          TEXT NOT NULL,
    model        TEXT,
    -- The single-use token minted for this run; revoked when the run ends.
    token_id     INTEGER REFERENCES api_tokens(id),
    queued_at    TEXT NOT NULL,
    started_at   TEXT,
    finished_at  TEXT,
    exit_code    INTEGER,
    -- Items waiting for this job before and after the run.
    work_before  INTEGER,
    work_after   INTEGER,
    summary      TEXT,
    error        TEXT,
    transcript   TEXT
);

CREATE INDEX job_runs_by_company ON job_runs (company_id, id);

-- A job cannot be queued twice or run twice at once.
CREATE UNIQUE INDEX job_runs_one_active ON job_runs (company_id, job_key)
WHERE status IN ('queued','running');
