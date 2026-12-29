import { useQuery } from '@tanstack/react-query'
import { BookText, Plus, SearchX } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type Company, type JournalEntry, type JournalPage } from '../api'
import { Evidence } from '../evidence'
import { count, day } from '../format'
import { LongList, ROW, useLongList } from '../longlist'
import { filterQuery, RecordFilterBar, useRecordFilter } from '../recordfilter'
import { go } from '../router'
import { Badge, Button, Clip, Empty, ErrorNote, Loading, PageTitle, Row, SidePanel, Td, Th, Two } from '../ui'

/** What an entry moves: the accounts it takes from and the ones it adds to. */
function flow(entry: JournalEntry): string {
  const names = (sign: 1 | -1) => [...new Set(entry.lines.filter((l) => l.amount_cents * sign > 0).map((l) => l.account_name))].join(', ')
  return `${names(-1)} → ${names(1)}`
}
const size = (entry: JournalEntry) => entry.lines.reduce((sum, l) => sum + Math.max(l.amount_cents, 0), 0)

/** Every posted entry, newest day first. */
export function Journal({ company }: { company: Company }) {
  const [filter, setFilter] = useRecordFilter('journal.filter')
  const [evidence, setEvidence] = useState<JournalEntry | null>(null)
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const query = filterQuery(filter)
  const journal = useLongList<JournalPage, JournalEntry>({
    name: ['journal', company.id],
    path: `/companies/${company.id}/journal?${query}`,
    total: (j) => j.shown_entries,
    rows: (j) => j.entries,
  })
  const j = journal.answer

  return (
    <>
      <PageTitle title="Journal">
        <Button icon={Plus} onClick={() => go('/journal/new')}>
          New entry
        </Button>
      </PageTitle>
      <ErrorNote error={journal.error ?? accounts.error} />
      {evidence && (
        <SidePanel title="Documents" subtitle={`Entry #${evidence.seq} · ${day(evidence.entry_date)}`} close={() => setEvidence(null)}>
          <Evidence key={evidence.id} companyId={company.id} target={{ entry_id: evidence.id }} />
        </SidePanel>
      )}
      <LongList
        list={journal}
        months={j?.months ?? []}
        columns={5}
        bar={
          <RecordFilterBar filter={filter} setFilter={setFilter} placeholder="Search memo, account, amount or #" accounts={accounts.data ?? []}>
            {j && <span className="num text-muted">{query ? `${j.shown_entries.toLocaleString('en-US')} of ${j.all_entries.toLocaleString('en-US')}` : count(j.all_entries, 'entry', 'entries')}</span>}
          </RecordFilterBar>
        }
        empty={
          j ? (
            <Empty icon={j.all_entries === 0 ? BookText : SearchX}>{j.all_entries === 0 ? 'Nothing has been posted yet.' : 'No entries match.'}</Empty>
          ) : (
            !journal.error && <Loading rows={10} />
          )
        }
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
        row={(e, index) => {
          const undone = e.reversed_by_entry_id !== null || e.reverses_entry_id !== null
          return (
            <Row key={e.id} index={index} height={ROW} open={() => go(`/journal/${e.id}`)} selected={evidence?.id === e.id}>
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
        }}
      />
    </>
  )
}
