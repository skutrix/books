import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { FileDown, Lock, LockOpen, PlugZap, Plus } from 'lucide-react'
import { useState } from 'react'
import { api, type BankAccount, type Company } from '../api'
import { BooksFolder } from '../booksfolder'
import { ConnectionSettings, ConnectPanel, useSources } from '../connection'
import { day, when } from '../format'
import { Mailboxes } from '../mailbox'
import { OwnerPaidPanel, OwnerPaidSettings } from '../ownerpaid'
import { go } from '../router'
import { Button, ErrorNote, Field, Input, Notice, PageTitle, Section, Select, Tabs } from '../ui'
import { Version } from '../updates'
import { useVendors } from '../vendors'
import { ENTITY_TYPES } from './Setup'

const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December']

const formOf = (c: Company) => ({
  name: c.name,
  legal_name: c.legal_name,
  entity_type: c.entity_type,
  tax_basis: c.tax_basis,
  tax_id: c.tax_id,
  state: c.state,
  address: c.address,
  fiscal_year_end_month: c.fiscal_year_end_month,
})

function CompanyDetails({ company }: { company: Company }) {
  const queryClient = useQueryClient()
  const saved = formOf(company)
  const [form, setForm] = useState(saved)
  const set = (patch: Partial<typeof saved>) => setForm((f) => ({ ...f, ...patch }))
  const changed = JSON.stringify(form) !== JSON.stringify(saved)
  const save = useMutation({
    mutationFn: () => api<Company>(`/companies/${company.id}/settings`, { method: 'POST', body: form }),
    onSuccess: (c) => {
      setForm(formOf(c))
      queryClient.invalidateQueries({ queryKey: ['companies'] })
    },
  })
  return (
    <form
      className="max-w-2xl space-y-4"
      onSubmit={(e) => {
        e.preventDefault()
        save.mutate()
      }}
    >
      <div className="grid gap-x-4 gap-y-4 @xl:grid-cols-2">
        <Field label="Name">
          <Input value={form.name} onChange={(e) => set({ name: e.target.value })} />
        </Field>
        <Field label="Legal name">
          <Input value={form.legal_name} onChange={(e) => set({ legal_name: e.target.value })} placeholder={form.name} />
        </Field>
        <Field label="Entity type">
          <Select value={form.entity_type} onChange={(e) => set({ entity_type: e.target.value })}>
            {ENTITY_TYPES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Accounting method">
          <Select value={form.tax_basis} onChange={(e) => set({ tax_basis: e.target.value })}>
            <option value="cash">Cash</option>
            <option value="accrual">Accrual</option>
          </Select>
        </Field>
        <Field label="Fiscal year ends in">
          <Select value={form.fiscal_year_end_month} onChange={(e) => set({ fiscal_year_end_month: Number(e.target.value) })}>
            {MONTHS.map((month, i) => (
              <option key={month} value={i + 1}>
                {month}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="State of formation">
          <Input value={form.state} onChange={(e) => set({ state: e.target.value })} />
        </Field>
        <Field label="Business address" className="@xl:col-span-2">
          <Input value={form.address} onChange={(e) => set({ address: e.target.value })} />
        </Field>
        <Field label="Employer identification number (EIN)" hint="Kept on this computer. Assistants never see it.">
          <Input value={form.tax_id} onChange={(e) => set({ tax_id: e.target.value })} placeholder="12-3456789" />
        </Field>
      </div>
      {(form.entity_type !== saved.entity_type || form.tax_basis !== saved.tax_basis) && <Notice>This does not rewrite entries already posted or change the chart of accounts.</Notice>}
      <ErrorNote error={save.error} />
      <div className="flex items-center gap-2">
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!changed || !form.name.trim()}>
          Save
        </Button>
        {changed && (
          <Button variant="ghost" onClick={() => setForm(saved)}>
            Discard
          </Button>
        )}
        {save.isSuccess && !changed && <span className="text-muted">Saved</span>}
      </div>
    </form>
  )
}

function PeriodLock({ company }: { company: Company }) {
  const queryClient = useQueryClient()
  const [through, setThrough] = useState('')
  const [confirming, setConfirming] = useState(false)
  const lock = useMutation({
    mutationFn: () => api<Company>(`/companies/${company.id}/lock`, { method: 'POST', body: { through } }),
    onSuccess: () => {
      setThrough('')
      setConfirming(false)
      queryClient.invalidateQueries({ queryKey: ['companies'] })
    },
  })
  const Icon = company.locked_through ? Lock : LockOpen
  return (
    <div className="max-w-xl space-y-4">
      <div className="flex gap-3">
        <Icon size={18} strokeWidth={1.75} className="mt-0.5 shrink-0 text-muted" aria-hidden />
        <div>
          <p className="font-medium">{company.locked_through ? `Locked through ${day(company.locked_through)}` : 'No period is locked'}</p>
          <p className="text-muted">Nothing can be posted on or before the lock date, by anyone. Lock a year once its tax return is filed.</p>
        </div>
      </div>
      <div className="flex flex-wrap items-end gap-2">
        <Field label="Lock through" className="w-40">
          <Input
            type="date"
            value={through}
            min={company.locked_through ?? undefined}
            onChange={(e) => {
              setThrough(e.target.value)
              setConfirming(false)
            }}
          />
        </Field>
        {confirming ? (
          <>
            <Button variant="danger" icon={Lock} busy={lock.isPending} onClick={() => lock.mutate()}>
              Lock through {day(through)} for good
            </Button>
            <Button variant="ghost" onClick={() => setConfirming(false)}>
              Cancel
            </Button>
          </>
        ) : (
          <Button disabled={!through} onClick={() => setConfirming(true)}>
            Lock…
          </Button>
        )}
      </div>
      {confirming && <Notice>This cannot be undone. The lock date can only move forward.</Notice>}
      <ErrorNote error={lock.error} />
    </div>
  )
}

function Connections({ company }: { company: Company }) {
  const [connecting, setConnecting] = useState<number | null>(null)
  const sources = useSources()
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`/companies/${company.id}/bank-accounts`) })
  const vendors = useVendors(company)
  const list = (banks.data ?? []).map((bank) => ({ bank, source: sources.data?.find((s) => s.feed === bank.feed) }))
  const chosen = list.find(({ bank }) => bank.id === connecting)
  const connected = (vendors.data?.vendors ?? []).filter((v) => v.connection)
  return (
    <div className="space-y-8">
      <ErrorNote error={banks.error ?? sources.error ?? vendors.error} />
      {chosen?.source?.api && <ConnectPanel key={chosen.bank.id} company={company} bank={chosen.bank} service={chosen.source.api} replacing={chosen.bank.connected} close={() => setConnecting(null)} />}
      <Section title="Banks and platforms">
        <div className="border-t border-line">
          {list.length === 0 && banks.data && <p className="py-3 text-muted">None yet. Add a bank under Transactions, or a platform under Platforms.</p>}
          {list.map(({ bank, source }) => (
            <div key={bank.id} className="border-b border-line py-3">
              {source?.api && bank.connected ? (
                <ConnectionSettings company={company} bank={bank} source={source} replace={() => setConnecting(bank.id)} />
              ) : (
                <div className="flex items-center gap-4">
                  <div className="min-w-0 flex-1">
                    <div className="font-medium">{bank.name}</div>
                    <div className="text-muted">Brought in from files you download</div>
                  </div>
                  {source?.api ? (
                    <Button icon={PlugZap} onClick={() => setConnecting(bank.id)}>
                      Connect
                    </Button>
                  ) : (
                    <Button icon={FileDown} onClick={() => go(`/bank/${bank.id}`)}>
                      Import
                    </Button>
                  )}
                </div>
              )}
            </div>
          ))}
        </div>
      </Section>
      {connected.length > 0 && (
        <Section title="Vendors">
          <div className="border-t border-line">
            {connected.map((v) => (
              <div key={v.id} className="flex items-center gap-4 border-b border-line py-3">
                <div className="min-w-0 flex-1">
                  <div className="font-medium">{v.name}</div>
                  <div className={v.connection!.last_error ? 'text-bad' : 'text-muted'}>{v.connection!.last_error ? 'The last check failed' : v.connection!.last_success_at ? `Checked ${when(v.connection!.last_success_at)}` : 'Not checked yet'}</div>
                </div>
                <Button onClick={() => go(`/vendors/${v.id}`)}>Open</Button>
              </div>
            ))}
          </div>
        </Section>
      )}
      <Mailboxes company={company} />
    </div>
  )
}

