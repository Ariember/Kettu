import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { readFile } from 'node:fs/promises'
import { once } from 'node:events'
import { fileURLToPath, URL } from 'node:url'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import process from 'node:process'

const executable = process.argv[2] || fileURLToPath(new URL('kettu-web-surface', import.meta.url))
const bootstrap = await readFile(new URL('bridge.js', import.meta.url), 'utf8')
const width = 480
const height = 360

function u32(value) {
  const bytes = Buffer.alloc(4)
  bytes.writeUInt32BE(value)
  return bytes
}
function str(value) {
  const bytes = Buffer.from(value)
  return Buffer.concat([u32(bytes.length), bytes])
}
function html(label) {
  return (
    '<!doctype html><meta charset=utf-8><style>body {background:#f4a0a1}</style>' +
    '<script>const api = window.chrome.webview;const emit = value => api.postMessage(JSON.stringify({value}));api.addEventListener("message",e=>emit(JSON.parse(e.data).data));window.addEventListener("message",e=>emit(e.data))</script>' +
    '<iframe sandbox="allow-scripts" srcdoc="<script>parent.postMessage(&quot;' +
    label +
    '&quot;,&quot;*&quot;)</script>"></iframe>'
  )
}
function surface(capture) {
  const child = spawn(executable, [], { stdio: ['pipe', 'pipe', 'inherit'] })
  const exited = once(child, 'exit')
  let buffered = Buffer.alloc(0)
  child.stdin.write(
    Buffer.concat([
      Buffer.of(Number(capture)),
      u32(width),
      u32(height),
      str('Kettu'),
      str(html('ready')),
      str(bootstrap),
    ]),
  )
  async function* events() {
    for await (const chunk of child.stdout) {
      buffered = Buffer.concat([buffered, chunk])
      while (buffered.length >= 5) {
        const kind = buffered[0]
        const length = buffered.readUInt32BE(1)
        assert.ok(length <= 6 * 1024 * 1024)
        if (buffered.length < 5 + length) break
        const data = buffered.subarray(5, 5 + length)
        buffered = buffered.subarray(5 + length)
        if (kind === 3) throw new Error('Web surface failed with ' + data.toString())
        if (kind === 1) yield JSON.parse(data.toString()).value
        else if (kind === 4) yield data
        else assert.ok(kind === 2 || kind === 5)
      }
    }
  }
  const reader = events()
  return {
    async next() {
      const { value, done } = await reader.next()
      assert.ok(!done, 'The helper exited before sending a response')
      return value
    },
    write(command, ...args) {
      child.stdin.write(Buffer.concat([Buffer.of(command), ...args.map(str)]))
    },
    async close() {
      child.stdin.end()
      const [code] = await exited
      assert.equal(code, 0)
    },
    kill() {
      if (child.exitCode === null) child.kill()
    },
  }
}
async function interactive() {
  const page = surface(false)
  try {
    assert.equal(await page.next(), 'ready')
    page.write(1)
    page.write(2, 'window.__kettuTell(' + JSON.stringify(JSON.stringify({ data: '工作流' })) + ')')
    assert.equal(await page.next(), '工作流')
    page.write(3, 'Kettu 2', html('reload') + '<!--' + 'a'.repeat(3 * 1024 * 1024) + '-->')
    assert.equal(await page.next(), 'reload')
    page.write(0)
    await page.close()
  } finally {
    page.kill()
  }
}
async function capture() {
  const page = surface(true)
  try {
    let png = await page.next()
    if (png === 'ready') png = await page.next()
    assert.ok(Buffer.isBuffer(png))
    assert.equal(png.readUInt32BE(0), 0x89504e47)
    assert.equal(png.readUInt32BE(16), width)
    assert.equal(png.readUInt32BE(20), height)
    await page.close()
  } finally {
    page.kill()
  }
}
await interactive()
console.log('WebKit communication, window focus and large reload passed')
await capture()
console.log('WebKit PNG capture passed')
