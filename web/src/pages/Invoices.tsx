import { useMutation, useQuery } from '@tanstack/react-query'
import { Building2, CircleCheck, Coins, Ellipsis, Package, Pencil, Percent, Plus, ReceiptText, SearchX, SlidersHorizontal, Undo2 } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Company, type CustomerPageData, type Invoice, type InvoiceList, type Owed, type Product, type TaxRate } from '../api'
import { AccountPicker } from '../combobox'
import { count, percent, plainAmount, toCents, toPpm } from '../format'
import { CreditPanel, CustomerForm, CustomerInvoices, invoiceHead, invoiceRow, PaymentPanel, Payments, RefundPanel, useAccounts, useCustomers, useProducts, useTaxRates } from '../invoicing'
import { LongList, useLongList } from '../longlist'
import { filterQuery, RecordFilterBar, useRecordFilter } from '../recordfilter'
import { useRefresh } from '../refresh'
import { go, goBack, useKept } from '../router'
import { CategorySelect, TaxSources, useSalesTax } from '../salestax'
import { Badge, Button, Empty, ErrorNote, Facts, Field, FilterBar, IconButton, Input, Loading, Menu, Notice, PageTitle, Row, Section, Segmented, Select, SidePanel, Switch, Table, Tabs, Td, Textarea, Th, Two } from '../ui'

const VIEWS = [
  { id: 'all', label: 'Invoices' },
  { id: 'owed', label: 'Owed to you' },
  { id: 'customers', label: 'Customers' },
  { id: 'products', label: 'Products and taxes' },
] as const
type View = (typeof VIEWS)[number]['id']

export function Invoices({ company, view }: { company: Company; view?: string }) {
  const shown: View = VIEWS.find((v) => v.id === view)?.id ?? 'all'
  return (
    <>
      <PageTitle title="Invoices">
        <IconButton icon={SlidersHorizontal} label="Invoice settings" onClick={() => go('/invoices/settings')} />
        <Button variant="primary" icon={Plus} onClick={() => go('/invoices/new')}>
          New invoice
        </Button>
      </PageTitle>
      <Tabs label="Invoices" value={shown} onChange={(to) => go(to === 'all' ? '/invoices' : `/invoices/${to}`)} tabs={[...VIEWS]} />
      {shown === 'all' && <All company={company} />}
      {shown === 'owed' && <OwedToYou company={company} />}
      {shown === 'customers' && <Customers company={company} />}
      {shown === 'products' && <ProductsAndTaxes company={company} />}
    </>
  )
}

const STANDINGS = [
  { value: 'all', label: 'All' },
  { value: 'draft', label: 'Drafts' },
  { value: 'open', label: 'Unpaid' },
  { value: 'late', label: 'Late' },
  { value: 'paid', label: 'Paid' },
]

function All({ company }: { company: Company }) {
  const [filter, setFilter] = useRecordFilter('invoices.find')
  const [standing, setStanding] = useKept('invoices.filter', 'all')
  const query = filterQuery(filter)
  const list = useLongList<InvoiceList, Invoice>({
    name: ['invoices', company.id, 'page'],
    path: `/companies/${company.id}/invoices/page?view=${standing}&${query}`,
    total: (a) => a.shown_invoices,
    rows: (a) => a.invoices,
  })
  const a = list.answer
  const narrowed = query !== '' || standing !== 'all'
  return (
    <>
      <ErrorNote error={list.error} />
      {a?.all_invoices === 0 ? (
        <Empty icon={ReceiptText}>No invoices yet. An invoice starts as a draft, gets its number when you issue it, and can be saved as a PDF to send.</Empty>
      ) : (
        <LongList
          list={list}
          months={a?.months ?? []}
          columns={6}
          bar={
            <RecordFilterBar filter={filter} setFilter={setFilter} placeholder="Search number, customer or amount">
              {a && <span className="num text-muted">{narrowed ? `${a.shown_invoices.toLocaleString('en-US')} of ${a.all_invoices.toLocaleString('en-US')}` : count(a.all_invoices, 'invoice')}</span>}
              <Segmented label="Which invoices" value={standing} onChange={setStanding} options={STANDINGS} />
            </RecordFilterBar>
          }
          empty={a ? <Empty icon={SearchX}>No invoices match.</Empty> : !list.error && <Loading rows={10} />}
          head={invoiceHead()}
          row={(i, index) => invoiceRow(i, false, index)}
        />
      )}
    </>
  )
}

