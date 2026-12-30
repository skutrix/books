import { useMutation, useQuery } from '@tanstack/react-query'
import { ArrowRight, BookOpen, CircleCheck, CircleDashed, Ellipsis, EyeOff, Hourglass, Landmark, Link2, PlugZap, Plus, RefreshCw, SearchX, Tag, Unlink, Upload, X, type LucideIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { api, money, type Account, type BankAccount, type BankLines, type BankTransaction, type Company, type MatchCandidate, type ProposalDetail, type TrialBalanceRow } from '../api'
import { freeCode, KINDS } from '../chart'
import { AccountPicker, Combobox } from '../combobox'
import { ConnectionTrouble, useConnection, useSource } from '../connection'
import { Evidence } from '../evidence'
import { day, plainAmount, toCents, when } from '../format'
import { BalanceCheck } from '../reconcile'
import { ImportPanel } from '../importing'
import { LongList, ROW, useLongList } from '../longlist'
import { filterQuery, RecordFilterBar, useRecordFilter } from '../recordfilter'
import { PaysInvoice, useCustomers } from '../invoicing'
import { useRefresh } from '../refresh'
import { go, goBack, useKept } from '../router'
import { Statements } from '../statements'
import { useNotify } from '../undo'
import { Amount, Button, Clip, cx, Empty, ErrorNote, Facts, Field, IconButton, Input, Loading, Menu, Notice, PageTitle, Row, Section, Segmented, Select, SidePanel, State, Tabs, Td, Th, Two } from '../ui'

function NewAccount({ company, accounts, banks, close }: { company: Company; accounts: Account[]; banks: BankAccount[]; close?: () => void }) {
  const refresh = useRefresh()
  const [name, setName] = useState('')
  const [institution, setInstitution] = useState('')
  const [holds, setHolds] = useState('bank')
  const kind = KINDS.find((k) => k.id === holds)!
  const free = accounts.filter((a) => a.is_active && a.type === kind.type && !banks.some((b) => b.ledger_account_id === a.id))
  const [same, others] = [free.filter((a) => a.subtype === kind.subtype), free.filter((a) => a.subtype !== kind.subtype)]
  // Until one is chosen: the account of this kind that has no bank yet, or else a new one.
  const [picked, setPicked] = useState<string | null>(null)
  const ready = same[0]
  const ledger = picked !== null && (picked === 'new' || free.some((a) => String(a.id) === picked)) ? picked : ready ? String(ready.id) : 'new'
  const [typedCode, setCode] = useState<string | null>(null)
  const [typedLedgerName, setLedgerName] = useState<string | null>(null)
  const code = typedCode ?? freeCode(accounts, kind)
  const ledgerName = typedLedgerName ?? name
  const create = useMutation({
    mutationFn: () =>
      api<BankAccount>(`/companies/${company.id}/bank-accounts`, {
        method: 'POST',
        body: {
          name,
          institution,
          ...(ledger === 'new' ? { new_account: { code, name: ledgerName, type: kind.type, ...(kind.subtype && { subtype: kind.subtype }) } } : { ledger_account_id: Number(ledger) }),
        },
      }),
    // The list has to know the new account before the page can open it.
    onSuccess: async (made) => {
      await refresh()
      close?.()
      go(`/bank/${made.id}`)
    },
  })
  const option = (a: Account, group?: string) => ({ value: String(a.id), label: `${a.code} ${a.name}`, group })
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        create.mutate()
      }}
    >
      <Field label="Type">
        <Select value={holds} onChange={(e) => setHolds(e.target.value)}>
          {KINDS.filter((k) => k.subtype).map((k) => (
            <option key={k.id} value={k.id}>
              {k.label}
            </option>
          ))}
        </Select>
      </Field>
      <Field label="Name">
        <Input value={name} onChange={(e) => setName(e.target.value)} placeholder={holds === 'bank' ? 'Amex Business Checking' : 'Chase Visa'} />
      </Field>
      <Field label="Institution">
        <Input value={institution} onChange={(e) => setInstitution(e.target.value)} placeholder={holds === 'bank' ? 'American Express' : 'Chase'} />
      </Field>
      <Field label="Account in the books" hint="Each account at a bank has its own here.">
        <Combobox
          options={[{ value: 'new', label: 'Create a new account' }, ...same.map((a) => option(a)), ...others.map((a) => option(a, kind.type === 'asset' ? 'Other assets' : 'Other liabilities'))]}
          value={ledger}
          onPick={setPicked}
          placeholder="Choose an account"
          searchPlaceholder="Code or name"
          empty="No account matches."
        />
      </Field>
      {ledger === 'new' && (
        <div className="grid grid-cols-[6rem_1fr] gap-3">
          <Field label="Code">
            <Input className="num" value={code} onChange={(e) => setCode(e.target.value)} />
          </Field>
          <Field label="Name in the books">
            <Input value={ledgerName} onChange={(e) => setLedgerName(e.target.value)} />
          </Field>
        </div>
      )}
      <ErrorNote error={create.error} />
      <Button variant="primary" type="submit" busy={create.isPending} disabled={!name.trim() || (ledger === 'new' && (!code.trim() || !ledgerName.trim()))}>
        Add account
      </Button>
      <p className="text-xs text-muted">
        Stripe, Google Play and the App Store are under{' '}
        <button type="button" className="underline hover:text-ink" onClick={() => go('/platforms')}>
          Platforms
        </button>
        .
      </p>
    </form>
  )
}

