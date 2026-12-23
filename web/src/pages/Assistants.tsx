import { useMutation, useQuery } from '@tanstack/react-query'
import { Bot, CalendarClock, CircleAlert, CircleCheck, CircleX, Copy, Ellipsis, Hourglass, LoaderCircle, MessageSquare, Play, Plus, RefreshCw, Settings2, Square, User, type LucideIcon } from 'lucide-react'
import { useState } from 'react'
import { api, getConnection, type Account, type Company, type IssuedToken, type JobOverview, type JobRun, type JobSetting, type PortStatus, type Rule, type TokenInfo } from '../api'
import { count, when } from '../format'
import { useRefresh } from '../refresh'
import { pollEvery } from '../live'
import { EffortSelect, ModelInput, Providers, useProviders } from '../providers'
import { go, useKept } from '../router'
import { MovedPort, usePort } from '../port'
import { useNotify } from '../undo'
import { Badge, Button, cx, Empty, ErrorNote, Facts, Field, Fold, IconButton, Input, Loading, Menu, Notice, PageTitle, Prose, Row, Section, Segmented, Select, SidePanel, State, Switch, Table, Tabs, Td, Th, Two } from '../ui'

const RUN: Record<JobRun['status'], { label: string; tone: 'neutral' | 'good' | 'bad'; icon: LucideIcon; spin?: boolean }> = {
  queued: { label: 'Queued', tone: 'neutral', icon: Hourglass },
  running: { label: 'Running', tone: 'good', icon: LoaderCircle, spin: true },
  succeeded: { label: 'Finished', tone: 'good', icon: CircleCheck },
  failed: { label: 'Failed', tone: 'bad', icon: CircleX },
  timed_out: { label: 'Timed out', tone: 'bad', icon: CircleX },
}
const TRIGGER: Record<JobRun['trigger'], { label: string; icon: LucideIcon }> = {
  manual: { label: 'Started by you', icon: User },
  auto: { label: 'Started automatically', icon: CalendarClock },
  requested: { label: 'Asked for in a chat', icon: MessageSquare },
}

function took(run: JobRun): string {
  if (!run.started_at || !run.finished_at) return ''
  const s = Math.round((Date.parse(run.finished_at) - Date.parse(run.started_at)) / 1000)
  return s < 90 ? `${s}s` : `${Math.round(s / 60)} min`
}

/** "claude · opus · high effort", leaving out whatever is left at the CLI's default. */
function agentLabel(a: { cli: string; model: string | null; effort: string | null }): string {
  return [a.cli, a.model, a.effort && `${a.effort} effort`].filter(Boolean).join(' · ')
}

function JobSettings({ company, job, close }: { company: Company; job: JobOverview; close: () => void }) {
  const refresh = useRefresh()
  const [form, setForm] = useState({
    cli: job.setting.cli,
    model: job.setting.model ?? '',
    effort: job.setting.effort ?? '',
    cooldown_minutes: String(job.setting.cooldown_minutes),
    timeout_minutes: String(job.setting.timeout_minutes),
  })
  const set = (key: keyof typeof form) => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const save = useMutation({
    mutationFn: () =>
      api<JobSetting>(`/companies/${company.id}/jobs/${job.key}/settings`, {
        method: 'POST',
        body: { ...form, cooldown_minutes: Number(form.cooldown_minutes), timeout_minutes: Number(form.timeout_minutes) },
      }),
    onSuccess: () => {
      refresh()
      close()
    },
  })
  const providers = useProviders()
  // A browser job needs a provider that can use the browser. One set earlier stays listed, whatever it is.
  const usable = (providers.data ?? []).filter((p) => p.can_browse || !job.needs_browser)
  const unable = (providers.data ?? []).filter((p) => !p.can_browse && job.needs_browser)
  const provider = usable.find((p) => p.key === form.cli)
  return (
    <SidePanel title={job.title} subtitle="Applies from the next run" close={close}>
      <p className="text-muted">{job.description}</p>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Provider">
          <Select value={form.cli} onChange={(e) => setForm({ ...form, cli: e.target.value, model: '', effort: '' })} required>
            {!provider && <option value={form.cli}>{form.cli}</option>}
            {usable.map((p) => (
              <option key={p.key} value={p.key}>
                {p.name}
                {!p.status.path && ' (not installed)'}
              </option>
            ))}
          </Select>
        </Field>
        {unable.length > 0 && <p className="text-xs text-muted">This job works in your browser, which Skutrix Books cannot have {unable.map((p) => p.name).join(' or ')} do.</p>}
        <div className="grid grid-cols-2 gap-3">
          <Field label="Model">
            <ModelInput id="job-models" models={provider?.models ?? []} value={form.model} onChange={(model) => setForm({ ...form, model })} />
          </Field>
          <Field label="Thinking effort">
            <EffortSelect efforts={provider?.efforts ?? []} value={form.effort} onChange={(effort) => setForm({ ...form, effort })} />
          </Field>
          <Field label="Time limit, minutes">
            <Input type="number" min={1} max={120} value={form.timeout_minutes} onChange={set('timeout_minutes')} required />
          </Field>
          <Field label="Retry wait, minutes">
            <Input type="number" min={1} value={form.cooldown_minutes} onChange={set('cooldown_minutes')} required />
          </Field>
        </div>
        <p className="text-xs text-muted">The retry wait is how long an automatic job holds off when a run leaves the same items behind.</p>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending}>
          Save
        </Button>
      </form>
    </SidePanel>
  )
}

