import { useQuery } from '@tanstack/react-query'
import { ArrowLeftRight, BookText, SearchX } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type AccountRegister, type BankAccount, type Company, type RegisterLine } from '../api'
import { kindLabel } from '../chart'
import { Evidence } from '../evidence'
import { count, day } from '../format'
import { LongList, ROW, useLongList } from '../longlist'
import { filterQuery, RecordFilterBar, useRecordFilter } from '../recordfilter'
import { go, goBack } from '../router'
import { Badge, Button, Clip, cx, Empty, ErrorNote, Loading, PageTitle, Row, SidePanel, Td, Th, Two } from '../ui'

/** One account's records, newest first, narrowed by words, dates, amount and direction. */
export function AccountPage({ company, id }: { company: Company; id: number }) {
  const base = `/companies/${company.id}`
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`${base}/accounts`) })
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`${base}/bank-accounts`) })
  const [filter, setFilter] = useRecordFilter(`account.${id}.filter`)
  const [evidence, setEvidence] = useState<{ entry: number; title: string } | null>(null)
  const account = accounts.data?.find((a) => a.id === id)
  const bank = banks.data?.find((b) => b.ledger_account_id === id)
  // Liabilities, equity and income grow with credits; show every amount the way the account normally grows.
  const creditNormal = account !== undefined && account.type !== 'asset' && account.type !== 'expense'
  const natural = (cents: number) => (creditNormal ? -cents : cents) || 0

  const query = filterQuery(filter, creditNormal)
  const register = useLongList<AccountRegister, RegisterLine>({
    name: ['register', company.id, id],
    path: `${base}/accounts/${id}/register?${query}`,
    total: (r) => r.shown_lines,
    rows: (r) => r.lines,
    enabled: account !== undefined,
  })
  const r = register.answer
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
      <ErrorNote error={register.error} />
      {evidence && (
        <SidePanel title="Documents" subtitle={evidence.title} close={() => setEvidence(null)}>
          <Evidence key={evidence.entry} companyId={company.id} target={{ entry_id: evidence.entry }} />
        </SidePanel>
      )}
      <LongList
        list={register}
        months={r?.months ?? []}
        columns={6}
        bar={
          <RecordFilterBar filter={filter} setFilter={setFilter} placeholder="Search records" directions={['Increases', 'Decreases']}>
            {r && (
              <span className="num text-muted">
                {narrowed ? (
                  <>
                    {r.shown_lines.toLocaleString('en-US')} of {r.all_lines.toLocaleString('en-US')} · <strong className="font-semibold text-ink">{money(natural(r.shown_total_cents))}</strong>
                  </>
                ) : (
                  count(r.all_lines, 'record')
                )}
              </span>
            )}
          </RecordFilterBar>
        }
        empty={
          r ? (
            <Empty icon={r.all_lines === 0 ? BookText : SearchX}>{r.all_lines === 0 ? 'Nothing has been posted to this account yet.' : 'No records match.'}</Empty>
          ) : (
            !register.error && <Loading rows={10} />
          )
        }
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
        row={(line, index) => {
          const undone = line.reversed_by_entry_id !== null || line.reverses_entry_id !== null
          const memo = line.memo || line.line_memo
          const title = line.payee || memo || `Entry #${line.seq}`
          return (
            <Row key={`${line.entry_id}-${line.balance_cents}-${line.amount_cents}`} index={index} height={ROW} open={() => go(`/journal/${line.entry_id}`)} selected={evidence?.entry === line.entry_id}>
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
        }}
      />
    </>
  )
}
