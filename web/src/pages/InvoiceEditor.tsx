import { keepPreviousData, useMutation, useQuery } from '@tanstack/react-query'
import { Plus, Trash2 } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type Company, type Customer, type InvoiceDraft, type InvoicePageData, type Product, type SalesTaxSetup, type TaxRate } from '../api'
import { AccountPicker, Combobox } from '../combobox'
import { day, percent, plainAmount, plainQuantity, toCents, today, toQuantity } from '../format'
import { CustomerForm, CustomerPicker, useAccounts, useCustomers, useProducts, useSettled, useTaxRates } from '../invoicing'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { TaxQuestion, TaxStanding, useSalesTax, useTaxOffer, useTaxRate } from '../salestax'
import { Button, ErrorNote, Field, IconButton, Input, Loading, PageTitle, Section, Textarea } from '../ui'
import { TaxSelect } from './Invoices'

type Line = { key: number; product_id: number | null; description: string; quantity: string; price: string; account_id: number | null; tax_rate_id: number | null; tax_auto: boolean; tax_category: string | null }

let keys = 0
const blank = (tax_auto: boolean): Line => ({ key: keys++, product_id: null, description: '', quantity: '1', price: '', account_id: null, tax_rate_id: null, tax_auto, tax_category: null })

/** Writes a new draft or changes one. `from` is an invoice to change, or to start a new one from. */
export function InvoiceEditor({ company, id, copy, customer }: { company: Company; id?: number; copy?: number; customer?: number }) {
  const from = id ?? copy
  const source = useQuery({ queryKey: ['invoices', company.id, from], queryFn: () => api<InvoicePageData>(`/companies/${company.id}/invoices/${from}`), enabled: from !== undefined })
  const customers = useCustomers(company)
  const products = useProducts(company)
  const taxes = useTaxRates(company)
  const accounts = useAccounts(company)
  const salesTax = useSalesTax(company)
  const error = source.error ?? salesTax.error ?? customers.error ?? products.error ?? taxes.error ?? accounts.error
  if (error) return <ErrorNote error={error} />
  if (!customers.data || !products.data || !taxes.data || !accounts.data || !salesTax.data || (from !== undefined && !source.data)) return <Loading />
  return <Editor company={company} id={id} source={source.data} customer={customer ?? null} customers={customers.data} products={products.data} taxes={taxes.data} accounts={accounts.data} salesTax={salesTax.data} />
}