function RunPanel({ id, title, close }: { id: number; title: string; close: () => void }) {
  const run = useQuery({ queryKey: ['job-run', id], queryFn: () => api<JobRun>(`/job-runs/${id}`) })
  const r = run.data
  return (
    <SidePanel title={title} subtitle={r ? `Run #${id} · ${when(r.started_at ?? r.queued_at)}` : `Run #${id}`} close={close}>
      <ErrorNote error={run.error} />
      {run.isPending && <Loading />}
      {r && (
        <>
          <State {...RUN[r.status]} />
          {r.error && <Notice tone="bad">{r.error}</Notice>}
          {r.summary && <Prose text={r.summary} />}
          <Facts
            items={[
              ['Started', TRIGGER[r.trigger].label],
              ['Took', took(r)],
              ['Items waiting', r.work_before !== null && r.work_after !== null && `${r.work_before} before, ${r.work_after} after`],
              ['Agent', agentLabel(r)],
            ]}
          />
          {r.transcript && (
            <Fold title="Raw output">
              <pre className="max-h-96 overflow-auto rounded-md bg-paper p-3 text-xs whitespace-pre-wrap">{r.transcript}</pre>
            </Fold>
          )}
        </>
      )}
    </SidePanel>
  )
}

function JobRow({ company, job, edit }: { company: Company; job: JobOverview; edit: () => void }) {
  const refresh = useRefresh()
  const base = `/companies/${company.id}/jobs/${job.key}`
  const run = useMutation({ mutationFn: () => api<JobRun>(`${base}/run`, { method: 'POST' }), onSettled: refresh })
  const auto = useMutation({ mutationFn: (on: boolean) => api(`${base}/settings`, { method: 'POST', body: { auto: on } }), onSettled: refresh })
  const stop = useMutation({ mutationFn: (id: number) => api(`/companies/${company.id}/job-runs/${id}/stop`, { method: 'POST' }), onSettled: refresh })
  const active = job.active_run
  const latest = active ?? job.last_run
  return (
    <tr>
      <Td>
        <div className="font-medium">{job.title}</div>
        <div className="truncate text-xs text-muted" title={job.description}>
          {job.description}
        </div>
        {job.setting.auto && job.paused_after_failures && <div className="mt-1 text-xs text-warn">Paused after three failures in a row. Run it by hand to try again.</div>}
        <ErrorNote error={run.error ?? auto.error ?? stop.error} />
      </Td>
      <Td right className="w-20">
        {job.pending_work > 0 ? <span className="font-medium">{job.pending_work}</span> : <span className="text-ink/30">–</span>}
      </Td>
      <Td className="w-40 @max-2xl:hidden">
        {latest ? <State {...RUN[latest.status]} label={active ? RUN[active.status].label : when(latest.finished_at)} title={`${RUN[latest.status].label} · ${agentLabel(latest)}`} /> : <span className="text-muted">Never run</span>}
      </Td>
      <Td className="w-16">
        {job.needs_browser ? (
          <span title="Uses your browser, so it runs only when you start it" className="text-muted">
            Manual
          </span>
        ) : (
          <Switch label={`Run “${job.title}” automatically`} checked={job.setting.auto} disabled={auto.isPending} onChange={(on) => (run.reset(), auto.mutate(on))} />
        )}
      </Td>
      <Td right className="w-20 whitespace-nowrap !py-1">
        {active ? (
          <IconButton icon={Square} label="Stop" danger busy={stop.isPending} onClick={() => stop.mutate(active.id)} />
        ) : (
          <IconButton icon={Play} label="Run now" busy={run.isPending} onClick={() => run.mutate()} />
        )}
        <IconButton icon={Settings2} label="Job settings" onClick={edit} />
      </Td>
    </tr>
  )
}

