import { useMutation, useQuery } from '@tanstack/react-query'
import { Ban, CircleCheck, Clock, Ellipsis, FilePenLine, Pencil, Undo2 } from 'lucide-react'
import { useEffect, useState } from 'react'
import { api, fetchFile, money, type Account, type BankTransaction, type Company, type Customer, type Invoice, type InvoiceHint, type InvoicePayment, type InvoiceSetup, type Product, type TaxRate } from './api'
import { useBooksFolder } from './booksfolder'
import { AccountPicker, Combobox } from './combobox'
import { day, plainAmount, today, toPositiveCents } from './format'
import { ROW } from './longlist'
import { useRefresh } from './refresh'
import { go } from './router'
import { askWhere, saveTo } from './saving'
import { Amount, Button, ErrorNote, Field, Input, Loading, Menu, Notice, Row, Segmented, SidePanel, State, Switch, Table, Td, Textarea, Th, Two } from './ui'
import { useNotify } from './undo'

const list = <T,>(company: Company, name: string) => ({ queryKey: [name, company.id], queryFn: () => api<T>(`/companies/${company.id}/${name}`) })
export const useInvoices = (company: Company) => useQuery(list<Invoice[]>(company, 'invoices'))
export const useCustomers = (company: Company) => useQuery(list<Customer[]>(company, 'customers'))
export const useProducts = (company: Company) => useQuery(list<Product[]>(company, 'products'))
export const useTaxRates = (company: Company) => useQuery(list<TaxRate[]>(company, 'tax-rates'))
export const useInvoiceSetup = (company: Company) => useQuery(list<InvoiceSetup>(company, 'invoice-setup'))
export const useAccounts = (company: Company) => useQuery(list<Account[]>(company, 'accounts'))

/** A value once it has stopped changing, for work that need not follow every key. */
export function useSettled<T>(value: T, after: number): T {
  const [settled, setSettled] = useState(value)
  useEffect(() => {
    const timer = window.setTimeout(() => setSettled(value), after)
    return () => window.clearTimeout(timer)
  }, [value, after])
  return settled
}

/** Saves the PDF of an invoice or a credit note where the owner chooses. `path` is the record's own address. */
export function useSavePdf(company: Company) {
  const notify = useNotify()
  const folder = useBooksFolder()
  return useMutation({
    mutationFn: async (record: string) => {
      const pdf = `/companies/${company.id}/${record}/pdf`
      if (folder.data?.desktop) {
        const { path } = await api<{ path: string | null }>(`${pdf}/save`, { method: 'POST' })
        if (path) notify(`Saved to ${path}`, undefined, { label: 'Show in folder', run: () => api('/folder/reveal', { method: 'POST', body: { what: 'export' } }) })
        return
      }
      const { blob, filename } = await fetchFile(pdf)
      const target = await askWhere(filename)
      if (target === null) return
      notify((await saveTo(target, blob, filename)) ? `Saved ${filename}` : `Saved ${filename} to your downloads`)
    },
  })
}

export function InvoiceStanding({ invoice: i }: { invoice: Invoice }) {
  switch (i.state) {
    case 'draft':
      return <State icon={FilePenLine} label="Draft" />
    case 'void':
      return <State icon={Ban} label="Void" />
    case 'paid':
      return <State icon={CircleCheck} tone="good" label="Paid" />
    case 'credited':
      return <State icon={Undo2} label="Credited" />
  }
  const part = i.state === 'part_paid' ? 'Partly paid, ' : ''
  if (i.days_late > 0) return <State icon={Clock} tone="bad" label={`${part}${i.days_late} ${i.days_late === 1 ? 'day' : 'days'} late`} />
  return <State icon={Clock} label={part ? `${part}due ${day(i.due_date)}` : `Due ${day(i.due_date)}`} />
}

