// Where the app is, kept in the address after "#", so Back works, a reload stays put and any record can be linked to.

import { useState, useSyncExternalStore } from 'react'

const read = () => window.location.hash.replace(/^#\/?/, '')

/** The places visited, newest last, so that a page's back arrow returns to where it was opened from. */
const trail: string[] = [read()]
let returning = false

window.addEventListener('hashchange', () => {
  const now = read()
  returning = trail[trail.length - 2] === now
  if (returning) trail.pop()
  else if (trail[trail.length - 1] !== now) trail.push(now)
})

export function go(path: string, replace = false) {
  const hash = `#${path}`
  if (!replace) {
    window.location.hash = hash
    return
  }
  trail[trail.length - 1] = path.replace(/^\//, '')
  window.history.replaceState(null, '', hash)
  window.dispatchEvent(new HashChangeEvent('hashchange'))
}

/** Back to the page this one was opened from, or to `parent` when it was opened directly. */
export function goBack(parent: string) {
  if (trail.length > 1) window.history.back()
  else go(parent, true)
}

/** True when the latest move was back to the page before. */
export const isReturning = () => returning

const subscribe = (changed: () => void) => {
  window.addEventListener('hashchange', changed)
  return () => window.removeEventListener('hashchange', changed)
}

export const usePath = () => useSyncExternalStore(subscribe, read)

const kept = new Map<string, unknown>()

/** State that is still there on coming back to a page, such as its filters. */
export function useKept<T>(key: string, initial: T): [T, (value: T) => void] {
  const [value, setValue] = useState<T>(() => (kept.has(key) ? (kept.get(key) as T) : initial))
  return [
    value,
    (next) => {
      kept.set(key, next)
      setValue(next)
    },
  ]
}

/** Sets what a page will start with when it is opened next. */
export const keep = (key: string, value: unknown) => void kept.set(key, value)
