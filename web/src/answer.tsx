import { useId } from 'react'
import type { Account, ProposalDetail } from './api'
import { AccountPicker } from './combobox'
import { cx, Prose, Section } from './ui'

/** One way to answer. `account` is set when it posts to another account than the proposed one. */
export type Answer = { key: string; label: string; detail?: string; does: 'approve' | 'answer'; choice?: number; account?: number; sendsBack?: boolean }

export const OTHER_ACCOUNT = 'account'
export const OWN_WORDS = 'words'

const named = (a: Account | undefined) => (a ? `${a.code} ${a.name}` : '')

/** The accounts a bank line can be booked to instead: any that is in use, except the bank's own. */
function alternatives(p: ProposalDetail, accounts: Account[]) {
  if (p.category_account_id === null) return []
  const taken = new Set((p.payload.lines ?? []).map((l) => l.account_id))
  return accounts.filter((a) => a.is_active && !taken.has(a.id))
}

/**
 * What the owner can answer. The reviewer's own choices come first. A question asked without any still gets
 * the proposed account and those its text names, since reviewers name accounts by code and name.
 */
export function answers(p: ProposalDetail, accounts: Account[]): Answer[] {
  const byId = new Map(accounts.map((a) => [a.id, a]))
  const proposed = named(byId.get(p.category_account_id ?? 0))
  const list: Answer[] = (p.choices ?? []).map((c, i) => {
    const to = c.send_back ? '' : named(byId.get(c.account_id ?? p.category_account_id ?? 0))
    return {
      key: `choice-${i}`,
      label: c.label,
      detail: c.send_back ? 'Goes back to the assistants. Nothing is posted yet.' : to && !c.label.includes(to) ? `Posts to ${to}` : undefined,
      does: 'answer',
      choice: i,
      account: c.account_id ?? undefined,
      sendsBack: c.send_back,
    }
  })
  if (!list.some((a) => !a.sendsBack && a.account === undefined)) {
    list.push(proposed ? { key: 'proposed', label: proposed, detail: 'As proposed', does: 'approve' } : { key: 'proposed', label: p.kind === 'statement_reading' ? 'It is right, import these lines' : 'Yes, post it as proposed', does: 'approve' })
  }
  if (!p.choices?.length && p.review_note) {
    for (const a of alternatives(p, accounts)) if (p.review_note.includes(named(a))) list.push({ key: `account-${a.id}`, label: named(a), detail: 'Instead of the proposed account', does: 'answer', account: a.id })
  }
  if (alternatives(p, accounts).length > 0) list.push({ key: OTHER_ACCOUNT, label: 'Another account', does: 'answer' })
  list.push({ key: OWN_WORDS, label: 'Answer in my own words', detail: 'Goes back to the assistants. Nothing is posted yet.', does: 'answer', sendsBack: true })
  return list
}

/** The reviewer's question and the ways to answer it. */
export function QuestionForm({ p, accounts, options, picked, pick, other, setOther }: { p: ProposalDetail; accounts: Account[]; options: Answer[]; picked: string | null; pick: (key: string) => void; other: number | null; setOther: (id: number | null) => void }) {
  const name = useId()
  return (
    <Section title={p.question ?? 'The reviewer asks'}>
      {p.review_note && <Prose text={p.review_note} />}
      <fieldset className="mt-3 divide-y divide-line overflow-hidden rounded-md border border-line">
        <legend className="sr-only">Your answer</legend>
        {options.map((o) => (
          <div key={o.key} className={cx('transition-colors', picked === o.key ? 'bg-accent-soft' : 'hover:bg-paper')}>
            <label className="flex cursor-pointer items-start gap-2.5 px-3 py-2">
              <input type="radio" name={name} className="mt-1 shrink-0" checked={picked === o.key} onChange={() => pick(o.key)} />
              <span className="min-w-0">
                <span className="block font-medium break-words">{o.label}</span>
                {o.detail && <span className="block text-xs text-muted">{o.detail}</span>}
              </span>
            </label>
            {o.key === OTHER_ACCOUNT && picked === o.key && (
              <div className="pr-3 pb-3 pl-8.5">
                <AccountPicker label="Account" accounts={alternatives(p, accounts)} value={other} onPick={setOther} autoFocus />
              </div>
            )}
          </div>
        ))}
      </fieldset>
    </Section>
  )
}
