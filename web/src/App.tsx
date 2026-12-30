import { useQuery } from '@tanstack/react-query'
import {
  ArrowLeftRight,
  BookText,
  Bot,
  ChartNoAxesColumn,
  FileText,
  House,
  ShoppingBag,
  Store,
  Inbox,
  ListTree,
  LoaderCircle,
  Lock,
  MessageSquareText,
  ReceiptText,
  Settings as Gear,
  X,
  type LucideIcon,
} from 'lucide-react'
import { useLayoutEffect, useRef, useState } from 'react'
import { api, getConnection, setDevConnection, type BankAccount, type BankTransaction, type Company, type JobOverview, type MissingReport, type Platforms as PlatformList, type Proposal } from './api'
import { count, day } from './format'
import { AccountPage } from './pages/AccountPage'
import { Accounts } from './pages/Accounts'
import { Assistants } from './pages/Assistants'
import { Bank } from './pages/Bank'
import { DocumentPage } from './pages/DocumentPage'
import { Documents } from './pages/Documents'
import { EntryPage } from './pages/EntryPage'
import { Home } from './pages/Home'
import { InvoiceEditor } from './pages/InvoiceEditor'
import { InvoicePage } from './pages/InvoicePage'
import { CustomerPage, Invoices } from './pages/Invoices'
import { InvoiceSettingsPage } from './pages/InvoiceSettings'
import { Journal } from './pages/Journal'
import { NewEntry } from './pages/NewEntry'
import { OpeningBalances } from './pages/OpeningBalances'
import { Platforms } from './pages/Platforms'
import { Reports } from './pages/Reports'
import { Review } from './pages/Review'
import { Settings } from './pages/Settings'
import { Setup } from './pages/Setup'
import { Vendors, VendorPage } from './pages/Vendors'
import { ChatPane } from './chat'
import { useInvoices } from './invoicing'
import { useLive } from './live'
import { Questions } from './questions'
import { go, isReturning, usePath } from './router'
import { Button, cx, ErrorNote, Field, IconButton, Input, PanelSlotProvider } from './ui'
import { UpdateNote } from './updates'
import { DocumentViewer } from './viewer'

const NAV: { id: string; label: string; icon: LucideIcon }[][] = [
  [
    { id: 'home', label: 'Home', icon: House },
    { id: 'review', label: 'Review', icon: Inbox },
  ],
  [
    { id: 'bank', label: 'Transactions', icon: ArrowLeftRight },
    { id: 'platforms', label: 'Platforms', icon: ShoppingBag },
    { id: 'invoices', label: 'Invoices', icon: ReceiptText },
    { id: 'vendors', label: 'Vendors', icon: Store },
    { id: 'documents', label: 'Documents', icon: FileText },
  ],
  [
    { id: 'accounts', label: 'Accounts', icon: ListTree },
    { id: 'journal', label: 'Journal', icon: BookText },
    { id: 'reports', label: 'Reports', icon: ChartNoAxesColumn },
  ],
  [
    { id: 'assistants', label: 'Assistants', icon: Bot },
    { id: 'settings', label: 'Settings', icon: Gear },
  ],
]

function ConnectForDevelopment() {
  const [apiBase, setApiBase] = useState(import.meta.env.DEV ? 'http://127.0.0.1:47615' : window.location.origin)
  const [token, setToken] = useState('')
  return (
    <main className="mx-auto max-w-sm px-6 pt-[18vh]">
      <h1 className="text-lg font-semibold">Connect to the backend</h1>
      <p className="mt-1 text-muted">
        Start the server with <code>--show-ui-token</code> and paste the token it prints.
      </p>
      <form
        className="mt-5 space-y-3"
        onSubmit={(e) => {
          e.preventDefault()
          setDevConnection({ apiBase: apiBase.trim(), token: token.trim() })
          window.location.reload()
        }}
      >
        <Field label="Backend address">
          <Input value={apiBase} onChange={(e) => setApiBase(e.target.value)} />
        </Field>
        <Field label="UI token">
          <Input type="password" value={token} onChange={(e) => setToken(e.target.value)} autoFocus />
        </Field>
        <Button variant="primary" type="submit" disabled={!token.trim()}>
          Connect
        </Button>
      </form>
    </main>
  )
}

