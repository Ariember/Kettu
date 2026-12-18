// Run alone with `node native/desktop/preview/live-providers.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

const SECRET_KEY = 'sk-live-secret-canary-9876543210'
const SECRET_LAST4 = '3210'
const SECRET_HEADER_NAME = 'X-Internal-Tenant-Secret'
const SECRET_HEADER_VALUE = 'tenant-token-canary-4412'
const SECRET_BALANCE_URL = 'https://billing.internal.example/v1/secret-balance?token=leak99'
const SECRET_ERROR_TEXT = `401 Unauthorized using ${SECRET_KEY} from /Users/dev/.env`
const SECRET_PATH = '/v1/private-gateway/secret-token-path'
const SECRET_EMAIL = 'owner-private@example.test'

function assertNoSecrets(value) {
  const serialized = JSON.stringify(value)
  for (const forbidden of [
    SECRET_KEY,
    SECRET_LAST4,
    SECRET_HEADER_NAME,
    SECRET_HEADER_VALUE,
    SECRET_BALANCE_URL,
    SECRET_ERROR_TEXT,
    SECRET_PATH,
    SECRET_EMAIL,
    'balanceSpec',
    'headers',
    'apiKey',
    'binaryPath',
    'user:pass',
    'https://',
    'http://',
  ]) {
    assert.ok(
      !serialized.includes(forbidden),
      `Projected payload must never contain sensitive marker: ${forbidden}`,
    )
  }
  return value
}

