import { useMutation, useQuery } from '@tanstack/react-query'
import { Ban, BookOpen, Coins, Copy, Ellipsis, FileDown, Mail, Pencil, Send, Trash2, Undo2 } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Company, type CreditNote, type InvoicePageData } from '../api'
import { day, plainAmount, toCents, today, when } from '../format'
import { InvoiceStanding, PaymentPanel, Payments, useInvoiceSetup, useSavePdf } from '../invoicing'
import { SendPanel, SentEmails } from '../invoicemail'
import { PayLinkSection, payService, usePaySetup } from '../paylinks'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { Button, ErrorNote, Facts, Field, IconButton, Input, Loading, Menu, Notice, PageTitle, Section, SidePanel, Switch, Table, Td, Two } from '../ui'
import { useNotify } from '../undo'
import { FileView, useFile } from '../viewer'

/** Asks why, before something that stays on record is taken back. */
function VoidPanel({ title, children, label, run, close }: { title: string; children: string; label: string; run: (reason: string) => Promise<unknown>; close: () => void }) {
  const refresh = useRefresh()
  const [reason, setReason] = useState('')
  const save = useMutation({ mutationFn: () => run(reason), onSuccess: close, onSettled: refresh })
  return (
    <SidePanel title={title} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <p className="text-muted">{children}</p>
        <Field label="Why" hint="Kept with it, for you only.">
          <Input value={reason} onChange={(e) => setReason(e.target.value)} autoFocus />
        </Field>
        <ErrorNote error={save.error} />
        <Button variant="danger" type="submit" busy={save.isPending} disabled={!reason.trim()}>
          {label}
        </Button>
      </form>
    </SidePanel>
  )
}

