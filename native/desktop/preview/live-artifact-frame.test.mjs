// Standalone behavioral tests for `live-artifact-frame.ts` and `ArtifactsService` `openFrame`/`readFile`.
// Run directly with `node native/desktop/preview/live-artifact-frame.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import process from 'node:process'
import { PassThrough, Writable } from 'node:stream'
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
  const posted = []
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
          addEventListener(type, fn) {
            assert.equal(type, 'message')
            hostMessage = fn
          },
          postMessage(raw) {
            posted.push(JSON.parse(raw))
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
  assert.ok(!frame.srcdoc.includes(built.bridgeToken))
  assert.ok(!frame.srcdoc.includes('chrome.webview'))
  const switchTo = (mode) => {
    const data = { t: 'theme', mode, tokens: palettes[mode] }
    hostMessage({ data: { token: built.bridgeToken, data } })
    assert.equal(root.dataset.theme, mode)
  }
  switchTo('dark')
  const ready = { source: frame.contentWindow, origin: 'null', data: { t: 'kettu-artifact-ready' } }
  frameMessage({ ...ready, source: {} })
  frameMessage({ ...ready, origin: 'https://other.invalid' })
  assert.deepEqual(posted, [])
  frameMessage(ready)
  assert.deepEqual(posted, [{ token: built.bridgeToken, data: { t: 'live' } }])
  switchTo('light')
  assert.deepEqual(
    updates.map((msg) => msg.mode),
    followsTheme ? ['dark', 'light'] : [],
  )
  for (const msg of updates) assert.deepEqual(msg.tokens, palettes[msg.mode])
}

function inlineFrame(built) {
  const makeElement = (tag) => ({
    tag,
    children: [],
    listeners: {},
    set textContent(value) {
      this.text = value
      this.children = []
    },
    append(...elements) {
      this.children.push(...elements)
    },
    appendChild(element) {
      this.children.push(element)
    },
    addEventListener(type, fn) {
      this.listeners[type] = fn
    },
    setCustomValidity() {},
    querySelector() {
      return null
    },
  })
  const frame = { contentWindow: { postMessage() {} } }
  const side = makeElement('aside')
  const status = makeElement('span')
  const page = makeElement('select')
  const nodes = { 'kaf-frame': frame, 'kaf-side': side, 'kaf-status': status, 'kaf-page-sel': page }
  const posted = []
  const sent = []
  const port = { postMessage: (message) => sent.push(message) }
  let hostMessage, frameMessage
  const webview = {
    addEventListener(type, fn) {
      assert.equal(type, 'message')
      hostMessage = fn
    },
    postMessage(raw) {
      const envelope = JSON.parse(raw)
      assert.equal(envelope.token, built.bridgeToken)
      posted.push(envelope.data)
    },
  }
  vm.runInNewContext(built.document.match(/<script>([\s\S]*?)<\/script>/)[1], {
    document: {
      getElementById: (id) => nodes[id],
      createElement: makeElement,
      querySelectorAll: () => [],
    },
    window: {
      addEventListener: (_, fn) => {
        frameMessage = fn
      },
      chrome: { webview },
    },
    MessageChannel: class {
      port1 = port
    },
  })
  const send = (data, token = built.bridgeToken) => hostMessage({ data: { token, data } })
  assert.ok(built.document.includes('class="kaf-root kaf-inline"'))
  // Run the inner pick handler against the actual source mark produced by inlineHtml.
  const events = {}
  const addEventListener = (type, fn) => {
    events[type] = fn
  }
  const parent = { postMessage() {} }
  const element = {
    tagName: 'H1',
    textContent: 'Heading\n    with spacing',
    childElementCount: 0,
    getAttribute: () => frame.srcdoc.match(/<h1 [^>]*data-kettu-src="([^"]+)"/)[1],
    getBoundingClientRect: () => ({}),
  }
  const window = { parent, addEventListener, scrollY: 0, innerHeight: 500 }
  const document = {
    addEventListener,
    elementFromPoint: () => element,
    documentElement: makeElement('html'),
    createElement: () => ({
      style: { setProperty() {} },
      attachShadow: () => makeElement('shadow'),
    }),
  }
  const paints = []
  vm.runInNewContext(frame.srcdoc.match(/<script>([\s\S]*?)<\/script>/)[1], {
    window,
    document,
    requestAnimationFrame: (fn) => paints.push(fn),
    getComputedStyle: () => ({}),
  })
  const inner = { postMessage: (data) => port.onmessage({ data }) }
  events.message({ data: { t: 'kettu-artifact-port' }, source: parent, ports: [inner] })
  const select = (mode) => {
    inner.onmessage({ data: { t: 'mode', mode } })
    events.click({ target: element, preventDefault() {}, stopPropagation() {} })
  }
  frameMessage({ source: frame.contentWindow, origin: 'null', data: { t: 'kettu-artifact-ready' } })
  assert.equal(posted.at(-1).t, 'live')
  return {
    send,
    select,
    sent,
    posted,
    inner,
    side,
    page,
    status,
    events,
    window,
    document,
    paints,
    webview,
  }
}

