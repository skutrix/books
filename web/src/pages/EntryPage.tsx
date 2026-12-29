import { useMutation, useQuery } from '@tanstack/react-query'
import { ArrowRight, Ellipsis, Info, Landmark, Pencil, Plus, Undo2, X } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type BankAccount, type Company, type JournalEntry, type ProposalDetail } from '../api'
import { AccountPicker } from '../combobox'
import { Evidence } from '../evidence'
import { day, plainAmount, toPositiveCents, when } from '../format'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { useNotify } from '../undo'
import { PayeePicker } from '../vendors'
import { Amount, Badge, Button, cx, ErrorNote, Facts, Field, Fold, IconButton, Input, Loading, Menu, Notice, PageTitle, Prose, Section, Table, Td, Th } from '../ui'

type EntryPageData = {
  entry: JournalEntry & { corrects_entry_id: number | null; corrected_by_entry_id: number | null; posted_at: string }
  payee: string
  vendor: { id: number; name: string } | null
  payee_source: '' | 'set' | 'memo' | 'document'
  payee_changes: { payee: string; set_by: string; set_at: string }[]
  bank_lines: { id: number; bank_account: string; ledger_account_id: number; posted_date: string; amount_cents: number; description: string; details: string | null; withheld_tax_cents: number | null; collected_tax_cents: number | null; how: 'booked' | 'matched' }[]
  related: { id: number; seq: number; entry_date: string; memo: string; relation: 'reverses' | 'reversed_by' | 'corrects' | 'corrected_by' }[]
  proposal: { id: number; kind: string; rationale: string; proposed_by: string; proposed_at: string; reviewed_by: string | null; review_note: string | null; cites_missing_document: boolean } | null
  posted_by: string
  correction_blocked: string | null
}

const RELATION = { reverses: 'Reverses', reversed_by: 'Reversed by', corrects: 'Replaces', corrected_by: 'Replaced by' }
const PAYEE_SOURCE = { '': undefined, set: undefined, memo: 'Taken from the memo', document: 'Taken from the attached document' }

function Payee({ company, page }: { company: Company; page: EntryPageData }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [editing, setEditing] = useState(false)
  const store = (payee: string) => api<EntryPageData>(`/companies/${company.id}/journal/${page.entry.id}/payee`, { method: 'POST', body: { payee } }).then(refresh)
  const save = useMutation({
    mutationFn: store,
    onSuccess: (_, payee) => {
      setEditing(false)
      const before = page.payee_source === 'set' ? page.payee : ''
      notify(`Payee changed to ${payee.trim() || 'none'}.`, () => store(before))
    },
  })
  if (!editing)
    return (
      <span className="flex items-center gap-1">
        {page.vendor ? (
          <button type="button" className="truncate text-left hover:underline" title={`See everything paid to ${page.vendor.name}`} onClick={() => go(`/vendors/${page.vendor!.id}`)}>
            {page.payee || page.vendor.name}
          </button>
        ) : (
          <span className={cx('truncate', !page.payee && 'text-muted')} title={PAYEE_SOURCE[page.payee_source]}>
            {page.payee || 'Not named'}
          </span>
        )}
        <IconButton icon={Pencil} label="Change the vendor or payee" className="-my-1 !size-6" onClick={() => setEditing(true)} />
      </span>
    )
  return (
    <div className="space-y-2">
      <span className="flex items-center gap-1">
        <PayeePicker company={company} value={page.payee} none={page.payee ? 'Nobody' : undefined} disabled={save.isPending} onPick={(name) => save.mutate(name)} />
        <IconButton icon={X} label="Cancel" className="shrink-0" onClick={() => setEditing(false)} />
      </span>
      <ErrorNote error={save.error} />
    </div>
  )
}

