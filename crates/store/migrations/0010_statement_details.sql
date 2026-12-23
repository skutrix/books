-- What a bank statement says about a bank line beyond what the bank's export gave:
-- who the payment was with. Bank lines themselves stay exactly as imported.
CREATE TABLE bank_line_details (
    bank_transaction_id INTEGER PRIMARY KEY REFERENCES bank_transactions(id),
    -- The statement the details were read from.
    document_id         INTEGER NOT NULL REFERENCES documents(id),
    -- The line's date on the statement, which can differ from the export's.
    statement_date      TEXT NOT NULL,
    kind                TEXT NOT NULL,
    details             TEXT NOT NULL,
    added_by            INTEGER NOT NULL REFERENCES api_tokens(id),
    added_at            TEXT NOT NULL
);

CREATE INDEX bank_line_details_document ON bank_line_details(document_id);

CREATE TRIGGER bank_line_details_no_update BEFORE UPDATE ON bank_line_details
BEGIN SELECT RAISE(ABORT, 'statement details are immutable'); END;

CREATE TRIGGER bank_line_details_no_delete BEFORE DELETE ON bank_line_details
BEGIN SELECT RAISE(ABORT, 'statement details cannot be deleted'); END;
