// Narrowing a list of money records by words, dates, amount and direction. The backend does the narrowing, over all of them.

import type { ReactNode } from 'react'
import { AccountPicker } from './combobox'
import type { Account } from './api'
import { toPositiveCents } from './format'
import { useKept } from './router'
import { Field, FilterBar, Input, Select } from './ui'

export const NO_FILTER = { text: '', from: '', to: '', min: '', max: '', side: '', account: '' }
export type RecordFilter = typeof NO_FILTER

const amounts = (filter: RecordFilter) => [toPositiveCents(filter.min), toPositiveCents(filter.max)]

/** The filter as the backend takes it. `flip` is for accounts that grow with credits. */
export function filterQuery(filter: RecordFilter, flip = false): string {
  const [min, max] = amounts(filter)
  const params = new URLSearchParams()
  if (filter.text.trim()) params.set('text', filter.text.trim())
  if (filter.from) params.set('from', filter.from)
  if (filter.to) params.set('to', filter.to)
  if (min !== null) params.set('min_cents', String(min))
  if (max !== null) params.set('max_cents', String(max))
  if (filter.side) params.set('side', (filter.side === 'up') !== flip ? 'debit' : 'credit')
  if (filter.account) params.set('account_id', filter.account)
  return params.toString()
}

export const useRecordFilter = (key: string) => useKept<RecordFilter>(key, NO_FILTER)

/** `directions` names money going up and down in this list; `accounts` offers narrowing to one of them. */
export function RecordFilterBar({ filter, setFilter, placeholder, directions, accounts, children }: { filter: RecordFilter; setFilter: (filter: RecordFilter) => void; placeholder: string; directions?: [string, string]; accounts?: Account[]; children?: ReactNode }) {
  const set = (key: keyof RecordFilter) => (e: { target: { value: string } }) => setFilter({ ...filter, [key]: e.target.value })
  const [min, max] = amounts(filter)
  const badAmount = (filter.min.trim() !== '' && min === null) || (filter.max.trim() !== '' && max === null)
  return (
    <FilterBar
      search={filter.text}
      onSearch={(text) => setFilter({ ...filter, text })}
      placeholder={placeholder}
      active={[filter.from || filter.to, filter.min || filter.max, filter.side, filter.account].filter(Boolean).length}
      clear={() => setFilter(NO_FILTER)}
      fields={
        <>
          <Field label="From">
            <Input type="date" value={filter.from} onChange={set('from')} />
          </Field>
          <Field label="To">
            <Input type="date" value={filter.to} onChange={set('to')} />
          </Field>
          <Field label="Amount from">
            <Input value={filter.min} onChange={set('min')} placeholder="0.00" inputMode="decimal" />
          </Field>
          <Field label="Amount to">
            <Input value={filter.max} onChange={set('max')} placeholder="0.00" inputMode="decimal" />
          </Field>
          {directions && (
            <Field label="Direction" className="col-span-2">
              <Select value={filter.side} onChange={set('side')}>
                <option value="">Both</option>
                <option value="up">{directions[0]}</option>
                <option value="down">{directions[1]}</option>
              </Select>
            </Field>
          )}
          {accounts && (
            <Field label="Account" className="col-span-2">
              <AccountPicker accounts={accounts} value={filter.account ? Number(filter.account) : null} none="All" onPick={(id) => setFilter({ ...filter, account: id === null ? '' : String(id) })} />
            </Field>
          )}
          {badAmount && <p className="col-span-2 text-bad">Enter amounts as numbers, such as 67.95.</p>}
        </>
      }
    >
      {children}
    </FilterBar>
  )
}
