import { useMutation, useQuery } from '@tanstack/react-query'
import { CircleCheck, Ellipsis, KeyRound, RefreshCw, Scale, Unplug } from 'lucide-react'
import { useState } from 'react'
import { api, money, type AccountConnection, type ApiDescription, type BankAccount, type Company, type Source, type SyncSummary } from './api'
import { count, when } from './format'
import { useRefresh } from './refresh'
import { useNotify } from './undo'
import { Button, ErrorNote, Field, Input, Menu, Notice, SidePanel, State, Switch, Textarea } from './ui'

/** The kinds of account there are, each describing its own files and connection, so no source is special here. */
export function useSources() {
  return useQuery({ queryKey: ['sources'], queryFn: () => api<Source[]>('/sources'), staleTime: Infinity })
}

export function useSource(feed: string | undefined): Source | undefined {
  return useSources().data?.find((s) => s.feed === feed)
}

/** An account's link to its service: how it stands, and bringing in what is new. */
export function useConnection(company: Company, bank: BankAccount | undefined, enabled: boolean) {
  const refresh = useRefresh()
  const notify = useNotify()
  const base = `/companies/${company.id}/bank-accounts/${bank?.id}/connection`
  const status = useQuery({ queryKey: ['connection', company.id, bank?.id], queryFn: () => api<AccountConnection | null>(base), enabled: enabled && bank !== undefined })
  const sync = useMutation({
    mutationFn: () => api<SyncSummary>(`${base}/sync`, { method: 'POST' }),
    onSuccess: (s) => notify(s.new_transactions === 0 ? 'Synced. Nothing new.' : `Synced: ${count(s.new_transactions, 'new line')}, ${s.auto_posted} booked, ${s.uncategorized} left for you.`),
    onSettled: refresh,
  })
  return { base, status, sync, refresh }
}

/** What is wrong with a connection, if anything. */
export function ConnectionTrouble({ service, connection: c }: { service: string; connection: AccountConnection }) {
  const difference = c.remote_balance_cents !== null && c.expected_balance_cents !== null ? c.remote_balance_cents - c.expected_balance_cents : 0
  return (
    <>
      {c.credential_warning && <Notice>{c.credential_warning}</Notice>}
      {c.last_error && (
        <Notice tone="bad">
          The last sync failed{c.last_attempt_at ? ` (${when(c.last_attempt_at)})` : ''}: {c.last_error}
        </Notice>
      )}
      {difference !== 0 && (
        <Notice>
          {service} reports {money(c.remote_balance_cents!)}, the books expect {money(c.expected_balance_cents!)}: off by {money(Math.abs(difference))}. Entries booked here that {service} never showed are the usual cause.
        </Notice>
      )}
    </>
  )
}

/** Connects an account to its service, or replaces the credentials it is connected with. */
export function ConnectPanel({ company, bank, service, replacing, close }: { company: Company; bank: BankAccount; service: ApiDescription; replacing: boolean; close: () => void }) {
  const { base, refresh } = useConnection(company, bank, false)
  const notify = useNotify()
  const connect = useMutation({
    mutationFn: (credentials: Record<string, string>) => api<AccountConnection>(`${base}/connect`, { method: 'POST', body: { credentials } }),
    onSuccess: () => {
      notify(replacing ? 'Credentials replaced.' : `Connected to ${service.service}. Sync to bring in its lines.`)
      close()
    },
    onSettled: refresh,
  })
  return <CredentialPanel name={bank.name} service={service} connect={connect.mutate} busy={connect.isPending} error={connect.error} replacing={replacing} close={close} />
}

