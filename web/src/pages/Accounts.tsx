import { useMutation, useQuery } from '@tanstack/react-query'
import { Ellipsis, ListTree, Pencil, Plus, Power } from 'lucide-react'
import { Fragment, useState } from 'react'
import { api, money, type Account, type AccountType, type BankAccount, type Company, type TrialBalanceRow } from '../api'
import { freeCode, KINDS, kindOf } from '../chart'
import { useRefresh } from '../refresh'
import { go } from '../router'
import { useNotify } from '../undo'
import { Badge, Button, cx, Empty, ErrorNote, Field, Input, Loading, Menu, PageTitle, Row, Select, SidePanel, Table, Td } from '../ui'

const TYPES: { type: AccountType; label: string; creditNormal: boolean }[] = [
  { type: 'asset', label: 'Assets', creditNormal: false },
  { type: 'liability', label: 'Liabilities', creditNormal: true },
  { type: 'equity', label: 'Equity', creditNormal: true },
  { type: 'income', label: 'Income', creditNormal: true },
  { type: 'expense', label: 'Expenses', creditNormal: false },
]

/** A new account, or a new name for one. */
function AccountForm({ company, account, accounts, close }: { company: Company; account?: Account; accounts: Account[]; close: () => void }) {
  const refresh = useRefresh()
  const [kindId, setKind] = useState(account ? kindOf(account.type, account.subtype).id : 'expense')
  // Suggested until something is typed.
  const [typedCode, setCode] = useState<string | null>(null)
  const [name, setName] = useState(account?.name ?? '')
  const [importing, setImporting] = useState(true)
  const kind = KINDS.find((k) => k.id === kindId)!
  const code = typedCode ?? (kind.subtype ? freeCode(accounts, kind) : '')
  // Changing the type would move the account's history to another part of the reports. What it holds can be corrected.
  const kinds = account ? KINDS.filter((k) => k.type === account.type) : KINDS
  const save = useMutation({
    mutationFn: (): Promise<unknown> => {
      if (account) return api(`/accounts/${account.id}`, { method: 'POST', body: { name, ...(kind.subtype !== account.subtype && { subtype: kind.subtype ?? '' }) } })
      const draft = { code, name, type: kind.type, ...(kind.subtype && { subtype: kind.subtype }) }
      return kind.subtype && importing
        ? api<BankAccount>(`/companies/${company.id}/bank-accounts`, { method: 'POST', body: { name, new_account: draft } })
        : api<Account>(`/companies/${company.id}/accounts`, { method: 'POST', body: draft })
    },
    onSuccess: () => {
      refresh()
      close()
    },
  })
  const type = (
    <Field label="Type">
      <Select value={kindId} onChange={(e) => setKind(e.target.value)}>
        {kinds.map((k) => (
          <option key={k.id} value={k.id}>
            {k.label}
          </option>
        ))}
      </Select>
    </Field>
  )
  return (
    <SidePanel title={account ? `Edit ${account.name}` : 'New account'} close={close}>
      <form
        className="space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          save.mutate()
        }}
      >
        {!account && (
          <div className="grid grid-cols-[6rem_1fr] gap-3">
            <Field label="Code">
              <Input className="num" value={code} onChange={(e) => setCode(e.target.value)} placeholder={kind.example} required />
            </Field>
            {type}
          </div>
        )}
        {account && kinds.length > 1 && type}
        <Field label="Name" hint={!account && 'The name can be changed later; the code cannot.'}>
          <Input value={name} onChange={(e) => setName(e.target.value)} required autoFocus />
        </Field>
        {!account && kind.subtype && (
          <label className="flex items-start gap-2">
            <input type="checkbox" className="mt-1" checked={importing} onChange={(e) => setImporting(e.target.checked)} />
            <span>
              Show it under Transactions
              <span className="block text-xs text-muted">So you can import what the {kind.subtype === 'bank' ? 'bank' : 'card'} reports and match it.</span>
            </span>
          </label>
        )}
        <ErrorNote error={save.error} />
        <Button variant="primary" type="submit" busy={save.isPending} disabled={!name.trim() || (!account && !code.trim())}>
          {account ? 'Save' : 'Add account'}
        </Button>
      </form>
    </SidePanel>
  )
}

