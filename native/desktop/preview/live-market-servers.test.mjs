// Run alone with `node native/desktop/preview/live-market-servers.test.mjs`.
// Verifies the full MarketServers service (`servers.*`) with real LiveMcpInstall + MarketKeys
// inside an isolated temp profile, zero real user credentials or network calls.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_CANARY = 'srv-secret-canary-88123'
const OAUTH_URL_CANARY = 'https://oauth.example.test/authorize?state=secret999'
const LOGIN_ID_CANARY = 'login-secret-id-4421'
const BUNDLE_TOKEN_CANARY = '11111111-2222-4333-8444-555555555555'

function createInMemoryKeyStore(getServers) {
  const store = new Map()
  return {
    state() {
      return Object.fromEntries([...store].map(([id, vals]) => [id, [...vals.keys()]]))
    },
    values() {
      return Object.fromEntries([...store].map(([id, vals]) => [id, Object.fromEntries(vals)]))
    },
    async install(entries, publish) {
      const prev = new Map([...store].map(([id, vals]) => [id, new Map(vals)]))
      for (const { server, secrets } of entries) {
        if (Object.keys(secrets).length === 0) continue
        store.set(server.id, new Map(Object.entries(secrets)))
      }
      try {
        await publish()
      } catch (error) {
        store.clear()
        for (const [id, vals] of prev) store.set(id, vals)
        throw error
      }
    },
    async set({ serverId, values }) {
      const server = getServers().find((s) => s.id === serverId)
      if (!server) throw new Error('missing server')
      const next = new Map(store.get(serverId))
      for (const [k, v] of Object.entries(values)) {
        if (v === null) next.delete(k)
        else next.set(k, v)
      }
      if (next.size > 0) store.set(serverId, next)
      else store.delete(serverId)
      return this.state()
    },
    async pruneStrict() {
      const alive = new Set(getServers().map((s) => s.id))
      for (const id of [...store.keys()]) {
        if (!alive.has(id)) store.delete(id)
      }
    },
  }
}

function assertNoSecrets(value, label) {
  const text = JSON.stringify(value)
  assert.equal(text.includes(SECRET_CANARY), false, `${label} leaked SECRET_CANARY`)
  assert.equal(text.includes(OAUTH_URL_CANARY), false, `${label} leaked OAUTH_URL_CANARY`)
  assert.equal(text.includes(LOGIN_ID_CANARY), false, `${label} leaked LOGIN_ID_CANARY`)
  assert.equal(text.includes(BUNDLE_TOKEN_CANARY), false, `${label} leaked BUNDLE_TOKEN_CANARY`)
}

