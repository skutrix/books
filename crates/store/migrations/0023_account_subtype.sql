-- What an asset or liability account holds, where that matters: money at a bank, or what is owed on a card.
-- The type still decides where the account is reported.
ALTER TABLE accounts ADD COLUMN subtype TEXT
    CHECK (subtype IS NULL OR (subtype = 'bank' AND type = 'asset') OR (subtype = 'credit_card' AND type = 'liability'));

-- Accounts that bank lines are imported into, and the two from the starter chart.
UPDATE accounts SET subtype = CASE type WHEN 'asset' THEN 'bank' ELSE 'credit_card' END
 WHERE type IN ('asset', 'liability') AND id IN (SELECT ledger_account_id FROM bank_accounts WHERE feed = 'bank');
UPDATE accounts SET subtype = 'bank' WHERE type = 'asset' AND code = '1000' AND name = 'Checking';
UPDATE accounts SET subtype = 'credit_card' WHERE type = 'liability' AND code = '2100' AND name = 'Credit Card';
