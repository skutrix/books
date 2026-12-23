-- Company details the owner keeps in Settings. They describe the business;
-- none of them changes entries that are already posted.
ALTER TABLE companies ADD COLUMN legal_name TEXT NOT NULL DEFAULT '';
-- Federal employer identification number, as NN-NNNNNNN, or empty.
ALTER TABLE companies ADD COLUMN tax_id TEXT NOT NULL DEFAULT '';
-- State of formation, as the owner writes it.
ALTER TABLE companies ADD COLUMN state TEXT NOT NULL DEFAULT '';
ALTER TABLE companies ADD COLUMN address TEXT NOT NULL DEFAULT '';
-- The month the fiscal year ends in. 12 is a calendar year.
ALTER TABLE companies ADD COLUMN fiscal_year_end_month INTEGER NOT NULL DEFAULT 12 CHECK (fiscal_year_end_month BETWEEN 1 AND 12);
