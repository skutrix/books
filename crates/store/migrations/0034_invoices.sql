-- Invoices to customers, credit notes, and what was paid on them.
-- Whether an invoice is paid is never stored: it follows from the payments and credit notes that still count.

CREATE TABLE customers (
    id         INTEGER PRIMARY KEY,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    name       TEXT NOT NULL COLLATE NOCASE,
    email      TEXT NOT NULL DEFAULT '',
    phone      TEXT NOT NULL DEFAULT '',
    address    TEXT NOT NULL DEFAULT '',
    tax_id     TEXT NOT NULL DEFAULT '',
    -- Days to pay, when it is not what the invoice settings say.
    terms_days INTEGER CHECK (terms_days BETWEEN 0 AND 365),
    tax_exempt INTEGER NOT NULL DEFAULT 0 CHECK (tax_exempt IN (0,1)),
    note       TEXT NOT NULL DEFAULT '',
    is_active  INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
    created_by INTEGER NOT NULL REFERENCES api_tokens(id),
    created_at TEXT NOT NULL,
    UNIQUE (company_id, name)
);

-- Other names a customer pays under, as the bank writes them.
CREATE TABLE customer_names (
    customer_id INTEGER NOT NULL REFERENCES customers(id),
    company_id  INTEGER NOT NULL REFERENCES companies(id),
    name        TEXT NOT NULL COLLATE NOCASE,
    PRIMARY KEY (company_id, name)
);
CREATE INDEX customer_names_by_customer ON customer_names (customer_id);

CREATE TABLE tax_rates (
    id         INTEGER PRIMARY KEY,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    name       TEXT NOT NULL COLLATE NOCASE,
    -- Parts per million: 88750 is 8.875%.
    rate_ppm   INTEGER NOT NULL CHECK (rate_ppm BETWEEN 1 AND 1000000),
    is_active  INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
    UNIQUE (company_id, name)
);

CREATE TABLE products (
    id               INTEGER PRIMARY KEY,
    company_id       INTEGER NOT NULL REFERENCES companies(id),
    name             TEXT NOT NULL COLLATE NOCASE,
    description      TEXT NOT NULL DEFAULT '',
    unit_price_cents INTEGER NOT NULL,
    -- The income account it is booked to. NULL is the one in the invoice settings.
    account_id       INTEGER REFERENCES accounts(id),
    tax_rate_id      INTEGER REFERENCES tax_rates(id),
    is_active        INTEGER NOT NULL DEFAULT 1 CHECK (is_active IN (0,1)),
    UNIQUE (company_id, name)
);

-- Logos stay as they were, because issued invoices show the one they were issued with.
CREATE TABLE invoice_logos (
    id         INTEGER PRIMARY KEY,
    company_id INTEGER NOT NULL REFERENCES companies(id),
    media_type TEXT NOT NULL CHECK (media_type IN ('image/png','image/jpeg')),
    bytes      BLOB NOT NULL CHECK (length(bytes) BETWEEN 1 AND 1048576),
    sha256     TEXT NOT NULL,
    UNIQUE (company_id, sha256)
);
CREATE TRIGGER invoice_logos_no_update BEFORE UPDATE ON invoice_logos
BEGIN SELECT RAISE(ABORT, 'a logo is replaced by a new one, never edited'); END;
CREATE TRIGGER invoice_logos_no_delete BEFORE DELETE ON invoice_logos
BEGIN SELECT RAISE(ABORT, 'issued invoices may show this logo, so it is kept'); END;

CREATE TABLE invoice_settings (
    company_id            INTEGER PRIMARY KEY REFERENCES companies(id),
    -- What the top of every invoice says.
    name                  TEXT NOT NULL,
    address               TEXT NOT NULL DEFAULT '',
    contact               TEXT NOT NULL DEFAULT '',
    tax_id                TEXT NOT NULL DEFAULT '',
    logo_id               INTEGER REFERENCES invoice_logos(id),
    -- "#rrggbb"
    color                 TEXT NOT NULL,
    payment_instructions  TEXT NOT NULL DEFAULT '',
    footer                TEXT NOT NULL DEFAULT '',
    terms_days            INTEGER NOT NULL CHECK (terms_days BETWEEN 0 AND 365),
    prefix                TEXT NOT NULL,
    first_number          INTEGER NOT NULL CHECK (first_number BETWEEN 1 AND 999999999),
    -- NULL until chosen or first needed.
    receivable_account_id INTEGER REFERENCES accounts(id),
    sales_account_id      INTEGER REFERENCES accounts(id),
    tax_account_id        INTEGER REFERENCES accounts(id),
    credits_account_id    INTEGER REFERENCES accounts(id)
);

