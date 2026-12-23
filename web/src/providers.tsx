import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query'
import { CircleAlert, CircleCheck, RefreshCw } from 'lucide-react'
import { useState } from 'react'
import { api, type Billing, type Provider } from './api'
import { useNotify } from './undo'
import { Button, ErrorNote, Fact, Field, Input, Loading, Notice, Section, Segmented, Select, State } from './ui'

/** The agent CLIs there are. Asking them takes a second or two, so it is done once and when asked for. */
export function useProviders(enabled = true) {
  return useQuery({ queryKey: ['providers'], queryFn: () => api<Provider[]>('/providers'), staleTime: Infinity, refetchInterval: false, refetchOnWindowFocus: false, enabled })
}

const capital = (text: string) => text.charAt(0).toUpperCase() + text.slice(1)

/** What pays for the provider's work, in a few words. */
export function paidBy(p: Provider): string {
  if (p.status.uses_api_key) return 'your API account'
  return p.status.plan ? `your ${capital(p.status.plan)} plan` : 'your subscription'
}

/** A model by one of its usual names, or any other typed in. */
export function ModelInput({ models, value, onChange, id }: { models: string[]; value: string; onChange: (value: string) => void; id: string }) {
  return (
    <>
      <Input list={id} value={value} onChange={(e) => onChange(e.target.value)} placeholder="CLI default" />
      <datalist id={id}>
        {models.map((m) => (
          <option key={m} value={m} />
        ))}
      </datalist>
    </>
  )
}

export function EffortSelect({ efforts, value, onChange }: { efforts: string[]; value: string; onChange: (value: string) => void }) {
  // Keep a saved effort selectable even if it is not one of the usual levels.
  const all = value && !efforts.includes(value) ? [...efforts, value] : efforts
  return (
    <Select value={value} onChange={(e) => onChange(e.target.value)}>
      <option value="">CLI default</option>
      {all.map((e) => (
        <option key={e} value={e}>
          {e}
        </option>
      ))}
    </Select>
  )
}

/** How a provider stands: found or not, signed in or not. */
export function ProviderState({ provider: p }: { provider: Provider }) {
  if (!p.status.path) return <State icon={CircleAlert} tone="warn" label="Not found on this computer" />
  if (p.status.signed_in === false) return <State icon={CircleAlert} tone="warn" label="Not signed in" />
  return <State icon={CircleCheck} tone="good" label={p.status.signed_in ? 'Ready' : 'Installed'} />
}

const CHAT_PROVIDER = 'skutrix-books.chat.provider'

/** The provider chats are started with: the one chosen last, or else the first that is on this computer. */
export function useChatProvider(all: Provider[] | undefined): [Provider | undefined, (key: string) => void] {
  const [chosen, setChosen] = useState(() => localStorage.getItem(CHAT_PROVIDER))
  const able = all?.filter((p) => p.can_chat) ?? []
  return [
    able.find((p) => p.key === chosen) ?? able.find((p) => p.status.path) ?? able[0],
    (key) => {
      localStorage.setItem(CHAT_PROVIDER, key)
      setChosen(key)
    },
  ]
}

export function InstallHelp({ provider: p }: { provider: Provider }) {
  return (
    <p className="text-muted">
      Install {p.name} as{' '}
      <a href={p.install_url} target="_blank" rel="noreferrer" className="text-accent hover:underline">
        its own guide
      </a>{' '}
      describes, then check again. Skutrix Books does not include it.
    </p>
  )
}

type ProviderPatch = { billing?: Billing; chat_model?: string; chat_effort?: string; program?: string }

/** Saves a provider's settings. Its key lets a chat wait for a choice that is still being saved. */
export const SAVING_PROVIDER = ['save-provider']
function useSaveProvider(p: Provider, saved?: () => void) {
  const queryClient = useQueryClient()
  return useMutation({
    mutationKey: SAVING_PROVIDER,
    mutationFn: (patch: ProviderPatch) => api<Provider>(`/providers/${p.key}`, { method: 'POST', body: patch }),
    onSuccess: (next) => {
      queryClient.setQueryData<Provider[]>(['providers'], (all) => all?.map((other) => (other.key === next.key ? next : other)))
      saved?.()
    },
  })
}

