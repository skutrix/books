import { useMutation, useQuery } from '@tanstack/react-query'
import { ArrowLeftRight, BookOpen, Ellipsis, PlugZap, Plus, RefreshCw, Scale, SlidersHorizontal, Upload } from 'lucide-react'
import { useState } from 'react'
import { api, money, type Account, type AccountChoice, type BankAccount, type Company, type PlatformOffer, type Platforms as PlatformList, type PlatformStatus } from '../api'
import { Combobox } from '../combobox'
import { ConnectionSettings, ConnectionTrouble, ConnectPanel, useConnection, useSource } from '../connection'
import { count, day, plainAmount, today, toCents, when } from '../format'
import { ImportPanel } from '../importing'
import { useRefresh } from '../refresh'
import { go } from '../router'
import { useNotify } from '../undo'
import { Button, ErrorNote, Field, Input, Loading, Menu, Notice, PageTitle, Section, Select, SidePanel } from '../ui'

type Choices = Record<string, AccountChoice | null>

/** Sets a platform up, or changes how one is booked: which accounts, from when, and the platform's own options. */
function SetupPanel({ company, offer, platform, accounts, taken, close, done }: {
  company: Company
  offer: PlatformOffer
  platform?: PlatformStatus
  accounts: Account[]
  /** Clearing accounts of the other banks and platforms. */
  taken: number[]
  close: () => void
  done: (made: PlatformStatus) => void
}) {
  const refresh = useRefresh()
  const [name, setName] = useState(platform?.name ?? offer.name)
  const [start, setStart] = useState((platform?.set_up ? platform.start_date : offer.start_date) ?? '')
  const [options, setOptions] = useState<Record<string, string>>(() => Object.fromEntries(offer.options.map((o) => [o.key, platform?.options[o.key] ?? o.choices[0][0]])))
  const [choices, setChoices] = useState<Choices>(() =>
    Object.fromEntries(
      offer.accounts.map((a) => {
        if (platform && a.role === 'clearing') return [a.role, { account_id: platform.clearing_account_id }]
        const chosen = platform?.accounts[a.role]
        if (chosen !== undefined) return [a.role, { account_id: chosen }]
        return [a.role, platform?.set_up ? null : a.suggested]
      }),
    ),
  )
  const save = useMutation({
    mutationFn: () => {
      const { clearing, ...roles } = choices
      return api<PlatformStatus>(`/companies/${company.id}/platforms${platform ? `/${platform.bank_account_id}` : ''}`, {
        method: 'POST',
        body: { ...(!platform && { feed: offer.feed }), name, clearing, accounts: Object.fromEntries(Object.entries(roles).filter(([, c]) => c !== null)), options, start_date: start || null },
      })
    },
    onSuccess: async (made) => {
      await refresh()
      done(made)
    },
  })
  const complete = name.trim() !== '' && offer.accounts.every((a) => {
    const c = choices[a.role]
    return c === null || c === undefined ? a.optional !== null : 'account_id' in c || (c.new_account.code.trim() !== '' && c.new_account.name.trim() !== '')
  })
  return (
    <SidePanel title={platform ? `How ${platform.name} is booked` : `Set up ${offer.name}`} close={close}>
      <form
        className="space-y-4"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        {!platform && <p className="text-muted">{offer.about}</p>}
        <Field label="Name">
          <Input value={name} onChange={(e) => setName(e.target.value)} />
        </Field>
        {offer.accounts.map((a) => {
          const choice = choices[a.role] ?? null
          const fixed = platform !== undefined && a.role === 'clearing'
          const fits = accounts.filter((x) => (a.types as string[]).includes(x.type) && !x.subtype && (x.is_active || (choice && 'account_id' in choice && choice.account_id === x.id)) && (a.role !== 'clearing' || fixed || !taken.includes(x.id)))
          const fresh = choice && 'new_account' in choice ? choice.new_account : null
          const set = (next: AccountChoice | null) => setChoices({ ...choices, [a.role]: next })
          return (
            <div key={a.role} className="space-y-2">
              <Field label={a.label} hint={a.help}>
                <Combobox
                  options={[...(a.optional ? [{ value: 'none', label: a.optional }] : []), { value: 'new', label: 'Create a new account' }, ...fits.map((x) => ({ value: String(x.id), label: `${x.code} ${x.name}` }))]}
                  value={choice === null ? 'none' : fresh ? 'new' : String((choice as { account_id: number }).account_id)}
                  onPick={(v) => set(v === 'none' ? null : v === 'new' ? { new_account: a.new_account } : { account_id: Number(v) })}
                  label={a.label}
                  placeholder="Choose an account"
                  searchPlaceholder="Code or name"
                  empty="No account matches."
                  disabled={fixed}
                />
              </Field>
              {fresh && (
                <div className="grid grid-cols-[6rem_1fr] gap-3">
                  <Input className="num" aria-label={`Code of the new account for ${a.label}`} value={fresh.code} onChange={(e) => set({ new_account: { ...fresh, code: e.target.value } })} />
                  <Input aria-label={`Name of the new account for ${a.label}`} value={fresh.name} onChange={(e) => set({ new_account: { ...fresh, name: e.target.value } })} />
                </div>
              )}
            </div>
          )
        })}
        {offer.options.map((o) => (
          <Field key={o.key} label={o.label} hint={o.help}>
            <Select value={options[o.key]} onChange={(e) => setOptions({ ...options, [o.key]: e.target.value })}>
              {o.choices.map(([value, label]) => (
                <option key={value} value={value}>
                  {label}
                </option>
              ))}
            </Select>
          </Field>
        ))}
        <Field label="Book activity from" hint="Anything earlier is left out.">
          <Input type="date" value={start} onChange={(e) => setStart(e.target.value)} />
        </Field>
        {!platform && offer.already_booked && (
          <Notice>
            {count(offer.already_booked.entries, 'sale')} for {money(Math.abs(offer.already_booked.cents))} {offer.already_booked.entries === 1 ? 'is' : 'are'} already in the books, up to {day(offer.already_booked.through)}. {offer.name} will report {offer.already_booked.entries === 1 ? 'it' : 'them'} again, so start after that day or reverse{' '}
            {offer.already_booked.entries === 1 ? 'it' : 'them'}.
          </Notice>
        )}
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!complete}>
          {platform ? 'Save' : `Add ${offer.name}`}
        </Button>
      </form>
    </SidePanel>
  )
}

