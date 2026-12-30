//! End-to-end tests of the storage layer against a real SQLite file.

use skutrix_books_core::salestax::{rate_key, FoundRate, Matched, Sale, TaxCategory};
use skutrix_books_core::bankcsv::CsvOptions;
use skutrix_books_core::ledger::{EntryDraft, LineDraft, SplitPart};
use skutrix_books_core::question::{Choice, Question};
use skutrix_books_core::rules::RuleDraft;
use skutrix_books_core::invoices::InvoiceState;
use skutrix_books_core::{Actor, EntityType, ProposalKind, ProposalStatus, Role, TaxBasis};
use chrono::NaiveDate;

use crate::{
    CreditLine, CreditNoteDraft, CreditUse, Customer, CustomerDraft, Description, DocumentFilter, EvidenceTarget, InvoiceDraft, InvoiceLineDraft, InvoicePage, NewDocument, PaidInvoice, PaperOf, PaymentChange,
    PaymentDraft, ProductDraft, RefundDraft, RegisterFilter, Store, StoreError, StoreResult, TaxRateDraft, TokenRequest,
};

const CSV: &str = "Date,Description,Amount,Reference\n\
01/05/2026,CLOUDFLARE INC,-25.00,R1\n\
01/06/2026,STRIPE TRANSFER,1200.50,R2\n\
01/07/2026,GOOGLE *CLOUD 4F2A,-310.10,R3\n";

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    human: Actor,
    maker: Actor,
    reviewer: Actor,
    company: i64,
    bank: i64,
    checking: i64,
    hosting: i64,
    sales: i64,
}

impl Fixture {
    async fn account(&self, code: &str) -> i64 {
        self.store.accounts(self.company).await.unwrap().into_iter().find(|a| a.code == code).unwrap().id
    }

    /// For tests about something else: the owner says that these accounts call for no document.
    async fn without_documents(self, codes: &[&str]) -> Self {
        for code in codes {
            self.store.set_document_rule(&self.human, self.company, self.account(code).await, Some(false)).await.unwrap();
        }
        self
    }
}

async fn actor(store: &Store, role: Role, label: &str, job: Option<&str>) -> Actor {
    let issued = store
        .issue_token(role, TokenRequest { label: label.into(), job_id: job.map(String::from), ..Default::default() })
        .await
        .unwrap();
    store.authenticate(&issued.token).await.unwrap().unwrap()
}

async fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("books.db")).await.unwrap();
    let human = actor(&store, Role::Human, "owner", None).await;
    let maker = actor(&store, Role::Maker, "maker", Some("job-1")).await;
    let reviewer = actor(&store, Role::Reviewer, "reviewer", Some("job-2")).await;
    let company = store.create_company(&human, "Acme Inc", EntityType::CCorp, TaxBasis::Cash).await.unwrap().id;
    let accounts = store.accounts(company).await.unwrap();
    let id = |code: &str| accounts.iter().find(|a| a.code == code).unwrap().id;
    let (checking, hosting, sales) = (id("1000"), id("6000"), id("4000"));
    let bank = store.create_bank_account(&human, company, "Amex Checking", "Amex", checking).await.unwrap().id;
    Fixture { _dir: dir, store, human, maker, reviewer, company, bank, checking, hosting, sales }
}

async fn import(f: &Fixture) -> crate::ImportSummary {
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "jan.csv", CSV, &CsvOptions::default()).await.unwrap()
}

async fn txn_id(f: &Fixture, description: &str) -> i64 {
    f.store.bank_transactions(f.company, None, 100).await.unwrap().into_iter().find(|t| t.description.contains(description)).unwrap().id
}

fn is_forbidden(err: &StoreError) -> bool {
    matches!(err, StoreError::Core(skutrix_books_core::CoreError::Forbidden(_)))
}

#[tokio::test]
async fn company_gets_entity_specific_accounts() {
    let f = fixture().await;
    let names: Vec<String> = f.store.accounts(f.company).await.unwrap().into_iter().map(|a| a.name).collect();
    assert!(names.contains(&"Common Stock".to_string()));
    assert!(!names.iter().any(|n| n.contains("Draw")));
}

#[tokio::test]
async fn tokens_expire_and_only_humans_administer() {
    let f = fixture().await;
    let expired = f.store.issue_token(Role::Maker, TokenRequest { label: "old".into(), ttl_seconds: Some(-5), ..Default::default() }).await.unwrap();
    assert!(f.store.authenticate(&expired.token).await.unwrap().is_none());
    assert!(f.store.authenticate("abk_not_a_token").await.unwrap().is_none());
    assert!(f.store.authenticate("system").await.unwrap().is_none());

    let err = f.store.create_company(&f.maker, "X", EntityType::CCorp, TaxBasis::Cash).await.unwrap_err();
    assert!(is_forbidden(&err));
    let err = f.store.create_token(&f.reviewer, Role::Human, TokenRequest::default()).await.unwrap_err();
    assert!(is_forbidden(&err));

    let first = f.store.rotate_ui_token().await.unwrap();
    let second = f.store.rotate_ui_token().await.unwrap();
    assert!(f.store.authenticate(&first.token).await.unwrap().is_none());
    assert_eq!(f.store.authenticate(&second.token).await.unwrap().unwrap().role, Role::Human);
}

#[tokio::test]
async fn reimporting_the_same_file_adds_nothing() {
    let f = fixture().await;
    let first = import(&f).await;
    assert_eq!((first.new_transactions, first.duplicates_skipped, first.uncategorized), (3, 0, 3));
    let second = import(&f).await;
    assert_eq!((second.new_transactions, second.duplicates_skipped, second.uncategorized), (0, 3, 3));
    assert_eq!(f.store.bank_transactions(f.company, None, 100).await.unwrap().len(), 3);

    // The reviewer role cannot import.
    let err = f.store.import_bank_csv(&f.reviewer, f.company, f.bank, "x.csv", CSV, &CsvOptions::default()).await.unwrap_err();
    assert!(is_forbidden(&err));
}

#[tokio::test]
async fn propose_review_post_happy_path() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;

    let proposal = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "Cloudflare is hosting").await.unwrap();
    assert_eq!(proposal.proposal.status, "proposed");
    assert_eq!(f.store.bank_transactions(f.company, Some("pending"), 10).await.unwrap().len(), 1);
    assert!(f.store.journal(f.company, None, 10).await.unwrap().is_empty(), "nothing posts before review");

    // The maker cannot approve, and neither can a second maker.
    assert!(is_forbidden(&f.store.approve_proposal(&f.maker, proposal.proposal.id, "").await.unwrap_err()));
    let other_maker = actor(&f.store, Role::Maker, "maker-2", None).await;
    assert!(is_forbidden(&f.store.approve_proposal(&other_maker, proposal.proposal.id, "").await.unwrap_err()));
    // A reviewer from the same job run cannot approve either.
    let same_job = actor(&f.store, Role::Reviewer, "reviewer-same-job", Some("job-1")).await;
    assert!(is_forbidden(&f.store.approve_proposal(&same_job, proposal.proposal.id, "").await.unwrap_err()));

    let approved = f.store.approve_proposal(&f.reviewer, proposal.proposal.id, "matches the invoice").await.unwrap();
    assert_eq!(approved.proposal.status, "posted");
    assert_eq!(approved.events.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(), ["proposed", "approved"]);

    let entry = f.store.journal_entry(approved.proposal.result_entry_id.unwrap()).await.unwrap();
    assert_eq!(entry.seq, 1);
    assert_eq!(entry.bank_transaction_id, Some(txn));
    assert_eq!(entry.posted_by, f.reviewer.token_id);
    let amounts: Vec<(i64, i64)> = entry.lines.iter().map(|l| (l.account_id, l.amount_cents)).collect();
    assert_eq!(amounts, vec![(f.checking, -2500), (f.hosting, 2500)]);

    let balances = f.store.trial_balance(f.company, None).await.unwrap();
    assert_eq!(balances.iter().map(|r| r.balance_cents).sum::<i64>(), 0);
    assert_eq!(balances.iter().find(|r| r.account_id == f.hosting).unwrap().balance_cents, 2500);
    let before = f.store.trial_balance(f.company, NaiveDate::from_ymd_opt(2026, 1, 4)).await.unwrap();
    assert!(before.iter().all(|r| r.balance_cents == 0));

    // Posted proposals cannot be approved twice, and the transaction cannot be booked twice.
    assert!(f.store.approve_proposal(&f.reviewer, proposal.proposal.id, "").await.is_err());
    let again = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "again").await.unwrap_err();
    assert!(matches!(again, StoreError::Conflict(_)), "{again:?}");
}

#[tokio::test]
async fn second_rejection_escalates_to_a_human() {
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "STRIPE").await;
    let bank_fees = f.account("6400").await;

    let p = f.store.propose_categorization(&f.maker, f.company, txn, bank_fees, None, "guess").await.unwrap().proposal;
    assert!(f.store.reject_proposal(&f.reviewer, p.id, "").await.is_err(), "a rejection needs a reason");
    let rejected = f.store.reject_proposal(&f.reviewer, p.id, "a deposit is not a bank fee").await.unwrap();
    assert_eq!(rejected.proposal.status, "rejected");
    assert_eq!(f.store.bank_transactions(f.company, Some("uncategorized"), 10).await.unwrap().len(), 3);

    // Only the proposer may revise.
    let other = actor(&f.store, Role::Maker, "maker-2", None).await;
    let payload = rejected.proposal.payload.0.clone();
    assert!(is_forbidden(&f.store.revise_proposal(&other, p.id, payload.clone(), "x").await.unwrap_err()));
    let revised = f.store.revise_proposal(&f.maker, p.id, payload, "still think so").await.unwrap();
    assert_eq!((revised.proposal.status.as_str(), revised.proposal.revision), ("proposed", 1));

    let escalated = f.store.reject_proposal(&f.reviewer, p.id, "still wrong").await.unwrap();
    assert_eq!(escalated.proposal.status, "escalated");
    assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, p.id, "").await.unwrap_err()));
    assert!(is_forbidden(&f.store.reject_proposal(&f.reviewer, p.id, "no").await.unwrap_err()));

    let decided = f.store.reject_proposal(&f.human, p.id, "agree with the reviewer").await.unwrap();
    assert_eq!(decided.proposal.status, "rejected");
    assert_eq!(f.store.proposals(f.company, Some(ProposalStatus::Escalated), 10).await.unwrap().len(), 0);

    // A fresh, correct proposal can then be made and approved.
    let good = f.store.propose_categorization(&f.maker, f.company, txn, f.sales, None, "Stripe payout").await.unwrap().proposal;
    let escalated = f.store.escalate_proposal(&f.reviewer, good.id, "should this go through clearing?", None).await.unwrap();
    assert_eq!(escalated.proposal.status, "escalated");
    assert_eq!(f.store.approve_proposal(&f.human, good.id, "fine for now").await.unwrap().proposal.status, "posted");
}

#[tokio::test]
async fn the_owner_answers_a_question() {
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "STRIPE").await;
    let (fees, bank) = (f.account("6400").await, f.account("1000").await);
    let choice = |label: &str, account_id, send_back| Choice { label: label.into(), account_id, send_back };
    let ask = |choices| Question { text: "Is this a sale or a refund of fees?".into(), choices };
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.sales, None, "a payout").await.unwrap();
    assert_eq!(p.category_account_id, Some(f.sales));
    let id = p.proposal.id;

    // Choices that could not be carried out are refused, and leave the proposal with the reviewer.
    for account in [bank, f.sales, 9999] {
        let wrong = ask(vec![choice("Sale", None, false), choice("Other", Some(account), false)]);
        assert!(f.store.escalate_proposal(&f.reviewer, id, "unclear", Some(&wrong)).await.is_err(), "{account}");
    }
    let good = ask(vec![choice("Sale", None, false), choice("Refund of fees", Some(fees), false), choice("Something private", None, true)]);
    let asked = f.store.escalate_proposal(&f.reviewer, id, "unclear", Some(&good)).await.unwrap();
    assert_eq!((asked.proposal.status.as_str(), asked.proposal.question.as_deref()), ("escalated", Some(good.text.as_str())));
    assert_eq!(asked.proposal.choices.as_ref().unwrap().0, good.choices);
    assert!(asked.events.last().unwrap().note.ends_with("- Something private"));

    // Only the owner answers. An answer in words, or a choice marked so, goes back to the reviewer and starts afresh.
    assert!(f.store.answer_proposal(&f.reviewer, id, Some(1), None, "").await.is_err());
    assert!(f.store.answer_proposal(&f.human, id, None, None, " ").await.is_err());
    assert!(f.store.answer_proposal(&f.human, id, Some(3), None, "").await.is_err());
    let back = f.store.answer_proposal(&f.human, id, Some(2), None, "Paid me back.").await.unwrap();
    assert_eq!((back.proposal.status.as_str(), back.proposal.revision, back.proposal.question), ("proposed", 0, None));
    let event = back.events.last().unwrap();
    assert_eq!((event.action.as_str(), event.note.as_str()), ("answered", "Something private\n\nPaid me back."));
    assert!(f.store.answer_proposal(&f.human, id, Some(1), None, "").await.is_err(), "nothing is asked any more");

    // A choice with another account posts it there, and the record says what was changed.
    f.store.escalate_proposal(&f.reviewer, id, "unclear", Some(&good)).await.unwrap();
    let posted = f.store.answer_proposal(&f.human, id, Some(1), None, "").await.unwrap();
    assert_eq!(posted.proposal.status, "posted");
    let note = posted.proposal.review_note.unwrap();
    assert!(note.starts_with("Refund of fees\n\nBooked to 6400 ") && note.contains(" instead of 4"), "{note}");
    let entry = f.store.journal_entry(posted.proposal.result_entry_id.unwrap()).await.unwrap();
    assert_eq!(entry.lines.iter().map(|l| l.account_id).collect::<Vec<_>>(), [bank, fees]);

    // Without choices, the owner can still name another account, but only for a bank line.
    let entry = EntryDraft { entry_date: NaiveDate::from_ymd_opt(2026, 3, 5).unwrap(), memo: "x".into(), lines: vec![
        LineDraft { account_id: fees, amount_cents: 100, memo: String::new() }, LineDraft { account_id: bank, amount_cents: -100, memo: String::new() } ] };
    let free = f.store.propose_journal_entry(&f.maker, f.company, &entry, "fee", None).await.unwrap();
    assert_eq!(free.category_account_id, None);
    f.store.escalate_proposal(&f.reviewer, free.proposal.id, "sure?", None).await.unwrap();
    assert!(f.store.answer_proposal(&f.human, free.proposal.id, None, Some(f.sales), "").await.is_err());
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);
}

#[tokio::test]
async fn a_new_session_cannot_dodge_the_revision_limit() {
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "STRIPE").await;
    let bank_fees = f.account("6400").await;

    // One maker run is rejected; a later run, with its own token, files a new proposal.
    let first = f.store.propose_categorization(&f.maker, f.company, txn, bank_fees, None, "guess").await.unwrap().proposal;
    assert_eq!(first.revision, 0);
    f.store.reject_proposal(&f.reviewer, first.id, "a deposit is not a bank fee").await.unwrap();
    let later_run = actor(&f.store, Role::Maker, "maker-2", None).await;
    let second = f.store.propose_categorization(&later_run, f.company, txn, f.sales, None, "sales then").await.unwrap().proposal;
    assert_eq!(second.revision, 1, "the earlier rejection carries over");
    let outcome = f.store.reject_proposal(&f.reviewer, second.id, "should go through clearing").await.unwrap();
    assert_eq!(outcome.proposal.status, "escalated", "the second rejection reaches the owner");

    // The owner's decision starts the line afresh.
    f.store.reject_proposal(&f.human, second.id, "use clearing").await.unwrap();
    let third = f.store.propose_categorization(&later_run, f.company, txn, f.sales, None, "per the owner").await.unwrap().proposal;
    assert_eq!(third.revision, 1, "only the one reviewer rejection counts; the owner's does not");

    // Rules are matched by pattern, ignoring case.
    let rule = |pattern: &str, account| RuleDraft { pattern: pattern.into(), account_id: account, memo: String::new() };
    let r1 = f.store.propose_rule(&f.maker, f.company, &rule("Apple Inc", f.sales), "payouts").await.unwrap().proposal;
    f.store.reject_proposal(&f.reviewer, r1.id, "wrong account").await.unwrap();
    let r2 = f.store.propose_rule(&later_run, f.company, &rule("APPLE INC", bank_fees), "again").await.unwrap().proposal;
    assert_eq!(f.store.reject_proposal(&f.reviewer, r2.id, "still wrong").await.unwrap().proposal.status, "escalated");
    let other = f.store.propose_rule(&later_run, f.company, &rule("GITHUB", bank_fees), "different").await.unwrap().proposal;
    assert_eq!(other.revision, 0);
}

#[tokio::test]
async fn approved_rule_books_existing_and_future_transactions() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    let rule = RuleDraft { pattern: "cloudflare".into(), account_id: f.hosting, memo: String::new() };
    let p = f.store.propose_rule(&f.maker, f.company, &rule, "always hosting").await.unwrap().proposal;
    assert!(f.store.rules(f.company).await.unwrap().is_empty(), "a rule is inactive until approved");

    let approved = f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    assert!(approved.proposal.result_rule_id.is_some());
    let posted = f.store.bank_transactions(f.company, Some("posted"), 10).await.unwrap();
    assert_eq!(posted.len(), 1);
    assert!(posted[0].description.contains("CLOUDFLARE"));
    let auto = f.store.proposal(posted[0].proposal_id.unwrap()).await.unwrap();
    assert_eq!(auto.proposal.proposed_by_role, "system");
    assert_eq!(auto.proposal.origin_rule_id, approved.proposal.result_rule_id);

    let more = "Date,Description,Amount,Reference\n02/05/2026,Cloudflare Inc,-27.00,R9\n02/06/2026,UNKNOWN VENDOR,-5.00,R10\n";
    let summary = f.store.import_bank_csv(&f.maker, f.company, f.bank, "feb.csv", more, &CsvOptions::default()).await.unwrap();
    assert_eq!((summary.new_transactions, summary.auto_posted, summary.uncategorized), (2, 1, 3));
    let hosting = f.store.trial_balance(f.company, None).await.unwrap().into_iter().find(|r| r.account_id == f.hosting).unwrap();
    assert_eq!(hosting.balance_cents, 5200);

    let duplicate = f.store.propose_rule(&f.maker, f.company, &rule, "again").await.unwrap().proposal;
    let err = f.store.approve_proposal(&f.reviewer, duplicate.id, "").await.unwrap_err();
    assert!(matches!(err, StoreError::Conflict(_)), "{err:?}");
}

#[tokio::test]
async fn entries_must_match_the_bank_line_and_the_company() {
    let f = fixture().await.without_documents(&["6000", "6010"]).await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;
    let date = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };

    let wrong_amount = EntryDraft { entry_date: date, memo: "x".into(), lines: vec![line(f.checking, -2400), line(f.hosting, 2400)] };
    assert!(f.store.propose_journal_entry(&f.maker, f.company, &wrong_amount, "r", Some(txn)).await.is_err());

    let unbalanced = EntryDraft { entry_date: date, memo: "x".into(), lines: vec![line(f.checking, -2500), line(f.hosting, 2400)] };
    assert!(f.store.propose_journal_entry(&f.maker, f.company, &unbalanced, "r", None).await.is_err());

    let other_company = f.store.create_company(&f.human, "Other", EntityType::SoleProp, TaxBasis::Cash).await.unwrap().id;
    let foreign = f.store.accounts(other_company).await.unwrap()[0].id;
    let cross = EntryDraft { entry_date: date, memo: "x".into(), lines: vec![line(f.checking, -2500), line(foreign, 2500)] };
    assert!(f.store.propose_journal_entry(&f.maker, f.company, &cross, "r", None).await.is_err());

    // A split across two expense accounts is fine as long as the bank side matches.
    let software = f.account("6010").await;
    let split = EntryDraft { entry_date: date, memo: "split".into(), lines: vec![line(f.checking, -2500), line(f.hosting, 2000), line(software, 500)] };
    let p = f.store.propose_journal_entry(&f.maker, f.company, &split, "part hosting, part software", Some(txn)).await.unwrap();
    assert_eq!(f.store.approve_proposal(&f.reviewer, p.proposal.id, "").await.unwrap().proposal.status, "posted");
}

#[tokio::test]
async fn the_owners_entry_posts_at_once_with_its_reason() {
    let f = fixture().await;
    let software = f.account("6010").await;
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let draft = EntryDraft {
        entry_date: NaiveDate::from_ymd_opt(2026, 1, 31).unwrap(),
        memo: "Move January software out of hosting".into(),
        lines: vec![line(software, 3000), line(f.sales, 2000), line(f.hosting, -5000)],
    };
    for agent in [&f.maker, &f.reviewer] {
        assert!(is_forbidden(&f.store.record_journal_entry(agent, f.company, &draft, "r").await.unwrap_err()), "only the owner posts without a review");
    }

    let page = f.store.record_journal_entry(&f.human, f.company, &draft, " It was booked to hosting ").await.unwrap();
    assert_eq!((page.entry.seq, page.entry.lines.len(), page.posted_by.as_str()), (1, 3, "owner"));
    let why = page.proposal.unwrap();
    assert_eq!((why.rationale.as_str(), why.proposed_by.as_str(), why.reviewed_by.as_deref()), ("It was booked to hosting", "owner", Some("owner")));
    let proposal = f.store.proposal(why.id).await.unwrap();
    assert_eq!((proposal.proposal.status.as_str(), proposal.proposal.result_entry_id), ("posted", Some(page.entry.id)));
    assert_eq!(proposal.events.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(), ["proposed", "approved"]);
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);
}

#[tokio::test]
async fn an_entry_that_cannot_be_posted_leaves_nothing_behind() {
    let f = fixture().await;
    let other = f.store.create_company(&f.human, "Example LLC", EntityType::LlcSingle, TaxBasis::Cash).await.unwrap().id;
    let foreign = f.store.accounts(other).await.unwrap()[0].id;
    let closed = f.account("6900").await;
    f.store.update_account(&f.human, closed, None, Some(false)).await.unwrap();
    f.store.lock_period(&f.human, f.company, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()).await.unwrap();
    let draft = |day: &str, lines: &[(i64, i64)]| EntryDraft {
        entry_date: day.parse().unwrap(),
        memo: "m".into(),
        lines: lines.iter().map(|(account_id, amount_cents)| LineDraft { account_id: *account_id, amount_cents: *amount_cents, memo: String::new() }).collect(),
    };
    let good = [(f.hosting, 5000), (f.sales, -5000)];
    for (entry, reason, says) in [
        (draft("2026-02-01", &[(f.hosting, 5000), (f.sales, -4999)]), "r", "does not balance"),
        (draft("2026-02-01", &[(f.hosting, 5000)]), "r", "at least two lines"),
        (draft("2026-02-01", &[(f.hosting, 5000), (f.sales, -5000), (f.checking, 0)]), "r", "zero amount"),
        (draft("2026-02-01", &[(f.hosting, 5000), (foreign, -5000)]), "r", "does not exist in this company"),
        (draft("2026-02-01", &[(f.hosting, 5000), (closed, -5000)]), "r", "inactive"),
        (draft("2026-02-01", &good), "  ", "say why"),
        (draft("2026-01-31", &good), "r", "locked through 2026-01-31"),
    ] {
        let err = f.store.record_journal_entry(&f.human, f.company, &entry, reason).await.unwrap_err();
        assert!(err.to_string().contains(says), "{says}: {err}");
    }
    assert!(f.store.journal(f.company, None, 10).await.unwrap().is_empty());
    assert!(f.store.proposals(f.company, None, 10).await.unwrap().is_empty(), "nothing is left waiting for a review");

    // The first open day is the day after the lock.
    f.store.record_journal_entry(&f.human, f.company, &draft("2026-02-01", &good), "r").await.unwrap();
}

#[tokio::test]
async fn the_owners_entry_is_linked_to_the_bank_line_it_accounts_for() {
    let f = fixture().await;
    import(&f).await;
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let draft = EntryDraft { entry_date: NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(), memo: "Hosting".into(), lines: vec![line(f.hosting, 2500), line(f.checking, -2500)] };
    let page = f.store.record_journal_entry(&f.human, f.company, &draft, "r").await.unwrap();
    assert_eq!((page.bank_lines.len(), page.bank_lines[0].how.as_str()), (1, "matched"), "so it is not booked a second time");
}