export async function verifyLiveProviders(ProvidersService) {
  const calls = []
  const emitted = []
  let failList = false
  let failAgents = false
  let failWrite = false
  let malformedProviders = false

  const providersStore = [
    {
      id: 'anthropic-relay',
      name: 'Anthropic Relay',
      icon: 'anthropic',
      kind: 'preset',
      presetId: 'anthropic',
      followPresetUpdates: true,
      isLocal: false,
      endpoints: {
        anthropic: `https://api.relay.example:8443${SECRET_PATH}?api_key=${SECRET_KEY}`,
      },
      authKind: 'x-api-key',
      headers: { [SECRET_HEADER_NAME]: SECRET_HEADER_VALUE },
      key: { set: true, last4: SECRET_LAST4, plainText: false },
      currency: 'USD',
      balanceSpec: { reader: 'custom', url: SECRET_BALANCE_URL, jsonPath: 'data.balance' },
      balance: {
        total: 42.567,
        currency: 'usd',
        scope: 'account',
        fetchedAt: 1_700_000_000_000,
        error: null,
      },
      budget: null,
      status: {
        state: 'connected',
        checkedAt: 1_700_000_000_500,
        latencyMs: 145,
        error: SECRET_ERROR_TEXT,
        errorKind: null,
        protocols: {
          anthropic: {
            protocol: 'anthropic',
            status: 'ok',
            url: `https://api.relay.example:8443${SECRET_PATH}`,
            latencyMs: 145,
            error: SECRET_ERROR_TEXT,
          },
        },
      },
      models: [
        {
          id: 'claude-sonnet-4-5',
          name: 'Claude Sonnet 4.5',
          contextWindow: 200_000,
          reasoning: true,
          price: null,
          enabled: true,
          recommended: true,
          source: 'preset',
        },
        {
          id: 'claude-legacy',
          contextWindow: 100_000,
          price: null,
          enabled: false,
          source: 'synced',
          missingUpstream: true,
        },
      ],
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_000_500,
    },
    {
      id: 'local-ollama',
      name: 'Local Ollama',
      icon: 'ollama',
      kind: 'local',
      presetId: 'ollama',
      followPresetUpdates: false,
      isLocal: true,
      endpoints: {
        chat: 'http://127.0.0.1:11434/v1',
      },
      authKind: 'none',
      headers: {},
      key: { set: false, last4: null },
      currency: null,
      balanceSpec: null,
      balance: { total: 99, currency: 'USD', fetchedAt: 100, error: SECRET_ERROR_TEXT },
      budget: null,
      status: {
        state: 'unreachable',
        checkedAt: 1_700_000_001_000,
        latencyMs: null,
        error: SECRET_ERROR_TEXT,
        errorKind: 'not_running',
      },
      models: [
        {
          id: 'qwen2.5-coder:32b',
          contextWindow: 32_768,
          price: null,
          enabled: true,
          source: 'synced',
        },
      ],
      createdAt: 1_700_000_000_000,
      updatedAt: 1_700_000_001_000,
    },
    {
      id: 'cred-url-provider',
      name: 'Cred URL Provider',
      icon: 'custom',
      kind: 'custom',
      presetId: null,
      followPresetUpdates: false,
      isLocal: false,
      endpoints: {
        gemini: 'https://user:pass@gemini.example.test/v1beta',
      },
      authKind: 'bearer',
      headers: { Authorization: `Bearer ${SECRET_KEY}` },
      key: { set: true, last4: SECRET_LAST4 },
      currency: null,
      balanceSpec: null,
      balance: null,
      budget: null,
      status: {
        state: 'auth_error',
        checkedAt: null,
        latencyMs: null,
        error: SECRET_ERROR_TEXT,
        errorKind: 'auth_invalid',
      },
      models: [],
      createdAt: 1,
      updatedAt: 2,
    },
  ]

  const agentConfigs = {
    'claude-code': {
      bindings: [
        {
          providerId: 'anthropic-relay',
          mainModel: 'claude-sonnet-4-5',
          convert: true,
          terminal: { enabled: true, backedUp: true },
        },
      ],
      defaultSelection: {
        kind: 'provider',
        providerId: 'anthropic-relay',
        model: 'claude-sonnet-4-5',
      },
      officialDisabled: false,
    },
    codex: {
      bindings: [],
      officialDisabled: false,
    },
  }

  const agentsList = [
    {
      id: 'claude-code',
      name: 'Claude Code',
      harnessId: 'claude-code',
      state: 'ready',
      registered: true,
      account: { email: SECRET_EMAIL },
      binaryPath: `/private/bin/claude-${SECRET_KEY}`,
    },
    {
      id: 'codex',
      name: 'Codex',
      harnessId: 'codex',
      state: 'available',
      registered: true,
    },
    {
      id: 'fake-agent',
      name: 'Fake Agent',
      harnessId: 'fake-agent',
      state: 'ready',
      registered: true,
    },
    {
      id: 'copilot',
      name: 'Copilot',
      harnessId: 'copilot',
      state: 'ready',
      registered: true,
    },
    {
      id: 'pi',
      name: 'Disabled Pi',
      harnessId: 'pi',
      state: 'ready',
      registered: true,
      disabled: true,
    },
  ]

  const ctx = {
    profile: 'mock-profile',
    locale: () => 'en',
    cloud: () => false,
    emit(id, data) {
      assert.equal(id, 0)
      emitted.push(assertNoSecrets(data))
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (method === 'providers.list') {
          if (failList) throw new Error(SECRET_ERROR_TEXT)
          if (malformedProviders) return { bad: true }
          return structuredClone(providersStore)
        }
        if (method === 'agentProviders.listAll') {
          return structuredClone(agentConfigs)
        }
        if (method === 'agents.list') {
          if (failAgents) throw new Error(SECRET_ERROR_TEXT)
          return structuredClone(agentsList)
        }
        if (method === 'agentProviders.get') {
          return structuredClone(agentConfigs[params.agentId] ?? { bindings: [] })
        }
        if (method === 'agentProviders.setSelected') {
          if (failWrite) throw new Error(SECRET_ERROR_TEXT)
          const prev = agentConfigs[params.agentId] ?? { bindings: [] }
          agentConfigs[params.agentId] = {
            ...prev,
            bindings: params.selections.map((s) => ({ ...s })),
          }
          return structuredClone(agentConfigs[params.agentId])
        }
        if (method === 'agentProviders.disconnect') {
          if (failWrite) throw new Error(SECRET_ERROR_TEXT)
          const prev = agentConfigs[params.agentId] ?? { bindings: [] }
          const nextBindings = prev.bindings.filter((b) => b.providerId !== params.providerId)
          const nextDefault =
            prev.defaultSelection?.kind === 'provider' &&
            prev.defaultSelection.providerId === params.providerId
              ? undefined
              : prev.defaultSelection
          agentConfigs[params.agentId] = {
            ...prev,
            bindings: nextBindings,
            ...(nextDefault ? { defaultSelection: nextDefault } : { defaultSelection: undefined }),
          }
          return structuredClone(agentConfigs[params.agentId])
        }
        if (method === 'agentProviders.setDefault') {
          if (failWrite) throw new Error(SECRET_ERROR_TEXT)
          const prev = agentConfigs[params.agentId] ?? { bindings: [] }
          agentConfigs[params.agentId] = {
            ...prev,
            defaultSelection: params.choice ?? undefined,
          }
          return structuredClone(agentConfigs[params.agentId])
        }
        if (method === 'agentProviders.updateBinding') {
          if (failWrite) throw new Error(SECRET_ERROR_TEXT)
          const prev = agentConfigs[params.agentId] ?? { bindings: [] }
          agentConfigs[params.agentId] = {
            ...prev,
            bindings: prev.bindings.map((b) =>
              b.providerId === params.binding.providerId
                ? { ...b, convert: params.binding.convert }
                : b,
            ),
          }
          return structuredClone(agentConfigs[params.agentId])
        }
        throw new Error(`Unexpected host method: ${method}`)
      },
    },
  }

  const service = new ProvidersService(ctx)
  let token = 0
  const send = async (data) => assertNoSecrets(await service.handle(0, ++token, data))

  // 0. Host events before the first list/refresh must not trigger unsolicited host calls.
  service.receive({ type: 'providers.changed' })
  await setImmediate()
  assert.equal(calls.length, 0)
  assert.equal(emitted.length, 0)

  // 1. Strict input validation: reject unknown actions, extra fields, missing confirmation, unsupported agents.
  for (const invalid of [
    null,
    [],
    {},
    { action: 'providers.setKey' },
    { action: 'create', name: 'x' },
    { action: 'list', extra: true },
    { action: 'bind', agentId: 'codex', providerId: 'local-ollama' },
    { action: 'bind', agentId: 'codex', providerId: 'local-ollama', confirmed: false },
    { action: 'unbind', agentId: 'claude-code', providerId: 'anthropic-relay' },
    { action: 'setDefault', agentId: 'claude-code', target: { kind: 'official' } },
    { action: 'setConvert', agentId: 'claude-code', providerId: 'anthropic-relay', convert: false },
    { action: 'bind', agentId: 'codex', providerId: 'INVALID ID!', confirmed: true },
    { action: 'setDefault', agentId: 'claude-code', target: { kind: 'custom' }, confirmed: true },
  ]) {
    await assert.rejects(() => service.handle(0, ++token, invalid), {
      name: 'PreviewError',
    })
  }
  await assert.rejects(
    () =>
      send({ action: 'bind', agentId: 'fake-agent', providerId: 'local-ollama', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () => send({ action: 'bind', agentId: 'copilot', providerId: 'local-ollama', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(calls.length, 0)

  // 2. List returns strictly sanitized providers & compatible agents (no secrets, URLs with creds dropped).
  const initial = await send({ action: 'list' })
  assert.equal(initial.revision, 1)
  assert.equal(initial.providers.length, 3)

  const relay = initial.providers.find((p) => p.id === 'anthropic-relay')
  assert.ok(relay)
  assert.equal(relay.hostLabel, 'api.relay.example:8443')
  assert.equal(relay.keyConfigured, true)
  assert.equal(relay.status, 'connected')
  assert.equal(relay.enabledModelCount, 1)
  assert.equal(relay.totalModelCount, 2)
  assert.deepEqual(relay.balance, { total: 42.57, currency: 'USD', scope: 'account' })
  assert.deepEqual(relay.protocolStatuses, [
    { protocol: 'anthropic', status: 'ok', latencyMs: 145 },
  ])

  const credUrlProvider = initial.providers.find((p) => p.id === 'cred-url-provider')
  assert.equal(credUrlProvider.hostLabel, null)
  assert.equal(credUrlProvider.errorKind, 'auth_invalid')

  const localOllama = initial.providers.find((p) => p.id === 'local-ollama')
  assert.equal(localOllama.isLocal, true)
  assert.equal(localOllama.hostLabel, '127.0.0.1:11434')
  assert.equal(localOllama.balance, null)

  // Fake, unsupported, and disabled agents must be excluded.
  assert.deepEqual(
    initial.agents.map((a) => a.agentId),
    ['claude-code', 'codex'],
  )
  const claude = initial.agents[0]
  assert.equal(claude.bindings.length, 1)
  assert.deepEqual(claude.bindings[0].route, { kind: 'direct', protocol: 'anthropic' })
  assert.deepEqual(claude.defaultSelection, {
    kind: 'provider',
    providerId: 'anthropic-relay',
    model: 'claude-sonnet-4-5',
  })

  // 3. Reject binding unknown provider, incompatible convert=false bind, and setting default on unbound provider.
  await assert.rejects(
    () => send({ action: 'bind', agentId: 'codex', providerId: 'nonexistent', confirmed: true }),
    { name: 'PreviewError', code: 'not_found' },
  )
  await assert.rejects(
    () =>
      send({
        action: 'bind',
        agentId: 'codex',
        providerId: 'local-ollama',
        convert: false,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  await assert.rejects(
    () =>
      send({
        action: 'setDefault',
        agentId: 'codex',
        target: { kind: 'provider', providerId: 'local-ollama' },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  agentConfigs.codex.officialDisabled = true
  await assert.rejects(
    () =>
      send({
        action: 'setDefault',
        agentId: 'codex',
        target: { kind: 'official' },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  agentConfigs.codex.officialDisabled = false

  // 4. Confirmed bind + read-back: bind local-ollama (chat) to codex (responses via conversion).
  const afterBind = await send({
    action: 'bind',
    agentId: 'codex',
    providerId: 'local-ollama',
    confirmed: true,
  })
  assert.equal(afterBind.revision, 2)
  const codexAfterBind = afterBind.agents.find((a) => a.agentId === 'codex')
  assert.equal(codexAfterBind.bindings.length, 1)
  assert.equal(codexAfterBind.bindings[0].providerId, 'local-ollama')
  assert.deepEqual(codexAfterBind.bindings[0].route, {
    kind: 'convert',
    agentProtocol: 'responses',
    upstreamProtocol: 'chat',
  })

  // 5. Confirmed setDefault + model validation + read-back.
  await assert.rejects(
    () =>
      send({
        action: 'setDefault',
        agentId: 'codex',
        target: { kind: 'provider', providerId: 'local-ollama', model: 'missing-model' },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const afterDefault = await send({
    action: 'setDefault',
    agentId: 'codex',
    target: { kind: 'provider', providerId: 'local-ollama', model: 'qwen2.5-coder:32b' },
    confirmed: true,
  })
  assert.deepEqual(afterDefault.agents.find((a) => a.agentId === 'codex').defaultSelection, {
    kind: 'provider',
    providerId: 'local-ollama',
    model: 'qwen2.5-coder:32b',
  })

  // 6. Confirmed setConvert toggle (never sends terminal config) + read-back.
  const callsBeforeConvert = calls.length
  const afterConvertOff = await send({
    action: 'setConvert',
    agentId: 'codex',
    providerId: 'local-ollama',
    convert: false,
    confirmed: true,
  })
  const updateCall = calls
    .slice(callsBeforeConvert)
    .find(([m]) => m === 'agentProviders.updateBinding')
  assert.deepEqual(updateCall[1], {
    agentId: 'codex',
    binding: { providerId: 'local-ollama', convert: false },
  })
  assert.equal(
    afterConvertOff.agents.find((a) => a.agentId === 'codex').bindings[0].route.reason,
    'conversion-disabled',
  )

  // 7. Confirmed unbind + read-back clears binding and default.
  const afterUnbind = await send({
    action: 'unbind',
    agentId: 'codex',
    providerId: 'local-ollama',
    confirmed: true,
  })
  const codexAfterUnbind = afterUnbind.agents.find((a) => a.agentId === 'codex')
  assert.equal(codexAfterUnbind.bindings.length, 0)
  assert.equal(codexAfterUnbind.defaultSelection, null)

  // 8. Errors surface as safe error codes and never pretend empty success.
  failList = true
  await assert.rejects(() => send({ action: 'refresh' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failList = false

  malformedProviders = true
  await assert.rejects(() => send({ action: 'refresh' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  malformedProviders = false

  failAgents = true
  await assert.rejects(() => send({ action: 'refresh' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failAgents = false

  failWrite = true
  await assert.rejects(
    () =>
      send({
        action: 'setDefault',
        agentId: 'claude-code',
        target: { kind: 'official' },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failWrite = false

  // 9. Host change events push sanitized updates only when state actually changes.
  emitted.length = 0
  service.receive({ type: 'providers.changed' })
  await setImmediate()
  assert.equal(emitted.length, 0)

  providersStore[1].status.state = 'connected'
  service.receive({ type: 'providers.changed' })
  await setImmediate()
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].providers.find((p) => p.id === 'local-ollama').status, 'connected')

  // 10. Close stops future requests and event pushes.
  await service.close()
  emitted.length = 0
  providersStore[1].status.state = 'error'
  service.receive({ type: 'providers.changed' })
  await setImmediate()
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, ++token, { action: 'list' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-providers.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveProviders(module.ProvidersService)
  console.log('Live providers checks passed.')
}
