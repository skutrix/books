import { useMutation, useQuery } from '@tanstack/react-query'
import { Archive, Bot, CircleCheck, CircleSlash, Ellipsis, EyeOff, FileQuestion, FileText, Globe, Hourglass, ListChecks, ListTodo, RefreshCw, ScanText, SearchX, Trash2, Unlink, Upload, type LucideIcon } from 'lucide-react'
import { useRef, useState } from 'react'
import { api, DOCUMENT_KINDS, DOCUMENT_STATES, KIND_LABELS, money, uploadDocument, type Company, type DeletedDocument, type DocumentHit, type DocumentInfo, type DocumentPage, type IntakeOutcome, type MissingReport, type Rejection } from '../api'
import { DeletePanel, mailedFrom } from '../deleting'
import { DOCUMENT_FILES, documentName } from '../evidence'
import { count, day, toCents, when } from '../format'
import { LongList, ROW, useLongList } from '../longlist'
import { useRefresh } from '../refresh'
import { go, keep, useKept } from '../router'
import { useNotify } from '../undo'
import { Button, cx, Empty, ErrorNote, Field, FilterBar, Input, Loading, Menu, Notice, PageTitle, Row, Section, Select, SidePanel, State, Tabs, Td, Th, Two } from '../ui'
import { FetchPanel, MissingList, MissingRulesPanel } from './Missing'

const ICONS: Record<string, LucideIcon> = { matched: CircleCheck, looking: Hourglass, unmatched: Unlink, needs_look: FileQuestion, no_charge: CircleSlash, unread: ScanText, in_review: Hourglass, filed: Archive, set_aside: EyeOff }

/** Where a document stands. The settled ones are an icon in lists, so the ones that need something stand out. */
export function DocumentState({ state, compact }: { state: string; compact?: boolean }) {
  const s = DOCUMENT_STATES[state]
  return <State icon={ICONS[state] ?? FileText} tone={s?.tone} label={s?.label ?? state} title={compact ? `${s?.label}. ${s?.hint}` : s?.hint} />
}

const NO_FILTER = { text: '', kind: '', from: '', to: '', amount: '' }

/** What happened to each file that was just offered. */
function OutcomesPanel({ outcomes, close }: { outcomes: IntakeOutcome[]; close: () => void }) {
  const kept = outcomes.filter((o) => o.result === 'kept')
  const matched = kept.filter((o) => o.document?.state === 'matched').length
  return (
    <SidePanel title={`${count(kept.length, 'file')} added`} subtitle={kept.length > 0 ? `${matched} matched to a record` : undefined} close={close}>
      <ul className="border-t border-line">
        {outcomes.map((o, i) => (
          <li key={i} className="border-b border-line py-2">
            <div className="flex items-start justify-between gap-3">
              {o.document ? (
                <button type="button" className="min-w-0 rounded text-left font-medium break-words hover:text-accent" onClick={() => go(`/documents/${o.document!.id}`)}>
                  {o.filename}
                </button>
              ) : (
                <span className="min-w-0 font-medium break-words">{o.filename}</span>
              )}
              {o.result === 'rejected' ? <State icon={FileQuestion} tone="bad" label="Not taken" /> : o.result === 'duplicate' ? <State icon={CircleCheck} label="Already here" /> : o.document && <DocumentState state={o.document.state} />}
            </div>
            <div className="text-xs text-muted">{o.statement ?? (o.matched.length > 0 ? o.matched.join('; ') : o.reason)}</div>
          </li>
        ))}
      </ul>
    </SidePanel>
  )
}