function OwnerPaid({ company }: { company: Company }) {
  const [adding, setAdding] = useState(false)
  return (
    <div>
      {adding && <OwnerPaidPanel company={company} close={() => setAdding(false)} />}
      <Section
        title="When you pay a business cost yourself"
        action={
          <Button icon={Plus} onClick={() => setAdding(true)}>
            Record one
          </Button>
        }
      >
        <OwnerPaidSettings company={company} />
      </Section>
    </div>
  )
}

const VIEWS = [
  { id: 'company', label: 'Company' },
  { id: 'connections', label: 'Connections' },
  { id: 'owner', label: 'Owner expenses' },
  { id: 'periods', label: 'Closed periods' },
  { id: 'folder', label: 'Books folder' },
  { id: 'version', label: 'Version' },
]

export function Settings({ company, view }: { company: Company; view?: string }) {
  const shown = VIEWS.some((v) => v.id === view) ? view! : 'company'
  return (
    <div className="max-w-3xl">
      <PageTitle title="Settings" />
      <Tabs label="Settings" value={shown} onChange={(id) => go(`/settings/${id}`, true)} tabs={VIEWS} />
      <div className="pt-1">
        {shown === 'company' && <CompanyDetails company={company} />}
        {shown === 'connections' && <Connections company={company} />}
        {shown === 'owner' && <OwnerPaid company={company} />}
        {shown === 'periods' && <PeriodLock company={company} />}
        {shown === 'folder' && <BooksFolder />}
        {shown === 'version' && <Version />}
      </div>
    </div>
  )
}
