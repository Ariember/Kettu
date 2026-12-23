// Isolated unit tests for SideChannel override forwarding and sideChat projection.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makeSession(overrides = {}) {
  return {
    id: 'sess-side-1',
    projectPath: '/workspace/demo',
    agentId: 'codex',
    title: 'Main session',
    status: 'ready',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_001_000,
    turnStartedAt: null,
    suggestion: null,
    config: [],
    commands: [],
    usage: null,
    context: null,
    lastRequest: null,
    origin: 'user',
    parentId: null,
    subagent: null,
    queue: [],
    queuePaused: false,
    sideChat: {
      route: 'codex',
      answerAgent: null,
      canSteer: true,
      entries: [],
      queue: [],
    },
    ...overrides,
  }
}

export async function verifySideOverrides(sideMod, protoMod) {
  const { SideChannel, displaySideChat, SIDE_IMAGE_LIMIT } = sideMod
  const TINY_PNG_B64 =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+X2dIAAAAASUVORK5CYII='
  const TINY_THUMB = `data:image/png;base64,${TINY_PNG_B64}`
  const VALID_BLOB = 'a'.repeat(64)

  // 1. displaySideChat projects model/effort/fast when present and omits them when absent.
  const projected = displaySideChat(
    makeSession({
      sideChat: {
        route: 'codex',
        answerAgent: null,
        canSteer: true,
        entries: [
          {
            id: 'e-1',
            question: 'Check latency',
            quote: null,
            agentId: 'claude-code',
            model: 'claude-sonnet-4-6',
            effort: 'high',
            fast: true,
            route: 'hidden',
            status: 'answered',
            answer: 'Looks good.',
            steps: [],
            saw: null,
            error: null,
            askedAt: 1000,
            answeredAt: 2200,
          },
          {
            id: 'e-2',
            question: 'Plain follow-up',
            quote: null,
            agentId: 'codex',
            model: null,
            effort: null,
            fast: null,
            route: 'codex',
            status: 'answered',
            answer: 'Done.',
            steps: [],
            saw: null,
            error: null,
            askedAt: 2300,
            answeredAt: 2500,
          },
        ],
        queue: [
          {
            id: 'q-1',
            question: 'Queued override',
            quote: null,
            agentId: 'claude-code',
            model: 'claude-opus-4-6',
            effort: 'medium',
            fast: false,
            queuedAt: 2600,
          },
        ],
      },
    }),
    true,
  )
  assert.equal(projected.entries.length, 2)
  assert.equal(projected.entries[0].agentId, 'claude-code')
  assert.equal(projected.entries[0].model, 'claude-sonnet-4-6')
  assert.equal(projected.entries[0].effort, 'high')
  assert.equal(projected.entries[0].fast, true)
  assert.equal('model' in projected.entries[1], false)
  assert.equal('effort' in projected.entries[1], false)
  assert.equal('fast' in projected.entries[1], false)
  assert.equal(projected.queue.length, 1)
  assert.equal(projected.queue[0].model, 'claude-opus-4-6')
  assert.equal(projected.queue[0].effort, 'medium')
  assert.equal(projected.queue[0].fast, false)

  // 2. Live SideChannel forwards model/effort/fast/mode on own-agent and cross-agent asks.
  const calls = []
  const port = {
    async request(method, params) {
      calls.push([method, params])
      if (method === 'sessions.sideAgents') {
        return { agents: [{ agentId: 'claude-code', name: 'Claude Code' }] }
      }
      if (method === 'sessions.sideAsk') return { outcome: 'started' }
      throw new Error(`unexpected method ${method}`)
    },
  }
  const liveSession = makeSession()
  const liveChannel = new SideChannel(true)
  liveChannel.changed(liveSession, true)

  const okOwn = await liveChannel.dispatch(
    port,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 1,
      question: 'Steer with overrides',
      model: 'gpt-5.4',
      effort: 'xhigh',
      fast: true,
      mode: 'steer',
    },
    () => liveSession,
    () => true,
  )
  assert.equal(okOwn, true)
  assert.deepEqual(calls.at(-1), [
    'sessions.sideAsk',
    {
      sessionId: 'sess-side-1',
      question: 'Steer with overrides',
      model: 'gpt-5.4',
      effort: 'xhigh',
      fast: true,
      mode: 'steer',
    },
  ])

  const okCross = await liveChannel.dispatch(
    port,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 2,
      question: 'Ask Claude with overrides',
      agent: 'claude-code',
      model: 'claude-sonnet-4-6',
      effort: 'high',
      fast: false,
      mode: 'queue',
    },
    () => liveSession,
    () => true,
  )
  assert.equal(okCross, true)
  assert.deepEqual(calls.at(-1), [
    'sessions.sideAsk',
    {
      sessionId: 'sess-side-1',
      question: 'Ask Claude with overrides',
      agentId: 'claude-code',
      model: 'claude-sonnet-4-6',
      effort: 'high',
      fast: false,
      mode: 'queue',
    },
  ])

  // 3. Invalid override fields are rejected before calling sessions.sideAsk.
  const callsBeforeBad = calls.length
  for (const [token, bad] of [
    [3, { model: '   ' }],
    [4, { model: 'bad\nmodel' }],
    [5, { effort: '' }],
    [6, { fast: 'yes' }],
    [7, { mode: 'replace' }],
  ]) {
    const res = await liveChannel.dispatch(
      port,
      { v: 1, op: 'sideask', id: 0, token, question: 'Invalid', ...bad },
      () => liveSession,
      () => true,
    )
    assert.equal(res, false)
  }
  assert.equal(calls.length, callsBeforeBad)

  // 4. Non-live (test-host) channel forwards model/effort/fast/mode while still rejecting cross-agent.
  const fakeSession = makeSession({
    id: 'sess-fake-1',
    agentId: 'fake-agent',
    sideChat: { route: 'fork', answerAgent: null, entries: [], queue: [] },
  })
  const fakeChannel = new SideChannel(false)
  fakeChannel.changed(fakeSession, true)

  const okFake = await fakeChannel.dispatch(
    port,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 10,
      question: 'Fake override',
      model: 'fake-fast',
      effort: 'low',
      fast: true,
      mode: 'queue',
    },
    () => fakeSession,
    () => true,
  )
  assert.equal(okFake, true)
  assert.deepEqual(calls.at(-1), [
    'sessions.sideAsk',
    {
      sessionId: 'sess-fake-1',
      question: 'Fake override',
      model: 'fake-fast',
      effort: 'low',
      fast: true,
      mode: 'queue',
    },
  ])

  const badFakeAgent = await fakeChannel.dispatch(
    port,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 11,
      question: 'Cross agent not allowed in fake mode',
      agent: 'claude-code',
    },
    () => fakeSession,
    () => true,
  )
  assert.equal(badFakeAgent, false)

  // 5. displaySideChat projects images on entries, steers, and queue while dropping invalid items.
  const withImages = displaySideChat(
    makeSession({
      sideChat: {
        route: 'codex',
        answerAgent: null,
        canSteer: true,
        entries: [
          {
            id: 'e-img-1',
            question: '',
            quote: null,
            images: [
              {
                id: 'img-1',
                name: 'bug.png',
                mimeType: 'image/png',
                size: 68,
                thumb: TINY_THUMB,
                blob: VALID_BLOB,
              },
              {
                id: 'img-bad-blob',
                name: 'bad.png',
                mimeType: 'image/png',
                size: 10,
                thumb: null,
                blob: 'not-a-sha256',
              },
              {
                id: 'img-bad-mime',
                name: 'bad.svg',
                mimeType: 'image/svg+xml',
                size: 10,
                thumb: null,
                blob: VALID_BLOB,
              },
            ],
            agentId: 'codex',
            route: 'codex',
            status: 'answered',
            answer: 'Saw the screenshot.',
            steps: [],
            steers: [
              {
                id: 'st-1',
                question: 'Check corner',
                quote: null,
                images: [
                  {
                    id: 'img-steer',
                    name: 'corner.png',
                    mimeType: 'image/png',
                    size: 68,
                    thumb: 'javascript:alert(1)',
                    blob: VALID_BLOB,
                  },
                ],
                at: 2000,
              },
            ],
            saw: null,
            error: null,
            askedAt: 1000,
            answeredAt: 2200,
          },
        ],
        queue: [
          {
            id: 'q-img-1',
            question: '',
            quote: null,
            images: [
              {
                id: 'img-q',
                name: 'queued.png',
                mimeType: 'image/png',
                size: 68,
                thumb: TINY_THUMB,
                blob: VALID_BLOB,
              },
            ],
            queuedAt: 2400,
          },
        ],
      },
    }),
    true,
  )
  assert.equal(withImages.entries[0].images.length, 1)
  assert.equal(withImages.entries[0].images[0].blob, VALID_BLOB)
  assert.equal(withImages.entries[0].images[0].thumb, TINY_THUMB)
  assert.equal(withImages.entries[0].steers.length, 1)
  assert.equal(withImages.entries[0].steers[0].images[0].thumb, null)
  assert.equal(withImages.queue[0].images.length, 1)
  assert.equal(withImages.queue[0].images[0].name, 'queued.png')

  // 6. Live SideChannel sends image-only base64 asks, blob-ref retries, accepts 'steered', and rejects bad images.
  const imgCalls = []
  let nextOutcome = 'started'
  const imgPort = {
    async request(method, params) {
      imgCalls.push([method, params])
      if (method === 'sessions.sideAsk') return { outcome: nextOutcome }
      throw new Error(`unexpected method ${method}`)
    },
  }
  const imgChannel = new SideChannel(true)
  imgChannel.changed(liveSession, true)

  const okImageOnly = await imgChannel.dispatch(
    imgPort,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 20,
      question: '',
      images: [{ mimeType: 'image/png', data: TINY_PNG_B64, name: 'shot.png', thumb: TINY_THUMB }],
    },
    () => liveSession,
    () => true,
  )
  assert.equal(okImageOnly, true)
  assert.deepEqual(imgCalls.at(-1), [
    'sessions.sideAsk',
    {
      sessionId: 'sess-side-1',
      question: '',
      images: [{ mimeType: 'image/png', data: TINY_PNG_B64, name: 'shot.png', thumb: TINY_THUMB }],
    },
  ])

  nextOutcome = 'steered'
  const okSteerBlob = await imgChannel.dispatch(
    imgPort,
    {
      v: 1,
      op: 'sideask',
      id: 0,
      token: 21,
      question: 'Follow-up on blob',
      mode: 'steer',
      images: [{ blob: VALID_BLOB, mimeType: 'image/png', name: 'shot.png', thumb: TINY_THUMB }],
    },
    () => liveSession,
    () => true,
  )
  assert.equal(okSteerBlob, true)
  assert.deepEqual(imgCalls.at(-1), [
    'sessions.sideAsk',
    {
      sessionId: 'sess-side-1',
      question: 'Follow-up on blob',
      mode: 'steer',
      images: [{ blob: VALID_BLOB, mimeType: 'image/png', name: 'shot.png', thumb: TINY_THUMB }],
    },
  ])

  const beforeBadImgCalls = imgCalls.length
  const overLimitImages = Array.from({ length: SIDE_IMAGE_LIMIT + 1 }, () => ({
    blob: VALID_BLOB,
    mimeType: 'image/png',
  }))
  for (const [token, badReq] of [
    [22, { question: '', images: [] }],
    [23, { question: 'too many', images: overLimitImages }],
    [24, { question: 'svg', images: [{ mimeType: 'image/svg+xml', data: TINY_PNG_B64 }] }],
    [
      25,
      {
        question: 'both',
        images: [{ mimeType: 'image/png', data: TINY_PNG_B64, blob: VALID_BLOB }],
      },
    ],
    [26, { question: 'bad blob', images: [{ mimeType: 'image/png', blob: 'abc' }] }],
  ]) {
    const ok = await imgChannel.dispatch(
      imgPort,
      { v: 1, op: 'sideask', id: 0, token, ...badReq },
      () => liveSession,
      () => true,
    )
    assert.equal(ok, false)
  }
  assert.equal(imgCalls.length, beforeBadImgCalls)

  // 7. protocol.ts parseAdapterObject validates sideask images and allows blank question with images.
  if (protoMod?.parseAdapterObject) {
    const parsedOk = protoMod.parseAdapterObject(
      {
        v: 1,
        op: 'sideask',
        id: 0,
        token: 30,
        question: '',
        images: [
          { mimeType: 'image/png', data: TINY_PNG_B64, name: 'clip.png', thumb: TINY_THUMB },
        ],
      },
      true,
    )
    assert.equal(parsedOk.ok, true)
    assert.equal(parsedOk.request.images.length, 1)
    assert.equal(parsedOk.request.question, '')

    const parsedEmpty = protoMod.parseAdapterObject(
      { v: 1, op: 'sideask', id: 0, token: 31, question: '   ' },
      true,
    )
    assert.equal(parsedEmpty.ok, false)
    assert.equal(parsedEmpty.error, 'empty_text')

    const parsedBadField = protoMod.parseAdapterObject(
      {
        v: 1,
        op: 'sideask',
        id: 0,
        token: 32,
        question: 'hi',
        images: [{ mimeType: 'image/png', data: TINY_PNG_B64, extra: 1 }],
      },
      true,
    )
    assert.equal(parsedBadField.ok, false)
    assert.equal(parsedBadField.error, 'invalid_request')
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [side, proto] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'side.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifySideOverrides(side.module, proto.module)
  console.log('Side overrides and images checks passed.')
}