/** How a connected account stands with its service. `replace` opens the panel for new credentials. */
export function ConnectionSettings({ company, bank, source, replace }: { company: Company; bank: BankAccount; source: Source; replace: () => void }) {
  const service = source.api!
  const { base, status, sync, refresh } = useConnection(company, bank, true)
  const disconnect = useMutation({ mutationFn: () => api(`${base}/disconnect`, { method: 'POST' }), onSettled: refresh })
  const autoSync = useMutation({
    mutationFn: (on: boolean) => api<AccountConnection>(`${base}/auto-sync`, { method: 'POST', body: { on } }),
    onSettled: refresh,
  })
  const c = status.data
  const agrees = c && c.remote_balance_cents !== null && c.remote_balance_cents === c.expected_balance_cents

  if (status.error) return <ErrorNote error={status.error} />
  if (!c) return null
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
        {/* Wide enough to keep its own line in a side panel, where a service account's address is long. */}
        <div className="min-w-0 flex-[1_1_14rem]">
          <div className="font-medium">{bank.name}</div>
          <div className="truncate text-muted" title={c.credential_hint}>
            {c.credential_hint}
          </div>
          <div className="text-xs text-muted">{c.last_success_at ? `Synced ${when(c.last_success_at)}` : 'Not synced yet'}</div>
        </div>
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
          {agrees && <State icon={Scale} tone="good" label="Balance agrees" title={`${service.service} reported ${money(c.remote_balance_cents!)} at the last sync, as the books expect`} />}
          <label className="flex items-center gap-2 text-muted">
            Daily
            <Switch label="Sync every day" checked={c.auto_sync} disabled={autoSync.isPending} onChange={(on) => autoSync.mutate(on)} />
          </label>
          <Button icon={RefreshCw} busy={sync.isPending} onClick={() => sync.mutate()}>
            Sync
          </Button>
          <Menu
            icon={Ellipsis}
            items={[
              { icon: KeyRound, label: 'Replace credentials', onSelect: replace },
              { icon: Unplug, label: 'Disconnect', danger: true, disabled: disconnect.isPending, onSelect: () => window.confirm(`Disconnect ${bank.name}? Its credentials are forgotten; lines already imported stay.`) && disconnect.mutate() },
            ]}
          />
        </div>
      </div>
      <ConnectionTrouble service={service.service} connection={c} />
      <ErrorNote error={sync.error ?? disconnect.error ?? autoSync.error} />
    </div>
  )
}

/** Asks for what a service needs, in the service's own words. The credentials go to this computer's secret store and are never shown again. */
export function CredentialPanel({ name, service, connect, busy, error, replacing, close }: { name: string; service: ApiDescription; connect: (credentials: Record<string, string>) => void; busy: boolean; error: unknown; replacing: boolean; close: () => void }) {
  const [entered, setEntered] = useState<Record<string, string>>({})
  const complete = service.fields.every((f) => (entered[f.name] ?? '').trim() !== '')
  return (
    <SidePanel title={replacing ? 'Replace credentials' : `Connect ${service.service}`} subtitle={name} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          connect(entered)
        }}
      >
        <p className="text-muted">{service.summary}</p>
        <ol className="list-decimal space-y-0.5 pl-5 text-muted">
          {service.steps.map((step) => (
            <li key={step}>{step}</li>
          ))}
        </ol>
        {service.fields.map((f) => (
          <Field key={f.name} label={f.label}>
            {f.multiline ? (
              <Textarea className="font-mono text-xs" autoComplete="off" spellCheck={false} value={entered[f.name] ?? ''} onChange={(e) => setEntered({ ...entered, [f.name]: e.target.value })} placeholder={f.placeholder} />
            ) : (
              <Input type={f.secret ? 'password' : 'text'} autoComplete="off" value={entered[f.name] ?? ''} onChange={(e) => setEntered({ ...entered, [f.name]: e.target.value })} placeholder={f.placeholder} />
            )}
          </Field>
        ))}
        <p className="flex gap-2 text-xs text-muted">
          <CircleCheck size={14} strokeWidth={1.75} className="mt-0.5 shrink-0" aria-hidden />
          Kept in this computer’s secret store and sent only to {service.service}. Assistants never see it.
        </p>
        <ErrorNote error={error} />
        <Button variant="primary" type="submit" busy={busy} disabled={!complete}>
          {busy ? `Checking with ${service.service}…` : replacing ? 'Replace credentials' : 'Connect'}
        </Button>
      </form>
    </SidePanel>
  )
}
