// No service startup, credentials or real agent calls in the default regression suite.
import assert from 'node:assert/strict'
import { realpath } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'
import { verifyLiveSubagents } from './live-subagents.test.mjs'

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
          if (checkGate) await checkGate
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
        case 'sessions.steer':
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
    catalog.sessions.map((s) => [s.id, s.projectPath, s.scratch]),
    [
      ['saved', project, undefined],
      ['scratch', '', true],
    ],
  )
  const resume = client.sleepState()
  assert.ok(resume)
  assert.deepEqual(resume.rows, {})
  assert.equal(resume.visible, true)
  assert.equal(JSON.stringify(resume).includes(hidden), false)
  const revived = []
  const next = new LiveClient(port, (frame) => revived.push(frame))
  await next.start({
    ...resume,
    sessions: [...resume.sessions, ['removed', '00000000-0000-4000-9000-000000000001']],
  })
  assert.deepEqual(revived[0], catalog)
  await next.restoreRows(resume)
  assert.equal(paramsFor('sessions.create').length, 0)
  assert.equal(paramsFor('sessions.prompt').length, 0)
  await next.close()
  await client.loadAgents()
  const [installed] = frames.splice(0)
  assert.equal(installed.op, 'agents')
  assert.deepEqual(
    installed.agents.map((a) => a.id),
    ['codex'],
  )

  const check = { op: 'checkagent', project, agent: 'codex', token: 1 }
  const create = { op: 'create', project, agent: 'codex', epoch: 2, text: 'first' }
  assert.deepEqual(await invoke({ op: 'visibility', visible: false }), [])
  assert.deepEqual(await invoke({ op: 'visibility', visible: true }), [])
  for (const req of [
    { op: 'visibility', visible: 'false' },
    { op: 'visibility', visible: true, session: 'saved' },
    { op: 'addproject', path: path.join('relative', 'path') },
    { ...create, token: 1 },
    { ...create, text: '\ud800' },
    { ...create, worktree: { base: '-bad' } },
    { ...create, worktree: { base: 'main', branch: 'bad..name' } },
    { ...create, worktree: { base: 'main', extra: true } },
    { ...create, project: '', worktree: { base: 'main' } },
    { ...create, worktree: { path: '' } },
    { ...create, worktree: { path: path.join('relative', 'wt') } },
    { ...create, worktree: { path: project, base: 'main' } },
    { ...create, worktree: { path: project, extra: true } },
    { ...create, project: '', worktree: { path: project } },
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
  // Scratch (No project) checks and creations pass null to the host without a registered folder.
  const scratchCheck = await invoke({
    op: 'checkagent',
    id: 9,
    project: '',
    agent: 'codex',
    token: 90,
  })
  assert.equal(scratchCheck[0].op, 'agent')
  assert.equal(scratchCheck[0].agent.state, 'available')
  assert.deepEqual(paramsFor('agents.readOptions').at(-1), {
    agentId: 'codex',
    projectPath: null,
  })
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
  assert.deepEqual(paramsFor('sessions.steer'), [{ sessionId: 'new', itemId: 'q' }])
  assert.deepEqual(paramsFor('sessions.sendNow'), [])
  assert.deepEqual(await invoke({ op: 'sendnow', entry: 'q' }), [
    { v: 1, op: 'failure', id: 0, action: 'sendnow', error: 'sendnow_failed', entry: 'q' },
  ])
  assert.deepEqual(paramsFor('sessions.sendNow'), [{ sessionId: 'new', itemId: 'q' }])
  assert.deepEqual(paramsFor('sessions.steer'), [{ sessionId: 'new', itemId: 'q' }])
  const pending = {
    id: 'engine',
    type: 'select',
    category: 'model',
    value: 'first',
    choices: [
      { value: 'first', name: 'First' },
      { value: 'next', name: 'Next' },
    ],
    pending: { value: 'next', wait: 'turn' },
  }
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: 'new',
      seq: 3,
      patches: [{ op: 'session.update', changes: { config: [pending] } }],
    },
  })
  const blocked = await invoke({ op: 'queue', now: true, text: 'switching', token: 8 })
  assert.deepEqual(
    blocked.find((x) => x.op === 'queued'),
    {
      v: 1,
      op: 'queued',
      id: 0,
      token: 8,
      entry: 'q',
    },
  )
  assert.equal(blocked.find((x) => x.op === 'failure')?.error, 'sendnow_failed')
  assert.equal(paramsFor('sessions.steer').length, 1)
  assert.equal(paramsFor('sessions.sendNow').length, 1)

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

  await verifyProgressiveAndDraftSwitching(LiveClient, project)
  await verifyDeviceSessionSync(LiveClient, project)
  await verifyLiveSubagents(LiveClient)
}

