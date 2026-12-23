# Plan for the website

A small site on GitHub Pages that explains the idea in a minute, gets the installer to people who have never used GitHub, and answers questions after that.

## Who it is for

1. **A founder without an accountant.** Wants to know: will it do the work, is it safe, what does it cost, how do I start.
2. **Someone who already uses Claude Code or Codex.** Wants to see it work and connect it in five minutes.
3. **A contributor.** Is sent on to GitHub.

The site succeeds when the first two press Download. Everything else is second.

## Pages

| Page | What it does |
|---|---|
| **Home** | One sentence, one picture of real screens, Download |
| **How it works** | An invoice's journey: arrives, is matched, proposed, checked, posted. Where you decide |
| **Is it safe?** | What an agent cannot do, where data goes, what is not encrypted, what is not promised |
| **What it costs** | The app is free for your business. The assistant is a subscription you may already have. What you still need a professional for |
| **Download** | Finds the visitor's system, one button, pictures of the warning screens. Beta below, with what that means |
| **Guides** | Below |
| **Sources** | Searchable list of supported banks, platforms and vendors, with "ask for yours" |

### Home, top to bottom

1. "Your AI assistant does the bookkeeping. You make the decisions." Download, and "See it work".
2. A 60-second silent recording: a bank file goes in, transactions sort themselves, one question is asked and answered.
3. The problem, in the reader's words: matching invoices by hand and paying every month to do it.
4. Propose, check, decide, post, in four pictures.
5. Works with Claude Code and Codex.
6. Honest table: works today, not yet.
7. Download again.

### Guides, in the order they are needed

1. Install on Windows (then Mac, Linux)
2. Your first books: company, folder, bank import
3. Connect Claude Code or Codex
4. The weekly ten minutes: Review, questions, missing documents
5. Collect invoices from email
6. Stripe, Google Play, App Store
7. Close a month and reconcile
8. Move from other software
9. Hand your books to an accountant
10. Back up, move to another computer, update

Each is one task, with screenshots, and ends with how to know it worked.

## How it is built

- **Astro with Starlight**, in `site/`, as its own pnpm workspace package. It gives search, navigation, dark mode and fast static pages, and guides are plain Markdown that contributors and agents can edit.
- The home page uses the app's own colors and typeface, so the site and the app look like one thing.
- `docs/reference.md` and `docs/architecture.md` stay in `docs/`. The site shows them from there; nothing is written twice.
- The download button asks GitHub's API for the latest release and falls back to a link to it.
- `.github/workflows/site.yml` builds on every pull request that touches it, and publishes from `main`.
- No cookies, no trackers, no fonts from other servers. A product that promises privacy cannot start with a consent banner.
- Address: `skutrix.github.io/books` first. A domain later, if the name has one worth buying.

## Pictures

All from one invented company with a year of believable books, kept as a script (`site/demo`) that fills an empty folder. The same script serves the recording, the screenshots, the README and anyone who wants to try the app before trusting it with a bank file. A "Try with sample books" button in the app could use it too.

## Steps

| | Done when |
|---|---|
| 1. Name, icon and licence are settled | Nothing on the site needs renaming |
| 2. Demo books script | A new folder has a believable year in it |
| 3. Home, Download, guides 1 to 4 | A person who has never used GitHub installs it and imports a bank file without help. Watch two people try |
| 4. Is it safe, what it costs, Sources, guides 5 to 10 | Every setting in the app has a page to point to |
| 5. Announce | A signed Windows installer and one week of a public beta behind it |

## Telling people

- **Show HN** and **Product Hunt**, once the installer is signed: first impressions happen once.
- Articles that answer what people search for: how to match Stripe payouts to bank deposits, why income is not what arrived in the bank, what an AI should never be allowed to do in your books.
- Communities for solo founders and self-hosting. Answer questions there first, mention the app where it fits.
- Every new bank or vendor is news to the people who use it. Tell those who asked.

Say "source-available", never "open source": the licence does not meet that definition, and the people who would check are the ones whose support matters.

Do not promise replacing an accountant, tax advice, or savings with a number that has not been measured. Compare with other products only on facts that have a link and a date.
