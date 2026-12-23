import { useMutation, useQueryClient } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type Company } from '../api'
import { Button, ErrorNote, Field, Input, Select } from '../ui'

export const ENTITY_TYPES = [
  ['c_corp', 'C corporation'],
  ['s_corp', 'S corporation'],
  ['llc_single', 'Single-member LLC'],
  ['llc_multi', 'Multi-member LLC'],
  ['partnership', 'Partnership'],
  ['sole_prop', 'Sole proprietorship'],
]

export function Setup() {
  const queryClient = useQueryClient()
  const [name, setName] = useState('')
  const [entityType, setEntityType] = useState('c_corp')
  const [taxBasis, setTaxBasis] = useState('cash')
  const [starter, setStarter] = useState(true)
  const create = useMutation({
    mutationFn: () => api<Company>('/companies', { method: 'POST', body: { name, entity_type: entityType, tax_basis: taxBasis, starter_accounts: starter } }),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ['companies'] }),
  })

  return (
    <main className="mx-auto max-w-sm px-6 pt-[14vh]">
      <h1 className="text-lg font-semibold">Set up your company</h1>
      <form
        className="mt-5 space-y-4"
        onSubmit={(e) => {
          e.preventDefault()
          create.mutate()
        }}
      >
        <Field label="Company name">
          <Input value={name} onChange={(e) => setName(e.target.value)} autoFocus />
        </Field>
        <Field label="Entity type">
          <Select value={entityType} onChange={(e) => setEntityType(e.target.value)}>
            {ENTITY_TYPES.map(([value, label]) => (
              <option key={value} value={value}>
                {label}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Accounting method" hint="The one you file taxes under.">
          <Select value={taxBasis} onChange={(e) => setTaxBasis(e.target.value)}>
            <option value="cash">Cash</option>
            <option value="accrual">Accrual</option>
          </Select>
        </Field>
        <label className="flex items-start gap-2">
          <input type="checkbox" className="mt-1" checked={starter} onChange={(e) => setStarter(e.target.checked)} />
          <span>
            Start with standard accounts
            <span className="block text-xs text-muted">Untick to bring your accounts over from other software.</span>
          </span>
        </label>
        <ErrorNote error={create.error} />
        <Button variant="primary" type="submit" busy={create.isPending} disabled={!name.trim()}>
          Create company
        </Button>
      </form>
    </main>
  )
}
