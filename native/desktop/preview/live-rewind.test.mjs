// Run alone with `node native/desktop/preview/live-rewind.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import path from 'node:path'

const SECRET = 'sk-rewind-canary-1234567890'
const ABS_PROJECT = 'C:\\Users\\Alice\\PrivateRepo\\secret-app'

function hex64(seed) {
  return createHash('sha256').update(seed).digest('hex')
}

function makePortError(PortRequestError, error) {
  if (PortRequestError) return new PortRequestError(error)
  const err = new Error(error.message)
  err.name = 'PortRequestError'
  err.code = error.code
  err.data = error.data
  return err
}

function makeSessionView(overrides = {}) {
  return {
    id: 'sess-live-rewind-1',
    agentId: 'claude',
    projectPath: ABS_PROJECT,
    acpSessionId: 'acp-1',
    status: 'ready',
    title: 'Rewind test',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: null,
    turnStartUsed: null,
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_001_000,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
    rewound: null,
    noRewind: false,
    interrupted: null,
    ...overrides,
  }
}

function makeUserEntry(overrides = {}) {
  return {
    kind: 'user',
    id: 'entry-user-1',
    content: [{ type: 'text', text: 'Fix the parser edge case' }],
    ...overrides,
  }
}

export async function verifyLiveRewind(RewindService, PortRequestError) {
  const sessionId = 'sess-live-rewind-1'
  const anchorA = hex64('user-anchor-a')
  const anchorB = hex64('user-anchor-b')

  // 1. Missing rewindTarget hook rejects inspect & rewind without touching host, while status works.
  const noTargetCalls = []
  const noTargetService = new RewindService({
    port: {
      async request(method) {
        noTargetCalls.push(method)
        throw new Error('must not call host')
      },
    },
    session: () => sessionId,
    listed: () => true,
    sessionDirectory: { get: () => ({ id: sessionId, archivedAt: null, child: false }) },
    recoverySession: () => makeSessionView({ rewound: { turns: 2 } }),
  })
  const statusWithoutTarget = await noTargetService.handle(0, 1, { action: 'status' })
  assert.deepEqual(statusWithoutTarget, {
    kind: 'status',
    rewound: { turns: 2 },
    canPutBack: true,
    putBackReason: null,
  })
  await assert.rejects(() => noTargetService.handle(0, 2, { action: 'inspect', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(
    () =>
      noTargetService.handle(0, 3, {
        action: 'rewind',
        anchor: anchorA,
        draftText: '',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(noTargetCalls.length, 0)

  // Stateful mock host (strictly in-memory, zero real requests or disk I/O).
  let currentSession = sessionId
  let currentView = makeSessionView()
  let currentSummary = { id: sessionId, archivedAt: null, child: false, worktree: null }
  let targets = new Map([[anchorA, { sessionId, entry: makeUserEntry() }]])
  let agentCapabilities = { rewind: true, rewindFiles: false }
  let failNext = null
  let rewindHandler = null
  let putBackHandler = null
  const calls = []

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (failNext) {
          const err = failNext
          failNext = null
          throw err
        }
        if (method === 'agents.list') {
          return [{ id: 'claude', capabilities: { ...agentCapabilities } }]
        }
        if (method === 'sessions.rewind') {
          if (rewindHandler) return await rewindHandler(params)
          // Host `stopForRewind` detaches the agent connection and sets status to `closed`.
          currentView = {
            ...currentView,
            status: 'closed',
            rewound: { turns: (currentView.rewound?.turns ?? 0) + 2 },
          }
          currentSummary = { ...currentSummary, status: 'closed' }
          return { content: [{ type: 'text', text: 'Fix the parser edge case' }] }
        }
        if (method === 'sessions.putBack') {
          if (putBackHandler) return await putBackHandler(params)
          currentView = { ...currentView, status: 'closed', rewound: null }
          currentSummary = { ...currentSummary, status: 'closed' }
          return { draft: [{ type: 'text', text: '  keep my previous draft  ' }] }
        }
        throw new Error(`unexpected host method: ${method}`)
      },
    },
    session(id) {
      if (id !== 0) throw new Error('unknown row')
      return currentSession
    },
    listed(id) {
      return id === currentSession
    },
    sessionDirectory: {
      get(id) {
        return id === currentSession ? currentSummary : undefined
      },
    },
    recoverySession(id) {
      return id === 0 ? currentView : undefined
    },
    rewindTarget(id, anchor) {
      return id === 0 ? targets.get(anchor) : undefined
    },
  }

  const service = new RewindService(ctx)

  // 2. Strict wire validation: reject extra fields, forged sessionId/entryId, unconfirmed writes.
  await assert.rejects(
    () => service.handle(0, 1, { action: 'inspect', anchor: anchorA, entryId: 'forged' }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 2, {
        action: 'rewind',
        anchor: anchorA,
        draftText: 'hi',
        confirmed: false,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(() => service.handle(0, 3, { action: 'putBack', confirmed: false }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(
    () =>
      service.handle(0, 4, {
        action: 'rewind',
        anchor: 'bad-anchor',
        draftText: '',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(() => service.handle(0, 5, { action: 'status', sessionId: 'forged' }), {
    name: 'PreviewError',
    code: 'unexpected_field',
  })
  await assert.rejects(() => service.handle(0, 6, { action: 'unknown' }), {
    name: 'PreviewError',
    code: 'unsupported_op',
  })
  await assert.rejects(
    () =>
      service.handle(0, 7, {
        action: 'rewind',
        anchor: anchorA,
        draftText: 'x'.repeat(256 * 1024 + 1),
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'text_too_long' },
  )
  assert.equal(calls.length, 0)

  // 3. Inspect eligible plain-text prompt; projection never leaks sessionId, entryId, or projectPath.
  const inspectOk = await service.handle(0, 8, { action: 'inspect', anchor: anchorA })
  assert.deepEqual(inspectOk, {
    kind: 'inspect',
    anchor: anchorA,
    eligible: true,
    reason: null,
    filesBack: false,
    alreadyRewoundTurns: 0,
  })
  const inspectJson = JSON.stringify(inspectOk)
  assert.ok(!inspectJson.includes(sessionId))
  assert.ok(!inspectJson.includes('entry-user-1'))
  assert.ok(!inspectJson.includes('Alice'))

  // 4. Lossless guards: attachments, slash command metadata, legacy bot context, steered/kettu, queue, running.
  targets.set(anchorB, {
    sessionId,
    entry: makeUserEntry({
      id: 'entry-with-image',
      content: [
        { type: 'text', text: 'Look at this' },
        { type: 'ref', ref: { kind: 'image', mimeType: 'image/png', data: 'abc' } },
      ],
    }),
  })
  const inspectAttachment = await service.handle(0, 9, { action: 'inspect', anchor: anchorB })
  assert.equal(inspectAttachment.eligible, false)
  assert.equal(inspectAttachment.reason, 'non_text_content')
  await assert.rejects(
    () =>
      service.handle(0, 10, {
        action: 'rewind',
        anchor: anchorB,
        draftText: '',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  targets.set(anchorB, {
    sessionId,
    entry: makeUserEntry({
      id: 'entry-command',
      content: [
        {
          type: 'text',
          text: '/review',
          command: { name: 'review', origin: 'kettu', sent: 'expanded' },
        },
      ],
    }),
  })
  const inspectCommand = await service.handle(0, 11, { action: 'inspect', anchor: anchorB })
  assert.equal(inspectCommand.eligible, false)
  assert.equal(inspectCommand.reason, 'non_text_content')

  targets.set(anchorB, {
    sessionId,
    entry: makeUserEntry({
      id: 'entry-legacy-bot',
      content: [{ type: 'text', text: '<kettu-bot-context>sys</kettu-bot-context>\nhello' }],
    }),
  })
  const inspectBot = await service.handle(0, 12, { action: 'inspect', anchor: anchorB })
  assert.equal(inspectBot.eligible, false)
  assert.equal(inspectBot.reason, 'non_text_content')

  targets.set(anchorB, {
    sessionId,
    entry: makeUserEntry({ id: 'entry-steered', steered: true }),
  })
  const inspectSteered = await service.handle(0, 13, { action: 'inspect', anchor: anchorB })
  assert.equal(inspectSteered.eligible, false)
  assert.equal(inspectSteered.reason, 'not_editable')

  // Queue / permission / running conflicts block inspect & rewind.
  currentView = makeSessionView({
    queue: [{ id: 'q1', content: [{ type: 'text', text: 'next' }] }],
  })
  const inspectQueued = await service.handle(0, 14, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectQueued.eligible, false)
  assert.equal(inspectQueued.reason, 'queue_pending')

  currentView = makeSessionView({ status: 'awaiting_permission' })
  const inspectPerm = await service.handle(0, 15, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectPerm.eligible, false)
  assert.equal(inspectPerm.reason, 'session_busy')

  currentView = makeSessionView({ interrupted: { at: 1000, reason: 'crash' } })
  const inspectInterrupted = await service.handle(0, 16, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectInterrupted.eligible, false)
  assert.equal(inspectInterrupted.reason, 'interrupted')

  currentView = makeSessionView({ noRewind: true })
  const inspectOlder = await service.handle(0, 17, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectOlder.eligible, false)
  assert.equal(inspectOlder.reason, 'older_thread')

  currentView = makeSessionView()
  agentCapabilities = { rewind: false, rewindFiles: false }
  const inspectUnsupported = await service.handle(0, 18, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectUnsupported.eligible, false)
  assert.equal(inspectUnsupported.reason, 'agent_unsupported')
  agentCapabilities = { rewind: true, rewindFiles: true }

  // 5. Confirmed rewind executes real sessions.rewind with resolved entryId & plain draft.
  const rewoundRes = await service.handle(0, 19, {
    action: 'rewind',
    anchor: anchorA,
    draftText: '  keep my previous draft  ',
    confirmed: true,
  })
  assert.deepEqual(rewoundRes, {
    kind: 'rewound',
    anchor: anchorA,
    text: 'Fix the parser edge case',
    rewoundTurns: 2,
    turnsAuthoritative: true,
  })
  assert.deepEqual(calls.at(-1), [
    'sessions.rewind',
    {
      sessionId,
      entryId: 'entry-user-1',
      draft: [{ type: 'text', text: '  keep my previous draft  ' }],
    },
  ])
  assert.ok(!JSON.stringify(rewoundRes).includes(sessionId))
  assert.ok(!JSON.stringify(rewoundRes).includes('entry-user-1'))

  // 6. Status read-back reflects persisted rewound turns even in cold `closed` state (post-rewind/reopen),
  //    and cold `closed` sessions allow further inspect/edit as well as putBack.
  assert.equal(currentView.status, 'closed')
  const statusRewound = await service.handle(0, 20, { action: 'status' })
  assert.deepEqual(statusRewound, {
    kind: 'status',
    rewound: { turns: 2 },
    canPutBack: true,
    putBackReason: null,
  })
  const inspectWhileClosed = await service.handle(0, 200, { action: 'inspect', anchor: anchorA })
  assert.equal(inspectWhileClosed.eligible, true)
  assert.equal(inspectWhileClosed.alreadyRewoundTurns, 2)

  // Distinguish running / auth_required / archived / missing directory entry from idle `closed`.
  currentView = { ...currentView, status: 'running' }
  const statusRunning = await service.handle(0, 201, { action: 'status' })
  assert.deepEqual(statusRunning, {
    kind: 'status',
    rewound: { turns: 2 },
    canPutBack: false,
    putBackReason: 'session_busy',
  })
  await assert.rejects(() => service.handle(0, 202, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'session_busy',
  })

  currentView = { ...currentView, status: 'auth_required' }
  const statusAuth = await service.handle(0, 203, { action: 'status' })
  assert.deepEqual(statusAuth, {
    kind: 'status',
    rewound: { turns: 2 },
    canPutBack: false,
    putBackReason: 'auth_required',
  })
  await assert.rejects(() => service.handle(0, 204, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'auth_required',
  })

  currentView = { ...currentView, status: 'closed' }
  currentSummary = { ...currentSummary, archivedAt: 1_700_000_009_000 }
  await assert.rejects(() => service.handle(0, 205, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'session_closed',
  })

  currentSummary = undefined
  await assert.rejects(() => service.handle(0, 206, { action: 'status' }), {
    name: 'PreviewError',
    code: 'session_not_started',
  })

  currentSummary = { id: 'drifted-session', archivedAt: null, child: false, worktree: null }
  await assert.rejects(() => service.handle(0, 207, { action: 'status' }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  currentSummary = {
    id: sessionId,
    archivedAt: null,
    child: false,
    worktree: null,
    status: 'closed',
  }

  // 7. Put back rejects stale expectedTurns, then restores previous draft on match.
  await assert.rejects(
    () => service.handle(0, 21, { action: 'putBack', confirmed: true, expectedTurns: 1 }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const putBackRes = await service.handle(0, 22, {
    action: 'putBack',
    confirmed: true,
    expectedTurns: 2,
  })
  assert.deepEqual(putBackRes, {
    kind: 'putBack',
    draftText: '  keep my previous draft  ',
    alreadyCleared: false,
  })
  assert.deepEqual(calls.at(-1), ['sessions.putBack', { sessionId, textDraftOnly: true }])

  // Put back when already cleared returns alreadyCleared: true without calling host.
  const countBeforeIdempotent = calls.length
  const putBackAgain = await service.handle(0, 23, { action: 'putBack', confirmed: true })
  assert.deepEqual(putBackAgain, {
    kind: 'putBack',
    draftText: '',
    alreadyCleared: true,
  })
  assert.equal(calls.length, countBeforeIdempotent)

  // 8. Host refusing textDraftOnly putBack maps to structured putBackBlocked without losing state.
  currentView = makeSessionView({ rewound: { turns: 1 } })
  failNext = makePortError(PortRequestError, {
    code: 'restricted',
    message: `Saved draft contains ${SECRET}`,
    data: { reason: 'non_text_draft' },
  })
  const blockedNonText = await service.handle(0, 24, { action: 'putBack', confirmed: true })
  assert.deepEqual(blockedNonText, { kind: 'putBackBlocked', reason: 'non_text_draft' })
  assert.ok(!JSON.stringify(blockedNonText).includes(SECRET))

  failNext = makePortError(PortRequestError, {
    code: 'restricted',
    message: `Saved draft too long ${ABS_PROJECT}`,
    data: { reason: 'draft_too_long' },
  })
  const blockedTooLong = await service.handle(0, 25, { action: 'putBack', confirmed: true })
  assert.deepEqual(blockedTooLong, { kind: 'putBackBlocked', reason: 'draft_too_long' })
  assert.ok(!JSON.stringify(blockedTooLong).includes('Alice'))

  // Multi-part plain-text draft preserves whitespace and blank segments verbatim.
  putBackHandler = async (params) => {
    assert.equal(params.textDraftOnly, true)
    currentView = { ...currentView, rewound: null }
    return {
      draft: [
        { type: 'text', text: '  lead space  ' },
        { type: 'text', text: '' },
        { type: 'text', text: '\tsecond line  ' },
      ],
    }
  }
  const multiPartPutBack = await service.handle(0, 26, { action: 'putBack', confirmed: true })
  assert.deepEqual(multiPartPutBack, {
    kind: 'putBack',
    draftText: '  lead space  \n\n\tsecond line  ',
    alreadyCleared: false,
  })

  // Defensive check: if an older host ignores textDraftOnly and returns non-text, command,
  // legacy context, or oversized draft, NEVER treat partial restoration as success.
  currentView = makeSessionView({ rewound: { turns: 1 } })
  putBackHandler = async () => ({
    draft: [
      { type: 'text', text: 'partial draft' },
      { type: 'ref', ref: { kind: 'link', uri: 'file:///secret', name: 'a.txt' } },
    ],
  })
  await assert.rejects(() => service.handle(0, 27, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  putBackHandler = async () => ({
    draft: [
      {
        type: 'text',
        text: '/review',
        command: { name: 'review', origin: 'kettu', sent: 'expanded' },
      },
    ],
  })
  await assert.rejects(() => service.handle(0, 28, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })

  putBackHandler = async () => ({
    draft: [{ type: 'text', text: 'x'.repeat(256 * 1024 + 1) }],
  })
  await assert.rejects(() => service.handle(0, 29, { action: 'putBack', confirmed: true }), {
    name: 'PreviewError',
    code: 'text_too_long',
  })
  putBackHandler = null
  currentView = makeSessionView({ rewound: null })

  // 9. Concurrency lock prevents overlapping rewind / putBack on same session.
  let releaseRewind
  rewindHandler = () =>
    new Promise((resolve) => {
      releaseRewind = () => {
        currentView = { ...currentView, rewound: { turns: 1 } }
        resolve({ content: [{ type: 'text', text: 'Fix the parser edge case' }] })
      }
    })
  const inFlightRewind = service.handle(0, 25, {
    action: 'rewind',
    anchor: anchorA,
    draftText: '',
    confirmed: true,
  })
  // Yield until rewind has passed agents.list and entered sessions.rewind.
  await new Promise((resolve) => setTimeout(resolve, 10))
  await assert.rejects(
    () =>
      service.handle(0, 26, {
        action: 'rewind',
        anchor: anchorA,
        draftText: '',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'session_busy' },
  )
  releaseRewind()
  const finishedRewind = await inFlightRewind
  assert.equal(finishedRewind.kind, 'rewound')
  rewindHandler = null

  // 10. Row rebound / sessionId mismatch between target and view -> conflict.
  targets.set(anchorA, { sessionId: 'other-session', entry: makeUserEntry() })
  await assert.rejects(() => service.handle(0, 27, { action: 'inspect', anchor: anchorA }), {
    name: 'PreviewError',
    code: 'conflict',
  })
  targets.set(anchorA, { sessionId, entry: makeUserEntry() })

  // 11. Host error codes map safely without leaking raw secrets.
  failNext = makePortError(PortRequestError, {
    code: 'restricted',
    message: `Cannot rewind with secret ${SECRET} at ${ABS_PROJECT}`,
  })
  await assert.rejects(
    () =>
      service.handle(0, 28, {
        action: 'putBack',
        confirmed: true,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'operation_restricted')
      assert.ok(!err.message.includes(SECRET))
      assert.ok(!err.message.includes('Alice'))
      return true
    },
  )

  // 12. Closed service rejects further requests.
  await service.close()
  await assert.rejects(() => service.handle(0, 29, { action: 'status' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [{ module: rewindMod }, { module: rpcMod }] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-rewind.ts'), opts),
    runnerImport(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts'), opts),
  ])
  await verifyLiveRewind(rewindMod.RewindService, rpcMod.PortRequestError)
  console.log('Live rewind checks passed.')
}