function Jobs({ company }: { company: Company }) {
  const refresh = useRefresh()
  const [panel, setPanel] = useState<{ job: string } | { run: number } | null>(null)
  const [filter, setFilter] = useKept('jobs.filter', '')
  const jobs = useQuery({ queryKey: ['jobs', company.id], queryFn: () => api<JobOverview[]>(`/companies/${company.id}/jobs`), refetchInterval: pollEvery(4000) })
  const runs = useQuery({ queryKey: ['job-runs', company.id], queryFn: () => api<JobRun[]>(`/companies/${company.id}/job-runs?limit=100`), refetchInterval: pollEvery(4000) })
  const list = jobs.data ?? []
  const titleOf = (key: string) => list.find((j) => j.key === key)?.title ?? key
  const ready = list.filter((j) => j.pending_work > 0 && !j.active_run && !j.needs_browser)
  const runReady = useMutation({
    mutationFn: async () => {
      for (const job of ready) await api(`/companies/${company.id}/jobs/${job.key}/run`, { method: 'POST' })
    },
    onSettled: refresh,
  })
  const shown = (runs.data ?? []).filter((r) => !filter || r.job_key === filter)
  const editing = panel && 'job' in panel ? list.find((j) => j.key === panel.job) : undefined
  const opened = panel && 'run' in panel ? shown.find((r) => r.id === panel.run) : undefined
  return (
    <div className="space-y-8">
      <ErrorNote error={jobs.error ?? runs.error ?? runReady.error} />
      {editing && <JobSettings key={editing.key} company={company} job={editing} close={() => setPanel(null)} />}
      {opened && <RunPanel key={opened.id} id={opened.id} title={titleOf(opened.job_key)} close={() => setPanel(null)} />}
      {jobs.isPending ? (
        <Loading />
      ) : (
        <div>
          {ready.length > 0 && (
            <Notice
              tone="good"
              action={
                <Button variant="primary" icon={Play} busy={runReady.isPending} onClick={() => runReady.mutate()}>
                  Run {ready.length === 1 ? 'it' : 'them'}
                </Button>
              }
            >
              {count(ready.length, 'job has', 'jobs have')} work waiting.
            </Notice>
          )}
          <Table
            head={
              <>
                <Th>Job</Th>
                <Th right className="w-20">
                  Waiting
                </Th>
                <Th className="w-40 @max-2xl:hidden">Last run</Th>
                <Th className="w-16">Auto</Th>
                <Th className="w-20">
                  <span className="sr-only">Actions</span>
                </Th>
              </>
            }
          >
            {list.map((job) => (
              <JobRow key={job.key} company={company} job={job} edit={() => setPanel({ job: job.key })} />
            ))}
          </Table>
        </div>
      )}
      <Section
        title="Recent runs"
        action={
          <Select className="!w-56" aria-label="Show runs for" value={filter} onChange={(e) => setFilter(e.target.value)}>
            <option value="">All jobs</option>
            {list.map((j) => (
              <option key={j.key} value={j.key}>
                {j.title}
              </option>
            ))}
          </Select>
        }
      >
        {shown.length === 0 && !runs.isPending ? (
          <Empty icon={Bot}>{filter ? 'This job has not run yet.' : 'No job has run yet.'}</Empty>
        ) : (
          <div className="border-t border-line">
            <Table>
              {shown.map((run) => {
                const Trigger = TRIGGER[run.trigger]
                return (
                  <Row key={run.id} open={() => setPanel({ run: run.id })} selected={opened?.id === run.id}>
                    <Td className="w-32">
                      <State {...RUN[run.status]} />
                    </Td>
                    <Td className="truncate font-medium">{titleOf(run.job_key)}</Td>
                    <Td className="num w-16 text-muted @max-2xl:hidden">{took(run)}</Td>
                    <Td className="w-10 text-muted">
                      <Trigger.icon size={15} strokeWidth={1.75} aria-hidden />
                      <span className="sr-only">{Trigger.label}</span>
                    </Td>
                    <Td right className="w-36 text-muted">
                      {when(run.started_at ?? run.queued_at)}
                    </Td>
                  </Row>
                )
              })}
            </Table>
          </div>
        )}
      </Section>
    </div>
  )
}

