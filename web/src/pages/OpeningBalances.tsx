import { useMutation, useQuery } from '@tanstack/react-query'
import { BookText } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type AccountType, type Company, type JournalEntry } from '../api'
import { TYPES } from '../chart'
import { AccountPicker } from '../combobox'
import { day, dayBefore, toCents, today } from '../format'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { useNotify } from '../undo'
import { Button, Empty, ErrorNote, Field, Fold, Input, Loading, PageTitle, Section } from '../ui'

type OpeningState = { entry_id: number | null; first_activity: string | null }

/** What each account stood at when the books begin. Set once; after that its entry is corrected like any other. */
export function OpeningBalances({ company }: { company: Company }) {
  const state = useQuery({ queryKey: ['opening-balances', company.id], queryFn: () => api<OpeningState>(`/companies/${company.id}/opening-balances`) })
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const entry = state.data?.entry_id
  return (
    <div className="max-w-3xl">
      <PageTitle
        title="Opening balances"
        back={() => goBack('/accounts')}
        help={
          <>
            <p>What each account stood at on the day before these books begin. Take the figures from the last balance sheet of your old books, or from the bank’s statements.</p>
            <p>Leave out accounts that stood at zero.</p>
          </>
        }
      />
      <ErrorNote error={state.error ?? accounts.error} />
      {(state.isPending || accounts.isPending) && <Loading rows={10} />}
      {entry && (
        <Empty icon={BookText} action={<Button onClick={() => go(`/journal/${entry}`)}>Open the entry</Button>}>
          Opening balances are set. To change them, open their entry and correct it.
        </Empty>
      )}
      {state.data && accounts.data && !entry && <OpeningForm company={company} first={state.data.first_activity} accounts={accounts.data.filter((a) => a.is_active)} />}
    </div>
  )
}

function OpeningForm({ company, first, accounts }: { company: Company; first: string | null; accounts: Account[] }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [date, setDate] = useState(first ? dayBefore(first) : today())
  const [typed, setTyped] = useState<Record<number, string>>({})
  const [restId, setRest] = useState<number | null>(null)
  const [reason, setReason] = useState('')
  const filled = accounts.filter((a) => typed[a.id]?.trim())
  const unread = filled.filter((a) => toCents(typed[a.id]) === null)
  const total = (types: AccountType[]) => filled.filter((a) => types.includes(a.type)).reduce((sum, a) => sum + (toCents(typed[a.id]) ?? 0), 0)
  // What is owned and spent has to equal what is owed, put in and earned.
  const rest = total(['asset', 'expense']) - total(['liability', 'equity', 'income'])
  const equity = accounts.filter((a) => a.type === 'equity' && !typed[a.id]?.trim())
  const restAccount = rest !== 0 && equity.some((a) => a.id === restId) ? restId : null
  const tooLate = first !== null && date >= first
  const locked = company.locked_through !== null && date !== '' && date <= company.locked_through
  const post = useMutation({
    mutationFn: () =>
      api<{ entry: JournalEntry }>(`/companies/${company.id}/opening-balances`, {
        method: 'POST',
        body: { entry_date: date, balances: filled.map((a) => ({ account_id: a.id, amount_cents: toCents(typed[a.id]) })), rest_account_id: restAccount, reason },
      }),
    onSuccess: (posted) => {
      refresh()
      notify('Opening balances are set.')
      go(`/journal/${posted.entry.id}`, true)
    },
  })
  const group = ({ type, label }: (typeof TYPES)[number]) => {
    const rows = accounts.filter((a) => a.type === type)
    if (rows.length === 0) return null
    return (
      <Section key={type} title={label} action={<span className="num pr-2.5 font-semibold">{money(total([type]))}</span>}>
        <ul className="border-t border-line">
          {rows.map((a) => (
            <li key={a.id}>
              <label className="grid grid-cols-[4rem_minmax(0,1fr)_9rem] items-center gap-2 border-b border-line py-1">
                <span className="num text-muted">{a.code}</span>
                <span className="truncate">{a.name}</span>
                <Input
                  className="num text-right"
                  value={typed[a.id] ?? ''}
                  inputMode="decimal"
                  placeholder="0.00"
                  aria-invalid={unread.includes(a)}
                  onChange={(e) => setTyped({ ...typed, [a.id]: e.target.value })}
                />
              </label>
            </li>
          ))}
        </ul>
      </Section>
    )
  }
  const inYear = (type: AccountType) => type === 'income' || type === 'expense'
  return (
    <form
      className="space-y-5"
      onSubmit={(e) => {
        e.preventDefault()
        post.mutate()
      }}
    >
      <Field label="At the end of" hint={first ? `The books have entries or bank lines from ${day(first)} on, so this has to be an earlier day.` : 'The day before these books begin.'} className="max-w-md">
        <Input type="date" className="!w-40" value={date} onChange={(e) => setDate(e.target.value)} aria-invalid={tooLate || locked} required />
      </Field>
      {(tooLate || locked) && (
        <p role="status" className="text-bad">
          {tooLate ? `What happened from ${day(first)} on would count twice. Choose an earlier day.` : `The books are locked through ${day(company.locked_through)}, so opening balances can no longer be set on this day.`}
        </p>
      )}
      <p className="text-muted">Enter each amount as your old books show it. Use a minus for one that goes the other way, such as an overdrawn account, wear on equipment or losses so far.</p>
      {TYPES.filter((t) => !inYear(t.type)).map(group)}
      <Fold title="Income and expenses, if you start partway through a year">
        <div className="space-y-5">
          <p className="text-muted">What was earned and spent from the start of the year through that day.</p>
          {TYPES.filter((t) => inYear(t.type)).map(group)}
        </div>
      </Fold>
      <div className="space-y-3 rounded-lg bg-paper p-4">
        <p role="status" className={rest === 0 ? 'text-muted' : 'font-medium text-warn'}>
          {unread.length > 0
            ? `The amount for ${unread[0].name} cannot be read. Type it as 1234.56.`
            : filled.length === 0
              ? 'Enter at least one balance.'
              : rest === 0
                ? 'The balances agree.'
                : `${money(rest)} is not accounted for.`}
        </p>
        {rest !== 0 && unread.length === 0 && (
          <>
            <p className="text-muted">If your old books show this amount somewhere, add it above. Otherwise it is what the business was worth to its owners, and belongs to an equity account.</p>
            <Field label="Put it in" className="max-w-sm">
              <AccountPicker accounts={equity} value={restAccount} onPick={setRest} label="Equity account for the rest" />
            </Field>
          </>
        )}
        <Field label="Where the figures come from" hint="Kept with the entry, for whoever checks the books later.">
          <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Balance sheet of the old books, December 31" />
        </Field>
      </div>
      <ErrorNote error={post.error} />
      <div className="flex gap-2">
        <Button variant="primary" type="submit" busy={post.isPending} disabled={!date || tooLate || locked || unread.length > 0 || !filled.some((a) => toCents(typed[a.id])) || (rest !== 0 && restAccount === null) || !reason.trim()}>
          Set opening balances
        </Button>
        <Button variant="ghost" onClick={() => goBack('/accounts')}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
