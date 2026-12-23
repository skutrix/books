// What the backend tells the window as it happens: that something changed, or that an assistant wants to show a page.

import { useEffect, useRef, useState } from 'react'
import { api, openStream } from './api'
import { useRefresh } from './refresh'
import { go, usePath } from './router'

type LiveEvent = { type: 'hello' } | { type: 'changed' } | { type: 'open'; path: string; note: string | null; by: string }

export type Shown = { path: string; note: string | null; by: string }

let connected = false

/** How often to ask again. Hardly ever while the backend tells of every change; as before when it cannot be heard. */
export const pollEvery = (ms: number) => () => (connected ? 120_000 : ms)

/** The panel beside the page, and not the chat. */
const DETAILS = 'aside[aria-label="Details"]'

/** True while there is something half done on the page that leaving it would lose. */
function busyTyping(): boolean {
  if (document.querySelector(`${DETAILS} form`)) return true
  const at = document.activeElement
  return at instanceof HTMLElement && at.closest(`main, ${DETAILS}`) !== null && (at instanceof HTMLTextAreaElement || (at instanceof HTMLInputElement && at.value !== ''))
}

/** Listens for as long as the app is open. Returns the page an assistant opened or, when that had to wait, offers. */
export function useLive() {
  const refresh = useRefresh()
  const path = usePath()
  const [shown, setShown] = useState<(Shown & { waiting: boolean }) | null>(null)
  const latest = useRef(path)

  useEffect(() => {
    latest.current = path
    const report = window.setTimeout(() => {
      const title = document.querySelector('main h1')?.textContent ?? ''
      void api('/view', { method: 'POST', body: { path, title } }).catch(() => {})
    }, 500)
    return () => window.clearTimeout(report)
  }, [path])

  useEffect(() => {
    const stop = new AbortController()
    const handle = (event: LiveEvent) => {
      if (event.type !== 'open') {
        void refresh()
        return
      }
      const target = event.path.replace(/^\//, '')
      const waiting = target !== latest.current && busyTyping()
      setShown({ path: target, note: event.note, by: event.by, waiting })
      if (!waiting) go(event.path)
    }
    const listen = async () => {
      while (!stop.signal.aborted) {
        try {
          const text = new TextDecoder()
          let rest = ''
          for await (const piece of await openStream('/events', stop.signal)) {
            connected = true
            const lines = (rest + text.decode(piece, { stream: true })).split('\n')
            rest = lines.pop() ?? ''
            for (const line of lines) if (line) handle(JSON.parse(line) as LiveEvent)
          }
        } catch {
          // The backend is restarting, or gone. Polling goes on meanwhile.
        }
        connected = false
        await new Promise((resolve) => window.setTimeout(resolve, 2000))
      }
    }
    void listen()
    return () => stop.abort()
  }, [refresh])

  // What was said about a page goes with the page.
  const relevant = shown && (shown.waiting || shown.path === path) ? shown : null
  return {
    shown: relevant,
    openShown: () => {
      if (!shown) return
      setShown({ ...shown, waiting: false })
      go(`/${shown.path}`)
    },
    dismissShown: () => setShown(null),
  }
}
