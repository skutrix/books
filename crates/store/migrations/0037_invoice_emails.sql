-- Sending invoices by email from a connected mailbox. Off until the owner turns it on, and each one is sent by the owner.

CREATE TABLE mail_sending (
    company_id   INTEGER PRIMARY KEY REFERENCES companies(id),
    -- The mailbox it is sent from. Its password in the secret store is used for both.
    mailbox_id   INTEGER NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    -- The server that takes outgoing mail, which is not the one mail is read from.
    host         TEXT NOT NULL,
    port         INTEGER NOT NULL CHECK (port BETWEEN 1 AND 65535),
    turned_on_by INTEGER NOT NULL REFERENCES api_tokens(id),
    turned_on_at TEXT NOT NULL
);

-- What was sent, as it was sent.
CREATE TABLE invoice_emails (
    id         INTEGER PRIMARY KEY,
    invoice_id INTEGER NOT NULL REFERENCES invoices(id),
    sender     TEXT NOT NULL,
    recipients TEXT NOT NULL,
    subject    TEXT NOT NULL,
    body       TEXT NOT NULL,
    sent_by    INTEGER NOT NULL REFERENCES api_tokens(id),
    sent_at    TEXT NOT NULL
);
CREATE INDEX invoice_emails_by_invoice ON invoice_emails (invoice_id);
CREATE TRIGGER invoice_emails_for_issued_invoices BEFORE INSERT ON invoice_emails
WHEN NOT EXISTS (SELECT 1 FROM invoices WHERE id = NEW.invoice_id AND issued_at IS NOT NULL)
BEGIN SELECT RAISE(ABORT, 'only an issued invoice is sent'); END;
CREATE TRIGGER invoice_emails_no_update BEFORE UPDATE ON invoice_emails
BEGIN SELECT RAISE(ABORT, 'an email that was sent stays as it was'); END;
CREATE TRIGGER invoice_emails_no_delete BEFORE DELETE ON invoice_emails
BEGIN SELECT RAISE(ABORT, 'an email that was sent stays on record'); END;