async function verifyDeviceSessionSync(LiveClient, project) {
  const base = {
    id: 'source',
    agentId: 'codex',
    origin: 'user',
    projectPath: project,
    title: 'Source',
    createdAt: 10,
    updatedAt: 11,
    archivedAt: null,
    pinnedAt: null,
    parentId: null,
    permissionCount: 0,
    status: 'ready',
  }
  const frames = []
  const port = {
    async request(method) {
      switch (method) {
        case 'projects.list':
          return [{ path: project, name: 'Project', missing: false }]
        case 'sessions.list':
          return [{ ...base, id: 'removed' }]
        case 'sessions.summary':
          return { summary: base }
        case 'sessions.fork': {
          const forked = { ...base, id: 'local-fork' }
          push(forked)
          push({ id: 'phone', title: 'First title' })
          push({ id: 'phone', title: 'Updated on phone', attention: 'unread' })
          push({ id: 'gone' })
          client.receive({ type: 'session.removed', sessionId: 'gone' })
          push({ id: 'gone', title: 'Stale title' })
          return forked
        }
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => frames.push(frame))
  const push = (fields) =>
    client.receive({ type: 'session.summary', summary: { ...base, ...fields } })
  const start = client.start()
  push(base)
  client.receive({ type: 'session.removed', sessionId: 'removed' })
  await start
  const [catalog] = frames.splice(0)
  assert.equal(catalog.op, 'catalog')
  assert.deepEqual(
    catalog.sessions.map((s) => s.id),
    ['source'],
  )

  const data = { action: 'fork', handle: catalog.sessions[0].handle }
  client.processLine(
    JSON.stringify({ v: 1, op: 'service', service: 'sessions', id: 1, token: 1, data }),
  )
  await client.drain()
  const reply = frames.find((f) => f.op === 'service')
  assert.equal(reply.data.session.id, 'local-fork')
  const added = frames.filter((f) => f.op === 'summary').map((f) => f.session)
  assert.deepEqual(
    added.map((s) => s.id),
    ['phone'],
  )
  assert.equal(added[0].title, 'Updated on phone')
  assert.equal(added[0].unread, true)
  frames.length = 0
  push({ id: 'phone', status: 'running' })
  assert.equal(frames.shift().session.handle, added[0].handle)
  client.receive({ type: 'session.removed', sessionId: 'phone' })
  assert.deepEqual(frames.shift().data, { event: 'removed', key: 'phone' })
  push({ id: 'phone' })
  push({ id: 'draft', prepared: true })
  push({ id: 'sub', origin: 'subagent' })
  push({ id: 'fake', agentId: 'fake-agent' })
  push({ id: 'archived', archivedAt: 15 })
  assert.deepEqual(frames, [])
  await client.close()
}

async function verifyProgressiveAndDraftSwitching(LiveClient, project) {
  const folder = { name: 'project', path: project, missing: false }
  const claude = {
    id: 'claude-code',
    name: 'Claude Code',
    state: 'ready',
    signIn: 'signed-in',
  }
  const codex = {
    id: 'codex',
    name: 'Codex',
    state: 'available',
    signIn: 'signed-in',
    binaryPath: 'codex',
  }
  const neon = {
    id: 'antigravity~neon',
    name: 'Neon',
    state: 'available',
    signIn: 'unknown',
    binaryPath: 'agy',
  }
  const missingCline = {
    id: 'cline',
    name: 'Cline',
    state: 'not-installed',
    signIn: 'unknown',
  }
  const codexOptions = () => ({
    agentId: 'codex',
    observedAt: Date.now(),
    config: [
      {
        id: 'model',
        category: 'model',
        type: 'select',
        value: 'one',
        choices: [{ value: 'one', name: 'One' }],
      },
      {
        id: 'effort',
        category: 'thought_level',
        type: 'select',
        value: 'medium',
        choices: [
          { value: 'medium', name: 'Medium' },
          { value: 'high', name: 'High' },
        ],
      },
    ],
    levels: {},
    remembered: {},
  })

  const frames = []
  const calls = []
  let listGate = Promise.withResolvers()
  let listResult = [claude, codex, neon]
  let failList = false
  let optionsList = [codexOptions()]
  let claudeReadGate
  let failCodexRead = false
  let checkedStatuses = [claude, codex, neon]
  let checkGate
  const createdSession = {
    id: 'draft-created',
    agentId: 'codex',
    projectPath: project,
    title: 'Draft',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 0,
    status: 'running',
    origin: 'user',
  }
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [folder]
        case 'sessions.list':
          return []
        case 'agents.list':
          if (listGate) await listGate.promise
          if (failList) throw new Error('discovery failed')
          return listResult
        case 'agents.check':
          if (checkGate) {
            checkGate.entered.resolve()
            await checkGate.release.promise
          }
          return checkedStatuses
        case 'agents.readOptions':
          if (params.agentId === 'claude-code' && claudeReadGate) {
            claudeReadGate.entered.resolve()
            await claudeReadGate.release.promise
          }
          if (params.agentId === 'codex' && failCodexRead) throw new Error('temporary read error')
          return
        case 'agents.options':
          return optionsList
        case 'sessions.create':
          return createdSession
        case 'sessions.open':
          return {
            session: {
              ...createdSession,
              config: [],
              queue: [],
              queuePaused: false,
              usage: null,
            },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
          return
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => frames.push(frame))
  const send = (request) => client.processLine(JSON.stringify({ v: 1, id: 0, ...request }))

  // Events arriving before start() are buffered and never emitted before catalog.
  client.receive({ type: 'agent.status', status: { ...claude, id: 'fake-agent' } })
  client.receive({ type: 'agent.status', status: { ...codex, hidden: true } })
  client.receive({ type: 'agent.status', status: missingCline })
  assert.deepEqual(frames, [])

  // Buffer a usable agent before start(); it flushes right after catalog with discovering: true.
  client.receive({ type: 'agent.status', status: neon })
  assert.deepEqual(frames, [])
  await client.start()
  const afterStart = frames.splice(0)
  assert.equal(afterStart.length, 2)
  assert.equal(afterStart[0].op, 'catalog')
  assert.equal(afterStart[1].op, 'agents')
  assert.equal(afterStart[1].discovering, true)
  assert.deepEqual(
    afterStart[1].agents.map((a) => [a.id, a.state]),
    [
      ['antigravity~neon', 'unchecked'],
      ['cline', 'missing'],
    ],
  )

  // Start agents.list (held on listGate) and stream out-of-order agent.status updates.
  const loading = client.loadAgents()
  client.receive({ type: 'agent.status', status: codex })
  client.receive({ type: 'agent.status', status: claude })
  // Duplicate status with unchanged projection is deduplicated.
  client.receive({ type: 'agent.status', status: { ...codex, version: '2.0.0' } })
  // Hiding an agent mid-discovery immediately removes it from progressive snapshots.
  client.receive({ type: 'agent.status', status: { ...missingCline, hidden: true } })
  const progressive = frames.splice(0)
  assert.equal(progressive.length, 3)
  assert.ok(progressive.every((f) => f.op === 'agents' && f.discovering === true))
  // Catalog order is enforced regardless of arrival order (claude-code < codex < antigravity~neon).
  assert.deepEqual(
    progressive[1].agents.map((a) => [a.id, a.state]),
    [
      ['claude-code', 'available'],
      ['codex', 'available'],
      ['antigravity~neon', 'unchecked'],
      ['cline', 'missing'],
    ],
  )
  assert.deepEqual(
    progressive[2].agents.map((a) => [a.id, a.state]),
    [
      ['claude-code', 'available'],
      ['codex', 'available'],
      ['antigravity~neon', 'unchecked'],
    ],
  )

  // The default agent can load while unrelated CLIs are still being detected.
  const claudeOptions = { ...codexOptions(), agentId: claude.id }
  optionsList = [claudeOptions]
  calls.length = 0
  send({ op: 'checkagent', id: 0, token: 28, project, agent: claude.id })
  await client.drain()
  const [early] = frames.splice(0)
  assert.equal(early.op, 'agent')
  assert.equal(early.agent.id, claude.id)
  assert.equal(early.agent.model, 'one')
  assert.deepEqual(calls, [
    ['agents.readOptions', { agentId: claude.id, projectPath: project }],
    ['agents.options', undefined],
  ])
  optionsList = [codexOptions()]

  // Calibration always emits one final frame without discovering, even when content is identical.
  listGate.resolve()
  await loading
  const [calibrated] = frames.splice(0)
  assert.equal(calibrated.op, 'agents')
  assert.equal('discovering' in calibrated, false)
  assert.deepEqual(calibrated.agents, progressive[2].agents)

  // Post-calibration: duplicate updates are deduplicated; real changes and removals push without discovering.
  client.receive({ type: 'agent.status', status: { ...codex, version: '2.1.0' } })
  assert.deepEqual(frames, [])
  client.receive({ type: 'agent.status', status: { ...neon, signIn: 'required' } })
  const [authChanged] = frames.splice(0)
  assert.equal(authChanged.op, 'agents')
  assert.equal('discovering' in authChanged, false)
  assert.equal(authChanged.agents.find((a) => a.id === 'antigravity~neon').state, 'auth_required')
  client.receive({ type: 'agent.removed', agentId: 'antigravity~neon' })
  const [removedFrame] = frames.splice(0)
  assert.equal(removedFrame.op, 'agents')
  assert.equal('discovering' in removedFrame, false)
  assert.deepEqual(
    removedFrame.agents.map((a) => a.id),
    ['claude-code', 'codex'],
  )

  // A registered agent uses the host's config check without re-running binary discovery.
  calls.length = 0
  send({ op: 'checkagent', id: 0, token: 1, project, agent: 'codex' })
  await client.drain()
  const [fastAgent] = frames.splice(0)
  assert.equal(fastAgent.op, 'agent')
  assert.equal(fastAgent.token, 1)
  assert.equal(fastAgent.agent.state, 'available')
  assert.deepEqual(calls, [
    ['agents.options', undefined],
    ['agents.readOptions', { agentId: 'codex', projectPath: project }],
    ['agents.options', undefined],
  ])

  // Browsing another agent does not replace the checked draft. An old preview
  // cannot be selected, and accepting a current preview needs no second probe.
  const browse = { op: 'checkagent', id: 0, project, agent: 'claude-code' }
  const other = { ...codexOptions(), agentId: 'claude-code' }
  other.config[0].value = 'other'
  other.config[0].choices = [{ value: 'other', name: 'Other' }]
  optionsList = [other]
  send({ ...browse, token: 30, preview: true })
  await client.drain()
  assert.equal(frames.shift().agent.id, 'claude-code')
  send({ op: 'service', service: 'options', token: 31, data: { action: 'draft', model: 'one' } })
  await client.drain()
  assert.equal(frames.shift().data.groups[0].choices.length, 2)
  send({ ...browse, token: 32, accept: 29, model: 'other' })
  await client.drain()
  assert.equal(frames.shift().error, 'agent_unavailable')
  send({ ...browse, token: 33, preview: true })
  await client.drain()
  assert.equal(frames.shift().token, 33)
  calls.length = 0
  send({ ...browse, token: 34, accept: 33, model: 'other' })
  await client.drain()
  const picked = frames.shift()
  assert.equal(picked.agent.id, 'claude-code')
  assert.equal(picked.agent.model, 'other')
  assert.deepEqual(calls, [])
  optionsList = [codexOptions()]
  send({ op: 'checkagent', id: 0, token: 35, project, agent: 'codex' })
  await client.drain()
  assert.equal(frames.shift().agent.id, 'codex')

  // Live auth expiry invalidates an already-checked draft before create or draft option reads.
  client.receive({ type: 'agent.status', status: { ...codex, signIn: 'required' } })
  frames.splice(0)
  send({
    op: 'service',
    service: 'options',
    id: 0,
    token: 2,
    data: { action: 'draft', model: 'one' },
  })
  await client.drain()
  assert.equal(frames.shift().error, 'auth_required')
  send({ op: 'create', id: 0, epoch: 1, project, agent: 'codex', text: 'blocked' })
  await client.drain()
  assert.equal(frames.shift().error, 'auth_required')

  // Restore codex availability via live status, then verify slow stale check does not block latest switch.
  client.receive({ type: 'agent.status', status: codex })
  frames.splice(0)
  claudeReadGate = { entered: Promise.withResolvers(), release: Promise.withResolvers() }
  send({ op: 'checkagent', id: 0, token: 10, project, agent: 'claude-code' })
  await claudeReadGate.entered.promise

  // While slow claude-code check (token 10) is stuck, switching same draft to codex (token 11) finishes immediately.
  send({ op: 'checkagent', id: 0, token: 11, project, agent: 'codex' })
  await setImmediate()
  await setImmediate()
  const fastSwitch = frames.splice(0)
  assert.equal(fastSwitch.length, 1)
  assert.equal(fastSwitch[0].op, 'agent')
  assert.equal(fastSwitch[0].token, 11)
  assert.equal(fastSwitch[0].agent.id, 'codex')

  // Draft effort options work immediately for token 11 while abandoned token 10 is still in flight.
  send({
    op: 'service',
    service: 'options',
    id: 0,
    token: 12,
    data: { action: 'draft', model: 'one' },
  })
  await setImmediate()
  await setImmediate()
  const [draftEffort] = frames.splice(0)
  assert.equal(draftEffort.op, 'service')
  assert.equal(draftEffort.token, 12)
  assert.equal(draftEffort.data.groups[0].choices.length, 2)

  // Releasing abandoned token 10 (including a late failure) must emit nothing and leave token 11's draft intact.
  claudeReadGate.release.reject(new Error('late timeout'))
  await client.drain()
  assert.deepEqual(frames, [])

  // Starting a newer check immediately clears the previous checked draft so stale options cannot be read or submitted.
  claudeReadGate = { entered: Promise.withResolvers(), release: Promise.withResolvers() }
  send({ op: 'checkagent', id: 0, token: 13, project, agent: 'claude-code' })
  await claudeReadGate.entered.promise
  send({
    op: 'service',
    service: 'options',
    id: 0,
    token: 14,
    data: { action: 'draft', model: 'one' },
  })
  send({ op: 'create', id: 0, epoch: 4, project, agent: 'codex', text: 'stale-draft' })
  await setImmediate()
  await setImmediate()
  const blockedDuringSwitch = frames.splice(0)
  assert.equal(blockedDuringSwitch.length, 2)
  assert.equal(blockedDuringSwitch[0].error, 'agent_unavailable')
  assert.equal(blockedDuringSwitch[1].error, 'agent_unavailable')
  claudeReadGate.release.resolve()
  await client.drain()
  assert.equal(frames.shift().token, 13)
  // Switch back to codex on id 0 so the final create assertion below exercises codex.
  send({ op: 'checkagent', id: 0, token: 15, project, agent: 'codex' })
  await client.drain()
  assert.equal(frames.shift().token, 15)

  // Failed checkagent marks agent for explicit retry with agents.check on next attempt.
  calls.length = 0
  optionsList = [{ ...codexOptions(), observedAt: Date.now() - 10 * 60_000 }]
  failCodexRead = true
  send({ op: 'checkagent', id: 1, token: 20, project, agent: 'codex' })
  await client.drain()
  const [failedCheck] = frames.splice(0)
  assert.equal(failedCheck.op, 'failure')
  assert.equal(failedCheck.action, 'checkagent')
  assert.equal(failedCheck.token, 20)

  calls.length = 0
  failCodexRead = false
  optionsList = [codexOptions()]
  send({ op: 'checkagent', id: 1, token: 21, project, agent: 'codex' })
  await client.drain()
  const [retriedCheck] = frames.splice(0)
  assert.equal(retriedCheck.op, 'agent')
  assert.equal(retriedCheck.token, 21)
  assert.ok(
    calls.some(([method, params]) => method === 'agents.check' && params.agentId === 'codex'),
  )

  // Creating on draft id 0 still works with token 11's intact draft, forwarding worktree options.
  calls.length = 0
  send({
    op: 'create',
    id: 0,
    epoch: 5,
    project,
    agent: 'codex',
    model: 'one',
    worktree: { base: 'main', branch: 'kettu/fix-tray' },
    text: 'hello',
  })
  await client.drain()
  assert.equal(
    frames.some((f) => f.op === 'created' && f.id === 0),
    true,
  )
  assert.deepEqual(calls.find(([method]) => method === 'sessions.create')?.[1]?.worktree, {
    base: 'main',
    branch: 'kettu/fix-tray',
  })
  frames.splice(0)

  // Creating on an existing worktree forwards `{ path }` and maps host `conflict` safely.
  const existingWtPath = path.join(project, '.kettu', 'worktrees', 'feat-existing')
  const existingSecret = 'private-host-field'
  const existingSummary = {
    id: 'wt-session',
    agentId: 'codex',
    projectPath: project,
    title: 'Existing WT',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 0,
    status: 'running',
    origin: 'user',
    worktree: {
      branch: 'kettu/feat-existing',
      path: existingWtPath,
      base: 'main',
      state: 'ready',
    },
  }
  let existingCreateError = null
  const existingCalls = []
  const existingFrames = []
  const existingClient = new LiveClient(
    {
      async request(method, params) {
        existingCalls.push([method, params])
        switch (method) {
          case 'projects.list':
            return [folder]
          case 'sessions.list':
            return []
          case 'agents.list':
            return [codex]
          case 'agents.check':
            return { ...codex, state: 'ready', configOptions: [] }
          case 'agents.readOptions':
            return {
              agentId: 'codex',
              projectPath: params.projectPath,
              options: [],
              updatedAt: 1,
            }
          case 'sessions.create':
            if (existingCreateError) throw existingCreateError
            return existingSummary
          case 'sessions.show':
            return {
              sessions: {
                'wt-session': {
                  summary: existingSummary,
                  entries: [],
                  pendingPermissions: [],
                  queued: [],
                  status: 'running',
                },
              },
            }
          case 'sessions.unwatch':
            return
          default:
            return []
        }
      },
    },
    (frame) => existingFrames.push(frame),
  )
  await existingClient.start()
  await existingClient.loadAgents()
  existingFrames.splice(0)
  existingClient.processLine(
    JSON.stringify({ v: 1, id: 2, op: 'checkagent', token: 40, project, agent: 'codex' }),
  )
  await existingClient.drain()
  existingFrames.splice(0)
  existingCreateError = Object.assign(new Error(existingSecret), {
    name: 'PortRequestError',
    code: 'conflict',
  })
  existingClient.processLine(
    JSON.stringify({
      v: 1,
      id: 2,
      op: 'create',
      epoch: 1,
      project,
      agent: 'codex',
      worktree: { path: existingWtPath },
      text: 'try setup-failed worktree',
    }),
  )
  await existingClient.drain()
  assert.equal(existingFrames[0]?.op, 'failure')
  assert.equal(existingFrames[0]?.action, 'create')
  assert.equal(existingFrames[0]?.error, 'conflict')
  assert(!JSON.stringify(existingFrames).includes(existingSecret))

  existingCreateError = null
  existingFrames.splice(0)
  existingCalls.length = 0
  existingClient.processLine(
    JSON.stringify({
      v: 1,
      id: 2,
      op: 'create',
      epoch: 2,
      project,
      agent: 'codex',
      worktree: { path: existingWtPath },
      text: 'continue in existing worktree',
    }),
  )
  await existingClient.drain()
  assert.deepEqual(existingCalls.find(([method]) => method === 'sessions.create')?.[1]?.worktree, {
    path: existingWtPath,
  })
  const wtCreated = existingFrames.find((f) => f.op === 'created' && f.id === 2)
  assert.equal(wtCreated?.session?.worktree?.path, existingWtPath)
  assert.equal(wtCreated?.session?.worktree?.branch, 'kettu/feat-existing')
  await existingClient.close()

  // An old check result cannot re-register a CLI removed while the check was running.
  client.receive({ type: 'agent.status', status: { ...codex, signIn: 'required' } })
  frames.splice(0)
  checkGate = { entered: Promise.withResolvers(), release: Promise.withResolvers() }
  send({ op: 'checkagent', id: 1, token: 22, project, agent: 'codex' })
  await checkGate.entered.promise
  client.receive({ type: 'agent.removed', agentId: 'codex' })
  checkGate.release.resolve()
  await client.drain()
  assert.deepEqual(
    frames.map((f) => f.op),
    ['agents', 'failure'],
  )
  assert.equal(
    frames[0].agents.some((a) => a.id === 'codex'),
    false,
  )
  assert.equal(frames[1].error, 'agent_unavailable')
  frames.splice(0)

  // Failed loadAgents rejects without emitting an empty calibrated agents frame.
  listGate = null
  failList = true
  await assert.rejects(client.loadAgents(), { code: 'request_failed' })
  assert.deepEqual(frames, [])
  await client.close()

  // The first paint uses the saved choices even if the project probe has not
  // returned. A push replaces them in-place, including an open preview.
  const watches = new Map()
  let bindings = []
  const warm = new LiveClient(
    {
      async request(method, params) {
        if (method === 'agentProviders.get') return { bindings }
        if (method === 'providers.list') {
          return [
            {
              id: 'relay',
              name: 'Relay',
              endpoints: { responses: 'https://example.invalid/api' },
              models: [{ id: 'relay-model', enabled: true }],
            },
          ]
        }
        return port.request(method, params)
      },
    },
    (frame) => frames.push(frame),
    {
      profile: project,
      settings: {
        locale: () => 'en',
        cloud: () => false,
        snapshot: () => ({ workflow: { customModels: {} } }),
      },
      watchAgentOptions(id, folder, changed) {
        assert.equal(folder, project)
        watches.set(id, changed)
        return () => watches.delete(id)
      },
    },
  )
  const request = (data) => warm.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
  warm.receive({ type: 'agent.status', status: claude })
  warm.receive({ type: 'agent.status', status: codex })
  optionsList = [claudeOptions, codexOptions()]
  await Promise.all([warm.start(), warm.loadAgentOptions()])
  frames.length = 0
  calls.length = 0
  claudeReadGate = { entered: Promise.withResolvers(), release: Promise.withResolvers() }
  request({ ...browse, token: 40 })
  await claudeReadGate.entered.promise
  const cached = frames.shift()
  assert.equal(cached.agent.model, 'one')
  // Edits while a slow probe is running need one more read after it finishes.
  const changed = watches.get(claude.id)
  changed()
  changed()
  assert.deepEqual(calls, [['agents.readOptions', { agentId: claude.id, projectPath: project }]])
  claudeReadGate.release.resolve()
  await warm.drain()
  assert.deepEqual(
    calls.map(([name]) => name),
    ['agents.readOptions', 'agents.readOptions'],
  )

  const effort = {
    op: 'service',
    service: 'options',
    token: 41,
    data: { action: 'draft', model: 'one' },
  }
  request(effort)
  await warm.drain()
  const revision = frames.shift().data.revision
  request({
    ...effort,
    data: { action: 'setDraft', model: 'one', revision, kind: 'effort', index: 1 },
  })
  await warm.drain()
  assert.equal(frames.shift().data.groups[0].choices[1].selected, true)
  request({ ...browse, agent: codex.id, token: 42, preview: true })
  await warm.drain()
  assert.equal(frames.shift().token, 42)
  const added = structuredClone(claudeOptions)
  added.config[0].choices.push({ value: 'two', name: 'Two' })
  const replaced = codexOptions()
  replaced.config[0].choices = [{ value: 'new', name: 'New' }]
  replaced.config[0].value = 'new'
  calls.length = 0
  warm.receive({ type: 'agent.options', options: added })
  warm.receive({ type: 'agent.options', options: replaced })
  await warm.drain()
  assert.deepEqual(
    frames.splice(0).map((f) => [f.token, f.agent.models.map((m) => m.id)]),
    [
      [40, ['one', 'two']],
      [42, ['new']],
    ],
  )
  assert.deepEqual(calls, [])
  request(effort)
  await warm.drain()
  const refreshed = frames.shift().data
  assert.notEqual(refreshed.revision, revision)
  assert.equal(refreshed.groups[0].choices[1].selected, true)
  request({ ...effort, data: { action: 'draft', preview: 42, model: 'one' } })
  await warm.drain()
  assert.equal(frames.shift().error, 'invalid_request')
  request({ ...browse, agent: codex.id, token: 43, accept: 42, model: 'new' })
  await warm.drain()
  assert.equal(frames.shift().agent.model, 'new')
  warm.receive({ type: 'agent.options', options: claudeOptions })
  changed()
  await warm.drain()
  assert.deepEqual(frames, [])
  assert.deepEqual([...watches.keys()], [codex.id])
  assert.deepEqual(calls, [])
  bindings = [{ providerId: 'relay' }]
  warm.receive({ type: 'agentProviders.changed', agentId: codex.id })
  await warm.drain()
  const bound = frames.shift()
  assert.equal(bound.token, 43)
  assert.deepEqual(
    bound.agent.models.map((model) => model.name),
    ['New', 'Relay · relay-model'],
  )
  bindings = []
  warm.receive({ type: 'providers.changed' })
  await warm.drain()
  assert.deepEqual(
    frames.shift().agent.models.map((model) => model.name),
    ['New'],
  )
  await warm.close()
  assert.equal(watches.size, 0)

  await verifyWorkspaceFolderBinding(LiveClient)
}

async function verifyWorkspaceFolderBinding(LiveClient) {
  const mainProject = path.resolve('wt-main-project')
  const otherProject = path.resolve('wt-other-project')
  const wtPath = path.resolve('wt-isolated-branch')
  const wtRoot = path.resolve('wt-task-folder')
  const wtCwd = path.join(wtRoot, 'packages', 'app')
  const wtSiblingCwd = path.join(`${wtRoot}-sibling`, 'packages', 'app')
  const wtTraversalCwd = `${wtRoot}${path.sep}..${path.sep}wt-main-project`
  const wtBareRoot = path.parse(wtRoot).root
  const wtUnreadyPath = path.resolve('wt-setup-pending')
  const wtCorruptPath = path.resolve('wt-corrupt-branch')
  const wtRemovedPath = path.resolve('wt-removed-row')

  const baseSession = {
    agentId: 'codex',
    projectPath: mainProject,
    title: 'Session',
    createdAt: 100,
    updatedAt: 200,
    permissionCount: 0,
    pinnedAt: null,
    archivedAt: null,
    status: 'ready',
    origin: 'user',
  }
  const plainSession = { ...baseSession, id: 'ws-plain' }
  const readySingle = {
    ...baseSession,
    id: 'ws-ready-single',
    worktree: { branch: 'kettu/single', path: wtPath, base: 'main', state: 'ready' },
  }
  const readyTaskCwd = {
    ...baseSession,
    id: 'ws-ready-cwd',
    worktree: {
      branch: 'kettu/task',
      path: wtRoot,
      cwd: wtCwd,
      base: 'main',
      state: 'ready',
    },
  }
  const unreadySession = {
    ...baseSession,
    id: 'ws-unready',
    worktree: { branch: 'kettu/setup', path: wtUnreadyPath, base: 'main', state: 'setup' },
  }
  const corruptBranchSession = {
    ...baseSession,
    id: 'ws-corrupt-branch',
    worktree: { branch: '', path: wtCorruptPath, base: 'main', state: 'ready' },
  }
  const corruptPathSession = {
    ...baseSession,
    id: 'ws-corrupt-path',
    worktree: { branch: 'kettu/broken', path: '', base: 'main', state: 'ready' },
  }
  const corruptCwdSession = {
    ...baseSession,
    id: 'ws-corrupt-cwd',
    worktree: { branch: 'kettu/broken-cwd', path: wtRoot, cwd: '', base: 'main', state: 'ready' },
  }
  const removableSession = {
    ...baseSession,
    id: 'ws-removable',
    worktree: { branch: 'kettu/removable', path: wtRemovedPath, base: 'main', state: 'ready' },
  }
  const scratchSession = {
    ...baseSession,
    id: 'ws-scratch',
    scratch: true,
  }
  const readyEqualCwd = {
    ...baseSession,
    id: 'ws-ready-equal-cwd',
    worktree: {
      branch: 'kettu/equal',
      path: wtRoot,
      cwd: `${wtRoot}${path.sep}`,
      base: 'main',
      state: 'ready',
    },
  }
  const escapedMainCwd = {
    ...baseSession,
    id: 'ws-escaped-main',
    worktree: {
      branch: 'kettu/escape-main',
      path: wtRoot,
      cwd: mainProject,
      base: 'main',
      state: 'ready',
    },
  }
  const escapedPrefixCwd = {
    ...baseSession,
    id: 'ws-escaped-prefix',
    worktree: {
      branch: 'kettu/escape-prefix',
      path: wtRoot,
      cwd: wtSiblingCwd,
      base: 'main',
      state: 'ready',
    },
  }
  const escapedTraversalCwd = {
    ...baseSession,
    id: 'ws-escaped-traversal',
    worktree: {
      branch: 'kettu/escape-traversal',
      path: wtRoot,
      cwd: wtTraversalCwd,
      base: 'main',
      state: 'ready',
    },
  }
  const pseudoReadyRoot = {
    ...baseSession,
    id: 'ws-bare-root',
    worktree: {
      branch: 'kettu/bare-root',
      path: wtBareRoot,
      cwd: mainProject,
      base: 'main',
      state: 'ready',
    },
  }
  const allSessions = [
    plainSession,
    readySingle,
    readyTaskCwd,
    unreadySession,
    corruptBranchSession,
    corruptPathSession,
    corruptCwdSession,
    removableSession,
    scratchSession,
    readyEqualCwd,
    escapedMainCwd,
    escapedPrefixCwd,
    escapedTraversalCwd,
    pseudoReadyRoot,
  ]
  const byId = new Map(allSessions.map((s) => [s.id, s]))
  const frames = []
  const mediaRequests = []
  const port = {
    async request(method, params) {
      switch (method) {
        case 'media.open':
          mediaRequests.push(params)
          return { kind: 'not_found' }
        case 'projects.list':
          return [
            { name: 'main', path: mainProject, missing: false },
            { name: 'other', path: otherProject, missing: false },
          ]
        case 'agents.list':
          return []
        case 'sessions.list':
          return allSessions
        case 'sessions.open': {
          const summary = byId.get(params.sessionId)
          return {
            session: { ...summary, config: [], queue: [], queuePaused: false, usage: null },
            entries: [],
            seq: 1,
            older: null,
          }
        }
        case 'sessions.watch':
        case 'sessions.show':
        case 'sessions.unwatch':
          return
        default:
          throw new Error(`unexpected method in workspace binding test: ${method}`)
      }
    },
  }

  const client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  const catalog = frames.find((f) => f.op === 'catalog')
  assert.ok(catalog)

  // LiveSummary preserves `cwd` and preserves corrupted worktree records without dropping them.
  const catTask = catalog.sessions.find((s) => s.id === readyTaskCwd.id)
  assert.equal(catTask?.worktree?.path, wtRoot)
  assert.equal(catTask?.worktree?.cwd, wtCwd)
  const catCorruptBranch = catalog.sessions.find((s) => s.id === corruptBranchSession.id)
  assert.deepEqual(catCorruptBranch?.worktree, {
    branch: '',
    path: wtCorruptPath,
    base: 'main',
    state: 'ready',
  })
  const catCorruptPath = catalog.sessions.find((s) => s.id === corruptPathSession.id)
  assert.deepEqual(catCorruptPath?.worktree, {
    branch: 'kettu/broken',
    path: '',
    base: 'main',
    state: 'ready',
  })
  const catCorruptCwd = catalog.sessions.find((s) => s.id === corruptCwdSession.id)
  assert.deepEqual(catCorruptCwd?.worktree, {
    branch: 'kettu/broken-cwd',
    path: wtRoot,
    cwd: '',
    base: 'main',
    state: 'ready',
  })

  const openRow = async (id, sessionId, epoch) => {
    client.processLine(JSON.stringify({ v: 1, op: 'open', id, epoch, session: sessionId }))
    await client.drain()
  }
  await openRow(1, plainSession.id, 1)
  await openRow(2, readySingle.id, 1)
  await openRow(3, readyTaskCwd.id, 1)
  await openRow(4, unreadySession.id, 1)
  await openRow(5, corruptBranchSession.id, 1)
  await openRow(6, corruptPathSession.id, 1)
  await openRow(7, corruptCwdSession.id, 1)
  await openRow(8, removableSession.id, 1)
  await openRow(9, scratchSession.id, 1)
  await openRow(10, readyEqualCwd.id, 1)
  await openRow(11, escapedMainCwd.id, 1)
  await openRow(12, escapedPrefixCwd.id, 1)
  await openRow(13, escapedTraversalCwd.id, 1)
  await openRow(14, pseudoReadyRoot.id, 1)

  const { project, workspace } = client.services.bindings

  // Relative image links use the session's working folder, even when the sidebar groups it elsewhere.
  const readImage = async (id, session, folder) => {
    const source = { kind: 'file', path: './out/day/chart.png' }
    client.processLine(JSON.stringify({ v: 1, op: 'threadmedia', id, token: 1, source }))
    await client.drain()
    assert.deepEqual(
      mediaRequests.splice(0),
      folder ? [{ projectPath: folder, sessionId: session.id, path: source.path }] : [],
    )
    const reply = frames.at(-1)
    assert.equal(reply.op, 'threadmedia')
    assert.equal(reply.result.status, folder ? 'not_found' : 'forbidden')
  }
  await readImage(1, plainSession, mainProject)
  await readImage(2, readySingle, wtPath)
  await readImage(3, readyTaskCwd, wtCwd)
  await readImage(9, scratchSession, mainProject)
  await readImage(11, escapedMainCwd, null)

  // Global project() semantics remain strictly scoped to registered main projects.
  assert.equal(project(mainProject), mainProject)
  assert.equal(project(otherProject), otherProject)
  assert.throws(() => project(wtPath), { code: 'project_unavailable' })
  assert.throws(() => project(wtCwd), { code: 'project_unavailable' })

  // Unbound new draft row (id 20) allows registered main projects, never any session's worktree.
  assert.equal(workspace(20, mainProject), mainProject)
  assert.equal(workspace(20, otherProject), otherProject)
  assert.throws(() => workspace(20, wtPath), { code: 'project_unavailable' })
  assert.throws(() => workspace(20, wtCwd), { code: 'project_unavailable' })
  assert.throws(() => workspace(-1, mainProject), { code: 'invalid_session_id' })
  assert.throws(() => workspace(20, ''), { code: 'invalid_path' })
  assert.throws(() => workspace(20, 'relative/dir'), { code: 'invalid_path' })
  assert.throws(() => workspace(20, `${mainProject}\n`), { code: 'invalid_path' })

  // Bound plain session allows only its own project, not another registered project or worktree.
  assert.equal(workspace(1, mainProject), mainProject)
  assert.throws(() => workspace(1, otherProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(1, wtPath), { code: 'project_unavailable' })

  // Bound ready single-repo worktree allows only wtPath; never silently falls back to mainProject.
  assert.equal(workspace(2, wtPath), wtPath)
  assert.throws(() => workspace(2, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(2, wtCwd), { code: 'project_unavailable' })

  // Bound ready task-folder worktree with cwd != path allows only cwd, not container root or mainProject.
  assert.equal(catTask?.projectPath, mainProject)
  assert.equal(workspace(3, wtCwd), wtCwd)
  assert.throws(() => workspace(3, wtRoot), { code: 'project_unavailable' })
  assert.throws(() => workspace(3, mainProject), { code: 'project_unavailable' })

  // Bound ready worktree with cwd lexically equal to worktree.path (including trailing separator) is allowed.
  assert.equal(workspace(10, wtRoot), `${wtRoot}${path.sep}`)
  assert.throws(() => workspace(10, mainProject), { code: 'project_unavailable' })

  // Escaped cwd (main project, sibling prefix collision, `..` traversal, or bare-root path) is explicitly rejected.
  assert.throws(() => workspace(11, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(11, wtRoot), { code: 'project_unavailable' })
  assert.throws(() => workspace(12, wtSiblingCwd), { code: 'project_unavailable' })
  assert.throws(() => workspace(12, wtRoot), { code: 'project_unavailable' })
  assert.throws(() => workspace(12, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(13, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(13, wtRoot), { code: 'project_unavailable' })
  assert.throws(() => workspace(13, wtTraversalCwd), { code: 'invalid_path' })
  assert.throws(() => workspace(14, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(14, wtBareRoot), { code: 'project_unavailable' })

  // Navigating away (detach) preserves workspace authorization for in-flight / close writes.
  client.processLine(JSON.stringify({ v: 1, op: 'detach', id: 3, epoch: 1 }))
  await client.drain()
  assert.equal(workspace(3, wtCwd), wtCwd)
  assert.throws(() => workspace(3, mainProject), { code: 'project_unavailable' })

  // Unready states (`creating`, `setup`, `setup-failed`, `missing`, `removed`, `gone`) reject all paths.
  for (const state of ['creating', 'setup', 'setup-failed', 'missing', 'removed', 'gone']) {
    client.receive({
      type: 'session.summary',
      summary: {
        ...unreadySession,
        worktree: { ...unreadySession.worktree, state },
      },
    })
    assert.throws(() => workspace(4, wtUnreadyPath), { code: 'project_unavailable' })
    assert.throws(() => workspace(4, mainProject), { code: 'project_unavailable' })
    await readImage(4, unreadySession, null)
  }
  // Once it transitions to `ready`, only wtUnreadyPath becomes available.
  client.receive({
    type: 'session.summary',
    summary: {
      ...unreadySession,
      worktree: { ...unreadySession.worktree, state: 'ready' },
    },
  })
  assert.equal(workspace(4, wtUnreadyPath), wtUnreadyPath)
  assert.throws(() => workspace(4, mainProject), { code: 'project_unavailable' })
  await readImage(4, unreadySession, wtUnreadyPath)

  // Corrupted worktrees (empty branch, empty path, empty cwd) and scratch reject all paths.
  assert.throws(() => workspace(5, wtCorruptPath), { code: 'project_unavailable' })
  assert.throws(() => workspace(5, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(6, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(7, wtRoot), { code: 'project_unavailable' })
  assert.throws(() => workspace(7, mainProject), { code: 'project_unavailable' })
  assert.throws(() => workspace(9, mainProject), { code: 'project_unavailable' })

  // Archived, removed, or worktree-stripped sessions reject with session_closed (never fall back to draft).
  client.receive({
    type: 'session.summary',
    summary: { ...removableSession, archivedAt: 500 },
  })
  assert.throws(() => workspace(8, wtRemovedPath), { code: 'session_closed' })
  assert.throws(() => workspace(8, mainProject), { code: 'session_closed' })

  // Stripping worktree from a worktree session revokes the session instead of falling back to mainProject.
  const stripped = { ...readySingle }
  delete stripped.worktree
  client.receive({ type: 'session.summary', summary: stripped })
  assert.throws(() => workspace(2, wtPath), { code: 'session_closed' })
  assert.throws(() => workspace(2, mainProject), { code: 'session_closed' })

  client.receive({ type: 'session.removed', sessionId: readyTaskCwd.id })
  assert.throws(() => workspace(3, wtCwd), { code: 'session_closed' })
  assert.throws(() => workspace(3, mainProject), { code: 'session_closed' })

  await client.close()
}

export async function verifyWorkspaceLexicalBoundaries(sessionWorkspaceFolder) {
  // Win32 drive & separator / case-folding lexical boundary semantics (no disk I/O).
  const winBase = { projectPath: 'C:\\Repo\\Main' }
  assert.equal(
    sessionWorkspaceFolder(
      {
        ...winBase,
        worktree: {
          branch: 'kettu/win',
          path: 'C:\\Worktrees\\Task',
          cwd: 'c:/worktrees/task/Packages/App',
          base: 'main',
          state: 'ready',
        },
      },
      'win32',
    ),
    'c:/worktrees/task/Packages/App',
  )
  assert.equal(
    sessionWorkspaceFolder(
      {
        ...winBase,
        worktree: {
          branch: 'kettu/win-eq',
          path: 'C:\\Worktrees\\Task',
          cwd: 'c:/worktrees/task/',
          base: 'main',
          state: 'ready',
        },
      },
      'win32',
    ),
    'c:/worktrees/task/',
  )
  assert.equal(
    sessionWorkspaceFolder(
      {
        ...winBase,
        worktree: {
          branch: 'kettu/unc',
          path: '\\\\SERVER\\Share\\wt',
          cwd: '//server/share/WT/app',
          base: 'main',
          state: 'ready',
        },
      },
      'win32',
    ),
    '//server/share/WT/app',
  )
  for (const bad of [
    { path: 'C:\\Worktrees\\Task', cwd: 'C:\\Repo\\Main' },
    { path: 'C:\\Worktrees\\Task', cwd: 'C:\\Worktrees\\Task-sibling\\App' },
    { path: 'C:\\Worktrees\\Task', cwd: 'D:\\Worktrees\\Task\\App' },
    { path: 'C:\\Worktrees\\Task', cwd: 'C:\\Worktrees\\Task\\..\\Repo\\Main' },
    { path: 'C:\\', cwd: 'C:\\Repo\\Main' },
    { path: '\\\\SERVER\\Share\\wt', cwd: '\\\\server\\other\\wt\\app' },
  ]) {
    assert.equal(
      sessionWorkspaceFolder(
        {
          ...winBase,
          worktree: { branch: 'kettu/bad', ...bad, base: 'main', state: 'ready' },
        },
        'win32',
      ),
      null,
    )
  }

  // POSIX case sensitivity and prefix-collision rejection.
  const posixBase = { projectPath: '/repo/main' }
  assert.equal(
    sessionWorkspaceFolder(
      {
        ...posixBase,
        worktree: {
          branch: 'kettu/posix',
          path: '/wt/task',
          cwd: '/wt/task/packages/app',
          base: 'main',
          state: 'ready',
        },
      },
      'linux',
    ),
    '/wt/task/packages/app',
  )
  for (const bad of [
    { path: '/wt/task', cwd: '/repo/main' },
    { path: '/wt/task', cwd: '/wt/task-sibling/app' },
    { path: '/wt/task', cwd: '/wt/Task/app' },
    { path: '/wt/task', cwd: '/wt/task/../repo/main' },
    { path: '/', cwd: '/repo/main' },
  ]) {
    assert.equal(
      sessionWorkspaceFolder(
        {
          ...posixBase,
          worktree: { branch: 'kettu/bad', ...bad, base: 'main', state: 'ready' },
        },
        'linux',
      ),
      null,
    )
  }
}

async function verifyCacheDropProjection(LiveClient, displayCacheDrop, displayInfo) {
  const expiryInfo = (used, ttl, kind) =>
    displayInfo(
      {
        agentId: 'codex',
        config: [{ category: 'model', type: 'select', value: 'gpt-5.5' }],
        commands: [],
        usage: { used, size: 100_000, cache: { lastRequestAt: 1000, ttl, secret: 'private' } },
      },
      null,
      kind,
    ).cacheExpiry
  assert.equal(expiryInfo(19_999, 300_000, 'account'), undefined)
  assert.equal(expiryInfo(20_000, null, 'gateway'), undefined)
  assert.equal(expiryInfo(20_000, -1, 'account'), undefined)
  assert.deepEqual(expiryInfo(20_000, null, 'account'), {
    used: 20_000,
    lastRequestAt: 1000,
    expiresAt: 1_801_000,
    estimate: true,
  })
  assert.deepEqual(expiryInfo(20_000, 300_000, 'gateway'), {
    used: 20_000,
    lastRequestAt: 1000,
    expiresAt: 301_000,
    estimate: false,
  })
  assert.equal(displayCacheDrop(null), null)
  assert.equal(displayCacheDrop(undefined), null)
  assert.equal(displayCacheDrop('bad'), null)

  const base = {
    at: 1_700_000_000_123,
    baselineShare: 0.92,
    currentShare: 0.25,
    baselineCacheRead: 46_000,
    currentCacheRead: 12_500,
    currentTotalInput: 50_000,
    missedTokens: 37_500,
    reason: 'expired',
    extraCostUsd: 0.14,
  }
  assert.deepEqual(
    displayCacheDrop({
      ...base,
      secret: 'do-not-leak',
      path: '/private/repo',
      prompt: 'user text',
      sessionId: 'sess-1',
    }),
    base,
  )
  assert.deepEqual(displayCacheDrop({ ...base, reason: 'custom_text_leak', extraCostUsd: 0.005 }), {
    ...base,
    reason: null,
    extraCostUsd: null,
  })
  assert.deepEqual(displayCacheDrop({ ...base, extraCostUsd: Number.POSITIVE_INFINITY }), {
    ...base,
    extraCostUsd: null,
  })
  for (const invalid of [
    { ...base, at: 0 },
    { ...base, at: -5 },
    { ...base, baselineShare: 1.2 },
    { ...base, currentShare: -0.1 },
    { ...base, currentShare: Number.NaN },
    { ...base, currentTotalInput: 0, currentCacheRead: 0, missedTokens: 0 },
    { ...base, baselineCacheRead: 0 },
    { ...base, currentCacheRead: 50_001 },
    { ...base, missedTokens: 50_001 },
    { ...base, baselineCacheRead: -1 },
  ]) {
    assert.equal(displayCacheDrop(invalid), null)
  }

  // End-to-end live session.patches projection and clearing.
  const project = await realpath(tmpdir())
  const saved = {
    id: 'cache-sess',
    agentId: 'codex',
    projectPath: project,
    title: 'Cache check',
    status: 'ready',
    origin: 'user',
    createdAt: 1000,
    updatedAt: 2000,
    permissionCount: 0,
  }
  const frames = []
  const port = {
    async request(method) {
      if (method === 'projects.list') return [{ name: 'project', path: project, missing: false }]
      if (method === 'sessions.list') return [saved]
      if (method === 'agents.list') return []
      if (method === 'sessions.open') {
        return {
          session: {
            ...saved,
            config: [],
            commands: [],
            queue: [],
            queuePaused: false,
            usage: null,
            context: null,
            turnStartedAt: null,
            cacheDrop: null,
          },
          entries: [],
          older: null,
          plan: null,
          seq: 1,
        }
      }
      if (
        method === 'sessions.watch' ||
        method === 'sessions.unwatch' ||
        method === 'sessions.show'
      )
        return {}
      throw new Error(`unexpected ${method}`)
    },
  }
  const client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  frames.length = 0
  client.processLine(JSON.stringify({ v: 1, op: 'open', id: 1, epoch: 1, session: saved.id }))
  await client.drain()
  const opened = frames.find((f) => f.op === 'thread' && f.id === 1)
  assert.ok(opened)
  assert.equal(opened.info.cacheDrop, undefined)
  assert.equal(opened.info.cacheExpiry, undefined)

  frames.length = 0
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: saved.id,
      seq: 2,
      patches: [
        {
          op: 'session.update',
          changes: {
            status: 'ready',
            usage: { used: 31_000, size: 100_000, cache: { lastRequestAt: 5000, ttl: 300_000 } },
            cacheDrop: { ...base, reason: 'compacted', secret: 'hidden', path: '/secret' },
          },
        },
      ],
    },
  })
  const dropped = frames.find((f) => f.op === 'thread' && f.id === 1)
  assert.ok(dropped)
  assert.deepEqual(dropped.info.cacheDrop, { ...base, reason: 'compacted' })
  assert.deepEqual(dropped.info.cacheExpiry, {
    used: 31_000,
    lastRequestAt: 5000,
    expiresAt: 305_000,
    estimate: false,
  })
  assert.equal('secret' in dropped.info.cacheDrop, false)
  assert.equal('path' in dropped.info.cacheDrop, false)

  frames.length = 0
  client.receive({
    type: 'session.patches',
    batch: {
      sessionId: saved.id,
      seq: 3,
      patches: [
        { op: 'session.update', changes: { status: 'running', usage: null, cacheDrop: null } },
      ],
    },
  })
  const cleared = frames.find((f) => f.op === 'thread' && f.id === 1)
  assert.ok(cleared)
  assert.equal(cleared.info.cacheDrop, undefined)
  assert.equal(cleared.info.cacheExpiry, undefined)
  await client.close()
}

export async function verifyLinkpreviewProjection(LiveClient) {
  const project = await realpath(tmpdir())
  const sess1 = {
    id: 'lp-sess-1',
    agentId: 'codex',
    projectPath: project,
    title: 'Link preview thread',
    status: 'ready',
    origin: 'user',
    createdAt: 1000,
    updatedAt: 2000,
    permissionCount: 0,
  }
  const sess2 = {
    ...sess1,
    id: 'lp-sess-2',
    title: 'Other session',
  }

  const makeView = (s) => ({
    ...s,
    config: [],
    commands: [],
    queue: [],
    queuePaused: false,
    usage: null,
    context: null,
    turnStartedAt: null,
    cacheDrop: null,
  })

  // 6 older pages so the earliest entry sits beyond any 4-page cap until paged into GPUI.
  const olderPages = new Map([
    [
      6,
      {
        entries: [
          {
            kind: 'agent',
            id: 'old-6',
            markdown: 'Page 6 note',
            attachments: [],
            streaming: false,
          },
        ],
        older: 5,
      },
    ],
    [
      5,
      {
        entries: [
          {
            kind: 'agent',
            id: 'old-5',
            markdown: 'Page 5 note',
            attachments: [],
            streaming: false,
          },
        ],
        older: 4,
      },
    ],
    [
      4,
      {
        entries: [
          {
            kind: 'agent',
            id: 'old-4',
            markdown: 'Page 4 note',
            attachments: [],
            streaming: false,
          },
        ],
        older: 3,
      },
    ],
    [
      3,
      {
        entries: [
          {
            kind: 'agent',
            id: 'old-3',
            markdown: 'Page 3 note',
            attachments: [],
            streaming: false,
          },
        ],
        older: 2,
      },
    ],
    [
      2,
      {
        entries: [
          {
            kind: 'agent',
            id: 'old-2',
            markdown: 'Page 2 note',
            attachments: [],
            streaming: false,
          },
        ],
        older: 1,
      },
    ],
    [
      1,
      {
        entries: [
          {
            kind: 'user',
            id: 'old-1',
            content: [{ type: 'text', text: 'Ancient link https://example.org/ancient-loaded' }],
          },
        ],
        older: null,
      },
    ],
  ])

  const calls = []
  const frames = []
  let webLinkPreviews = true
  const runtime = {
    profile: project,
    settings: {
      locale: () => 'en',
      cloud: () => false,
      snapshot: () => ({ thread: { webLinkPreviews } }),
    },
    agentsReady: async () => {},
  }
  const port = {
    async request(method, params) {
      calls.push([method, params])
      if (method === 'projects.list') return [{ name: 'project', path: project, missing: false }]
      if (method === 'sessions.list') return [sess1, sess2]
      if (method === 'agents.list') return []
      if (method === 'sessions.open') {
        if (params.sessionId === sess1.id) {
          return {
            session: makeView(sess1),
            entries: [
              {
                kind: 'user',
                id: 'u1',
                content: [{ type: 'text', text: 'Check https://example.org/docs/subpage' }],
              },
              {
                kind: 'thought',
                id: 'th1',
                markdown: 'Hidden thought https://example.org/thought-only',
                streaming: false,
              },
              {
                kind: 'tool',
                id: 't1',
                title: 'Read file',
                status: 'completed',
                toolKind: 'read',
                content: [
                  { type: 'markdown', markdown: 'Hidden tool https://example.org/tool-only' },
                ],
                locations: [],
                permission: null,
                permissionResult: null,
              },
              {
                kind: 'agent',
                id: 'a1',
                markdown: 'See [Rust](https://docs.rust-lang.org/book/ch01.html) for details.',
                attachments: [],
                streaming: false,
              },
            ],
            older: 6,
            plan: null,
            seq: 1,
          }
        }
        return {
          session: makeView(sess2),
          entries: [
            {
              kind: 'agent',
              id: 'a2',
              markdown: 'Different session without links.',
              attachments: [],
              streaming: false,
            },
          ],
          older: null,
          plan: null,
          seq: 1,
        }
      }
      if (method === 'sessions.page') {
        return olderPages.get(params.before) ?? { entries: [], older: null }
      }
      if (method === 'links.preview') {
        return {
          ok: true,
          card: {
            template: 'media-banner',
            label: new URL(params.url).hostname,
            end: 'Article',
            title: '<b>Mock Title</b>',
            body: 'Mock summary text.',
            media: { src: 'data:image/png;base64,NOPE', alt: 'nope' },
            footer: { text: 'Mock Site', image: 'data:image/png;base64,NOPE2' },
          },
        }
      }
      if (
        method === 'sessions.watch' ||
        method === 'sessions.unwatch' ||
        method === 'sessions.show'
      ) {
        return {}
      }
      throw new Error(`unexpected ${method}`)
    },
  }

  const sendPreview = async (client, id, token, url) => {
    frames.length = 0
    calls.length = 0
    client.processLine(
      JSON.stringify({
        v: 1,
        op: 'service',
        service: 'linkpreview',
        id,
        token,
        data: { action: 'preview', url },
      }),
    )
    await client.drain()
    return frames.find(
      (f) => f.op === 'service' && f.service === 'linkpreview' && f.token === token,
    )
  }

  const client = new LiveClient(port, (frame) => frames.push(frame), runtime)
  await client.start()
  client.processLine(JSON.stringify({ v: 1, op: 'open', id: 1, epoch: 1, session: sess1.id }))
  await client.drain()

  // 1. Valid visible link -> ONLY links.preview RPC (no sessions.snapshot or sessions.page!).
  const okFrame = await sendPreview(client, 1, 10, 'https://docs.rust-lang.org/book/ch01.html')
  assert.ok(okFrame)
  assert.equal(okFrame.error, undefined)
  assert.deepEqual(okFrame.data, {
    status: 'ok',
    preview: {
      title: 'Mock Title',
      description: 'Mock summary text.',
      siteName: 'Mock Site',
      host: 'docs.rust-lang.org',
      kind: 'Article',
    },
  })
  assert.deepEqual(calls, [['links.preview', { url: 'https://docs.rust-lang.org/book/ch01.html' }]])

  // 2. Hidden tool, thought, unpaged ancient message, and incomplete substring -> rejected with ZERO RPCs.
  for (const [tok, url] of [
    [11, 'https://example.org/tool-only'],
    [12, 'https://example.org/thought-only'],
    [13, 'https://example.org/ancient-loaded'],
    [14, 'https://example.org/docs'],
  ]) {
    const denied = await sendPreview(client, 1, tok, url)
    assert.ok(denied)
    assert.equal(denied.error, 'invalid_request')
    assert.equal(calls.length, 0, `expected zero RPCs for rejected ${url}`)
  }

  // 3. Page all 6 older pages into GPUI -> ancient link is now painted and succeeds with ONLY links.preview RPC.
  for (let p = 0; p < 6; p++) {
    client.processLine(JSON.stringify({ v: 1, op: 'page', id: 1 }))
    await client.drain()
  }
  const ancientFrame = await sendPreview(client, 1, 15, 'https://example.org/ancient-loaded')
  assert.ok(ancientFrame)
  assert.equal(ancientFrame.error, undefined)
  assert.equal(ancientFrame.data.status, 'ok')
  assert.deepEqual(calls, [['links.preview', { url: 'https://example.org/ancient-loaded' }]])

  // 4. Opening sess2 on row 2 rejects sess1's link on row 2 with ZERO RPCs.
  frames.length = 0
  client.processLine(JSON.stringify({ v: 1, op: 'open', id: 2, epoch: 1, session: sess2.id }))
  await client.drain()
  assert.ok(frames.find((f) => f.op === 'thread' && f.id === 2))
  const otherSessionDenied = await sendPreview(
    client,
    2,
    16,
    'https://docs.rust-lang.org/book/ch01.html',
  )
  assert.ok(otherSessionDenied)
  assert.equal(otherSessionDenied.error, 'invalid_request')
  assert.equal(calls.length, 0)

  // 5. Detaching row 1 rejects sess1's link with session_not_started and ZERO RPCs.
  client.processLine(JSON.stringify({ v: 1, op: 'detach', id: 1, epoch: 1 }))
  await client.drain()
  const detachedDenied = await sendPreview(
    client,
    1,
    17,
    'https://docs.rust-lang.org/book/ch01.html',
  )
  assert.ok(detachedDenied)
  assert.equal(detachedDenied.error, 'session_not_started')
  assert.equal(calls.length, 0)

  // 6. Re-open sess1 on row 1 with preference off -> operation_restricted and ZERO RPCs.
  frames.length = 0
  client.processLine(JSON.stringify({ v: 1, op: 'open', id: 1, epoch: 2, session: sess1.id }))
  await client.drain()
  assert.ok(frames.find((f) => f.op === 'thread' && f.id === 1))
  webLinkPreviews = false
  const prefOff = await sendPreview(client, 1, 18, 'https://docs.rust-lang.org/book/ch01.html')
  assert.ok(prefOff)
  assert.equal(prefOff.error, 'operation_restricted')
  assert.equal(calls.length, 0)

  await client.close()
}

export async function verifyTerminalRowAndReplyCommand(LiveClient) {
  const F = '`'.repeat(3)

  const completedMarkdown = [
    'Run these checks:',
    `${F}sh`,
    'echo alpha',
    'echo beta',
    F,
    '',
    `${F}console`,
    '$ npm test',
    'PASS',
    F,
    '',
    `${F}powershell`,
    'Get-Location',
    F,
    '',
    `${F}python`,
    'print("not shell")',
    F,
  ].join('\n')

  const makeEntries = () => [
    {
      kind: 'user',
      id: 'u1',
      content: [{ type: 'text', text: `${F}sh\necho from_user\n${F}` }],
    },
    {
      kind: 'agent',
      id: 'a-done',
      markdown: completedMarkdown,
      attachments: [],
      streaming: false,
    },
    {
      kind: 'agent',
      id: 'a-stream',
      markdown: `${F}sh\necho streaming_cmd\n${F}`,
      attachments: [],
      streaming: true,
    },
    {
      kind: 'notice',
      id: 'n1',
      title: 'Notice',
      description: `${F}sh\necho from_notice\n${F}`,
      dismissed: false,
    },
  ]

  function makeScenario(project) {
    const folder = { name: 'repo', path: project, missing: false }
    const sess1 = {
      id: 'sess-term-1',
      agentId: 'codex',
      projectPath: project,
      title: 'Primary',
      createdAt: 1,
      updatedAt: 2,
      permissionCount: 0,
      status: 'ready',
      origin: 'user',
    }
    const sess2 = {
      ...sess1,
      id: 'sess-term-2',
      title: 'Secondary',
    }
    const port = {
      async request(method, params) {
        switch (method) {
          case 'projects.list':
            return [folder]
          case 'sessions.list':
            return [sess1, sess2]
          case 'sessions.open':
            return {
              session: {
                ...(params.sessionId === sess1.id ? sess1 : sess2),
                config: [],
                queue: [],
                queuePaused: false,
                usage: null,
              },
              entries: makeEntries(),
              older: null,
              plan: null,
              seq: 1,
            }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
            return
          default:
            throw new Error(`Unexpected host method: ${method}`)
        }
      },
    }
    return { sess1, sess2, port }
  }

  // 1. Local Linux client: verifies terminalRow lifecycle and strict replyCommand rules.
  {
    const { sess1, sess2, port } = makeScenario('/tmp/term-reply-project')
    const frames = []
    const client = new LiveClient(port, (frame) => frames.push(frame), undefined, 'linux')
    await client.start()

    // Unopened catalog sessions must not resolve terminalRow.
    assert.equal(client.services.bindings.terminalRow(sess1.id), undefined)
    assert.equal(client.services.bindings.terminalRow('unknown-session'), undefined)

    // Open sess1 on row 0 (falsy row id 0 must be preserved).
    client.processLine(JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 1, session: sess1.id }))
    await client.drain()
    const thread = frames.find((f) => f.op === 'thread' && f.id === 0)
    assert.ok(thread)
    assert.equal(client.services.bindings.terminalRow(sess1.id), 0)
    assert.equal(client.services.bindings.terminalRow(sess2.id), undefined)

    const userMsg = thread.messages.find((m) => m.kind === 'user')
    const doneMsg = thread.messages.find(
      (m) => m.kind === 'assistant' && m.text.includes('echo alpha'),
    )
    const streamMsg = thread.messages.find(
      (m) => m.kind === 'assistant' && m.text.includes('echo streaming_cmd'),
    )
    const noticeMsg = thread.messages.find(
      (m) => m.kind === 'assistant' && m.text.includes('echo from_notice'),
    )
    assert.ok(userMsg?.anchor)
    assert.ok(doneMsg?.anchor)
    assert.ok(streamMsg?.anchor)
    assert.ok(noticeMsg?.anchor)

    const { replyCommand } = client.services.bindings
    // Exact full shell and transcript commands on completed assistant message succeed.
    assert.equal(replyCommand(0, doneMsg.anchor, 'echo alpha\necho beta'), true)
    assert.equal(replyCommand(0, doneMsg.anchor, 'npm test'), true)
    // Substring, wrong language, Windows-only tag on linux, user msg, streaming msg, and notice fail.
    assert.equal(replyCommand(0, doneMsg.anchor, 'echo alpha'), false)
    assert.equal(replyCommand(0, doneMsg.anchor, 'Get-Location'), false)
    assert.equal(replyCommand(0, doneMsg.anchor, 'print("not shell")'), false)
    assert.equal(replyCommand(0, userMsg.anchor, 'echo from_user'), false)
    assert.equal(replyCommand(0, streamMsg.anchor, 'echo streaming_cmd'), false)
    assert.equal(replyCommand(0, noticeMsg.anchor, 'echo from_notice'), false)
    assert.equal(replyCommand(1, doneMsg.anchor, 'echo alpha\necho beta'), false)

    // Unpainted live mutation invalidates replyCommand until flushed/painted.
    client.receive({
      type: 'session.patches',
      batch: {
        sessionId: sess1.id,
        seq: 2,
        patches: [{ op: 'entry.appendText', id: 'a-done', text: '\nExtra text' }],
      },
    })
    // Immediately after patch (before 16ms debounce flush), painted text != current entry text.
    assert.equal(replyCommand(0, doneMsg.anchor, 'echo alpha\necho beta'), false)

    // Detach immediately clears terminalRow and replyCommand.
    client.processLine(JSON.stringify({ v: 1, op: 'detach', id: 0, epoch: 1 }))
    await client.drain()
    assert.equal(client.services.bindings.terminalRow(sess1.id), undefined)
    assert.equal(replyCommand(0, doneMsg.anchor, 'echo alpha\necho beta'), false)

    // Re-open sess1 on its bound row 0, then session.removed clears terminalRow.
    client.processLine(JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 2, session: sess1.id }))
    await client.drain()
    assert.equal(client.services.bindings.terminalRow(sess1.id), 0)
    client.receive({ type: 'session.removed', sessionId: sess1.id })
    assert.equal(client.services.bindings.terminalRow(sess1.id), undefined)
    assert.equal(replyCommand(0, doneMsg.anchor, 'echo alpha\necho beta'), false)

    // Open sess2 on row 2, then archiving via session.summary clears terminalRow.
    client.processLine(JSON.stringify({ v: 1, op: 'open', id: 2, epoch: 1, session: sess2.id }))
    await client.drain()
    assert.equal(client.services.bindings.terminalRow(sess2.id), 2)
    client.receive({ type: 'session.summary', summary: { ...sess2, archivedAt: 10 } })
    assert.equal(client.services.bindings.terminalRow(sess2.id), undefined)

    await client.close()
  }

  // 2. Local Windows client accepts powershell/pwsh/cmd tags; remote client rejects both hooks.
  {
    const { sess1, port } = makeScenario('C:\\term-reply-project')
    const frames = []
    const winClient = new LiveClient(port, (frame) => frames.push(frame), undefined, 'win32')
    await winClient.start()
    winClient.processLine(JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 1, session: sess1.id }))
    await winClient.drain()
    const thread = frames.find((f) => f.op === 'thread' && f.id === 0)
    const doneMsg = thread.messages.find(
      (m) => m.kind === 'assistant' && m.text.includes('Get-Location'),
    )
    assert.equal(winClient.services.bindings.replyCommand(0, doneMsg.anchor, 'Get-Location'), true)
    await winClient.close()
    assert.equal(winClient.services.bindings.terminalRow(sess1.id), undefined)
    assert.equal(winClient.services.bindings.replyCommand(0, doneMsg.anchor, 'Get-Location'), false)
  }

  {
    const { sess1, port } = makeScenario('C:\\term-reply-project')
    const frames = []
    const remoteClient = new LiveClient(
      port,
      (frame) => frames.push(frame),
      undefined,
      'win32',
      true,
    )
    await remoteClient.start()
    remoteClient.processLine(
      JSON.stringify({ v: 1, op: 'open', id: 0, epoch: 1, session: sess1.id }),
    )
    await remoteClient.drain()
    const thread = frames.find((f) => f.op === 'thread' && f.id === 0)
    const doneMsg = thread.messages.find(
      (m) => m.kind === 'assistant' && m.text.includes('echo alpha'),
    )
    assert.equal(remoteClient.services.bindings.terminalRow(sess1.id), undefined)
    assert.equal(
      remoteClient.services.bindings.replyCommand(0, doneMsg.anchor, 'echo alpha\necho beta'),
      false,
    )
    await remoteClient.close()
  }
}

export async function verifySummaryCacheProjection(LiveClient) {
  const project = await realpath(tmpdir())
  const base = {
    projectPath: project,
    status: 'ready',
    origin: 'user',
    createdAt: 1000,
    updatedAt: 2000,
    permissionCount: 0,
    pinnedAt: null,
    archivedAt: null,
  }
  const noCache = {
    ...base,
    id: 'cache-none',
    agentId: 'codex',
    title: 'Hello',
    cache: null,
    model: 'gpt-5.4',
  }
  const codexEstimated = {
    ...base,
    id: 'cache-codex',
    agentId: 'codex',
    title: 'Codex warm',
    cache: { lastRequestAt: 2_000, ttl: null },
    model: 'gpt-5.6',
  }
  const claudeEstimated = {
    ...base,
    id: 'cache-claude',
    agentId: 'claude-code',
    title: 'Claude warm',
    cache: { lastRequestAt: 1_000, ttl: null },
    model: 'claude-sonnet-4-5',
  }
  const explicitTtl = {
    ...base,
    id: 'cache-explicit',
    agentId: 'claude-code',
    title: 'Explicit 1h',
    cache: { lastRequestAt: 5_000, ttl: 3_600_000 },
    model: 'claude-sonnet-4-5',
  }
  const malformed = {
    ...base,
    id: 'cache-bad',
    agentId: 'claude-code',
    title: 'Malformed',
    cache: { lastRequestAt: -1, ttl: 300_000 },
    model: 'claude-sonnet-4-5',
  }

  const frames = []
  const changedCaches = () =>
    frames
      .splice(0)
      .filter((f) => f.op === 'summary')
      .map((f) => [f.session.id, f.session.cache])
  let includeAgents = true
  const port = {
    async request(method) {
      if (method === 'projects.list') {
        return [{ path: project, name: 'cache-proj', missing: false }]
      }
      if (method === 'sessions.list') {
        return [noCache, codexEstimated, claudeEstimated, explicitTtl, malformed]
      }
      if (method === 'agents.list') {
        if (!includeAgents) return []
        return [
          {
            id: 'codex',
            name: 'Codex',
            state: 'ready',
            account: { kind: 'account', email: 'private@example.com', label: 'Pro' },
          },
          {
            id: 'claude-code',
            name: 'Claude Code',
            state: 'ready',
            account: { kind: 'account', email: 'claude@example.com', label: 'Max' },
          },
        ]
      }
      throw new Error(`unexpected ${method}`)
    },
  }

  const client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  const catalog = frames.find((f) => f.op === 'catalog')
  assert.ok(catalog)
  const byId = new Map(catalog.sessions.map((s) => [s.id, s]))
  assert.deepEqual(byId.get('cache-none')?.cache, { state: 'none' })
  assert.equal(byId.get('cache-codex')?.cache, undefined)
  assert.deepEqual(byId.get('cache-claude')?.cache, {
    state: 'known',
    lastRequestAt: 1_000,
    ttl: 300_000,
    expiresAt: 301_000,
    estimate: true,
  })
  assert.deepEqual(byId.get('cache-explicit')?.cache, {
    state: 'known',
    lastRequestAt: 5_000,
    ttl: 3_600_000,
    expiresAt: 3_605_000,
    estimate: false,
  })
  assert.equal(byId.get('cache-bad')?.cache, undefined)

  const signedOut = { id: 'codex', name: 'Codex', state: 'ready', account: null }
  client.receive({ type: 'agent.status', status: signedOut })
  client.receive({ type: 'agent.removed', agentId: 'codex' })
  assert.deepEqual(changedCaches(), [])

  // Loading agent statuses learns Codex's OpenAI account kind and re-emits its estimated expiry.
  frames.length = 0
  await client.loadAgents()
  const codexUpdate = frames.find((f) => f.op === 'summary' && f.session.id === 'cache-codex')
  assert.ok(codexUpdate)
  assert.deepEqual(codexUpdate.session.cache, {
    state: 'known',
    lastRequestAt: 2_000,
    ttl: 1_800_000,
    expiresAt: 1_802_000,
    estimate: true,
  })
  assert.equal(JSON.stringify(frames).includes('private@example.com'), false)
  // Unchanged sessions are not re-emitted.
  assert.equal(
    frames.some((f) => f.op === 'summary' && f.session.id === 'cache-none'),
    false,
  )

  // Switching Claude Code to a gateway account clears estimated expiry while preserving explicit TTL.
  frames.length = 0
  const gateway = {
    id: 'claude-code',
    name: 'Claude Code',
    state: 'ready',
    account: { kind: 'gateway', email: null, label: 'Gateway' },
  }
  client.receive({ type: 'agent.status', status: gateway })
  const claudeCleared = frames.find((f) => f.op === 'summary' && f.session.id === 'cache-claude')
  assert.ok(claudeCleared)
  assert.equal(claudeCleared.session.cache, undefined)
  assert.equal(
    frames.some((f) => f.op === 'summary' && f.session.id === 'cache-explicit'),
    false,
  )

  // New rows inherit the current account. Signing out clears only estimated TTLs.
  frames.length = 0
  const added = { ...codexEstimated, id: 'cache-added' }
  client.receive({ type: 'session.summary', summary: added })
  assert.deepEqual(changedCaches(), [[added.id, codexUpdate.session.cache]])
  client.receive({ type: 'agent.status', status: signedOut })
  assert.deepEqual(changedCaches(), [
    [codexEstimated.id, undefined],
    [added.id, undefined],
  ])
  client.receive({ type: 'agent.status', status: signedOut })
  client.receive({ type: 'agent.removed', agentId: 'codex' })
  assert.deepEqual(changedCaches(), [])

  // A new explicit TTL must supersede the previous account-dependent estimate.
  client.receive({ type: 'session.summary', summary: { ...added, cache: explicitTtl.cache } })
  assert.deepEqual(changedCaches(), [[added.id, byId.get(explicitTtl.id).cache]])
  await client.loadAgents()
  assert.deepEqual(changedCaches(), [
    [codexEstimated.id, codexUpdate.session.cache],
    [claudeEstimated.id, byId.get(claudeEstimated.id).cache],
  ])
  client.receive({ type: 'agent.removed', agentId: 'codex' })
  assert.deepEqual(changedCaches(), [[codexEstimated.id, undefined]])
  await client.loadAgents()
  assert.deepEqual(changedCaches(), [[codexEstimated.id, codexUpdate.session.cache]])

  // Signing out without removing Claude must keep its place ahead of the re-added Codex.
  client.receive({ type: 'agent.status', status: { ...gateway, account: null } })
  client.receive({ type: 'agent.status', status: gateway })
  assert.deepEqual(changedCaches(), [[claudeEstimated.id, undefined]])
  includeAgents = false
  await client.loadAgents()
  assert.deepEqual(changedCaches(), [
    [claudeEstimated.id, byId.get(claudeEstimated.id).cache],
    [codexEstimated.id, undefined],
  ])

  await client.close()
}

export async function verifyAgentOrderAndRemoteClient(LiveClient, exportsObj = {}) {
  // 1. Local LiveClient syncs initial agentOrder from runtime.settings and updates live on change.
  let currentOrder = ['claude-code', 'codex']
  const externalListeners = new Set()
  const orderListeners = new Set()
  const fakeSettings = {
    onUpdatesPreferenceChange: () => () => {},
    desktopUpdatesRuntimeSnapshot: () => null,
    snapshot() {
      return {
        agentOrder: currentOrder,
        updates: { channel: 'stable', automatic: 'notify', source: 'auto' },
        workflow: { customModels: {} },
      }
    },
    locale: () => 'en',
    cloud: () => false,
    onExternalChange(fn) {
      externalListeners.add(fn)
      return () => externalListeners.delete(fn)
    },
    onAgentOrderChange(fn) {
      orderListeners.add(fn)
      return () => orderListeners.delete(fn)
    },
  }
  const frames = []
  const port = {
    async request(method) {
      if (method === 'projects.list') return []
      if (method === 'sessions.list') return []
      if (method === 'agents.list') {
        return [
          { id: 'codex', name: 'Codex', state: 'ready' },
          { id: 'claude-code', name: 'Claude Code', state: 'ready' },
        ]
      }
      throw new Error(`Unexpected method ${method}`)
    },
  }
  const localClient = new LiveClient(port, (frame) => frames.push(frame), {
    profile: '/unused',
    settings: fakeSettings,
    agentsReady: async () => {},
  })
  await localClient.start()
  frames.length = 0
  await localClient.loadAgents()
  const initialAgents = frames.find((f) => f.op === 'agents')
  assert.deepEqual(
    initialAgents?.agents.map((a) => a.id),
    ['claude-code', 'codex'],
    'initial compose agent catalog must follow settings.snapshot().agentOrder',
  )

  // Updating order via onExternalChange re-emits agents in the new order.
  frames.length = 0
  currentOrder = ['codex', 'claude-code']
  for (const fn of externalListeners) fn({ revision: 2, settings: {} })
  const reorderedExternal = frames.find((f) => f.op === 'agents')
  assert.deepEqual(
    reorderedExternal?.agents.map((a) => a.id),
    ['codex', 'claude-code'],
    'agentOrder change via onExternalChange must update agent catalog order',
  )

  // Updating order via onAgentOrderChange re-emits agents in the new order.
  frames.length = 0
  currentOrder = ['claude-code', 'codex']
  for (const fn of orderListeners) fn(currentOrder)
  const reorderedDirect = frames.find((f) => f.op === 'agents')
  assert.deepEqual(
    reorderedDirect?.agents.map((a) => a.id),
    ['claude-code', 'codex'],
    'agentOrder change via onAgentOrderChange must update agent catalog order',
  )
  // Updating order via settings service response (e.g., reorderAgents) re-emits agents in the new order,
  // whereas an error frame from settings does not trigger a reorder emit.
  frames.length = 0
  currentOrder = ['codex', 'claude-code']
  fakeSettings.handle = async () => ({ ok: true })
  localClient.processLine(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'service',
      service: 'settings',
      token: 91,
      data: { action: 'reorderAgents', order: ['codex', 'claude-code'] },
    }),
  )
  await localClient.drain()
  assert.equal(frames.find((f) => f.token === 91)?.error, undefined)
  const reorderedByService = frames.find((f) => f.op === 'agents')
  assert.deepEqual(
    reorderedByService?.agents.map((a) => a.id),
    ['codex', 'claude-code'],
    'successful settings service reply must sync agentOrder and re-emit agents',
  )

  frames.length = 0
  currentOrder = ['claude-code', 'codex']
  fakeSettings.handle = async () => {
    throw new Error('fail')
  }
  localClient.processLine(
    JSON.stringify({
      v: 1,
      id: 0,
      op: 'service',
      service: 'settings',
      token: 92,
      data: { action: 'reorderAgents', order: ['claude-code', 'codex'] },
    }),
  )
  await localClient.drain()
  assert.equal(
    frames.some((f) => f.op === 'agents'),
    false,
    'failed settings service reply must not trigger agentOrder sync',
  )

  assert.equal(localClient.remoteMarketAdmin, undefined)
  await localClient.close()
  assert.equal(externalListeners.size, 0, 'close must unsubscribe onExternalChange')
  assert.equal(orderListeners.size, 0, 'close must unsubscribe onAgentOrderChange')

  // 2. Remote LiveClient isolates local runtime, forwards remote addproject & remote attachments
  //    via sendLiveMessage(..., { remote: true }), and exposes remoteMarketAdmin only on remote.
  const remoteFrames = []
  const remoteCalls = []
  const remoteProject = '/srv/remote-repo'
  const remoteSession = {
    id: 'remote-sess-1',
    agentId: 'codex',
    projectPath: remoteProject,
    title: 'Remote session',
    createdAt: 100,
    updatedAt: 200,
    permissionCount: 0,
    status: 'ready',
    origin: 'user',
    pinnedAt: null,
    archivedAt: null,
  }
  let attSeq = 0
  let loseAnswer
  let checkAnswer = false
  const remotePort = {
    async request(method, params) {
      remoteCalls.push([method, params])
      if (loseAnswer === method) {
        loseAnswer = undefined
        throw Object.assign(new Error('Remote send timed out.'), { code: 'timeout' })
      }
      switch (method) {
        case 'sessions.checkSend':
          if (checkAnswer === 'unknown_method') {
            throw Object.assign(new Error('Unsupported method.'), { code: 'unknown_method' })
          }
          return { sent: checkAnswer }
        case 'projects.list':
          return [
            {
              name: 'remote-repo',
              path: remoteProject,
              missing: false,
              pinnedAt: null,
              archivedAt: null,
            },
          ]
        case 'sessions.list':
          return [remoteSession]
        case 'projects.add':
          return {
            name: 'added',
            path: params.path,
            missing: false,
            pinnedAt: null,
            archivedAt: null,
          }
        case 'sessions.open':
          return {
            session: {
              ...remoteSession,
              config: [],
              queue: [],
              queuePaused: false,
              usage: null,
            },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
        case 'sessions.prompt':
          return
        case 'sessions.queue':
          return { itemId: 'q-remote-1' }
        case 'attachments.add': {
          const src = params.source
          const name = 'path' in src ? path.posix.basename(src.path) : src.name
          const size = 'bytes' in src ? src.bytes.byteLength : 12
          return {
            id: `att-${++attSeq}`,
            name,
            type: 'file',
            mimeType: 'text/plain',
            size,
            sent: null,
          }
        }
        default:
          throw new Error(`Unexpected remote method ${method}`)
      }
    },
  }
  const fakeRemoteAdmin = {
    getSettings: async () => ({ marketplace: { mcp: [] } }),
    updateSettings: async () => ({ marketplace: { mcp: [] } }),
    setKeys: async () => ({ keys: {} }),
  }
  const remoteClient = new LiveClient(
    remotePort,
    (frame) => remoteFrames.push(frame),
    {
      profile: '/never-touch',
      settings: fakeSettings,
      agentsReady: async () => {},
    },
    'linux',
    true,
    undefined,
    fakeRemoteAdmin,
  )
  assert.equal(remoteClient.remoteMarketAdmin, fakeRemoteAdmin)
  assert.equal(
    externalListeners.size,
    0,
    'remote LiveClient must never subscribe to local settings',
  )

  await remoteClient.start()
  remoteClient.processLine(
    JSON.stringify({ v: 1, id: 0, op: 'addproject', path: '/srv/new-remote-proj' }),
  )
  remoteClient.processLine(
    JSON.stringify({ v: 1, id: 1, op: 'open', epoch: 1, session: remoteSession.id }),
  )
  await remoteClient.drain()
  assert.ok(
    remoteCalls.some(([m, p]) => m === 'projects.add' && p?.path === '/srv/new-remote-proj'),
    'remote addproject must skip local disk stat and call projects.add',
  )

  // Prompt and queue with remote project file attachments must pass { remote: true } to sendLiveMessage.
  remoteClient.processLine(
    JSON.stringify({
      v: 1,
      id: 1,
      op: 'prompt',
      text: 'check file',
      attachments: [{ kind: 'file', path: 'src/app.ts', size: 12, modified: 100 }],
    }),
  )
  remoteClient.processLine(
    JSON.stringify({
      v: 1,
      id: 1,
      op: 'queue',
      token: 7,
      now: false,
      text: 'queued note',
      attachments: [{ kind: 'copy', name: 'note.txt', data: 'aGk=' }],
    }),
  )
  await remoteClient.drain()
  const attAdds = remoteCalls.filter(([m]) => m === 'attachments.add').map(([, p]) => p.source)
  assert.ok(
    attAdds.some((s) => s.projectPath === remoteProject && s.path === 'src/app.ts'),
    'remote prompt file attachment must pass { projectPath, path } without local lstat',
  )
  assert.ok(
    attAdds.some((s) => s.name === 'note.txt' && s.bytes instanceof ArrayBuffer),
    'remote queue copy attachment must pass inline bytes',
  )
  const recent = (method) => remoteCalls.filter(([name]) => name === method).at(-1)?.[1]
  assert.ok(recent('sessions.prompt').requestId)
  assert.notEqual(recent('sessions.prompt').requestId, recent('sessions.queue').requestId)
  const send = async (body) => {
    remoteClient.processLine(JSON.stringify({ v: 1, id: 1, ...body }))
    await remoteClient.drain()
    return remoteFrames.at(-1)
  }

  // A positive receipt gets the original queued item ID with the same idempotency key.
  checkAnswer = true
  loseAnswer = 'sessions.queue'
  assert.deepEqual(await send({ op: 'queue', token: 8, now: false, text: 'Confirm queue' }), {
    v: 1,
    id: 1,
    op: 'queued',
    token: 8,
    entry: 'q-remote-1',
  })
  const recovered = remoteCalls.filter(([name]) => name === 'sessions.queue').slice(-2)
  assert.equal(recovered[0][1].requestId, recovered[1][1].requestId)
  assert.deepEqual(recent('sessions.checkSend'), {
    scope: remoteSession.id,
    requestId: recovered[0][1].requestId,
  })

  // A host without checkSend cannot confirm. Retrying reuses the upload and request ID,
  // then the same text deliberately submitted again gets a fresh ID.
  checkAnswer = 'unknown_method'
  loseAnswer = 'sessions.queue'
  const retry = {
    op: 'queue',
    now: false,
    text: 'Retry queue',
    attachments: [{ kind: 'copy', name: 'again.txt', data: 'aGk=' }],
  }
  const failed = await send({ ...retry, token: 9 })
  assert.equal(failed.op, 'failure')
  assert.equal(failed.action, 'queue')
  const unanswered = recent('sessions.queue')
  const uploads = attSeq
  assert.equal((await send({ ...retry, token: 10 })).op, 'queued')
  assert.deepEqual(recent('sessions.queue'), unanswered)
  assert.equal(attSeq, uploads)
  assert.equal(
    remoteCalls.some(([name]) => name === 'attachments.remove'),
    false,
  )
  assert.equal((await send({ ...retry, token: 11 })).op, 'queued')
  assert.notEqual(recent('sessions.queue').requestId, unanswered.requestId)

  checkAnswer = true
  loseAnswer = 'sessions.prompt'
  const prompts = remoteCalls.filter(([name]) => name === 'sessions.prompt').length
  assert.equal((await send({ op: 'prompt', text: 'Confirm prompt' })).op, 'accepted')
  assert.equal(remoteCalls.filter(([name]) => name === 'sessions.prompt').length, prompts + 1)
  if (exportsObj.ALLOWED_REMOTE_SERVICES && exportsObj.DESKTOP_LOCAL_SERVICES) {
    assert.equal(exportsObj.ALLOWED_REMOTE_SERVICES.has('market'), true)
    assert.equal(exportsObj.ALLOWED_REMOTE_SERVICES.has('admin'), true)
    assert.equal(exportsObj.DESKTOP_LOCAL_SERVICES.has('settings'), true)
    assert.equal(exportsObj.DESKTOP_LOCAL_SERVICES.has('hosting'), true)
  }
  await remoteClient.close()
}

