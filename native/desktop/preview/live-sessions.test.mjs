// Exercise the actual pipe dispatcher against a simulated local host. No profile or agent is used.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

function makePortError(PortError, code, message) {
  if (PortError) return new PortError({ code, message })
  const error = new Error(message)
  error.name = 'PortRequestError'
  error.code = code
  return error
}

async function verifyArchivedSendCompatibility(LiveClient, PortError) {
  const saved = {
    id: 'legacy',
    title: 'Archived',
    agentId: 'codex',
    status: 'closed',
    projectPath: '/srv/repo',
    origin: 'user',
    createdAt: 1,
    updatedAt: 2,
    pinnedAt: null,
    archivedAt: null,
    permissionCount: 0,
    parentId: null,
  }
  const project = {
    name: 'repo',
    path: saved.projectPath,
    missing: false,
    pinnedAt: null,
    archivedAt: null,
  }
  const frames = []
  const attempts = []
  let restores = 0
  let changeArchive = true
  let failure
  let beforeRestore
  let beforeUpload
  let uploads = 0
  const removed = []
  const port = {
    async request(method, data) {
      switch (method) {
        case 'agents.list':
          return []
        case 'projects.list':
          return [project]
        case 'sessions.list':
          return [{ ...saved }]
        case 'sessions.summary':
          return { summary: { ...saved } }
        case 'sessions.open':
          return {
            session: {
              ...saved,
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
        case 'sessions.show':
        case 'sessions.watch':
        case 'sessions.unwatch':
          return
        case 'sessions.prompt':
        case 'sessions.queue':
          attempts.push(data)
          if (data.unarchive) throw failure
          assert.equal(saved.archivedAt, null)
          return method === 'sessions.queue' ? { itemId: 'q-live' } : undefined
        case 'attachments.add':
          if (beforeUpload) await beforeUpload()
          return {
            id: 'att-' + ++uploads,
            name: 'note.txt',
            type: 'file',
            mimeType: 'text/plain',
            size: 2,
            sent: null,
          }
        case 'attachments.remove':
          removed.push(data.id)
          return
        case 'sessions.checkSend':
          throw makePortError(PortError, 'unknown_method', 'Unsupported')
        case 'sessions.unarchive':
          assert.deepEqual(data, { sessionId: saved.id })
          restores++
          if (beforeRestore) await beforeRestore()
          if (changeArchive) saved.archivedAt = null
          return
        default:
          throw new Error('Unexpected archived-session request: ' + method)
      }
    },
  }
  const client = new LiveClient(
    port,
    (frame) => frames.push(frame),
    {
      profile: '/never-touch',
      settings: {},
      agentsReady: async () => {},
    },
    'linux',
    true,
  )
  const send = (request) => client.processLine(JSON.stringify({ v: 1, id: 1, ...request }))
  const archive = () => {
    saved.archivedAt = 4
    client.receive({
      type: 'session.summary',
      summary: { ...saved, autoArchived: { inboxId: 'private-inbox-id' } },
    })
    assert.equal(frames.at(-1).session.autoArchived, true)
    assert(!JSON.stringify(frames).includes('private-inbox-id'))
    frames.length = 0
  }
  await client.start()
  send({ op: 'open', epoch: 1, session: saved.id })
  await client.drain()
  assert.ok(frames.some((f) => f.op === 'thread'))
  const unknown = makePortError(PortError, 'invalid_params', 'Unknown field "unarchive"')
  const prompt = { op: 'prompt', text: 'Restore and send', unarchive: true }
  const attached = { ...prompt, attachments: [{ kind: 'copy', name: 'note.txt', data: 'aGk=' }] }
  for (const req of [
    attached,
    { op: 'queue', token: 7, now: false, text: 'Restore and queue', unarchive: true },
  ]) {
    archive()
    failure = unknown
    attempts.length = 0
    send(req)
    await client.drain()
    assert.equal(frames.at(-1).error, undefined)
    assert.equal(frames.at(-1).op, req.op === 'queue' ? 'queued' : 'accepted')
    assert.equal(attempts.length, 2)
    assert.equal(attempts[0].unarchive, true)
    const plain = { ...attempts[0] }
    delete plain.unarchive
    assert.ok(plain.requestId)
    assert.deepEqual(attempts[1], plain)
  }
  assert.equal(restores, 2)
  assert.equal(uploads, 1)
  assert.deepEqual(removed, [])
  archive()
  attempts.length = 0
  for (const [code, message] of [
    ['restricted', 'Session is archived'],
    ['invalid_params', 'unarchive is not allowed in this session'],
    ['invalid_params', 'unarchive must be a boolean'],
    ['invalid_params', 'Unknown field requestId'],
    ['timeout', 'Unknown field unarchive'],
  ]) {
    failure = makePortError(PortError, code, message)
    attempts.length = 0
    send({ ...prompt, text: message })
    await client.drain()
    assert.ok(frames.at(-1).error)
    assert.equal(attempts.length, 1)
    assert.equal(restores, 2)
  }
  failure = unknown
  send({ ...prompt, text: 'Unknown field unarchive' })
  await client.drain()
  assert.equal(attempts.length, 2)
  assert.equal(attempts[0].requestId, attempts[1].requestId)
  attempts.length = 0
  assert.equal(restores, 2)
  changeArchive = false
  send(prompt)
  await client.drain()
  assert.ok(frames.at(-1).error)
  assert.equal(restores, 3)
  assert.equal(attempts.length, 1)
  attempts.length = 0
  changeArchive = true
  let release
  beforeRestore = () =>
    new Promise((resolve) => {
      release = resolve
    })
  send(prompt)
  await setImmediate()
  assert.ok(release)
  send({ op: 'detach', epoch: 1 })
  release()
  await client.drain()
  assert.equal(restores, 4)
  assert.equal(attempts.length, 1)
  attempts.length = 0
  send({ op: 'open', epoch: 2, session: saved.id })
  await client.drain()
  archive()
  beforeRestore = undefined
  release = undefined
  beforeUpload = () =>
    new Promise((resolve) => {
      release = resolve
    })
  send(attached)
  await setImmediate()
  assert.ok(release)
  send({ op: 'detach', epoch: 2 })
  release()
  await client.drain()
  assert.equal(attempts.length, 0)
  assert.equal(restores, 4)
  assert.deepEqual(removed, ['att-2'])
  await client.close()
}

export async function verifyLiveSessions(LiveClient, PortError) {
  await verifyArchivedSendCompatibility(LiveClient, PortError)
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
    calls.filter(([name]) =>
      /^sessions\.(rename|pin|markUnread|regenerateTitle|fork|archive|unarchive)$/.test(name),
    )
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
  let regenerateResponse
  let regenerateError
  let forkResponse
  let forkError
  let forkCount = 0
  let openEntries = new Map()
  let gitChangesHandler
  let runningWorkError
  let worktreeInspectHandler
  let worktreeRemoveHandler
  let deleteError
  let beforeDelete
  let beforeOpen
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
          if (runningWorkError) throw runningWorkError
          return { sessions: work }
        case 'git.changes':
          if (gitChangesHandler) return await gitChangesHandler(data)
          return []
        case 'worktrees.inspect':
          if (worktreeInspectHandler) return await worktreeInspectHandler(data)
          return {
            exists: true,
            branchExists: true,
            head: 'abc123',
            uncommitted: 0,
            unpushed: 0,
            merged: true,
            others: [],
          }
        case 'worktrees.remove':
          if (worktreeRemoveHandler) return await worktreeRemoveHandler(data)
          return {
            ...record,
            worktree: record.worktree ? { ...record.worktree, state: 'removed' } : undefined,
          }
        case 'sessions.delete': {
          await beforeDelete?.()
          if (deleteError) throw deleteError
          const toDelete = new Set([data.sessionId])
          let grew = true
          while (grew) {
            grew = false
            for (const row of records) {
              if (row.parentId && toDelete.has(row.parentId) && !toDelete.has(row.id)) {
                toDelete.add(row.id)
                grew = true
              }
            }
          }
          for (let i = records.length - 1; i >= 0; i -= 1) {
            if (toDelete.has(records[i].id)) records.splice(i, 1)
          }
          return
        }
        case 'sessions.open':
          if (beforeOpen) await beforeOpen()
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
            entries: openEntries.get(record.id) ?? [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.prompt':
          assert.equal(data.unarchive, true)
          return
        case 'sessions.watch':
        case 'sessions.show':
        case 'sessions.unwatch':
          return
        case 'sessions.rename':
        case 'sessions.pin':
        case 'sessions.markUnread':
        case 'sessions.regenerateTitle':
        case 'sessions.fork':
        case 'sessions.archive':
        case 'sessions.unarchive':
          if (rejectWrite) throw new Error(hidden)
          if (method === 'sessions.regenerateTitle') {
            if (regenerateError) throw regenerateError
            const nextTitle =
              regenerateResponse !== undefined
                ? regenerateResponse
                : {
                    title: data.language === 'zh-CN' ? 'AI 中文标题' : 'AI English Title',
                    agent: hidden,
                    fallbackFrom: hidden,
                  }
            if (!ignoreWrite && typeof nextTitle?.title === 'string' && nextTitle.title.trim()) {
              record.title = nextTitle.title
              if (broadcast) client.receive({ type: 'session.summary', summary: { ...record } })
            }
            return nextTitle
          }
          if (method === 'sessions.fork') {
            if (forkError) throw forkError
            if (forkResponse !== undefined) return forkResponse
            const forked = {
              ...record,
              id: `fork-${++forkCount}`,
              title: `${record.title ?? 'Session'} (fork)`,
              createdAt: 100 + forkCount,
              updatedAt: 100 + forkCount,
              pinnedAt: null,
              archivedAt: null,
              attention: 'none',
              acpSessionId: hidden,
              provider: { providerId: hidden },
              error: hidden,
              ...(record.worktree && data.worktree !== 'same'
                ? {
                    worktree: {
                      ...record.worktree,
                      branch: `${record.worktree.branch}-fork-${forkCount}`,
                      path: `${record.worktree.path}-fork-${forkCount}`,
                    },
                  }
                : {}),
            }
            records.push(forked)
            // Real host broadcasts session.summary before sessions.fork resolves.
            client.receive({ type: 'session.summary', summary: { ...forked } })
            return { ...forked }
          }
          if (afterWrite) {
            lookup = { summary: afterWrite }
            return
          }
          if (ignoreWrite) return
          if (method === 'sessions.rename') record.title = data.title ?? 'Generated'
          if (method === 'sessions.pin') {
            record.pinnedAt = data.pinned ? 3 : null
            if (!data.pinned) delete record.pinScope
            else if (data.scope === 'project' && !record.scratch) record.pinScope = 'project'
            else delete record.pinScope
          }
          if (method === 'sessions.markUnread') {
            record.attention = data.unread ? 'unread' : 'none'
          }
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
        settings: {
          remember: async (id) => remembered.push(id),
          locale: () => 'en',
          snapshot: () => ({ updates: { automatic: 'off', source: 'auto', channel: 'stable' } }),
          onUpdatesPreferenceChange: () => () => {},
          desktopUpdatesRuntimeSnapshot: () => null,
          onExternalChange: () => () => {},
        },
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
  assert.equal(sub.parentId, 'other')
  assert.equal(typeof handle, 'string')
  assert.notEqual(handle, saved.id)
  assert.notEqual(handle, second.handle)
  const initial = calls.length
  for (const bad of [
    null,
    { action: 'archive', session: 'saved' },
    { action: 'archive', handle: 'saved' },
    { action: 'archive', handle, subSessions: 'yes' },
    { action: 'restore', handle },
    { action: 'sessions.delete', handle },
    { action: 'delete', handle, removeWorktree: 'bad' },
    { action: 'inspectDelete', handles: [] },
    { action: 'inspectDelete', handles: [''] },
    { action: 'inspectArchive', handles: 'not-array' },
    { action: 'list', page: 1 },
    { action: 'list', page: 0, cursor: hidden },
    { action: 'pin', handle, pinned: 1 },
    { action: 'pin', handle, pinned: true, scope: 'invalid' },
    { action: 'pin', handle, pinned: false, scope: 'project' },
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
  assert.equal(frames.shift().error, 'invalid_session_id')
  assert.deepEqual(params('sessions.unwatch'), [{ sessionId: 'saved' }])
  send({ op: 'open', session: 'saved', epoch: 3 })
  await client.drain()
  assert(frames.some((frame) => frame.op === 'thread' && frame.epoch === 3))
  frames.length = 0
  send({ op: 'prompt', text: 'not authorized to restore' })
  await client.drain()
  assert.equal(frames.shift().error, 'session_closed')
  assert.equal(params('sessions.prompt').length, 0)
  send({ op: 'prompt', text: 'restore with this message', unarchive: true })
  await client.drain()
  assert.equal(frames.shift().op, 'accepted')
  assert.equal(params('sessions.prompt').length, 1)
  assert.equal(params('sessions.prompt')[0].unarchive, true)
  assert.equal(params('sessions.prompt')[0].sessionId, 'saved')
  assert.equal(params('sessions.unarchive').length, 0)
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
  assert.equal(params('sessions.prompt').length, 1)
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

  // Live menu actions: persistent markUnread, explicit regenerateTitle, and whole-session fork.
  saved.archivedAt = null
  saved.attention = 'none'
  other.attention = 'unread'
  projects = [project]
  const liveCatalog = await connect()
  const savedLive = liveCatalog.find((s) => s.id === 'saved')
  const otherLive = liveCatalog.find((s) => s.id === 'other')
  const childLive = liveCatalog.find((s) => s.id === 'child')
  const scratchLive = liveCatalog.find((s) => s.id === 'scratch')
  assert.equal(savedLive.unread, false)
  assert.equal(otherLive.unread, true)
  assert.equal('unread' in scratchLive, false)

  // Reject malformed inputs before any host RPC runs.
  const callsBeforeBad = calls.length
  for (const bad of [
    { action: 'markUnread', handle: savedLive.handle, unread: 1 },
    { action: 'markUnread', handle: savedLive.handle, unread: true, sessionId: 'other' },
    { action: 'regenerateTitle', handle: savedLive.handle, language: 'fr' },
    { action: 'regenerateTitle', handle: savedLive.handle, prompt: hidden },
    { action: 'fork', handle: savedLive.handle, entryId: 'msg-1' },
    { action: 'fork', handle: savedLive.handle, worktree: 'other' },
  ]) {
    assert.ok((await invoke(bad)).error)
  }
  assert.equal(calls.length, callsBeforeBad)

  // Persistent markUnread + conflict/mask handling + reconnect preservation.
  frames.length = 0
  const markedUnread = await invoke({
    action: 'markUnread',
    handle: savedLive.handle,
    unread: true,
  })
  assert.equal(markedUnread.data.action, 'markUnread')
  assert.equal(markedUnread.data.session.unread, true)
  assert.deepEqual(params('sessions.markUnread').at(-1), { sessionId: 'saved', unread: true })
  assert.equal(frames.shift()?.session?.unread, true)
  ignoreWrite = true
  assert.equal(
    (await invoke({ action: 'markUnread', handle: savedLive.handle, unread: false })).error,
    'conflict',
  )
  ignoreWrite = false
  afterWrite = { ...saved, attention: undefined }
  assert.equal(
    (await invoke({ action: 'markUnread', handle: savedLive.handle, unread: false })).error,
    'conflict',
  )
  afterWrite = { ...saved, attention: 'bogus' }
  assert.equal(
    (await invoke({ action: 'markUnread', handle: savedLive.handle, unread: false })).error,
    'request_failed',
  )
  lookup = afterWrite = undefined
  const markedRead = await invoke({ action: 'markUnread', handle: savedLive.handle, unread: false })
  assert.equal(markedRead.data.session.unread, false)
  // Higher-priority permission attention does not falsely conflict when marking unread.
  afterWrite = { ...saved, attention: 'permission', permissionCount: 1 }
  const maskedUnread = await invoke({
    action: 'markUnread',
    handle: savedLive.handle,
    unread: true,
  })
  assert.equal(maskedUnread.data.session.unread, false)
  lookup = afterWrite = undefined
  await invoke({ action: 'markUnread', handle: savedLive.handle, unread: true })
  assert.equal(saved.attention, 'unread')

  // Explicit regenerateTitle (never automatic), language allowlist, empty-session error, conflict.
  regenerateError = makePortError(PortError, 'conflict', hidden)
  assert.equal(
    (await invoke({ action: 'regenerateTitle', handle: savedLive.handle, language: 'zh-CN' }))
      .error,
    'empty_text',
  )
  regenerateError = undefined
  regenerateResponse = { title: '   ' }
  assert.equal(
    (await invoke({ action: 'regenerateTitle', handle: savedLive.handle })).error,
    'request_failed',
  )
  regenerateResponse = undefined
  ignoreWrite = true
  assert.equal(
    (await invoke({ action: 'regenerateTitle', handle: savedLive.handle, language: 'en' })).error,
    'conflict',
  )
  ignoreWrite = false
  const regenZh = await invoke({
    action: 'regenerateTitle',
    handle: savedLive.handle,
    language: 'zh-CN',
  })
  assert.equal(regenZh.data.action, 'regenerateTitle')
  assert.equal(regenZh.data.session.title, 'AI 中文标题')
  assert.deepEqual(params('sessions.regenerateTitle').at(-1), {
    sessionId: 'saved',
    language: 'zh-CN',
  })
  const regenDefault = await invoke({ action: 'regenerateTitle', handle: savedLive.handle })
  assert.equal(regenDefault.data.session.title, 'AI English Title')
  assert.deepEqual(params('sessions.regenerateTitle').at(-1), {
    sessionId: 'saved',
    language: 'en',
  })

  // Whole-session fork: validation, SessionDirectory tracking, worktree modes, no source damage.
  assert.equal(
    (await invoke({ action: 'fork', handle: childLive.handle }, 3)).error,
    'operation_restricted',
  )
  assert.equal(
    (await invoke({ action: 'fork', handle: savedLive.handle, worktree: 'same' })).error,
    'operation_restricted',
  )
  for (const status of ['starting', 'failed', 'auth_required']) {
    lookup = { summary: { ...saved, status } }
    assert.equal((await invoke({ action: 'fork', handle: savedLive.handle })).error, 'session_busy')
  }
  lookup = undefined
  for (const badFork of [
    null,
    { ...saved },
    { ...other },
    { ...saved, id: 'bad-origin', origin: 'subagent' },
    { ...saved, id: 'bad-archived', archivedAt: 1 },
    { ...saved, id: 'bad-pinned', pinnedAt: 1 },
    { ...saved, id: 'bad-child', parentId: 'saved' },
    { ...saved, id: 'bad-project', projectPath: unrelated.path },
    { ...saved, id: 'bad-agent', agentId: 'claude-code' },
    { ...saved, id: 'bad-scratch', scratch: true },
  ]) {
    forkResponse = badFork
    assert.ok((await invoke({ action: 'fork', handle: savedLive.handle })).error)
  }
  forkResponse = undefined
  forkError = makePortError(PortError, 'agent_unavailable', hidden)
  assert.equal(
    (await invoke({ action: 'fork', handle: savedLive.handle })).error,
    'agent_unavailable',
  )
  forkError = undefined

  // Open the source row first and confirm forking preserves the open row and tracks the new fork.
  send({ op: 'open', session: 'saved', epoch: 1 })
  await client.drain()
  frames.length = 0
  const forkedRes = await invoke({ action: 'fork', handle: savedLive.handle })
  assert.equal(forkedRes.data.action, 'fork')
  const forked = forkedRes.data.session
  assert.equal(forked.id, 'fork-1')
  assert.equal(forked.projectPath, projectPath)
  assert.equal(forked.unread, false)
  assert.equal(typeof forked.handle, 'string')
  assert.notEqual(forked.handle, savedLive.handle)
  assert.deepEqual(params('sessions.fork').at(-1), { sessionId: 'saved' })

  // The new fork is immediately openable, rememberable, and manageable on its own row index.
  send({ op: 'open', id: 8, session: forked.id, epoch: 4 })
  await client.drain()
  assert(frames.some((frame) => frame.op === 'thread' && frame.id === 8 && frame.epoch === 4))
  frames.length = 0
  assert.equal(
    (await invoke({ action: 'remember', session: forked.id }, 0, 'settings')).data.remembered,
    true,
  )
  const renamedFork = await invoke({ action: 'rename', handle: forked.handle, title: 'Forked' }, 8)
  assert.equal(renamedFork.data.session.title, 'Forked')
  assert.equal(saved.title, 'AI English Title')

  // Worktree fork supports both new and same modes.
  saved.worktree = {
    branch: 'kettu/main-wt',
    path: path.resolve('session-project-wt'),
    base: 'main',
    state: 'ready',
  }
  const wtNew = await invoke({ action: 'fork', handle: savedLive.handle, worktree: 'new' })
  assert.equal(wtNew.data.session.id, 'fork-2')
  assert.notEqual(wtNew.data.session.worktree.path, saved.worktree.path)
  assert.deepEqual(params('sessions.fork').at(-1), { sessionId: 'saved', worktree: 'new' })
  const wtSame = await invoke({ action: 'fork', handle: savedLive.handle, worktree: 'same' })
  assert.equal(wtSame.data.session.id, 'fork-3')
  assert.equal(wtSame.data.session.worktree.path, saved.worktree.path)
  assert.deepEqual(params('sessions.fork').at(-1), { sessionId: 'saved', worktree: 'same' })
  await client.close()

  // Reconnect reads back persisted unread state and forked sessions cleanly.
  frames.length = 0
  const reconnected = await connect()
  assert.equal(reconnected.find((s) => s.id === 'saved')?.unread, true)
  assert.equal(reconnected.find((s) => s.id === 'fork-1')?.title, 'Forked')
  assert.equal(reconnected.find((s) => s.id === 'fork-3')?.worktree?.path, saved.worktree.path)

  // Reply-anchor fork: identical-text assistant replies resolve to distinct entryIds,
  // while raw entryId, fake, non-agent/notice, streaming, cross-session and stale anchors fail.
  const reSaved = reconnected.find((s) => s.id === 'saved')
  const reOther = reconnected.find((s) => s.id === 'other')
  openEntries = new Map([
    [
      'saved',
      [
        { kind: 'user', id: 'u-1', content: [{ type: 'text', text: 'First question' }] },
        { kind: 'agent', id: 'a-1', markdown: 'Same reply', streaming: false },
        { kind: 'notice', id: 'n-1', title: 'Notice', description: 'Not an agent reply' },
        { kind: 'user', id: 'u-2', content: [{ type: 'text', text: 'Second question' }] },
        { kind: 'agent', id: 'a-2', markdown: 'Same reply', streaming: false },
        { kind: 'agent', id: 'a-live', markdown: 'Streaming reply', streaming: true },
      ],
    ],
    [
      'other',
      [
        { kind: 'user', id: 'o-u-1', content: [{ type: 'text', text: 'Other prompt' }] },
        { kind: 'agent', id: 'o-a-1', markdown: 'Same reply', streaming: false },
      ],
    ],
  ])
  frames.length = 0
  send({ op: 'open', id: 1, session: 'saved', epoch: 10 })
  send({ op: 'open', id: 2, session: 'other', epoch: 11 })
  await client.drain()
  const savedThread = frames.find((frame) => frame.op === 'thread' && frame.id === 1)
  const otherThread = frames.find((frame) => frame.op === 'thread' && frame.id === 2)
  assert.ok(savedThread && otherThread)
  const userMsg = savedThread.messages[0]
  const firstSame = savedThread.messages[1]
  const noticeMsg = savedThread.messages[2]
  const secondSame = savedThread.messages[4]
  const streamingMsg = savedThread.messages[5]
  const otherReply = otherThread.messages[1]
  assert.equal(firstSame.kind, 'assistant')
  assert.equal(secondSame.kind, 'assistant')
  assert.equal(firstSame.text, 'Same reply')
  assert.equal(secondSame.text, 'Same reply')
  assert.notEqual(firstSame.anchor, secondSame.anchor)
  assert.equal(noticeMsg.kind, 'assistant')
  assert.notEqual(otherReply.anchor, firstSame.anchor)

  const forkCallsBeforeReject = params('sessions.fork').length
  // Malformed anchor & raw entryId rejected at protocol parsing.
  for (const bad of [
    { action: 'fork', handle: reSaved.handle, anchor: 'a-1' },
    { action: 'fork', handle: reSaved.handle, anchor: 'A'.repeat(64) },
    { action: 'fork', handle: reSaved.handle, anchor: firstSame.anchor, entryId: 'a-1' },
  ]) {
    assert.ok((await invoke(bad, 1)).error)
  }
  // Fake, user, notice (renders as assistant), streaming, and cross-session anchors rejected.
  for (const badAnchor of [
    '0'.repeat(64),
    userMsg.anchor,
    noticeMsg.anchor,
    streamingMsg.anchor,
    otherReply.anchor,
  ]) {
    assert.equal(
      (await invoke({ action: 'fork', handle: reSaved.handle, anchor: badAnchor }, 1)).error,
      'invalid_entry',
    )
  }
  assert.equal(params('sessions.fork').length, forkCallsBeforeReject)

  // Forking first vs second identical-text reply sends the exact respective entryId and keeps safe worktree default.
  const firstFork = await invoke(
    { action: 'fork', handle: reSaved.handle, worktree: 'new', anchor: firstSame.anchor },
    1,
  )
  assert.equal(firstFork.data.action, 'fork')
  assert.notEqual(firstFork.data.session.worktree.path, saved.worktree.path)
  assert.deepEqual(params('sessions.fork').at(-1), {
    sessionId: 'saved',
    entryId: 'a-1',
    worktree: 'new',
  })

  const secondFork = await invoke(
    { action: 'fork', handle: reSaved.handle, anchor: secondSame.anchor },
    1,
  )
  assert.equal(secondFork.data.action, 'fork')
  assert.notEqual(secondFork.data.session.id, firstFork.data.session.id)
  assert.deepEqual(params('sessions.fork').at(-1), {
    sessionId: 'saved',
    entryId: 'a-2',
  })

  // Reply fork after a takeover allows the earlier writer's agentId while keeping ownership checks.
  forkResponse = {
    ...saved,
    id: 'fork-takeover',
    agentId: 'claude-code',
    createdAt: 200,
    updatedAt: 200,
    pinnedAt: null,
    archivedAt: null,
    attention: 'none',
  }
  const takeoverFork = await invoke(
    { action: 'fork', handle: reSaved.handle, anchor: firstSame.anchor },
    1,
  )
  assert.equal(takeoverFork.data.session.id, 'fork-takeover')
  assert.equal(takeoverFork.data.session.agentId, 'claude-code')
  forkResponse = undefined

  // Stale anchor after thread.reset removes the entry is rejected.
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'saved',
      seq: 2,
      from: 2,
      patches: [
        {
          op: 'thread.reset',
          entries: [{ kind: 'agent', id: 'a-new', markdown: 'Fresh reply', streaming: false }],
        },
      ],
    },
  })
  assert.equal(
    (await invoke({ action: 'fork', handle: reSaved.handle, anchor: firstSame.anchor }, 1)).error,
    'invalid_entry',
  )

  // Stale anchor after detaching the row is rejected without calling sessions.fork.
  send({ op: 'detach', id: 2, epoch: 11 })
  await client.drain()
  const forkCallsBeforeDetached = params('sessions.fork').length
  assert.equal(
    (await invoke({ action: 'fork', handle: reOther.handle, anchor: otherReply.anchor }, 2)).error,
    'invalid_entry',
  )
  assert.equal(params('sessions.fork').length, forkCallsBeforeDetached)

  // Session handoff: live session.summary may swap to another allowed real agent while keeping
  // handle/row intact, whereas fake/unknown agents, mismatched immutable fields or archived swaps
  // are rejected and write RPC constraints stay strict.
  const handoffSaved = { ...saved, agentId: 'claude-code' }
  frames.length = 0
  client.receive({ type: 'session.summary', summary: { ...handoffSaved } })
  const handoffFrame = frames.shift()
  assert.equal(handoffFrame.op, 'summary')
  assert.equal(handoffFrame.session.id, 'saved')
  assert.equal(handoffFrame.session.agentId, 'claude-code')
  assert.equal(handoffFrame.session.handle, reSaved.handle)
  saved.agentId = 'claude-code'
  // Write RPCs still reject an unexpected agent mismatch even after handoff is allowed on summary.
  lookup = { summary: { ...saved, agentId: 'codex' } }
  assert.equal(
    (await invoke({ action: 'rename', handle: reSaved.handle, title: 'Mismatch' }, 1)).error,
    'operation_restricted',
  )
  lookup = undefined
  // Normal write RPC succeeds with the handed-off agent and same preserved handle.
  const renamedAfterHandoff = await invoke(
    { action: 'rename', handle: reSaved.handle, title: 'After Handoff' },
    1,
  )
  assert.equal(renamedAfterHandoff.data.session.title, 'After Handoff')
  assert.equal(renamedAfterHandoff.data.session.agentId, 'claude-code')
  assert.equal(renamedAfterHandoff.data.session.handle, reSaved.handle)

  // Scratch session handoff validates the real hostProjectPath, not just projected empty string.
  const reScratch = reconnected.find((s) => s.id === 'scratch')
  frames.length = 0
  client.receive({
    type: 'session.summary',
    summary: { ...scratch, agentId: 'antigravity' },
  })
  const scratchHandoff = frames.shift()
  assert.equal(scratchHandoff.op, 'summary')
  assert.equal(scratchHandoff.session.agentId, 'antigravity')
  assert.equal(scratchHandoff.session.handle, reScratch.handle)
  scratch.agentId = 'antigravity'
  // Spoofed scratch hostProjectPath is NOT accepted as a handoff (triggers removal instead).
  frames.length = 0
  client.receive({
    type: 'session.summary',
    summary: { ...scratch, agentId: 'codex', projectPath: unrelated.path },
  })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'scratch' })

  // Fake/unknown agent or archived handoff is never accepted.
  frames.length = 0
  client.receive({
    type: 'session.summary',
    summary: { ...other, agentId: 'fake-agent' },
  })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'other' })
  frames.length = 0
  client.receive({
    type: 'session.summary',
    summary: { ...saved, agentId: 'codex', archivedAt: 9 },
  })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'saved' })
  frames.length = 0
  client.receive({
    type: 'session.summary',
    summary: { ...child, agentId: 'unknown-agent-id' },
  })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'child' })
  await client.close()

  // Hierarchy projection: resolves deep child-before-parent, strips hidden/cross-project/cyclic parents.
  const grandchildFirst = {
    ...saved,
    id: 'grandchild-first',
    agentId: 'codex',
    parentId: 'child-first',
  }
  const childFirst = { ...saved, id: 'child-first', agentId: 'codex', parentId: 'parent-later' }
  const parentLater = { ...saved, id: 'parent-later', agentId: 'codex', parentId: null }
  const hiddenParentChild = { ...saved, id: 'child-hidden', agentId: 'codex', parentId: hidden }
  const crossProjectChild = {
    ...saved,
    id: 'child-cross',
    agentId: 'codex',
    projectPath: unrelated.path,
    parentId: 'parent-later',
  }
  const cycleA = { ...saved, id: 'cycle-a', agentId: 'codex', parentId: 'cycle-b' }
  const cycleB = { ...saved, id: 'cycle-b', agentId: 'codex', parentId: 'cycle-c' }
  const cycleC = { ...saved, id: 'cycle-c', agentId: 'codex', parentId: 'cycle-a' }
  const cycleDescendant = { ...saved, id: 'cycle-child', agentId: 'codex', parentId: 'cycle-a' }
  records.splice(
    0,
    records.length,
    grandchildFirst,
    childFirst,
    parentLater,
    hiddenParentChild,
    crossProjectChild,
    cycleDescendant,
    cycleA,
    cycleB,
    cycleC,
  )
  projects = [project, unrelated]
  frames.length = 0
  const treeCatalog = await connect()
  const byId = new Map(treeCatalog.map((row) => [row.id, row]))
  assert.equal(byId.get('grandchild-first').child, true)
  assert.equal(byId.get('grandchild-first').parentId, 'child-first')
  assert.equal(byId.get('child-first').child, true)
  assert.equal(byId.get('child-first').parentId, 'parent-later')
  assert.equal(byId.get('child-hidden').child, true)
  assert.equal('parentId' in byId.get('child-hidden'), false)
  assert.equal(byId.get('child-cross').child, true)
  assert.equal('parentId' in byId.get('child-cross'), false)
  // 3-node cycle breaks symmetrically regardless of arrival order, while non-cycle child attaches cleanly.
  assert.equal('parentId' in byId.get('cycle-a'), false)
  assert.equal('parentId' in byId.get('cycle-b'), false)
  assert.equal('parentId' in byId.get('cycle-c'), false)
  assert.equal(byId.get('cycle-child').parentId, 'cycle-a')
  // Removing the parent emits removed and clears parentId on subsequent child updates without hiding it.
  client.receive({ type: 'session.removed', sessionId: 'parent-later' })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'parent-later' })
  client.receive({ type: 'session.summary', summary: { ...childFirst, title: 'Still reachable' } })
  const orphanUpdate = frames.shift()
  assert.equal(orphanUpdate.op, 'summary')
  assert.equal(orphanUpdate.session.id, 'child-first')
  assert.equal(orphanUpdate.session.child, true)
  assert.equal('parentId' in orphanUpdate.session, false)
  await client.close()

  // Incremental parent-after-child: parent starts archived (absent from catalog), child starts unlinked;
  // restoring parent locally or via host summary notifies changed child links without duplicates.
  const lateParent = {
    ...saved,
    id: 'late-parent',
    agentId: 'codex',
    parentId: null,
    archivedAt: 12,
  }
  const waitingChild = {
    ...saved,
    id: 'waiting-child',
    agentId: 'codex',
    parentId: 'late-parent',
    archivedAt: null,
  }
  records.splice(0, records.length, lateParent, waitingChild)
  projects = [project]
  archivedPage = undefined
  broadcast = false
  frames.length = 0
  const incrementalCatalog = await connect()
  assert.deepEqual(
    incrementalCatalog.map((row) => [row.id, row.child, row.parentId]),
    [['waiting-child', true, undefined]],
  )
  const archivedParents = (await invoke({ action: 'list', page: 0 }, 0)).data
  assert.deepEqual(
    archivedParents.sessions.map((row) => row.id),
    ['late-parent'],
  )
  frames.length = 0
  const restoredParent = (
    await invoke({ action: 'restore', handle: archivedParents.sessions[0].handle }, 3)
  ).data
  assert.equal(restoredParent.session.id, 'late-parent')
  assert.equal(restoredParent.session.archivedAt, null)
  const linkEvent = frames.shift()
  assert.equal(linkEvent.op, 'service')
  assert.equal(linkEvent.service, 'sessions')
  assert.equal(linkEvent.token, 0)
  assert.equal(linkEvent.data.event, 'children')
  assert.deepEqual(
    linkEvent.data.sessions.map((row) => [row.id, row.child, row.parentId]),
    [['waiting-child', true, 'late-parent']],
  )
  assert.equal(frames.length, 0)

  // Remote archive clears child parentId via children event; remote unarchive restores it once.
  client.receive({
    type: 'session.summary',
    summary: { ...lateParent, archivedAt: 20 },
  })
  const unlinkEvent = frames.shift()
  assert.equal(unlinkEvent.data.event, 'children')
  assert.equal(unlinkEvent.data.sessions[0].id, 'waiting-child')
  assert.equal(unlinkEvent.data.sessions[0].child, true)
  assert.equal('parentId' in unlinkEvent.data.sessions[0], false)
  const archivedSummary = frames.shift()
  assert.equal(archivedSummary.op, 'summary')
  assert.equal(archivedSummary.session.id, 'late-parent')
  assert.equal(archivedSummary.session.archivedAt, 20)

  client.receive({
    type: 'session.summary',
    summary: { ...lateParent, archivedAt: null },
  })
  const relinkEvent = frames.shift()
  assert.equal(relinkEvent.data.event, 'children')
  assert.equal(relinkEvent.data.sessions[0].id, 'waiting-child')
  assert.equal(relinkEvent.data.sessions[0].parentId, 'late-parent')
  const relinkParentSummary = frames.shift()
  assert.equal(relinkParentSummary.op, 'summary')
  assert.equal(relinkParentSummary.session.id, 'late-parent')
  assert.equal(relinkParentSummary.session.archivedAt, null)

  // Unchanged follow-up summary on parent must not emit duplicate children events.
  client.receive({
    type: 'session.summary',
    summary: { ...lateParent, archivedAt: null, title: 'Renamed parent' },
  })
  const renamedSummary = frames.shift()
  assert.equal(renamedSummary.op, 'summary')
  assert.equal(renamedSummary.session.title, 'Renamed parent')
  assert.equal(frames.length, 0)

  // A parent change can form or break a cycle even when both rows stay active.
  for (const parentId of [waitingChild.id, null]) {
    client.receive({
      type: 'session.summary',
      summary: { ...lateParent, archivedAt: null, parentId },
    })
    const event = frames.shift()
    assert.equal(event.data.event, 'children')
    assert.deepEqual(
      event.data.sessions.map((row) => [row.id, row.parentId]),
      [[waitingChild.id, parentId ? undefined : lateParent.id]],
    )
    assert.equal(frames.shift().session.id, lateParent.id)
    assert.equal(frames.length, 0)
  }

  // Worktree cwd and corrupted worktree metadata are preserved; same-worktree fork rejects corrupted metadata.
  const corruptWt = {
    branch: '',
    path: path.resolve('session-project-corrupt-wt'),
    base: 'main',
    state: 'ready',
  }
  const cwdWt = {
    branch: 'kettu/sub-cwd',
    path: path.resolve('session-project-task-root'),
    cwd: path.resolve('session-project-task-root', 'packages', 'web'),
    base: 'main',
    state: 'ready',
  }
  const liveParentBase = { ...lateParent, archivedAt: null }
  client.receive({ type: 'session.summary', summary: { ...liveParentBase, worktree: cwdWt } })
  const cwdFrame = frames.shift()
  assert.equal(cwdFrame.op, 'summary')
  assert.equal(cwdFrame.session.worktree.path, cwdWt.path)
  assert.equal(cwdFrame.session.worktree.cwd, cwdWt.cwd)

  client.receive({ type: 'session.summary', summary: { ...liveParentBase, worktree: corruptWt } })
  const corruptFrame = frames.shift()
  assert.equal(corruptFrame.op, 'summary')
  assert.deepEqual(corruptFrame.session.worktree, corruptWt)
  lookup = { summary: { ...liveParentBase, worktree: corruptWt } }
  assert.equal(
    (await invoke({ action: 'fork', handle: restoredParent.session.handle, worktree: 'same' }, 3))
      .error,
    'operation_restricted',
  )
  lookup = undefined

  await client.close()

  // Scoped pin, archive with subSessions, inspectDelete (at-stake / fail-closed), and real delete
  // (active, parent+descendants, archived, busy rejection, worktree removal, and error recovery).
  const wtPath = path.resolve('session-project-wt-del')
  const delParent = {
    ...saved,
    id: 'del-parent',
    title: 'Parent session',
    agentId: 'codex',
    parentId: null,
    archivedAt: null,
    pinnedAt: null,
    worktree: {
      branch: 'kettu/del-feat',
      path: wtPath,
      base: 'main',
      state: 'ready',
    },
  }
  const delChild = {
    ...saved,
    id: 'del-child',
    title: 'Child session',
    agentId: 'codex',
    parentId: 'del-parent',
    archivedAt: null,
    pinnedAt: null,
    worktree: undefined,
  }
  const delClean = {
    ...saved,
    id: 'del-clean',
    title: 'Clean session',
    agentId: 'codex',
    parentId: null,
    archivedAt: null,
    pinnedAt: null,
    worktree: undefined,
  }
  const delBusy = {
    ...saved,
    id: 'del-busy',
    title: 'Busy session',
    agentId: 'codex',
    status: 'running',
    parentId: null,
    archivedAt: null,
    pinnedAt: null,
    worktree: undefined,
  }
  const stale = { ...delClean, id: 'stale' }
  const staleChild = { ...delClean, id: 'stale-child', parentId: stale.id }
  const delArchived = {
    ...saved,
    id: 'del-archived',
    title: 'Archived session',
    agentId: 'codex',
    parentId: null,
    archivedAt: 99,
    pinnedAt: null,
    worktree: undefined,
  }
  records.splice(0, records.length, delParent, delChild, delClean, delBusy, delArchived)
  records.push(stale, staleChild)
  projects = [project]
  archivedPage = undefined
  work = []
  runningWorkError = undefined
  gitChangesHandler = undefined
  worktreeInspectHandler = undefined
  worktreeRemoveHandler = undefined
  deleteError = undefined
  frames.length = 0

  const delCatalog = await connect()
  const handleOf = (id) => delCatalog.find((row) => row.id === id).handle
  const cleanHandle = handleOf('del-clean')
  const parentHandle = handleOf('del-parent')
  const childHandle = handleOf('del-child')
  const busyHandle = handleOf('del-busy')

  // Scoped pin to project then switch to global then unpin.
  const pinProjRes = await invoke(
    { action: 'pin', handle: cleanHandle, pinned: true, scope: 'project' },
    11,
  )
  assert.equal(pinProjRes.data.session.pinScope, 'project')
  assert.deepEqual(params('sessions.pin').at(-1), {
    sessionId: 'del-clean',
    pinned: true,
    scope: 'project',
  })
  const pinGlobalRes = await invoke(
    { action: 'pin', handle: cleanHandle, pinned: true, scope: 'global' },
    11,
  )
  assert.equal(pinGlobalRes.data.session.pinScope, undefined)
  assert.equal(pinGlobalRes.data.session.pinnedAt, 3)
  assert.equal(
    (await invoke({ action: 'pin', handle: cleanHandle, pinned: false }, 11)).data.session.pinnedAt,
    null,
  )

  // inspectArchive reports unselected sub-sessions and fails closed on runningWork errors.
  const archInspect = (await invoke({ action: 'inspectArchive', handles: [parentHandle] }, 0)).data
  assert.equal(archInspect.subSessionCount, 1)
  assert.equal(archInspect.runningWork.unverified, false)
  const archInspectBoth = (
    await invoke({ action: 'inspectArchive', handles: [parentHandle, childHandle] }, 0)
  ).data
  assert.equal(archInspectBoth.subSessionCount, 0)

  // archive with subSessions: true blocks when a child has running work, succeeds when idle.
  work = [{ sessionId: 'del-child', turn: true, title: hidden }]
  assert.equal(
    (await invoke({ action: 'archive', handle: parentHandle, subSessions: true }, 12)).error,
    'session_busy',
  )
  work = []
  assert.equal(
    (await invoke({ action: 'archive', handle: cleanHandle, subSessions: true }, 11)).data.session
      .archivedAt,
    4,
  )
  assert.deepEqual(params('sessions.archive').at(-1), { sessionId: 'del-clean', subSessions: true })
  // Restore clean so we can test delete flows on it.
  assert.equal(
    (await invoke({ action: 'restore', handle: cleanHandle }, 11)).data.session.archivedAt,
    null,
  )

  // inspectDelete: clean session -> canDeleteAtOnce: true.
  gitChangesHandler = async () => []
  const inspectClean = (await invoke({ action: 'inspectDelete', handles: [cleanHandle] }, 0)).data
  assert.equal(inspectClean.canDeleteAtOnce, true)
  assert.equal(inspectClean.canArchive, true)
  assert.equal(inspectClean.descendantCount, 0)
  assert.equal(inspectClean.runningWork.unverified, false)

  // inspectDelete: uncommitted git changes block quick delete.
  gitChangesHandler = async () => [{ path: 'a.ts' }, { path: 'b.ts' }]
  const inspectDirty = (await invoke({ action: 'inspectDelete', handles: [cleanHandle] }, 0)).data
  assert.equal(inspectDirty.canDeleteAtOnce, false)
  assert.equal(inspectDirty.folders[0].files, 2)

  // inspectDelete: git.changes failure fails closed (files: null).
  gitChangesHandler = async () => {
    throw new Error(hidden)
  }
  const inspectGitFail = (await invoke({ action: 'inspectDelete', handles: [cleanHandle] }, 0)).data
  assert.equal(inspectGitFail.canDeleteAtOnce, false)
  assert.equal(inspectGitFail.folders[0].files, null)

  // inspectDelete: runningWork failure fails closed (unverified: true).
  gitChangesHandler = async () => []
  runningWorkError = new Error(hidden)
  const inspectWorkFail = (await invoke({ action: 'inspectDelete', handles: [cleanHandle] }, 0))
    .data
  assert.equal(inspectWorkFail.canDeleteAtOnce, false)
  assert.equal(inspectWorkFail.runningWork.unverified, true)
  runningWorkError = undefined

  // inspectDelete: parent + child dedupes roots, counts descendants, and inspects live worktree.
  worktreeInspectHandler = async () => ({
    exists: true,
    branchExists: true,
    head: 'deadbeef',
    uncommitted: 1,
    unpushed: 2,
    merged: false,
    others: [],
  })
  const inspectTree = (
    await invoke({ action: 'inspectDelete', handles: [parentHandle, childHandle] }, 0)
  ).data
  assert.deepEqual(inspectTree.rootHandles, [parentHandle])
  assert.equal(inspectTree.descendantCount, 1)
  assert.equal(inspectTree.canDeleteAtOnce, false)
  assert.equal(inspectTree.worktrees.length, 1)
  assert.equal(inspectTree.worktrees[0].branch, 'kettu/del-feat')
  assert.equal(inspectTree.worktrees[0].uncommitted, 1)
  assert.equal(inspectTree.worktrees[0].unpushed, 2)
  assert.equal(inspectTree.worktrees[0].othersCount, 0)

  // delete rejects busy/running sessions without calling sessions.delete.
  assert.equal((await invoke({ action: 'delete', handle: busyHandle }, 14)).error, 'session_busy')
  assert.equal(params('sessions.delete').length, 0)

  // delete error recovery: host failure keeps session in directory so follow-up rename/delete works.
  deleteError = makePortError(PortError, 'conflict', hidden)
  assert.equal(
    (await invoke({ action: 'delete', handle: cleanHandle }, 11)).error,
    'request_failed',
  )
  deleteError = undefined
  assert.equal(
    (await invoke({ action: 'rename', handle: cleanHandle, title: 'Still alive' }, 11)).data.session
      .title,
    'Still alive',
  )
  // An outstanding read is not a running turn. Wait for it, then check the fresh summary.
  beforeOpen = () => new Promise((resolve) => (release = resolve))
  send({ op: 'open', session: delClean.id, id: 11, epoch: 1 })
  await setImmediate()
  service({ action: 'delete', handle: cleanHandle }, 11)
  await setImmediate()
  assert.equal(
    frames.some((f) => f.op === 'service' && f.token === token),
    false,
  )
  assert.equal(params('sessions.delete').length, 1)
  delClean.status = 'running'
  release()
  await client.drain()
  assert.equal(frames.find((f) => f.op === 'service' && f.token === token).error, 'session_busy')
  assert.equal(params('sessions.delete').length, 1)
  delClean.status = 'closed'
  send({ op: 'open', session: delClean.id, id: 11, epoch: 2 })
  await setImmediate()
  service({ action: 'delete', handle: cleanHandle }, 11)
  await setImmediate()
  send({ op: 'detach', id: 11, epoch: 2 })
  release()
  await client.drain()
  beforeOpen = undefined
  const deletedClean = frames.find((f) => f.op === 'service' && f.token === token).data
  assert.equal(params('sessions.delete').length, 2)
  assert.equal(deletedClean.key, 'del-clean')
  assert.deepEqual(deletedClean.deleted, ['del-clean'])
  assert.equal(
    (await invoke({ action: 'inspectDelete', handles: [parentHandle, cleanHandle] }, 0)).error,
    'not_found',
  )
  assert.equal(
    (await invoke({ action: 'rename', handle: cleanHandle, title: 'Gone' }, 11)).error,
    'not_found',
  )

  // delete with removeWorktree: failure in worktrees.remove aborts before sessions.delete.
  worktreeRemoveHandler = async () => {
    throw makePortError(PortError, 'busy', hidden)
  }
  const delBeforeWtFail = params('sessions.delete').length
  assert.equal(
    (await invoke({ action: 'delete', handle: parentHandle, removeWorktree: 'delete_branch' }, 12))
      .error,
    'session_busy',
  )
  assert.equal(params('sessions.delete').length, delBeforeWtFail)

  // delete parent with removeWorktree: 'keep_branch' removes worktree then deletes parent + child.
  worktreeRemoveHandler = undefined
  const deletedParent = (
    await invoke({ action: 'delete', handle: parentHandle, removeWorktree: 'keep_branch' }, 12)
  ).data
  assert.equal(deletedParent.key, 'del-parent')
  assert.equal(deletedParent.worktreeRemoved, true)
  assert.deepEqual(deletedParent.deleted, ['del-parent', 'del-child'])
  assert.equal(params('worktrees.remove').at(-1).branch, 'keep')
  assert.equal((await invoke({ action: 'delete', handle: childHandle }, 13)).error, 'not_found')

  // Archived sessions can be deleted directly using handle from archived page (id = 0).
  const archivedList = (await invoke({ action: 'list', page: 0 }, 0)).data
  const archivedHandle = archivedList.sessions.find((s) => s.id === 'del-archived').handle
  // A slow deletion must not block another session's read-only checks.
  beforeDelete = () => new Promise((resolve) => (release = resolve))
  service({ action: 'delete', handle: archivedHandle }, 0)
  const archiveToken = token
  await setImmediate()
  service({ action: 'inspectDelete', handles: [handleOf(stale.id)] }, 0)
  await setImmediate()
  const inspection = frames.find((frame) => frame.token === token)
  release()
  await client.drain()
  beforeDelete = undefined
  assert.equal(inspection?.data?.action, 'inspectDelete')
  const deletedArch = frames.find((frame) => frame.token === archiveToken).data
  assert.equal(deletedArch.key, 'del-archived')
  assert.deepEqual(deletedArch.deleted, ['del-archived'])
  assert.equal((await invoke({ action: 'restore', handle: archivedHandle }, 0)).error, 'not_found')

  // A missing resource is not necessarily a missing session.
  const staleRequest = { action: 'delete', handle: handleOf(stale.id) }
  deleteError = makePortError(PortError, 'not_found', hidden)
  assert.equal((await invoke(staleRequest, 15)).error, 'not_found')
  deleteError = undefined
  const writes = params('sessions.delete').length
  lookup = {}
  assert.ok((await invoke(staleRequest, 15)).error)
  lookup = { summary: null }
  const gone = (await invoke(staleRequest, 15)).data
  assert.deepEqual(gone.deleted, [stale.id])
  assert.equal(gone.alreadyGone, true)
  assert.equal(params('sessions.delete').length, writes)
  lookup = undefined
  assert.equal((await invoke(staleRequest, 15)).error, 'not_found')
  const surviving = await invoke({ action: 'inspectDelete', handles: [handleOf(staleChild.id)] }, 0)
  assert.equal(surviving.data.descendantCount, 0)

  // Another device can remove the session between the lookup and the write.
  beforeDelete = () => {
    lookup = { summary: null }
  }
  deleteError = makePortError(PortError, 'not_found', hidden)
  const raced = await invoke({ action: 'delete', handle: handleOf(staleChild.id) }, 16)
  assert.equal(raced.data.alreadyGone, true)
  assert.deepEqual(raced.data.deleted, [staleChild.id])
  beforeDelete = undefined
  deleteError = undefined
  lookup = undefined

  await client.close()

  // Task, routine and Bot threads open by id without polluting the session catalog.
  const linkedRows = [
    {
      ...saved,
      id: 'task-work',
      origin: 'task',
      task: { taskId: 'task-1', stepId: 's1', stepName: 'Review' },
    },
    { ...saved, id: 'routine-work', origin: 'routine', routine: { routineId: 'routine-1' } },
    { ...saved, id: 'bot-work', origin: 'bot_work', bot: { botId: 'bot-1' } },
    { ...saved, id: 'bot-main', origin: 'bot_main', bot: { botId: 'bot-2' } },
  ]
  records.splice(0, records.length, ...linkedRows)
  for (const parent of linkedRows.filter(
    (row) => row.origin === 'task' || row.origin === 'routine',
  )) {
    const id = parent.id + '-child'
    records.push({ ...saved, id, origin: 'subagent', parentId: parent.id })
    openEntries.set(parent.id, [{ kind: 'subagent', id: 's:' + id, sessionId: id }])
  }
  calls.length = 0
  frames.length = 0
  lookup = undefined
  assert.deepEqual(await connect(), [])
  for (const [n, row] of linkedRows.entries()) {
    const id = 20 + n
    const req = { action: 'openLinked', sessionId: row.id }
    const response = await invoke(req, 0)
    assert.equal(response.error, undefined)
    assert.equal(response.data.action, 'openLinked')
    const projected = response.data.session
    assert.equal(projected.id, row.id)
    assert.equal(projected.origin, row.origin)
    assert.equal(projected.taskId, row.task?.taskId)
    assert.equal(projected.stepName, row.task?.stepName)
    assert.equal(projected.routineId, row.routine?.routineId)
    assert.equal(projected.botId, row.bot?.botId)
    assert.ok(!frames.some((frame) => frame.op === 'summary' && frame.session.parentId === row.id))
    frames.length = 0
    send({ op: 'open', session: row.id, id, epoch: 7 })
    await client.drain()
    assert.ok(frames.some((frame) => frame.op === 'thread' && frame.id === id && frame.epoch === 7))
    if (row.origin === 'task' || row.origin === 'routine') {
      const child = frames.findIndex((f) => f.op === 'summary' && f.session.parentId === row.id)
      const thread = frames.findIndex((f) => f.op === 'thread' && f.id === id)
      assert.ok(child >= 0 && child < thread)
      assert.equal(frames[child].session.id, row.id + '-child')
      assert.equal(frames[thread].messages[0].sessionId, frames[child].session.id)
    }
    frames.length = 0
    client.receive({ type: 'session.summary', summary: { ...row, title: 'Updated work' } })
    assert.ok(
      frames.some((frame) => frame.op === 'summary' && frame.session.title === 'Updated work'),
    )
    if (row.origin === 'bot_work') {
      client.receive({
        type: 'session.summary',
        summary: { ...row, origin: 'user', bot: null, title: 'Detached' },
      })
      assert.ok(
        frames.some(
          (frame) =>
            frame.op === 'summary' &&
            frame.session.id === row.id &&
            !frame.session.origin &&
            !frame.session.botId,
        ),
      )
    }
    send({ op: 'detach', id, epoch: 7 })
    await client.drain()
    frames.length = 0
  }
  const openLinked = { action: 'openLinked', sessionId: 'unavailable' }
  lookup = { summary: { ...linkedRows[0], id: 'unavailable', archivedAt: 77 } }
  assert.equal((await invoke(openLinked, 0)).error, 'not_found')
  lookup = { summary: { ...linkedRows[1] } }
  assert.equal((await invoke(openLinked, 0)).error, 'invalid_session_id')
  lookup = { summary: { ...saved, id: 'unavailable', prepared: {} } }
  assert.equal((await invoke(openLinked, 0)).error, 'invalid_session_id')
  assert.equal((await invoke({ ...openLinked, path: projectPath }, 0)).error, 'invalid_request')
  await client.close()
}

