//! Parses the App Store's monthly financial report.
//!
//! The report has a row per app, country and price for each of Apple's fiscal months, with what Apple owes
//! for it (the "partner share") in the currency of that storefront. Two things it leaves out are filled in
//! here: Apple's commission, from the rate the owner chose, and the dollar value of other currencies, from a
//! reference rate the caller supplies. Apple pays at its own bank's rate, so a small difference can remain.

use std::collections::{BTreeSet, HashMap};

use chrono::NaiveDate;

use crate::bankcsv::{header_key, sha, ParsedRow};
use crate::money::{cents_of, parse_millionths};
use crate::{invalid, CoreError, CoreResult, LineKind};

/// Dollars per unit of a currency on a day, in trillionths, so that currencies worth very little keep their digits.
pub type Rates = HashMap<(String, NaiveDate), i128>;

struct Row {
    ends: NaiveDate,
    title: String,
    country: String,
    currency: String,
    quantity: i128,
    /// What Apple owes, in millionths of the currency; negative for a return.
    share: i128,
    cells: Vec<String>,
}

fn cells_of(line: &str) -> Vec<String> {
    line.split('\t').map(|c| c.trim().trim_matches('"').to_string()).collect()
}

/// The header row, wherever it is, and the lines after it.
fn table(text: &str) -> Option<(Vec<String>, impl Iterator<Item = (usize, &str)>)> {
    let at = text.lines().position(|l| {
        let headers: Vec<String> = cells_of(l).iter().map(|c| header_key(c)).collect();
        ["start date", "end date", "extended partner share", "partner share currency"].iter().all(|n| headers.iter().any(|h| h == n))
    })?;
    let headers = cells_of(text.lines().nth(at)?).iter().map(|c| header_key(c)).collect();
    Some((headers, text.lines().enumerate().skip(at + 1).map(|(i, l)| (i + 1, l))))
}

pub fn looks_like_app_store(text: &str) -> bool {
    table(text).is_some()
}

fn rows_of(text: &str) -> CoreResult<Vec<Row>> {
    let Some((headers, lines)) = table(text) else {
        return invalid("this is not an App Store financial report: it has no \"Extended Partner Share\" column. In App Store Connect open Payments and Financial Reports and download the report for All Countries or Regions");
    };
    let column = |names: &[&str]| names.iter().find_map(|n| headers.iter().position(|h| h == n));
    let need = |names: &[&str]| column(names).ok_or_else(|| CoreError::Invalid(format!("this App Store report has no \"{}\" column", names[0])));
    let (ends_col, share_col, currency_col) = (need(&["end date"])?, need(&["extended partner share"])?, need(&["partner share currency"])?);
    let (quantity_col, sale_col) = (need(&["quantity"])?, need(&["sale or return", "sales or return"])?);
    let (title_col, country_col) = (column(&["title"]), column(&["country of sale"]));
    let mut rows = Vec::new();
    for (number, line) in lines {
        let cells = cells_of(line);
        let cell = |i: usize| cells.get(i).map(String::as_str).unwrap_or("");
        // Totals follow the rows; a row is what has a date where the date belongs.
        let Ok(ends) = NaiveDate::parse_from_str(cell(ends_col), "%m/%d/%Y") else { continue };
        let number_in = |i: usize| parse_millionths(cell(i)).map_err(|e| CoreError::Invalid(format!("line {number}: {e}")));
        let quantity = number_in(quantity_col)? / 1_000_000;
        let share = number_in(share_col)?.abs();
        let back = cell(sale_col).eq_ignore_ascii_case("r") || quantity < 0;
        rows.push(Row {
            ends,
            title: title_col.map(cell).unwrap_or("").to_string(),
            country: country_col.map(cell).unwrap_or("").to_string(),
            currency: cell(currency_col).to_uppercase(),
            quantity: quantity.abs(),
            share: if back { -share } else { share },
            cells,
        });
    }
    Ok(rows)
}

/// The currencies other than dollars in the report, each with the day to convert it on.
pub fn currencies(text: &str) -> CoreResult<BTreeSet<(String, NaiveDate)>> {
    Ok(rows_of(text)?.into_iter().filter(|r| r.currency != "USD" && r.share != 0).map(|r| (r.currency, r.ends)).collect())
}

