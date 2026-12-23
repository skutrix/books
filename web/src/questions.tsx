import { useMutation, useQuery } from '@tanstack/react-query'
import { X } from 'lucide-react'
import { useState } from 'react'
import { api, type Question } from './api'
import { useRefresh } from './refresh'
import { go, usePath } from './router'
import { Button, cx, ErrorNote, IconButton, Input } from './ui'

export function useQuestions(): Question[] {
  return useQuery({ queryKey: ['questions'], queryFn: () => api<Question[]>('/questions') }).data ?? []
}

/** Something an assistant is waiting for. Its answer goes back to the assistant, which then goes on. */
function QuestionCard({ question: q }: { question: Question }) {
  const refresh = useRefresh()
  const path = usePath()
  const [writing, setWriting] = useState(q.buttons.length === 0 && !q.until)
  const [text, setText] = useState('')
  const answer = useMutation({ mutationFn: (value?: string) => api(`/questions/${q.id}/answer`, { method: 'POST', body: { answer: value } }), onSettled: refresh })
  return (
    <section aria-label={`Question from ${q.by}`} className="space-y-2.5 rounded-lg bg-accent-soft px-3.5 pt-3 pb-3.5">
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          <p className="text-xs text-accent">{q.by} is waiting for you</p>
          <p className="mt-0.5 font-medium break-words">{q.question}</p>
          {q.detail && <p className="mt-1 break-words text-ink/75">{q.detail}</p>}
        </div>
        <IconButton icon={X} label="Close without answering" className="-mt-1 -mr-1.5" onClick={() => answer.mutate(undefined)} />
      </div>
      <div className="flex flex-wrap items-center gap-2">
        {q.buttons.map((label, i) => (
          <Button key={label} variant={i === 0 ? 'primary' : 'secondary'} className="!h-auto min-h-8 max-w-full py-1 text-left !whitespace-normal" disabled={answer.isPending} onClick={() => answer.mutate(label)}>
            {label}
          </Button>
        ))}
        {q.path && q.path.replace(/^\//, '') !== path && <Button onClick={() => go(q.path!)}>Show the page</Button>}
        {!writing && (
          <Button variant="ghost" onClick={() => setWriting(true)}>
            Write an answer…
          </Button>
        )}
      </div>
      {writing && (
        <form
          className="flex gap-2"
          onSubmit={(e) => {
            e.preventDefault()
            if (text.trim()) answer.mutate(text)
          }}
        >
          <Input value={text} onChange={(e) => setText(e.target.value)} aria-label="Your answer" placeholder="Your answer" autoFocus={q.buttons.length > 0} />
          <Button type="submit" variant="primary" busy={answer.isPending} disabled={!text.trim()}>
            Send
          </Button>
        </form>
      )}
      <ErrorNote error={answer.error} />
    </section>
  )
}

export function Questions({ className }: { className?: string }) {
  const questions = useQuestions()
  if (questions.length === 0) return null
  return (
    <div role="status" className={cx('space-y-2', className)}>
      {questions.map((q) => (
        <QuestionCard key={q.id} question={q} />
      ))}
    </div>
  )
}