/** Files that are not among the documents, and why. */
function GonePanel({ rejections, deletions, close }: { rejections: Rejection[]; deletions: DeletedDocument[]; close: () => void }) {
  return (
    <SidePanel title="Turned away and deleted" close={close}>
      {rejections.length > 0 && (
        <Section title="Turned away">
          <ul className="border-t border-line">
            {rejections.map((r) => (
              <li key={r.id} className="border-b border-line py-2">
                <div className="font-medium break-words">{r.filename}</div>
                <div className="text-muted">{r.reason}</div>
                <div className="text-xs text-muted">
                  {when(r.rejected_at)}
                  {r.document_id !== null && (
                    <>
                      {' · '}
                      <button type="button" className="text-accent hover:underline" onClick={() => go(`/documents/${r.document_id}`)}>
                        Open the kept one
                      </button>
                    </>
                  )}
                </div>
              </li>
            ))}
          </ul>
        </Section>
      )}
      {deletions.length > 0 && (
        <Section title="Deleted">
          <ul className="border-t border-line">
            {deletions.map((x) => (
              <li key={x.id} className="border-b border-line py-2">
                <div className="font-medium break-words">{x.filename}</div>
                <div className="text-muted">{x.note}</div>
                <div className="text-xs text-muted">{when(x.deleted_at)}</div>
              </li>
            ))}
          </ul>
        </Section>
      )}
    </SidePanel>
  )
}

const kept = (counts: Record<string, number>) => Object.entries(counts).reduce((sum, [state, n]) => (state === 'set_aside' ? sum : sum + n), 0)