#[tokio::test]
async fn the_owner_splits_a_payment_over_several_accounts() {
    let f = fixture().await;
    import(&f).await;
    let software = f.account("6010").await;
    let fees = f.account("5000").await;
    let part = |account_id, amount_cents| SplitPart { account_id, amount_cents, memo: String::new() };
    let hosting = txn_id(&f, "CLOUDFLARE").await;
    let parts = [part(f.hosting, 2000), part(software, 500)];

    assert!(is_forbidden(&f.store.record_split(&f.maker, f.company, hosting, &parts, "", "r").await.unwrap_err()));
    let err = f.store.record_split(&f.human, f.company, hosting, &parts[..1], "", "r").await.unwrap_err();
    assert!(err.to_string().contains("at least two parts"), "{err}");
    let err = f.store.record_split(&f.human, f.company, hosting, &[part(f.hosting, 2000), part(software, 400)], "", "r").await.unwrap_err();
    assert!(err.to_string().contains("a difference of 1.00"), "{err}");
    assert!(f.store.record_split(&f.human, f.company, hosting, &parts, "", " ").await.is_err(), "a reason is required");
    assert_eq!(f.store.bank_transactions(f.company, Some("uncategorized"), 10).await.unwrap().len(), 3, "a refused split leaves the line as it was");

    let page = f.store.record_split(&f.human, f.company, hosting, &parts, "", "part hosting, part software").await.unwrap();
    assert_eq!((page.entry.memo.as_str(), page.bank_lines[0].id, page.bank_lines[0].how.as_str()), ("CLOUDFLARE INC", hosting, "booked"));
    let err = f.store.record_split(&f.human, f.company, hosting, &parts, "", "again").await.unwrap_err();
    assert!(matches!(err, StoreError::Conflict(_)), "{err}");

    // A deposit from which a fee was kept back.
    let deposit = txn_id(&f, "STRIPE").await;
    f.store.record_split(&f.human, f.company, deposit, &[part(f.sales, 125_050), part(fees, -5_000)], "January sales", "Stripe kept its fee").await.unwrap();
    let rows = f.store.trial_balance(f.company, None).await.unwrap();
    let balance = |id: i64| rows.iter().find(|r| r.account_id == id).unwrap().balance_cents;
    assert_eq!((balance(f.checking), balance(f.hosting), balance(software), balance(f.sales), balance(fees)), (117_550, 2_000, 500, -125_050, 5_000));

    // Neither a line that is kept out of the books nor one from a locked period is booked.
    let google = txn_id(&f, "GOOGLE").await;
    let parts = [part(f.hosting, 30_000), part(software, 1_010)];
    f.store.exclude_bank_transaction(&f.human, f.company, google, Some("not ours")).await.unwrap();
    assert!(f.store.record_split(&f.human, f.company, google, &parts, "", "r").await.unwrap_err().to_string().contains("excluded"));
    f.store.exclude_bank_transaction(&f.human, f.company, google, None).await.unwrap();
    f.store.lock_period(&f.human, f.company, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()).await.unwrap();
    assert!(f.store.record_split(&f.human, f.company, google, &parts, "", "r").await.unwrap_err().to_string().contains("locked through 2026-01-31"));
    assert_eq!(f.store.bank_transactions(f.company, Some("uncategorized"), 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn opening_balances_are_set_once_and_before_everything_else() {
    use crate::OpeningBalances;
    use skutrix_books_core::ledger::OpeningBalance;
    let f = fixture().await;
    import(&f).await;
    let (card, stock) = (f.account("2100").await, f.account("3000").await);
    let day = |d: &str| d.parse::<NaiveDate>().unwrap();
    let opening = |date: &str, rest| OpeningBalances {
        entry_date: day(date),
        balances: vec![OpeningBalance { account_id: f.checking, amount_cents: 100_000 }, OpeningBalance { account_id: card, amount_cents: 20_000 }],
        rest_account_id: rest,
        corrects_entry_id: None,
    };
    let set = |actor: &Actor, o: OpeningBalances| {
        let (f, actor) = (&f, actor.clone());
        async move { f.store.record_opening_balances(&actor, f.company, &o, "Closing balances of the old books").await }
    };
    assert_eq!(f.store.opening_state(f.company).await.unwrap().first_activity.as_deref(), Some("2026-01-05"));
    assert!(is_forbidden(&set(&f.maker, opening("2025-12-31", Some(stock))).await.unwrap_err()));
    let err = set(&f.human, opening("2025-12-31", None)).await.unwrap_err();
    assert!(err.to_string().contains("800.00 is not accounted for"), "a difference is reported, not booked: {err}");
    let err = set(&f.human, opening("2026-01-05", Some(stock))).await.unwrap_err();
    assert!(err.to_string().contains("would count twice"), "{err}");
    assert!(f.store.proposals(f.company, None, 10).await.unwrap().is_empty());

    // The bank's side knows nothing from before the first line until the balance is set. Its lines are all still open.
    let expected = |d: &'static str| {
        let f = &f;
        async move { f.store.reconciliation_report(f.company, f.bank, d.parse().unwrap(), None).await.unwrap().expected_statement_cents }
    };
    assert_eq!(expected("2026-01-31").await, 86_540);
    let page = set(&f.human, opening("2025-12-31", Some(stock))).await.unwrap();
    assert_eq!(page.entry.lines.iter().map(|l| (l.account_id, l.amount_cents)).collect::<Vec<_>>(), [(f.checking, 100_000), (card, -20_000), (stock, -80_000)]);
    assert_eq!((expected("2025-12-30").await, expected("2025-12-31").await, expected("2026-01-31").await), (0, 100_000, 186_540));
    let report = f.store.reconciliation_report(f.company, f.bank, day("2026-01-31"), None).await.unwrap();
    assert!(report.in_books_not_at_bank.is_empty(), "the bank had this money, so it does not wait to appear there");

    let err = set(&f.human, opening("2025-12-31", Some(stock))).await.unwrap_err();
    assert!(matches!(err, StoreError::Conflict(_)), "{err}");

    // Corrected as any entry is, and reconciling follows the correction.
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let right = EntryDraft { entry_date: day("2025-12-31"), memo: "Opening balances".into(), lines: vec![line(f.checking, 90_000), line(stock, -90_000)] };
    let corrected = f.store.correct_entry(&f.human, f.company, page.entry.id, &right, "read from the wrong page").await.unwrap();
    assert_eq!(expected("2026-01-31").await, 176_540);
    assert_eq!(f.store.opening_state(f.company).await.unwrap().entry_id, Some(corrected.entry.id));

    // Once reversed, they can be set again.
    let undo = f.store.propose_reversal(&f.human, corrected.entry.id, None, "start over").await.unwrap();
    f.store.approve_proposal(&f.human, undo.proposal.id, "").await.unwrap();
    assert_eq!(expected("2026-01-31").await, 86_540);
    f.store.lock_period(&f.human, f.company, day("2025-12-31")).await.unwrap();
    assert!(set(&f.human, opening("2025-12-31", Some(stock))).await.unwrap_err().to_string().contains("before a period is locked"));
    assert_eq!(f.store.opening_state(f.company).await.unwrap().entry_id, None);
}

#[tokio::test]
async fn older_history_comes_in_after_opening_balances_and_they_can_make_way_for_it() {
    use crate::OpeningBalances;
    use skutrix_books_core::ledger::OpeningBalance;
    let f = fixture().await;
    import(&f).await;
    let stock = f.account("3000").await;
    let set = |date: &str, cents: i64, corrects_entry_id| {
        let opening = OpeningBalances {
            entry_date: date.parse().unwrap(),
            balances: vec![OpeningBalance { account_id: f.checking, amount_cents: cents }],
            rest_account_id: Some(stock),
            corrects_entry_id,
        };
        let f = &f;
        async move { f.store.record_opening_balances(&f.human, f.company, &opening, "old books").await }
    };
    let warned = || async { f.store.position(f.company).await.unwrap().problems.iter().any(|p| p.kind == "opening") };
    let first = set("2025-12-31", 100_000, None).await.unwrap().entry.id;
    let state = f.store.opening_state(f.company).await.unwrap();
    assert_eq!((state.entry_id, state.entry_date.as_deref()), (Some(first), Some("2025-12-31")));
    assert_eq!(state.balances.iter().map(|b| (b.account_id, b.amount_cents)).collect::<Vec<_>>(), [(f.checking, 100_000), (stock, 100_000)], "as they are shown, not as debits and credits");
    assert!(!warned().await);

    // They are corrected from their own page too, but not twice over from a page that is out of date.
    let second = set("2025-12-31", 90_000, Some(first)).await.unwrap().entry;
    assert_eq!(second.corrects_entry_id, Some(first));
    assert!(matches!(set("2025-12-31", 80_000, Some(first)).await.unwrap_err(), StoreError::Conflict(_)));
    // Neither page moves them over something that is in the books already.
    assert!(set("2026-01-05", 90_000, Some(second.id)).await.unwrap_err().to_string().contains("count twice"));
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let later = EntryDraft { entry_date: "2026-02-01".parse().unwrap(), memo: "m".into(), lines: vec![line(f.checking, 90_000), line(stock, -90_000)] };
    assert!(f.store.correct_entry(&f.human, f.company, second.id, &later, "r").await.unwrap_err().to_string().contains("count twice"));

    // Nothing keeps older history out. That it counts twice is said until the balances make way.
    let older = "Date,Description,Amount,Reference\n06/01/2025,HOSTCO,-20.00,O1\n";
    assert_eq!(f.store.import_bank_csv(&f.human, f.company, f.bank, "2025.csv", older, &CsvOptions::default()).await.unwrap().new_transactions, 1);
    assert!(warned().await);
    let third = set("2025-05-31", 92_000, Some(second.id)).await.unwrap().entry.id;
    assert!(!warned().await);
    let history = EntryDraft { entry_date: "2024-03-01".parse().unwrap(), memo: "From the old books".into(), lines: vec![line(f.checking, 92_000), line(stock, -92_000)] };
    f.store.record_journal_entry(&f.human, f.company, &history, "history").await.unwrap();
    assert!(warned().await);
    let undo = f.store.propose_reversal(&f.human, third, None, "the history is complete").await.unwrap();
    f.store.approve_proposal(&f.human, undo.proposal.id, "").await.unwrap();
    assert!(!warned().await);

    // A locked period holds for them as for any entry.
    let fourth = set("2024-02-29", 100, None).await.unwrap().entry.id;
    f.store.lock_period(&f.human, f.company, "2024-12-31".parse().unwrap()).await.unwrap();
    assert!(set("2024-02-29", 200, Some(fourth)).await.unwrap_err().to_string().contains("locked"));
    assert_eq!(f.store.opening_state(f.company).await.unwrap().entry_id, Some(fourth), "a refused correction changes nothing");
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);
}

#[tokio::test]
async fn an_assistants_proposal_cannot_pass_for_opening_balances() {
    let f = fixture().await;
    let stock = f.account("3000").await;
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let draft = EntryDraft { entry_date: "2025-12-31".parse().unwrap(), memo: "m".into(), lines: vec![line(f.checking, 100_000), line(stock, -100_000)] };
    let p = f.store.propose_journal_entry(&f.maker, f.company, &draft, "r", None).await.unwrap().proposal;
    f.store.reject_proposal(&f.reviewer, p.id, "why?").await.unwrap();
    let mut payload = serde_json::to_value(&draft).unwrap();
    payload["opening_balances"] = true.into();
    f.store.revise_proposal(&f.maker, p.id, payload, "again").await.unwrap();
    f.store.approve_proposal(&f.human, p.id, "").await.unwrap();
    assert_eq!(f.store.opening_state(f.company).await.unwrap().entry_id, None);
    let report = f.store.reconciliation_report(f.company, f.bank, "2026-01-31".parse().unwrap(), None).await.unwrap();
    assert_eq!((report.in_books_not_at_bank.len(), report.expected_statement_cents), (1, 0));
}

#[tokio::test]
async fn locked_periods_reject_postings() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap().proposal;

    assert!(is_forbidden(&f.store.lock_period(&f.maker, f.company, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()).await.unwrap_err()));
    f.store.lock_period(&f.human, f.company, NaiveDate::from_ymd_opt(2026, 1, 31).unwrap()).await.unwrap();
    assert!(f.store.lock_period(&f.human, f.company, NaiveDate::from_ymd_opt(2026, 1, 1).unwrap()).await.is_err());

    let err = f.store.approve_proposal(&f.reviewer, p.id, "").await.unwrap_err();
    assert!(err.to_string().contains("locked"), "{err}");
    assert_eq!(f.store.proposal(p.id).await.unwrap().proposal.status, "proposed", "a failed approval changes nothing");
    assert!(f.store.journal(f.company, None, 10).await.unwrap().is_empty());
}

#[tokio::test]
async fn database_triggers_hold_without_the_application() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap().proposal;
    let pending = f.store.propose_categorization(&f.maker, f.company, txn_id(&f, "GOOGLE").await, f.hosting, None, "hosting").await.unwrap().proposal;
    let entry = f.store.approve_proposal(&f.reviewer, p.id, "").await.unwrap().proposal.result_entry_id.unwrap();
    let pool = &f.store.pool;

    let blocked = [
        format!("UPDATE journal_entries SET memo = 'edited' WHERE id = {entry}"),
        format!("DELETE FROM journal_entries WHERE id = {entry}"),
        format!("UPDATE journal_lines SET amount_cents = 1 WHERE entry_id = {entry}"),
        format!("DELETE FROM journal_lines WHERE entry_id = {entry}"),
        format!("INSERT INTO journal_lines (entry_id, line_no, account_id, amount_cents) VALUES ({entry}, 9, {}, 5)", f.hosting),
        format!("UPDATE bank_transactions SET amount_cents = 1 WHERE id = {txn}"),
        format!("DELETE FROM bank_transactions WHERE id = {txn}"),
        format!("UPDATE proposals SET payload = '{{}}' WHERE id = {}", p.id),
        format!("DELETE FROM proposals WHERE id = {}", pending.id),
        "DELETE FROM proposal_events".to_string(),
        "UPDATE proposal_events SET note = 'x'".to_string(),
        "INSERT INTO journal_entries (company_id, entry_date, posted) VALUES (1, '2026-01-01', 1)".to_string(),
        // The maker's own token, and another maker's, written straight into the review columns.
        format!("UPDATE proposals SET status = 'posted', reviewed_by = {} WHERE id = {}", f.maker.token_id, pending.id),
    ];
    for sql in blocked {
        let result = sqlx::query(sqlx::AssertSqlSafe(sql.clone())).execute(pool).await;
        assert!(result.is_err(), "should have been blocked: {sql}");
    }

    // An unbalanced or one-line entry cannot be posted even by raw SQL.
    let draft = sqlx::query("INSERT INTO journal_entries (company_id, entry_date) VALUES (?1, '2026-03-01')")
        .bind(f.company)
        .execute(pool)
        .await
        .unwrap()
        .last_insert_rowid();
    let post = format!(
        "UPDATE journal_entries SET posted = 1, seq = 2, prev_hash = 'p', hash = 'h', posted_at = 'now', posted_by = {} WHERE id = {draft}",
        f.human.token_id
    );
    sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO journal_lines (entry_id, line_no, account_id, amount_cents) VALUES ({draft}, 1, {}, 100)", f.hosting)))
        .execute(pool)
        .await
        .unwrap();
    let err = sqlx::query(sqlx::AssertSqlSafe(post.clone())).execute(pool).await.unwrap_err().to_string();
    assert!(err.contains("at least two lines"), "{err}");
    sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO journal_lines (entry_id, line_no, account_id, amount_cents) VALUES ({draft}, 2, {}, -99)", f.checking)))
        .execute(pool)
        .await
        .unwrap();
    let err = sqlx::query(sqlx::AssertSqlSafe(post)).execute(pool).await.unwrap_err().to_string();
    assert!(err.contains("does not balance"), "{err}");

    // Unposted leftovers never show in reports.
    assert_eq!(f.store.journal(f.company, None, 10).await.unwrap().len(), 1);
    assert_eq!(f.store.trial_balance(f.company, None).await.unwrap().iter().map(|r| r.balance_cents).sum::<i64>(), 0);
}

#[tokio::test]
async fn hash_chain_detects_tampering() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    for (description, account) in [("CLOUDFLARE", f.hosting), ("STRIPE", f.sales), ("GOOGLE", f.hosting)] {
        let txn = txn_id(&f, description).await;
        let p = f.store.propose_categorization(&f.maker, f.company, txn, account, None, "r").await.unwrap().proposal;
        f.store.approve_proposal(&f.reviewer, p.id, "").await.unwrap();
    }
    let report = f.store.verify_chain(f.company).await.unwrap();
    assert_eq!((report.entries, report.ok), (3, true));

    // Simulate someone editing the file directly with the triggers removed.
    let pool = &f.store.pool;
    sqlx::query("DROP TRIGGER journal_lines_no_update").execute(pool).await.unwrap();
    sqlx::query("UPDATE journal_lines SET amount_cents = amount_cents * 2 WHERE entry_id = (SELECT id FROM journal_entries WHERE seq = 2)")
        .execute(pool)
        .await
        .unwrap();
    let report = f.store.verify_chain(f.company).await.unwrap();
    assert!(!report.ok);
    assert!(report.problem.unwrap().contains("entry #2 has been altered"));
}

#[tokio::test]
async fn the_owner_can_review_revoke_and_regenerate_tokens() {
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "STRIPE").await;
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.sales, None, "payout").await.unwrap().proposal;
    f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    let chat = f.store.issue_token(Role::Interactive, TokenRequest { label: "desktop chat".into(), ..Default::default() }).await.unwrap();
    assert!(f.store.authenticate(&chat.token).await.unwrap().is_some());

    assert!(is_forbidden(&f.store.tokens(&f.maker).await.unwrap_err()));
    assert!(is_forbidden(&f.store.revoke_token(&f.reviewer, chat.id).await.unwrap_err()));
    let tokens = f.store.tokens(&f.human).await.unwrap();
    let find = |id: i64| tokens.iter().find(|t| t.id == id).unwrap();
    assert_eq!((find(f.maker.token_id).proposals, find(f.reviewer.token_id).reviews), (1, 1));
    assert_eq!((find(chat.id).kind.as_str(), find(chat.id).status.as_str()), ("connection", "active"));
    assert!(find(chat.id).last_used_at.is_some());
    assert_eq!(find(1).kind, "system");

    // Regenerating replaces the secret and keeps the role and label.
    let fresh = f.store.regenerate_token(&f.human, chat.id).await.unwrap();
    assert_eq!((fresh.role.as_str(), fresh.label.as_str()), ("interactive", "desktop chat"));
    assert!(f.store.authenticate(&chat.token).await.unwrap().is_none());
    assert!(f.store.authenticate(&fresh.token).await.unwrap().is_some());
    assert!(f.store.regenerate_token(&f.human, chat.id).await.is_err(), "the old token is revoked, so there is nothing to regenerate");

    f.store.revoke_token(&f.human, fresh.id).await.unwrap();
    assert!(f.store.authenticate(&fresh.token).await.unwrap().is_none());
    let tokens = f.store.tokens(&f.human).await.unwrap();
    assert_eq!(tokens.iter().find(|t| t.id == fresh.id).unwrap().status, "revoked");

    // Guard rails.
    assert!(f.store.revoke_token(&f.human, f.human.token_id).await.is_err(), "not the token in use");
    assert!(f.store.revoke_token(&f.human, 1).await.is_err(), "not the rules engine");
    assert!(f.store.regenerate_token(&f.human, 1).await.is_err());
    assert!(f.store.revoke_token(&f.human, 9999).await.is_err());
}

#[tokio::test]
async fn a_bank_account_can_be_made_together_with_its_account_in_the_books() {
    use skutrix_books_core::ledger::AccountDraft;
    use skutrix_books_core::{AccountSubtype, AccountType, Feed};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("books.db")).await.unwrap();
    let human = actor(&store, Role::Human, "owner", None).await;
    let company = store.create_company(&human, "Acme Inc", EntityType::CCorp, TaxBasis::Cash).await.unwrap().id;
    let subtype_of = async |code: &str| store.accounts(company).await.unwrap().into_iter().find(|a| a.code == code).map(|a| (a.kind, a.subtype));
    assert_eq!(subtype_of("1000").await, Some(("asset".into(), Some("bank".into()))));
    assert_eq!(subtype_of("2100").await, Some(("liability".into(), Some("credit_card".into()))));

    let draft = |code: &str, name: &str, kind, subtype| AccountDraft { code: code.into(), name: name.into(), kind, subtype };
    let card = draft("2110", "Visa", AccountType::Liability, Some(AccountSubtype::CreditCard));
    let visa = store.create_feed_account(&human, company, "Visa", "Chase", crate::LedgerAccount::New(card.clone()), Feed::Bank).await.unwrap();
    let made = store.accounts(company).await.unwrap().into_iter().find(|a| a.id == visa.ledger_account_id).unwrap();
    assert_eq!((made.code.as_str(), made.subtype.as_deref()), ("2110", Some("credit_card")));

    // Neither is made when one of them cannot be.
    let count = store.accounts(company).await.unwrap().len();
    let savings = draft("1010", "Savings", AccountType::Asset, Some(AccountSubtype::Bank));
    assert!(matches!(store.create_feed_account(&human, company, "Visa", "", crate::LedgerAccount::New(savings.clone()), Feed::Bank).await, Err(StoreError::Conflict(_))));
    assert!(matches!(store.create_feed_account(&human, company, "Other", "", crate::LedgerAccount::New(card), Feed::Bank).await, Err(StoreError::Conflict(_))));
    let wrong = draft("6050", "Wrong", AccountType::Expense, None);
    assert!(store.create_feed_account(&human, company, "Wrong", "", crate::LedgerAccount::New(wrong), Feed::Bank).await.is_err());
    assert_eq!((store.accounts(company).await.unwrap().len(), store.bank_accounts(company).await.unwrap().len()), (count, 1));

    // On its own, in the chart. The kind goes with the type, and stays while bank lines come into the account.
    let savings = store.add_account(&human, company, &savings).await.unwrap();
    assert!(store.add_account(&human, company, &draft("6060", "Odd", AccountType::Expense, Some(AccountSubtype::Bank))).await.is_err());
    assert!(store.set_account_subtype(&human, savings.id, Some(AccountSubtype::CreditCard)).await.is_err());
    assert_eq!(store.set_account_subtype(&human, savings.id, None).await.unwrap().subtype, None);
    assert!(matches!(store.set_account_subtype(&human, visa.ledger_account_id, None).await, Err(StoreError::Conflict(_))));

    // Importing into an ordinary asset account makes it a bank account.
    store.create_bank_account(&human, company, "Savings", "Chase", savings.id).await.unwrap();
    assert_eq!(subtype_of("1010").await, Some(("asset".into(), Some("bank".into()))));
}

#[tokio::test]
async fn a_save_waits_until_an_earlier_one_is_undone() {
    use skutrix_books_core::ledger::AccountDraft;
    use skutrix_books_core::AccountType;
    let f = fixture().await;
    let draft = AccountDraft { code: "6060".into(), name: "Travel".into(), kind: AccountType::Expense, subtype: None };

    // A refused save is undone in the background, so it can still hold the database when the next one starts.
    let refused = f.store.pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
    let undo = async {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        drop(refused);
    };
    let (saved, ()) = tokio::join!(f.store.add_account(&f.human, f.company, &draft), undo);
    assert_eq!(saved.unwrap().code, "6060");
}

#[tokio::test]
async fn history_is_brought_over_as_reviewed_accounts_and_one_batch() {
    use skutrix_books_core::ledger::{AccountDraft, BatchDraft};
    use skutrix_books_core::AccountType;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("books.db")).await.unwrap();
    let human = actor(&store, Role::Human, "owner", None).await;
    let chat = actor(&store, Role::Interactive, "chat", None).await;
    let reviewer = actor(&store, Role::Reviewer, "reviewer", Some("job-2")).await;
    let company = store.create_company_with(&human, "Acme Inc", EntityType::CCorp, TaxBasis::Cash, false).await.unwrap().id;
    assert!(store.accounts(company).await.unwrap().is_empty(), "no starter chart was asked for");

    // Accounts are proposed, and exist only once approved.
    let account = |code: &str, name: &str, kind| AccountDraft { code: code.into(), name: name.into(), kind, subtype: None };
    let mut ids = Vec::new();
    for draft in [account("1000", "Checking", AccountType::Asset), account("3000", "Owner Contribution", AccountType::Equity), account("6000", "Hosting", AccountType::Expense)] {
        let p = store.propose_account(&chat, company, &draft, "from the old books").await.unwrap().proposal;
        assert!(store.accounts(company).await.unwrap().iter().all(|a| a.code != draft.code));
        assert!(is_forbidden(&store.approve_proposal(&chat, p.id, "").await.unwrap_err()), "the proposer cannot approve");
        store.approve_proposal(&reviewer, p.id, "ok").await.unwrap();
        ids.push(store.accounts(company).await.unwrap().into_iter().find(|a| a.code == draft.code).unwrap().id);
    }
    let duplicate = store.propose_account(&chat, company, &account("1001", "checking", AccountType::Asset), "again").await;
    assert!(matches!(duplicate, Err(StoreError::Conflict(_))), "same name, different case");
    assert!(store.propose_account(&chat, company, &account("10 00", "Spaced", AccountType::Asset), "x").await.is_err());

    // A batch posts all of its entries in date order, or none.
    let entry = |date: &str, memo: &str, debit: i64, credit: i64, cents: i64| EntryDraft {
        entry_date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
        memo: memo.into(),
        lines: vec![
            LineDraft { account_id: debit, amount_cents: cents, memo: String::new() },
            LineDraft { account_id: credit, amount_cents: -cents, memo: String::new() },
        ],
    };
    let (checking, equity, hosting) = (ids[0], ids[1], ids[2]);
    let mut unbalanced = entry("2025-11-01", "bad", hosting, checking, 500);
    unbalanced.lines[1].amount_cents = -499;
    let bad = BatchDraft { source: "old books".into(), entries: vec![entry("2025-10-13", "ok", checking, equity, 10_000), unbalanced] };
    let err = store.propose_journal_batch(&chat, company, &bad, "x").await.unwrap_err().to_string();
    assert!(err.contains("entry 2 of the batch"), "{err}");
    let unknown = BatchDraft { source: "old books".into(), entries: vec![entry("2025-10-13", "ok", checking, 9999, 100)] };
    assert!(store.propose_journal_batch(&chat, company, &unknown, "x").await.is_err());

    let batch = BatchDraft {
        source: "old books".into(),
        entries: vec![entry("2025-11-02", "hosting", hosting, checking, 2_500), entry("2025-10-13", "owner deposit", checking, equity, 10_000)],
    };
    let p = store.propose_journal_batch(&chat, company, &batch, "2 entries, debits 125.00").await.unwrap().proposal;
    assert!(store.journal(company, None, 10).await.unwrap().is_empty());
    assert_eq!(store.approve_proposal(&reviewer, p.id, "totals agree").await.unwrap().proposal.status, "posted");

    let journal = store.journal(company, None, 10).await.unwrap();
    assert_eq!(journal.iter().map(|e| e.memo.as_str()).collect::<Vec<_>>(), ["hosting", "owner deposit"], "newest first, so posted oldest first");
    let balance = |id: i64, rows: &[crate::TrialBalanceRow]| rows.iter().find(|r| r.account_id == id).map(|r| r.balance_cents).unwrap_or(0);
    let tb = store.trial_balance(company, None).await.unwrap();
    assert_eq!((balance(checking, &tb), balance(equity, &tb), balance(hosting, &tb)), (7_500, -10_000, 2_500));
    assert!(store.verify_chain(company).await.unwrap().ok);

    // The owner can rename an account and turn it off; an account that is off takes no postings.
    assert!(is_forbidden(&store.update_account(&chat, hosting, Some("x"), None).await.unwrap_err()));
    let renamed = store.update_account(&human, hosting, Some(" Cloud Hosting "), Some(false)).await.unwrap();
    assert_eq!((renamed.name.as_str(), renamed.is_active), ("Cloud Hosting", false));
    let more = BatchDraft { source: "old books".into(), entries: vec![entry("2025-12-01", "late", hosting, checking, 100)] };
    assert!(store.propose_journal_batch(&chat, company, &more, "x").await.is_err());
}

#[tokio::test]
async fn statements_and_reversals() {
    let f = fixture().await;
    let equity = f.account("3000").await;
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    let post = |date: &'static str, memo: &'static str, debit: i64, credit: i64, cents: i64| {
        let (store, human, company) = (&f.store, &f.human, f.company);
        async move {
            let draft = EntryDraft {
                entry_date: day(date),
                memo: memo.into(),
                lines: vec![
                    LineDraft { account_id: debit, amount_cents: cents, memo: String::new() },
                    LineDraft { account_id: credit, amount_cents: -cents, memo: String::new() },
                ],
            };
            let p = store.propose_journal_entry(human, company, &draft, "test", None).await.unwrap().proposal;
            store.approve_proposal(human, p.id, "").await.unwrap().proposal.result_entry_id.unwrap()
        }
    };
    post("2025-11-01", "owner puts in money", f.checking, equity, 100_000).await;
    post("2025-12-01", "hosting last year", f.hosting, f.checking, 30_000).await;
    post("2026-02-01", "sale", f.checking, f.sales, 50_000).await;
    let mistake = post("2026-03-01", "hosting charged twice", f.hosting, f.checking, 5_000).await;
    post("2026-03-01", "hosting", f.hosting, f.checking, 5_000).await;

    // Profit and loss covers only the dates asked for.
    let year = f.store.profit_and_loss(f.company, Some(day("2026-01-01")), Some(day("2026-12-31"))).await.unwrap();
    assert_eq!((year.income.total_cents, year.expenses.total_cents, year.net_income_cents), (50_000, 10_000, 40_000));
    let all = f.store.profit_and_loss(f.company, None, None).await.unwrap();
    assert_eq!(all.net_income_cents, 10_000);
    assert!(f.store.profit_and_loss(f.company, Some(day("2026-02-01")), Some(day("2026-01-01"))).await.is_err());

    // The balance sheet balances and separates earlier years' earnings.
    let sheet = f.store.balance_sheet(f.company, day("2026-12-31")).await.unwrap();
    assert!(sheet.balanced);
    assert_eq!((sheet.assets.total_cents, sheet.equity.total_cents), (110_000, 110_000));
    let line = |name: &str| sheet.equity.lines.iter().find(|l| l.name.starts_with(name)).map(|l| l.amount_cents);
    assert_eq!((line("Retained earnings"), line("Net income")), (Some(-30_000), Some(40_000)));
    let last_year = f.store.balance_sheet(f.company, day("2025-12-31")).await.unwrap();
    assert!(last_year.balanced && last_year.assets.total_cents == 70_000);

    // An agent proposes a reversal; once approved it cancels the entry and both point at each other.
    let p = f.store.propose_reversal(&f.maker, mistake, None, "charged twice").await.unwrap().proposal;
    assert!(f.store.journal_entry(mistake).await.unwrap().reversed_by_entry_id.is_none());
    let reversal_id = f.store.approve_proposal(&f.reviewer, p.id, "duplicate confirmed").await.unwrap().proposal.result_entry_id.unwrap();
    let reversal = f.store.journal_entry(reversal_id).await.unwrap();
    assert_eq!(reversal.reverses_entry_id, Some(mistake));
    assert!(reversal.memo.starts_with("Reversal of entry #4 (2026-03-01)"), "{}", reversal.memo);
    assert_eq!(f.store.journal_entry(mistake).await.unwrap().reversed_by_entry_id, Some(reversal_id));
    let year = f.store.profit_and_loss(f.company, Some(day("2026-01-01")), Some(day("2026-12-31"))).await.unwrap();
    assert_eq!(year.expenses.total_cents, 5_000);
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);

    // An entry is reversed once, a reversal is not reversed, and a reversal cannot be altered into something else.
    assert!(matches!(f.store.propose_reversal(&f.maker, mistake, None, "again").await, Err(StoreError::Conflict(_))));
    assert!(f.store.propose_reversal(&f.maker, reversal_id, None, "undo the undo").await.is_err());
    assert!(f.store.propose_reversal(&f.maker, 9999, None, "x").await.is_err());
    let other = post("2026-04-01", "another", f.hosting, f.checking, 700).await;
    let p = f.store.propose_reversal(&f.maker, other, Some(day("2026-05-01")), "wrong").await.unwrap().proposal;
    assert_eq!(p.payload.0["entry_date"], "2026-05-01");
    f.store.reject_proposal(&f.reviewer, p.id, "why?").await.unwrap();
    let mut altered = p.payload.0.clone();
    altered["lines"][0]["amount_cents"] = (-701).into();
    altered["lines"][1]["amount_cents"] = 701.into();
    assert!(f.store.revise_proposal(&f.maker, p.id, altered, "bigger").await.is_err());
}

/// Posts a two-line entry as the owner and returns its id.
async fn post(f: &Fixture, date: &str, memo: &str, debit: i64, credit: i64, cents: i64) -> i64 {
    let draft = EntryDraft {
        entry_date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
        memo: memo.into(),
        lines: vec![
            LineDraft { account_id: debit, amount_cents: cents, memo: String::new() },
            LineDraft { account_id: credit, amount_cents: -cents, memo: String::new() },
        ],
    };
    let p = f.store.propose_journal_entry(&f.human, f.company, &draft, "test", None).await.unwrap().proposal;
    f.store.approve_proposal(&f.human, p.id, "").await.unwrap().proposal.result_entry_id.unwrap()
}

