import { useMutation, useQuery } from '@tanstack/react-query'
import { BookOpen, Check, CircleCheck, CircleX, FileText, FileX, Hourglass, Inbox, Send, TriangleAlert, X, type LucideIcon } from 'lucide-react'
import { useState } from 'react'
import { answers, OTHER_ACCOUNT, OWN_WORDS, QuestionForm } from '../answer'
import { api, money, readLines, type Account, type Company, type Proposal, type ProposalDetail, type ProposalStatus } from '../api'
import { kindLabel } from '../chart'
import { Evidence } from '../evidence'
import { count, day, period, when } from '../format'
import { useRefresh } from '../refresh'
import { go, useKept } from '../router'
import { StatementRows, useStatements } from '../statements'
import { useNotify } from '../undo'
import { Amount, Button, Empty, ErrorNote, Facts, Fold, IconButton, Input, Loading, Notice, PageTitle, plainFirstLine, Prose, Row, Section, SidePanel, State, Table, Tabs, Td, Textarea, Two } from '../ui'

const FILTERS: { id: ProposalStatus; label: string; empty: string }[] = [
  { id: 'escalated', label: 'Needs you', empty: 'Nothing needs your decision.' },
  { id: 'proposed', label: 'With reviewer', empty: 'Nothing is waiting for review.' },
  { id: 'posted', label: 'Posted', empty: 'Nothing has been posted from a proposal yet.' },
  { id: 'rejected', label: 'Rejected', empty: 'Nothing has been rejected.' },
]

const STATUS: Record<ProposalStatus, { label: string; tone: 'neutral' | 'good' | 'warn' | 'bad'; icon: LucideIcon }> = {
  escalated: { label: 'Needs your decision', tone: 'warn', icon: TriangleAlert },
  proposed: { label: 'With reviewer', tone: 'neutral', icon: Hourglass },
  posted: { label: 'Posted', tone: 'good', icon: CircleCheck },
  rejected: { label: 'Rejected', tone: 'bad', icon: CircleX },
  withdrawn: { label: 'Withdrawn', tone: 'neutral', icon: CircleX },
}

/** An expense that lacks its invoice or receipt is not with the reviewer yet. */
const WAITS = { label: 'Waiting for its document', tone: 'neutral', icon: FileX } as const

type Line = { account_id: number; amount_cents: number }
type Accounts = Map<number, Account>

const debits = (lines: Line[]) => lines.reduce((sum, l) => sum + Math.max(l.amount_cents, 0), 0)

function summary(p: Proposal, accounts: Accounts): string {
  if (p.kind === 'account') return `New account: ${p.payload.code} ${p.payload.name}`
  if (p.kind === 'journal_batch') return `${count(p.payload.entries?.length ?? 0, 'entry', 'entries')} from ${p.payload.source}`
  if (p.kind === 'rule') return `Rule: “${p.payload.pattern}” → ${accounts.get(p.payload.account_id ?? 0)?.name ?? 'account'}`
  if (p.kind === 'statement_reading') return `Statement of ${p.payload.issuer}, ${period(p.payload.period_start ?? '', p.payload.period_end ?? '')}`
  return p.payload.memo || 'Journal entry'
}

function size(p: Proposal): number | null {
  if (p.kind === 'journal_entry' && p.payload.lines) return debits(p.payload.lines)
  if (p.kind === 'journal_batch' && p.payload.entries) return p.payload.entries.reduce((sum, e) => sum + debits(e.lines), 0)
  return null
}

/** Lines of an entry: what each account gains on the debit side, and on the credit side. */
function Lines({ lines, accounts }: { lines: Line[]; accounts: Accounts }) {
  return (
    <table className="w-full border-separate border-spacing-0">
      <thead>
        <tr className="text-xs text-muted">
          <th className="pb-1 text-left font-medium">Account</th>
          <th className="w-22 pb-1 text-right font-medium">Debit</th>
          <th className="w-22 pb-1 text-right font-medium">Credit</th>
        </tr>
      </thead>
      <tbody>
        {lines.map((line, i) => {
          const account = accounts.get(line.account_id)
          return (
            <tr key={i} className="align-top">
              <td className="border-t border-line py-1.5 pr-2">{account ? `${account.code} ${account.name}` : `Account ${line.account_id}`}</td>
              <td className="num border-t border-line py-1.5 text-right">{line.amount_cents > 0 && money(line.amount_cents)}</td>
              <td className="num border-t border-line py-1.5 text-right">{line.amount_cents < 0 && money(-line.amount_cents)}</td>
            </tr>
          )
        })}
      </tbody>
    </table>
  )
}

