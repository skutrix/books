// Small shared building blocks. Every page is made of these, so a control looks and behaves the same everywhere.

import { ArrowLeft, CircleAlert, CircleHelp, LoaderCircle, Paperclip, Search, SlidersHorizontal, X, type LucideIcon } from 'lucide-react'
import {
  createContext,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ButtonHTMLAttributes,
  type InputHTMLAttributes,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  type SelectHTMLAttributes,
} from 'react'
import { createPortal } from 'react-dom'
import Markdown from 'react-markdown'
import remarkGfm from 'remark-gfm'
import { money } from './api'

export function cx(...parts: (string | false | null | undefined)[]) {
  return parts.filter(Boolean).join(' ')
}

// ---- Controls ----

type ButtonProps = ButtonHTMLAttributes<HTMLButtonElement> & {
  variant?: 'primary' | 'secondary' | 'danger' | 'ghost'
  icon?: LucideIcon
  /** Shows a spinner and blocks the button while its work is under way. */
  busy?: boolean
}

export function Button({ variant = 'secondary', icon: Icon, busy, className, children, disabled, type = 'button', ...props }: ButtonProps) {
  const styles = {
    primary: 'bg-accent text-white hover:bg-accent/90 border-accent',
    secondary: 'bg-surface text-ink hover:bg-paper border-line',
    danger: 'bg-surface text-bad hover:bg-bad-soft border-bad/30',
    ghost: 'bg-transparent text-muted hover:text-ink hover:bg-ink/5 border-transparent',
  }[variant]
  return (
    <button
      {...props}
      type={type}
      disabled={disabled || busy}
      className={cx(
        'inline-flex h-8 shrink-0 items-center justify-center gap-1.5 rounded-md border px-3 text-[13px] font-medium whitespace-nowrap transition-colors',
        'disabled:cursor-not-allowed disabled:opacity-50',
        styles,
        className,
      )}
    >
      {busy ? <LoaderCircle size={15} className="animate-spin" aria-hidden /> : Icon && <Icon size={15} strokeWidth={1.75} aria-hidden />}
      {children}
    </button>
  )
}

/** A button that is only an icon. The label names it for screen readers and shows on hover. */
export function IconButton({ icon: Icon, label, busy, danger, className, ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { icon: LucideIcon; label: string; busy?: boolean; danger?: boolean }) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      {...props}
      disabled={props.disabled || busy}
      className={cx(
        'inline-flex size-8 shrink-0 items-center justify-center rounded-md text-muted transition-colors disabled:cursor-not-allowed disabled:opacity-40',
        danger ? 'hover:bg-bad-soft hover:text-bad' : 'hover:bg-ink/5 hover:text-ink',
        className,
      )}
    >
      {busy ? <LoaderCircle size={16} className="animate-spin" aria-hidden /> : <Icon size={16} strokeWidth={1.75} aria-hidden />}
    </button>
  )
}

const fieldClass =
  'h-8 w-full min-w-0 rounded-md border border-line bg-surface px-2.5 text-[13px] text-ink transition-colors placeholder:text-muted hover:border-ink/25 disabled:bg-paper disabled:text-muted'

export function Input({ className, ...props }: InputHTMLAttributes<HTMLInputElement>) {
  return <input {...props} className={cx(fieldClass, className)} />
}

export function Textarea({ className, ...props }: React.TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return <textarea {...props} className={cx(fieldClass, 'h-28 py-1.5', className)} />
}

export function Select({ className, ...props }: SelectHTMLAttributes<HTMLSelectElement>) {
  return <select {...props} className={cx('field', fieldClass, className)} />
}

export function Field({ label, children, hint, className }: { label: string; children: ReactNode; hint?: ReactNode; className?: string }) {
  return (
    <label className={cx('block min-w-0', className)}>
      <span className="mb-1 block text-xs font-medium text-muted">{label}</span>
      {children}
      {hint && <span className="mt-1 block text-xs text-muted">{hint}</span>}
    </label>
  )
}