#[tokio::test]
async fn bank_lines_already_in_the_books_are_linked_not_booked_twice() {
    let f = fixture().await;
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    // History brought over from another system, with no bank lines behind it.
    let cloudflare = post(&f, "2026-01-05", "Cloudflare", f.hosting, f.checking, 2_500).await;
    post(&f, "2026-01-06", "Stripe payout", f.checking, f.sales, 120_050).await;
    let check = post(&f, "2026-01-20", "Check not yet cashed", f.hosting, f.checking, 1_000).await;

    // Importing the bank's file for the same days links what is there and leaves the rest.
    let summary = import(&f).await;
    assert_eq!((summary.new_transactions, summary.matched, summary.uncategorized), (3, 2, 1));
    let lines = f.store.bank_transactions(f.company, None, 10).await.unwrap();
    let line = |text: &str| lines.iter().find(|t| t.description.contains(text)).unwrap().clone();
    assert_eq!((line("CLOUDFLARE").status.as_str(), line("CLOUDFLARE").entry_id), ("matched", Some(cloudflare)));
    assert_eq!(line("GOOGLE").status, "uncategorized");
    assert_eq!(f.store.pending_work(f.company, skutrix_books_core::jobs::JobKey::Categorize).await.unwrap(), 1);
    assert_eq!(f.store.trial_balance(f.company, None).await.unwrap().iter().find(|r| r.account_id == f.checking).unwrap().balance_cents, 116_550);

    // A linked line cannot be booked again.
    let again = f.store.propose_categorization(&f.maker, f.company, line("CLOUDFLARE").id, f.hosting, None, "hosting").await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");

    // The books against the statement: the check is not at the bank yet, the Google charge is not in the books yet.
    let report = f.store.reconciliation_report(f.company, f.bank, day("2026-01-31"), Some(86_540)).await.unwrap();
    assert_eq!(report.ledger_balance_cents, 116_550);
    assert_eq!(report.in_books_not_at_bank.iter().map(|l| l.entry_id).collect::<Vec<_>>(), [check]);
    assert_eq!(report.at_bank_not_in_books.iter().map(|t| t.amount_cents).collect::<Vec<_>>(), [-31_010]);
    assert_eq!((report.expected_statement_cents, report.difference_cents), (86_540, Some(0)));
    assert_eq!((report.imported_from.as_deref(), report.imported_through.as_deref()), (Some("2026-01-05"), Some("2026-01-07")));
    let early = f.store.reconciliation_report(f.company, f.bank, day("2026-01-05"), None).await.unwrap();
    assert_eq!((early.ledger_balance_cents, early.expected_statement_cents, early.difference_cents), (-2_500, -2_500, None));

    // A reconciliation is recorded only when the books agree.
    let wrong = f.store.record_reconciliation(&f.maker, f.company, f.bank, day("2026-01-31"), 86_000, "").await;
    assert!(wrong.unwrap_err().to_string().contains("difference of -5.40"));
    assert!(f.store.record_reconciliation(&f.reviewer, f.company, f.bank, day("2026-01-31"), 86_540, "").await.is_err());
    let recorded = f.store.record_reconciliation(&f.maker, f.company, f.bank, day("2026-01-31"), 86_540, "January statement").await.unwrap();
    assert_eq!((recorded.statement_balance_cents, recorded.recorded_by_label.as_str()), (86_540, "maker"));
    let report = f.store.reconciliation_report(f.company, f.bank, day("2026-02-28"), None).await.unwrap();
    assert_eq!(report.last_recorded.unwrap().statement_date, "2026-01-31");

    // When two entries fit one line, nothing is linked until someone chooses.
    let first = post(&f, "2026-02-02", "Coffee", f.hosting, f.checking, 400).await;
    let second = post(&f, "2026-02-04", "Coffee again", f.hosting, f.checking, 400).await;
    let csv = "Date,Description,Amount,Reference\n02/03/2026,COFFEE,-4.00,R9\n";
    let summary = f.store.import_bank_csv(&f.maker, f.company, f.bank, "feb.csv", csv, &CsvOptions::default()).await.unwrap();
    assert_eq!(summary.matched, 0);
    let coffee = f.store.bank_transactions(f.company, Some("uncategorized"), 10).await.unwrap().into_iter().find(|t| t.description == "COFFEE").unwrap();
    let candidates = f.store.match_candidates(f.company, coffee.id).await.unwrap();
    assert_eq!(candidates.iter().map(|c| (c.entry_id, c.days_apart)).collect::<Vec<_>>(), [(first, 1), (second, 1)]);
    assert!(candidates[0].other_accounts.contains("6000"));
    assert!(f.store.match_bank_transaction(&f.maker, f.company, coffee.id, cloudflare, "").await.is_err(), "a different amount");
    assert!(f.store.match_bank_transaction(&f.reviewer, f.company, coffee.id, first, "").await.is_err());
    let linked = f.store.match_bank_transaction(&f.maker, f.company, coffee.id, first, "the first coffee").await.unwrap();
    assert_eq!((linked.status.as_str(), linked.entry_id), ("matched", Some(first)));
    assert!(matches!(f.store.match_bank_transaction(&f.maker, f.company, coffee.id, second, "").await, Err(StoreError::Conflict(_))));

    // Two equal charges on one day are two equal entries: either pairing is right, so both are linked.
    let twins = [post(&f, "2026-03-01", "Label fee", f.hosting, f.checking, 1_000).await, post(&f, "2026-03-01", "Label fee", f.hosting, f.checking, 1_000).await];
    let csv = "Date,Description,Amount\n03/01/2026,LABELS INC,-10.00\n03/01/2026,LABELS INC,-10.00\n";
    let summary = f.store.import_bank_csv(&f.maker, f.company, f.bank, "mar.csv", csv, &CsvOptions::default()).await.unwrap();
    assert_eq!(summary.matched, 2);
    let mut linked: Vec<i64> = f.store.bank_transactions(f.company, Some("matched"), 50).await.unwrap().iter().filter(|t| t.description == "LABELS INC").filter_map(|t| t.entry_id).collect();
    linked.sort();
    assert_eq!(linked, twins);
    // Three equal lines on one day for two entries are left alone: nothing says which line is the extra one.
    post(&f, "2026-04-01", "Fee", f.hosting, f.checking, 700).await;
    post(&f, "2026-04-01", "Fee", f.hosting, f.checking, 700).await;
    let csv = "Date,Description,Amount\n04/01/2026,FEE,-7.00\n04/01/2026,FEE,-7.00\n04/01/2026,FEE,-7.00\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "apr.csv", csv, &CsvOptions::default()).await.unwrap().matched, 0);

    // Equal sales on consecutive days go to their own days' entries, though each is within reach of the other's.
    let days = [post(&f, "2026-05-20", "Sale", f.checking, f.sales, 499).await, post(&f, "2026-05-21", "Sale", f.checking, f.sales, 499).await];
    let csv = "Date,Description,Amount\n05/20/2026,SALE A,4.99\n05/21/2026,SALE B,4.99\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "may.csv", csv, &CsvOptions::default()).await.unwrap().matched, 2);
    let linked = f.store.bank_transactions(f.company, Some("matched"), 50).await.unwrap();
    let entry_of = |text: &str| linked.iter().find(|t| t.description == text).unwrap().entry_id.unwrap();
    assert_eq!([entry_of("SALE A"), entry_of("SALE B")], days);

    // Only the owner removes a link.
    assert!(f.store.unmatch_bank_transaction(&f.maker, f.company, coffee.id).await.is_err());
    let unlinked = f.store.unmatch_bank_transaction(&f.human, f.company, coffee.id).await.unwrap();
    assert_eq!((unlinked.status.as_str(), unlinked.unlinked_entry_id), ("uncategorized", Some(first)));
    // The removal is undone by linking the line to the same entry again.
    let again = f.store.match_bank_transaction(&f.human, f.company, coffee.id, first, "linked again").await.unwrap();
    assert_eq!((again.status.as_str(), again.entry_id, again.unlinked_entry_id), ("matched", Some(first), None));
    f.store.unmatch_bank_transaction(&f.human, f.company, coffee.id).await.unwrap();
    assert_eq!(f.store.match_candidates(f.company, coffee.id).await.unwrap().len(), 2);
}

const STRIPE_CSV: &str = "id,Type,Source,Amount,Fee,Net,Currency,Created (UTC),Available On (UTC),Description\n\
txn_1,charge,ch_1,20.00,0.88,19.12,usd,2026-01-05 18:02,2026-01-07 00:00,Subscription creation\n\
txn_2,payout,po_1,-19.12,0.00,-19.12,usd,2026-01-08 03:10,2026-01-08 00:00,STRIPE PAYOUT\n";

#[tokio::test]
async fn stripe_sales_fees_and_payouts_flow_through_a_clearing_account() {
    let f = fixture().await;
    let clearing = f.account("1200").await;
    let fees = f.account("5000").await;
    let stripe = f.store.create_feed_account(&f.human, f.company, "Stripe balance", "Stripe", crate::LedgerAccount::Existing(clearing), skutrix_books_core::Feed::Stripe).await.unwrap();
    assert_eq!(stripe.feed, "stripe");

    // Each kind of file goes only into its own kind of account.
    let options = CsvOptions::default();
    let wrong = f.store.import_bank_csv(&f.maker, f.company, f.bank, "stripe.csv", STRIPE_CSV, &options).await;
    assert!(wrong.unwrap_err().to_string().contains("Stripe balance export"));
    assert!(f.store.import_bank_csv(&f.maker, f.company, stripe.id, "bank.csv", CSV, &options).await.is_err());
    assert!(f.store.bank_transactions(f.company, None, 10).await.unwrap().is_empty());

    // The charge arrives as a sale and a fee; the payout as money leaving the Stripe balance.
    let summary = f.store.import_bank_csv(&f.maker, f.company, stripe.id, "stripe.csv", STRIPE_CSV, &options).await.unwrap();
    assert_eq!((summary.rows_in_file, summary.new_transactions, summary.uncategorized), (3, 3, 3));
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, stripe.id, "stripe.csv", STRIPE_CSV, &options).await.unwrap().new_transactions, 0);
    let lines = f.store.bank_transactions_of(f.company, Some(stripe.id), None, 10).await.unwrap();
    let line = |text: &str| lines.iter().find(|t| t.description.starts_with(text)).unwrap().id;
    for (id, account) in [(line("Charge"), f.sales), (line("Stripe fee"), fees)] {
        let p = f.store.propose_categorization(&f.maker, f.company, id, account, None, "from Stripe").await.unwrap().proposal;
        f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    }

    // The payout reaches the bank a day later. Booking the bank's line as a transfer
    // from Stripe also settles Stripe's payout line, so it is not booked twice.
    let bank_csv = "Date,Description,Amount,Reference\n01/09/2026,STRIPE TRANSFER,19.12,B1\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "bank.csv", bank_csv, &options).await.unwrap();
    let deposit = f.store.bank_transactions_of(f.company, Some(f.bank), None, 10).await.unwrap().remove(0);
    let p = f.store.propose_categorization(&f.maker, f.company, deposit.id, clearing, None, "Stripe payout").await.unwrap().proposal;
    let entry = f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.result_entry_id;
    let payout = f.store.bank_transactions_of(f.company, Some(stripe.id), Some("matched"), 10).await.unwrap();
    assert_eq!(payout.iter().map(|t| (t.description.as_str(), t.entry_id)).collect::<Vec<_>>(), [("Payout: STRIPE PAYOUT", entry)]);
    assert_eq!(f.store.pending_work(f.company, skutrix_books_core::jobs::JobKey::Categorize).await.unwrap(), 0);

    let balances = f.store.trial_balance(f.company, None).await.unwrap();
    let balance = |id: i64| balances.iter().find(|r| r.account_id == id).unwrap().balance_cents;
    assert_eq!((balance(f.checking), balance(clearing), balance(f.sales), balance(fees)), (1_912, 0, -2_000, 88));

    // Stripe's own balance reconciles to zero after the payout, and to the net sale before it.
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    let after = f.store.reconciliation_report(f.company, stripe.id, day("2026-01-31"), Some(0)).await.unwrap();
    assert_eq!((after.expected_statement_cents, after.difference_cents), (0, Some(0)));
    assert!(after.in_books_not_at_bank.is_empty() && after.at_bank_not_in_books.is_empty());
    let before = f.store.reconciliation_report(f.company, stripe.id, day("2026-01-07"), None).await.unwrap();
    assert_eq!(before.expected_statement_cents, 1_912);
    // On the day between, the payout has left Stripe but the books date the transfer a day later.
    let between = f.store.reconciliation_report(f.company, stripe.id, day("2026-01-08"), None).await.unwrap();
    assert_eq!((between.ledger_balance_cents, between.at_bank_not_in_books_cents, between.expected_statement_cents), (1_912, -1_912, 0));
}

#[tokio::test]
async fn an_account_register_narrows_by_date_amount_side_and_words() {
    let f = fixture().await;
    post(&f, "2026-01-05", "Hosting January", f.hosting, f.checking, 2500).await;
    post(&f, "2026-02-05", "Hosting February", f.hosting, f.checking, 2500).await;
    post(&f, "2026-02-10", "Customer payment", f.checking, f.sales, 9900).await;
    post(&f, "2026-03-02", "Domain name", f.hosting, f.checking, 1200).await;
    let csv = "Date,Description,Amount,Reference\n03/02/2026,NAMECHEAP INC,-12.00,N1\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "mar.csv", csv, &CsvOptions::default()).await.unwrap().matched, 1);

    let all = f.store.account_register(f.company, f.checking, &RegisterFilter::default(), 100).await.unwrap();
    assert_eq!((all.all_lines, all.shown_lines, all.balance_cents), (4, 4, 9900 - 2500 - 2500 - 1200));
    // Newest first, each with the balance after it.
    assert_eq!(all.lines.iter().map(|l| l.balance_cents).collect::<Vec<_>>(), [3700, 4900, -5000, -2500]);
    assert!(all.lines[0].other_accounts.contains("Hosting") || !all.lines[0].other_accounts.is_empty());

    let show = |filter: RegisterFilter| {
        let f = &f;
        async move { f.store.account_register(f.company, f.checking, &filter, 100).await.unwrap() }
    };
    let february = show(RegisterFilter { from: NaiveDate::from_ymd_opt(2026, 2, 1), to: NaiveDate::from_ymd_opt(2026, 2, 28), ..Default::default() }).await;
    assert_eq!((february.shown_lines, february.shown_total_cents, february.shown_debits_cents, february.shown_credits_cents), (2, 7400, 9900, -2500));
    // The balance column still counts the lines that are not shown.
    assert_eq!(february.lines.iter().map(|l| l.balance_cents).collect::<Vec<_>>(), [4900, -5000]);
    assert_eq!(show(RegisterFilter { min_cents: Some(2500), max_cents: Some(2500), ..Default::default() }).await.shown_lines, 2);
    assert_eq!(show(RegisterFilter { side: Some("debit".into()), ..Default::default() }).await.shown_lines, 1);
    assert_eq!(show(RegisterFilter { text: Some("hosting FEBRUARY".into()), ..Default::default() }).await.shown_lines, 1);
    // Words are also looked for in what the bank called a linked line.
    let by_bank_name = show(RegisterFilter { text: Some("namecheap".into()), ..Default::default() }).await;
    assert_eq!((by_bank_name.shown_lines, by_bank_name.lines[0].memo.as_str()), (1, "Domain name"));
    assert_eq!(f.store.account_register(f.company, f.checking, &RegisterFilter::default(), 2).await.unwrap().lines.len(), 2);
    assert!(f.store.account_register(f.company, f.checking, &RegisterFilter { side: Some("up".into()), ..Default::default() }, 10).await.is_err());
    assert!(f.store.account_register(f.company + 1, f.checking, &RegisterFilter::default(), 10).await.is_err());
}

#[tokio::test]
async fn every_bank_line_is_counted_and_can_be_reached_however_many_there_are() {
    let f = fixture().await;
    let mut csv = String::from("Date,Description,Amount,Reference\n");
    for n in 0..1200 {
        let day = NaiveDate::from_ymd_opt(2023, 1, 1).unwrap() + chrono::Duration::days(n);
        csv += &format!("{},PURCHASE {n},-{}.00,R{n}\n", day.format("%m/%d/%Y"), n + 1);
    }
    csv += "12/31/2022,REFUND,7.00,R-IN\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "long.csv", &csv, &CsvOptions::default()).await.unwrap();
    let show = |view: &'static str, filter: RegisterFilter, limit: i64| {
        let f = &f;
        async move { f.store.bank_lines(f.company, f.bank, view, &filter, limit).await.unwrap() }
    };

    let newest = show("review", RegisterFilter::default(), 100).await;
    assert_eq!((newest.review, newest.posted, newest.excluded, newest.shown_lines, newest.lines.len()), (1201, 0, 0, 1201, 100));
    assert_eq!(newest.months.iter().map(|m| m.lines).sum::<i64>(), 1201);
    assert_eq!((newest.months[0].month.as_str(), newest.months.last().unwrap().month.as_str()), ("2026-04", "2022-12"));
    // The parts follow on from each other, down to the oldest line.
    let second = show("review", RegisterFilter { skip: 100, ..Default::default() }, 100).await;
    assert!(second.lines[0].posted_date < newest.lines[99].posted_date);
    let last = show("review", RegisterFilter { skip: 1200, ..Default::default() }, 100).await;
    assert_eq!((last.lines.len(), last.lines[0].description.as_str()), (1, "REFUND"));

    // Filters look through all of the lines, and leave the counts of the views alone.
    let january = RegisterFilter { from: NaiveDate::from_ymd_opt(2023, 1, 1), to: NaiveDate::from_ymd_opt(2023, 1, 31), ..Default::default() };
    let january = show("review", january, 100).await;
    assert_eq!((january.shown_lines, january.review, january.shown_total_cents), (31, 1201, -49_600));
    let incoming = show("review", RegisterFilter { side: Some("debit".into()), ..Default::default() }, 100).await;
    assert_eq!((incoming.shown_lines, incoming.lines[0].amount_cents), (1, 700));
    let by_amount = show("review", RegisterFilter { text: Some("$1,150.00".into()), ..Default::default() }, 100).await;
    assert_eq!(by_amount.lines.iter().map(|t| t.description.as_str()).collect::<Vec<_>>(), ["PURCHASE 1149"]);

    f.store.exclude_bank_transaction(&f.human, f.company, last.lines[0].id, Some("a duplicate")).await.unwrap();
    let excluded = show("excluded", RegisterFilter::default(), 100).await;
    assert_eq!((excluded.review, excluded.excluded, excluded.lines.len()), (1200, 1, 1));
    assert!(f.store.bank_lines(f.company, f.bank, "hidden", &RegisterFilter::default(), 100).await.is_err());
    assert!(f.store.bank_lines(f.company + 1, f.bank, "review", &RegisterFilter::default(), 100).await.unwrap().lines.is_empty());
}

#[tokio::test]
async fn listing_bank_lines_does_not_read_the_whole_journal_for_each() {
    let f = fixture().await;
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!("EXPLAIN QUERY PLAN {}", crate::bank::BANK_TRANSACTIONS_SQL)))
        .bind(f.company)
        .bind(None::<String>)
        .bind(None::<i64>)
        .bind(-1)
        .bind(f.bank)
        .fetch_all(&f.store.pool)
        .await
        .unwrap();
    // A step that only names what it looks through reads all of it.
    let steps: Vec<&str> = plan.iter().map(|step| step.3.as_str()).collect();
    assert!(steps.iter().any(|step| step.contains("journal_entries_by_bank_line")) && !steps.contains(&"SEARCH x"), "{steps:#?}");
}

#[tokio::test]
async fn the_journal_is_read_by_day_and_narrowed_across_all_entries() {
    let f = fixture().await;
    post(&f, "2026-02-05", "Hosting February", f.hosting, f.checking, 2500).await;
    post(&f, "2026-02-10", "Customer payment", f.checking, f.sales, 9900).await;
    // Posted last, but the oldest day.
    post(&f, "2026-01-05", "Hosting January", f.hosting, f.checking, 2500).await;
    let show = |account: Option<i64>, filter: RegisterFilter| {
        let f = &f;
        async move { f.store.journal_page(f.company, account, &filter, 100).await.unwrap() }
    };
    let memos = |page: &crate::JournalPage| page.entries.iter().map(|e| e.memo.clone()).collect::<Vec<_>>();

    let all = show(None, RegisterFilter::default()).await;
    assert_eq!(memos(&all), ["Customer payment", "Hosting February", "Hosting January"]);
    assert_eq!(all.months.iter().map(|m| (m.month.as_str(), m.lines)).collect::<Vec<_>>(), [("2026-02", 2), ("2026-01", 1)]);
    assert_eq!(all.entries[0].lines.len(), 2);
    assert_eq!(memos(&show(None, RegisterFilter { skip: 2, ..Default::default() }).await), ["Hosting January"]);

    let hosting = show(Some(f.hosting), RegisterFilter::default()).await;
    assert_eq!((hosting.all_entries, hosting.shown_entries), (3, 2));
    assert_eq!(memos(&show(None, RegisterFilter { text: Some("january hosting".into()), ..Default::default() }).await), ["Hosting January"]);
    assert_eq!(memos(&show(None, RegisterFilter { text: Some("#2".into()), ..Default::default() }).await), ["Customer payment"]);
    assert_eq!(memos(&show(None, RegisterFilter { text: Some("99.00".into()), ..Default::default() }).await), ["Customer payment"]);
    let february = RegisterFilter { from: NaiveDate::from_ymd_opt(2026, 2, 1), to: NaiveDate::from_ymd_opt(2026, 2, 28), ..Default::default() };
    assert_eq!(show(None, february).await.shown_entries, 2);
}

#[tokio::test]
async fn documents_are_kept_once_unchanged_and_attached_as_evidence() {
    let f = fixture().await;
    let entry = post(&f, "2026-03-02", "Domain name", f.hosting, f.checking, 1200).await;
    let csv = "Date,Description,Amount,Reference\n03/02/2026,DEBIT CARD PURCHASE,-12.00,N1\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "mar.csv", csv, &CsvOptions::default()).await.unwrap().matched, 1);
    let line = f.store.bank_transactions(f.company, None, 10).await.unwrap()[0].id;

    let invoice = b"Namecheap Inc\nInvoice 88213\nDomain renewal acme.example\nTotal $12.00\n".to_vec();
    let new = |bytes: &[u8]| NewDocument { filename: "C:\\Downloads\\namecheap-88213.txt".into(), bytes: bytes.to_vec(), source: "upload".into(), ..Default::default() };
    // A reviewer cannot add evidence; a maker can. The same file is kept once.
    assert!(matches!(f.store.add_document(&f.reviewer, f.company, new(&invoice)).await, Err(StoreError::Core(_))));
    let added = f.store.add_document(&f.maker, f.company, new(&invoice)).await.unwrap();
    assert!(!added.already_kept && added.document.has_text);
    assert_eq!((added.document.filename.as_str(), added.document.media_type.as_str(), added.document.kind.as_str()), ("namecheap-88213.txt", "text/plain", "other"));
    let again = f.store.add_document(&f.human, f.company, new(&invoice)).await.unwrap();
    assert!(again.already_kept && again.document.id == added.document.id);
    assert!(f.store.add_document(&f.maker, f.company, new(&[0, 159, 146, 150])).await.is_err());
    let id = added.document.id;

    // What it is can be corrected; the file and where it came from cannot.
    let described = Description { kind: Some(skutrix_books_core::DocumentKind::Invoice), counterparty: Some("Namecheap".into()), amount_cents: Some(1200), ..Default::default() };
    // No date is given, so the rules have nothing to place it by and it stays unattached.
    let detail = f.store.describe_document(&f.maker, f.company, id, &described, "read from the invoice").await.unwrap();
    assert_eq!((detail.document.kind.as_str(), detail.document.counterparty.as_str(), detail.document.amount_cents), ("invoice", "Namecheap", Some(1200)));
    assert!(skutrix_books_core::doctext::appears_in(detail.text.as_deref().unwrap(), "total $12.00"));
    assert!(sqlx::query("UPDATE documents SET sha256 = 'x' WHERE id = ?1").bind(id).execute(&f.store.pool).await.is_err());
    assert!(sqlx::query("DELETE FROM documents WHERE id = ?1").bind(id).execute(&f.store.pool).await.is_err());

    // Found by words in its text, and listed as unattached until it is attached.
    let find = |text: &str, unattached: bool| DocumentFilter { text: Some(text.into()), unattached: Some(unattached), ..Default::default() };
    assert_eq!(f.store.documents(f.company, &find("renewal NAMECHEAP", true), 10).await.unwrap().len(), 1);
    assert_eq!(f.store.documents(f.company, &find("cloudflare", false), 10).await.unwrap().len(), 0);

    // Attached to the bank line, it is evidence for the entry that line is in the books as, and the reverse.
    let detail = f.store.attach_document(&f.maker, f.company, id, EvidenceTarget::BankLine(line), "the invoice for this charge").await.unwrap();
    assert_eq!((detail.links.len(), detail.document.attached_to), (1, 1));
    assert!(detail.links[0].target.contains("DEBIT CARD PURCHASE"), "{}", detail.links[0].target);
    assert!(matches!(f.store.attach_document(&f.maker, f.company, id, EvidenceTarget::BankLine(line), "").await, Err(StoreError::Conflict(_))));
    assert!(f.store.attach_document(&f.maker, f.company, id, EvidenceTarget::Entry(entry + 100), "").await.is_err());
    assert_eq!(f.store.evidence(f.company, EvidenceTarget::Entry(entry)).await.unwrap().len(), 1);
    assert_eq!(f.store.journal_entry(entry).await.unwrap().documents, 1);
    assert_eq!(f.store.bank_transactions(f.company, None, 10).await.unwrap()[0].documents, 1);
    assert_eq!(f.store.account_register(f.company, f.hosting, &RegisterFilter::default(), 10).await.unwrap().lines[0].documents, 1);
    assert_eq!(f.store.documents(f.company, &find("namecheap", true), 10).await.unwrap().len(), 0);

    // Evidence is taken off with a reason, and the link stays on file.
    let link = detail.links[0].id;
    assert!(f.store.detach_document(&f.reviewer, f.company, link, "wrong").await.is_err());
    assert!(f.store.detach_document(&f.human, f.company, link, " ").await.is_err());
    let detail = f.store.detach_document(&f.human, f.company, link, "belongs to the April charge").await.unwrap();
    assert_eq!((detail.document.attached_to, detail.links.len(), detail.links[0].removed_note.as_deref()), (0, 1, Some("belongs to the April charge")));
    assert_eq!(detail.events.iter().map(|e| e.action.as_str()).collect::<Vec<_>>(), ["added", "described", "attached", "detached"]);
    assert!(sqlx::query("DELETE FROM document_links WHERE id = ?1").bind(link).execute(&f.store.pool).await.is_err());
    assert!(sqlx::query("UPDATE document_links SET removed_note = 'x' WHERE id = ?1").bind(link).execute(&f.store.pool).await.is_err());
    assert_eq!(f.store.journal_entry(entry).await.unwrap().documents, 0);
    // What the owner took off, a maker does not put back by either way to the record. A chat does, as the owner asks it to.
    for target in [EvidenceTarget::Entry(entry), EvidenceTarget::BankLine(line)] {
        let refused = f.store.attach_document(&f.maker, f.company, id, target, "").await.unwrap_err();
        assert!(is_forbidden(&refused) && refused.to_string().contains("April charge"), "{refused}");
    }
    let chat = actor(&f.store, Role::Interactive, "chat", None).await;
    f.store.attach_document(&chat, f.company, id, EvidenceTarget::Entry(entry), "").await.unwrap();
    assert_eq!(f.store.evidence(f.company, EvidenceTarget::BankLine(line)).await.unwrap().len(), 1);
    // Attached to the entry, it comes off by way of the bank line, and a maker may take it off as the owner did not attach it.
    f.store.detach_evidence(&f.maker, f.company, id, EvidenceTarget::BankLine(line), "for April").await.unwrap();
    assert!(f.store.evidence(f.company, EvidenceTarget::Entry(entry)).await.unwrap().is_empty());
    assert!(f.store.detach_evidence(&f.maker, f.company, id, EvidenceTarget::Entry(entry), "again").await.is_err());
    // Attached to both, it comes off both. What the owner attached, a maker leaves.
    for target in [EvidenceTarget::Entry(entry), EvidenceTarget::BankLine(line)] {
        f.store.attach_document(&f.human, f.company, id, target, "").await.unwrap();
    }
    assert!(is_forbidden(&f.store.detach_evidence(&f.maker, f.company, id, EvidenceTarget::Entry(entry), "x").await.unwrap_err()));
    let off = f.store.detach_evidence(&chat, f.company, id, EvidenceTarget::Entry(entry), "the owner says so").await.unwrap();
    assert_eq!(off.document.attached_to, 0);
    f.store.attach_document(&f.human, f.company, id, EvidenceTarget::Entry(entry), "").await.unwrap();

    // The file is served only while it matches what was kept.
    let (document, bytes) = f.store.document_file(f.company, id).await.unwrap();
    assert_eq!(bytes, invoice);
    assert!(f.store.verify_documents(f.company).await.unwrap().is_empty());
    let path = f._dir.path().join("documents").join(&document.stored_path);
    std::fs::write(&path, b"Total $1,200.00").unwrap();
    assert!(matches!(f.store.document_file(f.company, id).await, Err(StoreError::Conflict(_))));
    assert_eq!(f.store.verify_documents(f.company).await.unwrap()[0].problem, "the file has changed since it was kept");
    std::fs::remove_file(&path).unwrap();
    assert_eq!(f.store.verify_documents(f.company).await.unwrap()[0].problem, "the file is missing");
}

#[tokio::test]
async fn a_statement_names_sellers_imports_what_is_missing_and_reconciles() {
    let f = fixture().await;
    // The bank's export names no seller and misses the month's last two lines.
    let csv = "Date,Description,Amount,Reference\n03/02/2026,Debit Card Purchase,-25.00,1111\n03/09/2026,Online Transfer / Payment: Credit,250.00,2222\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "march.csv", csv, &CsvOptions::default()).await.unwrap();

    let text = STATEMENT.to_string();
    let add = |text: String, name: &str| NewDocument { filename: name.into(), bytes: text.into_bytes(), source: "agent".into(), source_detail: String::new(), description: Description::default() };

    // A statement that does not add up changes nothing.
    let bad = f.store.add_document(&f.maker, f.company, add(text.replace(" -$25.00 $975.00", " -$25.20 $975.00"), "bad.txt")).await.unwrap();
    let refused = f.store.read_statement(&f.maker, f.company, bad.document.id, Some(f.bank)).await.unwrap_err().to_string();
    assert!(refused.contains("does not agree with itself") && refused.contains("should be 974.80"), "{refused}");
    // One whose amount contradicts the books changes nothing either.
    let other = text.replace(" -$25.00 $975.00", " -$25.20 $974.80").replace("$1,225.00", "$1,224.80").replace("$1,175.00", "$1,174.80").replace("$1,175.13", "$1,174.93").replace("-$75.00", "-$75.20");
    let other = f.store.add_document(&f.maker, f.company, add(other, "other.txt")).await.unwrap();
    let refused = f.store.read_statement(&f.maker, f.company, other.document.id, Some(f.bank)).await.unwrap_err().to_string();
    assert!(refused.contains("the books have it as -25.00"), "{refused}");
    assert_eq!(f.store.bank_transactions(f.company, None, 50).await.unwrap().len(), 2);

    let kept = f.store.add_document(&f.maker, f.company, add(text, "march.txt")).await.unwrap();
    assert!(f.store.read_statement(&f.reviewer, f.company, kept.document.id, Some(f.bank)).await.is_err());
    let done = f.store.read_statement(&f.maker, f.company, kept.document.id, Some(f.bank)).await.unwrap();
    assert_eq!((done.lines, done.already_in_books, done.imported, done.details_added), (4, 2, 2, 4), "{done:?}");
    assert!(done.not_on_statement.is_empty());
    assert_eq!((done.document.document.kind.as_str(), done.document.document.period_end.as_deref(), done.document.document.amount_cents), ("statement", Some("2026-03-31"), Some(117_513)));
    // Nothing is categorized yet, so the books cannot agree with the statement, and it says so.
    assert!(done.reconciliation.is_none() && done.reconciliation_note.starts_with("not reconciled"), "{}", done.reconciliation_note);

    let lines = f.store.bank_transactions(f.company, None, 50).await.unwrap();
    assert_eq!(lines.len(), 4);
    let purchase = lines.iter().find(|l| l.amount_cents == -2500).unwrap();
    assert_eq!((purchase.description.as_str(), purchase.details.as_deref()), ("Debit Card Purchase", Some("510000 HOSTCO*SERVERS HOSTCO.EXAMPLE US XXXXXXXXXXXX0000")));
    let imported = lines.iter().find(|l| l.amount_cents == -5000).unwrap();
    assert_eq!((imported.description.as_str(), imported.external_id.as_deref()), ("Debit Card Purchase 510000 TOOLS INC 1 MAIN STREET", Some("3333")));

    // Reading it again does nothing more, and the bank's later export of the same lines adds nothing.
    let again = f.store.read_statement(&f.maker, f.company, kept.document.id, None).await.unwrap();
    assert_eq!((again.already_in_books, again.imported, again.details_added), (4, 0, 0));
    let later = "Date,Description,Amount,Reference\n03/18/2026,Debit Card Purchase,-50.00,3333\n03/31/2026,Interest Deposit,0.13,4444\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "late.csv", later, &CsvOptions::default()).await.unwrap().new_transactions, 0);
}

const STATEMENT: &str = "
Business Checking Account Statement
Statement Date: 03/31/2026  Account Ending: *9911  Account Name: Operations
Accounts offered by American Express National Bank. Member FDIC.
Beginning Balance as of 03/01/2026 $1,000.00
Total Credits This Period $250.13
Total Debits This Period -$75.00
Ending Balance as of 03/31/2026 $1,175.13
Account Activity
Date Description Credits Debits Balance
03/01/2026 Beginning Balance $1,000.00
03/02/2026 Debit Card Purchase
510000 HOSTCO*SERVERS
HOSTCO.EXAMPLE US XXXXXXXXXXXX0000
ID 000001111
 -$25.00 $975.00
