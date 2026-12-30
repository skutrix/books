import starlight from '@astrojs/starlight'
import { defineConfig } from 'astro/config'

export default defineConfig({
  site: 'https://skutrix.github.io',
  base: '/books',
  trailingSlash: 'always',
  integrations: [
    starlight({
      title: 'Skutrix Books',
      favicon: '/icon.svg',
      customCss: ['./src/styles/site.css'],
      // Two guides that link to each other need neither a search box nor a list of guides. Both come from Starlight when there are more.
      pagefind: false,
      routeMiddleware: './src/route.ts',
      components: { Head: './src/components/Head.astro', Header: './src/components/Header.astro', Footer: './src/components/Footer.astro' },
    }),
  ],
})