function usePlatformIds(company: Company): Set<number> {
  const banks = useQuery({ queryKey: ['bank-accounts', company.id], queryFn: () => api<BankAccount[]>(`/companies/${company.id}/bank-accounts`) })
  return new Set((banks.data ?? []).filter((b) => b.feed !== 'bank').map((b) => b.id))
}

/** What waits for the owner in each part of the app. The same questions the pages ask, so the answers are shared. */
function useWaiting(company: Company): Record<string, { count: number; more?: boolean; label: string; urgent?: boolean }> {
  const base = `/companies/${company.id}`
  const escalated = useQuery({ queryKey: ['proposals', company.id, 'escalated'], queryFn: () => api<Proposal[]>(`${base}/proposals?status=escalated&limit=1000`) })
  const statements = useQuery({ queryKey: ['statements', company.id, 'status=escalated'], queryFn: () => api<unknown[]>(`${base}/statements?status=escalated`) })
  const uncategorized = useQuery({ queryKey: ['bank-transactions', company.id, 'uncategorized'], queryFn: () => api<BankTransaction[]>(`${base}/bank-transactions?status=uncategorized&limit=1000`) })
  const missing = useQuery({ queryKey: ['missing-documents', company.id, ''], queryFn: () => api<MissingReport>(`${base}/documents/missing?limit=1`) })
  const review = (escalated.data?.length ?? 0) + (statements.data?.length ?? 0)
  const isPlatform = usePlatformIds(company)
  const platformList = useQuery({ queryKey: ['platforms', company.id], queryFn: () => api<PlatformList>(`${base}/platforms`) })
  const platforms = (platformList.data?.platforms ?? []).reduce((sum, p) => sum + p.open_lines, 0)
  const bank = (uncategorized.data ?? []).filter((t) => !isPlatform.has(t.bank_account_id)).length
  // Only the newest are asked for.
  const more = (uncategorized.data ?? []).length >= 1000
  const documents = missing.data?.count ?? 0
  const late = (useInvoices(company).data ?? []).filter((i) => i.days_late > 0).length
  return {
    review: { count: review, label: `${review} need your decision`, urgent: true },
    bank: { count: bank, more, label: `${more ? 'More than ' : ''}${count(bank, 'transaction')} without a category` },
    platforms: { count: platforms, label: `${count(platforms, 'line')} for you to decide` },
    invoices: { count: late, label: `${count(late, 'invoice is', 'invoices are')} late` },
    documents: { count: documents, label: `${count(documents, 'payment')} waiting for a document` },
  }
}

