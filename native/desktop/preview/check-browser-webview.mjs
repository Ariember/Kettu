// Run from the ignored desktop integration test. No agent or live host is started.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { resolve } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'
import { runnerImport } from './host-import.mjs'

async function load(relative) {
  const source = resolve(import.meta.dirname, '../../../src')
  return (
    await runnerImport(resolve(source, relative + '.ts'), {
      resolve: { alias: { '@shared': resolve(source, 'shared') } },
      logLevel: 'silent',
    })
  ).module
}

const { BuiltinBrowser } = await load('host-services/browser/builtin')
const { BrowserOrigins } = await load('host-services/browser/origins')
const { SurfaceControls } = await load('shared/control')
const form =
  '<!doctype html><title>Form</title><form action="/saved">' +
  '<label>Message<input name="message"></label><button>Save</button></form>' +
  '<script>console.warn("Local fixture")</script>'
let formBytes
const server = createServer((request, response) => {
  response.setHeader('Content-Type', 'text/html; charset=utf-8')
  if (request.url === '/form') {
    // CDP reports the whole encoded HTTP response, including its headers.
    const before = request.socket.bytesWritten
    response.once('finish', () => {
      formBytes = request.socket.bytesWritten - before
    })
    response.end(form)
  } else if (request.url === '/saved?message=Kettu')
    response.end('<title>Saved</title><h1>Saved Kettu</h1>')
  else if (request.url === '/two') response.end('<title>Second</title><h1>Another page</h1>')
  else response.writeHead(404).end()
})
server.listen(0, '127.0.0.1')
await once(server, 'listening')
const base = 'http://127.0.0.1:' + server.address().port
const pipe = spawn(
  process.argv[2],
  [
    '--ignored',
    '--exact',
    'browser_live::builtin::webview::tests::browser_agent_pipe',
    '--nocapture',
    '--test-threads=1',
  ],
  {
    env: { ...process.env, KETTU_BROWSER_TEST_PIPE: '1' },
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'inherit'],
    timeout: 90000,
  },
)
const done = once(pipe, 'close')
let generation = 0
const session = 'webview-fixture'
const browser = new BuiltinBrowser(
  {
    rowForSession: (key) => (key === session ? 1 : undefined),
    emit(id, data) {
      if (['state', 'select', 'blank'].includes(data.op)) return
      if (data.op === 'navigate') assert.equal(new URL(data.url).origin, base)
      pipe.stdin.write(JSON.stringify({ id, data }) + '\n')
    },
  },
  new SurfaceControls({ changed: (id, state) => browser.controlChanged(id, state) }),
  new BrowserOrigins({}, {}),
  (id) => id === session,
  (_level, message) => assert.fail(message),
  () => ++generation,
)
createInterface({ input: pipe.stdout }).on('line', (line) => {
  const pos = line.indexOf('KETTU_REPLY ')
  if (pos < 0) return
  const { id, data } = JSON.parse(line.slice(pos + 12))
  browser.receive(id, data)
})
const call = (name, args = {}) => browser.call(session, name, args, () => {})
function ref(page, role) {
  const line = page.snapshot.split('\n').find((line) => line.includes(role))
  const match = line?.match(/\[ref=(e\d+)\]/)
  assert.ok(match, 'Missing reference for ' + role)
  return match[1]
}

try {
  const opened = (await call('browser_navigate', { url: base + '/form' })).value
  assert.equal(opened.status, 200)
  const input = ref(opened, 'textbox "Message"')
  const typed = (await call('browser_type', { ref: input, text: 'Kettu' })).value
  assert.match(typed.snapshot, /value="Kettu"/)
  const { messages } = (await call('browser_console_messages')).value
  assert.ok(messages.some((m) => m.level === 'warn' && m.text === 'Local fixture'))
  const { requests } = (await call('browser_network_requests')).value
  const loaded = requests.find((r) => r.url === base + '/form')
  assert.equal(loaded.status, 200)
  assert.ok(formBytes > form.length)
  assert.equal(loaded.size, formBytes)
  // A hidden tab must continue receiving mouse input after its screenshot.
  const capture = await call('browser_take_screenshot')
  assert.equal(capture.imageMimeType, 'image/jpeg')
  assert.ok(capture.image.length > 0)
  const clicked = await call('browser_click', { ref: ref(typed, 'button "Save"') })
  assert.match(clicked.value.snapshot, /Saved Kettu/)
  await call('browser_tabs', { action: 'new' })
  const next = await call('browser_navigate', { url: base + '/two' })
  assert.match(next.value.snapshot, /Another page/)
  await call('browser_tabs', { action: 'select', index: 0 })
  assert.match((await call('browser_snapshot')).value.snapshot, /Saved Kettu/)
  assert.equal((await call('browser_tabs', { action: 'close', index: 1 })).value.tabs.length, 1)
} finally {
  browser.close(session)
  pipe.stdin.end()
  server.close()
  server.closeAllConnections()
  const [code] = await done
  assert.equal(code, 0)
}
