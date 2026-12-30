// The UI talks to the backend only through this HTTP client.

declare global {
  interface Window {
    /** Set by the desktop shell before the page loads. */
    __SKUTRIX_BOOKS__?: { apiBase: string; token: string }
    /** Asked by the desktop app, see unsaved.ts. */
    __SKUTRIX_BOOKS_UNSAVED__?: () => boolean
  }
}

const DEV_KEY = 'skutrix-books.dev.connection'

export type Connection = { apiBase: string; token: string }

export function getConnection(): Connection | null {
  if (window.__SKUTRIX_BOOKS__) return window.__SKUTRIX_BOOKS__
  const saved = sessionStorage.getItem(DEV_KEY)
  return saved ? (JSON.parse(saved) as Connection) : null
}

/** Browser development only: the desktop shell supplies the connection itself. */
export function setDevConnection(connection: Connection) {
  sessionStorage.setItem(DEV_KEY, JSON.stringify(connection))
}

export class ApiError extends Error {
  status: number
  constructor(status: number, message: string) {
    super(message)
    this.status = status
  }
}

export async function api<T>(path: string, init?: { method?: string; body?: unknown }): Promise<T> {
  const connection = getConnection()
  if (!connection) throw new ApiError(0, 'Not connected to the Skutrix Books backend.')
  const response = await fetch(`${connection.apiBase}/api${path}`, {
    method: init?.method ?? 'GET',
    headers: {
      Authorization: `Bearer ${connection.token}`,
      ...(init?.body === undefined ? {} : { 'Content-Type': 'application/json' }),
    },
    body: init?.body === undefined ? undefined : JSON.stringify(init.body),
  })
  const data = await response.json().catch(() => null)
  // The backend issues a new UI token each time it starts. In a browser tab
  // left open across a restart, go back to the connect form.
  if (response.status === 401 && !window.__SKUTRIX_BOOKS__ && sessionStorage.getItem(DEV_KEY)) {
    sessionStorage.removeItem(DEV_KEY)
    window.location.reload()
  }
  if (!response.ok) throw new ApiError(response.status, data?.error ?? `Request failed (${response.status})`)
  return data as T
}

async function request(path: string, init: RequestInit): Promise<Response> {
  const connection = getConnection()
  if (!connection) throw new ApiError(0, 'Not connected to the Skutrix Books backend.')
  const response = await fetch(`${connection.apiBase}/api${path}`, { ...init, headers: { Authorization: `Bearer ${connection.token}` } })
  if (!response.ok) {
    const data = await response.json().catch(() => null)
    throw new ApiError(response.status, data?.error ?? `Request failed (${response.status})`)
  }
  return response
}

/** An answer that goes on arriving, piece by piece, until `signal` ends it. */
export async function openStream(path: string, signal: AbortSignal): Promise<AsyncIterable<Uint8Array>> {
  const reader = (await request(path, { signal })).body!.getReader()
  return {
    async *[Symbol.asyncIterator]() {
      for (;;) {
        const { done, value } = await reader.read()
        if (done) return
        yield value
      }
    },
  }
}

export const sendText = (path: string, text: string) => request(path, { method: 'POST', body: text })

export type Billing = 'subscription' | 'api_key'

/** An agent CLI, as set up and as found on this computer. */
export type Provider = {
  key: string
  name: string
  can_chat: boolean
  can_browse: boolean
  install_url: string
  /** Whether a chat, too, is charged to an API key found on this computer, as jobs are. */
  key_for_chats: boolean
  models: string[]
  efforts: string[]
  /** The usual environment variable for its API key. */
  key_variable: string
  setting: { billing: Billing; program: string | null; chat_model: string | null; chat_effort: string | null }
  status: { path: string | null; version: string | null; signed_in: boolean | null; plan: string | null; uses_api_key: boolean; key_in_environment: string | null }
}

export type ChatStatus = { state: 'none' | 'running' | 'ended'; cli: string | null; number: number; from: number; to: number; /** The providers with an earlier chat to go on with. */ resumable: string[] }

/** Something an assistant asks the owner in the app, and waits for. */
export type Question = { id: number; question: string; detail: string | null; buttons: string[]; path: string | null; until: { kind: string } | null; by: string }

