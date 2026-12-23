-- Vendor statements are read again so that the balance each one ends with is recorded:
-- that balance is what the next payment to the vendor settles.
UPDATE documents SET facts = NULL WHERE kind = 'billing_statement';

-- Deleting a document. The owner may delete one, with a reason: a file added by mistake, or one that is not the
-- company's. The file, its text and its rows go; what it was, what it was attached to and its history stay here.
CREATE TABLE document_deletions (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    document_id  INTEGER NOT NULL,
    sha256       TEXT NOT NULL,
    filename     TEXT NOT NULL,
    -- The document as it stood: description, attachments and history, as JSON. The text of the file is not kept.
    record       TEXT NOT NULL,
    note         TEXT NOT NULL,
    deleted_by   INTEGER NOT NULL REFERENCES api_tokens(id),
    deleted_at   TEXT NOT NULL
);
CREATE INDEX document_deletions_by_document ON document_deletions (document_id);

CREATE TRIGGER document_deletions_no_update BEFORE UPDATE ON document_deletions
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;
CREATE TRIGGER document_deletions_no_delete BEFORE DELETE ON document_deletions
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

-- Rows of a document go only once its deletion is on record.
DROP TRIGGER documents_no_delete;
CREATE TRIGGER documents_no_delete BEFORE DELETE ON documents
WHEN NOT EXISTS (SELECT 1 FROM document_deletions x WHERE x.document_id = OLD.id AND x.sha256 = OLD.sha256)
BEGIN SELECT RAISE(ABORT, 'a document is deleted only by its owner, with a reason on record'); END;

DROP TRIGGER document_events_no_delete;
CREATE TRIGGER document_events_no_delete BEFORE DELETE ON document_events
WHEN NOT EXISTS (SELECT 1 FROM document_deletions x WHERE x.document_id = OLD.document_id)
BEGIN SELECT RAISE(ABORT, 'the audit trail is append-only'); END;

DROP TRIGGER document_links_no_delete;
CREATE TRIGGER document_links_no_delete BEFORE DELETE ON document_links
WHEN NOT EXISTS (SELECT 1 FROM document_deletions x WHERE x.document_id = OLD.document_id)
BEGIN SELECT RAISE(ABORT, 'evidence links are never deleted'); END;