async function verifyPluginMentionsAndRemoteMarket(LiveClient) {
  const pluginId = 'p112233445566'
  const mention = {
    pluginId,
    source: 'issues',
    item: 'ENG-42',
    word: 'ENG-42',
    name: 'Fix GPUI scroll anchor',
  }
  const expectedMentionRef = {
    type: 'ref',
    ref: {
      kind: 'plugin',
      pluginId,
      source: 'issues',
      item: 'ENG-42',
      word: 'ENG-42',
      name: 'Fix GPUI scroll anchor',
    },
  }

  for (const remote of [false, true]) {
    const project = remote ? '/srv/remote-repo' : path.resolve('.')
    const createdSession = {
      id: remote ? 'remote-mention-sess' : 'local-mention-sess',
      agentId: 'codex',
      origin: 'user',
      projectPath: project,
      title: 'Mentions',
      createdAt: 1,
      updatedAt: 1,
      permissionCount: 0,
      status: 'running',
      lastError: null,
      pinnedAt: null,
      archivedAt: null,
    }
    const calls = []
    const frames = []
    let attSeq = 0
    const port = {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'projects.list':
            return [
              {
                name: 'repo',
                path: project,
                missing: false,
                pinnedAt: null,
                archivedAt: null,
              },
            ]
          case 'agents.list':
            return [{ id: 'codex', name: 'Codex', state: 'ready', account: null }]
          case 'agents.check':
            return [{ id: 'codex', name: 'Codex', state: 'ready', account: null }]
          case 'agents.readOptions':
            return
          case 'agents.options':
            return []
          case 'sessions.list':
            return []
          case 'sessions.create':
            client.receive({ type: 'session.summary', summary: createdSession })
            return createdSession
          case 'sessions.open':
            return {
              session: {
                ...createdSession,
                config: [],
                queue: [],
                queuePaused: false,
                usage: null,
              },
              entries: [],
              older: null,
              plan: null,
              seq: 1,
            }
          case 'sessions.watch':
          case 'sessions.unwatch':
          case 'sessions.show':
          case 'sessions.prompt':
            return
          case 'sessions.queue':
            return { itemId: 'q-mention-1' }
          case 'attachments.add':
            return {
              id: `att-${++attSeq}`,
              name: path.posix.basename(params.source.path),
              type: 'file',
              mimeType: 'text/plain',
              uri: null,
              size: 12,
              sent: null,
              thumb: null,
              blob: null,
            }
          case 'plugins.refs':
            return {
              plugins: [
                {
                  pluginId,
                  name: 'linear-helper',
                  title: 'Linear Helper',
                  revision: 'r1',
                  mentions: [{ id: 'issues', title: { en: 'Issues' } }],
                  links: [{ id: 'issue-link', patterns: ['https://linear.app/*/issue/{key}'] }],
                  tools: [],
                },
              ],
            }
          case 'plugins.mentionSearch':
            return {
              ok: true,
              items: [{ id: 'ENG-42', title: 'Fix GPUI scroll anchor', word: 'ENG-42' }],
              truncated: false,
            }
          case 'plugins.linkCard':
            return {
              ok: true,
              card: { template: 'summary', title: 'ENG-42: Fix GPUI scroll anchor' },
            }
          case 'plugins.resources':
            return { items: [] }
          case 'avatarPacks.list':
            return { packs: [] }
          case 'bots.list':
            return { bots: [] }
          case 'market.community':
            return { items: [], yours: [], signedIn: false }
          case 'avatarPacks.installFolder':
            return {
              ok: true,
              pack: {
                id: 'remote-doodles',
                name: 'Remote Doodles',
                description: 'Installed on remote host',
                version: '1.0.0',
                source: { kind: 'local', path: params.path },
                states: ['idle'],
                modes: ['tinted'],
                installedAt: 1,
                avatars: [],
              },
            }
          default:
            throw new Error(`Unexpected ${remote ? 'remote' : 'local'} method ${method}`)
        }
      },
    }
    const client = new LiveClient(
      port,
      (frame) => frames.push(frame),
      undefined,
      remote ? 'linux' : process.platform,
      remote,
    )
    await client.start()
    client.processLine(
      JSON.stringify({ v: 1, id: 0, op: 'checkagent', project, agent: 'codex', token: 1 }),
    )
    await client.drain()
    client.processLine(
      JSON.stringify({
        v: 1,
        id: 0,
        op: 'create',
        project,
        agent: 'codex',
        epoch: 1,
        text: 'Create with @ENG-42',
        pluginMentions: [mention],
      }),
    )
    await client.drain()
    client.processLine(
      JSON.stringify({
        v: 1,
        id: 0,
        op: 'prompt',
        text: 'Follow up @ENG-42',
        pluginMentions: [mention],
        ...(remote
          ? { attachments: [{ kind: 'file', path: 'src/app.ts', size: 12, modified: 100 }] }
          : {}),
      }),
    )
    client.processLine(
      JSON.stringify({
        v: 1,
        id: 0,
        op: 'queue',
        token: 9,
        now: false,
        text: 'Queued @ENG-42',
        pluginMentions: [mention],
      }),
    )
    await client.drain()

    const createCall = calls.find(([m]) => m === 'sessions.create')
    assert.deepEqual(createCall?.[1]?.prompt, [
      { type: 'text', text: 'Create with @ENG-42' },
      expectedMentionRef,
    ])
    const promptCall = calls.find(([m]) => m === 'sessions.prompt')
    assert.ok(
      promptCall,
      `expected sessions.prompt (${remote ? 'remote' : 'local'}): ${JSON.stringify(frames)}`,
    )
    assert.deepEqual(promptCall?.[1]?.content?.slice(0, 2), [
      { type: 'text', text: 'Follow up @ENG-42' },
      expectedMentionRef,
    ])
    if (remote) {
      assert.equal(promptCall?.[1]?.content?.[2]?.ref?.kind, 'attachment')
    }
    const queueCall = calls.find(([m]) => m === 'sessions.queue')
    for (const call of [createCall, promptCall, queueCall]) {
      if (remote) assert.ok(call[1].requestId)
      else assert.equal('requestId' in call[1], false)
    }
    assert.deepEqual(queueCall?.[1]?.content, [
      { type: 'text', text: 'Queued @ENG-42' },
      expectedMentionRef,
    ])

    if (remote) {
      frames.length = 0
      for (const [token, data] of [
        [20, { action: 'contributions.refs' }],
        [21, { action: 'contributions.mentionSearch', pluginId, source: 'issues', query: 'ENG' }],
        [
          22,
          {
            action: 'contributions.linkCard',
            pluginId,
            link: 'issue-link',
            url: 'https://linear.app/eng/issue/ENG-42',
          },
        ],
        [23, { action: 'contributions.resources', kind: 'commands' }],
        [24, { action: 'avatars.state' }],
        [25, { action: 'avatars.installFolder', path: '/srv/remote-avatars/pack' }],
      ]) {
        client.processLine(
          JSON.stringify({ v: 1, id: 0, op: 'service', service: 'market', token, data }),
        )
      }
      await client.drain()
      const byToken = new Map(
        frames.filter((f) => f.op === 'service' && f.service === 'market').map((f) => [f.token, f]),
      )
      assert.equal(byToken.get(20)?.data?.supported, true)
      assert.equal(byToken.get(20)?.data?.plugins?.[0]?.pluginId, pluginId)
      assert.equal(byToken.get(21)?.data?.ok, true)
      assert.equal(byToken.get(22)?.data?.ok, true)
      assert.equal(byToken.get(23)?.data?.supported, true)
      assert.equal(byToken.get(24)?.data?.action, 'avatars.state')
      assert.equal(byToken.get(25)?.data?.ok, true)
      assert.equal(byToken.get(25)?.data?.pack?.id, 'remote-doodles')

      frames.length = 0
      client.receive({ type: 'plugins.changed' })
      assert.ok(
        frames.some(
          (f) =>
            f.op === 'service' &&
            f.service === 'market' &&
            f.token === 0 &&
            f.data?.event === 'contributions.changed',
        ),
        'remote LiveClient must forward plugins.changed into contributions.changed',
      )
    }

    await client.close()
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const module = await load('live-client.ts')
    const { LiveClient } = module
    const { sessionWorkspaceFolder } = await load('live-workspace-folder.ts')
    const { displayCacheDrop, displayInfo } = await load('protocol.ts')
    await verifyLiveClient(LiveClient)
    await verifyWorkspaceLexicalBoundaries(sessionWorkspaceFolder)
    await verifyCacheDropProjection(LiveClient, displayCacheDrop, displayInfo)
    await verifyLinkpreviewProjection(LiveClient)
    await verifyTerminalRowAndReplyCommand(LiveClient)
    await verifySummaryCacheProjection(LiveClient)
    await verifyAgentOrderAndRemoteClient(LiveClient, module)
    await verifyPluginMentionsAndRemoteMarket(LiveClient)
  })
  console.log('Live client checks passed.')
}
