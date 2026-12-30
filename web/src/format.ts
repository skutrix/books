/** Reads "1,234.56" or "-12.3" as cents; null when it is empty or not an amount. */
export function toCents(text: string): number | null {
  const cleaned = text.replace(/[$,\s]/g, '')
  if (!/^-?\d+(\.\d{0,2})?$/.test(cleaned)) return null
  return Math.round(Number(cleaned) * 100)
}

/** The same, for places where only a positive amount makes sense. */
export function toPositiveCents(text: string): number | null {
  const cents = toCents(text)
  return cents !== null && cents >= 0 ? cents : null
}

export const plainAmount = (cents: number) => (cents / 100).toFixed(2)

export const count = (n: number, one: string, many = `${one}s`) => `${n.toLocaleString('en-US')} ${n === 1 ? one : many}`

const pad = (n: number) => String(n).padStart(2, '0')
export const isoDay = (d: Date) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`
export const today = () => isoDay(new Date())

export function dayBefore(iso: string): string {
  const [y, m, d] = iso.split('-').map(Number)
  return isoDay(new Date(y, m - 1, d - 1))
}

/** "2026-12-18" as "Dec 18", with the year when it is not this one. */
export function day(iso: string | null | undefined): string {
  if (!iso) return ''
  const [y, m, d] = iso.slice(0, 10).split('-').map(Number)
  if (!y || !m || !d) return iso
  const sameYear = y === new Date().getFullYear()
  return new Date(y, m - 1, d).toLocaleDateString('en-US', { month: 'short', day: 'numeric', year: sameYear ? undefined : 'numeric' })
}

/** "2026-11" as "Nov 2026". */
export function monthName(month: string): string {
  const [y, m] = month.split('-').map(Number)
  return new Date(y, m - 1, 1).toLocaleDateString('en-US', { month: 'short', year: 'numeric' })
}

export const period = (from: string, to: string) => `${day(from)} – ${day(to)}`

/** A moment, as "Dec 21, 12:19 PM", with the year when it is not this one. */
export function when(iso: string | null | undefined): string {
  if (!iso) return ''
  const d = new Date(iso)
  const sameYear = d.getFullYear() === new Date().getFullYear()
  return d.toLocaleString('en-US', { month: 'short', day: 'numeric', year: sameYear ? undefined : 'numeric', hour: 'numeric', minute: '2-digit' })
}

export const fileSize = (bytes: number) => (bytes < 1024 * 1024 ? `${Math.max(1, Math.round(bytes / 1024))} KB` : `${(bytes / 1024 / 1024).toFixed(1)} MB`)

/** Reads "1.5" as 1500 thousandths; null when it is not a quantity. */
export function toQuantity(text: string): number | null {
  const cleaned = text.replace(/[,\s]/g, '')
  return /^\d+(\.\d{0,3})?$/.test(cleaned) ? Math.round(Number(cleaned) * 1000) : null
}

export const plainQuantity = (thousandths: number) => String(thousandths / 1000)

/** Reads "8.875" or "8.875%" as 88750 parts per million; null when it is not a percentage. */
export function toPpm(text: string): number | null {
  const cleaned = text.replace(/[%\s]/g, '')
  return /^\d+(\.\d{0,4})?$/.test(cleaned) ? Math.round(Number(cleaned) * 10_000) : null
}

export const percent = (ppm: number) => `${ppm / 10_000}%`