/** The last look before an invoice gets its number and stays as it is. */
function IssuePanel({ company, invoice, close }: { company: Company; invoice: InvoicePageData; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const setup = usePaySetup(company)
  const [refused, setRefused] = useState(false)
  const canLink = setup.data?.connection != null
  const pay_link = canLink && !refused
  const issue = useMutation({
    mutationFn: () => api<InvoicePageData>(`/companies/${company.id}/invoices/${invoice.id}/issue`, { method: 'POST', body: { pay_link } }),
    onSuccess: (issued) => {
      notify(issued.pay_link_problem ? `Issued ${issued.number}, but without a payment link: ${issued.pay_link_problem}` : `Issued ${issued.number}. Send it by email or save it as a PDF.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Issue this invoice" subtitle={`${invoice.customer}, ${money(invoice.total_cents)}`} close={close}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault()
          issue.mutate()
        }}
      >
        <p className="text-muted">It gets its number and does not change any more. A mistake is fixed by voiding it or with a credit note.</p>
        {setup.data && (
          <div className="flex items-start gap-3">
            <div className="min-w-0 flex-1">
              <Two main={`Let the customer pay with ${payService(setup.data)}`} sub={canLink ? 'Puts a payment link on the invoice.' : 'Turn it on in the invoice settings first.'} />
            </div>
            {canLink ? (
              <Switch label={`Let the customer pay with ${payService(setup.data)}`} checked={pay_link} onChange={(on) => setRefused(!on)} />
            ) : (
              <Button onClick={() => go('/invoices/settings/online')}>Set up</Button>
            )}
          </div>
        )}
        <ErrorNote error={issue.error ?? setup.error} />
        <Button variant="primary" type="submit" icon={Send} busy={issue.isPending} disabled={setup.isPending}>
          Issue
        </Button>
      </form>
    </SidePanel>
  )
}

/** Takes something off an issued invoice, line by line and before tax. */
function CreditNotePanel({ company, invoice, close }: { company: Company; invoice: InvoicePageData; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [date, setDate] = useState(today())
  const [reason, setReason] = useState('')
  const [amounts, setAmounts] = useState<Record<number, string>>({})
  const left = invoice.lines.map((l) => ({ ...l, left: l.amount_cents - l.credited_cents })).filter((l) => l.left !== 0)
  const lines = Object.entries(amounts)
    .filter(([, text]) => text.trim() !== '')
    .map(([id, text]) => ({ invoice_line_id: Number(id), amount_cents: toCents(text) }))
  const save = useMutation({
    mutationFn: () => api<InvoicePageData>(`/companies/${company.id}/invoices/${invoice.id}/credit-notes`, { method: 'POST', body: { issue_date: date, reason, lines } }),
    onSuccess: (page) => {
      notify(`Issued credit note ${page.credit_notes.at(-1)?.number}.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Give a credit note" subtitle={`For ${invoice.number}`} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <p className="text-muted">Takes something off the invoice, for example when goods come back. The tax on it is worked out for you. What was already paid becomes the customer’s credit.</p>
        <ul className="border-t border-line">
          {left.map((l) => (
            <li key={l.id} className="flex items-center gap-3 border-b border-line py-2">
              <div className="min-w-0 flex-1">
                <Two main={l.description} sub={`${money(l.left)} before tax`} />
              </div>
              <Button variant="ghost" onClick={() => setAmounts({ ...amounts, [l.id]: plainAmount(l.left) })}>
                All
              </Button>
              <Input className="num !w-24 text-right" inputMode="decimal" aria-label={`Credit for ${l.description}`} value={amounts[l.id] ?? ''} onChange={(e) => setAmounts({ ...amounts, [l.id]: e.target.value })} placeholder="0.00" />
            </li>
          ))}
        </ul>
        <Field label="Date">
          <Input type="date" value={date} max={today()} onChange={(e) => setDate(e.target.value)} />
        </Field>
        <Field label="Reason" hint="The customer sees it on the credit note.">
          <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="One day not used" />
        </Field>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!reason.trim() || !date || lines.length === 0 || lines.some((l) => !l.amount_cents)}>
          Issue credit note
        </Button>
      </form>
    </SidePanel>
  )
}

/** The app itself acts for the owner. */
const who = (label: string | null) => (label === 'local-ui' ? 'you' : label)

type Panel = { what: 'issue' | 'send' | 'payment' | 'credit' | 'void' } | { what: 'void-note'; note: CreditNote } | null

export function InvoicePage({ company, id }: { company: Company; id: number }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const base = `/companies/${company.id}/invoices/${id}`
  const page = useQuery({ queryKey: ['invoices', company.id, id], queryFn: () => api<InvoicePageData>(base) })
  const setup = useInvoiceSetup(company)
  const [panel, setPanel] = useState<Panel>(null)
  const i = page.data
  const draft = i?.state === 'draft'
  // An issued invoice's PDF only changes when it gets a payment link. A draft's follows the draft and the settings.
  const pdf = useFile(i ? `${base}/pdf?as_of=${draft ? Math.max(page.dataUpdatedAt, setup.dataUpdatedAt) : encodeURIComponent(i.pay_link?.url ?? 'issued')}` : null)
  const save = useSavePdf(company)
  const remove = useMutation({
    mutationFn: () => api(`${base}/delete`, { method: 'POST' }),
    onSuccess: async () => {
      go('/invoices', true)
      await refresh()
      notify('Deleted the draft.')
    },
  })
  const pays = useMutation({
    mutationFn: (d: InvoicePageData['deposits'][number]) =>
      api(`/companies/${company.id}/invoice-payments`, { method: 'POST', body: { customer_id: i!.customer_id, bank_transaction_id: d.bank_transaction_id, invoices: [{ invoice_id: id, amount_cents: Math.min(d.amount_cents, i!.owed_cents) }] } }),
    onSuccess: (_, d) => notify(`Recorded the deposit of ${money(d.amount_cents)}.`),
    onSettled: refresh,
  })
  if (!i) return page.error ? <ErrorNote error={page.error} /> : <Loading />
  const close = () => setPanel(null)
  const open = !draft && i.state !== 'void'
  const name = i.number ?? 'Draft invoice'
  return (
    <div className="max-w-6xl">
      <PageTitle
        back={() => goBack('/invoices')}
        title={name}
        meta={
          <>
            <InvoiceStanding invoice={i} />
            <button type="button" className="hover:text-ink hover:underline" onClick={() => go(`/invoices/customers/${i.customer_id}`)}>
              {i.customer}
            </button>
          </>
        }
      >
        <Button icon={FileDown} busy={save.isPending} onClick={() => save.mutate(`invoices/${id}`)}>
          Save as PDF
        </Button>
        {open && (
          <Button icon={Mail} onClick={() => setPanel({ what: 'send' })}>
            Send by email
          </Button>
        )}
        {draft && (
          <>
            <Button icon={Pencil} onClick={() => go(`/invoices/${id}/edit`)}>
              Edit
            </Button>
            <Button
              variant="primary"
              icon={Send}
              onClick={() => setPanel({ what: 'issue' })}
            >
              Issue
            </Button>
          </>
        )}
        {i.owed_cents > 0 && (
          <Button variant="primary" icon={Coins} onClick={() => setPanel({ what: 'payment' })}>
            Record payment
          </Button>
        )}
        <Menu
          icon={Ellipsis}
          items={[
            { icon: Copy, label: 'Duplicate', onSelect: () => go(`/invoices/new/copy/${id}`) },
            open && i.credited_cents < i.total_cents && { icon: Undo2, label: 'Give a credit note', onSelect: () => setPanel({ what: 'credit' }) },
            i.entry_id !== null && { icon: BookOpen, label: 'Open the entry', onSelect: () => go(`/journal/${i.entry_id}`) },
            open && i.paid_cents === 0 && i.credited_cents === 0 && { icon: Ban, label: 'Void', danger: true, onSelect: () => setPanel({ what: 'void' }) },
            draft && { icon: Trash2, label: 'Delete draft', danger: true, disabled: remove.isPending, onSelect: () => window.confirm('Delete this draft? It cannot be brought back.') && remove.mutate() },
          ]}
        />
      </PageTitle>
      <div className="mb-4 space-y-2 empty:hidden">
        <ErrorNote error={remove.error ?? save.error ?? pays.error} />
        {draft && setup.data && !setup.data.saved && (
          <Notice action={<Button onClick={() => go('/invoices/settings')}>Set up</Button>}>Your address, logo and how to pay are not on your invoices yet.</Notice>
        )}
        {draft && i.lines.some((l) => l.tax_open) && (
          <Notice action={<Button onClick={() => go(`/invoices/${id}/edit`)}>Settle it</Button>}>The sales tax of this draft is not settled yet, so it cannot be issued.</Notice>
        )}
        {i.deposits.map((d) => (
          <Notice
            key={d.bank_transaction_id}
            action={
              <Button busy={pays.isPending && pays.variables.bank_transaction_id === d.bank_transaction_id} disabled={pays.isPending} onClick={() => pays.mutate(d)}>
                It pays this
              </Button>
            }
          >
            {money(d.amount_cents)} arrived on {day(d.posted_date)} at {d.bank_account}: “{d.description}”. {d.why === 'amount' ? 'Only the amount is the same, so check that it is for this invoice.' : 'It may be for this invoice.'}
          </Notice>
        ))}
      </div>
      {panel?.what === 'send' && <SendPanel company={company} invoice={i} close={close} />}
      {panel?.what === 'issue' && <IssuePanel company={company} invoice={i} close={close} />}
      {panel?.what === 'payment' && <PaymentPanel company={company} customer={i.customer_id} invoice={i} close={close} />}
      {panel?.what === 'credit' && <CreditNotePanel company={company} invoice={i} close={close} />}
      {panel?.what === 'void' && (
        <VoidPanel title={`Void ${name}`} label="Void invoice" close={close} run={(reason) => api(`${base}/void`, { method: 'POST', body: { reason } })}>
          The invoice stays on record with its number, but nobody owes it any more. Tell the customer if they have it already.
        </VoidPanel>
      )}
      {panel?.what === 'void-note' && (
        <VoidPanel key={panel.note.id} title={`Void ${panel.note.number}`} label="Void credit note" close={close} run={(reason) => api(`/companies/${company.id}/credit-notes/${panel.note.id}/void`, { method: 'POST', body: { reason } })}>
          The credit note stays on record, and the invoice is owed as it was before it.
        </VoidPanel>
      )}
      <div className="grid items-start gap-x-8 gap-y-6 @4xl:grid-cols-[minmax(0,1fr)_20rem]">
        <div className="min-h-96 rounded-md bg-paper p-4 @max-4xl:order-2">
          <ErrorNote error={pdf.error} />
          {pdf.loaded ? <FileView loaded={pdf.loaded} links /> : !pdf.error && <Loading />}
        </div>
        <div className="space-y-6">
          <Facts
            items={[
              ['Total', money(i.total_cents)],
              ['Paid', i.paid_cents !== 0 && money(i.paid_cents)],
              ['Credited', i.credited_cents !== 0 && money(i.credited_cents)],
              ['Still owed', i.owed_cents !== 0 && money(i.owed_cents)],
              ['Due', day(i.due_date)],
              ['Written', `${when(i.created_at)} by ${who(i.created_by)}`],
              ['Issued', i.issued_at && `${when(i.issued_at)} by ${who(i.issued_by)}`],
              ['Voided', i.voided_at && `${when(i.voided_at)}: ${i.void_reason}`],
              ['In the books', open && (i.basis === 'cash' ? 'Counted as income when it is paid' : 'Counted as income from its date')],
            ]}
          />
          {open && i.owed_cents > 0 && i.customer_credit_cents > 0 && (
            <Notice tone="good" action={<Button onClick={() => go(`/invoices/customers/${i.customer_id}`)}>Open</Button>}>
              {i.customer} has {money(i.customer_credit_cents)} of credit that can pay this.
            </Notice>
          )}
          {(draft ? i.total_cents > 0 : open && i.owed_cents > 0) && <PayLinkSection company={company} invoice={i} />}
          {i.emails.length > 0 && <SentEmails emails={i.emails} />}
          {i.credit_notes.length > 0 && (
            <Section title="Credit notes">
              <Table cols={['', 'w-24', 'w-9', 'w-9']}>
                {i.credit_notes.map((n) => (
                  <tr key={n.id}>
                    <Td>
                      <Two main={n.number} sub={n.voided_at ? `Void: ${n.void_reason}` : `${day(n.issue_date)} · ${n.reason}`} muted={n.voided_at !== null} />
                    </Td>
                    <Td right>{n.voided_at ? '' : money(n.total_cents)}</Td>
                    <Td className="!px-0">
                      <IconButton icon={FileDown} label={`Save ${n.number} as PDF`} disabled={save.isPending} onClick={() => save.mutate(`credit-notes/${n.id}`)} />
                    </Td>
                    <Td className="!px-0">{!n.voided_at && <Menu icon={Ellipsis} label={`More for ${n.number}`} items={[{ icon: Ban, label: 'Void', danger: true, onSelect: () => setPanel({ what: 'void-note', note: n }) }]} />}</Td>
                  </tr>
                ))}
              </Table>
            </Section>
          )}
          {open && (
            <Section title="Payments">
              <Payments company={company} payments={i.payments} invoice={id} />
            </Section>
          )}
        </div>
      </div>
    </div>
  )
}
