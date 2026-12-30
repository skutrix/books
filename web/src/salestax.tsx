import { useMutation, useQuery, type UseQueryResult } from '@tanstack/react-query'
import { MapPin, Plus } from 'lucide-react'
import { useState } from 'react'
import { api, type Company, type SalesTaxOffer, type SalesTaxSetup, type TaxAnswer } from './api'
import { percent } from './format'
import { useRefresh } from './refresh'
import { Button, Empty, ErrorNote, Field, Loading, Row, Section, Select, SidePanel, Table, Td, Th, Two } from './ui'

export const useSalesTax = (company: Company) => useQuery({ queryKey: ['sales-tax', company.id], queryFn: () => api<SalesTaxSetup>(`/companies/${company.id}/sales-tax`) })

/** Where a customer is taxed. Asks no one outside. */
export const useTaxOffer = (company: Company, customer: number | null, day: string) =>
  useQuery({
    queryKey: ['sales-tax-offer', company.id, customer, day],
    queryFn: () => api<SalesTaxOffer>(`/companies/${company.id}/sales-tax/customers/${customer}?day=${day}`),
    enabled: customer !== null && day !== '',
  })

/** The rate at the customer's address. It is looked up when `needed`, and again only when the address or the month changes. */
export const useTaxRate = (company: Company, customer: number | null, day: string, offer: SalesTaxOffer | undefined, needed: boolean) =>
  useQuery({
    queryKey: ['sales-tax-rate', company.id, offer?.key],
    queryFn: () => api<TaxAnswer>(`/companies/${company.id}/sales-tax/look-up`, { method: 'POST', body: { customer_id: customer, day } }),
    enabled: needed && !!offer?.key,
    staleTime: Infinity,
    refetchOnWindowFocus: false,
    retry: false,
  })

/** What is known about the sales tax of an invoice, under its customer. */
export function TaxStanding({ offer, rate }: { offer: UseQueryResult<SalesTaxOffer>; rate: UseQueryResult<TaxAnswer> }) {
  if (offer.error) return <ErrorNote error={offer.error} />
  if (offer.data?.problem) return <p className="text-muted">The sales tax cannot be worked out for this customer: {offer.data.problem}.</p>
  if (!offer.data?.state) return null
  const found = rate.data
  if (rate.error)
    return (
      <div className="space-y-2">
        <ErrorNote error={rate.error} />
        <Button busy={rate.isFetching} onClick={() => rate.refetch()}>
          Look up the rate again
        </Button>
      </div>
    )
  if (rate.isFetching) return <p className="text-muted" aria-live="polite">Looking up the sales tax rate in {offer.data.state.name}. The first time in a state can take a few minutes.</p>
  if (!found) return null
  return (
    <div className="rounded-md border border-line px-3 py-2.5" aria-live="polite">
      <Two main={found.rate_ppm === 0 ? `No sales tax in ${found.place}` : `Sales tax in ${found.place}: ${percent(found.rate_ppm)}`} sub={[found.source, ...found.parts.map((p) => `${p.name} ${percent(p.rate_ppm)}`)].join(', ')} />
      {found.notes.length > 0 && (
        <ul className="mt-2 space-y-1 text-xs text-muted">
          {found.notes.map((note) => (
            <li key={note}>{note}</li>
          ))}
        </ul>
      )}
    </div>
  )
}

/** What a line's tax still waits for, with the answer at hand where there is one to give. */
export function TaxQuestion({ company, setup, offer, category, why, onCategory }: { company: Company; setup: SalesTaxSetup; offer: SalesTaxOffer; category: string | null; why: string; onCategory: (category: string) => void }) {
  const refresh = useRefresh()
  const state = offer.state
  const answer = useMutation({
    mutationFn: (taxed: boolean) => api(`/companies/${company.id}/sales-tax/states/${state!.code}/taxed`, { method: 'POST', body: { category, taxed } }),
    onSettled: refresh,
  })
  if (state && !category)
    return (
      <Field label="For the sales tax, what is this?" className="max-w-sm">
        <CategorySelect setup={setup} value={category} onPick={(picked) => picked && onCategory(picked)} />
      </Field>
    )
  if (state && category && offer.taxed[category] === null)
    return (
      <div className="space-y-2">
        <div className="flex flex-wrap items-center gap-2">
          <span>
            Is this taxed in {state.name}: {setup.categories.find((c) => c.id === category)?.label}?
          </span>
          <Button busy={answer.isPending && answer.variables} disabled={answer.isPending} onClick={() => answer.mutate(true)}>
            Taxed
          </Button>
          <Button busy={answer.isPending && !answer.variables} disabled={answer.isPending} onClick={() => answer.mutate(false)}>
            Not taxed
          </Button>
        </div>
        <p className="text-xs text-muted">{offer.notes[category]} Your answer is kept for {state.name}. You can change it under Products and taxes.</p>
        <ErrorNote error={answer.error} />
      </div>
    )
  return <p className="text-muted">Sales tax: {why}.</p>
}

export function CategorySelect({ setup, value, onPick }: { setup: SalesTaxSetup; value: string | null; onPick: (category: string | null) => void }) {
  return (
    <Select value={value ?? ''} onChange={(e) => onPick(e.target.value || null)}>
      <option value="">Not chosen</option>
      {setup.categories.map((c) => (
        <option key={c.id} value={c.id}>
          {c.label}
        </option>
      ))}
    </Select>
  )
}