/** The head of a list of invoices. `ofOne` leaves the customer out, on their own page. */
export const invoiceHead = (ofOne?: boolean) => (
  <>
    <Th className="w-28">Number</Th>
    <Th>{ofOne ? 'Reference' : 'Customer'}</Th>
    <Th className="w-26 @max-2xl:hidden">Date</Th>
    <Th className="w-48 @max-xl:w-36">Status</Th>
    <Th right className="w-28 @max-xl:hidden">
      Total
    </Th>
    <Th right className="w-28">
      Owed
    </Th>
  </>
)

/** One invoice in a list. `index` is its place in one that is only partly drawn. */
export const invoiceRow = (i: Invoice, ofOne?: boolean, index?: number) => (
  <Row key={i.id} index={index} height={index === undefined ? undefined : ROW} open={() => go(`/invoices/${i.id}`)}>
    <Td className="num">{i.number ?? <span className="text-muted">Draft</span>}</Td>
    <Td>{ofOne ? <span className="block truncate text-muted">{i.reference}</span> : <Two main={i.customer} sub={i.reference} />}</Td>
    <Td className="num text-muted @max-2xl:hidden">{day(i.issue_date)}</Td>
    <Td>
      <InvoiceStanding invoice={i} />
    </Td>
    <Td right className="@max-xl:hidden">
      {money(i.total_cents)}
    </Td>
    <Td right>{i.owed_cents !== 0 && <Amount cents={i.owed_cents} />}</Td>
  </Row>
)

/** How many of a customer's invoices are drawn before the rest is asked for. */
const FIRST = 200

/** The invoices of one customer. */
export function CustomerInvoices({ invoices }: { invoices: Invoice[] }) {
  const [all, setAll] = useState(false)
  const shown = all ? invoices : invoices.slice(0, FIRST)
  return (
    <>
      <Table head={invoiceHead(true)}>{shown.map((i) => invoiceRow(i, true))}</Table>
      {shown.length < invoices.length && (
        <Button variant="ghost" className="mt-2" onClick={() => setAll(true)}>
          Show all {invoices.length.toLocaleString('en-US')}
        </Button>
      )}
    </>
  )
}

/** A new customer, or changes to one. */
export function CustomerForm({ company, customer: c, close, done }: { company: Company; customer?: Customer; close: () => void; done?: (saved: Customer) => void }) {
  const refresh = useRefresh()
  const setup = useInvoiceSetup(company)
  const [form, setForm] = useState({ name: c?.name ?? '', address: c?.address ?? '', email: c?.email ?? '', phone: c?.phone ?? '', names: (c?.names ?? []).join('\n'), tax_id: c?.tax_id ?? '', terms: c?.terms_days?.toString() ?? '', tax_exempt: c?.tax_exempt ?? false, note: c?.note ?? '', is_active: c?.is_active ?? true })
  const set = (key: 'name' | 'address' | 'email' | 'phone' | 'names' | 'tax_id' | 'terms' | 'note') => (e: { target: { value: string } }) => setForm({ ...form, [key]: e.target.value })
  const terms = form.terms.trim() === '' ? null : /^\d+$/.test(form.terms.trim()) ? Number(form.terms) : undefined
  const save = useMutation({
    mutationFn: () => {
      const { terms: _, names, ...rest } = form
      return api<Customer>(`/companies/${company.id}/customers${c ? `/${c.id}` : ''}`, { method: 'POST', body: { ...rest, terms_days: terms, names: names.split('\n').map((n) => n.trim()).filter(Boolean) } })
    },
    onSuccess: async (saved) => {
      await refresh()
      close()
      done?.(saved)
    },
  })
  return (
    <SidePanel title={c ? `Edit ${c.name}` : 'New customer'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Name">
          <Input value={form.name} onChange={set('name')} placeholder="Globex LLC" autoFocus={!c} />
        </Field>
        <Field label="Billing address">
          <Textarea className="!h-20" value={form.address} onChange={set('address')} />
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Email">
            <Input type="email" value={form.email} onChange={set('email')} />
          </Field>
          <Field label="Phone">
            <Input value={form.phone} onChange={set('phone')} />
          </Field>
        </div>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Days to pay" hint={`Empty means the usual ${setup.data?.settings.terms_days ?? ''} days.`}>
            <Input className="num" inputMode="numeric" value={form.terms} onChange={set('terms')} />
          </Field>
          <Field label="Tax number" hint="Printed on the invoice.">
            <Input value={form.tax_id} onChange={set('tax_id')} />
          </Field>
        </div>
        <Field label="Also shown as" hint="Other names on bank lines, one to a line. Deposits are recognized by them.">
          <Textarea className="!h-16" value={form.names} onChange={set('names')} />
        </Field>
        <Field label="Note" hint="For you only.">
          <Textarea className="!h-14" value={form.note} onChange={set('note')} />
        </Field>
        <div className="flex items-center justify-between gap-3">
          <span>Pays no sales tax</span>
          <Switch label="Pays no sales tax" checked={form.tax_exempt} onChange={(tax_exempt) => setForm({ ...form, tax_exempt })} />
        </div>
        {c && (
          <div className="flex items-center justify-between gap-3">
            <span>Offered for new invoices</span>
            <Switch label="Offered for new invoices" checked={form.is_active} onChange={(is_active) => setForm({ ...form, is_active })} />
          </div>
        )}
        <ErrorNote error={save.error ?? (terms === undefined ? 'The days to pay should be a whole number.' : null)} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!form.name.trim() || terms === undefined}>
          {c ? 'Save' : 'Add customer'}
        </Button>
      </form>
    </SidePanel>
  )
}

