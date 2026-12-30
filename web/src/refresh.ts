import { useQueryClient, type Query } from '@tanstack/react-query'
import { useCallback } from 'react'

/** Slow to answer or fixed while the app runs, so not asked again after every change. */
const settled = (query: Query) => query.queryKey[0] === 'sources' || query.queryKey[0] === 'providers' || query.queryKey[0] === 'sales-tax-rate' || query.queryKey[2] === 'check'

/** After a change to the books, brings everything on screen up to date. One change can show in many places. */
export function useRefresh() {
  const queryClient = useQueryClient()
  return useCallback(() => queryClient.invalidateQueries({ predicate: (query) => !settled(query) }), [queryClient])
}