export function Switch({ checked, onChange, disabled, label }: { checked: boolean; onChange: (on: boolean) => void; disabled?: boolean; label: string }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cx('inline-flex h-[18px] w-8 shrink-0 items-center rounded-full p-0.5 transition-colors disabled:opacity-50', checked ? 'bg-accent' : 'bg-ink/25')}
    >
      <span className={cx('size-3.5 rounded-full bg-white transition-transform', checked && 'translate-x-3.5')} />
    </button>
  )
}

/** A few exclusive choices side by side. */
export function Segmented<T extends string>({ value, onChange, options, label }: { value: T; onChange: (value: T) => void; options: { value: T; label: ReactNode; title?: string }[]; label: string }) {
  return (
    <div role="group" aria-label={label} className="inline-flex max-w-full flex-wrap gap-0.5 rounded-md bg-ink/5 p-0.5">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          title={o.title}
          onClick={() => onChange(o.value)}
          className={cx('h-7 rounded-[5px] px-2.5 font-medium transition-colors', o.value === value ? 'bg-surface text-ink shadow-[0_1px_2px_rgb(23_33_29/0.12)]' : 'text-muted hover:text-ink')}
        >
          {o.label}
        </button>
      ))}
    </div>
  )
}

export function Tabs<T extends string>({ value, onChange, tabs, label, children }: { value: T; onChange: (value: T) => void; tabs: { id: T; label: string; count?: number }[]; label: string; children?: ReactNode }) {
  return (
    <div className="mb-4 flex min-h-10 items-end gap-3 border-b border-line">
      <div role="tablist" aria-label={label} className="flex min-w-0 flex-1 gap-5 overflow-x-auto">
        {tabs.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={t.id === value}
            onClick={() => onChange(t.id)}
            className={cx(
              'border-b-2 pt-1 pb-2 font-medium whitespace-nowrap transition-colors focus-visible:-outline-offset-2',
              t.id === value ? 'border-accent text-ink' : 'border-transparent text-muted hover:text-ink',
            )}
          >
            {t.label}
            {t.count !== undefined && t.count > 0 && <span className="num ml-1.5 text-xs font-normal text-muted">{t.count.toLocaleString('en-US')}</span>}
          </button>
        ))}
      </div>
      {children && <div className="flex shrink-0 items-center gap-1 pb-1.5">{children}</div>}
    </div>
  )
}

// ---- Things that open over the page ----

/** Something small that opens beside the control that opened it, above everything else on the page. */
export function Popover({ button, children, className, role = 'dialog', label }: {
  button: (p: { onClick: () => void; 'aria-expanded': boolean; 'aria-haspopup': 'dialog' | 'menu' }) => ReactNode
  children: (close: () => void) => ReactNode
  className?: string
  role?: 'dialog' | 'menu'
  label: string
}) {
  const [open, setOpen] = useState(false)
  const anchor = useRef<HTMLSpanElement>(null)
  const box = useRef<HTMLDivElement>(null)
  const [at, setAt] = useState<{ top: number; left: number } | null>(null)
  const close = () => {
    setOpen(false)
    anchor.current?.querySelector('button')?.focus({ preventScroll: true })
  }
  useLayoutEffect(() => {
    if (!open || !anchor.current || !box.current) return setAt(null)
    const a = anchor.current.getBoundingClientRect()
    const b = box.current.getBoundingClientRect()
    const below = a.bottom + 4
    setAt({
      top: below + b.height > window.innerHeight - 8 ? Math.max(8, a.top - b.height - 4) : below,
      left: Math.max(8, Math.min(a.right - b.width, window.innerWidth - b.width - 8)),
    })
    if (role === 'menu') box.current.querySelector<HTMLElement>('[role=menuitem]:not(:disabled)')?.focus({ preventScroll: true })
  }, [open, role])
  useEffect(() => {
    if (!open) return
    // A list opened from in here (see Combobox) is outside this box in the page, but a part of it to the user.
    const list = '[data-radix-popper-content-wrapper]'
    const outside = (e: PointerEvent) => {
      if ((e.target as Element).closest(list)) return
      if (!box.current?.contains(e.target as Node) && !anchor.current?.contains(e.target as Node)) setOpen(false)
    }
    const escape = (e: globalThis.KeyboardEvent) => {
      if (e.key !== 'Escape' || document.querySelector(list)) return
      e.stopPropagation()
      setOpen(false)
      anchor.current?.querySelector('button')?.focus({ preventScroll: true })
    }
    const leave = () => setOpen(false)
    document.addEventListener('pointerdown', outside, true)
    window.addEventListener('keydown', escape, true)
    window.addEventListener('resize', leave)
    window.addEventListener('hashchange', leave)
    return () => {
      document.removeEventListener('pointerdown', outside, true)
      window.removeEventListener('keydown', escape, true)
      window.removeEventListener('resize', leave)
      window.removeEventListener('hashchange', leave)
    }
  }, [open])
  return (
    <span ref={anchor} className="inline-flex shrink-0" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
      {button({ onClick: () => setOpen(!open), 'aria-expanded': open, 'aria-haspopup': role })}
      {open &&
        createPortal(
          <div
            ref={box}
            role={role}
            aria-label={label}
            style={{ top: at?.top ?? 0, left: at?.left ?? 0, visibility: at ? 'visible' : 'hidden' }}
            className={cx('fixed z-40 max-h-[80vh] max-w-[calc(100vw-1rem)] overflow-auto rounded-lg border border-line bg-surface shadow-[0_8px_24px_-6px_rgb(23_33_29/0.22)]', className)}
          >
            {/* oxlint-disable-next-line react/refs -- `close` reads the ref when it is called, not here. */}
            {children(close)}
          </div>,
          document.body,
        )}
    </span>
  )
}

