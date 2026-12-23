import { useMutation, useQuery } from '@tanstack/react-query'
import { ExternalLink, FileText, Unlink, Upload } from 'lucide-react'
import { useRef } from 'react'
import { api, KIND_LABELS, money, openDocument, uploadDocument, type DocumentInfo, type EvidenceTarget } from './api'
import { Combobox } from './combobox'
import { day, plainAmount } from './format'
import { useRefresh } from './refresh'
import { go } from './router'
import { Button, ErrorNote, IconButton } from './ui'
import { useNotify } from './undo'

/** What a document is, in a few words. */
export function documentName(d: DocumentInfo): string {
  return d.title || [d.counterparty, d.kind !== 'other' ? (KIND_LABELS[d.kind] ?? d.kind).toLowerCase() : ''].filter(Boolean).join(' ') || d.filename
}

const queryOf = (target: EvidenceTarget) => ('entry_id' in target ? `entry_id=${target.entry_id}` : `bank_transaction_id=${target.bank_transaction_id}`)

export const DOCUMENT_FILES = '.pdf,.docx,.png,.jpg,.jpeg,.gif,.webp,.tif,.tiff,.heic,.txt,.csv'

/** The documents that support one record, with ways to add one: upload a file, or pick one already kept. */
export function Evidence({ companyId, target }: { companyId: number; target: EvidenceTarget }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const fileInput = useRef<HTMLInputElement>(null)
  const evidence = useQuery({
    queryKey: ['evidence', companyId, queryOf(target)],
    queryFn: () => api<DocumentInfo[]>(`/companies/${companyId}/evidence?${queryOf(target)}`),
  })
  const unattached = useQuery({
    queryKey: ['documents', companyId, 'unattached'],
    queryFn: () => api<DocumentInfo[]>(`/companies/${companyId}/documents?unattached=true`),
  })
  const upload = useMutation({
    mutationFn: async (files: File[]) => {
      for (const file of files) {
        const outcome = await uploadDocument(companyId, file, target)
        if (outcome.result === 'rejected') throw new Error(`${outcome.filename} was not kept: ${outcome.reason}`)
      }
    },
    onSettled: () => {
      if (fileInput.current) fileInput.current.value = ''
      refresh()
    },
  })
  const link = (id: number) => api(`/companies/${companyId}/documents/${id}/attach`, { method: 'POST', body: { ...target, note: 'Attached by the owner' } })
  const unlink = (id: number, note: string) => api(`/companies/${companyId}/documents/${id}/detach`, { method: 'POST', body: { ...target, note } })
  const attach = useMutation({
    mutationFn: (d: DocumentInfo) => link(d.id),
    onSuccess: (_, d) => notify(`Attached “${documentName(d)}”.`, () => unlink(d.id, 'Attached by mistake').finally(refresh)),
    onSettled: refresh,
  })
  const detach = useMutation({
    mutationFn: (d: DocumentInfo) => unlink(d.id, 'Taken off by the owner'),
    onSuccess: (_, d) => notify(`Took off “${documentName(d)}”. The document is kept.`, () => link(d.id).finally(refresh)),
    onSettled: refresh,
  })
  const view = useMutation({ mutationFn: (id: number) => openDocument(companyId, id) })
  const documents = evidence.data ?? []
  const kept = (unattached.data ?? []).filter((d) => d.state !== 'set_aside')

  return (
    <div className="space-y-2">
      {documents.length > 0 && (
        <ul>
          {documents.map((d) => (
            <li key={d.id} className="flex items-center gap-1 border-b border-line py-1.5">
              <button type="button" title="View the file" className="flex min-w-0 flex-1 items-center gap-2.5 rounded text-left hover:text-accent" onClick={() => view.mutate(d.id)}>
                <FileText size={16} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />
                <span className="min-w-0">
                  <span className="block truncate font-medium">{documentName(d)}</span>
                  <span className="block truncate text-xs text-muted">{[day(d.document_date), d.amount_cents !== null && money(d.amount_cents)].filter(Boolean).join(' · ') || d.filename}</span>
                </span>
              </button>
              <IconButton icon={Unlink} label="Take it off this record" busy={detach.isPending && detach.variables.id === d.id} disabled={detach.isPending} onClick={() => detach.mutate(d)} />
              <IconButton icon={ExternalLink} label="Open the document's page" onClick={() => go(`/documents/${d.id}`)} />
            </li>
          ))}
        </ul>
      )}
      <div className="flex flex-wrap items-center gap-2">
        <input
          ref={fileInput}
          type="file"
          multiple
          accept={DOCUMENT_FILES}
          className="hidden"
          onChange={(e) => {
            const files = Array.from(e.target.files ?? [])
            if (files.length > 0) upload.mutate(files)
          }}
        />
        <Button icon={Upload} busy={upload.isPending} onClick={() => fileInput.current?.click()}>
          Upload
        </Button>
        {kept.length > 0 && (
          <Combobox
            className="min-w-40 flex-1"
            align="end"
            placeholder={attach.isPending ? 'Attaching…' : 'or pick a kept one…'}
            searchPlaceholder="Name, amount or date"
            empty="No unattached document matches."
            disabled={attach.isPending}
            options={kept.map((d) => ({
              value: String(d.id),
              label: documentName(d),
              detail: [day(d.document_date), d.amount_cents !== null && money(d.amount_cents)].filter(Boolean).join(' · ') || d.filename,
              search: [d.counterparty, d.filename, KIND_LABELS[d.kind], d.document_date, d.amount_cents !== null && plainAmount(d.amount_cents)].filter(Boolean).join(' '),
            }))}
            onPick={(id) => attach.mutate(kept.find((d) => d.id === Number(id))!)}
          />
        )}
      </div>
      <ErrorNote error={evidence.error ?? upload.error ?? attach.error ?? detach.error ?? view.error} />
    </div>
  )
}