/** Clears what conversion and rounding left in the clearing account. */
function WriteOffPanel({ company, platform: p, close }: { company: Company; platform: PlatformStatus; close: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [date, setDate] = useState(p.last_line && p.last_line < today() ? p.last_line : today())
  const [amount, setAmount] = useState(plainAmount(p.clearing_cents))
  const cents = toCents(amount)
  const save = useMutation({
    mutationFn: () => api(`/companies/${company.id}/platforms/${p.bank_account_id}/write-off`, { method: 'POST', body: { date, amount_cents: cents } }),
    onSuccess: () => {
      notify(`Wrote off ${money(cents!)} of ${p.name}.`)
      close()
    },
    onSettled: refresh,
  })
  return (
    <SidePanel title="Write off a difference" subtitle={p.name} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        <p className="text-muted">For the little that currency conversion leaves once a payout has arrived. Money {p.name} still owes you stays where it is.</p>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Date">
            <Input type="date" value={date} onChange={(e) => setDate(e.target.value)} required />
          </Field>
          <Field label="Amount">
            <Input value={amount} onChange={(e) => setAmount(e.target.value)} inputMode="decimal" />
          </Field>
        </div>
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!cents || !date}>
          Write off
        </Button>
      </form>
    </SidePanel>
  )
}

const TOTALS: [string, string][] = [
  ['sale', 'Sales'],
  ['fee', 'Fees'],
  ['refund', 'Refunds'],
  ['tax', 'Taxes'],
  ['withheld_tax', 'Tax withheld'],
]

