// Exercise the real live pipe and replica against a local in-memory host port.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers'

const hidden = 'private-host-value'
const project = path.resolve('preview-fixture')

function select(id, category, value, choices) {
  return {
    id,
    category,
    type: 'select',
    value,
    choices: choices.map((value) => ({ value, name: value.toUpperCase(), description: hidden })),
  }
}

export async function verifyLiveOptions(LiveClient) {
  const model = select('engine', 'model', 'one', ['one', 'two', 'unknown'])
  const mode = select('mode', 'mode', 'read-only', ['read-only', 'agent-full-access'])
  const collaboration = select('collaboration_mode', 'other', 'default', ['plan', 'default'])
  const effort = select('reasoning_effort', 'thought_level', 'low', ['low', 'high'])
  const speed = { id: 'fast-mode', category: 'model_config', type: 'boolean', value: false }
  const tiers = select('service-tier', 'model_config', 'default', [
    'default',
    'priority',
    'ultra_fast',
  ])
  const ultra = {
    id: '__ultracode',
    category: 'other',
    type: 'boolean',
    value: 'default',
    defaultValue: true,
    idleOnly: true,
  }
  const other = select('private', 'other', hidden, [hidden])
  const status = { id: 'codex', name: 'Codex', state: 'ready' }
  const saved = {
    id: 'saved',
    agentId: 'codex',
    origin: 'user',
    projectPath: project,
    createdAt: 1,
    updatedAt: 1,
    status: 'ready',
    permissionCount: 0,
    queue: [],
    usage: null,
  }
  const scratchProject = path.resolve('preview-scratch')
  const scratchSaved = {
    ...saved,
    id: 'scratch-saved',
    projectPath: scratchProject,
    scratch: true,
    status: 'closed',
  }
  const sessions = [saved, { ...saved, id: 'other' }, scratchSaved]
  const frames = []
  const writes = []
  const creates = []
  let config = [model, mode, effort, speed, other]
  let seq = 1
  let snapshot = {}
  let onWrite
  const port = {
    async request(method, params) {
      switch (method) {
        case 'projects.list':
          return [{ name: 'project', path: project, missing: false }]
        case 'agents.list':
        case 'agents.check':
          return [
            status,
            { ...status, id: 'claude-code', name: 'Claude Code' },
            { ...status, id: 'kimi', name: 'Kimi' },
            { ...status, id: 'deepseek', name: 'DeepSeek' },
          ]
        case 'agents.readOptions':
          return
        case 'agents.options':
          return [
            {
              agentId: 'codex',
              config: [model, mode, effort, speed, collaboration],
              speeds: { two: tiers },
              noSpeeds: ['unknown'],
              levels: { two: select('level', 'thought_level', 'medium', ['medium', 'max']) },
              noLevels: ['unknown'],
              remembered: { 'fast-mode': true, level: 'max' },
              rememberedEfforts: { one: 'high', two: 'unsupported' },
            },
            {
              agentId: 'deepseek',
              config: [model, select('agent_preset', 'other', 'standard', ['standard', 'custom'])],
              levels: {},
              remembered: {},
            },
            {
              agentId: 'kimi',
              config: [select('mode', 'mode', 'yolo', ['auto', 'yolo'])],
              levels: {},
              remembered: {},
            },
            {
              agentId: 'claude-code',
              config: [model, mode, { ...speed, id: 'fast' }, ultra, collaboration],
              levels: {},
              remembered: {},
            },
          ]
        case 'sessions.list':
          return sessions
        case 'sessions.watch':
        case 'sessions.show':
        case 'sessions.unwatch':
          return
        case 'sessions.open':
          return {
            session: {
              ...sessions.find((s) => s.id === params.sessionId),
              config: globalThis.structuredClone(config),
              ...snapshot,
            },
            entries: [],
            older: null,
            seq,
          }
        case 'sessions.setConfigOption':
          writes.push(params)
          return onWrite(params)
        case 'sessions.prepare':
          return { ...saved, id: 'prepared', prepared: { openedAt: 1, config: [model, effort] } }
        case 'sessions.create': {
          creates.push(params)
          const session = { ...saved, id: params.preparedId ?? 'new', agentId: params.agentId }
          sessions.push(session)
          return session
        }
        default:
          assert.fail('Unexpected RPC ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => {
    assert.ok(!JSON.stringify(frame).includes(hidden), 'private host fields reached the wire')
    frames.push(frame)
  })
  let token = 0
  async function send(request) {
    frames.length = 0
    client.processLine(JSON.stringify({ v: 1, id: 0, ...request }))
    await client.drain()
    return frames
  }
  async function options(data, id = 0) {
    const response = await send({ id, op: 'service', service: 'options', token: ++token, data })
    const reply = response.find((f) => f.service === 'options' && f.token === token)
    assert.equal(reply?.id, id)
    return reply
  }
  const list = { action: 'list', epoch: 7 }
  const open = { op: 'open', session: 'saved', epoch: 7 }
  const patch = (changes) =>
    client.receive({
      type: 'session.patches',
      batch: { sessionId: 'saved', seq: ++seq, patches: [{ op: 'session.update', changes }] },
    })
  const publish = (items, status) => {
    config = items
    patch({ config, ...(status && { status }) })
  }
  const pick = (menu, kind, index, extra) => ({
    action: 'set',
    kind,
    epoch: 7,
    revision: menu.revision,
    index,
    ...extra,
  })
  await client.start()
  assert.equal((await options(list)).error, 'session_not_started')
  await send(open)
  await send({ ...open, id: 1, session: 'other' })
  const first = (await options(list)).data
  assert.deepEqual(
    first.groups.map((g) => g.kind),
    ['model', 'mode', 'effort', 'speed'],
  )
  assert.deepEqual(first.groups[1].choices, [
    { name: 'Read-only', selected: true, pending: false, look: 'asks' },
    { name: 'Full access', selected: false, pending: false, fullAccess: true, look: 'full' },
  ])
  assert.ok(!JSON.stringify(first).includes('engine'))
  const setMode = pick(first, 'mode', 1)
  const setModel = pick(first, 'model', 1)
  for (const data of [
    null,
    [],
    { ...list, epoch: 0 },
    { ...list, sessionId: 'other' },
    { ...list, agentId: 'codex' },
    { ...setModel, optionId: 'mode' },
    { ...setModel, value: 'agent-full-access' },
    { ...setModel, index: 40 },
    { ...setModel, index: -1 },
    { ...setModel, confirmed: true },
    { ...setModel, kind: 'other' },
    { ...setModel, kind: '__proto__' },
    { ...setMode, confirmed: 1 },
    setMode,
  ]) {
    assert.ok((await options(data)).error)
  }
  assert.equal((await options(setModel, 1)).error, 'conflict')
  assert.equal((await options({ ...setModel, epoch: 8 })).error, 'session_not_started')
  assert.deepEqual(writes, [])

  // Gateway labels are carried separately so the desktop can hide or reorder them.
  publish([
    {
      ...model,
      choices: [
        { value: 'one', modelId: 'codex/one', name: 'One · ChatGPT', description: 'via relay' },
        { value: 'two', modelId: 'anthropic/two', name: 'Two · Anthropic' },
        { value: 'three', name: 'Three', description: 'via https://private-host-value.invalid' },
      ],
    },
  ])
  const gateway = (await options(list)).data.groups[0].choices
  assert.deepEqual(gateway[0].origin, { source: 'Relay', upstream: 'ChatGPT' })
  assert.equal(gateway[0].name, 'One')
  assert.deepEqual(gateway[1].origin, { source: 'Relay', upstream: 'Anthropic' })

  // A buffered patch changes the choice at the old index before the next frame.
  publish([{ ...model, choices: model.choices.slice(1) }, mode, effort])
  assert.equal((await options(setModel)).error, 'conflict')
  assert.deepEqual(writes, [])
  publish([model, mode, effort, speed, other])
  onWrite = ({ optionId, value }) =>
    setImmediate(() => {
      // The agent may publish an unrelated change between the RPC and our selection.
      if (optionId === 'engine')
        publish(config.map((o) => (o === other ? { ...o, idleOnly: true } : o)))
      setImmediate(() => publish(config.map((o) => (o.id === optionId ? { ...o, value } : o))))
    })
  const choose = async (kind, index, extra) =>
    options(pick((await options(list)).data, kind, index, extra))
  assert.deepEqual((await choose('model', 1)).data, { queued: false })
  assert.deepEqual((await choose('effort', 1)).data, { queued: false })
  assert.deepEqual((await choose('speed', 1)).data, { queued: false })
  assert.deepEqual((await choose('mode', 1, { confirmed: true })).data, { queued: false })
  assert.deepEqual(writes, [
    { sessionId: 'saved', optionId: 'engine', value: 'two' },
    { sessionId: 'saved', optionId: 'reasoning_effort', value: 'high' },
    { sessionId: 'saved', optionId: 'fast-mode', value: true },
    { sessionId: 'saved', optionId: 'mode', value: 'agent-full-access' },
  ])
  assert.equal((await choose('mode', 1, { confirmed: true })).error, 'conflict')
  assert.equal(writes.length, 4)

  publish([mode, collaboration])
  const collaborationMenu = (await options(list)).data
  assert.deepEqual(collaborationMenu.groups[1], {
    kind: 'collaboration',
    disabled: false,
    choices: [
      { name: 'plan', selected: false, pending: false },
      { name: 'default', selected: true, pending: false },
    ],
  })
  for (const [index, value] of ['plan', 'default'].entries()) {
    assert.deepEqual((await choose('collaboration', index)).data, { queued: false })
    assert.deepEqual(writes.pop(), { sessionId: 'saved', optionId: 'collaboration_mode', value })
    const { groups } = (await options(list)).data
    assert.equal(groups[1].choices[index].selected, true)
    assert.equal(groups[0].choices[0].selected, true)
  }

  publish(
    [
      model,
      mode,
      select('reasoning_effort', 'thought_level', 'persistent', ['high', 'persistent']),
    ],
    'running',
  )
  assert.deepEqual((await choose('effort', 0)).data, { queued: false })
  assert.deepEqual(writes.pop(), {
    sessionId: 'saved',
    optionId: 'reasoning_effort',
    value: 'high',
  })
  const running = (await options(list)).data
  assert.deepEqual(
    running.groups[2].choices.filter((c) => c.selected).map((c) => c.name),
    ['HIGH'],
  )
  publish([model, mode, { ...effort, idleOnly: true }], 'running')
  assert.equal((await choose('effort', 1)).error, 'session_busy')
  onWrite = ({ value }) => publish([{ ...model, pending: { value, wait: 'turn' } }, mode])
  assert.deepEqual((await choose('model', 1)).data, { queued: true })
  assert.ok((await options(list)).data.groups[0].choices[1].pending)
  assert.equal((await choose('model', 1)).error, 'conflict')
  onWrite = () => publish([model, mode], 'ready')
  assert.deepEqual((await choose('model', 0)).data, { queued: false })
  onWrite = () => {
    throw new Error(hidden)
  }
  assert.equal((await choose('model', 1)).error, 'request_failed')
  assert.equal(writes.length, 7)
  // A void response is not evidence of a change. A lost confirmation cannot be replayed.
  onWrite = () => undefined
  const unconfirmed = pick((await options(list)).data, 'mode', 1, { confirmed: true })
  assert.equal((await options(unconfirmed)).error, 'conflict')
  assert.equal((await options(unconfirmed)).error, 'conflict')
  assert.equal(writes.length, 8)
  publish([{ ...model, locked: true, lockedReason: hidden }], 'ready')
  const fixed = (await options(list)).data
  assert.equal(fixed.groups[0].disabled, true)
  assert.equal(fixed.groups[0].locked, true)
  assert.equal((await options(pick(fixed, 'model', 1))).error, 'operation_restricted')
  publish([model, ultra], 'running')
  const locked = (await options(list)).data
  assert.equal(locked.groups[1].toggle, true)
  assert.equal((await options(pick(locked, 'ultracode', 0))).error, 'session_busy')
  publish([model, ultra], 'ready')
  onWrite = ({ value }) => publish([model, { ...ultra, value }])
  assert.deepEqual((await choose('ultracode', 0)).data, { queued: false })
  assert.deepEqual(writes.pop(), { sessionId: 'saved', optionId: '__ultracode', value: false })
  publish([
    model,
    { id: 'thinking', type: 'boolean', category: 'model_config', value: true },
    select('context', 'model_config', 'short', ['short', 'long']),
  ])
  assert.deepEqual(
    (await options(list)).data.groups.map((g) => g.kind),
    ['model', 'thinking', 'context'],
  )

  for (const invalid of [
    [{ ...model, id: '__mode' }],
    [{ ...effort, id: 'mode' }],
    [{ ...model, id: 'constructor' }],
    [model, { ...other, id: model.id }],
    [mode, { ...mode, id: 'different' }],
    [{ ...mode, choices: [mode.choices[0], mode.choices[0]] }],
  ]) {
    publish(invalid)
    assert.ok((await options(list)).error)
  }
  assert.equal(writes.length, 8)

  publish([model, mode])
  for (snapshot of [
    { origin: 'subagent' },
    { agentId: 'fake-agent' },
    { agentId: 'claude-code' },
    { createdAt: 2 },
    { projectPath: '/different' },
    { heldOutside: true },
    { pendingProvider: { provider: {} } },
  ]) {
    await send(open)
    assert.ok((await options(list)).error)
  }
  snapshot = {}
  await send(open)
  await send({ op: 'detach', epoch: 7 })
  assert.equal((await options(list)).error, 'session_not_started')
  await send({ ...open, epoch: 8 })
  assert.equal((await options(list)).error, 'session_not_started')
  client.receive({ type: 'session.summary', summary: { ...saved, archivedAt: 2 } })
  assert.ok((await options({ ...list, epoch: 8 })).error)
  assert.equal(writes.length, 8)

  const check = { op: 'checkagent', id: 2, token: 44, agent: 'codex', project }
  const draft = { action: 'draft', model: 'two' }
  assert.ok((await options(draft, 0)).error)
  await client.loadAgents()
  await send({ ...check, id: 5, token: 42, agent: 'deepseek' })
  const presets = (await options(draft, 5)).data
  assert.equal(presets.groups[0].kind, 'preset')
  const newPreset = await options(
    { ...draft, action: 'setDraft', kind: 'preset', index: 1, revision: presets.revision },
    5,
  )
  assert.equal(newPreset.data.groups[0].choices[1].selected, true)
  const kimi = await send({ ...check, id: 6, token: 43, agent: 'kimi' })
  assert.deepEqual(kimi.find((f) => f.op === 'agent')?.agent.modes, [
    { id: 'auto', name: 'AUTO', look: 'full', fullAccess: true },
    { id: 'yolo', name: 'YOLO', look: 'auto' },
  ])
  await send(check)
  await send({
    op: 'service',
    service: 'sessions',
    token: ++token,
    data: { action: 'prepare', agentId: 'codex', projectPath: project },
  })
  const levels = (await options(draft, 2)).data
  assert.equal(levels.groups[0].choices[0].selected, true)
  const firstModel = (await options({ ...draft, model: 'one' }, 2)).data
  assert.equal(firstModel.groups[0].choices[1].selected, true)
  assert.deepEqual(
    levels.groups[0].choices.map((c) => c.name),
    ['MEDIUM', 'MAX'],
  )
  assert.deepEqual((await options({ ...draft, model: 'unknown' }, 2)).data.groups, [
    collaborationMenu.groups[1],
  ])
  const setDraft = { ...draft, action: 'setDraft', revision: levels.revision, index: 1 }
  assert.ok((await options({ ...setDraft, model: 'one' }, 2)).error)
  await send(check)
  assert.equal((await options(setDraft, 2)).error, 'conflict')
  const revision = (await options(draft, 2)).data.revision
  const picked = await options({ ...setDraft, revision }, 2)
  assert.ok(picked.data.groups[0].choices[1].selected)
  assert.equal(picked.data.groups[1].choices[1].selected, true)
  const setSpeed = { ...setDraft, kind: 'speed', index: 2, revision: picked.data.revision }
  assert.equal((await options({ ...setSpeed, kind: 'mode' }, 2)).error, 'invalid_request')
  const fast = await options(setSpeed, 2)
  assert.equal(fast.data.groups[1].choices[2].selected, true)
  assert.equal((await options(setSpeed, 2)).error, 'conflict')
  const setPlan = { ...setDraft, kind: 'collaboration', index: 0, revision: fast.data.revision }
  assert.equal((await options(setPlan, 2)).data.groups[2].choices[0].selected, true)
  client.receive({ type: 'agent.options', options: (await port.request('agents.options'))[0] })
  await client.drain()
  assert.ok(frames.some((f) => f.op === 'agent' && f.token === check.token))
  const refreshed = (await options({ action: 'draft', model: 'one' }, 2)).data
  assert.equal(refreshed.groups.find((g) => g.kind === 'collaboration').choices[0].selected, true)
  const preview = { ...check, token: 45, agent: 'claude-code', preview: true }
  await send(preview)
  const readPreview = { action: 'draft', model: 'one', preview: 45 }
  const viewed = (await options(readPreview, 2)).data
  assert.deepEqual(
    viewed.groups.map((g) => [g.kind, g.toggle]),
    [
      ['speed', false],
      ['ultracode', true],
    ],
  )
  const override = {
    ...readPreview,
    action: 'setDraft',
    kind: 'ultracode',
    index: 0,
    revision: viewed.revision,
  }
  assert.equal((await options({ ...override, preview: 46 }, 2)).error, 'agent_unavailable')
  assert.equal((await options(override, 2)).data.groups[1].toggle, false)
  assert.equal((await options(draft, 2)).data.groups[1].choices[2].selected, true)
  await send({ op: 'create', id: 2, epoch: 9, agent: 'codex', model: 'two', project, text: 'hi' })
  assert.equal(creates[0].preparedId, 'prepared')
  assert.deepEqual(creates[0].options, {
    engine: 'two',
    level: 'max',
    'service-tier': 'ultra_fast',
    collaboration_mode: 'plan',
  })
  await send({ ...check, agent: 'claude-code', id: 3, token: 46 })
  const claude = { action: 'draft', model: 'one' }
  const firstMenu = (await options(claude, 3)).data
  const enabled = await options(
    { ...claude, action: 'setDraft', kind: 'speed', revision: firstMenu.revision, index: 1 },
    3,
  )
  await options(
    { ...claude, action: 'setDraft', kind: 'ultracode', revision: enabled.data.revision, index: 0 },
    3,
  )
  await send({
    op: 'create',
    id: 3,
    epoch: 10,
    agent: 'claude-code',
    model: 'one',
    project,
    text: 'hi',
  })
  assert.deepEqual(creates[1].options, { engine: 'one', fast: true, __ultracode: false })
  assert.ok((await options(draft, 2)).error)
  assert.equal(writes.length, 8)
  // Scratch ("No project") existing sessions validate against hostProjectPath rather than
  // the projected empty string, and tolerate transient `starting` patches when reviving a
  // closed session during setConfigOption.
  let scratchSeq = 1
  const scratchPatch = (changes) =>
    client.receive({
      type: 'session.patches',
      batch: {
        sessionId: 'scratch-saved',
        seq: ++scratchSeq,
        patches: [{ op: 'session.update', changes }],
      },
    })
  const scratchOpen = { id: 4, op: 'open', session: 'scratch-saved', epoch: 11 }
  const scratchList = { action: 'list', epoch: 11 }
  config = [model, mode, effort]
  seq = scratchSeq
  await send(scratchOpen)
  const scratchMenu = (await options(scratchList, 4)).data
  assert.deepEqual(
    scratchMenu.groups.map((g) => g.kind),
    ['model', 'mode', 'effort'],
  )
  onWrite = ({ optionId, value }) => {
    scratchPatch({ status: 'starting' })
    setImmediate(() => {
      config = config.map((o) => (o.id === optionId ? { ...o, value } : o))
      scratchPatch({ status: 'ready', config })
    })
  }
  const scratchModeChange = await options(
    {
      action: 'set',
      kind: 'mode',
      epoch: 11,
      revision: scratchMenu.revision,
      index: 1,
      confirmed: true,
    },
    4,
  )
  assert.deepEqual(scratchModeChange.data, { queued: false })
  assert.deepEqual(writes.at(-1), {
    sessionId: 'scratch-saved',
    optionId: 'mode',
    value: 'agent-full-access',
  })
  // Spoofed scratch projectPath is still rejected.
  snapshot = { projectPath: '/spoofed-scratch' }
  await send(scratchOpen)
  assert.equal((await options(scratchList, 4)).error, 'operation_restricted')
  snapshot = {}

  await client.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-client.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveOptions(module.LiveClient)
  console.log('Live session option checks passed.')
}