export type MenuItem = { icon?: LucideIcon; label: string; onSelect: () => void; disabled?: boolean; danger?: boolean } | false | null | undefined

/** The less common actions of a page or a record, behind one button. */
export function Menu({ items, icon, label = 'More actions' }: { items: MenuItem[]; icon: LucideIcon; label?: string }) {
  const shown = items.filter((i) => !!i)
  if (shown.length === 0) return null
  const move = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return
    e.preventDefault()
    const all = [...e.currentTarget.querySelectorAll<HTMLElement>('[role=menuitem]:not(:disabled)')]
    const at = all.indexOf(document.activeElement as HTMLElement)
    all[(at + (e.key === 'ArrowDown' ? 1 : -1) + all.length) % all.length]?.focus()
  }
  return (
    <Popover role="menu" label={label} button={(p) => <IconButton {...p} icon={icon} label={label} />}>
      {(close) => (
        <div className="min-w-48 p-1" onKeyDown={move}>
          {shown.map((item) => (
            <button
              key={item.label}
              type="button"
              role="menuitem"
              disabled={item.disabled}
              onClick={() => {
                close()
                item.onSelect()
              }}
              className={cx(
                'flex h-8 w-full items-center gap-2.5 rounded-md px-2.5 text-left outline-none disabled:opacity-45',
                item.danger ? 'text-bad hover:bg-bad-soft focus-visible:bg-bad-soft' : 'hover:bg-ink/5 focus-visible:bg-ink/5',
              )}
            >
              {item.icon && <item.icon size={15} strokeWidth={1.75} className={item.danger ? '' : 'text-muted'} aria-hidden />}
              {item.label}
            </button>
          ))}
        </div>
      )}
    </Popover>
  )
}

/** An explanation that waits behind a question mark until it is wanted. */
export function Help({ children, label = 'About this' }: { children: ReactNode; label?: string }) {
  return (
    <Popover
      label={label}
      button={(p) => (
        <button type="button" {...p} aria-label={label} title={label} className="inline-flex size-6 items-center justify-center rounded-md text-muted hover:text-ink">
          <CircleHelp size={15} strokeWidth={1.75} aria-hidden />
        </button>
      )}
    >
      {() => <div className="w-80 space-y-2 p-3 text-[13px] leading-relaxed text-muted">{children}</div>}
    </Popover>
  )
}

const PanelSlot = createContext<HTMLElement | null>(null)
export const PanelSlotProvider = PanelSlot.Provider
let closeOpenPanel: (() => void) | undefined