const STATES: Record<BankTransaction['status'], { label: string; tone: 'neutral' | 'good' | 'warn'; icon: LucideIcon }> = {
  uncategorized: { label: 'Needs a category', tone: 'warn', icon: CircleDashed },
  pending: { label: 'In review', tone: 'neutral', icon: Hourglass },
  posted: { label: 'Posted', tone: 'good', icon: CircleCheck },
  matched: { label: 'Linked to an entry', tone: 'good', icon: Link2 },
  excluded: { label: 'Excluded', tone: 'neutral', icon: EyeOff },
}

function Categorize({ company, txn, accounts, done }: { company: Company; txn: BankTransaction; accounts: Account[]; done: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [accountId, setAccountId] = useState<number | null>(null)
  const [rationale, setRationale] = useState('')
  const submit = useMutation({
    mutationFn: async (postNow: boolean) => {
      const proposal = await api<ProposalDetail>(`/companies/${company.id}/proposals`, {
        method: 'POST',
        body: { kind: 'categorization', bank_transaction_id: txn.id, account_id: accountId, rationale },
      })
      if (postNow) await api(`/proposals/${proposal.id}/approve`, { method: 'POST', body: { note: 'Entered and approved by the owner' } })
    },
    onSettled: refresh,
    onSuccess: (_, postNow) => {
      notify(`${postNow ? 'Posted' : 'Sent for review:'} ${describe(txn)}.`)
      done()
    },
  })
  const ready = accountId !== null && rationale.trim() !== ''
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        submit.mutate(true)
      }}
    >
      <Field label="Category">
        <AccountPicker accounts={accounts} value={accountId} onPick={setAccountId} />
      </Field>
      <Field label="Reason">
        <Input value={rationale} onChange={(e) => setRationale(e.target.value)} placeholder="What this payment was for" />
      </Field>
      <ErrorNote error={submit.error} />
      <div className="flex gap-2">
        <Button variant="primary" type="submit" busy={submit.isPending && submit.variables} disabled={!ready || submit.isPending}>
          Post
        </Button>
        <Button busy={submit.isPending && !submit.variables} disabled={!ready || submit.isPending} title="An assistant checks it before it is posted" onClick={() => submit.mutate(false)}>
          Send for review
        </Button>
      </div>
    </form>
  )
}

type Part = { account_id: number | null; amount: string }

