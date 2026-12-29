<div align="center">

<img src="crates/app/app-icon.svg" width="88" alt="">

# Skutrix Books

**Your AI assistant does the bookkeeping. You make the decisions.**

Bookkeeping for startups and one-person companies, on your own computer, without a monthly fee for the software.

[Download](../../releases) · [How it works](docs/reference.md) · [Contribute](CONTRIBUTING.md)

[![CI](../../actions/workflows/ci.yml/badge.svg)](../../actions/workflows/ci.yml)

<br>

<img src="docs/pictures/home.png" width="860" alt="The Home page: cash, income and expenses for the year, and a short list of what needs a decision.">

<sub>The pictures here show the books of an invented company.</sub>

</div>

---

You started a company to build something, not to spend Sunday evening working out which of four $20 charges an invoice belongs to.

Accounting software charges you every month, and more as you grow. Then it hands the tedious part back to you: it often cannot match an invoice to the payment on your bank statement, so you do it, line by line, or pay someone who does.

Meanwhile you may already pay for an assistant that can read an invoice, recognize a vendor and explain a balance sheet. **Skutrix Books gives that assistant real books to keep, and rules it cannot break.**

## What it does for you

- **Sorts your transactions.** Each bank line gets an account and a reason in plain words. A vendor that comes back is handled by a rule from then on.
- **Collects invoices and receipts.** From your mailbox, a folder, or vendors' websites through your own browser.
- **Matches them to payments.** By amount, date and name together. When it is not sure, it says so instead of guessing.
- **Writes your invoices.** Customers, products, sales tax and your logo, saved as a PDF. When the money arrives, the deposit finds its invoice, and you see who is late.
- **Reconciles.** Your books are compared with the bank's statement, and any difference is explained.
- **Handles Stripe, Google Play and the App Store.** Sales, fees and payouts each land where they belong, so income is not understated by the fee.
- **Answers questions.** "Why was hosting up in March?" "What do I still owe?" "What should I have ready for my accountant?" It answers from your actual books.
- **Gives you everything back.** One export holds a workbook, a QuickBooks import file and every document.

| Invoices, matched to their payments | Bank statements, reconciled |
|---|---|
| <img src="docs/pictures/documents.png" width="400" alt="The Documents page: each invoice has a date, a total and the status Matched."> | <img src="docs/pictures/statements.png" width="400" alt="The Reconcile page: the bank's statement for each month has the status Reconciled."> |

## Why you can trust it with your books

An AI that edits your ledger freely would be a bad idea. This one cannot.

1. One assistant **proposes** a change and says why.
2. A second one, in a separate session, **checks** it.
3. What they cannot settle comes to **you**, as a question with answers to pick from.
4. What is approved is **posted for good**. Mistakes are corrected by a new entry, never by a quiet edit.

<div align="center">
<img src="docs/pictures/question.png" width="760" alt="An assistant asks whether a $20.00 charge is a chat plan or credit for the product. It says why it cannot tell, and offers answers to pick from.">
</div>

The database itself enforces this. Fixed rules, not a model, do the routine checks: that a bank statement adds up, that an invoice fits its payment, that the books agree with the bank.

## Your data stays with you

The books are files in a folder you choose. There is no Skutrix Books account, server or tracking. Passwords and keys are kept in your computer's own secret store.

Once a day the app asks GitHub whether there is a newer version. That says nothing about you or your books, though GitHub sees your internet address, and you can turn it off in Settings.

What your assistant reads from the books goes to the company that runs it, under your agreement with them. Choose an assistant and settings you are comfortable with.

## Get started

**You need** a computer with Windows, macOS or Linux, and [Claude Code](https://claude.com/claude-code) or [Codex](https://openai.com/codex/) signed in to your own subscription. Skutrix Books itself is free for your business; the assistant is what you pay its maker for. You can also keep books by hand without one.

1. **[Download the newest version](../../releases)** and open the installer. The page says which file is for your computer. The Windows and Mac ones are signed by Skutrix Inc. Windows still warns about a new program until enough people have installed it: check the publisher, then choose "More info" and "Run anyway".
2. **Choose a folder** for your books, on your computer and not inside Dropbox, OneDrive or Google Drive. A backup can go there instead.
3. **Bring in your transactions.** Under Transactions, import your bank's CSV file, or add its PDF statements, from any bank. An assistant reads each statement and a second one checks it. Nothing comes in unless every line and both balances add up. If you sell through Stripe, connect it too.
4. **Open Assistants** and start "Categorize bank transactions". Then open Review to see what it did and answer what it asks.

The same automatic tests pass on all three systems, but so far the app has been used every day only on Windows. If you run it on a Mac or Linux, tell us how it does.

**After that, the app updates itself** when you say so. It tells you about a newer version, checks that it comes from us, and keeps a copy of your books before installing it. If you want new features first, turn on beta versions in Settings, under Version. On the download page they are marked "Pre-release".

## Where it stands

This is an early version. It works from bank import to financial reports, and its author's needs came first.

| Works today | Not yet |
|---|---|
| Double-entry ledger, period lock, reversals | Payroll |
| Profit and loss, balance sheet, trial balance | Tax forms and filing |
| Invoices to your customers as PDFs, sales tax, credit notes, payment links with Stripe, who owes you | Sending invoices by email, bills to pay |
| Bank CSV import, rules, reconciliation | Direct bank connections |
| Stripe, Google Play, App Store | Splitting out sales tax you collect through Stripe |
| Documents from email, folders and the browser | Reading scans and photos without an assistant |
| PDF bank and card statements, read by an assistant and checked by another | Scanned statements |
| Claude Code and Codex, or any assistant that speaks MCP | |

**Skutrix Books is not an accountant, and neither is your assistant.** It can explain, prepare and check at a level that surprises people, and it can be confidently wrong. Have a professional look before you file taxes or make a decision that would be expensive to undo.

## Help build it

The most useful thing you can do is try it with your own bank and tell us what it could not read. You do not have to write code to help: [CONTRIBUTING.md](CONTRIBUTING.md) starts with that. If you do, [AGENTS.md](AGENTS.md) holds the rules, for people and AI agents alike, and [architecture](docs/architecture.md) the reasons.

## Licence

Copyright 2026 Skutrix Inc. Source-available under the [Functional Source License 1.1](LICENSE.md). In short:

- **Yes:** use it for your own business, for free. Keep a client's books with it, if they use it too. Read it, change it, share your changes.
- **No:** sell it, or offer it or something much like it to others as a commercial product or hosted service.
- **Later:** two years after a version is released, that version is also available under the Apache License 2.0.

The licence text decides, not this summary. For anything else, ask.
