//! File connectors: one per kind of account whose lines are imported.
//!
//! A file connector knows what an export of its source looks like and turns
//! it into lines. Everything after that (skipping lines already imported,
//! linking to entries already in the books, rules, review) is the same for
//! every source and lives in the store.
//!
//! To add a source: add its `Feed`, write a parser that yields `ParsedRow`s
//! with a stable `external_id` per line, implement `FileConnector`, and list
//! it in `FILE_CONNECTORS`. A source that also has an API gets an
//! `ApiConnector` in the server crate that produces the same rows.

use crate::bankcsv::{self, CsvOptions, ParsedRow};
use crate::{appstore, platforms, playcsv, stripecsv, CoreError, CoreResult, Feed};

pub trait FileConnector: Sync {
    fn feed(&self) -> Feed;
    /// The source, as the owner would name it when adding an account: "Stripe".
    fn label(&self) -> &'static str;
    /// What a file of this source is called in messages: "Stripe balance export".
    fn file_kind(&self) -> &'static str;
    /// Where the owner gets the file and what its lines will be.
    fn file_help(&self) -> &'static str;
    /// What the ledger account behind such an account stands for.
    fn account_help(&self) -> &'static str;
    /// A name to suggest for a new account of this source, with its institution.
    fn suggested_account(&self) -> Option<(&'static str, &'static str)> {
        None
    }
    /// Whether the importer may flip signs for this source's files.
    fn sign_can_be_inverted(&self) -> bool {
        false
    }
    /// True only when the file is certainly of this source. A source with no
    /// fixed layout, such as a bank, answers false and takes what no other source claims.
    fn recognizes(&self, text: &str) -> bool;
    fn parse(&self, text: &str, options: &CsvOptions) -> CoreResult<Vec<ParsedRow>>;
}

struct BankFiles;

impl FileConnector for BankFiles {
    fn feed(&self) -> Feed {
        Feed::Bank
    }
    fn label(&self) -> &'static str {
        "A bank or card"
    }
    fn file_kind(&self) -> &'static str {
        "bank or card export"
    }
    fn file_help(&self) -> &'static str {
        "Download transactions as CSV from your bank's website."
    }
    fn account_help(&self) -> &'static str {
        "Where its transactions are posted and its balance is kept."
    }
    fn sign_can_be_inverted(&self) -> bool {
        true
    }
    fn recognizes(&self, _text: &str) -> bool {
        false
    }
    fn parse(&self, text: &str, options: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
        bankcsv::parse(text, options)
    }
}

struct StripeFiles;

impl FileConnector for StripeFiles {
    fn feed(&self) -> Feed {
        Feed::Stripe
    }
    fn label(&self) -> &'static str {
        "Stripe"
    }
    fn file_kind(&self) -> &'static str {
        "Stripe balance export"
    }
    fn file_help(&self) -> &'static str {
        "Export your balance activity from the Stripe Dashboard as CSV, with all columns. Each charge comes in as two lines: the sale and Stripe's fee. If you use Stripe Tax, the tax_collected column says how much of the sale is sales tax."
    }
    fn account_help(&self) -> &'static str {
        "Stripe holds your sales until it pays them out. This account holds that money in between, and is often called Stripe clearing or undeposited funds."
    }
    fn suggested_account(&self) -> Option<(&'static str, &'static str)> {
        Some(("Stripe balance", "Stripe"))
    }
    fn recognizes(&self, text: &str) -> bool {
        stripecsv::looks_like_stripe(text)
    }
    fn parse(&self, text: &str, _options: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
        stripecsv::parse(text)
    }
}

struct PlayFiles;

impl FileConnector for PlayFiles {
    fn feed(&self) -> Feed {
        Feed::GooglePlay
    }
    fn label(&self) -> &'static str {
        "Google Play"
    }
    fn file_kind(&self) -> &'static str {
        "Google Play earnings report"
    }
    fn file_help(&self) -> &'static str {
        "In the Play Console open Download reports, then Financial, and take the earnings report for a month. The zip file can be used as it is."
    }
    fn account_help(&self) -> &'static str {
        "Google holds your sales until it pays them out. This account holds that money in between."
    }
    fn recognizes(&self, text: &str) -> bool {
        playcsv::looks_like_play(text)
    }
    fn parse(&self, text: &str, _options: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
        playcsv::parse(text)
    }
}

struct AppStoreFiles;

