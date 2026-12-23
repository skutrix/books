import { keepPreviousData, useQuery } from '@tanstack/react-query'
import { ArrowLeftRight, BookText, SearchX } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type AccountRegister, type BankAccount, type Company } from '../api'
import { kindLabel } from '../chart'
import { Evidence } from '../evidence'
import { count, day, toPositiveCents } from '../format'
import { go, goBack, useKept } from '../router'
import { Badge, Button, Clip, cx, Empty, ErrorNote, Field, FilterBar, Input, Loading, PageTitle, Row, Select, SidePanel, Table, Td, Th, Two } from '../ui'

export const NO_FILTER = { text: '', from: '', to: '', min: '', max: '', side: '' }
type Filter = typeof NO_FILTER

/** One account's records, newest first, narrowed by words, dates, amount and direction. */
export function AccountPage({ company, id }: { company: Company; id: number }) {
  const base = `/companies/${company.id}`
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`${base}/accounts`) })
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`${base}/bank-accounts`) })
  const [filter, setFilter] = useKept<Filter>(`account.${id}.filter`, NO_FILTER)
  const [evidence, setEvidence] = useState<{ entry: number; title: string } | null>(null)
  const account = accounts.data?.find((a) => a.id === id)
  const bank = banks.data?.find((b) => b.ledger_account_id === id)
  // Liabilities, equity and income grow with credits; show every amount the way the account normally grows.
  const creditNormal = account !== undefined && account.type !== 'asset' && account.type !== 'expense'
  const natural = (cents: number) => (creditNormal ? -cents : cents) || 0

  const set = (key: keyof Filter) => (e: { target: { value: string } }) => setFilter({ ...filter, [key]: e.target.value })
  const [min, max] = [toPositiveCents(filter.min), toPositiveCents(filter.max)]
  const badAmount = (filter.min.trim() !== '' && min === null) || (filter.max.trim() !== '' && max === null)
  const params = new URLSearchParams()
  if (filter.text.trim()) params.set('text', filter.text.trim())
  if (filter.from) params.set('from', filter.from)
  if (filter.to) params.set('to', filter.to)
  if (min !== null) params.set('min_cents', String(min))
  if (max !== null) params.set('max_cents', String(max))
  if (filter.side) params.set('side', (filter.side === 'up') !== creditNormal ? 'debit' : 'credit')
  const query = params.toString()
  const register = useQuery({
    queryKey: ['register', company.id, id, query],
    queryFn: () => api<AccountRegister>(`${base}/accounts/${id}/register?${query}`),
    enabled: account !== undefined,
    placeholderData: keepPreviousData,
  })
  const r = register.data
  const narrowed = query !== ''

  if (!account)
    return (
      <>
        <PageTitle title="Account" back={() => goBack('/accounts')} />
        {accounts.isPending ? <Loading /> : <ErrorNote error={accounts.error ?? new Error('There is no such account.')} />}
      </>
    )
  return (
    <>
      <PageTitle
        back={() => goBack('/accounts')}
        title={account.name}
        meta={
          <>
            <span className="num">{account.code}</span>
            <span>{kindLabel(account.type, account.subtype)}</span>
            {!account.is_active && <Badge>Off</Badge>}
          </>
        }
        help={
          <>
            <p>A positive amount adds to this account. The balance counts every record, including ones the filters hide.</p>
            <p>Search looks in the payee, the memo, the other accounts, and what the bank called the payment.</p>
          </>
        }
      >
        {bank && (
          <Button icon={ArrowLeftRight} onClick={() => go(`/bank/${bank.id}`)}>
            Bank transactions
          </Button>
        )}
        {r && (
          <div className="ml-3 text-right">
            <div className="num text-lg leading-6 font-semibold">{money(natural(r.balance_cents))}</div>
            <div className="text-xs text-muted">Balance</div>
          </div>
        )}
      </PageTitle>
      <FilterBar
        search={filter.text}
        onSearch={(text) => setFilter({ ...filter, text })}
        placeholder="Search records"
        active={[filter.from || filter.to, filter.min || filter.max, filter.side].filter(Boolean).length}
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
            <Field label="Direction" className="col-span-2">
              <Select value={filter.side} onChange={set('side')}>
                <option value="">Both</option>
                <option value="up">Increases</option>
                <option value="down">Decreases</option>
              </Select>
            </Field>
            {badAmount && <p className="col-span-2 text-bad">Enter amounts as numbers, such as 67.95.</p>}
          </>
        }
      >
        {r && (
          <span className="num text-muted">
            {narrowed ? (
              <>
                {r.shown_lines} of {r.all_lines} · <strong className="font-semibold text-ink">{money(natural(r.shown_total_cents))}</strong>
              </>
            ) : (
              count(r.all_lines, 'record')
            )}
          </span>
        )}
      </FilterBar>
      <ErrorNote error={register.error} />
      {evidence && (
        <SidePanel title="Documents" subtitle={evidence.title} close={() => setEvidence(null)}>
          <Evidence key={evidence.entry} companyId={company.id} target={{ entry_id: evidence.entry }} />
        </SidePanel>
      )}
      {!r ? (
        !register.error && <Loading rows={10} />
      ) : r.lines.length === 0 ? (
        <Empty icon={r.all_lines === 0 ? BookText : SearchX}>{r.all_lines === 0 ? 'Nothing has been posted to this account yet.' : 'No records match.'}</Empty>
      ) : (
        <Table
          head={
            <>
              <Th className="w-26">Date</Th>
              <Th>Payee</Th>
              <Th className="w-56 @max-3xl:hidden">Other account</Th>
              <Th className="w-12">
                <span className="sr-only">Documents</span>
              </Th>
              <Th right className="w-28">
                Amount
              </Th>
              <Th right className="w-28 @max-2xl:hidden">
                Balance
              </Th>
            </>
          }
        >
          {r.lines.map((line) => {
            const undone = line.reversed_by_entry_id !== null || line.reverses_entry_id !== null
            const memo = line.memo || line.line_memo
            const title = line.payee || memo || `Entry #${line.seq}`
            return (
              <Row key={`${line.entry_id}-${line.balance_cents}-${line.amount_cents}`} open={() => go(`/journal/${line.entry_id}`)} selected={evidence?.entry === line.entry_id}>
                <Td className="num text-muted">{day(line.entry_date)}</Td>
                <Td title={[memo, line.line_memo !== memo && line.line_memo, line.bank_text && `Bank: ${line.bank_text}`].filter(Boolean).join('\n')}>
                  <Two
                    muted={undone}
                    main={
                      <>
                        {title} {line.reversed_by_entry_id !== null && <Badge tone="warn">Reversed</Badge>}
                        {line.reverses_entry_id !== null && <Badge>Reversal</Badge>}
                      </>
                    }
                    sub={line.payee ? memo : undefined}
                  />
                </Td>
                <Td className="truncate text-muted @max-3xl:hidden" title={line.other_accounts}>
                  {line.other_accounts}
                </Td>
                <Td className="!px-1">
                  <Clip count={line.documents} onClick={() => setEvidence({ entry: line.entry_id, title: `${title} · ${day(line.entry_date)}` })} />
                </Td>
                <Td right className={cx(natural(line.amount_cents) > 0 && 'text-accent')}>
                  {money(natural(line.amount_cents))}
                </Td>
                <Td right className="text-muted @max-2xl:hidden">
                  {money(natural(line.balance_cents))}
                </Td>
              </Row>
            )
          })}
        </Table>
      )}
      {r && r.lines.length < r.shown_lines && (
        <p className="py-3 text-muted">
          Showing the newest {r.lines.length} of {r.shown_lines}. Narrow the dates to see older ones.
        </p>
      )}
    </>
  )
}
