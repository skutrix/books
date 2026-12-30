import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { api, type Account, type Company, type JournalEntry } from '../api'
import { EntryLines, useEntryLines } from '../entrylines'
import { day, today } from '../format'
import { useRefresh } from '../refresh'
import { go, goBack } from '../router'
import { useNotify } from '../undo'
import { Button, ErrorNote, Field, Input, Loading, PageTitle } from '../ui'

/** An entry the owner writes by hand, for what no bank line shows. It posts at once. */
export function NewEntry({ company }: { company: Company }) {
  const refresh = useRefresh()
  const notify = useNotify()
  const [date, setDate] = useState(today())
  const [memo, setMemo] = useState('')
  const [reason, setReason] = useState('')
  const entry = useEntryLines()
  const accounts = useQuery({ queryKey: ['accounts', company.id], queryFn: () => api<Account[]>(`/companies/${company.id}/accounts`) })
  const post = useMutation({
    mutationFn: () => api<{ entry: JournalEntry }>(`/companies/${company.id}/journal`, { method: 'POST', body: { entry_date: date, memo: memo.trim(), reason, lines: entry.ready } }),
    onSuccess: (posted) => {
      refresh()
      notify(`Posted entry #${posted.entry.seq}.`)
      go(`/journal/${posted.entry.id}`, true)
    },
  })
  const locked = company.locked_through !== null && date !== '' && date <= company.locked_through
  return (
    <div className="max-w-4xl">
      <PageTitle
        title="New journal entry"
        back={() => goBack('/journal')}
        help={
          <>
            <p>For what no bank line shows, such as wear on equipment, or moving an amount from one account to another.</p>
            <p>A debit adds to what the business owns and to its expenses. A credit adds to what it owes, to its equity and to its income. The two sides must come to the same total.</p>
            <p>A payment that is under Transactions is booked there, so that it is not counted twice.</p>
          </>
        }
      />
      <ErrorNote error={accounts.error} />
      {accounts.isPending && <Loading />}
      {accounts.data && (
        <form
          className="space-y-4"
          onSubmit={(e) => {
            e.preventDefault()
            post.mutate()
          }}
        >
          <div className="grid grid-cols-[9rem_1fr] gap-3">
            <Field label="Date">
              <Input type="date" value={date} onChange={(e) => setDate(e.target.value)} aria-invalid={locked} required />
            </Field>
            <Field label="Memo">
              <Input value={memo} onChange={(e) => setMemo(e.target.value)} placeholder="Wear on equipment in 2026" />
            </Field>
          </div>
          {locked && (
            <p role="status" className="text-bad">
              The books are locked through {day(company.locked_through)}. Choose a later date.
            </p>
          )}
          <EntryLines entry={entry} accounts={accounts.data} />
          <Field label="Reason" hint="Kept with the entry, for whoever checks the books later.">
            <Input value={reason} onChange={(e) => setReason(e.target.value)} placeholder="Why this entry is needed" />
          </Field>
          <ErrorNote error={post.error} />
          <div className="flex gap-2">
            <Button variant="primary" type="submit" busy={post.isPending} disabled={!entry.ready || !date || locked || !memo.trim() || !reason.trim()}>
              Post entry
            </Button>
            <Button variant="ghost" onClick={() => goBack('/journal')}>
              Cancel
            </Button>
          </div>
        </form>
      )}
    </div>
  )
}
