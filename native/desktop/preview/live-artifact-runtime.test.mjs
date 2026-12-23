// Standalone unit & integration tests for `LiveArtifactRuntime` and its `ArtifactsService` bridge.
// Run directly with `node native/desktop/preview/live-artifact-runtime.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const ART_ID = 'art_01J9Z3K4V5W6X7Y8Z9A0B1C2D3'

function createFakeHost(onMessage) {
  const calls = []
  const cancels = []
  let onEmit = null
  const host = {
    calls,
    cancels,
    setEmitter(fn) {
      onEmit = fn
    },
    emitAnswer(requestId, answer) {
      onEmit?.({ type: 'host:artifact-runtime-answer', requestId, answer })
    },
    artifactRuntime(requestId, artifactId, message) {
      calls.push({ requestId, artifactId, message })
      onMessage?.({ requestId, artifactId, message, emitAnswer: host.emitAnswer })
    },
    artifactRuntimeCancel(requestId) {
      cancels.push(requestId)
    },
  }
  return host
}

async function run() {
  const { runnerImport } = await import('vite')
  const resolveCfg = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const { module: rtMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-artifact-runtime.ts'),
    resolveCfg,
  )
  const { module: svcMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-artifacts.ts'),
    resolveCfg,
  )

  const { LiveArtifactRuntime } = rtMod
  const { ArtifactsService } = svcMod

  // 1. Default zero-argument construction and HostToMain filtering.
  const runtime = new LiveArtifactRuntime()
  assert.equal(runtime.pendingCount, 0)
  assert.equal(runtime.handle({ type: 'host:granted', requestId: 1 }), false)
  // Unknown runtime answer is consumed safely (returns true) without throwing.
  assert.equal(
    runtime.handle({
      type: 'host:artifact-runtime-answer',
      requestId: 999,
      answer: { v: 1, id: 'x', ok: true, value: null },
    }),
    true,
  )

  // 2. Single-answer `use` / `call` request round-trip.
  const host1 = createFakeHost(({ requestId, message, emitAnswer }) => {
    if (message.kind === 'use') {
      queueMicrotask(() =>
        emitAnswer(requestId, { v: 1, id: message.id, ok: true, value: { ops: ['write'] } }),
      )
    }
  })
  host1.setEmitter((msg) => assert.equal(runtime.handle(msg), true))

  const useAns = await runtime.request(host1, ART_ID, {
    v: 1,
    id: 'm1',
    kind: 'use',
    cap: 'content',
  })
  assert.deepEqual(useAns, { v: 1, id: 'm1', ok: true, value: { ops: ['write'] } })
  assert.equal(runtime.pendingCount, 0)
  assert.equal(host1.calls.length, 1)

  // 3. Streaming events + terminal `{ done: true }` + late duplicate answers ignored.
  const hostStream = createFakeHost(({ requestId, message, emitAnswer }) => {
    queueMicrotask(() => {
      emitAnswer(requestId, { v: 1, id: message.id, event: { chunk: 'hello' } })
      emitAnswer(requestId, { v: 1, id: message.id, event: { chunk: ' world' } })
      emitAnswer(requestId, { v: 1, id: message.id, done: true })
      // Late answer after terminal must be ignored.
      emitAnswer(requestId, { v: 1, id: message.id, event: { chunk: 'late' } })
    })
  })
  hostStream.setEmitter((msg) => runtime.handle(msg))

  const events = []
  const streamEnd = await runtime.request(
    hostStream,
    ART_ID,
    { v: 1, id: 's1', kind: 'stream', cap: 'sample', op: 'ask', args: { prompt: 'hi' } },
    (ev) => events.push(ev),
  )
  assert.deepEqual(streamEnd, { v: 1, id: 's1', done: true })
  assert.deepEqual(events, [
    { v: 1, id: 's1', event: { chunk: 'hello' } },
    { v: 1, id: 's1', event: { chunk: ' world' } },
  ])
  assert.equal(runtime.pendingCount, 0)

  // 4. Malformed answer from host fails cleanly and cancels stream on host.
  const hostBad = createFakeHost(({ requestId, emitAnswer }) => {
    queueMicrotask(() => emitAnswer(requestId, { bogus: true }))
  })
  hostBad.setEmitter((msg) => runtime.handle(msg))
  const badAns = await runtime.request(hostBad, ART_ID, {
    v: 1,
    id: 'b1',
    kind: 'call',
    cap: 'db',
    op: 'get',
    args: null,
  })
  assert.equal(badAns.ok, false)
  assert.equal(badAns.id, 'b1')
  assert.equal(badAns.error.code, 'failed')
  assert.equal(hostBad.cancels.length, 1)

  // 5. Cancellation via `kind: 'cancel'` runtime message and via AbortSignal.
  const hostCancel = createFakeHost()
  hostCancel.setEmitter((msg) => runtime.handle(msg))

  const openStreamP = runtime.request(hostCancel, ART_ID, {
    v: 1,
    id: 's-cancel',
    kind: 'stream',
    cap: 'sample',
    op: 'ask',
    args: {},
  })
  assert.equal(runtime.pendingCount, 1)
  const cancelRes = await runtime.request(hostCancel, ART_ID, {
    v: 1,
    id: 's-cancel',
    kind: 'cancel',
  })
  assert.deepEqual(cancelRes, { v: 1, id: 's-cancel', done: true })
  const cancelledStream = await openStreamP
  assert.equal(cancelledStream.ok, false)
  assert.equal(cancelledStream.error.code, 'failed')
  assert.equal(hostCancel.cancels.length, 1)
  assert.equal(runtime.pendingCount, 0)

  const ac = new globalThis.AbortController()
  const abortedP = runtime.request(
    hostCancel,
    ART_ID,
    { v: 1, id: 'c-abort', kind: 'call', cap: 'files', op: 'list', args: {} },
    undefined,
    { signal: ac.signal },
  )
  ac.abort()
  const abortedAns = await abortedP
  assert.equal(abortedAns.ok, false)
  assert.equal(abortedAns.id, 'c-abort')
  assert.equal(hostCancel.cancels.length, 2)
  assert.equal(runtime.pendingCount, 0)

  // 6. Host switching cancels and settles all pending requests on the previous host.
  const hostOld = createFakeHost()
  const hostNew = createFakeHost(({ requestId, message, emitAnswer }) => {
    queueMicrotask(() => emitAnswer(requestId, { v: 1, id: message.id, ok: true, value: 'fresh' }))
  })
  hostNew.setEmitter((msg) => runtime.handle(msg))

  const oldPending = runtime.request(hostOld, ART_ID, {
    v: 1,
    id: 'old-1',
    kind: 'call',
    cap: 'db',
    op: 'get',
    args: {},
  })
  assert.equal(runtime.pendingCount, 1)
  const newAns = await runtime.request(hostNew, ART_ID, {
    v: 1,
    id: 'new-1',
    kind: 'call',
    cap: 'db',
    op: 'get',
    args: {},
  })
  const oldAns = await oldPending
  assert.equal(oldAns.ok, false)
  assert.equal(oldAns.error.code, 'failed')
  assert.equal(hostOld.cancels.length, 1)
  assert.deepEqual(newAns, { v: 1, id: 'new-1', ok: true, value: 'fresh' })
  assert.equal(runtime.pendingCount, 0)

  // 7. Timeout: call timeout cancels on host; stream events reset idle timeout.
  const fastRuntime = new LiveArtifactRuntime({ callTimeoutMs: 40, streamIdleTimeoutMs: 60 })
  const hostSlow = createFakeHost()
  const timedOut = await fastRuntime.request(hostSlow, ART_ID, {
    v: 1,
    id: 't1',
    kind: 'call',
    cap: 'db',
    op: 'slow',
    args: {},
  })
  assert.equal(timedOut.ok, false)
  assert.equal(timedOut.error.code, 'failed')
  assert.match(timedOut.error.message, /timed out/i)
  assert.equal(hostSlow.cancels.length, 1)

  const hostHeartbeat = createFakeHost(({ requestId, message, emitAnswer }) => {
    globalThis.setTimeout(
      () => emitAnswer(requestId, { v: 1, id: message.id, event: { tick: 1 } }),
      30,
    )
    globalThis.setTimeout(
      () => emitAnswer(requestId, { v: 1, id: message.id, event: { tick: 2 } }),
      65,
    )
    globalThis.setTimeout(() => emitAnswer(requestId, { v: 1, id: message.id, done: true }), 95)
  })
  hostHeartbeat.setEmitter((msg) => fastRuntime.handle(msg))
  const ticks = []
  const hbDone = await fastRuntime.request(
    hostHeartbeat,
    ART_ID,
    { v: 1, id: 'hb1', kind: 'stream', cap: 'sample', op: 'ask', args: {} },
    (ev) => ticks.push(ev),
  )
  assert.deepEqual(hbDone, { v: 1, id: 'hb1', done: true })
  assert.equal(ticks.length, 2)

  // 8. Synchronous throw from host.artifactRuntime settles cleanly without leaking pending state.
  const hostThrow = {
    artifactRuntime() {
      throw new Error('host crashed')
    },
    artifactRuntimeCancel() {},
  }
  const throwAns = await fastRuntime.request(hostThrow, ART_ID, {
    v: 1,
    id: 'th1',
    kind: 'call',
    cap: 'db',
    op: 'get',
    args: {},
  })
  assert.equal(throwAns.ok, false)
  assert.equal(fastRuntime.pendingCount, 0)

  // 9. close() cancels and resolves every pending request cleanly and is idempotent.
  const hostHang = createFakeHost()
  const hang1 = fastRuntime.request(hostHang, ART_ID, {
    v: 1,
    id: 'h1',
    kind: 'call',
    cap: 'db',
    op: 'get',
    args: {},
  })
  const hang2 = fastRuntime.request(hostHang, ART_ID, {
    v: 1,
    id: 'h2',
    kind: 'stream',
    cap: 'sample',
    op: 'ask',
    args: {},
  })
  assert.equal(fastRuntime.pendingCount, 2)
  fastRuntime.close()
  fastRuntime.close()
  const [h1, h2] = await Promise.all([hang1, hang2])
  assert.equal(h1.ok, false)
  assert.equal(h2.ok, false)
  assert.equal(hostHang.cancels.length, 2)
  assert.equal(fastRuntime.pendingCount, 0)

  // 10. End-to-end integration with ArtifactsService (local writeContent + runtime streaming).
  const bridge = new LiveArtifactRuntime()
  const emitted = []
  const localHost = createFakeHost(({ requestId, message, emitAnswer }) => {
    if (message.kind === 'stream') {
      queueMicrotask(() => {
        emitAnswer(requestId, { v: 1, id: message.id, event: { delta: 'ok' } })
        emitAnswer(requestId, { v: 1, id: message.id, done: true })
      })
      return
    }
    if (message.kind === 'call' && message.cap === 'content' && message.op === 'write') {
      queueMicrotask(() =>
        emitAnswer(requestId, { v: 1, id: message.id, ok: true, value: { version: 2 } }),
      )
    }
  })
  localHost.setEmitter((msg) => bridge.handle(msg))

  let currentVersion = 1
  let currentMd = '# v1'
  const service = new ArtifactsService(
    {
      port: {
        request: async (method, params) => {
          if (method === 'artifacts.runtime') {
            throw new Error('Local port must NOT be called when runtimeRequest is wired')
          }
          if (method === 'artifacts.list') {
            if (params?.deleted) return []
            return [
              {
                id: ART_ID,
                title: 'Doc',
                type: 'document',
                project: '/repo/kettu',
                projectName: 'kettu',
                sessionId: 'sess-1',
                sessionTitle: 'Edit',
                version: currentVersion,
                size: currentMd.length,
                updatedAt: 2000,
                deletedAt: null,
                unseen: false,
                editing: false,
              },
            ]
          }
          if (method === 'artifacts.hidden') return []
          if (method === 'artifacts.read') {
            return {
              id: ART_ID,
              version: currentVersion,
              html: '',
              type: { name: 'document', format: 1 },
              files: [{ path: 'document.md', size: currentMd.length, type: 'text/markdown' }],
            }
          }
          if (method === 'artifacts.file') {
            const bytes = new globalThis.TextEncoder().encode(currentMd)
            return {
              type: 'text/markdown',
              bytes: bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength),
            }
          }
          if (method === 'artifacts.versions') return []
          if (method === 'artifacts.comments') return []
          if (method === 'artifacts.changes') return null
          if (method === 'artifacts.position') return null
          throw new Error(`Unexpected RPC: ${method}`)
        },
      },
      emit: (_id, data) => emitted.push(data),
    },
    {
      runtimeRequest: (artifactId, message, emit, opts) =>
        bridge.request(localHost, artifactId, message, emit, opts),
    },
  )

  await service.handle(0, 1, { action: 'list' })
  currentVersion = 2
  currentMd = '# v2 edited locally'
  const written = await service.handle(0, 2, {
    action: 'writeContent',
    id: ART_ID,
    baseVersion: 1,
    text: '# v2 edited locally',
  })
  assert.equal(written.action, 'writeContent')
  assert.equal(written.version, 2)

  const streamRes = await service.handle(0, 3, {
    action: 'runtime',
    artifactId: ART_ID,
    stream: 'str-1',
    message: { v: 1, id: 'r1', kind: 'stream', cap: 'sample', op: 'ask', args: { q: 'hi' } },
  })
  assert.deepEqual(streamRes.answer, { v: 1, id: 'r1', done: true })
  assert.deepEqual(emitted, [
    { event: 'runtime', stream: 'str-1', answer: { v: 1, id: 'r1', event: { delta: 'ok' } } },
  ])

  await service.close()
  bridge.close()
  console.log('Live artifact runtime checks passed.')
}

await run()
