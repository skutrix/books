//! What a written reason says about the evidence behind it.

const PAPERS: [&str; 10] = ["invoice", "invoices", "receipt", "receipts", "document", "documents", "statement", "statements", "bill", "bills"];
/// Words that turn "attached" into something that is wanted, denied or only possible.
const NOT_THERE: [&str; 17] = ["no", "not", "none", "nothing", "never", "without", "missing", "lacks", "lack", "lacking", "isn't", "wasn't", "hasn't", "if", "once", "until", "should"];

/// Whether the text rests on a document it calls attached without saying which one. Such a claim can be checked
/// against the record it is about: another month's invoice attached to another payment does not make it true.
/// A sentence that names the document by number ("document #12") is taken as naming its evidence.
pub fn claims_attachment(text: &str) -> bool {
    sentences(&text.to_lowercase().replace('’', "'")).any(|sentence| {
        let words: Vec<&str> = sentence.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '#').filter(|w| !w.is_empty()).collect();
        let has = |list: &[&str]| words.iter().any(|w| list.contains(w));
        let numbered = words.iter().any(|w| w.strip_prefix('#').is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit())));
        has(&["attached"]) && has(&PAPERS) && !has(&NOT_THERE) && !numbered
    })
}

/// Splits at the end of a sentence or a clause, not at the point in an amount or a domain name.
fn sentences(text: &str) -> impl Iterator<Item = &str> {
    text.split(['\n', ';', '!', '?']).flat_map(|part| part.split(". "))
}

#[cfg(test)]
mod tests {
    use super::claims_attachment;

    #[test]
    fn only_a_bare_claim_that_a_document_is_attached_counts() {
        for claim in [
            "Approved: GOOGLE*SVCS ACME.COM is Google Voice; the attached invoice in this series confirms it. 6010 Telephone.",
            "The invoice for $12.00 is attached and agrees.",
            "**Receipt attached**",
        ] {
            assert!(claims_attachment(claim), "{claim}");
        }
        for fine in [
            "No invoice is attached to this line. The bank's words name the seller.",
            "The invoice isn’t attached yet.",
            "Document #12, attached to last month's payment, shows the same service.",
            "Monthly invoice from Google; $12.00 matches the usual charge.",
            "A fee attached to the card.",
            "Approve once the receipt is attached.",
        ] {
            assert!(!claims_attachment(fine), "{fine}");
        }
    }
}