/** Fetches a file to show or save, with the session's token, which a plain link could not carry. `sent` is JSON the file is made from. */
export async function fetchFile(path: string, sent?: string): Promise<{ blob: Blob; filename: string }> {
  const connection = getConnection()
  if (!connection) throw new ApiError(0, 'Not connected to the Skutrix Books backend.')
  const response = await fetch(`${connection.apiBase}/api${path}`, {
    method: sent === undefined ? 'GET' : 'POST',
    headers: { Authorization: `Bearer ${connection.token}`, ...(sent !== undefined && { 'Content-Type': 'application/json' }) },
    body: sent,
  })
  if (!response.ok) {
    const data = await response.json().catch(() => null)
    throw new ApiError(response.status, data?.error ?? `Could not open the file (${response.status})`)
  }
  return { blob: await response.blob(), filename: decodeURIComponent(response.headers.get('X-Document-Filename') ?? '') || 'document' }
}

/** Makes and fetches an export of the books. */
export async function downloadExport(companyId: number, query: URLSearchParams): Promise<Blob> {
  const connection = getConnection()
  if (!connection) throw new ApiError(0, 'Not connected to the Skutrix Books backend.')
  const response = await fetch(`${connection.apiBase}/api/companies/${companyId}/export?${query}`, { headers: { Authorization: `Bearer ${connection.token}` } })
  if (!response.ok) {
    const data = await response.json().catch(() => null)
    throw new ApiError(response.status, data?.error ?? `Could not export (${response.status})`)
  }
  return response.blob()
}

export type ExportSummary = { from: string; to: string; entries: number; documents: number; document_bytes: number; missing_documents: number; unposted_lines: number }

export type PortStatus = {
  /** Where the app is now. */
  port: number
  /** Where it goes the next time it starts. */
  chosen: number
  usual: number
  desktop: boolean
  /** How a program that starts local MCP servers connects to these books. */
  bridge: { command: string; args: string[] } | null
}

export type BooksFolderStatus = {
  path: string
  synced_by: string | null
  /** Whether the desktop app is there to show folders and ask for them. */
  desktop: boolean
  backup: { folder: string | null; path: string | null; synced_by: string | null; last_at: string | null; last_error: string | null }
}

export type UpdateStatus = {
  version: string
  automatic: boolean
  betas: boolean
  checked_at: string | null
  /** Why the last look did not work. */
  error: string | null
  offer: { version: string; notes: string; page: string } | null
  desktop: boolean
  /** Whether the app can put the offered version in its own place. */
  installs: boolean
}

let opener: ((companyId: number, id: number) => void) | null = null

/** Set by the viewer mounted in the app. */
export function setDocumentOpener(open: typeof opener) {
  opener = open
}

/** Shows a kept document in the viewer, over the current page. */
export async function openDocument(companyId: number, id: number) {
  if (!opener) throw new ApiError(0, 'The document viewer is not ready.')
  opener(companyId, id)
}

/** A record a document can support: exactly one of the two. */
export type EvidenceTarget = { entry_id: number } | { bank_transaction_id: number }

export function base64Of(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onerror = () => reject(new Error(`Could not read ${file.name}`))
    reader.onload = () => resolve(String(reader.result).split(',', 2)[1] ?? '')
    reader.readAsDataURL(file)
  })
}

/** What became of one file that was offered: kept, turned away as a duplicate, or rejected. */
export type IntakeOutcome = {
  filename: string
  result: 'kept' | 'duplicate' | 'rejected'
  reason: string
  /** The document kept, or for a duplicate the one already kept. */
  document: DocumentInfo | null
  /** The records it was attached to, in words. */
  matched: string[]
  /** For a bank statement, what reading it did. */
  statement: string | null
}

/**
 * Offers a file as a document. It is checked, classified and matched; when a record is given, it is attached to that record.
 * `statementOf` is the bank account a file is known to be a statement of.
 */
export async function uploadDocument(companyId: number, file: File, attach?: EvidenceTarget, keepAnyway = false, statementOf?: number) {
  return api<IntakeOutcome>(`/companies/${companyId}/documents`, {
    method: 'POST',
    body: { filename: file.name, content_base64: await base64Of(file), attach, keep_anyway: keepAnyway, note: attach ? 'Attached by the owner' : '', ...(statementOf !== undefined && { bank_account_id: statementOf, description: { kind: 'statement' } }) },
  })
}

