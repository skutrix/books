-- Where the owner wants the sales tax rates of a state looked up. A state that is not here is not looked up,
-- so nothing about a customer is sent anywhere until the owner chooses a source.
CREATE TABLE sales_tax_sources (
    company_id INTEGER NOT NULL REFERENCES companies(id),
    -- "CA"
    state      TEXT NOT NULL CHECK (state GLOB '[A-Z][A-Z]'),
    -- The provider's own short name, such as "state-files".
    provider   TEXT NOT NULL CHECK (provider <> ''),
    PRIMARY KEY (company_id, state)
);
