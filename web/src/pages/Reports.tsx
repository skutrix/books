import { useQuery } from '@tanstack/react-query'
import { FileDown } from 'lucide-react'
import { useState } from 'react'
import { api, money, type AccountType, type BalanceSheet, type Company, type ProfitAndLoss, type ReportLine, type ReportSection, type TrialBalanceRow } from '../api'
import { ExportPanel } from '../exporting'
import { day, isoDay, today } from '../format'
import { go, keep, useKept } from '../router'
import { Button, cx, ErrorNote, Input, Loading, Notice, PageTitle, Select, Tabs } from '../ui'
import { NO_FILTER } from '../recordfilter'

type Period = { preset: string; from: string; to: string }
type Range = { from: string; to: string }

function presets(): (Period & { label: string })[] {
  const now = new Date()
  const y = now.getFullYear()
  const to = isoDay(now)
  return [
    { preset: 'ytd', label: 'This year to date', from: `${y}-01-01`, to },
    { preset: 'quarter', label: 'This quarter to date', from: isoDay(new Date(y, Math.floor(now.getMonth() / 3) * 3, 1)), to },
    { preset: 'month', label: 'This month to date', from: isoDay(new Date(y, now.getMonth(), 1)), to },
    { preset: 'last-year', label: 'Last year', from: `${y - 1}-01-01`, to: `${y - 1}-12-31` },
    { preset: 'all', label: 'All dates', from: '', to: '' },
  ]
}

/** Opens an account's records for the same dates as the report the figure came from. */
function openAccount(id: number, range: Range) {
  keep(`account.${id}.filter`, { ...NO_FILTER, ...range })
  go(`/accounts/${id}`)
}

function Line({ line, range }: { line: ReportLine; range: Range }) {
  const id = line.account_id
  return (
    <tr className={cx(id !== null && 'hover:bg-paper')}>
      <td className="border-b border-line py-1.5 pr-3 pl-4">
        {id === null ? (
          <span className="text-muted">{line.name}</span>
        ) : (
          <button type="button" className="rounded text-left hover:text-accent" onClick={() => openAccount(id, range)}>
            <span className="num mr-2.5 text-muted">{line.code}</span>
            {line.name}
          </button>
        )}
      </td>
      <td className="num w-36 border-b border-line py-1.5 text-right">{money(line.amount_cents)}</td>
    </tr>
  )
}

function Part({ title, section, range }: { title: string; section: ReportSection; range: Range }) {
  return (
    <tbody>
      <tr>
        <th scope="colgroup" className="pt-5 pb-1.5 text-left font-semibold">
          {title}
        </th>
        <td />
      </tr>
      {section.lines.map((line, i) => (
        <Line key={i} line={line} range={range} />
      ))}
      <tr className="font-medium">
        <td className="py-1.5 pl-4">Total {title.toLowerCase()}</td>
        <td className="num py-1.5 text-right">{money(section.total_cents)}</td>
      </tr>
    </tbody>
  )
}

function Total({ label, cents }: { label: string; cents: number }) {
  return (
    <tbody>
      <tr className="text-[15px] font-semibold">
        <td className="border-t border-ink/60 pt-2.5">{label}</td>
        <td className="num border-t border-ink/60 pt-2.5 text-right">{money(cents)}</td>
      </tr>
    </tbody>
  )
}

const sheet = 'w-full border-separate border-spacing-0'

function ProfitAndLossSheet({ company, period }: { company: Company; period: Period }) {
  const query = new URLSearchParams(Object.entries({ from: period.from, to: period.to }).filter(([, v]) => v)).toString()
  const report = useQuery({
    queryKey: ['profit-and-loss', company.id, period.from, period.to],
    queryFn: () => api<ProfitAndLoss>(`/companies/${company.id}/reports/profit-and-loss${query ? `?${query}` : ''}`),
  })
  const r = report.data
  if (!r) return report.error ? <ErrorNote error={report.error} /> : <Loading rows={10} />
  return (
    <table className={sheet}>
      <Part title="Income" section={r.income} range={period} />
      <Part title="Expenses" section={r.expenses} range={period} />
      <tbody>
        <tr>
          <td className="h-3" />
        </tr>
      </tbody>
      <Total label={r.net_income_cents < 0 ? 'Net loss' : 'Net income'} cents={r.net_income_cents} />
    </table>
  )
}

function BalanceSheetSheet({ company, asOf }: { company: Company; asOf: string }) {
  const report = useQuery({
    queryKey: ['balance-sheet', company.id, asOf],
    queryFn: () => api<BalanceSheet>(`/companies/${company.id}/reports/balance-sheet?as_of=${asOf}`),
  })
  const r = report.data
  if (!r) return report.error ? <ErrorNote error={report.error} /> : <Loading rows={10} />
  const range = { from: '', to: asOf }
  return (
    <>
      {!r.balanced && <Notice tone="bad">Assets do not equal liabilities plus equity. This should never happen; check the ledger on Home.</Notice>}
      <table className={sheet}>
        <Part title="Assets" section={r.assets} range={range} />
        <Part title="Liabilities" section={r.liabilities} range={range} />
        <Part title="Equity" section={r.equity} range={range} />
        <tbody>
          <tr>
            <td className="h-3" />
          </tr>
        </tbody>
        <Total label="Total liabilities and equity" cents={r.liabilities_and_equity_cents} />
      </table>
    </>
  )
}

