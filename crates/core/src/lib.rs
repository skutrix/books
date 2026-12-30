//! Pure bookkeeping logic: no database, no network, no clock.
//! Everything here is deterministic so it can be tested exhaustively.

pub mod appstore;
pub mod bankcsv;
pub mod bankname;
pub mod claims;
pub mod coa;
pub mod invoices;
pub mod jobs;
pub mod ledger;
pub mod money;
pub mod platforms;
pub mod playcsv;
pub mod policy;
pub mod question;
pub mod reports;
pub mod rules;
pub mod salestax;
pub mod docfacts;
pub mod doctext;
pub mod filing;
pub mod fetchguide;
pub mod similarity;
pub mod sources;
pub mod statements;
pub mod stripeapi;
pub mod stripecsv;
pub mod stripetax;
pub mod textfile;
pub mod types;
pub mod updates;

pub use types::*;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CoreError {
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("not allowed: {0}")]
    Forbidden(String),
}

pub type CoreResult<T> = Result<T, CoreError>;

pub(crate) fn invalid<T>(msg: impl Into<String>) -> CoreResult<T> {
    Err(CoreError::Invalid(msg.into()))
}
