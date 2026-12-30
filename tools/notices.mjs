// Writes the licences of everything inside the app to crates/app/LICENSES.zip, which is installed with it.
// Most of those licences, MIT and Apache too, ask for their text to go with every copy. Stops when a package has none to give.
import { execSync } from 'node:child_process'
import { readdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { crc32, deflateRawSync } from 'node:zlib'

const run = (program, args) => execSync([program, ...args].join(' '), { encoding: 'utf8', maxBuffer: 1 << 28 })
const isLicence = /^(un)?(licen[cs]e|copying|notice|copyright)/i

const SYSTEMS = ['x86_64-pc-windows-msvc', 'aarch64-apple-darwin', 'x86_64-apple-darwin', 'x86_64-unknown-linux-gnu']

/** Every crate the app is built from on the systems it is released for, without those that only build or test it. */
function crates() {
  const { packages, resolve } = JSON.parse(run('cargo', ['metadata', '--format-version', '1', '--locked', ...SYSTEMS.flatMap((s) => ['--filter-platform', s])]))
  const nodes = new Map(resolve.nodes.map((n) => [n.id, n]))
  const found = new Set()
  const waiting = packages.filter((p) => p.name === 'skutrix-books-app').map((p) => p.id)
  while (waiting.length) {
    const id = waiting.pop()
    if (found.has(id)) continue
    found.add(id)
    waiting.push(...nodes.get(id).deps.filter((d) => d.dep_kinds.some((k) => k.kind === null)).map((d) => d.pkg))
  }
  return packages
    .filter((p) => p.source && found.has(p.id))
    .map((p) => ({ name: p.name, version: p.version, licence: p.license ?? '', by: p.authors.join(', '), from: p.repository ?? '', dir: dirname(p.manifest_path) }))
}

/** Every package in the pages the app shows. Tailwind only builds them, but leaves its own styles there. pdf.js uses the canvas one outside browsers only. */
function pages() {
  const listed = (args) => Object.values(JSON.parse(run('pnpm', ['--filter', 'web', 'licenses', 'list', '--json', ...args]))).flat()
  return [...listed(['--prod']), ...listed(['--dev']).filter((p) => p.name === 'tailwindcss')].filter((p) => !p.name.startsWith('@napi-rs/canvas')).flatMap((p) =>
    p.paths.map((dir, i) => ({ name: p.name, version: p.versions[i] ?? p.versions[0], licence: p.license, by: p.author ?? '', from: p.homepage ?? '', dir })),
  )
}

/** The letters in the invoices the app makes. */
const FONT = { name: 'Noto Sans', version: '2.015', licence: 'OFL-1.1', by: 'The Noto Project Authors', from: 'https://github.com/notofonts/latin-greek-cyrillic', dir: fileURLToPath(new URL('../crates/server/assets/noto-sans', import.meta.url)) }

function texts(dir) {
  const files = readdirSync(dir, { withFileTypes: true })
  const inFolders = files.filter((f) => f.isDirectory() && /^licen[cs]es?$/i.test(f.name)).flatMap((f) => readdirSync(join(dir, f.name)).map((n) => join(f.name, n)))
  return [...files.filter((f) => f.isFile() && isLicence.test(f.name)).map((f) => f.name), ...inFolders].sort().map((f) => readFileSync(join(dir, f), 'utf8').replaceAll('\r\n', '\n').trim()).filter(Boolean)
}

const standard = (name) => readFileSync(new URL(`licences/${name}.txt`, import.meta.url), 'utf8').replaceAll('\r\n', '\n').trim()

/** The same licence is in hundreds of packages, each time with other names in it. Takes those lines out, so that the rest is needed once. */
function split(text) {
  const names = /^\W*(Copyright\s*(\([cC]\)|©|\d|[A-Z])|\([cC]\)\s|©).*$/
  const lines = text.split('\n')
  return { who: lines.filter((l) => names.test(l)).map((l) => l.trim()), rest: lines.filter((l) => !names.test(l)).join('\n').trim() }
}

/** A zip with one file in it, always the same for the same text. */
function zip(name, text) {
  const file = Buffer.from(name)
  const packed = deflateRawSync(text, { level: 9 })
  // Version 2.0, UTF-8 names, deflate, 1 January 1980.
  const about = Buffer.alloc(26)
  ;[20, 0x800, 8, 0, 0x21].forEach((n, i) => about.writeUInt16LE(n, i * 2))
  ;[crc32(text), packed.length, text.length].forEach((n, i) => about.writeUInt32LE(n, 10 + i * 4))
  about.writeUInt16LE(file.length, 22)
  const local = Buffer.concat([Buffer.from('PK\x03\x04'), about, file, packed])
  const entry = Buffer.concat([Buffer.from('PK\x01\x02\x14\x00'), about, Buffer.alloc(14), file])
  const end = Buffer.alloc(22)
  end.write('PK\x05\x06')
  end.writeUInt16LE(1, 8)
  end.writeUInt16LE(1, 10)
  end.writeUInt32LE(entry.length, 12)
  end.writeUInt32LE(local.length, 16)
  return Buffer.concat([local, entry, end])
}

const all = [...crates(), ...pages(), FONT].sort((a, b) => a.name.localeCompare(b.name))
const byLicence = new Map()
const missing = []
for (const p of all) {
  let found = texts(p.dir)
  if (!found.length) {
    // Some packages only name their licence. Then its standard text goes in, with who wrote the package.
    const known = ['MIT', 'BSD-3-Clause', 'MPL-2.0'].find((l) => p.licence.split(/[^\w.-]+/).includes(l))
    if (!known) missing.push(`${p.name} ${p.version} (${p.licence || 'no licence named'})`)
    else found = [standard(known)]
    p.told = true
  }
  for (const text of found) {
    const { who, rest } = split(text)
    const key = rest.replace(/\s+/g, ' ')
    if (!byLicence.has(key)) byLicence.set(key, { rest, packages: [] })
    byLicence.get(key).packages.push({ ...p, who })
  }
}
if (missing.length) {
  console.error(`No licence text for:\n  ${missing.join('\n  ')}`)
  process.exit(1)
}

const line = '='.repeat(80)
const out = [`Skutrix Books contains the work of others. These are the ${all.length} packages in it and their licences.\nEach address leads to the project, where its source code is.`]
for (const { rest, packages } of byLicence.values()) {
  const listed = packages.map((p) => [[`${p.name} ${p.version}`, p.licence, p.told && p.by, p.from].filter(Boolean).join(' · '), ...p.who.map((w) => `    ${w}`)].join('\n'))
  out.push(line, listed.join('\n'), '-'.repeat(80), rest)
}
const text = Buffer.from(`${out.join('\n\n')}\n`)
const packed = zip('LICENSES.txt', text)
writeFileSync(new URL('../crates/app/LICENSES.zip', import.meta.url), packed)
console.log(`${all.length} packages, ${byLicence.size} licence texts, ${Math.round(packed.length / 1024)} KB`)
