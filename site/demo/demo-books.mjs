// Fills an empty folder with a year of books for a company that does not exist, for screenshots, recordings and
// anyone who wants to look around before trusting the app with their own bank file.
//
// Everything goes in the way it does in real use: the owner sets up and imports, one assistant proposes, another
// reviews. So the books show real reasons, reviews and questions, and nothing here writes to the database itself.

import { spawn } from 'node:child_process'
import { existsSync, readdirSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { createInterface } from 'node:readline'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { invoicePdf, statementPdf } from './pdf.mjs'
import { bankCsv, stripeCsv, year } from './year.mjs'

const root = resolve(dirname(fileURLToPath(import.meta.url)), '../..')
const { values: options, positionals } = parseArgs({ allowPositionals: true, options: { server: { type: 'string' }, open: { type: 'boolean' } } })
const folder = positionals[0] && resolve(positionals[0])
const server = options.server ?? join(root, 'target/debug', process.platform === 'win32' ? 'skutrix-books-server.exe' : 'skutrix-books-server')

function stop(message) {
  console.error(message)
  process.exit(1)
}
if (!folder) stop('Name an empty folder for the demo books: node site/demo/demo-books.mjs <folder> [--open]')
if (existsSync(folder) && readdirSync(folder).length > 0) stop(`${folder} is not empty. Choose a new folder, so that no real books are touched.`)
if (!existsSync(server)) stop(`There is no server at ${server}. Build it first: cargo build -p skutrix-books-server`)

const web = join(root, 'web/dist')
const child = spawn(server, ['--data-dir', folder, 'serve', '--addr', '127.0.0.1:0', '--no-harness', '--show-ui-token', ...(existsSync(web) ? ['--web-dir', web] : [])], { stdio: ['ignore', 'pipe', 'pipe'] })
let log = ''
child.stderr.on('data', (data) => (log += data))
process.on('exit', () => child.kill())

const { base, owner } = await new Promise((done, fail) => {
  const found = {}
  child.once('exit', () => fail(new Error(`The server did not start.\n${log}`)))
  createInterface(child.stdout).on('line', (line) => {
    found.base ??= line.match(/listening on (\S+)/)?.[1]
    found.owner ??= line.match(/^UI token: (\S+)/)?.[1]
    if (found.base && found.owner) done(found)
  })
})

async function send(token, path, body) {
  const answer = await fetch(base + path, {
    method: body === undefined ? 'GET' : 'POST',
    headers: { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2025-06-18' },
    body: body === undefined ? undefined : JSON.stringify(body),
  })
  const text = await answer.text()
  if (!/^[{[]/.test(text)) throw new Error(`${path}: ${text}`)
  const data = JSON.parse(text)
  if (!answer.ok) throw new Error(`${path}: ${data.error ?? answer.status}`)
  return data
}
const api = (path, body) => send(owner, `/api${path}`, body)

/** A tool call, as an assistant makes it. */
async function tool(token, name, args) {
  const { result, error } = await send(token, '/mcp', { jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args } })
  if (error || result.isError) throw new Error(`${name}: ${error?.message ?? result.content[0].text}`)
  return JSON.parse(result.content[0].text)
}

const demo = year(new Date())

// The owner sets up the company and its accounts, and brings in the files.
const company = await api('/companies', { name: 'Acme Inc', entity_type: 'c_corp', tax_basis: 'cash' })
const at = `/companies/${company.id}`
const accounts = new Map((await api(`${at}/accounts`)).map((a) => [a.code, a.id]))
const existing = (code) => ({ account_id: accounts.get(code) })
const stripe = await api(`${at}/platforms`, { feed: 'stripe', clearing: existing('1200'), accounts: { sales: existing('4000'), fees: existing('5000') } })
await api(`${at}/bank-accounts/${stripe.bank_account_id}/import`, { filename: 'stripe-balance.csv', csv_text: stripeCsv(demo.stripe) })

const banks = {}
for (const [key, name, code] of [['checking', 'Business Checking', '1000'], ['card', 'Business Card', '2100']]) {
  const { id } = await api(`${at}/bank-accounts`, { name, institution: 'First Example Bank', ledger_account_id: accounts.get(code) })
  banks[key] = id
  const own = demo.lines.filter((l) => l.account === key)
  await api(`${at}/bank-accounts/${id}/import`, { filename: `${key}.csv`, csv_text: bankCsv(own) })
  const kept = new Map((await api(`${at}/bank-transactions?bank_account_id=${id}&limit=1000`)).map((t) => [t.external_id, t.id]))
  for (const line of own) {
    line.id = kept.get(line.ref)
    if (!line.id) throw new Error(`The line ${line.ref} ${line.text} was not imported.`)
  }
}

const agent = async (role, label) => (await api('/tokens', { role, label })).token
const maker = await agent('maker', 'Categorize bank transactions')
const reviewer = await agent('reviewer', 'Review proposals')

// Invoices arrive. The app's own rules match them to payments, and the maker attaches the ones they leave.
const billed = demo.lines.filter((l) => l.invoice)
let matched = 0
for (const line of billed) {
  const { invoice } = line
  const kept = await api(`${at}/documents`, { filename: `${invoice.vendor.replace(/\W+/g, '-')}-${invoice.number}.pdf`, content_base64: invoicePdf(invoice).toString('base64') })
  if (kept.result !== 'kept') throw new Error(`${kept.filename} was not kept: ${kept.reason}`)
  if (kept.matched.length > 0) matched++
  else await tool(maker, 'attach_document', { document_id: kept.document.id, bank_transaction_id: line.id, note: 'The same vendor, amount and date.' })
}

const approve = (proposal, note) => tool(reviewer, 'approve_proposal', { proposal_id: proposal.id, note })

// A vendor that comes back gets a rule. Once approved, it books the lines it knows.
for (const rule of demo.rules) {
  const proposal = await tool(maker, 'propose_rule', { pattern: rule.pattern, account_id: accounts.get(rule.code), memo: rule.memo, rationale: rule.why })
  await approve(proposal, 'The same vendor and the same purpose every month.')
}

const categorize = (line, code) => tool(maker, 'propose_categorization', { bank_transaction_id: line.id, account_id: accounts.get(code), rationale: line.why })
const booked = new Set((await api(`${at}/proposals?status=posted&limit=1000`)).map((p) => p.bank_transaction_id))
for (const line of demo.lines.filter((l) => !booked.has(l.id) && l.then !== 'leave' && !l.transfer)) {
  const proposal = await categorize(line, line.code)
  if (line.then === 'post') await approve(proposal, 'Checked against the bank’s words and the document.')
  if (line.then === 'ask') {
    const choices = line.ask.choices.map(({ label, code }) => (code === line.code ? { label } : { label, account_id: accounts.get(code) }))
    await tool(reviewer, 'escalate_proposal', { proposal_id: proposal.id, question: line.ask.question, note: line.ask.note, choices })
  }
}

// Paying the card is one payment that both statements show. Once it is booked, the app matches the card's line to it.
for (const line of demo.lines.filter((l) => l.transfer && l.account === 'checking')) {
  await approve(await categorize(line, '2100'), 'The card shows the same payment.')
}

// Every month that is over agrees with the bank. The checking account's statements are read by one assistant and compared
// by another, which reconciles them; the card's balance is entered by hand.
const sum = (lines) => lines.reduce((total, l) => total + l.cents, 0)
let start = demo.lines[0].date.slice(0, 8) + '01'
for (const end of demo.monthEnds) {
  await api(`${at}/bank-accounts/${banks.card}/reconciliation`, { as_of: end, statement_balance_cents: sum(demo.lines.filter((l) => l.account === 'card' && l.date <= end)) })

  const own = demo.lines.filter((l) => l.account === 'checking')
  const lines = own.filter((l) => l.date >= start && l.date <= end).sort((a, b) => a.date.localeCompare(b.date))
  const opening = sum(own.filter((l) => l.date < start))
  const [moneyIn, moneyOut] = [sum(lines.filter((l) => l.cents > 0)), sum(lines.filter((l) => l.cents < 0))]
  const closing = opening + moneyIn + moneyOut
  const paper = { bank: 'First Example Bank', account: 'Business Checking', ending: '4410', start, end, opening, closing, moneyIn, moneyOut, lines }
  const { document } = await api(`${at}/documents`, { filename: `statement-${end}.pdf`, content_base64: statementPdf(paper).toString('base64'), bank_account_id: banks.checking, description: { kind: 'statement' } })
  const reading = await tool(maker, 'propose_statement_reading', {
    document_id: document.id,
    bank_account_id: banks.checking,
    issuer: paper.bank,
    account_ending: paper.ending,
    period_start: start,
    period_end: end,
    opening_cents: opening,
    closing_cents: closing,
    money_in_cents: moneyIn,
    money_out_cents: moneyOut,
    statement_lines: lines.map((l) => ({ date: l.date, description: l.text, amount_cents: l.cents })),
    rationale: `${lines.length} lines, as printed. They lead from the beginning balance to the ending balance.`,
  })
  await approve(reading, 'Compared with the statement line by line.')
  start = new Date(Date.parse(end) + 86400000).toISOString().slice(0, 10)
}
const open = (await api(`${at}/statements`)).filter((s) => s.status !== 'reconciled')
if (open.length > 0) throw new Error(`${open.length} demo statements do not reconcile: ${open[0].summary}`)

const { ok, entries, problem } = await api(`${at}/verify`)
if (!ok) throw new Error(`The demo books do not verify: ${problem}`)
console.log(`Acme Inc has ${entries} entries. The app matched ${matched} of ${billed.length} invoices by itself.\nThe books are in ${folder}`)
if (!options.open) process.exit(0)
console.log(`Open ${base} and connect with this token: ${owner}\nPress Ctrl+C to stop.`)
