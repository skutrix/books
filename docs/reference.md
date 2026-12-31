# Reference

How each part of Skutrix Books behaves, in detail. New here? Start with the [README](../README.md). For how the code is put together, see [architecture](architecture.md).

## The books folder, backup and export

Everything is in one folder: `books.db` and `documents/`. Settings, under Books folder, shows where it is. Keys for banks and mailboxes are not in it; they are in the operating system's secret store, so on another computer the connections have to be connected again.

- **The desktop app** asks on first start whether to open an existing folder or start new books, remembers the answer, and can switch in Settings. A remembered folder that is missing is reported, never replaced by empty books.
- **One app at a time.** `books.lock` is held while the books are open; a second app or server refuses to start on the same folder.
- **Cloud folders.** Do not keep the live folder in Google Drive, OneDrive, Dropbox or iCloud: the service copies the database while it is being written, which can damage it. The app warns when it recognizes one. Use a backup instead.
- **Backup** (`crates/server/src/backup.rs`): every day while the app runs, and on demand, to `Skutrix Books backup` inside a folder the owner chooses, which may be a cloud folder. It holds a finished snapshot of the database, every document checked against its fingerprint, and the last 14 daily databases under `earlier/`. A damaged file never replaces the good copy, and a document deleted from the books stays in the backup. The backup is not encrypted.
- **To restore**, copy `Skutrix Books backup` to this computer and open the copy.
- **Uninstalling on Windows** (`crates/app/installer.nsh`) keeps the books. "Delete the application data" also deletes the app's own folders, except when there are books or a copy of them inside: then nothing in those folders is deleted, and the uninstaller says where the books are.

**Export** (on Reports, `crates/server/src/export.rs`) makes one zip for any span of dates, or of everything the books hold (all dates, and documents that support nothing). The desktop app asks where to save it and under what name; a browser that can ask does too, and others put it in their downloads folder:

- A workbook that stands on its own, without Skutrix Books or its database: summary with checks and a list of the sheets, journal, general ledger, trial balance, profit and loss, balance sheet, bank lines, reconciliations, documents, attachments (which document supports which record), missing documents, approvals (why each entry was booked and who approved it), accounts, banks and platforms, vendors, rules. Records are named by entry numbers, account codes and document numbers and link from sheet to sheet and to their files. Keys and passwords are not in it. Not included: settings of the app, assistants and mailboxes, past job runs, and proposals that never became entries.
- `Import/QuickBooks Online journal.csv`, in the columns its journal import asks for, split so that each file stays under its 1,000 rows. Accounts are matched by name and must exist there first. Other software can import the Journal sheet by matching columns; no format of its own is made for it.
- `Files/<year>/<month>/<vendor>/`: every document that supports an entry or bank line in the span, or is dated in it.

## Reports

Profit and loss covers a span of dates. The balance sheet and trial balance are as of a day.

- **Years follow the fiscal year.** Settings, under Company, has the month it ends in. The year and quarter to date and the last year on Reports, the figures for the year on Home, and the balance sheet all go by it (`crates/core/src/reports.rs`). Changing it changes how reports divide the books, and no entry.
- **Earnings on the balance sheet are worked out, not posted.** Income and expense accounts are never closed. What they add up to before the fiscal year of the report's day is shown as retained earnings, and since then as net income.
- **The accounting method does not change a report.** Reports show the entries as they were posted. The method says how entries are to be made.

## New versions

The desktop app looks for newer versions of itself when it starts and once a day (`crates/server/src/updates.rs`). Settings, under Version, shows the result, and there the owner can look at once, turn the daily look off, and choose whether to be offered betas. Someone who installed a beta is offered them unless they turn that off.

- **What is sent:** one question to GitHub for the list of releases. It holds nothing about the owner or the books. GitHub sees the internet address it comes from.
- **Nothing is installed until the owner says so,** and not while a job is running. The app downloads the new version and checks that it was signed with the project's own key for that version. Anything else is refused.
- **Before it installs,** the database is copied to `books-before-update.db` in the books folder, in place of the copy from the update before. A newer version may change the database so that the older one cannot open it. To go back, quit the app, install the older version and put that copy in the place of `books.db`; what was added since is then lost.
- **The app closes and opens again.** An open chat ends. On Windows so do connections from other programs on this computer, such as the Claude desktop app: start those programs again.
- **On Windows** the downloaded installer updates too: opened over an older version, it installs in the same folder without asking, and leaves the books and settings alone. It asks only when the version installed is newer.
- **On Linux** only the AppImage updates itself. With the `.deb` package the app says that there is a newer version and links to it. A server without the desktop app does not look.