03/09/2026 Online Transfer / Payment: Credit
PAYCO TRANSFER *****0001
ID 000002222
 $250.00 $1,225.00
03/18/2026 Debit Card Purchase
510000 TOOLS INC 1 MAIN STREET
ID 000003333
 -$50.00 $1,175.00
03/31/2026 Interest Deposit
ID 000004444 $0.13 $1,175.13
03/31/2026 Ending Balance $1,175.13
";

/// The text of a statement whose layout no fixed reader knows.
const OTHER_BANK: &str = "
First Example Bank   Member FDIC
Business Checking   Account ending 4410
March 1, 2026 through March 31, 2026
Beginning Balance $1,000.00
Deposits and Additions 250.00
Electronic Withdrawals -115.00
Ending Balance $1,135.00
03/02 Card Purchase Hostco Servers 20.00
03/05 Card Purchase Hostco Servers 20.00
03/09 Payco Transfer 250.00
03/18 Card Purchase Tools Inc 50.00
03/31 Card Purchase Toolco 25.00
";

fn other_bank(document_id: i64, bank_account_id: i64) -> skutrix_books_core::statements::StatementReading {
    use skutrix_books_core::statements::{ReadLine, StatementReading};
    let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).unwrap();
    let line = |d, description: &str, amount_cents| ReadLine { date: day(d), description: description.into(), amount_cents, balance_cents: None };
    StatementReading {
        document_id,
        bank_account_id,
        issuer: "First Example Bank".into(),
        account_ending: Some("4410".into()),
        period_start: day(1),
        period_end: day(31),
        opening_cents: 100_000,
        closing_cents: 113_500,
        money_in_cents: Some(25_000),
        money_out_cents: Some(-11_500),
        lines: vec![
            line(2, "Card Purchase Hostco Servers", -2_000),
            line(5, "Card Purchase Hostco Servers", -2_000),
            line(9, "Payco Transfer", 25_000),
            line(18, "Card Purchase Tools Inc", -5_000),
            line(31, "Card Purchase Toolco", -2_500),
        ],
    }
}

/// Adds a statement the way the owner does, and gives its document.
async fn add_statement(f: &Fixture, name: &str, text: &str) -> crate::Document {
    let new = NewDocument { filename: name.into(), bytes: text.as_bytes().to_vec(), source: "upload".into(), source_detail: String::new(), description: Description::default() };
    f.store.intake_document(&f.human, f.company, new, crate::IntakeOptions::default()).await.unwrap().document.unwrap()
}

#[tokio::test]
async fn a_statement_read_by_an_assistant_is_imported_only_once_another_approves_it() {
    use skutrix_books_core::jobs::JobKey;
    let f = fixture().await;
    let document = add_statement(&f, "march.txt", OTHER_BANK).await;
    assert_eq!((document.kind.as_str(), document.state.as_str()), ("statement", "unread"));
    assert_eq!(f.store.pending_work(f.company, JobKey::Documents).await.unwrap(), 1);
    let untold = f.store.read_statement(&f.maker, f.company, document.id, Some(f.bank)).await.unwrap_err().to_string();
    assert!(untold.contains("an assistant has to read it"), "{untold}");

    let reading = other_bank(document.id, f.bank);
    assert!(is_forbidden(&f.store.propose_statement_reading(&f.reviewer, f.company, &reading, "read it").await.unwrap_err()));
    let p = f.store.propose_statement_reading(&f.maker, f.company, &reading, "Five lines, as printed.").await.unwrap();
    let facts = p.reading.as_ref().unwrap();
    assert_eq!((facts.lines, facts.money_in_cents, facts.money_out_cents, facts.card, facts.unused_amounts.len()), (5, 25_000, -11_500, false, 0));
    assert!(f.store.bank_transactions(f.company, None, 50).await.unwrap().is_empty(), "nothing comes in on one assistant's word");
    let queued = f.store.job_runs(&f.human, f.company, 5).await.unwrap();
    assert_eq!(queued.iter().map(|r| (r.job_key.as_str(), r.status.as_str())).collect::<Vec<_>>(), [("review", "queued")]);
    assert_eq!(f.store.document(f.company, document.id).await.unwrap().document.state, "in_review");
    assert_eq!(f.store.pending_work(f.company, JobKey::Documents).await.unwrap(), 0);
    assert!(f.store.propose_statement_reading(&f.maker, f.company, &reading, "again").await.unwrap_err().to_string().contains("already has a reading"));
    assert!(is_forbidden(&f.store.approve_proposal(&f.maker, p.proposal.id, "mine").await.unwrap_err()));

    f.store.approve_proposal(&f.reviewer, p.proposal.id, "compared line by line").await.unwrap();
    let lines = f.store.bank_transactions(f.company, None, 50).await.unwrap();
    assert_eq!(lines.iter().map(|l| l.amount_cents).collect::<Vec<_>>(), [-2_500, -5_000, 25_000, -2_000, -2_000]);
    assert_eq!((lines[1].description.as_str(), lines[1].details.as_deref()), ("Card Purchase Tools Inc", Some("")));
    let checks = f.store.statement_reconciliations(f.company, Some(f.bank), None).await.unwrap();
    assert_eq!((checks.len(), checks[0].period_end.as_str(), checks[0].closing_cents), (1, "2026-03-31", 113_500));
    // The books have nothing from before March, and that is all that stands between them and the statement.
    assert_eq!(checks[0].findings.iter().map(|x| (x.kind, x.effect_cents)).collect::<Vec<_>>(), [("before_period", 100_000)]);
    assert!(checks[0].findings[0].text.contains("as the opening balance"), "{}", checks[0].findings[0].text);
    let document = f.store.document(f.company, document.id).await.unwrap().document;
    assert_eq!((document.counterparty.as_str(), document.bank_account_id, document.state.as_str()), ("First Example Bank", Some(f.bank), "filed"));
    assert!(matches!(f.store.delete_document(&f.human, f.company, document.id, "x").await, Err(StoreError::Conflict(_))));

    // Read again, it finds everything done. The bank's export of the same lines, with numbers and other words, adds only what is new.
    let again = f.store.read_statement(&f.maker, f.company, document.id, None).await.unwrap();
    assert_eq!((again.already_in_books, again.imported, again.details_added, again.reader.as_str()), (5, 0, 0, "assistant"));
    let csv = "Date,Description,Amount,Reference\n03/02/2026,HOSTCO,-20.00,R1\n03/06/2026,HOSTCO,-20.00,R2\n03/09/2026,PAYCO,250.00,R3\n03/18/2026,TOOLS,-50.00,R4\n03/31/2026,TOOLCO,-25.00,R5\n04/01/2026,TOOLCO,-25.00,R6\n";
    for expected in [1, 0] {
        let import = f.store.import_bank_csv(&f.maker, f.company, f.bank, "spring.csv", csv, &CsvOptions::default()).await.unwrap();
        assert_eq!((import.new_transactions, import.duplicates_skipped), (expected, 6 - expected), "April's charge of the same amount is another one");
    }
    // A charge the statement does not list is not swallowed: it comes in and is reported.
    let extra = "Date,Description,Amount,Reference\n03/20/2026,TOOLCO,-25.00,R7\n";
    assert_eq!(f.store.import_bank_csv(&f.maker, f.company, f.bank, "extra.csv", extra, &CsvOptions::default()).await.unwrap().new_transactions, 1);
    let check = f.store.reconcile_statement(&f.maker, f.company, document.id).await.unwrap();
    assert!(check.findings.iter().any(|x| x.kind == "not_on_statement" && x.effect_cents == 2_500), "{:?}", check.findings);
}

#[tokio::test]
async fn a_reading_finds_the_lines_an_export_already_brought_in() {
    let f = fixture().await;
    let csv = "Date,Description,Amount,Reference\n03/02/2026,CARD PURCHASE,-20.00,R1\n03/06/2026,CARD PURCHASE,-20.00,R2\n03/09/2026,TRANSFER,250.00,R3\n04/01/2026,CARD PURCHASE,-25.00,R6\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "spring.csv", csv, &CsvOptions::default()).await.unwrap();
    let document = add_statement(&f, "march.txt", OTHER_BANK).await;
    let p = f.store.propose_statement_reading(&f.maker, f.company, &other_bank(document.id, f.bank), "as printed").await.unwrap().proposal;
    f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    let lines = f.store.bank_transactions(f.company, None, 50).await.unwrap();
    assert_eq!(lines.len(), 6, "two lines were missing, and April's is not March's: {lines:?}");
    let known = lines.iter().find(|l| l.amount_cents == 25_000).unwrap();
    assert_eq!((known.description.as_str(), known.details.as_deref()), ("TRANSFER", Some("Payco Transfer")));
    assert!(lines.iter().find(|l| l.posted_date == "2026-04-01").unwrap().details.is_none());
}

#[tokio::test]
async fn a_reading_that_does_not_hold_is_refused_before_anyone_reviews_it() {
    let f = fixture().await;
    let document = add_statement(&f, "march.txt", OTHER_BANK).await;
    let reading = other_bank(document.id, f.bank);
    let refused = |reading: skutrix_books_core::statements::StatementReading| {
        let f = &f;
        async move { f.store.propose_statement_reading(&f.maker, f.company, &reading, "read").await.unwrap_err().to_string() }
    };
    let mut wrong = reading.clone();
    wrong.lines[3].amount_cents = -5_100;
    assert!(refused(wrong).await.contains("does not hold against the statement"));
    assert!(refused(other_bank(document.id, f.bank + 99)).await.contains("bank account"));
    assert!(refused(other_bank(document.id + 99, f.bank)).await.contains("document"));
    // A layout with a fixed reader is not for an assistant to read.
    let known = NewDocument { filename: "known.txt".into(), bytes: STATEMENT.as_bytes().to_vec(), source: "agent".into(), source_detail: String::new(), description: Description::default() };
    let known = f.store.add_document(&f.maker, f.company, known).await.unwrap().document.id;
    assert!(refused(other_bank(known, f.bank)).await.contains("use read_statement"));
    // Without text there is nothing to hold a reading against.
    let photo = NewDocument { filename: "scan.png".into(), bytes: [&[0x89, b'P', b'N', b'G'][..], &[0; 40]].concat(), source: "agent".into(), source_detail: String::new(), description: Description::default() };
    let photo = f.store.add_document(&f.maker, f.company, photo).await.unwrap().document.id;
    assert!(refused(other_bank(photo, f.bank)).await.contains("no text to check"));
    // Two bank lines that the statement's one could be, and neither on its day.
    let csv = "Date,Description,Amount\n03/16/2026,TOOLS,-50.00\n03/20/2026,TOOLS,-50.00\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "twice.csv", csv, &CsvOptions::default()).await.unwrap();
    assert!(refused(reading).await.contains("could be more than one"));
    assert_eq!(f.store.bank_transactions(f.company, None, 50).await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_month_is_not_read_twice_from_two_files() {
    let f = fixture().await;
    let first = add_statement(&f, "march.txt", OTHER_BANK).await;
    let p = f.store.propose_statement_reading(&f.maker, f.company, &other_bank(first.id, f.bank), "as printed").await.unwrap().proposal;
    f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    let copy = add_statement(&f, "march again.txt", &format!("{OTHER_BANK}Page 1 of 1\n")).await;
    let refused = f.store.propose_statement_reading(&f.maker, f.company, &other_bank(copy.id, f.bank), "as printed").await.unwrap_err().to_string();
    assert!(refused.contains(&format!("document #{} is already", first.id)), "{refused}");
}

#[tokio::test]
async fn a_reading_turned_down_is_tried_once_more_and_then_goes_to_the_owner() {
    let f = fixture().await;
    let document = add_statement(&f, "march.txt", OTHER_BANK).await;
    let state = || async { f.store.document(f.company, document.id).await.unwrap().document.state };
    let reading = other_bank(document.id, f.bank);
    let first = f.store.propose_statement_reading(&f.maker, f.company, &reading, "read").await.unwrap().proposal;
    assert_eq!(f.store.reject_proposal(&f.reviewer, first.id, "the line on 03/18 names another seller").await.unwrap().proposal.status, "rejected");
    assert_eq!(state().await, "unread");
    let runs = || async { f.store.job_runs(&f.human, f.company, 9).await.unwrap().iter().filter(|r| r.job_key == "documents").count() };
    assert_eq!(runs().await, 1, "it is read once more without anyone asking");
    // A later run cannot revise what an earlier one made, and starts where it ended.
    let other_maker = actor(&f.store, Role::Maker, "maker 2", Some("job-9")).await;
    let second = f.store.propose_statement_reading(&other_maker, f.company, &reading, "read again").await.unwrap().proposal;
    assert_eq!(f.store.reject_proposal(&f.reviewer, second.id, "still").await.unwrap().proposal.status, "escalated");
    assert_eq!(state().await, "in_review");
    assert_eq!(runs().await, 1);
    // What the owner turns down is not read again.
    f.store.reject_proposal(&f.human, second.id, "not ours").await.unwrap();
    assert_eq!(state().await, "filed");
    assert!(f.store.bank_transactions(f.company, None, 50).await.unwrap().is_empty());
    // Unless they ask for it.
    let statement = Description { kind: Some(skutrix_books_core::DocumentKind::Statement), ..Default::default() };
    f.store.describe_document(&f.human, f.company, document.id, &statement, "read it again").await.unwrap();
    assert_eq!(state().await, "unread");
}

#[tokio::test]
async fn proposals_and_what_refers_to_them_outlive_the_change_of_their_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("books.db");
    let before = {
        let mut all = sqlx::migrate!("./migrations");
        all.migrations = all.migrations.iter().filter(|m| m.version < 30).cloned().collect::<Vec<_>>().into();
        all
    };
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&path).create_if_missing(true).foreign_keys(true);
    let pool = sqlx::sqlite::SqlitePoolOptions::new().max_connections(1).connect_with(options).await.unwrap();
    before.run(&pool).await.unwrap();
    for sql in [
        "INSERT INTO companies (id, name, entity_type, tax_basis, created_at) VALUES (1, 'Acme Inc', 'c_corp', 'cash', '2026-01-01T00:00:00Z')",
        "INSERT INTO proposals (id, company_id, kind, status, payload, rationale, proposed_by, proposed_at, question) SELECT 7, 1, 'rule', 'withdrawn', '{}', 'why', MIN(id), '2026-01-01T00:00:00Z', 'Which?' FROM api_tokens",
        "INSERT INTO proposal_events (proposal_id, at, actor_id, action) SELECT 7, '2026-01-01T00:00:00Z', MIN(id), 'proposed' FROM api_tokens",
    ] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    pool.close().await;

    let store = Store::open(&path).await.unwrap();
    let kept = store.proposal(7).await.unwrap();
    assert_eq!((kept.proposal.rationale.as_str(), kept.proposal.question.as_deref(), kept.events.len()), ("why", Some("Which?"), 1));
    let broken: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check").fetch_all(&store.pool).await.unwrap();
    assert!(broken.is_empty(), "{broken:?}");
    let checked: i64 = sqlx::query_scalar("PRAGMA foreign_keys").fetch_one(&store.pool).await.unwrap();
    assert_eq!(checked, 1);
    for forbidden in ["DELETE FROM proposals", "UPDATE proposals SET rationale = 'x'", "INSERT INTO proposal_events (proposal_id, at, actor_id, action) SELECT 8, '', MIN(id), '' FROM api_tokens"] {
        assert!(sqlx::query(forbidden).execute(&store.pool).await.is_err(), "{forbidden}");
    }
    // A reading is always of a document, and nothing else is.
    assert!(sqlx::query("INSERT INTO proposals (company_id, kind, status, payload, rationale, proposed_by, proposed_at) SELECT 1, 'statement_reading', 'proposed', '{}', 'x', MIN(id), '' FROM api_tokens").execute(&store.pool).await.is_err());
}

#[tokio::test]
async fn a_statement_that_does_not_reconcile_is_diagnosed_fixed_or_escalated() {
    use skutrix_books_core::jobs::JobKey;
    let f = fixture().await.without_documents(&["6000"]).await;
    let line = |account, amount_cents| LineDraft { account_id: account, amount_cents, memo: String::new() };
    let fr = &f;
    let book = |id: i64, account: i64| async move {
        let p = fr.store.propose_categorization(&fr.maker, fr.company, id, account, None, "test").await.unwrap().proposal;
        fr.store.approve_proposal(&fr.reviewer, p.id, "ok").await.unwrap().proposal.result_entry_id.unwrap()
    };
    // The account's history up to the statement: a deposit in February and March's first purchase, both booked.
    let csv = "Date,Description,Amount,Reference\n02/15/2026,Deposit,1000.00,9000\n03/02/2026,Debit Card Purchase,-25.00,1111\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "early.csv", csv, &CsvOptions::default()).await.unwrap();
    book(txn_id(&f, "Deposit").await, f.sales).await;
    book(txn_id(&f, "Debit Card Purchase").await, f.hosting).await;
    // The same purchase was also entered by hand: a duplicate the bank will never show.
    let twice = EntryDraft { entry_date: NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(), memo: "Hostco servers".into(), lines: vec![line(f.checking, -2500), line(f.hosting, 2500)] };
    let p = f.store.propose_journal_entry(&f.maker, f.company, &twice, "by hand", None).await.unwrap().proposal;
    let duplicate = f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.result_entry_id.unwrap();

    let new = NewDocument { filename: "march.txt".into(), bytes: STATEMENT.as_bytes().to_vec(), source: "agent".into(), source_detail: String::new(), description: Description::default() };
    let doc = f.store.add_document(&f.maker, f.company, new).await.unwrap().document.id;
    let read = f.store.read_statement(&f.maker, f.company, doc, Some(f.bank)).await.unwrap();
    assert!(read.reconciliation.is_none() && read.reconciliation_note.starts_with("not reconciled"), "{}", read.reconciliation_note);
    let check = read.check;
    // The bank's side adds up; what is wrong is the entry the bank never had. The three lines not booked yet do not block.
    assert_eq!((check.status.as_str(), check.difference_cents, check.opening_difference_cents), ("open", 0, 0), "{check:?}");
    assert_eq!(check.findings.iter().map(|x| (x.kind, x.entry_id)).collect::<Vec<_>>(), [("stale_entry", Some(duplicate))], "{check:?}");
    assert_eq!(check.open_items.iter().filter(|x| x.kind == "not_booked").count(), 3);
    assert_eq!(check.ledger_balance_cents, 100_000 - 2_500 - 2_500);
    assert_eq!(f.store.pending_work(f.company, JobKey::Reconcile).await.unwrap(), 1);

    // A maker proposes the fix and says so; the statement then waits for the reviewer, not for another agent run.
    assert!(is_forbidden(&f.store.report_statement(&f.reviewer, f.company, doc, "waiting", "x").await.unwrap_err()));
    assert!(f.store.report_statement(&f.maker, f.company, doc, "waiting", " ").await.is_err());
    let reversal = f.store.propose_reversal(&f.maker, duplicate, None, "Duplicate of the bank line booked on 03/02").await.unwrap().proposal;
    let waiting = f.store.report_statement(&f.maker, f.company, doc, "waiting", "Proposed reversing the duplicate entry of $25.00.").await.unwrap();
    assert_eq!((waiting.status.as_str(), waiting.attempts), ("waiting", 1));
    assert_eq!(f.store.pending_work(f.company, JobKey::Reconcile).await.unwrap(), 0);
    // A second wait without success goes to the owner, who can hand it back.
    let escalated = f.store.report_statement(&f.maker, f.company, doc, "waiting", "Still looking.").await.unwrap();
    assert!(escalated.status == "escalated" && escalated.explanation.contains("goes to the owner"), "{escalated:?}");
    assert!(f.store.report_statement(&f.maker, f.company, doc, "escalated", "again").await.is_err());
    assert!(is_forbidden(&f.store.reopen_statement(&f.maker, f.company, doc, "").await.unwrap_err()));
    assert_eq!(f.store.reopen_statement(&f.human, f.company, doc, "try the reversal").await.unwrap().status, "open");

    // Once the reversal is approved the books agree, and the reconciliation is recorded without anyone asking.
    f.store.approve_proposal(&f.reviewer, reversal.id, "a duplicate").await.unwrap();
    let all = f.store.statement_reconciliations(f.company, Some(f.bank), None).await.unwrap();
    assert_eq!((all.len(), all[0].status.as_str(), all[0].findings.len()), (1, "reconciled", 0), "{:?}", all[0]);
    let recorded = f.store.reconciliations(f.company, f.bank).await.unwrap();
    assert_eq!((recorded.len(), recorded[0].statement_date.as_str(), recorded[0].statement_balance_cents), (1, "2026-03-31", 117_513));
    assert_eq!(f.store.pending_work(f.company, JobKey::Reconcile).await.unwrap(), 0);

    // A bank line the statement does not show breaks it again, and the finding accounts for the whole difference.
    let extra = "Date,Description,Amount,Reference\n03/20/2026,Mystery,-5.00,7777\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "extra.csv", extra, &CsvOptions::default()).await.unwrap();
    let broken = f.store.reconcile_statement(&f.maker, f.company, doc).await.unwrap();
    assert_eq!((broken.status.as_str(), broken.difference_cents), ("open", 500), "{broken:?}");
    assert_eq!(broken.findings.iter().map(|x| (x.kind, x.effect_cents)).collect::<Vec<_>>(), [("not_on_statement", 500)]);
    let told = f.store.report_statement(&f.maker, f.company, doc, "escalated", "A $5.00 line on 03/20 is not on the statement.").await.unwrap();
    assert_eq!(told.status, "escalated");
    let history = f.store.document(f.company, doc).await.unwrap().events.into_iter().map(|e| e.action).collect::<Vec<_>>();
    for step in ["reconciliation fix proposed", "reconciliation escalated", "reconciliation sent back to agents", "reconciled", "no longer reconciles"] {
        assert!(history.iter().any(|a| a == step), "{step} missing from {history:?}");
    }
}

#[tokio::test]
async fn downloads_of_a_fetch_run_are_taken_in_once_and_only_during_such_a_run() {
    use crate::MissingFilter;
    use skutrix_books_core::jobs::JobKey;
    let f = fixture().await;
    let today = chrono::Utc::now().date_naive();
    let paid = today - chrono::Duration::days(40);
    let csv = format!("Date,Description,Amount,Reference\n{},DEBIT CARD PURCHASE HOSTCO,-310.10,A1\n", paid.format("%m/%d/%Y"));
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "bank.csv", &csv, &CsvOptions::default()).await.unwrap();
    let line = f.store.bank_transactions(f.company, None, 10).await.unwrap()[0].id;
    let p = f.store.propose_categorization(&f.maker, f.company, line, f.hosting, None, "as described").await.unwrap().proposal;
    assert!(p.waits_for_document);

    // The payment is listed for fetching; no guide knows this vendor, so it is under "Other".
    let targets = f.store.fetch_targets(f.company).await.unwrap();
    assert_eq!((targets.len(), targets[0].vendor.as_str(), targets[0].entries.len(), targets[0].site.as_str()), (1, "Other", 1, ""), "{targets:?}");
    assert_eq!(f.store.pending_work(f.company, JobKey::Fetch).await.unwrap(), 1);
    // The owner, and only the owner, can leave the job a note about a vendor.
    assert!(f.store.set_fetch_note(&f.maker, f.company, "Other", "x").await.is_err());
    assert_eq!(f.store.set_fetch_note(&f.human, f.company, "Other", " use the work account ").await.unwrap()[0].owner_note, "use the work account");
    assert_eq!(f.store.set_fetch_note(&f.human, f.company, "Other", "").await.unwrap()[0].owner_note, "");

    // The job uses the owner's browser: it never runs on a schedule, and no agent can start it.
    let auto = crate::JobSettingPatch { auto: Some(true), ..Default::default() };
    assert!(f.store.update_job_setting(&f.human, f.company, "fetch", auto).await.is_err());
    assert!(f.store.request_job(&f.maker, f.company, "fetch").await.is_err());
    assert_eq!(f.store.job_setting(f.company, JobKey::Fetch).await.unwrap().timeout_minutes, 45);
    // Outside a fetch run nothing is read from the downloads folder.
    assert!(f.store.collect_downloads(&f.maker, f.company, "").await.is_err());

    // What the browser downloaded during a run goes through intake; a file still downloading is reported, not read.
    let downloads = tempfile::tempdir().unwrap();
    let invoice = format!("Hostco LLC\nInvoice\nInvoice number: 88213\nInvoice date: {}\nBill to\nAcme Inc\nCloud hosting\nSubtotal $310.10\nTotal in USD $310.10\n", (paid - chrono::Duration::days(2)).format("%b %-d, %Y"));
    std::fs::write(downloads.path().join("hostco-88213.txt"), invoice).unwrap();
    std::fs::write(downloads.path().join("other.pdf.crdownload"), "partial").unwrap();
    let since = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
    let got = f.store.collect_from(&f.maker, f.company, 7, downloads.path().to_path_buf(), since, "https://hostco.example/billing").await.unwrap();
    assert_eq!((got.files.len(), got.unfinished.as_slice()), (1, &["other.pdf.crdownload".to_string()][..]), "{got:?}");
    let doc = got.files[0].document.clone().unwrap();
    assert_eq!((got.files[0].result, doc.source.as_str(), doc.source_detail.as_str(), doc.state.as_str()), ("kept", "fetch", "https://hostco.example/billing", "matched"));
    assert_eq!(f.store.missing_documents(f.company, &MissingFilter::default()).await.unwrap().count, 0);
    // Asked again in the same run, the file is not taken a second time; a file older than the run never is.
    assert!(f.store.collect_from(&f.maker, f.company, 7, downloads.path().to_path_buf(), since, "").await.unwrap().files.is_empty());
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    assert!(f.store.collect_from(&f.maker, f.company, 8, downloads.path().to_path_buf(), later, "").await.unwrap().files.is_empty());
}

