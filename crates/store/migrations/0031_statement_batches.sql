-- The statement an import took its lines from. A bank's export of the same lines, which carries other words and numbers, is
-- compared with them so that no line comes in twice.
ALTER TABLE import_batches ADD COLUMN document_id INTEGER REFERENCES documents(id);
