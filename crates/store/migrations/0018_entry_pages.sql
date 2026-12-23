-- Who an entry paid or was paid by. The ledger itself is never edited, so the
-- payee is kept beside it as a log: the newest row for an entry is the one in force.
CREATE TABLE entry_payees (
    id       INTEGER PRIMARY KEY,
    entry_id INTEGER NOT NULL REFERENCES journal_entries(id),
    payee    TEXT NOT NULL,
    set_by   INTEGER NOT NULL REFERENCES api_tokens(id),
    set_at   TEXT NOT NULL
);
CREATE INDEX entry_payees_by_entry ON entry_payees (entry_id);

CREATE TRIGGER entry_payees_no_update BEFORE UPDATE ON entry_payees
BEGIN SELECT RAISE(ABORT, 'a payee is set again, never edited'); END;
CREATE TRIGGER entry_payees_no_delete BEFORE DELETE ON entry_payees
BEGIN SELECT RAISE(ABORT, 'the record of payees is never deleted'); END;

-- A correction reverses an entry and posts a replacement. The replacement names the entry it corrects.
ALTER TABLE journal_entries ADD COLUMN corrects_entry_id INTEGER REFERENCES journal_entries(id);
CREATE UNIQUE INDEX journal_entries_one_correction ON journal_entries (corrects_entry_id)
WHERE corrects_entry_id IS NOT NULL;
