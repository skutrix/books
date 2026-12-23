import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type Company, type DocumentInfo } from './api'
import { count } from './format'
import { useRefresh } from './refresh'
import { useNotify } from './undo'
import { Button, ErrorNote, Field, Input, Notice, SidePanel } from './ui'

/** The address a document was mailed from. Its source reads: mailbox: "subject" from Name <address>. */
export function mailedFrom(d: DocumentInfo): string | null {
  if (d.source !== 'email') return null
  const sender = d.source_detail.slice(d.source_detail.lastIndexOf('" from ') + 7)
  const address = (/<([^<>\s]+@[^<>\s]+)>\s*$/.exec(sender)?.[1] ?? sender).trim().toLowerCase()
  return /^[^\s@]+@[^\s@]+$/.test(address) ? address : null
}

/** Deletes documents for good and, for those that came by email, offers to take nothing more from the same senders. */
export function DeletePanel({ company, documents, close, done }: { company: Company; documents: DocumentInfo[]; close: () => void; done: () => void }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [reason, setReason] = useState('')
  const [ignored, setIgnored] = useState<string[]>([])
  const senders = new Map<string, number>()
  for (const d of documents) {
    const from = mailedFrom(d)
    if (from) senders.set(from, (senders.get(from) ?? 0) + 1)
  }
  const supporting = documents.filter((d) => d.attached_to > 0).length
  const erase = useMutation({
    mutationFn: async () => {
      for (const sender of ignored) await api(`/companies/${company.id}/mail-ignores`, { method: 'POST', body: { sender } })
      return api<{ deleted: number; left: { id: number; reason: string }[] }>(`/companies/${company.id}/documents/delete`, { method: 'POST', body: { ids: documents.map((d) => d.id), note: reason } })
    },
    onSuccess: ({ deleted, left }) => {
      if (deleted > 0) notify(`${count(deleted, 'document')} deleted.`)
      if (left.length === 0) done()
    },
    onSettled: refresh,
  })
  const left = erase.data?.left ?? []
  return (
    <SidePanel title={`Delete ${count(documents.length, 'document')}`} close={close}>
      <p className="text-muted">The files and their text are removed for good. Your reason and what each one was stay on record, and the same files are not taken from email again.</p>
      {supporting > 0 && <Notice>{supporting === 1 ? 'One of them supports a record' : `${supporting} of them support records`} in the books, which will be left without it.</Notice>}
      <form
        className="space-y-5"
        onSubmit={(e) => {
          e.preventDefault()
          erase.mutate()
        }}
      >
        <Field label="Why">
          <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Test invoices, not the company’s" autoFocus />
        </Field>
        {senders.size > 0 && (
          <fieldset>
            <legend className="font-medium">Take nothing more from</legend>
            <p className="mb-2 text-muted">Leave a sender off if it also sends real bills. Undo this in Settings, Connections, Email.</p>
            <ul className="border-t border-line">
              {[...senders]
                .sort((a, b) => b[1] - a[1])
                .map(([sender, n]) => (
                  <li key={sender} className="border-b border-line">
                    <label className="flex items-center gap-2 py-2">
                      <input type="checkbox" checked={ignored.includes(sender)} onChange={(e) => setIgnored(e.target.checked ? [...ignored, sender] : ignored.filter((s) => s !== sender))} />
                      <span className="min-w-0 flex-1 truncate" title={sender}>
                        {sender}
                      </span>
                      <span className="num text-muted">{n}</span>
                    </label>
                  </li>
                ))}
            </ul>
          </fieldset>
        )}
        <ErrorNote error={erase.error} />
        {left.length > 0 && <Notice tone="bad">{left.map((l) => `#${l.id} was not deleted: ${l.reason}`).join('; ')}</Notice>}
        <div className="flex gap-2">
          <Button variant="danger" type="submit" busy={erase.isPending} disabled={!reason.trim() || erase.isSuccess}>
            Delete for good
          </Button>
          <Button variant="ghost" onClick={left.length > 0 ? done : close}>
            {left.length > 0 ? 'Close' : 'Cancel'}
          </Button>
        </div>
      </form>
    </SidePanel>
  )
}
