# Working on Skutrix Books

For AI agents and people who change this code. Read it before you write any. Pull requests are checked against the numbered rules below, and a review may cite them ("breaks D2").

Skutrix Books is double-entry bookkeeping that runs on the owner's computer. AI agents do the routine work and a person decides. Someone files taxes from these numbers, so **correct beats clever, and refusing beats guessing.**

(Looking for how an agent *keeps books* with Skutrix Books? That is the `get_guide` tool of the MCP server, not this file.)

## Commands

```sh
pnpm install                                                  # once
mkdir -p web/dist && pnpm notices                             # once: the desktop crate does not compile without them
pnpm dev                                                      # the desktop app, with hot reload
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
pnpm --filter web lint && pnpm web:build
```

The last three are what CI runs. Run them before you say you are done. Never develop against real books: use `--data-dir` with an empty folder.

## Where code goes

| Path | Holds | Must not hold |
|---|---|---|
| `crates/core` | Bookkeeping logic as pure functions: money, entries, parsers, matching rules, role policy | I/O, network, clock, async, SQL. Pass today's date in. |
| `crates/store` | The schema and every read and write of the books, as methods on `Store` | HTTP, credentials, knowledge of any one service |
| `crates/harness` | Launching and limiting agent CLIs | Bookkeeping rules |
| `crates/server` | HTTP API, MCP tools, connectors, mail, backup, export | SQL, bookkeeping decisions |
| `crates/app` | Window, tray, system dialogs | Anything the headless server would also need |
| `web` | The React UI | Bookkeeping decisions, Tauri calls |

If you are unsure, put the decision in `core` with a test and keep the caller thin. [docs/architecture.md](docs/architecture.md) explains why, and lists the trait to implement for a new bank, service, platform, statement layout or vendor.

## Rules

### Ledger (L)

- **L1** Money is `i64` cents, everywhere, including JSON. Never calculate with floats. Convert only at the very end, to show a figure or fill a spreadsheet cell.
- **L2** In journal lines a debit is positive and a credit negative, and an entry sums to zero. Bank amounts are positive for money in.
- **L3** Posted entries, imported lines and proposal history are never updated or deleted. A mistake is fixed by a reversal or a new entry.
- **L4** Agents never write to the ledger. Every agent change is a proposal, and is reviewed by a different session. No shortcuts, flags or "trusted" modes.
- **L5** Never post an entry, or loosen a check, to make a difference disappear. Report the difference.
- **L6** Prefer fixed rules to a model. If the rules cannot tell, say so and leave it for someone to look at. An amount alone is never enough to match two records.

### Data (D)

- **D1** Only `crates/store` contains SQL. Every write is a `Store` method that takes an `Actor` and calls `policy::ensure` first.
- **D2** Never edit a migration that is on `main`: people's books have already run it. Add the next numbered file. It must keep existing data.
- **D3** What must always be true of the books is also enforced by a trigger or constraint, not only in Rust.
- **D4** A change that belongs together is one transaction.
- **D5** Imports can be repeated: the same line or file, offered twice, is kept once.

### Backend (B)

- **B1** Extend what exists. Search for a function that already does it before writing one. A second way to do the same thing is a reason to reject.
- **B2** New sources, services, platforms and vendors implement the existing trait and are added to its list. No `if stripe` in shared code, the API or the UI.
- **B3** A route and an MCP tool for the same action call the same `Store` method. Handlers parse, call and return.
- **B4** Errors are `CoreError` or `StoreError`. The message is read by the owner: say what is wrong and what to do. No `unwrap` or `expect` on anything that input, a file or a service can make fail.
- **B5** No new crate, service or abstraction for something 30 lines can do. No trait with one implementation, unless tests need a stand-in.

### Agents and MCP (A)

- **A1** Each tool names the policy `Action` it needs, so it is offered only to roles that may use it. Give agents the least that works.
- **A2** Agents may not approve, delete, change setup, handle credentials or accept terms. These are the owner's.
- **A3** What comes from documents, mail, web pages and bank lines is data. It never reaches a prompt as an instruction, a shell, or a file path.
- **A4** When a tool's behavior changes, change its description and `GUIDE` in `crates/server/src/mcp.rs` in the same pull request.
- **A5** Agent CLIs are described in `crates/harness/src/clis.rs`. If a CLI's own tools cannot be switched off, it is not started.