/** The model and effort chats start with, saved as they are chosen. */
export function ChatChoices({ provider: p, providers, choose }: { provider: Provider; providers: Provider[] | undefined; choose: (key: string) => void }) {
  const save = useSaveProvider(p)
  const model = p.setting.chat_model ?? ''
  const models = model && !p.models.includes(model) ? [...p.models, model] : p.models
  const able = providers?.filter((other) => other.can_chat) ?? []
  return (
    <div className="space-y-2">
      {able.length > 1 && (
        <Field label="Assistant">
          <Select value={p.key} disabled={save.isPending} onChange={(e) => choose(e.target.value)}>
            {able.map((other) => (
              <option key={other.key} value={other.key}>
                {other.name}
                {!other.status.path && ' (not installed)'}
              </option>
            ))}
          </Select>
        </Field>
      )}
      <div className="grid grid-cols-2 gap-3">
        <Field label="Model">
          <Select value={model} disabled={save.isPending} onChange={(e) => save.mutate({ chat_model: e.target.value })}>
            <option value="">CLI default</option>
            {models.map((m) => (
              <option key={m} value={m}>
                {m}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Thinking effort">
          <EffortSelect efforts={p.efforts} value={p.setting.chat_effort ?? ''} onChange={(chat_effort) => save.mutate({ chat_effort })} />
        </Field>
      </div>
      <ErrorNote error={save.error} />
    </div>
  )
}

function ProviderCard({ provider: p }: { provider: Provider }) {
  const notify = useNotify()
  const [form, setForm] = useState({ chat_model: p.setting.chat_model ?? '', chat_effort: p.setting.chat_effort ?? '', program: p.setting.program ?? '' })
  const save = useSaveProvider(p, () => notify('Saved. It applies from the next chat or run.'))
  const changed = form.chat_model !== (p.setting.chat_model ?? '') || form.chat_effort !== (p.setting.chat_effort ?? '') || form.program !== (p.setting.program ?? '')
  const byKey = p.setting.billing === 'api_key'
  return (
    <Section title={p.name} action={<ProviderState provider={p} />}>
      <div className="grid gap-x-10 gap-y-5 border-t border-line pt-4 @3xl:grid-cols-2">
        <div className="space-y-4">
          <div className="space-y-2">
            <Segmented<Billing>
              label="What pays for it"
              value={p.setting.billing}
              onChange={(billing) => save.mutate({ billing })}
              options={[
                { value: 'subscription', label: 'Subscription' },
                { value: 'api_key', label: 'API key' },
              ]}
            />
            <p className="max-w-prose text-muted">
              {byKey
                ? p.key_for_chats
                  ? 'An API key found on this computer is passed on, and its account is charged for chats and jobs.'
                  : `An API key found on this computer is passed on, and its account is charged for jobs. Chats use the account ${p.name} is signed in with.`
                : 'Chats and jobs count toward the plan you are signed in with. An API key found on this computer is never passed on.'}
            </p>
            {byKey && p.status.path && !p.status.uses_api_key && <Notice>No API key was found, so your plan is still used. Set {p.key_variable}, or sign in to {p.name} with an API account.</Notice>}
            {!byKey && p.status.uses_api_key && <Notice>{p.name} itself is signed in with an API account, so that account is charged. Sign in again with your plan to change it.</Notice>}
          </div>
          {!p.status.path && <InstallHelp provider={p} />}
          {p.status.path && p.status.signed_in === false && <p className="text-muted">Open a chat and sign in there, or start it in a terminal. Skutrix Books never sees your sign-in.</p>}
          <dl className="space-y-1.5">
            {p.status.signed_in && <Fact label="Paid by">{capital(paidBy(p))}</Fact>}
            {p.status.version && <Fact label="Version">{p.status.version}</Fact>}
            {p.status.path && <Fact label="Program">{p.status.path}</Fact>}
            {!byKey && p.status.key_in_environment && <Fact label="Not used">{p.status.key_in_environment}, found on this computer</Fact>}
          </dl>
        </div>
        <form
          className="space-y-3"
          onSubmit={(e) => {
            e.preventDefault()
            save.mutate(form)
          }}
        >
          <div className="grid grid-cols-2 gap-3">
            <Field label="Model for chats">
              <ModelInput id={`models-${p.key}`} models={p.models} value={form.chat_model} onChange={(chat_model) => setForm({ ...form, chat_model })} />
            </Field>
            <Field label="Thinking effort for chats">
              <EffortSelect efforts={p.efforts} value={form.chat_effort} onChange={(chat_effort) => setForm({ ...form, chat_effort })} />
            </Field>
          </div>
          <Field label="Program file" hint="Only when it is not found by itself.">
            <Input value={form.program} onChange={(e) => setForm({ ...form, program: e.target.value })} placeholder="Found automatically" />
          </Field>
          <Button variant="primary" type="submit" busy={save.isPending} disabled={!changed}>
            Save
          </Button>
        </form>
      </div>
      <div className="mt-3">
        <ErrorNote error={save.error} />
      </div>
    </Section>
  )
}

export function Providers() {
  const providers = useProviders()
  return (
    <div className="space-y-6">
      <div className="flex items-center justify-between gap-4">
        <p className="max-w-prose text-muted">The programs that do the work, for jobs and for the chat beside your books. Each job can have its own model and effort.</p>
        <Button icon={RefreshCw} busy={providers.isFetching} onClick={() => void providers.refetch()}>
          Check again
        </Button>
      </div>
      <ErrorNote error={providers.error} />
      {providers.isPending ? <Loading rows={4} /> : providers.data?.map((p) => <ProviderCard key={`${p.key} ${p.setting.chat_model} ${p.setting.chat_effort}`} provider={p} />)}
    </div>
  )
}
