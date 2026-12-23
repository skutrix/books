-- Sales tax a platform withheld, for fee lines imported before the two were told apart. The line itself keeps the
-- amount it was imported with, fee and tax together; this says how much of it is tax.
CREATE TABLE withheld_taxes (
    bank_transaction_id INTEGER PRIMARY KEY REFERENCES bank_transactions(id),
    -- Signed like the line: negative for tax taken out of the platform's balance.
    amount_cents        INTEGER NOT NULL,
    -- The correction put to the owner for an entry that booked it all as a fee.
    proposal_id         INTEGER REFERENCES proposals(id)
);

-- Stripe is read from the start once more, to learn how much of each earlier fee was tax. Known lines are not added again.
UPDATE connections SET cursor = NULL WHERE bank_account_id IN (SELECT id FROM bank_accounts WHERE feed = 'stripe');
