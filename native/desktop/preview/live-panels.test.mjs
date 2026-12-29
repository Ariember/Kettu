import assert from 'node:assert/strict'
import { readFile, realpath } from 'node:fs/promises'
import { setImmediate } from 'node:timers/promises'
import { URL } from 'node:url'

// The user's real logs, prompts, accounts and tools never enter this suite.
export async function verifyLivePanels(LiveClient, LiveMediaGrantStore) {
  const privateText = 'private-provider-field'
  const mediaGrants = new LiveMediaGrantStore()
  const fixture = await realpath(new URL('../assets/kettu-apple-touch-icon.png', import.meta.url))
  const png = await readFile(fixture)
  const data = png.toString('base64')
  const mimeType = 'image/png'
  const hash = 'a'.repeat(64)
  const token = 'b'.repeat(26)
  const image = { type: 'ref', ref: { kind: 'image', mimeType, data } }
  const session = {
    id: 'saved',
    origin: 'user',
    agentId: 'codex',
    status: 'ready',
    projectPath: '/work',
    config: [],
    createdAt: 1,
    updatedAt: 2,
    queue: [
      { id: 'plain', content: [{ type: 'text', text: 'notes.md' }] },
      {
        id: 'file',
        content: [{ type: 'ref', ref: { kind: 'attachment', attachment: { name: 'notes.md' } } }],
      },
      { id: 'managed', kettu: true, content: [{ type: 'text', text: 'notes.md' }] },
    ],
    queuePaused: false,
    sideChat: {
      route: 'codex',
      answerAgent: null,
      entries: [
        { id: 'a', agentId: 'codex', question: 'Why?', answer: 'Because.', status: 'answered' },
        { id: 'b', agentId: 'fake-agent', question: privateText, answer: '', status: 'answered' },
      ],
    },
  }
  const status = {
    id: 'codex',
    name: 'Codex',
    state: 'ready',
    account: { kind: 'account', tier: 'Pro', email: privateText, label: privateText },
    limits: [
      {
        window: 'five_hour',
        label: '5-hour',
        usedPercent: 25,
        state: 'ok',
        resetsAt: 5,
        observedAt: 1,
      },
    ],
  }
  const part = { kind: 'tool-call', label: privateText, preview: privateText }
  const request = {
    id: privateText,
    turnId: privateText,
    model: 'model-1',
    raw: privateText,
    error: privateText,
    sentAt: 100,
    endedAt: 200,
    status: 'done',
    stop: privateText,
    records: 3,
    tokens: { input: 4, output: 10, cacheRead: 3, cacheWrite: null, reasoning: 5 },
    actions: [{ kind: 'read', count: 2, label: privateText }],
    sent: [{ ...part, kind: 'prompt' }],
    received: [part, { ...part, count: 3 }],
  }
  const log = {
    source: 'codex',
    turns: [{ prompt: privateText, requests: [request, { ...request, id: 'two' }] }],
    before: null,
  }
  let readLog = () => log
  let release
  const calls = []
  const frames = []
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'agents.list':
          return [status]
        case 'projects.list':
          return []
        case 'sessions.list':
          return [session]
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
        case 'sessions.cancel':
          return
        case 'sessions.open':
          return {
            session: globalThis.structuredClone(session),
            entries: [
              {
                kind: 'user',
                id: 'main',
                content: [
                  { type: 'text', text: 'Check the files' },
                  { type: 'ref', ref: { kind: 'image', mimeType, blob: hash } },
                ],
              },
              {
                kind: 'tool',
                id: 'photo',
                title: 'Generate image',
                toolKind: 'other',
                status: 'completed',
                content: [{ type: 'markdown', markdown: 'Output' }, image],
                locations: [{ path: 'ignore.png' }],
                permission: null,
                permissionResult: null,
              },
            ],
            seq: 1,
            older: null,
          }
        case 'sessions.blob':
          return { mimeType, bytes: png }
        case 'media.open':
          return {
            kind: 'granted',
            grant: {
              url: `kettu-media://${token}/image.png`,
              kind: 'image',
              mimeType,
              size: png.length,
            },
          }
        case 'sessions.context':
          return { outsideWire: privateText }
        case 'sessions.modelRequestsOverview':
          return {
            source: 'codex',
            requests: 109,
            costUsd: null,
            tokens: request.tokens,
            turns: { [privateText]: 4 },
            system: { preview: privateText },
          }
        case 'sessions.modelRequests':
          return readLog(params)
        case 'sessions.sideAsk':
          return { outcome: 'started' }
        default:
          throw new Error('Unexpected call ' + method)
      }
    },
  }
  const planReady = Promise.withResolvers()
  const client = new LiveClient(
    port,
    (frame) => {
      frames.push(frame)
      if (frame.op === 'thread' && frame.info.plan) planReady.resolve()
    },
    { mediaGrants },
  )
  const send = (data) => client.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
  const take = () => {
    assert(!JSON.stringify(frames).includes(privateText), 'private provider data on the pipe')
    return frames.splice(0)
  }
  async function invoke(data) {
    send(data)
    await client.drain()
    return take()
  }
  const ask = { op: 'sideask', token: 42, question: 'Explain', quote: 'line one' }
  const read = { op: 'requests', token: 18 }
  const open = { op: 'open', session: 'saved', epoch: 1 }
  try {
    await client.start()
    take()
    assert.equal((await invoke(ask))[0].error, 'session_not_started')
    const [thread, side] = await invoke(open)
    assert.equal(thread.op, 'thread')
    assert(!JSON.stringify(thread).includes(data))
    const [user, tool] = thread.messages
    assert.deepEqual(user.images[0].source, { kind: 'blob', hash })
    assert.deepEqual(tool.info.images, [
      { source: { kind: 'entry', entry: 'photo', index: 1 }, mimeType },
    ])
    assert.equal(tool.info.generatedImages, true)
    const readImage = async (source) => {
      const [reply] = await invoke({ op: 'threadmedia', token: 27, source })
      assert.equal(reply.op, 'threadmedia')
      assert.equal(reply.epoch, 1)
      assert.equal(reply.token, 27)
      return reply.result
    }
    const expected = {
      status: 'ready',
      mimeType,
      size: png.length,
      width: png.readUInt32BE(16),
      height: png.readUInt32BE(20),
      base64: data,
    }
    assert.deepEqual(await readImage(user.images[0].source), expected)
    assert.deepEqual(calls.at(-1), ['sessions.blob', { sessionId: 'saved', hash }])
    assert.deepEqual(await readImage(tool.info.images[0].source), expected)
    const grant = (sessionId) =>
      mediaGrants.handle({
        type: 'host:media-grant',
        grant: { sessionId, token, path: fixture, mimeType },
      })
    // Even an existing local file needs a matching, session-scoped host grant.
    for (const sessionId of [null, 'other']) {
      grant(sessionId)
      assert.equal((await readImage({ kind: 'file', path: fixture })).status, 'forbidden')
    }
    grant('saved')
    const path = 'image%20one.png'
    assert.deepEqual(await readImage({ kind: 'file', path }), expected)
    assert.deepEqual(calls.at(-1), [
      'media.open',
      { sessionId: 'saved', projectPath: '/work', path },
    ])
    mediaGrants.clear()
    assert.equal((await readImage({ kind: 'file', path: fixture })).status, 'forbidden')
    assert.deepEqual(thread.queue, [
      { entry: 'plain', text: 'notes.md', editable: true },
      { entry: 'file', text: 'notes.md' },
      { entry: 'managed', text: 'notes.md' },
    ])
    // A saved conversation can open before discovery. Its plan should arrive
    // without reopening the conversation or replaying the message history.
    assert.equal(thread.info.plan, null)
    await client.loadAgents()
    const timeout = setTimeout(() => planReady.reject(new Error('Missing plan update')), 3000)
    try {
      await planReady.promise
    } finally {
      clearTimeout(timeout)
    }
    const [agents, updated] = take()
    assert.equal(agents.op, 'agents')
    assert.equal(updated.epoch, 1)
    assert.deepEqual(updated.messages, [])
    assert.equal(updated.info.plan.label, 'Pro')
    assert.equal(updated.info.plan.limits[0].usedPercent, 25)
    assert.equal(side.epoch, 1)
    assert.equal(side.chat.route, 'codex')
    assert.equal(side.chat.entries.length, 1)
    assert.equal(side.chat.entries[0].answer, 'Because.')
    assert.equal(side.chat.omitted, 1)
    for (const data of [
      { ...ask, agentId: 'other' },
      { ...read, sessionId: 'other' },
      { ...read, older: privateText },
      { ...read, older: -1 },
      { ...read, older: 1, refresh: 2 },
      { op: 'threadmedia', token: 25, source: { kind: 'file', path: 'a.png', sessionId: 'other' } },
      { op: 'records', token: 1, turn: 'turn-1' },
      { op: 'context', force: true },
    ]) {
      const before = calls.length
      assert.equal((await invoke(data))[0].op, 'error')
      assert.equal(calls.length, before)
    }
    assert.deepEqual(await invoke(ask), [
      { v: 1, op: 'sideack', id: 0, epoch: 1, token: 42, ok: true },
    ])
    assert.deepEqual(calls.at(-1), [
      'sessions.sideAsk',
      { sessionId: 'saved', question: 'Explain', quote: 'line one' },
    ])
    assert.deepEqual(await invoke({ op: 'context' }), [
      { v: 1, op: 'context', id: 0, epoch: 1, failed: false },
    ])
    const [result] = await invoke(read)
    assert.equal(result.token, 18)
    assert.equal(result.epoch, 1)
    const [first, second] = result.page.rows
    assert.equal(result.page.source, 'codex')
    assert.equal(result.page.summary.requests, 109)
    assert.equal(result.page.summary.tokens.input, 4)
    assert.equal(first.turnPrompt, '')
    assert.equal(first.turn, second.turn)
    assert.deepEqual(first.actions, ['read'])
    assert.equal(first.toolName, undefined)
    assert.notEqual(first.id, second.id)
    assert.equal(first.prompt, 'model-1')
    assert.equal(first.elapsed, 100)
    assert.equal(first.tools, 2)
    assert.equal(first.tokens.output, 10)
    assert.deepEqual(first.received, [{ label: 'tool-call', count: 4, error: false, preview: '' }])
    readLog = ({ before }) =>
      before === privateText
        ? { ...log, turns: [{ id: 'earlier', index: 3, requests: [{ ...request, id: 'old' }] }] }
        : {
            ...log,
            before: privateText,
            turns: [
              {
                id: privateText,
                prompt: 'Check the files',
                requests: Array.from({ length: 51 }, (_, id) => ({
                  ...request,
                  id: String(id),
                  actions: [
                    { kind: 'thinking', count: 1 },
                    { kind: 'tool', label: 'manage_task', count: 3 },
                    { kind: 'reply', count: 1 },
                  ],
                })),
              },
            ],
          }
    const [bounded] = await invoke(read)
    assert.equal(bounded.page.rows.length, 50)
    assert.equal(bounded.page.more, true)
    assert.equal(bounded.page.rows[0].turnIndex, 4)
    assert.equal(bounded.page.rows[0].turnPrompt, 'Check the files')
    assert.equal(bounded.page.rows[0].toolName, 'manage_task')
    assert.equal(bounded.page.rows[0].tools, 3)
    assert.deepEqual(bounded.page.rows[0].actions, ['thinking', 'tool', 'reply'])
    const [split] = await invoke({ ...read, token: 19, older: 18 })
    assert.equal(split.page.rows.length, 1)
    assert.equal(split.page.rows[0].turn, bounded.page.rows[0].turn)
    assert.notEqual(split.page.rows[0].id, bounded.page.rows[0].id)
    assert.equal(split.page.more, true)
    assert.equal((await invoke({ ...read, token: 20, older: 18 }))[0].page, null)
    const [earlier] = await invoke({ ...read, token: 21, older: 19 })
    assert.equal(earlier.page.rows[0].turnIndex, 3)
    assert.notEqual(earlier.page.rows[0].turn, split.page.rows[0].turn)
    assert.equal(earlier.page.more, false)
    assert.equal(calls.at(-1)[1].before, privateText)
    const [refreshed] = await invoke({ ...read, token: 22, refresh: 21 })
    assert.equal(refreshed.page.merge, true)
    assert.equal(refreshed.page.more, false)
    const [reopened] = await invoke({ ...read, token: 23 })
    assert.equal(reopened.page.more, true)

    // A growing last turn pushes the partially loaded previous turn off the host's newest page.
    const turn = (turnId, size) => ({
      id: turnId,
      prompt: privateText,
      requests: Array.from({ length: size }, (_, i) => ({ ...request, turnId, id: String(i) })),
    })
    const a = turn('A', 30)
    readLog = () => ({ ...log, turns: [a, turn('B', 30)] })
    const [original] = await invoke({ ...read, token: 24 })
    assert.equal(original.page.rows.length, 50)
    assert.equal(original.page.more, true)
    readLog = ({ before }) =>
      before === privateText
        ? { ...log, turns: [a] }
        : { ...log, turns: [turn('B', 50)], before: privateText }
    const [grown] = await invoke({ ...read, token: 25, refresh: 24 })
    assert.equal(grown.page.merge, true)
    assert.equal(grown.page.more, true)
    const [prefix] = await invoke({ ...read, token: 26, older: 25 })
    assert.equal(prefix.page?.rows.length, 10)
    assert.equal(calls.at(-1)[1].before, privateText)
    assert.equal(prefix.page.more, false)
    assert.equal(prefix.page.rows[0].turn, original.page.rows[0].turn)
    assert.equal(new Set([...prefix.page.rows, ...original.page.rows].map((r) => r.id)).size, 60)

    const grownLog = readLog
    readLog = () => ({ ...log, turns: [a, turn('B', 30)] })
    await invoke({ ...read, token: 31 })
    readLog = grownLog
    const [earlyScroll] = await invoke({ ...read, token: 32, older: 31 })
    assert.deepEqual(earlyScroll.page.rows, prefix.page.rows)
    assert.equal(earlyScroll.page.more, false)

    const retained = Array.from({ length: 55 }, (_, i) => turn('turn-' + i, 1))
    retained[0].requests[0].dropped = 3
    readLog = () => ({ ...log, source: 'acp', whole: true, latest: true, turns: retained })
    const [acp] = await invoke({ ...read, token: 27 })
    assert.equal(acp.page.rows.length, 50)
    assert.equal(acp.page.more, true)
    assert.equal(acp.page.latest, true)
    assert.equal(acp.page.summary.requests, 55)
    const [retainedStart] = await invoke({ ...read, token: 28, older: 27 })
    assert.equal(retainedStart.page.rows.length, 5)
    assert.equal(retainedStart.page.rows[0].dropped, 3)
    assert.equal(retainedStart.page.more, false)
    retained.push(turn('turn-55', 1))
    const [appended] = await invoke({ ...read, token: 29, refresh: 28 })
    assert.equal(appended.page.merge, true)
    assert.equal(appended.page.more, false)
    retained.shift()
    const [evicted] = await invoke({ ...read, token: 30, refresh: 29 })
    assert(!evicted.page.merge)
    assert.equal(evicted.page.more, true)
    assert.equal(evicted.page.summary.requests, 55)
    retained[0].requests[0].dropped = 1
    const [cut] = await invoke({ ...read, token: 33, refresh: 30 })
    assert(!cut.page.merge)
    assert.equal(cut.page.more, true)
    readLog = () => {
      throw new Error(privateText)
    }
    assert.equal((await invoke(read))[0].page, null)
    readLog = () =>
      new Promise((resolve) => {
        release = () => resolve(log)
      })
    send(read)
    send({ op: 'cancel' })
    send({ op: 'detach', epoch: 1 })
    send({ ...open, epoch: 2 })
    await setImmediate()
    assert(calls.some(([method]) => method === 'sessions.cancel'))
    assert(take().some((frame) => frame.op === 'thread' && frame.epoch === 2))
    release()
    await client.drain()
    assert.deepEqual(take(), [])
    assert(!calls.some(([method]) => method === 'sessions.modelRequestRaw'))
  } finally {
    release?.()
    await client.close()
  }
}
