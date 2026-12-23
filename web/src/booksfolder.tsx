import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { CloudUpload, Ellipsis, FolderOpen, RefreshCw } from 'lucide-react'
import { Fragment, useState } from 'react'
import { api, type BooksFolderStatus } from './api'
import { when } from './format'
import { Button, ErrorNote, Field, Input, Loading, Menu, Notice, Section } from './ui'

export const useBooksFolder = () => useQuery({ queryKey: ['folder'], queryFn: () => api<BooksFolderStatus>('/folder') })

const post = <T,>(path: string, body: unknown = {}) => api<T>(path, { method: 'POST', body })

/** A path that wraps between its folders rather than within a name. */
function Path({ path }: { path: string }) {
  return (
    <div className="font-medium wrap-anywhere">
      {path.split(/(?<=[\\/])/).map((part, i) => (
        <Fragment key={i}>
          {part}
          <wbr />
        </Fragment>
      ))}
    </div>
  )
}

/** Where the books are kept on this computer, and where they are copied for safety. */
export function BooksFolder() {
  const queryClient = useQueryClient()
  const folder = useBooksFolder()
  const [typed, setTyped] = useState('')
  const settled = () => queryClient.invalidateQueries({ queryKey: ['folder'] })
  const openOther = useMutation({ mutationFn: () => post<{ opening: boolean }>('/folder/open-other') })
  const reveal = useMutation({ mutationFn: (what: 'books' | 'backup') => post('/folder/reveal', { what }) })
  const setBackup = useMutation({ mutationFn: (to: string | null) => post('/backup', { folder: to }), onSettled: settled, onSuccess: () => setTyped('') })
  const choose = useMutation({
    mutationFn: () => post<{ path: string | null }>('/folder/choose'),
    onSuccess: ({ path }) => path && setBackup.mutate(path),
  })
  const run = useMutation({ mutationFn: () => post('/backup/run'), onSettled: settled })

  const f = folder.data
  if (!f) return folder.error ? <ErrorNote error={folder.error} /> : <Loading rows={5} />
  const backup = f.backup
  const pickBackup = () => choose.mutate()
  return (
    <div className="max-w-2xl space-y-8">
      <Section title="Where the books are">
        <div className="space-y-3 border-t border-line pt-3">
          <div className="flex flex-wrap items-start gap-x-4 gap-y-2">
            <div className="min-w-0 flex-1">
              <Path path={f.path} />
              <div className="text-muted">The database and every document, in folders by year, month and vendor</div>
            </div>
            {f.desktop && (
              <div className="flex gap-2">
                <Button icon={FolderOpen} onClick={() => reveal.mutate('books')}>
                  Show
                </Button>
                <Button busy={openOther.isPending || openOther.data?.opening} onClick={() => openOther.mutate()}>
                  Open other books…
                </Button>
              </div>
            )}
          </div>
          {f.synced_by && <Notice>{f.synced_by} copies this folder while the books are in use, which can damage them. Move the folder elsewhere on this computer and back up to {f.synced_by} instead.</Notice>}
          <ErrorNote error={openOther.error ?? reveal.error} />
        </div>
      </Section>

      <Section title="Backup">
        <div className="space-y-3 border-t border-line pt-3">
          {backup.path ? (
            <>
              <div className="flex flex-wrap items-start gap-x-4 gap-y-2">
                <div className="min-w-0 flex-1">
                  <Path path={backup.path} />
                  <div className="text-muted">
                    {backup.last_at ? `Last backed up ${when(backup.last_at)}` : 'Not backed up yet'} · every day
                    {backup.synced_by && ` · uploaded by ${backup.synced_by}`}
                  </div>
                </div>
                <div className="flex gap-2">
                  <Button icon={RefreshCw} busy={run.isPending || setBackup.isPending} onClick={() => run.mutate()}>
                    Back up now
                  </Button>
                  <Menu
                    icon={Ellipsis}
                    label="Backup folder"
                    items={[
                      f.desktop && { label: 'Show the backup', onSelect: () => reveal.mutate('backup') },
                      f.desktop && { label: 'Choose another folder…', onSelect: pickBackup },
                      { label: 'Stop backing up', onSelect: () => setBackup.mutate(null) },
                    ]}
                  />
                </div>
              </div>
              {backup.last_error && <Notice tone="bad">The last backup failed: {backup.last_error}</Notice>}
            </>
          ) : (
            <>
              <p className="text-muted">Copies the books every day to a folder you choose. Pick one in Google Drive, OneDrive or Dropbox to keep a copy in the cloud. Anyone who can open that folder can read your books.</p>
              {f.desktop ? (
                <Button variant="primary" icon={CloudUpload} busy={choose.isPending || setBackup.isPending} onClick={pickBackup}>
                  Choose a folder…
                </Button>
              ) : (
                <form
                  className="flex items-end gap-2"
                  onSubmit={(e) => {
                    e.preventDefault()
                    setBackup.mutate(typed)
                  }}
                >
                  <Field label="Folder on this computer" className="min-w-0 flex-1">
                    <Input value={typed} onChange={(e) => setTyped(e.target.value)} placeholder="G:\My Drive" />
                  </Field>
                  <Button variant="primary" type="submit" icon={CloudUpload} busy={setBackup.isPending} disabled={!typed.trim()}>
                    Back up here
                  </Button>
                </form>
              )}
            </>
          )}
          {/* A failed run is already told above, once the status has been read again. */}
          <ErrorNote error={choose.error ?? setBackup.error} />
        </div>
      </Section>
    </div>
  )
}
