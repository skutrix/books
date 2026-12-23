import { FitAddon } from '@xterm/addon-fit'
import { Terminal } from '@xterm/xterm'
import '@xterm/xterm/css/xterm.css'
import { useEffect, useRef } from 'react'
import { api, openStream, sendText, type ChatStatus } from './api'

const FONT = "'Cascadia Mono', Consolas, 'SF Mono', Menlo, monospace"
const FONT_SIZE = 12.5

/** The app's own colors, with the sixteen a program can ask for dark enough to read on white. */
const THEME = {
  background: '#ffffff',
  foreground: '#17211d',
  cursor: '#1f6b4f',
  cursorAccent: '#ffffff',
  selectionBackground: '#cbe5d8',
  black: '#17211d',
  red: '#a3301f',
  green: '#1f6b4f',
  yellow: '#8f5400',
  blue: '#2a5d9c',
  magenta: '#84408f',
  cyan: '#176a75',
  white: '#5a6761',
  brightBlack: '#5a6761',
  brightRed: '#bb3a27',
  brightGreen: '#257d5d',
  brightYellow: '#a06206',
  brightBlue: '#336fb8',
  brightMagenta: '#984aa5',
  brightCyan: '#1d7c89',
  brightWhite: '#17211d',
}

/** The chat's screen. `fresh` when it was started from here just now, so that nothing on it was seen before. */
export default function Screen({ number, fresh, onEnd }: { number: number; fresh: boolean; onEnd: () => void }) {
  const holder = useRef<HTMLDivElement>(null)
  const isFresh = useRef(fresh)
  const ended = useRef(onEnd)
  useEffect(() => {
    const stop = new AbortController()
    const term = new Terminal({ fontFamily: FONT, fontSize: FONT_SIZE, lineHeight: 1.15, theme: THEME, minimumContrastRatio: 4.5, scrollback: 5000, cursorBlink: true })
    const fit = new FitAddon()
    term.loadAddon(fit)
    term.open(holder.current!)

    // What is typed is sent in order, and what comes while a piece is on its way goes with the next.
    let typed = ''
    let sending = false
    const send = async () => {
      if (sending) return
      sending = true
      while (typed && !stop.signal.aborted) {
        const piece = typed
        typed = ''
        await sendText('/chat/input', piece).catch(() => {})
      }
      sending = false
    }
    const type = (text: string) => {
      typed += text
      void send()
    }
    // A terminal answers questions a program asks it. The ones in what is only drawn again were answered long ago.
    let replaying = true
    term.onData((text) => replaying || type(text))
    term.attachCustomKeyEventHandler((e) => {
      const key = e.key.toLowerCase()
      const mod = (e.ctrlKey || e.metaKey) && !e.altKey
      if (mod && key === 'c' && term.hasSelection()) {
        if (e.type === 'keydown') void navigator.clipboard.writeText(term.getSelection()).then(() => term.clearSelection())
        return false
      }
      // Left to the browser, which then pastes.
      if (mod && key === 'v') return false
      if (e.key === 'Enter' && e.shiftKey) {
        if (e.type === 'keydown') {
          e.preventDefault()
          type('\x1b\r')
        }
        return false
      }
      return true
    })

    const size = () => void api('/chat/size', { method: 'POST', body: { cols: term.cols, rows: term.rows } }).catch(() => {})
    let settle: number | undefined
    const watch = new ResizeObserver(() => {
      // Hidden, it has no size; it keeps the last one.
      if (!holder.current?.offsetWidth) return
      window.clearTimeout(settle)
      settle = window.setTimeout(() => {
        const [cols, rows] = [term.cols, term.rows]
        fit.fit()
        if (term.cols !== cols || term.rows !== rows) size()
      }, 60)
    })

    const follow = async () => {
      const status = await api<ChatStatus>('/chat')
      if (stop.signal.aborted) return
      fit.fit()
      watch.observe(holder.current!)
      size()
      term.focus()
      let seen = status.from
      const known = isFresh.current ? status.from : status.to
      replaying = seen < known
      for await (const piece of await openStream(`/chat/output?from=${status.from}`, stop.signal)) {
        seen += piece.length
        const caughtUp = replaying && seen >= known
        term.write(piece, () => {
          if (caughtUp) replaying = false
        })
      }
      if (!stop.signal.aborted) ended.current()
    }
    follow().catch((e: unknown) => {
      if (!stop.signal.aborted) term.write(`\r\n${e instanceof Error ? e.message : String(e)}\r\n`)
    })
    return () => {
      stop.abort()
      watch.disconnect()
      window.clearTimeout(settle)
      term.dispose()
    }
  }, [number])
  // Escape belongs to the program in here, not to a panel beside it.
  return <div ref={holder} onKeyDown={(e) => e.stopPropagation()} className="h-full w-full overflow-hidden" />
}

/** How many characters fit in a space, near enough to start with; the terminal then measures for itself. */
export function roughSize(el: HTMLElement | null): { cols: number; rows: number } {
  return { cols: Math.max(40, Math.floor(((el?.clientWidth ?? 540) - 24) / (FONT_SIZE * 0.586))), rows: Math.max(10, Math.floor(((el?.clientHeight ?? 700) - 16) / (FONT_SIZE * 1.35))) }
}
