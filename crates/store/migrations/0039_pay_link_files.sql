-- The PDF of an invoice that got its payment link after its first PDF was kept: the same invoice, with the link on it.
-- The first one stays in invoice_files. From then on this one is shown, saved and sent.
CREATE TABLE pay_link_files (
    pay_link_id INTEGER PRIMARY KEY REFERENCES pay_links(id),
    bytes       BLOB NOT NULL,
    sha256      TEXT NOT NULL
);
CREATE INDEX pay_link_files_by_hash ON pay_link_files (sha256);

CREATE TRIGGER pay_link_files_only_for_later_links BEFORE INSERT ON pay_link_files
WHEN NOT EXISTS (SELECT 1 FROM pay_links WHERE id = NEW.pay_link_id AND on_pdf = 0)
BEGIN SELECT RAISE(ABORT, 'the PDF of this invoice shows its payment link already'); END;
CREATE TRIGGER pay_link_files_no_update BEFORE UPDATE ON pay_link_files
BEGIN SELECT RAISE(ABORT, 'the PDF of an issued invoice is never changed'); END;
CREATE TRIGGER pay_link_files_no_delete BEFORE DELETE ON pay_link_files
BEGIN SELECT RAISE(ABORT, 'the PDF of an issued invoice is never deleted'); END;
