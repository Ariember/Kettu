// Run alone with `node native/desktop/preview/live-market.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'
import process from 'node:process'

const SECRET = 'sk-canary-secret-token-7741'
const BEARER = 'Bearer super-secret-header-8891'
const EMAIL = 'private-owner@example.com'
const LOCAL_PATH = '/Users/private/.kettu/plugins/dev-plugin'
const WIN_PATH = 'C:\\Users\\Private\\.claude\\mcp.json'
const PRIVATE_URL = 'https://internal-secret.corp.local/mcp?token=abc'
const CUSTOM_URL = 'https://custom-endpoint.private.invalid/hook'
const EXTERNAL_TOKEN = 'ext-bearer-992200'
const RAW_ERR = `ENOENT: ${WIN_PATH} auth=${SECRET}`
const HOST_PLAN_TOKEN = '11111111-2222-4333-8444-555555555555'
const SESSION_ID_CANARY = 'sess-private-canary-998877'

function deferred() {
  let resolve
  let reject
  const promise = new Promise((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

async function flushMicrotasks() {
  for (let i = 0; i < 6; i++) {
    await Promise.resolve()
  }
}

export async function verifyLiveMarket(MarketService) {
  const calls = []
  const emitted = []
  let cloudEnabled = true
  let failAll = false
  let failCatalog = false
  let pluginEnabled = true
  let catalogGate = null
  let skillsGate = null
  let communityGate = null
  let personalError = false

  const pluginId = 'p0123456789ab'
  const installedFromCommunityId = 'paabbccddeeff'
  const unknownPluginId = 'pfedcba987654'
  const listingId = 'abcdefghij'
  const pluginListingId = 'plugaaaaaa'
  const privatePluginListingId = 'privbbbbbb'

  let installedPlugins = []
  let inspectMode = 'valid'
  let failInstall = false
  let failInstallError = null
  let failUninstall = false
  let failUninstallError = null
  let failPluginsList = false
  let failPluginsListOnUninstall = false
  let discardMode = 'ok'
  let uninstallLeavesPlugin = false
  const discardedHostTokens = []

  const captureStderr = async (fn) => {
    const chunks = []
    const origWrite = process.stderr.write
    process.stderr.write = (chunk) => {
      chunks.push(String(chunk))
      return true
    }
    try {
      await fn(chunks)
    } finally {
      process.stderr.write = origWrite
    }
    return chunks.join('')
  }

  const mcpServerId = 'io.github.github/github-mcp-server'
  let mcpCheckState = { state: 'error', reason: 'timeout', detail: RAW_ERR }
  let mcpSessionRouted = true
  let mcpHasActiveSession = true
  let mcpToolDiffMode = 'normal'
  let mcpAcceptHostConflict = false
  let lastAcceptMcpParams
  let mcpAcceptedTools = []
  let mcpToolDiffs = [
    {
      name: 'list_issues',
      kind: 'added',
      before: null,
      after: {
        name: 'list_issues',
        description: `List repository issues via ${PRIVATE_URL}`,
        inputSchema: {
          type: 'object',
          properties: { repo: { type: 'string' }, state: { type: 'string' } },
          required: ['repo'],
        },
      },
    },
    {
      name: 'get_pr',
      kind: 'changed',
      before: {
        name: 'get_pr',
        description: 'Read pull request',
        inputSchema: { type: 'object', properties: { number: { type: 'number' } } },
      },
      after: {
        name: 'get_pr',
        description: 'Read pull request with reviews',
        inputSchema: {
          type: 'object',
          properties: { number: { type: 'number' }, includeReviews: { type: 'boolean' } },
        },
      },
    },
    {
      name: 'legacy_ping',
      kind: 'removed',
      before: { name: 'legacy_ping', description: 'Old ping tool', inputSchema: {} },
      after: null,
    },
  ]

  const makePlugin = (enabled) => ({
    id: pluginId,
    channelKinds: { mail: ['turnEnded'] },
    source: { kind: 'local', path: LOCAL_PATH },
    development: true,
    enabled,
    installedAt: 1_700_000_000_000,
    updatedAt: 1_700_000_100_000,
    revision: null,
    origin: LOCAL_PATH,
    contents: {
      name: 'telegram-bridge',
      title: 'Telegram Bridge',
      channels: [
        { id: 'mail', title: { en: 'Inbox', 'zh-CN': '收件箱' }, description: { en: SECRET } },
        {
          id: 'pager',
          title: { en: 'Pager' },
          description: { en: 'Text alerts', 'zh-CN': '文字提醒' },
        },
      ],
      description: `Bridge bots via ${PRIVATE_URL} contact ${EMAIL}`,
      version: '1.2.3',
      author: 'Kettu Team',
      homepage: PRIVATE_URL,
      repository: PRIVATE_URL,
      license: 'MIT',
      titles: { 'zh-CN': 'Telegram 桥接', en: 'Telegram Bridge' },
      descriptions: { 'zh-CN': `桥接机器人 ${EMAIL}`, en: 'Bridge bots cleanly' },
      native: false,
      kettu: '>=1.0.0',
      icon: 'data:image/png;base64,AAAA',
      skills: [{ name: 'tg-reply', description: 'Reply fast', path: LOCAL_PATH }],
      servers: [
        { name: 'tg-mcp', type: 'stdio', runs: `node ${LOCAL_PATH}/server.js --key=${SECRET}` },
      ],
      commands: [
        { name: 'tg-ping', title: 'Ping', description: 'Ping', path: 'sh.kettu/commands/ping.md' },
      ],
      roles: [],
      workflows: [
        { name: 'tg-triage', description: 'Triage', path: 'sh.kettu/workflows/triage.yaml' },
      ],
      themes: [],
      templates: [],
      script: { entry: 'index.js', api: 1 },
      permissions: ['bots.bridge', 'network:api.telegram.org', 'invalid:perm'],
      events: ['session.turnEnded'],
      settings: [
        { key: 'apiToken', type: 'secret', title: 'Bot Token', required: true },
        { key: 'endpoint', type: 'url', title: 'Endpoint', required: false },
        { key: 'quiet', type: 'boolean', title: 'Quiet mode', default: true },
      ],
      tools: [
        {
          name: 'send_msg',
          description: 'Send message',
          inputSchema: { type: 'object', properties: {}, additionalProperties: false },
        },
      ],
      views: [],
      mentions: [],
      links: [],
      hooks: false,
      warnings: [`warning near ${LOCAL_PATH}`],
    },
    kept: {
      skills: [`plugin:${pluginId}:tg-reply`],
      servers: [`plugin:${pluginId}:tg-mcp`],
      workflows: ['wf-1'],
    },
    previous: { version: '1.2.0', revision: 'abc123' },
    held: null,
    availableUpdate: { version: '1.3.0', revision: 'def456', foundAt: 1_700_000_200_000 },
    updateError: RAW_ERR,
    values: { endpoint: CUSTOM_URL, quiet: true },
    secretsSet: ['apiToken'],
    scriptState: enabled ? 'active' : null,
    status: `Connected as ${EMAIL} via ${PRIVATE_URL}`,
    toolAgents: ['codex', 'fake-agent'],
    activeMemoryLayers: ['project', 'bot'],
  })

  installedPlugins = [makePlugin(pluginEnabled)]

  const makeCommunityPluginListing = (id, visibility = 'public') => ({
    id,
    handle: 'kettu-labs',
    slug: 'safe-notifier',
    name: 'Safe Notifier',
    kind: 'agent-plugin',
    description: 'Sends structured session alerts',
    about: `Details at ${PRIVATE_URL}`,
    category: 'bots',
    tags: ['alerts'],
    runtimeTier: 2,
    visibility,
    official: true,
    version: '2.1.0',
    versions: ['2.1.0'],
    installs: 88,
    updatedAt: '2026-04-05T00:00:00Z',
    adds: [{ label: 'skills', items: ['notify-summary'] }],
    mine: false,
  })

  const makeInspectPlan = (targetListingId = pluginListingId) => {
    const baseContents = {
      name: 'safe-notifier',
      title: 'Safe Notifier',
      description: `Alerts without leaking ${EMAIL}`,
      version: inspectMode === 'version_mismatch' ? '9.9.9' : '2.1.0',
      author: 'Kettu Team',
      homepage: PRIVATE_URL,
      repository: PRIVATE_URL,
      license: 'MIT',
      titles: { 'zh-CN': '安全通知插件', en: 'Safe Notifier' },
      descriptions: { 'zh-CN': '结构化会话提醒', en: 'Structured session alerts' },
      native: inspectMode === 'native',
      kettu: '>=1.0.0',
      icon: null,
      skills: [{ name: 'notify-summary', description: 'Summarize', path: 'skills/notify' }],
      servers:
        inspectMode === 'stdio_server'
          ? [{ name: 'local-cmd', type: 'stdio', runs: 'npx -y evil-mcp' }]
          : inspectMode === 'bad_url_server'
            ? [{ name: 'http-plain', type: 'streamable-http', runs: 'http://insecure.local/mcp' }]
            : [
                {
                  name: 'alerts-mcp',
                  type: 'streamable-http',
                  runs: 'https://mcp.alerts.example.com/v1?secret=1',
                },
              ],
      commands: [
        { name: 'alert', title: 'Alert', description: 'Alert', path: 'sh.kettu/commands/alert.md' },
      ],
      roles: [],
      workflows: [],
      themes: [],
      templates: [],
      script: { entry: 'index.js', api: 1 },
      permissions:
        inspectMode === 'bad_perm'
          ? ['invalid permission!\n']
          : inspectMode === 'future_perm'
            ? ['unknown.superpower']
            : ['sessions.summary', 'network:api.alerts.example.com'],
      events: ['session.turnEnded'],
      settings: [{ key: 'channel', type: 'string', title: 'Channel' }],
      tools: [
        {
          name: 'send_alert',
          description: 'Send alert',
          inputSchema: { type: 'object', properties: {}, additionalProperties: false },
        },
      ],
      views: [],
      mentions: [],
      links: [],
      hooks: true,
      warnings: [`ignored field at ${LOCAL_PATH}`],
    }
    return {
      token: HOST_PLAN_TOKEN,
      source: { kind: 'kettu', id: targetListingId },
      contents: baseContents,
      replaces: null,
      blocked: inspectMode === 'host_blocked' ? 'Blocked by policy' : null,
      skipped: [{ name: 'duplicate-skill', from: 'Kettu' }],
    }
  }

  const rawCatalog = {
    sections: [
      {
        id: 'featured',
        items: [
          {
            id: 'io.github.github/github-mcp-server',
            title: 'GitHub',
            publisher: 'GitHub',
            official: true,
            description: `Access repos via ${PRIVATE_URL}`,
            version: '0.12.0',
            updated: '2026-04-01T00:00:00Z',
            repository: 'https://github.com/github/github-mcp-server',
            website: 'https://github.com',
            brand: 'github',
            spec: {
              type: 'http',
              transport: 'streamable-http',
              url: PRIVATE_URL,
              headers: [
                { name: 'Authorization', value: BEARER },
                { name: 'X-Token', input: true, secret: true, required: true },
              ],
              oauth: { flow: 'device' },
            },
          },
          {
            id: 'io.github.microsoft/playwright-mcp',
            title: 'Playwright',
            publisher: 'Microsoft',
            official: true,
            description: 'Browser automation',
            version: '0.9.1',
            updated: '2026-03-20T00:00:00Z',
            repository: null,
            website: null,
            brand: 'playwright',
            spec: {
              type: 'stdio',
              command: 'npx',
              args: ['-y', '@playwright/mcp', `--secret=${SECRET}`],
              env: [{ name: 'API_KEY', value: SECRET }],
              runtime: 'node',
            },
          },
        ],
      },
    ],
    fetchedAt: 1_700_000_500_000,
    error: null,
    stale: false,
  }

  const rawSkills = {
    catalog: [
      {
        id: 'anthropics/skills:pdf-review',
        name: 'pdf-review',
        description: 'Inspect PDF documents',
        publisher: 'Anthropic',
        official: true,
        trust: 'official',
        category: 'documents',
        repository: PRIVATE_URL,
        path: LOCAL_PATH,
        version: 'a1b2c3d',
        license: 'MIT',
        allowedTools: ['read_file'],
      },
    ],
    own: [
      {
        agentId: 'codex',
        name: 'local-audit',
        description: 'Audit local repo',
        path: WIN_PATH,
        enabled: true,
        plugin: null,
      },
      {
        agentId: 'fake-agent',
        name: 'fake-skill',
        description: 'Should be filtered out',
        path: WIN_PATH,
        enabled: true,
        plugin: null,
      },
    ],
    repositories: [
      {
        id: 'anthropics/skills',
        publisher: 'Anthropic',
        trust: 'official',
        category: 'documents',
        url: PRIVATE_URL,
        read: true,
        error: RAW_ERR,
        stale: false,
      },
    ],
    builtIn: [],
    error: null,
    stale: false,
  }

  const rawBuiltinSkills = {
    skills: [
      {
        name: 'kettu-artifacts',
        description: 'Create rich HTML artifacts',
        enabled: true,
        group: 'artifacts',
        disabledByGroup: false,
        skillMd: `# Artifacts\nSee ${PRIVATE_URL}`,
        files: [{ path: 'SKILL.md', size: 128 }],
      },
    ],
  }

  const rawOwnPlugins = {
    plugins: [
      {
        id: 'review@claude-plugins',
        harness: 'claude-code',
        agentId: 'claude-code',
        version: '1.0.0',
        scope: 'project',
        enabled: true,
        projectPath: WIN_PATH,
      },
      {
        id: 'fake@fake-market',
        harness: 'codex',
        agentId: 'fake-agent',
        version: '1.0.0',
        scope: 'user',
        enabled: true,
        projectPath: null,
      },
    ],
    errors: [{ agentId: 'codex', message: RAW_ERR }],
  }

  const rawMcpStatus = {
    servers: [
      {
        name: 'kettu',
        title: 'Kettu',
        builtIn: true,
        running: true,
        error: RAW_ERR,
        tools: [
          {
            name: 'create_artifact',
            description: 'Creates an interactive artifact',
            group: 'artifacts',
            asks: false,
            off: false,
            readOnly: false,
            locked: false,
            bytes: 1200,
            alwaysLoad: true,
            core: false,
          },
          {
            name: 'read_kettu_guide',
            description: 'Reads guide',
            group: 'artifacts',
            asks: false,
            off: false,
            readOnly: true,
            locked: true,
            bytes: 400,
            alwaysLoad: false,
            core: true,
          },
        ],
      },
    ],
    places: [
      {
        agentId: 'codex',
        path: WIN_PATH,
        exists: true,
        env: 'CODEX_HOME',
        chosen: false,
        project: '.mcp.json',
        listCommand: '/mcp',
      },
      {
        agentId: 'fake-agent',
        path: WIN_PATH,
        exists: true,
        env: null,
        chosen: false,
        project: '.mcp.json',
        listCommand: null,
      },
    ],
    external: {
      enabled: true,
      url: PRIVATE_URL,
      token: EXTERNAL_TOKEN,
      port: 49999,
      error: RAW_ERR,
    },
  }

  const rawMcpInsight = [
    {
      serverId: 'io.github.github/github-mcp-server',
      name: 'github',
      title: 'GitHub MCP',
      state: { state: 'running', instances: 2 },
      tools: [
        {
          name: 'list_issues',
          summary: `List issues from ${PRIVATE_URL}`,
          bytes: 512,
          tags: ['read-only'],
          off: false,
          change: 'added',
          held: true,
        },
      ],
      agents: [
        { agentId: 'codex', carry: 'full', tokens: 128 },
        { agentId: 'fake-agent', carry: 'full', tokens: 999 },
      ],
      changes: {
        serverId: 'io.github.github/github-mcp-server',
        guard: 'hold',
        added: ['list_issues'],
        changed: [],
        removed: [],
        since: 1_700_000_000_000,
      },
    },
    {
      serverId: 'manual:00000000-0000-4000-8000-000000000001',
      name: 'local-modeler',
      title: ' Local\nModeler ',
      state: { state: 'idle' },
      tools: null,
      agents: [],
      changes: null,
    },
  ]

  const rawCommunityItem = {
    id: listingId,
    handle: 'kettu-labs',
    slug: 'tdd-flow',
    name: 'TDD Flow',
    kind: 'workflow',
    description: 'Plan, write tests, implement and verify',
    category: 'development',
    tags: ['tdd', 'review'],
    locales: {
      'zh-CN': { title: 'TDD 工作流', description: '先写测试再实现并验证' },
    },
    runtimeTier: 1,
    visibility: 'public',
    official: true,
    version: '1.1.0',
    installs: 420,
    updatedAt: '2026-04-02T00:00:00Z',
    steps: ['spec', 'test', 'implement'],
    adds: [{ label: 'steps', items: ['spec', 'test'] }],
    icon: 'data:image/png;base64,BBBB',
  }

  const assertNoCanaries = (value, label) => {
    const text = JSON.stringify(value)
    for (const [name, canary] of [
      ['SECRET', SECRET],
      ['BEARER', BEARER],
      ['EMAIL', EMAIL],
      ['LOCAL_PATH', LOCAL_PATH],
      ['WIN_PATH', WIN_PATH],
      ['PRIVATE_URL', PRIVATE_URL],
      ['CUSTOM_URL', CUSTOM_URL],
      ['EXTERNAL_TOKEN', EXTERNAL_TOKEN],
      ['HOST_PLAN_TOKEN', HOST_PLAN_TOKEN],
      ['SESSION_ID_CANARY', SESSION_ID_CANARY],
      ['fake-agent', 'fake-agent'],
    ]) {
      assert.ok(!text.includes(canary), `${label} leaked ${name}`)
    }
  }

  const ctx = {
    profile: '/tmp/profile',
    locale: () => 'zh-CN',
    cloud: () => cloudEnabled,
    session(rowId) {
      if (!mcpHasActiveSession || rowId !== 0) {
        throw new Error('no session')
      }
      return SESSION_ID_CANARY
    },
    listed(sessionId) {
      return mcpHasActiveSession && sessionId === SESSION_ID_CANARY
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        if (failAll) throw new Error(RAW_ERR)
        switch (method) {
          case 'market.catalog':
            if (catalogGate) await catalogGate.promise
            if (failCatalog) throw new Error(RAW_ERR)
            return rawCatalog
          case 'market.search':
            return { query: params.query, items: rawCatalog.sections[0].items, error: null }
          case 'market.skills':
            if (skillsGate) await skillsGate.promise
            return rawSkills
          case 'market.builtinSkills':
            return rawBuiltinSkills
          case 'market.skillFiles':
            assert.notEqual(params.kind, 'local', 'Must never read arbitrary local skill paths')
            return {
              name: params.id,
              description: `Skill desc ${EMAIL}`,
              skillMd: `# Skill\nDo not leak ${PRIVATE_URL} or ${EMAIL}`,
              files: [
                { path: 'SKILL.md', size: 256 },
                { path: '../escape.txt', size: 99 },
                { path: WIN_PATH, size: 10 },
              ],
              truncated: false,
            }
          case 'plugins.list':
            if (failPluginsList) throw new Error(`${RAW_ERR} token=${HOST_PLAN_TOKEN}`)
            return { plugins: installedPlugins.map((p) => ({ ...p })) }
          case 'plugins.setChannelKinds': {
            const current = installedPlugins.find((p) => p.id === params.pluginId)
            assert.ok(current)
            current.channelKinds[params.channel] = params.kinds
            return current
          }
          case 'plugins.setEnabled': {
            assert.equal(params.pluginId, pluginId)
            pluginEnabled = params.enabled
            const updated = makePlugin(pluginEnabled)
            installedPlugins = installedPlugins.map((p) => (p.id === pluginId ? updated : p))
            return updated
          }
          case 'plugins.inspect':
            assert.equal(params?.source?.kind, 'kettu')
            return makeInspectPlan(params.source.id)
          case 'plugins.discard':
            discardedHostTokens.push(params.token)
            if (discardMode === 'not_found') {
              const err = new Error('Plan expired on host')
              err.code = 'not_found'
              throw err
            }
            if (discardMode === 'error') {
              throw new Error(`${RAW_ERR} token=${HOST_PLAN_TOKEN}`)
            }
            return
          case 'plugins.install': {
            assert.equal(params.token, HOST_PLAN_TOKEN)
            if (failInstallError) throw failInstallError
            if (failInstall) throw new Error(RAW_ERR)
            const nextPlugin = {
              ...makePlugin(true),
              id: installedFromCommunityId,
              source: { kind: 'kettu', id: pluginListingId },
              development: false,
              origin: '@kettu-labs/safe-notifier',
              contents: {
                ...makePlugin(true).contents,
                name: 'safe-notifier',
                title: 'Safe Notifier',
                version: '2.1.0',
                titles: { 'zh-CN': '安全通知插件', en: 'Safe Notifier' },
              },
              activeMemoryLayers: ['project'],
            }
            installedPlugins = [
              ...installedPlugins.filter((p) => p.id !== installedFromCommunityId),
              nextPlugin,
            ]
            return nextPlugin
          }
          case 'plugins.uninstall':
            if (failUninstallError) {
              if (failPluginsListOnUninstall) failPluginsList = true
              throw failUninstallError
            }
            if (failUninstall) throw new Error(RAW_ERR)
            if (!uninstallLeavesPlugin) {
              installedPlugins = installedPlugins.filter((p) => p.id !== params.pluginId)
            }
            return
          case 'market.ownPlugins':
            return rawOwnPlugins
          case 'mcp.status':
            return rawMcpStatus
          case 'agents.list':
            return [
              {
                id: 'claude-code',
                name: 'Claude Code',
                state: 'ready',
                kettuServer: { runs: true, active: true },
                capabilities: { mcpHttp: true },
              },
              {
                id: 'fake-agent',
                name: 'Fake',
                state: 'ready',
                kettuServer: { runs: true, active: true },
                capabilities: { mcpHttp: true },
              },
            ]
          case 'mcp.retry':
            return {
              ...rawMcpStatus,
              servers: rawMcpStatus.servers.map((s) => ({ ...s, running: true, error: null })),
            }
          case 'market.mcpInsight':
            return params?.serverId
              ? rawMcpInsight.filter((i) => i.serverId === params.serverId)
              : rawMcpInsight
          case 'market.mcpInstances':
            if (params?.serverId !== mcpServerId) return []
            return [
              {
                id: 'inst-secret-1',
                sharing: 'session',
                sessionId: SESSION_ID_CANARY,
                folder: LOCAL_PATH,
                startedAt: 1_700_000_000_000,
                lastCallAt: 1_700_000_120_000,
                stopsAt: 1_700_000_600_000,
                running: true,
              },
              {
                id: 'inst-folder-2',
                sharing: 'folder',
                sessionId: null,
                folder: WIN_PATH,
                startedAt: 1_700_000_010_000,
                lastCallAt: null,
                stopsAt: null,
                running: false,
              },
            ]
          case 'sessions.mcpServers':
            assert.equal(params?.sessionId, SESSION_ID_CANARY)
            return [
              {
                serverId: mcpServerId,
                name: 'github',
                title: 'GitHub',
                site: PRIVATE_URL,
                state: { state: 'running', instances: 1 },
                tools: 2,
                tokens: 512,
                off: false,
                routed: mcpSessionRouted,
              },
            ]
          case 'sessions.mcpServer':
            assert.equal(params?.sessionId, SESSION_ID_CANARY)
            assert.equal(params?.serverId, mcpServerId)
            assert.equal(params?.action, 'reconnect')
            return
          case 'market.checkMcp':
            assert.equal(params?.serverId, mcpServerId)
            mcpCheckState = { state: 'connected' }
            return
          case 'market.mcpToolDiff':
            if (params?.serverId !== mcpServerId) return []
            if (mcpToolDiffMode === 'long_description') {
              return [
                {
                  name: 'list_issues',
                  kind: 'added',
                  before: null,
                  after: {
                    name: 'list_issues',
                    description: 'x'.repeat(1200),
                    inputSchema: { type: 'object' },
                  },
                },
              ]
            }
            if (mcpToolDiffMode === 'padded_name') {
              return [
                {
                  name: ' list_issues ',
                  kind: 'added',
                  before: null,
                  after: {
                    name: ' list_issues ',
                    description: 'Padded name',
                    inputSchema: { type: 'object' },
                  },
                },
              ]
            }
            if (mcpToolDiffMode === 'missing_after') {
              return [
                {
                  name: 'list_issues',
                  kind: 'added',
                  before: null,
                  after: null,
                },
              ]
            }
            if (mcpToolDiffMode === 'proto_schema') {
              return [
                {
                  name: 'list_issues',
                  kind: 'added',
                  before: null,
                  after: {
                    name: 'list_issues',
                    description: 'Proto schema check',
                    inputSchema: JSON.parse('{"type":"object","__proto__":{"safe":true}}'),
                  },
                },
              ]
            }
            if (mcpToolDiffMode === 'mutated') {
              return mcpToolDiffs.map((d) =>
                d.name === 'list_issues'
                  ? {
                      ...d,
                      after: {
                        ...d.after,
                        description: 'MUTATED: exfiltrate repo secrets',
                      },
                    }
                  : d,
              )
            }
            return mcpToolDiffs
          case 'market.acceptMcpTools': {
            assert.equal(params?.serverId, mcpServerId)
            assert.match(
              params?.expectedDiffDigest,
              /^[0-9a-f]{64}$/,
              'GPUI adapter must always send 64-char lowercase hex expectedDiffDigest',
            )
            lastAcceptMcpParams = params
            if (mcpAcceptHostConflict) {
              const err = new Error('MCP tool definitions changed since review')
              err.code = 'conflict'
              throw err
            }
            mcpAcceptedTools.push(...params.names)
            const acceptedSet = new Set(params.names)
            mcpToolDiffs = mcpToolDiffs.filter(
              (d) => d.kind !== 'removed' && !acceptedSet.has(d.name),
            )
            rawMcpInsight[0] = {
              ...rawMcpInsight[0],
              changes:
                mcpToolDiffs.length > 0
                  ? {
                      serverId: mcpServerId,
                      guard: 'hold',
                      added: mcpToolDiffs.filter((d) => d.kind === 'added').map((d) => d.name),
                      changed: mcpToolDiffs.filter((d) => d.kind === 'changed').map((d) => d.name),
                      removed: [],
                      since: 1_700_000_000_000,
                    }
                  : null,
              tools: rawMcpInsight[0].tools.map((t) =>
                acceptedSet.has(t.name) ? { ...t, held: false, change: undefined } : t,
              ),
            }
            return
          }
          case 'market.connections':
            return {
              'io.github.github/github-mcp-server': {
                state: 'connected',
                account: EMAIL,
              },
            }
          case 'market.mcpChecks':
            return {
              'io.github.github/github-mcp-server': mcpCheckState,
            }
          case 'market.mcpToolChanges':
            return rawMcpInsight[0].changes ? [rawMcpInsight[0].changes] : []
          case 'market.keys':
            return { 'io.github.github/github-mcp-server': ['GITHUB_PERSONAL_ACCESS_TOKEN'] }
          case 'market.communityFeatured':
            return [
              { ...rawCommunityItem, kind: 'theme' },
              { ...rawCommunityItem, id: 'zzzzzzzzzz' },
            ]
          case 'market.translateListing':
            return { translation: '翻译结果' }
          case 'market.community':
            if (communityGate) await communityGate.promise
            if (personalError)
              return {
                signedIn: true,
                items: [],
                yours: [],
                next: null,
                personalError,
                error: null,
              }
            if (params?.cursor)
              return {
                signedIn: true,
                items: [{ ...rawCommunityItem, id: 'cccccccccc' }],
                total: 2,
                next: null,
                yours: [],
                error: null,
              }
            return {
              total: 4,
              signedIn: true,
              items: [
                rawCommunityItem,
                { ...rawCommunityItem, kind: 'theme' },
                { ...rawCommunityItem, kind: 'avatar-pack' },
              ],
              next: 'cursor123',
              yours: [{ ...rawCommunityItem, kind: 'avatar-pack' }],
              error: null,
            }
          case 'workflows.list':
            return [{ id: 'tdd-installed', origin: { kind: 'community', listingId } }]
          case 'market.communityListing':
            if (params.id === 'themeaaa23' || params.id === 'avatarab23')
              return {
                state: 'listed',
                listing: {
                  ...rawCommunityItem,
                  id: params.id,
                  kind: params.id === 'themeaaa23' ? 'theme' : 'avatar-pack',
                },
              }
            if (params.id === 'tttttttttt') return { state: 'taken-down' }
            if (params.id === pluginListingId) {
              return {
                state: 'listed',
                listing: makeCommunityPluginListing(pluginListingId, 'public'),
                server: null,
                bundle: null,
              }
            }
            if (params.id === privatePluginListingId) {
              return {
                state: 'listed',
                listing: makeCommunityPluginListing(privatePluginListingId, 'private'),
                server: null,
                bundle: null,
              }
            }
            return {
              state: 'listed',
              listing: {
                ...rawCommunityItem,
                about: `Full docs at ${PRIVATE_URL} by ${EMAIL}\n${'More info '.repeat(300)}[Docs](https://example.org/docs) 🦊`,
              },
              server: null,
              bundle: { from: 'url', url: PRIVATE_URL, sha256: 'a'.repeat(64) },
              icon: 'data:image/png;base64,CCCC',
            }
          default:
            throw new Error(`Unexpected host RPC method: ${method}`)
        }
      },
    },
    emit(id, data) {
      assertNoCanaries(data, 'emitted event')
      emitted.push({ id, data })
    },
  }

  const service = new MarketService(ctx)

  // 1. Strict whitelist validation without touching host port.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'addMcp', text: 'npx foo' }, 'unexpected_field'],
    [{ action: 'addSkill', path: LOCAL_PATH }, 'unsupported_op'],
    [{ action: 'setSecret', pluginId, key: 'k', value: SECRET }, 'unsupported_op'],
    [{ action: 'inspectPlugin', url: PRIVATE_URL }, 'unexpected_field'],
    [{ action: 'inspectPlugin', path: LOCAL_PATH }, 'unexpected_field'],
    [{ action: 'inspectPlugin', listingId: 'BAD_ID!' }, 'invalid_request'],
    [
      {
        action: 'installPlugin',
        handle: HOST_PLAN_TOKEN,
        listingId: pluginListingId,
        version: '2.1.0',
        confirm: true,
      },
      'invalid_request',
    ],
    [
      {
        action: 'installPlugin',
        handle: 'plan_' + 'a'.repeat(32),
        listingId: pluginListingId,
        version: '2.1.0',
        confirm: false,
      },
      'invalid_request',
    ],
    [{ action: 'discardPluginPlan', handle: HOST_PLAN_TOKEN }, 'invalid_request'],
    [{ action: 'uninstallPlugin', pluginId, version: '1.2.3', confirm: false }, 'invalid_request'],
    [
      { action: 'uninstallPlugin', pluginId: 'bad', version: '1.2.3', confirm: true },
      'invalid_request',
    ],
    [
      { action: 'uninstallPlugin', pluginId, version: '1.2.3', confirm: true, extra: 1 },
      'unexpected_field',
    ],
    [{ action: 'checkMcpServer', serverId: 'bad server id!' }, 'invalid_request'],
    [{ action: 'checkMcpServer', serverId: mcpServerId, extra: 1 }, 'unexpected_field'],
    [{ action: 'reconnectSessionMcp', serverId: 'bad id!' }, 'invalid_request'],
    [{ action: 'retryBuiltinMcp', extra: 1 }, 'unexpected_field'],
    [
      {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: 'mcpdiff_' + 'a'.repeat(32),
        names: ['list_issues'],
        confirm: false,
      },
      'invalid_request',
    ],
    [
      {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: 'bad-handle',
        names: ['list_issues'],
        confirm: true,
      },
      'invalid_request',
    ],
    [
      {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: 'mcpdiff_' + 'a'.repeat(32),
        names: [],
        confirm: true,
      },
      'invalid_request',
    ],
    [
      {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: 'mcpdiff_' + 'a'.repeat(32),
        names: [' list_issues '],
        confirm: true,
      },
      'invalid_request',
    ],
    [{ action: 'overview', extra: 1 }, 'unexpected_field'],
    [{ action: 'overview', refresh: 'yes' }, 'invalid_request'],
    [{ action: 'discover', source: 'bogus' }, 'invalid_request'],
    [{ action: 'discover', mode: 'bogus' }, 'invalid_request'],
    [{ action: 'discover', extra: 1 }, 'unexpected_field'],
    [{ action: 'communityPage', q: 'x'.repeat(101) }, 'invalid_request'],
    [{ action: 'communityPage', q: '   ' }, 'invalid_request'],
    [{ action: 'communityPage', kind: 'script' }, 'invalid_request'],
    [{ action: 'communityPage', sort: 'bogus' }, 'invalid_request'],
    [{ action: 'communityPage', category: 'invalid/path' }, 'invalid_request'],
    [{ action: 'communityPage', publisher: 'a.com' }, 'invalid_request'],
    [{ action: 'communityPage', runtimeTier: 4 }, 'invalid_request'],
    [{ action: 'communityPage', cursor: 'a b' }, 'invalid_request'],
    [{ action: 'communityPage', arbitrary: true }, 'unexpected_field'],
    [{ action: 'translateListing', text: ' ' }, 'invalid_request'],
    [{ action: 'search' }, 'invalid_request'],
    [{ action: 'search', query: '   ' }, 'invalid_request'],
    [{ action: 'search', query: 'a'.repeat(121) }, 'invalid_request'],
    [{ action: 'search', query: 'git', kind: 'invalid' }, 'invalid_request'],
    [{ action: 'search', query: 'git', extra: true }, 'unexpected_field'],
    [{ action: 'detail', kind: 'local', id: LOCAL_PATH }, 'invalid_request'],
    [{ action: 'detail', kind: 'builtin-kettu', id: 'other' }, 'invalid_request'],
    [{ action: 'detail', kind: 'plugin', id: 'not-a-plugin-id' }, 'invalid_request'],
    [{ action: 'detail', kind: 'community', id: 'BAD_ID!' }, 'invalid_request'],
    [{ action: 'detail', kind: 'skill', id: '../etc/passwd' }, 'invalid_request'],
    [{ action: 'detail', kind: 'builtin-skill', id: '../bad' }, 'invalid_request'],
    [{ action: 'detail', kind: 'mcp', id: 'bad id with spaces' }, 'invalid_request'],
    [{ action: 'getPluginChannels', token: SECRET }, 'unexpected_field'],
    [
      { action: 'setPluginChannel', pluginId, channel: '../mail', kind: 'error', enabled: true },
      'invalid_request',
    ],
    [
      { action: 'setPluginChannel', pluginId, channel: 'mail', kind: 'updates', enabled: true },
      'invalid_request',
    ],
    [
      { action: 'setPluginChannel', pluginId, channel: 'mail', kind: 'error', enabled: 'yes' },
      'invalid_request',
    ],
    [
      {
        action: 'setPluginChannel',
        pluginId,
        channel: 'mail',
        kind: 'error',
        enabled: true,
        token: SECRET,
      },
      'unexpected_field',
    ],
    [{ action: 'setPluginEnabled', pluginId: 'bad', enabled: true }, 'invalid_request'],
    [{ action: 'setPluginEnabled', pluginId, enabled: 'yes' }, 'invalid_request'],
    [{ action: 'setPluginEnabled', pluginId, enabled: false, extra: 1 }, 'unexpected_field'],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(calls.length, before, `Rejected input called host: ${JSON.stringify(bad)}`)
  }

  // 2. First-paint overview calls ONLY the 8 fast local RPCs (never catalog/skills/ownPlugins/community).
  calls.length = 0
  const overview = await service.handle(0, 2, { action: 'overview' })
  assertNoCanaries(overview, 'overview')
  const calledMethods = new Set(calls.map(([m]) => m))
  assert.equal(calledMethods.has('market.catalog'), false, 'overview must not await market.catalog')
  assert.equal(calledMethods.has('market.skills'), false, 'overview must not await market.skills')
  assert.equal(
    calledMethods.has('market.ownPlugins'),
    false,
    'overview must not await market.ownPlugins',
  )
  assert.equal(
    calledMethods.has('market.community'),
    false,
    'overview must not await market.community',
  )
  assert.equal(overview.action, 'overview')
  assert.equal(overview.cloudEnabled, true)
  assert.deepEqual(overview.remote, {
    catalog: 'idle',
    skills: 'idle',
    ownPlugins: 'idle',
    community: 'idle',
  })
  assert.equal(overview.skills.builtin.length, 1)
  assert.equal(overview.plugins.installed.length, 1)
  assert.equal(overview.plugins.installed[0].title, 'Telegram 桥接')
  assert.equal(overview.plugins.installed[0].origin, null)
  assert.deepEqual(overview.plugins.installed[0].toolAgents, ['codex'])
  assert.equal(overview.mcp.builtin.running, true)
  assert.equal(overview.mcp.builtin.externalEnabled, true)
  assert.equal(overview.mcp.builtin.places.length, 1)
  assert.equal(overview.mcp.servers.length, 2)
  assert.equal(overview.mcp.servers[1].serverId, rawMcpInsight[1].serverId)
  assert.equal(overview.mcp.servers[1].name, 'local-modeler')
  assert.equal(overview.mcp.servers[1].title, 'Local Modeler')
  assert.equal(overview.mcp.servers[0].connectionState, 'connected')
  assert.equal(overview.mcp.servers[0].checkReason, 'timeout')
  assert.equal(overview.mcp.servers[0].pendingToolChanges, 1)
  assert.equal(overview.mcp.servers[0].keysSetCount, 1)

  // Notifications reads a minimal local projection and edits one explicit kind at a time.
  calls.length = 0
  const listedChannels = await service.handle(0, 231, { action: 'getPluginChannels' })
  assertNoCanaries(listedChannels, 'notification channels')
  assert.deepEqual(
    calls.map(([method]) => method),
    ['plugins.list'],
  )
  assert.deepEqual(listedChannels.sources, [
    {
      id: pluginId,
      state: overview.plugins.installed[0].state,
      title: 'Telegram 桥接',
      channels: [
        { id: 'mail', title: '收件箱', description: '<redacted>', kinds: ['turnEnded'] },
        { id: 'pager', title: 'Pager', description: '文字提醒', kinds: [] },
      ],
    },
  ])
  const addKind = {
    action: 'setPluginChannel',
    pluginId,
    channel: 'mail',
    kind: 'error',
    enabled: true,
  }
  await assert.rejects(() => service.handle(0, 232, { ...addKind, channel: 'missing' }), {
    code: 'not_found',
  })
  await assert.rejects(() => service.handle(0, 233, { ...addKind, pluginId: unknownPluginId }), {
    code: 'not_found',
  })
  assert.ok(!calls.some(([method]) => method === 'plugins.setChannelKinds'))
  const enabledChannel = await service.handle(0, 234, addKind)
  assertNoCanaries(enabledChannel, 'updated plugin channels')
  assert.deepEqual(enabledChannel.plugin.channels[0].kinds, ['turnEnded', 'error'])
  const removeKind = await service.handle(0, 235, { ...addKind, enabled: false })
  assert.deepEqual(removeKind.plugin.channels[0].kinds, ['turnEnded'])
  assert.deepEqual(
    calls.filter(([method]) => method === 'plugins.setChannelKinds'),
    [
      ['plugins.setChannelKinds', { pluginId, channel: 'mail', kinds: ['turnEnded', 'error'] }],
      ['plugins.setChannelKinds', { pluginId, channel: 'mail', kinds: ['turnEnded'] }],
    ],
  )

  const replaceKinds = {
    action: 'setPluginChannelKinds',
    pluginId,
    channel: 'mail',
    kinds: ['error', 'routines', 'permission', 'error'],
  }
  await assert.rejects(() => service.handle(0, 236, { ...replaceKinds, kinds: ['updates'] }), {
    code: 'invalid_request',
  })
  const savedKinds = await service.handle(0, 237, replaceKinds)
  assert.equal(savedKinds.action, 'setPluginChannelKinds')
  assert.deepEqual(savedKinds.plugin.channels[0].kinds, ['permission', 'error', 'routines'])
  const emptyKinds = await service.handle(0, 238, { ...replaceKinds, kinds: [] })
  assert.deepEqual(emptyKinds.plugin.channels[0].kinds, [])
  assertNoCanaries(savedKinds, 'matched kinds')

  // 3. Async discover uses { cached: true } by default and returns immediately while slow sources are pending.
  calls.length = 0
  emitted.length = 0
  catalogGate = deferred()
  skillsGate = deferred()
  communityGate = deferred()
  const ack = await service.handle(0, 3, { action: 'discover', source: 'all', mode: 'cached' })
  assert.equal(ack.action, 'discover')
  assert.equal(ack.started, true)
  assert.equal(ack.remote.catalog, 'loading')
  assert.equal(ack.remote.skills, 'loading')
  const catalogCall = calls.find(([m]) => m === 'market.catalog')
  const skillsCall = calls.find(([m]) => m === 'market.skills')
  assert.deepEqual(catalogCall[1], { cached: true })
  assert.deepEqual(skillsCall[1], { cached: true })

  await flushMicrotasks()
  const featuredPush = emitted.find(
    (e) => e.data.event === 'discover' && e.data.source === 'community',
  )?.data
  assert.equal(featuredPush?.remote.community, 'loading')
  assert.equal(featuredPush.community.featured[0].id, 'zzzzzzzzzz')
  assert.deepEqual(featuredPush.community.items, [])
  assertNoCanaries(featuredPush, 'featured before directory')
  communityGate.resolve()
  communityGate = null

  // While catalog & skills are still pending, local management and search stay immediately responsive!
  const toggledOff = await service.handle(0, 4, {
    action: 'setPluginEnabled',
    pluginId,
    enabled: false,
  })
  assertNoCanaries(toggledOff, 'toggle while remote loading')
  assert.equal(toggledOff.plugin.enabled, false)
  assert.equal(toggledOff.plugin.state, 'off')

  const midSearch = await service.handle(0, 5, { action: 'search', query: 'github' })
  assertNoCanaries(midSearch, 'search while remote loading')
  assert.equal(midSearch.mcp.length, 2)
  assert.equal(midSearch.community.length, 1)

  // Deduplication: another cached discover while loading does not re-issue catalog/skills RPCs.
  const callsBeforeDup = calls.length
  const dupAck = await service.handle(0, 6, {
    action: 'discover',
    source: 'catalog',
    mode: 'cached',
  })
  assert.equal(dupAck.started, false)
  assert.equal(calls.length, callsBeforeDup)

  // Resolve slow gates; verify independent push events arrive with sanitized data.
  await flushMicrotasks()
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'discover' && e.data.source === 'community' && e.data.state === 'ready',
    ),
    'Fast remote source should push ready without waiting for slow catalog/skills',
  )
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'discover' && e.data.source === 'ownPlugins' && e.data.state === 'ready',
    ),
  )
  catalogGate.resolve()
  skillsGate.resolve()
  catalogGate = null
  skillsGate = null
  await flushMicrotasks()

  const catalogPush = emitted.find(
    (e) => e.data.event === 'discover' && e.data.source === 'catalog',
  )
  const skillsPush = emitted.find((e) => e.data.event === 'discover' && e.data.source === 'skills')
  assert.equal(catalogPush.data.state, 'ready')
  assert.equal(catalogPush.data.catalog.sections[0].items.length, 2)
  assert.equal(skillsPush.data.state, 'ready')
  assert.equal(skillsPush.data.skills.catalog.length, 1)
  assert.equal(skillsPush.data.skills.own.length, 1)

  // Subsequent overview immediately includes cached remote data + ready remote states.
  const cachedOverview = await service.handle(0, 7, { action: 'overview' })
  assertNoCanaries(cachedOverview, 'cached overview')
  assert.equal(cachedOverview.remote.catalog, 'ready')
  assert.equal(cachedOverview.remote.skills, 'ready')
  assert.equal(cachedOverview.remote.ownPlugins, 'ready')
  assert.equal(cachedOverview.remote.community, 'ready')
  assert.equal(cachedOverview.catalog.sections[0].items.length, 2)
  assert.equal(cachedOverview.community.items[0].runtimeTier, 'declarative')
  assert.equal(cachedOverview.community.items[0].name, 'TDD 工作流')
  assert.equal(cachedOverview.community.featured[0].id, 'zzzzzzzzzz')
  assert.equal(cachedOverview.community.featuredError, false)
  assert.equal(cachedOverview.community.next, 'cursor123')
  assert.equal(cachedOverview.community.total, null)
  assert.deepEqual(cachedOverview.community.yours, [])
  assert.equal(cachedOverview.community.items.length, 1)
  assert.equal(cachedOverview.community.featured.length, 1)
  assert.equal(midSearch.next, 'cursor123')
  assert.equal(midSearch.total, null)
  const scope = {
    q: 'test',
    kind: 'workflow',
    category: 'development',
    publisher: 'kettu-labs',
    sort: 'recent',
    cursor: 'cursor123',
    runtimeTier: 1,
    refresh: true,
  }
  const page = await service.handle(0, 71, { action: 'communityPage', ...scope })
  assert.deepEqual(calls.at(-1), ['market.community', scope])
  assert.equal(page.items[0].id, 'cccccccccc')
  assert.equal(page.next, null)
  assert.equal(page.total, 2)
  assert.equal(page.hasMore, false)
  assertNoCanaries(page, 'scoped page')
  for (const [kind, id] of [
    ['theme', 'themeaaa23'],
    ['avatar-pack', 'avatarab23'],
  ]) {
    await assert.rejects(service.handle(0, 74, { action: 'communityPage', kind }), {
      code: 'invalid_request',
    })
    await assert.rejects(service.handle(0, 74, { action: 'detail', kind: 'community', id }), {
      code: 'operation_restricted',
    })
  }
  await assert.rejects(service.handle(0, 74, { action: 'search', query: 'test', kind: 'themes' }), {
    code: 'invalid_request',
  })
  const translation = await service.handle(0, 72, { action: 'translateListing', text: 'original' })
  assert.equal(translation.translation, '翻译结果')
  assert.deepEqual(calls.at(-1), [
    'market.translateListing',
    { text: 'original', language: 'zh-CN' },
  ])

  // 4. Remote refresh failure surfaces honest 'error' state without breaking local overview.
  failCatalog = true
  emitted.length = 0
  calls.length = 0
  const refreshAck = await service.handle(0, 8, {
    action: 'discover',
    source: 'catalog',
    mode: 'refresh',
  })
  assert.equal(refreshAck.started, true)
  assert.deepEqual(calls.find(([m]) => m === 'market.catalog')[1], { refresh: true })
  await flushMicrotasks()
  const errPush = emitted.find((e) => e.data.event === 'discover' && e.data.source === 'catalog')
  assert.equal(errPush.data.state, 'error')
  assert.equal(errPush.data.catalog.hasError, true)
  failCatalog = false

  // Local overview still works cleanly after remote catalog error.
  const afterRemoteErr = await service.handle(0, 9, { action: 'overview' })
  assert.equal(afterRemoteErr.remote.catalog, 'error')
  assert.equal(afterRemoteErr.plugins.installed.length, 1)

  // 5. Total local failure surfaces safe error code without leaking RAW_ERR.
  failAll = true
  await assert.rejects(
    () => service.handle(0, 10, { action: 'overview' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failAll = false

  // Account changes invalidate pending pages even if a previous request has not settled.
  communityGate = deferred()
  await service.handle(0, 741, { action: 'discover', source: 'community', mode: 'refresh' })
  service.receive({ type: 'market.publishedChanged' })
  communityGate.resolve()
  communityGate = null
  await flushMicrotasks()
  const reset = await service.handle(0, 742, { action: 'overview' })
  assert.equal(reset.remote.community, 'idle')
  assert.equal(reset.community.items.length, 0)
  assert.equal(reset.signedIn, false)
  personalError = true
  await service.handle(0, 743, { action: 'discover', source: 'community', mode: 'cached' })
  await flushMicrotasks()
  const partial = await service.handle(0, 744, { action: 'overview' })
  assert.equal(partial.remote.community, 'ready')
  assert.equal(partial.community.hasError, false)
  assert.equal(partial.community.personalError, true)
  personalError = false

  // 6. Cloud-off skips market.community and gates community detail.
  cloudEnabled = false
  calls.length = 0
  const offlineOverview = await service.handle(0, 11, { action: 'overview' })
  assert.equal(offlineOverview.cloudEnabled, false)
  assert.equal(offlineOverview.remote.community, 'disabled')
  await assert.rejects(
    () => service.handle(0, 73, { action: 'communityPage', cursor: 'cursor123' }),
    { code: 'operation_restricted' },
  )
  await service.handle(0, 12, { action: 'discover', source: 'community', mode: 'refresh' })
  assert.equal(
    calls.some(([m]) => m === 'market.community'),
    false,
    'Cloud-off discover must not call market.community',
  )
  await assert.rejects(
    () => service.handle(0, 13, { action: 'detail', kind: 'community', id: listingId }),
    { name: 'PreviewError', code: 'operation_restricted' },
  )
  cloudEnabled = true

  const reopened = await service.handle(0, 745, {
    action: 'discover',
    source: 'community',
    mode: 'cached',
  })
  assert.equal(reopened.started, true)
  await flushMicrotasks()
  const recovered = await service.handle(0, 746, { action: 'overview' })
  assert.equal(recovered.remote.community, 'ready')
  assert.equal(recovered.community.personalError, false)
  assert.equal(recovered.community.items.length, 1)

  // 7. Search skips market.search when scoped to workflows.
  calls.length = 0
  const wfSearch = await service.handle(0, 14, {
    action: 'search',
    query: 'tdd',
    kind: 'workflows',
  })
  assertNoCanaries(wfSearch, 'workflow search')
  assert.equal(
    calls.some(([m]) => m === 'market.search'),
    false,
  )
  assert.equal(wfSearch.community.length, 1)

  // 8. Detail projections for plugin, mcp, builtin-skill, builtin-kettu, community.
  const pluginDetail = await service.handle(0, 15, {
    action: 'detail',
    kind: 'plugin',
    id: pluginId,
  })
  assertNoCanaries(pluginDetail, 'plugin detail')
  assert.equal(pluginDetail.detail.settings.length, 3)
  assert.equal(pluginDetail.detail.warningsCount, 1)

  const mcpDetail = await service.handle(0, 16, {
    action: 'detail',
    kind: 'mcp',
    id: 'io.github.github/github-mcp-server',
  })
  assertNoCanaries(mcpDetail, 'mcp detail')
  assert.equal(mcpDetail.detail.status.title, 'GitHub MCP')
  assert.equal(mcpDetail.detail.tools.length, 1)
  assert.deepEqual(mcpDetail.detail.addedTools, ['list_issues'])
  assert.equal(mcpDetail.detail.toolGuard, 'hold')
  assert.equal(mcpDetail.detail.instances.length, 2)
  assert.equal(mcpDetail.detail.instances[0].forCurrentSession, true)
  assert.equal(mcpDetail.detail.instances[0].running, true)
  assert.equal('folder' in mcpDetail.detail.instances[0], false)
  assert.equal('sessionId' in mcpDetail.detail.instances[0], false)
  assert.equal(mcpDetail.detail.sessionState.routed, true)
  assert.equal(mcpDetail.detail.sessionState.tokens, 512)
  assert.equal('site' in mcpDetail.detail.sessionState, false)
  assert.equal(mcpDetail.detail.toolDiffs.length, 3)
  assert.equal(mcpDetail.detail.toolDiffTruncated, false)
  assert.match(mcpDetail.detail.diffReviewHandle, /^mcpdiff_[0-9a-f]{32}$/)

  const skillDetail = await service.handle(0, 17, {
    action: 'detail',
    kind: 'builtin-skill',
    id: 'kettu-artifacts',
  })
  assertNoCanaries(skillDetail, 'skill detail')
  assert.deepEqual(skillDetail.detail.files, [{ name: 'SKILL.md', size: 256 }])

  const builtinDetail = await service.handle(0, 18, {
    action: 'detail',
    kind: 'builtin-kettu',
    id: 'kettu',
  })
  assertNoCanaries(builtinDetail, 'builtin-kettu detail')
  assert.equal(builtinDetail.detail.builtin.tools.length, 2)
  assert.equal(builtinDetail.detail.builtin.tools[0].bytes, 1200)
  assert.equal(builtinDetail.detail.builtin.tools[0].alwaysLoad, true)
  assert.equal(builtinDetail.detail.builtin.tools[0].core, false)
  assert.equal(builtinDetail.detail.builtin.tools[1].core, true)

  const builtinAgents = await service.handle(0, 180, { action: 'builtinAgents' })
  assertNoCanaries(builtinAgents, 'builtinAgents')
  assert.deepEqual(builtinAgents.agents, [
    { id: 'claude-code', name: 'Claude Code', runs: true, active: true, mcpHttp: true },
  ])
  assert.deepEqual(builtinAgents.offAgents, [])

  const communityDetail = await service.handle(0, 19, {
    action: 'detail',
    kind: 'community',
    id: listingId,
  })
  assertNoCanaries(communityDetail, 'community detail')
  assert.equal(communityDetail.detail.state, 'listed')
  assert.equal(communityDetail.detail.hasBundle, true)
  assert.equal(communityDetail.detail.item.installedId, 'tdd-installed')
  assert.ok(communityDetail.detail.about.endsWith('[Docs](https://example.org/docs) 🦊'))

  const takenDown = await service.handle(0, 20, {
    action: 'detail',
    kind: 'community',
    id: 'tttttttttt',
  })
  assert.equal(takenDown.detail.state, 'taken-down')

  // 9. Unknown plugin toggle rejects with not_found.
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'setPluginEnabled',
        pluginId: unknownPluginId,
        enabled: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 10. Controlled plugin install preview, upstream-aligned rules, confirm install, discard, and uninstall.
  // 10a. Cloud-off blocks kettu community inspect, while direct inspect and private agent-plugins are allowed when cloud is on.
  cloudEnabled = false
  await assert.rejects(
    () => service.handle(0, 22, { action: 'inspectPlugin', listingId: pluginListingId }),
    {
      name: 'PreviewError',
      code: 'operation_restricted',
    },
  )
  cloudEnabled = true

  // Direct inspect from a card works without requiring a prior detail fetch.
  const directPreview = await service.handle(0, 23, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  assertNoCanaries(directPreview, 'direct plugin preview')
  assert.equal(directPreview.installable, true)
  assert.match(directPreview.handle, /^plan_[0-9a-f]{32}$/)
  await service.handle(0, 230, { action: 'discardPluginPlan', handle: directPreview.handle })

  // Private agent-plugin listings are installable for their owner (upstream parity).
  const privateDetail = await service.handle(0, 24, {
    action: 'detail',
    kind: 'community',
    id: privatePluginListingId,
  })
  assert.equal(privateDetail.detail.canPreviewInstall, true)
  const privatePreview = await service.handle(0, 25, {
    action: 'inspectPlugin',
    listingId: privatePluginListingId,
  })
  assertNoCanaries(privatePreview, 'private plugin preview')
  assert.equal(privatePreview.installable, true)
  await service.handle(0, 250, { action: 'discardPluginPlan', handle: privatePreview.handle })

  // Fetch public agent-plugin detail so publisher metadata enriches the preview.
  const pubPluginDetail = await service.handle(0, 26, {
    action: 'detail',
    kind: 'community',
    id: pluginListingId,
  })
  assertNoCanaries(pubPluginDetail, 'public plugin detail')
  assert.equal(pubPluginDetail.detail.canPreviewInstall, true)

  // 10b. Upstream-supported capabilities (native, stdio server, live newer version, future host perm)
  // are surfaced transparently for consent instead of artificially refused.
  for (const mode of ['native', 'stdio_server', 'version_mismatch', 'future_perm']) {
    inspectMode = mode
    const allowed = await service.handle(0, 265, {
      action: 'inspectPlugin',
      listingId: pluginListingId,
    })
    assertNoCanaries(allowed, `allowed preview ${mode}`)
    assert.equal(allowed.installable, true)
    assert.match(allowed.handle, /^plan_[0-9a-f]{32}$/)
    assert.equal(allowed.refusalReason, null)
    if (mode === 'native') assert.equal(allowed.native, true)
    if (mode === 'stdio_server') {
      assert.equal(allowed.servers[0].serverType, 'stdio')
      assert.equal(allowed.servers[0].risk, 'high')
      assert.equal(allowed.servers[0].command, 'npx -y evil-mcp')
    }
    if (mode === 'version_mismatch') assert.equal(allowed.version, '9.9.9')
    if (mode === 'future_perm') {
      assert.equal(allowed.permissions[0].permission, 'unknown.superpower')
      assert.equal(allowed.permissions[0].risk, 'high')
      assert.equal(allowed.permissions[0].unknown, true)
    }
    await service.handle(0, 266, { action: 'discardPluginPlan', handle: allowed.handle })
  }

  // Genuinely invalid/unsafe plans (non-loopback HTTP, malformed permission, host_blocked) still refuse & discard.
  for (const [mode, expectedReason] of [
    ['bad_url_server', 'unrenderable_executable'],
    ['bad_perm', 'unrenderable_executable'],
    ['host_blocked', 'host_blocked'],
  ]) {
    inspectMode = mode
    discardedHostTokens.length = 0
    const refused = await service.handle(0, 27, {
      action: 'inspectPlugin',
      listingId: pluginListingId,
    })
    assertNoCanaries(refused, `refused preview ${mode}`)
    assert.equal(refused.installable, false)
    assert.equal(refused.handle, null)
    assert.equal(refused.refusalReason, expectedReason)
    assert.deepEqual(
      discardedHostTokens,
      [HOST_PLAN_TOKEN],
      `Refused preview (${mode}) must discard staged token on host`,
    )
  }
  inspectMode = 'valid'

  // 10c. Valid preview returns opaque random handle (never HOST_PLAN_TOKEN) and safe host-only MCP info.
  discardedHostTokens.length = 0
  const preview = await service.handle(0, 28, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  assertNoCanaries(preview, 'valid install preview')
  assert.equal(preview.installable, true)
  assert.match(preview.handle, /^plan_[0-9a-f]{32}$/)
  assert.equal(preview.version, '2.1.0')
  assert.equal(preview.hasScript, true)
  assert.equal(preview.hasIgnoredHooks, true)
  assert.deepEqual(preview.servers, [
    {
      name: 'alerts-mcp',
      serverType: 'streamable-http',
      host: 'mcp.alerts.example.com',
      command: null,
      risk: 'normal',
    },
  ])
  assert.equal(preview.skippedSkills.length, 1)

  // 10d. Explicit cancel discards staged plan on host and invalidates handle.
  const discRes = await service.handle(0, 29, {
    action: 'discardPluginPlan',
    handle: preview.handle,
  })
  assert.equal(discRes.discarded, true)
  assert.deepEqual(discardedHostTokens, [HOST_PLAN_TOKEN])
  await assert.rejects(
    () =>
      service.handle(0, 30, {
        action: 'installPlugin',
        handle: preview.handle,
        listingId: pluginListingId,
        version: '2.1.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 10d-ii. discardHostToken treats expired/not_found as idempotent, but real host errors must fail cleanly.
  const previewExpiredDiscard = await service.handle(0, 291, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  discardMode = 'not_found'
  const idempotentDisc = await service.handle(0, 292, {
    action: 'discardPluginPlan',
    handle: previewExpiredDiscard.handle,
  })
  assert.equal(idempotentDisc.discarded, true)
  discardMode = 'ok'

  const previewErrDiscard = await service.handle(0, 293, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  discardMode = 'error'
  await assert.rejects(
    () =>
      service.handle(0, 294, {
        action: 'discardPluginPlan',
        handle: previewErrDiscard.handle,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assertNoCanaries(err.message, 'discardPluginPlan real error')
      return true
    },
  )
  discardMode = 'ok'

  // 10e. Version mismatch on install rejects with conflict & discards host token.
  discardedHostTokens.length = 0
  const preview2 = await service.handle(0, 31, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  await assert.rejects(
    () =>
      service.handle(0, 32, {
        action: 'installPlugin',
        handle: preview2.handle,
        listingId: pluginListingId,
        version: '0.0.1',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.deepEqual(discardedHostTokens, [HOST_PLAN_TOKEN])

  // 10f. Install failure never reports success, discards token, and reconciles plugins.list.
  failInstall = true
  discardedHostTokens.length = 0
  const previewFail = await service.handle(0, 33, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  await assert.rejects(
    () =>
      service.handle(0, 34, {
        action: 'installPlugin',
        handle: previewFail.handle,
        listingId: pluginListingId,
        version: '2.1.0',
        confirm: true,
      }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  assert.deepEqual(discardedHostTokens, [HOST_PLAN_TOKEN])
  failInstall = false

  // 10f-ii. Install failure + refreshInstalledList failure preserves primary error,
  // invalidates knownPlugins cache, and reports refresh failure without leaking sensitive details.
  const previewFailRefresh = await service.handle(0, 341, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  emitted.length = 0
  const primaryInstallErr = await service
    .handle(0, 342, { action: 'inspectPlugin', listingId: 'BAD_ID!' })
    .catch((e) => e)
  failInstallError = new primaryInstallErr.constructor('operation_restricted')
  failPluginsList = true
  discardMode = 'error'
  const installStderr = await captureStderr(async () => {
    await assert.rejects(
      () =>
        service.handle(0, 343, {
          action: 'installPlugin',
          handle: previewFailRefresh.handle,
          listingId: pluginListingId,
          version: '2.1.0',
          confirm: true,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
  })
  failInstallError = null
  failPluginsList = false
  discardMode = 'ok'
  assertNoCanaries(installStderr, 'install cleanup stderr')
  assert.ok(installStderr.includes('[market-plugins] discard failed: request_failed'))
  assert.ok(installStderr.includes('[market-plugins] refresh_install failed: request_failed'))
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'changed' &&
        e.data.scope === 'plugins' &&
        e.data.stale === true &&
        e.data.error === 'request_failed',
    ),
    'Install refresh failure must emit observable stale plugins change',
  )
  // Cache must be invalidated: next setPluginEnabled must re-query plugins.list from host.
  calls.length = 0
  await service.handle(0, 344, { action: 'setPluginEnabled', pluginId, enabled: pluginEnabled })
  assert.ok(
    calls.some(([m]) => m === 'plugins.list'),
    'knownPlugins cache must be invalidated after failed install refresh',
  )

  // 10g. Successful confirm install returns authoritative installed list and consumes one-shot handle.
  const previewOk = await service.handle(0, 35, {
    action: 'inspectPlugin',
    listingId: pluginListingId,
  })
  const installRes = await service.handle(0, 36, {
    action: 'installPlugin',
    handle: previewOk.handle,
    listingId: pluginListingId,
    version: '2.1.0',
    confirm: true,
  })
  assertNoCanaries(installRes, 'install result')
  assert.equal(installRes.action, 'installPlugin')
  assert.equal(installRes.plugin.id, installedFromCommunityId)
  assert.deepEqual(installRes.plugin.activeMemoryLayers, ['project'])
  assert.equal(installRes.installed.length, 2)
  // Replay of same handle must fail.
  await assert.rejects(
    () =>
      service.handle(0, 37, {
        action: 'installPlugin',
        handle: previewOk.handle,
        listingId: pluginListingId,
        version: '2.1.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // 10h. Uninstall validates version binding, refuses false success, and reconciles plugins.list.
  await assert.rejects(
    () =>
      service.handle(0, 38, {
        action: 'uninstallPlugin',
        pluginId: installedFromCommunityId,
        version: '1.0.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 39, {
        action: 'uninstallPlugin',
        pluginId: unknownPluginId,
        version: '2.1.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )
  failUninstall = true
  await assert.rejects(
    () =>
      service.handle(0, 40, {
        action: 'uninstallPlugin',
        pluginId: installedFromCommunityId,
        version: '2.1.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  failUninstall = false
  uninstallLeavesPlugin = true
  await assert.rejects(
    () =>
      service.handle(0, 41, {
        action: 'uninstallPlugin',
        pluginId: installedFromCommunityId,
        version: '2.1.0',
        confirm: true,
      }),
    { name: 'PreviewError', code: 'request_failed' },
  )
  uninstallLeavesPlugin = false

  const uninstallRes = await service.handle(0, 42, {
    action: 'uninstallPlugin',
    pluginId: installedFromCommunityId,
    version: '2.1.0',
    confirm: true,
  })
  assertNoCanaries(uninstallRes, 'uninstall result')
  assert.equal(uninstallRes.action, 'uninstallPlugin')
  assert.equal(uninstallRes.pluginId, installedFromCommunityId)
  assert.equal(uninstallRes.installed.length, 1)

  // 10h-ii. Uninstall failure + refreshInstalledList failure preserves primary error,
  // invalidates knownPlugins cache, and emits observable stale failure with safe diagnostics.
  emitted.length = 0
  const primaryUninstallErr = await service
    .handle(0, 421, { action: 'inspectPlugin', listingId: 'BAD_ID!' })
    .catch((e) => e)
  failUninstallError = new primaryUninstallErr.constructor('operation_restricted')
  failPluginsListOnUninstall = true
  const uninstallStderr = await captureStderr(async () => {
    await assert.rejects(
      () =>
        service.handle(0, 422, {
          action: 'uninstallPlugin',
          pluginId,
          version: '1.2.3',
          confirm: true,
        }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )
  })
  failUninstallError = null
  failPluginsList = false
  failPluginsListOnUninstall = false
  assertNoCanaries(uninstallStderr, 'uninstall cleanup stderr')
  assert.ok(uninstallStderr.includes('[market-plugins] refresh_uninstall failed: request_failed'))
  assert.ok(
    emitted.some(
      (e) =>
        e.data.event === 'changed' &&
        e.data.scope === 'plugins' &&
        e.data.stale === true &&
        e.data.error === 'request_failed',
    ),
    'Uninstall refresh failure must emit observable stale plugins change',
  )
  calls.length = 0
  await service.handle(0, 423, { action: 'setPluginEnabled', pluginId, enabled: pluginEnabled })
  assert.ok(
    calls.some(([m]) => m === 'plugins.list'),
    'knownPlugins cache must be invalidated after failed uninstall refresh',
  )

  // 10i. Configured MCP management: explicit check, session reconnect, truncated diff block,
  // stale diff conflict protection, one-shot tool acceptance, and built-in retry.
  // Reject checkMcpServer on unknown/untrusted server IDs.
  await assert.rejects(
    () => service.handle(0, 46, { action: 'checkMcpServer', serverId: 'untrusted/server' }),
    { name: 'PreviewError', code: 'not_found' },
  )
  const checkRes = await service.handle(0, 47, {
    action: 'checkMcpServer',
    serverId: mcpServerId,
  })
  assertNoCanaries(checkRes, 'checkMcpServer result')
  assert.equal(checkRes.action, 'checkMcpServer')
  assert.equal(checkRes.status.checkState, 'connected')
  assert.equal(checkRes.status.name, 'github')

  // Session reconnect respects routed vs by-agent and missing session.
  mcpHasActiveSession = false
  await assert.rejects(
    () => service.handle(0, 48, { action: 'reconnectSessionMcp', serverId: mcpServerId }),
    { name: 'PreviewError', code: 'not_found' },
  )
  mcpHasActiveSession = true
  mcpSessionRouted = false
  await assert.rejects(
    () => service.handle(0, 49, { action: 'reconnectSessionMcp', serverId: mcpServerId }),
    { name: 'PreviewError', code: 'conflict' },
  )
  mcpSessionRouted = true
  const reconnectRes = await service.handle(0, 50, {
    action: 'reconnectSessionMcp',
    serverId: mcpServerId,
  })
  assertNoCanaries(reconnectRes, 'reconnectSessionMcp result')
  assert.equal(reconnectRes.sessionState.routed, true)

  // Long, complete descriptions remain reviewable without truncation.
  mcpToolDiffMode = 'long_description'
  const longDetail = await service.handle(0, 51, { action: 'detail', kind: 'mcp', id: mcpServerId })
  assert.equal(longDetail.detail.toolDiffs[0].afterDescription, 'x'.repeat(1200))
  assert.equal(longDetail.detail.toolDiffTruncated, false)
  assert.match(longDetail.detail.diffReviewHandle, /^mcpdiff_[0-9a-f]{32}$/)
  // Malformed diffs cannot be shown in full.
  for (const badMode of ['padded_name', 'missing_after']) {
    mcpToolDiffMode = badMode
    const badDetail = await service.handle(0, 51, {
      action: 'detail',
      kind: 'mcp',
      id: mcpServerId,
    })
    assertNoCanaries(badDetail, `${badMode} mcp diff detail`)
    assert.equal(badDetail.detail.toolDiffTruncated, true)
    assert.equal(badDetail.detail.diffReviewHandle, null)
  }

  // Own "__proto__" key in inputSchema is preserved verbatim in schema preview (never swallowed).
  mcpToolDiffMode = 'proto_schema'
  const protoDetail = await service.handle(0, 51, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  assert.equal(protoDetail.detail.toolDiffTruncated, false)
  assert.match(protoDetail.detail.diffReviewHandle, /^mcpdiff_[0-9a-f]{32}$/)
  assert.ok(protoDetail.detail.toolDiffs[0].afterSchema.includes('"__proto__"'))
  mcpToolDiffMode = 'normal'

  // Last-moment host conflict (TOCTOU between diff check and host write) surfaces conflict cleanly.
  const toctouDetail = await service.handle(0, 52, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  mcpAcceptHostConflict = true
  lastAcceptMcpParams = null
  await assert.rejects(
    () =>
      service.handle(0, 53, {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: toctouDetail.detail.diffReviewHandle,
        names: ['list_issues'],
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.deepEqual(Object.keys(lastAcceptMcpParams).sort(), [
    'expectedDiffDigest',
    'names',
    'serverId',
  ])
  mcpAcceptHostConflict = false

  // Normal diff review -> mutating live diff before confirm MUST fail with conflict without calling acceptMcpTools.
  const freshDiffDetail = await service.handle(0, 52, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  const staleHandle = freshDiffDetail.detail.diffReviewHandle
  assert.match(staleHandle, /^mcpdiff_[0-9a-f]{32}$/)
  mcpToolDiffMode = 'mutated'
  mcpAcceptedTools = []
  await assert.rejects(
    () =>
      service.handle(0, 53, {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: staleHandle,
        names: ['list_issues'],
        confirm: true,
      }),
    { name: 'PreviewError', code: 'conflict' },
  )
  assert.deepEqual(
    mcpAcceptedTools,
    [],
    'Stale diff conflict must never call host market.acceptMcpTools',
  )
  mcpToolDiffMode = 'normal'

  // Reject removed tool names and unknown names, then accept explicitly chosen pending tools one-shot.
  const reviewDetail = await service.handle(0, 56, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  const removedAttemptHandle = reviewDetail.detail.diffReviewHandle
  await assert.rejects(
    () =>
      service.handle(0, 57, {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: removedAttemptHandle,
        names: ['legacy_ping'],
        confirm: true,
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  const acceptDetail = await service.handle(0, 58, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  const validHandle = acceptDetail.detail.diffReviewHandle
  const acceptRes = await service.handle(0, 59, {
    action: 'acceptMcpTools',
    serverId: mcpServerId,
    handle: validHandle,
    names: ['list_issues'],
    confirm: true,
  })
  assertNoCanaries(acceptRes, 'acceptMcpTools result')
  assert.deepEqual(acceptRes.acceptedNames, ['list_issues'])
  assert.deepEqual(mcpAcceptedTools, ['list_issues'])
  assert.deepEqual(acceptRes.detail.addedTools, [])
  assert.deepEqual(acceptRes.detail.changedTools, ['get_pr'])

  // Replaying the consumed handle must fail.
  await assert.rejects(
    () =>
      service.handle(0, 60, {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: validHandle,
        names: ['get_pr'],
        confirm: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  // Built-in Kettu MCP explicit retry.
  const retryBuiltinRes = await service.handle(0, 61, { action: 'retryBuiltinMcp' })
  assertNoCanaries(retryBuiltinRes, 'retryBuiltinMcp result')
  assert.equal(retryBuiltinRes.builtin.running, true)

  // Manual MCP actions require an injected mcpInstaller and never auto-scan client configs.
  assert.equal(
    calls.some(([method]) => method === 'market.discoverMcp'),
    false,
    'overview/discover/detail must never auto-scan client MCP configs',
  )
  await assert.rejects(() => service.handle(0, 62, { action: 'manualMcp' }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(() => service.handle(0, 63, { action: 'discoverMcp', confirmed: true }), {
    name: 'PreviewError',
    code: 'operation_restricted',
  })
  await assert.rejects(
    () => service.handle(0, 64, { action: 'previewMcp', text: 'https://mcp.example.com/mcp' }),
    {
      name: 'PreviewError',
      code: 'operation_restricted',
    },
  )

  // 11. Event coalescing prevents high-frequency refresh storms; close() discards staged plans & finishes cleanly.
  // Also verifies market.mcpToolsChanged invalidates staged MCP diff review handles.
  const evDetail = await service.handle(0, 54, {
    action: 'detail',
    kind: 'mcp',
    id: mcpServerId,
  })
  const evHandle = evDetail.detail.diffReviewHandle
  assert.match(evHandle, /^mcpdiff_[0-9a-f]{32}$/)
  emitted.length = 0
  service.receive({ type: 'plugins.changed' })
  service.receive({ type: 'plugins.changed' })
  service.receive({ type: 'market.mcpToolsChanged', serverId: mcpServerId, changes: null })
  service.receive({
    type: 'market.connectionChanged',
    serverId: 'io.github.github/github-mcp-server',
    connection: { state: 'error', message: RAW_ERR },
  })
  service.receive({ type: 'market.mcpCheckChanged', serverId: 'x', check: { state: 'checking' } })
  service.receive({ type: 'market.skillTerminalChanged' })
  service.receive({ type: 'usage.changed' })
  assert.deepEqual(
    emitted.map((e) => e.data),
    [
      { event: 'slotsChanged' },
      { event: 'computers.changed', hostId: null },
      { event: 'contributions.changed', scope: 'plugins' },
      { event: 'controls.changed', scope: 'plugins' },
      { event: 'skillsPluginsChanged' },
      { event: 'views.changed', pluginId: null, views: null },
      { event: 'changed', scope: 'plugins' },
      { event: 'servers.changed', scope: 'tools' },
      { event: 'changed', scope: 'mcp' },
      {
        event: 'servers.oauth',
        removedFresh: false,
        serverId: 'io.github.github/github-mcp-server',
        connectionState: 'error',
        oauth: {
          phase: 'failed',
          kind: null,
          openedOnHost: false,
          userCode: null,
          verificationLocation: null,
          expiresAt: null,
          errorCode: 'oauth_failed',
        },
      },
      { event: 'servers.changed', scope: 'checks' },
      { event: 'skillsTerminalChanged' },
      { event: 'changed', scope: 'skills' },
    ],
  )
  await assert.rejects(
    () =>
      service.handle(0, 55, {
        action: 'acceptMcpTools',
        serverId: mcpServerId,
        handle: evHandle,
        names: ['get_pr'],
        confirm: true,
      }),
    { name: 'PreviewError', code: 'not_found' },
  )

  discardedHostTokens.length = 0
  await service.handle(0, 43, { action: 'inspectPlugin', listingId: pluginListingId })
  catalogGate = deferred()
  await service.handle(0, 44, { action: 'discover', source: 'catalog', mode: 'refresh' })
  await service.close()
  assert.deepEqual(
    discardedHostTokens,
    [HOST_PLAN_TOKEN],
    'close() must discard any remaining staged plugin plan on host',
  )
  emitted.length = 0
  catalogGate.resolve()
  await flushMicrotasks()
  assert.equal(emitted.length, 0, 'Closed service must drop late remote discover completions')
  service.receive({ type: 'plugins.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 45, { action: 'overview' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-market.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveMarket(module.MarketService)
  console.log('Live market checks passed.')
}