/** Details or a form for something on the page, shown beside it. The page stays in view and in use. */
export function SidePanel({ title, subtitle, actions, close, children, footer }: { title: ReactNode; subtitle?: ReactNode; actions?: ReactNode; close: () => void; children: ReactNode; footer?: ReactNode }) {
  const slot = useContext(PanelSlot)
  const latest = useRef(close)
  useEffect(() => {
    latest.current = close
  })
  useEffect(() => {
    const escape = (e: globalThis.KeyboardEvent) => e.key === 'Escape' && latest.current()
    window.addEventListener('keydown', escape)
    return () => window.removeEventListener('keydown', escape)
  }, [])
  // There is room for one panel, so opening one closes another that a different part of the page left open.
  useEffect(() => {
    const mine = () => latest.current()
    closeOpenPanel?.()
    closeOpenPanel = mine
    return () => {
      if (closeOpenPanel === mine) closeOpenPanel = undefined
    }
  }, [])
  if (!slot) return null
  return createPortal(
    <div
      role="region"
      aria-label={typeof title === 'string' ? title : 'Details'}
      className="flex h-full w-[25rem] max-w-[100vw] animate-[panel-in_160ms_cubic-bezier(0.16,1,0.3,1)] flex-col border-l border-line bg-surface @max-[59rem]/work:shadow-[-12px_0_32px_-12px_rgb(23_33_29/0.25)]"
    >
      <header className="flex items-start gap-2 px-5 pt-4 pb-3">
        <div className="min-w-0 flex-1">
          <h2 className="text-[15px] leading-6 font-semibold break-words">{title}</h2>
          {subtitle && <div className="text-muted">{subtitle}</div>}
        </div>
        <div className="-mr-1.5 flex shrink-0 items-center">
          {actions}
          <IconButton icon={X} label="Close" onClick={close} />
        </div>
      </header>
      <div className="min-h-0 flex-1 space-y-5 overflow-auto px-5 pt-1 pb-6 [--under:-0.25rem]">{children}</div>
      {footer && <footer className="border-t border-line px-5 py-3">{footer}</footer>}
    </div>,
    slot,
  )
}

// ---- Page furniture ----

/** `back` puts an arrow before the title that returns to where the page was opened from. */
export function PageTitle({ title, meta, help, children, back }: { title: ReactNode; meta?: ReactNode; help?: ReactNode; children?: ReactNode; back?: () => void }) {
  return (
    <div className="mb-4 flex min-h-8 items-start justify-between gap-4">
      <div className="flex min-w-0 items-start gap-1.5">
        {back && <IconButton icon={ArrowLeft} label="Back" onClick={back} className="-ml-2" />}
        <div className="min-w-0">
          <div className="flex min-w-0 items-center gap-1">
            <h1 className="truncate text-lg leading-8 font-semibold">{title}</h1>
            {help && <Help>{help}</Help>}
          </div>
          {meta && <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-muted">{meta}</div>}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-2">{children}</div>
    </div>
  )
}

export function Section({ title, action, children, className }: { title: ReactNode; action?: ReactNode; children: ReactNode; className?: string }) {
  return (
    <section className={className}>
      <div className="mb-1.5 flex min-h-8 items-center justify-between gap-3">
        <h2 className="text-[13px] font-semibold">{title}</h2>
        {action}
      </div>
      {children}
    </section>
  )
}

/** Something seldom needed, folded away under its name. */
export function Fold({ title, children, open }: { title: ReactNode; children: ReactNode; open?: boolean }) {
  return (
    <details open={open} className="group">
      <summary className="flex w-fit items-center gap-1.5 rounded py-0.5 font-medium text-muted hover:text-ink">
        <svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" className="transition-transform group-open:rotate-90" aria-hidden>
          <path d="m3.5 2 3 3-3 3" />
        </svg>
        {title}
      </summary>
      <div className="mt-2">{children}</div>
    </details>
  )
}

/** Facts about a record, one to a line. Empty ones are left out. */
export function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-3">
      <dt className="text-muted">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </div>
  )
}