function checkPageTracking(built) {
  const { kind } = built
  const { send, sent, posted, inner, events, window, document, paints } = inlineFrame(built)
  const restore = { t: 'position', kind, index: 1, revision: 3 }
  const slides = kind === 'slides'
  let active = 0
  const pages = Array.from({ length: slides ? 4 : 2 }, (_, i) => ({
    dataset: { sheet: String(i), slide: String(i + 1) },
    classList: { contains: () => active === i },
    closest() {
      return this
    },
    click() {
      events.click({ target: this })
      active = i
    },
    scrollIntoView() {
      window.scrollY = i * 500
    },
    getBoundingClientRect: () => ({ bottom: (i + 1) * 500 - window.scrollY }),
  }))
  document.querySelectorAll = (selector) => {
    assert.equal(selector, slides ? '.ks-slide' : '.ksh-tab')
    return pages
  }
  document.documentElement.scrollHeight = 500 * pages.length
  send({ ...restore, kind: 'web' })
  send({ ...restore, index: 0.5 })
  assert.ok(!sent.some((msg) => msg.t === 'position'))
  send(restore)
  assert.deepEqual(sent.at(-1), restore)
  inner.onmessage({ data: sent.at(-1) })
  inner.postMessage({ ...restore, revision: 2 })
  inner.postMessage({ ...restore, kind: slides ? 'sheet' : 'slides' })
  assert.equal(posted.length, 1)
  if (slides) {
    assert.equal(window.scrollY, 500)
    const scroll = () => events.scroll({ target: document })
    scroll()
    paints.shift()()
    assert.equal(posted.length, 1)
    window.scrollY = 980
    scroll()
    scroll()
    assert.equal(paints.length, 1)
    paints.shift()()
    window.scrollY = 990
    scroll()
    paints.shift()()
  } else {
    assert.equal(active, 1)
    pages[0].click()
    pages[0].click()
  }
  assert.deepEqual(posted.slice(1), [{ ...restore, index: slides ? 2 : 0 }])
}

