import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type Account, type Company } from './api'
import { AccountPicker } from './combobox'
import { plainAmount, toPositiveCents } from './format'
import { useRefresh } from './refresh'
import { useNotify } from './undo'
import { Button, ErrorNote, Field, Input, Select, SidePanel } from './ui'
import { PayeePicker } from './vendors'

type Treatment = 'reimburse' | 'contribution' | 'loan'
type OwnerPaidSettings = { default_treatment: Treatment; reimburse_account_id: number | null; contribution_account_id: number | null; loan_account_id: number | null }

const TREATMENTS: { id: Treatment; label: string; explain: string; key: Exclude<keyof OwnerPaidSettings, 'default_treatment'>; type: 'liability' | 'equity' }[] = [
  { id: 'reimburse', label: 'Pay the owner back', explain: 'The company owes you until it pays you from its bank account.', key: 'reimburse_account_id', type: 'liability' },
  { id: 'contribution', label: 'Owner’s contribution', explain: 'Adds to your equity and is not paid back.', key: 'contribution_account_id', type: 'equity' },
  { id: 'loan', label: 'Loan from the owner', explain: 'Stays a debt of the company until it is repaid.', key: 'loan_account_id', type: 'liability' },
]

function useSettings(company: Company) {
  return useQuery({ queryKey: ['owner-paid', company.id], queryFn: () => api<OwnerPaidSettings>(`/companies/${company.id}/owner-paid/settings`) })
}
function useAccounts(company: Company) {
  return useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
}

/** Books an expense the owner paid with their own money. `initial` comes from a document when there is one. */
export function OwnerPaidPanel({ company, initial, documentId, close }: {
  company: Company
  initial?: { date?: string | null; payee?: string; amount_cents?: number | null; memo?: string }
  documentId?: number
  close: () => void
}) {
  const refresh = useRefresh()
  const notify = useNotify()
  const settings = useSettings(company)
  const accounts = useAccounts(company)
  const [form, setForm] = useState({
    date: initial?.date ?? '',
    payee: initial?.payee ?? '',
    amount: initial?.amount_cents ? plainAmount(initial.amount_cents) : '',
    memo: initial?.memo ?? '',
    account: null as number | null,
    treatment: '' as Treatment | '',
  })
  const set = (key: keyof typeof form) => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const cents = toPositiveCents(form.amount)
  const treatment = form.treatment || settings.data?.default_treatment
  const chosen = TREATMENTS.find((t) => t.id === treatment)
  const credits = chosen && settings.data ? (accounts.data ?? []).find((a) => a.id === settings.data[chosen.key]) : undefined
  const record = useMutation({
    mutationFn: () =>
      api(`/companies/${company.id}/owner-paid`, {
        method: 'POST',
        body: { entry_date: form.date, payee: form.payee, expense_account_id: form.account, amount_cents: cents, memo: form.memo, treatment, document_id: documentId },
      }),
    onSuccess: () => {
      notify(`Posted the expense paid to ${form.payee}.`)
      refresh()
      close()
    },
  })
  return (
    <SidePanel title="Expense you paid personally" close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          record.mutate()
        }}
      >
        <p className="text-muted">For a business cost paid with your own card or cash, which the company’s bank never shows.</p>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Paid on">
            <Input type="date" value={form.date} onChange={set('date')} required />
          </Field>
          <Field label="Amount">
            <Input value={form.amount} onChange={set('amount')} inputMode="decimal" placeholder="0.00" required />
          </Field>
        </div>
        <Field label="Paid to">
          <PayeePicker company={company} value={form.payee} onPick={(payee, usual) => setForm({ ...form, payee, account: form.account ?? (accounts.data?.some((a) => a.id === usual && a.is_active && a.type === 'expense') ? usual : null) })} />
        </Field>
        <Field label="Expense account">
          <AccountPicker accounts={(accounts.data ?? []).filter((a) => a.is_active && a.type === 'expense')} value={form.account} onPick={(account) => setForm({ ...form, account })} />
        </Field>
        <Field label="What it was for">
          <Input value={form.memo} onChange={set('memo')} />
        </Field>
        <Field
          label="What the company does about it"
          hint={
            chosen && (
              <>
                {chosen.explain} Credits {credits ? `${credits.code} ${credits.name}` : `a new ${chosen.type} account`}.
              </>
            )
          }
        >
          <Select value={treatment ?? ''} onChange={set('treatment')} required>
            {TREATMENTS.map((t) => (
              <option key={t.id} value={t.id}>
                {t.label}
              </option>
            ))}
          </Select>
        </Field>
        <ErrorNote error={record.error ?? settings.error ?? accounts.error} />
        <Button variant="primary" type="submit" busy={record.isPending} disabled={!cents || !form.account || !treatment || !form.payee.trim() || !form.date}>
          Post expense
        </Button>
      </form>
    </SidePanel>
  )
}

/** Settings: the usual treatment and the account each treatment credits. */
export function OwnerPaidSettings({ company }: { company: Company }) {
  const refresh = useRefresh()
  const settings = useSettings(company)
  const accounts = useAccounts(company)
  const save = useMutation({
    mutationFn: (next: OwnerPaidSettings) => api<OwnerPaidSettings>(`/companies/${company.id}/owner-paid/settings`, { method: 'POST', body: next }),
    onSettled: refresh,
  })
  const s = settings.data
  return (
    <div>
      <ErrorNote error={settings.error ?? save.error} />
      {s && (
        <fieldset className="border-t border-line" disabled={save.isPending}>
          <legend className="sr-only">What usually happens</legend>
          {TREATMENTS.map((t) => (
            <div key={t.id} className="grid items-center gap-x-6 gap-y-2 border-b border-line py-3 @2xl:grid-cols-[minmax(0,1fr)_18rem]">
              <label className="flex items-start gap-2.5">
                <input type="radio" name="default-treatment" className="mt-1" checked={s.default_treatment === t.id} onChange={() => save.mutate({ ...s, default_treatment: t.id })} />
                <span>
                  <span className="font-medium">{t.label}</span>
                  <span className="block text-muted">{t.explain}</span>
                </span>
              </label>
              <AccountPicker
                label={`Account for: ${t.label}`}
                accounts={(accounts.data ?? []).filter((a) => a.type === t.type && (a.is_active || a.id === s[t.key]))}
                value={s[t.key]}
                none="Make an account when needed"
                onPick={(id) => save.mutate({ ...s, [t.key]: id })}
              />
            </div>
          ))}
        </fieldset>
      )}
    </div>
  )
}
