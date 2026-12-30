import { useMutation, useQuery } from '@tanstack/react-query'
import { Mail, Send } from 'lucide-react'
import { useState } from 'react'
import { api, type Company, type InvoiceEmail, type InvoiceLetter, type InvoicePageData, type SendingSetup } from './api'
import { when } from './format'
import { payService, usePaySetup } from './paylinks'
import { useRefresh } from './refresh'
import { go } from './router'
import { Button, ErrorNote, Field, Input, Loading, Notice, Prose, Row, Section, Select, SidePanel, Switch, Table, Td, Textarea, Two } from './ui'
import { useNotify } from './undo'

const useSendingSetup = (company: Company) => useQuery({ queryKey: ['invoice-mail', company.id], queryFn: () => api<SendingSetup>(`/companies/${company.id}/invoice-mail`) })

function TurnOn({ company, setup, close }: { company: Company; setup: SendingSetup; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [chosen, setChosen] = useState(setup.sending?.mailbox_id ?? setup.mailboxes[0].mailbox_id)
  const guess = setup.mailboxes.find((m) => m.mailbox_id === chosen) ?? setup.mailboxes[0]
  const known = setup.sending?.mailbox_id === chosen ? setup.sending : guess
  const [typed, setTyped] = useState<{ host?: string; port?: string }>({})
  const host = typed.host ?? known.host
  const port = typed.port ?? String(known.port)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/invoice-mail`, { method: 'POST', body: { mailbox_id: chosen, host, port: Number(port) } }),
    onSuccess: () => {
      notify(`Invoices can now be sent from ${guess.address}.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Send invoices by email" close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <p className="text-muted">Uses the password the mailbox is connected with. The app signs in once to check that it works, and sends nothing yet.</p>
        <Field label="Send from">
          <Select
            value={chosen}
            onChange={(e) => {
              setChosen(Number(e.target.value))
              setTyped({})
            }}
          >
            {setup.mailboxes.map((m) => (
              <option key={m.mailbox_id} value={m.mailbox_id}>
                {m.address}
              </option>
            ))}
          </Select>
        </Field>
        <div className="grid grid-cols-[1fr_6rem] gap-3">
          <Field label="Server for outgoing mail" hint="Your mail service calls it SMTP.">
            <Input value={host} spellCheck={false} onChange={(e) => setTyped({ ...typed, host: e.target.value })} />
          </Field>
          <Field label="Port">
            <Input className="num" inputMode="numeric" value={port} onChange={(e) => setTyped({ ...typed, port: e.target.value })} />
          </Field>
        </div>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!host.trim() || !/^\d{1,5}$/.test(port)}>
          {save.isPending ? 'Checking the mail server…' : 'Turn on'}
        </Button>
      </form>
    </SidePanel>
  )
}