function DocumentList({ company, counts, selecting, stop }: { company: Company; counts: Record<string, number>; selecting: boolean; stop: () => void }) {
  const [chosen, setChosen] = useState<DocumentInfo[]>([])
  const [deleting, setDeleting] = useState(false)
  const [filter, setFilter] = useKept('documents.filter', NO_FILTER)
  const [state, setState] = useKept('documents.state', '')
  const set = (key: keyof typeof filter) => (e: { target: { value: string } }) => setFilter({ ...filter, [key]: e.target.value })
  const params = new URLSearchParams()
  if (filter.text.trim()) params.set('text', filter.text.trim())
  if (filter.kind) params.set('kind', filter.kind)
  if (state) params.set('state', state)
  if (filter.from) params.set('from', filter.from)
  if (filter.to) params.set('to', filter.to)
  const amount = toCents(filter.amount)
  if (amount !== null) params.set('amount_cents', String(amount))
  const query = params.toString()
  const list = useLongList<DocumentPage, DocumentHit>({
    name: ['documents', company.id, 'page'],
    path: `/companies/${company.id}/documents/page?${query}`,
    total: (a) => a.shown_documents,
    rows: (a) => a.documents,
  })
  const answer = list.answer
  const found = new Set(answer?.ids)
  // What was set aside is there to be cleared out, so it can be picked without asking for it.
  const picking = selecting || (state === 'set_aside' && list.total > 0)
  // Only what is still in the list counts: nothing out of sight is deleted.
  const picked = picking ? chosen.filter((d) => found.has(d.id)) : []
  const all = picked.length === list.total && list.total > 0
  const pick = (d: DocumentInfo, on: boolean) => setChosen(on ? [...chosen, d] : chosen.filter((c) => c.id !== d.id))
  // The rows out of view were not read, so picking all of them asks for them.
  const pickAll = useMutation({ mutationFn: () => api<DocumentPage>(`${list.path}&limit=5000`), onSuccess: (a) => setChosen(a.documents) })
  const finish = () => {
    setDeleting(false)
    setChosen([])
    stop()
  }
  const open = (id: number) => {
    // The document's page steps through the list it was opened from.
    keep('documents.list', answer?.ids ?? [])
    go(`/documents/${id}`)
  }
  return (
    <>
      <ErrorNote error={list.error ?? pickAll.error} />
      {deleting && picked.length > 0 && <DeletePanel company={company} documents={picked} close={() => setDeleting(false)} done={finish} />}
      <LongList
        list={list}
        months={answer?.months ?? []}
        columns={picking ? 6 : 5}
        bar={
          <>
            <FilterBar
              search={filter.text}
              onSearch={(text) => setFilter({ ...filter, text })}
              placeholder="Search sender, number or words inside"
              active={[filter.from || filter.to, filter.kind, filter.amount].filter(Boolean).length}
              clear={() => setFilter(NO_FILTER)}
              fields={
                <>
                  <Field label="From">
                    <Input type="date" value={filter.from} onChange={set('from')} />
                  </Field>
                  <Field label="To">
                    <Input type="date" value={filter.to} onChange={set('to')} />
                  </Field>
                  <Field label="Kind">
                    <Select value={filter.kind} onChange={set('kind')}>
                      <option value="">All</option>
                      {DOCUMENT_KINDS.map((k) => (
                        <option key={k} value={k}>
                          {KIND_LABELS[k]}
                        </option>
                      ))}
                    </Select>
                  </Field>
                  <Field label="Amount in it">
                    <Input value={filter.amount} onChange={set('amount')} inputMode="decimal" placeholder="0.00" />
                  </Field>
                </>
              }
            >
              <Select className="!w-52" aria-label="Where it stands" value={state} onChange={(e) => setState(e.target.value)}>
                <option value="">All financial ({kept(counts)})</option>
                {Object.entries(DOCUMENT_STATES)
                  .filter(([key]) => counts[key] || key === state)
                  .map(([key, s]) => (
                    <option key={key} value={key}>
                      {s.label} ({counts[key] ?? 0})
                    </option>
                  ))}
              </Select>
            </FilterBar>
            {picking && (
              <div className="flex min-h-10 items-center gap-3 border-b border-line text-muted">
                <span aria-live="polite">{picked.length === 0 ? 'Tick the ones to delete.' : `${picked.length.toLocaleString('en-US')} of ${list.total.toLocaleString('en-US')} selected`}</span>
                <span className="flex-1" />
                {picked.length > 0 && (
                  <Button icon={Trash2} variant="danger" onClick={() => setDeleting(true)}>
                    Delete…
                  </Button>
                )}
                {(selecting || picked.length > 0) && (
                  <Button variant="ghost" onClick={finish}>
                    Cancel
                  </Button>
                )}
              </div>
            )}
          </>
        }
        empty={
          answer ? (
            <Empty icon={query ? SearchX : FileText}>{query ? 'No documents match.' : 'Add statements, invoices and receipts, or drop them here. Each is checked and matched to the payment it supports.'}</Empty>
          ) : (
            !list.error && <Loading rows={10} />
          )
        }
        head={
          <>
            {picking && (
              <Th className="w-8">
                <input type="checkbox" aria-label="Select all" checked={all} disabled={pickAll.isPending} onChange={(e) => (e.target.checked ? pickAll.mutate() : setChosen([]))} />
              </Th>
            )}
            <Th className="w-26">Date</Th>
            <Th>Document</Th>
            <Th className="w-32 @max-3xl:hidden">Kind</Th>
            <Th className="w-44 @max-xl:hidden">Status</Th>
            <Th right className="w-28">
              Total
            </Th>
          </>
        }
        row={(d, index) => {
          const name = documentName(d)
          const similar = filter.text.trim() !== '' && !d.exact
          const sub = similar ? 'Similar, not an exact match' : filter.text.trim() ? d.snippet : picking ? (mailedFrom(d) ?? '') : ''
          return (
            <Row key={d.id} index={index} height={ROW} open={() => open(d.id)}>
              {picking && (
                <Td>
                  <input type="checkbox" aria-label={`Select ${name}`} checked={picked.some((c) => c.id === d.id)} onChange={(e) => pick(d, e.target.checked)} />
                </Td>
              )}
              <Td className="num text-muted" title={`Added ${when(d.added_at)}`}>
                {day(d.document_date ?? d.period_end)}
              </Td>
              <Td title={d.filename}>
                <Two main={name} sub={sub} />
              </Td>
              <Td className="truncate text-muted @max-3xl:hidden">{d.kind === 'other' ? '' : (KIND_LABELS[d.kind] ?? d.kind)}</Td>
              <Td className="@max-xl:hidden">
                <DocumentState state={d.state} compact />
              </Td>
              <Td right>{d.amount_cents !== null && money(d.amount_cents)}</Td>
            </Row>
          )
        }}
      />
    </>
  )
}