export function CustomerPicker({ customers, value, onPick, onNew, autoFocus }: { customers: Customer[]; value: number | null; onPick: (id: number) => void; onNew?: () => void; autoFocus?: boolean }) {
  return (
    <Combobox
      label="Customer"
      options={[...(onNew ? [{ value: 'new', label: 'Add a new customer' }] : []), ...customers.filter((c) => c.is_active || c.id === value).map((c) => ({ value: String(c.id), label: c.name, search: c.names.join(' ') }))]}
      value={value === null ? '' : String(value)}
      onPick={(v) => (v === 'new' ? onNew?.() : onPick(Number(v)))}
      placeholder="Choose a customer"
      searchPlaceholder="Name"
      empty="No customer matches."
      autoFocus={autoFocus}
    />
  )
}

/** An invoice that money can go to, and how much of it at most. */
type Room = { id: number; number: string | null; due_date: string; room: number; why?: InvoiceHint }
type Amounts = Record<number, string>

/** What was typed as the API takes it, or null while an amount cannot be read. */
function paidOf(amounts: Amounts): { invoice_id: number; amount_cents: number }[] | null {
  const paid = Object.entries(amounts).map(([id, text]) => ({ invoice_id: Number(id), amount_cents: toPositiveCents(text) ?? 0 }))
  return paid.every((p) => p.amount_cents > 0) ? paid : null
}

const sumOf = (amounts: Amounts) => Object.values(amounts).reduce((sum, text) => sum + (toPositiveCents(text) ?? 0), 0)

const WHY: Record<InvoiceHint, string | null> = { number: 'its number is in the bank’s words', name: 'the customer is in the bank’s words', amount: 'the amount is the same', other: null }