export function Facts({ items }: { items: [string, ReactNode][] }) {
  return (
    <dl className="grid grid-cols-[6.5rem_minmax(0,1fr)] gap-x-3 gap-y-1.5">
      {items
        .filter(([, value]) => value !== null && value !== undefined && value !== '' && value !== false)
        .map(([label, value]) => (
          <div key={label} className="contents">
            <dt className="text-muted">{label}</dt>
            <dd className="min-w-0 break-words">{value}</dd>
          </div>
        ))}
    </dl>
  )
}

type Tone = 'neutral' | 'good' | 'warn' | 'bad'
const TONES: Record<Tone, string> = { neutral: 'text-muted', good: 'text-accent', warn: 'text-warn', bad: 'text-bad' }

export function Badge({ tone = 'neutral', children }: { tone?: Tone; children: ReactNode }) {
  const styles = { neutral: 'bg-ink/5 text-muted', good: 'bg-accent-soft text-accent', warn: 'bg-warn-soft text-warn', bad: 'bg-bad-soft text-bad' }[tone]
  return <span className={cx('inline-flex items-center rounded px-1.5 py-px text-[11px] font-medium whitespace-nowrap', styles)}>{children}</span>
}

/** Where a record stands: an icon and a word, or the icon alone where the word is one hover away. */
export function State({ icon: Icon, tone = 'neutral', label, quiet, title, spin }: { icon: LucideIcon; tone?: Tone; label: string; quiet?: boolean; title?: string; spin?: boolean }) {
  return (
    <span title={title ?? (quiet ? label : undefined)} className={cx('inline-flex max-w-full items-center gap-1.5 whitespace-nowrap', TONES[tone])}>
      <Icon size={15} strokeWidth={1.75} className={cx('shrink-0', spin && 'animate-spin')} aria-hidden />
      <span className={quiet ? 'sr-only' : 'truncate'}>{label}</span>
    </span>
  )
}

export function Notice({ tone = 'warn', children, action }: { tone?: 'warn' | 'bad' | 'good'; children: ReactNode; action?: ReactNode }) {
  const styles = { warn: 'bg-warn-soft text-warn', bad: 'bg-bad-soft text-bad', good: 'bg-accent-soft text-accent' }[tone]
  return (
    <div role={tone === 'bad' ? 'alert' : undefined} className={cx('flex items-center justify-between gap-3 rounded-md px-3 py-2', styles)}>
      <div className="min-w-0 break-words">{children}</div>
      {action}
    </div>
  )
}

export function ErrorNote({ error }: { error: unknown }) {
  if (!error) return null
  return (
    <p role="alert" className="flex gap-2 rounded-md bg-bad-soft px-3 py-2 break-words text-bad">
      <CircleAlert size={15} strokeWidth={1.75} className="mt-0.5 shrink-0" aria-hidden />
      <span className="min-w-0">{error instanceof Error ? error.message : String(error)}</span>
    </p>
  )
}

export function Empty({ icon: Icon, children, action }: { icon?: LucideIcon; children: ReactNode; action?: ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-3 px-4 py-14 text-center text-muted">
      {Icon && <Icon size={22} strokeWidth={1.5} aria-hidden />}
      <p className="max-w-md text-balance">{children}</p>
      {action}
    </div>
  )
}

/** Stands in for a list while it loads. */
export function Loading({ rows = 6 }: { rows?: number }) {
  return (
    <div role="status" aria-label="Loading" className="space-y-3 py-3">
      {Array.from({ length: rows }, (_, i) => (
        <div key={i} className="h-4 animate-pulse rounded bg-ink/5" style={{ width: `${92 - ((i * 17) % 40)}%` }} />
      ))}
    </div>
  )
}

// ---- Tables ----

/** `rows` is how many there are in all, when only some of them are drawn. */
export function Table({ children, head, cols, rows }: { children: ReactNode; head?: ReactNode; cols?: string[]; rows?: number }) {
  return (
    <table aria-rowcount={rows === undefined ? undefined : rows + 1} className="w-full table-fixed border-separate border-spacing-0">
      {cols && (
        <colgroup>
          {cols.map((c, i) => (
            <col key={i} className={c} />
          ))}
        </colgroup>
      )}
      {head && (
        <thead>
          <tr>{head}</tr>
        </thead>
      )}
      <tbody>{children}</tbody>
    </table>
  )
}

