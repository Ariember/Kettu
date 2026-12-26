// Standalone behavioral tests for `live-artifact-frame.ts` and `ArtifactsService` `openFrame`/`readFile`.
// Run directly with `node native/desktop/preview/live-artifact-frame.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import vm from 'node:vm'

const WEB_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D6'
const CANVAS_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D7'
const DOC_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const SLIDES_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
const SHEET_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5'
const encoder = new globalThis.TextEncoder()

function toBuffer(text) {
  const bytes = encoder.encode(text)
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
}

// Run only the trusted shell, keeping the artifact itself inside the mock iframe.
function checkThemeUpdates(built, palettes, followsTheme) {
  const frame = { contentWindow: { postMessage() {} } }
  const updates = []
  const root = { dataset: {}, style: { setProperty() {} } }
  let hostMessage, frameMessage
  const script = built.document.match(/<script>([\s\S]*?)<\/script>/)[1]
  vm.runInNewContext(script, {
    document: {
      documentElement: root,
      getElementById: (id) => (id === 'kaf-frame' ? frame : null),
      querySelectorAll: () => [],
    },
    window: {
      addEventListener: (_, fn) => {
        frameMessage = fn
      },
      chrome: {
        webview: {
          addEventListener: (_, fn) => {
            hostMessage = fn
          },
        },
      },
    },
    MessageChannel: class {
      port1 = {
        postMessage(msg) {
          if (msg.t === 'theme') updates.push(msg)
        },
      }
    },
  })
  const switchTo = (mode) => {
    const data = { t: 'theme', mode, tokens: palettes[mode] }
    hostMessage({ data: { token: built.bridgeToken, data } })
    assert.equal(root.dataset.theme, mode)
  }
  switchTo('dark')
  frameMessage({ source: frame.contentWindow, data: { t: 'kettu-artifact-ready' } })
  switchTo('light')
  assert.deepEqual(
    updates.map((msg) => msg.mode),
    followsTheme ? ['dark', 'light'] : [],
  )
  for (const msg of updates) assert.deepEqual(msg.tokens, palettes[msg.mode])
}