function checkInlineControls(built, threadId, offset) {
  const { send, select, sent, posted, inner, side, page, status, webview } = inlineFrame(built)
  const forged = { t: 'position', kind: 'web', index: 1, revision: 1 }
  send(forged)
  inner.postMessage(forged)
  assert.ok(![...sent, ...posted].some((msg) => msg.t === 'position'))
  send({ t: 'mode', mode: 'select' }, 'wrong')
  assert.ok(!sent.some((msg) => msg.t === 'mode'))
  send({ t: 'mode', mode: 'comment' })
  select('comment')
  assert.equal(side.hidden, true)
  assert.deepEqual(posted.at(-1), {
    t: 'select',
    selection: { tag: 'h1', text: 'Heading with spacing', src: offset },
  })
  send({ t: 'threads', threads: [{ threadId, src: offset, anchorPath: 'index.html' }] })
  send({ t: 'reveal', threadId })
  assert.ok(sent.some((msg) => msg.t === 'reveal' && msg.src === offset))
  assert.equal(sent.at(-1).pins[0].active, true)
  send({ t: 'mode', mode: 'select' })
  // A revealed thread may point elsewhere. Editing requires a fresh, matching selection.
  assert.ok(!side.children.some((row) => row.children.some((field) => field.tag === 'textarea')))
  select('select')
  const fields = side.children.flatMap((element) => element.children)
  const input = fields.find((element) => element.tag === 'textarea')
  const save = fields.find((element) => element.className === 'kaf-btn primary')
  assert.equal(input.value, 'Heading\n    with spacing')
  input.value = 'New heading'
  input.listeners.input()
  assert.deepEqual(posted.at(-1), { t: 'draft', dirty: true })
  assert.ok(sent.some((msg) => msg.t === 'preview-text' && msg.text === input.value))
  page.value = 'next.html'
  page.listeners.change()
  assert.equal(page.value, 'index.html')
  assert.ok(!posted.some((msg) => msg.t === 'navigate'))
  send({ t: 'threads', threads: [] })
  send({ t: 'mode', mode: null })
  assert.equal(side.hidden, false)
  const post = webview.postMessage
  webview.postMessage = () => {
    throw new Error('private failure')
  }
  save.listeners.click()
  assert.equal(side.inert, false)
  assert.equal(status.className, 'kaf-status err')
  assert.ok(!status.text.includes('private failure'))
  webview.postMessage = post
  save.listeners.click()
  assert.deepEqual(posted.at(-1), {
    t: 'editElement',
    path: 'index.html',
    offset,
    style: null,
    text: 'New heading',
  })
  send({ t: 'result', error: 'Conflict' })
  assert.equal(status.text, 'Conflict')
  assert.ok(side.children.some((element) => element.children.includes(input)))
  save.listeners.click()
  send({ t: 'result', error: null })
  assert.deepEqual(posted.at(-1), { t: 'draft', dirty: false })
  send({ t: 'mode', mode: null })
  assert.equal(side.hidden, true)
  page.value = 'next.html'
  page.listeners.change()
  assert.deepEqual(posted.at(-1), { t: 'navigate', path: 'next.html' })
}

// Only the hidden WebView2 integration test runs this driver. It exercises real DOM events,
// preview updates and retries while keeping all calls to the native bridge in the production code.
function inlineBrowserFixture() {
  const sourceText = `<!doctype html><body><h1>Waiting</h1><button>Old heading</button>
    <script>
    let hasHost = typeof window.chrome?.webview !== 'undefined'
    try { hasHost ||= typeof parent.chrome?.webview !== 'undefined' } catch {}
    if (hasHost) throw new Error('Host exposed to sandboxed content')
    const heading = document.querySelector('h1')
    const button = document.querySelector('button')
    button.addEventListener('click', () => { heading.textContent = button.textContent })
    button.click()
    function pickHeading() {
      const { left, top } = heading.getBoundingClientRect()
      const clientX = left + 4, clientY = top + 4
      if (document.elementFromPoint(clientX, clientY) !== heading) {
        requestAnimationFrame(pickHeading)
        return
      }
      heading.dispatchEvent(new MouseEvent('click', {
        clientX, clientY, bubbles: true, cancelable: true
      }))
    }
    addEventListener('message', event => {
      if (event.source !== parent || event.data?.t !== 'kettu-artifact-port') return
      // Click only after the inner page receives the mode and is hit-testable.
      event.ports[0].addEventListener('message', ({ data }) => {
        if (data.t === 'mode' && data.mode) requestAnimationFrame(pickHeading)
      })
    })
    new MutationObserver(() => {
      if (heading.textContent === 'New heading') parent.postMessage('preview-applied', '*')
    }).observe(heading, { childList: true })
    </script></body>`
  const driver = `<script>
    const frame = document.querySelector('iframe')
    const save = () => document.querySelector('#kaf-side .primary').click()
    let typed = false
    new MutationObserver(() => {
      const field = document.querySelector('#kaf-side textarea')
      if (typed || !field) return
      typed = true
      field.value = 'New heading'
      field.dispatchEvent(new Event('input', {bubbles: true}))
    }).observe(document.querySelector('#kaf-side'), { childList: true })
    addEventListener('message', event => {
      if (event.source !== frame.contentWindow || event.origin !== 'null') return
      if (event.data === 'preview-applied') save()
    })
    window.chrome.webview.addEventListener('message', event => {
      const command = event.data.data
      if (command.t === 'result' && command.error) save()
    })
    </script>`
  return { sourceText, driver }
}