export function Documents({ company, view }: { company: Company; view?: string }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const fileInput = useRef<HTMLInputElement>(null)
  const [panel, setPanel] = useState<'outcomes' | 'gone' | 'fetch' | 'rules' | null>(null)
  const [progress, setProgress] = useState('')
  const [over, setOver] = useState(false)
  const [selecting, setSelecting] = useState(false)
  const base = `/companies/${company.id}/documents`
  const tab = view === 'missing' ? 'missing' : 'all'

  const standing = useQuery({ queryKey: ['documents', company.id, 'counts'], queryFn: () => api<DocumentPage>(`${base}/page?limit=1`) })
  const missing = useQuery({ queryKey: ['missing-documents', company.id, ''], queryFn: () => api<MissingReport>(`${base}/missing?limit=1`) })
  const rejections = useQuery({ queryKey: ['documents', company.id, 'rejections'], queryFn: () => api<Rejection[]>(`${base}/rejections`) })
  const deletions = useQuery({ queryKey: ['documents', company.id, 'deleted'], queryFn: () => api<DeletedDocument[]>(`${base}/deleted`) })
  const problems = useQuery({ queryKey: ['documents', company.id, 'check'], queryFn: () => api<{ document_id: number; filename: string; problem: string }[]>(`${base}/check`) })
  const upload = useMutation({
    mutationFn: async (files: File[]) => {
      const done: IntakeOutcome[] = []
      for (const [i, file] of files.entries()) {
        setProgress(files.length > 1 ? `${i + 1} of ${files.length}` : '')
        try {
          done.push(await uploadDocument(company.id, file))
        } catch (error) {
          done.push({ filename: file.name, result: 'rejected', reason: error instanceof Error ? error.message : 'It could not be sent.', document: null, matched: [], statement: null })
        }
      }
      return done
    },
    onSuccess: (done) => {
      const only = done.length === 1 ? done[0] : null
      if (only?.document) {
        notify(only.result === 'duplicate' ? 'This file is already kept.' : (only.statement ?? (only.matched.length > 0 ? 'Added and matched.' : 'Added.')))
        go(`/documents/${only.document.id}`)
      } else setPanel('outcomes')
    },
    onSettled: () => {
      if (fileInput.current) fileInput.current.value = ''
      refresh()
    },
  })
  const rematch = useMutation({
    mutationFn: () => api<{ attached: number }>(`${base}/match`, { method: 'POST', body: { all: true } }),
    onSuccess: ({ attached }) => notify(attached === 0 ? 'Nothing new could be matched.' : `${count(attached, 'document')} matched.`),
    onSettled: refresh,
  })
  const ask = useMutation({
    mutationFn: () => api(`/companies/${company.id}/jobs/documents/run`, { method: 'POST' }),
    onSuccess: () => notify('An assistant is looking. Its report will be under Assistants.'),
    onSettled: refresh,
  })
  const counts = standing.data?.counts ?? {}
  const open = (counts.needs_look ?? 0) + (counts.unread ?? 0) + (counts.looking ?? 0) + (counts.unmatched ?? 0)
  const waiting = missing.data?.count ?? 0
  const broken = problems.data ?? []
  const gone = (rejections.data?.length ?? 0) + (deletions.data?.length ?? 0)

  return (
    <div
      className={cx('min-h-full rounded-lg', over && 'outline-2 outline-offset-8 outline-accent outline-dashed')}
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes('Files')) return
        e.preventDefault()
        setOver(true)
      }}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node | null) && setOver(false)}
      onDrop={(e) => {
        e.preventDefault()
        setOver(false)
        const files = Array.from(e.dataTransfer.files)
        if (files.length > 0 && !upload.isPending) upload.mutate(files)
      }}
    >
      <PageTitle
        title="Documents"
        help={
          <>
            <p>Fixed rules check each file, turn away copies, and attach it to its payment when the amount, date and payee leave no doubt. The rest is tried again as records arrive, for about three months.</p>
            <p>Files are kept exactly as they arrived. Only you can delete one.</p>
          </>
        }
      >
        <input
          ref={fileInput}
          type="file"
          multiple
          accept={DOCUMENT_FILES}
          className="hidden"
          onChange={(e) => {
            const files = Array.from(e.target.files ?? [])
            if (files.length > 0) upload.mutate(files)
          }}
        />
        {tab === 'missing' && (
          <Button icon={Globe} disabled={waiting === 0 && panel !== 'fetch'} onClick={() => setPanel('fetch')}>
            Fetch from vendors
          </Button>
        )}
        <Button variant="primary" icon={Upload} busy={upload.isPending} onClick={() => fileInput.current?.click()}>
          {upload.isPending ? `Checking ${progress}` : 'Add'}
        </Button>
        <Menu
          icon={Ellipsis}
          items={[
            { icon: RefreshCw, label: 'Match again', disabled: rematch.isPending, onSelect: () => rematch.mutate() },
            { icon: Bot, label: 'Ask an assistant to match', disabled: ask.isPending || (open === 0 && waiting === 0), onSelect: () => ask.mutate() },
            { icon: ListTodo, label: 'Select to delete', disabled: tab === 'missing' || selecting, onSelect: () => setSelecting(true) },
            { icon: ListChecks, label: 'What needs a document', onSelect: () => setPanel('rules') },
            { icon: Trash2, label: 'Turned away and deleted', disabled: gone === 0, onSelect: () => setPanel('gone') },
          ]}
        />
      </PageTitle>
      <Tabs
        label="Documents"
        value={tab}
        onChange={(id) => go(id === 'missing' ? '/documents/missing' : '/documents', true)}
        tabs={[
          { id: 'all', label: 'All', count: standing.data && kept(counts) },
          { id: 'missing', label: 'Missing', count: waiting },
        ]}
      />
      <div className="space-y-2 pb-2 empty:hidden">
        {(standing.error || upload.error || problems.error || rematch.error || ask.error) && <ErrorNote error={standing.error ?? upload.error ?? problems.error ?? rematch.error ?? ask.error} />}
        {broken.length > 0 && (
          <Notice tone="bad">
            {broken.length === 1 ? 'A stored file no longer matches' : `${broken.length} stored files no longer match`} what was kept: {broken.slice(0, 5).map((p) => `${p.filename} (${p.problem})`).join('; ')}{broken.length > 5 && `; and ${(broken.length - 5).toLocaleString('en-US')} more`}. Restore the documents folder from a backup.
          </Notice>
        )}
      </div>
      {panel === 'outcomes' && upload.data && <OutcomesPanel outcomes={upload.data} close={() => setPanel(null)} />}
      {panel === 'gone' && <GonePanel rejections={rejections.data ?? []} deletions={deletions.data ?? []} close={() => setPanel(null)} />}
      {panel === 'fetch' && <FetchPanel company={company} waiting={waiting} close={() => setPanel(null)} />}
      {panel === 'rules' && <MissingRulesPanel company={company} close={() => setPanel(null)} />}
      {tab === 'missing' ? (
        <MissingList
          company={company}
          find={(cents) => {
            keep('documents.filter', { ...NO_FILTER, amount: (cents / 100).toFixed(2) })
            keep('documents.state', '')
            go('/documents')
          }}
        />
      ) : (
        <DocumentList company={company} counts={counts} selecting={selecting} stop={() => setSelecting(false)} />
      )}
    </div>
  )
}
