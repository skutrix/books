import { useMutation } from '@tanstack/react-query'
import { ImageUp, Trash2 } from 'lucide-react'
import { useRef, useState } from 'react'
import { api, base64Of, type Account, type Company, type InvoiceSetup } from '../api'
import { AccountPicker } from '../combobox'
import { useAccounts, useInvoiceSetup, useSettled } from '../invoicing'
import { SendingSettings } from '../invoicemail'
import { PayLinkSettings } from '../paylinks'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { Button, ErrorNote, Field, Fold, Input, Loading, PageTitle, Section, Tabs, Textarea } from '../ui'
import { useNotify } from '../undo'
import { FileView, useFile } from '../viewer'

const PARTS = [
  { id: 'template', label: 'Template' },
  { id: 'online', label: 'Online payments and email' },
] as const

export function InvoiceSettingsPage({ company, part }: { company: Company; part?: string }) {
  const setup = useInvoiceSetup(company)
  const accounts = useAccounts(company)
  const error = setup.error ?? accounts.error
  const shown = part === 'online' ? 'online' : 'template'
  return (
    <div className="max-w-6xl">
      <PageTitle back={() => goBack('/invoices')} title="Invoice settings" />
      <Tabs label="Invoice settings" value={shown} onChange={(to) => go(to === 'online' ? '/invoices/settings/online' : '/invoices/settings', true)} tabs={[...PARTS]} />
      {shown === 'online' && (
        <div className="max-w-xl space-y-8">
          <PayLinkSettings company={company} />
          <SendingSettings company={company} />
        </div>
      )}
      {/* Kept while the other part is open, so that what was typed is not lost. */}
      <div hidden={shown !== 'template'}>
        <ErrorNote error={error} />
        {setup.data && accounts.data ? <TemplateForm company={company} setup={setup.data} accounts={accounts.data} /> : !error && <Loading />}
      </div>
    </div>
  )
}

const whole = (text: string) => (/^\d+$/.test(text.trim()) ? Number(text) : null)

function TemplateForm({ company, setup, accounts }: { company: Company; setup: InvoiceSetup; accounts: Account[] }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [form, setForm] = useState(setup.settings)
  const [terms, setTerms] = useState(String(form.terms_days))
  const [first, setFirst] = useState(String(form.first_number))
  const file = useRef<HTMLInputElement>(null)
  const base = `/companies/${company.id}`
  const text = (key: 'name' | 'address' | 'contact' | 'tax_id' | 'payment_instructions' | 'footer' | 'prefix' | 'color') => ({ value: form[key], onChange: (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value }) })
  const terms_days = whole(terms)
  const first_number = whole(first)
  const given = terms_days === null || first_number === null ? null : { ...form, terms_days, first_number }
  const sample = useFile(`${base}/invoice-setup/sample`, useSettled(JSON.stringify(given ?? form), 500))
  const upload = useMutation({
    mutationFn: async (chosen: File) => api<{ id: number }>(`${base}/invoice-logos`, { method: 'POST', body: { content_base64: await base64Of(chosen) } }),
    onSuccess: ({ id }) => setForm((now) => ({ ...now, logo_id: id })),
  })
  const save = useMutation({ mutationFn: () => api(`${base}/invoice-setup`, { method: 'POST', body: given }), onSuccess: () => notify('Saved. Invoices you already issued stay as they are.'), onSettled: refresh })
  return (
    <div className="grid items-start gap-x-8 gap-y-6 @4xl:grid-cols-[24rem_minmax(0,1fr)]">
      <div className="space-y-8">
        <form
          className="space-y-6"
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate()
          }}
        >
          <Section title="At the top">
            <div className="space-y-3">
              <div className="flex flex-wrap items-center gap-2">
                <input
                  ref={file}
                  type="file"
                  accept="image/png,image/jpeg"
                  className="hidden"
                  aria-label="Logo"
                  onChange={(e) => {
                    const chosen = e.target.files?.[0]
                    if (chosen) upload.mutate(chosen)
                    e.target.value = ''
                  }}
                />
                <Button icon={ImageUp} busy={upload.isPending} onClick={() => file.current?.click()}>
                  {form.logo_id === null ? 'Add a logo' : 'Replace the logo'}
                </Button>
                {form.logo_id !== null && (
                  <Button variant="ghost" icon={Trash2} onClick={() => setForm({ ...form, logo_id: null })}>
                    Remove
                  </Button>
                )}
                <span className="text-xs text-muted">PNG or JPEG, up to 1 MB</span>
              </div>
              <ErrorNote error={upload.error} />
              <Field label="Company name">
                <Input {...text('name')} />
              </Field>
              <Field label="Address">
                <Textarea className="!h-20" {...text('address')} />
              </Field>
              <Field label="Email, phone or website">
                <Textarea className="!h-14" {...text('contact')} />
              </Field>
              <div className="grid grid-cols-[1fr_5rem] gap-3">
                <Field label="Tax number" hint="Leave it out unless customers need it.">
                  <Input {...text('tax_id')} />
                </Field>
                <Field label="Color">
                  <Input type="color" className="!p-1" {...text('color')} />
                </Field>
              </div>
            </div>
          </Section>
          <Section title="At the bottom">
            <div className="space-y-3">
              <Field label="How to pay" hint="Your bank details, or who a check is made out to.">
                <Textarea className="!h-20" {...text('payment_instructions')} />
              </Field>
              <Field label="Small print">
                <Textarea className="!h-14" {...text('footer')} />
              </Field>
            </div>
          </Section>
          <Section title="Terms and numbers">
            <div className="grid grid-cols-3 gap-3">
              <Field label="Days to pay">
                <Input className="num" inputMode="numeric" value={terms} onChange={(e) => setTerms(e.target.value)} />
              </Field>
              <Field label="Before the number">
                <Input {...text('prefix')} />
              </Field>
              <Field label="First number">
                <Input className="num" inputMode="numeric" value={first} disabled={setup.numbered} onChange={(e) => setFirst(e.target.value)} />
              </Field>
            </div>
            <p className="mt-1 text-xs text-muted">The next invoice is {setup.next_number}. Numbers follow each other without gaps.</p>
          </Section>
          <Fold title="Accounts in the books">
            <div className="space-y-3">
              {setup.accounts.map((a) => (
                <Field key={a.key} label={a.label} hint={a.help}>
                  <AccountPicker
                    accounts={accounts.filter((x) => a.types.includes(x.type) && !x.subtype && (x.is_active || x.id === form[a.key]))}
                    value={form[a.key] ?? a.account_id}
                    none={a.account_id === null ? `Create “${a.new_name}” when it is needed` : undefined}
                    onPick={(id) => setForm({ ...form, [a.key]: id })}
                  />
                </Field>
              ))}
            </div>
          </Fold>
          <ErrorNote error={save.error ?? (given ? null : 'The days to pay and the first number should be whole numbers.')} />
          <Button variant="primary" type="submit" busy={save.isPending} disabled={!given || !form.name.trim()}>
            Save
          </Button>
        </form>
      </div>
      <section aria-label="Sample invoice" className="min-h-[40rem] rounded-md bg-paper p-4">
        <ErrorNote error={sample.error} />
        {sample.loaded ? <FileView loaded={sample.loaded} /> : !sample.error && <Loading />}
      </section>
    </div>
  )
}
