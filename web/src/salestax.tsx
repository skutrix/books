import { useMutation, useQuery } from '@tanstack/react-query'
import { MapPin, Plus, Search } from 'lucide-react'
import { useEffect, useState } from 'react'
import { api, type Company, type SalesTaxOffer, type SalesTaxSetup, type TaxAnswer, type TaxRate } from './api'
import { percent } from './format'
import { useRefresh } from './refresh'
import { Button, Empty, ErrorNote, Field, Loading, Row, Section, Select, SidePanel, Table, Td, Th, Two } from './ui'

/** Looks up the rate at the customer's address, when the owner chose a source for that state. Nobody is asked until the button is pressed. */
export function TaxLookUp({ company, customer, day, onUse }: { company: Company; customer: number; day: string; onUse: (taxRateId: number) => void }) {
  const refresh = useRefresh()
  const offer = useQuery({ queryKey: ['sales-tax-offer', company.id, customer], queryFn: () => api<SalesTaxOffer>(`/companies/${company.id}/sales-tax/customers/${customer}`) })
  const lookUp = useMutation({ mutationFn: () => api<TaxAnswer>(`/companies/${company.id}/sales-tax/look-up`, { method: 'POST', body: { customer_id: customer, day } }) })
  const add = useMutation({
    mutationFn: ({ name, rate_ppm }: TaxAnswer) => api<TaxRate>(`/companies/${company.id}/sales-tax/use`, { method: 'POST', body: { name, rate_ppm } }),
    onSuccess: async (rate) => {
      await refresh()
      onUse(rate.id)
    },
  })
  // What was found is for this customer and this day only.
  const { reset } = lookUp
  const { reset: resetAdd } = add
  useEffect(() => {
    reset()
    resetAdd()
  }, [customer, day, reset, resetAdd])
  const found = lookUp.data
  if (offer.error) return <ErrorNote error={offer.error} />
  if (!offer.data || (!offer.data.source && !offer.data.problem)) return null
  if (offer.data.problem) return <p className="text-muted">The sales tax cannot be looked up for this customer: {offer.data.problem}.</p>
  return (
    <div className="rounded-md border border-line px-3 py-2.5" aria-live="polite">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="min-w-0">
          {found ? (
            <Two main={found.rate_ppm === 0 ? 'No sales tax at this address' : `${found.name}: ${percent(found.rate_ppm)}`} sub={[found.source, ...found.parts.map((p) => `${p.name} ${percent(p.rate_ppm)}`)].join(', ')} />
          ) : (
            <Two main={`Sales tax in ${offer.data.state}`} sub={lookUp.isPending ? 'Looking it up. The first time in a state can take a few minutes.' : `Source: ${offer.data.source}`} />
          )}
        </div>
        {!found ? (
          <Button icon={Search} busy={lookUp.isPending} disabled={!day} onClick={() => lookUp.mutate()}>
            Look up the rate
          </Button>
        ) : (
          found.rate_ppm > 0 && (
            <Button busy={add.isPending} onClick={() => add.mutate(found)}>
              Use on every line
            </Button>
          )
        )}
      </div>
      {found && (
        <ul className="mt-2 space-y-1 text-xs text-muted">
          {found.notes.map((note) => (
            <li key={note}>{note}</li>
          ))}
          {found.rate_ppm > 0 && <li>The rate does not say whether what you sell is taxed there. Set a line to “None” if it is not.</li>}
        </ul>
      )}
      {(lookUp.error || add.error) && (
        <div className="mt-2">
          <ErrorNote error={lookUp.error ?? add.error} />
        </div>
      )}
    </div>
  )
}

/** The states whose rates are looked up, and with what. */
export function TaxSources({ company }: { company: Company }) {
  const setup = useQuery({ queryKey: ['sales-tax', company.id], queryFn: () => api<SalesTaxSetup>(`/companies/${company.id}/sales-tax`) })
  const [open, setOpen] = useState<string | 'new' | null>(null)
  if (setup.error) return <ErrorNote error={setup.error} />
  if (!setup.data) return <Loading rows={2} />
  const { providers, states, chosen } = setup.data
  const nameOf = (code: string) => states.find((s) => s.code === code)?.name ?? code
  return (
    <Section
      title="Look up rates by address"
      action={
        <Button icon={Plus} onClick={() => setOpen('new')}>
          Add state
        </Button>
      }
    >
      {open && <SourceForm key={open} company={company} setup={setup.data} state={open === 'new' ? undefined : open} close={() => setOpen(null)} />}
      {chosen.length === 0 ? (
        <Empty icon={MapPin}>Add the states where you collect sales tax, and an invoice can find the rate by the customer’s address.</Empty>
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
    <SidePanel title={editing ? `Sales tax in ${name ?? editing}` : 'Look up rates in a state'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate(provider.id)
        }}
      >
        {!editing && (
          <Field label="State" hint="Only states with a free official source are listed. For the others, add the rate under Sales taxes.">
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
            <Field label="Rates from">
              <Select value={provider.id} onChange={(e) => setPicked(e.target.value)}>
                {offered.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
              </Select>
            </Field>
            <p className="text-muted">
              {provider.about}{' '}
              <a href={provider.website} target="_blank" rel="noreferrer" className="text-accent underline">
                About this source
              </a>
            </p>
            <p className="text-muted">A look-up suggests a rate. Whether you have to collect tax in {name}, and on what, is for you or your accountant to say.</p>
          </>
        )}
        <ErrorNote error={save.error} />
        <div className="flex gap-2">
          <Button variant="primary" type="submit" busy={save.isPending} disabled={!provider}>
            {editing ? 'Save' : 'Add'}
          </Button>
          {editing && (
            <Button disabled={save.isPending} onClick={() => save.mutate(null)}>
              Stop looking up
            </Button>
          )}
        </div>
      </form>
    </SidePanel>
  )
}