export const DOCUMENT_KINDS = ['statement', 'billing_statement', 'invoice', 'receipt', 'contract', 'tax', 'other'] as const

export const KIND_LABELS: Record<string, string> = {
  statement: 'Bank statement',
  billing_statement: 'Vendor statement',
  invoice: 'Invoice',
  receipt: 'Receipt',
  contract: 'Contract',
  tax: 'Tax',
  other: 'Other',
}

/** Where a document stands. */
export const DOCUMENT_STATES: Record<string, { label: string; tone: 'neutral' | 'good' | 'warn' | 'bad'; hint: string }> = {
  matched: { label: 'Matched', tone: 'good', hint: 'Attached to the record it supports.' },
  looking: { label: 'Waiting for a record', tone: 'neutral', hint: 'No record fits it yet. It is tried again as bank lines and entries arrive.' },
  unmatched: { label: 'Unmatched', tone: 'warn', hint: 'No record fits it, and it is no longer tried automatically.' },
  no_charge: { label: 'No charge', tone: 'neutral', hint: 'Nothing was due on it, so there is no payment to attach it to.' },
  needs_look: { label: 'Needs a look', tone: 'warn', hint: 'The rules could not tell what it is.' },
  unread: { label: 'To be read', tone: 'warn', hint: 'A bank statement in a layout the fixed rules do not know. An assistant has to read it.' },
  in_review: { label: 'Being checked', tone: 'neutral', hint: 'An assistant has read this statement. What it read is being checked before any line comes in.' },
  filed: { label: 'Filed', tone: 'neutral', hint: 'A kind of document that supports no single record.' },
  set_aside: { label: 'Set aside', tone: 'neutral', hint: 'Not a financial document. Kept, but out of the way.' },
}

export type DocumentHit = DocumentInfo & { score: number; exact: boolean; snippet: string }

/** `counts` are of all documents by state, `months` and `ids` of the ones found. Only the first part carries `ids`. */
export type DocumentPage = { counts: Record<string, number>; shown_documents: number; months: MonthCount[]; ids: number[]; documents: DocumentHit[] }

export type DocumentCandidate = {
  entry_id: number | null
  bank_transaction_id: number | null
  date: string
  amount_cents: number
  description: string
  strength: 'reference' | 'name' | 'amount'
  why: string
  documents: number
}

export type Rejection = { id: number; filename: string; size_bytes: number; source: string; cause: string; reason: string; document_id: number | null; rejected_by_label: string; rejected_at: string }

export type FetchTargets = { downloads_folder: string; targets: { vendor: string; vendor_id: number | null; site: string; how: string; owner_note: string; entries: MissingDocument[] }[] }

export type DeletedDocument = { id: number; document_id: number; filename: string; note: string; deleted_by_label: string; deleted_at: string }

export type MissingDocument = {
  status: 'uncategorized' | 'waiting' | 'escalated'
  proposal_id: number | null
  bank_transaction_id: number | null
  bank_account_id: number | null
  date: string
  memo: string
  amount_cents: number
  accounts: string
  bank_description: string | null
  possible_documents: number
}

export type MissingReport = { count: number; amount_cents: number; months: MonthCount[]; items: MissingDocument[] }

export type DocumentRule = { id: number; code: string; name: string; type: string; needs_document: boolean; set_by_owner: boolean }

export type DocumentInfo = {
  id: number
  sha256: string
  filename: string
  media_type: string
  size_bytes: number
  /** Where the file is, within the documents folder. */
  stored_path: string
  source: string
  source_detail: string
  added_at: string
  added_by_label: string
  kind: string
  title: string
  counterparty: string
  document_date: string | null
  period_start: string | null
  period_end: string | null
  amount_cents: number | null
  bank_account_id: number | null
  has_text: boolean
  attached_to: number
  financial: 'yes' | 'unclear' | 'no'
  match_until: string | null
  checked_at: string | null
  /** matched, looking, unmatched, needs_look, no_charge, unread, in_review, filed or set_aside. */
  state: string
}