function Sidebar({ company, path, chatOpen, toggleChat }: { company: Company; path: string; chatOpen: boolean; toggleChat: () => void }) {
  const waiting = useWaiting(company)
  const isPlatform = usePlatformIds(company)
  const [section, id] = path.split('/')
  // A platform's lines are read on the same page as a bank's, but belong with the platforms.
  const here = section === 'bank' && isPlatform.has(Number(id)) ? 'platforms' : section
  const jobs = useQuery({ queryKey: ['jobs', company.id], queryFn: () => api<JobOverview[]>(`/companies/${company.id}/jobs`) })
  const running = jobs.data?.find((j) => j.active_run)
  return (
    <nav aria-label="Main" className="flex w-13 shrink-0 flex-col border-r border-line bg-paper px-2 py-3 wide:w-50">
      <button
        type="button"
        onClick={() => go('/settings/company')}
        title={`${company.name} · company settings`}
        className="mb-3 flex h-9 items-center gap-2.5 rounded-md px-1 text-left hover:bg-ink/5 wide:px-2"
      >
        <span className="flex size-6 shrink-0 items-center justify-center rounded-md bg-accent text-xs font-semibold text-white tight:mx-auto" aria-hidden>
          {company.name.trim().charAt(0).toUpperCase()}
        </span>
        <span className="truncate font-semibold tight:sr-only">{company.name}</span>
      </button>
      {NAV.map((group, i) => (
        <div key={i} className={cx(i > 0 && 'mt-4')}>
          {group.map(({ id, label, icon: Icon }) => {
            const w = waiting[id]
            const current = here === id
            return (
              <button
                key={id}
                type="button"
                onClick={() => go(`/${id}`)}
                aria-current={current ? 'page' : undefined}
                title={w?.count ? `${label}: ${w.label}` : label}
                className={cx(
                  'relative mb-px flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left font-medium transition-colors tight:justify-center',
                  current ? 'bg-ink/7 text-ink' : 'text-muted hover:bg-ink/5 hover:text-ink',
                )}
              >
                <Icon size={17} strokeWidth={1.75} className={cx('shrink-0', current && 'text-accent')} aria-hidden />
                <span className="flex-1 truncate tight:sr-only">{label}</span>
                {w && w.count > 0 && (
                  <>
                    <span className={cx('num rounded-full text-[11px] leading-4 font-semibold tight:hidden', w.urgent ? 'bg-warn px-1.5 text-white' : 'text-muted')}>{w.count.toLocaleString('en-US')}{w.more && '+'}</span>
                    <span className="absolute top-1 right-1 size-1.5 rounded-full bg-warn wide:hidden" aria-hidden />
                  </>
                )}
              </button>
            )
          })}
        </div>
      ))}
      <div className="mt-auto space-y-px text-xs text-muted">
        <UpdateNote current={path === 'settings/version'} />
        {running && (
          <button type="button" onClick={() => go('/assistants/jobs')} title={`Running: ${running.title}`} className="flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left hover:bg-ink/5 hover:text-ink tight:justify-center">
            <LoaderCircle size={15} className="shrink-0 animate-spin text-accent" aria-hidden />
            <span className="truncate tight:sr-only">{running.title}</span>
          </button>
        )}
        <button
          type="button"
          onClick={toggleChat}
          aria-pressed={chatOpen}
          title={chatOpen ? 'Hide the chat' : 'Chat with an assistant beside your books'}
          className={cx('flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left text-[13px] font-medium transition-colors tight:justify-center', chatOpen ? 'bg-ink/7 text-ink' : 'hover:bg-ink/5 hover:text-ink')}
        >
          <MessageSquareText size={17} strokeWidth={1.75} className={cx('shrink-0', chatOpen && 'text-accent')} aria-hidden />
          <span className="truncate tight:sr-only">Chat</span>
        </button>
        {company.locked_through && (
          <button
            type="button"
            onClick={() => go('/settings/periods')}
            title={`The books are locked through ${day(company.locked_through)}`}
            className="flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left hover:bg-ink/5 hover:text-ink tight:justify-center"
          >
            <Lock size={15} strokeWidth={1.75} className="shrink-0" aria-hidden />
            <span className="truncate tight:sr-only">Locked to {day(company.locked_through)}</span>
          </button>
        )}
      </div>
    </nav>
  )
}

function Page({ company, path }: { company: Company; path: string }) {
  const [section, a, b, c] = path.split('/')
  const id = Number(a)
  switch (section) {
    case 'review':
      return <Review company={company} open={id || null} />
    case 'bank':
      return <Bank company={company} selected={id || null} view={b} />
    case 'platforms':
      return <Platforms company={company} />
    case 'invoices':
      if (id) return b === 'edit' ? <InvoiceEditor key={path} company={company} id={id} /> : <InvoicePage key={id} company={company} id={id} />
      if (a === 'new') return <InvoiceEditor key={path} company={company} copy={b === 'copy' ? Number(c) : undefined} customer={b === 'customer' ? Number(c) : undefined} />
      if (a === 'customers' && Number(b)) return <CustomerPage key={b} company={company} id={Number(b)} />
      return a === 'settings' ? <InvoiceSettingsPage company={company} part={b} /> : <Invoices company={company} view={a} />
    case 'vendors':
      return id ? <VendorPage key={id} company={company} id={id} /> : <Vendors company={company} />
    case 'documents':
      return id ? <DocumentPage key={id} company={company} id={id} /> : <Documents company={company} view={a} />
    case 'accounts':
      if (a === 'opening') return <OpeningBalances company={company} />
      return id ? <AccountPage key={id} company={company} id={id} /> : <Accounts company={company} />
    case 'journal':
      if (a === 'new') return <NewEntry company={company} />
      return id ? <EntryPage key={id} company={company} entryId={id} /> : <Journal company={company} />
    case 'reports':
      return <Reports company={company} view={a} />
    case 'assistants':
      return <Assistants company={company} view={a} />
    case 'settings':
      return <Settings company={company} view={a} />
    default:
      return <Home company={company} />
  }
}

