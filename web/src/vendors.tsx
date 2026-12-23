import { useQuery } from '@tanstack/react-query'
import { api, type Company, type Vendors, type VendorService } from './api'
import { Combobox } from './combobox'
import { count } from './format'

export function useVendors(company: Company) {
  return useQuery({ queryKey: ['vendors', company.id], queryFn: () => api<Vendors>(`/companies/${company.id}/vendors`) })
}

/** The services a vendor's documents can come from, each describing its own credentials. */
export function useVendorServices() {
  return useQuery({ queryKey: ['sources', 'vendors'], queryFn: () => api<VendorService[]>('/vendor-services'), staleTime: Infinity })
}

/** Picks who was paid: a vendor from the list, or any other name typed into it. */
export function PayeePicker({ company, value, onPick, none, disabled }: { company: Company; value: string; onPick: (name: string, accountId: number | null) => void; none?: string; disabled?: boolean }) {
  const vendors = useVendors(company).data?.vendors ?? []
  const known = vendors.some((v) => v.name === value)
  return (
    <Combobox
      options={[
        ...(none ? [{ value: 'none', label: none }] : []),
        ...(value && !known ? [{ value: `name:${value}`, label: value }] : []),
        ...vendors.map((v) => ({ value: `name:${v.name}`, label: v.name, search: v.names.join(' '), detail: v.entries > 0 ? count(v.entries, 'expense') : undefined })),
      ]}
      value={value ? `name:${value}` : undefined}
      onPick={(picked) => {
        const name = picked === 'none' ? '' : picked.slice('name:'.length)
        onPick(name, vendors.find((v) => v.name === name)?.account_id ?? null)
      }}
      onType={(typed) => onPick(typed, null)}
      label="Vendor or payee"
      placeholder="Choose a vendor or type a name"
      searchPlaceholder="Vendor or another name"
      empty="Type a name to use it."
      disabled={disabled}
    />
  )
}