CREATE TABLE invoices (
    id                    INTEGER PRIMARY KEY,
    company_id            INTEGER NOT NULL REFERENCES companies(id),
    customer_id           INTEGER NOT NULL REFERENCES customers(id),
    issue_date            TEXT NOT NULL,
    due_date              TEXT NOT NULL CHECK (due_date >= issue_date),
    -- The customer's own reference, such as a purchase order.
    reference             TEXT NOT NULL DEFAULT '',
    note                  TEXT NOT NULL DEFAULT '',
    created_by            INTEGER NOT NULL REFERENCES api_tokens(id),
    created_at            TEXT NOT NULL,
    updated_at            TEXT NOT NULL,
    net_cents             INTEGER NOT NULL,
    tax_cents             INTEGER NOT NULL,
    total_cents           INTEGER NOT NULL CHECK (total_cents = net_cents + tax_cents),
    -- JSON: tax for each rate, [{name, rate_ppm, base_cents, tax_cents}].
    taxes                 TEXT NOT NULL,
    -- Everything below is set when the invoice is issued, as it was then.
    seq                   INTEGER,
    number                TEXT,
    basis                 TEXT CHECK (basis IN ('cash','accrual')),
    -- JSON: the customer and the top of the invoice, as they were.
    bill_to               TEXT,
    letterhead            TEXT,
    logo_id               INTEGER REFERENCES invoice_logos(id),
    -- JSON: what is booked to which account, [{account_id, cents}]. It adds up to the total.
    parts                 TEXT,
    receivable_account_id INTEGER REFERENCES accounts(id),
    tax_account_id        INTEGER REFERENCES accounts(id),
    -- The entry that booked it. NULL on the cash basis, where only payments are booked.
    entry_id              INTEGER REFERENCES journal_entries(id),
    issued_by             INTEGER REFERENCES api_tokens(id),
    issued_at             TEXT,
    voided_by             INTEGER REFERENCES api_tokens(id),
    voided_at             TEXT,
    void_reason           TEXT,
    UNIQUE (company_id, seq),
    UNIQUE (company_id, number),
    CHECK ((issued_at IS NULL) = (seq IS NULL) AND (issued_at IS NULL) = (number IS NULL) AND (issued_at IS NULL) = (parts IS NULL)
       AND (issued_at IS NULL) = (basis IS NULL) AND (issued_at IS NULL) = (letterhead IS NULL) AND (issued_at IS NULL) = (bill_to IS NULL)),
    CHECK ((voided_at IS NULL) = (void_reason IS NULL) AND (voided_at IS NULL OR issued_at IS NOT NULL)),
    CHECK (issued_at IS NULL OR (basis = 'accrual') = (entry_id IS NOT NULL))
);
CREATE INDEX invoices_by_customer ON invoices (customer_id);

CREATE TABLE invoice_lines (
    id               INTEGER PRIMARY KEY,
    invoice_id       INTEGER NOT NULL REFERENCES invoices(id),
    line_no          INTEGER NOT NULL,
    product_id       INTEGER REFERENCES products(id),
    description      TEXT NOT NULL,
    -- Thousandths: 1500 is one and a half.
    quantity         INTEGER NOT NULL CHECK (quantity > 0),
    unit_price_cents INTEGER NOT NULL,
    amount_cents     INTEGER NOT NULL,
    -- Always set on an issued invoice.
    account_id       INTEGER REFERENCES accounts(id),
    tax_rate_id      INTEGER REFERENCES tax_rates(id),
    tax_name         TEXT,
    tax_ppm          INTEGER,
    UNIQUE (invoice_id, line_no)
);