type Open = { what: 'setup' | 'connect' | 'connection' | 'import' | 'write-off'; id: number } | { what: 'add'; feed: string } | null

function OnePlatform({ company, platform: p, offer, open }: { company: Company; platform: PlatformStatus; offer?: PlatformOffer; open: (panel: Open) => void }) {
  const source = useSource(p.feed)
  const id = p.bank_account_id
  const { sync } = useConnection(company, { id, name: p.name } as BankAccount, false)
  const c = p.connection
  const figures = TOTALS.filter(([kind]) => kind === 'sale' || kind === 'fee' || p.totals[kind])
  return (
    <Section
      title={p.name}
      action={
        <div className="flex items-center gap-2">
          {c ? (
            <Button icon={RefreshCw} busy={sync.isPending} title={c.last_success_at ? `Last synced ${when(c.last_success_at)}` : 'Not synced yet'} onClick={() => sync.mutate()}>
              Sync
            </Button>
          ) : (
            source?.api && (
              <Button icon={PlugZap} onClick={() => open({ what: 'connect', id })}>
                Connect
              </Button>
            )
          )}
          <Button icon={Upload} onClick={() => open({ what: 'import', id })}>
            Import
          </Button>
          <Menu
            icon={Ellipsis}
            label={`More for ${p.name}`}
            items={[
              { icon: ArrowLeftRight, label: 'See its lines', onSelect: () => go(`/bank/${id}`) },
              { icon: BookOpen, label: 'Clearing account in the books', onSelect: () => go(`/accounts/${p.clearing_account_id}`) },
              { icon: SlidersHorizontal, label: 'Accounts and options', onSelect: () => open({ what: 'setup', id }) },
              c && { icon: PlugZap, label: 'Connection', onSelect: () => open({ what: 'connection', id }) },
              { icon: Scale, label: 'Write off a difference', disabled: p.clearing_cents === 0, onSelect: () => open({ what: 'write-off', id }) },
              offer && { icon: Plus, label: `Add another ${offer.name} account`, onSelect: () => open({ what: 'add', feed: offer.feed }) },
            ]}
          />
        </div>
      }
    >
      <div className="space-y-3 border-t border-line pt-3">
        <div className="flex flex-wrap items-end gap-x-10 gap-y-3">
          <div>
            <div className="text-muted">{p.clearing_cents < 0 ? 'Paid out ahead of its sales' : 'Owed to you'}</div>
            <div className="num text-xl leading-7 font-semibold">{money(Math.abs(p.clearing_cents))}</div>
          </div>
          {figures.map(([kind, label]) => (
            <div key={kind}>
              <div className="text-muted">{label}</div>
              <div className="num leading-7 font-medium">{money(p.totals[kind] ?? 0)}</div>
            </div>
          ))}
          <div>
            <div className="text-muted">Paid out</div>
            <div className="num leading-7 font-medium">{money(p.paid_out_cents)}</div>
          </div>
          {p.last_payout && (
            <div>
              <div className="text-muted">Last payout</div>
              <button type="button" className="num leading-7 font-medium hover:underline" onClick={() => go(`/journal/${p.last_payout!.entry_id}`)}>
                {money(p.last_payout.amount_cents)} on {day(p.last_payout.date)}
              </button>
            </div>
          )}
        </div>
        {!p.set_up ? (
          <Notice
            action={
              <button type="button" className="shrink-0 font-semibold underline" onClick={() => open({ what: 'setup', id })}>
                Choose accounts
              </button>
            }
          >
            Its lines wait until you choose where sales and fees are booked.
          </Notice>
        ) : (
          p.open_lines > 0 && (
            <Notice
              action={
                <button type="button" className="shrink-0 font-semibold underline" onClick={() => go(`/bank/${id}/review`)}>
                  Look
                </button>
              }
            >
              {count(p.open_lines, 'line needs', 'lines need')} your decision.
            </Notice>
          )
        )}
        {p.clearing_cents < 0 && !p.first_line && <p className="text-muted">Its payouts are in the books, but not the sales behind them. {c ? 'Sync' : source?.api ? 'Connect it or import a report' : 'Import a report'} to bring them in.</p>}
        {c && <ConnectionTrouble service={source?.api?.service ?? p.name} connection={c} />}
        <ErrorNote error={sync.error} />
      </div>
    </Section>
  )
}

