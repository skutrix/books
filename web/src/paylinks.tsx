import { useMutation, useQuery } from '@tanstack/react-query'
import { Copy, CreditCard, KeyRound } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Company, type InvoicePageData, type PaySetup } from './api'
import { CredentialPanel } from './connection'
import { when } from './format'
import { useRefresh } from './refresh'
import { go } from './router'
import { Button, ErrorNote, Field, IconButton, Loading, Section, Select } from './ui'
import { useNotify } from './undo'

export const usePaySetup = (company: Company) => useQuery({ queryKey: ['pay-links', company.id], queryFn: () => api<PaySetup>(`/companies/${company.id}/pay-links`) })

/** The service payment links are made with, or could be: "Stripe". */
export const payService = (setup: PaySetup) => setup.accounts.find((a) => a.bank_account_id === setup.connection?.bank_account_id)?.api.service ?? setup.services.join(' or ')

/** Turns payment links on and off, in the invoice settings. */
export function PayLinkSettings({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const setup = usePaySetup(company)
  const [asking, setAsking] = useState(false)
  const [chosen, setChosen] = useState<number | null>(null)
  const account = setup.data?.accounts.find((a) => a.bank_account_id === (chosen ?? setup.data.connection?.bank_account_id)) ?? setup.data?.accounts[0]
  const on = useMutation({
    mutationFn: (credentials: Record<string, string>) => api(`/companies/${company.id}/pay-links`, { method: 'POST', body: { bank_account_id: account!.bank_account_id, credentials } }),
    onSuccess: () => {
      notify('Payment links are on. You choose for each invoice whether to add one.')
      setAsking(false)
    },
    onSettled: refresh,
  })
  const off = useMutation({
    mutationFn: () => api<{ left_open: string[] }>(`/companies/${company.id}/pay-links/off`, { method: 'POST' }),
    onSuccess: ({ left_open }) => notify(left_open.length === 0 ? 'Payment links are off.' : `Payment links are off. These could not be closed and still take money: ${left_open.join(', ')}. Close them at the payment service.`),
    onSettled: refresh,
  })
  if (!setup.data) return setup.error ? <ErrorNote error={setup.error} /> : <Loading rows={2} />
  const { connection, accounts } = setup.data
  const service = payService(setup.data)
  return (
    <Section title={`Pay with ${service}`}>
      <div className="space-y-3">
        <p className="text-muted">
          {connection
            ? `On, with a ${connection.credential_hint}. Payments arrive in ${connection.bank_account} and pay their invoice by themselves.`
            : `Add a link to an invoice, so that the customer can pay it by card. Off until you turn it on. ${service} then gets the invoice’s number, your company’s name and the amount, not who the customer is.`}
        </p>
        {!connection && accounts.length === 0 && (
          <>
            <p className="text-muted">Your books need a {service} account first, because that is where the money arrives.</p>
            <Button onClick={() => go('/platforms')}>Add {service} under Platforms</Button>
          </>
        )}
        {accounts.length > 1 && (
          <Field label="Where the money arrives">
            <Select value={account?.bank_account_id} onChange={(e) => setChosen(Number(e.target.value))}>
              {accounts.map((a) => (
                <option key={a.bank_account_id} value={a.bank_account_id}>
                  {a.name}
                </option>
              ))}
            </Select>
          </Field>
        )}
        {account && (
          <div className="flex gap-2">
            <Button icon={connection ? KeyRound : CreditCard} onClick={() => setAsking(true)}>
              {connection ? 'Replace the key' : 'Turn on'}
            </Button>
            {connection && (
              <Button busy={off.isPending} onClick={() => window.confirm('Turn payment links off? Links that are not paid yet stop working, and the key is forgotten.') && off.mutate()}>
                Turn off
              </Button>
            )}
          </div>
        )}
        <ErrorNote error={off.error} />
      </div>
      {asking && account && <CredentialPanel name={account.name} service={account.api} connect={on.mutate} busy={on.isPending} error={on.error} replacing={connection !== null} close={() => setAsking(false)} />}
    </Section>
  )
}

/** The link of an invoice that is still owed, or why it has none and the way to one. */
export function PayLinkSection({ company, invoice }: { company: Company; invoice: InvoicePageData }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const setup = usePaySetup(company)
  const make = useMutation({ mutationFn: () => api(`/companies/${company.id}/invoices/${invoice.id}/pay-link`, { method: 'POST' }), onSuccess: () => notify('Added the payment link.'), onSettled: refresh })
  const link = invoice.pay_link
  if (!setup.data) return <ErrorNote error={setup.error} />
  return (
    <Section title={`Pay with ${payService(setup.data)}`}>
      {link ? (
        <div className="space-y-2">
          <div className="flex items-start gap-1 rounded-md bg-surface py-1 pr-1 pl-2.5">
            <a href={link.url} target="_blank" rel="noreferrer" className="min-w-0 flex-1 py-1 text-xs break-all text-accent hover:underline">
              {link.url}
            </a>
            <IconButton icon={Copy} label="Copy the link" className="!size-7" onClick={() => navigator.clipboard.writeText(link.url).then(() => notify('Copied the link.'), () => notify('Could not copy. Select the text instead.'))} />
          </div>
          <p className="text-xs text-muted">
            For one payment of {money(link.amount_cents)}, made {when(link.created_at)}. It is on the PDF and in the email.
          </p>
        </div>
      ) : !setup.data.connection ? (
        <div className="space-y-2">
          <p className="text-muted">This invoice has no payment link, because paying with {payService(setup.data)} is not turned on.</p>
          <Button icon={CreditCard} onClick={() => go('/invoices/settings/online')}>
            Set up
          </Button>
        </div>
      ) : invoice.state === 'draft' ? (
        <p className="text-muted">The payment link is added when you issue the invoice, because it needs the invoice’s number. The draft does not show it yet.</p>
      ) : (
        <div className="space-y-2">
          <p className="text-muted">This invoice has no payment link yet. With one, the customer can pay {money(invoice.owed_cents)} by card. It is added to the PDF.</p>
          <Button icon={CreditCard} busy={make.isPending} onClick={() => make.mutate()}>
            Add a payment link
          </Button>
          <ErrorNote error={make.error} />
        </div>
      )}
    </Section>
  )
}
