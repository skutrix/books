// Signs the finished downloads with the update key and writes latest.json, which the app installs a newer version from.
//   node feed.mjs <folder with the downloads> <tag> <owner/repository>
// Needs TAURI_SIGNING_PRIVATE_KEY and TAURI_SIGNING_PRIVATE_KEY_PASSWORD.
import { execFileSync } from 'node:child_process'
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { createRequire } from 'node:module'
import { join } from 'node:path'

const [folder, tag, repository] = process.argv.slice(2)
const version = tag.replace(/^v/, '')
const cli = createRequire(new URL('../../package.json', import.meta.url)).resolve('@tauri-apps/cli/tauri.js')

const downloads = [
  { ending: '-setup.exe', computers: ['windows-x86_64'] },
  { ending: '.app.tar.gz', computers: ['darwin-aarch64', 'darwin-x86_64'] },
  { ending: '.AppImage', computers: ['linux-x86_64'] },
]
// A key file and a signature both name the key they belong to, in the same place.
const keyOf = (text) => Buffer.from(Buffer.from(text, 'base64').toString().split('\n')[1], 'base64').subarray(2, 10).toString('hex')
const { plugins } = JSON.parse(readFileSync(new URL('../../crates/app/tauri.conf.json', import.meta.url), 'utf8'))
const platforms = {}
for (const { ending, computers } of downloads) {
  const found = readdirSync(folder).filter((name) => name.endsWith(ending))
  if (found.length !== 1) throw new Error(`expected one ${ending}, found ${found.length}`)
  const file = join(folder, found[0])
  // The signature names the version, so that an old release cannot be passed off as a new one.
  execFileSync(process.execPath, [cli, 'signer', 'sign', '--app-version', version, file], { stdio: ['ignore', 'ignore', 'inherit'] })
  const signature = readFileSync(`${file}.sig`, 'utf8').trim()
  if (keyOf(signature) !== keyOf(plugins.updater.pubkey)) throw new Error('the update key is not the one that tauri.conf.json names, so installed apps would refuse this')
  const url = `https://github.com/${repository}/releases/download/${tag}/${encodeURIComponent(found[0])}`
  for (const computer of computers) platforms[computer] = { signature, url }
}
writeFileSync(join(folder, 'latest.json'), `${JSON.stringify({ version, platforms }, null, 2)}\n`)