/** Divides money over invoices: a chosen one gets what is left, up to what it still needs, and the amount can be changed. */
function InvoiceAmounts({ invoices, amounts, setAmounts, available }: { invoices: Room[]; amounts: Amounts; setAmounts: (amounts: Amounts) => void; available: number }) {
  if (invoices.length === 0) return <p className="text-muted">No open invoices.</p>
  return (
    <ul className="border-t border-line" aria-label="Invoices it pays">
      {invoices.map((i) => {
        const on = i.id in amounts
        const toggle = () => {
          const { [i.id]: _, ...others } = amounts
          setAmounts(on ? others : { ...amounts, [i.id]: plainAmount(Math.max(0, Math.min(i.room, available - sumOf(amounts)))) })
        }
        return (
          <li key={i.id} className="flex min-h-12 items-center gap-3 border-b border-line py-1.5">
            <label className="flex min-w-0 flex-1 items-center gap-2.5">
              <input type="checkbox" checked={on} onChange={toggle} className="accent-accent" />
              <Two main={i.number ?? 'Draft'} sub={[`${money(i.room)} owed, due ${day(i.due_date)}`, i.why && WHY[i.why]].filter(Boolean).join('; ')} />
            </label>
            {on && <Input className="num !w-24 text-right" inputMode="decimal" aria-label={`Amount for ${i.number}`} value={amounts[i.id]} onChange={(e) => setAmounts({ ...amounts, [i.id]: e.target.value })} />}
          </li>
        )
      })}
    </ul>
  )
}

/** Says where the rest goes, or that too much was given out. */
function Leftover({ total, amounts }: { total: number; amounts: Amounts }) {
  const left = total - sumOf(amounts)
  if (left === 0) return null
  return left < 0 ? <Notice tone="bad">This gives out {money(-left)} more than was paid.</Notice> : <p className="text-muted">{money(left)} is left over and becomes the customer’s credit.</p>
}

type ForDeposit = Invoice & { why: InvoiceHint }

const roomOf = (i: Invoice | ForDeposit): Room => ({ id: i.id, number: i.number, due_date: i.due_date, room: i.owed_cents, why: 'why' in i ? i.why : undefined })

/** Records what a customer paid: from a bank line, or entered by hand. */
function PaymentForm({ company, txn, invoices, customers, accounts, start, done }: {
  company: Company
  txn?: BankTransaction
  invoices: (Invoice | ForDeposit)[]
  customers: Customer[]
  accounts: Account[]
  start: { customer: number | null; invoice: Invoice | null }
  done: () => void
}) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [customer, setCustomer] = useState(start.customer)
  const [amount, setAmount] = useState(txn ? plainAmount(txn.amount_cents) : start.invoice ? plainAmount(start.invoice.owed_cents) : '')
  const total = toPositiveCents(amount) ?? 0
  const [amounts, setAmounts] = useState<Amounts>(start.invoice ? { [start.invoice.id]: plainAmount(Math.min(start.invoice.owed_cents, total)) } : {})
  const [date, setDate] = useState(today())
  const [account, setAccount] = useState<number | null>(null)
  const [note, setNote] = useState('')
  const open = invoices.filter((i) => i.customer_id === customer).map(roomOf)
  const paid = paidOf(amounts)
  const save = useMutation({
    mutationFn: () =>
      api(`/companies/${company.id}/invoice-payments`, {
        method: 'POST',
        body: { customer_id: customer, invoices: paid, note, ...(txn ? { bank_transaction_id: txn.id } : { date, amount_cents: total, account_id: account }) },
      }),
    onSuccess: () => {
      notify(`Recorded ${money(total)} from ${customers.find((c) => c.id === customer)?.name}.`)
      done()
    },
    onSettled: refresh,
  })
  const changeAmount = (text: string) => {
    setAmount(text)
    // With one invoice, its part follows the amount.
    const [only, ...more] = Object.keys(amounts)
    const room = open.find((i) => i.id === Number(only))?.room
    if (room !== undefined && more.length === 0) setAmounts({ [only]: plainAmount(Math.min(room, toPositiveCents(text) ?? 0)) })
  }
  const ready = customer !== null && total > 0 && paid !== null && sumOf(amounts) <= total && (txn !== undefined || (account !== null && date !== ''))
  return (
    <form
      className="space-y-3"
      onSubmit={(e) => {
        e.preventDefault()
        save.mutate()
      }}
    >
      <Field label="Customer">
        <CustomerPicker
          customers={customers}
          value={customer}
          onPick={(id) => {
            setCustomer(id)
            setAmounts({})
          }}
        />
      </Field>
      {!txn && (
        <>
          <div className="grid grid-cols-2 gap-3">
            <Field label="Date">
              <Input type="date" value={date} max={today()} onChange={(e) => setDate(e.target.value)} />
            </Field>
            <Field label="Amount">
              <Input className="num" inputMode="decimal" value={amount} onChange={(e) => changeAmount(e.target.value)} />
            </Field>
          </div>
          <Field label="Where the money went" hint="A deposit that the bank shows later is linked to this and not booked twice.">
            <AccountPicker accounts={accounts.filter((a) => a.is_active && a.type === 'asset')} value={account} onPick={setAccount} />
          </Field>
        </>
      )}
      {customer !== null && <InvoiceAmounts invoices={open} amounts={amounts} setAmounts={setAmounts} available={total} />}
      {customer !== null && total > 0 && <Leftover total={total} amounts={amounts} />}
      <Field label="Note">
        <Input value={note} onChange={(e) => setNote(e.target.value)} placeholder="Check 1001" />
      </Field>
      <ErrorNote error={save.error} />
      <Button variant="primary" type="submit" busy={save.isPending} disabled={!ready}>
        {Object.keys(amounts).length > 0 ? 'Record payment' : 'Record as credit'}
      </Button>
    </form>
  )
}