async function run() {
  const { runnerImport } = await import('vite')
  const resolveCfg = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: frameMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-artifact-frame.ts'),
    resolveCfg,
  )
  const { module: serviceMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-artifacts.ts'),
    resolveCfg,
  )

  const { buildArtifactFrameWindow } = frameMod
  const { ArtifactsService } = serviceMod

  // 1. Web HTML: exact source marks, local CSS/JS/module/image inlining, params extraction, XSS immunity.
  const webHtml = [
    '<!doctype html><html><head>',
    '<link rel="stylesheet" href="./style.css">',
    '<script type="application/json" data-kettu-params>{"accent":{"type":"color","label":"Accent","value":"#2563eb"},"grid":{"type":"boolean","label":"Grid","value":true}}</script>',
    '</head><body>',
    '<h1 id="hero">Interactive Dashboard</h1>',
    '<img src="images/logo.png" alt="Logo">',
    '<script src="./app.js"></script>',
    '<!-- </script><script>window.__xss=1</script> -->',
    '</body></html>',
  ].join('\n')

  const files = new Map([
    ['index.html', webHtml],
    ['style.css', 'h1 { color: var(--accent, #2563eb); }'],
    ['app.js', 'window.__ran = true;'],
    ['images/logo.png', 'PNGDATA'],
  ])

  const builtWeb = await buildArtifactFrameWindow({
    artifactId: WEB_ID,
    title: 'Interactive Dashboard',
    kind: 'web',
    version: 3,
    latestVersion: 3,
    path: 'index.html',
    sourceText: webHtml,
    files: new Set(files.keys()),
    readText: async (p) => files.get(p) ?? null,
    readDataUrl: async (p) => (p === 'images/logo.png' ? 'data:image/png;base64,UE5H' : null),
    strict: true,
    canEdit: true,
    canComment: true,
    theme: 'dark',
    locale: 'zh',
    threads: [
      {
        n: 1,
        threadId: 'thr_1',
        src: webHtml.indexOf('<h1'),
        anchorText: 'Interactive Dashboard',
        anchorPath: 'index.html',
        resolved: false,
        answered: false,
        messages: [
          {
            n: 0,
            byAgent: false,
            byOwner: true,
            body: 'Adjust heading size',
            createdAt: 1000,
            sentAt: null,
          },
        ],
      },
    ],
    pages: [{ path: 'index.html', label: 'index.html' }],
  })

  assert.match(builtWeb.bridgeToken, /^[0-9a-f]{64}$/)
  assert.match(builtWeb.frameId, /^[0-9a-f]{32}$/)
  assert.equal(builtWeb.strict, true)
  assert.equal(builtWeb.params.length, 2)
  assert.equal(builtWeb.params[0].name, 'accent')
  assert.ok(builtWeb.document.includes('sandbox="allow-scripts"'))
  assert.ok(builtWeb.document.includes('--bg-sidebar:#0e0e10'))
  assert.ok(builtWeb.document.includes('--text-primary:#d0d0d0'))
  assert.ok(
    builtWeb.document.includes('--font-sans:Inter, system-ui, -apple-system, &quot;Segoe UI&quot;'),
  )
  assert.ok(builtWeb.document.includes('kettu-artifact-ready'))
  assert.ok(builtWeb.document.includes('Interactive Dashboard'))
  // Untrusted closing </script> must be escaped inside safeInlineJson, never raw in the outer shell.
  assert.ok(!builtWeb.document.includes('</script><script>window.__xss=1</script>'))
  // Inlined local CSS and image data URL must be present in the assembled innerDoc payload.
  assert.ok(builtWeb.document.includes('var(--accent, #2563eb)'))
  assert.ok(builtWeb.document.includes('data:image/png;base64,UE5H'))
  assert.ok(builtWeb.document.includes('data-kettu-src'))

  // 2. Canvas legacy single-page isolation CSS.
  const canvasBuilt = await buildArtifactFrameWindow({
    artifactId: CANVAS_ID,
    title: 'Flow Board',
    kind: 'canvas',
    version: 2,
    latestVersion: 2,
    path: 'index.html',
    sourceText:
      '<!doctype html><html><body><div data-page>One</div><div data-page>Two</div></body></html>',
    legacyPage: { group: 0, index: 2 },
    files: new Set(['index.html']),
    readText: async () => null,
    readDataUrl: async () => null,
    strict: false,
    canEdit: true,
    canComment: true,
    theme: 'light',
    locale: 'en',
    threads: [],
  })
  assert.ok(canvasBuilt.document.includes(':nth-child(2 of [data-page])'))
  assert.ok(canvasBuilt.document.includes('--text-primary:#383838'))

  // 3. Typed artifact renderers (Document, Slides, Sheet) produce rich HTML with data-kettu-src anchors.
  const docBuilt = await buildArtifactFrameWindow({
    artifactId: DOC_ID,
    title: 'Architecture Spec',
    kind: 'document',
    version: 1,
    latestVersion: 1,
    path: 'document.md',
    sourceText:
      '# Title\n\n| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n\n![Diagram](images/arch.png)\n',
    files: new Set(['document.md', 'images/arch.png']),
    readText: async () => null,
    readDataUrl: async (p) => (p === 'images/arch.png' ? 'data:image/png;base64,QUJD' : null),
    strict: true,
    canEdit: false,
    canComment: true,
    theme: 'light',
    locale: 'zh',
    threads: [],
  })
  assert.ok(docBuilt.document.includes('\\u003ctable\\u003e'))
  assert.ok(docBuilt.document.includes('data:image/png;base64,QUJD'))
  assert.ok(docBuilt.document.includes('data-kettu-src'))

  const slidesBuilt = await buildArtifactFrameWindow({
    artifactId: SLIDES_ID,
    title: 'Q4 Review',
    kind: 'slides',
    version: 1,
    latestVersion: 1,
    path: 'slides.json',
    sourceText: JSON.stringify({
      title: 'Q4 Review',
      aspect: '16:9',
      slides: [
        {
          layout: 'bullets',
          title: 'Highlights',
          bullets: ['Shipped v2', 'Zero regressions'],
          notes: 'Keep brief',
        },
      ],
    }),
    files: new Set(['slides.json']),
    readText: async () => null,
    readDataUrl: async () => null,
    strict: true,
    canEdit: false,
    canComment: true,
    theme: 'dark',
    locale: 'en',
    threads: [],
  })
  assert.ok(slidesBuilt.document.includes('Shipped v2'))
  assert.ok(slidesBuilt.document.includes('Keep brief'))

  const sheetBuilt = await buildArtifactFrameWindow({
    artifactId: SHEET_ID,
    title: 'Budget',
    kind: 'sheet',
    version: 1,
    latestVersion: 1,
    path: 'workbook.json',
    sourceText: JSON.stringify({
      sheets: [{ name: 'Summary', cells: { A1: 'Revenue', B1: { f: '=SUM(B2:B5)', v: 420 } } }],
    }),
    files: new Set(['workbook.json']),
    readText: async () => null,
    readDataUrl: async () => null,
    strict: true,
    canEdit: false,
    canComment: true,
    theme: 'light',
    locale: 'zh',
    threads: [],
  })
  assert.ok(sheetBuilt.document.includes('Revenue'))
  assert.ok(sheetBuilt.document.includes('=SUM(B2:B5)'))

  for (const page of [docBuilt, slidesBuilt, sheetBuilt]) {
    checkThemeUpdates(page, frameMod.ARTIFACT_FRAME_THEME_TOKENS, true)
  }
  for (const page of [builtWeb, canvasBuilt]) {
    checkThemeUpdates(page, frameMod.ARTIFACT_FRAME_THEME_TOKENS, false)
  }

  // 4. ArtifactsService openFrame (web + canvas + real CommentThread protocol) & readFile integration.
  const THREAD_OPEN = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
  const THREAD_DONE = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
  const canvasDocJson = JSON.stringify({
    version: 1,
    canvases: [{ id: 'c1', name: 'Main Flow' }],
    pages: [
      {
        id: 'p1',
        canvas: 'c1',
        name: 'Landing',
        file: 'landing.html',
        x: 0,
        y: 0,
        width: 1280,
        height: 800,
      },
      {
        id: 'p2',
        canvas: 'c1',
        name: 'Pricing',
        file: 'pricing.html',
        x: 1360,
        y: 0,
        width: 1280,
        height: 800,
      },
    ],
    notes: [],
  })
  const landingHtml = '<!doctype html><html><body><h1>Landing Page</h1></body></html>'
  const pricingHtml = '<!doctype html><html><body><h1>Pricing Page</h1></body></html>'

  const service = new ArtifactsService({
    port: {
      request: async (method, params) => {
        if (method === 'artifacts.list') {
          if (params?.deleted) return []
          return [
            {
              id: WEB_ID,
              title: 'Interactive App',
              kind: 'web',
              project: '/repo/kettu',
              projectName: 'kettu',
              sessionId: 'sess-1',
              sessionTitle: 'Build',
              version: 2,
              size: 512,
              updatedAt: 2000,
              deletedAt: null,
              unseen: false,
              editing: false,
            },
            {
              id: CANVAS_ID,
              title: 'Design Canvas',
              kind: 'canvas',
              canvas: true,
              project: '/repo/kettu',
              projectName: 'kettu',
              sessionId: 'sess-1',
              sessionTitle: 'Build',
              version: 1,
              size: 1024,
              updatedAt: 2100,
              deletedAt: null,
              unseen: false,
              editing: false,
            },
          ]
        }
        if (method === 'artifacts.hidden') return []
        if (method === 'artifacts.read') {
          if (params?.id === CANVAS_ID) {
            return {
              id: CANVAS_ID,
              version: 1,
              html: '',
              strict: false,
              files: [
                { path: 'canvas.json', size: canvasDocJson.length, type: 'application/json' },
                { path: 'landing.html', size: landingHtml.length, type: 'text/html' },
                { path: 'pricing.html', size: pricingHtml.length, type: 'text/html' },
              ],
            }
          }
          return {
            id: WEB_ID,
            version: 2,
            html: webHtml,
            strict: false,
            files: [
              { path: 'index.html', size: webHtml.length, type: 'text/html' },
              { path: 'style.css', size: 35, type: 'text/css' },
              { path: 'app.js', size: 20, type: 'text/javascript' },
              { path: 'data.json', size: 15, type: 'application/json' },
            ],
          }
        }
        if (method === 'artifacts.canvasLive') {
          return { version: 1, seq: 3, doc: JSON.parse(canvasDocJson) }
        }
        if (method === 'artifacts.file') {
          if (params.path === 'canvas.json') {
            return { type: 'application/json', bytes: toBuffer(canvasDocJson) }
          }
          if (params.path === 'landing.html') {
            return { type: 'text/html', bytes: toBuffer(landingHtml) }
          }
          if (params.path === 'pricing.html') {
            return { type: 'text/html', bytes: toBuffer(pricingHtml) }
          }
          if (params.path === 'style.css') {
            return { type: 'text/css', bytes: toBuffer('h1{color:#2563eb}') }
          }
          if (params.path === 'app.js') {
            return { type: 'text/javascript', bytes: toBuffer('console.log("ok")') }
          }
          if (params.path === 'data.json') {
            return { type: 'application/json', bytes: toBuffer('{"value":42}') }
          }
          throw Object.assign(new Error('not found'), { code: 'not_found' })
        }
        if (method === 'artifacts.comments') {
          if (params?.id === WEB_ID) {
            return [
              {
                id: THREAD_OPEN,
                anchor: {
                  version: 2,
                  path: 'index.html',
                  page: null,
                  offset: 120,
                  tag: 'h1',
                  text: 'Interactive Dashboard',
                  missing: false,
                },
                resolvedAt: null,
                sentAt: null,
                sentTo: null,
                comments: [
                  {
                    n: 0,
                    author: { person: 'owner', session: null },
                    createdAt: 1000,
                    sentAt: null,
                    body: 'Tighten hero contrast',
                  },
                  {
                    n: 1,
                    author: { person: 'owner', session: 'sess-1' },
                    createdAt: 1100,
                    sentAt: null,
                    body: 'Updated heading color',
                  },
                ],
              },
              {
                id: THREAD_DONE,
                anchor: {
                  version: 2,
                  path: 'index.html',
                  page: null,
                  offset: null,
                  tag: null,
                  text: 'Whole page',
                  missing: false,
                },
                resolvedAt: 1500,
                sentAt: 1200,
                sentTo: 'sess-1',
                comments: [
                  {
                    n: 0,
                    author: { person: 'owner', session: null },
                    createdAt: 900,
                    sentAt: 1200,
                    body: 'Old resolved note',
                  },
                ],
              },
            ]
          }
          return []
        }
        throw new Error(`Unexpected RPC: ${method}`)
      },
    },
    emit: () => {},
  })

  await service.handle(0, 1, { action: 'list' })
  const opened = await service.handle(0, 2, {
    action: 'openFrame',
    id: WEB_ID,
    theme: 'dark',
    locale: 'zh',
  })
  assert.equal(opened.action, 'openFrame')
  assert.equal(opened.artifactId, WEB_ID)
  assert.equal(opened.version, 2)
  assert.match(opened.bridgeToken, /^[0-9a-f]{64}$/)
  assert.ok(opened.document.includes('h1{color:#2563eb}'))
  // Verify real CommentThread fields (`resolvedAt`, `author.session`, `anchor.offset`) projected properly.
  assert.ok(opened.document.includes(`"threadId":"${THREAD_OPEN}"`))
  assert.ok(opened.document.includes('"answered":true'))
  assert.ok(opened.document.includes('"resolved":false'))
  assert.ok(opened.document.includes(`"threadId":"${THREAD_DONE}"`))
  assert.ok(opened.document.includes('"resolved":true'))

  // Verify Canvas artifact openFrame resolves live canvas pages and serves the selected frame.
  const openedCanvas = await service.handle(0, 5, {
    action: 'openFrame',
    id: CANVAS_ID,
    theme: 'light',
    locale: 'en',
  })
  assert.equal(openedCanvas.action, 'openFrame')
  assert.equal(openedCanvas.kind, 'canvas')
  assert.equal(openedCanvas.path, 'landing.html')
  assert.ok(openedCanvas.document.includes('Landing Page'))
  assert.ok(openedCanvas.document.includes('pricing.html'))

  const openedCanvasSecond = await service.handle(0, 6, {
    action: 'openFrame',
    id: CANVAS_ID,
    path: 'pricing.html',
    theme: 'light',
    locale: 'en',
  })
  assert.equal(openedCanvasSecond.path, 'pricing.html')
  assert.ok(openedCanvasSecond.document.includes('Pricing Page'))

  const vfsFile = await service.handle(0, 3, {
    action: 'readFile',
    id: WEB_ID,
    version: 2,
    path: 'data.json',
  })
  assert.equal(vfsFile.action, 'readFile')
  assert.equal(vfsFile.type, 'application/json')
  assert.equal(globalThis.Buffer.from(vfsFile.base64, 'base64').toString('utf8'), '{"value":42}')

  // Path traversal on readFile must be rejected.
  await assert.rejects(
    () =>
      service.handle(0, 4, { action: 'readFile', id: WEB_ID, version: 2, path: '../secret.txt' }),
    { name: 'PreviewError', code: 'invalid_path' },
  )

  // 5. prepareCapture builds a chrome-free offline HTML document with canvas frame dimensions.
  const webCapture = await service.handle(0, 7, {
    action: 'prepareCapture',
    id: WEB_ID,
    theme: 'light',
    locale: 'en',
  })
  assert.equal(webCapture.action, 'prepareCapture')
  assert.equal(webCapture.id, WEB_ID)
  assert.equal(webCapture.version, 2)
  assert.ok(webCapture.document.includes('h1{color:#2563eb}'))
  assert.ok(webCapture.document.includes('Content-Security-Policy'))
  assert.ok(!webCapture.document.includes('kaf-bar'))

  const canvasCapture = await service.handle(0, 8, {
    action: 'prepareCapture',
    id: CANVAS_ID,
    path: 'pricing.html',
    theme: 'light',
    locale: 'zh',
  })
  assert.equal(canvasCapture.action, 'prepareCapture')
  assert.equal(canvasCapture.path, 'pricing.html')
  assert.equal(canvasCapture.width, 1280)
  assert.equal(canvasCapture.height, 800)
  assert.ok(canvasCapture.document.includes('Pricing Page'))

  await service.close()
  console.log('Live artifact frame checks passed.')
}

await run()
