import type { Account, AccountSubtype, AccountType } from './api'

/** The kinds of account to choose from. `type` is where one is reported, `subtype` what it holds. */
export type Kind = { id: string; type: AccountType; subtype: AccountSubtype | null; label: string; example: string; from: number }

export const KINDS: Kind[] = [
  { id: 'bank', type: 'asset', subtype: 'bank', label: 'Bank', example: '1010', from: 1000 },
  { id: 'credit_card', type: 'liability', subtype: 'credit_card', label: 'Credit card', example: '2110', from: 2100 },
  { id: 'asset', type: 'asset', subtype: null, label: 'Other asset', example: '1300', from: 1200 },
  { id: 'liability', type: 'liability', subtype: null, label: 'Other liability', example: '2200', from: 2200 },
  { id: 'equity', type: 'equity', subtype: null, label: 'Equity', example: '3400', from: 3000 },
  { id: 'income', type: 'income', subtype: null, label: 'Income', example: '4100', from: 4000 },
  { id: 'expense', type: 'expense', subtype: null, label: 'Expense', example: '6050', from: 6000 },
]

export const kindOf = (type: AccountType, subtype?: AccountSubtype | null) => KINDS.find((k) => k.type === type && k.subtype === (subtype ?? null)) ?? KINDS.find((k) => k.type === type)!

export const kindLabel = (type: AccountType, subtype?: AccountSubtype | null) => (subtype || !['asset', 'liability'].includes(type) ? kindOf(type, subtype).label : type === 'asset' ? 'Asset' : 'Liability')

/** The next code nobody uses, in tens as the starter chart counts. */
export function freeCode(accounts: Account[], kind: Kind): string {
  const used = new Set(accounts.map((a) => a.code))
  let code = kind.from
  while (used.has(String(code))) code += 10
  return String(code)
}

/** The kinds of account in the order of the reports. `creditNormal` ones are shown with their sign turned round. */
export const TYPES: { type: AccountType; label: string; creditNormal: boolean }[] = [
  { type: 'asset', label: 'Assets', creditNormal: false },
  { type: 'liability', label: 'Liabilities', creditNormal: true },
  { type: 'equity', label: 'Equity', creditNormal: true },
  { type: 'income', label: 'Income', creditNormal: true },
  { type: 'expense', label: 'Expenses', creditNormal: false },
]
