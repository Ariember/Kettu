// Exercises the GPUI projection and request boundary without launching an agent or using a network.
import assert from 'node:assert/strict'
import path from 'node:path'
import { runnerImport } from './host-import.mjs'

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}
const {
  module: { agentModelRows, agentSettingsPage, projectAgentPanel, projectProxyTestResult },
} = await runnerImport(path.join(import.meta.dirname, 'live-settings-agents.ts'), options)
const {
  module: { DEFAULT_SETTINGS },
} = await runnerImport(
  path.resolve(import.meta.dirname, '../../../src/shared/settings.ts'),
  options,
)

const secret = 'never-send-endpoint-credentials'
const status = {
  id: 'codex',
  harnessId: 'codex',
  name: 'Codex',
  harnessName: 'Codex',
  isDefault: true,
  registered: true,
  state: 'ready',
  signIn: 'signed-in',
  capabilities: { account: true, reports: false, listSessions: false },
  limits: [],
}
const entry = {
  agentId: 'codex',
  pinned: ['old', 'missing', 'a', 'b'],
  config: [
    {
      id: 'model',
      type: 'select',
      category: 'model',
      value: 'b',
      choices: [
        { value: 'old', shownAs: 'a', name: 'Alias' },
        { value: 'a', name: 'First', contextWindow: 128000 },
        { value: 'b', name: 'Second' },
        { value: 'kettu_partial', name: 'Internal' },
        { value: 'kettu-provider:forged/hidden', name: 'Internal' },
      ],
    },
    {
      id: 'effort',
      type: 'select',
      category: 'thought_level',
      choices: [{ value: 'low', name: 'Low' }],
    },
  ],
  noLevels: ['b'],
}
const provider = (id, host) => ({
  id,
  name: 'Relay',
  endpoints: { responses: 'https://' + host + '/' + secret },
  apiKey: secret,
  models: [
    { id: 'one/mini', name: 'Mini', enabled: true, contextWindow: 120000, codexKeepsWindow: true },
    { id: 'two/mini', name: 'Mini', enabled: true, contextWindow: 250000 },
    { id: 'off', enabled: false },
    { id: 'gone', enabled: true, missingUpstream: true },
  ],
})
const providers = [provider('r1', 'one.invalid'), provider('r2', 'two.invalid')]
const config = { bindings: providers.map(({ id }) => ({ providerId: id })) }
const shown = agentModelRows(status, entry, config, providers)
assert.deepEqual(shown.aliases, { old: 'a' })
assert.deepEqual(
  shown.rows.map((row) => row.id),
  [
    'a',
    'b',
    ...['r1', 'r2'].flatMap((id) =>
      ['one/mini', 'two/mini'].map((model) => 'kettu-provider:' + id + '/' + model),
    ),
  ],
)
assert.deepEqual(shown.rows[0].efforts, [{ id: 'low', name: 'Low' }])
assert.deepEqual(shown.rows[1].efforts, [])
assert.equal(shown.rows[0].context, '128K')
assert.equal(shown.rows[2].context, '')
assert.equal(shown.rows[3].context, '250K')
assert.equal(shown.rows[2].compactKey, null)
assert.equal(shown.rows[2].source, 'Relay · one.invalid')
assert.equal(shown.rows[2].upstream, 'one')
assert.equal(shown.rows[3].upstream, 'two')
assert(!JSON.stringify(shown).includes(secret))

const empty = agentModelRows(
  status,
  entry,
  { officialDisabled: true, bindings: [{ providerId: 'r1', mainModel: 'ignored' }] },
  [{ ...providers[0], modelsPicked: true, models: [{ id: 'off', enabled: false }] }],
)
assert.deepEqual(empty.rows, [])
assert.deepEqual(empty.cleared, [{ id: 'r1', name: 'Relay' }])
assert.deepEqual(empty.implicitModels, [])
const implicit = agentModelRows(
  status,
  entry,
  { officialDisabled: true, bindings: [{ providerId: 'r1' }] },
  [{ ...providers[0], models: [{ id: 'first', enabled: false }] }],
)
assert.deepEqual(implicit.implicitModels, ['r1'])
assert.deepEqual(
  implicit.rows.map((row) => row.modelId),
  ['first'],
)