CREATE TABLE credit_notes (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    invoice_id   INTEGER NOT NULL REFERENCES invoices(id),
    seq          INTEGER NOT NULL,
    number       TEXT NOT NULL,
    issue_date   TEXT NOT NULL,
    reason       TEXT NOT NULL,
    net_cents    INTEGER NOT NULL,
    tax_cents    INTEGER NOT NULL,
    total_cents  INTEGER NOT NULL CHECK (total_cents > 0 AND total_cents = net_cents + tax_cents),
    taxes        TEXT NOT NULL,
    parts        TEXT NOT NULL,
    -- JSON, on the cash basis: by how much what payments booked for each account changed.
    change       TEXT NOT NULL,
    -- Paid for what is credited here, and so the customer's again.
    excess_cents INTEGER NOT NULL CHECK (excess_cents BETWEEN 0 AND total_cents),
    -- NULL on the cash basis when nothing that was paid has to move.
    entry_id     INTEGER REFERENCES journal_entries(id),
    issued_by    INTEGER NOT NULL REFERENCES api_tokens(id),
    issued_at    TEXT NOT NULL,
    voided_by    INTEGER REFERENCES api_tokens(id),
    voided_at    TEXT,
    void_reason  TEXT,
    UNIQUE (company_id, seq),
    UNIQUE (company_id, number),
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
);
CREATE INDEX credit_notes_by_invoice ON credit_notes (invoice_id);

CREATE TABLE credit_note_lines (
    credit_note_id  INTEGER NOT NULL REFERENCES credit_notes(id),
    invoice_line_id INTEGER NOT NULL REFERENCES invoice_lines(id),
    amount_cents    INTEGER NOT NULL CHECK (amount_cents <> 0),
    PRIMARY KEY (credit_note_id, invoice_line_id)
);

-- Money from or to a customer, each with its journal entry. It counts for as long as that entry is not reversed.
CREATE TABLE customer_payments (
    id           INTEGER PRIMARY KEY,
    company_id   INTEGER NOT NULL REFERENCES companies(id),
    customer_id  INTEGER NOT NULL REFERENCES customers(id),
    -- received: the customer paid. credit: what they had paid too much was used on invoices. refund: it was paid back.
    kind         TEXT NOT NULL CHECK (kind IN ('received','credit','refund')),
    amount_cents INTEGER NOT NULL CHECK (amount_cents > 0),
    note         TEXT NOT NULL DEFAULT '',
    entry_id     INTEGER NOT NULL UNIQUE REFERENCES journal_entries(id),
    recorded_by  INTEGER NOT NULL REFERENCES api_tokens(id),
    recorded_at  TEXT NOT NULL
);
CREATE INDEX customer_payments_by_customer ON customer_payments (customer_id);

-- How much of a payment went to which invoice. What a received payment has left over is the customer's credit.
CREATE TABLE payment_applications (
    payment_id   INTEGER NOT NULL REFERENCES customer_payments(id),
    invoice_id   INTEGER NOT NULL REFERENCES invoices(id),
    amount_cents INTEGER NOT NULL CHECK (amount_cents > 0),
    -- JSON, on the cash basis: what of it was booked to which account.
    parts        TEXT NOT NULL,
    PRIMARY KEY (payment_id, invoice_id)
);
CREATE INDEX payment_applications_by_invoice ON payment_applications (invoice_id);

-- The PDF as it was made when the invoice or credit note was issued, so that every copy is the same.
CREATE TABLE invoice_files (
    id             INTEGER PRIMARY KEY,
    company_id     INTEGER NOT NULL REFERENCES companies(id),
    invoice_id     INTEGER UNIQUE REFERENCES invoices(id),
    credit_note_id INTEGER UNIQUE REFERENCES credit_notes(id),
    bytes          BLOB NOT NULL,
    sha256         TEXT NOT NULL,
    CHECK ((invoice_id IS NULL) <> (credit_note_id IS NULL))
);
CREATE INDEX invoice_files_by_hash ON invoice_files (company_id, sha256);