The licences of the software from others inside the app are in `LICENSES.zip`, which is installed with it. Settings, under Version, links to it. `pnpm notices` writes it when the app is built.

## Documents and evidence

Statements, invoices and receipts are kept in one place, however they arrive: uploaded on the Documents page, attached straight to a bank line or an entry, or added by an agent.

- A file is stored unchanged under `<data dir>/documents/<company>/<year>/<month>/<vendor>/`, named by its date, total and original name, so it can be found without the app (`crates/core/src/filing.rs`). Correcting its date, vendor or total moves it. The database holds its place and its SHA-256; a file someone moved or renamed by hand within the folder is found again by its content. The same file is kept once. Files are never changed, and only the owner can delete one, with a reason (the file, its text and its attachments go; what it was and its history stay on record; a bank statement already read into an account cannot be deleted). Several can be picked and deleted at once. Files are not otherwise deleted, and the fingerprint is rechecked each time a file is opened.
- PDF, Word (.docx), images (PNG, JPEG, GIF, WebP, TIFF, HEIC) and plain text are accepted, up to 25 MB, recognized by content rather than by file name.
- Text is read from PDFs and text files without a model and stored beside the file, so documents can be searched and agents' readings can be checked against it. Scans and photos have no text yet.
- A document can be attached to bank lines and journal entries as evidence. A bank line's documents also count for the entry that books it. Makers and chat sessions can attach; only the owner can take an attachment off, with a reason, and the removal stays on record.
- What a document is said to be (kind, sender, date, period, total) can be corrected; each correction is logged.

Agent tools: `add_document`, `list_inbox_files`, `list_documents`, `get_document`, `describe_document`, `attach_document`.

An agent adds a file by name from `<data dir>/inbox/`, or sends its content. The inbox is the only folder an agent can read files from; files stay there after being added, and `list_inbox_files` shows which are already kept.

## Documents from email

Most vendors send invoices and receipts by email. In Settings, under Connections, the owner connects a mailbox (IMAP, with an app password) and the app collects what is there.

- The mailbox is opened read-only (`EXAMINE`, `BODY.PEEK`): nothing is marked read, moved, deleted or sent. Sending invoices is a separate choice (see Invoices).
- Only messages that a search for attachments or billing words finds are fetched. Attachments (PDF, Word, photographed receipts) and, where a message has none, the message text itself are read by the same rules as any file; only what reads as a financial document is kept, and nothing else leaves a trace in the books.
- What is kept goes through the usual intake: duplicates are skipped, and each document is attached to its payment where the rules can tell.
- The password is kept in the operating system's secret store, never in the books, and is sent only to the mail server. Connecting and disconnecting are the owner's; agents can only ask for a check (`check_mailboxes`) and see the documents kept, not the mail.
- Left out: invoices and receipts made in Stripe's test mode (their links say so), readable files that mention money but that neither read as a bill nor are called one, files the owner deleted before, and mail the owner has ignored, by sender, by words in the subject, or both. The owner sets that when deleting documents or in the mailbox's menu, and can ask the chat to (`ignore_mail`); scheduled agents cannot.
- The owner can replace a mailbox's password from its menu. The new one is tried first, and what was already read stays read. Disconnecting instead forgets which messages were read; the documents stay.
- Mailboxes are checked twice a day while the app runs, and on demand.

## Document intake and matching

Every file takes one route, whoever offers it: the owner on the Documents page (one file or many), an agent with `add_document` (one file, or up to 200 inbox files in one call), and later connectors that download from vendors. The route uses fixed rules, not a model:

1. **Accepted type and size**, else turned away.
2. **Duplicate check** by SHA-256: an exact copy of a kept file is turned away and the kept one is named.
3. **Is it financial?** The text is read for amounts, dates and words such as invoice, receipt, statement. A file that is clearly not financial is rejected and not stored; the rejection is listed under "Turned away". A file with no readable text (a scan, a photo) is kept as "Needs a look".
4. **Classified**: bank statement, vendor statement, invoice, receipt, contract, tax or other, with sender, date and total where the text names them.
5. **Indexed** for search.
6. **Routed**: a bank statement is read into its bank account (details added to bank lines, lines the feed lacks added, balances reconciled), or waits as "To be read" when no fixed reader knows its layout; an invoice, receipt or vendor statement is matched to the payment it supports.

