//! What to call a bank line. A bank's export often says only "Debit Card Purchase";
//! its statement says who was paid, wrapped in a terminal code, an address and a card mask.
//! These rules pull the name out. They never invent one: with nothing better, the bank's own words stand.

/// Words that begin a street address when they follow a merchant's name.
const NUMBER_WORDS: [&str; 3] = ["ONE", "TWO", "THREE"];

/// The merchant from a card purchase's statement details, such as
/// "510000 GOOGLE*WORKSPACE ACME. STREET ADDRESS NOT AVAICC GOOGLE.COM US XXXXXXXXXXXX0000".
fn card_merchant(details: &str) -> Option<String> {
    let mut tokens: Vec<&str> = details.split_whitespace().collect();
    // A leading terminal code and a trailing card mask are the bank's, not the merchant's.
    if tokens.len() > 1 && tokens[0].chars().all(|c| c.is_ascii_digit()) {
        tokens.remove(0);
    }
    if tokens.last().is_some_and(|t| t.starts_with("XXXX")) {
        tokens.pop();
    }
    let mut name: Vec<&str> = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        let address = (token.chars().all(|c| c.is_ascii_digit()) || NUMBER_WORDS.contains(token) || (*token == "STREET" && tokens.get(i + 1) == Some(&"ADDRESS"))) && i > 0;
        if address {
            break;
        }
        name.push(token);
    }
    let name = name.join(" ");
    // The statement gives the name 25 characters; anything longer is the address run into it.
    let name: String = name.chars().take(25).collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Whether the bank's description names nobody, so that a better name is worth showing.
pub fn generic(description: &str) -> bool {
    description.trim().to_lowercase().starts_with("debit card")
}

/// How to show the line: the merchant where the bank's description names nobody, else the description.
pub fn display_name(description: &str, details: Option<&str>) -> String {
    match details.filter(|_| generic(description)).and_then(card_merchant) {
        Some(merchant) => merchant,
        None => description.trim().to_string(),
    }
}

/// Who the money went to or came from, when the bank's words say so.
pub fn counterparty(description: &str, details: Option<&str>) -> Option<String> {
    if generic(description) {
        return details.and_then(card_merchant);
    }
    // "Online Transfer / Payment: Debit to CLOUDFLARE - JANE DOE", "…: Credit from STRIPE - ACME INC", "…: Credit APPLE INC."
    let after = description.split_once(": ").map(|(_, rest)| rest)?;
    let named = ["Debit to ", "Credit from ", "Credit ", "Debit "].iter().find_map(|lead| after.strip_prefix(lead))?;
    let name = named.split(" - ").next().unwrap_or(named).trim().trim_end_matches('*').trim();
    (!name.is_empty()).then(|| name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_purchase_is_named_after_its_merchant() {
        let name = |details: &str| display_name("Debit Card Purchase", Some(details));
        assert_eq!(name("510000 GOOGLE*WORKSPACE ACME. STREET ADDRESS NOT AVAICC GOOGLE.COM US XXXXXXXXXXXX0000"), "GOOGLE*WORKSPACE ACME.");
        assert_eq!(name("510000 GOOGLE*ADS1234567890 GOOG STREET ADDRESS NOT AVAICC GOOGLE.COM US XXXXXXXXXXXX0000"), "GOOGLE*ADS1234567890 GOOG");
        assert_eq!(name("510000 FASTLY 475 BRANNAN STREET SAN FRANCISCOCAUS XXXXXXXXXXXX0000"), "FASTLY");
        assert_eq!(name("510000 GITHUB, INC. 88 COLIN P KELLY JR. STSAN FRANCISCOCAUS XXXXXXXXXXXX0000"), "GITHUB, INC.");
        assert_eq!(name("00000007 MICROSOFT#G*****0003 ONE MICROSOFT WAY MSBILL.INFO WAUS XXXXXXXXXXXX0000"), "MICROSOFT#G*****0003");
        assert_eq!(name("510000 MICROSOFT STREET ADDRESS NOT AVAIMSBILL.INFO US XXXXXXXXXXXX0000"), "MICROSOFT");
        assert_eq!(name("0978 MICROSOFT#G*****0004 ONE MICROSOFT WAY MSBILL.INFO WAUS XXXXXXXXXXXX0000"), "MICROSOFT#G*****0004");
        assert_eq!(display_name("Debit Card Purchase", None), "Debit Card Purchase");
        assert_eq!(display_name("Interest Deposit", Some("")), "Interest Deposit");
    }

    #[test]
    fn a_description_that_names_someone_stands_and_gives_the_counterparty() {
        let transfer = "Online Transfer / Payment: Debit to CLOUDFLARE - JANE DOE";
        assert_eq!(display_name(transfer, Some("CLOUDFLARE CLOUDFLARE *****0001 XXXXXXXXXXXX0000")), transfer);
        assert_eq!(counterparty(transfer, None).as_deref(), Some("CLOUDFLARE"));
        assert_eq!(counterparty("Online Transfer / Payment: Credit from STRIPE - ACME INC", None).as_deref(), Some("STRIPE"));
        assert_eq!(counterparty("Online Transfer / Payment: Credit APPLE INC.", None).as_deref(), Some("APPLE INC."));
        assert_eq!(counterparty("Online Transfer / Payment: Debit to INTUIT * - ACME INC", None).as_deref(), Some("INTUIT"));
        assert_eq!(counterparty("Debit Card Purchase", Some("510000 OPENAI 1455 3RD STREET SAN FRANCISCOCAUS XXXXXXXXXXXX0000")).as_deref(), Some("OPENAI"));
        assert_eq!(counterparty("Debit Card Purchase", None), None);
        assert_eq!(counterparty("Interest Deposit", None), None);
    }
}
