-- no-transaction
-- An assistant's reading of a bank statement is a proposal like any other, and is about one document. The kinds a proposal
-- can have are a constraint of the table, so the table is made anew. Other tables refer to it, which is why their references
-- are not checked while it is replaced; every proposal keeps its number. Run again after a crash, this ends the same way.
PRAGMA foreign_keys = OFF;
BEGIN IMMEDIATE;

DROP TABLE IF EXISTS proposals_new;
CREATE TABLE proposals_new (
    id                  INTEGER PRIMARY KEY,
    company_id          INTEGER NOT NULL REFERENCES companies(id),
    kind                TEXT NOT NULL CHECK (kind IN ('journal_entry','rule','account','journal_batch','statement_reading')),
    status              TEXT NOT NULL CHECK (status IN ('proposed','posted','rejected','escalated','withdrawn')),
    payload             TEXT NOT NULL,
    rationale           TEXT NOT NULL,
    bank_transaction_id INTEGER REFERENCES bank_transactions(id),
    origin_rule_id      INTEGER REFERENCES rules(id),
    revision            INTEGER NOT NULL DEFAULT 0,
    proposed_by         INTEGER NOT NULL REFERENCES api_tokens(id),
    proposed_at         TEXT NOT NULL,
    reviewed_by         INTEGER REFERENCES api_tokens(id),
    reviewed_at         TEXT,
    review_note         TEXT,
    result_entry_id     INTEGER,
    result_rule_id      INTEGER,
    question            TEXT,
    choices             TEXT,
    -- The statement that was read.
    document_id         INTEGER REFERENCES documents(id),
    CHECK ((kind = 'statement_reading') = (document_id IS NOT NULL))
);
INSERT INTO proposals_new (id, company_id, kind, status, payload, rationale, bank_transaction_id, origin_rule_id, revision, proposed_by, proposed_at,
                           reviewed_by, reviewed_at, review_note, result_entry_id, result_rule_id, question, choices)
    SELECT id, company_id, kind, status, payload, rationale, bank_transaction_id, origin_rule_id, revision, proposed_by, proposed_at,
           reviewed_by, reviewed_at, review_note, result_entry_id, result_rule_id, question, choices FROM proposals;
DROP TABLE proposals;
ALTER TABLE proposals_new RENAME TO proposals;

-- As before.
CREATE INDEX proposals_by_status ON proposals (company_id, status);
CREATE UNIQUE INDEX proposals_one_live_per_bank_transaction ON proposals (bank_transaction_id)
WHERE bank_transaction_id IS NOT NULL AND status IN ('proposed','escalated','posted');
CREATE TRIGGER proposals_final_states_are_immutable BEFORE UPDATE ON proposals
WHEN OLD.status IN ('posted','withdrawn')
BEGIN SELECT RAISE(ABORT, 'posted and withdrawn proposals are immutable'); END;
CREATE TRIGGER proposals_no_delete BEFORE DELETE ON proposals
BEGIN SELECT RAISE(ABORT, 'proposals are never deleted'); END;
CREATE TRIGGER proposals_no_self_review BEFORE UPDATE OF reviewed_by ON proposals
WHEN NEW.reviewed_by IS NOT NULL
 AND (SELECT role FROM api_tokens WHERE id = NEW.reviewed_by) NOT IN ('human','system')
 AND (
        NEW.reviewed_by = NEW.proposed_by
     OR (SELECT role FROM api_tokens WHERE id = NEW.reviewed_by) <> 'reviewer'
     OR EXISTS (
            SELECT 1 FROM api_tokens r, api_tokens p
            WHERE r.id = NEW.reviewed_by AND p.id = NEW.proposed_by
              AND r.job_id IS NOT NULL AND r.job_id = p.job_id)
     )
BEGIN SELECT RAISE(ABORT, 'separation of duties: this actor may not review this proposal'); END;

-- A statement has one reading that is pending or approved.
CREATE UNIQUE INDEX proposals_one_live_reading_per_document ON proposals (document_id)
WHERE document_id IS NOT NULL AND status IN ('proposed','escalated','posted');

COMMIT;
PRAGMA foreign_keys = ON;