/** A payment entered by hand, from an invoice or a customer's page. */
export function PaymentPanel({ company, customer, invoice, close }: { company: Company; customer: number | null; invoice?: Invoice; close: () => void }) {
  const invoices = useInvoices(company)
  const customers = useCustomers(company)
  const accounts = useAccounts(company)
  return (
    <SidePanel title="Record a payment" subtitle="Money you received, such as a check or cash" close={close}>
      <ErrorNote error={invoices.error ?? customers.error ?? accounts.error} />
      {invoices.data && customers.data && accounts.data ? (
        <PaymentForm company={company} invoices={invoices.data.filter((i) => i.owed_cents > 0)} customers={customers.data} accounts={accounts.data} start={{ customer, invoice: invoice ?? null }} done={close} />
      ) : (
        <Loading rows={4} />
      )}
    </SidePanel>
  )
}

/** What a deposit at the bank pays, on the bank line's own panel. */
export function PaysInvoice({ company, txn, done }: { company: Company; txn: BankTransaction; done: () => void }) {
  const invoices = useQuery({ queryKey: ['invoices', company.id, 'deposit', txn.id], queryFn: () => api<ForDeposit[]>(`/companies/${company.id}/bank-transactions/${txn.id}/invoices`) })
  const customers = useCustomers(company)
  const error = invoices.error ?? customers.error
  if (error) return <ErrorNote error={error} />
  if (!invoices.data || !customers.data) return <Loading rows={3} />
  const likely = invoices.data.find((i) => i.why !== 'other')
  // The customer is only filled in. An invoice is chosen beforehand when the bank's words hold its number.
  return <PaymentForm company={company} txn={txn} invoices={invoices.data} customers={customers.data} accounts={[]} start={{ customer: likely?.customer_id ?? null, invoice: likely?.why === 'number' ? likely : null }} done={done} />
}

