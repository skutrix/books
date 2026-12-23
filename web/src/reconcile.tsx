import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { api, money, type BankAccount, type Company, type Reconciliation, type ReconciliationReport } from './api'
import { useSource } from './connection'
import { count, day, toCents, today } from './format'
import { useRefresh } from './refresh'
import { go } from './router'
import { Button, cx, ErrorNote, Field, Fold, Input, Notice, Section, Table, Td, Two } from './ui'

function Line({ label, cents, strong, hint }: { label: string; cents: number | null; strong?: boolean; hint?: string }) {
  return (
    <tr className={cx(strong && 'font-semibold')}>
      <Td>
        {label}
        {hint && <span className="ml-2 font-normal text-muted">{hint}</span>}
      </Td>
      <Td right className="w-32">
        {cents !== null && money(cents || 0)}
      </Td>
    </tr>
  )
}

/** Checks an account against a balance typed in from a statement or the service's own page. */
export function BalanceCheck({ company, bank }: { company: Company; bank: BankAccount }) {
  const refresh = useRefresh()
  const [asOf, setAsOf] = useState(today())
  const [balance, setBalance] = useState('')
  const cents = toCents(balance)
  const base = `/companies/${company.id}/bank-accounts/${bank.id}`
  const report = useQuery({
    queryKey: ['reconciliation', company.id, bank.id, asOf, cents],
    queryFn: () => api<ReconciliationReport>(`${base}/reconciliation?as_of=${asOf}${cents === null ? '' : `&statement_balance_cents=${cents}`}`),
    enabled: !!asOf,
  })
  const record = useMutation({
    mutationFn: () => api<Reconciliation>(`${base}/reconciliation`, { method: 'POST', body: { as_of: asOf, statement_balance_cents: cents, note: 'Recorded by the owner' } }),
    onSuccess: refresh,
  })
  const r = report.data
  const where = useSource(bank.feed)?.api?.service ?? 'the bank'
  const agrees = r?.difference_cents === 0
  const already = r?.last_recorded && r.last_recorded.statement_date === asOf && r.last_recorded.statement_balance_cents === cents
  const items = r ? r.in_books_not_at_bank.length + r.at_bank_not_in_books.length : 0
  return (
    <Section title="Check a balance" action={r?.last_recorded && <span className="text-muted">Last agreed {day(r.last_recorded.statement_date)}</span>}>
      <div className="mb-3 flex flex-wrap items-end gap-3">
        <Field label="On" className="w-36">
          <Input type="date" value={asOf} onChange={(e) => setAsOf(e.target.value)} />
        </Field>
        <Field label={`Balance at ${where}`} className="w-36">
          <Input value={balance} onChange={(e) => setBalance(e.target.value)} placeholder="0.00" inputMode="decimal" />
        </Field>
        {r?.imported_from && r.imported_through && (
          <span className="pb-1.5 text-muted">
            Lines imported {day(r.imported_from)} – {day(r.imported_through)}
          </span>
        )}
      </div>
      <div className="space-y-3">
        <ErrorNote error={report.error ?? record.error} />
        {balance.trim() !== '' && cents === null && <p className="text-bad">Enter the balance as a number, such as 1,234.56.</p>}
        {r && (
          <>
            {r.difference_cents !== null &&
              (agrees ? (
                <Notice
                  tone="good"
                  action={
                    already ? (
                      <span className="shrink-0">Recorded</span>
                    ) : (
                      <Button variant="primary" busy={record.isPending} onClick={() => record.mutate()}>
                        Record
                      </Button>
                    )
                  }
                >
                  The books agree with {where}.
                </Notice>
              ) : (
                <Notice>
                  Off by {money(Math.abs(r.difference_cents))}. Look for lines missing from the imports, or entries booked twice.
                </Notice>
              ))}
            <div className="border-t border-line">
              <Table>
                <Line label="Balance in the books" cents={r.ledger_balance_cents} />
                <Line label={`Not yet at ${where}`} cents={-r.in_books_not_at_bank_cents} hint={count(r.in_books_not_at_bank.length, 'entry', 'entries')} />
                <Line label="Not yet in the books" cents={r.at_bank_not_in_books_cents} hint={count(r.at_bank_not_in_books.length, 'line')} />
                <Line label={`${where === 'the bank' ? 'The bank' : where} should show`} cents={r.expected_statement_cents} strong />
              </Table>
            </div>
            {items > 0 && (
              <Fold title={`What is in between (${items})`}>
                <div className="border-t border-line">
                  <Table>
                    {r.in_books_not_at_bank.map((l) => (
                      <tr key={`e${l.entry_id}`}>
                        <Td className="num w-26 text-muted">{day(l.entry_date)}</Td>
                        <Td>
                          <button type="button" className="block w-full rounded text-left hover:text-accent" onClick={() => go(`/journal/${l.entry_id}`)}>
                            <Two main={l.memo || 'Journal entry'} sub={`Entry #${l.seq} · in the books only`} />
                          </button>
                        </Td>
                        <Td right className="w-28">
                          {money(l.amount_cents)}
                        </Td>
                      </tr>
                    ))}
                    {r.at_bank_not_in_books.map((t) => (
                      <tr key={`t${t.id}`}>
                        <Td className="num w-26 text-muted">{day(t.posted_date)}</Td>
                        <Td>
                          <Two main={t.description} sub={`At ${where} only`} />
                        </Td>
                        <Td right className="w-28">
                          {money(t.amount_cents)}
                        </Td>
                      </tr>
                    ))}
                  </Table>
                </div>
              </Fold>
            )}
          </>
        )}
      </div>
    </Section>
  )
}