CREATE VIEW counted_payments AS
SELECT p.* FROM customer_payments p
WHERE NOT EXISTS (SELECT 1 FROM journal_entries r WHERE r.reverses_entry_id = p.entry_id AND r.posted = 1);

-- What was paid on each issued invoice and what was credited. A credit note for something already paid gives the
-- payment back, so that much no longer counts as paid.
CREATE VIEW invoice_balances AS
SELECT q.*, q.total_cents - q.paid_cents - q.credited_cents AS owed_cents FROM (
    SELECT i.id AS invoice_id, i.total_cents,
           COALESCE((SELECT SUM(a.amount_cents) FROM payment_applications a JOIN counted_payments p ON p.id = a.payment_id WHERE a.invoice_id = i.id), 0)
         - COALESCE((SELECT SUM(c.excess_cents) FROM credit_notes c WHERE c.invoice_id = i.id AND c.voided_at IS NULL), 0) AS paid_cents,
           COALESCE((SELECT SUM(c.total_cents) FROM credit_notes c WHERE c.invoice_id = i.id AND c.voided_at IS NULL), 0) AS credited_cents
    FROM invoices i WHERE i.issued_at IS NOT NULL) q;

-- What each customer has paid beyond their invoices.
CREATE VIEW customer_credits AS
SELECT c.id AS customer_id,
       COALESCE((SELECT SUM(CASE p.kind WHEN 'received' THEN p.amount_cents - COALESCE((SELECT SUM(a.amount_cents) FROM payment_applications a WHERE a.payment_id = p.id), 0)
                                        ELSE -p.amount_cents END) FROM counted_payments p WHERE p.customer_id = c.id), 0)
     + COALESCE((SELECT SUM(n.excess_cents) FROM credit_notes n JOIN invoices i ON i.id = n.invoice_id WHERE i.customer_id = c.id AND n.voided_at IS NULL), 0) AS credit_cents
FROM customers c;

-- An issued invoice stays as it was sent. Only voiding it is still possible, once, while nothing was paid or credited.
CREATE TRIGGER invoices_issued_are_immutable BEFORE UPDATE ON invoices
WHEN OLD.issued_at IS NOT NULL AND (OLD.voided_at IS NOT NULL OR NEW.voided_at IS NULL
    OR NEW.company_id IS NOT OLD.company_id OR NEW.customer_id IS NOT OLD.customer_id OR NEW.issue_date IS NOT OLD.issue_date OR NEW.due_date IS NOT OLD.due_date
    OR NEW.reference IS NOT OLD.reference OR NEW.note IS NOT OLD.note OR NEW.created_by IS NOT OLD.created_by OR NEW.created_at IS NOT OLD.created_at
    OR NEW.updated_at IS NOT OLD.updated_at OR NEW.net_cents IS NOT OLD.net_cents OR NEW.tax_cents IS NOT OLD.tax_cents OR NEW.total_cents IS NOT OLD.total_cents
    OR NEW.taxes IS NOT OLD.taxes OR NEW.seq IS NOT OLD.seq OR NEW.number IS NOT OLD.number OR NEW.basis IS NOT OLD.basis OR NEW.bill_to IS NOT OLD.bill_to
    OR NEW.letterhead IS NOT OLD.letterhead OR NEW.logo_id IS NOT OLD.logo_id OR NEW.parts IS NOT OLD.parts OR NEW.receivable_account_id IS NOT OLD.receivable_account_id
    OR NEW.tax_account_id IS NOT OLD.tax_account_id OR NEW.entry_id IS NOT OLD.entry_id OR NEW.issued_by IS NOT OLD.issued_by OR NEW.issued_at IS NOT OLD.issued_at)
BEGIN SELECT RAISE(ABORT, 'an issued invoice is never changed; void it, or issue a credit note'); END;

CREATE TRIGGER invoices_void_only_when_open BEFORE UPDATE ON invoices
WHEN OLD.voided_at IS NULL AND NEW.voided_at IS NOT NULL
 AND EXISTS (SELECT 1 FROM invoice_balances b WHERE b.invoice_id = OLD.id AND b.owed_cents <> b.total_cents)