export type DocumentLink = {
  id: number
  entry_id: number | null
  bank_transaction_id: number | null
  target: string
  note: string
  linked_at: string
  linked_by_label: string
  removed_at: string | null
  removed_note: string | null
}

export type DocumentDetail = DocumentInfo & {
  links: DocumentLink[]
  events: { at: string; actor_label: string; action: string; note: string }[]
  text: string | null
}

export type StatementFinding = { kind: string; text: string; effect_cents: number; bank_transaction_id: number | null; entry_id: number | null; proposal_id: number | null }

/** One statement compared with the books right now. */
export type StatementCheck = {
  document_id: number
  filename: string
  bank_account_id: number
  bank_account_name: string
  period_start: string
  period_end: string
  opening_cents: number
  closing_cents: number
  status: 'open' | 'waiting' | 'escalated' | 'reconciled'
  attempts: number
  explanation: string
  expected_closing_cents: number
  ledger_balance_cents: number
  difference_cents: number
  findings: StatementFinding[]
  open_items: StatementFinding[]
  summary: string
}

/** What reading a statement into a bank account did. */
export type StatementOutcome = {
  bank_account_id: number
  period_start: string
  period_end: string
  opening_cents: number
  closing_cents: number
  lines: number
  already_in_books: number
  imported: number
  details_added: number
  not_on_statement: BankTransaction[]
  reconciliation: { statement_date: string } | null
  reconciliation_note: string
  check: StatementCheck
}

export type Company = {
  id: number
  name: string
  entity_type: string
  tax_basis: string
  locked_through: string | null
  legal_name: string
  tax_id: string
  state: string
  address: string
  fiscal_year_end_month: number
}

export type AccountType = 'asset' | 'liability' | 'equity' | 'income' | 'expense'

/** What an asset or liability account holds, for the ones whose lines come from a bank. */
export type AccountSubtype = 'bank' | 'credit_card'

export type Account = { id: number; code: string; name: string; type: AccountType; subtype: AccountSubtype | null; is_active: boolean }

export type BankAccount = {
 id: number; name: string; institution: string; ledger_account_id: number; feed: string; connected: boolean }

export type BankTransaction = {
  /** How many documents support this record. */
  documents: number
  id: number
  bank_account_id: number
  posted_date: string
  amount_cents: number
  description: string
  /** Who it was with, from the bank's statement, once one covering the line has been read. */
  details: string | null
  status: 'uncategorized' | 'pending' | 'posted' | 'matched' | 'excluded'
  /** Why the line is kept out of the books, when it is. */
  excluded_reason: string | null
  /** What to call the line: the merchant where the bank's description names nobody. */
  name: string
  /** Who the money went to or came from; empty when unknown. */
  payee: string
  /** The accounts it is booked or proposed against. */
  category: string | null
  /** The entry it was linked to until the link was removed, while it is still unbooked. */
  unlinked_entry_id: number | null
  proposal_id: number | null
  entry_id: number | null
}

/** A part of one bank account's lines, with how many there are in each view. */
export type BankLines = {
  review: number
  posted: number
  excluded: number
  shown_lines: number
  shown_total_cents: number
  months: MonthCount[]
  lines: BankTransaction[]
}

export type AccountConnection = {
  credential_hint: string
  credential_warning: string | null
  auto_sync: boolean
  connected_at: string
  last_attempt_at: string | null
  last_success_at: string | null
  last_error: string | null
  remote_balance_cents: number | null
  expected_balance_cents: number | null
}

export type SyncSummary = ImportSummary & {
  remote_balance_cents: number | null
  expected_balance_cents: number | null
  difference_cents: number | null
}

export type CredentialField = { name: string; label: string; placeholder: string; secret: boolean; multiline: boolean }

/** A service an account can be connected to, as its connector describes it. */
export type ApiDescription = { service: string; summary: string; steps: string[]; fields: CredentialField[]; reports_balance: boolean }

/** A kind of imported account: how its files are read and, where there is one, how it is connected. */
export type Source = {
  feed: string
  label: string
  file_kind: string
  file_help: string
  account_help: string
  suggested_name: string | null
  suggested_institution: string | null
  sign_can_be_inverted: boolean
  api: ApiDescription | null
}

