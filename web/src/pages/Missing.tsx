import { keepPreviousData, useMutation, useQuery } from '@tanstack/react-query'
import { Ban, CircleCheck, FileSearch, SearchX, Upload } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { api, money, uploadDocument, type Company, type DocumentRule, type FetchTargets, type JobOverview, type MissingDocument, type MissingReport, type Waiver } from '../api'
import { DOCUMENT_FILES } from '../evidence'
import { day, when } from '../format'
import { useRefresh } from '../refresh'
import { pollEvery } from '../live'
import { go, useKept } from '../router'
import { useNotify } from '../undo'
import { Button, Empty, ErrorNote, Field, FilterBar, Fold, IconButton, Input, Loading, Notice, Prose, Row, Section, SidePanel, Table, Td, Th, Two } from '../ui'

/** Collecting missing documents from vendors' sites with the owner's own browser. */
export function FetchPanel({ company, waiting, close }: { company: Company; waiting: number; close: () => void }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}`
  const targets = useQuery({ queryKey: ['missing-documents', company.id, 'fetch-targets'], queryFn: () => api<FetchTargets>(`${base}/documents/fetch-targets`) })
  const jobs = useQuery({ queryKey: ['jobs', company.id], queryFn: () => api<JobOverview[]>(`${base}/jobs`), refetchInterval: pollEvery(4000) })
  const job = jobs.data?.find((j) => j.key === 'fetch')
  const running = job?.active_run ?? null
  const wasRunning = useRef(false)
  useEffect(() => {
    // When a run ends, what it fetched shows up in every list.
    if (wasRunning.current && !running) refresh()
    wasRunning.current = !!running
  }, [running, refresh])
  const start = useMutation({ mutationFn: () => api(`${base}/jobs/fetch/run`, { method: 'POST' }), onSettled: refresh })
  const stop = useMutation({ mutationFn: (id: number) => api(`${base}/job-runs/${id}/stop`, { method: 'POST' }), onSettled: refresh })
  const setNote = useMutation({ mutationFn: (n: { vendor: string; note: string }) => api(`${base}/documents/fetch-notes`, { method: 'POST', body: n }), onSettled: refresh })
  const last = job?.last_run
  return (
    <SidePanel
      title="Fetch from vendors"
      subtitle="An assistant downloads them in your Chrome"
      close={close}
      footer={
        <div className="flex items-center gap-2">
          {running ? (
            <Button variant="danger" busy={stop.isPending} onClick={() => stop.mutate(running.id)}>
              Stop
            </Button>
          ) : (
            <Button variant="primary" busy={start.isPending} disabled={waiting === 0} onClick={() => start.mutate()}>
              Start
            </Button>
          )}
          <span className="text-muted">{running ? 'Running in your Chrome…' : `Up to ${job?.setting.timeout_minutes ?? 45} minutes`}</span>
        </div>
      }
    >
      <ErrorNote error={targets.error ?? start.error ?? stop.error ?? setNote.error} />
      <p>
        <strong className="font-semibold">Before you start:</strong> open Chrome with the Claude extension and sign in to each vendor. One that asks for a sign-in is skipped.
      </p>
      {(targets.data?.targets ?? []).length > 0 && (
        <Section title="Vendors">
          <ul className="border-t border-line">
            {targets.data!.targets.map((t) => (
              <li key={t.vendor} className="space-y-1.5 border-b border-line py-2.5">
                <div className="flex justify-between gap-3">
                  <span className="font-medium">{t.vendor}</span>
                  <span className="num text-muted">{t.entries.length} missing</span>
                </div>
                <div className="truncate text-xs text-muted" title={t.site}>
                  {t.site || 'No known page; fetched only if the entry names the site'}
                </div>
                {t.vendor_id !== null ? (
                  <button type="button" className="block text-left text-muted hover:text-ink hover:underline" onClick={() => go(`/vendors/${t.vendor_id}`)}>
                    {t.owner_note || t.how || 'Say how to get its invoices'}
                  </button>
                ) : (
                  <Input
                    key={t.owner_note}
                    defaultValue={t.owner_note}
                    title={t.owner_note || undefined}
                    disabled={setNote.isPending}
                    placeholder="Note: which account, where the invoices are…"
                    aria-label={`Note for fetching from ${t.vendor}`}
                    onBlur={(e) => e.target.value.trim() !== t.owner_note && setNote.mutate({ vendor: t.vendor, note: e.target.value })}
                    onKeyDown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
                  />
                )}
              </li>
            ))}
          </ul>
        </Section>
      )}
      <Fold title="What the assistant may do">
        <ul className="list-disc space-y-1.5 pl-5 text-muted">
          <li>It only looks and downloads, in its own tab. It is told never to type a password or code, pay, change a setting or submit a form. On a page that only asks which account to continue with, it may click the one already signed in.</li>
          <li>
            Files are read from <span className="font-mono text-xs break-all">{targets.data?.downloads_folder ?? 'your downloads folder'}</span>, only those that arrive during the run. Anything else you download meanwhile is checked too, and kept if it is financial.
          </li>
          <li>Chrome may ask you to allow it on a site the first time.</li>
        </ul>
      </Fold>
      {!running && last && (
        <Fold title={`Last run · ${when(last.finished_at)}`} open={last.status !== 'succeeded'}>
          {last.error && <Notice tone="bad">{last.error}</Notice>}
          {last.summary && <Prose text={last.summary} muted />}
        </Fold>
      )}
    </SidePanel>
  )
}

/** Which accounts are expected to have documents, and the entries excused from it. */
export function MissingRulesPanel({ company, close }: { company: Company; close: () => void }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}/documents`
  const rules = useQuery({ queryKey: ['document-rules', company.id], queryFn: () => api<DocumentRule[]>(`${base}/rules`) })
  const waivers = useQuery({ queryKey: ['document-waivers', company.id], queryFn: () => api<Waiver[]>(`${base}/waivers`) })
  const setRule = useMutation({ mutationFn: (r: { account: number; needs: boolean | null }) => api(`${base}/rules/${r.account}`, { method: 'POST', body: { needs_document: r.needs } }), onSettled: refresh })
  const unwaive = useMutation({ mutationFn: (entry: number) => api(`${base}/waivers/${entry}/remove`, { method: 'POST' }), onSettled: refresh })
  const waived = waivers.data ?? []
  return (
    <SidePanel title="What needs a document" close={close}>
      <ErrorNote error={rules.error ?? waivers.error ?? setRule.error ?? unwaive.error} />
      <p className="text-muted">Records in ticked accounts should have one. Fees, interest and payroll start unticked, and money moved through Stripe is never listed.</p>
      <ul className="space-y-1.5">
        {(rules.data ?? [])
          .filter((a) => a.type === 'expense' || a.needs_document)
          .map((a) => (
            <li key={a.id} className="flex items-center gap-2">
              <label className="flex min-w-0 flex-1 items-center gap-2.5">
                <input type="checkbox" checked={a.needs_document} disabled={setRule.isPending} onChange={(e) => setRule.mutate({ account: a.id, needs: e.target.checked })} />
                <span className="truncate">{a.name}</span>
              </label>
              {a.set_by_owner && (
                <button type="button" title="Set by you. Go back to the usual rule" className="shrink-0 text-xs text-muted hover:text-ink hover:underline" onClick={() => setRule.mutate({ account: a.id, needs: null })}>
                  Reset
                </button>
              )}
            </li>
          ))}
      </ul>
      {waived.length > 0 && (
        <Section title="Marked as needing none">
          <ul className="border-t border-line">
            {waived.map((w) => (
              <li key={w.id} className="flex items-start gap-3 border-b border-line py-2">
                <div className="min-w-0 flex-1">
                  <div className="truncate">{w.memo || `Entry #${w.seq}`}</div>
                  <div className="text-xs text-muted">
                    {day(w.entry_date)} · {w.note}
                  </div>
                </div>
                <Button variant="ghost" disabled={unwaive.isPending} onClick={() => unwaive.mutate(w.entry_id)}>
                  Undo
                </Button>
              </li>
            ))}
          </ul>
        </Section>
      )}
    </SidePanel>
  )
}

