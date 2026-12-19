import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

const {
  module: { workflowModels },
} = await runnerImport(path.join(import.meta.dirname, 'live-workflow-settings.ts'), {
  configFile: false,
  envDir: false,
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
})

const canary = 'workflow-unprojected-field'
const agent = {
  id: 'codex',
  name: 'Codex',
  state: 'available',
  binaryPath: canary,
  account: { label: 'Local', kind: 'subscription', tier: canary },
}
const select = (category, value, choices) => ({
  id: category,
  category,
  value,
  type: 'select',
  choices: choices.map((id) => ({ value: id, name: id.toUpperCase(), description: canary })),
})
const provider = {
  id: 'relay',
  name: 'Relay',
  endpoints: { responses: 'https://example.invalid/' + canary },
  models: [
    { id: 'relay-model', enabled: true, reasoningLevels: ['low', 'high'] },
    { id: 'removed', enabled: true, missingUpstream: true },
    { id: 'hidden', enabled: false },
  ],
  apiKey: canary,
}
const config = { bindings: [{ providerId: 'relay' }] }
const responses = {
  'agents.list': [
    agent,
    { ...agent, id: 'fake-agent' },
    { ...agent, id: 'claude-code', disabled: true },
    { ...agent, id: 'pi', uninstalled: true },
    { ...agent, id: 'cline', registered: false },
  ],
  'agents.options': [
    {
      agentId: 'codex',
      config: [
        select('model', 'one', ['one', 'two', 'no-levels', 'kettu_internal']),
        select('thought_level', 'medium', ['medium', 'high']),
      ],
      levels: { two: select('thought_level', 'low', ['low']) },
      noLevels: ['no-levels'],
      remembered: {},
    },
  ],
  'providers.list': [provider],
  'agentProviders.listAll': { codex: config },
}
const port = {
  async request(method) {
    assert.ok(Object.hasOwn(responses, method))
    return responses[method]
  },
}
const relay = {
  id: 'kettu-provider:relay/relay-model',
  name: 'Relay · relay-model',
  efforts: ['low', 'high'],
}
const agents = await workflowModels(port)
assert.deepEqual(agents, [
  {
    id: 'codex',
    name: 'Codex',
    account: 'Local',
    customAllowed: true,
    customEfforts: ['medium', 'high'],
    models: [
      { id: 'one', name: 'ONE', efforts: ['medium', 'high'] },
      { id: 'two', name: 'TWO', efforts: ['low'] },
      { id: 'no-levels', name: 'NO-LEVELS', efforts: [] },
      relay,
    ],
  },
])
assert.ok(!JSON.stringify(agents).includes(canary))
config.officialDisabled = true
assert.deepEqual(await workflowModels(port), [
  { ...agents[0], customAllowed: false, customEfforts: [], models: [relay] },
])
config.bindings = []
assert.deepEqual((await workflowModels(port))[0].models, [])
await assert.rejects(
  workflowModels({
    async request() {
      throw new Error('offline')
    },
  }),
  /offline/,
)
const reads = []
const options = responses['agents.options']
responses['agents.options'] = []
const fresh = {
  async request(method, params) {
    if (method !== 'agents.readFirstOptions') return port.request(method)
    reads.push(params.agentId)
    responses['agents.options'] = options
  },
}
await assert.rejects(workflowModels(fresh, ['codex', 'codex']), { code: 'invalid_request' })
await assert.rejects(workflowModels(fresh, []), { code: 'invalid_request' })
await assert.rejects(workflowModels(fresh, { agentId: 'codex' }), { code: 'invalid_request' })
assert.equal((await workflowModels(fresh, ['codex']))[0].needsRead, undefined)
config.officialDisabled = false
agent.signIn = 'required'
await workflowModels(fresh, ['codex'])
delete agent.signIn
responses['agents.list'].push(
  { ...agent, id: 'gemini', hidden: true },
  { ...agent, id: 'antigravity', package: { installed: false } },
)
assert.deepEqual(
  (await workflowModels(fresh)).map((row) => row.id),
  ['codex'],
)
await workflowModels(fresh, ['gemini', 'antigravity', 'claude-code', 'pi'])
assert.deepEqual(reads, [])
assert.equal((await workflowModels(fresh))[0].needsRead, true)
assert.deepEqual(reads, [])
assert.equal((await workflowModels(fresh, ['codex']))[0].models[0].id, 'one')
await workflowModels(fresh, ['codex'])
assert.deepEqual(reads, ['codex'])
responses['agents.options'] = [{ ...options[0], provisional: true }]
const denied = await workflowModels(
  {
    async request(method) {
      if (method === 'agents.readFirstOptions') throw new Error(canary)
      return port.request(method)
    },
  },
  ['codex'],
)
assert.equal(denied[0].readFailed, true)
assert.ok(!JSON.stringify(denied).includes(canary))
const removed = await workflowModels(
  {
    async request(method) {
      if (method === 'agents.readFirstOptions') {
        agent.disabled = true
        return
      }
      return port.request(method)
    },
  },
  ['codex'],
)
assert.deepEqual(removed, [])
console.log('Live workflow model and effort checks passed.')
