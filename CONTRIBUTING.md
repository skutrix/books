# Contributing

Thank you for helping. You do not need to write code: a bank whose file is not understood, an invoice that was not matched, or a sentence that confused you are all worth an issue.

**Never post real financial data.** Not in issues, tests, screenshots or logs.

A PDF from your bank or a vendor cannot be edited safely, and it does not have to be. Skutrix Books reads only the text inside it, so a few lines of that text are enough:

1. Add the PDF to Skutrix Books, open it under Documents and choose **Text**.
2. Copy the heading, two or three lines and the totals into a text editor.
3. Replace every name, address, date, amount and number with an invented one. Keep the order, the spacing and the way dates and negative amounts are written, and let the invented amounts still add up.
4. Paste the result. Never attach the PDF, even with parts blacked out: the text is often still underneath.

## Ideas and bugs

- **Bug, or a bank file that is not read:** open an issue; the form asks for what is needed.
- **Question or idea:** start a discussion.
- **Security problem:** do not open an issue. See [SECURITY.md](SECURITY.md).

Small fixes can come straight as a pull request. For anything that changes the database, the ledger rules, what a role may do, or how a screen works, open an issue first, so that you do not spend a weekend on something that will not be merged.

Good first contributions: a file format for a new source, where a vendor keeps its invoices, or a fixed reader for your bank's statements, which reads them without an assistant. [Architecture](docs/architecture.md#where-new-things-plug-in) shows where each one goes.

## Set up

You need [Rust](https://rustup.rs) (stable), Node.js 24 and pnpm 10. On Windows also the Visual Studio C++ build tools; on Linux the [system libraries Tauri needs](https://tauri.app/start/prerequisites/#linux).

```sh
pnpm install
pnpm dev          # the desktop app, with hot reload
pnpm build        # an installer, under target/release/bundle
```

Without a window, with the UI in your browser:

```sh
pnpm web:build
cargo run -p skutrix-books-server -- --data-dir data serve --web-dir web/dist --show-ui-token
```

Work on invented books in an empty folder, never on your own.

## Before you open a pull request

```sh
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
pnpm --filter web lint
pnpm web:build
```

Read [AGENTS.md](AGENTS.md). It is short, it is for people as much as for AI agents, and reviews are made against its numbered rules. Keep a pull request to one thing. Smaller is merged sooner.

## Using AI

This project is built with the help of AI, and contributions written with AI are welcome on the same terms as any other:

- Say so in the pull request.
- Point your agent at `AGENTS.md`. Claude Code, Codex, Cursor and others read it on their own.
- Read the result before you send it. You answer for it, so you should be able to explain every line.
- Do not let an agent open issues or pull requests, or answer reviews, without you.

Pull requests that nobody seems to have read are closed without a detailed review.

## Contributor terms

Skutrix Books is source-available under the [Functional Source License](LICENSE.md). It belongs to Skutrix Inc, which may also offer it under other terms, including commercial ones. For that to stay possible, every contribution comes with these terms:

1. You keep the copyright to what you contribute.
2. You give Skutrix Inc, its successors and those it assigns its rights to, a perpetual, worldwide, non-exclusive, royalty-free, irrevocable, transferable licence, with the right to sublicense, to use, change, distribute and relicense your contribution under any terms, commercial ones included, and the same for any patent of yours that the contribution would infringe.
3. You wrote the contribution, or have the right to give it on these terms. If your employer has rights to your work, they agreed.
4. Anything in it that is not yours is named in the pull request, with its licence.
5. It comes without warranty.

You accept them by ticking the box in the pull request.
