// No service startup, credentials or real agent calls in the default regression suite.
import assert from 'node:assert/strict'
import { realpath } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

export async function verifyLiveClient(LiveClient) {
  const project = await realpath(tmpdir())
  const hidden = 'private-host-field'
  const folder = { name: 'project', path: project, missing: false, notes: hidden }
  const status = { id: 'codex', name: 'Codex', state: 'ready', account: hidden }
  const saved = {
    id: 'saved',
    agentId: 'codex',
    projectPath: project,
    title: 'Saved',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 0,
    status: 'closed',
    origin: 'user',
    acpSessionId: hidden,
  }
  const created = { ...saved, id: 'new', status: 'running', title: 'First' }
  const action = {
    kind: 'tool',
    id: 'edit',
    title: 'Edit',
    status: 'pending',
    toolKind: 'edit',
    content: [],
    locations: [],
    permissionResult: null,
    permission: {
      requestId: 'review',
      options: [{ id: 'deny', name: 'Deny', kind: 'reject_once' }],
    },
  }
  const frames = []
  const calls = []
  const paramsFor = (name) =>
    calls.filter(([method]) => method === name).map(([, params]) => params)
  let badSnapshot = true
  let checkGate
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [{ ...folder, archivedAt: 1 }]
        case 'projects.add':
          return folder
        case 'agents.list':
          return [status, { ...status, id: 'fake-agent' }]
        case 'agents.check':
          if (checkGate) await checkGate
          return [status]
        case 'agents.readOptions':
          return
        case 'agents.options':
          return []
        case 'sessions.list':
          return [
            saved,
            { ...saved, id: 'fake', agentId: 'fake-agent' },
            { ...saved, id: 'scratch', scratch: true },
            { ...saved, id: 'prepared', prepared: true },
            { ...saved, id: 'sub', origin: 'subagent' },
            { ...saved, id: 'archived', archivedAt: 1 },
          ]
        case 'sessions.create':
          client.receive({ type: 'session.summary', summary: created })
          return created
        case 'sessions.open': {
          const existing = params.sessionId === saved.id
          if (!existing && !badSnapshot) {
            // An update between watch and the initial snapshot must survive the handshake.
            client.receive({
              type: 'session.patches',
              batch: {
                sessionId: 'new',
                seq: 2,
                patches: [{ op: 'entry.appendText', id: 'a', text: '!' }],
              },
            })
          }
          return {
            session: {
              ...(existing || badSnapshot ? saved : created),
              config: [],
              queue: [],
              queuePaused: false,
              usage: null,
            },
            entries: existing
              ? [action]
              : [
                  { kind: 'user', id: 'u', content: [{ type: 'text', text: 'first' }] },
                  {
                    kind: 'agent',
                    id: 'a',
                    markdown: 'response',
                    attachments: [],
                    streaming: true,
                  },
                ],
            older: null,
            plan: null,
            seq: 1,
          }
        }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
        case 'sessions.prompt':
        case 'sessions.cancel':
        case 'sessions.retry':
        case 'permissions.respond':
          return
        case 'sessions.queue':
          return { itemId: 'q' }
        case 'sessions.sendNow':
          throw new Error(hidden)
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => {
    assert(!JSON.stringify(frame).includes(hidden))
    frames.push(frame)
  })
  const send = (request) => client.processLine(JSON.stringify({ v: 1, id: 0, ...request }))
  async function invoke(request) {
    send(request)
    await client.drain()
    return frames.splice(0)
  }
  await client.start()
  const [catalog] = frames.splice(0)
  assert.equal(catalog.op, 'catalog')
  assert.equal(paramsFor('agents.list').length, 0)
  assert(!Object.hasOwn(catalog, 'agents'))
  assert.deepEqual(catalog.projects, [])
  assert.deepEqual(
    catalog.sessions.map((s) => s.id),
    ['saved'],
  )
  await client.loadAgents()
  const [installed] = frames.splice(0)
  assert.equal(installed.op, 'agents')
  assert.deepEqual(
    installed.agents.map((a) => a.id),
    ['codex'],
  )

  const check = { op: 'checkagent', project, agent: 'codex', token: 1 }
  const create = { op: 'create', project, agent: 'codex', epoch: 2, text: 'first' }
  for (const req of [
    { op: 'addproject', path: path.join('relative', 'path') },
    { ...create, token: 1 },
    { ...create, text: '\ud800' },
    { op: 'open', session: 'saved', epoch: -1 },
    { op: 'choose', entry: 'edit', request: 'review', option: 'deny', allow: true },
    { op: 'sessions.prompt', params: hidden },
    { op: 'watch' },
    { op: 'records' },
  ]) {
    const before = calls.length
    assert.equal((await invoke(req))[0].op, 'error')
    assert.equal(calls.length, before)
  }
  assert.equal((await invoke(check))[0].error, 'project_unavailable')
  assert.equal((await invoke({ op: 'addproject', path: project }))[0].op, 'project')
  assert.deepEqual(paramsFor('projects.add'), [{ path: project }])
  assert.equal((await invoke(create))[0].error, 'agent_unavailable')
  assert.equal((await invoke(check))[0].agent.state, 'available')
  assert.equal((await invoke({ ...create, mode: 'invalid' }))[0].error, 'invalid_request')

  // The host accepted the prompt, but a snapshot from a different session must not be painted.
  const result = await invoke(create)
  assert.deepEqual(
    result.map((x) => x.op),
    ['created', 'failure'],
  )
  assert.equal(result[1].action, 'open')
  assert.equal(result[1].epoch, 2)
  assert.equal((await invoke(create))[0].error, 'invalid_session_id')
  badSnapshot = false
  const open = { op: 'open', session: 'new', epoch: 3 }
  const [thread] = await invoke(open)
  assert.equal(thread.from, 0)
  assert.equal(thread.epoch, 3)
  assert.equal(thread.info.status, 'running')
  assert.equal(thread.messages.at(-1).text, 'response!')
  assert.deepEqual(paramsFor('sessions.create'), [
    {
      projectPath: project,
      agentId: 'codex',
      prompt: [{ type: 'text', text: 'first' }],
    },
  ])
  assert.deepEqual(paramsFor('sessions.prompt'), [])
  assert.equal((await invoke({ ...open, id: 1 }))[0].error, 'invalid_session_id')
  assert.equal((await invoke({ ...open, session: 'saved' }))[0].error, 'invalid_session_id')
  const [second] = await invoke({ ...open, id: 1, session: 'saved', epoch: 4 })
  assert.equal(second.info.status, 'closed')
  assert.deepEqual(paramsFor('sessions.show').at(-1).sessionIds, ['new', 'saved'])
  const { binding, quickActions } = second.messages.find((row) => row.entry === 'edit')
  assert.equal(quickActions, true)
  assert.match(binding, /^[a-f0-9]{64}$/)
  const deny = { op: 'choose', id: 1, entry: 'edit', request: 'review', option: 'deny', binding }
  assert.equal(
    (await invoke({ ...deny, binding: undefined }))[0].error,
    'permission_request_mismatch',
  )
  assert.equal(
    (await invoke({ ...deny, request: 'obsolete' }))[0].error,
    'permission_request_mismatch',
  )
  await invoke(deny)
  assert.deepEqual(paramsFor('permissions.respond'), [
    { sessionId: 'saved', requestId: 'review', optionId: 'deny' },
  ])
  const queued = await invoke({ op: 'queue', now: true, text: 'next', token: 7 })
  assert.deepEqual(
    queued.map((x) => x.op),
    ['queued', 'failure'],
  )
  assert.equal(queued[1].action, 'sendnow')
  assert.equal(queued[1].error, 'sendnow_failed')

  let release
  checkGate = new Promise((resolve) => {
    release = resolve
  })
  send({ ...check, id: 2 })
  send({ op: 'cancel' })
  await setImmediate()
  assert.deepEqual(paramsFor('sessions.cancel'), [{ sessionId: 'new' }])
  release()
  await client.drain()
  frames.length = 0
  const retry = { op: 'retry', id: 1, epoch: 4 }
  assert.equal((await invoke(retry))[0].error, 'retry_failed')
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'saved',
      seq: 2,
      patches: [{ op: 'session.update', changes: { status: 'failed' } }],
    },
  })
  assert.equal(frames.pop().info.status, 'failed')
  assert.equal((await invoke({ ...retry, epoch: 3 }))[0].error, 'retry_failed')
  assert.deepEqual(paramsFor('sessions.retry'), [])
  await invoke(retry)
  assert.deepEqual(paramsFor('sessions.retry'), [{ sessionId: 'saved' }])
  await invoke({ op: 'detach', epoch: 2 })
  const prompt = { op: 'prompt', text: 'follow-up' }
  assert.equal((await invoke(prompt))[0].op, 'accepted')
  await invoke({ op: 'detach', epoch: 3 })
  assert.deepEqual(paramsFor('sessions.show').at(-1).sessionIds, ['saved'])
  assert.equal((await invoke(prompt))[0].error, 'session_not_started')
  assert.deepEqual(paramsFor('sessions.prompt'), [
    { sessionId: 'new', content: [{ type: 'text', text: 'follow-up' }] },
  ])
  const later = { type: 'session.summary', summary: { ...created, status: 'ready' } }
  client.receive(later)
  assert.equal(frames.pop().session.status, 'ready')
  await client.close()
  assert.deepEqual(paramsFor('sessions.unwatch').at(-1), { sessionId: 'saved' })
  client.receive(later)
  assert.deepEqual(frames, [])
}