function Figures({ items }: { items: [string, string, boolean?][] }) {
  return (
    <div className="flex flex-wrap gap-x-10 gap-y-3">
      {items.map(([label, value, late]) => (
        <div key={label}>
          <div className="text-muted">{label}</div>
          <div className={`num text-lg leading-7 font-semibold ${late ? 'text-bad' : ''}`}>{value}</div>
        </div>
      ))}
    </div>
  )
}

function OwedToYou({ company }: { company: Company }) {
  const owed = useQuery({ queryKey: ['owed', company.id], queryFn: () => api<Owed>(`/companies/${company.id}/owed`) })
  if (owed.error) return <ErrorNote error={owed.error} />
  const o = owed.data
  if (!o) return <Loading />
  const wrong = o.receivable.filter((r) => r.difference_cents !== 0)
  const cell = (cents: number) => cents !== 0 && money(cents)
  return (
    <div className="space-y-5">
      <Figures
        items={[
          ['Owed to you', money(o.total_cents)],
          ['Late', money(o.overdue_cents), o.overdue_cents > 0],
        ]}
      />
      {wrong.map((r) => (
        <Notice key={r.account_id} action={<Button onClick={() => go(`/accounts/${r.account_id}`)}>Open the account</Button>}>
          {r.account} says {money(r.ledger_cents)}, and the unpaid invoices come to {money(r.invoices_cents)}. The difference of {money(r.difference_cents)} was booked to the account without an invoice.
        </Notice>
      ))}
      {o.customers.length === 0 ? (
        <Empty icon={CircleCheck}>Nobody owes you anything.</Empty>
      ) : (
        <Table
          head={
            <>
              <Th>Customer</Th>
              <Th right className="w-26 @max-2xl:hidden">
                Not due yet
              </Th>
              <Th right className="w-26 @max-3xl:hidden">
                1–30 days late
              </Th>
              <Th right className="w-26 @max-3xl:hidden">
                31–60 days
              </Th>
              <Th right className="w-26 @max-3xl:hidden">
                61–90 days
              </Th>
              <Th right className="w-26 @max-3xl:hidden">
                Over 90 days
              </Th>
              <Th right className="w-26 @3xl:hidden">
                Late
              </Th>
              <Th right className="w-28">
                Owed
              </Th>
            </>
          }
        >
          {o.customers.map((c) => (
            <Row key={c.customer_id} open={() => go(`/invoices/customers/${c.customer_id}`)}>
              <Td>
                <Two main={c.customer} sub={c.credit_cents > 0 && `has ${money(c.credit_cents)} of credit`} />
              </Td>
              <Td right className="@max-2xl:hidden">
                {cell(c.aging.not_due_cents)}
              </Td>
              <Td right className="@max-3xl:hidden">
                {cell(c.aging.days_1_30_cents)}
              </Td>
              <Td right className="@max-3xl:hidden">
                {cell(c.aging.days_31_60_cents)}
              </Td>
              <Td right className="@max-3xl:hidden">
                {cell(c.aging.days_61_90_cents)}
              </Td>
              <Td right className="@max-3xl:hidden">
                {cell(c.aging.over_90_cents)}
              </Td>
              <Td right className="@3xl:hidden">
                {cell(c.overdue_cents)}
              </Td>
              <Td right className="font-medium">
                {money(c.owed_cents)}
              </Td>
            </Row>
          ))}
        </Table>
      )}
    </div>
  )
}

