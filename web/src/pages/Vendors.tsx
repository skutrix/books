import { useMutation, useQuery } from '@tanstack/react-query'
import { Ellipsis, ExternalLink, FileX, KeyRound, Pencil, PlugZap, Plus, RefreshCw, SearchX, Store, Trash2, Unplug } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type Company, type Vendor, type VendorCheck, type VendorPageData, type VendorService, type VendorSuggestion } from '../api'
import { AccountPicker } from '../combobox'
import { CredentialPanel } from '../connection'
import { count, day, when } from '../format'
import { useRefresh } from '../refresh'
import { go, goBack, useKept } from '../router'
import { useNotify } from '../undo'
import { Button, Clip, Empty, ErrorNote, Facts, Field, Input, Loading, Menu, Notice, PageTitle, Row, Section, SidePanel, State, Switch, Table, Tabs, Td, Textarea, Th, Two } from '../ui'
import { useVendors, useVendorServices } from '../vendors'

type Draft = { name: string; names: string[]; website: string; instructions: string; account_id: number | null }

function useAccounts(company: Company) {
  return useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
}

export const plainSite = (url: string) => url.replace(/^https?:\/\/(www\.)?/, '').replace(/\/$/, '')

/** A new vendor, or changes to one. */
function VendorForm({ company, vendor, initial, close }: { company: Company; vendor?: Vendor; initial?: Partial<Draft>; close: () => void }) {
  const refresh = useRefresh()
  const accounts = useAccounts(company)
  const from = vendor ?? initial
  const [form, setForm] = useState({ name: from?.name ?? '', names: (from?.names ?? []).join('\n'), website: from?.website ?? '', instructions: from?.instructions ?? '', account_id: from?.account_id ?? null })
  const set = (key: 'name' | 'names' | 'website' | 'instructions') => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const save = useMutation({
    mutationFn: () => api<VendorPageData>(`/companies/${company.id}/vendors${vendor ? `/${vendor.id}` : ''}`, { method: 'POST', body: { ...form, names: form.names.split('\n').map((n) => n.trim()).filter(Boolean) } }),
    onSuccess: async (saved) => {
      await refresh()
      close()
      if (!vendor) go(`/vendors/${saved.id}`)
    },
  })
  return (
    <SidePanel title={vendor ? `Edit ${vendor.name}` : 'New vendor'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Name">
          <Input value={form.name} onChange={set('name')} placeholder="Cloudflare" autoFocus={!vendor} />
        </Field>
        <Field label="Also shown as" hint="Other names on bank lines and invoices, one to a line. Expenses under any of them count as this vendor’s.">
          <Textarea rows={3} value={form.names} onChange={set('names')} />
        </Field>
        <Field label="Usual account">
          <AccountPicker accounts={(accounts.data ?? []).filter((a) => a.is_active || a.id === form.account_id)} value={form.account_id} none="None" onPick={(account_id) => setForm({ ...form, account_id })} />
        </Field>
        <Field label="Where its invoices are" hint="The page an assistant opens in your browser when a document is missing.">
          <Input value={form.website} onChange={set('website')} placeholder="dash.cloudflare.com/billing" />
        </Field>
        <Field label="How to get them">
          <Textarea rows={3} value={form.instructions} onChange={set('instructions')} placeholder="Continue with the work account, then Billing, Invoices" />
        </Field>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!form.name.trim()}>
          {vendor ? 'Save' : 'Add vendor'}
        </Button>
      </form>
    </SidePanel>
  )
}

