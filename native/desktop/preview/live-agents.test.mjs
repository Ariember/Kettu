// Run alone with node native/desktop/preview/live-agents.test.mjs or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, rename, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'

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
    select('collaboration_mode', 'other', 'default', ['default', 'plan']),
  ],
  remembered: { model: 'two', mode: 'agent-full-access', collaboration_mode: 'plan' },
  startMode: 'read-only',
}

export async function verifyLiveAgents(LiveAgents) {
  const calls = []
  const now = () => Date.now()
  const freshOptions = () => ({ ...options, observedAt: now() })
  const agyOptions = {
    agentId: agy.id,
    config: [
      select('engine', 'model', 'neon', ['neon', 'none', 'MODEL_PLACEHOLDER_X']),
      select('__mode', 'mode', 'default', ['default', 'auto']),
    ],
    remembered: {},
  }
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
    'agents.options': [agyOptions, freshOptions()],
  }
  const agents = new LiveAgents({
    async request(method, params) {
      calls.push([method, params])
      assert.ok(Object.hasOwn(responses, method))
      const response = responses[method]
      return typeof response === 'function' ? response(params) : response
    },
  })

  assert.deepEqual(await agents.list(), [
    { id: 'codex', name: 'Codex', state: 'unchecked', models: [], modes: [] },
    { id: agy.id, name: 'Neon', state: 'available', models: [], modes: [] },
  ])
  assert.deepEqual(calls, [['agents.list', undefined]])
  for (const id of ['fake-agent', 'opencode', 'pi', 'deepseek', 'cline', 'grok']) {
    await assert.rejects(agents.check(id, project), unavailable)
    await assert.rejects(agents.check(id, project, { retry: true }), unavailable)
  }
  assert.ok(calls.every(([method]) => method === 'agents.list'))
  calls.length = 0
  const create = (model, mode) => agents.createParams('codex', project, model, mode)
  assert.throws(() => create(), unavailable)

  // A known agent skips binary detection. The host still validates project config.
  const checked = await agents.check('codex', project)
  assert.deepEqual(calls, [
    ['agents.list', undefined],
    ['agents.options', undefined],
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
  assert.deepEqual(
    checked.modes.map((mode) => mode.look),
    ['asks', 'full'],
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

  // Collaboration belongs to this draft, independently of remembered permission settings.
  const draftCollaboration = agents.draftSettings('one')
  assert.equal(draftCollaboration.controls.find((c) => c.kind === 'collaboration').value, 'default')
  draftCollaboration.pick('collaboration', 'plan')
  assert.deepEqual(create(undefined, 'read-only').options, {
    mode: 'read-only',
    collaboration_mode: 'plan',
  })
  agents.draftSettings('two').pick('collaboration', 'default')
  assert.deepEqual(create().options, { collaboration_mode: 'default' })

  const speed = { id: 'fast-mode', category: 'model_config', type: 'boolean', value: false }
  const tier = select('service-tier', 'model_config', 'default', [
    'default',
    'priority',
    'ultrafast',
  ])
  responses['agents.options'] = [
    { ...freshOptions(), config: [...options.config, speed], speeds: { two: tier } },
  ]
  await agents.check('codex', project)
  const firstSpeed = agents.draftSettings('one')
  firstSpeed.pick('speed', true)
  assert.deepEqual(create('two').options, { model: 'two', 'service-tier': 'priority' })
  assert.throws(() => firstSpeed.pick('speed', false), { code: 'conflict' })
  agents.draftSettings('two').pick('speed', 'ultrafast')
  assert.deepEqual(create('two').options, { model: 'two', 'service-tier': 'ultrafast' })
  assert.deepEqual(create('one').options, { model: 'one' })
  responses['agents.options'] = [agyOptions, freshOptions()]

  // Custom models are scoped to the local agent and admitted only after profile persistence.
  // A preview may outlive an edit, so recheck the saved list when the user actually chooses.
  let saved = ['one', 'proxy/Alpha', 'proxy/Alpha', 'kettu-provider:rogue/unsaved', 'kettu_raw']
  let config = { bindings: [] }
  const local = new LiveAgents(
    {
      async request(method) {
        if (method === 'agentProviders.get') return config
        if (method === 'providers.list')
          return [
            {
              id: 'relay',
              name: 'Relay',
              endpoints: { responses: 'https://example.invalid/api' },
              models: [{ id: 'relay-model', enabled: true }],
            },
          ]
        if (method === 'agents.list') return [codex, agy]
        if (method === 'agents.options') return [freshOptions(), agyOptions]
        if (method === 'agents.readOptions') return
        assert.fail(method)
      },
    },
    undefined,
    undefined,
    () => saved,
  )
  const draft = await local.check('codex', project)
  assert.equal(draft.customModelStart, 2)
  assert.deepEqual(draft.models.slice(2), [{ id: 'proxy/Alpha', name: 'Custom/proxy/Alpha' }])
  const custom = (choice) => local.createParams('codex', project, choice)
  assert.deepEqual(custom('proxy/Alpha').options, { model: 'proxy/Alpha' })
  assert.throws(() => custom('proxy/Beta'), invalid)
  saved = ['proxy/Beta']
  assert.throws(() => custom('proxy/Alpha'), invalid)
  assert.deepEqual(custom('proxy/Beta').options, { model: 'proxy/Beta' })
  assert.throws(() => custom('kettu-provider:rogue/unsaved'), invalid)
  await local.validateModelSource('codex', project, 'proxy/Beta')
  config = { officialDisabled: true, bindings: [{ providerId: 'relay' }] }
  await assert.rejects(local.validateModelSource('codex', project, 'proxy/Beta'), unavailable)
  const onlyRelay = await local.check('codex', project)
  assert.equal(onlyRelay.customModelStart, undefined)
  assert.equal(onlyRelay.models.length, 1)
  assert.equal(onlyRelay.models[0].name, 'Relay · relay-model')
  const relayId = onlyRelay.models[0].id
  await local.validateModelSource('codex', project, relayId)
  assert.deepEqual(custom(relayId).options, { model: relayId })
  const providerOptions = local.draftSettings(relayId)
  assert.ok(
    providerOptions.controls
      .find((c) => c.kind === 'effort')
      .option.choices.some((c) => c.value === 'high'),
  )
  providerOptions.pick('effort', 'high')
  assert.deepEqual(custom(relayId).options, { model: relayId, reasoning_effort: 'high' })
  config = { bindings: [] }
  await assert.rejects(local.validateModelSource('codex', project, relayId), unavailable)
  config = { officialDisabled: true, bindings: [] }
  await assert.rejects(local.check('codex', project), unavailable)
  assert.throws(() => custom('proxy/Beta'), unavailable)
  config = { bindings: [] }
  saved = ['none', 'MODEL_PLACEHOLDER_X', 'proxy/Neon']
  const customNeon = await local.check(agy.id, project)
  assert.deepEqual(
    customNeon.models.map(({ id }) => id),
    ['neon', 'proxy/Neon'],
  )
  assert.deepEqual(local.createParams(agy.id, project, 'proxy/Neon').options, {
    engine: 'proxy/Neon',
  })

  // Cold binary profile bootstraps via readFirstOptions once without duplicate readOptions.
  calls.length = 0
  responses['agents.options'] = []
  responses['agents.readFirstOptions'] = () => {
    responses['agents.options'] = [{ ...agyOptions, observedAt: now() }]
  }
  const neon = await agents.check(agy.id, project)
  assert.deepEqual(calls, [
    ['agents.list', undefined],
    ['agents.options', undefined],
    ['agents.readFirstOptions', { agentId: agy.id }],
    ['agents.options', undefined],
    ['agents.list', undefined],
  ])
  assert.deepEqual(neon.models, [{ id: 'neon', name: 'NEON' }])
  assert.equal(neon.mode, 'default')
  assert.deepEqual(agents.createParams(agy.id, project, 'neon', 'auto').options, {
    engine: 'neon',
    __mode: 'auto',
  })
  assert.throws(() => agents.createParams(agy.id, project, 'none'), invalid)
  assert.throws(() => create(), unavailable)

  // Install safety: a package-backed agent never calls readFirstOptions even on a cold profile.
  calls.length = 0
  responses['agents.readFirstOptions'] = undefined
  responses['agents.list'] = [
    { ...codex, package: { name: 'codex-adapter', version: '1.0.0', installed: true } },
    agy,
  ]
  responses['agents.options'] = []
  await agents.check('codex', project)
  assert.deepEqual(calls, [
    ['agents.list', undefined],
    ['agents.readOptions', { agentId: 'codex', projectPath: project }],
    ['agents.options', undefined],
    ['agents.list', undefined],
  ])
  responses['agents.list'] = [codex, agy]

  // A project's default must not leak into a different folder.
  const key = path.sep === '\\' ? project.toLowerCase() : project
  calls.length = 0
  responses['agents.options'] = [
    { ...options, observedAt: now(), remembered: {}, defaults: { [key]: { model: 'two' } } },
  ]
  assert.equal((await agents.check('codex', project)).model, 'two')
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readOptions', 'agents.options', 'agents.list'],
  )
  calls.length = 0
  assert.equal((await agents.check('codex', project + '-other')).model, undefined)
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readOptions', 'agents.options', 'agents.list'],
  )
  assert.throws(() => create(), unavailable)

  // A provisional binary entry still needs its first complete options.
  calls.length = 0
  responses['agents.options'] = [{ ...options, observedAt: now() - 10 * 60_000 }]
  await agents.check('codex', project)
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readOptions', 'agents.options', 'agents.list'],
  )

  calls.length = 0
  responses['agents.options'] = [
    { ...options, observedAt: now(), provisional: true, remembered: {}, startMode: undefined },
  ]
  const provisional = await agents.check('codex', project)
  assert.equal(provisional.model, undefined)
  assert.equal(provisional.mode, undefined)
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readFirstOptions', 'agents.options', 'agents.list'],
  )

  responses['agents.options'] = []
  const defaults = await agents.check('codex', project)
  assert.deepEqual(defaults.models, [])
  assert.deepEqual(defaults.modes, [])
  assert.equal(create().options, undefined)
  assert.throws(() => create('one'), invalid)
  assert.throws(() => create(undefined, 'agent-full-access'), invalid)

  // Blocked states trigger an explicit agents.check recovery probe and stop before option reads if still blocked.
  for (const blocked of [
    { state: 'not-installed' },
    { state: 'failed' },
    { package: { installed: false, isSdk: true }, cli: { installed: {} } },
    { signIn: 'required' },
    { credentialExpired: true },
  ]) {
    calls.length = 0
    responses['agents.list'] = [{ ...codex, ...blocked }]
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

  // Recovery: if agents.check reports the agent is now available, retry succeeds and resets retry state.
  calls.length = 0
  responses['agents.list'] = [{ ...codex, state: 'not-installed' }]
  responses['agents.check'] = () => {
    responses['agents.list'] = [codex]
    return [codex]
  }
  responses['agents.options'] = [freshOptions()]
  await agents.check('codex', project)
  assert.deepEqual(
    calls.map(([method]) => method),
    [
      'agents.list',
      'agents.check',
      'agents.options',
      'agents.readOptions',
      'agents.options',
      'agents.list',
    ],
  )

  // After a clean recovery, normal switches return to the fast path without agents.check.
  calls.length = 0
  responses['agents.list'] = [codex, agy]
  responses['agents.options'] = [freshOptions()]
  await agents.check('codex', project)
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readOptions', 'agents.options', 'agents.list'],
  )

  // Superseded concurrent check stops early, preserves the newer draft, and does not taint retry state.
  responses['agents.options'] = []
  const started = Promise.withResolvers()
  const release = Promise.withResolvers()
  responses['agents.readFirstOptions'] = () => {
    started.resolve()
    return release.promise
  }
  const earlier = agents.check('codex', project + '-other')
  await started.promise
  responses['agents.readFirstOptions'] = undefined
  responses['agents.options'] = [freshOptions()]
  await agents.check('codex', project)
  calls.length = 0
  release.resolve()
  await assert.rejects(earlier, unavailable)
  assert.deepEqual(calls, [])
  assert.equal(create().projectPath, project)

  // Next check stays on the fast path because the superseded check was not a real failure.
  calls.length = 0
  await agents.check('codex', project)
  assert.deepEqual(
    calls.map(([method]) => method),
    ['agents.list', 'agents.options', 'agents.readOptions', 'agents.options', 'agents.list'],
  )

  // Real option-read failure clears checked state and triggers agents.check on the next retry.
  responses['agents.options'] = [options]
  responses['agents.readOptions'] = () => {
    throw new Error('private')
  }
  await assert.rejects(agents.check('codex', project), {
    ...unavailable,
    message: 'agent_unavailable',
  })
  assert.throws(() => create(), unavailable)

  calls.length = 0
  responses['agents.readOptions'] = undefined
  responses['agents.options'] = [freshOptions()]
  await agents.check('codex', project)
  assert.deepEqual(
    calls.map(([method]) => method),
    [
      'agents.list',
      'agents.check',
      'agents.options',
      'agents.readOptions',
      'agents.options',
      'agents.list',
    ],
  )

  // Post-read auth flip rejects with auth_required and clears checked state.
  responses['agents.options'] = [options]
  responses['agents.readOptions'] = () => {
    responses['agents.list'] = [{ ...codex, signIn: 'required' }]
  }
  await assert.rejects(agents.check('codex', project), auth)
  assert.throws(() => create(), unavailable)
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-agents.ts'), {
    define: await testKernelDefines(),
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveAgents(module.LiveAgents)
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-agent-config-'))
  const settings = path.join(dir, 'settings.json')
  await writeFile(settings, '{"models":[]}')
  const changed = Promise.withResolvers()
  const stop = module.watchAgentSettings([{ dir, names: ['settings.json'] }], changed.resolve)
  const timeout = new AbortController()
  try {
    const next = path.join(dir, 'next.json')
    await writeFile(next, '{"models":["two"]}')
    await rename(next, settings)
    await Promise.race([
      changed.promise,
      delay(5000, null, { signal: timeout.signal }).then(() =>
        assert.fail('missing config update'),
      ),
    ])
  } finally {
    timeout.abort()
    stop()
    await rm(dir, { recursive: true, force: true })
  }
  console.log('Live agent checks passed.')
}
