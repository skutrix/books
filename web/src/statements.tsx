import { useMutation, useQuery } from '@tanstack/react-query'
import { CircleCheck, FileText, Hourglass, Scale, ScanText, TriangleAlert, Upload, type LucideIcon } from 'lucide-react'
import { useRef, useState } from 'react'
import { api, DOCUMENT_STATES, money, uploadDocument, type DocumentInfo, type IntakeOutcome, type StatementCheck } from './api'
import { period } from './format'
import { useRefresh } from './refresh'
import { go } from './router'
import { Button, Empty, ErrorNote, Facts, IconButton, Input, Loading, Prose, Row, Section, SidePanel, State, Table, Td, Two } from './ui'

const STATUS: Record<StatementCheck['status'], { label: string; tone: 'good' | 'warn' | 'bad' | 'neutral'; icon: LucideIcon }> = {
  reconciled: { label: 'Reconciled', tone: 'good', icon: CircleCheck },
  open: { label: 'Does not reconcile', tone: 'warn', icon: Scale },
  waiting: { label: 'Fix awaiting review', tone: 'neutral', icon: Hourglass },
  escalated: { label: 'Needs you', tone: 'bad', icon: TriangleAlert },
}

export function useStatements(companyId: number, filter: { bankAccountId?: number; status?: StatementCheck['status'] }) {
  const params = new URLSearchParams()
  if (filter.bankAccountId !== undefined) params.set('bank_account_id', String(filter.bankAccountId))
  if (filter.status) params.set('status', filter.status)
  return useQuery({
    queryKey: ['statements', companyId, params.toString()],
    queryFn: () => api<StatementCheck[]>(`/companies/${companyId}/statements?${params}`),
  })
}

function StatementPanel({ companyId, check, close }: { companyId: number; check: StatementCheck; close: () => void }) {
  const refresh = useRefresh()
  const [note, setNote] = useState('')
  const base = `/companies/${companyId}/statements/${check.document_id}`
  const again = useMutation({ mutationFn: () => api(`${base}/check`, { method: 'POST' }), onSettled: refresh })
  const back = useMutation({
    mutationFn: () => api(`${base}/reopen`, { method: 'POST', body: { note } }),
    onSuccess: () => setNote(''),
    onSettled: refresh,
  })
  const status = STATUS[check.status]
  return (
    <SidePanel
      title={period(check.period_start, check.period_end)}
      subtitle={check.bank_account_name}
      close={close}
      actions={<IconButton icon={FileText} label="Open the statement" onClick={() => go(`/documents/${check.document_id}`)} />}
      footer={
        check.status !== 'reconciled' && (
          <div className="space-y-2">
            {check.status === 'escalated' && <Input value={note} onChange={(e) => setNote(e.target.value)} placeholder="What to do differently (optional)" aria-label="Note for the assistants" />}
            <div className="flex gap-2">
              {check.status === 'escalated' && (
                <Button variant="primary" busy={back.isPending} onClick={() => back.mutate()}>
                  Send back to assistants
                </Button>
              )}
              <Button busy={again.isPending} onClick={() => again.mutate()}>
                Check again
              </Button>
            </div>
          </div>
        )
      }
    >
      <ErrorNote error={again.error ?? back.error} />
      <State icon={status.icon} tone={status.tone} label={status.label} />
      <Facts
        items={[
          // oxlint-disable-next-line react/jsx-key -- Facts gives each row its key.
          ['Closes at', <span className="num">{money(check.closing_cents)}</span>],
          ['Books expect', check.difference_cents !== 0 && <span className="num">{money(check.expected_closing_cents)}</span>],
          ['Difference', check.difference_cents !== 0 && <span className="num font-medium text-warn">{money(check.difference_cents)}</span>],
        ]}
      />
      <p className="text-muted">{check.summary}</p>
      {check.explanation && (
        <Section title="What the assistant found">
          <Prose text={check.explanation} />
        </Section>
      )}
      {check.findings.length > 0 && (
        <Section title="To fix">
          <ul className="border-t border-line">
            {check.findings.map((f, i) => (
              <li key={i} className="flex justify-between gap-3 border-b border-line py-2">
                <span>{f.text}</span>
                {f.effect_cents !== 0 && <span className="num shrink-0 font-medium">{money(f.effect_cents)}</span>}
              </li>
            ))}
          </ul>
        </Section>
      )}
      {check.open_items.length > 0 && (
        <Section title="Unfinished, but not the cause">
          <ul className="border-t border-line text-muted">
            {check.open_items.map((f, i) => (
              <li key={i} className="border-b border-line py-2">
                {f.text}
              </li>
            ))}
          </ul>
        </Section>
      )}
    </SidePanel>
  )
}