/** Pays invoices with what the customer paid too much before. */
export function CreditPanel({ company, customer, close }: { company: Company; customer: Customer; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const invoices = useInvoices(company)
  const [amounts, setAmounts] = useState<Amounts>({})
  const [date, setDate] = useState(today())
  const paid = paidOf(amounts)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/customers/${customer.id}/use-credit`, { method: 'POST', body: { date, invoices: paid } }),
    onSuccess: () => {
      notify(`Used ${money(sumOf(amounts))} of ${customer.name}’s credit.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Use the credit" subtitle={`${customer.name} has ${money(customer.credit_cents)}`} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Date">
          <Input type="date" value={date} max={today()} onChange={(e) => setDate(e.target.value)} />
        </Field>
        {invoices.data ? (
          <InvoiceAmounts invoices={invoices.data.filter((i) => i.customer_id === customer.id && i.owed_cents > 0).map(roomOf)} amounts={amounts} setAmounts={setAmounts} available={customer.credit_cents} />
        ) : (
          !invoices.error && <Loading rows={3} />
        )}
        {sumOf(amounts) > customer.credit_cents && <Notice tone="bad">This is more than the credit.</Notice>}
        <ErrorNote error={invoices.error ?? save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!paid?.length || !date || sumOf(amounts) > customer.credit_cents}>
          Use credit
        </Button>
      </form>
    </SidePanel>
  )
}

/** Records that a customer's credit went back to them. */
export function RefundPanel({ company, customer, close }: { company: Company; customer: Customer; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const accounts = useAccounts(company)
  const [form, setForm] = useState({ date: today(), amount: plainAmount(customer.credit_cents), account: null as number | null, note: '' })
  const cents = toPositiveCents(form.amount)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/customers/${customer.id}/refund`, { method: 'POST', body: { date: form.date, amount_cents: cents, account_id: form.account, note: form.note } }),
    onSuccess: () => {
      notify(`Recorded ${money(cents!)} paid back to ${customer.name}.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Pay the credit back" subtitle={`${customer.name} has ${money(customer.credit_cents)}`} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <p className="text-muted">This only records it. Send the money at your bank.</p>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Date">
            <Input type="date" value={form.date} max={today()} onChange={(e) => setForm({ ...form, date: e.target.value })} />
          </Field>
          <Field label="Amount">
            <Input className="num" inputMode="decimal" value={form.amount} onChange={(e) => setForm({ ...form, amount: e.target.value })} />
          </Field>
        </div>
        <Field label="Paid from">
          <AccountPicker accounts={(accounts.data ?? []).filter((a) => a.is_active && a.type === 'asset')} value={form.account} onPick={(account) => setForm({ ...form, account })} />
        </Field>
        <Field label="Note">
          <Input value={form.note} onChange={(e) => setForm({ ...form, note: e.target.value })} />
        </Field>
        <ErrorNote error={accounts.error ?? save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!cents || !form.date || form.account === null}>
          Record it
        </Button>
      </form>
    </SidePanel>
  )
}

