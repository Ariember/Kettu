// Run alone with node native/desktop/preview/live-agents.test.mjs or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const project = path.resolve('preview-fixture')
const codex = {
  id: 'codex',
  name: 'Codex',
  state: 'available',
  signIn: 'unknown',
  binaryPath: 'codex',
}
const agy = {
  id: 'antigravity~neon',
  name: 'Neon',
  state: 'ready',
  signIn: 'signed-in',
  binaryPath: 'agy',
}
const unavailable = { name: 'PreviewError', code: 'agent_unavailable' }
const invalid = { name: 'PreviewError', code: 'invalid_request' }
const auth = { name: 'PreviewError', code: 'auth_required' }

function select(id, category, value, values) {
  return {
    id,
    category,
    type: 'select',
    value,
    choices: values.map((value) => ({ value, name: value.toUpperCase(), description: 'private' })),
  }
}

const options = {
  agentId: codex.id,
  config: [
    select('model', 'model', 'one', ['one', 'two']),
    select('mode', 'mode', 'agent-full-access', ['read-only', 'agent-full-access']),
    select('collaboration', 'other', 'plan', ['plan']),
  ],
  remembered: { model: 'two', mode: 'agent-full-access' },
  startMode: 'read-only',
}

export async function verifyLiveAgents(LiveAgents) {
  const calls = []
  const responses = {
    'agents.list': [
      { ...codex, account: { name: 'private' }, detail: 'private' },
      agy,
      { ...codex, id: 'fake-agent' },
      { ...codex, id: 'pi', disabled: true },
      { ...codex, id: 'opencode', hidden: true },
      { ...codex, id: 'deepseek', registered: false },
      { ...codex, id: 'cline', uninstalled: true },
    ],
    'agents.check': [agy, codex],
    'agents.readFirstOptions': undefined,
    'agents.readOptions': undefined,
    'agents.options': [
      {
        agentId: agy.id,
        config: [
          select('engine', 'model', 'neon', ['neon', 'none', 'MODEL_PLACEHOLDER_X']),
          select('__mode', 'mode', 'default', ['default', 'auto']),
        ],
        remembered: {},
      },
      options,
    ],
  }
  const agents = new LiveAgents({
    async request(method, params) {
      calls.push([method, params])
      assert.ok(Object.hasOwn(responses, method))
      const response = responses[method]
      return typeof response === 'function' ? response() : response
    },
  })

  assert.deepEqual(await agents.list(), [
    { id: 'codex', name: 'Codex', state: 'unchecked', models: [], modes: [] },
    { id: agy.id, name: 'Neon', state: 'available', models: [], modes: [] },
  ])
  assert.deepEqual(calls, [['agents.list', undefined]])
  for (const id of ['fake-agent', 'opencode', 'pi', 'deepseek', 'cline', 'grok']) {
    await assert.rejects(agents.check(id, project), unavailable)
  }
  assert.ok(calls.every(([method]) => method === 'agents.list'))
  calls.length = 0
  const create = (model, mode) => agents.createParams('codex', project, model, mode)
  assert.throws(() => create(), unavailable)
  const checked = await agents.check('codex', project)
  assert.deepEqual(calls, [
    ['agents.list', undefined],
    ['agents.check', { agentId: 'codex' }],
    ['agents.readFirstOptions', { agentId: 'codex' }],
    ['agents.readOptions', { agentId: 'codex', projectPath: project }],
    ['agents.options', undefined],
    ['agents.list', undefined],
  ])
  assert.equal(checked.model, 'two')
  assert.equal(checked.mode, 'read-only')
  assert.equal(checked.modes[0].name, 'Read-only')
  assert.deepEqual(
    checked.modes.map((mode) => !!mode.fullAccess),
    [false, true],
  )
  assert.deepEqual(checked.models, [
    { id: 'one', name: 'ONE' },
    { id: 'two', name: 'TWO' },
  ])
  assert.deepEqual(create(), { agentId: 'codex', projectPath: project })
  assert.deepEqual(create('one').options, { model: 'one' })
  assert.deepEqual(create(undefined, 'agent-full-access').options, { mode: 'agent-full-access' })
  checked.modes.push({ id: 'plan', name: 'PLAN' })
  assert.throws(() => create(undefined, 'plan'), invalid)
  assert.throws(() => create('neon'), invalid)
  assert.throws(() => create(''), invalid)
  assert.throws(() => agents.createParams('codex', project + '-other'), unavailable)
  assert.throws(() => agents.createParams(agy.id, project), unavailable)

  calls.length = 0
  const neon = await agents.check(agy.id, project)
  assert.deepEqual(
    calls.filter(([method]) => method === 'agents.readFirstOptions'),
    [['agents.readFirstOptions', { agentId: agy.id }]],
  )
  assert.deepEqual(neon.models, [{ id: 'neon', name: 'NEON' }])
  assert.equal(neon.mode, 'default')
  assert.deepEqual(agents.createParams(agy.id, project, 'neon', 'auto').options, {
    engine: 'neon',
    __mode: 'auto',
  })
  assert.throws(() => agents.createParams(agy.id, project, 'none'), invalid)
  assert.throws(() => create(), unavailable)

  const key = path.sep === '\\' ? project.toLowerCase() : project
  responses['agents.options'] = [
    { ...options, remembered: {}, defaults: { [key]: { model: 'two' } } },
  ]
  assert.equal((await agents.check('codex', project)).model, 'two')
  assert.equal((await agents.check('codex', project + '-other')).model, undefined)
  assert.throws(() => create(), unavailable)

  responses['agents.options'] = [
    { ...options, provisional: true, remembered: {}, startMode: undefined },
  ]
  const provisional = await agents.check('codex', project)
  assert.equal(provisional.model, undefined)
  assert.equal(provisional.mode, undefined)
  responses['agents.options'] = []
  const defaults = await agents.check('codex', project)
  assert.deepEqual(defaults.models, [])
  assert.deepEqual(defaults.modes, [])
  assert.equal(create().options, undefined)
  assert.throws(() => create('one'), invalid)
  assert.throws(() => create(undefined, 'agent-full-access'), invalid)

  for (const blocked of [
    { state: 'not-installed' },
    { state: 'failed' },
    { package: { installed: false, isSdk: true }, cli: { installed: {} } },
    { signIn: 'required' },
    { credentialExpired: true },
  ]) {
    calls.length = 0
    responses['agents.check'] = [{ ...codex, ...blocked }]
    await assert.rejects(
      agents.check('codex', project),
      blocked.signIn || blocked.credentialExpired ? auth : unavailable,
    )
    assert.deepEqual(
      calls.map(([method]) => method),
      ['agents.list', 'agents.check'],
    )
    assert.throws(() => create(), unavailable)
  }

  responses['agents.check'] = [codex]
  responses['agents.options'] = [options]
  const started = Promise.withResolvers()
  const release = Promise.withResolvers()
  responses['agents.readFirstOptions'] = () => {
    started.resolve()
    return release.promise
  }
  const earlier = agents.check('codex', project + '-other')
  await started.promise
  responses['agents.readFirstOptions'] = undefined
  await agents.check('codex', project)
  release.resolve()
  await assert.rejects(earlier, unavailable)
  assert.equal(create().projectPath, project)
  responses['agents.readOptions'] = () => {
    throw new Error('private')
  }
  await assert.rejects(agents.check('codex', project), {
    ...unavailable,
    message: 'agent_unavailable',
  })
  assert.throws(() => create(), unavailable)
  responses['agents.readOptions'] = () => {
    responses['agents.list'] = [{ ...codex, signIn: 'required' }]
  }
  await assert.rejects(agents.check('codex', project), auth)
  assert.throws(() => create(), unavailable)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-agents.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAgents(module.LiveAgents)
  console.log('Live agent checks passed.')
}
