import { Plus, X } from 'lucide-react'
import { useState } from 'react'
import { money, type Account, type JournalEntry } from './api'
import { AccountPicker } from './combobox'
import { plainAmount, toPositiveCents } from './format'
import { Button, IconButton, Input } from './ui'

/** A line of an entry while it is being typed. */
export type DraftLine = { account_id: number | null; debit: string; credit: string; memo: string }

const BLANK: DraftLine = { account_id: null, debit: '', credit: '', memo: '' }

export const draftOf = (lines: JournalEntry['lines']): DraftLine[] =>
  lines.map((l) => ({ account_id: l.account_id, debit: l.amount_cents > 0 ? plainAmount(l.amount_cents) : '', credit: l.amount_cents < 0 ? plainAmount(-l.amount_cents) : '', memo: l.memo }))

/** The line's amount in cents, a credit below zero; null until it has one amount on one side. */
function centsOf(line: DraftLine): number | null {
  const [debit, credit] = [line.debit, line.credit].map((typed) => (typed.trim() ? toPositiveCents(typed) : 0))
  return debit === null || credit === null || (debit > 0 && credit > 0) || debit + credit === 0 ? null : debit - credit
}

/** The lines of an entry being written. `ready` holds them as the backend takes them, once they are complete and balance. */
export function useEntryLines(initial: DraftLine[] = [BLANK, BLANK]) {
  const [lines, setLines] = useState(initial)
  const amounts = lines.map(centsOf)
  const total = (sign: 1 | -1) => amounts.reduce<number>((sum, a) => sum + Math.max((a ?? 0) * sign, 0), 0)
  const [debits, credits] = [total(1), total(-1)]
  const complete = lines.every((l, i) => l.account_id !== null && amounts[i] !== null)
  const ready = complete && debits === credits ? lines.map((l, i) => ({ account_id: l.account_id, amount_cents: amounts[i], memo: l.memo })) : null
  return { lines, setLines, debits, credits, complete, ready }
}

const COLUMNS = 'grid grid-cols-[minmax(0,3fr)_6rem_6rem_minmax(0,2fr)_2rem] gap-2'

/** The accounts an entry moves, a line for each. `fixed` are accounts whose lines a bank line decides. */
export function EntryLines({ entry, accounts, fixed }: { entry: ReturnType<typeof useEntryLines>; accounts: Account[]; fixed?: Set<number> }) {
  const { lines, setLines, debits, credits, complete } = entry
  const setLine = (i: number, patch: Partial<DraftLine>) => setLines(lines.map((l, at) => (at === i ? { ...l, ...patch } : l)))
  const usable = accounts.filter((a) => a.is_active || lines.some((l) => l.account_id === a.id))
  return (
    <div className="space-y-2">
      <div className={`${COLUMNS} text-xs font-medium text-muted`} aria-hidden>
        <span>Account</span>
        <span>Debit</span>
        <span>Credit</span>
        <span>Note</span>
      </div>
      {lines.map((line, i) => {
        const kept = line.account_id !== null && fixed?.has(line.account_id)
        return (
          <div key={i} title={kept ? 'Fixed by the bank line this entry accounts for' : undefined} className={COLUMNS}>
            <AccountPicker label={`Account of line ${i + 1}`} accounts={usable} value={line.account_id} disabled={kept} onPick={(id) => id !== null && setLine(i, { account_id: id })} />
            <Input className="num text-right" aria-label={`Debit of line ${i + 1}`} value={line.debit} disabled={kept} inputMode="decimal" onChange={(e) => setLine(i, { debit: e.target.value, credit: e.target.value ? '' : line.credit })} />
            <Input className="num text-right" aria-label={`Credit of line ${i + 1}`} value={line.credit} disabled={kept} inputMode="decimal" onChange={(e) => setLine(i, { credit: e.target.value, debit: e.target.value ? '' : line.debit })} />
            <Input aria-label={`Note of line ${i + 1}`} value={line.memo} onChange={(e) => setLine(i, { memo: e.target.value })} />
            {!kept && lines.length > 2 && <IconButton icon={X} label={`Remove line ${i + 1}`} onClick={() => setLines(lines.filter((_, at) => at !== i))} />}
          </div>
        )
      })}
      <div className={`${COLUMNS} items-center`}>
        <Button icon={Plus} variant="ghost" className="-ml-3 justify-self-start" onClick={() => setLines([...lines, BLANK])}>
          Add line
        </Button>
        <span className="num px-2.5 text-right font-medium" aria-label="Total debits">
          {money(debits)}
        </span>
        <span className="num px-2.5 text-right font-medium" aria-label="Total credits">
          {money(credits)}
        </span>
      </div>
      <p role="status" className={debits !== credits ? 'text-bad' : 'text-muted'}>
        {debits !== credits ? `Debits and credits differ by ${money(Math.abs(debits - credits))}.` : !complete && 'Each line needs an account and one amount, as a debit or as a credit.'}
      </p>
    </div>
  )
}