/** Puts a payment right that was recorded for the wrong thing. */
function ChangePayment({ company, payment: p, close }: { company: Company; payment: InvoicePayment; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const invoices = useInvoices(company)
  const customers = useCustomers(company)
  const accounts = useAccounts(company)
  const received = p.kind === 'received'
  const [how, setHow] = useState<'invoices' | 'account' | 'off'>(received ? 'invoices' : 'off')
  const [customer, setCustomer] = useState(p.customer_id)
  const [amounts, setAmounts] = useState<Amounts>(() => Object.fromEntries(p.invoices.map((i) => [i.invoice_id, plainAmount(i.amount_cents)])))
  const [account, setAccount] = useState<number | null>(null)
  const [reason, setReason] = useState('')
  const paid = paidOf(amounts)
  const had = (id: number) => p.invoices.find((i) => i.invoice_id === id)?.amount_cents ?? 0
  const rooms = (invoices.data ?? [])
    .filter((i) => i.customer_id === customer && i.state !== 'draft' && i.state !== 'void')
    .map((i) => ({ ...roomOf(i), room: i.owed_cents + had(i.id) }))
    .filter((i) => i.room > 0)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/invoice-payments/${p.id}`, { method: 'POST', body: { reason, ...(how === 'invoices' && { invoices: paid }), ...(how === 'account' && { account_id: account }) } }),
    onSuccess: () => {
      notify(how === 'off' ? `Took off ${money(p.amount_cents)}.` : `Corrected the payment of ${money(p.amount_cents)}.`)
      close()
    },
    onSettled: refresh,
  })
  // Without an invoice the money stays the same customer's credit.
  const ready = reason.trim() !== '' && (how === 'off' || (how === 'account' ? account !== null : paid !== null && sumOf(amounts) <= p.amount_cents && (paid.length > 0 || customer === p.customer_id)))
  return (
    <SidePanel title="Correct a payment" subtitle={`${money(p.amount_cents)} on ${day(p.date)}`} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        {received && (
          <Segmented
            label="What to change"
            value={how}
            onChange={setHow}
            options={[
              { value: 'invoices', label: 'Other invoices' },
              { value: 'account', label: 'Not for an invoice' },
              ...(p.from_bank ? [] : [{ value: 'off' as const, label: 'Take off' }]),
            ]}
          />
        )}
        <ErrorNote error={invoices.error ?? customers.error ?? accounts.error} />
        {how === 'invoices' && (
          <>
            <Field label="Customer">
              <CustomerPicker
                customers={customers.data ?? []}
                value={customer}
                onPick={(id) => {
                  setCustomer(id)
                  setAmounts({})
                }}
              />
            </Field>
            {invoices.data ? <InvoiceAmounts invoices={rooms} amounts={amounts} setAmounts={setAmounts} available={p.amount_cents} /> : <Loading rows={3} />}
            <Leftover total={p.amount_cents} amounts={amounts} />
          </>
        )}
        {how === 'account' && (
          <Field label="What the money was" hint="The invoices it paid are open again.">
            <AccountPicker accounts={(accounts.data ?? []).filter((a) => a.is_active)} value={account} onPick={setAccount} />
          </Field>
        )}
        {how === 'off' && <p className="text-muted">{received ? 'For money that never arrived, such as a returned check. The invoices it paid are open again.' : 'The credit is the customer’s again.'}</p>}
        <Field label="What was wrong" hint="Kept with the correction.">
          <Input value={reason} onChange={(e) => setReason(e.target.value)} />
        </Field>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!ready}>
          {how === 'off' ? 'Take off' : 'Correct'}
        </Button>
      </form>
    </SidePanel>
  )
}

const KINDS: Record<InvoicePayment['kind'], string> = { received: 'Payment', credit: 'Credit used', refund: 'Paid back' }

/** The payments of an invoice or a customer. `invoice` shows only what went to that one. */
export function Payments({ company, payments, invoice }: { company: Company; payments: InvoicePayment[]; invoice?: number }) {
  const [changing, setChanging] = useState<InvoicePayment | null>(null)
  if (payments.length === 0) return <p className="text-muted">Nothing has been paid yet.</p>
  return (
    <>
      {changing && <ChangePayment key={changing.id} company={company} payment={changing} close={() => setChanging(null)} />}
      <Table cols={['w-22', '', 'w-26', 'w-9']}>
        {payments.map((p) => {
          const here = invoice === undefined ? p.amount_cents : (p.invoices.find((i) => i.invoice_id === invoice)?.amount_cents ?? 0)
          return (
            <Row key={p.id} open={() => go(`/journal/${p.entry_id}`)}>
              <Td className="num text-muted">{day(p.date)}</Td>
              <Td>
                <Two
                  main={KINDS[p.kind]}
                  sub={[p.note, invoice === undefined ? p.invoices.map((i) => i.number).join(', ') : here !== p.amount_cents && `part of ${money(p.amount_cents)}`, p.from_bank && 'from the bank'].filter(Boolean).join(' · ')}
                />
              </Td>
              <Td right>{money(p.kind === 'refund' ? -here : here)}</Td>
              <Td right className="!px-0">
                <Menu icon={Ellipsis} label="More for this payment" items={[{ icon: Pencil, label: 'Correct', onSelect: () => setChanging(p) }]} />
              </Td>
            </Row>
          )
        })}
      </Table>
    </>
  )
}