function WaivePanel({ company, entry, close }: { company: Company; entry: MissingDocument; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [note, setNote] = useState('')
  const base = `/companies/${company.id}/documents/waivers`
  const waive = useMutation({
    mutationFn: () => api(base, { method: 'POST', body: { entry_id: entry.entry_id, note } }),
    onSuccess: () => {
      notify(`Entry #${entry.seq} needs no document.`, () => api(`${base}/${entry.entry_id}/remove`, { method: 'POST' }).finally(refresh))
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="No document needed" subtitle={`Entry #${entry.seq} · ${day(entry.entry_date)} · ${money(entry.amount_cents)}`} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          waive.mutate()
        }}
      >
        <Field label="Why">
          <Input value={note} onChange={(e) => setNote(e.target.value)} placeholder="The vendor issues no receipt" autoFocus />
        </Field>
        <ErrorNote error={waive.error} />
        <Button variant="primary" type="submit" busy={waive.isPending} disabled={!note.trim()}>
          Save
        </Button>
      </form>
    </SidePanel>
  )
}

/** Entries that should have a document behind them and have none, with ways to supply one or to say none is needed. */
export function MissingList({ company, find }: { company: Company; find: (amountCents: number) => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const fileInput = useRef<HTMLInputElement>(null)
  const [filter, setFilter] = useKept('missing.filter', { text: '', from: '', to: '' })
  const [attachTo, setAttachTo] = useState<number | null>(null)
  const [waiving, setWaiving] = useState<MissingDocument | null>(null)
  const params = new URLSearchParams()
  if (filter.text.trim()) params.set('text', filter.text.trim())
  if (filter.from) params.set('from', filter.from)
  if (filter.to) params.set('to', filter.to)
  const query = params.toString()
  const missing = useQuery({
    queryKey: ['missing-documents', company.id, query],
    queryFn: () => api<MissingReport>(`/companies/${company.id}/documents/missing?${query}`),
    placeholderData: keepPreviousData,
  })
  const attach = useMutation({
    mutationFn: async ({ entry, files }: { entry: number; files: File[] }) => {
      const outcomes = []
      for (const file of files) outcomes.push(await uploadDocument(company.id, file, { entry_id: entry }))
      return outcomes
    },
    onSuccess: (outcomes) => {
      const refused = outcomes.filter((o) => o.result === 'rejected')
      notify(refused.length > 0 ? refused.map((o) => `${o.filename}: ${o.reason}`).join(' ') : 'Attached.')
    },
    onSettled: () => {
      if (fileInput.current) fileInput.current.value = ''
      setAttachTo(null)
      refresh()
    },
  })
  const report = missing.data
  const items = report?.items ?? []
  return (
    <>
      <ErrorNote error={missing.error ?? attach.error} />
      <input
        ref={fileInput}
        type="file"
        multiple
        accept={DOCUMENT_FILES}
        className="hidden"
        onChange={(e) => {
          const files = Array.from(e.target.files ?? [])
          if (files.length > 0 && attachTo !== null) attach.mutate({ entry: attachTo, files })
        }}
      />
      {waiving && <WaivePanel key={waiving.entry_id} company={company} entry={waiving} close={() => setWaiving(null)} />}
      <FilterBar
        search={filter.text}
        onSearch={(text) => setFilter({ ...filter, text })}
        placeholder="Search vendor, account or memo"
        active={filter.from || filter.to ? 1 : 0}
        clear={() => setFilter({ text: '', from: '', to: '' })}
        fields={
          <>
            <Field label="From">
              <Input type="date" value={filter.from} onChange={(e) => setFilter({ ...filter, from: e.target.value })} />
            </Field>
            <Field label="To">
              <Input type="date" value={filter.to} onChange={(e) => setFilter({ ...filter, to: e.target.value })} />
            </Field>
          </>
        }
      >
        {report && report.count > 0 && <span className="num text-muted">{money(report.amount_cents)} without a document</span>}
      </FilterBar>
      {missing.isPending ? (
        <Loading />
      ) : items.length === 0 ? (
        <Empty icon={query ? SearchX : CircleCheck}>{query ? 'Nothing is missing under this filter.' : 'Every record that needs a document has one.'}</Empty>
      ) : (
        <Table
          head={
            <>
              <Th className="w-26">Date</Th>
              <Th>Record</Th>
              <Th className="w-52 @max-3xl:hidden">Account</Th>
              <Th right className="w-28">
                Amount
              </Th>
              <Th className="w-28">
                <span className="sr-only">Actions</span>
              </Th>
            </>
          }
        >
          {items.map((m) => (
            <Row key={m.entry_id} open={() => go(`/journal/${m.entry_id}`)} selected={waiving?.entry_id === m.entry_id}>
              <Td className="num text-muted">{day(m.entry_date)}</Td>
              <Td>
                <Two main={m.memo || `Entry #${m.seq}`} sub={m.bank_description && m.bank_description !== m.memo ? m.bank_description : undefined} />
              </Td>
              <Td className="truncate text-muted @max-3xl:hidden" title={m.accounts}>
                {m.accounts}
              </Td>
              <Td right>{money(m.amount_cents)}</Td>
              <Td right className="!py-1 whitespace-nowrap">
                {m.possible_documents > 0 && <IconButton icon={FileSearch} label={`${m.possible_documents} kept with this amount`} className="text-accent" onClick={() => find(m.amount_cents)} />}
                <IconButton
                  icon={Upload}
                  label="Attach a file"
                  busy={attach.isPending && attachTo === m.entry_id}
                  onClick={() => {
                    setAttachTo(m.entry_id)
                    fileInput.current?.click()
                  }}
                />
                <IconButton icon={Ban} label="No document needed" onClick={() => setWaiving(m)} />
              </Td>
            </Row>
          ))}
        </Table>
      )}
    </>
  )
}
