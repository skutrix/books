import { useMutation, useQuery } from '@tanstack/react-query'
import { ArrowRight, ChevronLeft, ChevronRight, CircleSlash, Download, Ellipsis, EyeOff, FileCheck, HandCoins, Hourglass, Paperclip, Pencil, ScanText, Trash2, Unlink } from 'lucide-react'
import { useState } from 'react'
import { api, DOCUMENT_KINDS, DOCUMENT_STATES, KIND_LABELS, money, type BankAccount, type Company, type DocumentCandidate, type DocumentDetail, type StatementOutcome } from '../api'
import { DeletePanel } from '../deleting'
import { documentName } from '../evidence'
import { day, fileSize, period, plainAmount, toCents, when } from '../format'
import { OwnerPaidPanel } from '../ownerpaid'
import { useRefresh } from '../refresh'
import { askToRead } from '../statements'
import { useNotify } from '../undo'
import { go, goBack, useKept } from '../router'
import { Button, ErrorNote, Facts, Field, Fold, IconButton, Input, Loading, Menu, PageTitle, Section, Segmented, Select } from '../ui'
import { FileView, saveFile, useDocumentFile } from '../viewer'
import { DocumentState } from './Documents'

const SOURCES: Record<string, string> = { upload: 'Uploaded', agent: 'Added by an assistant', fetch: 'Fetched', email: 'From email', vendor: 'From the vendor' }

