import { useQuery } from '@tanstack/react-query'
import { BookText, SearchX } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type Company, type JournalEntry } from '../api'
import { AccountPicker } from '../combobox'
import { Evidence } from '../evidence'
import { count, day, toCents } from '../format'
import { go, useKept } from '../router'
import { Badge, Clip, Empty, ErrorNote, Field, FilterBar, Input, Loading, PageTitle, Row, SidePanel, Table, Td, Th, Two } from '../ui'

const NO_FILTER = { text: '', from: '', to: '', account: '' }
const MOST = 1000

/** What an entry moves: the accounts it takes from and the ones it adds to. */
function flow(entry: JournalEntry): string {
  const names = (sign: 1 | -1) => [...new Set(entry.lines.filter((l) => l.amount_cents * sign > 0).map((l) => l.account_name))].join(', ')
  return `${names(-1)} → ${names(1)}`
}
const size = (entry: JournalEntry) => entry.lines.reduce((sum, l) => sum + Math.max(l.amount_cents, 0), 0)

/** Every posted entry, newest first. */
export function Journal({ company }: { company: Company }) {
  const [filter, setFilter] = useKept('journal.filter', NO_FILTER)
  const [evidence, setEvidence] = useState<JournalEntry | null>(null)
  const set = (key: keyof typeof NO_FILTER) => (e: { target: { value: string } }) => setFilter({ ...filter, [key]: e.target.value })
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const journal = useQuery({
    queryKey: ['journal', company.id, filter.account],
    queryFn: () => api<JournalEntry[]>(`/companies/${company.id}/journal?limit=${MOST}${filter.account ? `&account_id=${filter.account}` : ''}`),
  })
  const all = journal.data ?? []
  const words = filter.text.trim().toLowerCase()
  const cents = toCents(filter.text)
  const shown = all.filter(
    (e) =>
      (!filter.from || e.entry_date >= filter.from) &&
      (!filter.to || e.entry_date <= filter.to) &&
      (!words || `#${e.seq} ${e.memo} ${e.lines.map((l) => `${l.account_code} ${l.account_name} ${l.memo}`).join(' ')}`.toLowerCase().includes(words) || (cents !== null && e.lines.some((l) => Math.abs(l.amount_cents) === Math.abs(cents)))),
  )

  return (
    <>
      <PageTitle title="Journal" />
      <FilterBar
        search={filter.text}
        onSearch={(text) => setFilter({ ...filter, text })}
        placeholder="Search memo, account, amount or #"
        active={[filter.from || filter.to, filter.account].filter(Boolean).length}
        clear={() => setFilter(NO_FILTER)}
        fields={
          <>
            <Field label="From">
              <Input type="date" value={filter.from} onChange={set('from')} />
            </Field>
            <Field label="To">
              <Input type="date" value={filter.to} onChange={set('to')} />
            </Field>
            <Field label="Account" className="col-span-2">
              <AccountPicker accounts={accounts.data ?? []} value={filter.account ? Number(filter.account) : null} none="All" onPick={(id) => setFilter({ ...filter, account: id === null ? '' : String(id) })} />
            </Field>
          </>
        }
      >
        {journal.data && <span className="num text-muted">{shown.length === all.length ? count(all.length, 'entry', 'entries') : `${shown.length} of ${all.length}`}</span>}
      </FilterBar>
      <ErrorNote error={journal.error ?? accounts.error} />
      {evidence && (
        <SidePanel title="Documents" subtitle={`Entry #${evidence.seq} · ${day(evidence.entry_date)}`} close={() => setEvidence(null)}>
          <Evidence key={evidence.id} companyId={company.id} target={{ entry_id: evidence.id }} />
        </SidePanel>
      )}
      {journal.isPending ? (
        <Loading rows={10} />
      ) : shown.length === 0 ? (
        <Empty icon={all.length === 0 ? BookText : SearchX}>{all.length === 0 ? 'Nothing has been posted yet.' : 'No entries match.'}</Empty>
      ) : (
        <Table
          head={
            <>
              <Th className="w-14">#</Th>
              <Th className="w-26">Date</Th>
              <Th>Entry</Th>
              <Th className="w-12">
                <span className="sr-only">Documents</span>
              </Th>
              <Th right className="w-28">
                Amount
              </Th>
            </>
          }
        >
          {shown.map((e) => {
            const undone = e.reversed_by_entry_id !== null || e.reverses_entry_id !== null
            return (
              <Row key={e.id} open={() => go(`/journal/${e.id}`)} selected={evidence?.id === e.id}>
                <Td className="num text-muted">{e.seq}</Td>
                <Td className="num text-muted">{day(e.entry_date)}</Td>
                <Td title={e.memo}>
                  <Two
                    muted={undone}
                    main={
                      <>
                        {e.memo || 'Journal entry'} {e.reversed_by_entry_id !== null && <Badge tone="warn">Reversed</Badge>}
                        {e.reverses_entry_id !== null && <Badge>Reversal</Badge>}
                      </>
                    }
                    sub={flow(e)}
                  />
                </Td>
                <Td className="!px-1">
                  <Clip count={e.documents} onClick={() => setEvidence(e)} />
                </Td>
                <Td right>{money(size(e))}</Td>
              </Row>
            )
          })}
        </Table>
      )}
      {all.length === MOST && <p className="py-3 text-muted">The newest {MOST} entries. Choose an account in the filter to reach older ones.</p>}
    </>
  )
}
