// Run alone with `node native/desktop/preview/live-artifacts.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-canary-token-7741'
const XSS_CANARY = '<script>window.__owned_by_untrusted_html=1</script>'
const DOC_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'
const SLIDES_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D4'
const SHEET_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D5'
const DIAGRAM_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2DB'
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
  let failVersions = false
  let readVersionOverride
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
  const diagramSources = new Map()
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
  const HIDDEN_ID = 'art_01H00000000000000000000999'
  const OFFICE_ID = 'art_01H00000000000000000000101'
  const watchedSet = new Set()
  const positionsByArtifact = new Map()
  const viewedPageByArtifact = new Map()
  let consentRows = [
    {
      artifactId: WEB_ID,
      title: 'Interactive Prototype',
      project: '/workspace/kettu',
      capabilities: ['files'],
      agent: null,
    },
  ]
  const consentAnswers = []
  let webHtml = `<!doctype html><html><head><title>Interactive App &amp; Demo</title><script type="application/json" data-kettu-params>{"accent":{"type":"color","label":"Accent","value":"#2563eb"},"density":{"type":"choice","label":"Density","value":"comfortable","options":["compact","comfortable"]}}</script></head><body><h1>Dashboard</h1>${XSS_CANARY}<h2 style="color: #112233; font-size: 18px">Live Metrics</h2></body></html>`
  let canvasSeq = 4
  const extraCanvasNotes = []
  const officeSaveBackConflict = { active: false }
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
      DIAGRAM_ID,
      {
        id: DIAGRAM_ID,
        title: 'Flow Diagram',
        project: '/workspace/kettu',
        scratch: false,
        sessionId: '',
        version: 1,
        pages: 2,
        canvas: false,
        files: 1,
        size: 900,
        createdAt: 1_700_000_000_000,
        updatedAt: 1_700_000_300_000,
        deletedAt: null,
        editing: [],
        type: 'diagram',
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
          case 'artifacts.hidden':
            return [HIDDEN_ID]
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
            const ver = readVersionOverride ?? params.version ?? item.version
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
            if (params.id === DIAGRAM_ID) {
              return {
                title: item.title,
                version: ver,
                html: '',
                type: { name: 'diagram', format: 1 },
                files: [{ path: 'diagram.json', size: 512, type: 'application/json' }],
              }
            }
            if (params.id === WEB_ID) {
              return {
                title: item.title,
                version: ver,
                html: webHtml,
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
            if (params.id === DIAGRAM_ID && params.path === 'diagram.json') {
              const source = diagramSources.get(params.version)
              if (source !== undefined) return { type: 'application/json', bytes: toBuffer(source) }
              const pages = ['Start', 'Finish'].map((name, i) => ({
                id: 'p' + i,
                name,
                edges: [],
                nodes: [
                  {
                    id: 'one',
                    shape: 'step',
                    text: 'A < B & C',
                    x: 0,
                    y: 0,
                    w: i ? 10000 : 120,
                    h: 50,
                  },
                ],
              }))
              return { type: 'application/json', bytes: toBuffer(JSON.stringify({ pages })) }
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
            if (params.id === WEB_ID && params.path === 'index.html') {
              return { type: 'text/html', bytes: toBuffer(webHtml) }
            }
            if (params.id === WEB_ID && params.path === 'app.js') {
              return { type: 'application/javascript', bytes: toBuffer('console.log("ok")\n') }
            }
            if (params.id === CANVAS_ID && params.path === 'home.html') {
              return {
                type: 'text/html',
                bytes: toBuffer('<!doctype html><html><body><h2>Home Frame</h2></body></html>'),
              }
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
                  ...extraCanvasNotes,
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
              seq: canvasSeq,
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
                  ...extraCanvasNotes,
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
            if (failVersions) throw new Error(SECRET)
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
              if (item.officeFile) item.officeFile = { ...item.officeFile, sync: false }
            }
            return
          }
          case 'artifacts.officeSummary': {
            if (params.path.endsWith('.docx')) {
              return {
                format: 'docx',
                headings: 4,
                tables: 1,
                pictures: 2,
                droppedPictures: 0,
                headers: true,
                comments: 1,
                changes: false,
              }
            }
            return { format: 'csv', rows: 20, columns: 4 }
          }
          case 'artifacts.openOfficeFile': {
            activeItems.set(OFFICE_ID, {
              id: OFFICE_ID,
              title: 'Quarterly Report',
              project: params.projectPath,
              scratch: false,
              sessionId: 'sess-1',
              version: 1,
              pages: 1,
              canvas: false,
              files: 1,
              size: 1024,
              createdAt: 1_700_000_900_000,
              updatedAt: 1_700_000_900_000,
              deletedAt: null,
              type: 'document',
              seen: 1,
              editing: [],
              projectFile: null,
              officeFile: {
                path: params.path,
                format: params.path.endsWith('.docx') ? 'docx' : 'csv',
                sync: params.sync,
                ask: true,
              },
            })
            return { id: OFFICE_ID }
          }
          case 'artifacts.saveBack': {
            const item = activeItems.get(params.id)
            if (!item || !item.officeFile) throw new Error('missing ' + SECRET)
            if (officeSaveBackConflict.active && !params.replace) {
              const err = new Error('conflict')
              err.name = 'PortRequestError'
              err.code = 'conflict'
              throw err
            }
            item.officeFile = {
              ...item.officeFile,
              ...(params.sync !== undefined ? { sync: params.sync } : {}),
              ...(params.ask !== undefined ? { ask: params.ask } : {}),
            }
            return { path: item.officeFile.path }
          }
          case 'artifacts.watch': {
            watchedSet.add(params.id)
            return
          }
          case 'artifacts.unwatch': {
            watchedSet.delete(params.id)
            return
          }
          case 'artifacts.view': {
            viewedPageByArtifact.set(params.id, params.page)
            return
          }
          case 'artifacts.position':
            return positionsByArtifact.get(params.id) ?? null
          case 'artifacts.keepPosition': {
            positionsByArtifact.set(params.id, params.position)
            return
          }
          case 'artifacts.deleteComment': {
            const list = threadsByArtifact.get(params.id) ?? []
            const idx = list.findIndex((t) => t.id === params.threadId)
            if (idx < 0) throw new Error('missing thread')
            list.splice(idx, 1)
            return
          }
          case 'artifacts.deleteCommentMessage': {
            const list = threadsByArtifact.get(params.id) ?? []
            const idx = list.findIndex((t) => t.id === params.threadId)
            if (idx < 0) throw new Error('missing thread')
            const thread = list[idx]
            thread.comments = thread.comments.filter((c) => c.n !== params.commentN)
            if (thread.comments.length === 0) {
              list.splice(idx, 1)
              return null
            }
            return thread
          }
          case 'artifacts.repin': {
            const list = threadsByArtifact.get(params.id) ?? []
            const thread = list.find((t) => t.id === params.threadId)
            if (!thread) throw new Error('missing thread')
            thread.anchor = { ...params.anchor, missing: false }
            return thread
          }
          case 'artifacts.markSent': {
            const list = threadsByArtifact.get(params.id) ?? []
            for (const t of list) {
              if (params.threadIds.includes(t.id)) {
                t.sentAt = 1_700_000_950_000
                t.sentTo = params.sessionId
              }
            }
            return
          }
          case 'artifacts.setParams': {
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing')
            item.version += 1
            if (params.id === WEB_ID && params.values?.accent) {
              webHtml = webHtml.replace('#2563eb', String(params.values.accent))
            }
            return { version: item.version }
          }
          case 'artifacts.editElement': {
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing')
            item.version += 1
            if (params.id === WEB_ID && typeof params.text === 'string') {
              webHtml = webHtml.replace('Dashboard', params.text)
            }
            return { version: item.version }
          }
          case 'artifacts.canvasOps': {
            canvasSeq += 1
            for (const op of params.ops) {
              if (op.op === 'add' && op.object?.type === 'note') {
                const note = { ...op.object }
                delete note.type
                extraCanvasNotes.push(note)
              } else if (op.op === 'remove') {
                const idx = extraCanvasNotes.findIndex((n) => n.id === op.id)
                if (idx >= 0) extraCanvasNotes.splice(idx, 1)
              }
            }
            return { seq: canvasSeq }
          }
          case 'artifacts.canvasConvert': {
            const item = activeItems.get(params.id)
            if (!item) throw new Error('missing')
            const from = item.version
            item.version += 1
            return { version: item.version, from }
          }
          case 'artifacts.runtime': {
            const msg = params.message
            if (msg?.cap === 'content' && msg?.op === 'write') {
              const item = activeItems.get(params.artifactId)
              if (!item) throw new Error('missing')
              if (params.artifactId === DIAGRAM_ID) {
                if (msg.args.baseVersion !== item.version) {
                  return {
                    v: 1,
                    id: msg.id,
                    ok: false,
                    error: { code: 'conflict', message: SECRET },
                  }
                }
                diagramSources.set(item.version + 1, msg.args.text)
              }
              item.version += 1
              return { v: 1, id: msg.id, ok: true, value: { version: item.version } }
            }
            return { v: 1, id: msg?.id ?? 'x', ok: true, value: { ops: ['get'] } }
          }
          case 'artifacts.consent': {
            consentAnswers.push(params)
            return
          }
          case 'artifacts.consents':
            return consentRows
          case 'artifacts.revokeConsent': {
            consentRows = consentRows.filter((r) => r.artifactId !== params.id)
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
            if (ext === 'md' && params.id === DOC_ID && !docOmitImages) {
              return {
                title: item.title,
                files: [
                  { path: 'index.md', bytes: toBuffer('# Doc With Images\n![a](images/a.png)\n') },
                  {
                    path: 'images/a.png',
                    bytes: globalThis.Buffer.from(
                      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=',
                      'base64',
                    ),
                  },
                ],
              }
            }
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
            if (params.permanently) {
              const item = deletedItems.get(params.id)
              if (!item) throw new Error('missing deleted')
              deletedItems.delete(params.id)
              return
            }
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
    [{ action: 'erase', id: DOC_ID }, 'invalid_request'],
    [{ action: 'erase', id: DOC_ID, confirm: false }, 'invalid_request'],
    [{ action: 'file', id: DOC_ID, path: 'index.html' }, 'unsupported_op'],
    [{ action: 'list', extra: true }, 'unexpected_field'],
    [{ action: 'read', id: 'bad-id' }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, version: 0 }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, version: 1.5 }, 'invalid_request'],
    [{ action: 'read', id: DOC_ID, markSeen: 'yes' }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: '   ' }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: 'a'.repeat(121) }, 'invalid_request'],
    [{ action: 'rename', id: DOC_ID, title: 'bad\nline' }, 'invalid_request'],
    [{ action: 'trash', id: DOC_ID, confirm: false }, 'invalid_request'],
    [{ action: 'trash', id: DOC_ID, confirm: true, permanently: true }, 'unexpected_field'],
    [{ action: 'reply', id: DOC_ID, threadId: 'bad', body: 'hi' }, 'invalid_request'],
    [{ action: 'reply', id: DOC_ID, threadId: THREAD_1, body: '   ' }, 'invalid_request'],
    [
      { action: 'reply', id: DOC_ID, threadId: THREAD_1, body: 'x'.repeat(4001) },
      'invalid_request',
    ],
    [{ action: 'resolve', id: DOC_ID, threadId: THREAD_1, resolved: 'yes' }, 'invalid_request'],
    [
      { action: 'restoreVersion', id: DOC_ID, version: 1, baseVersion: 2, confirm: false },
      'invalid_request',
    ],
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
      {
        action: 'saveToProject',
        id: DOC_ID,
        version: 2,
        path: 'docs/spec.md',
        replace: true,
        confirmReplace: false,
      },
      'invalid_request',
    ],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'pdf' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'exe' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 0, format: 'docx' }, 'invalid_request'],
    [{ action: 'export', id: DOC_ID, version: 2, format: 'docx', sheet: 0 }, 'invalid_request'],
    [{ action: 'export', id: SHEET_ID, version: 1, format: 'csv', sheet: -1 }, 'invalid_request'],
    [{ action: 'export', id: SHEET_ID, version: 1, format: 'csv', extra: 1 }, 'unexpected_field'],
    [
      { action: 'stopSync', id: DOC_ID, version: 2, projectFile: 'docs/spec.md', confirm: false },
      'invalid_request',
    ],
    [
      { action: 'officeSummary', projectPath: '/workspace/kettu', path: '../bad.docx' },
      'invalid_path',
    ],
    [
      { action: 'openOfficeFile', projectPath: '/workspace/kettu', path: 'a.txt', sync: true },
      'invalid_path',
    ],
    [{ action: 'view', id: CANVAS_ID, page: 'bad page!' }, 'invalid_request'],
    [
      { action: 'keepPosition', id: DOC_ID, position: { place: { kind: 'bad' }, camera: null } },
      'invalid_request',
    ],
    [{ action: 'deleteComment', id: DOC_ID, threadId: 'bad' }, 'invalid_request'],
    [
      { action: 'deleteCommentMessage', id: DOC_ID, threadId: THREAD_1, commentN: -1 },
      'invalid_request',
    ],
    [{ action: 'markSent', id: DOC_ID, threadIds: [], sessionId: 'sess-1' }, 'invalid_request'],
    [
      { action: 'setParams', id: WEB_ID, baseVersion: 1, path: 'index.html', values: {} },
      'invalid_request',
    ],
    [
      {
        action: 'editElement',
        id: WEB_ID,
        baseVersion: 1,
        path: 'index.html',
        offset: 0,
        style: null,
        text: null,
      },
      'invalid_request',
    ],
    [
      { action: 'canvasOps', id: CANVAS_ID, ops: [], client: 'c1', clientSeq: 1 },
      'invalid_request',
    ],
    [{ action: 'runtime', artifactId: DOC_ID, message: { bad: true } }, 'invalid_request'],
    [{ action: 'consent', requestId: '', allow: true }, 'invalid_request'],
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
  assert.equal(listed.items.length, 7)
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
  assert.equal(webSummary.supported, true)
  assert.deepEqual(listed.hiddenIds, [HIDDEN_ID])
  assert.equal(listed.hiddenCount, 1)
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

  const diagram = assertClean(await service.handle(0, 901, { action: 'read', id: DIAGRAM_ID }))
  assert.equal(diagram.detail.content.kind, 'diagram')
  const [start, finish] = diagram.detail.content.pages
  assert.equal(start.name, 'Start')
  assert.match(start.light, /A &lt; B &amp; C/)
  assert.notEqual(start.dark, start.light)
  assert.match(finish.light, /^<svg [^>]+width="2048"/)
  // Gallery previews read only the requested version and never mark cards as opened.
  calls.length = 0
  for (const theme of ['light', 'dark']) {
    const preview = assertClean(
      await service.handle(0, 904, {
        action: 'prepareCapture',
        id: DIAGRAM_ID,
        version: 1,
        theme,
        locale: 'zh',
        width: 1280,
        height: 800,
      }),
    )
    assert.equal(preview.path, 'diagram.json')
    assert.equal(preview.version, 1)
    assert.equal(preview.versionInfo, undefined)
    assert.equal(preview.versionInfoError, undefined)
    assert.deepEqual([preview.width, preview.height], [1280, 800])
    assert.match(preview.document, /Content-Security-Policy/)
    const firstPage = globalThis.Buffer.from(start[theme]).toString('base64')
    assert.ok(preview.document.includes(`data:image/svg+xml;base64,${firstPage}`))
  }
  assert.deepEqual(
    calls.map(([method]) => method),
    ['artifacts.read', 'artifacts.file', 'artifacts.read', 'artifacts.file'],
  )
  const threadCapture = {
    action: 'prepareCapture',
    id: DOC_ID,
    version: 1,
    thread: true,
    theme: 'light',
    locale: 'en',
  }
  calls.length = 0
  for (const thread of [null, 'true', 1]) {
    await assert.rejects(() => service.handle(0, 920, { ...threadCapture, thread }), {
      code: 'invalid_request',
    })
  }
  assert.equal(calls.length, 0)
  const historical = assertClean(await service.handle(0, 921, threadCapture))
  assert.deepEqual(historical.versionInfo, {
    version: 1,
    createdAt: 1_700_000_000_000,
    byAgent: false,
    note: 'Initial draft',
    size: 512,
  })
  assert.equal(historical.versionInfoError, undefined)
  assert.deepEqual(calls.map(([method]) => method).sort(), [
    'artifacts.file',
    'artifacts.read',
    'artifacts.versions',
  ])
  failVersions = true
  const withoutHistory = assertClean(await service.handle(0, 922, threadCapture))
  failVersions = false
  assert.equal(withoutHistory.versionInfo, undefined)
  assert.equal(withoutHistory.versionInfoError, 'request_failed')
  assert.equal(withoutHistory.document, historical.document)
  const missingVersion = await service.handle(0, 923, { ...threadCapture, version: 999 })
  assert.equal(missingVersion.versionInfo, undefined)
  assert.equal(missingVersion.versionInfoError, 'not_found')
  readVersionOverride = 2
  const actual = await service.handle(0, 924, threadCapture)
  assert.equal(actual.version, 2)
  assert.equal(actual.versionInfo.version, 2)
  assert.equal(actual.versionInfo.note, 'Second revision')
  readVersionOverride = 0
  await assert.rejects(() => service.handle(0, 925, threadCapture), { code: 'request_failed' })
  readVersionOverride = undefined
  for (const format of ['svg', 'mmd']) {
    const request = { action: 'export', id: DIAGRAM_ID, version: 1, format, sheet: 1 }
    const exported = assertClean(await service.handle(0, 902, request))
    assert.equal(exported.status, 'ready')
    assert.equal(exported.extension, format)
    await assert.rejects(() => service.handle(0, 903, { ...request, sheet: 2 }), {
      code: 'invalid_request',
    })
  }
  // Keep the complete diagram when only a single label changes. A stale edit must not win.
  const source = JSON.parse(diagram.detail.content.rawJson)
  source.pages[0].nodes[0].text = 'Renamed node'
  const change = {
    action: 'writeContent',
    id: DIAGRAM_ID,
    baseVersion: 1,
    text: JSON.stringify(source),
  }
  calls.length = 0
  await assert.rejects(() => service.handle(0, 905, { ...change, text: '{"pages":[]}' }), {
    code: 'invalid_entry',
  })
  await assert.rejects(() => service.handle(0, 906, { ...change, id: WEB_ID }), {
    code: 'operation_restricted',
  })
  assert.equal(calls.length, 0)
  const changed = assertClean(await service.handle(0, 907, change))
  assert.equal(changed.version, 2)
  assert.deepEqual(JSON.parse(changed.detail.content.rawJson), source)
  assert.match(changed.detail.content.pages[0].light, /Renamed node/)
  assert.deepEqual(changed.detail.content.pages[1], finish)
  await assert.rejects(() => service.handle(0, 908, change), { code: 'conflict' })
  assert.equal(activeItems.get(DIAGRAM_ID).version, 2)
  diagramSources.set(2, change.text + ' '.repeat(64_000))
  const largeDiagram = assertClean(await service.handle(0, 909, { action: 'read', id: DIAGRAM_ID }))
  assert.equal(largeDiagram.detail.content.kind, 'diagram')
  assert.equal(largeDiagram.detail.content.rawJson, undefined)
  diagramSources.set(2, change.text)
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
  // Document with images exports a multi-file ready_bundle (never drops images silently).
  const multiMd = assertClean(
    await service.handle(0, 192, { action: 'export', id: DOC_ID, version: 3, format: 'md' }),
  )
  assert.equal(multiMd.action, 'export')
  assert.equal(multiMd.status, 'ready_bundle')
  assert.equal(multiMd.suggestedFolder, 'Architecture Spec Final')
  assert.equal(multiMd.files.length, 2)
  assert.equal(multiMd.files[0].path, 'index.md')
  assert.equal(multiMd.files[1].path, 'images/a.png')

  // Web HTML artifact exports as multi-file ready_bundle (index.html + app.js) via format:'html'.
  const webHtmlExport = assertClean(
    await service.handle(0, 1920, { action: 'export', id: WEB_ID, version: 1, format: 'html' }),
  )
  assert.equal(webHtmlExport.action, 'export')
  assert.equal(webHtmlExport.status, 'ready_bundle')
  assert.equal(webHtmlExport.files.length, 2)
  assert.equal(webHtmlExport.files[0].path, 'index.html')
  assert.equal(webHtmlExport.files[1].path, 'app.js')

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

  // 11. Full upstream artifact capabilities: hidden, office, watch/view/position, comment ops, HTML edit/params, canvas ops/convert, runtime/writeContent, consent, erase.
  const hiddenRes = assertClean(await service.handle(0, 301, { action: 'hidden' }))
  assert.deepEqual(hiddenRes.ids, [HIDDEN_ID])
  assert.equal(hiddenRes.count, 1)

  const officeSum = assertClean(
    await service.handle(0, 302, {
      action: 'officeSummary',
      projectPath: '/workspace/kettu',
      path: 'reports/q1.docx',
    }),
  )
  assert.equal(officeSum.summary.format, 'docx')
  assert.equal(officeSum.summary.headings, 4)

  const openedOffice = assertClean(
    await service.handle(0, 303, {
      action: 'openOfficeFile',
      projectPath: '/workspace/kettu',
      path: 'reports/q1.docx',
      sync: false,
    }),
  )
  assert.equal(openedOffice.id, OFFICE_ID)
  assert.equal(
    openedOffice.items.find((i) => i.id === OFFICE_ID)?.officeFile?.path,
    'reports/q1.docx',
  )

  officeSaveBackConflict.active = true
  await assert.rejects(
    () =>
      service.handle(0, 304, {
        action: 'saveBack',
        id: OFFICE_ID,
        version: 1,
        sync: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const savedBack = assertClean(
    await service.handle(0, 305, {
      action: 'saveBack',
      id: OFFICE_ID,
      version: 1,
      sync: true,
      ask: false,
      replace: true,
    }),
  )
  assert.equal(savedBack.path, 'reports/q1.docx')
  assert.equal(savedBack.items.find((i) => i.id === OFFICE_ID)?.officeFile?.sync, true)
  officeSaveBackConflict.active = false

  // Direct stopSync without extra confirm works for officeFile too.
  const stoppedOffice = assertClean(
    await service.handle(0, 306, { action: 'stopSync', id: OFFICE_ID }),
  )
  assert.equal(stoppedOffice.stoppedPath, 'reports/q1.docx')
  assert.equal(stoppedOffice.items.find((i) => i.id === OFFICE_ID)?.officeFile?.sync, false)

  // watch / view / position / keepPosition / unwatch
  assertClean(await service.handle(0, 307, { action: 'watch', id: CANVAS_ID }))
  assert.equal(watchedSet.has(CANVAS_ID), true)
  assertClean(await service.handle(0, 308, { action: 'view', id: CANVAS_ID, page: 'p1' }))
  assert.equal(viewedPageByArtifact.get(CANVAS_ID), 'p1')
  assertClean(
    await service.handle(0, 309, {
      action: 'keepPosition',
      id: SLIDES_ID,
      position: { place: { kind: 'slide', number: 2, slug: null }, camera: null },
    }),
  )
  const posRes = assertClean(await service.handle(0, 310, { action: 'position', id: SLIDES_ID }))
  assert.deepEqual(posRes.position, {
    place: { kind: 'slide', number: 2, slug: null },
    camera: null,
  })
  assertClean(await service.handle(0, 311, { action: 'unwatch', id: CANVAS_ID }))
  assert.equal(watchedSet.has(CANVAS_ID), false)

  // Comment markSent, repin, deleteCommentMessage, deleteComment
  assertClean(
    await service.handle(0, 312, {
      action: 'markSent',
      id: DOC_ID,
      threadIds: [THREAD_1],
      sessionId: 'sess-1',
      sentComments: [{ threadId: THREAD_1, comments: [{ n: 0, createdAt: 1_700_000_110_000 }] }],
    }),
  )
  const repinned = assertClean(
    await service.handle(0, 313, {
      action: 'repin',
      id: DOC_ID,
      threadId: THREAD_1,
      anchor: { offset: 0, tag: 'h1', text: 'Architecture Spec' },
    }),
  )
  assert.equal(repinned.thread.anchorMissing, false)
  const afterDelMsg = assertClean(
    await service.handle(0, 314, {
      action: 'deleteCommentMessage',
      id: DOC_ID,
      threadId: THREAD_1,
      commentN: 0,
    }),
  )
  assert.ok(afterDelMsg.thread !== null)
  const afterDelThread = assertClean(
    await service.handle(0, 315, {
      action: 'deleteComment',
      id: DOC_ID,
      threadId: THREAD_1,
    }),
  )
  assert.equal(afterDelThread.threadId, THREAD_1)

  // Web inspection, setParams, editElement, inspectHtml
  const webInspectRead = assertClean(await service.handle(0, 316, { action: 'read', id: WEB_ID }))
  assert.equal(webInspectRead.detail.content.kind, 'web')
  assert.equal(webInspectRead.detail.content.params.length, 2)
  assert.ok(
    webInspectRead.detail.content.elements.some((el) => el.tag === 'h1' && el.text === 'Dashboard'),
  )
  const h1El = webInspectRead.detail.content.elements.find((el) => el.tag === 'h1')
  const paramSaved = assertClean(
    await service.handle(0, 317, {
      action: 'setParams',
      id: WEB_ID,
      baseVersion: webInspectRead.detail.version,
      path: 'index.html',
      values: { accent: '#ef4444' },
    }),
  )
  assert.equal(paramSaved.version, webInspectRead.detail.version + 1)
  const elEdited = assertClean(
    await service.handle(0, 318, {
      action: 'editElement',
      id: WEB_ID,
      baseVersion: paramSaved.version,
      path: 'index.html',
      offset: h1El.offset,
      style: { color: '#10b981' },
      text: 'Updated Dashboard',
    }),
  )
  assert.equal(elEdited.version, paramSaved.version + 1)
  const inspected = assertClean(
    await service.handle(0, 319, {
      action: 'inspectHtml',
      id: CANVAS_ID,
      version: 1,
      path: 'home.html',
    }),
  )
  assert.deepEqual(inspected.inspection.headings, ['Home Frame'])

  // Canvas live ops & legacy canvasConvert
  const opsRes = assertClean(
    await service.handle(0, 320, {
      action: 'canvasOps',
      id: CANVAS_ID,
      client: 'gpui-test',
      clientSeq: 1,
      ops: [
        {
          op: 'add',
          object: {
            type: 'note',
            id: 'n_gpui_1',
            canvas: 'c1',
            kind: 'sticky',
            color: 'yellow',
            locked: false,
            by: null,
            x: 120,
            y: 140,
            width: 220,
            text: 'Check spacing',
            done: false,
          },
        },
      ],
    }),
  )
  assert.ok(opsRes.seq >= 2)
  assert.ok(opsRes.overview?.notes.some((n) => n.id === 'n_gpui_1'))
  const converted = assertClean(
    await service.handle(0, 321, { action: 'canvasConvert', id: CANVAS_ID }),
  )
  assert.ok(converted.version >= 2)

  // Runtime + writeContent + consents + consent answer + revokeConsent
  const rtRes = assertClean(
    await service.handle(0, 322, {
      action: 'runtime',
      artifactId: WEB_ID,
      message: { v: 1, id: 'm1', kind: 'use', cap: 'db' },
    }),
  )
  assert.equal(rtRes.answer.ok, true)
  const written = assertClean(
    await service.handle(0, 323, {
      action: 'writeContent',
      id: DOC_ID,
      baseVersion: activeItems.get(DOC_ID).version,
      text: '# Edited directly\n\nNew content.',
    }),
  )
  assert.equal(written.action, 'writeContent')
  const consentsBefore = assertClean(await service.handle(0, 324, { action: 'consents' }))
  assert.equal(consentsBefore.rows.length, 1)
  assertClean(await service.handle(0, 325, { action: 'consent', requestId: 'req-1', allow: true }))
  assert.equal(consentAnswers.length, 1)
  const consentsAfter = assertClean(
    await service.handle(0, 326, { action: 'revokeConsent', id: WEB_ID }),
  )
  assert.equal(consentsAfter.rows.length, 0)

  // Permanent erase only works on already-deleted artifacts with confirm: true.
  await assert.rejects(
    () => service.handle(0, 327, { action: 'erase', id: DOC_ID, confirm: true }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const erased = assertClean(
    await service.handle(0, 328, { action: 'erase', id: TRASH_ID, confirm: true }),
  )
  assert.equal(
    erased.deleted.some((i) => i.id === TRASH_ID),
    false,
  )

  // 12. Host events emit sanitized payloads and stop after close().
  emitted.length = 0
  service.receive({ type: 'artifacts.changed' })
  service.receive({ type: 'artifacts.version', id: DOC_ID, version: 3 })
  service.receive({ type: 'artifacts.seen', id: DOC_ID, version: 3 })
  service.receive({ type: 'artifacts.comments', id: DOC_ID })
  service.receive({ type: 'artifacts.syncStopped', id: OFFICE_ID, path: 'reports/q1.docx' })
  service.receive({ type: 'artifacts.writing', id: DOC_ID, writing: null })
  service.receive({
    type: 'artifacts.activity',
    id: CANVAS_ID,
    viewers: 2,
    sessions: [],
    clients: [],
  })
  service.receive({
    type: 'artifacts.consentAsked',
    ask: {
      requestId: 'req-2',
      artifactId: WEB_ID,
      title: 'Prototype',
      project: '/workspace/kettu',
      capability: 'files',
      agent: null,
    },
  })
  service.receive({
    type: 'artifacts.consentSettled',
    requestId: 'req-2',
    artifactId: WEB_ID,
    reload: false,
  })
  service.receive({ type: 'artifacts.consentsChanged' })
  service.receive({ type: 'artifacts.version', id: 'bad-id', version: 1 })
  assert.deepEqual(
    emitted.map((e) => e.event),
    [
      'changed',
      'version',
      'seen',
      'comments',
      'syncStopped',
      'writing',
      'activity',
      'consentAsked',
      'consentSettled',
      'consentsChanged',
    ],
  )

  // Watch before close() verifies close() automatically unwatches.
  assertClean(await service.handle(0, 329, { action: 'watch', id: DOC_ID }))
  assert.equal(watchedSet.has(DOC_ID), true)

  // 13. Import (`artifact:import`) & host importer broker validation.
  const unavailableImport = assertClean(
    await service.handle(0, 330, {
      action: 'import',
      path: '/workspace/kettu/demo.html',
      project: null,
    }),
  )
  assert.deepEqual(unavailableImport, {
    action: 'import',
    status: 'failed',
    reason: 'unavailable',
  })
  await assert.rejects(
    () =>
      service.handle(0, 331, {
        action: 'import',
        path: 'relative/demo.html',
        project: null,
      }),
    { name: 'PreviewError', code: 'invalid_path' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 332, {
        action: 'import',
        path: '/workspace/kettu/../secret.html',
        project: null,
      }),
    { name: 'PreviewError', code: 'invalid_path' },
  )

  const importedId = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C999'
  const importService = new ArtifactsService(
    {
      port: {
        request: async () => {
          throw new Error('no port needed for import')
        },
      },
      emit: () => {},
      project: (raw) => String(raw),
    },
    {
      importPath: async (filePath, project) => {
        if (filePath.endsWith('no-index')) return { failed: 'no_index' }
        if (filePath.endsWith('too-many')) return { failed: 'too_many' }
        if (filePath.endsWith('bad-name')) return { failed: 'bad_name' }
        if (filePath.endsWith('bogus')) return { failed: 'not_a_real_code' }
        assert.equal(filePath, '/workspace/kettu/report.html')
        assert.equal(project, '/workspace/kettu')
        return { id: importedId }
      },
    },
  )
  assert.deepEqual(
    await importService.handle(0, 1, {
      action: 'import',
      path: '/workspace/kettu/report.html',
      project: '/workspace/kettu',
    }),
    { action: 'import', status: 'imported', id: importedId },
  )
  assert.deepEqual(
    await importService.handle(0, 2, {
      action: 'import',
      path: '/workspace/kettu/no-index',
      project: null,
    }),
    { action: 'import', status: 'failed', reason: 'no_index' },
  )
  assert.deepEqual(
    await importService.handle(0, 3, {
      action: 'import',
      path: '/workspace/kettu/too-many',
      project: null,
    }),
    { action: 'import', status: 'failed', reason: 'too_many' },
  )
  assert.deepEqual(
    await importService.handle(0, 4, {
      action: 'import',
      path: '/workspace/kettu/bad-name',
      project: null,
    }),
    { action: 'import', status: 'failed', reason: 'bad_name' },
  )
  assert.deepEqual(
    await importService.handle(0, 5, {
      action: 'import',
      path: '/workspace/kettu/bogus',
      project: null,
    }),
    { action: 'import', status: 'failed', reason: 'unavailable' },
  )
  await importService.close()

  // Closing ArtifactsService aborts an in-flight import cleanly via AbortSignal.
  let abortedImport = false
  const closingImportService = new ArtifactsService(
    {
      port: { request: async () => ({}) },
      emit: () => {},
      project: (raw) => String(raw),
    },
    {
      importPath: (_filePath, _project, options) =>
        new Promise((resolve) => {
          options?.signal?.addEventListener(
            'abort',
            () => {
              abortedImport = true
              resolve({ failed: 'unavailable' })
            },
            { once: true },
          )
        }),
    },
  )
  const pendingImportClose = closingImportService.handle(0, 1, {
    action: 'import',
    path: '/workspace/kettu/slow.html',
    project: null,
  })
  await new Promise((r) => setTimeout(r, 10))
  await closingImportService.close()
  assert.equal(abortedImport, true)
  assert.deepEqual(await pendingImportClose, {
    action: 'import',
    status: 'failed',
    reason: 'unavailable',
  })

  // Remote workspace blocks local disk import, while remote read/export/prepareCapture stay available.
  const remoteImportService = new ArtifactsService(
    {
      port: {
        request: async (method, params) => {
          if (method === 'artifacts.list') {
            if (params?.deleted) return []
            return [
              {
                id: WEB_ID,
                title: 'Remote App',
                version: 1,
                type: null,
                project: '/remote/proj',
                updatedAt: 1000,
                createdAt: 1000,
                deletedAt: null,
                unseen: false,
                editing: false,
                comments: 0,
                openComments: 0,
              },
            ]
          }
          if (method === 'artifacts.hidden') return []
          if (method === 'artifacts.read' && params.id === WEB_ID) {
            return {
              id: WEB_ID,
              title: 'Remote App',
              version: 1,
              html: '<!doctype html><html><body><h1>Remote</h1></body></html>',
              files: [{ path: 'index.html', size: 58, type: 'text/html' }],
            }
          }
          return {}
        },
      },
      emit: () => {},
      remoteWorkspace: true,
    },
    { importPath: async () => ({ id: importedId }) },
  )
  await assert.rejects(
    () =>
      remoteImportService.handle(0, 1, {
        action: 'import',
        path: '/workspace/kettu/report.html',
        project: null,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  const remoteCapture = await remoteImportService.handle(0, 2, {
    action: 'prepareCapture',
    id: WEB_ID,
    version: 1,
    theme: 'light',
    locale: 'en',
  })
  assert.equal(remoteCapture.action, 'prepareCapture')
  assert.ok(remoteCapture.document.includes('Remote'))
  const remoteExport = await remoteImportService.handle(0, 3, {
    action: 'export',
    id: WEB_ID,
    version: 1,
    format: 'html',
  })
  assert.equal(remoteExport.status, 'ready')
  await remoteImportService.close()

  await service.close()
  assert.equal(watchedSet.has(DOC_ID), false)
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

  // Verify createHostArtifactImporter broker handshake, failure mapping, abort, sync throw, and close().
  const sentImports = []
  const broker = module.createHostArtifactImporter({
    artifactImport: async (requestId, file, project) => {
      sentImports.push({ requestId, file, project })
      if (file.endsWith('sync-throw.html')) {
        throw new Error('host disconnected')
      }
      if (file.endsWith('no-index')) {
        queueMicrotask(() => {
          broker.handleHostMessage({
            type: 'host:artifact-import',
            requestId,
            result: { failed: 'no_index' },
          })
        })
        return
      }
      if (file.endsWith('hang.html')) {
        return
      }
      queueMicrotask(() => {
        broker.handleHostMessage({
          type: 'host:artifact-import',
          requestId,
          result: { id: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C777' },
        })
      })
    },
  })
  const brokerRes = await broker.importPath('/workspace/kettu/index.html', null)
  assert.deepEqual(brokerRes, { id: 'art_01J9Z3K4V5W6X7Y8Z9A0B1C777' })
  assert.deepEqual(await broker.importPath('/workspace/kettu/no-index', null), {
    failed: 'no_index',
  })
  assert.deepEqual(await broker.importPath('/workspace/kettu/sync-throw.html', null), {
    failed: 'unavailable',
  })
  const abortCtrl = new AbortController()
  const abortedBrokerCall = broker.importPath('/workspace/kettu/hang.html', null, {
    signal: abortCtrl.signal,
  })
  abortCtrl.abort()
  assert.deepEqual(await abortedBrokerCall, { failed: 'unavailable' })

  const inflightBeforeClose = broker.importPath('/workspace/kettu/hang.html', null)
  broker.close()
  assert.deepEqual(await inflightBeforeClose, { failed: 'unavailable' })
  assert.deepEqual(await broker.importPath('/workspace/kettu/after-close.html', null), {
    failed: 'unavailable',
  })
  assert.equal(sentImports.length, 5)
  console.log('Live artifacts checks passed.')
}
