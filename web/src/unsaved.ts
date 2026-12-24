// Whether closing the page for good would lose something. The desktop app asks before it lets go of a closed window.

import type { QueryClient } from '@tanstack/react-query'

type Control = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement

const isControl = (at: EventTarget | null): at is Control => at instanceof HTMLInputElement || at instanceof HTMLTextAreaElement || at instanceof HTMLSelectElement

/** A search is not something to save, and what is typed in the chat is kept by the program that runs in it. */
const counts = (at: Control) => at.type !== 'search' && !at.closest('.xterm')

const valueOf = (at: Control) => (at instanceof HTMLInputElement && (at.type === 'checkbox' || at.type === 'radio') ? String(at.checked) : at.value)

/** What each control held when the owner came to it. */
const before = new WeakMap<Control, string>()
const changed = new Set<Element>()

/** For a control that is not one of the browser's own. */
export const markChanged = (at: Element | null) => void (at && changed.add(at))

const differs = (at: Element) => !isControl(at) || before.get(at) !== valueOf(at)

export function watchUnsaved(queryClient: QueryClient) {
  document.addEventListener('focusin', ({ target }) => {
    if (isControl(target) && !before.has(target)) before.set(target, valueOf(target))
  })
  document.addEventListener('input', ({ target }) => {
    if (isControl(target) && counts(target)) changed.add(target)
  })
  window.__SKUTRIX_BOOKS_UNSAVED__ = () => {
    // A form that was saved or cancelled is gone from the page.
    for (const at of changed) if (!at.isConnected) changed.delete(at)
    return queryClient.isMutating() > 0 || [...changed].some(differs)
  }
}
