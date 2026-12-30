# Architecture

## Layout

```
crates/core     Pure logic: money, entries, CSV parsing, rules, role policy. No I/O.
crates/store    SQLite schema, migrations, and every write path.
crates/harness  Runs agent jobs: launches an agent CLI per run with a single-use role token.
crates/server   HTTP API + MCP endpoint, and the headless `skutrix-books-server` binary.
crates/app      Tauri shell: runs the server in-process, opens the window, lives in the tray.
web             React UI (Vite, Tailwind, TanStack Query).
```

The UI talks to the backend only over the HTTP API, never through Tauri commands, so the backend can run on its own unchanged.

Dependencies point one way: `app` → `server` → `harness` → `store` → `core`. The rules that keep it so are in [AGENTS.md](../AGENTS.md).

## Integrity rules

These are enforced by SQLite triggers in `crates/store/migrations`, below the application:

- A journal entry must have at least two lines that sum to zero before it can be posted.
- Posted entries and their lines can never be edited or deleted. A mistake is reversed, or reversed and replaced by a corrected entry. An entry can be reversed only once.
- Entries cannot be posted into a locked period.
- Imported bank transactions and the proposal history are immutable.
- A proposal cannot be reviewed by the token that made it, by a non-reviewer agent, or by a token from the same job run.

One more is checked by `Store`, not by a trigger: an agent's reason that rests on an attached document is refused when none is attached to that bank line, unless it names another one by number (`crates/core/src/claims.rs`).

Amounts are integer cents. In journal lines a debit is positive and a credit is negative. Bank amounts are positive for money in.

## Why it is built this way

- **Agents propose, a different session reviews.** A model that made a mistake is poor at finding it, and a bookkeeping mistake is found months later. So the maker and the reviewer never share a session, and the store refuses a review by the token or the job run that made the proposal.
- **Rules first, models second.** Matching an invoice and checking a balance are done by fixed code, which gives the same answer every time and can be tested. Agents get what the rules cannot decide. When an agent reads a bank statement, fixed code still holds what it read against the statement's own text and totals.
- **Corrected, never overwritten.** A posted entry stays as it was posted. When the owner corrects one, the app reverses it and posts the corrected entry in its place, in one step, with the reason. The books keep both, so they can always say what was believed when. What is noted about an entry, such as its payee or its documents, can change, and the earlier version stays on record. Triggers in the database protect posted entries, so that a bug above them cannot rewrite one.
- **Local first.** The books are files in a folder the owner chose. There is no Skutrix Books server, and no account to create.
- **One way in.** The window, the command line and agents all go through the same HTTP API or MCP endpoint and the same `Store` methods, so a check written once holds for all of them.

## How a change travels

1. A caller presents a token. Its role becomes an `Actor`.
2. The API route or MCP tool turns the request into a draft and calls one `Store` method.
3. The method asks `policy::ensure` whether the role may do this, checks the draft with pure functions from `core`, and writes in one transaction.
4. Triggers in SQLite check the result once more.
5. The commit is announced over `/api/events`, and every open window refreshes.

## Where new things plug in

| To add | Implement | List it in |
|---|---|---|
| A bank's or service's file | `FileConnector` in `crates/core` | `FILE_CONNECTORS` (`core/src/sources.rs`) |
| A service's API | `ApiConnector` in `crates/server/src/connectors/` | `connectors::standard` |
| A payment platform | A description | `PLATFORMS` (`core/src/platforms.rs`) |
| A bank statement layout, to read it without an agent | `StatementReader` | `READERS` (`core/src/statements.rs`) |
| Invoices from a vendor's API | `DocumentConnector` in `crates/server/src/vendorfeeds/` | `vendorfeeds::standard` |
| A source of sales tax rates | `TaxProvider` in `crates/server/src/salestax/` | `salestax::standard` |
| Where a vendor keeps its invoices | An entry | `core/src/fetchguide.rs` |

[Reference](reference.md) explains each of these in use.