const gateway = {
  address: '127.0.0.1:8080',
  file: null,
  revision: 3,
  checkedAt: null,
  trouble: 'key-refused',
  key: secret,
}
const panel = (patch) => projectAgentPanel({ ...status, ...patch }, DEFAULT_SETTINGS, null)
assert(!JSON.stringify(panel({ gateway })).includes(secret))
assert.equal(panel({ gateway: { ...gateway, address: 'user:pass@localhost' } }).gateway, null)
assert.equal(panel({ configDir: { created: true } }).configCreated, false)
assert.equal(
  projectProxyTestResult({ status: 'invalid', issue: 'path-query-fragment' }).issue,
  'path-query-fragment',
)

const calls = []
const port = {
  async request(method, data) {
    calls.push([method, data])
    switch (method) {
      case 'agents.list':
        return [status]
      case 'agents.options':
        return [entry]
      case 'agents.lightAgents':
        return { agents: [] }
      case 'agents.environment':
      case 'sessions.idleRelease':
      case 'proxy.status':
        return null
      case 'agentProviders.listAll':
        return { codex: { ...config, officialDisabled: true } }
      case 'providers.list':
        return providers
      case 'agents.refreshGateway':
        throw new Error('offline')
      case 'agents.gatewayModels':
        return { models: providers[0].models, newModels: 'all' }
      case 'agents.updateGateway':
        return { models: providers[0].models, newModels: data.newModels ?? 'series' }
      case 'agents.setPinnedModels':
      case 'agents.pinModel':
        return
      default:
        throw new Error('Unexpected method ' + method)
    }
  },
}
const invoke = (op, args = {}) =>
  agentSettingsPage(port, DEFAULT_SETTINGS, { action: 'agentPage', agentId: 'codex', op, ...args })
await assert.rejects(invoke('gatewayTicks', { ids: ['id', 'id'], enabled: true }), {
  code: 'invalid_request',
})
await assert.rejects(invoke('gatewayPolicy', { newModels: 'unknown' }), { code: 'invalid_request' })
await assert.rejects(invoke('gateway', { key: secret }), { code: 'unexpected_field' })
await assert.rejects(invoke('dsh'), { code: 'invalid_request' })
await assert.rejects(invoke('verifyAccount', { link: 'https://example.com' }), {
  code: 'invalid_request',
})
assert.equal(calls.length, 0)

const menu = await invoke('firstModels')
assert.equal(menu.quotas.codex.defaultModel, 'b')
assert(!calls.some(([method]) => method === 'agents.readFirstOptions'))
const cached = await invoke('gateway')
assert.equal(cached.refreshFailed, true)
assert(cached.models.length > 0)
await invoke('readGateway')
assert.equal(calls.filter(([method]) => method === 'agents.refreshGateway').length, 1)
const updated = await invoke('gatewayPolicy', { newModels: 'none' })
assert.equal(updated.newModels, 'none')
assert(!updated.models.some((m) => m.id === 'gone'))
assert(!JSON.stringify(updated).includes(secret))
await invoke('reorder', { ids: ['b', 'a'] })
assert.deepEqual(calls.find(([m]) => m === 'agents.setPinnedModels')[1], {
  agentId: 'codex',
  models: ['b', 'missing', 'old', 'a'],
  reorder: true,
})
await invoke('unpin', { ids: ['a'] })
assert.deepEqual(
  calls.filter(([m]) => m === 'agents.pinModel').map(([, params]) => params.model),
  ['old', 'a'],
)
const lines = await agentSettingsPage(
  port,
  {
    ...DEFAULT_SETTINGS,
    appearance: {
      ...DEFAULT_SETTINGS.appearance,
      modelLine: { order: ['source', 'model', 'effort'], hidden: ['effort'], source: 'nearest' },
    },
  },
  {
    action: 'agentPage',
    op: 'roleModels',
    roles: [['codex', 'kettu-provider:r1/one/mini', 'high']],
  },
)
assert.deepEqual(lines, ['one · Mini'])

const verificationPort = {
  async request(method, data) {
    if (method !== 'agents.list') return port.request(method, data)
    return [
      {
        ...status,
        id: 'antigravity',
        harnessId: 'antigravity',
        limitsError: 'VALIDATION_REQUIRED',
        limitsErrorAction: {
          kind: 'verify-account',
          url: 'https://user:' + secret + '@example.com/invalid',
          learnMoreUrl: 'https://support.google.com/accounts?p=al_alert',
        },
      },
    ]
  },
}
const verification = await agentSettingsPage(verificationPort, DEFAULT_SETTINGS, {
  action: 'agentPage',
  op: 'models',
  agentId: 'antigravity',
})
assert.deepEqual(verification.verifyAccount, { verify: true, help: true, fallback: true })
assert(!JSON.stringify(verification).includes(secret))
assert(!JSON.stringify(verification).includes('https://'))