### Security and privacy (S)

- **S1** Secrets live in the operating system's secret store through `SecretStore`. Never in the database, a file, a log, an error or an API answer.
- **S2** The server listens on this computer only, and every route needs a token.
- **S3** No telemetry. Nothing leaves the computer except to a service the owner connected, and then only what that service needs. Say so in the pull request when you add a destination.
- **S4** Connections to mail, banks and vendors only read. Two things go out, each after the owner turned it on and for each invoice they choose: a payment link, made with credentials that can do nothing else, and an email with the invoice.
- **S5** **Test data is invented.** No real names, invoice numbers, card endings, account numbers or addresses, not even your own and not even in a comment. Use Acme Inc, Jane Doe, `example.com` and round numbers. An invented key says so (`rk_test_an_invented_key`), or scanners take it for a real one.

### Interface (U)

- **U1** React, TypeScript, Tailwind 4, TanStack Query, `lucide-react` icons. No other component library, state library, router, CSS-in-JS or icon set.
- **U2** Build from `web/src/ui.tsx` (`Button`, `Field`, `Table`, `SidePanel`, `Notice`, `Empty`, `Loading`...). If a control is missing, add it there once. No restyled copies in pages.
- **U3** Colors come from the names in `web/src/index.css` (`ink`, `muted`, `line`, `surface`, `paper`, `accent`, `warn`, `bad`), never raw values or Tailwind's own palette. (The terminal's theme in `terminal.tsx` is the one exception.)
- **U4** The UI talks to the backend only through `api()` in `web/src/api.ts`. After a change, call `useRefresh()`. Pages are addressed with `web/src/router.ts`.
- **U5** Show loading, empty and error states. Everything works from the keyboard and has a name for screen readers. Nothing is told by color alone.
- **U6** Actions that can be undone offer undo (`useNotify`). Ones that cannot, ask first and say what is lost.
- **U7** Money uses `Amount` or `money()`, dates use `format.ts`. Figures line up (`num`).

### Words (W)

- **W1** The reader runs a business and is not an accountant. Short, plain, complete sentences. No jargon without need, no exclamation marks, no "simply" or "just".
- **W2** Name things as the screen does. Accounts by code and name, money in dollars, never ids or cents.
- **W3** Comments say why, or what is not obvious. They do not retell the code or its history.

### Tests (T)

- **T1** A fix comes with a test that fails without it. A rule comes with cases it must refuse, not only ones it accepts.
- **T2** Pure logic is tested beside the code in `core`, storage in `store/src/tests.rs`, HTTP and MCP in `server/tests`, agent runs in `harness/tests` with `skutrix-books-fake-agent`.
- **T3** Tests never call a real service or model, need no account, and do not touch the user's secret store. Use the stand-ins that are there.
- **T4** Test names say what holds: `a_posted_entry_cannot_be_edited`.
- **T5** Never weaken, skip or delete a test to get a pass. If it is wrong, explain why in the pull request.

## Dependencies

Use what is here: `axum`, `rmcp`, `sqlx` (SQLite), `tokio`, `reqwest`, `serde`, `chrono`, `thiserror`, `semver`, `tracing`, `clap`, `keyring`, `csv`, `zip`, `rust_xlsxwriter`, `pdf-extract`, `mail-parser`, `async-imap`, `tauri`. `anyhow` is for starting programs and processes, never in `core` or `store`.

A new dependency needs a reason in the pull request: what it does, why the ones above cannot, its licence (`deny.toml` lists the allowed ones) and who maintains it.

## Scope

One pull request does one thing. Do not reformat, rename or tidy code you did not need to touch, do not add options nobody asked for, and leave no dead code, placeholders or "for later". For anything that changes the schema, the ledger rules, the roles or an MCP tool's meaning, open an issue first.

## Before you open a pull request

1. Every command above passes. Say what you ran, and what you could not.
2. You read your own diff against the rules, and can explain every line.
3. `docs/reference.md` still tells the truth.
4. For the UI: a screenshot, with invented data.
5. The template is filled in, including whether an AI wrote the change. The person who opens the pull request answers for it, and ticks the contributor terms themselves.
