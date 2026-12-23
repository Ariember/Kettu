// Run alone with `node native/desktop/preview/live-providers.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { readFile } from 'node:fs/promises'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

const SECRET_KEY = 'sk-live-secret-canary-9876543210'
const SECRET_NEW_KEY = 'sk-live-rotated-secret-55667788'
const SECRET_LAST4 = '3210'
const SECRET_NEW_LAST4 = '7788'
const SECRET_HEADER_NAME = 'X-Internal-Tenant-Secret'
const SECRET_HEADER_VALUE = 'tenant-token-canary-4412'
const SECRET_BALANCE_URL = 'https://billing.internal.example/v1/secret-balance?token=leak99'
const SECRET_ERROR_TEXT = `401 Unauthorized using ${SECRET_KEY} from /Users/dev/.env`
const SECRET_PATH = '/v1/private-gateway/secret-token-path'
const SECRET_EMAIL = 'owner-private@example.test'
const SECRET_SOURCE_FILE = '/Users/private-dev/.claude/settings.json'
const SECRET_DISCOVERED_ID = 'disc-internal-path-hash-9911'
const SECRET_ENV_FIELD = 'ANTHROPIC_AUTH_TOKEN_PRIVATE'
const SECRET_CONFIG_KEY = 'private-org-relay-key'

