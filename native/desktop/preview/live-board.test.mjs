// Isolated unit tests for BoardService (W14 background tasks) and protocol backgroundDigest.
// Uses a fake port and fake bound recoverySession; never touches user data or runs real stopTask.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'sk-live-secret-token-1234567890abcdef'
const CANARY_PATH = '/Users/private/secret/task-88.log'

function makeSession(overrides = {}) {
  return {
    id: 'session-1',
    projectPath: '/workspace/demo',
    agentId: 'claude-code',
    title: 'Main session',
    status: 'ready',
    createdAt: 1_700_000_000_000,
    updatedAt: 1_700_000_005_000,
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
    background: [],
    ...overrides,
  }
}

export async function verifyLiveBoard(boardMod, protocolMod) {
  const { BoardService } = boardMod
  const { displayInfo, diffThreadMessages, messageAnchor } = protocolMod

  const calls = []
  const emitted = []
  let boundSessionId = 'session-1'
  let listedIds = new Set(['session-1'])
  let directory = new Map([
    ['session-1', { id: 'session-1', archivedAt: null, child: false }],
    ['child-1', { id: 'child-1', archivedAt: null, child: true, parentId: 'session-1' }],
    ['grandchild-1', { id: 'grandchild-1', archivedAt: null, child: true, parentId: 'child-1' }],
    [
      'archived-child',
      { id: 'archived-child', archivedAt: 1234, child: true, parentId: 'session-1' },
    ],
    ['cycle-a', { id: 'cycle-a', archivedAt: null, child: true, parentId: 'cycle-b' }],
    ['cycle-b', { id: 'cycle-b', archivedAt: null, child: true, parentId: 'cycle-a' }],
    ['foreign-1', { id: 'foreign-1', archivedAt: null, child: true, parentId: 'other-root' }],
  ])
  let views = new Map()
  let taskLogImpl = async (params) => ({
    output: `\u001b[31mError\u001b[0m API_KEY=${SECRET}\nAuthorization: Bearer supersecrettokenvalue\nline ok\u0007\n`,
    startOffset: params.beforeOffset ? 0 : 128,
    endOffset: params.beforeOffset ? 128 : 256,
    totalBytes: 256,
    hasEarlier: !params.beforeOffset,
    logPath: CANARY_PATH,
  })
  let currentLocale = 'en'
  let taskOutputImpl = async () => ({
    output: `fallback line TOKEN=${SECRET}\n`,
    truncated: true,
  })
  let stopImpl = async () => undefined
  const samplePr = {
    url: 'https://github.com/Fox/Kettu/pull/42',
    owner: 'Fox',
    repo: 'Kettu',
    number: 42,
    title: 'Fix terminal parity',
    state: 'open',
    head: 'feat/term',
    base: 'main',
    checks: { state: 'failing', passed: 2, failed: 1, pending: 0, runs: [] },
    review: null,
    mergeable: 'clean',
    updatedAt: 5000,
    author: null,
    createdAt: 4000,
    mergedAt: null,
    closedAt: null,
    additions: 120,
    deletions: 30,
    changedFiles: 4,
  }
  const sampleWatch = {
    prUrl: samplePr.url,
    projectPath: '/workspace/demo',
    owner: 'Fox',
    repo: 'Kettu',
    number: 42,
    headBranch: 'feat/term',
    baseBranch: 'main',
    phase: 'watching',
    lastHeadSha: null,
    lastReviewId: null,
    lastTriggerDigest: null,
    pushedSha: null,
    failCount: 0,
    attemptCount: 0,
    haltReason: null,
    summary: 'Watching CI',
    sessionId: null,
    worktreeIsolated: true,
    updatedAt: 5100,
  }

  const service = new BoardService({
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'sessions.taskLog') return taskLogImpl(params)
        if (method === 'sessions.taskOutput') return taskOutputImpl(params)
        if (method === 'sessions.stopTask') return stopImpl(params)
        if (method === 'sessions.summary') {
          return { summary: directory.get(params.sessionId) ?? null }
        }
        if (method === 'sessions.cancel') return undefined
        if (method === 'git.watchReferences') return undefined
        if (method === 'git.pullRequest') return samplePr
        if (method === 'git.issue') {
          return {
            kind: 'issue',
            issue: {
              url: params.url,
              owner: 'Fox',
              repo: 'Kettu',
              number: 9,
              title: 'Track parity',
              state: 'open',
              author: null,
              labels: [{ name: 'bug', color: 'ff0000' }],
              labelCount: 1,
              comments: 2,
              createdAt: 1000,
              closedAt: null,
              closedBy: null,
            },
          }
        }
        if (method === 'autofix.snapshot') return [sampleWatch]
        if (method === 'autofix.toggle') {
          return { ...sampleWatch, phase: params.enabled ? 'watching' : 'idle' }
        }
        if (method === 'autofix.retry') {
          return { ...sampleWatch, phase: 'fixing', summary: 'Retrying fix' }
        }
        throw new Error(`unexpected method ${method}`)
      },
    },
    session: (rowId) => (rowId === 0 ? boundSessionId : ''),
    listed: (sid) => listedIds.has(sid),
    sessionDirectory: {
      get: (sid) => directory.get(sid),
    },
    recoverySession: (rowId) => views.get(rowId),
    project: () => '/workspace/demo',
    projectForPin: () => undefined,
    restoredProject: async () => undefined,
    activeOptions: () => undefined,
    draftOptions: () => undefined,
    profile: 'test',
    locale: () => currentLocale,
    cloud: () => false,
    emit: (id, data) => emitted.push({ id, data }),
  })

  const tasks = [
    {
      id: 'bg-ended',
      kind: 'shell',
      title: 'Build app',
      command: `pnpm build --token ${SECRET}`,
      status: 'completed',
      startedAt: 1000,
      endedAt: 2000,
      summary: 'Finished (exit code 0)',
      entryId: 'entry-1',
      stopCapability: 'native',
      outputReadable: true,
    },
    {
      id: 'bg-running',
      kind: 'monitor',
      title: '\u001b[32mWatch tests\u001b[0m',
      command: 'https://user:pass123@example.com/hook',
      status: 'running',
      startedAt: 3000,
      endedAt: null,
      summary: null,
      entryId: 'entry-2',
      stopCapability: 'process_tree',
      outputReadable: true,
      daemon: true,
    },
    {
      id: 'bg-sched',
      kind: 'other',
      title: 'Nightly check',
      status: 'running',
      startedAt: 2500,
      endedAt: null,
      summary: null,
      stopCapability: 'ask_agent',
      outputReadable: true,
      schedule: { mode: 'cron', cron: '0 * * * *' },
    },
    {
      id: 'bg-nostop',
      kind: 'shell',
      title: 'Locked command',
      status: 'running',
      startedAt: 2200,
      endedAt: null,
      summary: null,
      entryId: 'entry-3',
      stopCapability: 'none',
      outputReadable: false,
    },
  ]

  views.set(0, makeSession({ background: tasks }))

  // 1. list projects sorted running-first tasks, computes entryAnchor, strips ANSI & masks secrets.
  const listRes = await service.handle(0, 1, { action: 'list' })
  assert.equal(listRes.action, 'list')
  assert.equal(listRes.totalTasks, 4)
  assert.equal(listRes.truncated, false)
  assert.deepEqual(
    listRes.tasks.map((t) => t.id),
    ['bg-running', 'bg-sched', 'bg-nostop', 'bg-ended'],
  )
  assert.equal(listRes.tasks[0].title, 'Watch tests')
  assert.equal(listRes.tasks[0].command, 'https://user:[REDACTED]@example.com/hook')
  assert.equal(listRes.tasks[0].entryAnchor, messageAnchor('session-1', 'entry-2'))
  assert.equal(listRes.tasks[0].stopCapability, 'process_tree')
  assert.equal(listRes.tasks[0].outputReadable, true)
  assert.equal(listRes.tasks[1].kind, 'cron')
  assert.equal(listRes.tasks[1].outputReadable, false)
  assert.deepEqual(listRes.tasks[1].schedule, { mode: 'cron', cron: '0 * * * *' })
  assert.equal(listRes.tasks[3].stopCapability, 'none') // ended tasks cannot be stopped
  assert.equal(JSON.stringify(listRes).includes(SECRET), false)
  assert.equal(JSON.stringify(listRes).includes('pass123'), false)
  assert.equal(calls.length, 0)

  // 2. output reads tail via sessions.taskLog, redacts secrets, strips ANSI/logPath, supports pagination.
  const tailRes = await service.handle(0, 2, { action: 'output', taskId: 'bg-running' })
  assert.equal(tailRes.action, 'output')
  assert.equal(tailRes.startOffset, 128)
  assert.equal(tailRes.hasEarlier, true)
  assert.equal('logPath' in tailRes, false)
  assert.equal(tailRes.output.includes(SECRET), false)
  assert.equal(tailRes.output.includes('supersecrettokenvalue'), false)
  assert.equal(tailRes.output.includes('\u001b'), false)
  assert.equal(tailRes.output.includes('\u0007'), false)
  assert.match(tailRes.output, /API_KEY=\[REDACTED\]/)
  assert.match(tailRes.output, /Bearer \[REDACTED\]/)

  const prevPage = await service.handle(0, 3, {
    action: 'output',
    taskId: 'bg-running',
    beforeOffset: 128,
    maxBytes: 4096,
  })
  assert.equal(prevPage.startOffset, 0)
  assert.equal(prevPage.hasEarlier, false)
  assert.equal(prevPage.beforeOffset, 128)

  // 3. output falls back to sessions.taskOutput only on tail read when taskLog is unsupported,
  //    and surfaces a visible localized omission marker when truncated without pagination.
  const prevLogImpl = taskLogImpl
  taskLogImpl = async () => {
    const err = new Error('raw internal path should never leak')
    err.name = 'PortRequestError'
    err.code = 'method_not_found'
    throw err
  }
  const fbRes = await service.handle(0, 4, { action: 'output', taskId: 'bg-running' })
  assert.equal(fbRes.hasEarlier, false)
  assert.equal(fbRes.startOffset, 0)
  assert.equal(fbRes.output.includes(SECRET), false)
  assert.match(fbRes.output, /^… \(earlier output truncated; cannot load further\)\n/)
  assert.match(fbRes.output, /TOKEN=\[REDACTED\]/)
  await assert.rejects(
    service.handle(0, 5, { action: 'output', taskId: 'bg-running', beforeOffset: 64 }),
    (e) => e.code === 'unsupported_op',
  )

  // 3b. Malformed taskOutput fallback is rejected instead of coerced to empty output.
  const prevOutputImpl = taskOutputImpl
  taskOutputImpl = async () => ({ output: 'ok', truncated: 'yes' })
  await assert.rejects(
    service.handle(0, 22, { action: 'output', taskId: 'bg-running' }),
    (e) => e.code === 'request_failed',
  )
  taskOutputImpl = prevOutputImpl

  // 3c. Malformed TaskLogResult fails with request_failed and never falls back to taskOutput.
  for (const malformed of [
    null,
    { output: 123, startOffset: 0, endOffset: 0, totalBytes: 0, hasEarlier: false },
    { output: 'bad', startOffset: 20, endOffset: 10, totalBytes: 30, hasEarlier: false },
    { output: 'bad', startOffset: 0, endOffset: 40, totalBytes: 30, hasEarlier: false },
    { output: 'bad', startOffset: 0, endOffset: 10, totalBytes: 10, hasEarlier: 'true' },
  ]) {
    taskLogImpl = async () => malformed
    const beforeCalls = calls.length
    await assert.rejects(
      service.handle(0, 23, { action: 'output', taskId: 'bg-running' }),
      (e) => e.code === 'request_failed',
    )
    assert.equal(
      calls.length,
      beforeCalls + 1,
      'malformed taskLog must not fall back to taskOutput',
    )
    assert.equal(calls[calls.length - 1][0], 'sessions.taskLog')
  }

  // 3d. taskLog returning hasEarlier=true with startOffset=0 never fabricates pagination or empty log.
  currentLocale = 'zh-CN'
  taskLogImpl = async () => ({
    output: '',
    startOffset: 0,
    endOffset: 0,
    totalBytes: 0,
    hasEarlier: true,
  })
  const truncatedEmpty = await service.handle(0, 24, { action: 'output', taskId: 'bg-running' })
  assert.equal(truncatedEmpty.hasEarlier, false)
  assert.equal(truncatedEmpty.startOffset, 0)
  assert.match(truncatedEmpty.output, /^…（更早输出已被底层截断，无法继续加载）$/)
  currentLocale = 'en'
  taskLogImpl = prevLogImpl

  // 4. Security guards: forged taskId, unreadable/scheduled output, unconfirmed/non-running/none stop.
  const callsBeforeGuards = calls.length
  await assert.rejects(
    service.handle(0, 6, { action: 'output', taskId: 'forged-id' }),
    (e) => e.code === 'not_found',
  )
  await assert.rejects(
    service.handle(0, 7, { action: 'output', taskId: 'bg-nostop' }),
    (e) => e.code === 'operation_restricted',
  )
  await assert.rejects(
    service.handle(0, 8, { action: 'output', taskId: 'bg-sched' }),
    (e) => e.code === 'operation_restricted',
  )
  await assert.rejects(
    service.handle(0, 9, { action: 'stop', taskId: 'bg-running', confirmed: false }),
    (e) => e.code === 'operation_restricted',
  )
  await assert.rejects(
    service.handle(0, 10, { action: 'stop', taskId: 'bg-ended', confirmed: true }),
    (e) => e.code === 'conflict',
  )
  await assert.rejects(
    service.handle(0, 11, { action: 'stop', taskId: 'bg-nostop', confirmed: true }),
    (e) => e.code === 'operation_restricted',
  )
  await assert.rejects(
    service.handle(0, 12, { action: 'list', extraField: true }),
    (e) => e.code === 'unexpected_field',
  )
  assert.equal(calls.length, callsBeforeGuards, 'rejected guards must never invoke host RPCs')

  // 5. Direct stop (no extra confirmation required) calls sessions.stopTask with exact bound
  //    sessionId + taskId, blocks concurrent double-stop, and remains compatible with confirmed:true.
  let releaseStop
  stopImpl = () =>
    new Promise((resolve) => {
      releaseStop = resolve
    })
  const stopPromise = service.handle(0, 13, {
    action: 'stop',
    taskId: 'bg-running',
  })
  await assert.rejects(
    service.handle(0, 14, { action: 'stop', taskId: 'bg-running' }),
    (e) => e.code === 'session_busy',
  )
  releaseStop()
  const stopRes = await stopPromise
  assert.deepEqual(stopRes, {
    action: 'stop',
    taskId: 'bg-running',
    capability: 'process_tree',
    requested: true,
  })
  stopImpl = async () => undefined
  const compatStopRes = await service.handle(0, 25, {
    action: 'stop',
    taskId: 'bg-running',
    confirmed: true,
  })
  assert.equal(compatStopRes.requested, true)

  // 6. Cross-session mismatch is blocked; subagents and collaborative project bot_work sessions
  //    keep full upstream read/stop capability, while bot_private bot_work is watch-only (read ok, stop blocked).
  views.set(0, makeSession({ id: 'other-session', background: tasks }))
  await assert.rejects(service.handle(0, 15, { action: 'list' }), (e) => e.code === 'conflict')

  views.set(
    0,
    makeSession({ id: 'session-1', origin: 'subagent', parentId: 'root-1', background: tasks }),
  )
  const subList = await service.handle(0, 16, { action: 'list' })
  assert.equal(subList.tasks[0].stopCapability, 'process_tree')
  assert.equal(subList.tasks[0].outputReadable, true)
  const subOut = await service.handle(0, 18, { action: 'output', taskId: 'bg-running' })
  assert.equal(subOut.action, 'output')
  const subStop = await service.handle(0, 17, { action: 'stop', taskId: 'bg-running' })
  assert.equal(subStop.requested, true)

  views.set(
    0,
    makeSession({
      id: 'session-1',
      origin: 'bot_work',
      bot: { botId: 'b1', role: 'work', visibility: 'project' },
      background: tasks,
    }),
  )
  const collabList = await service.handle(0, 26, { action: 'list' })
  assert.equal(collabList.tasks[0].stopCapability, 'process_tree')
  assert.equal(collabList.tasks[0].outputReadable, true)
  const collabStop = await service.handle(0, 27, { action: 'stop', taskId: 'bg-running' })
  assert.equal(collabStop.requested, true)

  views.set(
    0,
    makeSession({
      id: 'session-1',
      origin: 'bot_work',
      bot: { botId: 'b1', role: 'work', visibility: 'bot_private' },
      background: tasks,
    }),
  )
  const privateList = await service.handle(0, 28, { action: 'list' })
  assert.equal(privateList.tasks[0].stopCapability, 'none')
  assert.equal(privateList.tasks[0].outputReadable, true)
  const privateOut = await service.handle(0, 29, { action: 'output', taskId: 'bg-running' })
  assert.equal(privateOut.action, 'output')
  await assert.rejects(
    service.handle(0, 30, { action: 'stop', taskId: 'bg-running' }),
    (e) => e.code === 'operation_restricted',
  )

  // 7. Archived session denies stop (session_closed) while still allowing read-only output inspection.
  views.set(0, makeSession({ id: 'session-1', background: tasks }))
  directory.set('session-1', { id: 'session-1', archivedAt: 9999, child: false })
  const archivedList = await service.handle(0, 31, { action: 'list' })
  assert.equal(archivedList.tasks[0].stopCapability, 'none')
  assert.equal(archivedList.tasks[0].outputReadable, true)
  await assert.rejects(
    service.handle(0, 19, { action: 'stop', taskId: 'bg-running' }),
    (e) => e.code === 'session_closed',
  )
  const archivedOut = await service.handle(0, 20, { action: 'output', taskId: 'bg-running' })
  assert.equal(archivedOut.action, 'output')

  // 7b. Real subagent cancel (verifies parent ownership) + live GitHub sync, AutoFix, and push events.
  directory.set('session-1', { id: 'session-1', archivedAt: null, child: false })
  await assert.rejects(
    service.handle(0, 32, { action: 'cancelSubagent', sessionId: 'foreign-1' }),
    (e) => e.code === 'operation_restricted',
  )
  const cancelSubRes = await service.handle(0, 33, {
    action: 'cancelSubagent',
    sessionId: 'child-1',
  })
  assert.deepEqual(cancelSubRes, {
    action: 'cancelSubagent',
    sessionId: 'child-1',
    requested: true,
  })
  assert.ok(calls.some(([m, p]) => m === 'sessions.cancel' && p.sessionId === 'child-1'))

  // Nested descendant subagent can be cancelled; archived child, cyclic parent chain, and self are rejected.
  const cancelGrandchildRes = await service.handle(0, 37, {
    action: 'cancelSubagent',
    sessionId: 'grandchild-1',
  })
  assert.deepEqual(cancelGrandchildRes, {
    action: 'cancelSubagent',
    sessionId: 'grandchild-1',
    requested: true,
  })
  for (const rejectedId of ['session-1', 'archived-child', 'cycle-a']) {
    await assert.rejects(
      service.handle(0, 38, { action: 'cancelSubagent', sessionId: rejectedId }),
      (e) => e.code === 'operation_restricted',
    )
  }

  const issueUrl = 'https://github.com/Fox/Kettu/issues/9'
  const ghSync = await service.handle(0, 34, {
    action: 'githubSync',
    urls: [samplePr.url, issueUrl],
    fresh: true,
  })
  assert.equal(ghSync.action, 'githubSync')
  assert.equal(ghSync.references.length, 2)
  assert.equal(ghSync.references[0].kind, 'pull')
  assert.equal(ghSync.references[0].autoFixEligible, true)
  assert.equal(ghSync.references[1].kind, 'issue')
  assert.equal(ghSync.watches.length, 1)
  assert.equal(ghSync.watches[0].phase, 'watching')

  const afToggle = await service.handle(0, 35, {
    action: 'autofixToggle',
    url: samplePr.url,
    enabled: false,
  })
  assert.equal(afToggle.action, 'autofixToggle')
  assert.equal(afToggle.watch.phase, 'idle')

  const afRetry = await service.handle(0, 36, {
    action: 'autofixRetry',
    url: samplePr.url,
  })
  assert.equal(afRetry.action, 'autofixRetry')
  assert.equal(afRetry.watch.phase, 'fixing')

  emitted.length = 0
  service.receive({
    type: 'autofix.changed',
    watch: { ...sampleWatch, phase: 'pushed', summary: 'Pushed fix' },
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].id, 0)
  assert.equal(emitted[0].data.action, 'autofixUpdate')
  assert.equal(emitted[0].data.watch.phase, 'pushed')

  // 7c. Raised upstream-aligned bounds: >64 background tasks and >16 GitHub references are kept,
  //     while runaway inputs (>256 tasks / >64 URLs) stay bounded.
  const manyTasks = Array.from({ length: 80 }, (_, idx) => ({
    id: `bg-many-${idx}`,
    kind: 'shell',
    title: `Task ${idx}`,
    status: idx < 10 ? 'running' : 'completed',
    startedAt: 1000 + idx,
    endedAt: idx < 10 ? null : 2000 + idx,
    summary: null,
    stopCapability: idx < 10 ? 'native' : 'none',
    outputReadable: true,
  }))
  views.set(0, makeSession({ id: 'session-1', background: manyTasks }))
  const manyList = await service.handle(0, 39, { action: 'list' })
  assert.equal(manyList.totalTasks, 80)
  assert.equal(manyList.tasks.length, 80)
  assert.equal(manyList.truncated, false)

  const runawayTasks = Array.from({ length: 260 }, (_, idx) => ({
    id: `bg-runaway-${idx}`,
    kind: 'shell',
    title: `Runaway ${idx}`,
    status: 'completed',
    startedAt: 1000 + idx,
    endedAt: 2000 + idx,
    summary: null,
    stopCapability: 'none',
    outputReadable: false,
  }))
  views.set(0, makeSession({ id: 'session-1', background: runawayTasks }))
  const boundedList = await service.handle(0, 40, { action: 'list' })
  assert.equal(boundedList.totalTasks, 260)
  assert.equal(boundedList.tasks.length, 256)
  assert.equal(boundedList.truncated, true)
  views.set(0, makeSession({ id: 'session-1', background: tasks }))

  const manyUrls = Array.from(
    { length: 20 },
    (_, idx) => `https://github.com/Fox/Kettu/issues/${idx + 1}`,
  )
  const manyGhSync = await service.handle(0, 41, {
    action: 'githubSync',
    urls: manyUrls,
    fresh: true,
  })
  assert.equal(manyGhSync.references.length, 20)

  const tooManyUrls = Array.from(
    { length: 65 },
    (_, idx) => `https://github.com/Fox/Kettu/issues/${idx + 1}`,
  )
  await assert.rejects(
    service.handle(0, 42, { action: 'githubSync', urls: tooManyUrls }),
    (e) => e.code === 'invalid_request',
  )

  // 8. protocol.ts backgroundDigest trigger: omitted when empty, memoized, detects status change.
  const emptyInfo = displayInfo(makeSession({ background: [] }))
  assert.equal('backgroundDigest' in emptyInfo, false)
  const info1 = displayInfo(makeSession({ background: tasks }))
  const info2 = displayInfo(makeSession({ background: tasks }))
  assert.ok(info1.backgroundDigest)
  assert.equal(info1.backgroundDigest, info2.backgroundDigest)
  const snap = {
    info: info1,
    messages: [],
    running: false,
    more: false,
    queue: [],
    paused: false,
  }
  assert.equal(diffThreadMessages(snap, { ...snap, info: info2 }), null)
  const tasksEnded = tasks.map((t) =>
    t.id === 'bg-running' ? { ...t, status: 'stopped', endedAt: 4000 } : t,
  )
  const info3 = displayInfo(makeSession({ background: tasksEnded }))
  assert.notEqual(info3.backgroundDigest, info1.backgroundDigest)
  assert.deepEqual(diffThreadMessages(snap, { ...snap, info: info3 }), {
    from: 0,
    messages: [],
  })

  await service.close()
  await assert.rejects(
    service.handle(0, 21, { action: 'list' }),
    (e) => e.code === 'request_failed',
  )
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  const [board, protocol] = await Promise.all([
    runnerImport(path.join(import.meta.dirname, 'live-board.ts'), opts),
    runnerImport(path.join(import.meta.dirname, 'protocol.ts'), opts),
  ])
  await verifyLiveBoard(board.module, protocol.module)
  console.log('Live board checks passed.')
}
