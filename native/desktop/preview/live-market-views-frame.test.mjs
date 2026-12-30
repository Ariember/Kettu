// Run alone with `node native/desktop/preview/live-market-views-frame.test.mjs`.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import vm from 'node:vm'

function checkHostBridge({ document: html, bridgeToken }) {
  const posted = []
  const sent = []
  let now = 100
  let receiveHost, receiveFrame, reload
  const bridge = {
    addEventListener(type, fn) {
      assert.equal(type, 'message')
      receiveHost = fn
    },
    postMessage(raw) {
      posted.push(JSON.parse(raw))
    },
  }
  const port = { postMessage: (data) => sent.push(data), close() {} }
  const childPort = {}
  const frame = {
    contentWindow: {
      postMessage(data, origin, ports) {
        assert.equal(data.t, 'kettu-plugin-frame-port')
        assert.equal(origin, '*')
        assert.equal(ports[0], childPort)
      },
    },
  }
  const banner = {}
  const button = {
    addEventListener(type, fn) {
      if (type === 'click') reload = fn
    },
  }
  const elements = { 'kpf-frame': frame, 'kpf-reload': button, 'kpf-banner': banner }
  vm.runInNewContext(html.match(/<script>([\s\S]*?)<\/script>/)[1], {
    window: {
      chrome: { webview: bridge },
      addEventListener(type, fn) {
        if (type === 'message') receiveFrame = fn
      },
    },
    document: { activeElement: frame, getElementById: (id) => elements[id] },
    MessageChannel: class {
      port1 = port
      port2 = childPort
    },
    navigator: { userActivation: { isActive: true } },
    performance: { now: () => now },
    clearTimeout() {},
    clearInterval() {},
    setTimeout() {},
    setInterval() {},
  })
  assert.ok(html.includes('sandbox="allow-scripts"'))
  assert.ok(frame.srcdoc.includes("connect-src 'none'"))
  assert.ok(!frame.srcdoc.includes(bridgeToken))
  assert.ok(!frame.srcdoc.includes('chrome.webview'))
  const ready = {
    source: frame.contentWindow,
    origin: 'null',
    data: { t: 'kettu-plugin-frame-ready' },
  }
  receiveFrame({ ...ready, source: {} })
  receiveFrame({ ...ready, origin: 'https://other.invalid' })
  assert.deepEqual(posted, [])
  receiveFrame(ready)
  receiveFrame(ready)
  assert.deepEqual(posted, [{ token: bridgeToken, data: { t: 'live' } }])

  const message = { t: 'message', json: '{"answer":42}' }
  const envelope = { token: bridgeToken, data: message }
  receiveFrame({ ...ready, data: envelope })
  receiveHost({ data: { ...envelope, token: 'wrong' } })
  receiveHost({ data: JSON.stringify(envelope) })
  assert.deepEqual(sent, [])
  receiveHost({ data: envelope })
  assert.deepEqual(sent, [message])

  port.onmessage({ data: { t: 'message', json: 'x'.repeat(1024 * 1024) } })
  assert.equal(posted.length, 1)
  port.onmessage({ data: message })
  assert.deepEqual(posted.at(-1), { token: bridgeToken, data: { ...message, clicked: false } })
  port.onmessage({ data: { t: 'pressed' } })
  port.onmessage({ data: message })
  assert.deepEqual(posted.at(-1), { token: bridgeToken, data: { ...message, clicked: true } })
  now += 5000
  port.onmessage({ data: message })
  assert.deepEqual(posted.at(-1), { token: bridgeToken, data: { ...message, clicked: false } })

  reload()
  assert.deepEqual(posted.at(-1), { token: bridgeToken, data: { t: 'reload' } })
  receiveHost({ data: { token: bridgeToken, data: { t: 'reloadFailed', text: 'Retry' } } })
  assert.equal(button.disabled, false)
  assert.equal(banner.textContent, 'Retry')
  bridge.postMessage = () => {
    throw new Error('private failure')
  }
  reload()
  assert.equal(frame.srcdoc, '')
  assert.equal(button.disabled, true)
  assert.match(banner.textContent, /Could not reach Kettu/)
}

