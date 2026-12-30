// Opt-in only. Runs a real, billable Codex turn against a loopback-only form.
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import process from 'node:process'
import { createInterface } from 'node:readline'

if (process.argv.length !== 4 || process.argv[2] !== '--codex')
  throw new Error('Expected --codex PATH_TO_DESKTOP_TEST_EXE')
const root = await mkdtemp(join(tmpdir(), 'kettu-browser-agent-'))
const project = join(root, 'workspace')
const first = randomUUID().slice(0, 8)
const second = randomUUID().slice(0, 8)
let saved = false
const server = createServer((req, res) => {
  res.setHeader('Content-Type', 'text/html; charset=utf-8')
  if (req.url === '/one')
    res.end(
      '<title>Form</title><form action="/save"><label>Message<input name="message"></label><button>Save</button></form>',
    )
  else if (req.url === '/save?message=Kettu') {
    saved = true
    res.end('<title>Saved</title><h1>Saved Kettu</h1><p>Receipt ' + first + '</p>')
  } else if (req.url === '/two') res.end('<title>Second</title><h1>Code ' + second + '</h1>')
  else res.writeHead(404).end()
})

function child(exe, args, env) {
  const proc = spawn(exe, args, {
    env,
    windowsHide: true,
    stdio: ['pipe', 'pipe', 'ignore'],
    timeout: 240000,
  })
  const done = once(proc, 'close')
  return {
    lines: createInterface({ input: proc.stdout }),
    send(frame) {
      proc.stdin.write(JSON.stringify(frame) + '\n')
    },
    async stop() {
      proc.stdin.end()
      const [code] = await done
      assert.equal(code, 0, 'Child process did not exit cleanly')
    },
  }
}

await mkdir(project)
server.listen(0, '127.0.0.1')
await once(server, 'listening')
const base = 'http://127.0.0.1:' + server.address().port
const pipe = child(
  resolve(process.argv[3]),
  [
    '--ignored',
    '--exact',
    'browser_live::builtin::webview::tests::browser_agent_pipe',
    '--nocapture',
    '--test-threads=1',
  ],
  { ...process.env, KETTU_BROWSER_TEST_PIPE: '1' },
)
const host = child(process.execPath, [join(import.meta.dirname, 'run-live.mjs'), 'en'], {
  ...process.env,
  KETTU_GPUI_DATA_DIR: root,
  KETTU_USER_DATA: undefined,
  NODE_OPTIONS: undefined,
  NODE_PATH: undefined,
})
const send = (frame) => host.send({ v: 1, id: 0, ...frame })
const prompt = `Test Kettu's built-in browser on a temporary local form. Use only Kettu browser_* tools, no shell, no files, no other sites. Select target builtin. Navigate to ${base}/one. Use browser_type to fill Message with Kettu, then browser_click Save. Use browser_tabs action new, navigate to ${base}/two, note the displayed code, list the tabs, select the first tab by index, and browser_snapshot it to read its receipt. Close the second tab by index, keep the first open for me. Reply with only both codes, receipt first. If blocked, stop and report only the exact browser error code and short generic reason in English, no sensitive details.`
const answered = new Set()
const seen = new Set()
const visits = []
const selected = []
const closed = []
const methods = new Set()
let input = ''
const messages = []
let started = false
let running = false
let replyCount = 0
pipe.lines.on('line', (line) => {
  const pos = line.indexOf('KETTU_REPLY ')
  if (pos < 0) return
  replyCount++
  host.send(JSON.parse(line.slice(pos + 12)))
})
try {
  send({ op: 'addproject', path: project })
  for await (const f of host.lines) {
    const frame = JSON.parse(f)
    const { op, id, data } = frame
    if (!seen.has(op)) {
      seen.add(op)
      console.log('Live host', op)
    }
    if (op === 'error' || op === 'failure')
      throw new Error([op, frame.action, frame.error].join(' '))
    if (op === 'project') send({ op: 'checkagent', token: 1, agent: 'codex', project })
    if (op === 'agent' && !started) {
      started = true
      send({ op: 'create', epoch: 1, agent: 'codex', project, text: prompt })
    }
    if (op === 'service' && data?.event === 'builtinBrowser') {
      if (data.op === 'state') continue
      if (data.op === 'select') {
        selected.push(data.generation)
        continue
      }
      if (data.op === 'navigate') {
        assert.ok(data.url === base + '/one' || data.url === base + '/two', 'Unexpected navigation')
        visits.push(data.generation)
      }
      if (data.op === 'cdp') methods.add(data.method)
      else if (data.op !== 'ownership') console.log('WebView2', data.op, data.generation)
      if (data.op === 'close') closed.push(data.generation)
      pipe.send({ id, data })
    }
    if (op !== 'thread') continue
    messages.splice(frame.from, messages.length - frame.from, ...frame.messages)
    for (const message of frame.messages) {
      if (message.kind === 'tool' && message.info?.status === 'in_progress')
        input = message.title + ' ' + message.body
      if (
        message.kind === 'permission' &&
        message.approved === null &&
        !answered.has(message.request)
      ) {
        const { title, detail, request, entry, binding } = message
        const scope = input + ' ' + detail
        const option = message.options?.find((o) => o.kind === 'allow_once')
        if (
          !option ||
          !request ||
          !binding ||
          !/^kettu[:：] *browser_(select_target|navigate|type|click|snapshot|tabs|targets)$/i.test(
            title,
          ) ||
          (title.endsWith('select_target') && !scope.includes('builtin')) ||
          (title.endsWith('navigate') && !scope.includes(base))
        )
          throw new Error('Unexpected permission request')
        console.log('Allow once', title)
        input = ''
        answered.add(request)
        send({ op: 'choose', id, entry, request, binding, option: option.id })
      }
    }
    if (frame.append?.kind === 'assistant' && messages[frame.append.index])
      messages[frame.append.index].text += frame.append.text
    running ||= frame.running
    if (running && !frame.running) break
  }
  console.log(
    'WebView2 replies',
    replyCount,
    'saved',
    saved,
    'selected',
    selected,
    'closed',
    closed,
  )
  assert.ok(seen.has('created') && running)
  assert.ok(saved && methods.has('Input.insertText') && methods.has('Input.dispatchMouseEvent'))
  assert.ok(methods.has('Accessibility.getFullAXTree') && new Set(visits).size === 2)
  assert.ok(
    selected.includes(visits[0]) && closed.includes(visits[1]) && !closed.includes(visits[0]),
  )
  const output = messages.findLast((message) => message.kind === 'assistant')?.text ?? ''
  assert.ok(output.includes(first) && output.includes(second), 'Missing live page evidence')
  console.log('Codex read both generated codes and left the form open.')
} finally {
  server.close()
  server.closeAllConnections()
  try {
    await Promise.all([pipe.stop(), host.stop()])
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}
