import { useMutation, useQuery } from '@tanstack/react-query'
import { FileDown } from 'lucide-react'
import { useState } from 'react'
import { useBooksFolder } from './booksfolder'
import { api, downloadExport, type Company, type ExportSummary } from './api'
import { count, fileSize, period } from './format'
import { askWhere, saveTo } from './saving'
import { useNotify } from './undo'
import { Button, ErrorNote, Facts, Field, Input, Loading, Segmented, SidePanel, Switch } from './ui'

/** Saves a period of the books as one zip: a workbook, a file for QuickBooks, and the supporting files. */
export function ExportPanel({ company, from: first, to: last, close }: { company: Company; from: string; to: string; close: () => void }) {
  const notify = useNotify()
  const [from, setFrom] = useState(first)
  const [to, setTo] = useState(last)
  const [span, setSpan] = useState<'period' | 'everything'>('period')
  const [files, setFiles] = useState(true)
  const folder = useBooksFolder()
  const desktop = folder.data?.desktop ?? false
  const everything = span === 'everything'
  const dates = new URLSearchParams(everything ? { everything: 'true' } : Object.entries({ from, to }).filter(([, v]) => v))
  const preview = useQuery({
    queryKey: ['export-preview', company.id, dates.toString()],
    queryFn: () => api<ExportSummary>(`/companies/${company.id}/export/preview?${dates}`),
    retry: false,
  })
  const p = preview.error ? undefined : preview.data
  const save = useMutation({
    mutationFn: async (): Promise<{ path: string | null; told?: string }> => {
      const query = new URLSearchParams([...dates, ['files', String(files)]])
      if (desktop) return api<{ path: string | null }>(`/companies/${company.id}/export/save?${query}`, { method: 'POST' })
      const filename = `${company.name.replace(/[<>:"/\\|?*]+/g, ' ').trim()} ${everything ? 'all books' : 'books'} ${p!.from} to ${p!.to}.zip`
      const target = await askWhere(filename)
      if (target === null) return { path: null }
      const blob = await downloadExport(company.id, query)
      return { path: null, told: (await saveTo(target, blob, filename)) ? 'Export saved' : 'Export saved to your downloads' }
    },
    onSuccess: ({ path, told }) => {
      if (path) notify(`Export saved to ${path}`, undefined, { label: 'Show in folder', run: () => api('/folder/reveal', { method: 'POST', body: { what: 'export' } }) })
      else if (told) notify(told)
      // Nothing was chosen, so the panel stays for another try.
      else return
      close()
    },
  })
  return (
    <SidePanel
      title="Export the books"
      close={close}
      footer={
        <Button variant="primary" icon={FileDown} busy={save.isPending} disabled={!p || !folder.data || p.entries + p.documents === 0} onClick={() => save.mutate()}>
          Export…
        </Button>
      }
    >
      <div>
        <Segmented
          label="What to export"
          value={span}
          onChange={setSpan}
          options={[
            { value: 'period', label: 'A period' },
            { value: 'everything', label: 'Everything' },
          ]}
        />
      </div>
      {everything ? (
        <p className="text-muted">All dates, and every document kept, also those that belong to no transaction or were set aside.</p>
      ) : (
        <div className="grid grid-cols-2 gap-3">
          <Field label="From">
            <Input type="date" value={from} max={to || undefined} onChange={(e) => setFrom(e.target.value)} />
          </Field>
          <Field label="To">
            <Input type="date" value={to} min={from || undefined} onChange={(e) => setTo(e.target.value)} />
          </Field>
        </div>
      )}
      <div className="flex items-center justify-between gap-3">
        <div>
          <div className="font-medium">Supporting files</div>
          <div className="text-muted">In folders by year, month and vendor</div>
        </div>
        <Switch checked={files} onChange={setFiles} label="Include supporting files" />
      </div>
      <ErrorNote error={preview.error ?? save.error} />
      {p ? (
        <Facts
          items={[
            ['Period', period(p.from, p.to)],
            ['Entries', count(p.entries, 'entry', 'entries')],
            ['Files', files && (p.documents > 0 ? `${count(p.documents, 'file')}, ${fileSize(p.document_bytes)}` : 'None')],
            ['Not in books', p.unposted_lines > 0 && <span className="text-warn">{count(p.unposted_lines, 'bank line')}</span>],
            ['No document', p.missing_documents > 0 && <span className="text-warn">{count(p.missing_documents, 'entry', 'entries')}</span>],
          ]}
        />
      ) : (
        !preview.error && <Loading rows={3} />
      )}
      <p className="text-muted">One zip. Open the Excel workbook in it for the full data, with links to the files. The CSV in its Import folder is only for QuickBooks Online, which takes just the journal.</p>
    </SidePanel>
  )
}