export type AccountDraft = { code: string; name: string; type: AccountType; subtype?: AccountSubtype | null }

/** An account the owner picked for a platform: one that exists, or one to make. */
export type AccountChoice = { account_id: number } | { new_account: AccountDraft }

/** A platform that can be added, and what it needs to know, as the server describes it. */
export type PlatformOffer = {
  feed: string
  name: string
  about: string
  /** The clearing account first. `optional` says what happens when none is chosen. */
  accounts: { role: string; label: string; help: string; types: AccountType[]; optional: string | null; suggested: AccountChoice | null; new_account: AccountDraft }[]
  options: { key: string; label: string; help: string; choices: [string, string][] }[]
  start_date: string | null
  already_booked: { entries: number; cents: number; through: string } | null
}

export type PlatformStatus = {
  bank_account_id: number
  feed: string
  name: string
  clearing_account_id: number
  set_up: boolean
  accounts: Record<string, number>
  options: Record<string, string>
  start_date: string | null
  /** What the platform owes, as the books have it. */
  clearing_cents: number
  /** What was imported, by kind of line. */
  totals: Record<string, number>
  first_line: string | null
  last_line: string | null
  open_lines: number
  last_payout: { entry_id: number; date: string; amount_cents: number } | null
  paid_out_cents: number
  connection: AccountConnection | null
}

export type Platforms = { platforms: PlatformStatus[]; offers: PlatformOffer[] }

export type VendorCheck = { listed: number; kept: number; matched: number; already_kept: number; turned_away: number }

export type Vendor = {
  id: number
  name: string
  names: string[]
  website: string
  instructions: string
  account_id: number | null
  entries: number
  spent_cents: number
  spent_year_cents: number
  last_date: string | null
  missing: number
  connection: {
    service: string
    credential_hint: string
    credential_warning: string | null
    auto_check: boolean
    last_success_at: string | null
    last_error: string | null
    last_summary: VendorCheck | null
  } | null
}

export type VendorPageData = Vendor & { history: { id: number; seq: number; entry_date: string; memo: string; accounts: string; amount_cents: number; documents: number }[] }

/** Someone the books name often who is not in the vendor list. */
export type VendorSuggestion = { name: string; names: string[]; website: string; instructions: string; account_id: number | null; entries: number; spent_cents: number }

export type Vendors = { vendors: Vendor[]; suggestions: VendorSuggestion[] }

/** A service that hands out a vendor's documents. `vendors` are the names it is offered for. */
export type VendorService = { service: string; vendors: string[]; api: ApiDescription }

export type RegisterLine = {
  entry_id: number
  seq: number
  entry_date: string
  memo: string
  payee: string
  line_memo: string
  amount_cents: number
  other_accounts: string
  bank_text: string | null
  reverses_entry_id: number | null
  reversed_by_entry_id: number | null
  documents: number
  balance_cents: number
}

/** How many of a list's records fall in a month, such as 2026-11. */
export type MonthCount = { month: string; lines: number }

export type AccountRegister = {
  account: Account
  balance_cents: number
  all_lines: number
  shown_lines: number
  shown_total_cents: number
  shown_debits_cents: number
  shown_credits_cents: number
  months: MonthCount[]
  lines: RegisterLine[]
}

export type MatchCandidate = {
  entry_id: number
  seq: number
  entry_date: string
  memo: string
  amount_cents: number
  days_apart: number
  other_accounts: string
}

export type Reconciliation = {
  id: number
  statement_date: string
  statement_balance_cents: number
  ledger_balance_cents: number
  note: string
  recorded_by_label: string
  recorded_at: string
}

export type ReconciliationReport = {
  as_of: string
  ledger_balance_cents: number
  in_books_not_at_bank: { entry_id: number; seq: number; entry_date: string; memo: string; amount_cents: number }[]
  in_books_not_at_bank_cents: number
  at_bank_not_in_books: BankTransaction[]
  at_bank_not_in_books_cents: number
  expected_statement_cents: number
  statement_balance_cents: number | null
  difference_cents: number | null
  imported_from: string | null
  imported_through: string | null
  last_recorded: Reconciliation | null
}

export type EntryLine = { account_id: number; amount_cents: number; memo?: string }