async function verifyArchiveHandoff(load) {
  const { parseResume } = await load('live-sidecar.ts')
  const { ProjectDirectory } = await load('live-projects.ts')
  const { SessionDirectory, SessionsService } = await load('live-sessions.ts')
  const sessionHandle = '00000000-0000-4000-8000-000000000001'
  const projectHandle = '00000000-0000-4000-8000-000000000002'
  const activeHandle = '00000000-0000-4000-8000-000000000003'
  const projectPath = path.resolve('archived-root')
  const archives = {
    archivedSessions: { hidden: [12, sessionHandle] },
    archivedProjects: { [projectPath]: [10, projectHandle] },
    cursors: ['12:hidden'],
  }
  const resume = { sessions: [['visible', activeHandle]], projects: [], rows: {}, visible: true }
  const parse = (changes) =>
    parseResume(JSON.stringify({ ...resume, archives: { ...archives, ...changes } }))
  const header = parse()
  assert.equal(parseResume(JSON.stringify({ ...resume, present: false })).present, false)
  assert.throws(
    () => parseResume(JSON.stringify({ ...resume, present: 1 })),
    /Invalid desktop presence/,
  )
  const themeHeader = { ...resume, nativeThemeIcons: ['Add01Icon'] }
  assert.deepEqual(
    parseResume(JSON.stringify(themeHeader)).nativeThemeIcons,
    themeHeader.nativeThemeIcons,
  )
  for (const icons of [null, 'invalid', ['../bad'], [42], Array(4097).fill('a')])
    assert.throws(
      () => parseResume(JSON.stringify({ ...resume, nativeThemeIcons: icons })),
      /Invalid desktop theme/,
    )
  for (const searchArchives of [42, 'bad', [], { revision: 1, keys: ['grant'] }])
    assert.throws(() => parseResume(JSON.stringify({ ...resume, searchArchives })))
  for (const invalid of [
    { hidden: [12, projectHandle] },
    { hidden: [12, activeHandle] },
    { visible: [12, sessionHandle] },
    { hidden: [-1, sessionHandle] },
    { hidden: [12, 'unknown'] },
  ])
    assert.throws(() => parse({ archivedSessions: invalid }), /Invalid archived handle/)
  assert.throws(() => parse({ cursors: ['hidden'] }), /Invalid archive cursor/)

  const project = {
    path: projectPath,
    name: 'Archive',
    archivedAt: 10,
    missing: false,
    pinnedAt: null,
  }
  const projects = new ProjectDirectory()
  assert.deepEqual(projects.catalog([project], undefined, header.archives.archivedProjects), [])
  assert.equal(projects.get(projectPath), undefined)
  assert.equal(projects.forUnarchive(projectHandle)?.path, projectPath)
  const changed = new ProjectDirectory()
  changed.catalog([{ ...project, archivedAt: 15 }], undefined, header.archives.archivedProjects)
  assert.equal(changed.forUnarchive(projectHandle), undefined)

  const summary = {
    id: 'hidden',
    title: 'Archived',
    agentId: 'codex',
    status: 'closed',
    projectPath,
    origin: 'user',
    createdAt: 1,
    updatedAt: 2,
    pinnedAt: null,
    archivedAt: 12,
    permissionCount: 0,
    parentId: null,
  }
  for (const origin of ['task', 'routine', 'bot_main', 'bot_work']) {
    const linked = { ...summary, archivedAt: null, id: 'visible', origin }
    const other = { ...linked, id: 'unlinked' }
    const restored = new SessionDirectory(() => false)
    assert.deepEqual(
      restored
        .catalog([other, linked], new Map(header.sessions))
        .map(({ id, handle }) => [id, handle]),
      header.sessions,
    )
    assert.equal(restored.canReadThread('unlinked'), false)
    const hidden = new SessionDirectory(() => false)
    assert.deepEqual(hidden.catalog([{ ...linked, prepared: true }], new Map(header.sessions)), [])
    assert.deepEqual(hidden.catalog([{ ...linked, archivedAt: 1 }], new Map(header.sessions)), [])
  }
  const dir = new SessionDirectory(() => false)
  dir.resumeArchives(header.archives)
  assert.equal(dir.canReadThread('hidden'), false)
  const requested = []
  const port = {
    async request(method, params) {
      requested.push([method, params])
      if (method === 'sessions.summary') return { summary }
      if (method === 'sessions.listArchived') return { items: [], nextCursor: null }
      assert.fail(method)
    },
  }
  await dir.resolveHandles(['unissued'], port)
  assert.deepEqual(requested, [])
  await dir.resolveHandles([sessionHandle], port)
  assert.deepEqual(requested, [['sessions.summary', { sessionId: 'hidden' }]])
  assert.equal(dir.get('hidden').handle, sessionHandle)
  assert.equal(dir.has('hidden'), false)
  assert.equal(dir.canReadThread('hidden'), true)
  assert.deepEqual(dir.desktopHandles(), [])
  assert.deepEqual(dir.archiveState(projects.archivedHandles()), archives)
  const service = new SessionsService({ profile: '', sessionDirectory: dir, port })
  const page = await service.handle(0, 1, { action: 'list', page: 1 })
  assert.deepEqual(requested[1], ['sessions.listArchived', { limit: 25, cursor: '12:hidden' }])
  assert.deepEqual(page.sessions, [])
  assert.equal(page.more, false)
  await service.close()

  for (const patch of [
    { archivedAt: 13 },
    { archivedAt: null },
    { id: 'another' },
    { origin: 'subagent' },
  ]) {
    const stale = new SessionDirectory(() => false)
    stale.resumeArchives(header.archives)
    await stale.resolveArchive('hidden', {
      request: async () => ({ summary: { ...summary, ...patch } }),
    })
    assert.equal(stale.canReadThread('hidden'), false)
    assert.equal(stale.get('hidden'), undefined)
    assert.deepEqual(stale.archiveState({}).archivedSessions, {})
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  const { verifyLiveSessionControls } = await import('./live-session-controls.test.mjs')
  await withHostModules(async (load) => {
    const { LiveClient } = await load('live-client.ts')
    const { PortRequestError } = await load('../../../src/shared/port-rpc.ts')
    await verifyArchiveHandoff(load)
    await verifyLiveSessions(LiveClient, PortRequestError)
    await verifyLiveSessionControls(LiveClient, PortRequestError)
  })
  console.log('Live session management checks passed.')
}