/// `commission` is what Apple keeps of a sale, in percent; 0 leaves the sale as what Apple pays.
pub fn parse(text: &str, commission: u32, rates: &Rates) -> CoreResult<Vec<ParsedRow>> {
    if commission >= 100 {
        return invalid("Apple's commission is a percentage below 100");
    }
    let headers = table(text).map(|t| t.0).unwrap_or_default();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut rows = Vec::new();
    for row in rows_of(text)? {
        let said = row.cells.join("\u{1f}");
        let same = seen.entry(said.clone()).or_default();
        *same += 1;
        let (net, converted) = if row.currency == "USD" {
            (cents_of(row.share), String::new())
        } else {
            let Some(rate) = rates.get(&(row.currency.clone(), row.ends)) else {
                return invalid(format!("this report has sales in {}, and a file import cannot convert them; connect App Store Connect instead, which looks up the rate", row.currency));
            };
            let dollars = *rate as f64 / 1e12;
            // Four digits that say something, however small the currency.
            let places = if dollars >= 0.1 { 4 } else { (4 - dollars.log10().ceil() as i32).clamp(4, 10) as usize };
            (cents_of(row.share * rate / 1_000_000_000_000), format!(" ({} {:.2} at {dollars:.places$})", row.currency, row.share.abs() as f64 / 1e6))
        };
        if net == 0 {
            continue;
        }
        let whole = 100 - i64::from(commission);
        // Rounded to the nearest cent, away from zero at a half.
        let gross = (net * 200 + net.signum() * whole) / (2 * whole);
        let fee = net - gross;
        let country = if row.country.is_empty() { String::new() } else { format!(", {}", row.country) };
        let about = format!("{}{country}", if row.title.is_empty() { "app" } else { &row.title });
        let raw = serde_json::Value::Object(headers.iter().zip(&row.cells).map(|(h, v)| (h.clone(), v.as_str().into())).collect());
        let occurrence = same.to_string();
        let mut push = |part: &str, amount_cents: i64, description: String, kind: LineKind| {
            if amount_cents != 0 {
                rows.push(ParsedRow { posted_date: row.ends, amount_cents, description, external_id: None, raw: raw.clone(), dedup_key: sha(&["appstore", part, &said, &occurrence]), kind: Some(kind), collected_tax_cents: None });
            }
        };
        let (name, kind) = if net < 0 { ("refund", LineKind::Refund) } else { ("sale", LineKind::Sale) };
        push("sale", gross, format!("App Store {name}: {about}, {} sold{converted}", row.quantity).replace(if net < 0 { " sold" } else { "\u{0}" }, " returned"), kind);
        push("fee", fee, format!("App Store commission {commission}%: {about}"), LineKind::Fee);
    }
    Ok(rows)
}

#[cfg(test)]
pub(crate) const SAMPLE: &str = "Start Date\tEnd Date\tUPC\tISRC/ISBN\tVendor Identifier\tQuantity\tPartner Share\tExtended Partner Share\tPartner Share Currency\tSale or Return\tApple Identifier\tArtist/Show/Developer/Author\tTitle\tLabel/Studio/Network/Developer/Publisher\tGrid\tProduct Type Identifier\tISAN/Other Identifier\tCountry of Sale\tPre-order Flag\tPromo Code\tCustomer Price\tCustomer Currency\n\
09/27/2026\t10/31/2026\t\t\tpro\t2\t4.24\t8.48\tUSD\tS\t111\tAcme\tPro plan\t\t\tIAY\t\tUS\t\t\t4.99\tUSD\n\
09/27/2026\t10/31/2026\t\t\tpro\t1\t3.56\t3.56\tEUR\tS\t111\tAcme\tPro plan\t\t\tIAY\t\tDE\t\t\t4.99\tEUR\n\
09/27/2026\t10/31/2026\t\t\tpro\t-1\t4.24\t-4.24\tUSD\tR\t111\tAcme\tPro plan\t\t\tIAY\t\tUS\t\t\t-4.99\tUSD\n\
Total_Rows\t3\n";

#[cfg(test)]
mod tests {
    use super::*;

    fn rates() -> Rates {
        HashMap::from([(("EUR".to_string(), NaiveDate::from_ymd_opt(2026, 10, 31).unwrap()), 1_100_000_000_000)])
    }

    #[test]
    fn a_sale_and_apples_share_are_worked_out_from_what_apple_pays() {
        assert_eq!(currencies(SAMPLE).unwrap().into_iter().map(|c| c.0).collect::<Vec<_>>(), ["EUR"]);
        let rows = parse(SAMPLE, 15, &rates()).unwrap();
        let said: Vec<_> = rows.iter().map(|r| (r.kind.unwrap(), r.amount_cents)).collect();
        // 8.48 / 0.85 = 9.98; EUR 3.56 at 1.10 = 3.92, / 0.85 = 4.61; the return is the first sale's half.
        assert_eq!(said, [(LineKind::Sale, 998), (LineKind::Fee, -150), (LineKind::Sale, 461), (LineKind::Fee, -69), (LineKind::Refund, -499), (LineKind::Fee, 75)]);
        assert_eq!(rows.iter().map(|r| r.amount_cents).sum::<i64>(), 848 + 392 - 424, "together they are what Apple pays");
        assert_eq!(rows[2].description, "App Store sale: Pro plan, DE, 1 sold (EUR 3.56 at 1.1000)");
        assert_eq!(rows[4].description, "App Store refund: Pro plan, US, 1 returned");
        assert!(rows.iter().all(|r| r.posted_date.to_string() == "2026-10-31"));
    }

    #[test]
    fn without_a_rate_the_sale_is_what_apple_pays() {
        let rows = parse(SAMPLE, 0, &rates()).unwrap();
        assert_eq!(rows.iter().map(|r| r.amount_cents).collect::<Vec<_>>(), [848, 392, -424]);
    }

    #[test]
    fn a_currency_nobody_gave_a_rate_for_is_refused_by_name() {
        assert!(parse(SAMPLE, 15, &Rates::new()).unwrap_err().to_string().contains("sales in EUR"));
        assert!(parse("Date\tAmount\n", 15, &Rates::new()).unwrap_err().to_string().contains("not an App Store financial report"));
        assert!(!looks_like_app_store("Date,Amount\n"));
    }
}