/** Cancels a posted entry with an opposite one. The owner's reversal posts at once. */
function Reverse({ entry, close }: { entry: JournalEntry; close: () => void }) {
  const refresh = useRefresh()
  const [reason, setReason] = useState('')
  const reverse = useMutation({
    mutationFn: async () => {
      const proposed = await api<ProposalDetail>(`/journal/${entry.id}/reverse`, { method: 'POST', body: { rationale: reason } })
      return api<ProposalDetail>(`/proposals/${proposed.id}/approve`, { method: 'POST', body: { note: reason } })
    },
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <form
      className="space-y-3 rounded-lg bg-paper p-4"
      onSubmit={(e) => {
        e.preventDefault()
        reverse.mutate()
      }}
    >
      <div>
        <h2 className="font-semibold">Reverse this entry</h2>
        <p className="text-muted">Posts an opposite entry dated {day(entry.entry_date)}, so the two cancel out. Both stay in the ledger.</p>
      </div>
      <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why this entry should not exist" aria-label="Reason for reversing" autoFocus />
      <ErrorNote error={reverse.error} />
      <div className="flex gap-2">
        <Button variant="danger" type="submit" busy={reverse.isPending} disabled={!reason.trim()}>
          Reverse
        </Button>
        <Button variant="ghost" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

type DraftLine = { account_id: number; debit: string; credit: string; memo: string }

function Correct({ company, page, accounts, close }: { company: Company; page: EntryPageData; accounts: Account[]; close: () => void }) {
  const refresh = useRefresh()
  const entry = page.entry
  const [date, setDate] = useState(entry.entry_date)
  const [memo, setMemo] = useState(entry.memo)
  const [reason, setReason] = useState('')
  const [lines, setLines] = useState<DraftLine[]>(
    entry.lines.map((l) => ({ account_id: l.account_id, debit: l.amount_cents > 0 ? plainAmount(l.amount_cents) : '', credit: l.amount_cents < 0 ? plainAmount(-l.amount_cents) : '', memo: l.memo })),
  )
  const setLine = (i: number, patch: Partial<DraftLine>) => setLines(lines.map((l, at) => (at === i ? { ...l, ...patch } : l)))
  const bankAccounts = new Set(page.bank_lines.map((b) => b.ledger_account_id))
  const amounts = lines.map((l) => {
    const [debit, credit] = [l.debit.trim() ? toPositiveCents(l.debit) : 0, l.credit.trim() ? toPositiveCents(l.credit) : 0]
    return debit === null || credit === null || (debit > 0 && credit > 0) || debit + credit === 0 ? null : debit - credit
  })
  const bad = amounts.some((a) => a === null)
  const difference = amounts.reduce<number>((sum, a) => sum + (a ?? 0), 0)
  const correct = useMutation({
    mutationFn: () =>
      api<EntryPageData>(`/companies/${company.id}/journal/${entry.id}/correct`, {
        method: 'POST',
        body: { entry_date: date, memo, reason, lines: lines.map((l, i) => ({ account_id: l.account_id, amount_cents: amounts[i], memo: l.memo })) },
      }),
    onSuccess: (replacement) => {
      refresh()
      go(`/journal/${replacement.entry.id}`, true)
    },
  })
  const usable = accounts.filter((a) => a.is_active || lines.some((l) => l.account_id === a.id))

  return (
    <form
      className="space-y-4 rounded-lg bg-paper p-4"
      onSubmit={(e) => {
        e.preventDefault()
        correct.mutate()
      }}
    >
      <div>
        <h2 className="font-semibold">Correct this entry</h2>
        <p className="text-muted">Reverses #{entry.seq} and posts a new entry in its place, which keeps its bank lines, documents and payee.</p>
      </div>
      <div className="grid grid-cols-[9rem_1fr] gap-3">
        <Field label="Date">
          <Input type="date" value={date} onChange={(e) => setDate(e.target.value)} required />
        </Field>
        <Field label="Memo">
          <Input value={memo} onChange={(e) => setMemo(e.target.value)} />
        </Field>
      </div>
      <div className="space-y-2">
        <div className="grid grid-cols-[minmax(0,3fr)_6rem_6rem_minmax(0,2fr)_2rem] gap-2 text-xs font-medium text-muted" aria-hidden>
          <span>Account</span>
          <span>Debit</span>
          <span>Credit</span>
          <span>Note</span>
        </div>
        {lines.map((line, i) => {
          const fixed = bankAccounts.has(line.account_id)
          return (
            <div key={i} title={fixed ? 'Fixed by the bank line this entry accounts for' : undefined} className="grid grid-cols-[minmax(0,3fr)_6rem_6rem_minmax(0,2fr)_2rem] gap-2">
              <AccountPicker label={`Account of line ${i + 1}`} accounts={usable} value={line.account_id} disabled={fixed} onPick={(id) => id !== null && setLine(i, { account_id: id })} />
              <Input aria-label={`Debit of line ${i + 1}`} value={line.debit} disabled={fixed} inputMode="decimal" onChange={(e) => setLine(i, { debit: e.target.value, credit: e.target.value ? '' : line.credit })} />
              <Input aria-label={`Credit of line ${i + 1}`} value={line.credit} disabled={fixed} inputMode="decimal" onChange={(e) => setLine(i, { credit: e.target.value, debit: e.target.value ? '' : line.debit })} />
              <Input aria-label={`Note of line ${i + 1}`} value={line.memo} onChange={(e) => setLine(i, { memo: e.target.value })} />
              {!fixed && lines.length > 2 && <IconButton icon={X} label="Remove line" onClick={() => setLines(lines.filter((_, at) => at !== i))} />}
            </div>
          )
        })}
        <div className="flex flex-wrap items-center gap-3">
          <Button icon={Plus} variant="ghost" className="-ml-3" onClick={() => setLines([...lines, { account_id: usable[0]?.id ?? 0, debit: '', credit: '', memo: '' }])}>
            Add line
          </Button>
          {bad ? (
            <span className="text-bad">Each line needs one amount, as a debit or as a credit.</span>
          ) : (
            difference !== 0 && <span className="text-bad">Debits and credits differ by {money(Math.abs(difference))}.</span>
          )}
        </div>
      </div>
      <Field label="What was wrong">
        <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Booked to the wrong account" />
      </Field>
      <ErrorNote error={correct.error} />
      <div className="flex gap-2">
        <Button variant="primary" type="submit" busy={correct.isPending} disabled={bad || difference !== 0 || !reason.trim()}>
          Post correction
        </Button>
        <Button variant="ghost" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

/** One posted entry: what it says, who it paid, and every record tied to it. */
export function EntryPage({ company, entryId }: { company: Company; entryId: number }) {
  const [changing, setChanging] = useState<'correct' | 'reverse' | null>(null)
  const query = useQuery({ queryKey: ['entry-page', company.id, entryId], queryFn: () => api<EntryPageData>(`/companies/${company.id}/journal/${entryId}/page`) })
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`/companies/${company.id}/bank-accounts`) })
  const page = query.data
  if (!page)
    return (
      <>
        <PageTitle title="Entry" back={() => goBack('/journal')} />
        <ErrorNote error={query.error} />
        {query.isPending && <Loading />}
      </>
    )
  const entry = page.entry
  const size = entry.lines.reduce((sum, l) => sum + Math.max(l.amount_cents, 0), 0)
  const reversible = entry.reversed_by_entry_id === null && entry.reverses_entry_id === null
  const openBank = (ledgerAccount: number) => {
    const bank = banks.data?.find((b) => b.ledger_account_id === ledgerAccount)
    go(bank ? `/bank/${bank.id}` : `/accounts/${ledgerAccount}`)
  }

  return (
    <div className="max-w-5xl">
      <PageTitle
        back={() => goBack('/journal')}
        title={page.payee || entry.memo || `Entry #${entry.seq}`}
        meta={
          <>
            <span className="num">Entry #{entry.seq}</span>
            <span>{day(entry.entry_date)}</span>
            {entry.reversed_by_entry_id !== null && <Badge tone="warn">Reversed</Badge>}
            {entry.reverses_entry_id !== null && <Badge>Reversal</Badge>}
          </>
        }
      >
        <span className="num mr-2 text-lg font-semibold">{money(size)}</span>
        {!page.correction_blocked && (
          <Button icon={Pencil} disabled={changing !== null} onClick={() => setChanging('correct')}>
            Correct
          </Button>
        )}
        <Menu icon={Ellipsis} items={[reversible && { icon: Undo2, label: 'Reverse…', danger: true, onSelect: () => setChanging('reverse') }]} />
      </PageTitle>

      <div className="grid items-start gap-x-12 gap-y-8 @4xl:grid-cols-[minmax(0,1fr)_18rem]">
        <div className="min-w-0 space-y-8">
          {changing === 'correct' && <Correct company={company} page={page} accounts={accounts.data ?? []} close={() => setChanging(null)} />}
          {changing === 'reverse' && <Reverse entry={entry} close={() => setChanging(null)} />}

          <Table
            head={
              <>
                <Th>Account</Th>
                <Th right className="w-28">
                  Debit
                </Th>
                <Th right className="w-28">
                  Credit
                </Th>
              </>
            }
          >
            {entry.lines.map((line) => (
              <tr key={line.line_no}>
                <Td>
                  <button type="button" className="rounded text-left hover:text-accent" onClick={() => go(`/accounts/${line.account_id}`)}>
                    <span className="num mr-2 text-muted">{line.account_code}</span>
                    {line.account_name}
                  </button>
                  {line.memo && line.memo !== entry.memo && <span className="block text-xs text-muted">{line.memo}</span>}
                </Td>
                <Td right>{line.amount_cents > 0 && money(line.amount_cents)}</Td>
                <Td right>{line.amount_cents < 0 && money(-line.amount_cents)}</Td>
              </tr>
            ))}
          </Table>

          {page.bank_lines.length > 0 && (
            <Section title={page.bank_lines.length === 1 ? 'Bank transaction' : 'Bank transactions'}>
              <ul className="border-t border-line">
                {page.bank_lines.map((b) => (
                  <li key={b.id}>
                    <button
                      type="button"
                      title={b.how === 'booked' ? 'This entry was made from this bank line' : 'This bank line is the same money as this entry'}
                      onClick={() => openBank(b.ledger_account_id)}
                      className="flex w-full items-center gap-3 border-b border-line py-2 text-left hover:bg-paper"
                    >
                      <Landmark size={16} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />
                      <span className="min-w-0 flex-1">
                        <span className="block">{[b.description, b.details].filter(Boolean).join(' · ')}</span>
                        <span className="block text-xs text-muted">
                          {b.bank_account} · {day(b.posted_date)}
                          {b.withheld_tax_cents ? ` · ${money(-b.withheld_tax_cents)} of it is tax withheld, not a fee` : ''}
                          {b.collected_tax_cents ? ` · ${money(Math.abs(b.collected_tax_cents))} of it is sales tax` : ''}
                        </span>
                      </span>
                      <Amount cents={b.amount_cents} signed />
                    </button>
                  </li>
                ))}
              </ul>
            </Section>
          )}

          {page.related.length > 0 && (
            <Section title="Related entries">
              <ul className="border-t border-line">
                {page.related.map((r) => (
                  <li key={r.id}>
                    <button type="button" onClick={() => go(`/journal/${r.id}`)} className="flex w-full items-center gap-3 border-b border-line py-2 text-left hover:bg-paper">
                      <span className="w-24 shrink-0 text-muted">{RELATION[r.relation]}</span>
                      <span className="min-w-0 flex-1 truncate">
                        <span className="num font-medium">#{r.seq}</span> {r.memo}
                      </span>
                      <span className="text-muted">{day(r.entry_date)}</span>
                      <ArrowRight size={15} strokeWidth={1.75} className="text-muted" aria-hidden />
                    </button>
                  </li>
                ))}
              </ul>
            </Section>
          )}

          <Section title="Documents">
            <Evidence companyId={company.id} target={{ entry_id: entry.id }} />
          </Section>
        </div>

        <div className="space-y-5">
          <Facts
            items={[
              ['Payee', <Payee key={page.payee} company={company} page={page} />],
              ['Memo', entry.memo],
              ['Posted', when(entry.posted_at)],
              ['By', page.posted_by],
            ]}
          />
          {page.correction_blocked && (
            <p className="flex gap-2 text-muted">
              <Info size={15} strokeWidth={1.75} className="mt-0.5 shrink-0" aria-hidden />
              {page.correction_blocked}
            </p>
          )}
          {page.proposal && (
            <Fold title="Why it was booked this way">
              <div className="space-y-2 text-muted">
                {page.proposal.cites_missing_document && <Notice>These reasons mention an attached document, but none is attached here. It may be another payment’s: check the account, and add this payment’s own.</Notice>}
                <Prose text={page.proposal.rationale} />
                {page.proposal.review_note && <Prose text={`**Reviewer:** ${page.proposal.review_note}`} />}
                <p className="text-xs">
                  {page.proposal.proposed_by}, {when(page.proposal.proposed_at)}
                  {page.proposal.reviewed_by && ` · approved by ${page.proposal.reviewed_by}`} ·{' '}
                  <button type="button" className="text-accent hover:underline" onClick={() => go(`/review/${page.proposal!.id}`)}>
                    Proposal #{page.proposal.id}
                  </button>
                </p>
              </div>
            </Fold>
          )}
          {page.payee_changes.length > 0 && (
            <Fold title="Payee history">
              <ul className="space-y-1 text-xs text-muted">
                {page.payee_changes.map((c, i) => (
                  <li key={i}>
                    {c.payee || 'Nobody'} · {c.set_by}, {when(c.set_at)}
                  </li>
                ))}
              </ul>
            </Fold>
          )}
        </div>
      </div>
    </div>
  )
}