#[tokio::test]
async fn documents_are_checked_classified_matched_searched_and_missing_ones_listed() {
    use crate::{DocumentSearch, IntakeOptions, MissingFilter};
    let f = fixture().await;
    let today = chrono::Utc::now().date_naive();
    let day = |back: i64| today - chrono::Duration::days(back);
    let us = |d: NaiveDate| d.format("%m/%d/%Y").to_string();
    let long = |d: NaiveDate| d.format("%b %-d, %Y").to_string();
    let file = |name: &str, text: String| NewDocument { filename: name.into(), bytes: text.into_bytes(), source: "upload".into(), ..Default::default() };
    let take = |new: NewDocument| f.store.intake_document(&f.maker, f.company, new, IntakeOptions::default());

    // Two payments are proposed: one to hosting, one to bank fees, which needs no document.
    let fees = f.account("6400").await;
    let csv = format!("Date,Description,Amount,Reference\n{},DEBIT CARD PURCHASE HOSTCO,-310.10,A1\n{},MONTHLY SERVICE FEE,-15.00,A2\n", us(day(40)), us(day(39)));
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "bank.csv", &csv, &CsvOptions::default()).await.unwrap();
    let lines = f.store.bank_transactions(f.company, None, 10).await.unwrap();
    let line = |amount: i64| lines.iter().find(|l| l.amount_cents == amount).unwrap().id;
    let hosting = f.store.propose_categorization(&f.maker, f.company, line(-31010), f.hosting, None, "as described").await.unwrap().proposal;
    let p = f.store.propose_categorization(&f.maker, f.company, line(-1500), fees, None, "as described").await.unwrap().proposal;
    f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    // Only the hosting payment is missing a document.
    let missing = f.store.missing_documents(f.company, &MissingFilter::default()).await.unwrap();
    assert_eq!((missing.count, missing.amount_cents, missing.items[0].bank_transaction_id), (1, 31010, Some(line(-31010))), "{missing:?}");

    // What is not financial is turned away and not kept; so is a file of a kind that cannot be read.
    let letter = take(file("notes.txt", "Dear team, thank you for joining us at the offsite last week. The photos are attached and we meet again in spring.".into())).await.unwrap();
    assert_eq!(letter.result, "rejected");
    assert!(letter.reason.contains("does not look like a financial document") && letter.document.is_none(), "{}", letter.reason);
    let binary = f.store.intake_document(&f.maker, f.company, NewDocument { filename: "x.bin".into(), bytes: vec![0, 159, 146, 150], source: "agent".into(), ..Default::default() }, IntakeOptions::default()).await.unwrap();
    assert_eq!(binary.result, "rejected");
    assert!(f.store.intake_document(&f.reviewer, f.company, file("a.txt", "x".into()), IntakeOptions::default()).await.is_err());

    // An invoice is classified and attached to the payment it supports, with the reason on record.
    let invoice = format!("Hostco LLC\nInvoice\nInvoice number: 88213\nInvoice date: {}\nBill to\nAcme Inc\nCloud hosting for the month\nSubtotal $310.10\nTax (0%) $0.00\nTotal in USD $310.10\n", long(day(42)));
    let kept = take(file("hostco-88213.txt", invoice.clone())).await.unwrap();
    let doc = kept.document.clone().unwrap();
    assert_eq!((kept.result, doc.kind.as_str(), doc.counterparty.as_str(), doc.amount_cents, doc.state.as_str()), ("kept", "invoice", "Hostco LLC", Some(31010), "matched"), "{kept:?}");
    assert_eq!(kept.matched.len(), 1);
    let detail = f.store.document(f.company, doc.id).await.unwrap();
    assert_eq!(detail.links[0].bank_transaction_id, Some(line(-31010)));
    f.store.approve_proposal(&f.reviewer, hosting.id, "the invoice agrees").await.unwrap();
    assert!(detail.links[0].note.contains("Matched by rule") && detail.links[0].note.contains("hostco") && detail.links[0].note.contains("2 day(s) after"), "{}", detail.links[0].note);
    assert_eq!(f.store.missing_documents(f.company, &MissingFilter::default()).await.unwrap().count, 0);

    // The same file again is a duplicate: nothing is added.
    let again = take(file("copy of hostco.txt", invoice)).await.unwrap();
    assert_eq!((again.result, again.document.as_ref().map(|d| d.id)), ("duplicate", Some(doc.id)));
    assert!(again.reason.contains("already kept as document"));
    let turned_away: Vec<String> = f.store.document_rejections(f.company, 10).await.unwrap().into_iter().map(|r| r.cause).collect();
    assert_eq!(turned_away, ["duplicate", "unsupported", "not_financial"]);

    // A receipt whose payment the bank has not shown yet waits, and is attached once the payment arrives.
    let receipt = format!("Receipt\nReceipt number 2798-7374\nDate paid {}\nModelco, PBC\nBill to\nAcme Inc\n$20.00 paid on {}\nPro plan 1 $20.00 $20.00\nTotal $20.00\nAmount paid $20.00\n", long(day(3)), long(day(3)));
    let waiting = take(file("Receipt-2798.txt", receipt)).await.unwrap().document.unwrap();
    assert_eq!((waiting.kind.as_str(), waiting.state.as_str()), ("receipt", "looking"));
    assert_eq!(f.store.pending_work(f.company, skutrix_books_core::jobs::JobKey::Documents).await.unwrap(), 1);
    // A payment of the same amount to someone else is not it.
    let csv = format!("Date,Description,Amount,Reference\n{},DEBIT CARD PURCHASE OTHERCO,-20.00,B1\n", us(day(3)));
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "b1.csv", &csv, &CsvOptions::default()).await.unwrap();
    assert_eq!(f.store.match_documents(f.company, false).await.unwrap(), 0);
    let candidates = f.store.document_candidates(f.company, waiting.id).await.unwrap();
    assert_eq!((candidates.len(), candidates[0].strength), (1, "amount"), "{candidates:?}");
    let csv = format!("Date,Description,Amount,Reference\n{},DEBIT CARD PURCHASE MODELCO,-20.00,B2\n", us(day(2)));
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "b2.csv", &csv, &CsvOptions::default()).await.unwrap();
    assert_eq!(f.store.match_documents(f.company, false).await.unwrap(), 1);
    let now_matched = f.store.document(f.company, waiting.id).await.unwrap();
    assert_eq!(now_matched.document.state, "matched");
    assert!(now_matched.links[0].target.contains("MODELCO"), "{}", now_matched.links[0].target);
    // The owner takes a wrong attachment off; the rules do not put it back.
    f.store.detach_document(&f.human, f.company, now_matched.links[0].id, "not this one").await.unwrap();
    assert_eq!(f.store.match_documents(f.company, true).await.unwrap(), 0);

    // An invoice on which nothing was due waits for nothing, and is not taken for a payment of a price printed in it.
    let free_text = format!("Invoice\nModelco, PBC\nInvoice number 4471\nInvoice date {}\nBill to\nAcme Inc\nPro plan, first month free, then 20.00\nTotal $0.00\nAmount due $0.00\n", long(day(3)));
    let free = take(file("free.txt", free_text.clone())).await.unwrap();
    assert!(free.reason.contains("nothing was due"), "{}", free.reason);
    let free = free.document.unwrap();
    assert_eq!((free.state.as_str(), free.amount_cents), ("no_charge", Some(0)));
    assert!(f.store.document_candidates(f.company, free.id).await.unwrap().is_empty());
    assert_eq!(f.store.match_documents(f.company, true).await.unwrap(), 0);
    f.store.delete_document(&f.human, f.company, free.id, "done with it").await.unwrap();
    let free = take(file("free2.txt", free_text.replace("20.00", "35.00"))).await.unwrap().document.unwrap();
    // One kept before the rules could tell is read again when the books are opened, unless someone gave its total.
    let as_before = "UPDATE documents SET nothing_due = NULL, amount_cents = 3500 WHERE id = ?1";
    sqlx::query(as_before).bind(free.id).execute(&f.store.pool).await.unwrap();
    f.store.find_free_documents().await.unwrap();
    let again = f.store.document(f.company, free.id).await.unwrap().document;
    assert_eq!((again.state.as_str(), again.amount_cents), ("no_charge", Some(0)));
    // Where the rules cannot tell, someone says so, and can take it back.
    let state_after = |id: i64, outcome: &'static str| { let f = &f; async move { f.store.review_document(&f.maker, f.company, id, outcome, "it says so").await.map(|d| d.document.state) } };
    assert_eq!(state_after(free.id, "no_record_found").await.unwrap(), "looking");
    assert_eq!(state_after(free.id, "nothing_due").await.unwrap(), "no_charge");
    let zero = |cents: i64| Description { amount_cents: Some(cents), ..Default::default() };
    assert_eq!(f.store.describe_document(&f.maker, f.company, free.id, &zero(777), "total").await.unwrap().document.state, "looking");
    sqlx::query("UPDATE documents SET nothing_due = NULL WHERE id = ?1").bind(free.id).execute(&f.store.pool).await.unwrap();
    f.store.find_free_documents().await.unwrap();
    assert_eq!(f.store.document(f.company, free.id).await.unwrap().document.state, "looking", "what someone said stands");
    assert_eq!(f.store.describe_document(&f.maker, f.company, free.id, &zero(0), "total").await.unwrap().document.state, "no_charge");
    assert!(state_after(doc.id, "nothing_due").await.is_err(), "it has its payment");
    f.store.delete_document(&f.human, f.company, free.id, "done with it").await.unwrap();

    // What the rules cannot classify waits for a look; saying what it is settles it, and it is matched from what was said.
    let vague = take(file("scan.txt", "Meeting notes: we discussed the budget of 1,250.00 for next quarter and agreed to revisit it at the next planning session.".into())).await.unwrap().document.unwrap();
    assert_eq!((vague.financial.as_str(), vague.state.as_str()), ("unclear", "needs_look"));
    assert!(f.store.review_document(&f.maker, f.company, vague.id, "not_financial", "").await.is_err());
    let aside = f.store.review_document(&f.maker, f.company, vague.id, "not_financial", "meeting notes, not a bill").await.unwrap();
    assert_eq!(aside.document.state, "set_aside");
    let photo = f.store.intake_document(&f.maker, f.company, NewDocument { filename: "IMG_1.png".into(), bytes: vec![0x89, b'P', b'N', b'G', 1, 2, 3], source: "agent".into(), ..Default::default() }, IntakeOptions::default()).await.unwrap().document.unwrap();
    assert_eq!(photo.state, "needs_look");
    let said = Description { kind: Some(skutrix_books_core::DocumentKind::Receipt), counterparty: Some("Otherco".into()), amount_cents: Some(2000), document_date: Some(day(3)), ..Default::default() };
    let described = f.store.describe_document(&f.maker, f.company, photo.id, &said, "read from the photo").await.unwrap();
    assert_eq!((described.document.state.as_str(), described.links.len()), ("matched", 1), "{described:?}");
    assert!(described.links[0].target.contains("OTHERCO"));

    // Documents are found without opening them: by words, by likeness when misspelled, by amount and by date.
    let fr = &f;
    let find = |search: DocumentSearch| async move { fr.store.search_documents(fr.company, &search).await.unwrap() };
    let hits = find(DocumentSearch { text: Some("cloud hosting".into()), ..Default::default() }).await;
    assert!(hits[0].document.id == doc.id && hits[0].exact && hits[0].snippet.contains("[hosting]"), "{:?}", hits.iter().map(|h| (&h.document.filename, h.score, &h.snippet)).collect::<Vec<_>>());
    let hits = find(DocumentSearch { text: Some("Hostko invoise".into()), ..Default::default() }).await;
    assert!(hits[0].document.id == doc.id && !hits[0].exact, "{:?}", hits.iter().map(|h| (&h.document.filename, h.score)).collect::<Vec<_>>());
    assert!(find(DocumentSearch { text: Some("AND OR NOT \" ( *".into()), ..Default::default() }).await.len() <= 4);
    let hits = find(DocumentSearch { amount_cents: Some(-2000), ..Default::default() }).await;
    assert_eq!(hits.iter().map(|h| h.document.id).collect::<std::collections::BTreeSet<_>>(), [waiting.id, photo.id].into_iter().collect());
    let hits = find(DocumentSearch { from: Some(day(50)), to: Some(day(30)), ..Default::default() }).await;
    assert_eq!(hits.iter().map(|h| h.document.id).collect::<Vec<_>>(), [doc.id]);
    assert_eq!(find(DocumentSearch { state: Some("set_aside".into()), ..Default::default() }).await.len(), 1);

    // Taken off the entry a payment is booked as, a document is not put back on the payment itself.
    let entry: i64 = sqlx::query_scalar("SELECT id FROM journal_entries WHERE bank_transaction_id = ?1 AND posted = 1").bind(line(-31010)).fetch_one(&f.store.pool).await.unwrap();
    for (byte, taken_off) in [(4, true), (5, false)] {
        let new = NewDocument { filename: format!("IMG_{byte}.png"), bytes: vec![0x89, b'P', b'N', b'G', byte], source: "agent".into(), ..Default::default() };
        let photo = f.store.intake_document(&f.maker, f.company, new, IntakeOptions::default()).await.unwrap().document.unwrap();
        if taken_off {
            f.store.attach_document(&f.maker, f.company, photo.id, EvidenceTarget::Entry(entry), "a guess").await.unwrap();
            f.store.detach_evidence(&f.human, f.company, photo.id, EvidenceTarget::Entry(entry), "not this one").await.unwrap();
        }
        let said = Description { kind: Some(skutrix_books_core::DocumentKind::Receipt), counterparty: Some("Hostco".into()), amount_cents: Some(31010), document_date: Some(day(42)), ..Default::default() };
        let described = f.store.describe_document(&f.maker, f.company, photo.id, &said, "read from the photo").await.unwrap();
        assert_eq!(described.document.attached_to, !taken_off as i64, "{described:?}");
    }

    // Which accounts call for a document is the owner's to say.
    assert!(f.store.set_document_rule(&f.maker, f.company, fees, Some(true)).await.is_err());
    let rules = f.store.set_document_rule(&f.human, f.company, fees, Some(true)).await.unwrap();
    assert!(rules.iter().any(|r| r.id == fees && r.needs_document && r.set_by_owner) && rules.iter().any(|r| r.id == f.hosting && r.needs_document && !r.set_by_owner));
}

/// Three open lines at the bank: hosting, a monthly fee, and interest received.
async fn open_payments(f: &Fixture) -> (NaiveDate, i64, i64, i64) {
    let paid = chrono::Utc::now().date_naive() - chrono::Duration::days(40);
    let us = paid.format("%m/%d/%Y");
    let csv = format!("Date,Description,Amount,Reference\n{us},DEBIT CARD PURCHASE HOSTCO,-310.10,A1\n{us},MONTHLY SERVICE FEE,-15.00,A2\n{us},INTEREST PAID,1.20,A3\n");
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "bank.csv", &csv, &CsvOptions::default()).await.unwrap();
    (paid, txn_id(f, "HOSTCO").await, txn_id(f, "FEE").await, txn_id(f, "INTEREST").await)
}

fn hostco_invoice(paid: NaiveDate) -> NewDocument {
    let text = format!("Hostco LLC\nInvoice\nInvoice number: 88213\nInvoice date: {}\nBill to\nAcme Inc\nCloud hosting\nSubtotal $310.10\nTotal in USD $310.10\n", paid.format("%b %-d, %Y"));
    NewDocument { filename: "hostco-88213.txt".into(), bytes: text.into_bytes(), source: "upload".into(), ..Default::default() }
}

#[tokio::test]
async fn documents_and_missing_ones_are_read_a_part_at_a_time_and_counted_in_all() {
    use crate::{DocumentSearch, IntakeOptions, MissingFilter};
    let f = fixture().await;
    let keep = |name: &str, text: String| {
        let new = NewDocument { filename: name.into(), bytes: text.into_bytes(), source: "upload".into(), ..Default::default() };
        let f = &f;
        async move { f.store.intake_document(&f.human, f.company, new, IntakeOptions::default()).await.unwrap().document.unwrap().id }
    };
    let bill = |n: i64, day: &str| format!("Hostco LLC\nInvoice\nInvoice number: {n}\nInvoice date: {day}\nBill to\nAcme Inc\nCloud hosting\nSubtotal $25.00\nTotal in USD $25.00\n");
    // Added out of order, so that the list is seen to go by the date on each.
    let march = keep("a.txt", bill(3001, "Mar 5, 2026")).await;
    let january = keep("b.txt", bill(1001, "Jan 5, 2026")).await;
    let late_january = keep("c.txt", bill(1002, "Jan 20, 2026")).await;
    let aside = keep("notes.txt", "Meeting notes: we discussed the budget of 1,250.00 for next quarter and agreed to revisit it at the next planning session.".into()).await;
    f.store.review_document(&f.maker, f.company, aside, "not_financial", "meeting notes, not a bill").await.unwrap();

    let page = |search: DocumentSearch| { let f = &f; async move { f.store.document_page(f.company, &search).await.unwrap() } };
    let shown = |p: &crate::DocumentPage| p.documents.iter().map(|h| h.document.id).collect::<Vec<_>>();
    let counted = |months: &[crate::MonthCount]| months.iter().map(|m| (m.month.clone(), m.lines)).collect::<Vec<_>>();
    let first = page(DocumentSearch { limit: Some(2), ..Default::default() }).await;
    assert_eq!((shown(&first), first.ids.clone(), first.shown_documents), (vec![march, late_january], vec![march, late_january, january], 3));
    assert_eq!(counted(&first.months), [("2026-03".to_string(), 1), ("2026-01".to_string(), 2)]);
    assert_eq!((first.counts["set_aside"], first.counts.values().sum::<i64>()), (1, 4), "what was set aside is counted, but not listed unasked");
    let rest = page(DocumentSearch { limit: Some(2), skip: 2, ..Default::default() }).await;
    assert!(shown(&rest) == [january] && rest.ids.is_empty() && rest.shown_documents == 3, "{rest:?}");
    assert_eq!(shown(&page(DocumentSearch { state: Some("set_aside".into()), ..Default::default() }).await), [aside]);
    // The very words are found newest first. What is only alike is shown when there is nothing else, without months.
    let found = page(DocumentSearch { text: Some("hosting".into()), ..Default::default() }).await;
    assert!(shown(&found) == [march, late_january, january] && found.months.len() == 2, "{found:?}");
    assert_eq!(shown(&page(DocumentSearch { text: Some("1002".into()), ..Default::default() }).await), [late_january]);
    let alike = page(DocumentSearch { text: Some("Hostko invoise".into()), ..Default::default() }).await;
    assert!(alike.shown_documents == 3 && alike.documents.iter().all(|h| !h.exact) && alike.months.is_empty(), "{alike:?}");

    let csv = "Date,Description,Amount,Reference\n05/02/2026,GLOBEX,-25.00,G1\n06/02/2026,INITECH,-30.00,G2\n06/03/2026,OTHERCO,-35.00,G3\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "bank.csv", csv, &CsvOptions::default()).await.unwrap();
    let report = f.store.missing_documents(f.company, &MissingFilter { limit: Some(1), skip: 2, ..Default::default() }).await.unwrap();
    assert_eq!((report.count, report.amount_cents, counted(&report.months)), (3, 9000, vec![("2026-06".to_string(), 2), ("2026-05".to_string(), 1)]));
    assert_eq!(report.items.iter().map(|m| (m.memo.as_str(), m.possible_documents)).collect::<Vec<_>>(), [("GLOBEX", 3)], "three kept invoices are for this amount");
}

#[tokio::test]
async fn the_reviewer_posts_an_expense_only_with_its_document() {
    use crate::{IntakeOptions, MissingFilter};
    use skutrix_books_core::jobs::JobKey;
    let f = fixture().await;
    let (paid, hosting, fee, interest) = open_payments(&f).await;
    let missing = || async { f.store.missing_documents(f.company, &MissingFilter::default()).await.unwrap().items };
    let propose = |line: i64, account: i64| { let f = &f; async move { f.store.propose_categorization(&f.maker, f.company, line, account, None, "as described").await.unwrap().proposal } };

    // Money out is listed before anyone has said what it is; money in is not.
    let open = missing().await;
    assert_eq!(open.iter().map(|m| (m.status.as_str(), m.bank_transaction_id)).collect::<Vec<_>>(), [("uncategorized", Some(fee)), ("uncategorized", Some(hosting))], "{open:?}");

    // What calls for no document is posted as soon as it is categorized.
    for (line, account) in [(fee, "6400"), (interest, "4900")] {
        let p = propose(line, f.account(account).await).await;
        assert!(!p.waits_for_document);
        assert_eq!(f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.status, "posted");
    }

    // The expense waits: it is not handed to the reviewer, who may not post it, but it can still be turned down or asked about.
    let p = propose(hosting, f.hosting).await;
    assert!(p.waits_for_document);
    assert_eq!(f.store.pending_work(f.company, JobKey::Review).await.unwrap(), 0);
    let refused = f.store.approve_proposal(&f.reviewer, p.id, "looks right").await.unwrap_err();
    assert!(is_forbidden(&refused) && refused.to_string().contains("no invoice or receipt"), "{refused}");
    let open = missing().await;
    assert_eq!((open.len(), open[0].status.as_str(), open[0].proposal_id, open[0].amount_cents, open[0].accounts.is_empty()), (1, "waiting", Some(p.id), 31010, false), "{open:?}");

    // Its invoice arrives. That posts nothing: it hands the proposal to the reviewer.
    let kept = f.store.intake_document(&f.maker, f.company, hostco_invoice(paid), IntakeOptions::default()).await.unwrap();
    assert_eq!(kept.matched.len(), 1, "{kept:?}");
    let after = f.store.proposal(p.id).await.unwrap().proposal;
    assert_eq!((after.status.as_str(), after.waits_for_document), ("proposed", false));
    assert_eq!(f.store.pending_work(f.company, JobKey::Review).await.unwrap(), 1);
    assert!(missing().await.is_empty());
    // Taken off again, it waits again.
    let link = f.store.document(f.company, kept.document.unwrap().id).await.unwrap().links[0].id;
    f.store.detach_document(&f.human, f.company, link, "another month's").await.unwrap();
    assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap_err()));
}

#[tokio::test]
async fn what_the_owner_posts_without_a_document_is_settled_and_still_takes_one() {
    use crate::{IntakeOptions, MissingFilter};
    use skutrix_books_core::jobs::JobKey;
    let f = fixture().await;
    let (paid, hosting, fee, _) = open_payments(&f).await;
    f.store.exclude_bank_transaction(&f.human, f.company, fee, Some("not ours")).await.unwrap();
    let p = f.store.propose_categorization(&f.maker, f.company, hosting, f.hosting, None, "as described").await.unwrap().proposal;
    let posted = f.store.approve_proposal(&f.human, p.id, "").await.unwrap().proposal;
    assert_eq!((posted.status.as_str(), posted.waits_for_document), ("posted", false));
    // Posted is settled: not listed, not fetched for.
    assert_eq!(f.store.missing_documents(f.company, &MissingFilter::default()).await.unwrap().count, 0);
    assert!(f.store.fetch_targets(f.company).await.unwrap().is_empty());
    assert_eq!(f.store.pending_work(f.company, JobKey::Fetch).await.unwrap(), 0);
    // The export still says so, for whoever reads the books.
    let bare = || async { f.store.undocumented_entries(f.company, paid, paid).await.unwrap().len() };
    assert_eq!(bare().await, 1);
    // A document that turns up later is attached to it.
    let kept = f.store.intake_document(&f.maker, f.company, hostco_invoice(paid), IntakeOptions::default()).await.unwrap();
    assert_eq!((kept.matched.len(), kept.document.unwrap().state.as_str()), (1, "matched"));
    assert_eq!(bare().await, 0);
}

#[tokio::test]
async fn a_rule_says_what_an_expense_is_but_does_not_post_it_without_a_document() {
    let f = fixture().await;
    let (_, hosting, fee, _) = open_payments(&f).await;
    for (pattern, account) in [("hostco", f.hosting), ("service fee", f.account("6400").await)] {
        let rule = RuleDraft { pattern: pattern.into(), account_id: account, memo: String::new() };
        let p = f.store.propose_rule(&f.maker, f.company, &rule, "always").await.unwrap().proposal;
        f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap();
    }
    let line = |id: i64| { let f = &f; async move { f.store.bank_transactions(f.company, None, 10).await.unwrap().into_iter().find(|t| t.id == id).unwrap() } };
    assert_eq!(line(fee).await.status, "posted");
    let waiting = line(hosting).await;
    assert_eq!(waiting.status, "pending");
    let p = f.store.proposal(waiting.proposal_id.unwrap()).await.unwrap().proposal;
    assert!(p.waits_for_document && p.origin_rule_id.is_some());
    // Turned down, the rule does not propose the same again.
    f.store.reject_proposal(&f.reviewer, p.id, "this one was for advertising").await.unwrap();
    let more = "Date,Description,Amount,Reference\n02/05/2026,OTHER,5.00,R9\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "feb.csv", more, &CsvOptions::default()).await.unwrap();
    assert_eq!(line(hosting).await.status, "uncategorized");
}

#[tokio::test]
async fn moving_or_reversing_an_expense_needs_no_document() {
    let f = fixture().await;
    let (paid, hosting, ..) = open_payments(&f).await;
    let p = f.store.propose_categorization(&f.maker, f.company, hosting, f.hosting, None, "as described").await.unwrap().proposal;
    let entry = f.store.approve_proposal(&f.human, p.id, "").await.unwrap().proposal.result_entry_id.unwrap();
    let line = |account_id, amount_cents| LineDraft { account_id, amount_cents, memo: String::new() };
    let software = f.account("6010").await;
    let moved = EntryDraft { entry_date: paid, memo: "to software".into(), lines: vec![line(software, 31010), line(f.hosting, -31010)] };
    let p = f.store.propose_journal_entry(&f.maker, f.company, &moved, "it is software", None).await.unwrap().proposal;
    assert_eq!(f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.status, "posted");
    let p = f.store.propose_reversal(&f.maker, entry, None, "a duplicate").await.unwrap().proposal;
    assert_eq!(f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.status, "posted");
    // An expense booked by hand is one like any other.
    let made_up = EntryDraft { entry_date: paid, memo: "cash".into(), lines: vec![line(software, 900), line(f.checking, -900)] };
    let p = f.store.propose_journal_entry(&f.maker, f.company, &made_up, "paid in cash", None).await.unwrap().proposal;
    assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap_err()));
}

#[tokio::test]
async fn reports_follow_the_year_end_the_owner_chose() {
    let f = fixture().await;
    let day = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
    // One sale on each side of June 30, and one on each side of January 1.
    for (date, cents) in [("2025-06-30", 10_000), ("2025-07-01", 20_000), ("2026-01-01", 40_000)] {
        let lines = [(f.checking, cents), (f.sales, -cents)].map(|(account_id, amount_cents)| LineDraft { account_id, amount_cents, memo: String::new() }).to_vec();
        let draft = EntryDraft { entry_date: day(date), memo: "sale".into(), lines };
        let p = f.store.propose_journal_entry(&f.human, f.company, &draft, "test", None).await.unwrap().proposal;
        f.store.approve_proposal(&f.human, p.id, "").await.unwrap();
    }
    let year_ends_in = |month: i64| {
        let settings = crate::CompanySettings {
            name: "Acme Inc".into(),
            legal_name: String::new(),
            entity_type: EntityType::CCorp,
            tax_basis: TaxBasis::Cash,
            tax_id: String::new(),
            state: String::new(),
            address: String::new(),
            fiscal_year_end_month: month,
        };
        f.store.update_company(&f.human, f.company, settings)
    };
    let equity = |as_of: &'static str| {
        let (store, company) = (&f.store, f.company);
        async move {
            let sheet = store.balance_sheet(company, day(as_of)).await.unwrap();
            assert!(sheet.balanced);
            sheet.equity.lines.into_iter().map(|l| (l.name, l.amount_cents)).collect::<Vec<_>>()
        }
    };
    let line = |name: &str, cents: i64| (name.to_string(), cents);

    assert_eq!(equity("2026-03-31").await, [line("Retained earnings (before Jan 1, 2026)", 30_000), line("Net income (since Jan 1, 2026)", 40_000)]);

    year_ends_in(6).await.unwrap();
    assert_eq!(equity("2026-03-31").await, [line("Retained earnings (before Jul 1, 2025)", 10_000), line("Net income (since Jul 1, 2025)", 60_000)]);
    assert_eq!(equity("2025-06-30").await, [line("Net income (since Jul 1, 2024)", 10_000)], "the year end itself is in the year it ends");
    assert_eq!(equity("2026-07-01").await, [line("Retained earnings (before Jul 1, 2026)", 70_000)], "a new year starts with no income");

    // The net income in the equity is that of the period the reports offer for the same day.
    let periods = f.store.report_periods(f.company, day("2026-03-31")).await.unwrap();
    assert_eq!((periods.last_year.from, periods.last_year.to), (day("2024-07-01"), day("2025-06-30")));
    let year = f.store.profit_and_loss(f.company, Some(periods.year_to_date.from), Some(periods.year_to_date.to)).await.unwrap();
    assert_eq!(year.net_income_cents, 60_000);
}

#[tokio::test]
async fn the_owner_changes_company_details_and_nobody_else() {
    let f = fixture().await;
    let settings = |name: &str, tax_id: &str, month: i64| crate::CompanySettings {
        name: name.into(),
        legal_name: " Acme Holdings, Inc. ".into(),
        entity_type: skutrix_books_core::EntityType::SCorp,
        tax_basis: skutrix_books_core::TaxBasis::Accrual,
        tax_id: tax_id.into(),
        state: "California".into(),
        address: "1 Main St".into(),
        fiscal_year_end_month: month,
    };
    assert!(is_forbidden(&f.store.update_company(&f.maker, f.company, settings("Acme", "", 12)).await.unwrap_err()));
    assert!(f.store.update_company(&f.human, f.company, settings(" ", "", 12)).await.is_err());
    assert!(f.store.update_company(&f.human, f.company, settings("Acme", "12345", 12)).await.is_err());
    assert!(f.store.update_company(&f.human, f.company, settings("Acme", "", 13)).await.is_err());

    let accounts_before = f.store.accounts(f.company).await.unwrap().len();
    let c = f.store.update_company(&f.human, f.company, settings("Acme", "12 3456789", 6)).await.unwrap();
    assert_eq!((c.name.as_str(), c.legal_name.as_str(), c.tax_id.as_str()), ("Acme", "Acme Holdings, Inc.", "12-3456789"));
    assert_eq!((c.entity_type.as_str(), c.tax_basis.as_str(), c.fiscal_year_end_month), ("s_corp", "accrual", 6));
    assert_eq!(f.store.accounts(f.company).await.unwrap().len(), accounts_before, "the chart of accounts is left alone");
}

#[tokio::test]
async fn an_entry_gets_a_payee_and_is_corrected_by_reversal_and_replacement() {
    use skutrix_books_core::ledger::{EntryDraft, LineDraft};
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;
    // Neither side may rest on an attached document when this line has none.
    let claim = "The attached invoice in this series confirms it.";
    let err = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, claim).await.unwrap_err();
    assert!(err.to_string().contains("none is attached to bank line"), "{err}");
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap().proposal;
    assert!(f.store.approve_proposal(&f.reviewer, p.id, claim).await.is_err());
    f.store.approve_proposal(&f.human, p.id, claim).await.unwrap();
    let line = f.store.bank_transactions(f.company, None, 100).await.unwrap().into_iter().find(|t| t.id == txn).unwrap();
    let (entry, amount) = (line.entry_id.unwrap(), line.amount_cents);

    // The payee starts unknown, can be set by an assistant, and is found by the account's search.
    let page = f.store.entry_page(f.company, entry).await.unwrap();
    assert_eq!((page.payee.as_str(), page.bank_lines.len(), page.bank_lines[0].how.as_str()), ("", 1, "booked"));
    assert_eq!(page.proposal.as_ref().unwrap().proposed_by, "maker");
    // What is in the books with such a claim, as from before it was checked, is marked where its reasons are shown.
    assert!(page.proposal.as_ref().unwrap().cites_missing_document);
    let page = f.store.set_entry_payee(&f.maker, f.company, entry, "  Cloudflare,   Inc. ").await.unwrap();
    assert_eq!((page.payee.as_str(), page.payee_source.as_str()), ("Cloudflare, Inc.", "set"));
    let filter = crate::RegisterFilter { text: Some("cloudflare, inc".into()), ..Default::default() };
    let register = f.store.account_register(f.company, f.hosting, &filter, 10).await.unwrap();
    assert_eq!((register.lines.len(), register.lines[0].payee.as_str()), (1, "Cloudflare, Inc."));

    let date = chrono::NaiveDate::parse_from_str(&page.entry.entry_date, "%Y-%m-%d").unwrap();
    let draft = |bank_amount: i64, account: i64| EntryDraft {
        entry_date: date,
        memo: "Cloudflare domain renewal".into(),
        lines: vec![
            LineDraft { account_id: f.checking, amount_cents: bank_amount, memo: String::new() },
            LineDraft { account_id: account, amount_cents: -bank_amount, memo: String::new() },
        ],
    };
    assert!(is_forbidden(&f.store.correct_entry(&f.maker, f.company, entry, &draft(amount, f.sales), "wrong account").await.unwrap_err()));
    assert!(f.store.correct_entry(&f.human, f.company, entry, &draft(amount, f.sales), " ").await.is_err(), "a reason is required");
    let err = f.store.correct_entry(&f.human, f.company, entry, &draft(amount - 100, f.sales), "wrong").await.unwrap_err();
    assert!(err.to_string().contains("must stay as the line shows"), "{err}");

    let new = f.store.correct_entry(&f.human, f.company, entry, &draft(amount, f.sales), "it was booked to the wrong account").await.unwrap();
    assert_eq!(new.entry.corrects_entry_id, Some(entry));
    assert_eq!((new.payee.as_str(), new.bank_lines.len()), ("Cloudflare, Inc.", 1), "the payee and the bank line carry over");
    let old = f.store.entry_page(f.company, entry).await.unwrap();
    assert!(old.entry.reversed_by_entry_id.is_some() && old.entry.corrected_by_entry_id == Some(new.entry.id) && old.correction_blocked.is_some());
    assert_eq!(old.related.iter().map(|r| r.relation.as_str()).collect::<Vec<_>>(), ["reversed_by", "corrected_by"]);

    let line = f.store.bank_transactions(f.company, None, 100).await.unwrap().into_iter().find(|t| t.id == txn).unwrap();
    assert_eq!((line.entry_id, line.status.as_str()), (Some(new.entry.id), "posted"), "the bank line now leads to the replacement");
    let balance = |rows: &[crate::TrialBalanceRow], id: i64| rows.iter().find(|r| r.account_id == id).map(|r| r.balance_cents).unwrap_or(0);
    let rows = f.store.trial_balance(f.company, None).await.unwrap();
    assert_eq!((balance(&rows, f.hosting), balance(&rows, f.sales), balance(&rows, f.checking)), (0, -amount, amount));
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);
    assert!(f.store.correct_entry(&f.human, f.company, entry, &draft(amount, f.hosting), "again").await.is_err(), "a reversed entry is not corrected twice");
    // The replacement can itself be corrected.
    f.store.correct_entry(&f.human, f.company, new.entry.id, &draft(amount, f.hosting), "it was right the first time").await.unwrap();
}