function Customers({ company }: { company: Company }) {
  const customers = useCustomers(company)
  const [adding, setAdding] = useState(false)
  const [search, setSearch] = useKept('customers.search', '')
  const typed = search.trim().toLowerCase()
  const rows = (customers.data ?? []).filter((c) => [c.name, ...c.names, c.email].join(' ').toLowerCase().includes(typed))
  return (
    <>
      {adding && <CustomerForm company={company} close={() => setAdding(false)} done={(c) => go(`/invoices/customers/${c.id}`)} />}
      <FilterBar search={search} onSearch={setSearch} placeholder="Search customers">
        <Button icon={Plus} onClick={() => setAdding(true)}>
          Add customer
        </Button>
      </FilterBar>
      <ErrorNote error={customers.error} />
      {customers.isPending ? (
        <Loading />
      ) : rows.length === 0 ? (
        !customers.error && <Empty icon={typed ? SearchX : Building2}>{typed ? 'No customers match.' : 'No customers yet. Add one, and its address and terms are filled in on each new invoice.'}</Empty>
      ) : (
        <Table
          head={
            <>
              <Th>Name</Th>
              <Th right className="w-24 @max-2xl:hidden">
                Invoices
              </Th>
              <Th right className="w-28 @max-xl:hidden">
                Invoiced
              </Th>
              <Th right className="w-28">
                Owed
              </Th>
            </>
          }
        >
          {rows.map((c) => (
            <Row key={c.id} open={() => go(`/invoices/customers/${c.id}`)}>
              <Td>
                <Two main={c.name} sub={c.is_active ? c.email : 'Not offered for new invoices'} muted={!c.is_active} />
              </Td>
              <Td right className="@max-2xl:hidden">
                {c.invoices}
              </Td>
              <Td right className="@max-xl:hidden">
                {money(c.invoiced_cents)}
              </Td>
              <Td right>{money(c.owed_cents)}</Td>
            </Row>
          ))}
        </Table>
      )}
    </>
  )
}

export function CustomerPage({ company, id }: { company: Company; id: number }) {
  const page = useQuery({ queryKey: ['customers', company.id, id], queryFn: () => api<CustomerPageData>(`/companies/${company.id}/customers/${id}`) })
  const [panel, setPanel] = useState<'edit' | 'payment' | 'credit' | 'refund' | null>(null)
  if (!page.data) return page.error ? <ErrorNote error={page.error} /> : <Loading />
  const { customer: c, invoices, payments } = page.data
  const close = () => setPanel(null)
  return (
    <div className="max-w-4xl space-y-6">
      <div>
        <PageTitle back={() => goBack('/invoices/customers')} title={c.name} meta={!c.is_active && <Badge>Not offered for new invoices</Badge>}>
          <Button icon={Plus} onClick={() => go(`/invoices/new/customer/${c.id}`)}>
            New invoice
          </Button>
          <Button icon={Pencil} onClick={() => setPanel('edit')}>
            Edit
          </Button>
          <Menu
            icon={Ellipsis}
            items={[
              { icon: Coins, label: 'Record a payment', onSelect: () => setPanel('payment') },
              c.credit_cents > 0 && { icon: CircleCheck, label: 'Use the credit', onSelect: () => setPanel('credit') },
              c.credit_cents > 0 && { icon: Undo2, label: 'Pay the credit back', onSelect: () => setPanel('refund') },
            ]}
          />
        </PageTitle>
        <Figures
          items={[
            ['Owed to you', money(c.owed_cents)],
            ['Invoiced in all', money(c.invoiced_cents)],
            ...(c.credit_cents > 0 ? [['Credit', money(c.credit_cents)] as [string, string]] : []),
          ]}
        />
      </div>
      {panel === 'edit' && <CustomerForm company={company} customer={c} close={close} />}
      {panel === 'payment' && <PaymentPanel company={company} customer={c.id} close={close} />}
      {panel === 'credit' && <CreditPanel company={company} customer={c} close={close} />}
      {panel === 'refund' && <RefundPanel company={company} customer={c} close={close} />}
      <Facts
        items={[
          ['Address', c.address && <span className="whitespace-pre-line">{c.address}</span>],
          ['Email', c.email],
          ['Phone', c.phone],
          ['Tax number', c.tax_id],
          ['Pays within', c.terms_days !== null && count(c.terms_days, 'day')],
          ['Sales tax', c.tax_exempt && 'Pays none'],
          ['Also shown as', c.names.join(', ')],
          ['Note', c.note],
        ]}
      />
      <Section title="Invoices">{invoices.length === 0 ? <Empty icon={ReceiptText}>No invoices yet.</Empty> : <CustomerInvoices invoices={invoices} />}</Section>
      {(payments.length > 0 || invoices.length > 0) && (
        <Section title="Payments">
          <Payments company={company} payments={payments} />
        </Section>
      )}
    </div>
  )
}

