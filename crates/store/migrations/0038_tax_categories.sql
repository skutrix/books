-- What a product is for sales tax, what the owner says is taxed in each state, and the rates that were looked up.
-- Together they settle the tax of an invoice line. A product's own tax_rate_id stays, for companies that look up nothing.
ALTER TABLE products ADD COLUMN tax_category TEXT CHECK (tax_category IN ('goods','food','clothing','software','digital','services','shipping','untaxed'));

-- Whether a category is taxed in a state, as the owner answered. Without a row, the app asks.
CREATE TABLE sales_tax_rules (
    company_id INTEGER NOT NULL REFERENCES companies(id),
    state      TEXT NOT NULL CHECK (state GLOB '[A-Z][A-Z]'),
    category   TEXT NOT NULL CHECK (category IN ('goods','food','clothing','software','digital','services','shipping')),
    taxed      INTEGER NOT NULL CHECK (taxed IN (0,1)),
    PRIMARY KEY (company_id, state, category)
);

-- Rates that were looked up, so that an address is sent to a source once a month at most.
CREATE TABLE found_tax_rates (
    company_id INTEGER NOT NULL REFERENCES companies(id),
    provider   TEXT NOT NULL,
    -- The address, whether the company sells from that state, and the month the rate is for.
    place      TEXT NOT NULL,
    -- The answer as JSON.
    answer     TEXT NOT NULL,
    found_on   TEXT NOT NULL,
    PRIMARY KEY (company_id, provider, place)
);

ALTER TABLE invoice_lines ADD COLUMN tax_category TEXT CHECK (tax_category IN ('goods','food','clothing','software','digital','services','shipping','untaxed'));
-- 1 when the app settles the line's tax, 0 when someone chose it. Lines written before this were chosen.
ALTER TABLE invoice_lines ADD COLUMN tax_auto INTEGER NOT NULL DEFAULT 0 CHECK (tax_auto IN (0,1));
-- Where the tax that was looked up applies: "Springfield, CA". The invoice itself says only "Sales tax".
ALTER TABLE invoice_lines ADD COLUMN tax_place TEXT;
-- Why the app could not settle the tax. Such a line is not taxed yet, and its invoice cannot be issued.
ALTER TABLE invoice_lines ADD COLUMN tax_open TEXT;

CREATE TRIGGER invoices_issue_with_settled_tax BEFORE UPDATE ON invoices
WHEN OLD.issued_at IS NULL AND NEW.issued_at IS NOT NULL AND EXISTS (SELECT 1 FROM invoice_lines WHERE invoice_id = NEW.id AND tax_open IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'the sales tax of a line is not settled'); END;