const TYPES: [AccountType, string][] = [
  ['asset', 'Assets'],
  ['liability', 'Liabilities'],
  ['equity', 'Equity'],
  ['income', 'Income'],
  ['expense', 'Expenses'],
]

function TrialBalanceSheet({ company, asOf }: { company: Company; asOf: string }) {
  const balances = useQuery({
    queryKey: ['trial-balance', company.id, asOf],
    queryFn: () => api<TrialBalanceRow[]>(`/companies/${company.id}/trial-balance?as_of=${asOf}`),
  })
  if (!balances.data) return balances.error ? <ErrorNote error={balances.error} /> : <Loading rows={10} />
  const rows = balances.data.filter((r) => r.balance_cents !== 0)
  const sum = (sign: 1 | -1) => rows.reduce((s, r) => s + Math.max(sign * r.balance_cents, 0), 0)
  return (
    <table className={sheet}>
      <thead>
        <tr className="text-xs text-muted">
          <th className="pt-3 text-left font-medium">Account</th>
          <th className="w-36 pt-3 text-right font-medium">Debit</th>
          <th className="w-36 pt-3 text-right font-medium">Credit</th>
        </tr>
      </thead>
      {TYPES.map(([type, label]) => {
        const part = rows.filter((r) => r.type === type)
        if (part.length === 0) return null
        return (
          <tbody key={type}>
            <tr>
              <th scope="colgroup" className="pt-4 pb-1.5 text-left font-semibold">
                {label}
              </th>
            </tr>
            {part.map((r) => (
              <tr key={r.account_id} className="hover:bg-paper">
                <td className="border-b border-line py-1.5 pr-3 pl-4">
                  <button type="button" className="rounded text-left hover:text-accent" onClick={() => openAccount(r.account_id, { from: '', to: asOf })}>
                    <span className="num mr-2.5 text-muted">{r.code}</span>
                    {r.name}
                  </button>
                </td>
                <td className="num border-b border-line text-right">{r.balance_cents > 0 && money(r.balance_cents)}</td>
                <td className="num border-b border-line text-right">{r.balance_cents < 0 && money(-r.balance_cents)}</td>
              </tr>
            ))}
          </tbody>
        )
      })}
      <tbody>
        <tr>
          <td className="h-3" />
        </tr>
        <tr className="text-[15px] font-semibold">
          <td className="border-t border-ink/60 pt-2.5">Total</td>
          <td className="num border-t border-ink/60 pt-2.5 text-right">{money(sum(1))}</td>
          <td className="num border-t border-ink/60 pt-2.5 text-right">{money(sum(-1))}</td>
        </tr>
      </tbody>
    </table>
  )
}

const REPORTS = [
  { id: 'profit-and-loss', label: 'Profit and loss' },
  { id: 'balance-sheet', label: 'Balance sheet' },
  { id: 'trial-balance', label: 'Trial balance' },
]

export function Reports({ company, view }: { company: Company; view?: string }) {
  const options = presets()
  const [period, setPeriod] = useKept<Period>('reports.period', options[0])
  const [exporting, setExporting] = useState(false)
  const shown = REPORTS.some((r) => r.id === view) ? view! : REPORTS[0].id
  const snapshot = shown !== 'profit-and-loss'
  // The balances are a snapshot at the period's last day.
  const asOf = period.to || today()
  const edit = (key: 'from' | 'to') => (e: { target: { value: string } }) => setPeriod({ ...period, preset: 'custom', [key]: e.target.value })

  return (
    <div className="max-w-3xl">
      <PageTitle title="Reports">
        <Select
          aria-label="Period"
          className="w-44"
          value={period.preset}
          onChange={(e) => {
            const found = options.find((o) => o.preset === e.target.value)
            setPeriod(found ? { preset: found.preset, from: found.from, to: found.to } : { ...period, preset: 'custom' })
          }}
        >
          {options.map((o) => (
            <option key={o.preset} value={o.preset}>
              {o.label}
            </option>
          ))}
          <option value="custom">Custom dates</option>
        </Select>
        {period.preset === 'custom' && (
          <>
            {!snapshot && <Input type="date" className="w-34" aria-label="From" value={period.from} onChange={edit('from')} />}
            <Input type="date" className="w-34" aria-label={snapshot ? 'As of' : 'To'} value={period.to} onChange={edit('to')} />
          </>
        )}
        <Button icon={FileDown} onClick={() => setExporting(true)}>
          Export
        </Button>
      </PageTitle>
      {exporting && <ExportPanel company={company} from={period.from} to={period.to} close={() => setExporting(false)} />}
      <Tabs label="Report" value={shown} onChange={(id) => go(`/reports/${id}`, true)} tabs={REPORTS} />
      <p className="text-muted">
        {snapshot ? `As of ${day(asOf)}` : period.from || period.to ? `${day(period.from) || 'The beginning'} – ${day(period.to) || 'today'}` : 'All dates'} · {company.tax_basis === 'cash' ? 'Cash' : 'Accrual'} basis
      </p>
      {shown === 'profit-and-loss' && <ProfitAndLossSheet company={company} period={period} />}
      {shown === 'balance-sheet' && <BalanceSheetSheet company={company} asOf={asOf} />}
      {shown === 'trial-balance' && <TrialBalanceSheet company={company} asOf={asOf} />}
    </div>
  )
}
