-- Mailboxes the app reads invoices and receipts from. The password is in the
-- operating system's secret store under `secret_ref`, never here.
CREATE TABLE mailboxes (
    id              INTEGER PRIMARY KEY,
    company_id      INTEGER NOT NULL REFERENCES companies(id),
    address         TEXT NOT NULL,
    host            TEXT NOT NULL,
    port            INTEGER NOT NULL,
    -- Mail before this day is never looked at.
    since           TEXT NOT NULL,
    secret_ref      TEXT NOT NULL UNIQUE,
    auto_check      INTEGER NOT NULL DEFAULT 1 CHECK (auto_check IN (0,1)),
    connected_by    INTEGER NOT NULL REFERENCES api_tokens(id),
    connected_at    TEXT NOT NULL,
    last_attempt_at TEXT,
    last_success_at TEXT,
    last_error      TEXT,
    -- Where the next check resumes: the folder's validity number and the last message read.
    cursor          TEXT,
    -- What the last check that succeeded did, as JSON.
    last_summary    TEXT,
    UNIQUE (company_id, address)
);

-- The messages a document was taken from. Messages nothing was taken from leave no trace.
CREATE TABLE mailbox_messages (
    id          INTEGER PRIMARY KEY,
    mailbox_id  INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    message_id  TEXT NOT NULL,
    sender      TEXT NOT NULL,
    subject     TEXT NOT NULL,
    sent_at     TEXT,
    -- What was taken, in words.
    taken       TEXT NOT NULL,
    checked_at  TEXT NOT NULL
);
CREATE INDEX mailbox_messages_by_mailbox ON mailbox_messages (mailbox_id, id);
