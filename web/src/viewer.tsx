import { Download, X } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { fetchFile, setDocumentOpener } from './api'
import { ErrorNote, IconButton } from './ui'

type Loaded = { url: string; mediaType: string; filename: string; text: string | null; bytes: ArrayBuffer }

const IMAGES = ['image/png', 'image/jpeg', 'image/gif', 'image/webp']

/** Fetches a kept document's file and holds it for as long as it is shown. */
export const useDocumentFile = (asked: { companyId: number; id: number } | null) => useFile(asked && `/companies/${asked.companyId}/documents/${asked.id}/file`)

/** Fetches a file and holds it for as long as it is shown. `sent` is JSON the file is made from. */
export function useFile(path: string | null, sent?: string) {
  const [loaded, setLoaded] = useState<Loaded | null>(null)
  const [error, setError] = useState<unknown>(null)
  useEffect(() => {
    if (path === null) return
    let stopped = false
    let url = ''
    fetchFile(path, sent)
      .then(async ({ blob, filename }) => {
        if (stopped) return
        url = URL.createObjectURL(blob)
        const bytes = await blob.arrayBuffer()
        const text = blob.type.startsWith('text/') ? await blob.text() : null
        if (!stopped) setLoaded({ url, mediaType: blob.type, filename, text, bytes })
      })
      .catch((e) => !stopped && setError(e))
    return () => {
      stopped = true
      if (url) URL.revokeObjectURL(url)
      setLoaded(null)
      setError(null)
    }
  }, [path, sent])
  return { loaded, error }
}

/** Saves the shown file. */
export function saveFile(file: { url: string; filename: string }) {
  const link = document.createElement('a')
  link.href = file.url
  link.download = file.filename
  link.click()
}

/** The pages of a PDF, drawn here rather than handed to the browser, which may offer to save the file instead of showing it. */
function PdfPages({ bytes, links }: { bytes: ArrayBuffer; links?: boolean }) {
  const holder = useRef<HTMLDivElement>(null)
  const [error, setError] = useState<unknown>(null)
  const [pages, setPages] = useState<number | null>(null)
  useEffect(() => {
    let stopped = false
    const target = holder.current
    ;(async () => {
      const pdfjs = await import('pdfjs-dist')
      const worker = await import('pdfjs-dist/build/pdf.worker.min.mjs?url')
      pdfjs.GlobalWorkerOptions.workerSrc = worker.default
      // A copy, because the reader takes the bytes it is given; nothing in the file is run.
      const pdf = await pdfjs.getDocument({ data: bytes.slice(0), enableXfa: false }).promise
      if (stopped) return
      setPages(pdf.numPages)
      for (let n = 1; n <= pdf.numPages && !stopped && target; n++) {
        const page = await pdf.getPage(n)
        const width = Math.min(target.clientWidth || 900, 1100)
        const scale = (width / page.getViewport({ scale: 1 }).width) * Math.min(window.devicePixelRatio || 1, 2)
        const viewport = page.getViewport({ scale })
        const sheet = document.createElement('div')
        sheet.className = 'relative mx-auto mb-3'
        sheet.style.maxWidth = `${width}px`
        const canvas = document.createElement('canvas')
        canvas.width = viewport.width
        canvas.height = viewport.height
        canvas.style.width = '100%'
        canvas.className = 'block bg-white shadow-[0_1px_4px_rgb(23_33_29/0.18)]'
        canvas.setAttribute('role', 'img')
        canvas.setAttribute('aria-label', `Page ${n} of ${pdf.numPages}`)
        sheet.appendChild(canvas)
        target.appendChild(sheet)
        await page.render({ canvas, viewport }).promise
        if (!links) continue
        for (const { url, rect } of await page.getAnnotations()) {
          if (!String(url).startsWith('https://')) continue
          const [left, top] = viewport.convertToViewportPoint(rect[0], rect[1])
          const [right, bottom] = viewport.convertToViewportPoint(rect[2], rect[3])
          const link = document.createElement('a')
          Object.assign(link, { href: url, target: '_blank', rel: 'noreferrer', title: url, className: 'absolute rounded-sm hover:bg-accent/15' })
          link.setAttribute('aria-label', `Open ${url}`)
          const share = (part: number, whole: number) => `${(part / whole) * 100}%`
          Object.assign(link.style, {
            left: share(Math.min(left, right), viewport.width),
            top: share(Math.min(top, bottom), viewport.height),
            width: share(Math.abs(right - left), viewport.width),
            height: share(Math.abs(bottom - top), viewport.height),
          })
          sheet.appendChild(link)
        }
      }
    })().catch((e) => !stopped && setError(e))
    return () => {
      stopped = true
      target?.replaceChildren()
    }
  }, [bytes, links])
  return (
    <>
      <ErrorNote error={error} />
      {pages === null && !error && <p className="p-6 text-center text-muted">Opening…</p>}
      <div ref={holder} />
    </>
  )
}

/**
 * A kept file as it looks. `fallback` is shown for kinds that cannot be drawn here. `links` makes a PDF's links work,
 * which is for files the app made itself: one from a stranger could lead anywhere.
 */
export function FileView({ loaded, fallback, links }: { loaded: Loaded; fallback?: string | null; links?: boolean }) {
  if (loaded.mediaType === 'application/pdf') return <PdfPages bytes={loaded.bytes} links={links} />
  if (IMAGES.includes(loaded.mediaType)) return <img src={loaded.url} alt={loaded.filename} className="mx-auto max-w-full bg-white shadow-[0_1px_4px_rgb(23_33_29/0.18)]" />
  const text = loaded.text ?? fallback
  if (text) return <pre className="rounded-md bg-surface p-4 font-mono text-xs whitespace-pre-wrap">{text}</pre>
  return <p className="rounded-md bg-surface p-6 text-center text-muted">This kind of file cannot be shown here. Save a copy to open it.</p>
}

/** Shows a kept document over the page. Mounted once; `openDocument` in api.ts opens it. */
export function DocumentViewer() {
  const [asked, setAsked] = useState<{ companyId: number; id: number } | null>(null)
  const { loaded, error } = useDocumentFile(asked)

  useEffect(() => {
    setDocumentOpener((companyId, id) => setAsked({ companyId, id }))
    return () => setDocumentOpener(null)
  }, [])
  useEffect(() => {
    if (!asked) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.stopPropagation()
      setAsked(null)
    }
    window.addEventListener('keydown', onKey, true)
    return () => window.removeEventListener('keydown', onKey, true)
  }, [asked])

  if (!asked) return null
  return (
    <div role="dialog" aria-modal="true" aria-label="Document" className="fixed inset-0 z-50 flex flex-col bg-ink/70">
      <div className="flex items-center gap-1 bg-surface py-1.5 pr-2 pl-4">
        <span className="min-w-0 flex-1 truncate font-medium">{loaded?.filename ?? 'Document'}</span>
        <IconButton icon={Download} label="Save a copy" disabled={!loaded} onClick={() => loaded && saveFile(loaded)} />
        <IconButton icon={X} label="Close" autoFocus onClick={() => setAsked(null)} />
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-4" onClick={(e) => e.target === e.currentTarget && setAsked(null)}>
        <div className="mx-auto max-w-[1100px]">
          <ErrorNote error={error} />
          {!loaded && !error && <p className="p-6 text-center text-white">Opening…</p>}
          {loaded && <FileView loaded={loaded} />}
        </div>
      </div>
    </div>
  )
}
