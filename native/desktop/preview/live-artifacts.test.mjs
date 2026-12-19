// Run alone with `node native/desktop/preview/live-artifacts.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-canary-token-7741'
const XSS_CANARY = '<script>window.__owned_by_untrusted_html=1</script>'
const DOC_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const SLIDES_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
const SHEET_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5'
const WEB_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D6'
const CANVAS_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D7'
const BIG_DOC_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D8'
const TRASH_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D9'
const UNKNOWN_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2DA'
const THREAD_1 = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const THREAD_2 = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
const THREAD_3 = 'thr_01J9Z3K4V5W6X7Y8Z9A0B1C2D5'

const encoder = new globalThis.TextEncoder()

function toBuffer(text) {
  const bytes = encoder.encode(text)
  return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength)
}

function assertClean(value) {
  const json = JSON.stringify(value)
  assert.ok(!json.includes(SECRET), 'Response leaked secret canary')
  assert.ok(!json.includes(XSS_CANARY), 'Response leaked untrusted HTML/script')
  return value
}

export async function verifyLiveArtifacts(ArtifactsService) {
  const calls = []
  const emitted = []
  let failList = false
  let malformedList = false
  let failComments = false
  let failChanges = false
  let changesResponseOverride
  let canvasLiveVersionOverride
  let failCanvasLive = false
  let canvasLiveResponseOverride
  let canvasFileOverride
  let canvasOmitFile = false
  let canvasOmitHtml = false
  let padActiveList = 0
  let authorizedProjects = new Set(['/workspace/kettu'])
  let saveToProjectReceiptOverride
  let exportResponseOverride
  let failStopSync = false
  let ignoreStopSyncMutation = false
  let docOmitImages = false
  let docImageBytesOverride
  const savedProjectFiles = new Set(['docs/existing.md'])
  function makePng(width, height, animated = false) {
    const parts = [
      globalThis.Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
      (() => {
        const ihdr = globalThis.Buffer.alloc(25)
        ihdr.writeUInt32BE(13, 0)
        ihdr.write('IHDR', 4, 'ascii')
        ihdr.writeUInt32BE(width, 8)
        ihdr.writeUInt32BE(height, 12)
        ihdr[16] = 8
        ihdr[17] = 6
        return ihdr
      })(),
    ]
    if (animated) {
      const actl = globalThis.Buffer.alloc(20)
      actl.writeUInt32BE(8, 0)
      actl.write('acTL', 4, 'ascii')
      actl.writeUInt32BE(2, 8)
      parts.push(actl)
    }
    const iend = globalThis.Buffer.alloc(12)
    iend.writeUInt32BE(0, 0)
    iend.write('IEND', 4, 'ascii')
    parts.push(iend)
    const buf = globalThis.Buffer.concat(parts)
    return buf.buffer.slice(buf.byteOffset, buf.byteOffset + buf.byteLength)
  }
  const VALID_PNG_BUFFER = makePng(16, 12)
  const docVersions = [
    {
      version: 2,
      createdAt: 1_700_000_100_000,
      author: 'sess-1',
      note: 'Second revision',
      size: 1024,
    },
    {
      version: 1,
      createdAt: 1_700_000_000_000,
      author: null,
      note: 'Initial draft',
      size: 512,
    },
  ]

  const activeItems = new Map([
    [
      DOC_ID,
      {
        id: DOC_ID,
        title: 'Architecture Spec',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: 'sess-1',
        version: 2,
        pages: 1,
        canvas: false,
        files: 2,
        size: 1024,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_100_000,
        deletedAt: null,
        editing: [],
        type: 'document',
        seen: 1,
        secretField: SECRET,
      },
    ],
    [
      SLIDES_ID,
      {
        id: SLIDES_ID,
        title: 'Q4 Deck',
        project: '/tmp/scratch-secret-' + SECRET,
        scratch: true,
        sessionId: 'sess-fake',
        version: 2,
        pages: 1,
        canvas: false,
        files: 1,
        size: 2048,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_200_000,
        deletedAt: null,
        editing: [],
        type: 'slides',
        seen: 2,
      },
    ],
    [
      SHEET_ID,
      {
        id: SHEET_ID,
        title: 'Metrics Sheet',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: '',
        version: 1,
        pages: 1,
        canvas: false,
        files: 1,
        size: 900,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_300_000,
        deletedAt: null,
        editing: [],
        type: 'sheet',
        seen: null,
      },
    ],
    [
      WEB_ID,
      {
        id: WEB_ID,
        title: 'Interactive App',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: 'sess-1',
        version: 1,
        pages: 1,
        canvas: false,
        files: 2,
        size: 4096,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_400_000,
        deletedAt: null,
        editing: [],
        type: null,
        seen: 1,
      },
    ],
    [
      CANVAS_ID,
      {
        id: CANVAS_ID,
        title: 'Flow Canvas',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: 'sess-1',
        version: 2,
        pages: 2,
        canvas: true,
        files: 3,
        size: 8192,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_500_000,
        deletedAt: null,
        editing: [],
        type: null,
        seen: 2,
      },
    ],
    [
      BIG_DOC_ID,
      {
        id: BIG_DOC_ID,
        title: 'Huge Document',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: 'sess-1',
        version: 1,
        pages: 1,
        canvas: false,
        files: 1,
        size: 500_000,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_600_000,
        deletedAt: null,
        editing: [],
        type: 'document',
        seen: 1,
      },
    ],
  ])

  const deletedItems = new Map([
    [
      TRASH_ID,
      {
        id: TRASH_ID,
        title: 'Old Draft',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: 'sess-1',
        version: 1,
        pages: 1,
        canvas: false,
        files: 1,
        size: 400,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_000_000,
        deletedAt: 1_700_100_000_000,
        editing: [],
        type: 'document',
        seen: 1,
      },
    ],
  ])

  const threadsByArtifact = new Map([
    [
      DOC_ID,
      [
        {
          id: THREAD_1,
          anchor: {
            version: 2,
            path: 'document.md',
            page: null,
            offset: 12,
            tag: 'h1',
            text: 'Overview',
            missing: false,
          },
          comments: [
            {
              n: 0,
              author: { person: 'owner', session: null, email: SECRET },
              createdAt: 1_700_000_110_000,
              sentAt: 1_700_000_115_000,
              body: 'Please clarify the retry section.',
            },
            {
              n: 1,
              author: { person: 'owner', session: 'sess-1' },
              createdAt: 1_700_000_120_000,
              sentAt: null,
              body: 'Updated retry semantics in v2.',
            },
          ],
          resolvedAt: null,
          sentAt: 1_700_000_115_000,
          sentTo: 'sess-1',
        },
      ],
    ],
  ])

  const sessionMap = new Map([
    ['sess-1', { id: 'sess-1', title: 'Build Artifacts UI', agentId: 'codex' }],
    ['sess-fake', { id: 'sess-fake', title: 'Fake Run', agentId: 'fake-agent' }],
  ])

  const ctx = {
    sessionDirectory: {
      get: (key) => sessionMap.get(key),
    },
    project(projectPath) {
      if (authorizedProjects.has(projectPath)) return projectPath
      const err = new Error('project_unavailable')
      err.name = 'PreviewError'
      err.code = 'project_unavailable'
      throw err
    },
    emit(id, data) {
      assert.equal(id, 0)
      assertClean(data)
      emitted.push(data)
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'artifacts.list':
            if (failList) throw new Error(SECRET)
            if (malformedList) return { broken: true }
            if (params?.deleted) return [...deletedItems.values()]
            if (padActiveList > 0) {
              const base = [...activeItems.values()]
              const extra = []
              for (let i = 0; i < padActiveList; i++) {
                const suffix = String(i).padStart(4, '0')
                extra.push({
                  ...base[0],
                  id: `art_01J9Z3K4V5W6X7Y8Z9A0B1${suffix}`,
                  title: `Extra ${i}`,
                })
              }
              return [...base, ...extra]
            }
            return [...activeItems.values()]
          case 'artifacts.read': {
            const item = activeItems.get(params.id) ?? deletedItems.get(params.id)
            if (!item) throw new Error('missing ' + SECRET)
            const ver = params.version ?? item.version
            if (params.id === DOC_ID) {
              return {
                title: item.title,
                version: ver,
                html: '',
                type: { name: 'document', format: 1 },
                files: docOmitImages
                  ? [{ path: 'document.md', size: 120, type: 'text/markdown' }]
                  : [
                      { path: 'document.md', size: 120, type: 'text/markdown' },
                      { path: 'images/diagram.png', size: 4200, type: 'image/png' },
                      { path: 'images/huge.png', size: 5 * 1024 * 1024, type: 'image/png' },
                    ],
              }
            }
            if (params.id === SLIDES_ID) {
              return {
                title: item.title,
                version: ver,
                html: '',
                type: { name: 'slides', format: 1 },
                files: [
                  { path: 'slides.json', size: 512, type: 'application/json' },
                  { path: 'images/chart.png', size: 1024, type: 'image/png' },
                ],
              }
            }
            if (params.id === SHEET_ID) {
              return {
                title: item.title,
                version: ver,
                html: '',
                type: { name: 'sheet', format: 1 },
                files: [{ path: 'workbook.json', size: 512, type: 'application/json' }],
              }
            }
            if (params.id === WEB_ID) {
              return {
                title: item.title,
                version: ver,
                html: `<!doctype html><html><head><title>Interactive App &amp; Demo</title></head><body><h1>Dashboard</h1>${XSS_CANARY}<h2>Live Metrics</h2></body></html>`,
                type: null,
                files: [
                  { path: 'index.html', size: 2048, type: 'text/html' },
                  { path: 'app.js', size: 1024, type: 'application/javascript' },
                ],
              }
            }
            if (params.id === CANVAS_ID) {
              const files = canvasOmitFile
                ? canvasOmitHtml
                  ? []
                  : [{ path: 'home.html', size: 1200, type: 'text/html' }]
                : [
                    { path: 'canvas.json', size: 300, type: 'application/json' },
                    { path: 'home.html', size: 1200, type: 'text/html' },
                  ]
              return {
                title: item.title,
                version: ver,
                html: canvasOmitHtml ? '' : XSS_CANARY,
                type: null,
                files,
              }
            }
            if (params.id === BIG_DOC_ID) {
              return {
                title: item.title,
                version: ver,
                html: '',
                type: { name: 'document', format: 1 },
                files: [{ path: 'document.md', size: 500_000, type: 'text/markdown' }],
              }
            }
            return {
              title: item.title,
              version: ver,
              html: '',
              type: { name: 'document', format: 1 },
              files: [{ path: 'document.md', size: 40, type: 'text/markdown' }],
            }
          }
          case 'artifacts.file': {
            if (params.id === DOC_ID && params.path === 'document.md') {
              const md =
                params.version === 1
                  ? '# Architecture Spec v1\n\nInitial outline.'
                  : '# Architecture Spec v2\n\nUpdated with native reader.\n\n![System diagram](images/diagram.png)'
              return { type: 'text/markdown', bytes: toBuffer(md) }
            }
            if (
              (params.id === DOC_ID && params.path === 'images/diagram.png') ||
              (params.id === SLIDES_ID && params.path === 'images/chart.png')
            ) {
              if (docImageBytesOverride !== undefined) {
                const override = docImageBytesOverride
                docImageBytesOverride = undefined
                return { type: 'image/png', bytes: override }
              }
              return {
                type: 'image/png',
                bytes: VALID_PNG_BUFFER.slice(0),
              }
            }
            if (params.id === SLIDES_ID && params.path === 'slides.json') {
              const deck = {
                title: 'Q4 Deck',
                aspect: '16:9',
                slides: [
                  { layout: 'title', title: `Q4 Review v${params.version}`, subtitle: 'Summary' },
                  {
                    layout: 'bullets',
                    title: 'Highlights',
                    bullets: ['Retention +12%', { text: 'Desktop', bullets: ['Native GPUI'] }],
                    image: 'images/chart.png',
                    alt: 'Growth chart',
                    notes: 'Keep pacing crisp.',
                  },
                  {
                    layout: 'two-column',
                    title: 'Compare',
                    left: { heading: 'Before', bullets: ['Static count'] },
                    right: { heading: 'After', text: 'Native preview' },
                  },
                ],
              }
              return { type: 'application/json', bytes: toBuffer(JSON.stringify(deck)) }
            }
            if (params.id === SHEET_ID && params.path === 'workbook.json') {
              const book = {
                title: 'Metrics',
                sheets: [
                  {
                    name: 'Summary',
                    cells: {
                      A1: 'Metric',
                      B1: 'Value',
                      A2: 'DAU',
                      B2: 1200,
                      A3: 'Total',
                      B3: { f: '=SUM(B2:B2)', v: 1200 },
                    },
                  },
                ],
              }
              return { type: 'application/json', bytes: toBuffer(JSON.stringify(book)) }
            }
            if (params.id === CANVAS_ID && params.path === 'canvas.json') {
              if (canvasFileOverride !== undefined) {
                return { type: 'application/json', bytes: toBuffer(canvasFileOverride) }
              }
              const isV1 = params.version === 1
              const doc = {
                format: 1,
                canvases: [{ id: 'c1', name: 'Main Flow' }],
                pages: [
                  {
                    id: 'p1',
                    canvas: 'c1',
                    name: isV1 ? 'Landing v1' : 'Landing (file)',
                    file: 'home.html',
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 800,
                    locked: false,
                  },
                ],
                notes: [
                  {
                    id: 'n1',
                    canvas: 'c1',
                    kind: 'sticky',
                    color: 'yellow',
                    x: 40,
                    y: 20,
                    width: 220,
                    text: isV1 ? 'Old note' : 'File note',
                  },
                ],
              }
              return { type: 'application/json', bytes: toBuffer(JSON.stringify(doc)) }
            }
            throw new Error('Unexpected artifacts.file ' + params.path)
          }
          case 'artifacts.canvas': {
            if (failCanvasLive) throw new Error(SECRET)
            if (canvasLiveResponseOverride !== undefined) return canvasLiveResponseOverride
            if (params.id !== CANVAS_ID) {
              return { version: 1, seq: 1, doc: null, legacy: false }
            }
            return {
              version: canvasLiveVersionOverride ?? 2,
              seq: 4,
              legacy: false,
              doc: {
                format: 1,
                canvases: [
                  { id: 'c1', name: 'Main Flow' },
                  { id: 'c2', name: 'Mobile' },
                ],
                pages: [
                  {
                    id: 'p1',
                    canvas: 'c1',
                    name: 'Landing',
                    file: 'home.html',
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 800,
                    locked: true,
                  },
                  {
                    id: 'p2',
                    canvas: 'c2',
                    name: 'Checkout',
                    file: 'checkout.html',
                    x: 100,
                    y: 40,
                    width: 390,
                    height: 844,
                    locked: false,
                  },
                ],
                notes: [
                  {
                    id: 'n1',
                    canvas: 'c1',
                    kind: 'sticky',
                    color: 'yellow',
                    x: 1320,
                    y: 40,
                    width: 240,
                    text: 'Hero copy approved',
                    done: true,
                  },
                  {
                    id: 'n2',
                    canvas: 'c2',
                    kind: 'rect',
                    color: 'blue',
                    x1: 20,
                    y1: 20,
                    x2: 200,
                    y2: 140,
                    by: 'sess-1',
                  },
                ],
              },
            }
          }
          case 'artifacts.changes': {
            if (failChanges) throw new Error(SECRET)
            if (changesResponseOverride !== undefined) return changesResponseOverride
            if (params.id === DOC_ID) {
              return {
                changes: {
                  kind: 'sections',
                  sections: [{ heading: 'Overview', passages: 2 }],
                },
              }
            }
            if (params.id === CANVAS_ID) {
              return {
                changes: {
                  kind: 'frames',
                  frames: [{ file: 'home.html', name: 'Landing' }],
                },
              }
            }
            return { changes: null }
          }
          case 'artifacts.versions':
            if (params.id === DOC_ID) return [...docVersions]
            return [
              {
                version: 2,
                createdAt: 1_700_000_100_000,
                author: 'sess-1',
                note: 'Second revision',
                size: 1024,
              },
              {
                version: 1,
                createdAt: 1_700_000_000_000,
                author: null,
                note: 'Initial draft',
                size: 512,
              },
            ]
          case 'artifacts.restoreVersion': {
            const item = activeItems.get(params.id)
            if (!item || item.version !== params.baseVersion) {
              const err = new Error('conflict')
              err.name = 'PortRequestError'
              err.code = 'conflict'
              throw err
            }
            const nextVer = item.version + 1
            item.version = nextVer
            if (params.id === DOC_ID) {
              docVersions.unshift({
                version: nextVer,
                createdAt: 1_700_000_900_000,
                author: null,
                note: `Restored v${params.version}`,
                size: 512,
              })
            }
            return { version: nextVer }
          }
          case 'artifacts.comment': {
            const list = threadsByArtifact.get(params.id) ?? []
            const id = list.length === 1 ? THREAD_2 : THREAD_3
            const created = {
              id,
              anchor: params.anchor,
              comments: [
                {
                  n: 0,
                  author: { person: 'owner', session: null },
                  createdAt: 1_700_000_700_000,
                  sentAt: null,
                  body: params.body,
                },
              ],
              resolvedAt: null,
              sentAt: null,
              sentTo: null,
            }
            list.push(created)
            threadsByArtifact.set(params.id, list)
            return created
          }
          case 'artifacts.saveToProject': {
            assert.equal(params.sync, false, 'One-shot save must keep sync: false')
            if (saveToProjectReceiptOverride !== undefined) {
              const receipt = saveToProjectReceiptOverride
              saveToProjectReceiptOverride = undefined
              return receipt
            }
            if (savedProjectFiles.has(params.path) && !params.replace) {
              const err = new Error('conflict')
              err.name = 'PortRequestError'
              err.code = 'conflict'
              throw err
            }
            savedProjectFiles.add(params.path)
            return { path: params.path }
          }
          case 'artifacts.stopSync': {
            if (failStopSync) throw new Error(SECRET)
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing ' + SECRET)
            if (!ignoreStopSyncMutation) {
              item.projectFile = null
            }
            return
          }
          case 'artifacts.export': {
            if (exportResponseOverride !== undefined) {
              const out = exportResponseOverride
              exportResponseOverride = undefined
              if (out instanceof Error) throw out
              return out
            }
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing ' + SECRET)
            const ext = params.format
            const payload =
              ext === 'csv'
                ? `\uFEFFMetric,Value\nDAU,1200\n#sheet=${params.sheet ?? 0}`
                : ext === 'md'
                  ? '# Clean Document\n'
                  : `PK-mock-${ext}-v${params.version}`
            return {
              title: item.title,
              files: [{ path: `export.${ext}`, bytes: toBuffer(payload) }],
            }
          }
          case 'artifacts.comments':
            if (failComments) throw new Error(SECRET)
            return threadsByArtifact.get(params.id) ?? []
          case 'artifacts.seen': {
            const item = activeItems.get(params.id)
            if (item) item.seen = params.version
            return { seen: params.version }
          }
          case 'artifacts.rename': {
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing')
            item.title = params.title
            return
          }
          case 'artifacts.delete': {
            assert.equal(
              params.permanently,
              undefined,
              'ArtifactsService must never invoke permanent delete',
            )
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing')
            activeItems.delete(params.id)
            deletedItems.set(params.id, { ...item, deletedAt: 1_700_200_000_000 })
            return
          }
          case 'artifacts.undelete': {
            const item = deletedItems.get(params.id)
            if (!item) throw new Error('missing')
            deletedItems.delete(params.id)
            activeItems.set(params.id, { ...item, deletedAt: null })
            return
          }
          case 'artifacts.reply': {
            const list = threadsByArtifact.get(params.id) ?? []
            const thread = list.find((t) => t.id === params.threadId)
            if (!thread) throw new Error('missing thread')
            thread.comments.push({
              n: thread.comments.length,
              author: { person: 'owner', session: null },
              createdAt: 1_700_000_500_000,
              sentAt: null,
              body: params.body,
            })
            return thread
          }
          case 'artifacts.resolve': {
            const list = threadsByArtifact.get(params.id) ?? []
            const thread = list.find((t) => t.id === params.threadId)
            if (!thread) throw new Error('missing thread')
            thread.resolvedAt = params.resolved ? 1_700_000_600_000 : null
            return thread
          }
          default:
            throw new Error('Unexpected host method: ' + method)
        }
      },
    },
  }

  const service = new ArtifactsService(ctx)

  // 1. Strict request validation without calling host.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [Object.create({ action: 'list' }), 'invalid_request'],
    [{ action: 'erase', id: DOC_ID }, 'unsupported_op'],
    [{ action: 'file', id: DOC_ID, path: 'index.html' }, 'unsupported_op'],
    [{ action: 'list', extra: true }, 'unexpected_field'],
    [{ action: 'read', id: 'bad-id' }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, version: 0 }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, version: 1.5 }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, markSeen: 'yes' }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: '   ' }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: 'a'.repeat(121) }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: 'bad\nline' }, 'invalid_request'],
    [{ action: 'trash', id: DOC_ID }, 'invalid_request'],
    [{ action: 'trash', id: DOC_ID, confirm: false }, 'invalid_request'],
    [{ action: 'trash', id: DOC_ID, confirm: true, permanently: true }, 'unexpected_field'],
    [{ action: 'reply', id: DOC_ID, threadId: 'bad', body: 'hi' }, 'invalid_request'],
    [{ action: 'reply', id: DOC_ID, threadId: THREAD_1, body: '   ' }, 'invalid_request'],
    [
      { action: 'reply', id: DOC_ID, threadId: THREAD_1, body: 'x'.repeat(4001) },
      'invalid_request',
    ],
    [{ action: 'resolve', id: DOC_ID, threadId: THREAD_1, resolved: 'yes' }, 'invalid_request'],
    [{ action: 'restoreVersion', id: DOC_ID, version: 1, baseVersion: 2 }, 'invalid_request'],
    [
      { action: 'restoreVersion', id: DOC_ID, version: 2, baseVersion: 2, confirm: true },
      'invalid_request',
    ],
    [{ action: 'comment', id: DOC_ID, body: '   ' }, 'invalid_request'],
    [{ action: 'comment', id: DOC_ID, body: 'ok', anchor: { tag: 'BAD TAG' } }, 'invalid_request'],
    [
      { action: 'comment', id: DOC_ID, body: 'ok', anchor: { pageName: 'Missing number' } },
      'invalid_request',
    ],
    [{ action: 'saveToProject', id: DOC_ID, version: 2, path: '../escape.md' }, 'invalid_path'],
    [{ action: 'saveToProject', id: DOC_ID, version: 2, path: '/abs/spec.md' }, 'invalid_path'],
    [{ action: 'saveToProject', id: DOC_ID, version: 2, path: '.git/spec.md' }, 'invalid_path'],
    [{ action: 'saveToProject', id: DOC_ID, version: 2, path: 'docs/spec.html' }, 'invalid_path'],
    [
      { action: 'saveToProject', id: DOC_ID, version: 2, path: 'docs/spec.md', replace: true },
      'invalid_request',
    ],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'pdf' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'exe' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 0, format: 'docx' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'docx', sheet: 0 }, 'invalid_request'],
    [{ action: 'export', id: SHEET_ID, version: 1, format: 'csv', sheet: -1 }, 'invalid_request'],
    [{ action: 'export', id: SHEET_ID, version: 1, format: 'csv', extra: 1 }, 'unexpected_field'],
    [
      { action: 'stopSync', id: DOC_ID, version: 2, projectFile: 'docs/spec.md' },
      'invalid_request',
    ],
    [
      { action: 'stopSync', id: DOC_ID, version: 2, projectFile: 'docs/spec.md', confirm: false },
      'invalid_request',
    ],
    [
      { action: 'stopSync', id: DOC_ID, version: 0, projectFile: 'docs/spec.md', confirm: true },
      'invalid_request',
    ],
    [
      { action: 'stopSync', id: DOC_ID, version: 2, projectFile: '../escape.md', confirm: true },
      'invalid_path',
    ],
    [
      { action: 'stopSync', id: DOC_ID, version: 2, projectFile: 'docs/spec.html', confirm: true },
      'invalid_path',
    ],
    [
      {
        action: 'stopSync',
        id: DOC_ID,
        version: 2,
        projectFile: 'docs/spec.md',
        confirm: true,
        deleteFile: true,
      },
      'unexpected_field',
    ],
    [{ action: 'image', id: DOC_ID, version: 2, path: 'document.md' }, 'invalid_path'],
    [{ action: 'image', id: DOC_ID, version: 2, path: 'images/vector.svg' }, 'invalid_path'],
    [{ action: 'image', id: DOC_ID, version: 2, path: 'images/../secret.png' }, 'invalid_path'],
    [{ action: 'image', id: DOC_ID, version: 0, path: 'images/diagram.png' }, 'invalid_request'],
    [
      { action: 'image', id: DOC_ID, version: 2, path: 'images/diagram.png', extra: true },
      'unexpected_field',
    ],
    [
      { action: 'comment', id: CANVAS_ID, body: 'ok', anchor: { pageFile: '../evil.html' } },
      'invalid_path',
    ],
    [
      { action: 'comment', id: CANVAS_ID, body: 'ok', anchor: { pageFile: 'app.js' } },
      'invalid_path',
    ],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Invalid input must not call host: ${JSON.stringify(bad)}`)
  }

  // 2. List returns whitelisted active + deleted artifacts without leaking secrets or scratch paths.
  const listed = assertClean(await service.handle(0, 2, { action: 'list' }))
  assert.equal(listed.action, 'list')
  assert.equal(listed.items.length, 6)
  assert.equal(listed.deleted.length, 1)
  const docSummary = listed.items.find((i) => i.id === DOC_ID)
  assert.equal(docSummary.kind, 'document')
  assert.equal(docSummary.projectName, 'kettu')
  assert.equal(docSummary.sessionTitle, 'Build Artifacts UI')
  assert.equal(docSummary.agentId, 'codex')
  assert.equal(docSummary.unseen, true)
  assert.equal(docSummary.supported, true)
  const slidesSummary = listed.items.find((i) => i.id === SLIDES_ID)
  assert.equal(slidesSummary.project, null)
  assert.equal(slidesSummary.projectName, null)
  assert.equal(slidesSummary.agentId, null, 'fake-agent must not be projected')
  const webSummary = listed.items.find((i) => i.id === WEB_ID)
  assert.equal(webSummary.kind, 'web')
  assert.equal(webSummary.supported, false)
  const canvasSummary = listed.items.find((i) => i.id === CANVAS_ID)
  assert.equal(canvasSummary.kind, 'canvas')
  assert.equal(canvasSummary.supported, true)

  // 3. Ownership checks reject unknown IDs and wrong-state mutations.
  await assert.rejects(() => service.handle(0, 3, { action: 'read', id: UNKNOWN_ID }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  await assert.rejects(() => service.handle(0, 4, { action: 'restore', id: DOC_ID }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  await assert.rejects(
    () => service.handle(0, 5, { action: 'trash', id: TRASH_ID, confirm: true }),
    {
      name: 'PreviewError',
      code: 'conflict',
    },
  )

  // 4. Read document (latest + version switching + markSeen + comments).
  const docRead = assertClean(
    await service.handle(0, 6, { action: 'read', id: DOC_ID, markSeen: true }),
  )
  assert.equal(docRead.detail.version, 2)
  assert.equal(docRead.detail.content.kind, 'document')
  assert.ok(docRead.detail.content.markdown.includes('Updated with native reader'))
  assert.equal(docRead.detail.content.imageCount, 2)
  assert.deepEqual(docRead.detail.content.images, ['images/diagram.png', 'images/huge.png'])
  assert.ok(docRead.detail.content.anchors.length >= 2)
  assert.equal(docRead.detail.content.anchors[0].tag, 'h1')
  assert.equal(docRead.detail.content.suggestedSavePath, 'Architecture Spec.md')
  assert.equal(docRead.detail.summary.unseen, false)
  assert.equal(docRead.detail.versions.length, 2)
  assert.equal(docRead.detail.changes?.kind, 'sections')
  assert.deepEqual(docRead.detail.changes?.items, ['Overview (2)'])
  assert.equal(docRead.detail.changes?.targets?.[0]?.heading, 'Overview')
  assert.equal(docRead.detail.changesError, null)
  assert.equal(docRead.detail.comments.length, 1)
  assert.equal(docRead.detail.comments[0].comments.length, 2)
  assert.equal(docRead.detail.comments[0].anchorOffset, 12)
  assert.equal(docRead.detail.comments[0].anchorTag, 'h1')
  assert.equal(docRead.detail.comments[0].sentAt, 1_700_000_115_000)
  assert.equal(docRead.detail.comments[0].sentTo, 'sess-1')
  assert.equal(docRead.detail.commentsError, null)

  const docV1 = assertClean(await service.handle(0, 7, { action: 'read', id: DOC_ID, version: 1 }))
  assert.equal(docV1.detail.version, 1)
  assert.ok(docV1.detail.content.markdown.includes('Architecture Spec v1'))

  // 5. Read slides and sheet structured previews.
  const slidesRead = assertClean(
    await service.handle(0, 8, { action: 'read', id: SLIDES_ID, version: 1 }),
  )
  assert.equal(slidesRead.detail.content.kind, 'slides')
  assert.equal(slidesRead.detail.content.slides.length, 3)
  assert.equal(slidesRead.detail.content.slides[0].title, 'Q4 Review v1')
  assert.equal(slidesRead.detail.content.slides[1].notes, 'Keep pacing crisp.')
  assert.equal(slidesRead.detail.content.slides[1].image, 'images/chart.png')
  assert.equal(slidesRead.detail.content.slides[1].imageAlt, 'Growth chart')
  assert.equal(slidesRead.detail.content.slides[2].leftColumn?.heading, 'Before')
  assert.equal(slidesRead.detail.content.slides[2].rightColumn?.text, 'Native preview')

  // 5b. Safe bounded image reading: validates magic bytes, size cap, and version ownership.
  calls.length = 0
  const okImg = assertClean(
    await service.handle(0, 81, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/diagram.png',
    }),
  )
  assert.equal(okImg.action, 'image')
  assert.equal(okImg.status, 'ready')
  assert.equal(okImg.mimeType, 'image/png')
  assert.equal(okImg.width, 16)
  assert.equal(okImg.height, 12)
  assert.equal(okImg.size, VALID_PNG_BUFFER.byteLength)
  assert.equal(
    globalThis.Buffer.from(okImg.base64, 'base64').byteLength,
    VALID_PNG_BUFFER.byteLength,
  )

  // Oversized pixel count or dimension PNG (even with tiny byte size) must be rejected without base64.
  docImageBytesOverride = makePng(5000, 5000)
  const hugePixelsImg = assertClean(
    await service.handle(0, 811, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/diagram.png',
    }),
  )
  assert.equal(hugePixelsImg.status, 'too_large')
  assert.equal(hugePixelsImg.width, 5000)
  assert.equal(hugePixelsImg.height, 5000)
  assert.equal(hugePixelsImg.base64, undefined)

  docImageBytesOverride = makePng(9000, 10)
  const hugeDimImg = assertClean(
    await service.handle(0, 812, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/diagram.png',
    }),
  )
  assert.equal(hugeDimImg.status, 'too_large')
  assert.equal(hugeDimImg.base64, undefined)

  // Animated PNG (acTL) must be rejected without transferring base64 to GPUI.
  docImageBytesOverride = makePng(16, 12, true)
  const animImg = assertClean(
    await service.handle(0, 813, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/diagram.png',
    }),
  )
  assert.equal(animImg.status, 'animated')
  assert.equal(animImg.base64, undefined)

  calls.length = 0
  const bigImg = assertClean(
    await service.handle(0, 82, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/huge.png',
    }),
  )
  assert.equal(bigImg.status, 'too_large')
  assert.equal(bigImg.maxBytes, 4 * 1024 * 1024)
  assert.equal(
    calls.some(([m]) => m === 'artifacts.file'),
    false,
    'Oversized image must not transfer bytes',
  )

  docImageBytesOverride = toBuffer(XSS_CANARY)
  const badImg = assertClean(
    await service.handle(0, 83, {
      action: 'image',
      id: DOC_ID,
      version: 2,
      path: 'images/diagram.png',
    }),
  )
  assert.equal(badImg.status, 'unsupported')
  assert.equal(badImg.base64, undefined)

  await assert.rejects(
    () =>
      service.handle(0, 84, {
        action: 'image',
        id: DOC_ID,
        version: 2,
        path: 'images/missing.png',
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  const sheetRead = assertClean(await service.handle(0, 9, { action: 'read', id: SHEET_ID }))
  assert.equal(sheetRead.detail.content.kind, 'sheet')
  assert.equal(sheetRead.detail.content.sheets[0].name, 'Summary')
  assert.deepEqual(sheetRead.detail.content.sheets[0].headers, ['A', 'B'])
  assert.deepEqual(sheetRead.detail.content.sheets[0].rows[1], ['DAU', '1200'])

  // 6. Web returns safe static summary without scripts; Canvas returns version-verified read-only overview.
  calls.length = 0
  const webRead = assertClean(await service.handle(0, 10, { action: 'read', id: WEB_ID }))
  assert.equal(webRead.detail.content.kind, 'web')
  assert.equal(webRead.detail.content.entryPath, 'index.html')
  assert.equal(webRead.detail.content.pageTitle, 'Interactive App & Demo')
  assert.deepEqual(webRead.detail.content.headings, ['Dashboard', 'Live Metrics'])
  assert.equal(webRead.detail.content.fileCount, 2)
  assert.equal(
    calls.some(([m]) => m === 'artifacts.file'),
    false,
    'Web artifact must not fetch arbitrary HTML/JS files',
  )

  calls.length = 0
  const canvasRead = assertClean(await service.handle(0, 11, { action: 'read', id: CANVAS_ID }))
  assert.equal(canvasRead.detail.content.kind, 'canvas')
  assert.equal(canvasRead.detail.content.source, 'live')
  assert.equal(canvasRead.detail.content.canvases.length, 2)
  assert.equal(canvasRead.detail.content.pages.length, 2)
  assert.equal(canvasRead.detail.content.pages[0].name, 'Landing')
  assert.equal(canvasRead.detail.content.pages[0].locked, true)
  assert.equal(canvasRead.detail.content.notes.length, 2)
  assert.equal(canvasRead.detail.content.notes[0].done, true)
  assert.equal(canvasRead.detail.content.notes[1].byAgent, true)
  assert.equal(canvasRead.detail.changes?.kind, 'frames')
  assert.deepEqual(canvasRead.detail.changes?.items, ['Landing'])

  // 6b. Mismatched live canvas version must never disguise as requested version; falls back to version file.
  calls.length = 0
  canvasLiveVersionOverride = 99
  const canvasMismatch = assertClean(
    await service.handle(0, 111, { action: 'read', id: CANVAS_ID }),
  )
  canvasLiveVersionOverride = undefined
  assert.equal(canvasMismatch.detail.content.kind, 'canvas')
  assert.equal(canvasMismatch.detail.content.source, 'version')
  assert.equal(canvasMismatch.detail.content.pages[0].name, 'Landing (file)')

  // 6c. Historical canvas version must never call artifacts.canvas and must read that exact version's file.
  calls.length = 0
  const canvasV1 = assertClean(
    await service.handle(0, 112, { action: 'read', id: CANVAS_ID, version: 1 }),
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.canvas'),
    false,
    'Historical canvas read must not query latest artifacts.canvas',
  )
  assert.equal(canvasV1.detail.content.kind, 'canvas')
  assert.equal(canvasV1.detail.content.source, 'version')
  assert.equal(canvasV1.detail.content.pages[0].name, 'Landing v1')
  assert.equal(canvasV1.detail.content.notes[0].text, 'Old note')
  assert.equal(canvasV1.detail.changesError, null)

  // 6d. Corrupt or malformed canvas.json must fail explicitly (request_failed), never fake empty.
  for (const badCanvas of [
    '{not-valid-json',
    JSON.stringify({ broken: true }),
    JSON.stringify({ canvases: [], pages: 'nope' }),
    JSON.stringify({ canvases: [], pages: [], notes: 'nope' }),
  ]) {
    canvasFileOverride = badCanvas
    await assert.rejects(
      () => service.handle(0, 1121, { action: 'read', id: CANVAS_ID, version: 1 }),
      (error) => {
        assert.equal(error.name, 'PreviewError')
        assert.equal(error.code, 'request_failed')
        assert.ok(!error.message.includes(SECRET))
        return true
      },
    )
  }
  canvasFileOverride = undefined

  // 6e. Live canvas failure falls back to version file ONLY if usable content exists; empty/missing fails.
  failCanvasLive = true
  const fallbackCanvas = assertClean(
    await service.handle(0, 1122, { action: 'read', id: CANVAS_ID }),
  )
  assert.equal(fallbackCanvas.detail.content.kind, 'canvas')
  assert.equal(fallbackCanvas.detail.content.source, 'version')
  assert.equal(fallbackCanvas.detail.content.pages[0].name, 'Landing (file)')

  canvasFileOverride = JSON.stringify({ format: 1, canvases: [], pages: [], notes: [] })
  await assert.rejects(
    () => service.handle(0, 1123, { action: 'read', id: CANVAS_ID }),
    (error) => {
      assert.equal(error.name, 'PreviewError')
      assert.equal(error.code, 'request_failed')
      assert.ok(!error.message.includes(SECRET))
      return true
    },
  )
  canvasFileOverride = undefined
  canvasOmitFile = true
  await assert.rejects(() => service.handle(0, 1124, { action: 'read', id: CANVAS_ID }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failCanvasLive = false

  // 6f. Genuine legacy canvas (live legacy flag or historical HTML without canvas.json) is handled separately.
  canvasLiveResponseOverride = { version: 2, seq: 1, doc: null, legacy: true }
  const liveLegacy = assertClean(await service.handle(0, 1125, { action: 'read', id: CANVAS_ID }))
  canvasLiveResponseOverride = undefined
  assert.equal(liveLegacy.detail.content.kind, 'canvas')
  assert.equal(liveLegacy.detail.content.source, 'live')
  assert.equal(liveLegacy.detail.content.legacy, true)

  const histLegacy = assertClean(
    await service.handle(0, 1126, { action: 'read', id: CANVAS_ID, version: 1 }),
  )
  assert.equal(histLegacy.detail.content.kind, 'canvas')
  assert.equal(histLegacy.detail.content.source, 'version')
  assert.equal(histLegacy.detail.content.legacy, true)

  // Missing both canvas.json and legacy HTML must fail explicitly rather than faking legacy.
  canvasOmitHtml = true
  await assert.rejects(
    () => service.handle(0, 1127, { action: 'read', id: CANVAS_ID, version: 1 }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  canvasOmitHtml = false
  canvasOmitFile = false

  // Valid empty historical canvas.json remains a legitimate empty canvas (distinct from parse errors).
  canvasFileOverride = JSON.stringify({ format: 1, canvases: [], pages: [], notes: [] })
  const emptyCanvas = assertClean(
    await service.handle(0, 1128, { action: 'read', id: CANVAS_ID, version: 1 }),
  )
  canvasFileOverride = undefined
  assert.equal(emptyCanvas.detail.content.kind, 'canvas')
  assert.equal(emptyCanvas.detail.content.legacy, false)
  assert.equal(emptyCanvas.detail.content.pages.length, 0)

  // 6g. artifacts.changes distinguishes legitimate null from errors and malformed responses.
  changesResponseOverride = { changes: null }
  const legitNoChanges = assertClean(await service.handle(0, 1129, { action: 'read', id: DOC_ID }))
  changesResponseOverride = undefined
  assert.equal(legitNoChanges.detail.content.kind, 'document')
  assert.equal(legitNoChanges.detail.changes, null)
  assert.equal(legitNoChanges.detail.changesError, null)

  failChanges = true
  const failedChanges = assertClean(await service.handle(0, 113, { action: 'read', id: DOC_ID }))
  failChanges = false
  assert.equal(failedChanges.detail.content.kind, 'document')
  assert.equal(failedChanges.detail.changes, null)
  assert.equal(failedChanges.detail.changesError, 'request_failed')

  for (const badChanges of [
    null,
    {},
    { changes: 'bad' },
    { changes: { kind: 'sections', sections: 'not-array' } },
    { changes: { kind: 'frames', frames: ['not-record'] } },
    { changes: { kind: 'files', paths: [42] } },
    { changes: { kind: 'unknown_kind' } },
  ]) {
    changesResponseOverride = badChanges
    const badRes = assertClean(await service.handle(0, 1131, { action: 'read', id: DOC_ID }))
    assert.equal(badRes.detail.content.kind, 'document')
    assert.equal(badRes.detail.changes, null)
    assert.equal(
      badRes.detail.changesError,
      'request_failed',
      `Malformed changes payload must set changesError: ${JSON.stringify(badChanges)}`,
    )
  }
  changesResponseOverride = undefined

  // 7. Oversized document refuses transfer and reports tooLarge without calling artifacts.file.
  calls.length = 0
  const bigRead = assertClean(await service.handle(0, 12, { action: 'read', id: BIG_DOC_ID }))
  assert.equal(bigRead.detail.content.kind, 'tooLarge')
  assert.equal(
    calls.some(([m]) => m === 'artifacts.file'),
    false,
    'Oversized artifact must not transfer bytes',
  )

  // 8. Comments failure returns null (never fake empty []) and preserves artifact content.
  failComments = true
  const degraded = assertClean(await service.handle(0, 13, { action: 'read', id: DOC_ID }))
  assert.equal(degraded.detail.content.kind, 'document')
  assert.equal(degraded.detail.comments, null)
  assert.equal(degraded.detail.commentsError, 'request_failed')
  failComments = false
  const recoveredComments = assertClean(
    await service.handle(0, 131, { action: 'comments', id: DOC_ID }),
  )
  assert.equal(recoveredComments.threads.length, 1)
  assert.equal(recoveredComments.truncated, false)

  // 8b. Non-array list response raises explicit request_failed instead of degrading to empty.
  malformedList = true
  await assert.rejects(() => service.handle(0, 132, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedList = false

  // 8c. List truncation is explicitly surfaced when host returns > MAX_ARTIFACTS.
  padActiveList = 1005
  const truncatedList = assertClean(await service.handle(0, 133, { action: 'list' }))
  assert.equal(truncatedList.items.length, 1000)
  assert.equal(truncatedList.itemsTruncated, true)
  assert.equal(truncatedList.deletedTruncated, false)
  padActiveList = 0
  await service.handle(0, 134, { action: 'list' })

  // 9. Rename, reply, resolve, trash (reversible), and restore.
  const renamed = assertClean(
    await service.handle(0, 14, { action: 'rename', id: DOC_ID, title: 'Architecture Spec Final' }),
  )
  assert.equal(renamed.title, 'Architecture Spec Final')
  assert.equal(renamed.items.find((i) => i.id === DOC_ID).title, 'Architecture Spec Final')

  const replied = assertClean(
    await service.handle(0, 15, {
      action: 'reply',
      id: DOC_ID,
      threadId: THREAD_1,
      body: 'Looks good now!',
    }),
  )
  assert.equal(replied.thread.comments.length, 3)
  assert.equal(replied.thread.comments[2].body, 'Looks good now!')

  const resolved = assertClean(
    await service.handle(0, 16, {
      action: 'resolve',
      id: DOC_ID,
      threadId: THREAD_1,
      resolved: true,
    }),
  )
  assert.equal(resolved.thread.resolved, true)

  const trashed = assertClean(
    await service.handle(0, 17, { action: 'trash', id: DOC_ID, confirm: true }),
  )
  assert.equal(
    trashed.items.some((i) => i.id === DOC_ID),
    false,
  )
  assert.equal(
    trashed.deleted.some((i) => i.id === DOC_ID),
    true,
  )

  const restored = assertClean(await service.handle(0, 18, { action: 'restore', id: DOC_ID }))
  assert.equal(
    restored.items.some((i) => i.id === DOC_ID),
    true,
  )
  assert.equal(
    restored.deleted.some((i) => i.id === DOC_ID),
    false,
  )

  // 9b. Create new comment thread with document section anchor and slide page anchor.
  const firstAnchor = docRead.detail.content.anchors[0]
  const createdDocThread = assertClean(
    await service.handle(0, 181, {
      action: 'comment',
      id: DOC_ID,
      body: 'Add latency budget here.',
      anchor: {
        offset: firstAnchor.offset,
        tag: firstAnchor.tag,
        text: firstAnchor.text,
      },
    }),
  )
  assert.equal(createdDocThread.action, 'comment')
  assert.equal(createdDocThread.thread.anchorPath, 'document.md')
  assert.equal(createdDocThread.thread.anchorText, firstAnchor.text)
  assert.equal(createdDocThread.thread.comments[0].body, 'Add latency budget here.')

  const createdSlideThread = assertClean(
    await service.handle(0, 182, {
      action: 'comment',
      id: SLIDES_ID,
      body: 'Tighten slide 2 bullets.',
      anchor: { pageNumber: 2, pageName: 'Highlights', text: 'Highlights' },
    }),
  )
  assert.equal(createdSlideThread.thread.anchorPath, 'index.html')
  assert.equal(createdSlideThread.thread.anchorPage, '2. Highlights')
  assert.equal(createdSlideThread.thread.anchorPageNumber, 2)
  assert.equal(createdSlideThread.thread.anchorPageName, 'Highlights')

  const createdCanvasThread = assertClean(
    await service.handle(0, 1821, {
      action: 'comment',
      id: CANVAS_ID,
      body: 'Align checkout spacing.',
      anchor: { pageNumber: 2, pageName: 'Checkout', pageFile: 'checkout.html', text: 'Checkout' },
    }),
  )
  assert.equal(createdCanvasThread.thread.anchorPath, 'checkout.html')
  assert.equal(createdCanvasThread.thread.anchorPageNumber, 2)
  assert.equal(createdCanvasThread.thread.anchorPageName, 'Checkout')

  // 9c. Save document to authorized project: blocks non-docs, unauthorized projects, and silent overwrite.
  await assert.rejects(
    () =>
      service.handle(0, 183, {
        action: 'saveToProject',
        id: WEB_ID,
        version: 1,
        path: 'docs/page.md',
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 184, {
        action: 'saveToProject',
        id: DOC_ID,
        version: 2,
        path: 'docs/existing.md',
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const savedReplace = assertClean(
    await service.handle(0, 185, {
      action: 'saveToProject',
      id: DOC_ID,
      version: 2,
      path: 'docs/existing.md',
      replace: true,
      confirmReplace: true,
    }),
  )
  assert.equal(savedReplace.path, 'docs/existing.md')
  authorizedProjects = new Set()
  await assert.rejects(
    () =>
      service.handle(0, 186, {
        action: 'saveToProject',
        id: DOC_ID,
        version: 2,
        path: 'docs/fresh.md',
      }),
    { name: 'PreviewError', code: 'project_unavailable' },
  )
  authorizedProjects = new Set(['/workspace/kettu'])

  // Malformed, unsafe, or mismatched saveToProject host receipts must fail explicitly without retry.
  for (const badReceipt of [
    null,
    {},
    { path: 123 },
    { path: '../escape.md' },
    { path: '/abs/docs/fresh.md' },
    { path: '.git/fresh.md' },
    { path: 'docs/fresh.md\n' + SECRET },
    { path: 'docs/other.md' },
  ]) {
    calls.length = 0
    saveToProjectReceiptOverride = badReceipt
    await assert.rejects(
      () =>
        service.handle(0, 1861, {
          action: 'saveToProject',
          id: DOC_ID,
          version: 2,
          path: 'docs/fresh.md',
        }),
      (error) => {
        assert.equal(error.name, 'PreviewError')
        assert.equal(error.code, 'request_failed')
        assert.ok(!error.message.includes(SECRET))
        return true
      },
    )
    assert.equal(
      calls.filter(([m]) => m === 'artifacts.saveToProject').length,
      1,
      `Bad receipt must fail immediately without retry: ${JSON.stringify(badReceipt)}`,
    )
  }

  // 9d. Historical version restore: rejects drift before calling host, succeeds with matching baseVersion.
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 187, {
        action: 'restoreVersion',
        id: DOC_ID,
        version: 1,
        baseVersion: 5,
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.restoreVersion'),
    false,
    'Drifted baseVersion must abort before calling artifacts.restoreVersion',
  )
  const restoredVer = assertClean(
    await service.handle(0, 188, {
      action: 'restoreVersion',
      id: DOC_ID,
      version: 1,
      baseVersion: 2,
      confirm: true,
    }),
  )
  assert.equal(restoredVer.action, 'restoreVersion')
  assert.equal(restoredVer.version, 3)
  assert.equal(restoredVer.detail.version, 3)
  assert.equal(restoredVer.detail.latestVersion, 3)

  // 9e. Single-file export: enforces type/version/CSV-sheet/6MiB/multi-file/safe-extension bounds.
  await assert.rejects(
    () => service.handle(0, 189, { action: 'export', id: WEB_ID, version: 1, format: 'md' }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 190, { action: 'export', id: DOC_ID, version: 3, format: 'pptx' }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => service.handle(0, 191, { action: 'export', id: TRASH_ID, version: 1, format: 'docx' }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Document with images returns explicit multi_file status for md (never silently drops images).
  const multiMd = assertClean(
    await service.handle(0, 192, { action: 'export', id: DOC_ID, version: 3, format: 'md' }),
  )
  assert.equal(multiMd.action, 'export')
  assert.equal(multiMd.status, 'multi_file')
  assert.equal(multiMd.fileCount, 3)

  // Clean document without images exports single .md and .docx cleanly.
  docOmitImages = true
  const singleMd = assertClean(
    await service.handle(0, 193, { action: 'export', id: DOC_ID, version: 3, format: 'md' }),
  )
  docOmitImages = false
  assert.equal(singleMd.status, 'ready')
  assert.equal(singleMd.extension, 'md')
  assert.ok(singleMd.suggestedName.endsWith('.md'))
  assert.equal(
    globalThis.Buffer.from(singleMd.base64, 'base64').toString('utf8'),
    '# Clean Document\n',
  )

  const docxExport = assertClean(
    await service.handle(0, 194, { action: 'export', id: DOC_ID, version: 3, format: 'docx' }),
  )
  assert.equal(docxExport.status, 'ready')
  assert.equal(docxExport.extension, 'docx')
  assert.equal(docxExport.suggestedName, 'Architecture Spec Final.docx')

  const pptxExport = assertClean(
    await service.handle(0, 195, { action: 'export', id: SLIDES_ID, version: 2, format: 'pptx' }),
  )
  assert.equal(pptxExport.status, 'ready')
  assert.equal(pptxExport.extension, 'pptx')

  const xlsxExport = assertClean(
    await service.handle(0, 196, { action: 'export', id: SHEET_ID, version: 1, format: 'xlsx' }),
  )
  assert.equal(xlsxExport.status, 'ready')
  assert.equal(xlsxExport.extension, 'xlsx')

  // CSV validates sheet index strictly against workbook sheets.
  const csvExport = assertClean(
    await service.handle(0, 197, {
      action: 'export',
      id: SHEET_ID,
      version: 1,
      format: 'csv',
      sheet: 0,
    }),
  )
  assert.equal(csvExport.status, 'ready')
  assert.equal(csvExport.extension, 'csv')
  assert.ok(
    globalThis.Buffer.from(csvExport.base64, 'base64').toString('utf8').includes('#sheet=0'),
  )

  await assert.rejects(
    () =>
      service.handle(0, 198, {
        action: 'export',
        id: SHEET_ID,
        version: 1,
        format: 'csv',
        sheet: 3,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Oversized export (> 6 MiB) returns explicit too_large without transferring base64.
  exportResponseOverride = {
    title: 'Big Deck',
    files: [{ path: 'slides.pptx', bytes: new ArrayBuffer(6 * 1024 * 1024 + 1) }],
  }
  const tooLargeExport = assertClean(
    await service.handle(0, 199, { action: 'export', id: SLIDES_ID, version: 2, format: 'pptx' }),
  )
  assert.equal(tooLargeExport.status, 'too_large')
  assert.equal(tooLargeExport.maxBytes, 6 * 1024 * 1024)
  assert.equal(tooLargeExport.base64, undefined)

  // Unexpected/executable extension or empty Office binary from host is rejected.
  exportResponseOverride = {
    title: 'Bad',
    files: [{ path: 'slides.exe', bytes: toBuffer('MZ') }],
  }
  await assert.rejects(
    () => service.handle(0, 200, { action: 'export', id: SLIDES_ID, version: 2, format: 'pptx' }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  exportResponseOverride = {
    title: 'Empty Office',
    files: [{ path: 'slides.pptx', bytes: new ArrayBuffer(0) }],
  }
  await assert.rejects(
    () => service.handle(0, 201, { action: 'export', id: SLIDES_ID, version: 2, format: 'pptx' }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  // Host export failure never leaks secrets.
  exportResponseOverride = new Error(SECRET)
  await assert.rejects(
    () => service.handle(0, 202, { action: 'export', id: SLIDES_ID, version: 2, format: 'pptx' }),
    (error) => {
      assert.equal(error.name, 'PreviewError')
      assert.equal(error.code, 'request_failed')
      assert.ok(!error.message.includes(SECRET))
      return true
    },
  )

  // 9f. artifacts.stopSync: strict binding/version/editing/permission/post-flight verification.
  const docLive = activeItems.get(DOC_ID)
  // Unbound document rejects before calling host stopSync.
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 203, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.stopSync'),
    false,
    'Unbound document must not call artifacts.stopSync',
  )

  // Non-document and deleted artifacts are rejected.
  await assert.rejects(
    () =>
      service.handle(0, 204, {
        action: 'stopSync',
        id: WEB_ID,
        version: 1,
        projectFile: 'docs/web.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 205, {
        action: 'stopSync',
        id: TRASH_ID,
        version: 1,
        projectFile: 'docs/old.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Bind projectFile on DOC_ID and test editing, version drift, path drift, and unauthorized project.
  docLive.projectFile = 'docs/spec.md'
  savedProjectFiles.add('docs/spec.md')

  docLive.editing = ['sess-1']
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 206, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.stopSync'),
    false,
  )
  docLive.editing = []

  // Version mismatch & projectFile mismatch abort before calling host stopSync.
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 207, {
        action: 'stopSync',
        id: DOC_ID,
        version: 1,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 208, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/other.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.stopSync'),
    false,
  )

  // Unauthorized project is blocked before calling host stopSync.
  authorizedProjects = new Set()
  calls.length = 0
  await assert.rejects(
    () =>
      service.handle(0, 209, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'project_unavailable' },
  )
  assert.equal(
    calls.some(([m]) => m === 'artifacts.stopSync'),
    false,
  )
  authorizedProjects = new Set(['/workspace/kettu'])

  // Host error does not leak secrets and leaves binding intact for retry.
  failStopSync = true
  await assert.rejects(
    () =>
      service.handle(0, 210, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    (error) => {
      assert.equal(error.name, 'PreviewError')
      assert.equal(error.code, 'request_failed')
      assert.ok(!error.message.includes(SECRET))
      return true
    },
  )
  failStopSync = false

  // Host that silently leaves projectFile bound must fail post-flight check (never fake success).
  ignoreStopSyncMutation = true
  await assert.rejects(
    () =>
      service.handle(0, 211, {
        action: 'stopSync',
        id: DOC_ID,
        version: docLive.version,
        projectFile: 'docs/spec.md',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  ignoreStopSyncMutation = false

  // Valid confirmed stopSync clears projectFile while preserving artifact and local project file.
  const stoppedSync = assertClean(
    await service.handle(0, 212, {
      action: 'stopSync',
      id: DOC_ID,
      version: docLive.version,
      projectFile: 'docs/spec.md',
      confirm: true,
    }),
  )
  assert.equal(stoppedSync.action, 'stopSync')
  assert.equal(stoppedSync.stoppedPath, 'docs/spec.md')
  assert.equal(stoppedSync.items.find((i) => i.id === DOC_ID)?.projectFile, null)
  assert.equal(savedProjectFiles.has('docs/spec.md'), true, 'Local project file must stay intact')

  // 10. Host errors are mapped to safe static error codes without leaking secrets.
  failList = true
  await assert.rejects(
    () => service.handle(0, 19, { action: 'list' }),
    (error) => {
      assert.equal(error.name, 'PreviewError')
      assert.equal(error.code, 'request_failed')
      assert.ok(!error.message.includes(SECRET))
      return true
    },
  )
  failList = false

  // 11. Host events emit sanitized payloads and stop after close().
  emitted.length = 0
  service.receive({ type: 'artifacts.changed' })
  service.receive({ type: 'artifacts.version', id: DOC_ID, version: 3 })
  service.receive({ type: 'artifacts.seen', id: DOC_ID, version: 3 })
  service.receive({ type: 'artifacts.comments', id: DOC_ID })
  service.receive({ type: 'artifacts.version', id: 'bad-id', version: 1 })
  assert.deepEqual(
    emitted.map((e) => e.event),
    ['changed', 'version', 'seen', 'comments'],
  )

  await service.close()
  emitted.length = 0
  service.receive({ type: 'artifacts.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 20, { action: 'list' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-artifacts.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveArtifacts(module.ArtifactsService)
  console.log('Live artifacts checks passed.')
}
