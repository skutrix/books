-- Links with which a customer pays an invoice through a payment service, such as Stripe. Off until the owner turns it on.

-- The credentials are in the operating system's secret store, under secret_ref. They are not the ones that read the account.
CREATE TABLE pay_connections (
    company_id      INTEGER PRIMARY KEY REFERENCES companies(id),
    -- The account in the books that the service's money arrives in, which also says which service it is.
    bank_account_id INTEGER NOT NULL REFERENCES bank_accounts(id),
    secret_ref      TEXT NOT NULL UNIQUE,
    credential_hint TEXT NOT NULL,
    connected_by    INTEGER NOT NULL REFERENCES api_tokens(id),
    connected_at    TEXT NOT NULL
);

CREATE TABLE pay_links (
    id              INTEGER PRIMARY KEY,
    invoice_id      INTEGER NOT NULL REFERENCES invoices(id),
    bank_account_id INTEGER NOT NULL REFERENCES bank_accounts(id),
    -- The service's name for it, by which it is closed.
    external_id     TEXT NOT NULL,
    url             TEXT NOT NULL CHECK (url LIKE 'https://%'),
    amount_cents    INTEGER NOT NULL CHECK (amount_cents > 0),
    -- Whether the PDF that is kept with the invoice shows it.
    on_pdf          INTEGER NOT NULL CHECK (on_pdf IN (0,1)),
    created_by      INTEGER NOT NULL REFERENCES api_tokens(id),
    created_at      TEXT NOT NULL,
    -- Set once the service no longer takes money for it.
    closed_at       TEXT,
    UNIQUE (bank_account_id, external_id)
);
-- With two open links, an invoice could be paid twice.
CREATE UNIQUE INDEX pay_links_one_open ON pay_links (invoice_id) WHERE closed_at IS NULL;
CREATE INDEX pay_links_by_invoice ON pay_links (invoice_id);

CREATE TRIGGER pay_links_for_issued_invoices BEFORE INSERT ON pay_links
WHEN NOT EXISTS (SELECT 1 FROM invoices i JOIN bank_accounts b ON b.company_id = i.company_id
                 WHERE i.id = NEW.invoice_id AND b.id = NEW.bank_account_id AND i.issued_at IS NOT NULL AND i.voided_at IS NULL)
BEGIN SELECT RAISE(ABORT, 'only an issued invoice of the same company can have a payment link'); END;
CREATE TRIGGER pay_links_only_close BEFORE UPDATE ON pay_links
WHEN OLD.closed_at IS NOT NULL OR NEW.closed_at IS NULL OR NEW.id IS NOT OLD.id OR NEW.invoice_id IS NOT OLD.invoice_id OR NEW.bank_account_id IS NOT OLD.bank_account_id
  OR NEW.external_id IS NOT OLD.external_id OR NEW.url IS NOT OLD.url OR NEW.amount_cents IS NOT OLD.amount_cents OR NEW.on_pdf IS NOT OLD.on_pdf
  OR NEW.created_by IS NOT OLD.created_by OR NEW.created_at IS NOT OLD.created_at
BEGIN SELECT RAISE(ABORT, 'a payment link is only ever closed'); END;
CREATE TRIGGER pay_links_no_delete BEFORE DELETE ON pay_links
BEGIN SELECT RAISE(ABORT, 'payment links are kept, because payments are recognized by them'); END;
