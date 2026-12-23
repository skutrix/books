-- Documents kept as evidence: statements, invoices, receipts. The file itself
-- is stored beside the database under documents/, named by its SHA-256, and
-- never changes; this table says what each file is and where it came from.
CREATE TABLE documents (
    id              INTEGER PRIMARY KEY,
    company_id      INTEGER NOT NULL REFERENCES companies(id),
    sha256          TEXT NOT NULL,
    filename        TEXT NOT NULL,
    media_type      TEXT NOT NULL,
    size_bytes      INTEGER NOT NULL,
    -- How it arrived: 'upload' by a person, 'agent' through a tool, 'fetch' by a fetching job.
    source          TEXT NOT NULL,
    -- Where exactly: a web address, a folder, a note.
    source_detail   TEXT NOT NULL DEFAULT '',
    added_by        INTEGER NOT NULL REFERENCES api_tokens(id),
    added_at        TEXT NOT NULL,
    -- The text inside the file, read without a model. NULL for a scan or photo.
    text            TEXT,
    -- What the document is. These describe the file and may be corrected.
    kind            TEXT NOT NULL DEFAULT 'other',
    title           TEXT NOT NULL DEFAULT '',
    counterparty    TEXT NOT NULL DEFAULT '',
    document_date   TEXT,
    period_start    TEXT,
    period_end      TEXT,
    amount_cents    INTEGER,
    bank_account_id INTEGER REFERENCES bank_accounts(id),
    UNIQUE (company_id, sha256)
);

CREATE TRIGGER documents_no_delete BEFORE DELETE ON documents
BEGIN SELECT RAISE(ABORT, 'documents are never deleted'); END;

CREATE TRIGGER documents_file_is_immutable BEFORE UPDATE ON documents
WHEN NEW.sha256 <> OLD.sha256 OR NEW.company_id <> OLD.company_id OR NEW.size_bytes <> OLD.size_bytes OR NEW.media_type <> OLD.media_type
  OR NEW.filename <> OLD.filename OR NEW.source <> OLD.source OR NEW.source_detail <> OLD.source_detail
  OR NEW.added_by <> OLD.added_by OR NEW.added_at <> OLD.added_at OR NEW.text IS NOT OLD.text
BEGIN SELECT RAISE(ABORT, 'a stored document and its origin cannot be changed'); END;

-- Every correction to what a document is said to be.
CREATE TABLE document_events (
    id          INTEGER PRIMARY KEY,
    document_id INTEGER NOT NULL REFERENCES documents(id),
    at          TEXT NOT NULL,
    actor_id    INTEGER NOT NULL REFERENCES api_tokens(id),
    action      TEXT NOT NULL,
    note        TEXT NOT NULL DEFAULT ''
);

CREATE TRIGGER document_events_no_update BEFORE UPDATE ON document_events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;
CREATE TRIGGER document_events_no_delete BEFORE DELETE ON document_events
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

-- A document attached to a bank line or a journal entry as its evidence.
-- A link is never deleted: taking one off records who did and why.
CREATE TABLE document_links (
    id                  INTEGER PRIMARY KEY,
    document_id         INTEGER NOT NULL REFERENCES documents(id),
    entry_id            INTEGER REFERENCES journal_entries(id),
    bank_transaction_id INTEGER REFERENCES bank_transactions(id),
    note                TEXT NOT NULL DEFAULT '',
    linked_by           INTEGER NOT NULL REFERENCES api_tokens(id),
    linked_at           TEXT NOT NULL,
    removed_by          INTEGER REFERENCES api_tokens(id),
    removed_at          TEXT,
    removed_note        TEXT,
    CHECK ((entry_id IS NULL) <> (bank_transaction_id IS NULL))
);

CREATE UNIQUE INDEX document_links_one_live_per_entry ON document_links (document_id, entry_id)
WHERE entry_id IS NOT NULL AND removed_at IS NULL;
CREATE UNIQUE INDEX document_links_one_live_per_bank_line ON document_links (document_id, bank_transaction_id)
WHERE bank_transaction_id IS NOT NULL AND removed_at IS NULL;
CREATE INDEX document_links_by_entry ON document_links (entry_id);
CREATE INDEX document_links_by_bank_line ON document_links (bank_transaction_id);

CREATE TRIGGER document_links_no_delete BEFORE DELETE ON document_links
BEGIN SELECT RAISE(ABORT, 'evidence links are never deleted'); END;

CREATE TRIGGER document_links_only_removal BEFORE UPDATE ON document_links
WHEN OLD.removed_at IS NOT NULL OR NEW.removed_at IS NULL OR NEW.document_id <> OLD.document_id
  OR NEW.entry_id IS NOT OLD.entry_id OR NEW.bank_transaction_id IS NOT OLD.bank_transaction_id
  OR NEW.note <> OLD.note OR NEW.linked_by <> OLD.linked_by OR NEW.linked_at <> OLD.linked_at
BEGIN SELECT RAISE(ABORT, 'an evidence link can only be marked as removed, once'); END;