/** A line of a bank statement as an assistant read it. */
export type ReadLine = { date: string; description: string; amount_cents: number }

export type StatementReading = {
  document_id: number
  bank_account_id: number
  issuer: string
  period_start: string
  period_end: string
  opening_cents: number
  closing_cents: number
}

export type ProposalStatus = 'proposed' | 'posted' | 'rejected' | 'escalated' | 'withdrawn'

export type Proposal = {
  id: number
  kind: 'journal_entry' | 'rule' | 'account' | 'journal_batch' | 'statement_reading'
  status: ProposalStatus
  payload: {
    entry_date?: string
    memo?: string
    /** Of an entry. A statement's reading has lines of its own: see `readLines`. */
    lines?: EntryLine[]
    pattern?: string
    account_id?: number
    code?: string
    name?: string
    type?: AccountType
    subtype?: AccountSubtype
    source?: string
    entries?: { entry_date: string; memo?: string; lines: EntryLine[] }[]
    /** The receipt of an expense that no bank line stands behind. */
    document_id?: number
  } & Partial<StatementReading>
  rationale: string
  bank_transaction_id: number | null
  origin_rule_id: number | null
  revision: number
  proposed_by_label: string
  proposed_by_role: string
  proposed_at: string
  review_note: string | null
  result_entry_id: number | null
  /** An expense whose invoice or receipt is not attached yet. Only the owner may post it so. */
  waits_for_document: boolean
  /** The statement a reading is of. */
  document_id: number | null
  /** What the reviewer asks the owner, and the answers to pick from. */
  question: string | null
  choices: { label: string; account_id?: number; send_back?: boolean }[] | null
}

/** The lines of a statement's reading. */
export const readLines = (p: Proposal) => (p.kind === 'statement_reading' ? ((p.payload.lines ?? []) as unknown as ReadLine[]) : [])

export type ProposalEvent = { id: number; at: string; actor_label: string; actor_role: string; action: string; note: string }

export type ProposalDetail = Proposal & {
  events: ProposalEvent[]
  bank_transaction: BankTransaction | null
  /** The account a bank line would be booked to, when the owner can choose another. */
  category_account_id: number | null
  /** For a statement's reading, what fixed rules can say about it. */
  reading: { filename: string; bank_account_name: string; card: boolean; lines: number; money_in_cents: number; money_out_cents: number; unused_amounts: number[] } | null
}

export type JournalEntry = {
  /** How many documents support this record. */
  documents: number
  id: number
  seq: number
  entry_date: string
  memo: string
  proposal_id: number | null
  reverses_entry_id: number | null
  reversed_by_entry_id: number | null
  lines: { line_no: number; account_id: number; account_code: string; account_name: string; amount_cents: number; memo: string }[]
}

export type JournalPage = { all_entries: number; shown_entries: number; months: MonthCount[]; entries: JournalEntry[] }

export type TrialBalanceRow = { account_id: number; code: string; name: string; type: AccountType; balance_cents: number }

export type Span = { from: string; to: string }
/** By the company's fiscal year. */
export type ReportPeriods = { year_to_date: Span; quarter_to_date: Span; month_to_date: Span; last_year: Span }

export type ReportLine = { account_id: number | null; code: string; name: string; amount_cents: number }
export type ReportSection = { lines: ReportLine[]; total_cents: number }
export type ProfitAndLoss = { from: string | null; to: string | null; income: ReportSection; expenses: ReportSection; net_income_cents: number }
export type BalanceSheet = {
  as_of: string
  assets: ReportSection
  liabilities: ReportSection
  equity: ReportSection
  liabilities_and_equity_cents: number
  balanced: boolean
}

export type Rule = { id: number; pattern: string; account_id: number; memo: string; is_active: boolean }

export type ChainReport = { entries: number; ok: boolean; problem: string | null }

export type ImportSummary = {
  rows_in_file: number
  new_transactions: number
  duplicates_skipped: number
  matched: number
  auto_posted: number
  uncategorized: number
}

