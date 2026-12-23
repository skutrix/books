-- Document intake: what the rules read from each document, matching to records, search,
-- and which records are expected to have a document at all.

-- 'yes': a financial document. 'unclear': someone has to look (a scan, a photo, odd text).
-- 'no': looked at and set aside; kept, but out of matching and out of the way.
ALTER TABLE documents ADD COLUMN financial TEXT NOT NULL DEFAULT 'yes' CHECK (financial IN ('yes','unclear','no'));
-- Every amount and date printed in the document, as JSON. NULL until it has been read.
ALTER TABLE documents ADD COLUMN facts TEXT;
-- A document attached to nothing is tried against new records through this day.
ALTER TABLE documents ADD COLUMN match_until TEXT;
-- When a person or an agent last looked at it and said what it is.
ALTER TABLE documents ADD COLUMN checked_at TEXT;
ALTER TABLE documents ADD COLUMN checked_by INTEGER REFERENCES api_tokens(id);

-- Files that were offered and turned away. The file itself is not kept.
CREATE TABLE document_rejections (
    id            INTEGER PRIMARY KEY,
    company_id    INTEGER NOT NULL REFERENCES companies(id),
    filename      TEXT NOT NULL,
    sha256        TEXT NOT NULL DEFAULT '',
    size_bytes    INTEGER NOT NULL,
    source        TEXT NOT NULL,
    source_detail TEXT NOT NULL DEFAULT '',
    -- 'duplicate', 'not_financial' or 'unsupported'.
    cause         TEXT NOT NULL,
    reason        TEXT NOT NULL,
    -- For a duplicate, the document already kept.
    document_id   INTEGER REFERENCES documents(id),
    rejected_by   INTEGER NOT NULL REFERENCES api_tokens(id),
    rejected_at   TEXT NOT NULL
);
CREATE INDEX document_rejections_by_company ON document_rejections (company_id, id);

-- Search by words. The row id is the document's id.
CREATE VIRTUAL TABLE document_index USING fts5(filename, title, counterparty, body, tokenize = 'unicode61 remove_diacritics 2');

-- Search by likeness. `embedder` names what made the vector, so vectors of another kind are rebuilt, not compared.
CREATE TABLE document_vectors (
    document_id INTEGER PRIMARY KEY REFERENCES documents(id),
    embedder    TEXT NOT NULL,
    vector      BLOB NOT NULL
);

-- Whether postings to an account are expected to have a document behind them.
-- NULL leaves it to the general rule: expenses do, except fees, interest and the like.
ALTER TABLE accounts ADD COLUMN needs_document INTEGER CHECK (needs_document IN (0,1));

-- An entry the owner has said needs no document, and why.
CREATE TABLE document_waivers (
    id         INTEGER PRIMARY KEY,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    entry_id   INTEGER NOT NULL REFERENCES journal_entries(id),
    note       TEXT NOT NULL,
    waived_by  INTEGER NOT NULL REFERENCES api_tokens(id),
    waived_at  TEXT NOT NULL,
    removed_at TEXT
);
CREATE UNIQUE INDEX document_waivers_active ON document_waivers (entry_id) WHERE removed_at IS NULL;
