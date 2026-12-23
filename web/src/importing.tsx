import { useMutation } from '@tanstack/react-query'
import { Upload } from 'lucide-react'
import { useRef, useState } from 'react'
import { api, base64Of, type Company, type ImportSummary } from './api'
import { useSource } from './connection'
import { useRefresh } from './refresh'
import { Button, ErrorNote, Facts, SidePanel } from './ui'

/** Brings in a file from a bank or a platform. */
export function ImportPanel({ company, bank, close }: { company: Company; bank: { id: number; name: string; feed: string }; close: () => void }) {
  const refresh = useRefresh()
  const source = useSource(bank.feed)
  const fileInput = useRef<HTMLInputElement>(null)
  const [invertSign, setInvertSign] = useState(false)
  // Platforms hand out reports zipped or in other encodings, so those are sent as they are.
  const platform = bank.feed !== 'bank'
  const run = useMutation({
    mutationFn: async (file: File) =>
      api<ImportSummary>(`/companies/${company.id}/bank-accounts/${bank.id}/import`, {
        method: 'POST',
        body: { filename: file.name, ...(platform ? { content_base64: await base64Of(file) } : { csv_text: await file.text() }), options: { invert_sign: invertSign } },
      }),
    onSettled: () => {
      if (fileInput.current) fileInput.current.value = ''
      refresh()
    },
  })
  return (
    <SidePanel title={`Import a ${source?.file_kind ?? 'CSV file'}`} subtitle={bank.name} close={close}>
      <p className="text-muted">{source?.file_help} Lines already imported are skipped.</p>
      {source?.sign_can_be_inverted && (
        <label className="flex items-center gap-2">
          <input type="checkbox" checked={invertSign} onChange={(e) => setInvertSign(e.target.checked)} />
          Money out is shown as positive
        </label>
      )}
      <input
        ref={fileInput}
        type="file"
        accept={platform ? '.csv,.txt,.zip,.gz,text/csv' : '.csv,text/csv'}
        className="hidden"
        onChange={(e) => {
          const file = e.target.files?.[0]
          if (file) run.mutate(file)
        }}
      />
      <Button variant="primary" icon={Upload} busy={run.isPending} onClick={() => fileInput.current?.click()}>
        Choose file
      </Button>
      <ErrorNote error={run.error} />
      {run.data && (
        <Facts
          items={[
            ['Lines read', run.data.rows_in_file],
            // oxlint-disable-next-line react/jsx-key -- Facts gives each row its key.
            ['New', <strong>{run.data.new_transactions}</strong>],
            ['Imported before', run.data.duplicates_skipped],
            ['Already booked', run.data.matched],
            [platform ? 'Booked' : 'Posted by rules', run.data.auto_posted],
            [platform ? 'For you to decide' : 'To categorize', run.data.uncategorized],
          ]}
        />
      )}
    </SidePanel>
  )
}
