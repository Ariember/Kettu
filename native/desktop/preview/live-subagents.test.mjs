import assert from 'node:assert/strict'
import path from 'node:path'
import { setImmediate, setTimeout } from 'node:timers/promises'

export async function verifyLiveSubagents(LiveClient) {
  const secret = 'opaque-host-value'
  const root = {
    id: 'parent',
    title: 'Root',
    agentId: 'codex',
    origin: 'user',
    parentId: null,
    projectPath: path.resolve('.'),
    status: 'ready',
    archivedAt: null,
    createdAt: 100,
    updatedAt: 300,
    permissionCount: 0,
    acpSessionId: secret,
    scratch: false,
  }
  const sub = {
    ...root,
    origin: 'subagent',
    parentId: root.id,
    id: 'child',
    title: null,
    description: 'reference',
  }
  const grand = { ...sub, parentId: sub.id, id: 'grand' }
  const sibling = { ...root, parentId: root.id, id: 'sibling' }
  const late = { ...sub, id: 'late', status: 'running', turnStartedAt: 180 }
  const orphan = { ...sub, id: 'orphan', parentId: 'unseen' }
  const frames = []
  const reads = []
  const calls = []
  const catalog = [
    grand,
    sub,
    sibling,
    orphan,
    root,
    { ...sub, id: 'cross', projectPath: path.resolve('other') },
    { ...sub, id: 'cycle', parentId: 'cycle' },
    { ...sub, id: 'gone', missing: true },
    { ...sub, id: 'prepared', prepared: {} },
    { ...sub, id: 'archived', archivedAt: 123 },
  ]
  const tool = {
    kind: 'tool',
    id: 't',
    title: 'Read',
    toolKind: 'read',
    status: 'completed',
    locations: [],
    content: [],
    permission: null,
    permissionResult: null,
  }
  const card = (id) => ({ kind: 'subagent', id: 's:' + id, sessionId: id, raw: secret })
  const end = { kind: 'turn_end', id: 'end', stopReason: 'cancelled', durationMs: 25 }
  const snapshot = (session, entries, older = null) => ({
    session: {
      ...session,
      config: [],
      queue: [],
      queuePaused: false,
      usage: null,
      subagent: session.origin === 'subagent' ? { canCancel: false } : null,
    },
    entries,
    older,
    plan: null,
    seq: 1,
  })
  let lateRead = async () => snapshot(late, [tool])
  const port = {
    async request(method, params) {
      calls.push(method)
      switch (method) {
        case 'projects.list':
          return []
        case 'sessions.list':
          return catalog
        case 'sessions.open':
          if (params.sessionId === sub.id) return snapshot(sub, [card(grand.id)])
          return snapshot(root, [
            tool,
            card(sub.id),
            { ...tool, id: 'next' },
            { kind: 'session_started', id: 'ss', sessionId: sibling.id, after: null },
            card('cross'),
            card('grand'),
            card(secret),
            card('late'),
          ])
        case 'sessions.snapshot':
          reads.push(params)
          if (params.sessionId === sub.id)
            return snapshot(sub, [tool, { ...tool, id: 'other' }, end])
          if (params.sessionId === grand.id) return snapshot(grand, [tool, end], 100)
          if (params.sessionId === late.id) return lateRead()
          throw new Error(secret)
        case 'sessions.show':
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.prompt':
        case 'sessions.cancel':
          return
        default:
          throw new Error(method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => frames.push(frame))
  const push = (summary) => client.receive({ type: 'session.summary', summary })
  async function send(request) {
    client.processLine(JSON.stringify({ v: 1, id: 1, ...request }))
    await client.drain()
    await setImmediate()
  }
  const digest = (id) =>
    frames.findLast((f) => f.op === 'summary' && f.session.id === id)?.session.digest
  await client.start()
  const listed = frames[0].sessions
  assert.deepEqual(
    listed.map((s) => s.id),
    ['sibling', 'parent', 'child', 'grand'],
  )
  assert.equal(listed[2].title, 'reference')
  assert.equal(listed[3].parentId, sub.id)
  assert.deepEqual(reads, [])

  push({ ...root, id: 'unseen' })
  assert.equal(frames.at(-1).session.id, orphan.id)
  assert.equal(frames.at(-1).session.parentId, 'unseen')
  await send({ op: 'open', session: root.id, epoch: 1 })
  const thread = frames.find((f) => f.op === 'thread')
  assert.deepEqual(
    thread.messages.map((m) => m.kind),
    ['tool', 'subagent', 'tool', 'subagent'],
  )
  assert.equal(thread.messages[1].sessionId, sub.id)
  assert.match(thread.messages[1].anchor, /^[0-9a-f]{64}$/)
  assert.equal(thread.messages[3].sessionId, sibling.id)
  assert.deepEqual(digest(sub.id), { tools: 2, durationMs: 25, cancelled: true })
  assert.deepEqual(reads, [{ sessionId: sub.id, from: 0 }])
  push({ ...sub, title: 'renamed' })
  assert.equal(digest(sub.id).tools, 2)
  assert.equal(reads.length, 1)

  // Entry before summary: the projected order changes even without another parent patch.
  push(late)
  for (let i = 0; i < 100 && digest(late.id)?.tools === undefined; i++) await setTimeout(10)
  const appended = frames.findLast((f) => f.op === 'thread')
  assert.equal(appended.from, 4)
  assert.equal(appended.messages[0].sessionId, late.id)
  assert.deepEqual(digest(late.id), { tools: 1, startedAt: 180 })
  assert.deepEqual(reads.at(-1), { sessionId: late.id })
  push({ ...late, activity: { title: 'a' } })
  push({ ...late, activity: { title: 'b' } })
  assert.equal(reads.length, 2)
  const finished = { ...late, status: 'ready', updatedAt: 400, turnStartedAt: null }
  lateRead = async () => snapshot(sub, [tool, end])
  push(finished)
  await setImmediate()
  assert.deepEqual(digest(late.id), { failed: true })
  assert.deepEqual(reads.at(-1), { sessionId: late.id, from: 0 })
  lateRead = async () => snapshot(finished, [tool, end])
  push(finished)
  await setImmediate()
  assert.deepEqual(digest(late.id), { tools: 1, durationMs: 25, cancelled: true })

  const stale = Promise.withResolvers()
  lateRead = () => stale.promise
  push({ ...late, updatedAt: 500 })
  lateRead = async () => snapshot(finished, [tool, { ...end, durationMs: 65 }])
  push({ ...finished, updatedAt: 600 })
  stale.resolve(snapshot(late, [tool, tool]))
  await setImmediate()
  assert.deepEqual(digest(late.id), { tools: 1, durationMs: 65, cancelled: true })
  assert.equal(reads.length, 6)

  // Errors have no turn_end. A previous cancellation must not mask the stored failure.
  const closed = { ...finished, status: 'closed', updatedAt: 700 }
  const stored = snapshot(closed, [end, tool])
  stored.session.subagent.stopReason = 'error'
  lateRead = async () => stored
  push(closed)
  await setImmediate()
  assert.deepEqual(digest(late.id), { tools: 1, taskFailed: true })
  stored.session.subagent.stopReason = 'end_turn'
  push({ ...closed, updatedAt: 800 })
  await setImmediate()
  assert.deepEqual(digest(late.id), { tools: 1 })

  await send({ op: 'open', id: 2, session: sub.id, epoch: 1 })
  assert.deepEqual(reads.at(-1), { sessionId: grand.id, from: 0 })
  assert.deepEqual(digest(grand.id), { durationMs: 25, cancelled: true })
  const update = (seq, subagent) =>
    client.receive({
      type: 'session.patches',
      batch: {
        sessionId: sub.id,
        seq,
        patches: [{ op: 'session.update', changes: { subagent, status: 'running' } }],
      },
    })
  await send({ op: 'prompt', id: 2, text: 'blocked' })
  assert.equal(frames.at(-1).error, 'operation_restricted')
  assert.ok(!calls.includes('sessions.prompt'))
  await send({ op: 'cancel', id: 2 })
  assert.equal(frames.at(-1).error, 'operation_restricted')
  update(2, { canCancel: true })
  assert.equal(frames.at(-1).info.subagentCanCancel, true)
  await send({ op: 'cancel', id: 2 })
  assert.equal(calls.filter((m) => m === 'sessions.cancel').length, 1)
  update(3, { canCancel: false, swarmMember: { directPromptable: true, killed: false } })
  assert.equal(frames.at(-1).info.subagentCanCancel, undefined)
  await send({ op: 'prompt', id: 2, text: 'allowed' })
  assert.equal(frames.at(-1).op, 'accepted')
  update(4, { canCancel: false, swarmMember: { directPromptable: true, killed: true } })
  await send({ op: 'prompt', id: 2, text: 'blocked' })
  assert.equal(frames.at(-1).error, 'operation_restricted')
  assert.equal(calls.filter((m) => m === 'sessions.prompt').length, 1)
  assert.ok(!JSON.stringify(frames).includes(secret))
  await client.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-client.ts'), {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveSubagents(module.LiveClient)
  console.log('Live subagent checks passed.')
}