/** Turns sending by email on and off, in the invoice settings. */
export function SendingSettings({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const setup = useSendingSetup(company)
  const [asking, setAsking] = useState(false)
  const off = useMutation({ mutationFn: () => api(`/companies/${company.id}/invoice-mail/off`, { method: 'POST' }), onSuccess: () => notify('Sending by email is off.'), onSettled: refresh })
  if (!setup.data) return setup.error ? <ErrorNote error={setup.error} /> : <Loading rows={2} />
  const { sending, mailboxes } = setup.data
  return (
    <Section title="Send by email">
      <div className="space-y-3">
        <p className="text-muted">
          {sending
            ? `On, from ${sending.address}. Nothing is sent until you press Send on an invoice.`
            : mailboxes.length > 0
              ? 'Send invoices to customers from your own mailbox. Off until you turn it on. You read every email before it goes.'
              : 'Send invoices to customers from your own mailbox. Connect the mailbox first, in Settings under Connections.'}
        </p>
        <div className="flex gap-2">
          {mailboxes.length === 0 ? (
            <Button onClick={() => go('/settings/connections')}>Connect a mailbox</Button>
          ) : (
            <Button icon={Mail} onClick={() => setAsking(true)}>
              {sending ? 'Change' : 'Turn on'}
            </Button>
          )}
          {sending && (
            <Button busy={off.isPending} onClick={() => off.mutate()}>
              Turn off
            </Button>
          )}
        </div>
        <ErrorNote error={off.error} />
      </div>
      {asking && mailboxes.length > 0 && <TurnOn company={company} setup={setup.data} close={() => setAsking(false)} />}
    </Section>
  )
}

/** The email for an invoice, for the owner to read, change and send. */
export function SendPanel({ company, invoice, close }: { company: Company; invoice: InvoicePageData; close: () => void }) {
  const setup = useSendingSetup(company)
  const letter = useQuery({ queryKey: ['invoice-letter', company.id, invoice.id], queryFn: () => api<InvoiceLetter>(`/companies/${company.id}/invoices/${invoice.id}/email`), gcTime: 0 })
  const error = setup.error ?? letter.error
  return (
    <SidePanel title={`Send ${invoice.number}`} subtitle={setup.data?.sending ? `From ${setup.data.sending.address}` : undefined} close={close}>
      <ErrorNote error={error} />
      {!setup.data || !letter.data ? (
        !error && <Loading />
      ) : setup.data.sending ? (
        <LetterForm company={company} invoice={invoice} letter={letter.data} close={close} />
      ) : (
        <div className="space-y-3">
          <p className="text-muted">Sending by email is off. Turn it on in the invoice settings, or save the PDF and send it yourself.</p>
          <Button variant="primary" onClick={() => go('/invoices/settings/online')}>
            Set up
          </Button>
        </div>
      )}
    </SidePanel>
  )
}

function LetterForm({ company, invoice, letter, close }: { company: Company; invoice: InvoicePageData; letter: InvoiceLetter; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const pay = usePaySetup(company)
  const [form, setForm] = useState({ to: letter.to, subject: letter.subject, body: letter.body, copy: false })
  const send = useMutation({
    mutationFn: () => api(`/companies/${company.id}/invoices/${invoice.id}/email`, { method: 'POST', body: form }),
    onSuccess: () => {
      notify(`Sent ${invoice.number} to ${form.to}.`)
      close()
    },
    onSettled: refresh,
  })
  const addLink = useMutation({
    mutationFn: async () => {
      await api(`/companies/${company.id}/invoices/${invoice.id}/pay-link`, { method: 'POST' })
      return api<InvoiceLetter>(`/companies/${company.id}/invoices/${invoice.id}/email`)
    },
    // What the owner wrote stays, and the offer goes below it.
    onSuccess: (now) => setForm((form) => ({ ...form, body: form.body === letter.body ? now.body : `${form.body.trimEnd()}\n\n${now.pay_line ?? ''}` })),
    onSettled: refresh,
  })
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        send.mutate()
      }}
    >
      <Field label="To" hint="Put a comma between several addresses.">
        <Input value={form.to} onChange={(e) => setForm({ ...form, to: e.target.value })} placeholder="name@example.com" />
      </Field>
      <Field label="Subject">
        <Input value={form.subject} onChange={(e) => setForm({ ...form, subject: e.target.value })} />
      </Field>
      <Field label="Message" hint="The PDF of the invoice is attached.">
        <Textarea className="!h-64" value={form.body} onChange={(e) => setForm({ ...form, body: e.target.value })} />
      </Field>
      {pay.data && !invoice.pay_link && !addLink.data && invoice.owed_cents > 0 && (
        <Notice
          action={
            pay.data.connection ? (
              <Button busy={addLink.isPending} onClick={() => addLink.mutate()}>
                Add link
              </Button>
            ) : (
              <Button onClick={() => go('/invoices/settings/online')}>Set up</Button>
            )
          }
        >
          {pay.data.connection ? 'This invoice has no payment link yet.' : `The customer cannot pay with ${payService(pay.data)}, because it is not turned on.`}
        </Notice>
      )}
      <ErrorNote error={addLink.error} />
      <div className="flex items-center gap-3">
        <span className="flex-1">Send me a copy</span>
        <Switch label="Send me a copy" checked={form.copy} onChange={(copy) => setForm({ ...form, copy })} />
      </div>
      <ErrorNote error={send.error} />
      <Button variant="primary" type="submit" icon={Send} busy={send.isPending} disabled={addLink.isPending || !form.to.trim() || !form.subject.trim() || !form.body.trim()}>
        Send
      </Button>
    </form>
  )
}

/** Every time the invoice was sent. */
export function SentEmails({ emails }: { emails: InvoiceEmail[] }) {
  const [open, setOpen] = useState<InvoiceEmail | null>(null)
  return (
    <Section title="Sent by email">
      <Table cols={['']}>
        {emails.map((m) => (
          <Row key={m.sent_at} open={() => setOpen(m)}>
            <Td>
              <Two main={m.recipients} sub={`${when(m.sent_at)} · ${m.subject}`} />
            </Td>
          </Row>
        ))}
      </Table>
      {open && (
        <SidePanel title={open.subject} subtitle={`From ${open.sender} to ${open.recipients}, ${when(open.sent_at)}`} close={() => setOpen(null)}>
          <Prose text={open.body} />
        </SidePanel>
      )}
    </Section>
  )
}
