-- Whether a document says that nothing was due on it, so that no payment will ever come for it.
-- NULL: not yet asked. Documents kept before this are read once more when the books are opened.
ALTER TABLE documents ADD COLUMN nothing_due INTEGER;