export type JobRun = {
  id: number
  job_key: string
  role: string
  trigger: 'manual' | 'auto' | 'requested'
  status: 'queued' | 'running' | 'succeeded' | 'failed' | 'timed_out'
  cli: string
  model: string | null
  effort: string | null
  queued_at: string
  started_at: string | null
  finished_at: string | null
  work_before: number | null
  work_after: number | null
  summary: string | null
  error: string | null
  transcript?: string | null
}

export type JobSetting = { auto: boolean; cli: string; model: string | null; effort: string | null; cooldown_minutes: number; timeout_minutes: number }

export type JobOverview = {
  key: string
  role: string
  title: string
  description: string
  setting: JobSetting
  pending_work: number
  active_run: JobRun | null
  last_run: JobRun | null
  paused_after_failures: boolean
  /** A job that drives your browser: started by hand only. */
  needs_browser: boolean
}

export type TokenInfo = {
  id: number
  role: string
  label: string
  kind: 'connection' | 'run' | 'app' | 'system'
  status: 'active' | 'revoked' | 'expired'
  created_at: string
  expires_at: string | null
  revoked_at: string | null
  last_used_at: string | null
  proposals: number
  reviews: number
}

export type IssuedToken = { id: number; token: string; role: string; label: string }

export type Customer = {
  id: number
  name: string
  names: string[]
  email: string
  phone: string
  address: string
  tax_id: string
  terms_days: number | null
  tax_exempt: boolean
  note: string
  is_active: boolean
  invoices: number
  invoiced_cents: number
  owed_cents: number
  /** What the customer paid beyond their invoices. */
  credit_cents: number
}

export type Product = { id: number; name: string; description: string; unit_price_cents: number; account_id: number | null; tax_rate_id: number | null; tax_category: string | null; is_active: boolean }

/** `rate_ppm` is in parts per million: 88750 is 8.875%. */
export type TaxRate = { id: number; name: string; rate_ppm: number; is_active: boolean }

/** For each tax category whether it is taxed in a state. Null where the owner has not said. */
export type Taxed = Record<string, boolean | null>

/** Where sales tax rates can be looked up, and what the owner chose and answered for each state. */
export type SalesTaxSetup = {
  providers: { id: string; name: string; states: string[]; about: string; website: string; taxed: string }[]
  /** The states at least one of them covers. */
  states: { code: string; name: string }[]
  chosen: { state: string; provider: string; taxed: Taxed; notes: Record<string, string> }[]
  categories: { id: string; label: string }[]
}

/** Where a customer is taxed. `state` is null when it is not one the owner added. `key` changes when the rate has to be looked up anew. */
export type SalesTaxOffer = { state: { code: string; name: string } | null; source: string | null; problem: string | null; key: string | null; taxed: Taxed; notes: Record<string, string> }

export type TaxAnswer = {
  /** "Springfield, CA" */
  place: string
  source: string
  rate_ppm: number
  matched: 'address' | 'zip_plus4' | 'zip'
  parts: { name: string; rate_ppm: number }[]
  /** What to check, in words for the owner. */
  notes: string[]
}

export type InvoiceSettings = {
  name: string
  address: string
  contact: string
  tax_id: string
  logo_id: number | null
  color: string
  payment_instructions: string
  footer: string
  terms_days: number
  prefix: string
  first_number: number
  receivable_account_id: number | null
  sales_account_id: number | null
  tax_account_id: number | null
  credits_account_id: number | null
}

export type InvoiceAccountKey = 'receivable_account_id' | 'sales_account_id' | 'tax_account_id' | 'credits_account_id'

export type InvoiceSetup = {
  settings: InvoiceSettings
  /** False until the owner has saved them once. */
  saved: boolean
  accounts: { key: InvoiceAccountKey; label: string; help: string; types: AccountType[]; account_id: number | null; new_name: string }[]
  next_number: string
  /** Whether an invoice has a number already, after which the first one stays. */
  numbered: boolean
}

export type InvoiceState = 'draft' | 'unpaid' | 'part_paid' | 'paid' | 'credited' | 'void'

export type Invoice = {
  id: number
  number: string | null
  customer_id: number
  customer: string
  issue_date: string
  due_date: string
  reference: string
  total_cents: number
  paid_cents: number
  credited_cents: number
  owed_cents: number
  state: InvoiceState
  days_late: number
}

export type InvoiceList = { all_invoices: number; shown_invoices: number; months: MonthCount[]; invoices: Invoice[] }

