import * as Popover from '@radix-ui/react-popover'
import { Command } from 'cmdk'
import { Check, ChevronsUpDown, Search } from 'lucide-react'
import { useRef, useState } from 'react'
import type { Account } from './api'
import { cx } from './ui'
import { markChanged } from './unsaved'

export type Option = { value: string; label: string; detail?: string; /** More words it can be found by. */ search?: string; /** Options with the same heading, next to each other, are listed under it. */ group?: string }

/** Every word typed has to be somewhere in the option, so "openai 20.00" finds that one invoice. */
const filter = (_: string, typed: string, words?: string[]) => {
  const text = (words ?? []).join(' ').toLowerCase()
  return typed.toLowerCase().split(/\s+/).every((word) => text.includes(word)) ? 1 : 0
}

const itemClass = 'flex cursor-pointer items-center gap-2 rounded-md px-2.5 py-1.5 data-[selected=true]:bg-ink/5'

/**
 * A list to pick from by typing: shadcn's combobox (Radix popover and cmdk) in this app's colors.
 * With `value` it holds a choice, as a select does. Without, picking is an action.
 */
export function Combobox({ options, value, onPick, label, onType, placeholder, searchPlaceholder, empty, disabled, autoFocus, align = 'start', className }: {
  options: Option[]
  value?: string
  onPick: (value: string) => void
  /** Lets a text that is not in the list be used as it was typed. */
  onType?: (typed: string) => void
  label?: string
  placeholder: string
  searchPlaceholder: string
  empty: string
  disabled?: boolean
  autoFocus?: boolean
  align?: 'start' | 'end'
  className?: string
}) {
  const [open, setOpen] = useState(false)
  const [typed, setTyped] = useState('')
  const trigger = useRef<HTMLButtonElement>(null)
  const own = onType && typed.trim() && !options.some((o) => o.label.toLowerCase() === typed.trim().toLowerCase()) ? typed.trim() : null
  const chosen = options.find((o) => o.value === value)
  const groups: { heading?: string; options: Option[] }[] = []
  for (const o of options) {
    const last = groups.at(-1)
    if (last && last.heading === o.group) last.options.push(o)
    else groups.push({ heading: o.group, options: [o] })
  }
  const pick = (choose: () => void) => {
    setOpen(false)
    setTyped('')
    if (value !== undefined) markChanged(trigger.current)
    choose()
  }
  const item = (o: Option) => (
    <Command.Item
      key={o.value}
      value={o.value}
      keywords={[o.label, o.detail ?? '', o.search ?? '']}
      onSelect={() => pick(() => onPick(o.value))}
      className={itemClass}
    >
      <span className="min-w-0 flex-1">
        <span className={cx('block truncate', o.detail && 'font-medium')} title={o.label}>
          {o.label}
        </span>
        {o.detail && <span className="block truncate text-xs text-muted">{o.detail}</span>}
      </span>
      {o === chosen && <Check size={15} strokeWidth={2} className="shrink-0 text-accent" aria-label="Chosen" />}
    </Command.Item>
  )
  return (
    <Popover.Root
      open={open}
      onOpenChange={(on) => {
        setOpen(on)
        setTyped('')
      }}
    >
      <Popover.Trigger asChild>
        <button
          ref={trigger}
          type="button"
          role="combobox"
          aria-expanded={open}
          aria-label={label}
          title={disabled ? undefined : chosen?.label}
          disabled={disabled}
          autoFocus={autoFocus}
          // The arrows open it, as they do a select.
          onKeyDown={(e) => {
            if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
            e.preventDefault()
            setOpen(true)
          }}
          className={cx(
            'flex h-8 min-w-0 items-center justify-between gap-2 rounded-md border border-line bg-surface px-2.5 text-left text-[13px] transition-colors hover:border-ink/25 disabled:bg-paper disabled:text-muted',
            chosen ? 'text-ink' : 'text-muted',
            className ?? 'w-full',
          )}
        >
          <span className="truncate">{chosen?.label ?? placeholder}</span>
          <ChevronsUpDown size={14} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />
        </button>
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Content
          align={align}
          sideOffset={4}
          collisionPadding={8}
          // Escape closes the list, not the panel it is in.
          onEscapeKeyDown={(e) => e.stopPropagation()}
          className="z-40 flex max-h-[min(18rem,var(--radix-popover-content-available-height))] w-[max(22rem,var(--radix-popover-trigger-width))] max-w-[calc(100vw-1rem)] flex-col overflow-hidden rounded-lg border border-line bg-surface shadow-[0_8px_24px_-6px_rgb(23_33_29/0.22)]"
        >
          <Command label={label ?? searchPlaceholder} filter={filter} defaultValue={chosen?.value} className="flex min-h-0 flex-col">
            <div className="flex items-center gap-2 border-b border-line px-3">
              <Search size={15} strokeWidth={1.75} className="shrink-0 text-muted" aria-hidden />
              <Command.Input value={typed} onValueChange={setTyped} placeholder={searchPlaceholder} className="h-9 min-w-0 flex-1 bg-transparent !outline-none placeholder:text-muted" />
            </div>
            <Command.List className="min-h-0 flex-1 overflow-auto p-1">
              <Command.Empty className="px-2.5 py-6 text-center text-muted">{empty}</Command.Empty>
              {own && (
                <Command.Item
                  value={`typed:${own}`}
                  keywords={[own]}
                  onSelect={() => pick(() => onType!(own))}
                  className={itemClass}
                >
                  Use “{own}”
                </Command.Item>
              )}
              {groups.map((g, i) =>
                g.heading ? (
                  <Command.Group key={i} heading={g.heading} className="[&_[cmdk-group-heading]]:px-2.5 [&_[cmdk-group-heading]]:pt-2 [&_[cmdk-group-heading]]:pb-1 [&_[cmdk-group-heading]]:text-xs [&_[cmdk-group-heading]]:font-medium [&_[cmdk-group-heading]]:text-muted">
                    {g.options.map(item)}
                  </Command.Group>
                ) : (
                  g.options.map(item)
                ),
              )}
            </Command.List>
          </Command>
        </Popover.Content>
      </Popover.Portal>
    </Popover.Root>
  )
}

/** Picks an account of the books by code or name. `none` names the choice of no account, where that is one. */
export function AccountPicker({ accounts, value, onPick, none, label, disabled, autoFocus }: { accounts: Account[]; value: number | null; onPick: (id: number | null) => void; none?: string; label?: string; disabled?: boolean; autoFocus?: boolean }) {
  return (
    <Combobox
      options={[...(none ? [{ value: 'none', label: none }] : []), ...accounts.map((a) => ({ value: String(a.id), label: `${a.code} ${a.name}` }))]}
      value={value === null ? 'none' : String(value)}
      onPick={(picked) => onPick(picked === 'none' ? null : Number(picked))}
      label={label}
      placeholder="Choose an account"
      searchPlaceholder="Code or name"
      empty="No account matches."
      disabled={disabled}
      autoFocus={autoFocus}
    />
  )
}
