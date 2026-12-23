// Focused regression tests for live-review-media.ts (DecisionEntry image/pngBlob & HTML blob preview).
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import path from 'node:path'

const PNG_1X1 = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
  'base64',
)
const IMG_HASH = '1'.repeat(64)
const HTML_HASH = '2'.repeat(64)
const PNG_FALLBACK_HASH = '3'.repeat(64)
const HIST_IMG_HASH = '4'.repeat(64)
const ANCHOR = 'a'.repeat(64)
const DIGEST = 'b'.repeat(64)

async function verify(mod) {
  const { parseDecisionMediaRequest, loadDecisionMedia, openDecisionHtml } = mod

  const entry = {
    kind: 'decision',
    id: 'dec-media-1',
    format: 1,
    version: 2,
    title: 'Visual options',
    context: 'Compare designs',
    compare: 'side-by-side',
    blocking: true,
    status: 'waiting',
    answer: null,
    options: [
      {
        id: 'opt-img',
        label: 'Option A',
        summary: 'Clean layout',
        then: 'Apply A',
        preview: { kind: 'image', blob: IMG_HASH, mimeType: 'image/png', width: 640, height: 480 },
      },
      {
        id: 'opt-html',
        label: 'Option B',
        summary: 'Interactive prototype',
        then: 'Apply B',
        preview: {
          kind: 'html',
          htmlBlob: HTML_HASH,
          pngBlob: PNG_FALLBACK_HASH,
          width: 800,
          height: 600,
        },
      },
    ],
    history: [
      {
        version: 1,
        title: 'Visual options v1',
        context: 'Initial',
        compare: 'side-by-side',
        status: 'answered',
        answer: { kind: 'revise', note: 'Bigger header', answeredAt: 1_900_000_000_000 },
        options: [
          {
            id: 'opt-v1',
            label: 'Old A',
            summary: 'Old',
            then: 'Old',
            preview: { kind: 'image', blob: HIST_IMG_HASH, mimeType: 'image/png' },
          },
          {
            id: 'opt-v1-b',
            label: 'Old B',
            summary: 'Old B',
            then: 'Old B',
            preview: { kind: 'image' },
          },
        ],
        fallbackMarkdown: '',
        at: 1_900_000_000_000,
      },
    ],
    fallbackMarkdown: '',
    after: null,
    at: 1_900_000_000_000,
  }

  const readCalls = []
  const blobs = new Map([
    [IMG_HASH, { mimeType: 'image/png', bytes: PNG_1X1 }],
    [PNG_FALLBACK_HASH, { mimeType: 'image/png', bytes: PNG_1X1 }],
    [HIST_IMG_HASH, { mimeType: 'image/png', bytes: PNG_1X1 }],
    [HTML_HASH, { mimeType: 'text/html', bytes: Buffer.from('<main><h1>Preview B</h1></main>') }],
  ])
  const readBlob = async (sessionId, hash) => {
    readCalls.push([sessionId, hash])
    const found = blobs.get(hash)
    if (!found) throw new Error('missing blob')
    return found
  }

  // 1. Parse and load current image option.
  const mediaReq = parseDecisionMediaRequest({
    action: 'loadDecisionMedia',
    anchor: ANCHOR,
    digest: DIGEST,
    optionId: 'opt-img',
  })
  const mediaRes = await loadDecisionMedia({
    sessionId: 'sess-1',
    entry,
    req: mediaReq,
    readBlob,
  })
  assert.equal(mediaRes.ok, true)
  assert.equal(mediaRes.media, true)
  assert.equal(mediaRes.mimeType, 'image/png')
  assert.equal(mediaRes.dataBase64, PNG_1X1.toString('base64'))
  assert.deepEqual(readCalls.at(-1), ['sess-1', IMG_HASH])

  // 2. HTML option loads pngBlob fallback raster image.
  const htmlPngRes = await loadDecisionMedia({
    sessionId: 'sess-1',
    entry,
    req: parseDecisionMediaRequest({
      action: 'loadDecisionMedia',
      anchor: ANCHOR,
      digest: DIGEST,
      optionId: 'opt-html',
    }),
    readBlob,
  })
  assert.equal(htmlPngRes.mimeType, 'image/png')
  assert.deepEqual(readCalls.at(-1), ['sess-1', PNG_FALLBACK_HASH])

  // 3. Historical version image loads from entry.history.
  const histRes = await loadDecisionMedia({
    sessionId: 'sess-1',
    entry,
    req: parseDecisionMediaRequest({
      action: 'loadDecisionMedia',
      anchor: ANCHOR,
      digest: DIGEST,
      optionId: 'opt-v1',
      version: 1,
    }),
    readBlob,
  })
  assert.equal(histRes.version, 1)
  assert.deepEqual(readCalls.at(-1), ['sess-1', HIST_IMG_HASH])

  // 4. Rejects SVG MIME type even if host returns it.
  await assert.rejects(
    () =>
      loadDecisionMedia({
        sessionId: 'sess-1',
        entry,
        req: mediaReq,
        readBlob: async () => ({ mimeType: 'image/svg+xml', bytes: Buffer.from('<svg/>') }),
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // 5. Rejects unknown extra fields like forged hash.
  assert.throws(
    () =>
      parseDecisionMediaRequest({
        action: 'loadDecisionMedia',
        anchor: ANCHOR,
        digest: DIGEST,
        optionId: 'opt-img',
        hash: IMG_HASH,
      }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )

  // 6. openDecisionHtml builds sandboxed offline window when allowed, rejects when disallowed.
  const openReq = parseDecisionMediaRequest({
    action: 'openDecisionHtml',
    anchor: ANCHOR,
    digest: DIGEST,
    optionId: 'opt-html',
    theme: 'dark',
    locale: 'zh',
  })
  await assert.rejects(
    () =>
      openDecisionHtml({
        sessionId: 'sess-1',
        entry,
        req: openReq,
        allowLocalHtmlWindow: false,
        readBlob,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const opened = await openDecisionHtml({
    sessionId: 'sess-1',
    entry,
    req: openReq,
    allowLocalHtmlWindow: true,
    readBlob,
  })
  assert.equal(opened.ok, true)
  assert.equal(opened.decisionHtml, true)
  assert.match(opened.bridgeToken, /^[a-f0-9]{64}$/)
  assert.ok(opened.document.includes('sandbox="allow-scripts"'))
  assert.ok(opened.document.includes('Content-Security-Policy'))
  assert.ok(!opened.document.includes('id="save-btn"'), 'decision HTML preview must be read-only')
  assert.deepEqual(readCalls.at(-1), ['sess-1', HTML_HASH])
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: mod } = await runnerImport(
    path.join(import.meta.dirname, 'live-review-media.ts'),
    opts,
  )
  await verify(mod)
  console.log('Live review media checks passed.')
}