const ROLES = [
  { value: 'interactive', label: 'Interactive chat', can: 'Reads and explains the books and proposes changes for you. Cannot approve.' },
  { value: 'maker', label: 'Maker', can: 'Imports data and proposes changes. Cannot approve.' },
  { value: 'reviewer', label: 'Reviewer', can: 'Approves, rejects or escalates what other sessions propose. Cannot propose.' },
]
const ROLE_LABELS: Record<string, string> = { maker: 'Maker', reviewer: 'Reviewer', interactive: 'Interactive chat', human: 'Owner', system: 'System' }
const KINDS = [
  { value: 'connection', label: 'Assistants' },
  { value: 'run', label: 'Jobs and chats' },
  { value: 'app', label: 'This app' },
  { value: '', label: 'Everything' },
]

function CopyLine({ text }: { text: string }) {
  const notify = useNotify()
  return (
    <div className="flex items-start gap-1 rounded-md bg-surface py-1 pr-1 pl-2.5">
      <code className="min-w-0 flex-1 py-1 text-xs break-all whitespace-pre-wrap">{text}</code>
      <IconButton icon={Copy} label="Copy" className="!size-7" onClick={() => navigator.clipboard.writeText(text).then(() => notify('Copied.'), () => notify('Could not copy. Select the text instead.'))} />
    </div>
  )
}

/** Where assistants find this app, and the way to move it when another program wants the port. */
function Address({ mcpUrl }: { mcpUrl: string }) {
  const refresh = useRefresh()
  const status = usePort()
  const [typed, setTyped] = useState<string | null>(null)
  const save = useMutation({ mutationFn: (port: number) => api<PortStatus>('/port', { method: 'POST', body: { port } }), onSuccess: (s) => (s.desktop && s.port !== s.chosen ? undefined : setTyped(null)), onSettled: refresh })
  const p = status.data
  const restarting = Boolean(save.data?.desktop && save.data.port !== save.data.chosen)
  const port = Number(typed)
  const valid = Number.isInteger(port) && port >= 1024 && port <= 65535
  return (
    <Section title="Address">
      <div className="space-y-3 border-t border-line pt-3">
        <div className="flex flex-wrap items-center gap-2">
          <div className="min-w-60 flex-1">
            <CopyLine text={mcpUrl} />
          </div>
          {typed === null && p && <Button onClick={() => setTyped(String(p.chosen))}>Change port…</Button>}
        </div>
        {!restarting && <MovedPort />}
        {typed !== null && p && (
          <form
            className="space-y-2"
            onSubmit={(e) => {
              e.preventDefault()
              if (valid) save.mutate(port)
            }}
          >
            <div className="flex items-end gap-2">
              <Field label="Port" className="w-32">
                <Input className="num" inputMode="numeric" maxLength={5} value={typed} onChange={(e) => setTyped(e.target.value.replace(/\D/g, ''))} autoFocus />
              </Field>
              <Button variant="primary" type="submit" busy={save.isPending || restarting} disabled={!valid}>
                {restarting ? 'Restarting' : p.desktop ? 'Save and restart' : 'Save'}
              </Button>
              <Button variant="ghost" disabled={restarting} onClick={() => (setTyped(null), save.reset())}>
                Cancel
              </Button>
            </div>
            <p className="text-muted">
              Any number from 1024 to 65535 that no other program uses; {p.usual} is the usual one. Assistants you already connected need the new address. Their tokens stay the same.
            </p>
          </form>
        )}
        <ErrorNote error={save.error ?? status.error} />
      </div>
    </Section>
  )
}

type Program = 'desktop' | 'code' | 'other'