BEGIN SELECT RAISE(ABORT, 'an invoice with payments or credit notes cannot be voided'); END;

CREATE TRIGGER invoices_insert_as_draft BEFORE INSERT ON invoices
WHEN NEW.issued_at IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'an invoice starts as a draft'); END;

-- Numbers follow each other without a gap, and add up to what is booked.
CREATE TRIGGER invoices_check_on_issue BEFORE UPDATE ON invoices
WHEN OLD.issued_at IS NULL AND NEW.issued_at IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'invoice numbers must follow each other')
    WHERE EXISTS (SELECT 1 FROM invoices WHERE company_id = NEW.company_id AND seq IS NOT NULL)
      AND NEW.seq <> (SELECT MAX(seq) + 1 FROM invoices WHERE company_id = NEW.company_id);
    SELECT RAISE(ABORT, 'an invoice has to come to more than zero') WHERE NEW.total_cents <= 0;
    SELECT RAISE(ABORT, 'the lines do not add up to the invoice')
    WHERE NEW.net_cents <> (SELECT COALESCE(SUM(amount_cents), 0) FROM invoice_lines WHERE invoice_id = NEW.id)
       OR NEW.total_cents <> (SELECT COALESCE(SUM(json_extract(value, '$.cents')), 0) FROM json_each(NEW.parts));
    SELECT RAISE(ABORT, 'every line of an issued invoice needs an account')
    WHERE EXISTS (SELECT 1 FROM invoice_lines WHERE invoice_id = NEW.id AND account_id IS NULL);
END;

CREATE TRIGGER invoices_issued_no_delete BEFORE DELETE ON invoices
WHEN OLD.issued_at IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'an issued invoice is never deleted; void it instead'); END;

CREATE TRIGGER invoice_lines_no_insert_after_issue BEFORE INSERT ON invoice_lines
WHEN (SELECT issued_at FROM invoices WHERE id = NEW.invoice_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'an issued invoice is never changed; void it, or issue a credit note'); END;
CREATE TRIGGER invoice_lines_no_update_after_issue BEFORE UPDATE ON invoice_lines
WHEN (SELECT issued_at FROM invoices WHERE id = OLD.invoice_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'an issued invoice is never changed; void it, or issue a credit note'); END;
CREATE TRIGGER invoice_lines_no_delete_after_issue BEFORE DELETE ON invoice_lines
WHEN (SELECT issued_at FROM invoices WHERE id = OLD.invoice_id) IS NOT NULL
BEGIN SELECT RAISE(ABORT, 'an issued invoice is never changed; void it, or issue a credit note'); END;

CREATE TRIGGER credit_notes_check_on_insert BEFORE INSERT ON credit_notes
BEGIN
    SELECT RAISE(ABORT, 'credit note numbers must follow each other')
    WHERE NEW.seq <> (SELECT COALESCE(MAX(seq), 0) + 1 FROM credit_notes WHERE company_id = NEW.company_id);
    SELECT RAISE(ABORT, 'only an issued invoice that is not void can be credited')
    WHERE NOT EXISTS (SELECT 1 FROM invoices WHERE id = NEW.invoice_id AND company_id = NEW.company_id AND issued_at IS NOT NULL AND voided_at IS NULL);
    SELECT RAISE(ABORT, 'this credits more than the invoice')
    WHERE (SELECT b.owed_cents FROM invoice_balances b WHERE b.invoice_id = NEW.invoice_id) - NEW.total_cents + NEW.excess_cents < 0
       OR (SELECT b.total_cents - b.credited_cents FROM invoice_balances b WHERE b.invoice_id = NEW.invoice_id) < NEW.total_cents;