/** Stores and payment services that hold customers' money for a while: what each owes, and how it is booked. */
export function Platforms({ company }: { company: Company }) {
  const [panel, setPanel] = useState<Open>(null)
  const base = `/companies/${company.id}`
  const list = useQuery({ queryKey: ['platforms', company.id], queryFn: () => api<PlatformList>(`${base}/platforms`) })
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`${base}/accounts`) })
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`${base}/bank-accounts`) })
  const platforms = list.data?.platforms ?? []
  const offers = list.data?.offers ?? []
  const available = offers.filter((o) => !platforms.some((p) => p.feed === o.feed))
  const chosen = panel && 'id' in panel ? platforms.find((p) => p.bank_account_id === panel.id) : undefined
  const bank = chosen && banks.data?.find((b) => b.id === chosen.bank_account_id)
  const source = useSource(chosen?.feed)
  const offer = offers.find((o) => o.feed === (panel?.what === 'add' ? panel.feed : chosen?.feed))
  const close = () => setPanel(null)
  return (
    <div className="max-w-4xl">
      <PageTitle
        title="Platforms"
        help={
          <>
            <p>A platform collects from your customers, keeps its fee and pays you the rest later.</p>
            <p>Each sale adds to what it owes you, each fee takes from it, and the deposit at your bank settles it. So income is the full sale, and the fee is an expense.</p>
          </>
        }
      />
      <ErrorNote error={list.error ?? accounts.error ?? banks.error} />
      {accounts.data && offer && (panel?.what === 'add' || (panel?.what === 'setup' && chosen)) && (
        <SetupPanel
          key={panel.what === 'add' ? panel.feed : chosen!.bank_account_id}
          company={company}
          offer={offer}
          platform={panel.what === 'setup' ? chosen : undefined}
          accounts={accounts.data}
          taken={(banks.data ?? []).map((b) => b.ledger_account_id)}
          close={close}
          done={(made) => setPanel(panel.what === 'add' ? { what: 'connect', id: made.bank_account_id } : null)}
        />
      )}
      {panel?.what === 'connect' && bank && source?.api && (
        <ConnectPanel key={bank.id} company={company} bank={bank} service={source.api} replacing={!!chosen?.connection} close={close} />
      )}
      {panel?.what === 'connection' && bank && source?.api && (
        <SidePanel key={bank.id} title="Connection" close={close}>
          <ConnectionSettings company={company} bank={bank} source={source} replace={() => setPanel({ what: 'connect', id: bank.id })} />
        </SidePanel>
      )}
      {panel?.what === 'import' && bank && <ImportPanel key={bank.id} company={company} bank={bank} close={close} />}
      {panel?.what === 'write-off' && chosen && <WriteOffPanel key={chosen.bank_account_id} company={company} platform={chosen} close={close} />}
      {list.isPending ? (
        <Loading />
      ) : (
        <div className="space-y-8">
          {platforms.map((p) => (
            <OnePlatform key={p.bank_account_id} company={company} platform={p} offer={offers.find((o) => o.feed === p.feed)} open={setPanel} />
          ))}
          {available.length > 0 && (
            <Section title={platforms.length > 0 ? 'Add a platform' : 'Where do you sell?'}>
              <ul className="border-t border-line">
                {available.map((o) => (
                  <li key={o.feed} className="flex items-center gap-4 border-b border-line py-3">
                    <div className="min-w-0 flex-1">
                      <div className="font-medium">{o.name}</div>
                      <p className="text-muted">{o.about}</p>
                    </div>
                    <Button icon={Plus} onClick={() => setPanel({ what: 'add', feed: o.feed })}>
                      Set up
                    </Button>
                  </li>
                ))}
              </ul>
            </Section>
          )}
        </div>
      )}
    </div>
  )
}
