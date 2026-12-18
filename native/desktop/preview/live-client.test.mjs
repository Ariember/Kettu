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
    { ...create, worktree: { base: '-bad' } },
    { ...create, worktree: { base: 'main', branch: 'bad..name' } },
    { ...create, worktree: { base: 'main', extra: true } },
    { ...create, project: '', worktree: { base: 'main' } },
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
}
