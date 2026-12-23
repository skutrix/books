-- A bank line the owner keeps out of the books: a duplicate, or money that is not the company's.
-- The line itself stays as imported. Removing the row puts the line back for categorizing.
CREATE TABLE bank_exclusions (
    bank_transaction_id INTEGER PRIMARY KEY REFERENCES bank_transactions(id),
    reason              TEXT NOT NULL,
    excluded_by         INTEGER NOT NULL REFERENCES api_tokens(id),
    excluded_at         TEXT NOT NULL
);
