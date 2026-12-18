// Exercise the actual pipe dispatcher against a simulated local host. No profile or agent is used.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

export async function verifyLiveSessions(LiveClient) {
  const hidden = 'private-host-field-041'
  const projectPath = path.resolve('session-project')
  const saved = {
    id: 'saved',
    title: 'Generated',
    agentId: 'codex',
    status: 'closed',
    projectPath,
    origin: 'user',
    createdAt: 1,
    updatedAt: 2,
    pinnedAt: null,
    archivedAt: null,
    permissionCount: 0,
    parentId: null,
    acpSessionId: hidden,
    provider: { providerId: hidden },
    error: hidden,
  }
  const other = { ...saved, id: 'other', pinnedAt: 1 }
  const child = { ...saved, id: 'child', parentId: 'other' }
  const excluded = [
    { ...saved, id: 'fake', agentId: 'fake-agent' },
    { ...saved, id: 'prepared', prepared: {} },
    { ...saved, id: 'subagent', origin: 'subagent' },
    { ...saved, id: 'bot', origin: 'bot_main' },
  ]
  const scratch = { ...saved, id: 'scratch', scratch: true }
  const records = [saved, other, child, scratch]
  const project = { name: 'Project', path: projectPath, missing: false }
  const unrelated = { name: 'Other', path: path.resolve('unrelated'), missing: false }
  let projects = [project]
  const calls = []
  const frames = []
  const params = (name) => calls.filter(([method]) => method === name).map(([, data]) => data)
  const mutations = () =>
    calls.filter(([name]) => /^sessions\.(rename|pin|archive|unarchive)$/.test(name))
  let client
  let lookup
  let snapshot = {}
  let nextSnapshot
  let work = []
  let archivedPage
  let afterWrite
  let rejectWrite = false
  let ignoreWrite = false
  let broadcast = false
  const port = {
    async request(method, data) {
      calls.push([method, data])
      const record = records.find((row) => row.id === data?.sessionId)
      switch (method) {
        case 'projects.list':
          if (!projects) throw new Error(hidden)
          return projects
        case 'agents.list':
          return []
        case 'sessions.list':
          return [...records, ...excluded].map((row) => ({ ...row }))
        case 'sessions.listArchived':
          return (
            archivedPage ?? {
              items: data.cursor
                ? [{ summary: { ...saved, id: 'older', archivedAt: 1 } }]
                : [
                    ...records.filter((row) => row.archivedAt !== null),
                    ...excluded.map((row) => ({ ...row, archivedAt: 4 })),
                    other,
                  ].map((summary) => ({ summary: { ...summary }, parentTitle: hidden })),
              nextCursor: data.cursor ? null : hidden,
              projectFacets: [hidden],
            }
          )
        case 'sessions.summary':
          return lookup ?? { summary: { ...record } }
        case 'sessions.snapshot':
          await nextSnapshot?.()
          return {
            session: { ...record, queue: [], ...snapshot },
            entries: [{ id: hidden }],
          }
        case 'sessions.runningWork':
          return { sessions: work }
        case 'sessions.open':
          return {
            session: {
              ...record,
              title: 'Agent title',
              config: [],
              queue: [],
              queuePaused: false,
              usage: null,
              error: null,
            },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.show':
        case 'sessions.unwatch':
          return
        case 'sessions.rename':
        case 'sessions.pin':
        case 'sessions.archive':
        case 'sessions.unarchive':
          if (rejectWrite) throw new Error(hidden)
          if (afterWrite) {
            lookup = { summary: afterWrite }
            return
          }
          if (ignoreWrite) return
          if (method === 'sessions.rename') record.title = data.title ?? 'Generated'
          if (method === 'sessions.pin') record.pinnedAt = data.pinned ? 3 : null
          if (method === 'sessions.archive') {
            record.archivedAt = 4
            record.pinnedAt = null
          }
          if (method === 'sessions.unarchive') record.archivedAt = null
          if (broadcast) client.receive({ type: 'session.summary', summary: { ...record } })
          return
        default:
          throw new Error('Unexpected host operation')
      }
    },
  }
  const remembered = []
  async function connect() {
    client = new LiveClient(
      port,
      (frame) => {
        assert(!JSON.stringify(frame).includes(hidden))
        frames.push(frame)
      },
      {
        profile: '',
        settings: { remember: async (id) => remembered.push(id) },
        agentsReady: () => Promise.resolve(),
      },
    )
    await client.start()
    const catalog = frames.shift()
    assert.equal(catalog.op, 'catalog')
    assert.deepEqual(params('sessions.list').at(-1), { excludeArchived: true })
    return catalog.sessions
  }
  let token = 0
  const send = (request) => client.processLine(JSON.stringify({ v: 1, id: 1, ...request }))
  const service = (data, id = 1, name = 'sessions') =>
    send({ op: 'service', service: name, id, token: ++token, data })
  async function invoke(data, id, name) {
    service(data, id, name)
    await client.drain()
    const frame = frames.pop()
    assert.equal(frame.op, 'service')
    assert.equal(frame.token, token)
    assert.equal(frame.id, id ?? 1)
    return frame
  }
  const remember = () => invoke({ action: 'remember', session: 'saved' }, 0, 'settings')
  async function checkProject(path) {
    send({ op: 'checkagent', id: 17, token: ++token, project: path, agent: 'codex' })
    await client.drain()
    return frames.shift().error
  }
  const catalog = await connect()
  assert.deepEqual(
    catalog.map((s) => [s.id, s.projectPath, s.scratch]),
    [
      ['saved', projectPath, undefined],
      ['other', projectPath, undefined],
      ['child', projectPath, undefined],
      ['scratch', '', true],
    ],
  )
  const [{ handle }, second, sub] = catalog
  assert.equal(second.pinnedAt, 1)
  assert.equal(sub.child, true)
  assert.equal(typeof handle, 'string')
  assert.notEqual(handle, saved.id)
  assert.notEqual(handle, second.handle)
  const initial = calls.length
  for (const bad of [
    null,
    { action: 'archive', session: 'saved' },
    { action: 'archive', handle: 'saved' },
    { action: 'archive', handle, subSessions: true },
    { action: 'restore', handle },
    { action: 'sessions.delete', handle },
    { action: 'list', page: 1 },
    { action: 'list', page: 0, cursor: hidden },
    { action: 'pin', handle, pinned: 1 },
    { action: 'pin', handle, pinned: true, sessionId: 'other' },
    ...['', ' ', '\ud800', '\n', '\0x', '🦊'.repeat(101), 0].map((title) => ({
      action: 'rename',
      handle,
      title,
    })),
  ]) {
    assert.ok((await invoke(bad)).error)
  }
  assert.equal(calls.length, initial)

  // A never-opened row can be renamed and pinned without watching or authorizing another row.
  const pin = { action: 'pin', handle, pinned: true }
  const rename = { action: 'rename', handle, title: '  计划  🦊  ' }
  assert.equal((await invoke(rename)).data.session.title, '计划 🦊')
  assert.equal((await invoke(pin)).data.session.pinnedAt, 3)
  assert.deepEqual(mutations(), [
    ['sessions.rename', { sessionId: 'saved', title: '计划 🦊' }],
    ['sessions.pin', { sessionId: 'saved', pinned: true }],
  ])
  assert.equal(params('sessions.open').length, 0)
  assert.equal((await invoke(pin, 2)).error, 'invalid_session_id')
  assert.equal((await invoke({ ...pin, handle: second.handle })).error, 'invalid_session_id')
  assert.equal((await invoke({ ...pin, handle: sub.handle }, 3)).error, 'operation_restricted')
  assert.equal((await invoke({ ...pin, pinned: false })).data.session.pinnedAt, null)
  send({ op: 'open', session: 'saved', epoch: 1 })
  await client.drain()
  const thread = frames.find((frame) => frame.op === 'thread')
  assert.equal(thread.info.title, '计划 🦊')
  frames.length = 0
  assert.equal((await invoke({ ...rename, title: null })).data.session.title, 'Generated')
  assert.deepEqual(params('sessions.rename').at(-1), { sessionId: 'saved', title: null })
  ignoreWrite = true
  assert.equal((await invoke(pin)).error, 'conflict')
  assert.equal((await invoke(rename)).error, 'conflict')
  ignoreWrite = false
  afterWrite = { ...saved, pinnedAt: undefined }
  assert.equal((await invoke({ ...pin, pinned: false })).error, 'request_failed')
  lookup = afterWrite = undefined
  rejectWrite = true
  assert.equal((await invoke(rename)).error, 'request_failed')
  rejectWrite = false
  assert.equal(saved.title, 'Generated')

  const archive = { action: 'archive', handle }
  const before = mutations().length
  for (const overrides of [
    { id: 'other' },
    { projectPath: 'other' },
    { agentId: 'antigravity' },
    { createdAt: 99 },
    { origin: 'task' },
    { scratch: true },
    { prepared: {} },
    { archivedAt: 2 },
    { archivedAt: undefined },
    { pinnedAt: -1 },
    { pinnedAt: '3' },
  ]) {
    lookup = { summary: { ...saved, ...overrides } }
    assert.ok((await invoke(archive)).error)
  }
  lookup = { summary: saved, related: [{ ...other, archivedAt: 1 }] }
  assert.equal((await invoke(archive)).error, 'operation_restricted')
  lookup = { summary: null }
  assert.equal((await invoke(archive)).error, 'not_found')
  for (const overrides of [
    { status: 'running' },
    { status: 'starting' },
    { status: 'awaiting_permission' },
    { permissionCount: 1 },
    { stillRunning: { commands: 1 } },
    { workPending: true },
  ]) {
    lookup = { summary: { ...saved, ...overrides } }
    assert.equal((await invoke(archive)).error, 'session_busy')
  }
  lookup = undefined
  assert.equal(params('sessions.snapshot').length, 0)
  for (snapshot of [
    { status: 'running' },
    { queue: [{ id: hidden }], queuePaused: true },
    { pendingInterSession: [{}] },
    { sideChat: { entries: [{ status: 'answering' }] } },
    { sideChat: { entries: [], queue: [{}] } },
  ]) {
    assert.equal((await invoke(archive)).error, 'session_busy')
  }
  snapshot = { id: 'other' }
  assert.equal((await invoke(archive)).error, 'operation_restricted')
  snapshot = {}
  work = [{ sessionId: 'saved', waiting: 1, title: hidden }]
  assert.equal((await invoke(archive)).error, 'session_busy')
  assert.deepEqual(params('sessions.runningWork').at(-1), { sessionIds: ['saved'] })
  work = [{ sessionId: 'child', turn: true, title: hidden }]
  assert.equal(mutations().length, before)

  // The user cannot start a turn between the queue check and the archive RPC.
  let release
  nextSnapshot = () => new Promise((resolve) => (release = resolve))
  broadcast = true
  service(archive)
  await setImmediate()
  send({ op: 'prompt', text: 'not sent' })
  await setImmediate()
  assert.equal(frames.shift().error, 'session_busy')
  assert.equal(params('sessions.prompt').length, 0)
  release()
  await client.drain()
  nextSnapshot = undefined
  const event = frames.shift()
  assert.equal(event.op, 'summary')
  assert.equal(event.session.archivedAt, 4)
  assert.equal(frames.shift().data.session.archivedAt, 4)
  assert.deepEqual(params('sessions.archive'), [{ sessionId: 'saved', subSessions: false }])
  assert.equal((await remember()).error, 'invalid_request')
  assert.equal((await invoke(pin)).error, 'operation_restricted')
  send({ op: 'open', session: 'saved', id: 9, epoch: 2 })
  send({ op: 'detach', epoch: 1 })
  await client.drain()
  assert.equal(frames.shift().error, 'not_found')
  assert.deepEqual(params('sessions.unwatch'), [{ sessionId: 'saved' }])
  await client.close()

  // A fresh connection needs a new handle from the archived page before restoring.
  projects = [{ ...project, archivedAt: 3 }]
  assert.deepEqual(
    (await connect()).map((s) => s.id),
    ['other', 'child', 'scratch'],
  )
  assert.equal((await invoke({ action: 'restore', handle })).error, 'not_found')
  const list = (page) => invoke({ action: 'list', page }, 0)
  const archived = { summary: { ...saved } }
  for (const items of [
    [archived, archived],
    [{ summary: { ...other, projectPath: 'other', archivedAt: 2 } }],
    Array(26).fill(archived),
  ]) {
    archivedPage = { items, nextCursor: null }
    assert.ok((await list(0)).error)
    assert.equal((await list(1)).error, 'invalid_request')
  }
  archivedPage = undefined
  const first = (await list(0)).data
  assert.deepEqual(
    first.sessions.map((s) => s.id),
    ['saved'],
  )
  assert.equal(first.more, true)
  const restore = { action: 'restore', handle: first.sessions[0].handle }
  assert.notEqual(restore.handle, handle)
  assert.equal((await remember()).error, 'invalid_request')
  assert.equal((await invoke({ ...rename, handle: restore.handle })).error, 'operation_restricted')
  assert.equal((await list(1)).data.more, false)
  assert.deepEqual(params('sessions.listArchived').slice(-2), [
    { limit: 25 },
    { limit: 25, cursor: hidden },
  ])
  assert.equal((await list(2)).error, 'invalid_request')
  ignoreWrite = true
  assert.equal((await invoke(restore, 5)).error, 'conflict')
  assert.equal((await remember()).error, 'invalid_request')
  ignoreWrite = false
  afterWrite = { ...saved, archivedAt: undefined }
  assert.equal((await invoke(restore, 5)).error, 'request_failed')
  assert.equal((await remember()).error, 'invalid_request')
  lookup = afterWrite = undefined
  assert.equal(await checkProject(projectPath), 'project_unavailable')
  projects = [{ ...project, scripts: [hidden] }, unrelated]
  const restored = (await invoke(restore, 5)).data
  assert.equal(restored.session.archivedAt, null)
  assert.equal(restored.projectFailed, false)
  assert.deepEqual(restored.project, project)
  assert.equal(frames.shift().session.handle, restore.handle)
  assert.equal(await checkProject(projectPath), 'agent_unavailable')
  assert.equal(await checkProject(unrelated.path), 'project_unavailable')
  assert.deepEqual(params('sessions.unarchive').at(-1), { sessionId: 'saved' })
  assert.equal((await remember()).data.remembered, true)
  assert.deepEqual(remembered, ['saved'])
  assert.equal((await invoke(restore, 5)).error, 'operation_restricted')
  send({ op: 'open', session: 'saved', id: 5, epoch: 3 })
  await client.drain()
  assert(frames.some((frame) => frame.op === 'thread' && frame.epoch === 3))
  frames.length = 0
  client.receive({ type: 'session.removed', sessionId: 'saved' })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'saved' })
  assert.equal((await remember()).error, 'invalid_request')
  assert.equal((await invoke({ ...pin, handle: restore.handle }, 5)).error, 'not_found')
  archivedPage = { items: [{ summary: { ...saved, archivedAt: 9 } }], nextCursor: null }
  assert.equal((await list(0)).error, 'operation_restricted')
  send({ op: 'prompt', id: 5, text: 'not sent' })
  await client.drain()
  assert.equal(frames.shift().error, 'session_closed')
  assert.equal(params('sessions.prompt').length, 0)
  await client.close()

  // A failed project refresh does not conceal or roll back a confirmed restore.
  projects = []
  archivedPage = undefined
  saved.archivedAt = 10
  await connect()
  const { sessions } = (await list(0)).data
  projects = undefined
  const partial = (await invoke({ action: 'restore', handle: sessions[0].handle }, 4)).data
  assert.equal(partial.session.archivedAt, null)
  assert.equal(partial.projectFailed, true)
  assert.equal(partial.project, undefined)
  assert.equal(frames.shift().session.archivedAt, null)
  assert.equal(await checkProject(projectPath), 'project_unavailable')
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
  await verifyLiveSessions(module.LiveClient)
  console.log('Live session management checks passed.')
}
