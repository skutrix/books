import { useIsMutating, useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { CreditCard, Ellipsis, LoaderCircle, Plus, Settings2, Square, X } from 'lucide-react'
import { lazy, Suspense, useEffect, useRef, useState } from 'react'
import { api, type ChatStatus } from './api'
import { ChatChoices, InstallHelp, paidBy, SAVING_PROVIDER, useChatProvider, useProviders } from './providers'
import { Questions } from './questions'
import { go } from './router'
import { Button, ErrorNote, IconButton, Loading, Menu } from './ui'

const Screen = lazy(() => import('./terminal'))

const WIDTH_KEY = 'skutrix-books.chat.width'
const NARROWEST = 380
const widest = () => Math.min(1100, window.innerWidth - 360)

/** The pane's width, kept from one time to the next. */
function useWidth(): [number, (width: number) => void] {
  const [width, setWidth] = useState(() => Number(localStorage.getItem(WIDTH_KEY)) || 540)
  return [
    width,
    (next) => {
      const fitting = Math.round(Math.max(NARROWEST, Math.min(widest(), next)))
      localStorage.setItem(WIDTH_KEY, String(fitting))
      setWidth(fitting)
    },
  ]
}

function Edge({ width, setWidth }: { width: number; setWidth: (width: number) => void }) {
  const from = useRef<{ x: number; width: number } | null>(null)
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label="Width of the chat"
      aria-valuenow={width}
      aria-valuemin={NARROWEST}
      aria-valuemax={widest()}
      tabIndex={0}
      className="absolute inset-y-0 -left-1 z-10 w-2 cursor-col-resize touch-none transition-colors hover:bg-accent/25 focus-visible:bg-accent/25 focus-visible:outline-none"
      onPointerDown={(e) => {
        e.preventDefault()
        e.currentTarget.setPointerCapture(e.pointerId)
        from.current = { x: e.clientX, width }
      }}
      onPointerMove={(e) => from.current && setWidth(from.current.width + from.current.x - e.clientX)}
      onPointerUp={() => (from.current = null)}
      onKeyDown={(e) => {
        const step = { ArrowLeft: 24, ArrowRight: -24 }[e.key]
        if (step) setWidth(width + step)
      }}
    />
  )
}