function Editor({ company, id, source, customer: first, customers, products, taxes, accounts, salesTax }: {
  company: Company
  id?: number
  source?: InvoicePageData
  customer: number | null
  customers: Customer[]
  products: Product[]
  taxes: TaxRate[]
  accounts: Account[]
  salesTax: SalesTaxSetup
}) {
  const refresh = useRefresh()
  // With no state to look up, each line has the tax that is chosen on it, as the product says.
  const automatic = salesTax.chosen.length > 0
  const [customerId, setCustomerId] = useState(source?.customer_id ?? first)
  const [adding, setAdding] = useState(false)
  // A copy is a new invoice, so it starts from today and takes the terms anew.
  const [issued, setIssued] = useState(id !== undefined && source ? source.issue_date : today())
  const [due, setDue] = useState(id !== undefined && source ? source.due_date : '')
  const [reference, setReference] = useState(id !== undefined && source ? source.reference : '')
  const [note, setNote] = useState(source?.note ?? '')
  const [lines, setLines] = useState<Line[]>(() =>
    source?.lines.length
      ? source.lines.map((l) => ({ key: keys++, product_id: l.product_id, description: l.description, quantity: plainQuantity(l.quantity), price: plainAmount(l.unit_price_cents), account_id: l.account_id, tax_rate_id: l.tax_rate_id, tax_auto: l.tax_auto && automatic, tax_category: l.tax_category }))
      : [blank(automatic)],
  )
  const [showAccounts, setShowAccounts] = useState(false)
  const customer = customers.find((c) => c.id === customerId)
  const change = (key: number, to: Partial<Line>) => setLines(lines.map((l) => (l.key === key ? { ...l, ...to } : l)))
  const pick = (key: number, product: Product | undefined) =>
    change(
      key,
      product
        ? { product_id: product.id, description: product.description || product.name, price: plainAmount(product.unit_price_cents), account_id: product.account_id, tax_rate_id: automatic || customer?.tax_exempt ? null : product.tax_rate_id, tax_auto: automatic, tax_category: null }
        : { product_id: null },
    )
  const chooseCustomer = (chosen: Customer) => {
    setCustomerId(chosen.id)
    if (chosen.tax_exempt) setLines(lines.map((l) => ({ ...l, tax_rate_id: null })))
  }
  // A line that was only added is not in the way.
  const used = lines.filter((l) => l.product_id !== null || l.description.trim() !== '' || l.price.trim() !== '')
  const read = used.map((l) => ({ line: l, quantity: toQuantity(l.quantity), price: toCents(l.price) }))
  const complete = customerId !== null && issued !== '' && read.length > 0 && read.every((r) => r.line.description.trim() !== '' && r.quantity !== null && r.price !== null)
  const draft: InvoiceDraft | null = complete
    ? {
        customer_id: customerId,
        issue_date: issued,
        due_date: due || null,
        reference,
        note,
        lines: read.map(({ line: l, quantity, price }) => ({ product_id: l.product_id, description: l.description, quantity: quantity!, unit_price_cents: price, account_id: l.account_id, tax_rate_id: l.tax_rate_id, tax_auto: l.tax_auto, tax_category: l.tax_category })),
      }
    : null
  const offer = useTaxOffer(company, automatic ? customerId : null, issued)
  const categoryOf = (l: Line) => l.tax_category ?? products.find((p) => p.id === l.product_id)?.tax_category ?? null
  // The address is looked up only once something on the invoice is taxed there.
  const rate = useTaxRate(company, customerId, issued, offer.data, used.some((l) => l.tax_auto && offer.data?.taxed[categoryOf(l) ?? ''] === true))
  // The books work out the figures, so that what is shown here is what will be saved.
  const asked = useSettled(draft && JSON.stringify(draft), 250)
  const tried = useQuery({
    queryKey: ['invoice-try', company.id, asked, offer.data?.key, rate.data?.rate_ppm],
    queryFn: () => api<InvoicePageData>(`/companies/${company.id}/invoices/try`, { method: 'POST', body: JSON.parse(asked!) }),
    enabled: asked !== null,
    placeholderData: keepPreviousData,
    retry: false,
  })
  const figures = asked !== null && !tried.error ? tried.data : undefined
  const figuresOf = (key: number) => {
    const at = used.findIndex((l) => l.key === key)
    return at >= 0 ? figures?.lines[at] : undefined
  }
  const save = useMutation({
    mutationFn: () => api<InvoicePageData>(`/companies/${company.id}/invoices${id === undefined ? '' : `/${id}`}`, { method: 'POST', body: draft }),
    onSuccess: async (saved) => {
      await refresh()
      go(`/invoices/${saved.id}`, true)
    },
  })
  return (
    <>
      {/* Beside the form, not in it: saving a customer would send the invoice too. */}
      {adding && <CustomerForm company={company} close={() => setAdding(false)} done={chooseCustomer} />}
      <form
        className="max-w-5xl space-y-6"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <PageTitle back={() => goBack(id === undefined ? '/invoices' : `/invoices/${id}`)} title={id === undefined ? 'New invoice' : 'Edit draft'}>
          <Button variant="primary" type="submit" busy={save.isPending} disabled={!draft}>
            Save draft
          </Button>
        </PageTitle>
        <ErrorNote error={save.error} />
        <div className="grid gap-3 @2xl:grid-cols-[minmax(0,2fr)_minmax(0,1fr)_minmax(0,1fr)]">
          <Field label="Customer" hint={customer?.tax_exempt && 'Pays no sales tax.'}>
            <CustomerPicker customers={customers} value={customerId} onPick={(picked) => chooseCustomer(customers.find((c) => c.id === picked)!)} onNew={() => setAdding(true)} autoFocus={customerId === null} />
          </Field>
          <Field label="Invoice date">
            <Input type="date" value={issued} onChange={(e) => setIssued(e.target.value)} />
          </Field>
          <Field label="Due" hint={due === '' && figures ? `${day(figures.due_date)}, by the usual terms` : undefined}>
            <Input type="date" value={due} min={issued} onChange={(e) => setDue(e.target.value)} />
          </Field>
        </div>
        {automatic && customerId !== null && <TaxStanding offer={offer} rate={rate} />}
        <Section
          title="Lines"
          action={
            <Button variant="ghost" aria-pressed={showAccounts} onClick={() => setShowAccounts(!showAccounts)}>
              {showAccounts ? 'Hide income accounts' : 'Show income accounts'}
            </Button>
          }
        >
          <ul className="border-t border-line">
            {lines.map((l, n) => {
              const line = figuresOf(l.key)
              const name = `line ${n + 1}`
              return (
                <li key={l.key} className="grid grid-cols-[minmax(0,1fr)_2rem] gap-x-3 border-b border-line py-3">
                  <div className="grid grid-cols-4 items-start gap-3 @3xl:grid-cols-[minmax(0,1fr)_5rem_7rem_9rem_7rem]">
                    <div className="col-span-4 space-y-2 @3xl:col-span-1">
                      {products.length > 0 && (
                        <Combobox
                          label={`Product of ${name}`}
                          options={[{ value: 'none', label: 'No product' }, ...products.filter((p) => p.is_active || p.id === l.product_id).map((p) => ({ value: String(p.id), label: p.name, detail: money(p.unit_price_cents), search: p.description }))]}
                          value={l.product_id === null ? '' : String(l.product_id)}
                          onPick={(v) => pick(l.key, products.find((p) => String(p.id) === v))}
                          placeholder="Choose a product, or write below"
                          searchPlaceholder="Product or service"
                          empty="No product matches."
                        />
                      )}
                      <Field label="Description">
                        <Textarea className="!h-14" value={l.description} onChange={(e) => change(l.key, { description: e.target.value })} />
                      </Field>
                      {showAccounts && (
                        <Field label="Income account">
                          <AccountPicker accounts={accounts.filter((a) => a.type === 'income' && (a.is_active || a.id === l.account_id))} value={l.account_id} none="The usual one for invoices" onPick={(account_id) => change(l.key, { account_id })} />
                        </Field>
                      )}
                    </div>
                    <Field label="Quantity">
                      <Input className="num text-right" inputMode="decimal" value={l.quantity} onChange={(e) => change(l.key, { quantity: e.target.value })} />
                    </Field>
                    <Field label="Price">
                      <Input className="num text-right" inputMode="decimal" value={l.price} onChange={(e) => change(l.key, { price: e.target.value })} placeholder="0.00" />
                    </Field>
                    <Field label="Sales tax">
                      <TaxSelect
                        taxes={taxes}
                        value={l.tax_rate_id}
                        onPick={(tax_rate_id) => change(l.key, { tax_rate_id, tax_auto: false })}
                        auto={automatic ? { on: l.tax_auto, text: !l.tax_auto || !line ? 'Automatic' : line.tax_open ? 'Not settled yet' : line.tax_ppm ? `Auto: ${percent(line.tax_ppm)}` : 'Auto: no tax', onPick: () => change(l.key, { tax_rate_id: null, tax_auto: true }) } : undefined}
                      />
                    </Field>
                    <div className="text-right">
                      <div className="mb-1 text-xs font-medium text-muted">Amount</div>
                      <div className="num leading-8">{line ? money(line.amount_cents) : '…'}</div>
                    </div>
                  </div>
                  {l.tax_auto && line?.tax_open && offer.data && (
                    <div className="order-last col-span-2 mt-3">
                      <TaxQuestion company={company} setup={salesTax} offer={offer.data} category={categoryOf(l)} why={line.tax_open} onCategory={(tax_category) => change(l.key, { tax_category })} />
                    </div>
                  )}
                  <IconButton icon={Trash2} label={`Remove ${name}`} danger className="mt-5" disabled={lines.length === 1} onClick={() => setLines(lines.filter((o) => o.key !== l.key))} />
                </li>
              )
            })}
          </ul>
          <Button variant="ghost" icon={Plus} className="mt-2" onClick={() => setLines([...lines, blank(automatic)])}>
            Add a line
          </Button>
        </Section>
        <div className="grid gap-x-10 gap-y-6 @2xl:grid-cols-2">
          <div className="space-y-3">
            <Field label="Reference" hint="The customer’s order number, for example.">
              <Input value={reference} onChange={(e) => setReference(e.target.value)} />
            </Field>
            <Field label="Note to the customer">
              <Textarea className="!h-20" value={note} onChange={(e) => setNote(e.target.value)} />
            </Field>
          </div>
          <div aria-live="polite">
            <ErrorNote error={asked !== null && tried.error} />
            {figures ? (
              <dl className="num ml-auto max-w-xs space-y-1.5">
                <Sum label="Before tax" cents={figures.net_cents} />
                {figures.taxes.map((t) => (
                  <Sum key={`${t.name} ${t.rate_ppm}`} label={`${t.name} (${percent(t.rate_ppm)})`} cents={t.tax_cents} />
                ))}
                <div className="border-t border-line pt-1.5 text-[15px] font-semibold">
                  <Sum label="Total" cents={figures.total_cents} strong />
                </div>
                {figures.lines.some((l) => l.tax_open) && <p className="text-warn">The sales tax is not settled for every line, so the total can still change.</p>}
              </dl>
            ) : (
              !tried.error && <p className="text-muted @2xl:text-right">{customerId === null ? 'Choose a customer to see the total.' : 'Fill in the description, quantity and price of each line to see the total.'}</p>
            )}
          </div>
        </div>
      </form>
    </>
  )
}

function Sum({ label, cents, strong }: { label: string; cents: number; strong?: boolean }) {
  return (
    <div className="flex justify-between gap-4">
      <dt className={strong ? undefined : 'text-muted'}>{label}</dt>
      <dd>{money(cents)}</dd>
    </div>
  )
}