/** Statements as rows; one opens beside the page with what it needs. */
export function StatementRows({ companyId, list, showAccount }: { companyId: number; list: StatementCheck[]; showAccount?: boolean }) {
  const [opened, setOpened] = useState<number | null>(null)
  const open = list.find((s) => s.document_id === opened)
  return (
    <>
      {open && <StatementPanel key={open.document_id} companyId={companyId} check={open} close={() => setOpened(null)} />}
      <div className="border-t border-line">
        <Table>
          {list.map((check) => {
            const status = STATUS[check.status]
            return (
              <Row key={check.document_id} open={() => setOpened(check.document_id)} selected={opened === check.document_id}>
                <Td>
                  <Two main={period(check.period_start, check.period_end)} sub={showAccount ? check.bank_account_name : undefined} />
                </Td>
                <Td className="w-48">
                  <State icon={status.icon} tone={status.tone} label={status.label} />
                </Td>
                <Td right className="w-32">
                  {money(check.closing_cents)}
                </Td>
              </Row>
            )
          })}
        </Table>
      </div>
    </>
  )
}

/** Has an assistant read the statements that wait for one. */
export const askToRead = (companyId: number) => api(`/companies/${companyId}/jobs/documents/run`, { method: 'POST' })

/** The statements read for one bank account, and adding more. */
export function Statements({ companyId, bankAccountId }: { companyId: number; bankAccountId: number }) {
  const refresh = useRefresh()
  const statements = useStatements(companyId, { bankAccountId })
  // A statement that waits for an assistant is in the list, which also shows when that changes.
  const told = (o: IntakeOutcome) => o.document?.state !== 'unread'
  const files = useRef<HTMLInputElement>(null)
  const kept = useQuery({ queryKey: ['documents', companyId, 'statements'], queryFn: () => api<DocumentInfo[]>(`/companies/${companyId}/documents/search?kind=statement&limit=500`) })
  const waiting = (kept.data ?? []).filter((d) => ['unread', 'in_review'].includes(d.state) && (d.bank_account_id === null || d.bank_account_id === bankAccountId))
  // Statement files go the way every document does. What no fixed reader knows is left for an assistant, which is asked once for all.
  const add = useMutation({
    mutationFn: async (chosen: File[]) => {
      const outcomes: IntakeOutcome[] = []
      for (const file of chosen) outcomes.push(await uploadDocument(companyId, file, undefined, false, bankAccountId))
      if (outcomes.some((o) => o.document?.state === 'unread')) await askToRead(companyId)
      return outcomes
    },
    onSettled: refresh,
  })
  const list = statements.data ?? []
  const choose = (
    <Button icon={Upload} busy={add.isPending} onClick={() => files.current?.click()}>
      {add.isPending ? 'Reading…' : 'Add statements'}
    </Button>
  )
  return (
    <Section title="Statements" action={list.length + waiting.length > 0 && choose}>
      <input
        ref={files}
        type="file"
        accept=".pdf"
        multiple
        hidden
        onChange={(e) => {
          const chosen = Array.from(e.target.files ?? [])
          e.target.value = ''
          if (chosen.length > 0) add.mutate(chosen)
        }}
      />
      <ErrorNote error={statements.error ?? add.error} />
      {add.data?.some(told) && (
        <ul className="mb-3 rounded-md bg-paper px-3 py-2 text-muted">
          {add.data.filter(told).map((o, i) => (
            <li key={i}>
              <span className="font-medium text-ink">{o.filename}</span> {o.result === 'kept' ? (o.statement ?? o.reason) : o.result === 'duplicate' ? 'is already kept' : `was not taken: ${o.reason}`}
            </li>
          ))}
        </ul>
      )}
      {waiting.length > 0 && (
        <div className="mb-3 border-t border-line">
          <Table>
            {waiting.map((d) => (
              <Row key={d.id} open={() => go(d.state === 'in_review' ? '/review' : `/documents/${d.id}`)}>
                <Td>{d.title || d.filename}</Td>
                <Td className="w-48">
                  <State icon={d.state === 'in_review' ? Hourglass : ScanText} label={DOCUMENT_STATES[d.state].label} title={DOCUMENT_STATES[d.state].hint} />
                </Td>
              </Row>
            ))}
          </Table>
        </div>
      )}
      {statements.isPending ? (
        <Loading rows={4} />
      ) : list.length === 0 && waiting.length > 0 ? null : list.length === 0 ? (
        <Empty icon={FileText} action={choose}>
          Add the bank’s statement PDFs, from any bank. An assistant reads each one and another checks it. Then its lines come in, and its month is checked against the books.
        </Empty>
      ) : (
        <StatementRows companyId={companyId} list={list} />
      )}
    </Section>
  )
}