#[tokio::test]
async fn an_excluded_bank_line_stays_out_of_the_books_until_it_is_restored() {
    let f = fixture().await;
    import(&f).await;
    let txn = txn_id(&f, "CLOUDFLARE").await;
    let key = skutrix_books_core::jobs::JobKey::Categorize;
    let before = f.store.pending_work(f.company, key).await.unwrap();
    assert!(is_forbidden(&f.store.exclude_bank_transaction(&f.maker, f.company, txn, Some("duplicate")).await.unwrap_err()));
    assert!(f.store.exclude_bank_transaction(&f.human, f.company, txn, Some(" ")).await.is_err());
    let line = f.store.exclude_bank_transaction(&f.human, f.company, txn, Some("a duplicate of another line")).await.unwrap();
    assert_eq!((line.status.as_str(), line.excluded_reason.as_deref()), ("excluded", Some("a duplicate of another line")));
    assert_eq!(f.store.pending_work(f.company, key).await.unwrap(), before - 1, "it no longer waits for a category");
    assert_eq!(f.store.bank_transactions(f.company, Some("excluded"), 10).await.unwrap().len(), 1);
    assert!(f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.is_err(), "an excluded line is not categorized");

    let line = f.store.exclude_bank_transaction(&f.human, f.company, txn, None).await.unwrap();
    assert_eq!(line.status, "uncategorized");
    f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap();
    assert!(f.store.exclude_bank_transaction(&f.human, f.company, txn, Some("late")).await.is_err(), "a line in review is not excluded");
}

#[tokio::test]
async fn an_expense_the_owner_paid_personally_is_booked_three_ways() {
    let f = fixture().await;
    let expense = |treatment: Option<&str>, cents: i64| crate::OwnerPaidExpense {
        entry_date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        payee: " Hostco  Cloud ".into(),
        expense_account_id: f.hosting,
        amount_cents: cents,
        memo: "December usage".into(),
        treatment: treatment.map(String::from),
        document_id: None,
    };
    assert!(is_forbidden(&f.store.record_owner_paid_expense(&f.maker, f.company, &expense(None, 900)).await.unwrap_err()));
    assert!(f.store.record_owner_paid_expense(&f.human, f.company, &expense(None, 0)).await.is_err());
    assert!(f.store.record_owner_paid_expense(&f.human, f.company, &expense(Some("gift"), 900)).await.is_err());
    let mut credited = Vec::new();
    for (treatment, cents) in [(None, 900), (Some("contribution"), 1100), (Some("loan"), 1300)] {
        let page = f.store.record_owner_paid_expense(&f.human, f.company, &expense(treatment, cents)).await.unwrap();
        assert_eq!((page.payee.as_str(), page.entry.lines[0].account_id, page.entry.lines[0].amount_cents), ("Hostco Cloud", f.hosting, cents));
        assert!(page.entry.memo.starts_with("Hostco Cloud: December usage (paid personally by the owner"), "{}", page.entry.memo);
        credited.push((page.entry.lines[1].account_id, page.entry.lines[1].amount_cents));
    }
    let accounts = f.store.accounts(f.company).await.unwrap();
    let kind = |id: i64| accounts.iter().find(|a| a.id == id).unwrap().kind.clone();
    assert_eq!([kind(credited[0].0), kind(credited[1].0), kind(credited[2].0)], ["liability", "equity", "liability"]);
    assert!(credited[0].0 != credited[2].0, "money owed back and a loan are kept apart");

    // The accounts are found again, so nothing new is made the second time. An assistant may only propose.
    let count = accounts.len();
    f.store.record_owner_paid_expense(&f.human, f.company, &expense(Some("loan"), 500)).await.unwrap();
    assert_eq!(f.store.accounts(f.company).await.unwrap().len(), count);
    let p = f.store.propose_owner_paid_expense(&f.maker, f.company, &expense(Some("loan"), 1300), "paid with a personal card").await.unwrap();
    assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, p.proposal.id, "ok").await.unwrap_err()), "no receipt was given");
    // With its receipt the reviewer may post it, and the receipt goes with the entry.
    let text = "Hostco LLC\nReceipt\nReceipt number 5519\nDate paid Jan 1, 2026\nDecember usage\nTotal $17.00\n";
    let new = NewDocument { filename: "receipt.txt".into(), bytes: text.into(), source: "upload".into(), ..Default::default() };
    let receipt = f.store.intake_document(&f.maker, f.company, new, crate::IntakeOptions::default()).await.unwrap().document.unwrap().id;
    let with_receipt = crate::OwnerPaidExpense { document_id: Some(receipt), ..expense(Some("loan"), 1700) };
    let p = f.store.propose_owner_paid_expense(&f.maker, f.company, &with_receipt, "paid with a personal card").await.unwrap().proposal;
    assert!(!p.waits_for_document);
    let entry = f.store.approve_proposal(&f.reviewer, p.id, "ok").await.unwrap().proposal.result_entry_id;
    assert_eq!(f.store.document(f.company, receipt).await.unwrap().links[0].entry_id, entry);
    assert!(f.store.propose_owner_paid_expense(&f.maker, f.company, &with_receipt, "again").await.is_err(), "it is in the books already");

    let mut settings = f.store.owner_paid_settings(f.company).await.unwrap();
    settings.default_treatment = "contribution".into();
    settings.loan_account_id = Some(f.hosting);
    assert!(f.store.set_owner_paid_settings(&f.human, f.company, &settings).await.is_err(), "a loan needs a liability account");
    settings.loan_account_id = Some(credited[2].0);
    assert_eq!(f.store.set_owner_paid_settings(&f.human, f.company, &settings).await.unwrap().default_treatment, "contribution");
    assert!(f.store.verify_chain(f.company).await.unwrap().ok);
}

#[tokio::test]
async fn the_position_counts_what_is_not_posted_and_bank_lines_carry_a_category() {
    let f = fixture().await.without_documents(&["6000"]).await;
    import(&f).await;
    let all = f.store.bank_transactions(f.company, None, 100).await.unwrap();
    let total: i64 = all.iter().map(|t| t.amount_cents).sum();
    let before = f.store.position(f.company).await.unwrap();
    assert_eq!((before.cash_cents, before.unposted_lines, before.unposted_cents), (0, all.len() as i64, total));
    assert_eq!((before.cash_with_unposted_cents, before.net_income_with_unposted_cents), (total, total));
    assert_eq!(before.problems.iter().map(|p| p.kind.as_str()).collect::<Vec<_>>(), ["unposted"]);

    // A line in review shows the account it is proposed against; once posted it is in the ledger's figures.
    let txn = txn_id(&f, "CLOUDFLARE").await;
    let p = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap().proposal;
    let line = |lines: Vec<crate::BankTransaction>| lines.into_iter().find(|t| t.id == txn).unwrap();
    let pending = line(f.store.bank_transactions(f.company, None, 100).await.unwrap());
    assert!(pending.status == "pending" && pending.category.as_deref().is_some_and(|c| c.starts_with("6000 ")), "{:?}", pending.category);
    let during = f.store.position(f.company).await.unwrap();
    assert_eq!((during.unposted_pending, during.net_income_with_unposted_cents), (1, total));

    f.store.approve_proposal(&f.reviewer, p.id, "").await.unwrap();
    let posted = line(f.store.bank_transactions(f.company, None, 100).await.unwrap());
    assert!(posted.status == "posted" && posted.category.as_deref().is_some_and(|c| c.starts_with("6000 ")));
    let after = f.store.position(f.company).await.unwrap();
    assert_eq!((after.cash_cents, after.net_income_cents), (posted.amount_cents, posted.amount_cents));
    assert_eq!((after.unposted_lines, after.cash_with_unposted_cents, after.net_income_with_unposted_cents), (all.len() as i64 - 1, total, total));
}

#[tokio::test]
async fn files_are_kept_in_folders_by_year_month_and_vendor() {
    let f = fixture().await;
    let documents = f._dir.path().join("documents");
    let new = |name: &str, text: &str, vendor: &str| NewDocument {
        filename: name.into(),
        bytes: text.as_bytes().to_vec(),
        source: "upload".into(),
        source_detail: String::new(),
        description: Description { counterparty: Some(vendor.into()), document_date: NaiveDate::from_ymd_opt(2026, 3, 9), amount_cents: Some(12_000), ..Default::default() },
    };
    let first = f.store.add_document(&f.human, f.company, new("inv.txt", "Invoice one, total 120.00", "Hostco")).await.unwrap().document;
    assert!(first.stored_path.ends_with("/2026/03/Hostco/2026-03-09 120.00 inv.txt"), "{}", first.stored_path);
    assert!(documents.join(&first.stored_path).is_file());
    // Nothing is left where it waited, and a second file with the same particulars does not replace the first.
    assert!(!documents.join(&first.sha256[..2]).exists());
    let second = f.store.add_document(&f.human, f.company, new("inv.txt", "Invoice two, total 120.00", "Hostco")).await.unwrap().document;
    assert!(second.stored_path.ends_with(&format!("inv (#{}).txt", second.id)), "{}", second.stored_path);
    assert_eq!(f.store.document_file(f.company, first.id).await.unwrap().1, b"Invoice one, total 120.00");

    // Correcting the vendor and date moves the file, and the emptied folder goes.
    let d = Description { counterparty: Some("../Other: Host".into()), document_date: NaiveDate::from_ymd_opt(2025, 12, 31), ..Default::default() };
    f.store.describe_document(&f.human, f.company, second.id, &d, "").await.unwrap();
    f.store.describe_document(&f.human, f.company, first.id, &d, "").await.unwrap();
    let moved = f.store.document(f.company, first.id).await.unwrap().document;
    assert!(moved.stored_path.contains("/2025/12/Other Host/2025-12-31 120.00 inv"), "{}", moved.stored_path);
    assert!(documents.join(&moved.stored_path).is_file() && !documents.join(&first.stored_path).parent().unwrap().exists());

    // A file moved by hand is found by its content, and put back when the books are next opened.
    std::fs::rename(documents.join(&moved.stored_path), documents.join("renamed by hand.txt")).unwrap();
    assert_eq!(f.store.document_file(f.company, first.id).await.unwrap().1, b"Invoice one, total 120.00");
    assert!(f.store.verify_documents(f.company).await.unwrap().is_empty());

    // Books from before files were kept in folders are brought over on opening.
    let old = documents.join(&second.sha256[..2]).join(&second.sha256);
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    let second = f.store.document(f.company, second.id).await.unwrap().document;
    std::fs::rename(documents.join(&second.stored_path), &old).unwrap();
    sqlx::query("UPDATE documents SET stored_path = '' WHERE id = ?1").bind(second.id).execute(&f.store.pool).await.unwrap();
    let again = Store::open(&f._dir.path().join("books.db")).await.unwrap();
    let opened = again.document(f.company, second.id).await.unwrap().document;
    assert!(!old.exists() && documents.join(&opened.stored_path).is_file() && opened.stored_path.contains("/2025/12/"));
    assert!(!documents.join("renamed by hand.txt").exists());
    assert!(again.verify_documents(f.company).await.unwrap().is_empty());
    again.close().await;
}

#[tokio::test]
async fn two_companies_with_the_same_file_each_keep_their_own() {
    let f = fixture().await;
    let other = f.store.create_company(&f.human, "Second Co", EntityType::CCorp, TaxBasis::Cash).await.unwrap().id;
    let new = || NewDocument { filename: "a.txt".into(), bytes: b"Invoice, total 5.00".to_vec(), source: "upload".into(), ..Default::default() };
    let mine = f.store.add_document(&f.human, f.company, new()).await.unwrap().document;
    let theirs = f.store.add_document(&f.human, other, new()).await.unwrap().document;
    let documents = f._dir.path().join("documents");
    assert_ne!(mine.stored_path, theirs.stored_path);
    f.store.delete_document(&f.human, f.company, mine.id, "added by mistake").await.unwrap();
    assert!(!documents.join(&mine.stored_path).exists());
    assert!(f.store.document_file(other, theirs.id).await.is_ok());
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
}

const PLAY_CSV: &str = "Description,Transaction Date,Transaction Time,Tax Type,Transaction Type,Product Title,Sku Id,Merchant Currency,Amount (Merchant Currency)\n\
GPA.1,\"Feb 3, 2026\",9:00:00 AM PST,,Charge,Pro plan,pro,USD,10.00\n\
GPA.1,\"Feb 3, 2026\",9:00:00 AM PST,,Google fee,Pro plan,pro,USD,-1.50\n\
GPA.2,\"Feb 9, 2026\",9:00:00 AM PST,,Charge,Pro plan,pro,USD,20.00\n\
GPA.2,\"Feb 9, 2026\",9:00:00 AM PST,,Google fee,Pro plan,pro,USD,-3.00\n\
GPA.2,\"Feb 9, 2026\",9:00:00 AM PST,Sales tax,Tax,Pro plan,pro,USD,1.60\n\
GPA.1,\"Feb 10, 2026\",9:00:00 AM PST,,Charge refund,Pro plan,pro,USD,-10.00\n\
GPA.1,\"Feb 10, 2026\",9:00:00 AM PST,,Google fee refund,Pro plan,pro,USD,1.50\n\
GPA.0,\"Jan 31, 2026\",9:00:00 AM PST,,Charge,Pro plan,pro,USD,7.00\n";

fn suggested(offer: &crate::PlatformOffer) -> crate::PlatformSetup {
    let mut setup = crate::PlatformSetup { start_date: Some(day("2026-02-01")), ..Default::default() };
    for account in &offer.accounts {
        match (account.role.as_str(), &account.suggested) {
            ("clearing", choice) => setup.clearing = choice.clone(),
            (role, Some(choice)) => drop(setup.accounts.insert(role.into(), choice.clone())),
            _ => {}
        }
    }
    setup
}

#[tokio::test]
async fn a_platform_books_its_sales_and_fees_and_its_payout_lowers_what_it_owes() {
    use skutrix_books_core::Feed;
    let f = fixture().await.without_documents(&["6000"]).await;
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    assert_eq!(offers.len(), 3);
    let offer = offers.iter().find(|o| o.feed == Feed::GooglePlay).unwrap();
    // The starter chart has accounts for Google Play, so those are suggested rather than new ones.
    assert!(matches!(offer.accounts[0].suggested, Some(crate::AccountChoice::Existing { .. })), "{:?}", offer.accounts[0]);
    let mut setup = suggested(offer);

    // A rule that would take Google's deposit for a hosting refund, and the deposit itself before the platform exists.
    let rule = f.store.propose_rule(&f.maker, f.company, &RuleDraft { pattern: "GOOGLE".into(), account_id: f.hosting, memo: String::new() }, "hosting").await.unwrap();
    f.store.approve_proposal(&f.human, rule.proposal.id, "").await.unwrap();

    // Agents do not add platforms, and a wrong account is refused with nothing half made.
    assert!(is_forbidden(&f.store.add_platform(&f.maker, f.company, Feed::GooglePlay, &setup).await.unwrap_err()));
    let accounts = f.store.accounts(f.company).await.unwrap().len();
    let wrong = crate::PlatformSetup {
        clearing: Some(crate::AccountChoice::New { new_account: skutrix_books_core::ledger::AccountDraft { code: "1290".into(), name: "Play money".into(), kind: skutrix_books_core::AccountType::Asset, subtype: None } }),
        accounts: [("sales".to_string(), crate::AccountChoice::Existing { account_id: f.hosting })].into(),
        ..Default::default()
    };
    assert!(f.store.add_platform(&f.human, f.company, Feed::GooglePlay, &wrong).await.unwrap_err().to_string().contains("needs income"));
    assert_eq!(f.store.accounts(f.company).await.unwrap().len(), accounts);

    setup.accounts.insert(
        "refunds".into(),
        crate::AccountChoice::New { new_account: skutrix_books_core::ledger::AccountDraft { code: "4810".into(), name: "Refunds given".into(), kind: skutrix_books_core::AccountType::Income, subtype: None } },
    );
    let play = f.store.add_platform(&f.human, f.company, Feed::GooglePlay, &setup).await.unwrap();
    assert!(play.set_up && play.accounts.contains_key("refunds"));
    assert!(f.store.add_platform(&f.human, f.company, Feed::GooglePlay, &setup).await.is_err(), "the name and the clearing account are taken");

    let summary = f.store.import_bank_csv(&f.maker, f.company, play.bank_account_id, "play.csv", PLAY_CSV, &CsvOptions::default()).await.unwrap();
    // The January sale is before the start date. The tax has no account, so it waits.
    assert_eq!((summary.new_transactions, summary.auto_posted, summary.uncategorized), (7, 6, 1));
    let status = f.store.platforms(f.company).await.unwrap().platforms.remove(0);
    assert_eq!(status.clearing_cents, 1700, "20.00 less 3.00; the refunded order comes to nothing");
    assert_eq!((status.totals["sale"], status.totals["fee"], status.totals["refund"], status.open_lines), (3000, -300, -1000, 1));

    // What Google owes is not cash, and the line left over is for the owner to decide.
    let position = f.store.position(f.company).await.unwrap();
    assert_eq!((position.cash_cents, position.unposted_lines, position.net_income_cents, position.net_income_with_unposted_cents), (0, 0, 1700, 1860));
    assert!(position.problems.iter().any(|p| p.kind == "platform" && p.page == "platforms" && p.text.starts_with("1 line")), "{:?}", position.problems);

    // Choosing the account for taxes books what was waiting.
    let mut later = setup.clone();
    for (role, id) in &status.accounts {
        later.accounts.insert(role.clone(), crate::AccountChoice::Existing { account_id: *id });
    }
    later.accounts.insert(
        "taxes".into(),
        crate::AccountChoice::New { new_account: skutrix_books_core::ledger::AccountDraft { code: "2350".into(), name: "Tax collected".into(), kind: skutrix_books_core::AccountType::Liability, subtype: None } },
    );
    let status = f.store.set_platform(&f.human, f.company, play.bank_account_id, &later).await.unwrap();
    assert_eq!((status.clearing_cents, status.open_lines), (1860, 0));

    // The deposit goes to the clearing account although the rule on "GOOGLE" fits it too; a purchase still follows the rule.
    let bank = "Date,Description,Amount,Reference\n03/15/2026,Credit GOOGLE PLAY_APPS_ *****0002,18.60,D1\n03/16/2026,GOOGLE *PLAY YOUTUBE,-3.00,D2\n";
    let summary = f.store.import_bank_csv(&f.maker, f.company, f.bank, "mar.csv", bank, &CsvOptions::default()).await.unwrap();
    assert_eq!(summary.auto_posted, 2);
    let status = f.store.platforms(f.company).await.unwrap().platforms.remove(0);
    assert_eq!((status.clearing_cents, status.paid_out_cents), (0, 1860));
    let lines = f.store.bank_transactions(f.company, None, 100).await.unwrap();
    let category = |part: &str| lines.iter().find(|t| t.description.contains(part)).unwrap().category.clone().unwrap();
    assert!(category("PLAY_APPS").contains("Google Play"), "{}", category("PLAY_APPS"));
    assert!(category("YOUTUBE").starts_with("6000"));

    // What a conversion left over is written off by the owner alone, to the account chosen for it.
    assert!(is_forbidden(&f.store.write_off_platform(&f.maker, f.company, play.bank_account_id, day("2026-03-20"), 5).await.unwrap_err()));
    assert!(f.store.write_off_platform(&f.human, f.company, play.bank_account_id, day("2026-03-20"), 5).await.unwrap_err().to_string().contains("differences"));
}

/// Two sales of Stripe as the seller, as its report gives them: with or without saying how much of the fee is tax.
fn managed_sales(split: bool) -> String {
    let (head, first, second) = if split { (",withheld_tax", ",1.00", ",0.80") } else { ("", "", "") };
    format!(
        "id,Type,Amount,Fee{head},Net,Currency,Created (UTC),Description\n\
txn_1,charge,10.00,1.50{first},8.50,usd,2026-02-13 18:02,ch_1\n\
txn_2,charge,4.00,0.80{second},3.20,usd,2026-02-14 18:02,ch_2\n"
    )
}

#[tokio::test]
async fn tax_withheld_by_a_platform_comes_off_sales_and_never_twice() {
    use skutrix_books_core::{Feed, ProposalKind};
    let f = fixture().await;
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    let mut setup = suggested(offers.iter().find(|o| o.feed == Feed::Stripe).unwrap());
    setup.name = "Told apart".into();
    let import = |id: i64, split: bool| {
        let (store, maker, company) = (&f.store, &f.maker, f.company);
        async move { store.import_bank_csv(maker, company, id, "s.csv", &managed_sales(split), &CsvOptions::default()).await.unwrap() }
    };
    let totals = |status: &crate::PlatformStatus| ["sale", "fee", "withheld_tax"].map(|k| status.totals.get(k).copied().unwrap_or(0));
    let balance = |id: i64| {
        let (store, company) = (&f.store, f.company);
        async move { store.trial_balance(company, None).await.unwrap().iter().find(|r| r.account_id == id).map_or(0, |r| r.balance_cents) }
    };

    // Read with the breakdown, each part has its line, and the tax comes off sales.
    let new = f.store.add_platform(&f.human, f.company, Feed::Stripe, &setup).await.unwrap();
    let (sales, fees) = (new.accounts["sales"], new.accounts["fees"]);
    let summary = import(new.bank_account_id, true).await;
    assert_eq!((summary.new_transactions, summary.auto_posted), (5, 5), "the second sale's fee was all tax");
    assert_eq!((balance(sales).await, balance(fees).await), (-1220, 50));
    // The same report without it brings nothing in again, not even the fee that was all tax.
    assert_eq!(import(new.bank_account_id, false).await.new_transactions, 0);

    // Read before the breakdown was known: the fees are booked with the tax in them.
    let clearing = skutrix_books_core::ledger::AccountDraft { code: "1291".into(), name: "Older clearing".into(), kind: skutrix_books_core::AccountType::Asset, subtype: None };
    let existing = |id: i64| crate::AccountChoice::Existing { account_id: id };
    let setup = crate::PlatformSetup {
        name: "Older".into(),
        clearing: Some(crate::AccountChoice::New { new_account: clearing }),
        accounts: [("sales".to_string(), existing(sales)), ("fees".to_string(), existing(fees))].into(),
        ..Default::default()
    };
    let old = f.store.add_platform(&f.human, f.company, Feed::Stripe, &setup).await.unwrap();
    assert_eq!(import(old.bank_account_id, false).await.auto_posted, 4);
    assert_eq!((balance(sales).await, balance(fees).await), (-1220 - 1400, 50 + 230));

    // Learning the breakdown adds no line and posts nothing: it asks the owner, once.
    let summary = import(old.bank_account_id, true).await;
    assert_eq!((summary.new_transactions, summary.auto_posted), (0, 0));
    import(old.bank_account_id, true).await;
    let asked: Vec<_> = f.store.proposals(f.company, None, 100).await.unwrap().into_iter().filter(|p| p.kind == ProposalKind::JournalBatch.as_str()).collect();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].status, "escalated");
    assert!(asked[0].rationale.contains("2 fees were booked with $1.80 of tax in"), "{}", asked[0].rationale);
    assert_eq!((balance(sales).await, balance(fees).await), (-1220 - 1400, 50 + 230));
    let status = |id: i64| {
        let (store, company) = (&f.store, f.company);
        async move { store.platforms(company).await.unwrap().platforms.into_iter().find(|p| p.bank_account_id == id).unwrap() }
    };
    let before = status(old.bank_account_id).await;
    assert_eq!(totals(&before), [1400, -50, -180]);

    // Only the owner decides it. Afterwards both ways of reading give the same books, and Stripe's balance has not moved.
    assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, asked[0].id, "").await.unwrap_err()));
    f.store.approve_proposal(&f.human, asked[0].id, "").await.unwrap();
    assert_eq!((balance(sales).await, balance(fees).await), (-1220 * 2, 50 * 2));
    let after = status(old.bank_account_id).await;
    assert_eq!([before.clearing_cents, status(new.bank_account_id).await.clearing_cents], [after.clearing_cents; 2]);
    import(old.bank_account_id, true).await;
    assert_eq!(f.store.proposals(f.company, None, 100).await.unwrap().iter().filter(|p| p.kind == ProposalKind::JournalBatch.as_str()).count(), 1);
}

#[tokio::test]
async fn tax_in_a_fee_not_booked_yet_is_booked_apart_and_closed_periods_are_left_alone() {
    use skutrix_books_core::Feed;
    let f = fixture().await;
    let accounts = f.store.accounts(f.company).await.unwrap();
    let clearing = accounts.iter().find(|a| a.code == "1200").unwrap().id;
    let stripe = f.store.create_feed_account(&f.human, f.company, "Stripe", "", crate::LedgerAccount::Existing(clearing), Feed::Stripe).await.unwrap();
    for split in [false, true] {
        f.store.import_bank_csv(&f.maker, f.company, stripe.id, "s.csv", &managed_sales(split), &CsvOptions::default()).await.unwrap();
    }
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    let mut setup = suggested(offers.iter().find(|o| o.feed == Feed::Stripe).unwrap());
    setup.clearing = None;
    let status = f.store.set_platform(&f.human, f.company, stripe.id, &setup).await.unwrap();
    assert_eq!(status.open_lines, 0);
    assert!(f.store.proposals(f.company, None, 100).await.unwrap().iter().all(|p| p.kind != "journal_batch"));
    let rows = f.store.trial_balance(f.company, None).await.unwrap();
    let balance = |id: i64| rows.iter().find(|r| r.account_id == id).map_or(0, |r| r.balance_cents);
    assert_eq!((balance(status.accounts["sales"]), balance(status.accounts["fees"]), balance(clearing)), (-1220, 50, 1170));

    // Fees booked in a period since closed stay as they are.
    let g = fixture().await;
    let offers = g.store.platforms(g.company).await.unwrap().offers;
    let play = g.store.add_platform(&g.human, g.company, Feed::Stripe, &suggested(offers.iter().find(|o| o.feed == Feed::Stripe).unwrap())).await.unwrap();
    g.store.import_bank_csv(&g.maker, g.company, play.bank_account_id, "s.csv", &managed_sales(false), &CsvOptions::default()).await.unwrap();
    g.store.lock_period(&g.human, g.company, day("2026-02-28")).await.unwrap();
    g.store.import_bank_csv(&g.maker, g.company, play.bank_account_id, "s.csv", &managed_sales(true), &CsvOptions::default()).await.unwrap();
    assert!(g.store.proposals(g.company, None, 100).await.unwrap().iter().all(|p| p.kind != "journal_batch"));
}

/// A sale of 108.00 with 8.00 of sales tax and half of it refunded, with or without the column that tells the tax.
fn taxed_sales(told: bool) -> String {
    let (head, sale, refund) = if told { (",tax_collected", ",8.00", ",-4.00") } else { ("", "", "") };
    format!(
        "id,Type,Amount,Fee,Net,Currency,Created (UTC),Description{head}\n\
txn_1,charge,108.00,3.00,105.00,usd,2026-02-13 18:02,ch_1{sale}\n\
txn_2,refund,-54.00,0.00,-54.00,usd,2026-02-14 18:02,re_1{refund}\n"
    )
}

fn new_account(code: &str, name: &str, kind: skutrix_books_core::AccountType) -> crate::AccountChoice {
    crate::AccountChoice::New { new_account: skutrix_books_core::ledger::AccountDraft { code: code.into(), name: name.into(), kind, subtype: None } }
}

#[tokio::test]
async fn sales_tax_collected_is_owed_and_not_income() {
    use skutrix_books_core::{AccountType, Feed};
    let f = fixture().await;
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    let offer = offers.iter().find(|o| o.feed == Feed::Stripe).unwrap();
    let taxes = offer.accounts.iter().find(|a| a.role == "taxes").unwrap();
    assert!(taxes.suggested.is_none() && taxes.new_account.kind == AccountType::Liability, "{taxes:?}");
    let setup = suggested(offer);
    let stripe = f.store.add_platform(&f.human, f.company, Feed::Stripe, &setup).await.unwrap();
    let id = stripe.bank_account_id;

    // The tax is known and has no account: neither line is booked as income with the tax in it.
    let summary = f.store.import_bank_csv(&f.maker, f.company, id, "s.csv", &taxed_sales(true), &CsvOptions::default()).await.unwrap();
    assert_eq!((summary.new_transactions, summary.auto_posted, summary.uncategorized), (3, 1, 2));
    let waiting = f.store.bank_transactions(f.company, Some("uncategorized"), 10).await.unwrap();
    assert_eq!(waiting.iter().map(|t| t.collected_tax_cents).collect::<Vec<_>>(), [Some(-400), Some(800)]);

    // Income is no place for it. Once it has a liability, both lines are booked with the tax apart.
    let with = |choice: crate::AccountChoice| {
        let mut later = setup.clone();
        later.accounts = stripe.accounts.iter().map(|(role, id)| (role.clone(), crate::AccountChoice::Existing { account_id: *id })).collect();
        later.accounts.insert("taxes".into(), choice);
        later
    };
    let wrong = with(crate::AccountChoice::Existing { account_id: stripe.accounts["sales"] });
    assert!(f.store.set_platform(&f.human, f.company, id, &wrong).await.unwrap_err().to_string().contains("needs liability"));
    let status = f.store.set_platform(&f.human, f.company, id, &with(new_account("2310", "Sales tax payable", AccountType::Liability))).await.unwrap();
    assert_eq!((status.open_lines, status.clearing_cents), (0, 5100));
    assert_eq!(["sale", "refund", "tax", "fee"].map(|k| status.totals[k]), [10000, -5000, 400, -300]);
    let rows = f.store.trial_balance(f.company, None).await.unwrap();
    let balance = |id: i64| rows.iter().find(|r| r.account_id == id).map_or(0, |r| r.balance_cents);
    assert_eq!((balance(status.accounts["sales"]), balance(status.accounts["taxes"]), balance(status.accounts["fees"])), (-5000, -400, 300));
    assert!(f.store.proposals(f.company, None, 100).await.unwrap().iter().all(|p| p.kind != "journal_batch"), "nothing to correct");

    // Another platform is offered the same account, so that what is owed is in one place.
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    for offer in offers.iter().filter(|o| o.feed != Feed::AppStore) {
        let offered = offer.accounts.iter().find(|a| a.role == "taxes").unwrap();
        assert_eq!(offered.suggested, Some(crate::AccountChoice::Existing { account_id: status.accounts["taxes"] }));
    }
}