async function verifyPipe(LivePipeWriter) {
  function blockedOutput() {
    const chunks = []
    let release
    const stream = new Writable({
      highWaterMark: 1,
      write(chunk, _, done) {
        chunks.push(chunk.toString())
        if (chunks.length === 1) release = done
        else done()
      },
    })
    return { stream, chunks, drain: () => release() }
  }

  const frame = (token) => ({
    v: 1,
    op: 'service',
    service: 'artifacts',
    id: 0,
    token,
    data: 'private',
  })
  const output = blockedOutput()
  const writer = new LivePipeWriter(output.stream, {
    redact: (value) => (value === 'private' ? 'hidden' : value),
    onOverflow: assert.fail,
    onError: assert.fail,
  })
  for (const token of [1, 2, 3]) assert.ok(writer.write(frame(token)))
  const finished = writer.finish()
  assert.equal(writer.write(frame(4)), false)
  assert.equal(output.chunks.length, 1)
  output.drain()
  await finished
  assert.equal(
    output.chunks.join(''),
    [1, 2, 3].map((token) => JSON.stringify({ ...frame(token), data: 'hidden' }) + '\n').join(''),
  )

  const bytes = encoder.encode(JSON.stringify(frame(1)) + '\n').byteLength
  for (const limit of [{ maxQueuedJsonFrames: 1 }, { maxQueuedJsonBytes: bytes }]) {
    const blocked = blockedOutput()
    let overflow = 0
    const capped = new LivePipeWriter(blocked.stream, {
      ...limit,
      onOverflow: () => overflow++,
      onError: assert.fail,
    })
    assert.ok(capped.write(frame(1)))
    assert.ok(capped.write(frame(2)))
    assert.equal(capped.write(frame(3)), false)
    assert.equal(capped.write(frame(4)), false)
    assert.equal(overflow, 1)
    blocked.drain()
    await capped.finish()
    assert.equal(blocked.chunks.length, 1)
  }
}

async function run(server) {
  const load = (name) => server.ssrLoadModule(path.join(import.meta.dirname, name))
  const frameMod = await load('live-artifact-frame.ts')
  const { ArtifactsService } = await load('live-artifacts.ts')
  const { LivePipeWriter } = await load('live-pipe.ts')
  const wire = (data, overrides = {}) => {
    const output = new PassThrough()
    const writer = new LivePipeWriter(output, {
      onOverflow: assert.fail,
      onError: assert.fail,
    })
    const frame = { v: 1, op: 'service', service: 'artifacts', id: 0, token: 1, data, ...overrides }
    assert.ok(writer.write(frame))
    return JSON.parse(output.read()).data
  }
  const fixture = process.argv[2] === '--inline-browser-fixture' ? inlineBrowserFixture() : null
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
  if (!fixture) {
    await verifyPipe(LivePipeWriter)
    await verifyBuilder(frameMod, webHtml)
  }
  await verifyService(ArtifactsService, wire, fixture?.sourceText ?? webHtml, fixture)
}