function Batch({ entries, accounts }: { entries: NonNullable<Proposal['payload']['entries']>; accounts: Accounts }) {
  const sorted = [...entries].sort((a, b) => a.entry_date.localeCompare(b.entry_date))
  const totals = new Map<number, number>()
  for (const line of entries.flatMap((e) => e.lines)) totals.set(line.account_id, (totals.get(line.account_id) ?? 0) + line.amount_cents)
  const code = (id: number) => accounts.get(id)?.code ?? ''
  const net = [...totals.entries()].sort((a, b) => code(a[0]).localeCompare(code(b[0]))).map(([account_id, amount_cents]) => ({ account_id, amount_cents }))
  return (
    <div className="space-y-3">
      <p className="text-muted">
        {sorted.length > 0 && period(sorted[0].entry_date, sorted[sorted.length - 1].entry_date)}. They post together or not at all. Net effect:
      </p>
      <Lines lines={net} accounts={accounts} />
      <Fold title={`All ${entries.length} entries`}>
        <ul>
          {sorted.map((e, i) => (
            <li key={i} className="border-t border-line py-2">
              <div className="mb-1 flex justify-between gap-3">
                <span className="font-medium">{e.memo}</span>
                <span className="num shrink-0 text-muted">{day(e.entry_date)}</span>
              </div>
              {e.lines.map((l, j) => (
                <div key={j} className="flex justify-between gap-3 text-xs text-muted">
                  <span className={l.amount_cents < 0 ? 'pl-4' : ''}>{accounts.get(l.account_id)?.name ?? `Account ${l.account_id}`}</span>
                  <span className="num">{money(l.amount_cents)}</span>
                </div>
              ))}
            </li>
          ))}
        </ul>
      </Fold>
    </div>
  )
}

/** What an assistant read from a statement, to hold beside the statement itself. */
function Reading({ p }: { p: ProposalDetail }) {
  const { reading, payload } = p
  if (!reading) return null
  const balance = (cents: number | undefined) => <span className="num">{money(cents ?? 0)}</span>
  return (
    <div className="space-y-3">
      <Facts
        items={[
          ['Account', reading.bank_account_name],
          [reading.card ? 'Balance before' : 'Opens at', balance(payload.opening_cents)],
          ['Money in', balance(reading.money_in_cents)],
          ['Money out', balance(reading.money_out_cents)],
          [reading.card ? 'Balance after' : 'Closes at', balance(payload.closing_cents)],
        ]}
      />
      {reading.card && <p className="text-xs text-muted">On a card, a negative balance is what you owe.</p>}
      {reading.unused_amounts.length > 0 && (
        <Notice>
          The statement also prints {reading.unused_amounts.slice(0, 8).map((cents) => money(cents)).join(', ')}
          {reading.unused_amounts.length > 8 && ` and ${reading.unused_amounts.length - 8} more`}. These may be subtotals, or lines that were left out.
        </Notice>
      )}
      <Button icon={FileText} onClick={() => go(`/documents/${p.document_id}`)}>
        Open the statement
      </Button>
      <Fold title={count(reading.lines, 'line')} open>
        <Table>
          {readLines(p).map((line, i) => (
            <Row key={i}>
              <Td className="num w-16 text-muted">{day(line.date)}</Td>
              <Td>{line.description}</Td>
              <Td right className="w-24">
                <Amount cents={line.amount_cents} signed />
              </Td>
            </Row>
          ))}
        </Table>
      </Fold>
    </div>
  )
}