/** Books one payment to several accounts. The parts are shares of the payment, whichever way the money went. */
function Split({ company, txn, accounts, done }: { company: Company; txn: BankTransaction; accounts: Account[]; done: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [parts, setParts] = useState<Part[]>([
    { account_id: null, amount: '' },
    { account_id: null, amount: '' },
  ])
  const [reason, setReason] = useState('')
  const setPart = (i: number, patch: Partial<Part>) => setParts(parts.map((p, at) => (at === i ? { ...p, ...patch } : p)))
  const amounts = parts.map((p) => toCents(p.amount))
  const left = Math.abs(txn.amount_cents) - amounts.reduce<number>((sum, a) => sum + (a ?? 0), 0)
  const complete = parts.every((p, i) => p.account_id !== null && amounts[i])
  const post = useMutation({
    mutationFn: () =>
      api(`/companies/${company.id}/bank-transactions/${txn.id}/split`, { method: 'POST', body: { parts: parts.map((p, i) => ({ account_id: p.account_id, amount_cents: amounts[i] })), reason } }),
    onSettled: refresh,
    onSuccess: () => {
      notify(`Posted ${describe(txn)}, split over ${parts.length} accounts.`)
      done()
    },
  })
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        post.mutate()
      }}
    >
      <div className="space-y-2">
        <div className="grid grid-cols-[minmax(0,1fr)_6rem_2rem] gap-2 text-xs font-medium text-muted" aria-hidden>
          <span>Category</span>
          <span>Amount</span>
        </div>
        {parts.map((part, i) => (
          <div key={i} className="grid grid-cols-[minmax(0,1fr)_6rem_2rem] gap-2">
            <AccountPicker label={`Category of part ${i + 1}`} accounts={accounts} value={part.account_id} onPick={(account_id) => setPart(i, { account_id })} />
            <Input className="num text-right" aria-label={`Amount of part ${i + 1}`} value={part.amount} inputMode="decimal" placeholder="0.00" onChange={(e) => setPart(i, { amount: e.target.value })} />
            {parts.length > 2 && <IconButton icon={X} label={`Remove part ${i + 1}`} onClick={() => setParts(parts.filter((_, at) => at !== i))} />}
          </div>
        ))}
        <div className="flex items-center justify-between gap-3">
          <Button icon={Plus} variant="ghost" className="-ml-3" onClick={() => setParts([...parts, { account_id: null, amount: left > 0 ? plainAmount(left) : '' }])}>
            Add part
          </Button>
          <span role="status" className={cx('num', left === 0 ? 'text-muted' : 'text-warn')}>
            {left === 0 ? 'All of it is divided' : left > 0 ? `${money(left)} left to divide` : `${money(-left)} too much`}
          </span>
        </div>
        <p className="text-xs text-muted">Put a minus before what was taken off, such as a fee kept back from a deposit.</p>
      </div>
      <Field label="Reason">
        <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="What this payment was for" />
      </Field>
      <ErrorNote error={post.error} />
      <Button variant="primary" type="submit" busy={post.isPending} disabled={!complete || left !== 0 || !reason.trim()}>
        Post
      </Button>
    </form>
  )
}

/** Links a line to an entry that is already in the ledger, instead of booking it again. */
function LinkToEntry({ company, txn, done }: { company: Company; txn: BankTransaction; done: () => void }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}/bank-transactions/${txn.id}`
  const candidates = useQuery({ queryKey: ['match-candidates', company.id, txn.id], queryFn: () => api<MatchCandidate[]>(`${base}/match-candidates`) })
  const link = useMutation({
    mutationFn: (entryId: number) => api(`${base}/match`, { method: 'POST', body: { entry_id: entryId, note: 'Linked by the owner' } }),
    onSettled: refresh,
    onSuccess: done,
  })
  const found = candidates.data ?? []
  return (
    <div className="space-y-2">
      <ErrorNote error={candidates.error ?? link.error} />
      <p className="text-muted">{candidates.data && found.length === 0 ? `No entry for ${money(txn.amount_cents)} within 10 days. It needs a category instead.` : 'Entries for the same amount within 10 days. Linking one keeps this line from being booked twice.'}</p>
      {found.length > 0 && (
        <ul className="border-t border-line">
          {found.map((c) => (
            <li key={c.entry_id} className="flex items-center gap-3 border-b border-line py-2">
              <div className="min-w-0 flex-1">
                <Two main={c.memo || 'Journal entry'} sub={`#${c.seq} · ${day(c.entry_date)} · ${c.other_accounts}`} />
              </div>
              <Button icon={Link2} disabled={link.isPending} onClick={() => link.mutate(c.entry_id)}>
                Link
              </Button>
            </li>
          ))}
        </ul>
      )}
    </div>
  )
}