function NewToken({ issued, mcpUrl, replaced }: { issued: IssuedToken; mcpUrl: string; replaced?: boolean }) {
  const name = issued.role === 'interactive' ? 'skutrix-books' : `skutrix-books-${issued.role}`
  const [program, setProgram] = useState<Program>('desktop')
  const bridge = usePort().data?.bridge
  const entry = bridge && { command: bridge.command, args: bridge.args, env: { SKUTRIX_BOOKS_TOKEN: issued.token } }
  return (
    <div className="space-y-3 rounded-lg bg-accent-soft p-3">
      <p className="font-medium">
        Token for “{issued.label}”. It is shown only this once.{replaced && ' The old one no longer works.'}
      </p>
      <Segmented<Program>
        label="Program to connect"
        value={program}
        onChange={setProgram}
        options={[
          { value: 'desktop', label: 'Claude desktop' },
          { value: 'code', label: 'Claude Code' },
          { value: 'other', label: 'Other' },
        ]}
      />
      {program === 'desktop' && entry && (
        <>
          <ol className="list-decimal space-y-1 pl-5">
            <li>In the Claude app, open Settings, Developer, and choose Edit Config.</li>
            <li>
              Put this in the file. If it already has <code className="text-xs">mcpServers</code>, {replaced ? `replace the “${name}” part` : `add only the “${name}” part to it`}.
            </li>
            <li>Quit Claude from its tray icon and open it again. Start a new chat or Cowork session.</li>
          </ol>
          <CopyLine text={JSON.stringify({ mcpServers: { [name]: entry } }, null, 2)} />
          <p className="text-muted">Skutrix Books has to be open while Claude uses it. The port may change; this entry follows it.</p>
        </>
      )}
      {program === 'code' && (
        <>
          <p>Run this in a terminal. It works in every folder.</p>
          {replaced && <CopyLine text={`claude mcp remove --scope user ${name}`} />}
          <CopyLine text={`claude mcp add --scope user --transport http ${name} ${mcpUrl} --header "Authorization: Bearer ${issued.token}"`} />
        </>
      )}
      {program === 'other' && (
        <>
          <p>Connect to {mcpUrl} over HTTP, with this as the bearer token:</p>
          <CopyLine text={issued.token} />
        </>
      )}
    </div>
  )
}

function NewConnection({ mcpUrl, close }: { mcpUrl: string; close: () => void }) {
  const refresh = useRefresh()
  const [role, setRole] = useState('interactive')
  const [label, setLabel] = useState('')
  const create = useMutation({ mutationFn: () => api<IssuedToken>('/tokens', { method: 'POST', body: { role, label } }), onSuccess: refresh })
  return (
    <SidePanel title="Connect an assistant" close={close}>
      {create.data ? (
        <NewToken issued={create.data} mcpUrl={mcpUrl} />
      ) : (
        <form
          className="space-y-3"
          onSubmit={(e) => {
            e.preventDefault()
            create.mutate()
          }}
        >
          <Field label="Name">
            <Input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Claude desktop chat" autoFocus />
          </Field>
          <Field label="Role" hint={ROLES.find((r) => r.value === role)?.can}>
            <Select value={role} onChange={(e) => setRole(e.target.value)}>
              {ROLES.map((r) => (
                <option key={r.value} value={r.value}>
                  {r.label}
                </option>
              ))}
            </Select>
          </Field>
          <ErrorNote error={create.error} />
          <Button variant="primary" type="submit" busy={create.isPending} disabled={!label.trim()}>
            Create token
          </Button>
        </form>
      )}
    </SidePanel>
  )
}

