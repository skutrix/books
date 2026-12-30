import { useMutation } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type JournalEntry, type ProposalDetail } from './api'
import { day } from './format'
import { useRefresh } from './refresh'
import { Button, ErrorNote, Input } from './ui'

/** Cancels a posted entry with an opposite one. The owner's reversal posts at once. */
export function Reverse({ entry, close }: { entry: Pick<JournalEntry, 'id' | 'entry_date'>; close: () => void }) {
  const refresh = useRefresh()
  const [reason, setReason] = useState('')
  const reverse = useMutation({
    mutationFn: async () => {
      const proposed = await api<ProposalDetail>(`/journal/${entry.id}/reverse`, { method: 'POST', body: { rationale: reason } })
      return api<ProposalDetail>(`/proposals/${proposed.id}/approve`, { method: 'POST', body: { note: reason } })
    },
    onSuccess: close,
    onSettled: refresh,
  })
  return (
    <form
      className="space-y-3 rounded-lg bg-paper p-4"
      onSubmit={(e) => {
        e.preventDefault()
        reverse.mutate()
      }}
    >
      <div>
        <h2 className="font-semibold">Reverse this entry</h2>
        <p className="text-muted">Posts an opposite entry dated {day(entry.entry_date)}, so the two cancel out. Both stay in the ledger.</p>
      </div>
      <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why this entry should not exist" aria-label="Reason for reversing" autoFocus />
      <ErrorNote error={reverse.error} />
      <div className="flex gap-2">
        <Button variant="danger" type="submit" busy={reverse.isPending} disabled={!reason.trim()}>
          Reverse
        </Button>
        <Button variant="ghost" onClick={close}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
