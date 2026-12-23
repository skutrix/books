import { useQuery } from '@tanstack/react-query'
import { api, type PortStatus } from './api'
import { Notice } from './ui'

export const usePort = () => useQuery({ queryKey: ['port'], queryFn: () => api<PortStatus>('/port') })

/** The desktop app always starts on the chosen port, so being elsewhere means it was taken. */
export const portTaken = (p: PortStatus) => p.desktop && p.port !== p.chosen

/** Says why the app is not on the port chosen for it. */
export function MovedPort() {
  const p = usePort().data
  if (!p || p.port === p.chosen) return null
  return portTaken(p) ? (
    <Notice>
      Another program is using port {p.chosen}, so Skutrix Books is on {p.port} until it next starts. Choose a port of its own, or close the other program and restart Skutrix Books.
    </Notice>
  ) : (
    <Notice>The server moves to port {p.chosen} the next time it is started, unless its start command names an address.</Notice>
  )
}