function Connections() {
  const refresh = useRefresh()
  const [kind, setKind] = useKept('tokens.kind', 'connection')
  const [showInactive, setShowInactive] = useState(false)
  const [adding, setAdding] = useState(false)
  const mcpUrl = `${getConnection()?.apiBase ?? ''}/mcp`
  const tokens = useQuery({ queryKey: ['tokens'], queryFn: () => api<TokenInfo[]>('/tokens') })
  const revoke = useMutation({ mutationFn: (id: number) => api(`/tokens/${id}/revoke`, { method: 'POST' }), onSettled: refresh })
  const regenerate = useMutation({ mutationFn: (id: number) => api<IssuedToken>(`/tokens/${id}/regenerate`, { method: 'POST' }), onSettled: refresh })
  const all = (tokens.data ?? []).filter((t) => !kind || t.kind === kind)
  const shown = all.filter((t) => showInactive || t.status === 'active')
  const hidden = all.length - shown.length
  return (
    <div className="space-y-3">
      <Address mcpUrl={mcpUrl} />
      {adding && <NewConnection mcpUrl={mcpUrl} close={() => setAdding(false)} />}
      <div className="flex flex-wrap items-center gap-3">
        <Select className="!w-40" aria-label="Show tokens for" value={kind} onChange={(e) => setKind(e.target.value)}>
          {KINDS.map((f) => (
            <option key={f.value} value={f.value}>
              {f.label}
            </option>
          ))}
        </Select>
        {(showInactive || hidden > 0) && (
          <label className="flex items-center gap-2 text-muted">
            <input type="checkbox" checked={showInactive} onChange={(e) => setShowInactive(e.target.checked)} />
            Show ended{!showInactive && ` (${hidden})`}
          </label>
        )}
        <Button icon={Plus} className="ml-auto" onClick={() => setAdding(true)}>
          Connect an assistant
        </Button>
      </div>
      <ErrorNote error={tokens.error ?? revoke.error ?? regenerate.error} />
      {regenerate.data && <NewToken issued={regenerate.data} mcpUrl={mcpUrl} replaced />}
      {tokens.isPending ? (
        <Loading />
      ) : shown.length === 0 ? (
        <Empty icon={Bot}>{kind === 'connection' ? 'No assistant is connected.' : 'Nothing active here.'}</Empty>
      ) : (
        <div className="border-t border-line">
          <Table>
            {shown.map((t) => (
              <tr key={t.id} className={cx(t.status !== 'active' && 'text-muted')}>
                <Td>
                  <Two
                    main={
                      <>
                        {t.label || 'No name'} {t.status !== 'active' && <Badge>{t.status === 'revoked' ? 'Revoked' : 'Expired'}</Badge>}
                      </>
                    }
                    sub={`${ROLE_LABELS[t.role] ?? t.role} · created ${when(t.created_at)}`}
                  />
                </Td>
                <Td className="w-44 text-muted @max-2xl:hidden">{[t.proposals > 0 && `${t.proposals} proposed`, t.reviews > 0 && `${t.reviews} reviewed`].filter(Boolean).join(', ')}</Td>
                <Td right className="w-44 text-muted">
                  {t.kind !== 'system' && (t.last_used_at ? `Used ${when(t.last_used_at)}` : 'Never used')}
                </Td>
                <Td right className="w-12 !py-1">
                  {t.status === 'active' && t.kind !== 'system' && t.kind !== 'app' && (
                    <Menu
                      icon={Ellipsis}
                      label={`Actions for ${t.label}`}
                      items={[
                        t.kind === 'connection' && { icon: RefreshCw, label: 'New token', onSelect: () => window.confirm(`Give “${t.label}” a new token? The old one stops working at once.`) && regenerate.mutate(t.id) },
                        { icon: CircleAlert, label: 'Revoke', danger: true, onSelect: () => window.confirm(`Revoke “${t.label}”? It loses access at once.`) && revoke.mutate(t.id) },
                      ]}
                    />
                  )}
                </Td>
              </tr>
            ))}
          </Table>
        </div>
      )}
    </div>
  )
}

function Rules({ company }: { company: Company }) {
  const rules = useQuery({ queryKey: ['rules', company.id], queryFn: () => api<Rule[]>(`/companies/${company.id}/rules`) })
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const accountName = (id: number) => accounts.data?.find((a) => a.id === id)?.name ?? `Account ${id}`
  const list = rules.data ?? []
  if (rules.isPending) return <Loading />
  return (
    <>
      <ErrorNote error={rules.error} />
      {list.length === 0 ? (
        <Empty icon={Settings2}>No rules yet. Assistants propose them for payments that keep coming, and they take effect once approved.</Empty>
      ) : (
        <Table
          head={
            <>
              <Th>Bank description contains</Th>
              <Th>Booked to</Th>
            </>
          }
        >
          {list.map((rule) => (
            <Row key={rule.id} open={() => go(`/accounts/${rule.account_id}`)}>
              <Td className="truncate font-medium">{rule.pattern}</Td>
              <Td className="truncate">{accountName(rule.account_id)}</Td>
            </Row>
          ))}
        </Table>
      )}
    </>
  )
}

const VIEWS = [
  { id: 'jobs', label: 'Jobs' },
  { id: 'providers', label: 'Providers' },
  { id: 'connections', label: 'Connections' },
  { id: 'rules', label: 'Rules' },
]

export function Assistants({ company, view }: { company: Company; view?: string }) {
  const shown = VIEWS.some((v) => v.id === view) ? view! : 'jobs'
  return (
    <div className="max-w-5xl">
      <PageTitle
        title="Assistants"
        help={
          <>
            <p>Each job runs as its own session with a single-use token for one role, so whoever proposes a change never approves it. Runs go one at a time. What pays for them is chosen under Providers.</p>
            <p>Your own assistants connect over MCP, at the address under Connections. A token’s role decides which tools it is offered.</p>
          </>
        }
      />
      <Tabs label="Assistants" value={shown} onChange={(id) => go(`/assistants/${id}`, true)} tabs={VIEWS} />
      {shown === 'jobs' && <Jobs company={company} />}
      {shown === 'providers' && <Providers />}
      {shown === 'connections' && <Connections />}
      {shown === 'rules' && <Rules company={company} />}
    </div>
  )
}
