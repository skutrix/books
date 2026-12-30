import { useQuery } from '@tanstack/react-query'
import { ArrowLeftRight, ChevronRight, CircleCheck, CloudAlert, FileQuestion, FileText, FileX, Inbox, Landmark, ListTree, PlugZap, Scale, ScanText, ShieldAlert, ShieldCheck, ShoppingBag, EyeOff, Unplug, Upload, type LucideIcon } from 'lucide-react'
import type { ReactNode } from 'react'
import { api, money, type BankAccount, type BankTransaction, type ChainReport, type Company, type DocumentPage, type MissingReport, type PlatformStatus, type Platforms, type ProfitAndLoss, type Proposal, type StatementCheck, type TrialBalanceRow } from '../api'
import { useBooksFolder } from '../booksfolder'
import { count, day } from '../format'
import { portTaken, usePort } from '../port'
import { useReportPeriods, yearName } from '../reportperiods'
import { go, keep } from '../router'
import { Amount, cx, ErrorNote, Loading, PageTitle, Row, Section, State, Table, Td, Two } from '../ui'

type Position = {
  cash_cents: number
  net_income_cents: number
  unposted_lines: number
  unposted_cents: number
  cash_with_unposted_cents: number
  net_income_with_unposted_cents: number
  problems: { kind: string; text: string; page: string }[]
}

/** What a platform's balance means. A zero is only "all paid out" when every line is in the books. */
function platformStanding(p: PlatformStatus | undefined): ReactNode {
  if (!p) return null
  if (p.open_lines > 0) return <span className="text-warn">{count(p.open_lines, 'line is', 'lines are')} not in the books yet</span>
  if (p.clearing_cents > 0) return <span className="text-muted">Owed to you, not paid out yet</span>
  if (p.clearing_cents < 0) return <span className="text-muted">Paid out ahead of its sales</span>
  return <span className="text-muted">{p.first_line || p.last_payout ? 'All paid out' : 'No activity yet'}</span>
}

function Figure({ label, cents, note, open }: { label: string; cents: number | undefined; note?: string | false; open: () => void }) {
  return (
    <button type="button" onClick={open} className="group min-w-0 rounded-md py-1 text-left">
      <span className="block text-muted group-hover:text-ink">{label}</span>
      <span className="num mt-0.5 block truncate text-xl font-semibold">{cents === undefined ? '…' : money(cents)}</span>
      {note && <span className="mt-0.5 block text-xs text-warn">{note}</span>}
    </button>
  )
}

const PROBLEM_ICONS: Record<string, LucideIcon> = { unposted: ArrowLeftRight, statement: Scale, connection: PlugZap, excluded: EyeOff, platform: ShoppingBag, opening: ListTree }

function Todo({ icon: Icon, quiet, children, open }: { icon: LucideIcon; quiet?: boolean; children: ReactNode; open: () => void }) {
  return (
    <li>
      <button type="button" onClick={open} className="group flex w-full items-center gap-3 border-b border-line py-2.5 text-left hover:bg-paper focus-visible:-outline-offset-2">
        <Icon size={17} strokeWidth={1.75} className={cx('shrink-0', quiet ? 'text-muted' : 'text-warn')} aria-hidden />
        <span className="min-w-0 flex-1">{children}</span>
        <ChevronRight size={16} className="shrink-0 text-muted opacity-50 group-hover:opacity-100" aria-hidden />
      </button>
    </li>
  )
}