A document is attached automatically only when a record's amount equals the document's total, the date is close, and the payee's name or a reference number printed in the document also agrees. Amount alone is never enough: those records are offered as candidates on the document's page. A document that fits nothing waits and is tried again as bank lines and entries arrive, until 92 days after its date; then it is "Unmatched". A record the owner took a document off is never offered that document again.

A vendor's statement (Google Cloud, Google Ads) is attached to the payments it lists within its period and to the later payment that settles its ending balance; it stays open to that payment after it is first matched. Where a document never prints its sender's legal name, the sender is read from a name line matching the payee of the payment.

An invoice, receipt or vendor statement on which nothing was due (a total of zero, or credits that covered it all) is "No charge": no payment will come for it, so it waits for none. An invoice that was paid also ends with an amount due of zero, so the rules decide this only where nothing speaks of a payment. Where they cannot tell, the owner or an assistant marks it, and can take that back.

States: Matched, Waiting for a record, Unmatched, No charge, Needs a look, Filed (kinds that support no single record), Set aside (kept, but not financial).

**Search** (`search_documents`, and the Documents page) filters by words, date range, kind, state and an amount printed in the document. Words are looked up in a full-text index; when spelling differs, documents with similar spelling follow, marked as similar. The page lists exact finds newest first, and shows similar ones only when nothing is found exactly. The likeness measure compares letter sequences, so it finds misspellings and broken words but not synonyms. It sits behind an `Embedder` trait so that a language-model embedder can replace it.

**Missing documents** lists payments that are not posted yet, should have a document and have none, with the total. A document is looked for while a payment is open, because it helps to choose the category and is the proof. Money out of a bank or card account is listed even before it has a category.