/** `quantity` is in thousandths: 1500 is one and a half. */
export type InvoiceLine = {
  id: number
  product_id: number | null
  description: string
  quantity: number
  unit_price_cents: number
  amount_cents: number
  account_id: number | null
  tax_rate_id: number | null
  tax_name: string | null
  tax_ppm: number | null
  tax_category: string | null
  /** Whether the app settled the tax, and not a person. */
  tax_auto: boolean
  /** Why the tax is not settled yet. Until it is, the invoice cannot be issued. */
  tax_open: string | null
  credited_cents: number
}

export type InvoiceDraft = {
  customer_id: number
  issue_date: string
  due_date: string | null
  reference: string
  note: string
  lines: { product_id: number | null; description: string; quantity: number; unit_price_cents: number | null; account_id: number | null; tax_rate_id: number | null; tax_auto: boolean; tax_category: string | null }[]
}

export type InvoicePayment = {
  id: number
  customer_id: number
  kind: 'received' | 'credit' | 'refund'
  date: string
  amount_cents: number
  note: string
  entry_id: number
  seq: number
  from_bank: boolean
  recorded_by: string
  invoices: { invoice_id: number; number: string; amount_cents: number }[]
}

export type CreditNote = { id: number; number: string; issue_date: string; reason: string; total_cents: number; excess_cents: number; entry_id: number | null; voided_at: string | null; void_reason: string | null }

/** Why a deposit and an invoice may belong together: the bank's words hold the number or the name, or only the amount is the same. */
export type InvoiceHint = 'number' | 'name' | 'amount' | 'other'

export type InvoicePageData = Invoice & {
  note: string
  net_cents: number
  tax_cents: number
  taxes: { name: string; rate_ppm: number; base_cents: number; tax_cents: number }[]
  lines: InvoiceLine[]
  basis: 'cash' | 'accrual' | null
  entry_id: number | null
  created_by: string
  created_at: string
  issued_by: string | null
  issued_at: string | null
  voided_by: string | null
  voided_at: string | null
  void_reason: string | null
  payments: InvoicePayment[]
  credit_notes: CreditNote[]
  customer_credit_cents: number
  /** The link it can be paid with, while it is owed. */
  pay_link: { service: string; url: string; amount_cents: number; created_at: string } | null
  /** Every time it was sent by email, newest first. */
  emails: InvoiceEmail[]
  /** Why no link could be made, right after issuing with one. */
  pay_link_problem?: string
  deposits: { bank_transaction_id: number; bank_account: string; posted_date: string; amount_cents: number; description: string; why: InvoiceHint }[]
}

export type InvoiceEmail = { sender: string; recipients: string; subject: string; body: string; sent_by: string; sent_at: string }

/** An email about an invoice, before the owner changed anything in it. */
export type InvoiceLetter = { to: string; subject: string; body: string; pay_line: string | null }

/** From which mailbox invoices are sent, and the ones that could. */
export type SendingSetup = {
  sending: { mailbox_id: number; address: string; host: string; port: number } | null
  mailboxes: { mailbox_id: number; address: string; host: string; port: number }[]
}

/** Whether customers can pay invoices through a payment service. `accounts` are those that such payments can arrive in. */
export type PaySetup = {
  connection: { bank_account_id: number; bank_account: string; credential_hint: string; connected_at: string } | null
  accounts: { bank_account_id: number; name: string; api: ApiDescription }[]
  services: string[]
}

export type CustomerPageData = { customer: Customer; invoices: Invoice[]; payments: InvoicePayment[] }

type Aging = { not_due_cents: number; days_1_30_cents: number; days_31_60_cents: number; days_61_90_cents: number; over_90_cents: number }

export type Owed = {
  total_cents: number
  overdue_cents: number
  aging: Aging
  customers: { customer_id: number; customer: string; owed_cents: number; overdue_cents: number; aging: Aging; credit_cents: number }[]
  receivable: { account_id: number; account: string; ledger_cents: number; invoices_cents: number; difference_cents: number }[]
}

export function money(cents: number): string {
  const text = (Math.abs(cents) / 100).toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })
  return cents < 0 ? `-$${text}` : `$${text}`
}
