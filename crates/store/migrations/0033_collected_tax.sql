-- Sales tax the company collected is inside a platform's sale or refund line, as withheld tax can be inside a fee line.
-- One table says how much of a line is tax, and which of the platform's accounts that part belongs to: `sales` for tax the
-- platform withheld, `taxes` for tax the company collected and owes.
ALTER TABLE withheld_taxes RENAME TO line_taxes;
ALTER TABLE line_taxes ADD COLUMN role TEXT NOT NULL DEFAULT 'sales' CHECK (role IN ('sales', 'taxes'));

CREATE TRIGGER line_taxes_within_line BEFORE INSERT ON line_taxes
WHEN NOT EXISTS (SELECT 1 FROM bank_transactions t WHERE t.id = NEW.bank_transaction_id
                  AND ((t.amount_cents > 0 AND NEW.amount_cents BETWEEN 1 AND t.amount_cents)
                    OR (t.amount_cents < 0 AND NEW.amount_cents BETWEEN t.amount_cents AND -1)))
BEGIN SELECT RAISE(ABORT, 'the tax in a line must be part of its amount'); END;
