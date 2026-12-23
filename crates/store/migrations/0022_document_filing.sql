-- Files are kept in folders a person can browse: documents/<company>/<year>/<month>/<vendor>/.
-- This is the file's place within the documents folder. Empty means it still waits under its
-- fingerprint, as every file did before; it is moved the next time the books are opened.
ALTER TABLE documents ADD COLUMN stored_path TEXT NOT NULL DEFAULT '';