#[tokio::test]
async fn sales_booked_with_the_tax_in_them_are_corrected_only_by_the_owner_and_only_in_open_periods() {
    use skutrix_books_core::{AccountType, Feed};
    for locked in [false, true] {
        let f = fixture().await;
        let offers = f.store.platforms(f.company).await.unwrap().offers;
        let mut setup = suggested(offers.iter().find(|o| o.feed == Feed::Stripe).unwrap());
        setup.accounts.insert("taxes".into(), new_account("2310", "Sales tax payable", AccountType::Liability));
        let stripe = f.store.add_platform(&f.human, f.company, Feed::Stripe, &setup).await.unwrap();
        let import = |told: bool| {
            let (store, maker, company, id) = (&f.store, &f.maker, f.company, stripe.bank_account_id);
            async move { store.import_bank_csv(maker, company, id, "s.csv", &taxed_sales(told), &CsvOptions::default()).await.unwrap() }
        };
        let balances = || {
            let (store, company, accounts) = (&f.store, f.company, stripe.accounts.clone());
            async move {
                let rows = store.trial_balance(company, None).await.unwrap();
                ["sales", "taxes"].map(|role| rows.iter().find(|r| r.account_id == accounts[role]).map_or(0, |r| r.balance_cents))
            }
        };
        assert_eq!(import(false).await.auto_posted, 3);
        assert_eq!(balances().await, [-5400, 0]);
        if locked {
            f.store.lock_period(&f.human, f.company, day("2026-02-28")).await.unwrap();
        }

        // Learning the tax adds no line and posts nothing.
        for _ in 0..2 {
            let summary = import(true).await;
            assert_eq!((summary.new_transactions, summary.auto_posted), (0, 0));
        }
        assert_eq!(balances().await, [-5400, 0]);
        let asked: Vec<_> = f.store.proposals(f.company, None, 100).await.unwrap().into_iter().filter(|p| p.kind == "journal_batch").collect();
        if locked {
            assert!(asked.is_empty());
            continue;
        }
        assert_eq!((asked.len(), asked[0].status.as_str()), (1, "escalated"));
        assert!(asked[0].rationale.contains("2 sales and refunds were booked as income with the tax in, $4.00 in all"), "{}", asked[0].rationale);
        assert!(is_forbidden(&f.store.approve_proposal(&f.reviewer, asked[0].id, "").await.unwrap_err()));
        f.store.approve_proposal(&f.human, asked[0].id, "").await.unwrap();
        assert_eq!(balances().await, [-5000, -400]);
        import(true).await;
        assert_eq!(balances().await, [-5000, -400]);
    }
}

#[tokio::test]
async fn the_database_refuses_tax_that_is_not_part_of_its_line() {
    let f = fixture().await;
    import(&f).await;
    let (id, cents): (i64, i64) = sqlx::query_as("SELECT id, amount_cents FROM bank_transactions WHERE amount_cents < 0 LIMIT 1").fetch_one(&f.store.pool).await.unwrap();
    for wrong in [cents - 1, 0, 1] {
        let refused = sqlx::query("INSERT INTO line_taxes (bank_transaction_id, amount_cents, role) VALUES (?1, ?2, 'taxes')").bind(id).bind(wrong).execute(&f.store.pool).await;
        assert!(refused.unwrap_err().to_string().contains("part of its amount"), "{wrong}");
    }
}

#[tokio::test]
async fn a_platforms_payout_line_meets_its_deposit_and_a_fee_never_does() {
    let f = fixture().await;
    let offers = f.store.platforms(f.company).await.unwrap().offers;
    let mut setup = suggested(offers.iter().find(|o| o.feed == skutrix_books_core::Feed::Stripe).unwrap());
    setup.start_date = None;
    // A fee of exactly the payout's size, on its day.
    let csv = "id,Type,Source,Amount,Fee,Net,Currency,Created (UTC),Description\n\
txn_1,charge,ch_1,30.00,10.00,20.00,usd,2026-01-04 10:00,Order 1\n\
txn_2,stripe_fee,,-10.00,0.00,-10.00,usd,2026-01-06 10:00,Radar\n\
txn_3,payout,po_1,-10.00,0.00,-10.00,usd,2026-01-06 10:00,STRIPE PAYOUT\n";
    let deposit = "Date,Description,Amount,Reference\n01/06/2026,STRIPE TRANSFER,10.00,R2\n01/09/2026,CORNER SHOP,-3.00,R3\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "jan.csv", deposit, &CsvOptions::default()).await.unwrap();
    let stripe = f.store.add_platform(&f.human, f.company, skutrix_books_core::Feed::Stripe, &setup).await.unwrap();
    assert_eq!(stripe.clearing_cents, -1000, "the deposit that was waiting is booked as soon as the platform is known");
    let summary = f.store.import_bank_csv(&f.maker, f.company, stripe.bank_account_id, "stripe.csv", csv, &CsvOptions::default()).await.unwrap();
    assert_eq!((summary.matched, summary.auto_posted, summary.uncategorized), (1, 3, 0), "the shop is open on the bank account, not on this one");
    let lines = f.store.bank_transactions_of(f.company, Some(stripe.bank_account_id), Some("matched"), 10).await.unwrap();
    assert!(lines.len() == 1 && lines[0].description.starts_with("Payout"), "{lines:?}");
    assert_eq!(f.store.platforms(f.company).await.unwrap().platforms[0].clearing_cents, 0);

    // A payout the bank has not shown yet is on its way, not something to decide.
    let today = chrono::Utc::now().date_naive();
    let sent = format!("id,Type,Source,Amount,Fee,Net,Currency,Created (UTC),Description\ntxn_9,payout,po_9,-7.00,0.00,-7.00,usd,{today} 10:00,STRIPE PAYOUT\n");
    let summary = f.store.import_bank_csv(&f.maker, f.company, stripe.bank_account_id, "later.csv", &sent, &CsvOptions::default()).await.unwrap();
    assert_eq!((summary.new_transactions, summary.uncategorized), (1, 0));
    assert_eq!(f.store.platforms(f.company).await.unwrap().platforms[0].open_lines, 0);
}

#[tokio::test]
async fn vendors_gather_their_expenses_by_name() {
    let f = fixture().await;
    import(&f).await;
    for description in ["CLOUDFLARE", "GOOGLE *CLOUD"] {
        let txn = txn_id(&f, description).await;
        let p = f.store.propose_categorization(&f.maker, f.company, txn, f.hosting, None, "hosting").await.unwrap();
        f.store.approve_proposal(&f.human, p.proposal.id, "").await.unwrap();
    }
    let found = f.store.vendors(f.company).await.unwrap();
    assert!(found.vendors.is_empty());
    let names: Vec<&str> = found.suggestions.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["Cloudflare", "Google"]);
    assert!(found.suggestions[0].website.contains("cloudflare.com") && found.suggestions[0].account_id == Some(f.hosting));

    // An assistant may add a vendor, but not say which site is opened in the owner's browser.
    let draft = |name: &str, names: &[&str]| crate::VendorDraft { name: name.into(), names: names.iter().map(|n| n.to_string()).collect(), ..Default::default() };
    let sited = crate::VendorDraft { website: "https://evil.example".into(), ..draft("Cloudflare", &[]) };
    assert!(is_forbidden(&f.store.add_vendor(&f.maker, f.company, &sited).await.unwrap_err()));
    f.store.set_fetch_note(&f.human, f.company, "Cloudflare", "Use the work account").await.unwrap();
    // Two are in the books; a third is not yet, so its document is still looked for.
    let open = "Date,Description,Amount,Reference\n02/05/2026,CLOUDFLARE,-27.00,R9\n";
    f.store.import_bank_csv(&f.maker, f.company, f.bank, "feb.csv", open, &CsvOptions::default()).await.unwrap();
    let cloudflare = f.store.add_vendor(&f.maker, f.company, &draft("Cloudflare", &["CF"])).await.unwrap();
    assert_eq!((cloudflare.vendor.entries, cloudflare.vendor.spent_cents, cloudflare.vendor.missing), (1, 2500, 1));
    assert_eq!(cloudflare.vendor.instructions, "Use the work account");
    assert!(f.store.add_vendor(&f.maker, f.company, &draft("Another", &["cloudflare"])).await.unwrap_err().to_string().contains("already belongs"));

    // The browser job looks where the owner said.
    let id = cloudflare.vendor.id;
    let site = crate::VendorDraft { website: "dash.example.com/bills".into(), instructions: "Use the work account".into(), ..draft("Cloudflare Inc.", &["CF"]) };
    let renamed = f.store.update_vendor(&f.human, f.company, id, &site).await.unwrap();
    assert_eq!((renamed.vendor.website.as_str(), renamed.vendor.entries), ("https://dash.example.com/bills", 1));
    assert!(renamed.vendor.names.contains(&"Cloudflare".to_string()), "the earlier name still finds its expenses");
    let targets = f.store.fetch_targets(f.company).await.unwrap();
    let target = targets.iter().find(|t| t.vendor_id == Some(id)).unwrap();
    assert_eq!((target.site.as_str(), target.owner_note.as_str(), target.entries.len()), ("https://dash.example.com/bills", "Use the work account", 1));

    // An expense is moved under a vendor by naming it, and the entry's page says whose it is.
    let google = f.store.vendors(f.company).await.unwrap().suggestions[0].entries;
    assert_eq!(google, 1);
    let entry = f.store.journal(f.company, None, 10).await.unwrap().into_iter().find(|e| e.memo.contains("GOOGLE")).unwrap().id;
    let page = f.store.set_entry_vendor(&f.maker, f.company, entry, id).await.unwrap();
    assert_eq!((page.payee.as_str(), page.vendor.unwrap().id), ("Cloudflare Inc.", id));
    assert_eq!(f.store.vendor_page(f.company, id).await.unwrap().vendor.spent_cents, 33510);

    assert!(is_forbidden(&f.store.remove_vendor(&f.maker, f.company, id).await.unwrap_err()));
    f.store.remove_vendor(&f.human, f.company, id).await.unwrap();
    assert!(f.store.vendors(f.company).await.unwrap().vendors.is_empty());
}

/// Books with one customer, a product and a tax rate, on either basis.
struct Billing {
    f: Fixture,
    customer: i64,
    tax: i64,
}

const TODAY: &str = "2026-03-31";

impl Billing {
    async fn new(basis: TaxBasis) -> Self {
        let mut f = fixture().await;
        if basis == TaxBasis::Accrual {
            f.company = f.store.create_company(&f.human, "Acme Two Inc", EntityType::CCorp, basis).await.unwrap().id;
            f.checking = f.account("1000").await;
            f.sales = f.account("4900").await;
            f.bank = f.store.create_bank_account(&f.human, f.company, "Second Checking", "Example Bank", f.checking).await.unwrap().id;
        }
        let customer = f.store.add_customer(&f.human, f.company, &CustomerDraft { name: "Globex LLC".into(), names: vec!["GLBX PAYMENTS".into()], ..Default::default() }).await.unwrap().id;
        let tax = f.store.save_tax_rate(&f.human, f.company, None, &TaxRateDraft { name: "State".into(), rate_ppm: 100_000, is_active: None }).await.unwrap().id;
        Billing { f, customer, tax }
    }

    fn line(&self, cents: i64, account_id: Option<i64>, taxed: bool) -> InvoiceLineDraft {
        InvoiceLineDraft { product_id: None, description: "Consulting".into(), quantity: 1000, unit_price_cents: Some(cents), account_id, tax_rate_id: taxed.then_some(self.tax), tax_auto: None, tax_category: None }
    }

    async fn draft(&self, date: &str, lines: Vec<InvoiceLineDraft>) -> i64 {
        let draft = InvoiceDraft { customer_id: self.customer, issue_date: day(date), due_date: None, reference: String::new(), note: String::new(), lines };
        self.f.store.save_invoice_draft(&self.f.human, self.f.company, None, &draft, day(TODAY)).await.unwrap().invoice.id
    }

    async fn issued(&self, date: &str, lines: Vec<InvoiceLineDraft>) -> InvoicePage {
        let id = self.draft(date, lines).await;
        self.f.store.issue_invoice(&self.f.human, self.f.company, id, day(TODAY)).await.unwrap()
    }

    async fn page(&self, id: i64) -> InvoicePage {
        self.f.store.invoice(self.f.company, id, day(TODAY)).await.unwrap()
    }

    /// The accounts that are not at zero, by name, with a debit positive.
    async fn balances(&self) -> Vec<(String, i64)> {
        self.f.store.trial_balance(self.f.company, None).await.unwrap().into_iter().filter(|r| r.balance_cents != 0).map(|r| (r.name, r.balance_cents)).collect()
    }

    async fn pay(&self, date: &str, cents: i64, invoices: &[(i64, i64)]) -> StoreResult<()> {
        let invoices = invoices.iter().map(|(invoice_id, amount_cents)| PaidInvoice { invoice_id: *invoice_id, amount_cents: *amount_cents }).collect();
        let draft = PaymentDraft { customer_id: Some(self.customer), bank_transaction_id: None, date: Some(day(date)), amount_cents: Some(cents), account_id: Some(self.f.checking), note: String::new(), invoices };
        self.f.store.record_invoice_payment(&self.f.human, self.f.company, &draft).await
    }

    async fn credit(&self, invoice: &InvoicePage, cents: &[(usize, i64)]) -> StoreResult<InvoicePage> {
        let lines = cents.iter().map(|(line, cents)| CreditLine { invoice_line_id: invoice.lines[*line].id, amount_cents: *cents }).collect();
        let draft = CreditNoteDraft { issue_date: day("2026-03-20"), reason: "Not delivered".into(), lines };
        self.f.store.issue_credit_note(&self.f.human, self.f.company, invoice.invoice.id, &draft, day(TODAY)).await
    }

    async fn deposit(&self, lines: &str) {
        let csv = format!("Date,Description,Amount,Reference\n{lines}");
        self.f.store.import_bank_csv(&self.f.maker, self.f.company, self.f.bank, "march.csv", &csv, &CsvOptions::default()).await.unwrap();
    }

    async fn customer(&self) -> Customer {
        self.f.store.customer(self.f.company, self.customer).await.unwrap()
    }
}

fn named(balances: &[(&str, i64)]) -> Vec<(String, i64)> {
    balances.iter().map(|(name, cents)| (name.to_string(), *cents)).collect()
}

#[tokio::test]
async fn trying_a_draft_works_it_out_and_keeps_nothing() {
    let b = Billing::new(TaxBasis::Cash).await;
    let draft = InvoiceDraft { customer_id: b.customer, issue_date: day("2026-03-01"), due_date: None, reference: String::new(), note: String::new(), lines: vec![b.line(100_000, None, true)] };
    let tried = b.f.store.try_invoice_draft(&b.f.human, b.f.company, &draft, day(TODAY)).await.unwrap();
    assert_eq!((tried.net_cents, tried.tax_cents, tried.invoice.total_cents, tried.lines[0].amount_cents), (100_000, 10_000, 110_000, 100_000));
    assert!(b.f.store.invoices(b.f.company, None, day(TODAY)).await.unwrap().is_empty());
}

#[tokio::test]
async fn accrual_books_count_an_invoice_when_it_is_issued_and_cash_books_when_it_is_paid() {
    let accrual = Billing::new(TaxBasis::Accrual).await;
    let invoice = accrual.issued("2026-03-01", vec![accrual.line(100_000, None, true)]).await;
    assert_eq!((invoice.invoice.number.as_deref(), invoice.invoice.total_cents), (Some("INV-1001"), 110_000));
    assert_eq!(accrual.balances().await, named(&[("Accounts Receivable", 110_000), ("Sales tax payable", -10_000), ("Sales - Invoices", -100_000)]));
    accrual.pay("2026-03-10", 110_000, &[(invoice.invoice.id, 110_000)]).await.unwrap();
    assert_eq!(accrual.balances().await, named(&[("Checking", 110_000), ("Sales tax payable", -10_000), ("Sales - Invoices", -100_000)]));

    let cash = Billing::new(TaxBasis::Cash).await;
    let invoice = cash.issued("2026-03-01", vec![cash.line(100_000, None, true)]).await;
    assert!(cash.balances().await.is_empty() && invoice.entry_id.is_none());
    assert_eq!(cash.f.store.owed(cash.f.company, day(TODAY)).await.unwrap().total_cents, 110_000);
    cash.pay("2026-03-10", 55_000, &[(invoice.invoice.id, 55_000)]).await.unwrap();
    assert_eq!(cash.balances().await, named(&[("Checking", 55_000), ("Sales tax payable", -5_000), ("Sales - Invoices", -50_000)]));
    assert_eq!(cash.page(invoice.invoice.id).await.invoice.state, InvoiceState::PartPaid);
    cash.pay("2026-03-12", 55_000, &[(invoice.invoice.id, 55_000)]).await.unwrap();
    assert_eq!(cash.balances().await, named(&[("Checking", 110_000), ("Sales tax payable", -10_000), ("Sales - Invoices", -100_000)]));
    assert_eq!(cash.page(invoice.invoice.id).await.invoice.state, InvoiceState::Paid);
}

#[tokio::test]
async fn invoice_numbers_follow_each_other_and_a_void_one_keeps_its_own() {
    let b = Billing::new(TaxBasis::Accrual).await;
    let first = b.issued("2026-03-01", vec![b.line(1_000, None, false)]).await;
    let void = b.f.store.void_invoice(&b.f.human, b.f.company, first.invoice.id, "Wrong customer", day(TODAY)).await.unwrap();
    assert_eq!((void.invoice.state, void.invoice.owed_cents, void.invoice.number.as_deref()), (InvoiceState::Void, 0, Some("INV-1001")));
    assert!(b.balances().await.is_empty());
    assert!(b.f.store.void_invoice(&b.f.human, b.f.company, first.invoice.id, "Again", day(TODAY)).await.is_err());
    let second = b.issued("2026-03-02", vec![b.line(1_000, None, false)]).await;
    assert_eq!(second.invoice.number.as_deref(), Some("INV-1002"));
    // The first number cannot be changed once it is taken.
    let mut settings = b.f.store.invoice_setup(b.f.company).await.unwrap().settings;
    settings.first_number = 5;
    assert!(b.f.store.set_invoice_settings(&b.f.human, b.f.company, &settings).await.is_err());
}

#[tokio::test]
async fn an_issued_invoice_cannot_be_edited_or_deleted() {
    let b = Billing::new(TaxBasis::Cash).await;
    let id = b.issued("2026-03-01", vec![b.line(1_000, None, false)]).await.invoice.id;
    let draft = InvoiceDraft { customer_id: b.customer, issue_date: day("2026-03-01"), due_date: None, reference: String::new(), note: String::new(), lines: vec![b.line(2_000, None, false)] };
    assert!(b.f.store.save_invoice_draft(&b.f.human, b.f.company, Some(id), &draft, day(TODAY)).await.is_err());
    assert!(b.f.store.delete_invoice_draft(&b.f.human, b.f.company, id).await.is_err());
    // Nor below the application.
    for sql in [
        "UPDATE invoices SET total_cents = 1, net_cents = 1",
        "UPDATE invoices SET note = 'x'",
        "DELETE FROM invoices",
        "UPDATE invoice_lines SET amount_cents = 1",
        "DELETE FROM invoice_lines",
        "INSERT INTO invoice_lines (invoice_id, line_no, description, quantity, unit_price_cents, amount_cents) SELECT id, 9, 'x', 1, 1, 1 FROM invoices",
    ] {
        assert!(sqlx::query(sql).execute(&b.f.store.pool).await.is_err(), "{sql}");
    }
    // The customer moves on; the invoice says what it said.
    let moved = CustomerDraft { name: "Initech".into(), ..Default::default() };
    b.f.store.update_customer(&b.f.human, b.f.company, b.customer, &moved).await.unwrap();
    assert_eq!(b.f.store.paper(b.f.company, PaperOf::Invoice(id)).await.unwrap().bill_to.name, "Globex LLC");
}

#[tokio::test]
async fn assistants_draft_invoices_and_only_the_owner_issues_them() {
    let b = Billing::new(TaxBasis::Cash).await;
    let draft = InvoiceDraft { customer_id: b.customer, issue_date: day("2026-03-01"), due_date: None, reference: String::new(), note: String::new(), lines: vec![b.line(1_000, None, false)] };
    let (s, c) = (&b.f.store, b.f.company);
    let page = s.save_invoice_draft(&b.f.maker, c, None, &draft, day(TODAY)).await.unwrap();
    assert_eq!((page.invoice.state, page.invoice.due_date.as_str()), (InvoiceState::Draft, "2026-03-31"));
    let id = page.invoice.id;
    assert!(is_forbidden(&s.save_invoice_draft(&b.f.reviewer, c, None, &draft, day(TODAY)).await.unwrap_err()));
    assert!(is_forbidden(&s.issue_invoice(&b.f.maker, c, id, day(TODAY)).await.unwrap_err()));
    assert!(is_forbidden(&s.delete_invoice_draft(&b.f.maker, c, id).await.unwrap_err()));
    // An assistant changes its own drafts and nobody else's.
    assert!(s.save_invoice_draft(&b.f.maker, c, Some(id), &draft, day(TODAY)).await.is_ok());
    let owners = b.draft("2026-03-01", vec![b.line(1_000, None, false)]).await;
    assert!(is_forbidden(&s.save_invoice_draft(&b.f.maker, c, Some(owners), &draft, day(TODAY)).await.unwrap_err()));
    s.issue_invoice(&b.f.human, c, id, day(TODAY)).await.unwrap();
    let pay = PaymentDraft { customer_id: None, bank_transaction_id: None, date: Some(day("2026-03-02")), amount_cents: Some(1_000), account_id: Some(b.f.checking), note: String::new(), invoices: vec![PaidInvoice { invoice_id: id, amount_cents: 1_000 }] };
    assert!(is_forbidden(&s.record_invoice_payment(&b.f.maker, c, &pay).await.unwrap_err()));
    assert!(is_forbidden(&s.void_invoice(&b.f.maker, c, id, "x", day(TODAY)).await.unwrap_err()));
}

#[tokio::test]
async fn a_deposit_that_names_the_customer_and_the_amount_pays_the_invoice() {
    for basis in [TaxBasis::Cash, TaxBasis::Accrual] {
        let b = Billing::new(basis).await;
        let invoice = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await.invoice.id;
        b.deposit("03/05/2026,ACH CREDIT GLOBEX,500.00,R1\n").await;
        let page = b.page(invoice).await;
        assert_eq!((page.invoice.state, page.payments.len(), page.payments[0].from_bank), (InvoiceState::Paid, 1, true));
        assert_eq!(b.balances().await, named(&[("Checking", 50_000), ("Sales - Invoices", -50_000)]));
        assert_eq!(b.f.store.bank_transactions(b.f.company, None, 10).await.unwrap()[0].status, "posted");
        assert!(b.f.store.verify_chain(b.f.company).await.unwrap().ok);
    }
}

#[tokio::test]
async fn a_deposit_waiting_at_the_bank_pays_the_invoice_once_that_is_issued() {
    let b = Billing::new(TaxBasis::Cash).await;
    b.deposit("03/05/2026,ACH CREDIT INV1001 THANK YOU,500.00,R1\n").await;
    let page = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await;
    assert_eq!(page.invoice.state, InvoiceState::Paid);
}

#[tokio::test]
async fn a_deposit_that_leaves_doubt_waits_for_someone_and_no_rule_books_it() {
    let b = Billing::new(TaxBasis::Cash).await;
    let rule = RuleDraft { pattern: "GLOBEX".into(), account_id: b.f.sales, memo: String::new() };
    let p = b.f.store.propose_rule(&b.f.maker, b.f.company, &rule, "They always buy this").await.unwrap().proposal.id;
    b.f.store.approve_proposal(&b.f.reviewer, p, "").await.unwrap();
    let two = [b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await.invoice.id, b.issued("2026-03-02", vec![b.line(50_000, None, false)]).await.invoice.id];
    // Two invoices fit the first, none the second. The third has only the amount in common. The fourth came before any invoice.
    b.deposit("03/05/2026,ACH CREDIT GLOBEX,500.00,R1\n03/06/2026,ACH CREDIT GLOBEX,123.00,R2\n03/07/2026,ACH CREDIT SOMEONE,500.00,R3\n02/01/2026,ACH CREDIT GLOBEX,500.00,R4\n").await;
    for id in two {
        assert_eq!(b.page(id).await.invoice.state, InvoiceState::Unpaid);
    }
    let lines = b.f.store.bank_transactions(b.f.company, None, 10).await.unwrap();
    let status: Vec<(&str, &str)> = lines.iter().map(|l| (l.posted_date.as_str(), l.status.as_str())).collect();
    assert_eq!(status, [("2026-03-07", "uncategorized"), ("2026-03-06", "uncategorized"), ("2026-03-05", "uncategorized"), ("2026-02-01", "posted")]);
    // Both are offered, the ones that fit first.
    let offered = b.f.store.invoices_for_deposit(b.f.company, lines[2].id, day(TODAY)).await.unwrap();
    assert_eq!(offered.iter().map(|o| o.why).collect::<Vec<_>>(), ["name", "name"]);
    assert_eq!(b.page(two[0]).await.deposits.iter().map(|d| d.why).collect::<Vec<_>>(), ["name", "name", "amount"]);
}

#[tokio::test]
async fn a_proposed_invoice_payment_is_posted_by_a_reviewer_exactly_as_it_was_proposed() {
    let b = Billing::new(TaxBasis::Cash).await;
    let invoice = b.issued("2026-03-01", vec![b.line(100_000, None, true)]).await.invoice.id;
    b.deposit("03/05/2026,WIRE IN,300.00,R1\n").await;
    let line = txn_id(&b.f, "WIRE IN").await;
    let part = [PaidInvoice { invoice_id: invoice, amount_cents: 30_000 }];
    let (s, c) = (&b.f.store, b.f.company);
    let first = s.propose_invoice_payment(&b.f.maker, c, line, None, &part, "The owner said this wire is from Globex").await.unwrap().proposal.id;
    assert!(is_forbidden(&s.approve_proposal(&b.f.maker, first, "").await.unwrap_err()));
    s.approve_proposal(&b.f.reviewer, first, "").await.unwrap();
    let page = b.page(invoice).await;
    assert_eq!((page.invoice.paid_cents, page.payments[0].from_bank), (30_000, true));

    // The owner records another payment in the meantime, so what was proposed is more than is still owed.
    b.deposit("03/06/2026,SECOND WIRE,300.00,R3\n").await;
    let line = txn_id(&b.f, "SECOND WIRE").await;
    let second = s.propose_invoice_payment(&b.f.maker, c, line, None, &part, "The owner said this wire is from Globex").await.unwrap().proposal.id;
    b.pay("2026-03-06", 60_000, &[(invoice, 60_000)]).await.unwrap();
    assert!(matches!(s.approve_proposal(&b.f.reviewer, second, "").await, Err(StoreError::Conflict(_))));
    assert_eq!(b.page(invoice).await.invoice.paid_cents, 90_000);

    // An entry that says it pays an invoice but books something else is refused.
    b.deposit("03/08/2026,WIRE IN AGAIN,100.00,R2\n").await;
    let line = txn_id(&b.f, "WIRE IN AGAIN").await;
    let payload = serde_json::json!({
        "entry_date": "2026-03-08", "memo": "x",
        "lines": [{ "account_id": b.f.checking, "amount_cents": 10_000 }, { "account_id": b.f.sales, "amount_cents": -10_000 }],
        "customer_payment": { "customer_id": b.customer, "invoices": [{ "invoice_id": invoice, "amount_cents": 10_000 }] },
    });
    assert!(s.propose(&b.f.maker, c, ProposalKind::JournalEntry, payload, "x", Some(line)).await.is_err());
}

#[tokio::test]
async fn more_than_is_owed_becomes_the_customers_credit_and_can_be_used_or_paid_back() {
    let b = Billing::new(TaxBasis::Cash).await;
    let first = b.issued("2026-03-01", vec![b.line(10_000, None, false)]).await.invoice.id;
    assert!(b.pay("2026-03-05", 12_000, &[(first, 12_000)]).await.is_err());
    b.pay("2026-03-05", 15_000, &[(first, 10_000)]).await.unwrap();
    assert_eq!(b.customer().await.credit_cents, 5_000);
    assert_eq!(b.balances().await, named(&[("Checking", 15_000), ("Customer credits", -5_000), ("Sales - Invoices", -10_000)]));

    let second = b.issued("2026-03-06", vec![b.line(3_000, None, false)]).await.invoice.id;
    let using = |cents| CreditUse { date: day("2026-03-07"), invoices: vec![PaidInvoice { invoice_id: second, amount_cents: cents }] };
    b.f.store.use_customer_credit(&b.f.human, b.f.company, b.customer, &using(3_000)).await.unwrap();
    assert_eq!((b.page(second).await.invoice.state, b.customer().await.credit_cents), (InvoiceState::Paid, 2_000));
    let refund = |cents| RefundDraft { date: day("2026-03-08"), amount_cents: cents, account_id: b.f.checking, note: String::new() };
    assert!(b.f.store.refund_customer(&b.f.human, b.f.company, b.customer, &refund(2_001)).await.is_err());
    b.f.store.refund_customer(&b.f.human, b.f.company, b.customer, &refund(2_000)).await.unwrap();
    assert_eq!(b.balances().await, named(&[("Checking", 13_000), ("Sales - Invoices", -13_000)]));

    // The credit is spent, so the payment it came from cannot simply go.
    let payment = b.page(first).await.payments[0].id;
    let off = PaymentChange { reason: "Entered by mistake".into(), ..Default::default() };
    assert!(b.f.store.change_invoice_payment(&b.f.human, b.f.company, payment, &off).await.is_err());
}

#[tokio::test]
async fn a_credit_note_lowers_what_is_owed_and_gives_back_what_was_paid() {
    for basis in [TaxBasis::Cash, TaxBasis::Accrual] {
        let b = Billing::new(basis).await;
        let invoice = b.issued("2026-03-01", vec![b.line(10_000, Some(b.f.account("4900").await), true), b.line(20_000, None, true)]).await;
        let id = invoice.invoice.id;
        // Unpaid: only what is owed goes down.
        let page = b.credit(&invoice, &[(0, 4_000)]).await.unwrap();
        assert_eq!((page.invoice.owed_cents, page.credit_notes[0].number.as_str(), page.credit_notes[0].total_cents), (28_600, "CN-1", 4_400));
        b.pay("2026-03-10", 28_600, &[(id, 28_600)]).await.unwrap();
        // Paid: what was paid for the rest of the first line is the customer's again.
        let page = b.credit(&invoice, &[(0, 6_000)]).await.unwrap();
        assert_eq!((page.invoice.owed_cents, page.invoice.paid_cents, page.credit_notes[1].excess_cents, page.customer_credit_cents), (0, 22_000, 6_600, 6_600));
        assert_eq!(b.balances().await, named(&[("Checking", 28_600), ("Customer credits", -6_600), ("Sales tax payable", -2_000), ("Sales - Invoices", -20_000)]), "{basis:?}");
        assert!(b.credit(&invoice, &[(0, 1)]).await.is_err());

        // Undone in turn, newest first, everything is as it was.
        let (first, second) = (page.credit_notes[0].id, page.credit_notes[1].id);
        assert!(b.f.store.void_credit_note(&b.f.human, b.f.company, first, "Mistake", day(TODAY)).await.is_err());
        b.f.store.void_credit_note(&b.f.human, b.f.company, second, "Mistake", day(TODAY)).await.unwrap();
        let page = b.f.store.void_credit_note(&b.f.human, b.f.company, first, "Mistake", day(TODAY)).await.unwrap();
        assert_eq!((page.invoice.owed_cents, page.customer_credit_cents), (4_400, 0));
        b.pay("2026-03-11", 4_400, &[(id, 4_400)]).await.unwrap();
        assert_eq!(b.balances().await, named(&[("Checking", 33_000), ("Sales tax payable", -3_000), ("Sales - Invoices", -20_000), ("Other Income", -10_000)]), "{basis:?}");
        let owed = b.f.store.owed(b.f.company, day(TODAY)).await.unwrap();
        assert!(owed.total_cents == 0 && owed.receivable.iter().all(|r| r.difference_cents == 0));
    }
}