| The payment | Who may post it |
|---|---|
| Calls for no document (income, interest, fees, transfers, a platform's own lines) | The reviewer, as soon as it is categorized |
| Calls for one, and it is attached | The reviewer |
| Calls for one, and it is missing | Only the owner |

The store refuses the reviewer, whatever the prompt says. Such a proposal is not counted as work for the `review` job until the document is attached, and attaching it posts nothing. A rule for an expense account sets the category, and the expense then waits in the same way. An expense the owner paid personally has no bank line, so its proposal names the receipt, which is attached when it is posted. Moving an expense to another account, a refund and a reversal need no document, nor does a batch of history brought over from another system.

Once an entry is posted it is not listed and nothing is fetched for it: whoever posted it has said that it is fine as it is. A document can still be attached to it, and one that arrives later and matches is attached by the rules. The export lists posted expenses without a document, for whoever reads the books.

Not every record needs one: by default only expense accounts do, except those named for fees, interest, depreciation, payroll and the like; money that moved through a payment processor's feed is evidenced by that feed. The owner can change the rule per account.

The `documents` job sends an assistant to look at what the rules could not place: it can open a document (images are shown to it), describe it, attach it with a reason, or record that no record exists.

**Fetching with the browser.** The `fetch` job collects missing documents from vendors' sites. It is started from the Missing tab ("Fetch from vendors") and only by the owner: never on a schedule, never by an agent.

- The assistant is launched with Claude Code's Chrome integration (`--chrome`), so Chrome must be running with the Claude extension, signed in to each vendor beforehand. In the browser it may look, click and download; it cannot run scripts in a page or upload files, and its instructions forbid typing credentials, paying, changing settings and submitting forms. At a sign-in page it asks the owner in the app, who signs in and presses Ready or has the vendor skipped; an account-picker page listing a single signed-in account it may click itself.
- `list_fetch_targets` gives it the payments without a document grouped by vendor, with where that vendor keeps its documents (`crates/core/src/fetchguide.rs`; add a vendor there).
- The assistant has no access to files. What it downloads lands in the downloads folder (`%USERPROFILE%\Downloads`, or `SKUTRIX_BOOKS_DOWNLOADS`), and `collect_downloads` takes the files that arrived there during the run through the same intake as every document. Other files downloaded in that time are checked too and kept if financial.
- A run can be stopped from the Missing tab or the Assistants page; so can any other job.

Bank statements are not fetched yet: the job works from payments that lack a document.

Agent tools: `search_documents`, `list_document_candidates`, `review_document`, `view_document`, `match_documents`, `list_missing_documents`, `list_fetch_targets`, `collect_downloads`.

## Bank statements

A bank's export often says only "Debit Card Purchase"; its statement names the seller. A statement is read in one of two ways:

- **By a fixed reader**, for the layouts it knows: American Express business checking. No model is involved. `read_statement` (or "Read" on the document's page) does it, and files that are added are read at once. Another layout is a new `StatementReader` in `crates/core/src/statements.rs`.
- **By an assistant**, for every other bank and card. The document waits as "To be read" (`unread`). The `documents` job gives it to a maker agent, which proposes what it read (`propose_statement_reading`). That queues the `review` job: a reviewer in another session compares the proposal with the document, and approving it imports the lines. Both get a PDF's text row by row as it looks on the page (`pdf_rows` in `crates/core/src/doctext.rs`), because the order in which a PDF holds its text can put a table's columns apart. Until then the document is "Being checked" (`in_review`). A reading that is turned down is tried once more by itself; a second refusal goes to the owner.

Fixed rules hold an assistant's reading against the document when it is proposed and again when it is approved. It is refused unless:

- the opening balance and all lines give the closing balance, and so do the balances after each line and the totals of money in and out where the statement prints them;
- every amount, date and seller, both balances and the period are printed in the document's text;
- the account has no other statement for the same days.

The reviewer and the owner are also shown the amounts that are printed in the document but not used by the reading. A statement without text, such as a scan, is not read: nothing could check the reading.

However it was read, a statement is then placed in the books the same way:

- Statement lines are paired one to one with bank lines: by the bank's own number where both have one, otherwise by amount and date, up to three days apart. When a line could be more than one bank line, nothing is changed and the message says which line.
- Lines already imported gain `details`; lines the books lack are imported. A later export of the same period adds nothing twice. An amount that contradicts the books stops everything.
- When the books agree with the closing balance, the reconciliation is recorded; otherwise the result says why not.

## Entries made by hand

The owner can write an entry on the Journal page, with "New entry", for what no bank line shows: two or more lines, each a debit or a credit to one account, that come to the same total on both sides. It posts at once and needs a reason, which is kept with it as a proposal that the owner made and approved. An entry that does not balance, uses an inactive account or is dated in a locked period is refused, and nothing of it is kept.

If an imported bank line of the same amount and about the same date is still open, and nothing else fits, the entry is linked to it as usual, so it is not booked twice. Assistants cannot post entries this way. They propose them (`propose_journal_entry`), and another session reviews them.

A payment that was for several things is divided under Transactions, with "Split": each part gets an account and an amount, and the parts must add up to the payment. What was taken off, such as a fee kept back from a deposit, gets a minus. It is one entry, dated as the bank line, posted and refused by the same rules.

## Opening balances

Books that take over from other software, or from none, start with what each account stood at. The owner enters that once on the Accounts page, under "Opening balances": the day, an amount for each account as it is usually shown, and where the figures come from. It becomes one entry.

- When the amounts do not balance, the page says by how much. The difference is booked only when the owner names the equity account it belongs to.
- The day has to be before every other entry and bank line in the books, since the balances of a day include what happened until then. Income and expenses are entered only when the books take over partway through a year.
- Older history can still be brought in afterwards. If it reaches back to the day of the balances or before, both count, and Home and the page say so until the owner moves the balances to the day before the history starts, or removes them because the history is complete.
- Reconciling counts these balances as money the bank had on that day, so an account can be reconciled from its first imported statement on. This holds only for opening balances set on this page: an entry that an assistant proposed for the purpose does not count as one.
- Later the same page corrects the balances or their day. It is a correction like any other: the entry is reversed and a new one posted in its place, with the reason. "Remove" reverses it. Once their day is in a locked period, the balances stay as they are, and an adjusting entry on a later day puts them right.

## Reconciling to statements

Every statement that has been read is tracked and compared with the books again whenever they are looked at (`list_statement_reconciliations`, the Reconcile tab under Transactions, and "Statements that do not reconcile" on the Review page). The comparison is made by fixed rules:

- The bank's side: the statement's closing balance against the bank lines in the books. Any difference is broken down into findings whose effects add up to it: a difference that already exists before the period, a statement line missing from the books, a bank line the statement does not show.
- The ledger's side: an entry that moves money through the account but that the bank had not shown ten days before the statement ended is reported as an entry the bank never had, usually a duplicate.
- Lines not yet categorized or awaiting review are listed as unfinished but do not block.

A statement is `reconciled` (and the reconciliation recorded) as soon as nothing is left to fix, with no one asking; it goes back to `open` if the books later stop agreeing.

The `reconcile` job gives open statements to a maker agent. It acts on the findings: proposes a reversal for a duplicate, re-reads a statement to import a missing line, and otherwise explains to the owner what is missing or wrong (`report_statement_problem`). A proposed fix puts the statement in `waiting` until the reviewer decides; if it still does not reconcile after one fix, it is `escalated` to the owner, who can send it back with a note. Agents are told never to post an entry whose only purpose is to absorb a difference.

## Sources and connections

Every imported account has a source (its `feed`), and every source plugs in the same way:

- **File connector** (`crates/core/src/sources.rs`, trait `FileConnector`): recognizes the source's export and turns it into lines. Every source has one.
- **API connector** (`crates/server/src/connectors/`, trait `ApiConnector`): describes the credentials it needs, checks them, and fetches new lines in the same shape as the file connector. Optional.

Everything else is shared: skipping lines already imported, linking to entries already in the books, rules, review, the secret store, sync state, balance checks, the daily sync, the API routes (`/sources`, `.../connection/*`), the `sync_account` MCP tool, and the connection settings, which build their forms from what the connectors describe.

To add a source: add a `Feed` variant, implement `FileConnector` and list it in `FILE_CONNECTORS`; for an API, implement `ApiConnector` and list it in `connectors::standard`.

## Payment platforms

Stripe, Google Play and the App Store are neither banks nor vendors: each collects from customers, keeps a fee and pays the rest later. The Platforms page sets one up with accounts that exist or new ones: a clearing account (what the platform owes), sales, fees and, if wanted, refunds, taxes and differences.

- Every line has a kind (sale, refund, fee, tax, payout, adjustment). Sales and fees are booked against the clearing account as they arrive, so income is the full price and the fee is an expense. A payout is booked once, from the deposit the bank shows; the platform's own payout line is then linked to it.
- Where Stripe is the seller (Managed Payments), it withholds the sales tax and counts it in its fee. That part gets a line of its own, `withheld_tax`, and comes off sales, since it was never the company's money. Fees imported before this keep their amount; the next sync learns how much of each was tax (`line_taxes`) and puts one correction to the owner in Review.
- Sales tax the company collects through Stripe is owed to a state, so it is not income. It is split out once the owner chooses an account for it on the Platforms page: "Sales tax payable", or any liability with "sales tax" in its name, which invoices use too. Until then it counts as sales, and Stripe is not asked about it.
  - The sale keeps Stripe's amount as one line. `line_taxes` says how much of it is tax, and its entry has that part on the tax account.
  - A sync finds the tax on the invoice or the Checkout Session behind each payment, whether Stripe Tax or a rate the owner entered worked it out. For that the restricted key also needs Read access to Charges, Invoices, Checkout Sessions and Credit notes (`charge_read`, `invoice_read`, `checkout_session_read`, `credit_note_read`). Without it the sync stops and says so. From a file it is read from the `tax_collected` column, which Stripe fills in for Stripe Tax only.
  - A payment that covers part of an invoice has that share of its tax. A refund gives back its share of the tax, so a full refund leaves none, unless a credit note says how much tax it returned.
  - A payment with neither an invoice nor a Checkout Session has no tax that Stripe names, and is booked as sales in full. A dispute is an adjustment, left for someone to look at with the tax in it. Tax that Stripe withheld is never counted a second time.
  - Lines imported before keep their amount and their entries. After the account is chosen, the next sync reads Stripe from the start date again and puts one correction to the owner in Review (more than one when there are many entries), dated as the sales were. Entries in locked periods, and ones somebody divided or booked elsewhere, are left as they are.
- The clearing balance is what the platform still owes. What currency conversion leaves over can be written off by the owner.
- Google Play is read from the monthly earnings reports in the Play Console's storage bucket, with a service account. Amounts must be in dollars.
- The App Store is read from the monthly financial reports, with an App Store Connect key. Apple reports only what is left after its commission, so the sale and the fee are worked out from the rate the owner chose. Amounts in other currencies are converted at the day's published rate (frankfurter.dev, then a public currency list); only the currency and date are sent. Apple's own rate differs a little.

To add a platform: add its source as above, then describe it in `PLATFORMS` (`crates/core/src/platforms.rs`): the accounts it needs, its options, and the words its deposits carry at a bank. The setup form, booking, API and tools follow from that.

## Vendors

The Vendors page lists who the company buys from. An entry belongs to a vendor through its payee or, when none is named, the bank's words, compared with the names the vendor goes by. A vendor can have a page where its invoices are, with a note on getting them, which the browser fetch uses. Only the owner sets those.

A vendor with a supported service can be connected so its invoices arrive on their own, daily or on request, by the same route as any document. Microsoft is the first (`crates/server/src/vendorfeeds/microsoft.rs`): an app registration with read access to billing. To add one, implement `DocumentConnector` and list it in `vendorfeeds::standard`.

## Invoices

The Invoices page holds customers, products with prices and tax categories, sales tax rates, and the invoices the company sends. The rules are in `crates/core/src/invoices.rs`.

- **Draft, then issued.** The owner or an assistant writes a draft, which changes nothing in the books. Only the owner issues it. It then gets the next number, without gaps, and never changes: a mistake is fixed by voiding it or with a credit note, and both keep their numbers.
- **Assistants** can add and change customers, products and prices, write drafts, and open these pages in the app. Tax rates, the invoice settings, issuing, voiding, credit notes and recorded payments are the owner's. A customer's tax number is not shown to them.
- **The PDF** is drawn by the app (`crates/server/src/invoicepdf.rs`) with the logo, address, color, payment instructions and small print of the invoice settings, and saved with "Save as PDF". It is kept when the invoice is issued, so every later copy is the same file. Only a payment link that is added later gives the invoice a second PDF, the same but with the link; the first stays on record. The font covers Latin, Greek and Cyrillic; an invoice with other letters is not issued, and the message names the character.
- **When it counts as income** follows the company's tax basis at the time it is issued. On the cash basis nothing is booked until it is paid; then the payment is divided over the lines' income accounts and sales tax. On the accrual basis it is booked on its date against "Accounts Receivable", and a payment settles that. Sales tax is a liability either way, never income.
- **Sales tax** is added up for each rate over the whole invoice and rounded once. In the states the owner adds, the app settles the tax of each line by what is sold, where, and the customer's address (see below). Elsewhere the owner enters the rates. The invoice prints "Sales tax (8.75%)", and each line keeps the place the rate is for.
- **Payments.** A deposit whose bank text holds an invoice's number, or its customer's name, pays that invoice by itself when the amount is exactly what is owed and no other invoice fits. A deposit that names a customer or an invoice but does not fit is left for someone to look at, and no rule books it. The same amount alone is never enough: the invoice shows such a deposit, the bank line has "Pays an invoice", and an assistant can propose it. Checks and cash are entered on the invoice, and the bank's line is linked when it comes.
- **Too much paid** becomes the customer's credit, a liability. It can pay another invoice or go back to the customer.
- **Credit notes** take something off, line by line, with the tax that belongs to it. What was already paid for it becomes the customer's credit.
- **Correcting a payment** moves it to other invoices or to another account. One that is not from the bank can be taken off. The entries an invoice rests on cannot be reversed in the journal, because the two would no longer agree.
- **Owed to you** lists what each customer owes by how late it is and, on the accrual basis, says when the ledger's account differs from the unpaid invoices.
- **Pay with Stripe** is off until the owner turns it on in the invoice settings, with a second restricted key that can only write Payment Links. The owner then chooses for each invoice whether to add a link, when issuing it or later. The link can be clicked on the PDF. Stripe gets the invoice's number, the company's name and the amount, never the customer. A link takes one payment of what is owed, and is closed when the invoice is paid another way, credited or voided. The payment comes in with the Stripe account's other lines (`crates/server/src/paylinks.rs`) and pays the invoice when it holds the number and the exact amount, so it is not counted as a sale as well. A line that names such an invoice and does not fit, a refund among them, waits for the owner.
- **Sending by email** is off until the owner turns it on in the invoice settings, for a mailbox that is connected already. The invoice goes over SMTP, always encrypted, with its PDF attached. When the invoice has a payment link, the text offers to pay with it; when it has none, the panel says so and can add one. The owner reads and can change each email before pressing Send; assistants cannot send. The app writes a reminder instead once an invoice that was sent is late. What was sent, to whom and when stays with the invoice. If the mail server gives no answer, the message says to look in the sent mail first (`crates/server/src/mailsend.rs`).
- The company's own invoice PDFs are turned away as documents, so they are not taken for bills.

### Sales tax sources

Under "Products and taxes" the owner adds the states they collect sales tax in, and the app takes each state's official source. Adding a state is also the consent to use it. Nothing is looked up, and nothing is sent, for a state that is not there. A line that is left to the app ("Auto") is settled in this order:

1. A customer who pays no sales tax, or is in a state the owner did not add, is charged none. When the product has a rate of its own from before, the app asks instead.
2. The product's **tax category** (physical goods, food, clothing, software, digital downloads, services, shipping, never taxed) and the state say whether it is taxed. Goods are, unless the owner says otherwise. For the rest the invoice asks the owner once and keeps the answer for that state. The app ships no verdicts of its own, only notes on what a state has published and a link to it.
3. Only then is the address looked up. The rate is kept in the books for that address and month, so the same address is not sent for every invoice.

When something is missing the line says what, is not counted as untaxed, and the invoice cannot be issued. A tax the owner picked on a line is never replaced. Issuing checks a draft once more and refuses when its tax would come out differently by now. An issued invoice never changes. Assistants can set a product's category and look a rate up with `look_up_sales_tax`; what is taxed where, and the states, are the owner's. An answer has no start date, so when a state changes its rules the owner changes the answer when invoices are dated after that.

| Source | States | What leaves the computer |
|---|---|---|
| The state's published files | The 24 states of the [Streamlined Sales Tax Agreement](https://www.streamlinedsalestax.org/quick-links/r-b-files): AR, GA, IA, IN, KS, KY, MI, MN, NC, ND, NE, NJ, NV, OH, OK, RI, SD, TN, UT, VT, WA, WI, WV, WY | Nothing about the customer. The state's files are downloaded to `sales-tax` in the books folder and read there. |
| [California's rate service](https://services.maps.cdtfa.ca.gov/) | CA | The street, city and ZIP code of a customer who is sold something taxed, once for each address and month |
| [Washington's address look-up](https://dor.wa.gov/wa-sales-tax-rate-lookup-url-interface) | WA | The same, when the owner chooses it instead of the files |

- The customer's address has to end with the city, state and ZIP code. The files are searched by street address, then by ZIP code with its four further digits, then by ZIP code. A ZIP code that has several rates is not enough, and the app asks for the four digits. When they are there and the files do not list them, the answer is the lowest rate of the ZIP code, as the states' own rule says, with a note.
- Files give the rate on the invoice's date. The two services know only the current quarter, and an invoice dated in another one is refused.
- In Ohio, Tennessee and Utah a company in the same state gets the rate at its own address, from the invoice settings, because those states usually go by the seller for sales within the state. The answer says so.
- When a source gives no rate, or more than one, the app says so and does not choose.

To add a source, implement `TaxProvider` in `crates/server/src/salestax/` and list it in `salestax::standard`. It says which states it covers and what it is sent, and the settings, the invoice and the assistants' tool offer it. The functions that read what a source answers are in `crates/core/src/salestax.rs`.

## Agent jobs

The app runs two jobs itself, so the maker and the reviewer never share a session:

- **categorize** (maker): proposes an account for each uncategorized bank line, and rules for recurring vendors.
- **review** (reviewer): approves, rejects, or escalates each waiting proposal. An expense without its invoice or receipt is left until that is attached. An escalation asks the owner one question with answers to pick from. An answer posts the proposal, posts it to another account, or goes back to the agents in words.

Each run launches the job's agent CLI (`claude -p` or `codex exec`) in an empty folder, connected to Skutrix Books with a token minted for that run and role. The CLI gets the Skutrix Books tools only: no shell, no file access, no other MCP servers. The token is revoked when the run ends, and a config file that held it is deleted. Runs go one at a time.

Start a job from the Assistants page, or turn on "Auto" for it; automatic runs are off by default. Each job has its own settings: agent CLI, model, thinking effort, time limit, and retry wait. An automatic job waits out a cooldown when a run leaves the same work behind, and stops after three failures in a row. A maker run cannot revise an earlier run's rejected proposal, so it files a new one; the new proposal inherits earlier reviewer rejections of the same bank line or rule pattern, and its next rejection goes to the owner. An interactive chat session can start jobs with the `request_job` tool.

Runs use the CLI's own login and, unless you choose otherwise, count toward that subscription. Sign in once, in the app's chat or by running `claude` or `codex` in a terminal. The job that fetches documents with the browser needs Claude Code; the others run with either. `serve --no-harness` leaves runs queued.

When the job that fetches documents meets a sign-in page, it asks you in the app and goes on once you press Ready. It never signs in itself.

## Providers and the chat pane

Assistants, Providers shows each agent CLI: whether it was found, what it is signed in with, and what pays for it. With "Subscription", the default, an API key in the environment is withheld from the CLI so that it is never charged; with "API key" it is passed on. The model and thinking effort that chats start with are chosen here or in the chat pane; left alone, the CLI uses its own. The providers are Claude Code and Codex, described in `crates/harness/src/clis.rs`. A CLI is looked for on the PATH and in the folders its installer uses; anywhere else, name its program file here.

Codex has no single switch for "only these tools", so Skutrix Books builds the limits from what the installed version offers:

- Its shell, web search, plugins and the like are turned off, and its file tool is held by a read-only sandbox. Skutrix Books does not start a version of Codex whose shell it cannot turn off.
- A job ignores your Codex configuration, so "CLI default" there means Codex's own default model. A chat uses your configuration, except that your other MCP servers are off.
- In a chat, Codex would also offer tools that list and read your other Codex conversations. They are hidden, and a version in which they cannot be is not started for chats.
- With "API key", Codex takes the key for jobs only; a chat uses the login.

"Chat" at the foot of the sidebar opens a terminal beside the books with your own, unmodified CLI in it. Skutrix Books starts it with an `interactive` token and only the Skutrix Books tools, and never reads its sign-in. The chat runs in the `chat` folder of the books folder; the first time, Claude Code asks whether to trust it. Which assistant to talk to is chosen when a chat starts. Closing the pane leaves the chat running, and quitting the app ends it. The terminal answers only to the app's own window, and is off when the server listens on anything but this computer.

An assistant in a chat, and the document fetching job, can also reach you in the window: `get_view` tells what page is open, `show_page` opens one, and `ask_owner` asks something with buttons and waits for the answer, or for you to decide a proposal or attach a document. Other jobs cannot, since they may run while nobody is there. None of these approve anything.

Closing the window leaves the app in the tray, where jobs and connections go on. After a minute the window is let go, which frees most of the app's memory, and opens again on the same page. A window with something unsaved in it is kept as it is, and "Quit" then asks first. A question from an assistant opens the window; `show_page` and `get_view` answer that it is closed.

The window hears of every committed change to the books over `/api/events` and updates itself, whoever made the change.

## Connect an agent

Create a token on the Assistants page, under Connections, or from the command line:

```sh
cargo run -p skutrix-books-server -- --data-dir data token --role interactive --label "Claude chat"
```

Then point the assistant at the MCP endpoint with that token as a bearer header. For Claude Code, in every folder:

```sh
claude mcp add --scope user --transport http skutrix-books http://127.0.0.1:47615/mcp --header "Authorization: Bearer <token>"
```

The Claude desktop app, Cowork included, starts local MCP servers instead of calling an address. For it, Skutrix Books has a bridge: `skutrix-books-app mcp <books folder>`, or `skutrix-books-server --data-dir <books folder> mcp`, with the token in `SKUTRIX_BOOKS_TOKEN`. It passes messages between stdin and stdout and the Skutrix Books that is running with those books, and finds it on whichever port it is. The Connections page shows the finished entry for `claude_desktop_config.json`.

| Role | Tools offered |
|---|---|
| maker | Read, import, propose, revise, withdraw |
| reviewer | Read, approve, reject, escalate |
| interactive | Read, import, propose, revise, withdraw (no approvals) |

Every agent should call `get_guide` first; it returns the conventions and the procedure for its role.

## History from other software

An assistant with a browser can copy the entries of past years from other accounting software. [Move from other software](https://skutrix.github.io/books/move/) has the steps and the prompt, with QuickBooks Online as the example.

- Entries come in with `propose_journal_batch`: up to 1,000 in a batch, reviewed and posted together, all or none. No documents are asked for.
- The same batch sent twice is not noticed and would be posted twice. The sender has to look first, in `list_proposals` for the batch's source and in `account_register` for the period.
- `list_journal` returns the entries posted last, at most 1,000, and takes no dates. `account_register` does.
- Bank lines that are already imported are not linked when a batch is posted. That happens at the next import, or with `match_bank_transaction`.
