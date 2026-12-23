import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { Download, ExternalLink, RefreshCw } from 'lucide-react'
import { api, type UpdateStatus } from './api'
import { when } from './format'
import { go } from './router'
import { Button, cx, ErrorNote, Loading, Notice, Prose, Section, Switch } from './ui'

/** The app looks for a newer version by itself, so asking it now and then is enough to hear of one. */
const useUpdates = () => useQuery({ queryKey: ['updates'], queryFn: () => api<UpdateStatus>('/updates'), refetchInterval: 60_000 })

/** Says in the sidebar that there is a newer version. */
export function UpdateNote({ current }: { current: boolean }) {
  const offer = useUpdates().data?.offer
  if (!offer) return null
  const label = `Version ${offer.version} is available`
  return (
    <button
      type="button"
      onClick={() => go('/settings/version')}
      title={label}
      aria-current={current ? 'page' : undefined}
      className={cx('flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left font-medium text-accent tight:justify-center', current ? 'bg-ink/7' : 'hover:bg-ink/5')}
    >
      <Download size={15} strokeWidth={1.75} className="shrink-0" aria-hidden />
      <span className="sr-only">{label}</span>
      <span className="truncate tight:hidden" aria-hidden>
        Update available
      </span>
    </button>
  )
}

function Choice({ label, hint, checked, onChange, disabled }: { label: string; hint: string; checked: boolean; onChange: (on: boolean) => void; disabled: boolean }) {
  return (
    <div className="flex items-start gap-4 border-b border-line py-3">
      <div className="min-w-0 flex-1">
        <div className="font-medium">{label}</div>
        <div className="text-muted">{hint}</div>
      </div>
      <Switch label={label} checked={checked} disabled={disabled} onChange={onChange} />
    </div>
  )
}

/** Which version this is, whether there is a newer one, and where the licences of what is in it are. */
export function Version() {
  const queryClient = useQueryClient()
  const status = useUpdates()
  const settled = (now: UpdateStatus) => queryClient.setQueryData(['updates'], now)
  const check = useMutation({ mutationFn: () => api<UpdateStatus>('/updates/check', { method: 'POST' }), onSuccess: settled })
  const set = useMutation({ mutationFn: (body: { automatic: boolean; betas: boolean }) => api<UpdateStatus>('/updates', { method: 'POST', body }), onSuccess: settled })
  const licences = useMutation({ mutationFn: () => api('/folder/reveal', { method: 'POST', body: { what: 'licences' } }) })
  const install = useMutation({ mutationFn: () => api<{ installing: string }>('/updates/install', { method: 'POST' }) })

  const u = status.data
  if (!u) return status.error ? <ErrorNote error={status.error} /> : <Loading rows={5} />
  const { offer, automatic, betas } = u
  const updating = install.isPending || install.isSuccess
  return (
    <div className="max-w-2xl space-y-8">
      <Section title="This version">
        <div className="space-y-3 border-t border-line pt-3">
          <div className="flex flex-wrap items-start gap-x-4 gap-y-2">
            <div className="min-w-0 flex-1">
              <div className="font-medium">Skutrix Books {u.version}</div>
              {u.desktop && <div className="text-muted">{offer ? `Version ${offer.version} is available` : u.checked_at ? `This is the newest version · checked ${when(u.checked_at)}` : 'Not checked yet'}</div>}
            </div>
            {u.desktop && (
              <Button icon={RefreshCw} busy={check.isPending} disabled={updating} onClick={() => check.mutate()}>
                Check now
              </Button>
            )}
          </div>
          {u.error && <Notice>The last check did not work. {u.error}</Notice>}
          <ErrorNote error={check.error} />
        </div>
      </Section>

      {offer && (
        <Section
          title={`New in ${offer.version}`}
          action={
            <a href={offer.page} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-accent hover:underline">
              Open its page
              <ExternalLink size={13} strokeWidth={1.75} aria-hidden />
            </a>
          }
        >
          <div className="space-y-4 border-t border-line pt-3">
            {offer.notes ? <Prose text={offer.notes} /> : <p className="text-muted">Its page says what changed.</p>}
            {u.installs ? (
              <>
                <p className="text-muted">Skutrix Books closes for a moment and opens again by itself. An open chat ends. A copy of the books as they are now is kept first.</p>
                <Button variant="primary" icon={Download} busy={updating} onClick={() => install.mutate()}>
                  {install.isSuccess ? 'Installing' : install.isPending ? 'Downloading' : `Update to ${offer.version}`}
                </Button>
              </>
            ) : (
              <p className="text-muted">Download this one from its page and install it over this version. Make a backup first.</p>
            )}
            <ErrorNote error={install.error} />
          </div>
        </Section>
      )}

      {u.desktop && (
        <Section title="Looking for new versions">
          <div className="border-t border-line">
            <Choice
              label="Look for new versions every day"
              hint="Asks GitHub which versions there are. Nothing about you or your books is sent, but GitHub sees this computer's internet address. Nothing is installed until you say so."
              checked={automatic}
              disabled={set.isPending}
              onChange={(on) => set.mutate({ automatic: on, betas })}
            />
            <Choice label="Offer beta versions too" hint="They have new features first, and more mistakes." checked={betas} disabled={set.isPending} onChange={(on) => set.mutate({ automatic, betas: on })} />
          </div>
          <ErrorNote error={set.error} />
        </Section>
      )}

      {u.desktop && (
        <div className="space-y-3">
          <p className="text-muted">
            The licences of the software from others in this app are in{' '}
            <button type="button" title="Show it in its folder" onClick={() => licences.mutate()} className="text-accent hover:underline">
              LICENSES.zip
            </button>
            .
          </p>
          <ErrorNote error={licences.error} />
        </div>
      )}
    </div>
  )
}