#[tokio::test]
async fn a_payment_is_not_taken_off_while_a_credit_note_rests_on_it() {
    for basis in [TaxBasis::Cash, TaxBasis::Accrual] {
        let b = Billing::new(basis).await;
        let invoice = b.issued("2026-03-01", vec![b.line(10_000, None, false)]).await;
        b.pay("2026-03-10", 10_000, &[(invoice.invoice.id, 10_000)]).await.unwrap();
        let page = b.credit(&invoice, &[(0, 3_000)]).await.unwrap();
        let off = PaymentChange { reason: "Entered by mistake".into(), ..Default::default() };
        let taking_off = || b.f.store.change_invoice_payment(&b.f.human, b.f.company, page.payments[0].id, &off);
        assert!(taking_off().await.is_err(), "{basis:?}");
        b.f.store.void_credit_note(&b.f.human, b.f.company, page.credit_notes[0].id, "Mistake", day(TODAY)).await.unwrap();
        taking_off().await.unwrap();
        assert_eq!(b.page(invoice.invoice.id).await.invoice.owed_cents, 10_000);
    }
}

#[tokio::test]
async fn a_payment_from_the_bank_is_moved_and_never_disappears() {
    let b = Billing::new(TaxBasis::Cash).await;
    let first = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await.invoice.id;
    b.deposit("03/05/2026,ACH CREDIT GLOBEX,500.00,R1\n").await;
    let second = b.issued("2026-03-02", vec![b.line(70_000, None, false)]).await.invoice.id;
    let (s, c) = (&b.f.store, b.f.company);
    let payment = b.page(first).await.payments[0].id;
    let change = |invoices: Option<Vec<PaidInvoice>>, account_id| PaymentChange { invoices, account_id, reason: "It was for the other one".into() };
    assert!(s.change_invoice_payment(&b.f.human, c, payment, &change(None, None)).await.is_err());
    s.change_invoice_payment(&b.f.human, c, payment, &change(Some(vec![PaidInvoice { invoice_id: second, amount_cents: 50_000 }]), None)).await.unwrap();
    assert_eq!((b.page(first).await.invoice.owed_cents, b.page(second).await.invoice.owed_cents), (50_000, 20_000));
    assert_eq!(b.balances().await, named(&[("Checking", 50_000), ("Sales - Invoices", -50_000)]));

    let payment = b.page(second).await.payments[0].id;
    s.change_invoice_payment(&b.f.human, c, payment, &change(None, Some(b.f.sales))).await.unwrap();
    assert_eq!((b.page(second).await.invoice.owed_cents, b.page(second).await.payments.len()), (70_000, 0));
    assert_eq!(b.balances().await, named(&[("Checking", 50_000), ("Sales - Stripe", -50_000)]));
    let line = &s.bank_transactions(c, None, 10).await.unwrap()[0];
    assert_eq!((line.status.as_str(), line.category.as_deref()), ("posted", Some("4000 Sales - Stripe")));
}

#[tokio::test]
async fn an_entry_an_invoice_rests_on_is_undone_only_from_the_invoice() {
    let b = Billing::new(TaxBasis::Accrual).await;
    let invoice = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await;
    b.pay("2026-03-05", 50_000, &[(invoice.invoice.id, 50_000)]).await.unwrap();
    let (s, c) = (&b.f.store, b.f.company);
    for entry in [invoice.entry_id.unwrap(), b.page(invoice.invoice.id).await.payments[0].entry_id] {
        assert!(matches!(s.propose_reversal(&b.f.maker, entry, None, "x").await, Err(StoreError::Conflict(_))));
        let page = s.entry_page(c, entry).await.unwrap();
        assert!(page.correction_blocked.is_some() && page.payee == "Globex LLC");
        let draft = EntryDraft {
            entry_date: day("2026-03-02"),
            memo: page.entry.memo.clone(),
            lines: page.entry.lines.iter().map(|l| LineDraft { account_id: l.account_id, amount_cents: l.amount_cents, memo: String::new() }).collect(),
        };
        assert!(s.correct_entry(&b.f.human, c, entry, &draft, "x").await.is_err());
    }
}

#[tokio::test]
async fn a_payment_recorded_by_hand_is_linked_to_the_bank_and_freed_when_taken_off() {
    let b = Billing::new(TaxBasis::Cash).await;
    let id = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await.invoice.id;
    b.pay("2026-03-05", 50_000, &[(id, 50_000)]).await.unwrap();
    b.deposit("03/06/2026,MOBILE CHECK DEPOSIT,500.00,R1\n").await;
    let status = || async { b.f.store.bank_transactions(b.f.company, None, 10).await.unwrap()[0].status.clone() };
    assert_eq!(status().await, "matched");
    let payment = b.page(id).await.payments[0].id;
    b.f.store.change_invoice_payment(&b.f.human, b.f.company, payment, &PaymentChange { reason: "Another customer's check".into(), ..Default::default() }).await.unwrap();
    assert_eq!((status().await.as_str(), b.page(id).await.invoice.owed_cents), ("uncategorized", 50_000));
}

#[tokio::test]
async fn what_the_receivable_account_holds_beyond_the_invoices_is_reported_and_left_alone() {
    let b = Billing::new(TaxBasis::Accrual).await;
    b.issued("2026-01-01", vec![b.line(50_000, None, false)]).await;
    let old = EntryDraft {
        entry_date: day("2026-01-01"),
        memo: "Brought over".into(),
        lines: vec![LineDraft { account_id: b.f.account("1100").await, amount_cents: 700, memo: String::new() }, LineDraft { account_id: b.f.sales, amount_cents: -700, memo: String::new() }],
    };
    let p = b.f.store.propose_journal_entry(&b.f.maker, b.f.company, &old, "From the old books", None).await.unwrap().proposal.id;
    b.f.store.approve_proposal(&b.f.reviewer, p, "").await.unwrap();
    let owed = b.f.store.owed(b.f.company, day(TODAY)).await.unwrap();
    assert_eq!((owed.total_cents, owed.overdue_cents, owed.aging.days_31_60_cents), (50_000, 50_000, 50_000));
    assert_eq!((owed.receivable[0].ledger_cents, owed.receivable[0].difference_cents), (50_700, 700));
}

#[tokio::test]
async fn the_database_refuses_payments_and_credits_beyond_the_invoice() {
    let b = Billing::new(TaxBasis::Cash).await;
    let id = b.issued("2026-03-01", vec![b.line(10_000, None, false)]).await.invoice.id;
    b.pay("2026-03-05", 6_000, &[(id, 6_000)]).await.unwrap();
    b.pay("2026-03-05", 1_000, &[]).await.unwrap();
    let pool = &b.f.store.pool;
    for sql in [
        "INSERT INTO payment_applications (payment_id, invoice_id, amount_cents, parts) SELECT MAX(p.id), i.id, 4001, '[]' FROM customer_payments p, invoices i",
        "INSERT INTO payment_applications (payment_id, invoice_id, amount_cents, parts) SELECT MAX(p.id), i.id, 1001, '[]' FROM customer_payments p, invoices i",
        "DELETE FROM payment_applications",
        "UPDATE customer_payments SET amount_cents = 1",
        "INSERT INTO customer_payments (company_id, customer_id, kind, amount_cents, entry_id, recorded_by, recorded_at) SELECT company_id, customer_id, 'refund', 1001, -1, recorded_by, 'x' FROM customer_payments LIMIT 1",
        "UPDATE invoices SET voided_at = 'x', void_reason = 'x'",
    ] {
        assert!(sqlx::query(sql).execute(pool).await.is_err(), "{sql}");
    }
}

#[tokio::test]
async fn a_cash_invoice_in_a_locked_period_can_be_issued_and_an_accrual_one_cannot() {
    for (basis, issues) in [(TaxBasis::Cash, true), (TaxBasis::Accrual, false)] {
        let b = Billing::new(basis).await;
        let id = b.draft("2026-01-15", vec![b.line(10_000, None, false)]).await;
        b.f.store.lock_period(&b.f.human, b.f.company, day("2026-01-31")).await.unwrap();
        assert_eq!(b.f.store.issue_invoice(&b.f.human, b.f.company, id, day(TODAY)).await.is_ok(), issues, "{basis:?}");
    }
}

#[tokio::test]
async fn the_invoice_list_is_read_in_parts_with_the_months_of_all_that_fit() {
    let b = Billing::new(TaxBasis::Cash).await;
    let paid = b.issued("2026-01-05", vec![b.line(5_000, None, false)]).await.invoice;
    b.pay("2026-01-20", 5_000, &[(paid.id, 5_000)]).await.unwrap();
    for date in ["2026-02-10", "2026-02-20"] {
        b.issued(date, vec![b.line(120_000, None, false)]).await;
    }
    b.draft("2026-03-01", vec![b.line(7_000, None, false)]).await;
    let list = async |view: &str, filter: RegisterFilter, limit: i64| b.f.store.invoice_list(b.f.company, view, &filter, limit, day(TODAY)).await;
    let month = |month: &str, lines| crate::MonthCount { month: month.into(), lines };

    let part = list("all", RegisterFilter { skip: 1, ..Default::default() }, 2).await.unwrap();
    assert_eq!((part.all_invoices, part.shown_invoices), (4, 4));
    assert_eq!(part.months, [month("2026-03", 1), month("2026-02", 2), month("2026-01", 1)]);
    assert_eq!(part.invoices.iter().map(|i| i.issue_date.as_str()).collect::<Vec<_>>(), ["2026-02-20", "2026-02-10"]);

    for (view, dates) in [("draft", vec!["2026-03-01"]), ("open", vec!["2026-02-20", "2026-02-10"]), ("paid", vec!["2026-01-05"])] {
        let found = list(view, RegisterFilter::default(), 50).await.unwrap();
        assert_eq!(found.invoices.iter().map(|i| i.issue_date.as_str()).collect::<Vec<_>>(), dates, "{view}");
        assert_eq!((found.all_invoices, found.shown_invoices), (4, dates.len() as i64));
    }
    let late = list("late", RegisterFilter::default(), 50).await.unwrap();
    assert!(late.invoices.iter().all(|i| i.days_late > 0));
    let found = list("all", RegisterFilter { text: Some("globex 1,200".into()), to: Some(day("2026-02-15")), ..Default::default() }, 50).await.unwrap();
    assert_eq!((found.shown_invoices, found.months), (1, vec![month("2026-02", 1)]));
    assert!(list("void", RegisterFilter::default(), 50).await.is_err());
}

#[tokio::test]
async fn a_line_without_a_price_takes_everything_from_its_product() {
    let b = Billing::new(TaxBasis::Cash).await;
    let product = ProductDraft { name: "Support".into(), description: "Support, per hour".into(), unit_price_cents: 9_000, account_id: Some(b.f.sales), tax_rate_id: Some(b.tax), tax_category: None, is_active: None };
    let product = b.f.store.save_product(&b.f.human, b.f.company, None, &product).await.unwrap().id;
    let line = InvoiceLineDraft { product_id: Some(product), description: String::new(), quantity: 2_500, unit_price_cents: None, account_id: None, tax_rate_id: None, tax_auto: None, tax_category: None };
    let page = b.page(b.draft("2026-03-01", vec![line.clone()]).await).await;
    assert_eq!((page.lines[0].description.as_str(), page.net_cents, page.tax_cents, page.lines[0].account_id), ("Support, per hour", 22_500, 2_250, Some(b.f.sales)));
    // A customer that pays no tax is not charged any.
    let exempt = CustomerDraft { name: "Globex LLC".into(), tax_exempt: true, terms_days: Some(10), ..Default::default() };
    b.f.store.update_customer(&b.f.human, b.f.company, b.customer, &exempt).await.unwrap();
    let page = b.page(b.draft("2026-03-01", vec![line]).await).await;
    assert_eq!((page.tax_cents, page.invoice.due_date.as_str()), (0, "2026-03-11"));
    // The percentage of a rate in use does not change.
    assert!(b.f.store.save_tax_rate(&b.f.human, b.f.company, Some(b.tax), &TaxRateDraft { name: "State".into(), rate_ppm: 1, is_active: None }).await.is_err());
}

#[tokio::test]
async fn the_pdf_of_an_invoice_is_kept_once_and_is_not_taken_in_as_a_document() {
    let b = Billing::new(TaxBasis::Cash).await;
    let id = b.draft("2026-03-01", vec![b.line(10_000, None, false)]).await;
    let (s, c, of) = (&b.f.store, b.f.company, PaperOf::Invoice(id));
    assert!(s.keep_invoice_file(&b.f.human, c, of, None, b"%PDF-1").await.is_err());
    s.issue_invoice(&b.f.human, c, id, day(TODAY)).await.unwrap();
    s.keep_invoice_file(&b.f.human, c, of, None, b"%PDF-1.7 the first").await.unwrap();
    s.keep_invoice_file(&b.f.human, c, of, None, b"%PDF-1.7 another").await.unwrap();
    assert_eq!(s.invoice_file(c, of).await.unwrap().unwrap(), b"%PDF-1.7 the first");
    let sent = NewDocument { filename: "INV-1001.pdf".into(), bytes: b"%PDF-1.7 the first".to_vec(), source: "owner".into(), source_detail: String::new(), description: Default::default() };
    let outcome = s.intake_document(&b.f.human, c, sent, Default::default()).await.unwrap();
    assert!(outcome.result == "rejected" && outcome.reason.contains("INV-1001"), "{}", outcome.reason);
}

#[tokio::test]
async fn two_customers_cannot_share_a_name() {
    let b = Billing::new(TaxBasis::Cash).await;
    for names in [("Globex llc", vec![]), ("glbx payments", vec![]), ("Initech", vec!["GLOBEX LLC".to_string()])] {
        let draft = CustomerDraft { name: names.0.into(), names: names.1, ..Default::default() };
        assert!(matches!(b.f.store.add_customer(&b.f.maker, b.f.company, &draft).await, Err(StoreError::Conflict(_))), "{}", names.0);
    }
}

/// Books with Stripe set up and an issued invoice of $500 that has a payment link there.
async fn linked(basis: TaxBasis) -> (Billing, i64, InvoicePage) {
    let b = Billing::new(basis).await;
    let offers = b.f.store.platforms(b.f.company).await.unwrap().offers;
    let offer = offers.iter().find(|o| o.feed == skutrix_books_core::Feed::Stripe).unwrap();
    let stripe = b.f.store.add_platform(&b.f.human, b.f.company, skutrix_books_core::Feed::Stripe, &suggested(offer)).await.unwrap().bank_account_id;
    let invoice = b.issued("2026-03-01", vec![b.line(50_000, None, false)]).await;
    b.link(stripe, invoice.invoice.id, 50_000).await.unwrap();
    (b, stripe, invoice)
}

impl Billing {
    async fn link(&self, account: i64, invoice: i64, cents: i64) -> crate::StoreResult<()> {
        let made = crate::MadePayLink { external_id: format!("link_{invoice}"), url: format!("https://pay.example.com/{invoice}") };
        self.f.store.save_pay_link(&self.f.human, self.f.company, invoice, account, &made, cents).await
    }

    async fn stripe_csv(&self, account: i64, rows: &str) -> crate::ImportSummary {
        let csv = format!("id,Type,Amount,Fee,Net,Currency,Created (UTC),Description\n{rows}");
        self.f.store.import_bank_csv(&self.f.maker, self.f.company, account, "stripe.csv", &csv, &CsvOptions::default()).await.unwrap()
    }
}

#[tokio::test]
async fn a_payment_through_a_link_pays_the_invoice_and_is_not_counted_as_a_sale_too() {
    for basis in [TaxBasis::Accrual, TaxBasis::Cash] {
        let (b, stripe, invoice) = linked(basis).await;
        let number = invoice.invoice.number.clone().unwrap();
        b.stripe_csv(stripe, &format!("txn_1,charge,500.00,14.80,485.20,usd,2026-03-05 18:02,Invoice {number} from Acme Inc\ntxn_2,charge,20.00,1.00,19.00,usd,2026-03-05 18:02,Subscription\n")).await;
        let page = b.page(invoice.invoice.id).await;
        assert_eq!((page.invoice.paid_cents, page.invoice.owed_cents, page.payments[0].from_bank), (50_000, 0, true));
        assert!(page.pay_link.is_none(), "nothing is owed any more");
        let status = b.f.store.platforms(b.f.company).await.unwrap().platforms.remove(0);
        assert_eq!((status.clearing_cents, status.open_lines), (48_520 + 1_900, 0));
        // $500 for the invoice, $20 for the subscription, less the fees. Not $500 more.
        assert_eq!(b.f.store.position(b.f.company).await.unwrap().net_income_cents, 52_000 - 1_580);
        let outdated = b.f.store.open_pay_links(b.f.company, true).await.unwrap();
        assert_eq!(outdated.len(), 1, "the paid link is to be closed");
        b.f.store.pay_link_closed(outdated[0].id).await.unwrap();
        assert!(b.f.store.open_pay_links(b.f.company, false).await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_line_for_a_linked_invoice_that_does_not_fit_waits_and_others_are_ordinary_sales() {
    let (b, stripe, invoice) = linked(TaxBasis::Accrual).await;
    let number = invoice.invoice.number.clone().unwrap();
    let other = b.issued("2026-03-01", vec![b.line(7_000, None, false)]).await;
    let unlinked = other.invoice.number.clone().unwrap();
    // Another amount; money paid back; the number of an invoice without a link; the customer's name with the same amount.
    let rows = format!(
        "txn_1,charge,400.00,0.00,400.00,usd,2026-03-05 18:02,Invoice {number} from Acme Inc\ntxn_2,refund,-500.00,0.00,-500.00,usd,2026-03-06 18:02,REFUND FOR CHARGE (Invoice {number} from Acme Inc)\n\
         txn_3,charge,70.00,0.00,70.00,usd,2026-03-07 18:02,Invoice {unlinked} from Acme Inc\ntxn_4,charge,500.00,0.00,500.00,usd,2026-03-08 18:02,Globex LLC\n"
    );
    let summary = b.stripe_csv(stripe, &rows).await;
    assert_eq!((summary.auto_posted, summary.uncategorized), (2, 2));
    let page = b.page(invoice.invoice.id).await;
    assert_eq!((page.invoice.paid_cents, page.deposits.len(), page.deposits[0].why, page.deposits[0].amount_cents), (0, 1, "number", 40_000));
    assert_eq!(b.page(other.invoice.id).await.invoice.paid_cents, 0);
}

#[tokio::test]
async fn a_link_made_after_the_pdf_gets_a_pdf_of_its_own_and_the_first_one_stays() {
    let (b, stripe, _) = linked(TaxBasis::Accrual).await;
    let (s, c, human) = (&b.f.store, b.f.company, &b.f.human);
    let id = b.issued("2026-03-01", vec![b.line(7_000, None, false)]).await.invoice.id;
    let (of, url) = (PaperOf::Invoice(id), format!("https://pay.example.com/{id}"));
    s.keep_invoice_file(human, c, of, None, b"%PDF-1.7 without").await.unwrap();
    b.link(stripe, id, 7_000).await.unwrap();
    assert_eq!(s.invoice_file(c, of).await.unwrap(), None, "the kept PDF lacks the link");
    // One that was drawn before the link is not kept as the one with it.
    s.keep_invoice_file(human, c, of, None, b"%PDF-1.7 outdated").await.unwrap();
    assert_eq!(s.invoice_file(c, of).await.unwrap(), None);
    s.keep_invoice_file(human, c, of, Some(&url), b"%PDF-1.7 with").await.unwrap();
    s.keep_invoice_file(human, c, of, Some(&url), b"%PDF-1.7 with, again").await.unwrap();
    assert_eq!(s.invoice_file(c, of).await.unwrap().unwrap(), b"%PDF-1.7 with");
    for bytes in [b"%PDF-1.7 without".to_vec(), b"%PDF-1.7 with".to_vec()] {
        let sent = NewDocument { filename: "INV.pdf".into(), bytes, source: "owner".into(), source_detail: String::new(), description: Default::default() };
        assert_eq!(s.intake_document(human, c, sent, Default::default()).await.unwrap().result, "rejected", "both are the company's own invoice");
    }
    // A paid invoice's link is closed, and its PDF stays the same file.
    let link = s.open_pay_links(c, false).await.unwrap().into_iter().find(|l| l.external_id == format!("link_{id}")).unwrap();
    s.pay_link_closed(link.id).await.unwrap();
    assert_eq!(s.invoice_file(c, of).await.unwrap().unwrap(), b"%PDF-1.7 with");
    for change in ["UPDATE pay_link_files SET bytes = x'00'", "DELETE FROM pay_link_files"] {
        assert!(sqlx::query(change).execute(&s.pool).await.is_err(), "{change}");
    }
}

#[tokio::test]
async fn an_invoice_has_one_open_link_for_what_is_owed() {
    let (b, stripe, invoice) = linked(TaxBasis::Accrual).await;
    let id = invoice.invoice.id;
    assert_eq!(b.page(id).await.pay_link.unwrap().url, format!("https://pay.example.com/{id}"));
    assert_eq!(b.f.store.paper(b.f.company, PaperOf::Invoice(id)).await.unwrap().pay_online, Some(crate::PayOnline { service: "Stripe".into(), url: format!("https://pay.example.com/{id}") }));
    assert!(b.link(stripe, id, 50_000).await.is_err(), "a second link");
    assert!(b.f.store.pay_order(&b.f.human, b.f.company, id).await.is_err());
    let draft = b.draft("2026-03-01", vec![b.line(1_000, None, false)]).await;
    assert!(b.link(stripe, draft, 1_000).await.is_err(), "a draft");
    let other = b.issued("2026-03-01", vec![b.line(7_000, None, false)]).await.invoice.id;
    assert!(b.link(stripe, other, 6_999).await.is_err(), "another amount than is owed");
    let order = b.f.store.pay_order(&b.f.human, b.f.company, other).await.unwrap();
    assert_eq!((order.amount_cents, order.description.contains("Acme")), (7_000, true));
    let insecure = crate::MadePayLink { external_id: "link_x".into(), url: "http://pay.example.com/x".into() };
    assert!(b.f.store.save_pay_link(&b.f.human, b.f.company, other, stripe, &insecure, 7_000).await.is_err());

    // Turning links on and making them is the owner's, and a bank account takes no payments.
    assert!(is_forbidden(&b.f.store.save_pay_connection(&b.f.maker, b.f.company, stripe, "key").await.unwrap_err()));
    assert!(is_forbidden(&b.f.store.pay_order(&b.f.maker, b.f.company, other).await.unwrap_err()));
    assert!(b.f.store.save_pay_connection(&b.f.human, b.f.company, b.f.bank, "key").await.is_err());

    assert!(b.f.store.open_pay_links(b.f.company, true).await.unwrap().is_empty());
    b.f.store.void_invoice(&b.f.human, b.f.company, id, "Sent twice", day(TODAY)).await.unwrap();
    assert_eq!(b.f.store.open_pay_links(b.f.company, true).await.unwrap().len(), 1);
    assert!(sqlx::query("DELETE FROM pay_links").execute(&b.f.store.pool).await.is_err());
    assert!(sqlx::query("UPDATE pay_links SET amount_cents = 1").execute(&b.f.store.pool).await.is_err());
}

#[tokio::test]
async fn only_the_owner_chooses_a_sales_tax_source_and_says_what_is_taxed() {
    let f = fixture().await;
    let (s, c) = (&f.store, f.company);
    assert!(is_forbidden(&s.set_sales_tax_source(&f.maker, c, "CA", Some("example")).await.unwrap_err()));
    for state in ["ZZ", "ca", ""] {
        assert!(s.set_sales_tax_source(&f.human, c, state, Some("example")).await.is_err(), "{state:?}");
    }
    s.set_sales_tax_source(&f.human, c, "CA", Some("example")).await.unwrap();
    s.set_sales_tax_source(&f.human, c, "CA", Some("other")).await.unwrap();
    assert_eq!(s.sales_tax_sources(c).await.unwrap(), [crate::SalesTaxSource { state: "CA".into(), provider: "other".into() }]);
    s.set_sales_tax_source(&f.human, c, "CA", None).await.unwrap();
    assert!(s.sales_tax_sources(c).await.unwrap().is_empty());

    use TaxCategory::{Services, Untaxed};
    assert!(is_forbidden(&s.set_sales_tax_rule(&f.maker, c, "CA", Services, Some(false)).await.unwrap_err()));
    assert!(s.set_sales_tax_rule(&f.human, c, "ZZ", Services, Some(false)).await.is_err());
    assert!(s.set_sales_tax_rule(&f.human, c, "CA", Untaxed, Some(true)).await.is_err());
    s.set_sales_tax_rule(&f.human, c, "CA", Services, Some(true)).await.unwrap();
    s.set_sales_tax_rule(&f.human, c, "CA", Services, Some(false)).await.unwrap();
    assert_eq!(s.sales_tax_rules(c).await.unwrap(), [crate::SalesTaxRule { state: "CA".into(), category: "services".into(), taxed: false }]);
    s.set_sales_tax_rule(&f.human, c, "CA", Services, None).await.unwrap();
    assert!(s.sales_tax_rules(c).await.unwrap().is_empty());
}

/// A draft line whose tax is left to the app.
fn left_to_the_app(category: Option<TaxCategory>) -> InvoiceLineDraft {
    InvoiceLineDraft { product_id: None, description: "Something".into(), quantity: 1000, unit_price_cents: Some(100_000), account_id: None, tax_rate_id: None, tax_auto: Some(true), tax_category: category }
}

#[tokio::test]
async fn a_line_left_to_the_app_is_taxed_once_everything_is_known_and_the_invoice_waits_until_then() {
    let b = Billing::new(TaxBasis::Cash).await;
    let (s, c, human) = (&b.f.store, b.f.company, &b.f.human);
    s.set_sales_tax_source(human, c, "CA", Some("example")).await.unwrap();
    let moved = |address: &str| CustomerDraft { name: "Globex LLC".into(), address: address.into(), ..Default::default() };
    s.update_customer(human, c, b.customer, &moved("7 Example St\nSpringfield, CA 90001")).await.unwrap();
    // A rate the owner chose, and no tax by choice, stay as they are.
    let chosen = b.line(100_000, None, true);
    let none = InvoiceLineDraft { tax_auto: Some(false), ..b.line(100_000, None, false) };
    let draft = InvoiceDraft {
        customer_id: b.customer,
        issue_date: day("2026-03-01"),
        due_date: None,
        reference: String::new(),
        note: String::new(),
        lines: vec![left_to_the_app(Some(TaxCategory::Goods)), left_to_the_app(Some(TaxCategory::Services)), left_to_the_app(None), chosen, none],
    };
    let page = s.save_invoice_draft(human, c, None, &draft, day(TODAY)).await.unwrap();
    let id = page.invoice.id;
    let open: Vec<bool> = page.lines.iter().map(|l| l.tax_open.is_some()).collect();
    assert_eq!((open, page.tax_cents), (vec![true, true, true, false, false], 10_000));
    let refused = s.issue_invoice(human, c, id, day(TODAY)).await.unwrap_err().to_string();
    assert!(refused.contains("line 1 is not settled"), "{refused}");
    assert!(sqlx::query("UPDATE invoices SET issued_at = 'x' WHERE id = ?1").bind(id).execute(&s.pool).await.is_err());

    let Sale::At { address, seller_within, .. } = s.sale_to(c, b.customer).await.unwrap().0 else { panic!("the state is one of the chosen") };
    let found = FoundRate { rate_ppm: 87_500, matched: Matched::Address, parts: Vec::new(), notes: Vec::new() };
    s.remember_rate(&b.f.maker, c, "example", &rate_key(&address, seller_within, day("2026-03-01")), &found, day("2026-03-01")).await.unwrap();
    s.set_sales_tax_rule(human, c, "CA", TaxCategory::Services, Some(false)).await.unwrap();
    let mut settled = draft.clone();
    settled.lines[2].tax_category = Some(TaxCategory::Goods);
    let page = s.save_invoice_draft(human, c, Some(id), &settled, day(TODAY)).await.unwrap();
    let taxes: Vec<_> = page.lines.iter().map(|l| (l.tax_ppm, l.tax_place.as_deref())).collect();
    assert_eq!(taxes, [(Some(87_500), Some("Springfield, CA")), (None, None), (Some(87_500), Some("Springfield, CA")), (Some(100_000), None), (None, None)]);
    assert_eq!((page.taxes[0].name.as_str(), page.tax_cents), ("Sales tax", 27_500));

    // What changed since the draft was saved is not issued unseen.
    s.set_sales_tax_rule(human, c, "CA", TaxCategory::Services, Some(true)).await.unwrap();
    assert!(s.issue_invoice(human, c, id, day(TODAY)).await.unwrap_err().to_string().contains("line 2 has changed"));
    s.save_invoice_draft(human, c, Some(id), &settled, day(TODAY)).await.unwrap();
    let issued = s.issue_invoice(human, c, id, day(TODAY)).await.unwrap();
    assert_eq!(issued.tax_cents, 36_250);
    // And what changes later does not reach an issued invoice.
    s.set_sales_tax_rule(human, c, "CA", TaxCategory::Services, Some(false)).await.unwrap();
    s.update_customer(human, c, b.customer, &moved("Springfield, NV 89001")).await.unwrap();
    assert_eq!(b.page(id).await.tax_cents, 36_250);
    let elsewhere = s.try_invoice_draft(human, c, &InvoiceDraft { lines: vec![left_to_the_app(None)], ..draft }, day(TODAY)).await.unwrap();
    assert_eq!((elsewhere.tax_cents, elsewhere.lines[0].tax_open.clone()), (0, None));
}
