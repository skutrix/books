// Lists that may hold many thousands of records. Only the rows in view are drawn, and only the parts around them are read.

import { keepPreviousData, useQueries, useQuery } from '@tanstack/react-query'
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type PointerEvent, type ReactNode } from 'react'
import { api, type MonthCount } from './api'
import { monthName } from './format'
import { cx, Table, Td } from './ui'

/** Every row is given this height, so that its place in the list tells where it is on the page. */
export const ROW = 45
/** Rows read at a time. */
const PART = 100
/** Rows drawn above and below the ones in view. */
const SPARE = 12

type Near = { first: number; last: number }

/**
 * Reads a list a part at a time. `path` ends in its filters; `total` and `rows` say where an answer holds
 * the count of all records and the ones asked for. `keep` is a row whose part stays read while it is out of view.
 */
export function useLongList<A, R>({ name, path, total, rows, keep = null, enabled = true }: { name: unknown[]; path: string; total: (answer: A) => number; rows: (answer: A) => R[]; keep?: number | null; enabled?: boolean }) {
  const [near, setNear] = useState<Near>({ first: 0, last: 0 })
  const part = (n: number) => () => api<A>(`${path}${path.includes('?') ? '&' : '?'}skip=${n * PART}&limit=${PART}`)
  // The first part also carries the counts, so it is always there.
  const top = useQuery({ queryKey: [...name, path, 0], queryFn: part(0), placeholderData: keepPreviousData, enabled })
  const size = top.data ? total(top.data) : 0
  const wanted = new Set<number>()
  const end = Math.min(near.last, size - 1)
  for (let n = Math.floor(near.first / PART); n * PART <= end; n++) wanted.add(n)
  if (keep !== null && keep < size) wanted.add(Math.floor(keep / PART))
  wanted.delete(0)
  const numbers = [...wanted]
  const others = useQueries({ queries: numbers.map((n) => ({ queryKey: [...name, path, n], queryFn: part(n) })) })
  const parts = new Map<number, R[]>()
  if (top.data) parts.set(0, rows(top.data))
  numbers.forEach((n, i) => {
    const data = others[i].data
    if (data) parts.set(n, rows(data))
  })
  return {
    /** The first part's answer, with the counts. */
    answer: top.data,
    total: size,
    path,
    error: top.error ?? others.find((o) => o.error)?.error,
    row: (index: number): R | undefined => parts.get(Math.floor(index / PART))?.[index % PART],
    /** The rows read so far, with their places. */
    loaded: () => [...parts].sort(([a], [b]) => a - b).flatMap(([n, list]) => list.map((row, i) => ({ row, index: n * PART + i }))),
    setNear,
  }
}

type List<R> = Pick<ReturnType<typeof useLongList<unknown, R>>, 'total' | 'path' | 'row' | 'setNear'>

/** The part of the page that scrolls. */
const scroller = (of: HTMLElement | null) => of?.closest('main') ?? null

/**
 * The list itself: `bar` stays in view above it, and the months are a scale to its right for moving through time.
 * `row` draws one record as a Row with a key, its `index`, and ROW as its `height`.
 */