/** A chat with the owner's own agent CLI, beside the books. It goes on while the pane is closed. */
export function ChatPane({ open, close }: { open: boolean; close: () => void }) {
  const queryClient = useQueryClient()
  const [width, setWidth] = useWidth()
  const body = useRef<HTMLDivElement>(null)
  const [startedHere, setStartedHere] = useState(0)
  const [choosing, setChoosing] = useState(false)
  const saving = useIsMutating({ mutationKey: SAVING_PROVIDER }) > 0
  const chat = useQuery({ queryKey: ['chat'], queryFn: () => api<ChatStatus>('/chat') })
  const providers = useProviders(open)
  const [provider, choose] = useChatProvider(providers.data)
  const status = chat.data
  const running = status?.state === 'running'
  const shown = (running && providers.data?.find((p) => p.key === status.cli)) || provider
  const resumable = !!provider && !!status?.resumable.includes(provider.key)
  const took = (next: ChatStatus) => queryClient.setQueryData(['chat'], next)
  const start = useMutation({
    mutationFn: async (resume: boolean) => {
      const { roughSize } = await import('./terminal')
      return api<ChatStatus>('/chat/start', { method: 'POST', body: { cli: provider!.key, resume, ...roughSize(body.current) } })
    },
    onSuccess: (next) => {
      setStartedHere(next.number)
      setChoosing(false)
      took(next)
    },
  })
  const stop = useMutation({
    mutationFn: () => api<ChatStatus>('/chat/stop', { method: 'POST' }),
    onSuccess: (next) => {
      took(next)
      // It may have been signed in or out in the chat.
      void queryClient.invalidateQueries({ queryKey: ['providers'] })
    },
  })
  useEffect(() => {
    document.documentElement.toggleAttribute('data-chat', open)
    return () => document.documentElement.removeAttribute('data-chat')
  }, [open])

  if (!open && !running) return null
  return (
    <aside
      aria-label="Chat"
      hidden={!open}
      style={{ width }}
      className="relative flex max-w-full shrink-0 flex-col border-l border-line bg-surface max-split:fixed max-split:inset-y-0 max-split:right-0 max-split:z-40 max-split:shadow-[-12px_0_32px_-12px_rgb(23_33_29/0.25)] [&[hidden]]:hidden"
    >
      <Edge width={width} setWidth={setWidth} />
      <header className="flex h-12 shrink-0 items-center gap-2 border-b border-line pr-2 pl-4">
        <h2 className="min-w-0 flex-1 truncate font-semibold">{shown?.name ?? 'Chat'}</h2>
        {running && (
          <Menu
            icon={Ellipsis}
            label="Chat actions"
            items={[
              { icon: Plus, label: 'New chat', onSelect: () => start.mutate(false) },
              { icon: Square, label: 'End the chat', onSelect: () => stop.mutate() },
              { icon: Settings2, label: 'Assistant and model', onSelect: () => setChoosing(true) },
              { icon: CreditCard, label: 'Billing', onSelect: () => go('/assistants/providers') },
            ]}
          />
        )}
        <IconButton icon={X} label={running ? 'Hide. The chat goes on' : 'Close'} onClick={close} />
      </header>
      <Questions className="max-h-[50%] shrink-0 overflow-auto border-b border-line p-3" />
      {running && choosing && provider && (
        <div className="shrink-0 space-y-3 border-b border-line bg-paper px-4 py-3">
          <ChatChoices provider={provider} providers={providers.data} choose={choose} />
          <div className="flex items-center gap-2">
            <p className="min-w-0 flex-1 text-xs text-muted">Used from the next chat on. To change the model of this one, type /model in it.</p>
            <Button onClick={() => setChoosing(false)}>Done</Button>
          </div>
        </div>
      )}
      {status?.state === 'ended' && (
        <div className="shrink-0 space-y-2 border-b border-line bg-paper px-4 py-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <p className="min-w-0 flex-1 text-muted">The chat has ended.</p>
            {resumable && (
              <Button disabled={start.isPending || saving || !provider} onClick={() => start.mutate(true)}>
                Continue it
              </Button>
            )}
            <Button variant="primary" busy={start.isPending} disabled={saving || !provider} onClick={() => start.mutate(false)}>
              New chat
            </Button>
          </div>
          {provider && <ChatChoices provider={provider} providers={providers.data} choose={choose} />}
          <ErrorNote error={start.error} />
        </div>
      )}
      <div ref={body} className="min-h-0 flex-1">
        {status && status.state !== 'none' ? (
          <div className="h-full py-2 pl-3">
            <Suspense fallback={<Loading rows={3} />}>
              <Screen key={status.number} number={status.number} fresh={status.number === startedHere} onEnd={() => void queryClient.invalidateQueries({ queryKey: ['chat'] })} />
            </Suspense>
          </div>
        ) : (
          <div className="space-y-4 p-4">
            <ErrorNote error={start.error ?? stop.error ?? chat.error ?? providers.error} />
            {providers.isPending && !providers.error ? (
              <p className="flex items-center gap-2 text-muted">
                <LoaderCircle size={15} className="animate-spin" aria-hidden /> Looking for assistants
              </p>
            ) : provider && !provider.status.path ? (
              <>
                <ChatChoices provider={provider} providers={providers.data} choose={choose} />
                <p className="font-medium">{provider.name} was not found on this computer.</p>
                <InstallHelp provider={provider} />
                <div className="flex gap-2">
                  <Button variant="primary" busy={providers.isFetching} onClick={() => void providers.refetch()}>
                    Check again
                  </Button>
                  <Button onClick={() => go('/assistants/providers')}>Choose the program…</Button>
                </div>
              </>
            ) : (
              provider && (
                <>
                  <p>Ask about your books, have something looked up or proposed. It sees what you have open and can show you pages. You approve every change yourself.</p>
                  <ChatChoices provider={provider} providers={providers.data} choose={choose} />
                  <div className="flex flex-wrap gap-2">
                    <Button variant="primary" busy={start.isPending} disabled={saving} onClick={() => start.mutate(false)}>
                      Start a chat
                    </Button>
                    {resumable && (
                      <Button disabled={start.isPending || saving} onClick={() => start.mutate(true)}>
                        Continue the last one
                      </Button>
                    )}
                  </div>
                  {!resumable && provider.key === 'claude' && <p className="text-muted">The first time, {provider.name} asks whether to trust its folder. That is the empty “chat” folder inside your books folder.</p>}
                  <p className="text-xs text-muted">
                    {provider.status.signed_in === false ? `${provider.name} asks you to sign in first. Skutrix Books never sees your sign-in.` : `Paid by ${paidBy(provider)}.`}{' '}
                    <button type="button" className="text-accent hover:underline" onClick={() => go('/assistants/providers')}>
                      Change
                    </button>
                  </p>
                </>
              )
            )}
          </div>
        )}
      </div>
    </aside>
  )
}
