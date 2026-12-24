import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import App from './App.tsx'
import './index.css'
import { pollEvery } from './live.ts'
import { UndoProvider } from './undo.tsx'
import { watchUnsaved } from './unsaved.ts'

const queryClient = new QueryClient({
  defaultOptions: { queries: { refetchOnWindowFocus: true, refetchInterval: pollEvery(15_000), retry: false } },
})

watchUnsaved(queryClient)

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <QueryClientProvider client={queryClient}>
      <UndoProvider>
        <App />
      </UndoProvider>
    </QueryClientProvider>
  </StrictMode>,
)