/** A table's head stays in view at the top of what scrolls. `--under` is where that is: a scrolling area sets it to take back the
 *  space at its own top, where rows would show above the head, and a list with a bar over its head to the height of that bar.
 *  `className` gives the column its width; a column with "@max-3xl:hidden" steps aside when the page is narrow. */
export function Th({ children, right, className }: { children?: ReactNode; right?: boolean; className?: string }) {
  return (
    <th scope="col" className={cx('sticky top-[var(--under,0px)] z-10 truncate border-b border-line bg-surface px-2 py-2 shadow-[1px_0_0_var(--color-surface),-1px_0_0_var(--color-surface)] text-xs font-medium text-muted first:pl-0 last:pr-0', right ? 'text-right' : 'text-left', className)}>
      {children}
    </th>
  )
}

export function Td({ children, right, className, title, colSpan }: { children?: ReactNode; right?: boolean; className?: string; title?: string; colSpan?: number }) {
  return (
    <td colSpan={colSpan} title={title} className={cx('border-b border-line px-2 py-2 align-middle first:pl-0 last:pr-0', right && 'num text-right', className)}>
      {children}
    </td>
  )
}

/** A table row that opens something. Enter opens it; the up and down arrows move between rows. `index` is its place in a list that is only partly drawn. */
export function Row({ open, selected, children, className, index, height }: { open?: () => void; selected?: boolean; children: ReactNode; className?: string; index?: number; height?: number }) {
  if (!open) return <tr className={className}>{children}</tr>
  const onClick = (e: MouseEvent) => {
    if (!(e.target as HTMLElement).closest('button, a, input, select, label')) open()
  }
  const onKeyDown = (e: KeyboardEvent<HTMLTableRowElement>) => {
    if (e.target !== e.currentTarget) return
    if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      open()
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      let next = e.key === 'ArrowDown' ? e.currentTarget.nextElementSibling : e.currentTarget.previousElementSibling
      while (next && !next.hasAttribute('data-row')) next = e.key === 'ArrowDown' ? next.nextElementSibling : next.previousElementSibling
      if (!(next instanceof HTMLElement)) return
      e.preventDefault()
      next.focus()
      if (selected) next.click()
    }
  }
  return (
    <tr data-row tabIndex={0} aria-rowindex={index === undefined ? undefined : index + 2} style={{ height }} aria-selected={selected} onClick={onClick} onKeyDown={onKeyDown} className={cx('group transition-colors focus-visible:-outline-offset-2', selected ? 'bg-accent-soft [--row:var(--color-accent-soft)]' : 'hover:bg-paper hover:[--row:var(--color-paper)]', height !== undefined && '[&>td]:py-1', '[&>td:first-child]:shadow-[-8px_0_0_var(--row,transparent)] [&>td:last-child]:shadow-[8px_0_0_var(--row,transparent)]', className)}>
      {children}
    </tr>
  )
}

/** Two lines of text in a cell: what it is, and quietly, what else is known. Each keeps to one line. */
export function Two({ main, sub, muted }: { main: ReactNode; sub?: ReactNode; muted?: boolean }) {
  return (
    <div className="min-w-0">
      <div className={cx('truncate', muted ? 'text-muted' : 'font-medium')} title={typeof main === 'string' ? main : undefined}>
        {main}
      </div>
      {sub && (
        <div className="truncate text-xs text-muted" title={typeof sub === 'string' ? sub : undefined}>
          {sub}
        </div>
      )}
    </div>
  )
}

/** An amount in a list. Money coming in stands out; everything else is plain. */
export function Amount({ cents, signed }: { cents: number; signed?: boolean }) {
  return <span className={cx('num whitespace-nowrap', signed && cents > 0 && 'text-accent')}>{signed && cents > 0 ? `+${money(cents)}` : money(cents)}</span>
}

