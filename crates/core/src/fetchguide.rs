//! Where each vendor keeps its invoices, receipts and statements, for the job that collects them with a browser.
//!
//! These are starting points, not scripts: sites move things, and the agent is told to find its way from here.
//! A vendor with no guide is still fetched when the agent can tell from the entry where to look.

/// One vendor's billing pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guide {
    /// The name shown to the owner and the agent.
    pub vendor: &'static str,
    /// Lower-case words; one of them at the start of a word in an entry's memo or bank line names this vendor.
    pub words: &'static [&'static str],
    /// The page to open first.
    pub site: &'static str,
    /// Where the documents are from there, and which document supports a payment.
    pub how: &'static str,
}

pub const GUIDES: &[Guide] = &[
    Guide {
        vendor: "Google",
        words: &["google", "goog"],
        site: "https://payments.google.com/",
        how: "One payments profile covers Google Cloud, Google Ads, Workspace, Voice and Play. Open Activity for single payments and their receipts, or Documents for the monthly statements and invoices of each service. A card payment early in a month usually settles the ending balance of the previous month's statement for that service.",
    },
    Guide {
        vendor: "Microsoft",
        words: &["microsoft", "msft", "azure"],
        site: "https://portal.azure.com/",
        how: "Cost Management + Billing, then Invoices. Each invoice has a Download button; take the invoice PDF whose total equals the payment.",
    },
    Guide {
        vendor: "OpenAI",
        words: &["openai", "chatgpt"],
        site: "https://platform.openai.com/settings/organization/billing/history",
        how: "Billing history lists every charge with a link to its invoice and receipt. A ChatGPT subscription is billed separately: chatgpt.com, Settings, Subscription, Manage, invoice history.",
    },
    Guide {
        vendor: "Anthropic",
        words: &["anthropic", "claude"],
        site: "https://console.anthropic.com/settings/billing",
        how: "The billing page lists invoices for API credits. A Claude subscription is billed separately: claude.ai, Settings, Billing, invoice history.",
    },
    Guide {
        vendor: "Cloudflare",
        words: &["cloudflare"],
        site: "https://dash.cloudflare.com/",
        how: "Manage account, Billing, Invoices and documents. Each invoice downloads as a PDF.",
    },
    Guide {
        vendor: "GitHub",
        words: &["github"],
        site: "https://github.com/settings/billing",
        how: "Billing and licensing, Payment history. Each payment has a receipt to download.",
    },
    Guide { vendor: "fal", words: &["fal"], site: "https://fal.ai/dashboard/billing", how: "The billing page lists invoices; each opens or downloads as a PDF." },
    Guide { vendor: "Fastly", words: &["fastly"], site: "https://manage.fastly.com/billing/invoices", how: "Billing, Invoices. Each invoice downloads as a PDF." },
    Guide {
        vendor: "Intuit",
        words: &["intuit", "quickbooks"],
        site: "https://accounts.intuit.com/",
        how: "Products and billing, then the QuickBooks subscription's payment history; each payment has an invoice.",
    },
    Guide {
        vendor: "Apple",
        words: &["apple"],
        site: "https://reportaproblem.apple.com/",
        how: "Purchase history lists every charge, the developer programme's yearly fee included; open the purchase and its receipt.",
    },
    Guide {
        vendor: "Northwest Registered Agent",
        words: &["northwest"],
        site: "https://www.northwestregisteredagent.com/",
        how: "Sign in to the client account, then Invoices; paid invoices download as PDFs.",
    },
];

/// The guide for the vendor an entry's words name, if any. A guide word must begin a word of the text.
pub fn guide_for(text: &str) -> Option<&'static Guide> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    GUIDES.iter().find(|g| g.words.iter().any(|name| words.iter().any(|w| w.starts_with(name))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_names_its_vendor_by_a_word_not_by_letters_inside_one() {
        assert_eq!(guide_for("QB#0 Expense | Google | GOOGLE *PLAY").map(|g| g.vendor), Some("Google"));
        assert_eq!(guide_for("Debit Card Purchase MSFT *AZURE").map(|g| g.vendor), Some("Microsoft"));
        assert_eq!(guide_for("Buffalo Wings").map(|g| g.vendor), None, "'fal' inside a word is not the vendor");
        assert_eq!(guide_for("FAL.AI credits").map(|g| g.vendor), Some("fal"));
    }
}
