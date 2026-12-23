-- An entry can be reversed only once.
CREATE UNIQUE INDEX journal_entries_one_reversal ON journal_entries (reverses_entry_id)
WHERE reverses_entry_id IS NOT NULL;