function Detail({ company, id, accounts, close, done }: { company: Company; id: number; accounts: Accounts; close: () => void; done: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [note, setNote] = useState('')
  const detail = useQuery({ queryKey: ['proposal', id], queryFn: () => api<ProposalDetail>(`/proposals/${id}`) })
  const [picked, setPicked] = useState<string | null>(null)
  const [other, setOther] = useState<number | null>(null)
  const act = useMutation({
    mutationFn: ({ action, ...body }: { action: 'approve' | 'reject' | 'answer'; choice?: number; account_id?: number }) => api<ProposalDetail>(`/proposals/${id}/${action}`, { method: 'POST', body: { note, ...body } }),
    onSuccess: (after, { action }) => {
      notify(action === 'reject' ? `Proposal #${id} is rejected.` : after.status === 'posted' ? after.kind === 'statement_reading' ? 'The statement is approved and its lines are imported.' : `Proposal #${id} is approved and posted.` : `Your answer to #${id} is with the assistants.`)
      done()
    },
    onSettled: refresh,
  })
  const p = detail.data
  if (!p)
    return (
      <SidePanel title={`Proposal #${id}`} close={close}>
        {detail.error ? <ErrorNote error={detail.error} /> : <Loading />}
      </SidePanel>
    )
  const status = p.waits_for_document && p.status === 'proposed' ? WAITS : STATUS[p.status]
  const line = p.bank_transaction
  const asked = p.status === 'escalated'
  const chart = [...accounts.values()]
  const options = asked ? answers(p, chart) : []
  const answer = options.find((o) => o.key === picked)
  const account = picked === OTHER_ACCOUNT ? (other ?? undefined) : answer?.account
  const ready = answer && (picked === OTHER_ACCOUNT ? other !== null : picked !== OWN_WORDS || note.trim() !== '')
  // The entry as the chosen answer would post it.
  const reading = p.kind === 'statement_reading'
  const lines = p.payload.lines?.map((l) => (account !== undefined && l.account_id === p.category_account_id ? { ...l, account_id: account } : l))
  return (
    <SidePanel
      title={summary(p, accounts)}
      subtitle={`#${p.id} · ${p.proposed_by_label}${p.revision > 0 ? ` · revised ${p.revision}×` : ''}`}
      close={close}
      actions={p.result_entry_id !== null && <IconButton icon={BookOpen} label="Open the posted entry" onClick={() => go(`/journal/${p.result_entry_id}`)} />}
      footer={
        (p.status === 'proposed' || asked) && (
          <div className="space-y-2">
            <ErrorNote error={act.error} />
            {picked === OWN_WORDS ? (
              <Textarea className="!h-20" placeholder="Your answer" aria-label="Your answer" value={note} onChange={(e) => setNote(e.target.value)} autoFocus />
            ) : (
              <Input placeholder="Note (required to reject)" aria-label="Note" value={note} onChange={(e) => setNote(e.target.value)} />
            )}
            <div className="flex gap-2">
              {asked ? (
                <Button
                  variant="primary"
                  icon={answer?.sendsBack ? Send : Check}
                  busy={act.isPending && act.variables.action !== 'reject'}
                  disabled={act.isPending || !ready}
                  title={answer ? undefined : 'Choose an answer above first'}
                  onClick={() => answer && act.mutate(answer.choice !== undefined ? { action: 'answer', choice: answer.choice } : { action: answer.does, account_id: account })}
                >
                  {answer?.sendsBack ? 'Send answer' : reading ? 'Answer and import' : 'Answer and post'}
                </Button>
              ) : (
                <Button variant={p.waits_for_document ? undefined : 'primary'} icon={Check} busy={act.isPending && act.variables.action === 'approve'} disabled={act.isPending} onClick={() => act.mutate({ action: 'approve' })}>
                  {reading ? 'Approve and import' : p.waits_for_document ? 'Post without a document' : 'Approve and post'}
                </Button>
              )}
              <Button variant="danger" icon={X} busy={act.isPending && act.variables.action === 'reject'} disabled={act.isPending || !note.trim()} onClick={() => act.mutate({ action: 'reject' })}>
                Reject
              </Button>
            </div>
          </div>
        )
      }
    >
      <State {...status} />
      {line && (
        <div className="flex items-start justify-between gap-3 rounded-md bg-paper px-3 py-2">
          <div className="min-w-0">
            <div>{[line.description, line.details].filter(Boolean).join(' · ')}</div>
            <div className="text-xs text-muted">Bank line · {day(line.posted_date)}</div>
          </div>
          <span className="font-medium">
            <Amount cents={line.amount_cents} signed />
          </span>
        </div>
      )}
      {p.waits_for_document && <Notice>This expense has no invoice or receipt yet. The reviewer posts it only once one is attached. You can post it without.</Notice>}
      {asked && <QuestionForm p={p} accounts={chart} options={options} picked={picked} pick={setPicked} other={other} setOther={setOther} />}
      {p.kind === 'journal_entry' && lines && (
        <div>
          {p.payload.entry_date && p.payload.entry_date !== line?.posted_date && <p className="mb-2 text-muted">Dated {day(p.payload.entry_date)}</p>}
          <Lines lines={lines} accounts={accounts} />
        </div>
      )}
      {reading && <Reading p={p} />}
      {p.kind === 'journal_batch' && p.payload.entries && <Batch entries={p.payload.entries} accounts={accounts} />}
      {p.kind === 'account' && <p className="text-muted">{p.payload.type && kindLabel(p.payload.type, p.payload.subtype)}</p>}
      {p.kind === 'journal_entry' && line && (p.status === 'proposed' || asked) && (
        <Section title="Documents">
          <Evidence companyId={company.id} target={{ bank_transaction_id: line.id }} />
        </Section>
      )}
      {p.kind === 'journal_entry' && p.payload.document_id !== undefined && (
        <Button icon={FileText} onClick={() => go(`/documents/${p.payload.document_id}`)}>
          Open the receipt
        </Button>
      )}
      <Section title="Why">
        <Prose text={p.rationale} />
      </Section>
      <Fold title="History">
        <ol className="space-y-3">
          {p.events.map((event) => (
            <li key={event.id}>
              <span className="font-medium capitalize">{event.action}</span>{' '}
              <span className="text-muted">
                {event.actor_label} · {when(event.at)}
              </span>
              {/* The reason given when proposing is already shown above under "Why". */}
              {event.note && event.note !== p.rationale && (
                <div className="mt-1">
                  <Prose text={event.note} muted />
                </div>
              )}
            </li>
          ))}
        </ol>
      </Fold>
    </SidePanel>
  )
}

export function Review({ company, open }: { company: Company; open: number | null }) {
  const [status, setStatus] = useKept<ProposalStatus>('review.status', 'escalated')
  const accountsQuery = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const lists = {
    escalated: useProposals(company, 'escalated', true),
    proposed: useProposals(company, 'proposed', true),
    posted: useProposals(company, 'posted', status === 'posted'),
    rejected: useProposals(company, 'rejected', status === 'rejected'),
  }
  const statements = useStatements(company.id, { status: 'escalated' })
  const accounts: Accounts = new Map((accountsQuery.data ?? []).map((a) => [a.id, a]))
  const current = lists[status as keyof typeof lists]
  const list = current.data ?? []
  const stuck = statements.data ?? []
  const show = (id: number | null) => go(id === null ? '/review' : `/review/${id}`, true)
  // A decision brings up the next one waiting.
  const next = () => {
    const at = list.findIndex((p) => p.id === open)
    show(at === -1 ? null : ((list[at + 1] ?? list[at - 1])?.id ?? null))
  }

  return (
    <>
      <PageTitle title="Review" />
      <Tabs
        label="Proposals"
        value={status}
        onChange={(id) => {
          setStatus(id)
          show(null)
        }}
        tabs={FILTERS.map((f) => ({ id: f.id, label: f.label, count: f.id === 'escalated' ? (lists.escalated.data?.length ?? 0) + stuck.length : f.id === 'proposed' ? lists.proposed.data?.length : undefined }))}
      />
      <ErrorNote error={current.error ?? statements.error} />
      {open !== null && <Detail key={open} company={company} id={open} accounts={accounts} close={() => show(null)} done={next} />}
      <div className="space-y-6">
        {status === 'escalated' && stuck.length > 0 && (
          <Section title="Statements that do not reconcile">
            <StatementRows companyId={company.id} list={stuck} showAccount />
          </Section>
        )}
        {current.isPending ? (
          <Loading />
        ) : list.length > 0 ? (
          <Table>
            {list.map((p) => {
              const cents = size(p)
              return (
                <Row key={p.id} open={() => show(p.id)} selected={open === p.id}>
                  <Td>
                    <Two main={summary(p, accounts)} sub={p.status === 'escalated' ? (p.question ?? plainFirstLine(p.review_note ?? p.rationale)) : plainFirstLine(p.rationale)} />
                  </Td>
                  <Td className="w-52 @max-3xl:hidden">{p.waits_for_document && <State {...WAITS} />}</Td>
                  <Td className="w-36 truncate text-muted @max-2xl:hidden">{when(p.proposed_at)}</Td>
                  <Td right className="w-28">
                    {cents !== null && money(cents)}
                  </Td>
                </Row>
              )
            })}
          </Table>
        ) : (
          stuck.length === 0 || status !== 'escalated' ? <Empty icon={status === 'escalated' ? CircleCheck : Inbox}>{FILTERS.find((f) => f.id === status)?.empty}</Empty> : null
        )}
      </div>
    </>
  )
}

function useProposals(company: Company, status: ProposalStatus, enabled: boolean) {
  return useQuery({
    queryKey: ['proposals', company.id, status],
    queryFn: () => api<Proposal[]>(`/companies/${company.id}/proposals?status=${status}&limit=1000`),
    enabled,
  })
}