async function verifyBuilder(frameMod, webHtml) {
  // 1. Web HTML: exact source marks, local CSS/JS/module/image inlining, params extraction, XSS immunity.
  const { buildArtifactFrameWindow } = frameMod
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
  const markdown =
    '# 📋 Title\r\n\r\n| Col A | Col B |\r\n| --- | --- |\r\n| 1 | 2 |\r\n\r\n' +
    '- Alpha\r\n- Beta\r\n\r\n1. First\r\n\r\n![Diagram](images/arch.png)\r\n'
  const docBuilt = await buildArtifactFrameWindow({
    artifactId: DOC_ID,
    title: 'Architecture Spec',
    kind: 'document',
    version: 1,
    latestVersion: 1,
    path: 'document.md',
    sourceText: markdown,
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
  const docHtml = JSON.parse(docBuilt.document.match(/var CFG=(.*);/)[1]).innerDoc
  assert.ok(docHtml.includes(`<table data-kettu-src="${markdown.indexOf('| Col')}">`))
  assert.ok(docHtml.includes(`<ul data-kettu-src="${markdown.indexOf('- Alpha')}">`))
  assert.ok(docHtml.includes(`<ol data-kettu-src="${markdown.indexOf('1. First')}">`))
  assert.ok(docHtml.includes(`<p data-kettu-src="${markdown.indexOf('![')}">`))
  assert.ok(docHtml.includes('data:image/png;base64,QUJD'))

  const slidesInput = {
    artifactId: SLIDES_ID,
    inline: true,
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
          bullets: ['Shipped v2', { text: 'Zero regressions', bullets: ['Nested point'] }],
          notes: 'Keep brief',
        },
        {
          layout: 'two-column',
          left: { heading: 'Before', text: 'Old design' },
          right: { heading: 'After', bullets: ['New design'] },
        },
        { layout: 'table', columns: ['Feature', 'Count'], rows: [['Changes', '14']] },
        {
          layout: 'blank',
          elements: [
            { type: 'shape', shape: 'round-rect', x: 0, y: 0, w: 640, h: 120, fill: '#123456' },
            { type: 'text', x: 128, y: 64, w: 512, h: 48, text: 'PPTX <title>', bold: true },
            { type: 'image', x: 640, y: 0, w: 320, h: 320, image: 'images/graph.png' },
            { type: 'table', x: 120, y: 300, w: 480, h: 180, rows: [['Imported cell']] },
          ],
        },
      ],
    }),
    files: new Set(['slides.json', 'images/graph.png']),
    readText: async () => null,
    readDataUrl: async (p) => (p === 'images/graph.png' ? 'data:image/png;base64,QUJD' : null),
    strict: true,
    canEdit: false,
    canComment: true,
    theme: 'dark',
    locale: 'en',
    threads: [],
  }
  const embedded = { id: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3', page: 'map' }
  const deckWithDiagram = JSON.parse(slidesInput.sourceText)
  deckWithDiagram.slides = [
    { layout: 'diagram', diagram: embedded.id, page: embedded.page, caption: 'Figure 1' },
    {
      layout: 'blank',
      elements: [
        {
          type: 'diagram',
          x: 20,
          y: 20,
          w: 400,
          h: 220,
          diagram: embedded.id,
          page: embedded.page,
        },
      ],
    },
  ]
  let diagramReads = 0
  const diagramBuilt = await buildArtifactFrameWindow({
    ...slidesInput,
    sourceText: JSON.stringify(deckWithDiagram),
    readDiagram: async (ref) => {
      assert.deepEqual(ref, embedded)
      diagramReads++
      return 'data:image/svg+xml;base64,PHN2Zy8+'
    },
  })
  assert.equal(diagramReads, 1)
  assert.ok(diagramBuilt.document.includes('Figure 1'))
  assert.ok(diagramBuilt.document.includes('data:image/svg+xml;base64,PHN2Zy8+'))

  const slidesBuilt = await buildArtifactFrameWindow(slidesInput)
  assert.ok(slidesBuilt.document.includes('Shipped v2'))
  assert.ok(slidesBuilt.document.includes('Keep brief'))
  const deckHtml = JSON.parse(slidesBuilt.document.match(/var CFG=(.*);/)[1]).innerDoc
  assert.ok(deckHtml.includes('<li>Nested point</li>'))
  assert.ok(deckHtml.includes('Old design'))
  assert.ok(deckHtml.includes('New design'))
  assert.ok(deckHtml.includes('<th>Feature</th>'))
  assert.ok(deckHtml.includes('<td>Changes</td>'))
  assert.ok(deckHtml.includes('data-kettu-src="4"'))
  assert.ok(deckHtml.includes('background:#123456'))
  assert.ok(deckHtml.includes('left:10cqw;top:5cqw;width:40cqw'))
  assert.ok(deckHtml.includes('PPTX &lt;title&gt;'))
  assert.ok(deckHtml.includes('src="data:image/png;base64,QUJD"'))
  assert.ok(deckHtml.includes('<td>Imported cell</td>'))
  const slideCapture = await frameMod.buildArtifactCaptureDocument(slidesInput)
  assert.ok(slideCapture.includes('PPTX &lt;title&gt;'))
  assert.ok(!slideCapture.includes('kaf-bar'))
  const invalid = JSON.parse(slidesInput.sourceText)
  invalid.slides[3].elements[0].fill = 'red; background:url(https://example.invalid)'
  await assert.rejects(
    buildArtifactFrameWindow({ ...slidesInput, sourceText: JSON.stringify(invalid) }),
    { name: 'PreviewError', code: 'invalid_entry' },
  )

  const sheetBuilt = await buildArtifactFrameWindow({
    artifactId: SHEET_ID,
    inline: true,
    title: 'Budget',
    kind: 'sheet',
    version: 1,
    latestVersion: 1,
    path: 'workbook.json',
    sourceText: JSON.stringify({
      sheets: [
        { name: 'Summary', cells: { A1: 'Revenue', B1: { f: '=SUM(B2:B5)', v: 420 } } },
        { name: 'Details', cells: { A1: 'Other' } },
      ],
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
  checkPageTracking(slidesBuilt)
  checkPageTracking(sheetBuilt)

  for (const page of [docBuilt, slidesBuilt, sheetBuilt]) {
    checkThemeUpdates(page, frameMod.ARTIFACT_FRAME_THEME_TOKENS, true)
  }
  for (const page of [builtWeb, canvasBuilt]) {
    checkThemeUpdates(page, frameMod.ARTIFACT_FRAME_THEME_TOKENS, false)
  }
}

async function verifyService(ArtifactsService, wire, webHtml, fixture) {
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

  let commentReads = 0
  let singlePage
  const service = new ArtifactsService({
    port: {
      request: async (method, params) => {
        if (method === 'artifacts.list') {
          if (params?.deleted) return []
          return [
            {
              id: WEB_ID,
              title: 'Interactive App token=title-canary',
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
          if (singlePage) return singlePage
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
            return { type: 'text/javascript', bytes: toBuffer('const token = document.title') }
          }
          if (params.path === 'data.json') {
            return { type: 'application/json', bytes: toBuffer('{"value":42}') }
          }
          throw Object.assign(new Error('not found'), { code: 'not_found' })
        }
        if (method === 'artifacts.comments') {
          commentReads += 1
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
                    body: 'Tighten hero contrast token=comment-canary',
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
  if (fixture) {
    const built = wire(
      await service.handle(0, 2, {
        action: 'openFrame',
        id: WEB_ID,
        version: 2,
        theme: 'light',
        locale: 'zh',
        inline: true,
        preferStatic: true,
      }),
    )
    await service.close()
    process.stdout.write(
      JSON.stringify({
        document: built.document.replace('</body>', fixture.driver + '</body>'),
        bridgeToken: built.bridgeToken,
        offset: webHtml.indexOf('<h1>'),
      }),
    )
    return
  }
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

  const reads = commentReads
  const inline = await service.handle(0, 9, {
    action: 'openFrame',
    id: WEB_ID,
    inline: true,
    preferStatic: true,
    theme: 'light',
    locale: 'en',
  })
  assert.equal(commentReads, reads)
  assert.ok(!inline.document.includes(THREAD_OPEN))
  const received = wire(inline)
  assert.ok(received.document === inline.document, 'The desktop pipe changed the preview script')
  assert.ok(received.document.includes(received.bridgeToken))
  assert.ok(!received.title.includes('title-canary'))
  assert.ok(!received.document.includes('title-canary'))
  assert.ok(!opened.document.includes('comment-canary'))
  checkInlineControls(received, THREAD_OPEN, webHtml.indexOf('<h1'))
  assert.ok(wire(opened).document === opened.document)
  const remote = (service) =>
    wire(
      { event: 'frame', frame: { v: 1, op: 'service', service, id: 1, token: 1, data: inline } },
      { service: 'remote', token: 0 },
    ).frame.data
  assert.ok(remote('artifacts').document === inline.document)
  for (const other of [
    remote('files'),
    wire({ ...inline }),
    wire(inline, { service: 'files' }),
    wire(inline, { token: 0 }),
    wire({ nested: inline }).nested,
  ]) {
    assert.ok(other.document.includes('<redacted>'))
    assert.ok(!other.document.includes(inline.bridgeToken))
  }
  inline.document = 'token=changed-canary'
  assert.equal(wire(inline).document, 'token=<redacted>')
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'openFrame',
        id: WEB_ID,
        inline: 'yes',
        theme: 'light',
        locale: 'en',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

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
  assert.ok(wire(webCapture).document.includes('const token = document.title'))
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

  // An embedded, self-contained report needs neither the browser shell nor a bridge token.
  const report = [
    '<!doctype html><meta charset="utf-8"><style>h1 { color: #2563eb }</style>',
    '<h1>数据</h1><table><tr><td>token=report-canary</td></tr></table>',
    '<svg viewBox="0 0 1 1"><rect width="1" height="1"/></svg>',
    '<img alt="dot" src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=">',
  ].join('\n')
  const openPage = (html, overrides = {}, content = {}) => {
    singlePage = {
      version: 2,
      html,
      files: [{ path: 'index.html', size: encoder.encode(html).length, type: 'text/html' }],
      ...content,
    }
    return service.handle(0, 11, {
      action: 'openFrame',
      id: WEB_ID,
      theme: 'dark',
      locale: 'zh',
      inline: true,
      preferStatic: true,
      ...overrides,
    })
  }
  const page = await openPage(report)
  assert.deepEqual(wire(page), {
    action: 'openFrame',
    artifactId: WEB_ID,
    version: 2,
    path: 'index.html',
    staticHtml: report,
  })
  for (const other of [
    wire({ ...page }),
    wire(page, { service: 'files' }),
    wire(page, { token: 0 }),
    wire({ nested: page }).nested,
  ]) {
    assert.ok(!other.staticHtml.includes('report-canary'))
  }
  page.document = page.staticHtml
  assert.ok(!wire(page).document.includes('report-canary'))
  page.staticHtml = 'token=changed-canary'
  assert.equal(wire(page).staticHtml, 'token=<redacted>')
  await assert.rejects(() => openPage(report, { preferStatic: 'yes' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  const interactive = [
    '<style>button:hover {color:tomato}</style>',
    '<label for="name">备注</label><input id="name" type="text">',
    '<button id="inc">+</button><span id="count">0</span>',
    '<script type="text/javascript">',
    'const count = document.querySelector("#count");',
    'document.getElementById("inc").addEventListener("click", () => {',
    '  if (Number(count.textContent) < 5) count.textContent++;',
    '  count.classList.toggle("changed");',
    '});',
    'document.querySelector("#name").addEventListener("input", e => {',
    '  const label = document.createElement("span");',
    '  label.textContent = e.target.value;',
    '  document.body.appendChild(label);',
    '});',
    '</script>',
    '<ScRiPt type="application/javascript">',
    '/* fetch and window.chrome are just text here */',
    'Promise.resolve("token=script-canary").then(text => {',
    '  window.setTimeout(() => count.textContent = text, 100);',
    '});',
    '</ScRiPt>',
  ].join('\n')
  const candidate = await openPage(interactive)
  assert.deepEqual(wire(candidate), {
    action: 'openFrame',
    artifactId: WEB_ID,
    version: 2,
    path: 'index.html',
    staticHtml: interactive,
    hasScript: true,
  })
  assert.ok(!wire({ ...candidate }).staticHtml.includes('script-canary'))
  assert.ok(!wire(candidate, { service: 'files' }).staticHtml.includes('script-canary'))
  await assert.rejects(() => openPage(report, { hasScript: true }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  for (const extra of [
    '<script src="chart.js"></script>',
    '<script type="module">document.body.hidden = true</script>',
    '<script>fetch("data.json")</script>',
    '<script>window.chrome.webview.postMessage({})</script>',
    '<script>document.addEventListener("DOMContentLoaded", init)</script>',
    '<script>count.addEventListener("click", handle, {capture: true})</script>',
    '<script>document.createElement("canvas")</script>',
    '<script>count.innerHTML = "done"</script>',
    '<script>count.onclick = run</script>',
    '<script>localStorage.getItem("shown")</script>',
    '<script>document.body.hidden = true',
    '<input type="file">',
    '<select multiple></select>',
    '<button onclick="run()">Run</button>',
    '<iframe srcdoc="hello"></iframe>',
    '<svg><script>run()</script></svg>',
    '<style>.dot { animation: pulse 1s }</style>',
  ]) {
    const fallback = await openPage(interactive + extra)
    assert.match(fallback.bridgeToken, /^[0-9a-f]{64}$/, extra)
    assert.ok(!('staticHtml' in fallback))
  }
  const browserOnly = [
    '<ScRiPt>document.title="Ready"</ScRiPt>',
    '<script type="application/json" data-kettu-params>{}</script>',
    '<div onClick="run()">Run</div>',
    '<div contenteditable>Draft</div>',
    '<a href="#target">Jump</a>',
    '<form><button>Send</button></form>',
    '<meta http-equiv="refresh" content="2">',
    '<canvas></canvas>',
    '<iframe srcdoc="hello"></iframe>',
    '<svg><use href="#icon"/></svg>',
    '<img src="asset.png">',
    '<img srcset="a.png 1x">',
    '<link rel="stylesheet" href="theme.css">',
    '<style>@import "theme.css";</style>',
    '<div style="background: url(asset.png)"></div>',
    '<div style="background: u&#114;l(asset.png)"></div>',
    '<style>div { background: u\\72l(asset.png) }</style>',
    '<style>.menu:hover {display:block}</style>',
    '<p>' + '宽'.repeat(180_000) + '</p>',
  ]
  for (const extra of browserOnly) {
    const framed = await openPage(report + extra)
    assert.match(framed.bridgeToken, /^[0-9a-f]{64}$/)
    assert.ok(framed.document.includes('sandbox="allow-scripts"'))
  }
  for (const fallback of [
    await openPage(interactive, { preferStatic: false }),
    await openPage(interactive, { inline: false }),
    await openPage(interactive, {}, { strict: true }),
    await openPage(interactive, {}, { files: [{ path: 'index.html' }, { path: 'app.js' }] }),
    await openPage(report, { inline: false }),
    await openPage(report, { preferStatic: false }),
    await openPage(report, { preferStatic: undefined }),
    await openPage(report, { legacyPage: { group: 0, index: 1 } }),
    await openPage(report, {}, { strict: true }),
    await openPage(report, {}, { files: [{ path: 'index.html' }, { path: 'asset.png' }] }),
    await openPage(report, { id: CANVAS_ID }),
  ]) {
    assert.match(fallback.bridgeToken, /^[0-9a-f]{64}$/)
  }

  await service.close()
  console.log('Live artifact frame checks passed.')
}

const { createServer } = await import('vite')
const server = await createServer({
  root: import.meta.dirname,
  configFile: false,
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
  server: { middlewareMode: true, watch: null, hmr: false },
  optimizeDeps: { noDiscovery: true },
  appType: 'custom',
})
try {
  await run(server)
} finally {
  await server.close()
}
