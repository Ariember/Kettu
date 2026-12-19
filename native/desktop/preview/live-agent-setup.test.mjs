// No real agent, credentials, bridge downloads or settings files.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { runnerImport } from 'vite'

const {
  module: { agentSourceOptions, changeAgentKey, prepareAgentSetup, configureAddedAgent },
} = await runnerImport(path.join(import.meta.dirname, 'live-agent-setup.ts'), {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
})
const canary = 'fixture-key-must-stay-local'
const statuses = ['claude-code', 'codebuddy', 'glm', 'deepseek', 'codex', 'zcode'].flatMap(
  (harnessId) => {
    const apiKey = ['glm', 'deepseek', 'codebuddy'].includes(harnessId) ? { set: false } : null
    const account = { id: harnessId, harnessId, state: 'ready', isDefault: true, apiKey }
    return [account, { ...account, id: harnessId + '~work', isDefault: false }]
  },
)
const provider = (id, endpoints) => ({
  id,
  name: 'Provider ' + id,
  icon: 'my-icon',
  models: [{ enabled: true }, { enabled: false }],
  status: { state: 'connected' },
  endpoints,
  headers: { private: canary },
  key: canary,
  updatedAt: 5,
})
const providers = [
  provider('vendor', { anthropic: 'https://vendor.invalid' }),
  provider('alt', { responses: 'https://alt.invalid' }),
  provider('bad', {}),
]
const calls = []
let rejectKey = false
const port = {
  async request(method, data) {
    if (method === 'agents.list') return statuses
    if (method === 'providers.list') return providers
    calls.push(method)
    if (method === 'agents.setApiKey' || method === 'agents.clearApiKey') {
      const status = statuses.find((s) => s.id === data.agentId)
      if (method === 'agents.setApiKey') {
        assert.equal(data.key, canary)
        if (rejectKey) throw new Error(canary)
      }
      status.apiKey.set = method === 'agents.setApiKey'
      return
    }
    if (method === 'agents.setCodebuddySite') {
      assert.deepEqual(data, { agentId: 'codebuddy~work', change: { site: 'china' } })
      return
    }
    if (method === 'agentProviders.setSelected') {
      assert.deepEqual(data.selections, [{ providerId: 'vendor' }, { providerId: 'alt' }])
      return { bindings: data.selections }
    }
    if (method === 'agentProviders.setOfficialDisabled') {
      assert.equal(data.disabled, true)
      return
    }
    if (method === 'protocolBridge.ensure') return { state: 'ready' }
    throw new Error('unexpected method: ' + method)
  },
}
const options = await agentSourceOptions(port)
assert(!JSON.stringify(options).includes(canary))
assert.equal(options[0].models, 1)
assert.equal(options[0].routes['claude-code'], 'direct')
assert.equal(options[1].routes['claude-code'], 'convert')
assert.equal(options[2].routes['claude-code'], 'unavailable')
const sources = options.slice(0, 2).map(({ id, revision }) => ({ id, revision }))
const prepare = (harness, setup) =>
  prepareAgentSetup(port, harness, true, { confirmed: true, ...setup })
await assert.rejects(prepare('glm', { sources }), { code: 'agent_unavailable' })
await assert.rejects(prepare('zcode', { sources }), { code: 'invalid_request' })
await assert.rejects(prepare('claude-code', { sources: [{ id: 'bad', revision: 5 }] }), {
  code: 'operation_restricted',
})
await assert.rejects(prepare('claude-code', { sources: [sources[0], sources[0]] }), {
  code: 'invalid_request',
})
await assert.rejects(prepare('claude-code', { sources: [{ id: 'alt', revision: 4 }] }), {
  code: 'conflict',
})
await assert.rejects(prepare('codebuddy', { key: canary }), { code: 'invalid_request' })
await assert.rejects(prepare('codebuddy', { site: 'china' }), { code: 'invalid_request' })
await assert.rejects(prepare('deepseek', { disableOfficial: true, key: canary }), {
  code: 'invalid_request',
})
await assert.rejects(prepare('deepseek', { key: canary, baseUrl: 'https://other.invalid' }), {
  code: 'invalid_request',
})
assert.deepEqual(calls, [])
const selected = await prepare('claude-code', { sources, disableOfficial: true })
providers[0] = { ...providers[0], updatedAt: 6 }
assert.equal(await configureAddedAgent(port, 'claude-code~work', selected), 'sources')
assert.deepEqual(calls, [])
providers[0] = { ...providers[0], updatedAt: 5 }
assert.equal(await configureAddedAgent(port, 'claude-code~work', selected), null)
assert.deepEqual(calls.splice(0), [
  'agentProviders.setSelected',
  'agentProviders.setOfficialDisabled',
  'protocolBridge.ensure',
])
const china = await prepare('codebuddy', { site: 'china', key: canary })
assert.equal(await configureAddedAgent(port, 'codebuddy~work', china), null)
assert.deepEqual(calls.splice(0), ['agents.setCodebuddySite', 'agents.setApiKey'])
const key = (op, extra = {}, agentId = 'glm') =>
  changeAgentKey(port, agentId, { action: 'agentApiKey', agentId, op, confirmed: true, ...extra })
await assert.rejects(key('set', { key: canary }, 'codex'), { code: 'agent_unavailable' })
await assert.rejects(key('set', { key: 'bad string' }), { code: 'invalid_request' })
await assert.rejects(key('clear'), { code: 'agent_unavailable' })
await assert.rejects(key('set', { key: canary, confirmed: false }), { code: 'invalid_request' })
assert.deepEqual(calls, [])
await key('set', { key: ' ' + canary + ' ' })
await key('clear')
assert.deepEqual(calls.splice(0), ['agents.setApiKey', 'agents.clearApiKey'])
rejectKey = true
await assert.rejects(
  key('set', { key: canary }),
  (error) => error.code === 'request_failed' && !String(error).includes(canary),
)
assert.equal(await configureAddedAgent(port, 'codebuddy~work', china), 'key')
console.log(
  'Agent source selection, protocol conversion, site and host-owned API key checks passed.',
)