export function Clip({ count, onClick }: { count: number; onClick?: () => void }) {
  const label = count === 0 ? 'No document' : `${count} ${count === 1 ? 'document' : 'documents'}`
  const look = cx('num inline-flex h-6 items-center gap-0.5 rounded px-1 text-xs', count === 0 ? 'text-ink/30' : 'text-muted')
  const inner = (
    <>
      <Paperclip size={14} strokeWidth={1.75} aria-hidden />
      <span className={count > 1 ? '' : 'sr-only'}>{count > 1 ? count : label}</span>
    </>
  )
  return onClick ? (
    <button type="button" title={label} onClick={onClick} className={cx(look, 'hover:bg-ink/5 hover:text-ink')}>
      {inner}
    </button>
  ) : (
    <span title={label} className={look}>
      {inner}
    </span>
  )
}

// ---- Finding things ----

/** A search box, with the other ways to narrow a list behind one button that shows how many are in use. */
export function FilterBar({ search, onSearch, placeholder, active = 0, clear, fields, children }: {
  search: string
  onSearch: (text: string) => void
  placeholder: string
  active?: number
  clear?: () => void
  fields?: ReactNode
  children?: ReactNode
}) {
  return (
    <div className="mb-2 flex flex-wrap items-center gap-2">
      <div className="relative w-72 max-w-full">
        <Search size={15} strokeWidth={1.75} className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted" aria-hidden />
        <Input type="search" value={search} onChange={(e) => onSearch(e.target.value)} placeholder={placeholder} aria-label={placeholder} className="pl-8" />
      </div>
      {fields && (
        <Popover
          label="Filters"
          button={(p) => (
            <Button {...p} icon={SlidersHorizontal} className={active > 0 ? 'border-accent/40 bg-accent-soft text-accent hover:bg-accent-soft' : ''}>
              Filter{active > 0 && <span className="num">· {active}</span>}
            </Button>
          )}
        >
          {() => <div className="grid w-80 grid-cols-2 gap-3 p-4">{fields}</div>}
        </Popover>
      )}
      {clear && (active > 0 || search !== '') && <IconButton icon={X} label="Clear search and filters" onClick={clear} />}
      {children && <div className="ml-auto flex items-center gap-2">{children}</div>}
    </div>
  )
}

/** Text written by an agent or a person, shown as Markdown. Raw HTML in it is not rendered. */
export function Prose({ text, muted }: { text: string; muted?: boolean }) {
  const heading = ({ children }: { children?: ReactNode }) => <p className="font-semibold">{children}</p>
  return (
    <div className={cx('max-w-[75ch] space-y-2 leading-relaxed break-words', muted && 'text-muted')}>
      <Markdown
        remarkPlugins={[remarkGfm]}
        components={{
          h1: heading,
          h2: heading,
          h3: heading,
          h4: heading,
          ul: ({ children }) => <ul className="list-disc space-y-1 pl-5">{children}</ul>,
          ol: ({ children }) => <ol className="list-decimal space-y-1 pl-5">{children}</ol>,
          code: ({ children }) => <code className="rounded bg-ink/5 px-1 text-[12px]">{children}</code>,
          pre: ({ children }) => <pre className="overflow-auto rounded border border-line bg-surface p-2 text-xs">{children}</pre>,
          a: ({ children }) => <span className="underline">{children}</span>,
          img: () => null,
          table: ({ children }) => (
            <div className="overflow-auto">
              <table className="border-collapse">{children}</table>
            </div>
          ),
          th: ({ children, style }) => (
            <th style={style} className="border-b border-line px-3 py-1 text-left text-xs font-medium text-muted first:pl-0">
              {children}
            </th>
          ),
          td: ({ children, style }) => (
            <td style={style} className="num border-b border-line px-3 py-1 align-top first:pl-0">
              {children}
            </td>
          ),
        }}
      >
        {text}
      </Markdown>
    </div>
  )
}

/** The first line of Markdown text with its markup removed, for one-line previews. */
export function plainFirstLine(text: string): string {
  const line = text.split('\n').find((l) => l.trim()) ?? ''
  return line.replace(/^\s*(#{1,6}|[-*+]|\d+\.)\s+/, '').replace(/(\*\*|__|`)/g, '')
}
