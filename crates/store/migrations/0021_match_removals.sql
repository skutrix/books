-- Links between bank lines and entries that the owner removed, kept so a removal can be undone
-- and so the line can say what it used to be linked to.
CREATE TABLE bank_match_removals (
    id                  INTEGER PRIMARY KEY,
    bank_transaction_id INTEGER NOT NULL REFERENCES bank_transactions(id),
    entry_id            INTEGER NOT NULL REFERENCES journal_entries(id),
    note                TEXT NOT NULL DEFAULT '',
    removed_by          INTEGER NOT NULL REFERENCES api_tokens(id),
    removed_at          TEXT NOT NULL
);
CREATE INDEX bank_match_removals_line ON bank_match_removals (bank_transaction_id);