/** Asks why before doing something that is kept on record with its reason. */
function Reason({ label, placeholder, action, danger, busy, submit, close }: { label: string; placeholder: string; action: string; danger?: boolean; busy: boolean; submit: (reason: string) => void; close: () => void }) {
  const [reason, setReason] = useState('')
  return (
    <form
      className="space-y-2 rounded-lg bg-paper p-3"
      onSubmit={(e) => {
        e.preventDefault()
        submit(reason)
      }}
    >
      <Field label={label}>
        <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder={placeholder} autoFocus />
      </Field>
      <div className="flex gap-2">
        <Button variant={danger ? 'danger' : 'primary'} type="submit" busy={busy} disabled={!reason.trim()}>
          {action}
        </Button>
        <Button variant="ghost" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

/** Reads a document as a bank statement into one of the bank accounts, and says what that did. */
function ReadStatement({ company, document }: { company: Company; document: DocumentDetail }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const accounts = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`/companies/${company.id}/bank-accounts`) })
  const banks = (accounts.data ?? []).filter((a) => a.feed === 'bank')
  const [chosen, setChosen] = useState('')
  const account = chosen || String(document.bank_account_id ?? (banks.length === 1 ? banks[0].id : ''))
  const read = useMutation({
    mutationFn: () => api<StatementOutcome>(`/companies/${company.id}/documents/${document.id}/read-statement`, { method: 'POST', body: { bank_account_id: Number(account) } }),
    onSettled: refresh,
  })
  const ask = useMutation({
    mutationFn: async () => {
      await api(`/companies/${company.id}/documents/${document.id}/describe`, { method: 'POST', body: { kind: 'statement', bank_account_id: account ? Number(account) : undefined, note: 'The owner asks for it to be read' } })
      return askToRead(company.id)
    },
    onSuccess: () => notify('An assistant is reading it. Its lines come in once another has checked them.'),
    onSettled: refresh,
  })
  const unread = document.state === 'unread'
  const done = read.data
  if (!document.has_text || banks.length === 0) return null
  if (document.state === 'in_review')
    return (
      <Section title="Read as a bank statement">
        <Button icon={Hourglass} onClick={() => go('/review')}>
          Open Review
        </Button>
      </Section>
    )
  return (
    <Section title="Read as a bank statement">
      <div className="flex gap-2">
        <Select value={account} onChange={(e) => setChosen(e.target.value)} aria-label="Bank account this is a statement of">
          <option value="">Which account…</option>
          {banks.map((a) => (
            <option key={a.id} value={a.id}>
              {a.name}
            </option>
          ))}
        </Select>
        {!unread && (
          <Button icon={ScanText} busy={read.isPending} disabled={!account} title="Used only if every balance on it adds up" onClick={() => read.mutate()}>
            Read
          </Button>
        )}
      </div>
      <div className="mt-2 space-y-2">
        <ErrorNote error={ask.error ?? read.error} />
        {(unread || read.error) && (
          <Button icon={ScanText} busy={ask.isPending} title="Another assistant checks what it read before any line comes in" onClick={() => ask.mutate()}>
            Have an assistant read it
          </Button>
        )}
        {done && (
          <div className="space-y-2 rounded-lg bg-paper p-3">
            <p>
              {done.lines} lines, {period(done.period_start, done.period_end)}. {done.already_in_books} already in the books, {done.imported} imported, {done.details_added} given the seller’s details.
            </p>
            <p className={done.check.status === 'reconciled' ? 'text-accent' : 'text-warn'}>{done.check.status === 'reconciled' ? `Reconciled as of ${day(done.period_end)}.` : `Not reconciled. ${done.check.summary}`}</p>
            {done.check.findings.length > 0 && (
              <ul className="list-disc space-y-1 pl-5">
                {done.check.findings.map((f, i) => (
                  <li key={i}>{f.text}</li>
                ))}
              </ul>
            )}
            {done.not_on_statement.length > 0 && (
              <ul className="text-xs text-muted">
                {done.not_on_statement.map((t) => (
                  <li key={t.id}>
                    {day(t.posted_date)} · {money(t.amount_cents)} · {t.description}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </div>
    </Section>
  )
}

function Describe({ company, document: d, close }: { company: Company; document: DocumentDetail; close: () => void }) {
  const refresh = useRefresh()
  const [form, setForm] = useState({
    kind: d.kind,
    title: d.title,
    counterparty: d.counterparty,
    document_date: d.document_date ?? '',
    period_start: d.period_start ?? '',
    period_end: d.period_end ?? '',
    amount: d.amount_cents !== null ? plainAmount(d.amount_cents) : '',
  })
  const set = (key: keyof typeof form) => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const save = useMutation({
    mutationFn: () =>
      api(`/companies/${company.id}/documents/${d.id}/describe`, {
        method: 'POST',
        body: {
          kind: form.kind,
          title: form.title,
          counterparty: form.counterparty,
          document_date: form.document_date || undefined,
          period_start: form.period_start || undefined,
          period_end: form.period_end || undefined,
          amount_cents: toCents(form.amount) ?? undefined,
          note: 'Corrected by the owner',
        },
      }),
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <form
      className="grid grid-cols-2 gap-3"
      onSubmit={(e) => {
        e.preventDefault()
        save.mutate()
      }}
    >
      <Field label="Title" className="col-span-2">
        <Input value={form.title} onChange={set('title')} />
      </Field>
      <Field label="From" className="col-span-2">
        <Input value={form.counterparty} onChange={set('counterparty')} />
      </Field>
      <Field label="Kind">
        <Select value={form.kind} onChange={set('kind')}>
          {DOCUMENT_KINDS.map((k) => (
            <option key={k} value={k}>
              {KIND_LABELS[k]}
            </option>
          ))}
        </Select>
      </Field>
      <Field label="Total">
        <Input value={form.amount} onChange={set('amount')} inputMode="decimal" placeholder="0.00" />
      </Field>
      <Field label="Date" className="col-span-2">
        <Input type="date" value={form.document_date} onChange={set('document_date')} />
      </Field>
      <Field label="Period from">
        <Input type="date" value={form.period_start} onChange={set('period_start')} />
      </Field>
      <Field label="Period to">
        <Input type="date" value={form.period_end} onChange={set('period_end')} />
      </Field>
      <div className="col-span-2 space-y-2">
        <ErrorNote error={save.error} />
        <div className="flex gap-2">
          <Button variant="primary" type="submit" busy={save.isPending}>
            Save
          </Button>
          <Button variant="ghost" onClick={close}>
            Cancel
          </Button>
        </div>
      </div>
    </form>
  )
}

/** One document: the file itself beside what it is, what it supports and its history. */
export function DocumentPage({ company, id }: { company: Company; id: number }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}`
  const [list] = useKept<number[]>('documents.list', [])
  const [view, setView] = useState<'file' | 'text'>('file')
  const [doing, setDoing] = useState<'describe' | 'aside' | 'delete' | 'personal' | { takeOff: number } | null>(null)
  const detail = useQuery({ queryKey: ['document', company.id, id], queryFn: () => api<DocumentDetail>(`${base}/documents/${id}`) })
  const file = useDocumentFile({ companyId: company.id, id })
  const d = detail.data
  const waiting = d !== undefined && d.attached_to === 0 && d.financial !== 'no' && d.kind !== 'statement' && d.state !== 'no_charge'
  const candidates = useQuery({ queryKey: ['document-candidates', company.id, id], queryFn: () => api<DocumentCandidate[]>(`${base}/documents/${id}/candidates`), enabled: waiting })
  const finish = { onSuccess: () => setDoing(null), onSettled: refresh }
  const attach = useMutation({
    mutationFn: (c: DocumentCandidate) =>
      api(`${base}/documents/${id}/attach`, {
        method: 'POST',
        body: { ...(c.entry_id !== null ? { entry_id: c.entry_id } : { bank_transaction_id: c.bank_transaction_id }), note: `Chosen by the owner: ${c.why}` },
      }),
    ...finish,
  })
  const review = useMutation({ mutationFn: (r: { outcome: string; note: string }) => api(`${base}/documents/${id}/review`, { method: 'POST', body: r }), ...finish })
  const remove = useMutation({ mutationFn: (r: { link: number; note: string }) => api(`${base}/document-links/${r.link}/remove`, { method: 'POST', body: { note: r.note } }), ...finish })
  const at = list.indexOf(id)
  const step = (to: number | undefined) => to !== undefined && go(`/documents/${to}`, true)

  if (!d)
    return (
      <>
        <PageTitle title="Document" back={() => goBack('/documents')} />
        {detail.error ? <ErrorNote error={detail.error} /> : <Loading />}
      </>
    )
  const links = d.links.filter((l) => !l.removed_at)
  const removed = d.links.filter((l) => l.removed_at)
  const found = candidates.data ?? []

  return (
    <>
      <PageTitle back={() => goBack('/documents')} title={documentName(d)} meta={<DocumentState state={d.state} />}>
        {at !== -1 && list.length > 1 && (
          <span className="flex items-center">
            <IconButton icon={ChevronLeft} label="Previous document" disabled={at === 0} onClick={() => step(list[at - 1])} />
            <span className="num text-muted">
              {at + 1} / {list.length}
            </span>
            <IconButton icon={ChevronRight} label="Next document" disabled={at === list.length - 1} onClick={() => step(list[at + 1])} />
          </span>
        )}
        <IconButton icon={Download} label="Save a copy" disabled={!file.loaded} onClick={() => file.loaded && saveFile(file.loaded)} />
        <Menu
          icon={Ellipsis}
          items={[
            waiting && { icon: HandCoins, label: 'I paid this personally', onSelect: () => setDoing('personal') },
            waiting &&
              ['invoice', 'receipt', 'billing_statement'].includes(d.kind) && { icon: CircleSlash, label: 'Nothing was due', onSelect: () => review.mutate({ outcome: 'nothing_due', note: 'The owner says nothing was due' }) },
            d.state === 'no_charge' && { icon: Hourglass, label: 'There is a payment for it', onSelect: () => review.mutate({ outcome: 'financial', note: 'The owner says there is a payment for it' }) },
            d.financial === 'no'
              ? { icon: FileCheck, label: 'It is a financial document', onSelect: () => review.mutate({ outcome: 'financial', note: 'The owner says it is a financial document' }) }
              : d.attached_to === 0 && { icon: EyeOff, label: 'Not a financial document', onSelect: () => setDoing('aside') },
            { icon: Trash2, label: 'Delete…', danger: true, onSelect: () => setDoing('delete') },
          ]}
        />
      </PageTitle>
      {doing === 'delete' && <DeletePanel company={company} documents={[d]} close={() => setDoing(null)} done={() => goBack('/documents')} />}
      {doing === 'personal' && (
        <OwnerPaidPanel company={company} documentId={d.id} initial={{ date: d.document_date, payee: d.counterparty, amount_cents: d.amount_cents, memo: d.title }} close={() => setDoing(null)} />
      )}

      <div className="grid items-start gap-6 @4xl:grid-cols-[minmax(0,1fr)_21rem]">
        <div className="min-w-0 rounded-lg bg-paper p-4 @max-4xl:order-2">
          {d.text && (
            <div className="mb-3 flex justify-center">
              <Segmented
                label="What to show"
                value={view}
                onChange={setView}
                options={[
                  { value: 'file', label: 'File' },
                  { value: 'text', label: 'Text' },
                ]}
              />
            </div>
          )}
          <ErrorNote error={file.error} />
          {view === 'text' && d.text ? (
            <pre className="rounded-md bg-surface p-4 font-mono text-xs whitespace-pre-wrap">{d.text}</pre>
          ) : file.loaded ? (
            <FileView loaded={file.loaded} fallback={d.text} />
          ) : (
            !file.error && <p className="p-10 text-center text-muted">Opening…</p>
          )}
        </div>

        <div className="space-y-6">
          <ErrorNote error={remove.error ?? attach.error ?? review.error} />
          {doing === 'aside' && <Reason label="What it is instead" placeholder="A marketing email" action="Set aside" busy={review.isPending} submit={(note) => review.mutate({ outcome: 'not_financial', note })} close={() => setDoing(null)} />}

          {doing === 'describe' ? (
            <Describe company={company} document={d} close={() => setDoing(null)} />
          ) : (
            <div className="relative">
              <IconButton icon={Pencil} label="Correct these details" className="absolute -top-1 right-0" onClick={() => setDoing('describe')} />
              <Facts
                items={[
                  ['From', d.counterparty || <span className="text-muted">Unknown</span>],
                  ['Kind', KIND_LABELS[d.kind] ?? d.kind],
                  ['Date', day(d.document_date)],
                  ['Period', (d.period_start || d.period_end) && `${day(d.period_start) || '…'} – ${day(d.period_end) || '…'}`],
                  ['Total', d.amount_cents !== null && <span className="num font-semibold">{money(d.amount_cents)}</span>],
                ]}
              />
            </div>
          )}

          {links.length > 0 && (
            <Section title="Supports">
              <ul className="border-t border-line">
                {links.map((link) => (
                  <li key={link.id} className="space-y-2 border-b border-line py-2">
                    <div className="flex items-start gap-1">
                      <div className="min-w-0 flex-1" title={`Attached by ${link.linked_by_label}${link.note ? `: ${link.note}` : ''}`}>
                        {link.target}
                      </div>
                      <IconButton icon={Unlink} label="Take it off this record" className="!size-7" onClick={() => setDoing({ takeOff: link.id })} />
                      {link.entry_id !== null && <IconButton icon={ArrowRight} label="Open the entry" className="!size-7" onClick={() => go(`/journal/${link.entry_id}`)} />}
                    </div>
                    {typeof doing === 'object' && doing?.takeOff === link.id && (
                      <Reason label="Why it does not belong there" placeholder="For another payment" action="Take off" danger busy={remove.isPending} submit={(note) => remove.mutate({ link: link.id, note })} close={() => setDoing(null)} />
                    )}
                  </li>
                ))}
              </ul>
            </Section>
          )}

          {waiting && (
            <Section title="Might support">
              {found.length === 0 ? (
                <p className="text-muted">
                  {candidates.isPending ? 'Looking…' : `No payment near its date has this amount. ${d.state === 'looking' && d.match_until ? `Tried again until ${day(d.match_until)}. ` : ''}If the date or total is wrong, correct it.`}
                </p>
              ) : (
                <ul className="border-t border-line">
                  {found.map((c, i) => (
                    <li key={i} className="flex items-center gap-3 border-b border-line py-2">
                      <div className="min-w-0 flex-1" title={c.why}>
                        <div className="truncate">{c.description}</div>
                        <div className="num text-xs text-muted">
                          {day(c.date)} · {money(c.amount_cents)}
                          {c.documents > 0 && ' · has a document'}
                        </div>
                      </div>
                      <Button icon={Paperclip} disabled={attach.isPending} onClick={() => attach.mutate(c)}>
                        Attach
                      </Button>
                    </li>
                  ))}
                </ul>
              )}
            </Section>
          )}
          {!waiting && links.length === 0 && <p className="text-muted">{DOCUMENT_STATES[d.state]?.hint}</p>}

          {(d.kind === 'statement' || d.kind === 'other') && d.financial !== 'no' && <ReadStatement company={company} document={d} />}

          <div className="space-y-1.5">
            <Fold title="File details">
              <Facts
                items={[
                  ['File', d.filename],
                  // oxlint-disable-next-line react/jsx-key -- Facts gives each row its key.
                  ['Kept in', <span className="text-xs break-all">documents/{d.stored_path}</span>],
                  ['Size', fileSize(d.size_bytes)],
                  ['Added', `${when(d.added_at)} by ${d.added_by_label}`],
                  ['Source', [SOURCES[d.source] ?? d.source, d.source_detail].filter(Boolean).join(': ')],
                  // oxlint-disable-next-line react/jsx-key -- Facts gives each row its key.
                  ['SHA-256', <span className="text-xs break-all">{d.sha256}</span>],
                ]}
              />
            </Fold>
            <Fold title="History">
              <ul className="space-y-2">
                {d.events.map((e, i) => (
                  <li key={i}>
                    <span className="first-letter:uppercase">{e.action}</span>
                    {e.note && <span className="text-muted">: {e.note}</span>}
                    <span className="block text-xs text-muted">
                      {when(e.at)} · {e.actor_label}
                    </span>
                  </li>
                ))}
                {removed.map((link) => (
                  <li key={`l${link.id}`}>
                    <span className="line-through">{link.target}</span>
                    <span className="block text-xs text-muted">
                      Taken off {when(link.removed_at)}: {link.removed_note}
                    </span>
                  </li>
                ))}
              </ul>
            </Fold>
          </div>
        </div>
      </div>
    </>
  )
}
