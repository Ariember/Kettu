// Run alone with `node native/desktop/preview/replica.test.mjs`.
// Targeted regression tests for live vs test-host streaming append in ReplicaManager.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import path from 'node:path'

function delay(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms))
}

function makeSession(overrides = {}) {
  return {
    id: 'sess-stream',
    agentId: 'codex',
    projectPath: '/workspace/app',
    acpSessionId: 'acp-1',
    status: 'running',
    title: 'Stream test',
    config: [],
    commands: [],
    usage: null,
    error: null,
    turnStartedAt: 1,
    turnStartUsed: null,
    createdAt: 1,
    updatedAt: 1,
    parentId: null,
    origin: 'user',
    subagent: null,
    routine: null,
    queue: [],
    queuePaused: false,
    ...overrides,
  }
}

function applyFrame(previous, frame) {
  assert.ok(frame.from >= 0 && frame.from <= previous.length)
  const next = previous.slice(0, frame.from).map((msg) => ({ ...msg }))
  if (frame.append) {
    const { index, kind, anchor, baseBytes, text } = frame.append
    const target = next[index]
    assert.ok(target)
    assert.equal(target.anchor, anchor)
    if (kind === 'assistant') {
      assert.equal(target.kind, 'assistant')
      assert.equal(Buffer.byteLength(target.text, 'utf8'), baseBytes)
      target.text += text
    } else {
      assert.equal(target.kind, 'tool')
      assert.equal(target.title, 'Thinking')
      assert.equal(target.info, undefined)
      assert.equal(Buffer.byteLength(target.body, 'utf8'), baseBytes)
      target.body += text
    }
  }
  return [...next, ...frame.messages]
}