function Exclude({ exclude, busy, error }: { exclude: (reason: string) => void; busy: boolean; error: unknown }) {
  const [reason, setReason] = useState('')
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        exclude(reason)
      }}
    >
      <Field label="Why it does not belong in the books" hint="It can be put back. Reconciling still counts it, since the bank’s balance does.">
        <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="A duplicate of another line" />
      </Field>
      <ErrorNote error={error} />
      <Button variant="primary" type="submit" busy={busy} disabled={!reason.trim()}>
        Exclude
      </Button>
    </form>
  )
}

const describe = (t: BankTransaction) => `${t.name} (${money(t.amount_cents)})`

/** One bank line: what the bank said, where it stands, and what can be done with it. */
function TransactionPanel({ company, bank, txn: t, accounts, close, done }: { company: Company; bank: BankAccount; txn: BankTransaction; accounts: Account[]; close: () => void; done: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [how, setHow] = useState<'categorize' | 'split' | 'invoice' | 'link' | 'exclude'>('categorize')
  const base = `/companies/${company.id}/bank-transactions`
  const post = (path: string, body?: unknown) => api(`${base}/${path}`, { method: 'POST', body }).finally(refresh)
  const linkAgain = (entryId: number) => post(`${t.id}/match`, { entry_id: entryId, note: 'Linked again after the link was removed' })
  const exclude = useMutation({
    mutationFn: (reason: string) => post(`${t.id}/exclude`, { reason }),
    onSuccess: () => {
      notify(`Excluded ${describe(t)}.`, () => post(`${t.id}/restore`))
      done()
    },
  })
  const restore = useMutation({
    mutationFn: () => post(`${t.id}/restore`),
    onSuccess: () => {
      notify(`Put back ${describe(t)}.`, () => post(`${t.id}/exclude`, { reason: t.excluded_reason ?? '' }))
      close()
    },
  })
  const unlink = useMutation({
    mutationFn: () => post(`${t.id}/unmatch`),
    onSuccess: () => {
      if (t.entry_id !== null) notify(`Unlinked ${describe(t)}. It is under For review again.`, () => linkAgain(t.entry_id!))
      close()
    },
  })
  const relink = useMutation({ mutationFn: () => linkAgain(t.unlinked_entry_id!), onSuccess: done })
  const state = STATES[t.status]
  // Money in can be a customer's, once there are customers.
  const invoiced = (useCustomers(company).data ?? []).length > 0 && t.amount_cents > 0
  const words = [t.description, t.details].filter(Boolean).join(' · ')
  return (
    <SidePanel title={t.payee || t.name} subtitle={`${day(t.posted_date)} · ${bank.name}`} close={close}>
      <div className="flex items-center justify-between gap-3">
        <span className="text-xl font-semibold">
          <Amount cents={t.amount_cents} />
        </span>
        <State {...state} />
      </div>
      <Facts
        items={[
          ['Category', t.category],
          [bank.feed === 'bank' ? 'Bank’s words' : 'As reported', words !== (t.payee || t.name) && words],
          ['Excluded', t.excluded_reason],
        ]}
      />
      <ErrorNote error={restore.error ?? unlink.error ?? relink.error} />

      {(t.entry_id !== null || t.status === 'pending' || t.status === 'excluded') && (
        <div className="flex flex-wrap gap-2">
          {t.entry_id !== null && (
            <Button icon={BookOpen} onClick={() => go(`/journal/${t.entry_id}`)}>
              Open entry
            </Button>
          )}
          {t.status === 'pending' && t.proposal_id !== null && (
            <Button icon={ArrowRight} onClick={() => go(`/review/${t.proposal_id}`)}>
              Open proposal
            </Button>
          )}
          {t.status === 'matched' && (
            <Button variant="ghost" icon={Unlink} busy={unlink.isPending} title="The entry stays; this line goes back to For review" onClick={() => unlink.mutate()}>
              Unlink
            </Button>
          )}
          {t.status === 'excluded' && (
            <Button busy={restore.isPending} onClick={() => restore.mutate()}>
              Put back
            </Button>
          )}
        </div>
      )}

      {t.status === 'uncategorized' && (
        <div className="space-y-4">
          {t.unlinked_entry_id !== null && (
            <Notice
              tone="warn"
              action={
                <button type="button" className="shrink-0 font-semibold underline" disabled={relink.isPending} onClick={() => relink.mutate()}>
                  Link again
                </button>
              }
            >
              Its link to an entry was removed.
            </Notice>
          )}
          <Segmented
            label="What to do with this line"
            value={how}
            onChange={setHow}
            options={[
              { value: 'categorize', label: 'Categorize' },
              { value: 'split', label: 'Split' },
              ...(invoiced ? [{ value: 'invoice' as const, label: 'Pays an invoice' }] : []),
              { value: 'link', label: 'Link to entry' },
              { value: 'exclude', label: 'Exclude' },
            ]}
          />
          {how === 'categorize' && <Categorize company={company} txn={t} accounts={accounts} done={done} />}
          {how === 'split' && <Split company={company} txn={t} accounts={accounts} done={done} />}
          {how === 'invoice' && <PaysInvoice company={company} txn={t} done={done} />}
          {how === 'link' && <LinkToEntry company={company} txn={t} done={done} />}
          {how === 'exclude' && <Exclude exclude={(reason) => exclude.mutate(reason)} busy={exclude.isPending} error={exclude.error} />}
        </div>
      )}

      <Section title="Documents">
        <Evidence companyId={company.id} target={{ bank_transaction_id: t.id }} />
      </Section>
    </SidePanel>
  )
}

const VIEWS = [
  { id: 'review', label: 'For review', empty: 'Every imported line is in the books.' },
  { id: 'posted', label: 'Posted', empty: 'No line of this account is in the books yet.' },
  { id: 'excluded', label: 'Excluded', empty: 'Nothing is excluded. Exclude a line that does not belong in the books, such as a duplicate.' },
] as const

/** `waiting` are the account's lines that nobody has dealt with, newest first. */
function Lines({ company, bank, accounts, waiting, view, change }: { company: Company; bank: BankAccount; accounts: Account[]; waiting: BankTransaction[]; view: (typeof VIEWS)[number]; change: (view: string) => void }) {
  const [filter, setFilter] = useRecordFilter(`bank.${bank.id}.filter`)
  const [selected, setSelected] = useState<{ id: number; index: number | null } | null>(null)
  const query = filterQuery(filter)
  const list = useLongList<BankLines, BankTransaction>({
    name: ['bank-transactions', company.id, bank.id, 'lines'],
    path: `/companies/${company.id}/bank-accounts/${bank.id}/lines?view=${view.id}${query && `&${query}`}`,
    total: (a) => a.shown_lines,
    rows: (a) => a.lines,
    keep: selected?.index,
  })
  const answer = list.answer
  const loaded = list.loaded()
  const open = selected && (loaded.find((l) => l.row.id === selected.id)?.row ?? (view.id === 'review' ? waiting.find((t) => t.id === selected.id) : undefined))
  // Dealing with one line brings up the next that needs something: further down, else back at the top, else one that was not read yet.
  const next = () => {
    const at = loaded.findIndex((l) => l.row.id === selected?.id)
    const needs = (t: BankTransaction) => t.status === 'uncategorized' && t.id !== selected?.id
    const after = loaded.slice(at + 1).find((l) => needs(l.row)) ?? loaded.find((l) => needs(l.row))
    const unread = query ? undefined : waiting.find(needs)
    setSelected(after ? { id: after.row.id, index: after.index } : unread ? { id: unread.id, index: null } : null)
  }
  return (
    <>
      <BankTabs
        value={view.id}
        change={(to) => {
          setSelected(null)
          change(to)
        }}
        counts={answer}
      />
      <ErrorNote error={list.error} />
      {open && (
        <TransactionPanel key={open.id} company={company} bank={bank} txn={open} accounts={accounts.filter((a) => a.is_active && a.id !== bank.ledger_account_id)} close={() => setSelected(null)} done={next} />
      )}
      <LongList
        list={list}
        months={answer?.months ?? []}
        columns={5}
        bar={
          <RecordFilterBar filter={filter} setFilter={setFilter} placeholder="Search name, category or amount" directions={['Money in', 'Money out']}>
            {answer && query && (
              <span className="num text-muted">
                {answer.shown_lines.toLocaleString('en-US')} of {answer[view.id].toLocaleString('en-US')} · <strong className="font-semibold text-ink">{money(answer.shown_total_cents)}</strong>
              </span>
            )}
          </RecordFilterBar>
        }
        empty={answer ? <Empty icon={query ? SearchX : CircleCheck}>{query ? 'No transactions match.' : view.empty}</Empty> : !list.error && <Loading rows={10} />}
        head={
          <>
            <Th className="w-26">Date</Th>
            <Th>Description</Th>
            <Th className="w-60 @max-3xl:w-40 @max-xl:hidden">Category</Th>
            <Th className="w-12">
              <span className="sr-only">Documents</span>
            </Th>
            <Th right className="w-28">
              Amount
            </Th>
          </>
        }
        row={(t, index) => (
          <Row key={t.id} index={index} height={ROW} open={() => setSelected({ id: t.id, index })} selected={t.id === selected?.id}>
            <Td className="num text-muted">{day(t.posted_date)}</Td>
            <Td title={[t.description, t.details].filter(Boolean).join('\n')}>
              <Two main={t.payee || t.name} sub={t.excluded_reason ?? (t.payee && t.payee.toLowerCase() !== t.name.toLowerCase() ? t.name : undefined)} />
            </Td>
            <Td className="truncate text-muted @max-xl:hidden" title={t.category ?? undefined}>
              {t.status === 'uncategorized' ? (
                <State icon={Tag} tone="warn" label="Categorize" />
              ) : t.status === 'pending' ? (
                <State icon={Hourglass} label={t.category ?? 'In review'} title="Proposed, waiting for review" />
              ) : (
                t.category
              )}
            </Td>
            <Td className="!px-1">
              <Clip count={t.documents} />
            </Td>
            <Td right>
              <Amount cents={t.amount_cents} signed />
            </Td>
          </Row>
        )}
      />
    </>
  )
}

function BankTabs({ value, change, counts }: { value: string; change: (view: string) => void; counts?: BankLines }) {
  return <Tabs label="Transactions" value={value} onChange={change} tabs={[...VIEWS.map((v) => ({ id: v.id as string, label: v.label, count: counts?.[v.id] })), { id: 'reconcile', label: 'Reconcile' }]} />
}

function OneBank({ company, bank, accounts, waiting, view }: { company: Company; bank: BankAccount; accounts: Account[]; waiting: BankTransaction[]; view: string }) {
  const change = (id: string) => go(`/bank/${bank.id}/${id}`, true)
  const current = VIEWS.find((v) => v.id === view)
  if (current) return <Lines company={company} bank={bank} accounts={accounts} waiting={waiting} view={current} change={change} />
  return <Reconcile company={company} bank={bank} change={change} />
}

function Reconcile({ company, bank, change }: { company: Company; bank: BankAccount; change: (view: string) => void }) {
  const counts = useQuery({ queryKey: ['bank-transactions', company.id, bank.id, 'counts'], queryFn: () => api<BankLines>(`/companies/${company.id}/bank-accounts/${bank.id}/lines?limit=1`) })
  return (
    <>
      <BankTabs value="reconcile" change={change} counts={counts.data} />
      <div className="max-w-3xl space-y-8">
        {bank.feed === 'bank' && <Statements companyId={company.id} bankAccountId={bank.id} />}
        <BalanceCheck company={company} bank={bank} />
      </div>
    </>
  )
}

export function Bank({ company, selected, view }: { company: Company; selected: number | null; view?: string }) {
  const [panel, setPanel] = useState<'add' | 'import' | null>(null)
  const [last, setLast] = useKept<number | null>('bank.last', null)
  const base = `/companies/${company.id}`
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`${base}/accounts`) })
  const bankAccounts = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`${base}/bank-accounts`) })
  const balances = useQuery({ queryKey: ['trial-balance', company.id], queryFn: () => api<TrialBalanceRow[]>(`${base}/trial-balance`) })
  const uncategorized = useQuery({ queryKey: ['bank-transactions', company.id, 'uncategorized'], queryFn: () => api<BankTransaction[]>(`${base}/bank-transactions?status=uncategorized&limit=1000`) })
  const all = bankAccounts.data ?? []
  const banks = all.filter((b) => b.feed === 'bank')
  // Opened without naming an account: the one with lines to deal with, else the one seen last.
  const waiting = uncategorized.data?.find((t) => banks.some((b) => b.id === t.bank_account_id))?.bank_account_id
  // A platform's lines are shown here too, on a page of their own opened from Platforms.
  const bank = all.find((b) => b.id === selected) ?? banks.find((b) => b.id === waiting) ?? banks.find((b) => b.id === last) ?? banks[0]
  const platform = bank !== undefined && bank.feed !== 'bank'
  const source = useSource(bank?.feed)
  const { status, sync } = useConnection(company, bank, !!source?.api)
  const connection = status.data
  const balance = (b: BankAccount) => balances.data?.find((r) => r.account_id === b.ledger_account_id)?.balance_cents
  const shown = view && [...VIEWS.map((v) => v.id as string), 'reconcile'].includes(view) ? view : undefined
  // Without a tab in the address: what waits for review, or the posted lines when nothing does.
  const landing = bank && uncategorized.data ? (uncategorized.data.some((t) => t.bank_account_id === bank.id) ? 'review' : 'posted') : undefined
  useEffect(() => {
    if (!shown && bank && landing) go(`/bank/${bank.id}/${landing}`, true)
  }, [shown, bank, landing])

  return (
    <>
      <PageTitle title={platform ? bank.name : 'Transactions'} back={platform ? () => goBack('/platforms') : undefined}>
        {bank && (
          <>
            {connection && (
              <Button icon={RefreshCw} busy={sync.isPending} title={connection.last_success_at ? `Last synced ${when(connection.last_success_at)}` : 'Not synced yet'} onClick={() => sync.mutate()}>
                Sync
              </Button>
            )}
            <Button icon={Upload} onClick={() => setPanel('import')}>
              Import
            </Button>
            <Menu
              icon={Ellipsis}
              items={[
                !platform && { icon: Plus, label: 'Add account', onSelect: () => setPanel('add') },
                { icon: BookOpen, label: 'Open in the books', onSelect: () => go(`/accounts/${bank.ledger_account_id}`) },
                source?.api && { icon: PlugZap, label: connection ? 'Connection settings' : `Connect ${source.api.service}`, onSelect: () => go(platform ? '/platforms' : '/settings/connections') },
              ]}
            />
          </>
        )}
      </PageTitle>
      <ErrorNote error={bankAccounts.error ?? accounts.error ?? sync.error} />
      {panel === 'add' && bank && (
        <SidePanel title="Add an account" close={() => setPanel(null)}>
          <NewAccount company={company} accounts={accounts.data ?? []} banks={all} close={() => setPanel(null)} />
        </SidePanel>
      )}
      {panel === 'import' && bank && <ImportPanel key={bank.id} company={company} bank={bank} close={() => setPanel(null)} />}
      {bankAccounts.data && banks.length === 0 && (
        <div className="mx-auto max-w-sm pt-8">
          <Landmark size={22} strokeWidth={1.5} className="text-muted" aria-hidden />
          <h2 className="mt-2 mb-4 text-[15px] font-semibold">Add your first bank account</h2>
          <NewAccount company={company} accounts={accounts.data ?? []} banks={all} />
        </div>
      )}
      {bank && (
        <>
          <div className={cx('mb-3 flex flex-wrap items-center gap-x-8 gap-y-2', platform && 'hidden')} role="group" aria-label="Account">
            {banks.map((b) => {
              const here = b.id === bank.id
              return (
                <button
                  key={b.id}
                  type="button"
                  aria-pressed={here}
                  onClick={() => {
                    setLast(b.id)
                    setPanel(null)
                    go(`/bank/${b.id}`, true)
                  }}
                  className={cx('rounded-md text-left', !here && 'text-muted hover:text-ink')}
                >
                  <span className={cx('block', here && 'font-medium')}>{b.name}</span>
                  <span className={cx('num block text-xl leading-7', here ? 'font-semibold' : 'font-medium')}>{balance(b) === undefined ? '…' : money(balance(b)!)}</span>
                </button>
              )
            })}
          </div>
          {connection && source?.api && (
            <div className="space-y-2 pb-3 empty:hidden">
              <ConnectionTrouble service={source.api.service} connection={connection} />
            </div>
          )}
          {shown ? <OneBank key={bank.id} company={company} bank={bank} accounts={accounts.data ?? []} waiting={(uncategorized.data ?? []).filter((t) => t.bank_account_id === bank.id)} view={shown} /> : uncategorized.error ? <ErrorNote error={uncategorized.error} /> : <Loading />}
        </>
      )}
    </>
  )
}