export function Home({ company }: { company: Company }) {
  const base = `/companies/${company.id}`
  const periods = useReportPeriods(company)
  const { from, to } = periods.data?.year_to_date ?? { from: '', to: '' }
  const balances = useQuery({ queryKey: ['trial-balance', company.id], queryFn: () => api<TrialBalanceRow[]>(`${base}/trial-balance`) })
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`${base}/bank-accounts`) })
  const platforms = useQuery({ queryKey: ['platforms', company.id], queryFn: () => api<Platforms>(`${base}/platforms`) })
  const position = useQuery({ queryKey: ['position', company.id], queryFn: () => api<Position>(`${base}/position`) })
  const year = useQuery({ queryKey: ['profit-and-loss', company.id, from, to], queryFn: () => api<ProfitAndLoss>(`${base}/reports/profit-and-loss?from=${from}&to=${to}`), enabled: from !== '' })
  const proposed = useQuery({ queryKey: ['proposals', company.id, 'proposed'], queryFn: () => api<Proposal[]>(`${base}/proposals?status=proposed&limit=1000`) })
  const escalated = useQuery({ queryKey: ['proposals', company.id, 'escalated'], queryFn: () => api<Proposal[]>(`${base}/proposals?status=escalated&limit=1000`) })
  const missing = useQuery({ queryKey: ['missing-documents', company.id, ''], queryFn: () => api<MissingReport>(`${base}/documents/missing?limit=1`) })
  const documents = useQuery({ queryKey: ['documents', company.id, 'counts'], queryFn: () => api<DocumentPage>(`${base}/documents/page?limit=1`) })
  const statements = useQuery({ queryKey: ['statements', company.id, ''], queryFn: () => api<StatementCheck[]>(`${base}/statements?`) })
  const recent = useQuery({ queryKey: ['bank-transactions', company.id, 'recent'], queryFn: () => api<BankTransaction[]>(`${base}/bank-transactions?limit=8`) })
  const chain = useQuery({ queryKey: ['verify', company.id], queryFn: () => api<ChainReport>(`${base}/verify`) })

  const backupFailed = Boolean(useBooksFolder().data?.backup.last_error)

  const port = usePort().data
  const moved = port !== undefined && portTaken(port)

  const p = position.data
  const balanceOf = new Map((balances.data ?? []).map((r) => [r.account_id, r.balance_cents]))
  const bankList = banks.data ?? []
  const unpostedChange = p ? p.net_income_with_unposted_cents - p.net_income_cents : 0
  const needsLook = documents.data?.counts.needs_look ?? 0
  const unread = documents.data?.counts.unread ?? 0
  const missingCount = missing.data?.count ?? 0
  const decide = escalated.data?.length ?? 0
  const underReview = (proposed.data ?? []).filter((p) => !p.waits_for_document).length
  const quiet = p !== undefined && p.problems.length === 0 && missingCount + needsLook + unread + decide + underReview === 0 && !backupFailed && !moved

  // Nothing has come in yet, so there is nothing to agree with.
  const unused = recent.data?.length === 0 && chain.data?.entries === 0 && quiet
  const firstBank = bankList.find((b) => b.feed === 'bank')

  const follow = (problem: Position['problems'][number]) => {
    const bank = bankList.find((b) => problem.text.includes(b.name))
    if (problem.page === 'settings') go('/settings/connections')
    else if (problem.page === 'bank' && bank) go(`/bank/${bank.id}${problem.kind === 'unposted' || problem.kind === 'excluded' ? '' : '/reconcile'}`)
    else go(`/${problem.page}`)
  }
  const reports = () => {
    keep('reports.period', { preset: 'ytd', from, to })
    go('/reports/profit-and-loss')
  }
  const standing = (bank: BankAccount) => {
    const read = (statements.data ?? []).filter((s) => s.bank_account_id === bank.id)
    if (read.length === 0) return null
    const open = read.filter((s) => s.status !== 'reconciled').length
    if (open > 0) return <State icon={Scale} tone="warn" label={`${count(open, 'statement')} to reconcile`} />
    const last = read.reduce((max, s) => (s.period_end > max ? s.period_end : max), '')
    return <State icon={CircleCheck} tone="good" label={`Reconciled to ${day(last)}`} />
  }

  return (
    <div className="max-w-5xl">
      <PageTitle title="Home">
        {chain.data &&
          (chain.data.ok ? (
            <State icon={ShieldCheck} label={`${chain.data.entries} entries verified`} title="Every posted entry is chained to the one before it. Nothing has been altered or removed." />
          ) : (
            <State icon={ShieldAlert} tone="bad" label="Ledger problem" title={chain.data.problem ?? undefined} />
          ))}
      </PageTitle>
      <div className="space-y-8">
        <ErrorNote error={balances.error ?? periods.error ?? position.error ?? chain.error ?? (chain.data?.ok === false && new Error(`The ledger does not verify: ${chain.data.problem}`))} />

        <div className="grid grid-cols-2 items-start gap-x-8 gap-y-4 border-b border-line pb-6 @3xl:grid-cols-4">
          <Figure label="Cash in bank" cents={p?.cash_cents} note={p !== undefined && p.unposted_lines > 0 && `${money(p.cash_with_unposted_cents)} with unposted lines`} open={() => go('/bank')} />
          <Figure label={`Income this ${yearName(company)}`} cents={year.data?.income.total_cents} open={reports} />
          <Figure label={`Expenses this ${yearName(company)}`} cents={year.data?.expenses.total_cents} open={reports} />
          <Figure
            label={`${(year.data?.net_income_cents ?? 0) < 0 ? 'Net loss' : 'Net income'} this ${yearName(company)}`}
            cents={year.data?.net_income_cents}
            note={unpostedChange !== 0 && `${unpostedChange > 0 ? '+' : ''}${money(unpostedChange)} not posted yet`}
            open={reports}
          />
        </div>

        <Section title="To do">
          {unused ? (
            <ul className="border-t border-line">
              {firstBank ? (
                <>
                  <Todo icon={Upload} open={() => go(`/bank/${firstBank.id}`)}>
                    Bring in your transactions: import your bank’s CSV file
                  </Todo>
                  <Todo icon={FileText} open={() => go(`/bank/${firstBank.id}/reconcile`)}>
                    Or add your bank’s statement PDFs, for an assistant to read
                  </Todo>
                </>
              ) : (
                <Todo icon={Landmark} open={() => go('/bank')}>
                  Add a bank account, then bring in its transactions
                </Todo>
              )}
            </ul>
          ) : quiet ? (
            <p className="flex items-center gap-3 border-y border-line py-3">
              <CircleCheck size={17} strokeWidth={1.75} className="text-accent" aria-hidden />
              All caught up. The books agree with the banks.
            </p>
          ) : p ? (
            <ul className="border-t border-line">
              {decide > 0 && (
                <Todo
                  icon={Inbox}
                  open={() => {
                    keep('review.status', 'escalated')
                    go('/review')
                  }}
                >
                  {count(decide, 'proposal needs', 'proposals need')} your decision
                </Todo>
              )}
              {moved && (
                <Todo icon={Unplug} open={() => go('/assistants/connections')}>
                  Another program is using port {port.chosen}, so assistants cannot connect
                </Todo>
              )}
              {backupFailed && (
                <Todo icon={CloudAlert} open={() => go('/settings/folder')}>
                  The last backup failed
                </Todo>
              )}
              {p.problems.map((problem, i) => (
                <Todo key={i} icon={PROBLEM_ICONS[problem.kind] ?? Scale} quiet={problem.kind === 'excluded'} open={() => follow(problem)}>
                  {problem.kind === 'unposted' && p.unposted_lines > 0 ? <span title={problem.text}>{count(p.unposted_lines, 'bank line is', 'bank lines are')} not in the books yet</span> : problem.text}
                </Todo>
              ))}
              {missingCount > 0 && (
                <Todo icon={FileX} open={() => go('/documents/missing')}>
                  {count(missingCount, 'payment waits', 'payments wait')} for a document <span className="text-muted">· {money(missing.data!.amount_cents)}</span>
                </Todo>
              )}
              {needsLook > 0 && (
                <Todo
                  icon={FileQuestion}
                  open={() => {
                    keep('documents.state', 'needs_look')
                    go('/documents')
                  }}
                >
                  {count(needsLook, 'document needs', 'documents need')} a look
                </Todo>
              )}
              {unread > 0 && (
                <Todo
                  icon={ScanText}
                  open={() => {
                    keep('documents.state', 'unread')
                    go('/documents')
                  }}
                >
                  {count(unread, 'bank statement is', 'bank statements are')} waiting for an assistant to read
                </Todo>
              )}
              {underReview > 0 && (
                <Todo
                  icon={Inbox}
                  quiet
                  open={() => {
                    keep('review.status', 'proposed')
                    go('/review')
                  }}
                >
                  {count(underReview, 'proposal is', 'proposals are')} waiting for an assistant’s review
                </Todo>
              )}
            </ul>
          ) : (
            <Loading rows={3} />
          )}
        </Section>

        <div className="grid items-start gap-x-10 gap-y-8 @3xl:grid-cols-2">
          {bankList.length > 0 && (
            <Section title="Accounts">
              <div className="border-t border-line">
                <Table>
                  {[...bankList.filter((b) => b.feed === 'bank'), ...bankList.filter((b) => b.feed !== 'bank')].map((b) => (
                    <Row key={b.id} open={() => go(b.feed === 'bank' ? `/bank/${b.id}` : '/platforms')}>
                      <Td>
                        <div className="flex items-center gap-3">
                          {b.feed === 'bank' ? <Landmark size={17} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden /> : <ShoppingBag size={17} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />}
                          <div className="min-w-0">
                            <div className="truncate font-medium">{b.name}</div>
                            <div className="text-xs">{b.feed === 'bank' ? standing(b) : platformStanding(platforms.data?.platforms.find((p) => p.bank_account_id === b.id))}</div>
                          </div>
                        </div>
                      </Td>
                      <Td right className="w-32 font-medium">
                        {money(balanceOf.get(b.ledger_account_id) ?? 0)}
                      </Td>
                    </Row>
                  ))}
                </Table>
              </div>
            </Section>
          )}
          {(recent.data ?? []).length > 0 && (
            <Section title="Latest transactions">
              <div className="border-t border-line">
                <Table>
                  {recent.data!.slice(0, 8).map((t) => (
                    <Row key={t.id} open={() => go(t.entry_id !== null ? `/journal/${t.entry_id}` : `/bank/${t.bank_account_id}`)}>
                      <Td className="num w-16 text-muted">{day(t.posted_date)}</Td>
                      <Td>
                        <Two main={t.payee || t.name} />
                      </Td>
                      <Td right className="w-28">
                        <Amount cents={t.amount_cents} signed />
                      </Td>
                    </Row>
                  ))}
                </Table>
              </div>
            </Section>
          )}
        </div>
      </div>
    </div>
  )
}