export function LongList<R>({ list, months, bar, head, columns, empty, row }: { list: List<R>; months: MonthCount[]; bar: ReactNode; head: ReactNode; columns: number; empty: ReactNode; row: (record: R, index: number) => ReactNode }) {
  const { total, path, setNear } = list
  const box = useRef<HTMLDivElement>(null)
  const barBox = useRef<HTMLDivElement>(null)
  const body = useRef<HTMLDivElement>(null)
  const [barHeight, setBarHeight] = useState(0)
  const [view, setView] = useState({ top: 0, height: 800, above: 0 })
  const latest = useRef(view)

  // Where the page stands, as rows of this list. The rows start under the bar and the table's head.
  useLayoutEffect(() => {
    const main = scroller(box.current)
    if (!main) return
    let waiting = 0
    const look = () => {
      if (!body.current || !barBox.current) return
      const headHeight = body.current.querySelector('thead')?.clientHeight ?? 0
      const covered = barBox.current.offsetHeight + headHeight
      const top = main.getBoundingClientRect().top + covered - (body.current.getBoundingClientRect().top + headHeight)
      // Until the page is scrolled to the list, what stands above it takes some of the height.
      const next = { top: Math.max(0, top), height: main.clientHeight - covered, above: Math.max(0, -top) }
      setBarHeight(barBox.current.offsetHeight)
      if (latest.current.top !== next.top || latest.current.height !== next.height || latest.current.above !== next.above) setView((latest.current = next))
      // What is only passed on the way is not read.
      if (waiting) return
      waiting = window.setTimeout(() => {
        waiting = 0
        const first = Math.floor(latest.current.top / ROW)
        setNear({ first: Math.max(0, first - PART / 2), last: first + Math.ceil(latest.current.height / ROW) + PART / 2 })
      }, 90)
    }
    look()
    const watch = new ResizeObserver(look)
    watch.observe(main)
    for (const part of [barBox.current, body.current]) if (part) watch.observe(part)
    main.addEventListener('scroll', look, { passive: true })
    return () => {
      window.clearTimeout(waiting)
      watch.disconnect()
      main.removeEventListener('scroll', look)
    }
  }, [setNear])
  const moveTo = (index: number) => {
    const main = scroller(box.current)
    if (!main || !body.current || !barBox.current) return
    const start = main.scrollTop + body.current.getBoundingClientRect().top - main.getBoundingClientRect().top - barBox.current.offsetHeight
    main.scrollTop = start + index * ROW
  }

  // Other filters make another list, which is read from its start.
  const shown = useRef(path)
  useEffect(() => {
    if (shown.current === path) return
    shown.current = path
    if (latest.current.top > 0) moveTo(0)
  }, [path])

  const first = Math.min(Math.max(0, Math.floor(view.top / ROW) - SPARE), Math.max(0, total - 1))
  const last = Math.min(total, Math.ceil((view.top + view.height) / ROW) + SPARE)
  const indexes = Array.from({ length: Math.max(0, last - first) }, (_, i) => first + i)
  const space = (rows: number) =>
    rows > 0 && (
      <tr aria-hidden>
        <td colSpan={columns} style={{ height: rows * ROW, padding: 0 }} />
      </tr>
    )
  const scale = months.length > 1 && total * ROW > view.height * 1.5
  return (
    <div ref={box} style={{ '--under': `calc(${barHeight}px - 1rem)` } as CSSProperties}>
      {/* The page has a margin of 1rem at its top, which the bar covers so that no rows show above it. */}
      <div ref={barBox} className="sticky -top-4 z-20 -mt-4 bg-surface pt-4">
        {bar}
      </div>
      <div className="flex gap-2">
        <div ref={body} className="min-w-0 flex-1">
          {total === 0 ? (
            empty
          ) : (
            <Table head={head} rows={total}>
              {space(first)}
              {indexes.map((index) => {
                const record = list.row(index)
                return record ? (
                  row(record, index)
                ) : (
                  <tr key={`waiting-${index}`} style={{ height: ROW }}>
                    <Td colSpan={columns}>
                      <div className="h-3 w-2/5 rounded bg-line/70" aria-hidden />
                    </Td>
                  </tr>
                )
              })}
              {space(total - last)}
            </Table>
          )}
        </div>
        {scale && <Timeline months={months} total={total} at={view.top / ROW} shown={view.height / ROW} height={view.height - view.above} moveTo={moveTo} />}
      </div>
    </div>
  )
}