export async function verifyMarketServers({
  MarketServers,
  LiveMcpInstall,
  DEFAULT_SETTINGS,
  toolDiffDigest,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-market-servers-'))
  const profile = path.join(root, 'profile')
  await mkdir(profile)

  try {
    let currentSettings = structuredClone(DEFAULT_SETTINGS)
    const pluginServer = {
      id: 'plugin:p1234567890ab:bundle-srv',
      name: 'bundle-srv',
      title: 'Plugin Server',
      source: 'plugin',
      version: '1.0.0',
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://plugin.example.test/mcp',
        headers: [],
      },
      agents: 'all',
      on: true,
    }
    const manualHttpServer = {
      id: 'manual:11111111-1111-4111-8111-111111111111',
      name: 'custom-http',
      title: 'Custom HTTP',
      source: 'manual',
      version: null,
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://custom.example.test/mcp',
        headers: [{ name: 'X-Workspace', value: 'alpha' }],
      },
      agents: 'all',
      on: true,
    }
    currentSettings.marketplace.mcp = [
      structuredClone(pluginServer),
      structuredClone(manualHttpServer),
    ]

    const settingsAdapter = {
      snapshot: () => currentSettings,
      async mutate(transform) {
        currentSettings = transform(currentSettings)
      },
    }
    const keyStore = createInMemoryKeyStore(() => currentSettings.marketplace.mcp)
    const creds = {
      installMarketKeys: (entries, publish) => keyStore.install(entries, publish),
      pruneMarketKeys: () => keyStore.pruneStrict(),
      setMarketKeys: (patch) => keyStore.set(patch),
    }
    const installer = new LiveMcpInstall(settingsAdapter, creds)

    const catalogServer = {
      id: 'io.github.example/context7',
      title: 'Context7',
      publisher: 'Upstash',
      official: true,
      description: 'Up-to-date docs for any library.',
      version: '2.0.0',
      updated: '2026-06-01T00:00:00Z',
      repository: 'https://github.com/upstash/context7',
      website: 'https://context7.com',
      brand: null,
      spec: {
        type: 'stdio',
        command: 'node',
        args: ['dist/index.js'],
        env: [
          {
            name: 'CONTEXT7_API_KEY',
            input: true,
            secret: true,
            required: true,
            description: 'Your API key',
          },
          {
            name: 'CONTEXT7_REGION',
            input: true,
            secret: false,
            required: false,
          },
        ],
      },
    }

    const oauthCatalogServer = {
      id: 'com.linear/mcp',
      title: 'Linear',
      publisher: 'Linear',
      official: true,
      description: 'Linear issue tracker MCP.',
      version: '1.0.0',
      updated: '2026-06-01T00:00:00Z',
      repository: null,
      website: 'https://linear.app',
      brand: 'linear',
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://mcp.linear.app/mcp',
        headers: [],
        oauth: { flow: 'browser' },
      },
    }

    let communityVersion = '1.0.0'
    const makeCommunityPage = () => ({
      state: 'listed',
      listing: {
        id: 'abcdefgh23',
        handle: 'acme',
        slug: 'acme-mcp',
        name: 'Acme MCP',
        description: 'Community MCP server.',
        about: 'Detailed readme for Acme MCP.',
        kind: 'mcp-server',
        official: false,
        version: communityVersion,
        installs: 42,
        updatedAt: '2026-06-02T00:00:00Z',
        visibility: 'public',
      },
      server: {
        id: 'kettu:abcdefgh23',
        title: 'Acme MCP',
        publisher: '@acme',
        official: false,
        description: 'Community MCP server.',
        version: communityVersion,
        updated: '2026-06-02T00:00:00Z',
        repository: null,
        website: 'https://acme.example.test',
        brand: null,
        spec: {
          type: 'stdio',
          command: 'python3',
          args: ['-m', 'acme_mcp'],
          env: [{ name: 'ACME_TOKEN', input: true, secret: true, required: true }],
        },
      },
      bundle: null,
    })

    const emitted = []
    const rpcCalls = []
    let cloudOn = true
    let bundleListingVersion = '1.0.0'
    let bundleBlockedReason = null
    let bundleExtraRequired = false
    let bundlePreviousArgs = null
    const bundleCommittedCalls = []
    const bundleCancelledTokens = []
    let activeSessionId = 'sess-1'
    let instances = [
      {
        id: 'inst-raw-secret-id-1',
        sharing: 'session',
        sessionId: 'sess-1',
        folder: '/home/alice/work/my-repo',
        startedAt: 1_700_000_000_000,
        lastCallAt: 1_700_000_060_000,
        stopsAt: 1_700_000_660_000,
        running: true,
      },
    ]
    const rawDiffs = [
      {
        name: 'search_docs',
        kind: 'added',
        before: null,
        after: {
          name: 'search_docs',
          description: 'Search library documentation',
          inputSchema: { type: 'object', properties: { q: { type: 'string' } } },
        },
      },
    ]
    let pendingDiffs = structuredClone(rawDiffs)
    let connections = {}
    let terminalRows = [
      {
        target: 'codex',
        file: '/home/alice/.codex/config.toml',
        on: false,
        own: 1,
        backedUpAt: null,
        changed: 0,
      },
      {
        target: 'app:cursor',
        file: '/home/alice/.cursor/mcp.json',
        on: true,
        own: 0,
        backedUpAt: 1_700_000_000_000,
        changed: 1,
      },
    ]

    const ctx = {
      profile,
      locale: () => 'en',
      cloud: () => cloudOn,
      emit: (id, data) => emitted.push({ id, data }),
      session: () => activeSessionId,
      listed: (sid) => sid === activeSessionId,
      port: {
        async request(method, params) {
          rpcCalls.push([method, structuredClone(params)])
          switch (method) {
            case 'market.catalog':
              return {
                sections: [{ id: 'featured', items: [catalogServer, oauthCatalogServer] }],
                fetchedAt: Date.now(),
                error: null,
              }
            case 'market.communityListing': {
              if (params?.id === 'legacyag23' || params?.id === 'legacypl23') {
                return {
                  state: 'listed',
                  listing: {
                    id: params.id,
                    handle: 'acme',
                    slug: 'legacy-plugin',
                    name: 'Legacy Plugin',
                    kind: params.id === 'legacyag23' ? 'agent-plugin' : 'plugin',
                    description: 'Retired plugin listing',
                    visibility: 'public',
                    official: false,
                    version: '1.0.0',
                    installs: 5,
                    updatedAt: '2026-06-15T00:00:00Z',
                  },
                  server: makeCommunityPage().server,
                  bundle: null,
                }
              }
              if (params?.id === 'bun234567a') {
                return {
                  state: 'listed',
                  listing: {
                    id: 'bun234567a',
                    handle: 'acme',
                    slug: 'bundle-docs',
                    name: 'Bundle Docs',
                    kind: 'mcp-server',
                    description: 'Bundled docs server',
                    about: 'Unpacked from .mcpb archive.',
                    visibility: 'public',
                    official: false,
                    version: bundleListingVersion,
                    installs: 88,
                    updatedAt: '2026-06-15T00:00:00Z',
                  },
                  server: null,
                  bundle: {
                    from: 'upload',
                    path: 'bundle-docs.mcpb',
                    size: 4096,
                    sha256: 'a'.repeat(64),
                  },
                }
              }
              return makeCommunityPage()
            }
            case 'agents.list':
              return [
                {
                  id: 'codex',
                  name: 'Codex',
                  harnessId: 'codex',
                  harnessName: 'Codex',
                  isDefault: true,
                },
                {
                  id: 'claude-code',
                  name: 'Claude Code',
                  harnessId: 'claude-code',
                  harnessName: 'Claude Code',
                  isDefault: false,
                },
              ]
            case 'agents.options':
              return [{ agentId: 'codex' }, { agentId: 'claude-code' }]
            case 'projects.list':
              return [
                { path: path.join(root, 'alpha'), name: 'alpha' },
                { path: path.join(root, 'beta'), name: 'beta' },
              ]
            case 'market.mcpTerminal':
              return structuredClone(terminalRows)
            case 'market.mcpTerminalPlan':
              return {
                target: params.target,
                id: 'host-plan-secret-1',
                files: [
                  {
                    path: '/home/alice/.codex/config.toml',
                    keys: ['mcp_servers'],
                    kind: 'servers',
                    before: '[mcp_servers]\n',
                    after: '[mcp_servers.context7]\n',
                  },
                ],
                imports: [{ name: 'legacy', command: 'node old.js', keys: true }],
                entries: [{ name: 'context7', replaces: false }],
              }
            case 'market.mcpTerminalOn':
              assert.equal(params.planId, 'host-plan-secret-1')
              terminalRows[0].on = true
              return undefined
            case 'market.mcpTerminalOffPlan':
              return {
                target: params.target,
                back: [{ name: 'legacy', command: 'node old.js', keys: false }],
                removed: ['context7'],
                tools: 1,
              }
            case 'market.mcpTerminalOff':
              terminalRows[0].on = false
              return undefined
            case 'market.mcpTerminalDrift':
              return [{ name: 'context7', kind: 'changed', command: 'npx other', keys: false }]
            case 'market.mcpTerminalResolve':
              terminalRows[1].changed = 0
              return undefined
            case 'market.mcpTerminalBackups':
              return [
                {
                  id: 'bkp-1',
                  at: 1_700_000_000_000,
                  reason: 'takeover',
                  servers: 1,
                  first: true,
                },
              ]
            case 'market.mcpTerminalRestore':
              return undefined
            case 'market.mcpInsight': {
              const sid = params?.serverId
              const srv = currentSettings.marketplace.mcp.find((s) => s.id === sid)
              if (!srv) return []
              const toolsOff = new Set(srv.toolsOff ?? [])
              return [
                {
                  serverId: sid,
                  state: { state: 'running', instances: instances.filter((i) => i.running).length },
                  tools: [
                    {
                      name: 'resolve_id',
                      summary: 'Resolve library ID.',
                      bytes: 420,
                      tags: ['read-only'],
                      off: toolsOff.has('resolve_id'),
                    },
                    ...(pendingDiffs.length > 0
                      ? [
                          {
                            name: 'search_docs',
                            summary: 'Search library documentation',
                            bytes: 600,
                            tags: ['read-only'],
                            off: false,
                            change: 'added',
                            held: true,
                          },
                        ]
                      : []),
                  ],
                  agents: [{ agentId: 'codex', carry: 'full', tokens: 350 }],
                  changes:
                    pendingDiffs.length > 0
                      ? {
                          serverId: sid,
                          guard: 'hold',
                          added: ['search_docs'],
                          changed: [],
                          removed: [],
                          since: 1_700_000_000_000,
                        }
                      : null,
                },
              ]
            }
            case 'market.connections':
              return structuredClone(connections)
            case 'market.mcpChecks':
              return { [catalogServer.id]: { state: 'connected' } }
            case 'market.mcpToolChanges':
              return []
            case 'market.mcpToolDiff':
              return structuredClone(pendingDiffs)
            case 'market.acceptMcpTools':
              assert.equal(params.expectedDiffDigest, toolDiffDigest(rawDiffs))
              pendingDiffs = []
              return undefined
            case 'market.keys':
              return keyStore.state()
            case 'market.mcpInstances':
              return structuredClone(instances)
            case 'market.mcpStop':
              instances = instances.filter((i) => i.id !== params.instance)
              return undefined
            case 'market.mcpCalls':
              return {
                calls: [
                  {
                    at: 1_700_000_050_000,
                    serverId: params.serverId,
                    sessionId: 'sess-1',
                    agentId: 'codex',
                    tool: 'resolve_id',
                    ms: 42,
                    bytes: 1200,
                    result: params.failed ? 'error' : 'ok',
                    ...(params.failed ? { error: 'timeout' } : {}),
                  },
                ],
              }
            case 'market.mcpLogs':
              return [
                {
                  instance: instances[0]?.id ?? 'inst-1',
                  serverId: params.serverId,
                  sessionId: 'sess-1',
                  folder: '/home/alice/work/my-repo',
                  running: true,
                  text: 'INFO server listening on stdio\n',
                },
              ]
            case 'sessions.mcpServers':
              return [
                {
                  serverId: catalogServer.id,
                  name: 'context7',
                  title: 'Context7',
                  site: null,
                  state: { state: 'running', instances: 1 },
                  tools: 2,
                  tokens: 350,
                  off: false,
                  routed: true,
                },
              ]
            case 'sessions.mcpServer':
              return undefined
            case 'market.checkMcp':
              return undefined
            case 'market.connect':
              return {
                loginId: LOGIN_ID_CANARY,
                kind: 'browser',
                url: OAUTH_URL_CANARY,
                openedOnHost: true,
              }
            case 'market.openConnect':
              assert.equal(params.loginId, LOGIN_ID_CANARY)
              return { opened: true }
            case 'market.cancelConnect':
              return undefined
            case 'market.disconnect':
              connections[params.serverId] = { state: 'disconnected' }
              return undefined
            case 'market.bundlePrepare': {
              if (bundleBlockedReason) {
                return {
                  token: null,
                  name: 'Bundle Docs',
                  version: bundleListingVersion,
                  type: 'node',
                  runs: 'node server/index.js',
                  inputs: [],
                  blocked: bundleBlockedReason,
                  previous: null,
                }
              }
              return {
                token: BUNDLE_TOKEN_CANARY,
                name: 'Bundle Docs',
                version: bundleListingVersion,
                type: 'node',
                runs: 'node server/index.js <Folder>',
                inputs: [
                  {
                    key: 'folder',
                    title: 'Folder',
                    description: 'Docs folder',
                    type: 'directory',
                    secret: false,
                    required: true,
                    multiple: false,
                    env: null,
                    args: true,
                  },
                  {
                    key: 'api_key',
                    title: 'API Key',
                    description: 'Token',
                    type: 'string',
                    secret: true,
                    required: true,
                    multiple: false,
                    env: 'BUNDLE_API_KEY',
                    args: false,
                  },
                  ...(bundleExtraRequired
                    ? [
                        {
                          key: 'port',
                          title: 'Port',
                          type: 'number',
                          secret: false,
                          required: true,
                          multiple: false,
                          min: 1024,
                          max: 65535,
                          env: null,
                          args: true,
                        },
                      ]
                    : []),
                ],
                blocked: null,
                previous: bundlePreviousArgs,
              }
            }
            case 'market.bundlePrepareLocal':
              return {
                token: BUNDLE_TOKEN_CANARY,
                name: 'Local Bundle',
                version: '1.0.0',
                type: 'node',
                runs: 'node index.js <Root>',
                inputs: [
                  {
                    key: 'root',
                    title: 'Root',
                    type: 'directory',
                    secret: false,
                    required: true,
                    multiple: false,
                    env: null,
                    args: true,
                  },
                  {
                    key: 'secret_tok',
                    title: 'Token',
                    type: 'string',
                    secret: true,
                    required: false,
                    multiple: false,
                    env: 'LOCAL_BUNDLE_TOKEN',
                    args: false,
                  },
                ],
                blocked: null,
                previous: null,
              }
            case 'market.bundleCommit': {
              assert.equal(params.token, BUNDLE_TOKEN_CANARY)
              bundleCommittedCalls.push(structuredClone(params.values))
              const isLocal = Object.hasOwn(params.values, 'root')
              if (isLocal) {
                return {
                  id: 'local-mcpb:local-bundle-a1b2c3d4',
                  title: 'Local Bundle',
                  publisher: 'local-bundle.mcpb',
                  official: false,
                  description: 'Local .mcpb server',
                  version: '1.0.0',
                  updated: null,
                  repository: null,
                  website: null,
                  brand: null,
                  spec: {
                    type: 'stdio',
                    command: 'node',
                    args: [
                      path.join(profile, 'marketplace', 'mcpb', 'local-bundle', 'index.js'),
                      params.values.root,
                    ],
                    runtime: 'node',
                    env: [
                      {
                        name: 'LOCAL_BUNDLE_TOKEN',
                        input: true,
                        secret: true,
                        required: false,
                      },
                    ],
                  },
                }
              }
              bundlePreviousArgs = { folder: params.values.folder }
              return {
                id: 'kettu:bun234567a',
                title: 'Bundle Docs',
                publisher: 'acme',
                official: false,
                description: 'Bundled docs server',
                version: bundleListingVersion,
                updated: '2026-06-15T00:00:00Z',
                repository: null,
                website: null,
                brand: null,
                spec: {
                  type: 'stdio',
                  command: 'node',
                  args: [
                    path.join(
                      profile,
                      'marketplace',
                      'mcpb',
                      'bun234567a',
                      bundleListingVersion,
                      'server',
                      'index.js',
                    ),
                    params.values.folder,
                  ],
                  runtime: 'node',
                  env: [
                    {
                      name: 'BUNDLE_API_KEY',
                      input: true,
                      secret: true,
                      required: true,
                    },
                  ],
                },
              }
            }
            case 'market.bundleCancel':
              bundleCancelledTokens.push(params.token)
              return undefined
            case 'market.search': {
              const q = String(params?.query ?? '')
              if (q.includes('search-only') || q.includes('http-probe')) {
                return {
                  items: [
                    {
                      id: 'io.github.example/http-probe',
                      title: 'HTTP Probe MCP',
                      publisher: 'Acme',
                      official: false,
                      description: 'Discovered via registry search',
                      version: '1.0.0',
                      updated: '2026-06-20T00:00:00Z',
                      repository: null,
                      website: 'https://probe.example.test',
                      brand: null,
                      spec: {
                        type: 'http',
                        transport: 'streamable-http',
                        url: 'https://probe.example.test/mcp',
                        headers: [],
                      },
                    },
                  ],
                  error: null,
                }
              }
              return { items: [catalogServer, oauthCatalogServer], error: null }
            }
            case 'market.detectSignIn': {
              const targetUrl = String(params?.url ?? '')
              if (targetUrl.includes('throws.example.test')) {
                throw new Error('network error')
              }
              if (targetUrl.includes('no-oauth.example.test')) {
                return { oauth: null }
              }
              if (targetUrl.includes('device.example.test')) {
                return { oauth: { flow: 'device' } }
              }
              return { oauth: { flow: 'browser' } }
            }
            default:
              throw new Error(`Unexpected RPC: ${method}`)
          }
        },
      },
    }

    const svc = new MarketServers(ctx, settingsAdapter, installer)

    // 1. Strict action prefix & field allowlist rejection.
    await assert.rejects(() => svc.handle(0, 1, { action: 'overview' }), {
      code: 'unsupported_op',
    })
    await assert.rejects(
      () => svc.handle(0, 2, { action: 'servers.detail', serverId: catalogServer.id, extra: 1 }),
      { code: 'unexpected_field' },
    )
    await assert.rejects(
      () => svc.handle(0, 3, { action: 'servers.uninstall', serverId: catalogServer.id }),
      { code: 'invalid_request' },
    )

    // 2. Official catalog detail before install -> install with secret + specific agents -> secret never echoed.
    const catDetail = await svc.handle(0, 4, {
      action: 'servers.detail',
      serverId: catalogServer.id,
    })
    assert.equal(catDetail.kind, 'catalog')
    assert.equal(catDetail.spec.inputs.length, 2)
    assert.equal(catDetail.spec.inputs[0].isSet, false)

    const installedDetail = await svc.handle(0, 5, {
      action: 'servers.install',
      serverId: catalogServer.id,
      agents: ['codex'],
      values: { CONTEXT7_API_KEY: SECRET_CANARY },
    })
    assertNoSecrets(installedDetail, 'servers.install response')
    assert.equal(installedDetail.kind, 'installed')
    assert.deepEqual(installedDetail.installed.agents, ['codex'])
    assert.deepEqual(installedDetail.installed.keysSet, ['CONTEXT7_API_KEY'])
    assert.equal(installedDetail.spec.inputs[0].isSet, true)
    assert.equal(keyStore.values()[catalogServer.id]?.CONTEXT7_API_KEY, SECRET_CANARY)

    const firstInstance = instances[0]
    instances = Array.from({ length: 45 }, (_, i) => ({ ...firstInstance, id: 'instance-' + i }))
    const many = Array.from({ length: 72 }, (_, i) => ({
      name: 'tool_' + i,
      kind: 'added',
      before: null,
      after: {
        name: 'tool_' + i,
        description: 'emoji 🚀'.repeat(480),
        inputSchema: { type: 'object', description: '字'.repeat(3000) },
      },
    }))
    pendingDiffs = many
    const large = await svc.handle(0, 1235, {
      action: 'servers.detail',
      serverId: catalogServer.id,
    })
    assert.equal(large.instances.length, 45)
    assert.equal(large.toolChanges.diffs.length, 72)
    assert.equal(large.toolChanges.diffs.at(-1).afterDescription, many.at(-1).after.description)
    assert.ok(large.toolChanges.diffs.at(-1).afterSchema.includes('字'.repeat(3000)))
    assert.ok(large.toolChanges.diffReviewHandle)
    instances = [firstInstance]
    pendingDiffs = structuredClone(rawDiffs)

    // 3. Settings mutations: setOn, setAgents, setToolOff, setRun, setProjects, setEndpoint, setTerminal, setKeys.
    const afterOff = await svc.handle(0, 6, {
      action: 'servers.setOn',
      serverId: catalogServer.id,
      on: false,
    })
    assert.equal(afterOff.installed.on, false)
    const afterAgents = await svc.handle(0, 7, {
      action: 'servers.setAgents',
      serverId: catalogServer.id,
      agents: 'all',
    })
    assert.equal(afterAgents.installed.agents, 'all')
    const afterTool = await svc.handle(0, 8, {
      action: 'servers.setToolOff',
      serverId: catalogServer.id,
      toolName: 'resolve_id',
      off: true,
    })
    assert.deepEqual(afterTool.installed.toolsOff, ['resolve_id'])
    const afterRun = await svc.handle(0, 9, {
      action: 'servers.setRun',
      serverId: catalogServer.id,
      mode: 'folder',
      idleMinutes: 30,
      startSeconds: 60,
    })
    assert.deepEqual(afterRun.installed.run, { mode: 'folder', idleMinutes: 30, startSeconds: 60 })

    const projHandle = afterRun.availableProjects[0].handle
    const afterProj = await svc.handle(0, 10, {
      action: 'servers.setProjects',
      serverId: catalogServer.id,
      mode: 'only',
      projectHandles: [projHandle],
    })
    assert.equal(afterProj.installed.projects.mode, 'only')
    assert.deepEqual(afterProj.installed.projects.selectedHandles, [projHandle])

    const afterEndpoint = await svc.handle(0, 11, {
      action: 'servers.setEndpoint',
      serverId: catalogServer.id,
      commandLine: 'node dist/custom.js --port 9000',
    })
    assert.equal(afterEndpoint.spec.commandLine, 'node dist/custom.js --port 9000')

    const afterManualHttp = await svc.handle(0, 12, {
      action: 'servers.setEndpoint',
      serverId: manualHttpServer.id,
      url: 'https://custom.example.test/v2',
      headers: [{ name: 'X-Mode', value: 'prod' }],
    })
    assert.equal(afterManualHttp.spec.url, 'https://custom.example.test/v2')
    assert.deepEqual(afterManualHttp.spec.staticHeaders, [{ name: 'X-Mode', value: 'prod' }])

    const afterTerm = await svc.handle(0, 13, {
      action: 'servers.setTerminal',
      serverId: catalogServer.id,
      terminal: false,
    })
    assert.equal(afterTerm.installed.terminal, false)

    const afterKeys = await svc.handle(0, 14, {
      action: 'servers.setKeys',
      serverId: catalogServer.id,
      values: { CONTEXT7_REGION: 'us-east', CONTEXT7_API_KEY: null },
    })
    assertNoSecrets(afterKeys, 'servers.setKeys response')
    assert.deepEqual(afterKeys.installed.keysSet, ['CONTEXT7_REGION'])

    // 4. Tool diff approval requires confirm:true + one-shot handle + matching digest.
    const diffHandle = afterKeys.toolChanges.diffReviewHandle
    assert.ok(diffHandle)
    const afterAccept = await svc.handle(0, 15, {
      action: 'servers.acceptTools',
      serverId: catalogServer.id,
      handle: diffHandle,
      names: ['search_docs'],
      confirm: true,
    })
    assert.equal(afterAccept.toolChanges, null)
    // Replay rejected.
    await assert.rejects(
      () =>
        svc.handle(0, 16, {
          action: 'servers.acceptTools',
          serverId: catalogServer.id,
          handle: diffHandle,
          names: ['search_docs'],
          confirm: true,
        }),
      { code: 'not_found' },
    )

    // 5. Calls, logs, reconnect, and stop instance (via opaque handle).
    const callsRes = await svc.handle(0, 17, {
      action: 'servers.calls',
      serverId: catalogServer.id,
      failed: true,
      range: 'week',
      query: 'resolve',
    })
    assert.equal(callsRes.calls.length, 1)
    assert.equal(callsRes.calls[0].result, 'error')

    const logsRes = await svc.handle(0, 18, {
      action: 'servers.logs',
      serverId: catalogServer.id,
    })
    assert.equal(logsRes.logs.length, 1)
    assert.match(logsRes.logs[0].text, /server listening/)
    assert.equal(logsRes.instances.length, 1)
    const instHandle = logsRes.instances[0].handle
    assert.equal(instHandle.includes('inst-raw-secret-id-1'), false)

    await svc.handle(0, 19, { action: 'servers.reconnect', serverId: catalogServer.id })
    assert.ok(rpcCalls.some(([m, p]) => m === 'sessions.mcpServer' && p?.action === 'reconnect'))

    const afterStop = await svc.handle(0, 20, {
      action: 'servers.stop',
      serverId: catalogServer.id,
      instanceHandle: instHandle,
    })
    assert.equal(afterStop.instances.length, 0)

    // 6. OAuth connect -> reopen -> receive connectionChanged -> disconnect(confirm:true).
    const oauthInstalled = await svc.handle(0, 21, {
      action: 'servers.install',
      serverId: oauthCatalogServer.id,
      agents: 'all',
      connectOAuth: true,
    })
    assertNoSecrets(oauthInstalled, 'oauth install response')
    assert.equal(oauthInstalled.oauth?.phase, 'waiting')
    assert.equal(oauthInstalled.oauth?.kind, 'browser')
    assert.equal(oauthInstalled.oauth?.openedOnHost, true)

    const reopened = await svc.handle(0, 22, {
      action: 'servers.oauthReopen',
      serverId: oauthCatalogServer.id,
    })
    assertNoSecrets(reopened, 'oauth reopen response')
    assert.equal(reopened.opened, true)

    connections[oauthCatalogServer.id] = { state: 'connected', account: 'alice@example.test' }
    svc.receive({
      type: 'market.connectionChanged',
      serverId: oauthCatalogServer.id,
      loginId: LOGIN_ID_CANARY,
      connection: connections[oauthCatalogServer.id],
    })
    assert.ok(
      emitted.some(
        (e) => e.data?.event === 'servers.oauth' && e.data?.connectionState === 'connected',
      ),
    )
    svc.receive({ type: 'market.mcpToolsChanged', serverId: catalogServer.id, changes: null })
    svc.receive({
      type: 'market.mcpCheckChanged',
      serverId: catalogServer.id,
      check: { state: 'connected' },
    })
    svc.receive({ type: 'market.discoveryChanged' })
    svc.receive({ type: 'market.keysChanged' })
    assert.ok(emitted.some((e) => e.data?.event === 'servers.changed' && e.data?.scope === 'tools'))
    assert.ok(
      emitted.some((e) => e.data?.event === 'servers.changed' && e.data?.scope === 'checks'),
    )
    assert.ok(
      emitted.some((e) => e.data?.event === 'servers.changed' && e.data?.scope === 'terminal'),
    )
    assert.ok(
      emitted.some((e) => e.data?.event === 'servers.changed' && e.data?.scope === 'servers'),
    )

    const afterDisconnect = await svc.handle(0, 23, {
      action: 'servers.oauthDisconnect',
      serverId: oauthCatalogServer.id,
      confirm: true,
    })
    assert.equal(afterDisconnect.status?.connectionState, 'disconnected')

    // 7. Community listing detail -> install -> checkUpdate -> update.
    for (const legacyId of ['legacyag23', 'legacypl23']) {
      await assert.rejects(
        () => svc.handle(0, 23, { action: 'servers.community', listingId: legacyId }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        () =>
          svc.handle(0, 231, {
            action: 'servers.installCommunity',
            listingId: legacyId,
            agents: 'all',
          }),
        { code: 'operation_restricted' },
      )
    }
    const commDetail = await svc.handle(0, 24, {
      action: 'servers.community',
      listingId: 'abcdefgh23',
    })
    assert.equal(commDetail.state, 'listed')
    assert.equal(commDetail.hasServer, true)
    assert.equal(commDetail.serverDetail?.kind, 'catalog')

    const commInstalled = await svc.handle(0, 25, {
      action: 'servers.installCommunity',
      listingId: 'abcdefgh23',
      agents: 'all',
      values: { ACME_TOKEN: SECRET_CANARY },
    })
    assertNoSecrets(commInstalled, 'community install')
    assert.equal(commInstalled.kind, 'installed')
    assert.equal(commInstalled.installed.source, 'kettu')
    assert.equal(commInstalled.installed.version, '1.0.0')

    communityVersion = '1.1.0'
    const updateCheck = await svc.handle(0, 26, {
      action: 'servers.checkUpdate',
      serverId: 'kettu:abcdefgh23',
    })
    assert.equal(updateCheck.hasUpdate, true)
    assert.equal(updateCheck.latestVersion, '1.1.0')

    const commUpdated = await svc.handle(0, 27, {
      action: 'servers.installCommunity',
      listingId: 'abcdefgh23',
      update: true,
    })
    assert.equal(commUpdated.installed.version, '1.1.0')

    // 8. Terminal takeover full lifecycle (list -> plan -> on -> drift -> resolve -> backups -> restore -> offPlan -> off).
    const termList = await svc.handle(0, 28, { action: 'servers.terminalList' })
    assert.equal(termList.rows.length, 2)
    assert.equal(termList.rows[0].on, false)
    assert.equal(termList.rows[1].label, 'Cursor')

    const plan = await svc.handle(0, 29, { action: 'servers.terminalPlan', target: 'codex' })
    assert.match(plan.planHandle, /^srvterm_[0-9a-f]{32}$/)
    assert.equal(JSON.stringify(plan).includes('host-plan-secret-1'), false)

    const turnedOn = await svc.handle(0, 30, {
      action: 'servers.terminalOn',
      target: 'codex',
      planHandle: plan.planHandle,
      confirm: true,
    })
    assert.equal(turnedOn.rows[0].on, true)
    // Reusing one-shot plan handle fails.
    await assert.rejects(
      () =>
        svc.handle(0, 31, {
          action: 'servers.terminalOn',
          target: 'codex',
          planHandle: plan.planHandle,
          confirm: true,
        }),
      { code: 'not_found' },
    )

    const drift = await svc.handle(0, 32, {
      action: 'servers.terminalDrift',
      target: 'app:cursor',
    })
    assert.equal(drift.drifts.length, 1)
    const resolved = await svc.handle(0, 33, {
      action: 'servers.terminalResolve',
      target: 'app:cursor',
      choices: { context7: 'kettu' },
      confirm: true,
    })
    assert.equal(resolved.rows[1].changed, 0)

    const backups = await svc.handle(0, 34, {
      action: 'servers.terminalBackups',
      target: 'app:cursor',
    })
    assert.equal(backups.backups.length, 1)
    await svc.handle(0, 35, {
      action: 'servers.terminalRestore',
      target: 'app:cursor',
      backupId: 'bkp-1',
      confirm: true,
    })

    const offPlan = await svc.handle(0, 36, {
      action: 'servers.terminalOffPlan',
      target: 'codex',
    })
    assert.deepEqual(offPlan.removed, ['context7'])
    const turnedOff = await svc.handle(0, 37, {
      action: 'servers.terminalOff',
      target: 'codex',
      confirm: true,
    })
    assert.equal(turnedOff.rows[0].on, false)

    // 9. Uninstall (requires confirm:true, refuses plugin servers, prunes keys).
    await assert.rejects(
      () =>
        svc.handle(0, 38, {
          action: 'servers.uninstall',
          serverId: pluginServer.id,
          confirm: true,
        }),
      { code: 'operation_restricted' },
    )
    const removed = await svc.handle(0, 39, {
      action: 'servers.uninstall',
      serverId: 'kettu:abcdefgh23',
      confirm: true,
    })
    assert.equal(removed.removed, true)
    assert.equal(keyStore.state()['kettu:abcdefgh23'], undefined)

    // 10. Cloud off restricts community listing read.
    cloudOn = false
    await assert.rejects(
      () => svc.handle(0, 40, { action: 'servers.community', listingId: 'abcdefgh23' }),
      { code: 'operation_restricted' },
    )

    // 14. Community `.mcpb` two-step prepare -> commit (secret split), blocked, cancel, auto-update,
    //     local `.mcpb` prepareLocal -> commit -> re-install, and close() cleanup.
    cloudOn = true
    const commBundle = await svc.handle(0, 60, {
      action: 'servers.community',
      listingId: 'bun234567a',
      refresh: true,
    })
    assert.equal(commBundle.state, 'listed')
    assert.equal(commBundle.hasBundle, true)
    assert.equal(commBundle.hasServer, false)
    assert.deepEqual(commBundle.bundle, { from: 'upload', size: 4096, host: null })

    // Blocked bundle stages no handle.
    bundleBlockedReason = 'Node.js >= 20 required'
    const blockedPrep = await svc.handle(0, 61, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
    })
    assert.equal(blockedPrep.autoCommitted, false)
    assert.equal(blockedPrep.plan.handle, null)
    assert.equal(blockedPrep.plan.blocked, 'Node.js >= 20 required')
    bundleBlockedReason = null

    // Prepare -> cancel cleans up staged bundle on host.
    const cancelPrep = await svc.handle(0, 62, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
    })
    assertNoSecrets(cancelPrep, 'bundlePrepare cancelable')
    assert.equal(cancelPrep.autoCommitted, false)
    assert.match(cancelPrep.plan.handle, /^srvbun_[0-9a-f]{32}$/)
    await svc.handle(0, 63, {
      action: 'servers.bundleCancel',
      handle: cancelPrep.plan.handle,
    })
    assert.equal(bundleCancelledTokens.at(-1), BUNDLE_TOKEN_CANARY)

    // Prepare -> commit splits args to bundleCommit and secret env to encrypted key store.
    const commPrep = await svc.handle(0, 64, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
    })
    assertNoSecrets(commPrep, 'bundlePrepare community')
    assert.equal(commPrep.plan.inputs.length, 2)
    // Missing required input rejected before commit.
    await assert.rejects(
      () =>
        svc.handle(0, 65, {
          action: 'servers.bundleCommit',
          handle: commPrep.plan.handle,
          confirm: true,
          agents: 'all',
          values: { folder: '/docs' },
        }),
      { code: 'invalid_request' },
    )
    const commPrep2 = await svc.handle(0, 66, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
    })
    const commBundleInstalled = await svc.handle(0, 67, {
      action: 'servers.bundleCommit',
      handle: commPrep2.plan.handle,
      confirm: true,
      agents: ['codex'],
      values: { folder: '/docs', api_key: SECRET_CANARY },
    })
    assertNoSecrets(commBundleInstalled, 'bundleCommit community')
    assert.equal(commBundleInstalled.kind, 'installed')
    assert.equal(commBundleInstalled.serverId, 'kettu:bun234567a')
    assert.equal(commBundleInstalled.hasBundle, true)
    assert.deepEqual(commBundleInstalled.installed.agents, ['codex'])
    // Secret must NEVER be sent to bundleCommit args, only to encrypted key store.
    assert.deepEqual(bundleCommittedCalls.at(-1), { folder: '/docs' })
    assert.equal(keyStore.values()['kettu:bun234567a']?.BUNDLE_API_KEY, SECRET_CANARY)

    // Community `.mcpb` update with autoCommitIfReady=true auto-commits when kept keys cover required inputs.
    bundleListingVersion = '1.1.0'
    const autoUpd = await svc.handle(0, 68, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
      update: true,
      autoCommitIfReady: true,
    })
    assert.equal(autoUpd.autoCommitted, true)
    assert.equal(autoUpd.detail.installed.version, '1.1.0')
    assert.deepEqual(autoUpd.detail.installed.agents, ['codex'])

    // When a new required input is introduced, autoCommitIfReady returns a form plan and validates number min/max.
    bundleListingVersion = '1.2.0'
    bundleExtraRequired = true
    const formUpd = await svc.handle(0, 69, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
      update: true,
      autoCommitIfReady: true,
    })
    assert.equal(formUpd.autoCommitted, false)
    assert.equal(formUpd.plan.update, true)
    const apiInput = formUpd.plan.inputs.find((i) => i.key === 'api_key')
    assert.equal(apiInput.keptInStore, true)
    assert.equal(apiInput.previousValue, null)
    // Out-of-range port fails validation.
    await assert.rejects(
      () =>
        svc.handle(0, 70, {
          action: 'servers.bundleCommit',
          handle: formUpd.plan.handle,
          confirm: true,
          values: { folder: '/docs', port: '80' },
        }),
      { code: 'invalid_request' },
    )
    const formUpd2 = await svc.handle(0, 71, {
      action: 'servers.bundlePrepare',
      source: 'community',
      listingId: 'bun234567a',
      update: true,
      autoCommitIfReady: true,
    })
    const formCommitted = await svc.handle(0, 72, {
      action: 'servers.bundleCommit',
      handle: formUpd2.plan.handle,
      confirm: true,
      values: { folder: '/docs', port: '8080' },
    })
    assert.equal(formCommitted.installed.version, '1.2.0')
    bundleExtraRequired = false

    // Local `.mcpb` install (both Windows and POSIX paths accepted) persists cleanly and replaces on re-install.
    const localPath = path.join(root, 'local-bundle.mcpb')
    const localPrep = await svc.handle(0, 73, {
      action: 'servers.bundlePrepare',
      source: 'local',
      path: localPath,
    })
    assertNoSecrets(localPrep, 'bundlePrepare local')
    assert.equal(localPrep.autoCommitted, false)
    assert.equal(localPrep.plan.source, 'local')
    const localCommitted = await svc.handle(0, 74, {
      action: 'servers.bundleCommit',
      handle: localPrep.plan.handle,
      confirm: true,
      agents: 'all',
      values: { root: '/data/docs', secret_tok: SECRET_CANARY },
    })
    assertNoSecrets(localCommitted, 'bundleCommit local')
    assert.equal(localCommitted.kind, 'installed')
    assert.equal(localCommitted.installed.version, '1.0.0')
    assert.equal(keyStore.values()[localCommitted.serverId]?.LOCAL_BUNDLE_TOKEN, SECRET_CANARY)

    // Re-installing the same local `.mcpb` replaces in place without creating duplicates.
    const countBeforeReinstall = currentSettings.marketplace.mcp.length
    const localPrep2 = await svc.handle(0, 75, {
      action: 'servers.bundlePrepare',
      source: 'local',
      path: '/remote/linux/local-bundle.mcpb',
    })
    const localCommitted2 = await svc.handle(0, 76, {
      action: 'servers.bundleCommit',
      handle: localPrep2.plan.handle,
      confirm: true,
      agents: ['claude-code'],
      values: { root: '/data/docs-v2' },
    })
    assert.equal(localCommitted2.serverId, localCommitted.serverId)
    assert.equal(currentSettings.marketplace.mcp.length, countBeforeReinstall)

    // Stage one more bundle and verify close() cancels it on host.
    const danglingPrep = await svc.handle(0, 77, {
      action: 'servers.bundlePrepare',
      source: 'local',
      path: localPath,
    })
    assert.ok(danglingPrep.plan.handle)
    const cancelsBeforeClose = bundleCancelledTokens.length

    await svc.close()
    assert.equal(bundleCancelledTokens.length, cancelsBeforeClose + 1)

    // 15. Remote host contract: OAuth, community cloud, bundle, projects (POSIX on Windows),
    //     keys, settings edits (with old-host mcpEdit fallback), and uninstall all work without
    //     local `ctx.profile`, `LiveSettings`, or `LiveMcpInstall`.
    {
      let remoteMcp = []
      const remoteCloudEnabled = true
      let rejectMcpEditOnce = true
      const remoteKeys = new Map()
      const remoteRpc = []

      const remoteAdmin = {
        async getSettings() {
          return {
            marketplace: { mcp: structuredClone(remoteMcp), skills: [] },
            cloud: { enabled: remoteCloudEnabled, marketplaceCatalog: true },
          }
        },
        async updateSettings(patch) {
          if (patch.marketplace?.mcpEdit) {
            if (rejectMcpEditOnce) {
              rejectMcpEditOnce = false
              throw new Error('Unknown setting "marketplace.mcpEdit"')
            }
            const edit = patch.marketplace.mcpEdit
            if (edit.remove) {
              const rmSet = new Set(edit.remove)
              remoteMcp = remoteMcp.filter((s) => !rmSet.has(s.id))
            }
            if (edit.put) {
              for (const item of edit.put) {
                const idx = remoteMcp.findIndex((s) => s.id === item.id)
                if (idx >= 0) remoteMcp[idx] = structuredClone(item)
                else remoteMcp.push(structuredClone(item))
              }
            }
          } else if (patch.marketplace?.mcp) {
            remoteMcp = structuredClone(patch.marketplace.mcp)
          }
          return {
            marketplace: { mcp: structuredClone(remoteMcp), skills: [] },
            cloud: { enabled: remoteCloudEnabled, marketplaceCatalog: true },
          }
        },
        async setKeys({ serverId, values }) {
          const next = new Map(remoteKeys.get(serverId))
          for (const [k, v] of Object.entries(values)) {
            if (v === null) next.delete(k)
            else next.set(k, v)
          }
          if (next.size > 0) remoteKeys.set(serverId, next)
          else remoteKeys.delete(serverId)
          return Object.fromEntries([...remoteKeys].map(([id, m]) => [id, [...m.keys()]]))
        },
      }

      const remoteCtx = {
        get profile() {
          throw new Error('operation_restricted')
        },
        locale: () => 'en',
        cloud: () => false,
        emit: () => {},
        session: () => '',
        listed: () => false,
        port: {
          async request(method, params) {
            remoteRpc.push([method, structuredClone(params)])
            if (method === 'projects.list') {
              return [{ path: '/home/linux-user/repo', name: 'repo' }]
            }
            if (method === 'market.keys') {
              return Object.fromEntries([...remoteKeys].map(([id, m]) => [id, [...m.keys()]]))
            }
            return ctx.port.request(method, params)
          },
        },
      }

      const remoteSvc = new MarketServers(remoteCtx, undefined, undefined, remoteAdmin)
      // Remote catalog install succeeds even with old-host mcpEdit fallback.
      const remInst = await remoteSvc.handle(0, 1, {
        action: 'servers.install',
        serverId: oauthCatalogServer.id,
        agents: 'all',
        connectOAuth: true,
      })
      assert.equal(remInst.kind, 'installed')
      assert.equal(remInst.canMutate, true)
      assert.equal(remInst.oauth?.phase, 'waiting')
      assert.equal(
        remoteRpc.some(([m, p]) => m === 'market.connect' && p?.openOnHost === true),
        true,
      )

      // Remote OAuth reopen works without local ctx.profile.
      const remReopen = await remoteSvc.handle(0, 2, {
        action: 'servers.oauthReopen',
        serverId: oauthCatalogServer.id,
      })
      assert.equal(remReopen.opened, true)

      // Complete OAuth login so fresh rollback is cleared, then test remote POSIX project scoping + disconnect.
      remoteSvc.receive({
        type: 'market.connectionChanged',
        serverId: oauthCatalogServer.id,
        loginId: LOGIN_ID_CANARY,
        connection: { state: 'connected', account: 'alice@remote.test' },
      })
      const projHandle = remInst.availableProjects[0].handle
      const remProj = await remoteSvc.handle(0, 3, {
        action: 'servers.setProjects',
        serverId: oauthCatalogServer.id,
        mode: 'only',
        projectHandles: [projHandle],
      })
      assert.equal(remProj.installed.projects.mode, 'only')
      assert.equal(remoteMcp[0].projects.paths[0], '/home/linux-user/repo')

      await remoteSvc.handle(0, 4, {
        action: 'servers.oauthDisconnect',
        serverId: oauthCatalogServer.id,
        confirm: true,
      })
      // Re-connecting an already-installed server and cancelling preserves the server.
      await remoteSvc.handle(0, 5, {
        action: 'servers.oauthConnect',
        serverId: oauthCatalogServer.id,
      })
      await remoteSvc.handle(0, 50, {
        action: 'servers.oauthCancel',
        serverId: oauthCatalogServer.id,
      })
      assert.equal(
        remoteMcp.some((s) => s.id === oauthCatalogServer.id),
        true,
      )

      // Remote community listing respects remote host's cloud.enabled (not local ctx.cloud() === false).
      const remComm = await remoteSvc.handle(0, 6, {
        action: 'servers.community',
        listingId: 'bun234567a',
      })
      assert.equal(remComm.state, 'listed')
      assert.equal(remComm.hasBundle, true)

      // Remote setKeys + uninstall work via remoteAdmin.
      const remCat = await remoteSvc.handle(0, 7, {
        action: 'servers.install',
        serverId: catalogServer.id,
        agents: 'all',
        values: { CONTEXT7_API_KEY: SECRET_CANARY },
      })
      assert.deepEqual(remCat.installed.keysSet, ['CONTEXT7_API_KEY'])
      assert.equal(remoteKeys.get(catalogServer.id)?.get('CONTEXT7_API_KEY'), SECRET_CANARY)
      await remoteSvc.handle(0, 8, {
        action: 'servers.setKeys',
        serverId: catalogServer.id,
        values: { CONTEXT7_API_KEY: null },
      })
      assert.equal(remoteKeys.has(catalogServer.id), false)
      await remoteSvc.handle(0, 9, {
        action: 'servers.uninstall',
        serverId: catalogServer.id,
        confirm: true,
      })
      assert.equal(
        remoteMcp.some((s) => s.id === catalogServer.id),
        false,
      )

      // 16. End-to-end detectSignIn (registry search fallback + post-click HTTP install auto-detect
      //     + fresh OAuth rollback on cancel + installed server detectSignIn + standalone URL probe
      //     + 1-click terminalRestore without redundant confirm).
      const searchRes = await remoteSvc.handle(0, 10, {
        action: 'servers.search',
        query: 'search-only',
      })
      assert.equal(searchRes.items.length, 1)
      assert.equal(searchRes.items[0].id, 'io.github.example/http-probe')
      assert.equal(searchRes.items[0].hasOAuth, false)

      // Installing HTTP registry server auto-detects OAuth (post-click) and starts fresh OAuth flow.
      const probeInstalled = await remoteSvc.handle(0, 11, {
        action: 'servers.install',
        serverId: 'io.github.example/http-probe',
        agents: 'all',
      })
      assert.equal(probeInstalled.kind, 'installed')
      assert.equal(probeInstalled.spec.hasOAuth, true)
      assert.equal(probeInstalled.spec.oauthFlow, 'browser')
      assert.equal(probeInstalled.oauth?.phase, 'waiting')

      // Cancelling the fresh OAuth install rolls back the half-installed server (upstream connectServer parity).
      await remoteSvc.handle(0, 12, {
        action: 'servers.oauthCancel',
        serverId: 'io.github.example/http-probe',
      })
      assert.equal(
        remoteMcp.some((s) => s.id === 'io.github.example/http-probe'),
        false,
      )

      // Installed manual HTTP server without OAuth: servers.detectSignIn persists oauth + starts login.
      const manualRemId = 'manual:77777777-7777-4777-8777-777777777777'
      remoteMcp.push({
        id: manualRemId,
        name: 'manual-rem',
        title: 'Manual Remote',
        source: 'manual',
        version: null,
        spec: {
          type: 'http',
          transport: 'streamable-http',
          url: 'https://no-oauth.example.test/mcp',
          headers: [],
        },
        agents: 'all',
        on: true,
      })
      const noOauthDet = await remoteSvc.handle(0, 13, {
        action: 'servers.detectSignIn',
        serverId: manualRemId,
      })
      assert.equal(noOauthDet.detected, false)
      assert.equal(noOauthDet.oauthFlow, null)
      assert.equal(noOauthDet.detail.spec.hasOAuth, false)

      // Updating endpoint URL to an OAuth-capable endpoint with detectSignIn:true attaches OAuth.
      const epUpd = await remoteSvc.handle(0, 14, {
        action: 'servers.setEndpoint',
        serverId: manualRemId,
        url: 'https://device.example.test/mcp',
        headers: [],
        detectSignIn: true,
      })
      assert.equal(epUpd.spec.hasOAuth, true)
      assert.equal(epUpd.spec.oauthFlow, 'device')

      // Standalone URL detectSignIn probe works without serverId.
      const urlDet = await remoteSvc.handle(0, 15, {
        action: 'servers.detectSignIn',
        url: 'https://probe.example.test/mcp',
        headers: [{ name: 'X-Team', value: 'eng' }],
      })
      assert.equal(urlDet.serverId, null)
      assert.equal(urlDet.detected, true)
      assert.equal(urlDet.oauthFlow, 'browser')

      // 1-click terminalRestore works without extra confirm field.
      const restRes = await remoteSvc.handle(0, 16, {
        action: 'servers.terminalRestore',
        target: 'codex',
        backupId: 'bkp-1',
      })
      assert.equal(restRes.action, 'servers.terminalRestore')

      await remoteSvc.close()
    }

    await installer.close()
  } finally {
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [serversMod, installMod, settingsMod, digestMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-servers.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-mcp-install.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
      server.ssrLoadModule(
        path.resolve(import.meta.dirname, '../../../src/agent-host/mcp-router/tool-diff-digest.ts'),
      ),
    ])
    await verifyMarketServers({
      MarketServers: serversMod.MarketServers,
      LiveMcpInstall: installMod.LiveMcpInstall,
      DEFAULT_SETTINGS: settingsMod.DEFAULT_SETTINGS,
      toolDiffDigest: digestMod.toolDiffDigest,
    })
    console.log('Live market servers checks passed.')
  } finally {
    await server.close()
  }
}
