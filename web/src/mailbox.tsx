import { useMutation, useQuery } from '@tanstack/react-query'
import { Ellipsis, KeyRound, Mail, MailOpen, MailX, Plus, RefreshCw, Unplug, X } from 'lucide-react'
import { useState } from 'react'
import { api, type Company } from './api'
import { count, day, when } from './format'
import { useRefresh } from './refresh'
import { useNotify } from './undo'
import { Button, ErrorNote, Field, IconButton, Input, Menu, Notice, Section, SidePanel, Switch } from './ui'

type MailSummary = { folder: string; messages_read: number; documents_kept: number; matched: number; already_kept: number; ignored?: number; more_waiting: boolean; assistant_asked?: boolean }
type Mailbox = {
  id: number
  address: string
  host: string
  since: string
  auto_check: boolean
  last_attempt_at: string | null
  last_success_at: string | null
  last_error: string | null
  last: MailSummary | null
  messages: { id: number; sender: string; subject: string; sent_at: string | null; taken: string }[]
}

function did(s: MailSummary): string {
  return [
    `${count(s.documents_kept, 'document')} kept from ${count(s.messages_read, 'message')}, ${s.matched} matched.`,
    s.ignored && `${count(s.ignored, 'message')} ignored.`,
    s.more_waiting && 'More mail is waiting: check again to carry on.',
    s.assistant_asked && 'An assistant was asked to read the unclear ones.',
  ]
    .filter(Boolean)
    .join(' ')
}

const EMPTY = { address: '', password: '', host: 'imap.gmail.com', since: '' }

function AppPassword({ value, onChange, autoFocus }: { value: string; onChange: (e: { target: { value: string } }) => void; autoFocus?: boolean }) {
  return (
    <Field label="App password" hint="Never your account password. For Google, turn on 2-Step Verification and create one at myaccount.google.com/apppasswords. It is kept in this computer’s secret store and sent only to the mail server.">
      <Input type="password" required autoComplete="new-password" value={value} onChange={onChange} autoFocus={autoFocus} />
    </Field>
  )
}

/** Puts a new password in place of the saved one. What was already read stays read. */
function ReplacePassword({ base, mailbox, close }: { base: string; mailbox: Mailbox; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [password, setPassword] = useState('')
  const replace = useMutation({
    mutationFn: () => api<Mailbox>(`${base}/${mailbox.id}/password`, { method: 'POST', body: { password } }),
    onSuccess: () => {
      notify('Password replaced.')
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Replace password" subtitle={mailbox.address} close={close}>
      <p className="text-muted">The mailbox stays connected. Mail already read is not read again, and the next check carries on from there.</p>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          replace.mutate()
        }}
      >
        <AppPassword value={password} onChange={(e) => setPassword(e.target.value)} autoFocus />
        <ErrorNote error={replace.error} />
        <Button variant="primary" type="submit" busy={replace.isPending}>
          {replace.isPending ? 'Checking the mailbox…' : 'Replace password'}
        </Button>
      </form>
    </SidePanel>
  )
}

function Connect({ base, close }: { base: string; close: () => void }) {
  const refresh = useRefresh()
  const [form, setForm] = useState(EMPTY)
  const set = (key: keyof typeof form) => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const connect = useMutation({
    mutationFn: () => api<Mailbox>(base, { method: 'POST', body: { ...form, since: form.since || null } }),
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <SidePanel title="Connect a mailbox" close={close}>
      <p className="text-muted">Invoices, receipts and statements are collected from it. It is opened read-only: nothing is marked read, moved, deleted or sent, and other mail leaves no trace here.</p>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          connect.mutate()
        }}
      >
        <Field label="Email address">
          <Input type="email" required autoComplete="off" value={form.address} onChange={set('address')} autoFocus />
        </Field>
        <AppPassword value={form.password} onChange={set('password')} />
        <Field label="Mail server (IMAP)">
          <Input required value={form.host} onChange={set('host')} />
        </Field>
        <Field label="Read mail since" hint="Empty: the last 400 days. The first check can take a few minutes.">
          <Input type="date" value={form.since} onChange={set('since')} />
        </Field>
        <ErrorNote error={connect.error} />
        <Button variant="primary" type="submit" busy={connect.isPending}>
          {connect.isPending ? 'Checking the mailbox…' : 'Connect'}
        </Button>
      </form>
    </SidePanel>
  )
}

type MailIgnore = { id: number; sender: string; subject: string; added_by_label: string; added_at: string }

