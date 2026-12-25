export const GITHUB = 'https://github.com/skutrix/books'
export const RELEASES = `${GITHUB}/releases`

/** An address on this site, wherever it is served from. */
export const to = (path = '') => `${import.meta.env.BASE_URL.replace(/\/$/, '')}/${path}`