function ProductForm({ company, product: p, taxes, close }: { company: Company; product?: Product; taxes: TaxRate[]; close: () => void }) {
  const refresh = useRefresh()
  const accounts = useAccounts(company)
  const salesTax = useSalesTax(company)
  const [form, setForm] = useState({ name: p?.name ?? '', description: p?.description ?? '', price: p ? plainAmount(p.unit_price_cents) : '', account_id: p?.account_id ?? null, tax_rate_id: p?.tax_rate_id ?? null, tax_category: p?.tax_category ?? null, is_active: p?.is_active ?? true })
  const unit_price_cents = toCents(form.price)
  const save = useMutation({
    mutationFn: () => {
      const { price: _, ...rest } = form
      return api(`/companies/${company.id}/products${p ? `/${p.id}` : ''}`, { method: 'POST', body: { ...rest, unit_price_cents } })
    },
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <SidePanel title={p ? `Edit ${p.name}` : 'New product or service'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Name">
          <Input value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} placeholder="Consulting" autoFocus={!p} />
        </Field>
        <Field label="Text on the invoice" hint="Empty means the name.">
          <Textarea className="!h-16" value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} placeholder="Consulting, one day" />
        </Field>
        <Field label="Price of one, before tax">
          <Input className="num" inputMode="decimal" value={form.price} onChange={(e) => setForm({ ...form, price: e.target.value })} />
        </Field>
        {salesTax.data && (
          <Field label="Tax category" hint="What it is for sales tax. The customer’s state decides whether that is taxed, and their address decides the rate.">
            <CategorySelect setup={salesTax.data} value={form.tax_category} onPick={(tax_category) => setForm({ ...form, tax_category })} />
          </Field>
        )}
        {(salesTax.data?.chosen.length === 0 || form.tax_rate_id !== null) && taxes.length > 0 && (
          <Field label="Sales tax" hint={salesTax.data && salesTax.data.chosen.length > 0 ? 'Not used while rates are looked up by address. Choose “None” to clear it.' : 'Added on every invoice, wherever the customer is.'}>
            <TaxSelect taxes={taxes} value={form.tax_rate_id} onPick={(tax_rate_id) => setForm({ ...form, tax_rate_id })} />
          </Field>
        )}
        <Field label="Income account">
          <AccountPicker accounts={(accounts.data ?? []).filter((a) => a.type === 'income' && (a.is_active || a.id === form.account_id))} value={form.account_id} none="The usual one for invoices" onPick={(account_id) => setForm({ ...form, account_id })} />
        </Field>
        {p && (
          <div className="flex items-center justify-between gap-3">
            <span>Offered for new invoices</span>
            <Switch label="Offered for new invoices" checked={form.is_active} onChange={(is_active) => setForm({ ...form, is_active })} />
          </div>
        )}
        <ErrorNote error={save.error ?? accounts.error ?? salesTax.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!form.name.trim() || unit_price_cents === null}>
          {p ? 'Save' : 'Add'}
        </Button>
      </form>
    </SidePanel>
  )
}

/** `auto` is the choice of leaving the tax to the app, and what that comes to. */
export function TaxSelect({ taxes, value, onPick, auto }: { taxes: TaxRate[]; value: number | null; onPick: (id: number | null) => void; auto?: { on: boolean; text: string; onPick: () => void } }) {
  return (
    <Select value={auto?.on ? 'auto' : (value ?? '')} onChange={(e) => (e.target.value === 'auto' ? auto?.onPick() : onPick(e.target.value ? Number(e.target.value) : null))}>
      {auto && <option value="auto">{auto.text}</option>}
      <option value="">None</option>
      {taxes
        .filter((t) => t.is_active || t.id === value)
        .map((t) => (
          <option key={t.id} value={t.id}>
            {percent(t.rate_ppm)} {t.name}
          </option>
        ))}
    </Select>
  )
}

