-- What the owner tells the fetch job about one vendor: which account to continue with, where its invoices are.
CREATE TABLE fetch_notes (
    company_id INTEGER NOT NULL REFERENCES companies(id),
    vendor     TEXT NOT NULL,
    note       TEXT NOT NULL,
    set_by     INTEGER NOT NULL REFERENCES api_tokens(id),
    set_at     TEXT NOT NULL,
    PRIMARY KEY (company_id, vendor)
);