END;
CREATE TRIGGER credit_notes_are_immutable BEFORE UPDATE ON credit_notes
WHEN OLD.voided_at IS NOT NULL OR NEW.voided_at IS NULL OR NEW.company_id IS NOT OLD.company_id OR NEW.invoice_id IS NOT OLD.invoice_id OR NEW.seq IS NOT OLD.seq
  OR NEW.number IS NOT OLD.number OR NEW.issue_date IS NOT OLD.issue_date OR NEW.reason IS NOT OLD.reason OR NEW.net_cents IS NOT OLD.net_cents
  OR NEW.tax_cents IS NOT OLD.tax_cents OR NEW.total_cents IS NOT OLD.total_cents OR NEW.taxes IS NOT OLD.taxes OR NEW.parts IS NOT OLD.parts
  OR NEW.change IS NOT OLD.change OR NEW.excess_cents IS NOT OLD.excess_cents OR NEW.entry_id IS NOT OLD.entry_id OR NEW.issued_by IS NOT OLD.issued_by
  OR NEW.issued_at IS NOT OLD.issued_at
BEGIN SELECT RAISE(ABORT, 'a credit note is never changed; it can only be voided'); END;
CREATE TRIGGER credit_notes_no_delete BEFORE DELETE ON credit_notes
BEGIN SELECT RAISE(ABORT, 'a credit note is never deleted; void it instead'); END;
CREATE TRIGGER credit_note_lines_no_update BEFORE UPDATE ON credit_note_lines
BEGIN SELECT RAISE(ABORT, 'a credit note is never changed; it can only be voided'); END;
CREATE TRIGGER credit_note_lines_no_delete BEFORE DELETE ON credit_note_lines
BEGIN SELECT RAISE(ABORT, 'a credit note is never changed; it can only be voided'); END;

CREATE TRIGGER customer_payments_credit_is_there BEFORE INSERT ON customer_payments
WHEN NEW.kind IN ('credit','refund') AND NEW.amount_cents > (SELECT c.credit_cents FROM customer_credits c WHERE c.customer_id = NEW.customer_id)
BEGIN SELECT RAISE(ABORT, 'the customer has less credit than this'); END;
CREATE TRIGGER customer_payments_no_update BEFORE UPDATE ON customer_payments
BEGIN SELECT RAISE(ABORT, 'a recorded payment is never changed; take it off and record it again'); END;
CREATE TRIGGER customer_payments_no_delete BEFORE DELETE ON customer_payments
BEGIN SELECT RAISE(ABORT, 'a recorded payment is never deleted; its entry is reversed instead'); END;

CREATE TRIGGER payment_applications_fit BEFORE INSERT ON payment_applications
BEGIN
    SELECT RAISE(ABORT, 'a payment goes to issued invoices of its own customer')
    WHERE NOT EXISTS (SELECT 1 FROM invoices i JOIN customer_payments p ON p.id = NEW.payment_id
                      WHERE i.id = NEW.invoice_id AND i.customer_id = p.customer_id AND i.issued_at IS NOT NULL AND i.voided_at IS NULL AND p.kind <> 'refund');
    SELECT RAISE(ABORT, 'this is more than is owed on the invoice')
    WHERE NEW.amount_cents > (SELECT b.owed_cents FROM invoice_balances b WHERE b.invoice_id = NEW.invoice_id);
    SELECT RAISE(ABORT, 'this divides more than was paid')
    WHERE NEW.amount_cents + (SELECT COALESCE(SUM(amount_cents), 0) FROM payment_applications WHERE payment_id = NEW.payment_id)
        > (SELECT amount_cents FROM customer_payments WHERE id = NEW.payment_id);
END;
CREATE TRIGGER payment_applications_no_update BEFORE UPDATE ON payment_applications
BEGIN SELECT RAISE(ABORT, 'a recorded payment is never changed; take it off and record it again'); END;
CREATE TRIGGER payment_applications_no_delete BEFORE DELETE ON payment_applications
BEGIN SELECT RAISE(ABORT, 'a recorded payment is never deleted; its entry is reversed instead'); END;

CREATE TRIGGER invoice_files_no_update BEFORE UPDATE ON invoice_files
BEGIN SELECT RAISE(ABORT, 'the PDF of an issued invoice is never changed'); END;
CREATE TRIGGER invoice_files_no_delete BEFORE DELETE ON invoice_files
BEGIN SELECT RAISE(ABORT, 'the PDF of an issued invoice is never deleted'); END;