/// The commission the owner chose, or the platform's default.
pub fn app_store_commission(settings: &std::collections::BTreeMap<String, String>) -> u32 {
    let default = platforms::platform(Feed::AppStore).and_then(|p| p.options.first()).and_then(|o| o.choices.first()).map_or("0", |c| c.0);
    settings.get(platforms::COMMISSION).map(String::as_str).unwrap_or(default).parse().unwrap_or(0)
}

impl FileConnector for AppStoreFiles {
    fn feed(&self) -> Feed {
        Feed::AppStore
    }
    fn label(&self) -> &'static str {
        "Apple App Store"
    }
    fn file_kind(&self) -> &'static str {
        "App Store financial report"
    }
    fn file_help(&self) -> &'static str {
        "In App Store Connect open Payments and Financial Reports, pick a month, and create the report for All Countries or Regions as a single file. Sales in currencies other than dollars need the connection, which looks up the rate."
    }
    fn account_help(&self) -> &'static str {
        "Apple holds your sales until it pays them out. This account holds that money in between."
    }
    fn recognizes(&self, text: &str) -> bool {
        appstore::looks_like_app_store(text)
    }
    fn parse(&self, text: &str, options: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
        appstore::parse(text, app_store_commission(&options.settings), &appstore::Rates::new())
    }
}

static FILE_CONNECTORS: &[&dyn FileConnector] = &[&BankFiles, &StripeFiles, &PlayFiles, &AppStoreFiles];

pub fn file_connectors() -> &'static [&'static dyn FileConnector] {
    FILE_CONNECTORS
}

pub fn file_connector(feed: Feed) -> &'static dyn FileConnector {
    FILE_CONNECTORS.iter().copied().find(|c| c.feed() == feed).expect("every feed has a file connector")
}

/// Reads a file for an account of the given feed. A file that plainly belongs
/// to another source is refused: lines read as the wrong kind could never be removed.
pub fn read_file(feed: Feed, account_name: &str, text: &str, options: &CsvOptions) -> CoreResult<Vec<ParsedRow>> {
    let own = file_connector(feed);
    if let Some(other) = FILE_CONNECTORS.iter().find(|c| c.feed() != feed && c.recognizes(text)) {
        return Err(CoreError::Invalid(format!(
            "this is a {}, but \"{account_name}\" takes a {}; import it into the account it belongs to",
            other.file_kind(),
            own.file_kind()
        )));
    }
    own.parse(text, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_feed_has_exactly_one_file_connector() {
        assert_eq!(file_connectors().len(), Feed::ALL.len());
        for feed in Feed::ALL {
            assert_eq!(file_connectors().iter().filter(|c| c.feed() == *feed).count(), 1, "{feed}");
            let connector = file_connector(*feed);
            assert!(!connector.label().is_empty() && !connector.file_help().is_empty() && !connector.account_help().is_empty());
        }
        assert_eq!(file_connector(Feed::Stripe).label(), "Stripe");
    }

    #[test]
    fn a_file_goes_only_to_the_source_it_belongs_to() {
        let stripe = "id,Type,Amount,Fee,Net,Currency,Created (UTC),Description\ntxn_1,charge,20.00,0.88,19.12,usd,2026-01-05 18:02,Sale\n";
        let bank = "Date,Description,Amount\n01/05/2026,COFFEE,-4.00\n";
        assert_eq!(read_file(Feed::Stripe, "Stripe", stripe, &CsvOptions::default()).unwrap().len(), 2);
        assert_eq!(read_file(Feed::Bank, "Checking", bank, &CsvOptions::default()).unwrap().len(), 1);
        let refused = read_file(Feed::Bank, "Checking", stripe, &CsvOptions::default()).unwrap_err().to_string();
        assert!(refused.contains("Stripe balance export") && refused.contains("\"Checking\""), "{refused}");
        assert!(read_file(Feed::Stripe, "Stripe", bank, &CsvOptions::default()).is_err());
        assert_eq!(read_file(Feed::GooglePlay, "Play", playcsv::SAMPLE, &CsvOptions::default()).unwrap().len(), 4);
        for (feed, other) in [(Feed::Bank, playcsv::SAMPLE), (Feed::Bank, appstore::SAMPLE), (Feed::GooglePlay, appstore::SAMPLE), (Feed::AppStore, stripe)] {
            assert!(read_file(feed, "Account", other, &CsvOptions::default()).unwrap_err().to_string().contains("import it into the account it belongs to"));
        }
    }
}
