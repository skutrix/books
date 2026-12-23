-- What the reviewer asks the owner when escalating, and the answers to choose from (a JSON array, see core::question).
ALTER TABLE proposals ADD COLUMN question TEXT;
ALTER TABLE proposals ADD COLUMN choices TEXT;