export function Accounts({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [editing, setEditing] = useState<Account | 'new' | null>(null)
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const balances = useQuery({ queryKey: ['trial-balance', company.id], queryFn: () => api<TrialBalanceRow[]>(`/companies/${company.id}/trial-balance`) })
  const setActive = (account: Account, on: boolean) => api<Account>(`/accounts/${account.id}`, { method: 'POST', body: { is_active: on } }).finally(refresh)
  const toggle = useMutation({
    mutationFn: (account: Account) => setActive(account, !account.is_active),
    onSuccess: (_, account) => notify(`${account.name} is turned ${account.is_active ? 'off' : 'on'}.`, () => setActive(account, account.is_active)),
  })
  const balanceOf = new Map((balances.data ?? []).map((b) => [b.account_id, b.balance_cents]))
  const list = accounts.data ?? []

  return (
    <div className="max-w-4xl">
      <PageTitle
        title="Accounts"
        help={
          <>
            <p>Balances are shown the way each kind of account normally carries them, so a negative one is worth a look.</p>
            <p>An account that is turned off keeps its history and takes no new entries.</p>
          </>
        }
      >
        <Button icon={Plus} onClick={() => setEditing('new')}>
          Add account
        </Button>
      </PageTitle>
      <ErrorNote error={accounts.error ?? balances.error ?? toggle.error} />
      {editing && <AccountForm key={editing === 'new' ? 'new' : editing.id} company={company} account={editing === 'new' ? undefined : editing} accounts={list} close={() => setEditing(null)} />}
      {accounts.isPending ? (
        <Loading rows={12} />
      ) : list.length === 0 ? (
        <Empty icon={ListTree}>No accounts yet. Add one, or have an assistant propose them from your old books.</Empty>
      ) : (
        <Table cols={['w-16', '', 'w-36', 'w-12']}>
          {TYPES.map((t) => {
            const rows = list.filter((a) => a.type === t.type)
            if (rows.length === 0) return null
            const shown = (cents: number) => (t.creditNormal ? -cents : cents)
            const total = rows.reduce((sum, a) => sum + (balanceOf.get(a.id) ?? 0), 0)
            return (
              <Fragment key={t.type}>
                <tr>
                  <th scope="colgroup" colSpan={2} className="border-b border-line pt-6 pb-1.5 text-left font-semibold">
                    {t.label}
                  </th>
                  <td className="num border-b border-line px-2 pt-6 pb-1.5 text-right font-semibold">{money(shown(total) || 0)}</td>
                  <td className="border-b border-line" />
                </tr>
                {rows.map((a) => {
                  const balance = balanceOf.get(a.id) ?? 0
                  return (
                    <Row key={a.id} open={() => go(`/accounts/${a.id}`)}>
                      <Td className="num w-16 text-muted">{a.code}</Td>
                      <Td>
                        <span className={cx('flex items-center gap-2', !a.is_active && 'text-muted')}>
                          <span className="truncate">{a.name}</span>
                          {a.subtype && <span className="shrink-0 text-xs text-muted">{kindOf(a.type, a.subtype).label}</span>}
                          {!a.is_active && <Badge>Off</Badge>}
                        </span>
                      </Td>
                      <Td right className={cx('w-36', shown(balance) < 0 && 'text-bad')}>
                        {balance === 0 ? <span className="text-ink/30">–</span> : money(shown(balance))}
                      </Td>
                      <Td right className="w-12 !py-0.5">
                        <Menu
                          icon={Ellipsis}
                          label={`Actions for ${a.name}`}
                          items={[
                            { icon: Pencil, label: 'Edit', onSelect: () => setEditing(a) },
                            { icon: Power, label: a.is_active ? 'Turn off' : 'Turn on', onSelect: () => toggle.mutate(a) },
                          ]}
                        />
                      </Td>
                    </Row>
                  )
                })}
              </Fragment>
            )
          })}
        </Table>
      )}
    </div>
  )
}