export async function verifyReplicaStreamAppend({ ReplicaManager }) {
  {
    const collaboration = {
      id: 'collaboration_mode',
      category: 'other',
      type: 'select',
      name: 'Collaboration mode',
      value: 'default',
      choices: [
        { value: 'default', name: 'Default' },
        { value: 'plan', name: 'Plan' },
      ],
    }
    const session = makeSession({ config: [collaboration] })
    const frames = []
    const manager = new ReplicaManager({
      port: {
        async request(method) {
          if (method === 'sessions.open') return { session, entries: [], seq: 1, older: null }
        },
      },
      live: true,
      projectPath: null,
      maxCoalescedPatches: 1,
      emit(frame) {
        if (frame.op === 'thread') frames.push(frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    assert.equal(frames.at(-1).info.collaboration, 'default')
    const setConfig = (seq, config) =>
      manager.receivePatchBatch({
        sessionId: session.id,
        seq,
        patches: [{ op: 'session.update', changes: { config } }],
      })
    setConfig(2, [{ ...collaboration, value: 'plan' }])
    assert.equal(frames.at(-1).info.collaboration, 'plan')
    assert.equal(frames.at(-1).info.mode, null)
    setConfig(3, [])
    assert.equal(frames.at(-1).info.collaboration, undefined)
    await manager.close()
  }

  {
    const session = makeSession()
    const frames = []
    const manager = new ReplicaManager({
      port: {
        async request(method) {
          if (method === 'sessions.open')
            return {
              session,
              entries: [
                { kind: 'agent', id: 'a', streaming: true, markdown: 'Start', attachments: [] },
              ],
              seq: 1,
              older: null,
            }
        },
      },
      live: true,
      projectPath: null,
      emit(frame) {
        if (frame.op === 'thread') frames.push(frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    let seq = 1
    const patch = (change) =>
      manager.receivePatchBatch({ sessionId: session.id, seq: ++seq, patches: [change] })
    const append = (text) => patch({ op: 'entry.appendText', id: 'a', text })
    append('A')
    manager.setWindowVisible(false)
    append('B')
    await delay(60)
    assert.equal(frames.length, 1)
    manager.setWindowVisible(true)
    assert.equal(frames.length, 2)
    assert.equal(frames[1].append.text, 'AB')
    manager.setWindowVisible(false)
    append('C')
    await delay(300)
    assert.equal(frames.length, 3)
    assert.equal(frames[2].append.text, 'C')
    append('D')
    patch({ op: 'session.update', changes: { status: 'idle' } })
    assert.equal(frames.length, 4)
    assert.equal(frames[3].running, false)
    assert.equal(frames[3].append.text, 'D')
    manager.setWindowVisible(true)
    assert.equal(frames.length, 4)

    // An options read consumes patches before the next paint. The delta must
    // still include everything since the last frame, including both emoji halves.
    append('中\ud83d')
    assert.equal(manager.activeOptions(0).status, 'idle')
    assert.equal(frames.length, 4)
    append('\ude80')
    patch({ op: 'session.update', changes: { status: 'running' } })
    assert.equal(frames[4].append.baseBytes, Buffer.byteLength('StartABCD'))
    assert.equal(frames[4].append.text, '中🚀')

    append('🚀')
    patch({ op: 'session.update', changes: { status: 'idle' } })
    assert.equal(frames[5].append.baseBytes, Buffer.byteLength('StartABCD中🚀'))
    assert.equal(frames[5].append.text, '🚀')
    append('\ud83d')
    patch({ op: 'session.update', changes: { status: 'running' } })
    assert.equal(frames[6].append, undefined)
    assert.equal(frames[6].messages[0].text, 'StartABCD中🚀🚀\ud83d')
    await manager.close()
  }

  {
    const session = makeSession()
    let reads = 0
    let linked = false
    const history = Array.from({ length: 1000 }, (_, index) => ({
      id: 'old' + index,
      get kind() {
        reads++
        return 'agent'
      },
      markdown: 'Older response',
      streaming: false,
      attachments: [],
    }))
    const tail = { kind: 'agent', id: 'tail', streaming: true, markdown: 'Start', attachments: [] }
    const frames = []
    const manager = new ReplicaManager({
      port: {
        async request(method) {
          if (method === 'sessions.open')
            return {
              session,
              entries: [...history, tail],
              seq: 1,
              older: 10,
              plan: { kind: 'plan', id: 'plan', items: [], updatedAt: 42 },
            }
        },
      },
      live: true,
      isChild: (parent, child) => linked && parent === session.id && child === 'child',
      projectPath: null,
      maxCoalescedPatches: 1,
      emit(frame) {
        if (frame.op === 'thread') frames.push(frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    const first = frames[0]
    assert.ok(reads > 0)
    reads = 0
    for (let seq = 2; seq <= 51; seq++) {
      manager.receivePatchBatch({
        sessionId: session.id,
        seq,
        patches: [{ op: 'entry.appendText', id: tail.id, text: '中' }],
      })
      const frame = frames.at(-1)
      assert.equal(frame.from, 1001)
      assert.equal(frame.append.baseBytes, 5 + (seq - 2) * 3)
      assert.deepEqual(frame.info.taskPlan, first.info.taskPlan)
    }
    assert.equal(reads, 0)
    assert.equal(first.messages.at(-1).text, 'Start')
    assert.equal(manager.findEntry(0, tail.id).markdown, 'Start' + '中'.repeat(50))
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 52,
      patches: [
        { op: 'entry.appendText', id: tail.id, text: 'A' },
        { op: 'session.update', changes: { title: 'Updated' } },
        { op: 'entry.appendText', id: tail.id, text: 'B' },
      ],
    })
    assert.equal(frames.at(-1).append.text, 'AB')
    assert.equal(frames.at(-1).append.baseBytes, 155)
    assert.equal(frames.at(-1).info.title, 'Updated')
    assert.deepEqual(frames.at(-1).info.taskPlan, first.info.taskPlan)
    const count = frames.length
    for (const seq of [53, 54]) {
      manager.receivePatchBatch({
        sessionId: session.id,
        seq,
        patches: [{ op: 'session.update', changes: { status: 'idle' } }],
      })
    }
    assert.equal(frames.length, count + 1)
    assert.equal(frames.at(-1).running, false)
    assert.equal(frames.at(-1).from, 1001)
    assert.deepEqual(frames.at(-1).messages, [])
    assert.deepEqual(frames.at(-1).info.taskPlan, first.info.taskPlan)
    assert.equal(reads, 0)
    assert.equal(first.messages.at(-1).text, 'Start')
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 55,
      patches: [{ op: 'entry.update', id: 'old3', changes: { markdown: 'Changed' } }],
    })
    assert.equal(frames.at(-1).from, 3)
    assert.equal(frames.at(-1).messages.at(-1).text, 'Start' + '中'.repeat(50) + 'AB')
    let seq = 55
    const send = (...patches) =>
      manager.receivePatchBatch({ sessionId: session.id, seq: ++seq, patches })
    send({
      op: 'entry.add',
      entry: {
        kind: 'tool',
        id: 'cmd',
        title: 'Run',
        toolKind: 'execute',
        status: 'in_progress',
        permission: null,
        permissionResult: null,
        content: [],
        locations: [],
      },
    })
    reads = 0
    send(
      { op: 'entry.appendOutput', id: 'cmd', text: 'First line\n' },
      { op: 'session.update', changes: { title: 'Tool' } },
    )
    const output = frames.at(-1)
    send({ op: 'entry.appendOutput', id: 'cmd', text: 'Second line' })
    assert.equal(output.info.title, 'Tool')
    assert.equal(output.messages[0].body, 'First line')
    assert.equal(frames.at(-1).from, 1001)
    assert.equal(frames.at(-1).messages.length, 1)
    assert.equal(frames.at(-1).messages[0].body, 'First line\nSecond line')
    assert.deepEqual(frames.at(-1).info.taskPlan, first.info.taskPlan)
    assert.equal(reads, 0)

    send({ op: 'entry.add', entry: { id: 'link', kind: 'subagent', sessionId: 'child' } })
    assert.equal(manager.showsChild(session.id, 'child'), false)
    for (const visible of [true, false]) {
      linked = visible
      manager.refreshChildLinks(session.id)
      send({ op: 'session.update', changes: { updatedAt: seq } })
      assert.equal(manager.showsChild(session.id, 'child'), visible)
      assert.equal(frames.at(-1).from, 1002)
      assert.equal(frames.at(-1).messages.length, visible ? 1 : 0)
    }
    send({
      op: 'entry.add',
      entry: { kind: 'compaction', id: 'compact', status: 'in_progress', summary: 'Older' },
    })
    reads = 0
    send({ op: 'entry.appendText', id: 'compact', text: ' messages' })
    assert.equal(frames.at(-1).from, 1002)
    assert.equal(frames.at(-1).messages[0].body, 'Older messages')
    assert.equal(reads, 0)
    await manager.close()
  }

  // 1. Live mode emits compact tail-append frames for streaming assistant & thinking text,
  //    falls back on prefix rewrite, keeps full replay for watch/page/reset, and preserves bindings.
  {
    const session = makeSession()
    const emitted = []
    let clientMessages = []
    const port = {
      async request(method) {
        if (method === 'sessions.open') {
          return {
            session,
            entries: [
              { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'Explain' }] },
              { kind: 'thought', id: 't1', markdown: 'Plan: ' },
              { kind: 'agent', id: 'a1', markdown: 'Start', attachments: [], streaming: true },
            ],
            seq: 1,
            older: 10,
            plan: null,
          }
        }
        if (method === 'sessions.page') {
          return {
            entries: [{ kind: 'user', id: 'u0', content: [{ type: 'text', text: 'Earlier' }] }],
            older: null,
          }
        }
        return undefined
      },
    }

    const manager = new ReplicaManager({
      port,
      projectPath: null,
      live: true,
      batchWindowMs: 5,
      emit: (frame) => {
        emitted.push(frame)
        if (frame.op === 'thread') clientMessages = applyFrame(clientMessages, frame)
      },
    })

    await manager.attachNewSession(0, session.id)
    assert.equal(emitted.at(-1).from, 0)
    assert.equal('append' in emitted.at(-1), false)
    const thoughtAnchor = clientMessages[1].anchor
    const replyAnchor = clientMessages[2].anchor
    assert.match(replyAnchor, /^[a-f0-9]{64}$/)

    // Streaming assistant chunks emit only suffixes with advancing UTF-8 baseBytes.
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 2,
      patches: [{ op: 'entry.appendText', id: 'a1', text: ' 中文' }],
    })
    await delay(20)
    const chunk1 = emitted.at(-1)
    assert.deepEqual(chunk1.messages, [])
    assert.equal(chunk1.from, 3)
    assert.deepEqual(chunk1.append, {
      index: 2,
      kind: 'assistant',
      anchor: replyAnchor,
      baseBytes: 5,
      text: ' 中文',
    })

    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 3,
      patches: [{ op: 'entry.appendText', id: 'a1', text: '\n```sh\necho ok\n```' }],
    })
    await delay(20)
    const chunk2 = emitted.at(-1)
    assert.deepEqual(chunk2.messages, [])
    assert.equal(chunk2.append.baseBytes, Buffer.byteLength('Start 中文', 'utf8'))
    assert.equal(chunk2.append.text, '\n```sh\necho ok\n```')

    // Thinking entry append also streams in place without resending prefix or trailing messages.
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 4,
      patches: [{ op: 'entry.appendText', id: 't1', text: 'step 2' }],
    })
    await delay(20)
    const thoughtChunk = emitted.at(-1)
    assert.deepEqual(thoughtChunk.messages, [])
    assert.equal(thoughtChunk.from, 3)
    assert.deepEqual(thoughtChunk.append, {
      index: 1,
      kind: 'thinking',
      anchor: thoughtAnchor,
      baseBytes: 6,
      text: 'step 2',
    })

    // Finishing the turn keeps lastSent in sync so live bindings (fork/replyCommand) work.
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 5,
      patches: [
        { op: 'entry.update', id: 'a1', changes: { streaming: false } },
        { op: 'session.update', changes: { status: 'ready' } },
      ],
    })
    assert.equal(manager.forkReplyEntry(0, session.id, replyAnchor), 'a1')
    assert.equal(manager.hasReplyCommand(0, session.id, replyAnchor, 'echo ok', 'linux'), true)

    // Prefix rewrite via entry.update falls back to full message replacement (no append).
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 6,
      patches: [{ op: 'entry.update', id: 'a1', changes: { markdown: 'Rewritten reply!' } }],
    })
    await delay(20)
    const rewriteFrame = emitted.at(-1)
    assert.equal(rewriteFrame.from, 2)
    assert.equal('append' in rewriteFrame, false)
    assert.equal(clientMessages[2].text, 'Rewritten reply!')

    // Pagination and watch still emit full from: 0 snapshots without append.
    await manager.loadOlderPage(0)
    const pageFrame = emitted.at(-1)
    assert.equal(pageFrame.from, 0)
    assert.equal('append' in pageFrame, false)
    assert.equal(clientMessages[0].text, 'Earlier')

    await manager.watch(0)
    const watchFrame = emitted.at(-1)
    assert.equal(watchFrame.from, 0)
    assert.equal('append' in watchFrame, false)

    await manager.close()
  }

  // 2. Test-host mode (live: false) preserves v1 full-message tail replacement (no append).
  {
    const session = makeSession({ id: 'sess-test', agentId: 'fake-agent' })
    const emitted = []
    const port = {
      async request(method) {
        if (method === 'sessions.open') {
          return {
            session,
            entries: [
              { kind: 'user', id: 'u1', content: [{ type: 'text', text: 'hi' }] },
              { kind: 'agent', id: 'a1', markdown: 'one', attachments: [], streaming: true },
            ],
            seq: 1,
            older: null,
            plan: null,
          }
        }
        return undefined
      },
    }
    const manager = new ReplicaManager({
      port,
      projectPath: '/workspace/app',
      live: false,
      batchWindowMs: 5,
      emit: (frame) => emitted.push(frame),
    })

    await manager.attachNewSession(0, session.id)
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 2,
      patches: [{ op: 'entry.appendText', id: 'a1', text: ' two' }],
    })
    await delay(20)
    const frame = emitted.at(-1)
    assert.equal(frame.from, 1)
    assert.equal('append' in frame, false)
    assert.deepEqual(frame.messages, [{ kind: 'assistant', text: 'one two' }])

    await manager.close()
  }

  // Directory links are authoritative, and clocks begin only on observed transitions.
  {
    const session = makeSession()
    const child = makeSession({ id: 'kid', parentId: session.id, origin: 'subagent' })
    let endedAt = 33
    const plan = {
      kind: 'plan',
      id: 'p1',
      items: [
        {
          content: 'Draft',
          status: 'in_progress',
          priority: 'high',
          sessionIds: ['kid', 'kid', 'foreign'],
        },
        { content: 'Review', status: 'pending', priority: 'high' },
      ],
      updatedAt: 101,
    }
    const emitted = []
    const manager = new ReplicaManager({
      port: {
        async request(method) {
          if (method === 'sessions.open') return { session, entries: [plan], seq: 1, older: null }
        },
      },
      projectPath: null,
      live: true,
      maxCoalescedPatches: 1,
      planSessions: {
        planChildren: (parentId) => (parentId === session.id ? { kid: child } : {}),
        rawSummary: () => ({ ...session, lastTurn: { endedAt, reason: 'cancelled' } }),
      },
      emit: (frame) => {
        if (frame.op === 'thread') emitted.push(frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    const latest = () => emitted.at(-1).info.taskPlan
    assert.deepEqual(latest().steps, [{ children: ['kid'] }, {}])
    assert.equal(latest().stoppedAt, undefined)
    const update = (seq, status) => {
      const items = [
        { ...plan.items[0], status: 'completed' },
        { ...plan.items[1], status },
      ]
      manager.receivePatchBatch({
        sessionId: session.id,
        seq,
        patches: [{ op: 'entry.update', id: plan.id, changes: { items } }],
      })
    }
    update(2, 'in_progress')
    const started = latest().steps[1].startedAt
    assert.ok(Number.isSafeInteger(started))
    update(3, 'completed')
    assert.equal(latest().steps[1].startedAt, started)
    assert.ok(latest().steps[1].durationMs >= 0)
    assert.equal(latest().steps[0].durationMs, undefined)
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 4,
      patches: [{ op: 'session.update', changes: { status: 'ready' } }],
    })
    assert.equal(latest().stoppedAt, undefined)
    endedAt = 305
    manager.refreshPlanTime(session.id)
    await delay(35)
    assert.equal(latest().stoppedAt, 305)
    await manager.close()
  }

  // A plan outside the loaded page stays in the header and accepts live updates.
  {
    const session = makeSession()
    const plan = {
      kind: 'plan',
      id: 'p1',
      items: [{ content: 'Read', status: 'in_progress', priority: 'high' }],
      updatedAt: 101,
    }
    const emitted = []
    const manager = new ReplicaManager({
      port: {
        async request(method) {
          if (method === 'sessions.open') {
            const entries = [{ kind: 'agent', id: 'a1', markdown: 'Reading', streaming: true }]
            return { session, entries, seq: 1, older: 10, plan }
          }
          if (method === 'sessions.page') return { entries: [plan], older: null }
        },
      },
      projectPath: null,
      live: true,
      maxCoalescedPatches: 1,
      emit: (frame) => {
        if (frame.op === 'thread') emitted.push(frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    const latest = () => emitted.at(-1)
    assert.deepEqual(latest().info.taskPlan, {
      current: true,
      body: '[>] Read',
      updatedAt: 101,
    })
    assert.equal(latest().messages.length, 1)
    const items = [
      { content: 'Read', status: 'completed', priority: 'high' },
      { content: 'Check', status: 'in_progress', priority: 'high' },
    ]
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 2,
      patches: [{ op: 'entry.update', id: 'p1', changes: { items, updatedAt: 202 } }],
    })
    assert.equal(latest().info.taskPlan.body, '[x] Read\n[>] Check')
    assert.deepEqual(latest().messages, [])
    await manager.loadOlderPage(0)
    assert.deepEqual(
      latest().messages.map((m) => m.kind),
      ['assistant'],
    )
    assert.deepEqual(latest().info.taskPlan, {
      current: true,
      updatedAt: 202,
      body: '[x] Read\n[>] Check',
    })
    const entry = { kind: 'user', id: 'u2', content: [{ type: 'text', text: 'Also test' }] }
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 3,
      patches: [{ op: 'entry.add', entry: { ...entry, steered: true } }],
    })
    assert.equal(latest().info.taskPlan.current, true)
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 4,
      patches: [{ op: 'entry.add', entry: { ...entry, id: 'u3' } }],
    })
    assert.equal(latest().info.taskPlan.current, false)
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 5,
      patches: [{ op: 'entry.add', entry: { ...plan, id: 'p2', items, updatedAt: 303 } }],
    })
    assert.deepEqual(latest().info.taskPlan, {
      current: true,
      updatedAt: 303,
      body: '[x] Read\n[>] Check',
    })
    assert.deepEqual(latest().messages, [])
    manager.receivePatchBatch({
      sessionId: session.id,
      seq: 6,
      patches: [{ op: 'entry.update', id: 'p2', changes: { items: [] } }],
    })
    assert.equal(latest().info.taskPlan.body, '')
    assert.deepEqual(latest().messages, [])
    manager.receivePatchBatch({ sessionId: session.id, seq: 7, patches: [{ op: 'thread.reset' }] })
    assert.equal(latest().info.taskPlan, undefined)
    await manager.close()
  }

  // 3. Live ReplicaManager resolves user entries with from.handoff via reviewEntry()
  //    and rejects ordinary user entries.
  {
    const session = makeSession({ id: 'sess-handoff-replica' })
    let clientMessages = []
    const port = {
      async request(method) {
        if (method === 'sessions.open') {
          return {
            session,
            entries: [
              { kind: 'user', id: 'u-normal', content: [{ type: 'text', text: 'Run check' }] },
              {
                kind: 'user',
                id: 'u-handoff',
                content: [{ type: 'text', text: 'raw handoff body' }],
                from: {
                  sessionId: 'sess-bot',
                  title: 'Ops Bot',
                  ended: { agentName: 'Codex', stopReason: 'end_turn' },
                  handoff: {
                    id: 'ho-rep-1',
                    botId: 'bot-rep-1',
                    name: 'Ops Bot',
                    title: 'Staging audit',
                    status: 'completed',
                    result: 'All green.',
                    tookMs: 5_000,
                    files: [{ name: 'audit.md', path: 'out/audit.md', bytes: 1024 }],
                  },
                },
              },
            ],
            seq: 1,
            older: null,
            plan: null,
          }
        }
        return undefined
      },
    }
    const manager = new ReplicaManager({
      port,
      projectPath: null,
      live: true,
      batchWindowMs: 5,
      emit: (frame) => {
        if (frame.op === 'thread') clientMessages = applyFrame(clientMessages, frame)
      },
    })
    await manager.attachNewSession(0, session.id)
    assert.equal(clientMessages.length, 2)
    assert.equal(clientMessages[0].kind, 'user')
    assert.equal(clientMessages[1].kind, 'tool')
    assert.equal(clientMessages[1].info?.review?.kind, 'bot_handoff_result')
    assert.equal(manager.reviewEntry(0, session.id, clientMessages[0].anchor), undefined)
    const resolved = manager.reviewEntry(0, session.id, clientMessages[1].anchor)
    assert.equal(resolved?.kind, 'user')
    assert.equal(resolved?.id, 'u-handoff')
    await manager.close()
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'replica.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyReplicaStreamAppend(module)
  console.log('Replica stream-append checks passed.')
}