/** The list's months from newest to oldest, each as long as its share of the records. Click, drag or use the arrow keys to go to one. */
function Timeline({ months, total, at, shown, height, moveTo }: { months: MonthCount[]; total: number; at: number; shown: number; height: number; moveTo: (index: number) => void }) {
  const [pointed, setPointed] = useState<number | null>(null)
  const [dragging, setDragging] = useState(false)
  const track = useRef<HTMLDivElement>(null)
  const long = Math.max(120, height - 24)
  // The list's end is reached when its last row is at the bottom, not at the top.
  const reach = Math.max(1, total - shown)
  const starts: (MonthCount & { start: number })[] = []
  for (const m of months) {
    const before = starts.at(-1)
    starts.push({ ...m, start: before ? before.start + before.lines : 0 })
  }
  const monthAt = (index: number) => starts.findLast((m) => m.start <= index) ?? starts[0]
  const y = (index: number) => (Math.min(index, reach) / reach) * long
  const here = monthAt(Math.floor(Math.min(at, reach) + 0.5))
  const place = starts.indexOf(here)

  // A year is named where it begins, a month has a mark, and either is left out where it would touch the one before.
  const labels: { top: number; month: string; year: boolean }[] = []
  for (const [i, m] of starts.entries()) {
    const top = y(m.start)
    if ((i === 0 || months[i - 1].month.slice(0, 4) !== m.month.slice(0, 4)) && labels.every((l) => top - l.top >= 18)) labels.push({ top, month: m.month, year: true })
  }
  for (const m of starts) {
    const top = y(m.start)
    if (labels.every((l) => Math.abs(top - l.top) >= (l.year ? 13 : 7))) labels.push({ top, month: m.month, year: false })
  }

  const from = (e: PointerEvent) => {
    const box = track.current!.getBoundingClientRect()
    return Math.min(1, Math.max(0, (e.clientY - box.top) / long)) * reach
  }
  const onKeyDown = (e: KeyboardEvent) => {
    const to = { ArrowDown: place + 1, ArrowUp: place - 1, PageDown: place + 12, PageUp: place - 12, Home: 0, End: months.length - 1 }[e.key]
    if (to === undefined) return
    e.preventDefault()
    moveTo(starts[Math.min(months.length - 1, Math.max(0, to))].start)
  }
  const bubble = pointed ?? (dragging ? at : null)
  return (
    // It stands in the page's right margin, beside the scroll bar, so that the list keeps the width.
    <div className="-mr-6 w-10 shrink-0">
      <div
        ref={track}
        role="slider"
        tabIndex={0}
        aria-label="Go to a month"
        aria-orientation="vertical"
        aria-valuemin={0}
        aria-valuemax={months.length - 1}
        aria-valuenow={place}
        aria-valuetext={monthName(here.month)}
        className="sticky cursor-pointer touch-none select-none focus-visible:-outline-offset-2"
        style={{ top: 'calc(var(--under) + 2.25rem)', height: long + 24 }}
        onKeyDown={onKeyDown}
        onPointerDown={(e) => {
          e.currentTarget.setPointerCapture(e.pointerId)
          setDragging(true)
          moveTo(from(e))
        }}
        onPointerMove={(e) => {
          setPointed(from(e))
          if (dragging) moveTo(from(e))
        }}
        onPointerUp={() => setDragging(false)}
        onPointerCancel={() => setDragging(false)}
        onPointerLeave={() => setPointed(null)}
      >
        {labels.map((l) => (
          <span key={l.month} aria-hidden className={cx('num absolute right-1 -translate-y-1/2 text-xs text-muted', !l.year && 'mr-3 h-1 w-1 rounded-full bg-ink/25')} style={{ top: l.top }}>
            {l.year && l.month.slice(0, 4)}
          </span>
        ))}
        <span aria-hidden className="absolute left-0 h-0.5 w-2 -translate-y-1/2 rounded bg-accent" style={{ top: y(at) }} />
        {bubble !== null && (
          <span aria-hidden className="num pointer-events-none absolute right-full mr-1 -translate-y-1/2 rounded bg-ink px-2 py-1 text-xs whitespace-nowrap text-surface" style={{ top: y(bubble) }}>
            {monthName(monthAt(Math.floor(bubble)).month)}
          </span>
        )}
      </div>
    </div>
  )
}
