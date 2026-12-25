// Has fal.ai read narration.txt aloud: one sound file a scene, with the second at which each word is said.
//
//   node site/video/voice.mjs <folder> --voices Brian,Sarah --only match     hear one scene in some voices
//   node site/video/voice.mjs <folder> --voices Brian                        the whole reading
//   node site/video/voice.mjs <folder> --voices Brian --only end --again      one scene once more, in place of the last
//   add --price to see what it would cost, without a key
//
// It asks for the fal.ai key and keeps it nowhere. fal.ai gets the narration's text and nothing else.
// A line that was read before in the same words and voice is not paid for again.

import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'
import { parseArgs } from 'node:util'

const MODEL = 'fal-ai/elevenlabs/tts/multilingual-v2'
const DOLLARS_PER_1000 = 0.1
const VOICES = 'Aria Roger Sarah Laura Charlie George Callum River Liam Charlotte Alice Matilda Will Jessica Eric Chris Brian Daniel Lily Rachel Bill Adam'.split(' ')

function stop(message) {
  console.error(message)
  process.exit(1)
}

const { values: options, positionals } = parseArgs({ allowPositionals: true, options: { voices: { type: 'string', default: 'Brian' }, only: { type: 'string' }, again: { type: 'boolean' }, price: { type: 'boolean' } } })
if (!positionals[0]) stop('Name a folder for the sound files: node site/video/voice.mjs <folder> --voices Brian')
const folder = resolve(positionals[0])
const voices = options.voices.split(',').map((v) => v.trim())
const unknown = voices.filter((v) => !VOICES.includes(v))
if (unknown.length > 0) stop(`There is no voice called ${unknown.join(', ')}. Choose from: ${VOICES.join(', ')}.`)

const lines = readFileSync(join(dirname(fileURLToPath(import.meta.url)), 'narration.txt'), 'utf8')
  .split(/\r?\n/)
  .filter((l) => l.trim() && !l.startsWith('#'))
  .map((l) => ({ scene: l.slice(0, l.indexOf(':')).trim(), text: l.slice(l.indexOf(':') + 1).trim() }))
const only = options.only?.split(',').map((s) => s.trim())
if (options.again && !only) stop('Name the scenes to read again, for example: --only end --again')
const missing = (only ?? []).filter((s) => !lines.some((l) => l.scene === s))
if (missing.length > 0) stop(`narration.txt has no scene called ${missing.join(', ')}.`)

const wanted = voices.flatMap((voice) =>
  lines.flatMap(({ scene, text }, i) => {
    if (only && !only.includes(scene)) return []
    const file = join(folder, `${voice}-${scene}`)
    const kept = !options.again && existsSync(`${file}.json`) && existsSync(`${file}.mp3`) && JSON.parse(readFileSync(`${file}.json`, 'utf8')).text === text
    return [{ voice, scene, text, file, kept, before: lines[i - 1]?.text, after: lines[i + 1]?.text }]
  }),
)
const todo = wanted.filter((w) => !w.kept)
const characters = todo.reduce((sum, w) => sum + w.text.length, 0)
console.log(`${todo.length} of ${wanted.length} lines to read, ${characters} characters, about $${((characters / 1000) * DOLLARS_PER_1000).toFixed(2)} at fal.ai's list price.`)
if (options.price) process.exit(0)

/** Reads the key without showing it. */
function askKey() {
  const input = process.stdin
  if (!input.isTTY) stop('Run this in a terminal, so that it can ask for your fal.ai key.')
  process.stdout.write('Paste your fal.ai key and press Enter (it is not shown): ')
  input.setRawMode(true)
  input.setEncoding('utf8')
  return new Promise((done) => {
    let key = ''
    input.on('data', (typed) => {
      for (const c of typed) {
        if (c === '\u0003') stop('\nStopped.')
        if (c === '\r' || c === '\n') {
          input.setRawMode(false)
          input.pause()
          console.log()
          return done(key.trim())
        }
        key = c === '\b' || c === '\u007f' ? key.slice(0, -1) : key + c
      }
    })
  })
}

async function read({ voice, scene, text, file, before, after }, key) {
  const answer = await fetch(`https://fal.run/${MODEL}`, {
    method: 'POST',
    headers: { Authorization: `Key ${key}`, 'Content-Type': 'application/json' },
    body: JSON.stringify({ text, voice, timestamps: true, previous_text: before ?? null, next_text: after ?? null }),
    signal: AbortSignal.timeout(120000),
  })
  if (answer.status === 401 || answer.status === 403) stop(`fal.ai did not accept the key, or the account has no credit (${answer.status}).`)
  if (!answer.ok) throw new Error(`fal.ai answered ${answer.status}: ${(await answer.text()).slice(0, 300)}`)
  const { audio, timestamps } = await answer.json()
  const url = new URL(audio.url)
  if (url.protocol !== 'https:' || !/(^|\.)fal\.media$/.test(url.hostname)) throw new Error(`The sound is at an address that is not fal.ai's: ${url.hostname}`)
  const sound = await fetch(url, { signal: AbortSignal.timeout(120000) })
  if (!sound.ok) throw new Error(`The sound could not be downloaded (${sound.status}).`)
  writeFileSync(`${file}.mp3`, Buffer.from(await sound.arrayBuffer()))
  writeFileSync(`${file}.json`, JSON.stringify({ voice, scene, text, timestamps }))
  console.log(`${voice}: ${scene}`)
}

mkdirSync(folder, { recursive: true })
if (todo.length > 0) {
  const key = process.env.FAL_KEY || (await askKey())
  if (!key) stop('No key was given.')
  for (const line of todo) {
    await read(line, key).catch((error) => stop(`${line.voice}, ${line.scene}: ${error.message}\nWhat was read so far is kept. Run the same command again to go on.`))
  }
}

// The sounds are inside the page, since a preview pane may not load files beside it.
const page = join(folder, 'listen.html')
const rows = wanted.map((w) => `<h2>${w.voice}: ${w.scene}</h2><audio controls src="data:audio/mpeg;base64,${readFileSync(`${w.file}.mp3`).toString('base64')}"></audio><p>${w.text.replace(/&/g, '&amp;').replace(/</g, '&lt;')}</p>`)
writeFileSync(page, `<!doctype html><meta charset="utf-8"><title>Narration</title><style>body{font:16px/1.5 system-ui;max-width:640px;margin:40px auto}h2{font-size:16px;margin:28px 0 6px}audio{width:100%}</style>${rows.join('\n')}`)
console.log(`Done. Listen here: ${pathToFileURL(page)}`)
