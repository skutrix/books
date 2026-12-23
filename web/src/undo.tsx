import { X } from 'lucide-react'
import { createContext, useCallback, useContext, useEffect, useRef, useState, type ReactNode } from 'react'

/** Something else to do about it than take it back, such as showing where a file went. */
type Next = { label: string; run: () => Promise<unknown> }
type Offer = { text: string; undo?: () => Promise<unknown>; next?: Next }

const NotifyContext = createContext<(text: string, undo?: () => Promise<unknown>, next?: Next) => void>(() => {})

/** How long a message stays, in milliseconds: longer when the change can be taken back from it. */
const SHOWN_FOR = 7_000
const OFFERED_FOR = 30_000

/** Says what was just done, and offers to take it back when `undo` is given: `notify('Unlinked …', () => linkAgain())`. */
export const useNotify = () => useContext(NotifyContext)

/** Shows the last message at the foot of the window. */
export function UndoProvider({ children }: { children: ReactNode }) {
  const [offer, setOffer] = useState<Offer | null>(null)
  const [state, setState] = useState<'idle' | 'working' | 'failed'>('idle')
  const [problem, setProblem] = useState('')
  const timer = useRef<number | undefined>(undefined)
  const show = useCallback((text: string, undo?: () => Promise<unknown>, next?: Next) => {
    window.clearTimeout(timer.current)
    setOffer({ text, undo, next })
    setState('idle')
    timer.current = window.setTimeout(() => setOffer(null), undo || next ? OFFERED_FOR : SHOWN_FOR)
  }, [])
  useEffect(() => () => window.clearTimeout(timer.current), [])
  const undo = offer?.undo
  return (
    <NotifyContext.Provider value={show}>
      {children}
      {offer && (
        <div
          role="status"
          className="fixed bottom-5 left-1/2 z-50 flex w-max max-w-[min(36rem,calc(100vw-2rem))] -translate-x-1/2 items-center gap-3 rounded-lg bg-ink py-2 pr-2 pl-4 text-white shadow-[0_8px_24px_-6px_rgb(23_33_29/0.4)]"
        >
          <span className="min-w-0 break-words">{state === 'failed' ? `Could not undo: ${problem}` : offer.text}</span>
          {undo && state !== 'failed' && (
            <button
              type="button"
              disabled={state === 'working'}
              className="h-7 shrink-0 rounded-md px-2 font-semibold text-[#a9dcc5] hover:bg-white/10 focus-visible:outline-white disabled:opacity-60"
              onClick={() => {
                window.clearTimeout(timer.current)
                setState('working')
                undo().then(
                  () => setOffer(null),
                  (e: unknown) => {
                    setProblem(e instanceof Error ? e.message : String(e))
                    setState('failed')
                  },
                )
              }}
            >
              {state === 'working' ? 'Undoing…' : 'Undo'}
            </button>
          )}
          {offer.next && (
            <button type="button" className="h-7 shrink-0 rounded-md px-2 font-semibold text-[#a9dcc5] hover:bg-white/10 focus-visible:outline-white" onClick={() => void offer.next?.run().catch(() => {})}>
              {offer.next.label}
            </button>
          )}
          <button type="button" aria-label="Dismiss" title="Dismiss" className="inline-flex size-7 shrink-0 items-center justify-center rounded-md text-white/70 hover:bg-white/10 hover:text-white focus-visible:outline-white" onClick={() => setOffer(null)}>
            <X size={15} aria-hidden />
          </button>
        </div>
      )}
    </NotifyContext.Provider>
  )
}