/** The states whose rates are looked up, and with what. */
export function TaxSources({ company }: { company: Company }) {
  const setup = useSalesTax(company)
  const [open, setOpen] = useState<string | 'new' | null>(null)
  if (setup.error) return <ErrorNote error={setup.error} />
  if (!setup.data) return <Loading rows={2} />
  const { providers, states, chosen } = setup.data
  const nameOf = (code: string) => states.find((s) => s.code === code)?.name ?? code
  return (
    <Section
      title="Where you collect sales tax"
      action={
        <Button icon={Plus} onClick={() => setOpen('new')}>
          Add state
        </Button>
      }
    >
      {open && <SourceForm key={open} company={company} setup={setup.data} state={open === 'new' ? undefined : open} close={() => setOpen(null)} />}
      {chosen.length === 0 ? (
        <Empty icon={MapPin}>Add the states where you collect sales tax. An invoice then finds the rate by the customer’s address, from the state’s official source.</Empty>
      ) : (
        <Table
          head={
            <>
              <Th className="w-52">State</Th>
              <Th>Rates from</Th>
            </>
          }
        >
          {chosen.map((c) => (
            <Row key={c.state} open={() => setOpen(c.state)}>
              <Td>{nameOf(c.state)}</Td>
              <Td className="truncate text-muted">{providers.find((p) => p.id === c.provider)?.name ?? 'A source this version does not have'}</Td>
            </Row>
          ))}
        </Table>
      )}
    </Section>
  )
}

function SourceForm({ company, setup, state: editing, close }: { company: Company; setup: SalesTaxSetup; state?: string; close: () => void }) {
  const refresh = useRefresh()
  const { providers, states, chosen } = setup
  const [state, setState] = useState(editing ?? '')
  const [picked, setPicked] = useState(chosen.find((c) => c.state === editing)?.provider ?? '')
  const offered = providers.filter((p) => p.states.includes(state))
  const provider = offered.find((p) => p.id === picked) ?? offered[0]
  const save = useMutation({
    mutationFn: (id: string | null) => api(`/companies/${company.id}/sales-tax/states/${state}`, { method: 'POST', body: { provider: id } }),
    onSuccess: close,
    onSettled: refresh,
  })
  const name = states.find((s) => s.code === state)?.name
  return (
    <SidePanel title={editing ? `Sales tax in ${name ?? editing}` : 'Collect sales tax in a state'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate(provider.id)
        }}
      >
        {!editing && (
          <Field label="State" hint="Only states with a free official source are listed. For the others, add the rate under Other sales taxes.">
            <Select value={state} onChange={(e) => setState(e.target.value)} autoFocus>
              <option value="">Choose a state</option>
              {states
                .filter((s) => !chosen.some((c) => c.state === s.code))
                .map((s) => (
                  <option key={s.code} value={s.code}>
                    {s.name}
                  </option>
                ))}
            </Select>
          </Field>
        )}
        {provider && (
          <>
            {editing && offered.length > 1 && (
              <Field label="Rates from">
                <Select value={provider.id} onChange={(e) => setPicked(e.target.value)}>
                  {offered.map((p) => (
                    <option key={p.id} value={p.id}>
                      {p.name}
                    </option>
                  ))}
                </Select>
              </Field>
            )}
            <p className="text-muted">
              Rates come from {provider.name}. {provider.about}{' '}
              <a href={provider.website} target="_blank" rel="noreferrer" className="text-accent underline">
                About this source
              </a>
            </p>
            {!editing && <p className="text-muted">Whether you have to collect tax in {name}, and on what, is for you or your accountant to say. The first invoice with something new asks you once.</p>}
          </>
        )}
        <ErrorNote error={save.error} />
        <div className="flex gap-2">
          {(!editing || offered.length > 1) && (
            <Button variant="primary" type="submit" busy={save.isPending} disabled={!provider}>
              {editing ? 'Save' : 'Add'}
            </Button>
          )}
          {editing && (
            <Button disabled={save.isPending} onClick={() => save.mutate(null)}>
              Stop collecting here
            </Button>
          )}
        </div>
      </form>
      {editing && provider && <TaxedIn company={company} setup={setup} state={editing} about={provider.taxed} />}
    </SidePanel>
  )
}

/** What is taxed in a state, as the owner says. Each answer is kept at once. */
function TaxedIn({ company, setup, state, about }: { company: Company; setup: SalesTaxSetup; state: string; about: string }) {
  const refresh = useRefresh()
  const chosen = setup.chosen.find((c) => c.state === state)
  const answer = useMutation({
    mutationFn: ({ category, taxed }: { category: string; taxed: boolean | null }) => api(`/companies/${company.id}/sales-tax/states/${state}/taxed`, { method: 'POST', body: { category, taxed } }),
    onSettled: refresh,
  })
  if (!chosen) return null
  return (
    <section className="mt-6 space-y-3 border-t border-line pt-4">
      <h3 className="font-medium">What is taxed here</h3>
      <p className="text-muted">
        Goods are taxed in general. The rest differs by state.{' '}
        <a href={about} target="_blank" rel="noreferrer" className="text-accent underline">
          What the state says
        </a>
      </p>
      <ErrorNote error={answer.error} />
      {setup.categories
        .filter((c) => c.id !== 'untaxed')
        .map((c) => (
          <Field key={c.id} label={c.label} hint={chosen.notes[c.id]}>
            <Select value={String(chosen.taxed[c.id])} disabled={answer.isPending} onChange={(e) => answer.mutate({ category: c.id, taxed: e.target.value === 'null' ? null : e.target.value === 'true' })}>
              {c.id !== 'goods' && <option value="null">Ask me when an invoice has it</option>}
              <option value="true">Taxed</option>
              <option value="false">Not taxed</option>
            </Select>
          </Field>
        ))}
    </section>
  )
}
