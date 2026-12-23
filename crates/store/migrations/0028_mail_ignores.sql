-- Mail that documents are never taken from: by sender, by words in the subject, or by both together.
CREATE TABLE mail_ignores (
    id          INTEGER PRIMARY KEY,
    company_id  INTEGER NOT NULL REFERENCES companies(id),
    -- An address, or "@" and a domain, which covers its subdomains. Empty: any sender.
    sender      TEXT NOT NULL,
    -- Words the subject contains, whatever their case. Empty: any subject.
    subject     TEXT NOT NULL,
    added_by    INTEGER NOT NULL REFERENCES api_tokens(id),
    added_at    TEXT NOT NULL,
    CHECK (sender <> '' OR subject <> ''),
    UNIQUE (company_id, sender, subject)
);
