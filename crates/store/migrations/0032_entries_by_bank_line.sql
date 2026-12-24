-- The entry that books a bank line is looked up for every line of a list. Without this, each look reads the whole journal.
CREATE INDEX journal_entries_by_bank_line ON journal_entries (bank_transaction_id);