export function Vendors({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [adding, setAdding] = useState<Partial<Draft> | null>(null)
  const [search, setSearch] = useKept('vendors.search', '')
  const [view, setView] = useKept<'all' | 'found' | null>('vendors.view', null)
  const data = useVendors(company)
  const accounts = useAccounts(company)
  const vendors = data.data?.vendors ?? []
  const found = data.data?.suggestions ?? []
  // The names from the books come first while there is no list yet.
  const shown = view === 'found' && found.length === 0 ? 'all' : (view ?? (vendors.length === 0 && found.length > 0 ? 'found' : 'all'))
  const add = useMutation({
    mutationFn: async (list: VendorSuggestion[]) => {
      for (const { name, names, website, instructions, account_id } of list) await api(`/companies/${company.id}/vendors`, { method: 'POST', body: { name, names, website, instructions, account_id } })
    },
    onSuccess: (_, list) => {
      if (list.length > 1) setView('all')
      notify(list.length === 1 ? `Added ${list[0].name}.` : `Added ${count(list.length, 'vendor')}.`)
    },
    onSettled: refresh,
  })
  const account = (id: number | null) => accounts.data?.find((a) => a.id === id)?.name
  const words = search.trim().toLowerCase()
  const fits = (v: { name: string; names: string[]; website: string }) => !words || [v.name, ...v.names, v.website].join(' ').toLowerCase().includes(words)
  const rows = vendors.filter(fits)
  const suggested = found.filter(fits)
  return (
    <>
      <PageTitle title="Vendors">
        <Button icon={Plus} onClick={() => setAdding({})}>
          Add vendor
        </Button>
      </PageTitle>
      {adding && <VendorForm company={company} initial={adding} close={() => setAdding(null)} />}
      <ErrorNote error={data.error ?? accounts.error ?? add.error} />
      <Tabs
        label="Vendors"
        value={shown}
        onChange={setView}
        tabs={[
          { id: 'all' as const, label: 'Vendors', count: vendors.length },
          ...(found.length > 0 ? [{ id: 'found' as const, label: 'Found in your books', count: found.length }] : []),
        ]}
      >
        {shown === 'found' && (
          <Button busy={add.isPending && add.variables.length > 1} disabled={add.isPending || suggested.length === 0} onClick={() => add.mutate(suggested)}>
            Add all
          </Button>
        )}
        <Input type="search" className="w-56 @max-2xl:w-36" value={search} onChange={(e) => setSearch(e.target.value)} placeholder="Search" aria-label="Search vendors" />
      </Tabs>
      {data.isPending ? (
        <Loading />
      ) : shown === 'found' ? (
        suggested.length === 0 ? (
          <Empty icon={SearchX}>No vendors match.</Empty>
        ) : (
          <Table
            head={
              <>
                <Th>Name</Th>
                <Th className="w-52 @max-3xl:hidden">Usual account</Th>
                <Th right className="w-24 @max-xl:hidden">
                  Expenses
                </Th>
                <Th right className="w-28">
                  Spent
                </Th>
                <Th className="w-24">
                  <span className="sr-only">Actions</span>
                </Th>
              </>
            }
          >
            {suggested.map((s) => (
              <Row key={s.name} open={() => setAdding(s)}>
                <Td>
                  <Two main={s.name} sub={plainSite(s.website)} />
                </Td>
                <Td className="truncate text-muted @max-3xl:hidden">{account(s.account_id)}</Td>
                <Td right className="@max-xl:hidden">
                  {s.entries}
                </Td>
                <Td right>{money(s.spent_cents)}</Td>
                <Td right className="!py-1">
                  <Button variant="ghost" icon={Plus} disabled={add.isPending} aria-label={`Add ${s.name}`} onClick={() => add.mutate([s])}>
                    Add
                  </Button>
                </Td>
              </Row>
            ))}
          </Table>
        )
      ) : rows.length === 0 ? (
        <Empty icon={words ? SearchX : Store}>{words ? 'No vendors match.' : 'No vendors yet. Add those you buy from, to see what each costs and to have their invoices fetched.'}</Empty>
      ) : (
        <Table
          head={
            <>
              <Th>Name</Th>
              <Th className="w-52 @max-3xl:hidden">Usual account</Th>
              <Th className="w-26 @max-2xl:hidden">Last paid</Th>
              <Th className="w-32 @max-xl:hidden">Documents</Th>
              <Th right className="w-28">
                This year
              </Th>
              <Th right className="w-28 @max-xl:hidden">
                In all
              </Th>
            </>
          }
        >
          {rows.map((v) => (
            <Row key={v.id} open={() => go(`/vendors/${v.id}`)}>
              <Td>
                <Two main={v.name} sub={v.connection ? `Connected${v.connection.last_error ? ', last check failed' : ''}` : plainSite(v.website)} />
              </Td>
              <Td className="truncate text-muted @max-3xl:hidden">{account(v.account_id)}</Td>
              <Td className="num text-muted @max-2xl:hidden">{day(v.last_date)}</Td>
              <Td className="@max-xl:hidden">{v.missing > 0 ? <State icon={FileX} tone="warn" label={`${v.missing} missing`} /> : v.entries > 0 && <span className="text-muted">Complete</span>}</Td>
              <Td right>{money(v.spent_year_cents)}</Td>
              <Td right className="@max-xl:hidden">
                {money(v.spent_cents)}
              </Td>
            </Row>
          ))}
        </Table>
      )}
    </>
  )
}

/** What a check brought, in a sentence. */
const said = (s: VendorCheck) =>
  s.listed === 0
    ? 'Nothing new.'
    : [s.kept > 0 ? `${count(s.kept, 'new document')}, ${s.matched} attached to ${s.matched === 1 ? 'its' : 'their'} payment` : 'No new documents', s.already_kept > 0 && `${s.already_kept} kept before`, s.turned_away > 0 && `${s.turned_away} could not be read`].filter(Boolean).join(', ') + '.'

/** A vendor's link to a service that hands out its invoices. */
function VendorConnection({ company, vendor, service, connecting, setConnecting }: { company: Company; vendor: Vendor; service: VendorService; connecting: boolean; setConnecting: (on: boolean) => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const base = `/companies/${company.id}/vendors/${vendor.id}/connection`
  const post = (path: string, body?: unknown) => api<unknown>(`${base}/${path}`, { method: 'POST', body })
  const check = useMutation({ mutationFn: () => post('check') as Promise<VendorCheck>, onSuccess: (s) => notify(said(s)), onSettled: refresh })
  const connect = useMutation({
    mutationFn: (credentials: Record<string, string>) => post('connect', { service: service.service, credentials }),
    onSuccess: () => {
      setConnecting(false)
      check.mutate()
    },
    onSettled: refresh,
  })
  const disconnect = useMutation({ mutationFn: () => post('disconnect'), onSettled: refresh })
  const auto = useMutation({ mutationFn: (on: boolean) => post('auto-check', { on }), onSettled: refresh })
  const c = vendor.connection
  return (
    <>
      {connecting && (
        <CredentialPanel name={vendor.name} service={service.api} connect={connect.mutate} busy={connect.isPending} error={connect.error} replacing={!!c} close={() => setConnecting(false)} />
      )}
      {c && (
        <div className="space-y-3 border-t border-line pt-3">
          <div className="flex flex-wrap items-center gap-x-4 gap-y-2">
            <div className="min-w-0 flex-1">
              <div className="font-medium">{service.api.service}</div>
              <div className="text-muted">
                {[c.credential_hint, c.last_success_at ? `checked ${when(c.last_success_at)}` : 'not checked yet'].filter(Boolean).join(' · ')}
                {c.last_summary && !c.last_error && `. ${said(c.last_summary)}`}
              </div>
            </div>
            <label className="flex items-center gap-2 text-muted">
              Daily
              <Switch label="Check every day" checked={c.auto_check} disabled={auto.isPending} onChange={(on) => auto.mutate(on)} />
            </label>
            <Button icon={RefreshCw} busy={check.isPending} onClick={() => check.mutate()}>
              Check
            </Button>
            <Menu
              icon={Ellipsis}
              label="More for this connection"
              items={[
                { icon: KeyRound, label: 'Replace credentials', onSelect: () => setConnecting(true) },
                { icon: Unplug, label: 'Disconnect', danger: true, disabled: disconnect.isPending, onSelect: () => window.confirm(`Disconnect ${vendor.name}? Its credentials are forgotten; documents already here stay.`) && disconnect.mutate() },
              ]}
            />
          </div>
          {c.credential_warning && <Notice>{c.credential_warning}</Notice>}
          {c.last_error && <Notice tone="bad">The last check failed: {c.last_error}</Notice>}
        </div>
      )}
      <ErrorNote error={check.error ?? disconnect.error ?? auto.error} />
    </>
  )
}

export function VendorPage({ company, id }: { company: Company; id: number }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [editing, setEditing] = useState(false)
  const [connecting, setConnecting] = useState(false)
  const base = `/companies/${company.id}/vendors/${id}`
  const page = useQuery({ queryKey: ['vendors', company.id, id], queryFn: () => api<VendorPageData>(base) })
  const accounts = useAccounts(company)
  const services = useVendorServices().data ?? []
  const v = page.data
  const remove = useMutation({
    mutationFn: () => api(`${base}/remove`, { method: 'POST' }),
    onSuccess: async () => {
      go('/vendors', true)
      await refresh()
      notify(`Removed ${v?.name}. Its expenses stay in the books.`)
    },
  })
  if (!v) return page.error ? <ErrorNote error={page.error} /> : <Loading />
  const known = [v.name, ...v.names].map((n) => n.toLowerCase())
  const service = v.connection ? services.find((s) => s.service === v.connection!.service) : services.find((s) => s.vendors.some((name) => known.some((k) => k.includes(name.toLowerCase()))))
  const account = accounts.data?.find((a) => a.id === v.account_id)
  return (
    <div className="max-w-4xl space-y-6">
      <div>
        <PageTitle back={() => goBack('/vendors')} title={v.name}>
          {service && !v.connection && (
            <Button icon={PlugZap} onClick={() => setConnecting(true)}>
              Connect
            </Button>
          )}
          <Button icon={Pencil} onClick={() => setEditing(true)}>
            Edit
          </Button>
          <Menu
            icon={Ellipsis}
            items={[{ icon: Trash2, label: 'Remove vendor', danger: true, disabled: remove.isPending, onSelect: () => window.confirm(`Remove ${v.name} from the list? Its expenses and documents stay in the books.`) && remove.mutate() }]}
          />
        </PageTitle>
        <ErrorNote error={remove.error} />
        <div className="flex flex-wrap gap-x-10 gap-y-3">
          {[
            ['This year', money(v.spent_year_cents)],
            ['In all', money(v.spent_cents)],
            ['Last paid', day(v.last_date) || 'Never'],
          ].map(([label, value]) => (
            <div key={label}>
              <div className="text-muted">{label}</div>
              <div className="num text-lg leading-7 font-semibold">{value}</div>
            </div>
          ))}
        </div>
      </div>
      {editing && <VendorForm company={company} vendor={v} close={() => setEditing(false)} />}
      <Facts
        items={[
          ['Also shown as', v.names.join(', ')],
          ['Usual account', account && `${account.code} ${account.name}`],
          [
            'Invoices at',
            v.website && (
              <a href={v.website} target="_blank" rel="noreferrer" className="inline-flex max-w-full items-center gap-1.5 text-accent hover:underline">
                <span className="truncate">{plainSite(v.website)}</span>
                <ExternalLink size={13} strokeWidth={1.75} className="shrink-0" aria-hidden />
              </a>
            ),
          ],
          ['How to get them', v.instructions],
        ]}
      />
      {service && <VendorConnection company={company} vendor={v} service={service} connecting={connecting} setConnecting={setConnecting} />}
      <Section title="Expenses" action={v.missing > 0 && <State icon={FileX} tone="warn" label={`${count(v.missing, 'document')} missing`} />}>
        {v.history.length === 0 ? (
          <Empty icon={Store}>Nothing in the books carries this vendor’s names yet. Name it as the payee on an entry, or add the name your bank uses.</Empty>
        ) : (
          <Table
            head={
              <>
                <Th className="w-26">Date</Th>
                <Th>What for</Th>
                <Th className="w-56 @max-2xl:hidden">Account</Th>
                <Th className="w-10">
                  <span className="sr-only">Documents</span>
                </Th>
                <Th right className="w-28">
                  Amount
                </Th>
              </>
            }
          >
            {v.history.map((e) => (
              <Row key={e.id} open={() => go(`/journal/${e.id}`)}>
                <Td className="num text-muted">{day(e.entry_date)}</Td>
                <Td className="truncate" title={e.memo}>
                  {e.memo || `Entry #${e.seq}`}
                </Td>
                <Td className="truncate text-muted @max-2xl:hidden" title={e.accounts}>
                  {e.accounts}
                </Td>
                <Td className="!px-1">{e.missing ? <State icon={FileX} tone="warn" label="No document" quiet /> : <Clip count={e.documents} />}</Td>
                <Td right>{money(e.amount_cents)}</Td>
              </Row>
            ))}
          </Table>
        )}
      </Section>
    </div>
  )
}
