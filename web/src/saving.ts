// Saving a file from a browser. The desktop app asks with the system's own dialog instead.

import { saveFile } from './viewer'

type SaveTarget = { createWritable: () => Promise<{ write: (data: Blob) => Promise<void>; close: () => Promise<void> }> }
type Picker = (options: { suggestedName: string; types: { description: string; accept: Record<string, string[]> }[] }) => Promise<SaveTarget>

/** Asks where to save, in browsers that can. `null` when the owner changes their mind, `undefined` when the browser cannot ask. */
export async function askWhere(suggestedName: string): Promise<SaveTarget | null | undefined> {
  const picker = (window as { showSaveFilePicker?: Picker }).showSaveFilePicker
  if (!picker) return undefined
  const [description, kind, extension] = suggestedName.endsWith('.pdf') ? ['PDF', 'application/pdf', '.pdf'] : ['Zip file', 'application/zip', '.zip']
  try {
    return await picker({ suggestedName, types: [{ description, accept: { [kind]: [extension] } }] })
  } catch (e) {
    if (e instanceof DOMException && e.name === 'AbortError') return null
    throw e
  }
}

/** Saves to the place `askWhere` gave, or to the browser's downloads. True when it went where the owner chose. */
export async function saveTo(target: SaveTarget | undefined, blob: Blob, filename: string): Promise<boolean> {
  if (target) {
    const out = await target.createWritable()
    await out.write(blob)
    await out.close()
    return true
  }
  const url = URL.createObjectURL(blob)
  saveFile({ url, filename })
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
  return false
}
