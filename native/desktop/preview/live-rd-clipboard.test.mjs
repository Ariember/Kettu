import assert from 'node:assert/strict'
import path from 'node:path'
import { runnerImport } from 'vite'

const {
  module: { windowsRemoteClipboard },
} = await runnerImport(path.join(import.meta.dirname, 'live-rd-clipboard.ts'), {
  configFile: false,
  envDir: false,
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
})

const calls = []
const clipboard = windowsRemoteClipboard(async (text) => {
  calls.push(text)
  if (calls.length === 1) return { kind: 'busy' }
  return text === undefined ? { kind: 'private' } : { kind: 'written' }
})
assert.deepEqual(await clipboard.read(), { kind: 'private' })
await clipboard.write('example')
assert.deepEqual(calls, [undefined, undefined, 'example'])
for (const text of ['', 'prefix\0suffix', 'x'.repeat(1_000_001)]) {
  await assert.rejects(clipboard.write(text), /Invalid remote clipboard text/)
}
const cancel = new AbortController()
cancel.abort()
await assert.rejects(clipboard.read(cancel.signal), { name: 'AbortError' })
await assert.rejects(clipboard.write('cancelled', cancel.signal), { name: 'AbortError' })
assert.equal(calls.length, 3)

const blocked = new AbortController()
let attempts = 0
const retry = windowsRemoteClipboard(async () => {
  ++attempts
  blocked.abort()
  return { kind: 'busy' }
})
await assert.rejects(retry.write('cancelled', blocked.signal), { name: 'AbortError' })
assert.equal(attempts, 1)
const invalid = windowsRemoteClipboard(async () => ({ kind: 'none' }))
await assert.rejects(invalid.write('not accepted'), /Clipboard write failed/)