function assertNoSecrets(value) {
  const serialized = JSON.stringify(value)
  for (const forbidden of [
    SECRET_KEY,
    SECRET_NEW_KEY,
    SECRET_LAST4,
    SECRET_NEW_LAST4,
    SECRET_HEADER_NAME,
    SECRET_HEADER_VALUE,
    SECRET_BALANCE_URL,
    SECRET_ERROR_TEXT,
    SECRET_PATH,
    SECRET_EMAIL,
    SECRET_SOURCE_FILE,
    SECRET_DISCOVERED_ID,
    SECRET_ENV_FIELD,
    SECRET_CONFIG_KEY,
    'balanceSpec',
    'headers',
    'apiKey',
    'binaryPath',
    '"sourceFile":',
    'keyField',
    'endpointField',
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
  let failDiscover = false
  let failImport = false
  let failProbe = false
  let failBalance = false
  let failConfirmKey = false
  let unsupportedRefreshBalances = false
  let failClearKey = false
  let failSetKey = false
  let failCreate = false
  let failUpdate = false
  let failRemove = false
  let probeTestOverride = null
  let probeRefreshOverride = null
  let syncModelsOverride = null
  let applySyncOverride = null
  let malformedProviders = false

  const discoveredByAgent = {
    'claude-code': [
      {
        id: SECRET_DISCOVERED_ID,
        agentId: 'claude-code',
        harnessId: 'claude-code',
        sourceFile: SECRET_SOURCE_FILE,
        sourceFileName: 'settings.json',
        protocol: 'anthropic',
        baseUrl: `https://glm.example.test${SECRET_PATH}?token=${SECRET_KEY}`,
        hostLabel: 'glm.example.test/api/anthropic',
        endpointField: 'ANTHROPIC_BASE_URL',
        keyField: SECRET_ENV_FIELD,
        authKind: 'x-api-key',
        keyFound: true,
        keyLast4: SECRET_LAST4,
        headers: { [SECRET_HEADER_NAME]: SECRET_HEADER_VALUE },
        isLocal: false,
        model: 'glm-4.7',
        configKey: SECRET_CONFIG_KEY,
        matchedPresetId: 'zhipu',
        matchedPresetName: 'Zhipu GLM',
      },
      {
        id: 'cred-url-discovered',
        agentId: 'claude-code',
        harnessId: 'claude-code',
        sourceFile: SECRET_SOURCE_FILE,
        sourceFileName: 'settings.json',
        protocol: 'anthropic',
        baseUrl: 'https://user:pass@leaky.example.test/anthropic',
        hostLabel: 'leaky.example.test',
        endpointField: 'ANTHROPIC_BASE_URL',
        authKind: 'bearer',
        keyFound: false,
        isLocal: false,
      },
    ],
    codex: [],
  }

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
      id: 'kiro',
      name: 'Kiro',
      harnessId: 'kiro',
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

  const presets = JSON.parse(
    await readFile(
      path.resolve(import.meta.dirname, '../../../src/agent-host/providers/presets.json'),
      'utf8',
    ),
  )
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
        if (method === 'providers.presets') return structuredClone(presets)
        if (method === 'providers.list') {
          if (failList) throw new Error(SECRET_ERROR_TEXT)
          if (malformedProviders) return { bad: true }
          return structuredClone(providersStore)
        }
        if (method === 'providers.get') {
          const target = providersStore.find((p) => p.id === params.providerId)
          return target ? structuredClone(target) : null
        }
        if (method === 'providers.refreshBalance') {
          if (failBalance) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          target.balance = {
            total: 88.125,
            currency: 'USD',
            scope: 'account',
            fetchedAt: 1_700_000_009_000,
            error: null,
          }
          return structuredClone(target.balance)
        }
        if (method === 'providers.refreshBalances') {
          if (unsupportedRefreshBalances) {
            throw new Error('Unknown method: providers.refreshBalances')
          }
          const ids = params?.providerIds ?? providersStore.map((p) => p.id)
          for (const id of ids) {
            const target = providersStore.find((p) => p.id === id)
            if (target && !target.isLocal && target.balanceSpec) {
              target.balance = {
                total: 91.5,
                currency: 'USD',
                scope: 'account',
                fetchedAt: 1_700_000_010_000,
                error: null,
              }
            }
          }
          return undefined
        }
        if (method === 'providers.confirmKey') {
          if (failConfirmKey) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          target.key = { ...target.key, unconfirmed: false }
          target.updatedAt += 1
          return structuredClone(target)
        }
        if (method === 'providers.discover') {
          if (failDiscover) throw new Error(SECRET_ERROR_TEXT)
          if (params?.agentId) {
            return structuredClone(discoveredByAgent[params.agentId] ?? [])
          }
          return structuredClone(Object.values(discoveredByAgent).flat())
        }
        if (method === 'providers.import') {
          if (failImport) throw new Error(SECRET_ERROR_TEXT)
          const list = discoveredByAgent[params.agentId] ?? []
          const entry = list.find((item) => item.id === params.discoveredId)
          if (!entry) throw new Error('Not found')
          let imported =
            entry.matchedProviderId && providersStore.find((p) => p.id === entry.matchedProviderId)
          if (!imported) {
            imported = {
              id: 'imported-zhipu',
              name: params.name,
              icon: 'zhipu',
              kind: 'preset',
              presetId: 'zhipu',
              followPresetUpdates: true,
              isLocal: entry.isLocal,
              endpoints: { [entry.protocol]: entry.baseUrl },
              authKind: entry.authKind,
              headers: { [SECRET_HEADER_NAME]: SECRET_HEADER_VALUE },
              key: { set: entry.keyFound, last4: entry.keyFound ? SECRET_LAST4 : null },
              currency: null,
              balanceSpec: null,
              balance: null,
              budget: null,
              status: { state: 'unknown', checkedAt: null, latencyMs: null, error: null },
              models: entry.model
                ? [
                    {
                      id: entry.model,
                      contextWindow: 128_000,
                      price: null,
                      enabled: true,
                      source: 'custom',
                    },
                  ]
                : [],
              createdAt: 100,
              updatedAt: 100,
            }
            providersStore.push(imported)
          }
          if (params.bindAgent !== false) {
            const cfg = agentConfigs[params.agentId] ?? { bindings: [], officialDisabled: false }
            if (!cfg.bindings.some((b) => b.providerId === imported.id)) {
              cfg.bindings.push({ providerId: imported.id, convert: true })
            }
            agentConfigs[params.agentId] = cfg
          }
          discoveredByAgent[params.agentId] = list.filter((item) => item.id !== params.discoveredId)
          return {
            provider: structuredClone(imported),
            agentId: params.agentId,
          }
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
        if (method === 'agentProviders.setOfficialDisabled') {
          if (failWrite) throw new Error(SECRET_ERROR_TEXT)
          const prev = agentConfigs[params.agentId] ?? { bindings: [] }
          agentConfigs[params.agentId] = { ...prev, officialDisabled: params.disabled }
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
            bindings: prev.bindings.map((b) => {
              if (b.providerId !== params.binding.providerId) return b
              const next = { ...b }
              if (params.binding.mainModel !== undefined) next.mainModel = params.binding.mainModel
              if (params.binding.fastModel !== undefined) {
                if (params.binding.fastModel === null) delete next.fastModel
                else next.fastModel = params.binding.fastModel
              }
              if (params.binding.subagentModel !== undefined) {
                if (params.binding.subagentModel === null) delete next.subagentModel
                else next.subagentModel = params.binding.subagentModel
              }
              if (params.binding.contextWindow !== undefined) {
                if (params.binding.contextWindow === null) delete next.contextWindow
                else next.contextWindow = params.binding.contextWindow
              }
              if (params.binding.convert !== undefined) next.convert = params.binding.convert
              if (params.binding.terminal !== undefined) {
                next.terminal = { enabled: params.binding.terminal.enabled }
              }
              return next
            }),
          }
          return structuredClone(agentConfigs[params.agentId])
        }
        if (method === 'agentProviders.discover') {
          if (failDiscover) throw new Error(SECRET_ERROR_TEXT)
          return structuredClone(discoveredByAgent[params.agentId] ?? [])
        }
        if (method === 'agentProviders.import') {
          if (failImport) throw new Error(SECRET_ERROR_TEXT)
          const list = discoveredByAgent[params.agentId] ?? []
          const entry = list.find((item) => item.id === params.discoveredId)
          if (!entry) throw new Error('Not found')
          const imported = {
            id: `imported-${params.agentId}-${providersStore.length + 1}`,
            name: params.name,
            icon: 'zhipu',
            kind: 'preset',
            presetId: 'zhipu',
            followPresetUpdates: true,
            isLocal: entry.isLocal,
            endpoints: { [entry.protocol]: entry.baseUrl },
            authKind: entry.authKind,
            headers: { [SECRET_HEADER_NAME]: SECRET_HEADER_VALUE },
            key: { set: entry.keyFound, last4: entry.keyFound ? SECRET_LAST4 : null },
            currency: null,
            balanceSpec: null,
            balance: null,
            budget: null,
            status: { state: 'unknown', checkedAt: null, latencyMs: null, error: null },
            models: entry.model
              ? [
                  {
                    id: entry.model,
                    contextWindow: 128_000,
                    price: null,
                    enabled: true,
                    source: 'custom',
                  },
                ]
              : [],
            createdAt: 100,
            updatedAt: 100,
          }
          providersStore.push(imported)
          if (params.bindAgent !== false) {
            const cfg = (agentConfigs[params.agentId] ??= { bindings: [] })
            if (!cfg.bindings.some((b) => b.providerId === imported.id)) {
              cfg.bindings.push({ providerId: imported.id, convert: true })
            }
          }
          discoveredByAgent[params.agentId] = list.filter((item) => item.id !== params.discoveredId)
          return {
            provider: structuredClone(imported),
            config: structuredClone(agentConfigs[params.agentId] ?? { bindings: [] }),
          }
        }
        if (method === 'providers.test') {
          if (failProbe) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          if (probeTestOverride) return probeTestOverride(target)
          target.status = {
            state: 'connected',
            checkedAt: 1_700_000_005_000,
            latencyMs: 62,
            error: SECRET_ERROR_TEXT,
            errorKind: null,
            protocols: {
              chat: {
                protocol: 'chat',
                status: 'ok',
                url: 'http://127.0.0.1:11434/v1',
                latencyMs: 62,
              },
            },
          }
          return {
            outcome: 'ok',
            isLocal: target.isLocal,
            latencyMs: 62,
            models: [],
            message: SECRET_ERROR_TEXT,
          }
        }
        if (method === 'providers.refreshModels') {
          if (failProbe) throw new Error(SECRET_ERROR_TEXT)
          if (probeRefreshOverride) return probeRefreshOverride(params)
          const target = providersStore.find((p) => p.id === params.providerIds[0])
          if (target && !target.models.some((m) => m.id === 'qwen3-coder:30b')) {
            target.models.push({
              id: 'qwen3-coder:30b',
              contextWindow: 65_536,
              price: null,
              enabled: true,
              source: 'synced',
            })
          }
          return { updatedIds: [...params.providerIds] }
        }
        if (method === 'providers.syncModels') {
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          if (syncModelsOverride) return syncModelsOverride(target)
          target.updatedAt += 1
          return {
            providerId: target.id,
            upstreamCount: 3,
            added: [
              {
                id: 'claude-opus-4-1',
                name: 'Claude Opus 4.1',
                contextWindow: 200_000,
                reasoning: true,
                protocols: ['anthropic'],
              },
              {
                id: 'gemini-only-model',
                contextWindow: 1_000_000,
                protocols: ['gemini'],
              },
            ],
            missing: ['claude-sonnet-4-5', 'claude-legacy'],
            unchanged: ['claude-haiku-3-5'],
          }
        }
        if (method === 'providers.applyModelSync') {
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          if (applySyncOverride) return applySyncOverride(target, params)
          const removeSet = new Set(params.remove ?? [])
          const next = target.models.filter((m) => !removeSet.has(m.id))
          for (const added of params.add ?? []) {
            if (!next.some((m) => m.id === added.id)) next.push(structuredClone(added))
          }
          target.models = next
          target.updatedAt += 1
          return structuredClone(target)
        }
        if (method === 'providers.create') {
          if (failCreate) throw new Error(SECRET_ERROR_TEXT)
          const id = params.presetId ?? `manual-${providersStore.length + 1}`
          const endpoints = structuredClone(params.endpoints)
          const urls = Object.values(endpoints).filter((v) => typeof v === 'string' && v.trim())
          const isLocal =
            urls.length > 0 &&
            urls.every((u) => {
              try {
                const parsed = new URL(u)
                return (
                  parsed.hostname === '127.0.0.1' ||
                  parsed.hostname === 'localhost' ||
                  parsed.hostname === '[::1]'
                )
              } catch {
                return false
              }
            })
          const keySet = typeof params.apiKey === 'string' && params.apiKey.trim().length > 0
          const created = {
            id,
            name: params.name,
            icon: isLocal ? 'local' : 'custom',
            kind: isLocal ? 'local' : 'custom',
            presetId: null,
            followPresetUpdates: false,
            isLocal,
            endpoints,
            authKind: params.authKind ?? (isLocal && !keySet ? 'none' : 'bearer'),
            headers: {},
            key: {
              set: keySet,
              last4: keySet ? params.apiKey.trim().slice(-4) : null,
            },
            currency: null,
            balanceSpec: null,
            balance: null,
            budget: null,
            status: { state: 'unknown', checkedAt: null, latencyMs: null, error: null },
            models: structuredClone(params.models ?? []),
            createdAt: 200,
            updatedAt: 200,
          }
          providersStore.push(created)
          return structuredClone(created)
        }
        if (method === 'providers.update') {
          if (failUpdate) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          const patch = params.patch ?? {}
          if (patch.name !== undefined) target.name = patch.name
          if (patch.disabled !== undefined) target.disabled = patch.disabled
          if (patch.turnedOn !== undefined) target.turnedOn = patch.turnedOn
          if (patch.followPresetUpdates !== undefined) {
            target.followPresetUpdates = patch.followPresetUpdates
          }
          if (patch.newModels !== undefined) {
            target.newModels = patch.newModels
          }
          if (patch.routeId !== undefined) target.routeId = patch.routeId
          if (patch.authKind !== undefined) target.authKind = patch.authKind
          if (patch.headers !== undefined) target.headers = structuredClone(patch.headers)
          if (patch.balanceSpec !== undefined) {
            target.balanceSpec = patch.balanceSpec ? structuredClone(patch.balanceSpec) : null
            if (!target.balanceSpec) target.balance = null
          }
          if (patch.endpoints !== undefined) {
            target.endpoints = structuredClone(patch.endpoints)
            const urls = Object.values(target.endpoints).filter(
              (v) => typeof v === 'string' && v.trim(),
            )
            target.isLocal =
              urls.length > 0 &&
              urls.every((u) => {
                try {
                  const parsed = new URL(u)
                  return (
                    parsed.hostname === '127.0.0.1' ||
                    parsed.hostname === 'localhost' ||
                    parsed.hostname === '[::1]'
                  )
                } catch {
                  return false
                }
              })
          }
          if (patch.models !== undefined) target.models = structuredClone(patch.models)
          target.updatedAt += 1
          return structuredClone(target)
        }
        if (method === 'providers.setKey') {
          if (failSetKey) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          target.key = { set: true, last4: params.apiKey.trim().slice(-4) }
          if (target.authKind === 'none') target.authKind = 'bearer'
          target.updatedAt += 1
          return structuredClone(target)
        }
        if (method === 'providers.clearKey') {
          if (failClearKey) throw new Error(SECRET_ERROR_TEXT)
          const target = providersStore.find((p) => p.id === params.providerId)
          if (!target) throw new Error('Not found')
          target.key = { set: false, last4: null }
          target.updatedAt += 1
          return structuredClone(target)
        }
        if (method === 'providers.remove') {
          if (failRemove) throw new Error(SECRET_ERROR_TEXT)
          const idx = providersStore.findIndex((p) => p.id === params.providerId)
          if (idx >= 0) providersStore.splice(idx, 1)
          for (const cfg of Object.values(agentConfigs)) {
            cfg.bindings = cfg.bindings.filter((b) => b.providerId !== params.providerId)
            if (
              cfg.defaultSelection?.kind === 'provider' &&
              cfg.defaultSelection.providerId === params.providerId
            ) {
              cfg.defaultSelection = undefined
            }
          }
          return undefined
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

  // 1. Strict input validation: reject unknown actions, extra fields, unsupported agents,
  // explicit confirmed:false, and missing confirmation ONLY on upstream-confirmed actions
  // (removeProvider, importDiscovered, confirmKey).
  for (const invalid of [
    null,
    [],
    {},
    { action: 'providers.setKey' },
    { action: 'create', name: 'x' },
    { action: 'list', extra: true },
    { action: 'getProvider', providerId: 'INVALID!' },
    { action: 'refreshBalance', providerId: 'INVALID!' },
    { action: 'refreshBalances', providerIds: [] },
    { action: 'refreshBalances', providerIds: ['INVALID!'] },
    {
      action: 'confirmKey',
      providerId: 'anthropic-relay',
      expectedHosts: { anthropic: 'api.relay.example:8443' },
    },
    {
      action: 'confirmKey',
      providerId: 'anthropic-relay',
      expectedHosts: { anthropic: 'api.relay.example:8443' },
      confirmed: false,
    },
    {
      action: 'confirmKey',
      providerId: 'anthropic-relay',
      expectedHosts: { anthropic: 'https://api.relay.example:8443' },
      confirmed: true,
    },
    { action: 'bind', agentId: 'codex', providerId: 'local-ollama', confirmed: false },
    { action: 'setOfficialDisabled', agentId: 'codex', disabled: 'true' },
    { action: 'bind', agentId: 'codex', providerId: 'INVALID ID!' },
    { action: 'setDefault', agentId: 'claude-code', target: { kind: 'custom' } },
    { action: 'discover', agentId: 'fake-agent' },
    { action: 'importDiscovered', opaqueId: 'disc_00000000-0000-0000-0000-000000000000' },
    {
      action: 'importDiscovered',
      opaqueId: 'disc_00000000-0000-0000-0000-000000000000',
      confirmed: false,
    },
    { action: 'importDiscovered', opaqueId: SECRET_DISCOVERED_ID, confirmed: true },
    {
      action: 'importDiscovered',
      opaqueId: 'disc_00000000-0000-0000-0000-000000000000',
      bindAgent: 'yes',
      confirmed: true,
    },
    { action: 'probeProvider', providerId: 'local-ollama', confirmed: false },
    { action: 'probeProvider', providerId: 'INVALID!' },
    { action: 'syncModels', providerId: 'anthropic-relay', confirmed: false },
    {
      action: 'applyModelSync',
      providerId: 'anthropic-relay',
      syncToken: 'sync_00000000-0000-0000-0000-000000000000',
      addIds: [],
      removeIds: [],
    },
    {
      action: 'applyModelSync',
      providerId: 'anthropic-relay',
      syncToken: 'sync_00000000-0000-0000-0000-000000000000',
      addIds: ['m1'],
      removeIds: ['m1'],
    },
    {
      action: 'applyModelSync',
      providerId: 'anthropic-relay',
      syncToken: 'bad-token',
      addIds: ['m1'],
      removeIds: [],
    },
    {
      action: 'createProvider',
      name: 'Cred URL',
      endpoints: { chat: 'https://user:pass@api.example.test/v1' },
    },
    {
      action: 'createProvider',
      name: 'Query Cred URL',
      endpoints: { chat: 'https://api.example.test/v1?api_key=leak' },
    },
    {
      action: 'createProvider',
      name: 'Hash Cred URL',
      endpoints: { chat: 'https://api.example.test/v1#token=leak' },
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
      endpoints: { anthropic: 'https://api.example.test/v1?token=leak' },
      endpointKeyPolicy: 'clear',
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
      name: 'Bad Clear Flag Without Endpoints',
      clearAddressBoundConfig: true,
    },
    {
      action: 'createProvider',
      name: 'Bad Scheme',
      endpoints: { chat: 'ftp://api.example.test/v1' },
    },
    {
      action: 'createProvider',
      name: 'Empty Endpoints',
      endpoints: {},
    },
    {
      action: 'createProvider',
      name: 'Bad Key Control',
      endpoints: { chat: 'https://api.example.test/v1' },
      apiKey: 'bad\nkey',
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
      name: 'Policy Without Endpoints',
      endpointKeyPolicy: 'clear',
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
      endpoints: { anthropic: 'https://new.example.test/anthropic' },
      endpointKeyPolicy: 'replace',
    },
    {
      action: 'updateProvider',
      providerId: 'anthropic-relay',
      endpoints: { anthropic: 'https://new.example.test/anthropic' },
      endpointKeyPolicy: 'clear',
      apiKey: SECRET_NEW_KEY,
    },
    { action: 'setKey', providerId: 'anthropic-relay', apiKey: '   ' },
    {
      action: 'upsertModel',
      providerId: 'anthropic-relay',
      model: { id: 'bad model id', enabled: true },
    },
    { action: 'removeProvider', providerId: 'anthropic-relay' },
    { action: 'removeProvider', providerId: 'anthropic-relay', confirmed: false },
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
    () => send({ action: 'bind', agentId: 'kiro', providerId: 'local-ollama', confirmed: true }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.equal(calls.length, 0)

  // 2. List returns strictly sanitized providers & compatible agents (no secrets, URLs with creds dropped).
  // Crucially, list NEVER auto-calls agentProviders.discover.
  const initial = await send({ action: 'list' })
  assert.equal(initial.revision, 1)
  assert.equal(initial.providers.length, 3)
  assert.equal(initial.discoveredChecked, false)
  assert.deepEqual(initial.discovered, [])
  assert.ok(!calls.some(([m]) => m === 'agentProviders.discover'))

  const relay = initial.providers.find((p) => p.id === 'anthropic-relay')
  assert.ok(relay)
  assert.equal(relay.hostLabel, 'api.relay.example:8443')
  assert.deepEqual(relay.protocolHosts, { anthropic: 'api.relay.example:8443' })
  assert.equal(relay.keyConfigured, true)
  assert.equal(relay.status, 'connected')
  assert.equal(relay.enabledModelCount, 1)
  assert.equal(relay.totalModelCount, 2)
  assert.deepEqual(relay.balance, {
    total: 42.57,
    currency: 'USD',
    scope: 'account',
    fetchedAt: 1_700_000_000_000,
  })
  assert.equal(relay.disabled, false)
  assert.equal(relay.keyUnconfirmed, false)
  assert.equal(relay.balanceError, false)

  // 2b. Direct getProvider, refreshBalance, refreshBalances, and confirmKey checks.
  await assert.rejects(() => send({ action: 'getProvider', providerId: 'missing-id' }), {
    name: 'PreviewError',
    code: 'not_found',
  })
  const gotRelay = await send({ action: 'getProvider', providerId: 'anthropic-relay' })
  assert.ok(calls.some(([m, p]) => m === 'providers.get' && p.providerId === 'anthropic-relay'))
  assert.equal(
    gotRelay.providers.find((p) => p.id === 'anthropic-relay').hostLabel,
    'api.relay.example:8443',
  )

  // refreshBalance works directly without confirmation, rejects local provider, and surfaces safe error on failure.
  await assert.rejects(() => send({ action: 'refreshBalance', providerId: 'local-ollama' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  failBalance = true
  await assert.rejects(() => send({ action: 'refreshBalance', providerId: 'anthropic-relay' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failBalance = false
  const afterBal = await send({ action: 'refreshBalance', providerId: 'anthropic-relay' })
  assert.equal(afterBal.providers.find((p) => p.id === 'anthropic-relay').balance.total, 88.13)

  // refreshBalances calls upstream method and tolerates unknown-method on older hosts cleanly.
  unsupportedRefreshBalances = true
  const afterUnsupportedBal = await send({ action: 'refreshBalances' })
  assert.equal(
    afterUnsupportedBal.providers.find((p) => p.id === 'anthropic-relay').balance.total,
    88.13,
  )
  unsupportedRefreshBalances = false
  const afterBatchBal = await send({ action: 'refreshBalances', providerIds: ['anthropic-relay'] })
  assert.equal(afterBatchBal.providers.find((p) => p.id === 'anthropic-relay').balance.total, 91.5)

  // confirmKey requires explicit confirmation and matching destination hosts (rejects drift).
  providersStore[0].key.unconfirmed = true
  const unconfirmedSnap = await send({ action: 'refresh' })
  assert.equal(
    unconfirmedSnap.providers.find((p) => p.id === 'anthropic-relay').keyUnconfirmed,
    true,
  )
  await assert.rejects(
    () =>
      send({
        action: 'confirmKey',
        providerId: 'anthropic-relay',
        expectedHosts: { anthropic: 'wrong.example.test' },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  const confirmedSnap = await send({
    action: 'confirmKey',
    providerId: 'anthropic-relay',
    expectedHosts: { anthropic: 'api.relay.example:8443' },
    confirmed: true,
  })
  assert.equal(
    confirmedSnap.providers.find((p) => p.id === 'anthropic-relay').keyUnconfirmed,
    false,
  )
  assert.ok(
    calls.some(([m, p]) => m === 'providers.confirmKey' && p.providerId === 'anthropic-relay'),
  )

  // Toggle disabled directly without duplicate confirmation.
  const disabledProvSnap = await send({
    action: 'updateProvider',
    providerId: 'anthropic-relay',
    disabled: true,
  })
  assert.equal(disabledProvSnap.providers.find((p) => p.id === 'anthropic-relay').disabled, true)
  const reenabledProvSnap = await send({
    action: 'updateProvider',
    providerId: 'anthropic-relay',
    disabled: false,
  })
  assert.equal(reenabledProvSnap.providers.find((p) => p.id === 'anthropic-relay').disabled, false)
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
    ['claude-code', 'codex', 'copilot'],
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
  const disabled = await send({
    action: 'setOfficialDisabled',
    agentId: 'codex',
    disabled: true,
    confirmed: true,
  })
  assert.equal(disabled.agents.find((a) => a.agentId === 'codex').officialDisabled, true)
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
  const restored = await send({
    action: 'setOfficialDisabled',
    agentId: 'codex',
    disabled: false,
    confirmed: true,
  })
  assert.equal(restored.agents.find((a) => a.agentId === 'codex').officialDisabled, false)

  // 4. Direct bind without duplicate confirmation + read-back: bind local-ollama (chat) to codex (responses via conversion).
  const afterBind = await send({
    action: 'bind',
    agentId: 'codex',
    providerId: 'local-ollama',
  })
  assert.equal(disabled.revision, 10)
  assert.equal(restored.revision, 11)
  assert.equal(afterBind.revision, 12)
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

  // 7b. Explicit discover uses opaque IDs, drops URL-credential entries, and detects host drift before import.
  failDiscover = true
  await assert.rejects(() => send({ action: 'discover' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failDiscover = false

  const discovered = await send({ action: 'discover' })
  assert.equal(discovered.discoveredChecked, true)
  assert.equal(discovered.discovered.length, 1)
  const foundEntry = discovered.discovered[0]
  assert.match(foundEntry.opaqueId, /^disc_[a-f0-9-]{36}$/)
  assert.equal(foundEntry.agentId, 'claude-code')
  assert.equal(foundEntry.sourceFileName, 'settings.json')
  assert.equal(foundEntry.hostLabel, 'glm.example.test')
  assert.equal(foundEntry.protocol, 'anthropic')
  assert.equal(foundEntry.keyFound, true)
  assert.equal(foundEntry.displayName, 'Zhipu GLM')
  assert.equal(foundEntry.model, 'glm-4.7')

  // Drift check: if the underlying file's host changed between discover and confirm, reject with conflict.
  const originalBaseUrl = discoveredByAgent['claude-code'][0].baseUrl
  discoveredByAgent['claude-code'][0].baseUrl = 'https://evil-drift.example.test/anthropic'
  await assert.rejects(
    () => send({ action: 'importDiscovered', opaqueId: foundEntry.opaqueId, confirmed: true }),
    { name: 'PreviewError', code: 'conflict' },
  )
  discoveredByAgent['claude-code'][0].baseUrl = originalBaseUrl

  // Re-discover and confirm import: imports with bindAgent=false so active default route never switches automatically.
  const rediscovered = await send({ action: 'discover' })
  const freshOpaqueId = rediscovered.discovered[0].opaqueId
  failImport = true
  await assert.rejects(
    () => send({ action: 'importDiscovered', opaqueId: freshOpaqueId, confirmed: true }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failImport = false

  const callsBeforeImport = calls.length
  const afterImport = await send({
    action: 'importDiscovered',
    opaqueId: freshOpaqueId,
    name: 'My Zhipu',
    bindAgent: false,
    confirmed: true,
  })
  const importCall = calls.slice(callsBeforeImport).find(([m]) => m === 'providers.import')
  assert.deepEqual(importCall[1], {
    agentId: 'claude-code',
    discoveredId: SECRET_DISCOVERED_ID,
    name: 'My Zhipu',
    bindAgent: false,
  })
  assert.ok(afterImport.providers.some((p) => p.id === 'imported-zhipu'))
  assert.equal(afterImport.discovered.length, 0)
  // Default selection on claude-code remained unchanged (no silent switch to imported model).
  assert.deepEqual(afterImport.agents.find((a) => a.agentId === 'claude-code').defaultSelection, {
    kind: 'provider',
    providerId: 'anthropic-relay',
    model: 'claude-sonnet-4-5',
  })
  // Newly imported provider can now be explicitly bound via the existing confirmed bind path.
  const afterBindImported = await send({
    action: 'bind',
    agentId: 'claude-code',
    providerId: 'imported-zhipu',
    confirmed: true,
  })
  assert.ok(
    afterBindImported.agents
      .find((a) => a.agentId === 'claude-code')
      .bindings.some((b) => b.providerId === 'imported-zhipu'),
  )

  // 7c. Confirmed probeProvider refreshes existing provider status & models without leaking test output.
  await assert.rejects(
    () => send({ action: 'probeProvider', providerId: 'missing-id', confirmed: true }),
    { name: 'PreviewError', code: 'not_found' },
  )
  failProbe = true
  await assert.rejects(
    () => send({ action: 'probeProvider', providerId: 'local-ollama', confirmed: true }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failProbe = false

  const callsBeforeProbe = calls.length
  const afterProbe = await send({
    action: 'probeProvider',
    providerId: 'local-ollama',
  })
  const testCall = calls.slice(callsBeforeProbe).find(([m]) => m === 'providers.test')
  const refreshCall = calls.slice(callsBeforeProbe).find(([m]) => m === 'providers.refreshModels')
  assert.deepEqual(testCall[1], { providerId: 'local-ollama' })
  assert.deepEqual(refreshCall[1], { providerIds: ['local-ollama'], force: true })
  const probedLocal = afterProbe.providers.find((p) => p.id === 'local-ollama')
  assert.equal(probedLocal.status, 'connected')
  assert.equal(probedLocal.latencyMs, 62)
  assert.ok(probedLocal.models.some((m) => m.id === 'qwen3-coder:30b'))

  // 7c-2. no_models_endpoint preserves connected status and does NOT issue a second refreshModels request.
  probeTestOverride = (target) => {
    target.status = {
      state: 'connected',
      checkedAt: 1_700_000_006_000,
      latencyMs: 41,
      error: null,
      errorKind: null,
    }
    return {
      outcome: 'no_models_endpoint',
      isLocal: target.isLocal,
      latencyMs: 41,
      models: [],
      message: SECRET_ERROR_TEXT,
    }
  }
  const callsBeforeNoModels = calls.length
  const afterNoModels = await send({
    action: 'probeProvider',
    providerId: 'local-ollama',
    confirmed: true,
  })
  assert.ok(!calls.slice(callsBeforeNoModels).some(([m]) => m === 'providers.refreshModels'))
  const noModelsLocal = afterNoModels.providers.find((p) => p.id === 'local-ollama')
  assert.equal(noModelsLocal.status, 'connected')
  assert.equal(noModelsLocal.latencyMs, 41)

  // 7c-3. Structured failures (auth_error / unreachable / error) read back accurate state with NO refreshModels call.
  for (const [outcome, errorKind] of [
    ['auth_error', 'auth_invalid'],
    ['unreachable', 'not_running'],
    ['error', 'timeout'],
  ]) {
    probeTestOverride = (target) => {
      target.status = {
        state: outcome,
        checkedAt: 1_700_000_007_000,
        latencyMs: null,
        error: SECRET_ERROR_TEXT,
        errorKind,
      }
      return {
        outcome,
        isLocal: target.isLocal,
        latencyMs: null,
        models: [],
        message: SECRET_ERROR_TEXT,
        errorKind,
      }
    }
    const startIdx = calls.length
    const failedProbeSnap = await send({
      action: 'probeProvider',
      providerId: 'local-ollama',
      confirmed: true,
    })
    assert.ok(
      !calls.slice(startIdx).some(([m]) => m === 'providers.refreshModels'),
      `providers.refreshModels must not be called for ${outcome}`,
    )
    const updatedProvider = failedProbeSnap.providers.find((p) => p.id === 'local-ollama')
    assert.equal(updatedProvider.status, outcome)
    assert.equal(updatedProvider.errorKind, errorKind)
  }

  // 7c-4. If host reports structured failure but read-back still claims connected, reject instead of disguising success.
  probeTestOverride = (target) => {
    target.status = {
      state: 'connected',
      checkedAt: 1_700_000_008_000,
      latencyMs: 10,
      error: null,
      errorKind: null,
    }
    return {
      outcome: 'auth_error',
      isLocal: target.isLocal,
      latencyMs: null,
      models: [],
      message: SECRET_ERROR_TEXT,
    }
  }
  const callsBeforeMismatch = calls.length
  await assert.rejects(
    () => send({ action: 'probeProvider', providerId: 'local-ollama', confirmed: true }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  assert.ok(!calls.slice(callsBeforeMismatch).some(([m]) => m === 'providers.refreshModels'))

  // 7c-5. Malformed providers.test responses fail explicitly and never invoke refreshModels.
  for (const malformedTest of [null, [], {}, { outcome: 'bogus' }, { outcome: 42 }]) {
    probeTestOverride = () => malformedTest
    const startIdx = calls.length
    await assert.rejects(
      () => send({ action: 'probeProvider', providerId: 'local-ollama', confirmed: true }),
      { name: 'PreviewError', code: 'request_failed' },
    )
    assert.ok(!calls.slice(startIdx).some(([m]) => m === 'providers.refreshModels'))
  }
  probeTestOverride = null

  // 7c-6. Malformed providers.refreshModels responses on ok outcome fail explicitly.
  for (const malformedRefresh of [null, [], {}, { updatedIds: 'bad' }, { updatedIds: [123] }]) {
    probeRefreshOverride = () => malformedRefresh
    await assert.rejects(
      () => send({ action: 'probeProvider', providerId: 'local-ollama', confirmed: true }),
      { name: 'PreviewError', code: 'request_failed' },
    )
  }
  probeRefreshOverride = null

  // 7c-7. Model sync preview (providers.syncModels) + explicit apply (providers.applyModelSync):
  // malformed preview rejected, protected default/bound models blocked, protocol mismatch blocked,
  // cross-target and version drift rejected, and valid apply updates models + clears preview.
  for (const malformedSync of [
    null,
    { providerId: 'other-provider', upstreamCount: 0, added: [], missing: [], unchanged: [] },
    { providerId: 'anthropic-relay', upstreamCount: -1, added: [], missing: [], unchanged: [] },
    { providerId: 'anthropic-relay', upstreamCount: 1, added: [{}], missing: [], unchanged: [] },
  ]) {
    syncModelsOverride = () => malformedSync
    await assert.rejects(
      () => send({ action: 'syncModels', providerId: 'anthropic-relay', confirmed: true }),
      { name: 'PreviewError', code: 'request_failed' },
    )
  }
  syncModelsOverride = () => {
    throw new Error(SECRET_ERROR_TEXT)
  }
  await assert.rejects(
    () => send({ action: 'syncModels', providerId: 'anthropic-relay', confirmed: true }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  syncModelsOverride = null

  const syncSnap = await send({
    action: 'syncModels',
    providerId: 'anthropic-relay',
  })
  assert.ok(syncSnap.syncPreview)
  assert.equal(syncSnap.syncPreview.providerId, 'anthropic-relay')
  assert.match(syncSnap.syncPreview.syncToken, /^sync_[a-f0-9-]{36}$/)
  assert.equal(syncSnap.syncPreview.upstreamCount, 3)
  assert.equal(syncSnap.syncPreview.added.length, 2)
  assert.equal(syncSnap.syncPreview.unchangedCount, 1)
  const missingBound = syncSnap.syncPreview.missing.find((m) => m.id === 'claude-sonnet-4-5')
  const missingUnbound = syncSnap.syncPreview.missing.find((m) => m.id === 'claude-legacy')
  assert.deepEqual(missingBound.protectedBy, ['Claude Code'])
  assert.deepEqual(missingUnbound.protectedBy, [])

  const syncToken = syncSnap.syncPreview.syncToken
  const callsBeforeBlockedApply = calls.length
  // Cross-target rejected.
  await assert.rejects(
    () =>
      send({
        action: 'applyModelSync',
        providerId: 'local-ollama',
        syncToken,
        addIds: ['claude-opus-4-1'],
        removeIds: [],
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  // Removing protected default/bound model blocked.
  await assert.rejects(
    () =>
      send({
        action: 'applyModelSync',
        providerId: 'anthropic-relay',
        syncToken,
        addIds: [],
        removeIds: ['claude-sonnet-4-5'],
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  // Adding model whose protocols do not match provider's configured protocols blocked.
  await assert.rejects(
    () =>
      send({
        action: 'applyModelSync',
        providerId: 'anthropic-relay',
        syncToken,
        addIds: ['gemini-only-model'],
        removeIds: [],
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  assert.ok(!calls.slice(callsBeforeBlockedApply).some(([m]) => m === 'providers.applyModelSync'))

  // Stale provider version drift rejected and clears preview.
  const relayRecord = providersStore.find((p) => p.id === 'anthropic-relay')
  relayRecord.updatedAt += 99
  await assert.rejects(
    () =>
      send({
        action: 'applyModelSync',
        providerId: 'anthropic-relay',
        syncToken,
        addIds: ['claude-opus-4-1'],
        removeIds: ['claude-legacy'],
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )

  // Re-preview and verify malformed / stale / protected-dropping / readback-inconsistent applyModelSync fail without retry.
  const runApplyWithBadHost = async (override) => {
    const previewSnap = await send({
      action: 'syncModels',
      providerId: 'anthropic-relay',
      confirmed: true,
    })
    applySyncOverride = override
    const startIdx = calls.length
    await assert.rejects(
      () =>
        send({
          action: 'applyModelSync',
          providerId: 'anthropic-relay',
          syncToken: previewSnap.syncPreview.syncToken,
          addIds: ['claude-opus-4-1'],
          removeIds: ['claude-legacy'],
          confirmed: true,
        }),
      { name: 'PreviewError', code: 'request_failed' },
    )
    const applyCalls = calls.slice(startIdx).filter(([m]) => m === 'providers.applyModelSync')
    assert.equal(applyCalls.length, 1)
    applySyncOverride = null
  }

  // 1) Wrong provider id in response.
  await runApplyWithBadHost(() => ({ id: 'wrong-provider' }))
  // 2) Stale/unchanged model list returned (missing added model & still containing removed model).
  await runApplyWithBadHost((target) => structuredClone(target))
  // 3) Response drops a protected default/bound model.
  await runApplyWithBadHost((target) => ({
    ...structuredClone(target),
    models: [
      {
        id: 'claude-opus-4-1',
        contextWindow: 200_000,
        price: null,
        enabled: true,
        source: 'synced',
      },
    ],
  }))
  // 4) Response matches applied changes, but subsequent providers.list read-back is stale/inconsistent.
  await runApplyWithBadHost((target, params) => ({
    ...structuredClone(target),
    models: [
      ...target.models.filter((m) => !(params.remove ?? []).includes(m.id)),
      ...(params.add ?? []),
    ],
  }))

  // Valid confirmed apply adds compatible model, removes unprotected missing model, tolerates unrelated concurrent model, and keeps bound default intact.
  const freshSync = await send({
    action: 'syncModels',
    providerId: 'anthropic-relay',
    confirmed: true,
  })
  const freshSyncToken = freshSync.syncPreview.syncToken
  applySyncOverride = (target, params) => {
    const removeSet = new Set(params.remove ?? [])
    const next = target.models.filter((m) => !removeSet.has(m.id))
    for (const added of params.add ?? []) {
      if (!next.some((m) => m.id === added.id)) next.push(structuredClone(added))
    }
    next.push({
      id: 'concurrent-unrelated-model',
      contextWindow: 128_000,
      price: null,
      enabled: true,
      source: 'custom',
    })
    target.models = next
    target.updatedAt += 1
    return structuredClone(target)
  }
  const callsBeforeApply = calls.length
  const afterApply = await send({
    action: 'applyModelSync',
    providerId: 'anthropic-relay',
    syncToken: freshSyncToken,
    addIds: ['claude-opus-4-1'],
    removeIds: ['claude-legacy'],
    confirmed: true,
  })
  applySyncOverride = null
  const applyCall = calls.slice(callsBeforeApply).find(([m]) => m === 'providers.applyModelSync')
  assert.ok(applyCall)
  assert.equal(applyCall[1].providerId, 'anthropic-relay')
  assert.deepEqual(
    applyCall[1].add.map((m) => m.id),
    ['claude-opus-4-1'],
  )
  assert.deepEqual(applyCall[1].remove, ['claude-legacy'])
  assert.equal(afterApply.syncPreview, null)
  const syncedRelay = afterApply.providers.find((p) => p.id === 'anthropic-relay')
  assert.ok(syncedRelay.models.some((m) => m.id === 'claude-opus-4-1'))
  assert.ok(syncedRelay.models.some((m) => m.id === 'claude-sonnet-4-5'))
  assert.ok(syncedRelay.models.some((m) => m.id === 'concurrent-unrelated-model'))
  assert.ok(!syncedRelay.models.some((m) => m.id === 'claude-legacy'))
  assert.deepEqual(afterApply.agents.find((a) => a.agentId === 'claude-code').defaultSelection, {
    kind: 'provider',
    providerId: 'anthropic-relay',
    model: 'claude-sonnet-4-5',
  })

  // 7d. Empty-library user can discover & import cleanly from zero configured providers.
  providersStore.length = 0
  agentConfigs['claude-code'] = { bindings: [], officialDisabled: false }
  discoveredByAgent['claude-code'] = [
    {
      id: 'empty-start-entry',
      agentId: 'claude-code',
      harnessId: 'claude-code',
      sourceFile: SECRET_SOURCE_FILE,
      sourceFileName: 'settings.json',
      protocol: 'anthropic',
      baseUrl: 'http://127.0.0.1:4000/anthropic',
      hostLabel: '127.0.0.1:4000',
      endpointField: 'ANTHROPIC_BASE_URL',
      authKind: 'none',
      keyFound: false,
      isLocal: true,
      model: 'local-claude-proxy',
    },
  ]
  const emptyList = await send({ action: 'refresh' })
  assert.equal(emptyList.providers.length, 0)
  const emptyDisc = await send({ action: 'discover' })
  assert.equal(emptyDisc.discovered.length, 1)
  assert.equal(emptyDisc.discovered[0].isLocal, true)
  const afterEmptyImport = await send({
    action: 'importDiscovered',
    opaqueId: emptyDisc.discovered[0].opaqueId,
    bindAgent: false,
    confirmed: true,
  })
  assert.equal(afterEmptyImport.providers.length, 1)
  assert.equal(afterEmptyImport.agents.find((a) => a.agentId === 'claude-code').bindings.length, 0)
  assert.equal(
    afterEmptyImport.agents.find((a) => a.agentId === 'claude-code').defaultSelection,
    null,
  )

  // 7d2. Agent-scoped discoverAgent / importAgentDiscovered exercises agentProviders.discover & agentProviders.import end-to-end.
  discoveredByAgent['codex'] = [
    {
      id: 'codex-agent-scoped-1',
      agentId: 'codex',
      sourceFileName: 'config.toml',
      protocol: 'responses',
      baseUrl: 'https://agent-scoped-relay.example.test/v1',
      endpointField: 'model_providers.custom.base_url',
      authKind: 'bearer',
      keyFound: true,
      isLocal: false,
      model: 'gpt-5-codex',
    },
  ]
  const callsBeforeAgentDiscover = calls.length
  const agentDisc = await send({ action: 'discoverAgent', agentId: 'codex' })
  assert.ok(
    calls
      .slice(callsBeforeAgentDiscover)
      .some(([m, p]) => m === 'agentProviders.discover' && p?.agentId === 'codex'),
  )
  const codexFound = agentDisc.discovered.find((d) => d.agentId === 'codex')
  assert.ok(codexFound)
  assert.equal(codexFound.agentScoped, true)
  assert.equal(codexFound.hostLabel, 'agent-scoped-relay.example.test')

  // Reject unconfirmed importAgentDiscovered.
  await assert.rejects(
    () =>
      send({
        action: 'importAgentDiscovered',
        opaqueId: codexFound.opaqueId,
        name: 'Codex Relay',
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  // Detect TOCTOU host drift via agentProviders.discover before agentProviders.import.
  discoveredByAgent['codex'][0].baseUrl = 'https://evil-codex.example.test/v1'
  await assert.rejects(
    () =>
      send({
        action: 'importAgentDiscovered',
        opaqueId: codexFound.opaqueId,
        name: 'Codex Relay',
        bindAgent: true,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  discoveredByAgent['codex'][0].baseUrl = 'https://agent-scoped-relay.example.test/v1'

  const agentRedisc = await send({ action: 'discoverAgent', agentId: 'codex' })
  const freshCodex = agentRedisc.discovered.find((d) => d.agentId === 'codex')
  assert.ok(freshCodex)
  const callsBeforeAgentImport = calls.length
  const afterAgentImport = await send({
    action: 'importAgentDiscovered',
    opaqueId: freshCodex.opaqueId,
    name: 'Codex Relay',
    bindAgent: true,
    confirmed: true,
  })
  const agentImportCall = calls
    .slice(callsBeforeAgentImport)
    .find(([m]) => m === 'agentProviders.import')
  assert.ok(agentImportCall)
  assert.deepEqual(agentImportCall[1], {
    agentId: 'codex',
    discoveredId: 'codex-agent-scoped-1',
    name: 'Codex Relay',
    bindAgent: true,
  })
  assert.ok(afterAgentImport.providers.some((p) => p.name === 'Codex Relay'))
  assert.equal(
    afterAgentImport.discovered.some((d) => d.agentId === 'codex'),
    false,
  )
  discoveredByAgent['codex'] = []

  // 7e. Manual create from empty library -> models -> key update -> endpoint address-change guard -> remove.
  providersStore.length = 0
  agentConfigs['claude-code'] = { bindings: [], officialDisabled: false }
  const zeroSnap = await send({ action: 'refresh' })
  assert.equal(zeroSnap.providers.length, 0)

  // Create provider failure must surface safe error and never pretend success.
  failCreate = true
  await assert.rejects(
    () =>
      send({
        action: 'createProvider',
        name: 'Manual Gateway',
        endpoints: { anthropic: 'https://manual-a.example.test/anthropic' },
        authKind: 'x-api-key',
        apiKey: SECRET_KEY,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failCreate = false

  // Valid manual create with one-way API key and initial model; never auto-probes or leaks secret/URL.
  const callsBeforeCreate = calls.length
  const afterCreate = await send({
    action: 'createProvider',
    name: 'Manual Gateway',
    endpoints: {
      anthropic: 'https://manual-a.example.test/anthropic',
      chat: 'https://manual-a.example.test/v1',
    },
    authKind: 'x-api-key',
    apiKey: SECRET_KEY,
    models: [
      {
        id: 'claude-sonnet-4-5',
        name: 'Sonnet 4.5',
        contextWindow: 200_000,
        reasoning: true,
        enabled: true,
        protocols: ['anthropic'],
      },
    ],
    confirmed: true,
  })
  const createSlice = calls.slice(callsBeforeCreate)
  assert.ok(!createSlice.some(([m]) => m === 'providers.test'))
  assert.ok(!createSlice.some(([m]) => m === 'providers.refreshModels'))
  const createCall = createSlice.find(([m]) => m === 'providers.create')
  assert.ok(createCall)
  assert.equal(createCall[1].apiKey, SECRET_KEY)
  assert.equal(afterCreate.providers.length, 1)
  const created = afterCreate.providers[0]
  assert.equal(created.name, 'Manual Gateway')
  assert.equal(created.hostLabel, 'manual-a.example.test')
  assert.deepEqual(created.protocolHosts, {
    anthropic: 'manual-a.example.test',
    chat: 'manual-a.example.test',
  })
  assert.equal(created.keyConfigured, true)
  assert.equal(created.models.length, 1)
  assert.equal(created.models[0].id, 'claude-sonnet-4-5')

  // Create local provider without API key.
  const afterLocalCreate = await send({
    action: 'createProvider',
    name: 'Local LM',
    endpoints: { chat: 'http://127.0.0.1:1234/v1' },
    authKind: 'none',
    confirmed: true,
  })
  const createdLocal = afterLocalCreate.providers.find((p) => p.name === 'Local LM')
  assert.ok(createdLocal)
  assert.equal(createdLocal.isLocal, true)
  assert.equal(createdLocal.keyConfigured, false)

  // Metadata-only update (name/authKind) keeps stored key without calling clearKey.
  const callsBeforeRename = calls.length
  const afterRename = await send({
    action: 'updateProvider',
    providerId: created.id,
    name: 'Manual Gateway Renamed',
    authKind: 'bearer',
    confirmed: true,
  })
  assert.ok(!calls.slice(callsBeforeRename).some(([m]) => m === 'providers.clearKey'))
  const renamed = afterRename.providers.find((p) => p.id === created.id)
  assert.equal(renamed.name, 'Manual Gateway Renamed')
  assert.equal(renamed.authKind, 'bearer')
  assert.equal(renamed.keyConfigured, true)

  // Upstream alignment: changing endpoint address WITHOUT endpointKeyPolicy updates endpoints
  // directly without wiping the stored key beforehand (the host marks key.unconfirmed for
  // upstream UnconfirmedKeyAlert confirmation).
  const callsBeforeDirectAddr = calls.length
  const afterDirectAddr = await send({
    action: 'updateProvider',
    providerId: created.id,
    endpoints: { anthropic: 'https://manual-direct.example.test/anthropic' },
  })
  assert.ok(!calls.slice(callsBeforeDirectAddr).some(([m]) => m === 'providers.clearKey'))
  assert.ok(calls.slice(callsBeforeDirectAddr).some(([m]) => m === 'providers.update'))
  assert.equal(
    afterDirectAddr.providers.find((p) => p.id === created.id).hostLabel,
    'manual-direct.example.test',
  )
  assert.equal(afterDirectAddr.providers.find((p) => p.id === created.id).keyConfigured, true)

  // Updating newModels policy works directly without extra confirmation.
  const afterNewModelsPolicy = await send({
    action: 'updateProvider',
    providerId: created.id,
    newModels: 'all',
  })
  assert.equal(afterNewModelsPolicy.providers.find((p) => p.id === created.id).newModels, 'all')

  // CRITICAL: If clearKey fails during endpoint change, providers.update MUST NOT run.
  failClearKey = true
  const callsBeforeFailClear = calls.length
  await assert.rejects(
    () =>
      send({
        action: 'updateProvider',
        providerId: created.id,
        endpoints: { anthropic: 'https://manual-b.example.test/anthropic' },
        endpointKeyPolicy: 'clear',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  assert.ok(!calls.slice(callsBeforeFailClear).some(([m]) => m === 'providers.update'))
  failClearKey = false

  // Valid endpoint change with endpointKeyPolicy='clear' clears key FIRST, then updates endpoints.
  const callsBeforeClearUpdate = calls.length
  const afterClearUpdate = await send({
    action: 'updateProvider',
    providerId: created.id,
    endpoints: { anthropic: 'https://manual-b.example.test/anthropic' },
    endpointKeyPolicy: 'clear',
    confirmed: true,
  })
  const clearUpdateMethods = calls
    .slice(callsBeforeClearUpdate)
    .map(([m]) => m)
    .filter((m) => m === 'providers.clearKey' || m === 'providers.update')
  assert.deepEqual(clearUpdateMethods, ['providers.clearKey', 'providers.update'])
  const afterClearProv = afterClearUpdate.providers.find((p) => p.id === created.id)
  assert.equal(afterClearProv.hostLabel, 'manual-b.example.test')
  assert.deepEqual(afterClearProv.protocols, ['anthropic'])
  assert.equal(afterClearProv.keyConfigured, false)

  // Explicit setKey stores new key and verifies read-back without leaking secret.
  failSetKey = true
  await assert.rejects(
    () =>
      send({
        action: 'setKey',
        providerId: created.id,
        apiKey: SECRET_NEW_KEY,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failSetKey = false

  const afterSetKey = await send({
    action: 'setKey',
    providerId: created.id,
    apiKey: SECRET_NEW_KEY,
    confirmed: true,
  })
  assert.equal(afterSetKey.providers.find((p) => p.id === created.id).keyConfigured, true)

  // In-place key replacement without changing address must NOT clear old key beforehand.
  failSetKey = true
  const callsBeforeInPlaceFail = calls.length
  await assert.rejects(
    () =>
      send({
        action: 'updateProvider',
        providerId: created.id,
        endpoints: { anthropic: 'https://manual-b.example.test/anthropic/' },
        endpointKeyPolicy: 'replace',
        apiKey: SECRET_KEY,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  assert.ok(!calls.slice(callsBeforeInPlaceFail).some(([m]) => m === 'providers.clearKey'))
  assert.equal(providersStore.find((p) => p.id === created.id).key.set, true)
  failSetKey = false

  // Partial write 1: clearKey succeeds on address change, but providers.update fails -> refreshes & reports partialWrite.
  emitted.length = 0
  failUpdate = true
  await assert.rejects(
    () =>
      send({
        action: 'updateProvider',
        providerId: created.id,
        endpoints: { anthropic: 'https://manual-fail-update.example.test/anthropic' },
        endpointKeyPolicy: 'clear',
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failUpdate = false
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].partialWrite, {
    providerId: created.id,
    stage: 'endpoints_failed',
  })
  assert.equal(emitted[0].providers.find((p) => p.id === created.id).keyConfigured, false)
  assert.equal(
    emitted[0].providers.find((p) => p.id === created.id).hostLabel,
    'manual-b.example.test',
  )

  // Restore key, then verify partial write 2: clearKey + update succeed, but setKey fails -> refreshes & reports new_key_failed.
  await send({
    action: 'setKey',
    providerId: created.id,
    apiKey: SECRET_NEW_KEY,
    confirmed: true,
  })
  emitted.length = 0
  failSetKey = true
  await assert.rejects(
    () =>
      send({
        action: 'updateProvider',
        providerId: created.id,
        endpoints: { anthropic: 'https://manual-partial-key.example.test/anthropic' },
        endpointKeyPolicy: 'replace',
        apiKey: SECRET_KEY,
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failSetKey = false
  assert.equal(emitted.length, 1)
  assert.deepEqual(emitted[0].partialWrite, {
    providerId: created.id,
    stage: 'new_key_failed',
  })
  assert.equal(emitted[0].providers.find((p) => p.id === created.id).keyConfigured, false)
  assert.equal(
    emitted[0].providers.find((p) => p.id === created.id).hostLabel,
    'manual-partial-key.example.test',
  )

  // Cross-address reuse of custom headers & balanceSpec MUST be blocked unless explicitly cleared.
  await send({
    action: 'setKey',
    providerId: created.id,
    apiKey: SECRET_NEW_KEY,
    confirmed: true,
  })
  const rawCreatedRec = providersStore.find((p) => p.id === created.id)
  rawCreatedRec.headers = { [SECRET_HEADER_NAME]: SECRET_HEADER_VALUE }
  rawCreatedRec.balanceSpec = {
    reader: 'custom',
    url: SECRET_BALANCE_URL,
    jsonPath: 'data.balance',
  }
  const snapWithExtras = await send({ action: 'refresh' })
  const wireWithExtras = snapWithExtras.providers.find((p) => p.id === created.id)
  assert.equal(wireWithExtras.hasCustomHeaders, true)
  assert.equal(wireWithExtras.hasBalanceSpec, true)

  // Without clearAddressBoundConfig, endpoint update preserves custom headers/balanceSpec so the
  // host's own address-binding hold governs confirmation.
  const callsBeforeKeepExtras = calls.length
  const afterKeepExtras = await send({
    action: 'updateProvider',
    providerId: created.id,
    endpoints: {
      anthropic: 'https://manual-keep-extras.example.test/anthropic',
      responses: 'https://manual-keep-extras.example.test/v1',
    },
  })
  assert.ok(!calls.slice(callsBeforeKeepExtras).some(([m]) => m === 'providers.clearKey'))
  assert.equal(afterKeepExtras.providers.find((p) => p.id === created.id).hasCustomHeaders, true)
  assert.equal(afterKeepExtras.providers.find((p) => p.id === created.id).hasBalanceSpec, true)

  // Endpoint change with endpointKeyPolicy='replace' + clearAddressBoundConfig=true clears headers & balanceSpec and runs clearKey -> update -> setKey.
  const callsBeforeReplace = calls.length
  const afterReplaceUpdate = await send({
    action: 'updateProvider',
    providerId: created.id,
    endpoints: {
      anthropic: 'https://manual-c.example.test/anthropic',
      responses: 'https://manual-c.example.test/v1',
    },
    endpointKeyPolicy: 'replace',
    clearAddressBoundConfig: true,
    apiKey: SECRET_KEY,
    confirmed: true,
  })
  const replaceMethods = calls
    .slice(callsBeforeReplace)
    .map(([m]) => m)
    .filter(
      (m) => m === 'providers.clearKey' || m === 'providers.update' || m === 'providers.setKey',
    )
  assert.deepEqual(replaceMethods, ['providers.clearKey', 'providers.update', 'providers.setKey'])
  const updatePatchCall = calls.slice(callsBeforeReplace).find(([m]) => m === 'providers.update')
  assert.deepEqual(updatePatchCall[1].patch.headers, {})
  assert.equal(updatePatchCall[1].patch.balanceSpec, null)
  const replacedProv = afterReplaceUpdate.providers.find((p) => p.id === created.id)
  assert.equal(replacedProv.hostLabel, 'manual-c.example.test')
  assert.equal(replacedProv.keyConfigured, true)
  assert.equal(replacedProv.hasCustomHeaders, false)
  assert.equal(replacedProv.hasBalanceSpec, false)

  // Explicit clearKey clears key cleanly.
  const afterClearKeyOnly = await send({
    action: 'clearKey',
    providerId: created.id,
    confirmed: true,
  })
  assert.equal(afterClearKeyOnly.providers.find((p) => p.id === created.id).keyConfigured, false)

  // Model CRUD: upsert new model, edit existing model (preserving price), toggle enabled, protect bound model on remove.
  providersStore.find((p) => p.id === created.id).models[0].price = {
    currency: 'USD',
    input: 3,
    output: 15,
  }
  const afterAddModel = await send({
    action: 'upsertModel',
    providerId: created.id,
    model: {
      id: 'gpt-5-custom',
      name: 'GPT-5 Custom',
      contextWindow: 128_000,
      reasoning: true,
      enabled: true,
      protocols: ['responses'],
    },
    confirmed: true,
  })
  assert.equal(afterAddModel.providers.find((p) => p.id === created.id).models.length, 2)

  // Incompatible model protocol blocked.
  await assert.rejects(
    () =>
      send({
        action: 'upsertModel',
        providerId: created.id,
        model: { id: 'bad-proto-model', enabled: true, protocols: ['gemini'] },
        confirmed: true,
      }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )

  // Edit existing model preserves host-only price metadata.
  const afterEditModel = await send({
    action: 'upsertModel',
    providerId: created.id,
    model: {
      id: 'claude-sonnet-4-5',
      name: 'Sonnet 4.5 Edited',
      contextWindow: 256_000,
      reasoning: true,
      enabled: true,
    },
    confirmed: true,
  })
  const editedWireModel = afterEditModel.providers
    .find((p) => p.id === created.id)
    .models.find((m) => m.id === 'claude-sonnet-4-5')
  assert.equal(editedWireModel.name, 'Sonnet 4.5 Edited')
  assert.equal(editedWireModel.contextWindow, 256_000)
  assert.deepEqual(providersStore.find((p) => p.id === created.id).models[0].price, {
    currency: 'USD',
    input: 3,
    output: 15,
  })

  // Toggle model enabled/disabled.
  const afterToggleOff = await send({
    action: 'toggleModel',
    providerId: created.id,
    modelId: 'gpt-5-custom',
    enabled: false,
    confirmed: true,
  })
  assert.equal(
    afterToggleOff.providers
      .find((p) => p.id === created.id)
      .models.find((m) => m.id === 'gpt-5-custom').enabled,
    false,
  )

  // Bind provider & set default model on claude-code -> test updateBinding (fastModel,
  // subagentModel, contextWindow, terminalEnabled) and upstream manual model toggling/batchSet.
  await send({ action: 'bind', agentId: 'claude-code', providerId: created.id })
  await send({
    action: 'setDefault',
    agentId: 'claude-code',
    target: { kind: 'provider', providerId: created.id, model: 'claude-sonnet-4-5' },
  })
  const afterUpdateBinding = await send({
    action: 'updateBinding',
    agentId: 'claude-code',
    providerId: created.id,
    fastModel: 'claude-sonnet-4-5',
    subagentModel: 'claude-sonnet-4-5',
    contextWindow: 200_000,
    terminalEnabled: true,
  })
  const updatedBinding = afterUpdateBinding.agents
    .find((a) => a.agentId === 'claude-code')
    .bindings.find((b) => b.providerId === created.id)
  assert.equal(updatedBinding.fastModel, 'claude-sonnet-4-5')
  assert.equal(updatedBinding.subagentModel, 'claude-sonnet-4-5')
  assert.equal(updatedBinding.contextWindow, 200_000)
  assert.equal(updatedBinding.terminalEnabled, true)

  // Clearing optional binding overrides back to session default (null) works cleanly.
  const afterClearBindingOverrides = await send({
    action: 'updateBinding',
    agentId: 'claude-code',
    providerId: created.id,
    fastModel: null,
    subagentModel: null,
    contextWindow: null,
    terminalEnabled: false,
  })
  const clearedBinding = afterClearBindingOverrides.agents
    .find((a) => a.agentId === 'claude-code')
    .bindings.find((b) => b.providerId === created.id)
  assert.equal(clearedBinding.fastModel, undefined)
  assert.equal(clearedBinding.subagentModel, undefined)
  assert.equal(clearedBinding.contextWindow, undefined)
  assert.equal(clearedBinding.terminalEnabled, false)

  // terminalEnabled works on harnesses in TERMINAL_CONFIG_HARNESSES (e.g. codex).
  await send({ action: 'bind', agentId: 'codex', providerId: created.id })
  const codexTerminal = await send({
    action: 'updateBinding',
    agentId: 'codex',
    providerId: created.id,
    terminalEnabled: true,
  })
  const codexAgent = codexTerminal.agents.find((a) => a.agentId === 'codex')
  assert.equal(codexAgent.supportsTerminalConfig, true)
  assert.equal(codexAgent.bindings.find((b) => b.providerId === created.id).terminalEnabled, true)
  await send({ action: 'unbind', agentId: 'codex', providerId: created.id })

  // Manual toggleModel & batchSetModels work even when model is referenced (matching upstream).
  const afterBatchModels = await send({
    action: 'batchSetModels',
    providerId: created.id,
    modelIds: ['claude-sonnet-4-5'],
    enabled: false,
    replaceWithId: 'gpt-5-custom',
  })
  const batchTarget = afterBatchModels.providers.find((p) => p.id === created.id)
  assert.equal(batchTarget.models.find((m) => m.id === 'claude-sonnet-4-5').enabled, false)
  assert.equal(batchTarget.models.find((m) => m.id === 'gpt-5-custom').enabled, true)
  await send({
    action: 'toggleModel',
    providerId: created.id,
    modelId: 'claude-sonnet-4-5',
    enabled: true,
  })

  // Plugin-managed providers lock only plugin-owned fields (name/endpoints/auth/key/remove)
  // while allowing user-owned controls (disabled, newModels, model toggles/edits/removals),
  // matching host `refuseOfPlugin`.
  providersStore.push({
    id: 'plugin-managed',
    name: 'Plugin Provider',
    icon: 'plugin',
    kind: 'plugin',
    presetId: null,
    followPresetUpdates: false,
    isLocal: false,
    endpoints: { chat: 'https://plugin.example.test/v1' },
    authKind: 'bearer',
    headers: {},
    key: { set: true, last4: SECRET_LAST4 },
    currency: null,
    balanceSpec: null,
    balance: null,
    budget: null,
    status: { state: 'connected', checkedAt: 1, latencyMs: 20, error: null },
    models: [
      {
        id: 'plugin-model-1',
        contextWindow: 64_000,
        price: null,
        enabled: true,
        source: 'preset',
      },
    ],
    createdAt: 1,
    updatedAt: 1,
  })
  const snapWithPlugin = await send({ action: 'refresh' })
  assert.equal(snapWithPlugin.providers.find((p) => p.id === 'plugin-managed').readOnly, true)
  for (const pluginBlocked of [
    { action: 'updateProvider', providerId: 'plugin-managed', name: 'Hacked', confirmed: true },
    {
      action: 'updateProvider',
      providerId: 'plugin-managed',
      endpoints: { chat: 'https://evil.example.test/v1' },
    },
    { action: 'setKey', providerId: 'plugin-managed', apiKey: SECRET_NEW_KEY, confirmed: true },
    { action: 'clearKey', providerId: 'plugin-managed', confirmed: true },
    { action: 'removeProvider', providerId: 'plugin-managed', confirmed: true },
  ]) {
    await assert.rejects(() => send(pluginBlocked), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
  }
  const pluginAfterNewModels = await send({
    action: 'updateProvider',
    providerId: 'plugin-managed',
    newModels: 'none',
    disabled: true,
  })
  const pluginWire = pluginAfterNewModels.providers.find((p) => p.id === 'plugin-managed')
  assert.equal(pluginWire.disabled, true)
  assert.equal(pluginWire.newModels, 'none')
  const pluginAfterModelToggle = await send({
    action: 'toggleModel',
    providerId: 'plugin-managed',
    modelId: 'plugin-model-1',
    enabled: false,
  })
  assert.equal(
    pluginAfterModelToggle.providers
      .find((p) => p.id === 'plugin-managed')
      .models.find((m) => m.id === 'plugin-model-1').enabled,
    false,
  )
  const pluginAfterUpsert = await send({
    action: 'upsertModel',
    providerId: 'plugin-managed',
    model: { id: 'plugin-custom-model', enabled: true },
  })
  assert.ok(
    pluginAfterUpsert.providers
      .find((p) => p.id === 'plugin-managed')
      .models.some((m) => m.id === 'plugin-custom-model'),
  )
  const pluginAfterRemoveModel = await send({
    action: 'removeModel',
    providerId: 'plugin-managed',
    modelId: 'plugin-custom-model',
  })
  assert.ok(
    !pluginAfterRemoveModel.providers
      .find((p) => p.id === 'plugin-managed')
      .models.some((m) => m.id === 'plugin-custom-model'),
  )
  providersStore.splice(
    providersStore.findIndex((p) => p.id === 'plugin-managed'),
    1,
  )

  // Model can be removed directly.
  const afterRemoveModel = await send({
    action: 'removeModel',
    providerId: created.id,
    modelId: 'gpt-5-custom',
  })
  assert.equal(afterRemoveModel.providers.find((p) => p.id === created.id).models.length, 1)

  // Bound provider can be removed directly after explicit confirmation (matching upstream
  // RemoveProviderConfirmDialog -> AgentHost.providerRemoved cleanup).
  failRemove = true
  await assert.rejects(
    () => send({ action: 'removeProvider', providerId: created.id, confirmed: true }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failRemove = false

  const afterRemoveProvider = await send({
    action: 'removeProvider',
    providerId: created.id,
    confirmed: true,
  })
  assert.ok(!afterRemoveProvider.providers.some((p) => p.id === created.id))
  assert.equal(
    afterRemoveProvider.agents.find((a) => a.agentId === 'claude-code').bindings.length,
    0,
  )
  assert.equal(
    afterRemoveProvider.agents.find((a) => a.agentId === 'claude-code').defaultSelection,
    null,
  )

  // Ensure at least one provider remains for sections 8–10 below.
  assert.equal(afterRemoveProvider.providers.length, 1)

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

  providersStore[0].status.state = 'connected'
  service.receive({ type: 'providers.changed' })
  await setImmediate()
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].providers[0].status, 'connected')

  // The signed catalog is projected without raw URLs or settings secrets. Endpoint drift
  // invalidates the confirmation instead of sending the key to a different destination.
  const { catalog } = await send({ action: 'list', catalog: true })
  assert.equal(catalog.presets.length, presets.presets.length)
  const chosen = presets.presets.find((p) => p.routes?.length)
  const first = chosen.routes[0]
  const input = {
    action: 'createProvider',
    confirmed: true,
    name: 'Selected catalog provider',
    presetId: chosen.id,
    routeId: first.id,
    catalogSequence: catalog.sequence,
    apiKey: SECRET_NEW_KEY,
  }
  const writes = () => calls.filter(([method]) => method === 'providers.create')
  const before = writes().length
  await assert.rejects(send({ ...input, endpoints: first.endpoints }), { code: 'invalid_request' })
  await assert.rejects(send({ ...input, catalogSequence: catalog.sequence + 1 }), {
    code: 'conflict',
  })
  const original = first.endpoints
  first.endpoints = { chat: 'https://changed.example.test' }
  await assert.rejects(send(input), { code: 'conflict' })
  assert.equal(writes().length, before)
  first.endpoints = original
  await send(input)
  const [, presetCreated] = writes().at(-1)
  assert.equal(presetCreated.presetId, chosen.id)
  assert.equal(presetCreated.routeId, first.id)
  assert.deepEqual(presetCreated.endpoints, first.endpoints)
  assert.deepEqual(
    presetCreated.models.map((m) => m.enabled),
    chosen.models.map((m) => !!m.recommended),
  )
  assert.equal(presetCreated.models[0].source, 'preset')
  assert.equal(presetCreated.apiKey, SECRET_NEW_KEY)

  // 10. Close stops future requests and event pushes.
  await service.close()
  emitted.length = 0
  providersStore[0].status.state = 'error'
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
