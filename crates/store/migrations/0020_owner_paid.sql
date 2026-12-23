-- How the company treats a business expense its owner paid with their own money,
-- and the account each treatment credits. An account left empty is created when first needed.
CREATE TABLE owner_paid_settings (
    company_id              INTEGER PRIMARY KEY REFERENCES companies(id),
    default_treatment       TEXT NOT NULL DEFAULT 'reimburse' CHECK (default_treatment IN ('reimburse','contribution','loan')),
    reimburse_account_id    INTEGER REFERENCES accounts(id),
    contribution_account_id INTEGER REFERENCES accounts(id),
    loan_account_id         INTEGER REFERENCES accounts(id)
);