function TaxForm({ company, tax: t, close }: { company: Company; tax?: TaxRate; close: () => void }) {
  const refresh = useRefresh()
  const [form, setForm] = useState({ name: t?.name ?? '', rate: t ? percent(t.rate_ppm) : '', is_active: t?.is_active ?? true })
  const rate_ppm = toPpm(form.rate)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/tax-rates${t ? `/${t.id}` : ''}`, { method: 'POST', body: { name: form.name, rate_ppm, is_active: form.is_active } }),
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <SidePanel title={t ? `Edit ${t.name}` : 'New sales tax'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <Field label="Name" hint="As it should stand on the invoice.">
          <Input value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} placeholder="State sales tax" autoFocus={!t} />
        </Field>
        <Field label="Rate" hint={t ? 'A rate does not change, because invoices use it. When the tax changes, add a new one and stop offering this one.' : 'Ask your state or accountant which rate applies to what you sell. For many states an invoice can find it by itself: add the state above.'}>
          <Input className="num" inputMode="decimal" value={form.rate} disabled={t !== undefined} onChange={(e) => setForm({ ...form, rate: e.target.value })} placeholder="8.875%" />
        </Field>
        {t && (
          <div className="flex items-center justify-between gap-3">
            <span>Offered for new invoices</span>
            <Switch label="Offered for new invoices" checked={form.is_active} onChange={(is_active) => setForm({ ...form, is_active })} />
          </div>
        )}
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!form.name.trim() || !rate_ppm}>
          {t ? 'Save' : 'Add'}
        </Button>
      </form>
    </SidePanel>
  )
}

function ProductsAndTaxes({ company }: { company: Company }) {
  const products = useProducts(company)
  const taxes = useTaxRates(company)
  const accounts = useAccounts(company)
  const salesTax = useSalesTax(company)
  const [open, setOpen] = useState<{ product?: Product } | { tax?: TaxRate; isTax: true } | null>(null)
  const error = products.error ?? taxes.error ?? accounts.error
  if (error) return <ErrorNote error={error} />
  if (!products.data || !taxes.data) return <Loading />
  const close = () => setOpen(null)
  const tax = (id: number | null) => taxes.data.find((t) => t.id === id)
  const account = (id: number | null) => accounts.data?.find((a) => a.id === id)
  return (
    <div className="space-y-8">
      {open && ('isTax' in open ? <TaxForm key={`t${open.tax?.id}`} company={company} tax={open.tax} close={close} /> : <ProductForm key={`p${open.product?.id}`} company={company} product={open.product} taxes={taxes.data} close={close} />)}
      <Section
        title="Products and services"
        action={
          <Button icon={Plus} onClick={() => setOpen({})}>
            Add product
          </Button>
        }
      >
        {products.data.length === 0 ? (
          <Empty icon={Package}>Nothing here yet. Add what you sell, and choosing it fills in an invoice line.</Empty>
        ) : (
          <Table
            head={
              <>
                <Th>Name</Th>
                <Th className="w-52 @max-3xl:hidden">Income account</Th>
                <Th className="w-40 @max-xl:hidden">Sales tax</Th>
                <Th right className="w-28">
                  Price
                </Th>
              </>
            }
          >
            {products.data.map((p) => (
              <Row key={p.id} open={() => setOpen({ product: p })}>
                <Td>
                  <Two main={p.name} sub={p.is_active ? p.description : 'Not offered for new invoices'} muted={!p.is_active} />
                </Td>
                <Td className="truncate text-muted @max-3xl:hidden">{account(p.account_id)?.name ?? 'The usual one'}</Td>
                <Td className="truncate text-muted @max-xl:hidden">{salesTax.data?.categories.find((c) => c.id === p.tax_category)?.label ?? tax(p.tax_rate_id)?.name ?? 'Not chosen'}</Td>
                <Td right>{money(p.unit_price_cents)}</Td>
              </Row>
            ))}
          </Table>
        )}
      </Section>
      <TaxSources company={company} />
      <Section
        title="Other sales taxes"
        action={
          <Button icon={Plus} onClick={() => setOpen({ isTax: true })}>
            Add tax
          </Button>
        }
      >
        {taxes.data.length === 0 ? (
          <Empty icon={Percent}>None. Add a rate here for a state that is not looked up.</Empty>
        ) : (
          <Table
            head={
              <>
                <Th>Name</Th>
                <Th right className="w-28">
                  Rate
                </Th>
              </>
            }
          >
            {taxes.data.map((t) => (
              <Row key={t.id} open={() => setOpen({ tax: t, isTax: true })}>
                <Td>
                  <Two main={t.name} sub={!t.is_active && 'Not offered for new invoices'} muted={!t.is_active} />
                </Td>
                <Td right>{percent(t.rate_ppm)}</Td>
              </Row>
            ))}
          </Table>
        )}
      </Section>
    </div>
  )
}