const scrolled = new Map<string, number>()

const CHAT_KEY = 'skutrix-books.chat'

function Shell({ company }: { company: Company }) {
  const path = usePath() || 'home'
  const main = useRef<HTMLElement>(null)
  const [slot, setSlot] = useState<HTMLElement | null>(null)
  const [chatOpen, setChatOpen] = useState(() => localStorage.getItem(CHAT_KEY) === 'open')
  const { shown, openShown, dismissShown } = useLive()
  const showChat = (open: boolean) => {
    localStorage.setItem(CHAT_KEY, open ? 'open' : 'closed')
    setChatOpen(open)
  }
  const current = useRef(path)
  // Going back to a list returns to the place in it; anything else starts at the top.
  useLayoutEffect(() => {
    current.current = path
    main.current?.scrollTo(0, isReturning() ? (scrolled.get(path) ?? 0) : 0)
  }, [path])
  return (
    <PanelSlotProvider value={slot}>
      <div className="flex h-full overflow-hidden">
        <DocumentViewer />
        <Sidebar company={company} path={path} chatOpen={chatOpen} toggleChat={() => showChat(!chatOpen)} />
        <div className="@container/work relative flex min-w-0 flex-1">
          <main ref={main} onScroll={(e) => scrolled.set(current.current, e.currentTarget.scrollTop)} className="@container relative min-w-0 flex-1 overflow-auto [scrollbar-gutter:stable] px-6 pt-4 pb-10 [--under:-1rem]">
            {shown && (shown.note || shown.waiting) && (
              <div role="status" className="mb-3 flex items-center gap-2.5 rounded-md bg-accent-soft py-1.5 pr-1.5 pl-3">
                <Bot size={16} strokeWidth={1.75} className="shrink-0 text-accent" aria-hidden />
                <p className="min-w-0 flex-1 break-words">{shown.note ?? `${shown.by} wants to show you a page.`}</p>
                {shown.waiting && <Button onClick={openShown}>Show it</Button>}
                <IconButton icon={X} label="Dismiss" onClick={dismissShown} />
              </div>
            )}
            <Page company={company} path={path} />
          </main>
          <aside ref={setSlot} aria-label="Details" className="shrink-0 empty:hidden @min-[59rem]/work:relative @max-[59rem]/work:absolute @max-[59rem]/work:inset-y-0 @max-[59rem]/work:right-0 @max-[59rem]/work:z-30" />
          {!chatOpen && <Questions className="absolute right-4 bottom-4 z-40 max-h-[70%] w-[24rem] max-w-[calc(100%-2rem)] overflow-auto rounded-lg bg-surface shadow-[0_12px_32px_-8px_rgb(23_33_29/0.35)]" />}
        </div>
        <ChatPane open={chatOpen} close={() => showChat(false)} />
      </div>
    </PanelSlotProvider>
  )
}

export default function App() {
  const connected = getConnection() !== null
  const companies = useQuery({ queryKey: ['companies'], queryFn: () => api<Company[]>('/companies'), enabled: connected })

  if (!connected) return <ConnectForDevelopment />
  if (companies.isPending) return null
  if (companies.error)
    return (
      <div className="mx-auto max-w-md px-6 pt-[18vh]">
        <ErrorNote error={companies.error} />
      </div>
    )
  const company = companies.data[0]
  return company ? <Shell company={company} /> : <Setup />
}
