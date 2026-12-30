// Run alone with `node native/desktop/preview/live-genui-render.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

// Valid 1x1 transparent PNG.
const TINY_PNG_B64 =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
const CANVAS_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'

function toBuffer(text) {
  const bytes = new TextEncoder().encode(text)
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
}

async function run() {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-genui-render.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  const {
    LiveDecisionRenderBridge,
    parsePngDimensions,
    prepareDecisionRenderTarget,
    validateRenderedPng,
  } = module

  // 1. PNG header/IHDR validation.
  const validPng = validateRenderedPng({ pngBase64: TINY_PNG_B64, width: 999, height: 999 })
  assert.deepEqual(validPng, { pngBase64: TINY_PNG_B64, width: 1, height: 1 })
  assert.equal(validateRenderedPng({ pngBase64: 'SGVsbG8=' }), null)
  assert.equal(validateRenderedPng({ pngBase64: null }), null)
  assert.equal(validateRenderedPng({ pngBase64: 'not*base64' }), null)
  assert.equal(parsePngDimensions(new Uint8Array([0x89, 0x50, 0x4e, 0x47])), null)

  // 2. HTML target injects strict GENUI_SANDBOX_CSP and clamps viewport dimensions.
  const preparedHtml = await prepareDecisionRenderTarget({
    kind: 'html',
    html: '<div class="card">Hello</div>',
    width: 40,
    height: 9999,
  })
  assert.ok(preparedHtml)
  assert.equal(preparedHtml.width, 120)
  assert.equal(preparedHtml.height, 1600)
  assert.ok(preparedHtml.document.includes('Content-Security-Policy'))
  assert.ok(preparedHtml.document.includes("connect-src 'none'"))
  assert.ok(!preparedHtml.document.includes('chrome.webview'))
  assert.ok(preparedHtml.document.includes('Hello'))

  // Empty or oversized HTML fails closed to null.
  assert.equal(
    await prepareDecisionRenderTarget({ kind: 'html', html: '   ', width: 720, height: 480 }),
    null,
  )
  assert.equal(
    await prepareDecisionRenderTarget({
      kind: 'html',
      html: 'x'.repeat(2 * 1024 * 1024),
      width: 720,
      height: 480,
    }),
    null,
  )

  // 3. Artifact canvas frame target resolves frame HTML + inlines local CSS and clamps height.
  const canvasDoc = JSON.stringify({
    version: 1,
    canvases: [{ id: 'c1', name: 'Main' }],
    pages: [
      {
        id: 'frame-hero',
        canvas: 'c1',
        name: 'Hero',
        file: 'hero.html',
        x: 0,
        y: 0,
        width: 900,
        height: 3000,
      },
    ],
    notes: [],
  })
  const heroHtml =
    '<!doctype html><html><head><link rel="stylesheet" href="hero.css"></head><body><h1>Hero Frame</h1></body></html>'
  const heroCss = 'h1{color:#0060e2}'

  const mockPort = {
    request: async (method, params) => {
      if (method === 'artifacts.read' && params.id === CANVAS_ID) {
        return {
          id: CANVAS_ID,
          title: 'Launch Canvas',
          version: 2,
          html: '',
          files: [
            { path: 'canvas.json', size: canvasDoc.length, type: 'application/json' },
            { path: 'hero.html', size: heroHtml.length, type: 'text/html' },
            { path: 'hero.css', size: heroCss.length, type: 'text/css' },
          ],
        }
      }
      if (method === 'artifacts.file') {
        if (params.path === 'canvas.json') {
          return { type: 'application/json', bytes: toBuffer(canvasDoc) }
        }
        if (params.path === 'hero.html') {
          return { type: 'text/html', bytes: toBuffer(heroHtml) }
        }
        if (params.path === 'hero.css') {
          return { type: 'text/css', bytes: toBuffer(heroCss) }
        }
      }
      throw new Error(`Unexpected RPC ${method}`)
    },
  }

  const preparedArt = await prepareDecisionRenderTarget(
    { kind: 'artifact', artifactId: CANVAS_ID, version: 2, frame: 'frame-hero' },
    mockPort,
  )
  assert.ok(preparedArt)
  assert.equal(preparedArt.width, 900)
  // 900 * 2.5 = 2250 (< 2400)
  assert.equal(preparedArt.height, 2250)
  assert.ok(preparedArt.document.includes('Hero Frame'))
  assert.ok(preparedArt.document.includes('h1{color:#0060e2}'))
  assert.ok(preparedArt.document.includes('Content-Security-Policy'))
  assert.ok(!preparedArt.document.includes('chrome.webview'))
  assert.ok(!preparedArt.document.includes('kaf-bar'))

  // Missing frame returns null cleanly.
  assert.equal(
    await prepareDecisionRenderTarget(
      { kind: 'artifact', artifactId: CANVAS_ID, version: 2, frame: 'missing-frame' },
      mockPort,
    ),
    null,
  )

  // 4. Bridge serializes concurrent renders in FIFO order and validates returned PNG.
  const order = []
  const directBridge = new LiveDecisionRenderBridge({
    port: mockPort,
    renderDocument: async (req) => {
      order.push(`start:${req.callId}`)
      await new Promise((r) => setTimeout(r, 15))
      order.push(`end:${req.callId}`)
      return req.callId === 2
        ? { pngBase64: 'SGVsbG8=', width: 10, height: 10 }
        : { pngBase64: TINY_PNG_B64, width: req.width, height: req.height }
    },
  })
  const [r1, r2, r3] = await Promise.all([
    directBridge.renderTarget(1, { kind: 'html', html: '<p>One</p>', width: 600, height: 400 }),
    directBridge.renderTarget(2, { kind: 'html', html: '<p>BadPng</p>', width: 600, height: 400 }),
    directBridge.renderTarget(3, {
      kind: 'artifact',
      artifactId: CANVAS_ID,
      version: 2,
      frame: 'frame-hero',
    }),
  ])
  assert.deepEqual(order, ['start:1', 'end:1', 'start:2', 'end:2', 'start:3', 'end:3'])
  assert.deepEqual(r1, { pngBase64: TINY_PNG_B64, width: 1, height: 1 })
  assert.equal(r2, null)
  assert.deepEqual(r3, { pngBase64: TINY_PNG_B64, width: 1, height: 1 })
  directBridge.close()

  // 5. Async GPUI emitRequest + handleDecisionRenderAnswer handshake, timeout, and close().
  const emitted = []
  const pushBridge = new LiveDecisionRenderBridge({
    timeoutMs: 300,
    emitRequest: (req) => {
      emitted.push(req)
      if (req.callId === 10) {
        setTimeout(() => {
          const res = pushBridge.handleDecisionRenderAnswer({
            action: 'decisionRenderAnswer',
            callId: 10,
            pngBase64: TINY_PNG_B64,
            width: 1,
            height: 1,
          })
          assert.equal(res.matched, true)
        }, 10)
      }
    },
  })
  const asyncOk = await pushBridge.renderTarget(10, {
    kind: 'html',
    html: '<p>Async</p>',
    width: 720,
    height: 480,
  })
  assert.deepEqual(asyncOk, { pngBase64: TINY_PNG_B64, width: 1, height: 1 })
  assert.equal(emitted.length, 1)

  // Unanswered render times out safely to null.
  const timedOut = await pushBridge.renderTarget(11, {
    kind: 'html',
    html: '<p>Slow</p>',
    width: 720,
    height: 480,
  })
  assert.equal(timedOut, null)

  // Closing cancels in-flight render immediately to null.
  const pendingClose = pushBridge.renderTarget(12, {
    kind: 'html',
    html: '<p>Closing</p>',
    width: 720,
    height: 480,
  })
  await new Promise((r) => setTimeout(r, 10))
  pushBridge.close()
  assert.equal(await pendingClose, null)

  // Bridge with no renderer configured fails closed to null, then works once bindEmitter() attaches.
  const lateBridge = new LiveDecisionRenderBridge({ timeoutMs: 300 })
  assert.equal(
    await lateBridge.renderTarget(20, {
      kind: 'html',
      html: '<p>Noop</p>',
      width: 720,
      height: 480,
    }),
    null,
  )
  lateBridge.bindEmitter((req) => {
    if (req.callId === 21) {
      queueMicrotask(() => {
        lateBridge.handleDecisionRenderAnswer({
          action: 'decisionRenderAnswer',
          callId: 21,
          pngBase64: TINY_PNG_B64,
          width: 1,
          height: 1,
        })
      })
    }
  })
  assert.deepEqual(
    await lateBridge.renderTarget(21, {
      kind: 'html',
      html: '<p>Bound</p>',
      width: 720,
      height: 480,
    }),
    { pngBase64: TINY_PNG_B64, width: 1, height: 1 },
  )
  const pendingUnbind = lateBridge.renderTarget(22, {
    kind: 'html',
    html: '<p>Unbinding</p>',
    width: 720,
    height: 480,
  })
  const queuedDuringUnbind = lateBridge.renderTarget(23, {
    kind: 'html',
    html: '<p>Queued</p>',
    width: 720,
    height: 480,
  })
  await new Promise((r) => setTimeout(r, 10))
  lateBridge.unbindEmitter()
  assert.equal(await pendingUnbind, null)
  assert.equal(await queuedDuringUnbind, null)
  // Late or invalid answers after unbind never throw and report matched: false.
  assert.deepEqual(
    lateBridge.handleDecisionRenderAnswer({
      action: 'decisionRenderAnswer',
      callId: 22,
      pngBase64: TINY_PNG_B64,
    }),
    { ok: true, matched: false },
  )
  assert.deepEqual(
    lateBridge.handleDecisionRenderAnswer({
      action: 'decisionRenderAnswer',
      callId: 'bad',
      pngBase64: TINY_PNG_B64,
    }),
    { ok: true, matched: false },
  )
  lateBridge.close()
  // Binding after close is ignored and future renders return null immediately.
  lateBridge.bindEmitter(() => {
    throw new Error('must not emit after close')
  })
  assert.equal(
    await lateBridge.renderTarget(24, {
      kind: 'html',
      html: '<p>AfterClose</p>',
      width: 720,
      height: 480,
    }),
    null,
  )

  // 6. Abnormal close cancels an in-flight direct renderDocument AND a stalled artifact port read immediately.
  const hangingDirect = new LiveDecisionRenderBridge({
    timeoutMs: 10_000,
    renderDocument: () => new Promise(() => {}),
  })
  const directPending = hangingDirect.renderTarget(30, {
    kind: 'html',
    html: '<p>HangingDirect</p>',
    width: 720,
    height: 480,
  })
  const directQueued = hangingDirect.renderTarget(31, {
    kind: 'html',
    html: '<p>QueuedDirect</p>',
    width: 720,
    height: 480,
  })
  await new Promise((r) => setTimeout(r, 10))
  const closeStart = Date.now()
  hangingDirect.close()
  assert.equal(await directPending, null)
  assert.equal(await directQueued, null)
  assert.ok(
    Date.now() - closeStart < 1_000,
    'close() must settle in-flight direct render immediately',
  )

  const stalledPortBridge = new LiveDecisionRenderBridge({
    port: { request: () => new Promise(() => {}) },
    timeoutMs: 10_000,
  })
  stalledPortBridge.bindEmitter(() => {
    throw new Error('must not emit after unbind during stalled prepare')
  })
  const stalledPrep = stalledPortBridge.renderTarget(40, {
    kind: 'artifact',
    artifactId: CANVAS_ID,
    version: 2,
    frame: 'frame-hero',
  })
  await new Promise((r) => setTimeout(r, 10))
  const unbindStart = Date.now()
  stalledPortBridge.unbindEmitter()
  assert.equal(await stalledPrep, null)
  assert.ok(Date.now() - unbindStart < 1_000, 'unbindEmitter() must abort stalled artifact prepare')
  stalledPortBridge.close()

  console.log('Live GenUI decision-render checks passed.')
}

await run()