// The file viewer uses the same native frame window, requesting one byte range per live event.
async function checkViewerBridge() {
  const viewerPath = path.join(import.meta.dirname, '../src/files_live/viewer.html')
  const html = await readFile(viewerPath, 'utf8')
  const bridge = await readFile(path.join(import.meta.dirname, '../web-surface/bridge.js'), 'utf8')
  const token = 'a'.repeat(64)
  const script = html.match(/<script>([\s\S]*?)<\/script>/)[1].replace('{{token}}', token)
  function openViewer() {
    const posted = []
    const blobs = []
    const status = {}
    const kettu = {
      postMessage(raw) {
        posted.push(JSON.parse(raw))
      },
    }
    const context = vm.createContext({
      webkit: { messageHandlers: { kettu } },
      addEventListener() {},
      document: {
        documentElement: { lang: 'en' },
        getElementById: () => status,
        querySelector: () => ({ replaceChildren() {} }),
        createElement: () => ({ setAttribute() {}, addEventListener() {} }),
      },
      Blob: globalThis.Blob,
      URL: {
        createObjectURL(blob) {
          blobs.push(blob)
          return 'blob:local'
        },
      },
      atob: globalThis.atob,
      clearTimeout() {},
      setTimeout() {},
    })
    context.window = context
    vm.runInContext(bridge, context)
    vm.runInContext(script + '\nstartViewer()', context)
    const receive = ({ data }) => context.__kettuTell(JSON.stringify(data))
    assert.deepEqual(posted, [{ token, data: { t: 'live' } }])
    return { receive, posted, blobs, status }
  }

  const end = 512 * 1024
  const size = end + 1
  const mime = 'audio/wav'
  const first = { mime, size, offset: 0, end, data: Buffer.alloc(end).toString('base64') }
  const last = { mime, size, offset: end, end: size, data: 'QQ==' }
  const viewer = openViewer()
  await viewer.receive({ data: { token: 'wrong', data: first } })
  assert.equal(viewer.posted.length, 1)
  await viewer.receive({ data: { token, data: first } })
  assert.deepEqual(viewer.posted.slice(1), [{ token, data: { t: 'live' } }])
  assert.equal(viewer.blobs.length, 0)
  await viewer.receive({ data: { token, data: last } })
  await viewer.receive({ data: { token, data: last } })
  assert.equal(viewer.blobs.length, 1)
  assert.equal(viewer.blobs[0].size, size)
  assert.equal(viewer.blobs[0].type, mime)
  assert.equal(await viewer.blobs[0].slice(end).text(), 'A')

  const invalidParts = [last, { ...first, size: 128 * 1024 * 1024 + 1 }, { ...first, data: 'QQ==' }]
  for (const data of invalidParts) {
    const invalid = openViewer()
    await invalid.receive({ data: { token, data } })
    assert.match(invalid.status.textContent, /Unable to display/)
    assert.equal(invalid.posted.length, 1)
    assert.equal(invalid.blobs.length, 0)
  }
}

async function run() {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(
    path.join(import.meta.dirname, 'live-market-views-frame.ts'),
    {
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    },
  )
  const { buildPluginFrameWindow, PLUGIN_FRAME_WINDOW_MAX_BYTES } = module

  // 1. Reload button sends host `{ t: 'reload' }` instead of replaying stale INNER_DOC locally,
  //    and shell handles `reloadFailed` + `trouble` + localized stopped messages.
  const builtEn = buildPluginFrameWindow({
    html: '<main><button id="go">Ping</button></main>',
    pluginTitle: 'Demo Plugin',
    viewTitle: 'Dashboard',
    view: 'dash',
    params: { tab: 'a' },
    locale: 'en',
    theme: 'light',
  })
  const parentHead = builtEn.document.split('</head>')[0]
  assert.ok(parentHead.includes('--text-primary:#383838'))
  assert.ok(parentHead.includes('--font-mono:&quot;JetBrains Mono&quot;'))
  assert.ok(parentHead.includes("script-src 'unsafe-inline' data:;"))
  assert.ok(parentHead.includes("connect-src 'none'"))
  assert.match(builtEn.frameId, /^[0-9a-f]{32}$/)
  assert.match(builtEn.bridgeToken, /^[0-9a-f]{64}$/)
  assert.ok(builtEn.document.includes("sendHost({t:'reload'})"))
  assert.ok(
    !builtEn.document.includes("btnReload.addEventListener('click',function(){mountFrame();})"),
  )
  assert.ok(builtEn.document.includes("told.t==='reloadFailed'"))
  assert.ok(builtEn.document.includes("told.t==='trouble'"))
  assert.ok(builtEn.document.includes('Click Reload to try again.'))
  checkHostBridge(builtEn)
  await checkViewerBridge()

  const builtZh = buildPluginFrameWindow({
    html: '<p>你好</p>',
    pluginTitle: '演示插件',
    viewTitle: '仪表盘',
    view: 'dash',
    params: {},
    locale: 'zh-CN',
    theme: 'dark',
    fit: true,
  })
  assert.ok(builtZh.document.includes('正在重新加载…'))
  assert.ok(builtZh.document.includes('点击“重新加载”重试。'))
  assert.ok(builtZh.document.includes('var FIT_MODE=true;'))
  assert.ok(builtZh.document.includes('--bg-sidebar:#0e0e10'))
  assert.ok(builtZh.document.includes('--bg-selected:rgb(255 255 255 / 8%)'))
  assert.ok(builtZh.document.includes('ResizeObserver'))

  // 2. A large document fits, while raw HTML over PLUGIN_FRAME_LIMITS.html is rejected.
  const largeHtml = `<div>${'A'.repeat(3_500_000)}</div>`
  const builtLarge = buildPluginFrameWindow({
    html: largeHtml,
    pluginTitle: 'Large Plugin',
    viewTitle: 'Big View',
    view: 'big',
    params: {},
    locale: 'en',
    theme: 'light',
  })
  assert.ok(builtLarge.document.length > 3_500_000)
  assert.ok(builtLarge.document.length <= PLUGIN_FRAME_WINDOW_MAX_BYTES)

  assert.throws(
    () =>
      buildPluginFrameWindow({
        html: 'B'.repeat(8 * 1024 * 1024 + 1),
        pluginTitle: 'Too Large',
        viewTitle: 'Overflow',
        view: 'big',
        params: {},
        locale: 'en',
        theme: 'light',
      }),
    { name: 'PreviewError', code: 'text_too_long' },
  )

  console.log('Live market views frame checks passed.')
}

await run()