/** Mail that documents are never taken from. */
function Ignored({ company, ignores, close }: { company: Company; ignores: MailIgnore[]; close: () => void }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}/mail-ignores`
  const [form, setForm] = useState({ sender: '', subject: '' })
  const add = useMutation({ mutationFn: () => api(base, { method: 'POST', body: form }), onSuccess: () => setForm({ sender: '', subject: '' }), onSettled: refresh })
  const stop = useMutation({ mutationFn: (id: number) => api(`${base}/${id}/remove`, { method: 'POST' }), onSettled: refresh })
  return (
    <SidePanel title="Ignored mail" close={close}>
      <p className="text-muted">No documents are taken from this mail. Those already kept stay until you delete them under Documents. Invoices made in Stripe’s test mode are always left out.</p>
      {ignores.length > 0 && (
        <ul className="border-t border-line">
          {ignores.map((i) => (
            <li key={i.id} className="flex items-center gap-2 border-b border-line py-1.5" title={`Added by ${i.added_by_label}, ${when(i.added_at)}`}>
              <span className="min-w-0 flex-1 break-words">
                {i.sender.startsWith('@') ? `Anyone at ${i.sender.slice(1)}` : i.sender || 'Any sender'}
                {i.subject && <span className="block text-xs text-muted">Subject has “{i.subject}”</span>}
              </span>
              <IconButton icon={X} label="Stop ignoring" disabled={stop.isPending} onClick={() => stop.mutate(i.id)} />
            </li>
          ))}
        </ul>
      )}
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          add.mutate()
        }}
      >
        <Field label="From" hint="An address, or a domain for everyone there.">
          <Input value={form.sender} onChange={(e) => setForm({ ...form, sender: e.target.value })} placeholder="offers@example.com" />
        </Field>
        <Field label="Subject has" hint="Give both to ignore only some of a sender’s mail.">
          <Input value={form.subject} onChange={(e) => setForm({ ...form, subject: e.target.value })} />
        </Field>
        <ErrorNote error={add.error ?? stop.error} />
        <Button type="submit" busy={add.isPending} disabled={!form.sender.trim() && !form.subject.trim()}>
          Ignore
        </Button>
      </form>
    </SidePanel>
  )
}

/** Mailboxes the app collects invoices and receipts from, and connecting one. */
export function Mailboxes({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const base = `/companies/${company.id}/mailboxes`
  const [panel, setPanel] = useState<'connect' | 'ignored' | number | { password: number } | null>(null)
  const mailboxes = useQuery({ queryKey: ['mailboxes', company.id], queryFn: () => api<Mailbox[]>(base) })
  const check = useMutation({ mutationFn: (id: number) => api<MailSummary>(`${base}/${id}/check`, { method: 'POST' }), onSuccess: (s) => notify(did(s)), onSettled: refresh })
  const auto = useMutation({ mutationFn: (m: { id: number; on: boolean }) => api(`${base}/${m.id}/auto-check`, { method: 'POST', body: { on: m.on } }), onSettled: refresh })
  const disconnect = useMutation({ mutationFn: (id: number) => api(`${base}/${id}/disconnect`, { method: 'POST' }), onSettled: refresh })
  const ignores = useQuery({ queryKey: ['mail-ignores', company.id], queryFn: () => api<MailIgnore[]>(`/companies/${company.id}/mail-ignores`) })
  const list = mailboxes.data ?? []
  const shown = list.find((m) => m.id === panel)
  const replacing = list.find((m) => typeof panel === 'object' && m.id === panel?.password)

  return (
    <Section
      title="Email"
      action={
        <Button icon={Plus} onClick={() => setPanel('connect')}>
          Connect a mailbox
        </Button>
      }
    >
      {panel === 'connect' && <Connect base={base} close={() => setPanel(null)} />}
      {panel === 'ignored' && <Ignored company={company} ignores={ignores.data ?? []} close={() => setPanel(null)} />}
      {replacing && <ReplacePassword key={replacing.id} base={base} mailbox={replacing} close={() => setPanel(null)} />}
      {shown && (
        <SidePanel title="Documents taken from mail" subtitle={shown.address} close={() => setPanel(null)}>
          <ul className="border-t border-line">
            {shown.messages.map((m) => (
              <li key={m.id} className="border-b border-line py-2">
                <div className="flex justify-between gap-3">
                  <span className="truncate font-medium">{m.sender}</span>
                  <span className="num shrink-0 text-muted">{day(m.sent_at)}</span>
                </div>
                <div>{m.subject}</div>
                <div className="text-xs text-muted">{m.taken}</div>
              </li>
            ))}
          </ul>
        </SidePanel>
      )}
      <ErrorNote error={mailboxes.error ?? check.error ?? auto.error ?? disconnect.error} />
      <div className="border-t border-line">
        {list.length === 0 && !mailboxes.isPending && <p className="py-3 text-muted">Connect the mailbox your invoices arrive in, and they are collected and matched to their payments.</p>}
        {list.map((m) => (
          <div key={m.id} className="space-y-2 border-b border-line py-3">
            <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
              <Mail size={17} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />
              <div className="min-w-0 flex-1">
                <div className="truncate font-medium">{m.address}</div>
                <div className="text-muted">{m.last_success_at && m.last ? `Checked ${when(m.last_success_at)}. ${did(m.last)}` : `Reads mail since ${day(m.since)}. Not checked yet.`}</div>
              </div>
              <label className="flex items-center gap-2 text-muted">
                Automatic
                <Switch label="Check twice a day" checked={m.auto_check} disabled={auto.isPending} onChange={(on) => auto.mutate({ id: m.id, on })} />
              </label>
              <Button icon={RefreshCw} busy={check.isPending && check.variables === m.id} disabled={check.isPending} onClick={() => check.mutate(m.id)}>
                Check
              </Button>
              <Menu
                icon={Ellipsis}
                items={[
                  { icon: MailOpen, label: `Messages used (${m.messages.length})`, disabled: m.messages.length === 0, onSelect: () => setPanel(m.id) },
                  { icon: MailX, label: `Ignored mail (${ignores.data?.length ?? 0})`, onSelect: () => setPanel('ignored') },
                  { icon: KeyRound, label: 'Replace password', onSelect: () => setPanel({ password: m.id }) },
                  {
                    icon: Unplug,
                    label: 'Disconnect',
                    danger: true,
                    disabled: disconnect.isPending,
                    onSelect: () => window.confirm(`Disconnect ${m.address}? Its password and the list of messages already read are forgotten; documents taken from it stay. To change only the password, choose Replace password.`) && disconnect.mutate(m.id),
                  },
                ]}
              />
            </div>
            {m.last_error && (
              <Notice tone="bad" action={<Button onClick={() => setPanel({ password: m.id })}>Replace password</Button>}>
                The last check failed{m.last_attempt_at ? ` (${when(m.last_attempt_at)})` : ''}: {m.last_error}
              </Notice>
            )}
          </div>
        ))}
      </div>
    </Section>
  )
}
