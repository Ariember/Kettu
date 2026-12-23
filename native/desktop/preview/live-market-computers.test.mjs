// Run alone with `node native/desktop/preview/live-market-computers.test.mjs`.
// Verifies MarketComputers (`computers.*`) across synthetic local + remote hosts:
// Compare matrix, offline cache, forbidden host isolation, skill name conflict, MCP fingerprint,
// settingsGeneration enforcement, skill/workflow/MCP/plugin multi-host installs, per-host OAuth
// with fresh rollback & push events, plugin consent + `package_changed` guard, Set Up Like batch
// + FIFO interactive asks, update/remove/retry, and close() cleanup. Zero real devices touched.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdir, mkdtemp, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const SECRET_CANARY = 'cmp-secret-key-99182'
const HOST_TOKEN_CANARY = '11111111-2222-4333-8444-55555555555'
const LOGIN_ID_CANARY = 'cmp-login-secret-3319'
const OAUTH_URL_CANARY = 'https://oauth.synthetic.test/auth?state=secret77'

function assertNoSecrets(value, label) {
  const text = JSON.stringify(value)
  assert.equal(text.includes(SECRET_CANARY), false, `${label} leaked SECRET_CANARY`)
  assert.equal(text.includes(HOST_TOKEN_CANARY), false, `${label} leaked HOST_TOKEN_CANARY`)
  assert.equal(text.includes(LOGIN_ID_CANARY), false, `${label} leaked LOGIN_ID_CANARY`)
  assert.equal(text.includes(OAUTH_URL_CANARY), false, `${label} leaked OAUTH_URL_CANARY`)
}

function makeSyntheticHost({
  id,
  name,
  platform,
  desktop = true,
  online = true,
  forbidden = false,
  generation = 1,
  agents = ['claude-code', 'codex'],
  servers = [],
  skills = [],
  plugins = [],
  workflows = [],
  catalog = [],
  communityListings = {},
  pluginInspectPlan = null,
  oldHostWorkflowApprove = false,
  PortRequestError,
}) {
  const state = {
    id,
    name,
    platform,
    desktop,
    online,
    forbidden,
    generation,
    servers: structuredClone(servers),
    skills: structuredClone(skills),
    plugins: structuredClone(plugins),
    workflows: structuredClone(workflows),
    keys: new Map(),
    mcpChecks: {},
    connections: {},
    mcpToolChanges: [],
    standings: {},
    skillUpdates: {},
    discardedTokens: [],
    cancelledLogins: [],
    checkedMcps: [],
    startedPrograms: [],
    appliedUpdates: [],
    uninstalledPlugins: [],
    removedWorkflows: [],
    approvedWorkflows: [],
    detectedSignInCalls: 0,
  }

  const admin = {
    async getSettings() {
      if (state.forbidden) {
        throw new PortRequestError({ code: 'forbidden', message: 'Not yours' })
      }
      return {
        marketplace: {
          mcp: structuredClone(state.servers),
          skills: structuredClone(state.skills),
        },
        cloud: { enabled: true, marketplaceCatalog: true },
      }
    },
    async updateSettings(patch) {
      if (state.forbidden) {
        throw new PortRequestError({ code: 'forbidden', message: 'Not yours' })
      }
      const mp = patch?.marketplace ?? {}
      if (mp.mcpEdit) {
        for (const rmId of mp.mcpEdit.remove ?? []) {
          state.servers = state.servers.filter((s) => s.id !== rmId)
        }
        for (const put of mp.mcpEdit.put ?? []) {
          state.servers = [...state.servers.filter((s) => s.id !== put.id), structuredClone(put)]
        }
      } else if (Array.isArray(mp.mcp)) {
        state.servers = structuredClone(mp.mcp)
      }
      if (mp.skillsEdit) {
        for (const rmId of mp.skillsEdit.remove ?? []) {
          state.skills = state.skills.filter((s) => s.id !== rmId)
        }
        for (const put of mp.skillsEdit.put ?? []) {
          state.skills = [...state.skills.filter((s) => s.id !== put.id), structuredClone(put)]
        }
      } else if (Array.isArray(mp.skills)) {
        state.skills = structuredClone(mp.skills)
      }
      return this.getSettings()
    },
    async setKeys({ serverId, values }) {
      const next = new Map(state.keys.get(serverId))
      for (const [k, v] of Object.entries(values)) {
        if (v === null) next.delete(k)
        else next.set(k, v)
      }
      if (next.size > 0) state.keys.set(serverId, next)
      else state.keys.delete(serverId)
      return Object.fromEntries([...state.keys].map(([sid, m]) => [sid, [...m.keys()]]))
    },
  }

  const port = {
    async request(method, params) {
      if (!state.online) {
        throw new PortRequestError({ code: 'host_offline', message: 'Host offline' })
      }
      switch (method) {
        case 'agents.list':
          return agents.map((agentId) => ({
            id: agentId,
            name: agentId,
            available: true,
            registered: true,
          }))
        case 'plugins.list':
          return { plugins: structuredClone(state.plugins) }
        case 'workflows.list':
          return structuredClone(state.workflows)
        case 'market.mcpChecks':
          return structuredClone(state.mcpChecks)
        case 'market.connections':
          return structuredClone(state.connections)
        case 'market.mcpToolChanges':
          return structuredClone(state.mcpToolChanges)
        case 'market.communityInstalled':
          return { standings: structuredClone(state.standings), checkedAt: Date.now() }
        case 'market.checkSkillUpdates':
          return { updates: structuredClone(state.skillUpdates) }
        case 'market.keys':
          return Object.fromEntries([...state.keys].map(([sid, m]) => [sid, [...m.keys()]]))
        case 'market.catalog':
          return {
            sections: [{ id: 'popular', items: structuredClone(catalog) }],
            fetchedAt: Date.now(),
          }
        case 'market.search':
          return { items: structuredClone(catalog) }
        case 'market.communityListing':
          return structuredClone(communityListings[params.id]) ?? { state: 'missing' }
        case 'market.addSkill': {
          const src = params.source
          const skillId =
            src.kind === 'kettu'
              ? `kettu:${src.id}`
              : src.kind === 'catalog'
                ? src.id
                : `gh:${src.url}`
          const skillName =
            src.kind === 'kettu'
              ? 'review-pr'
              : src.kind === 'catalog'
                ? src.id.split(':').pop()
                : 'gh-skill'
          return {
            id: skillId,
            name: skillName,
            title: skillName,
            description: 'Installed skill',
            source: src.kind,
            origin: src.kind === 'kettu' ? src.id : src.kind === 'catalog' ? src.id : src.url,
            version: '1.2.0',
            on: true,
            agents: 'all',
          }
        }
        case 'market.addCommunityWorkflow': {
          const entry = {
            id: `wf-${params.id.replace(/[^a-z0-9]/gi, '-')}`,
            name: `Workflow ${params.id}`,
            source: 'kettu',
            enabled: true,
            approval: oldHostWorkflowApprove ? 'pending' : 'approved',
            edited: false,
            pending: null,
            problems: [],
            hash: 'a'.repeat(64),
            origin: {
              kind: 'community',
              listingId: params.id,
              version: '1.0.0',
              handle: 'kettu',
              slug: 'deploy',
              official: true,
            },
          }
          state.workflows = [...state.workflows.filter((w) => w.id !== entry.id), entry]
          return structuredClone(entry)
        }
        case 'workflows.approve': {
          state.approvedWorkflows.push(params.workflowId)
          const found = state.workflows.find((w) => w.id === params.workflowId)
          if (!found) throw new PortRequestError({ code: 'not_found', message: 'missing' })
          found.approval = 'approved'
          return structuredClone(found)
        }
        case 'workflows.remove': {
          state.removedWorkflows.push(params.workflowId)
          state.workflows = state.workflows.filter((w) => w.id !== params.workflowId)
          return undefined
        }
        case 'market.checkMcp':
          state.checkedMcps.push(params.serverId)
          return undefined
        case 'market.mcpInsight':
          return []
        case 'market.mcpInstances':
          return []
        case 'market.connect':
          return {
            kind: 'device',
            loginId: `${LOGIN_ID_CANARY}:${state.id}`,
            userCode: 'ABCD-1234',
            verificationUri: 'https://github.com/login/device',
            expiresAt: Date.now() + 60_000,
          }
        case 'market.cancelConnect':
          state.cancelledLogins.push(params.loginId)
          return undefined
        case 'market.disconnect':
          delete state.connections[params.serverId]
          return undefined
        case 'market.detectSignIn':
          state.detectedSignInCalls += 1
          return {
            required: true,
            oauth: { flow: 'browser' },
            serverUrl: params.url ?? 'https://mcp.example.test',
          }
        case 'plugins.inspect': {
          const tokenSuffix = state.id === 'mac-work' ? '1' : state.id === 'linux-srv' ? '2' : '0'
          const base = pluginInspectPlan
            ? structuredClone(pluginInspectPlan)
            : {
                token: `${HOST_TOKEN_CANARY}${tokenSuffix}`,
                source: params.source,
                replaces: null,
                contents: {
                  name: 'acme-helper',
                  title: 'Acme Helper',
                  description: 'Synthetic plugin',
                  version: '2.0.0',
                  author: '@acme',
                  script: { entry: 'index.js', api: 1 },
                  permissions: ['tools.read'],
                  events: [],
                  skills: [],
                  servers: [],
                  commands: [],
                  roles: [],
                  workflows: [],
                  themes: [],
                  templates: [],
                  tools: [],
                  views: [],
                  settings: [],
                },
                required: [],
                skippedSkills: [],
                recall: null,
                program: null,
                warnings: [],
              }
          base.token = `${HOST_TOKEN_CANARY}${tokenSuffix}`
          base.source = params.source
          return base
        }
        case 'plugins.install': {
          const installed = {
            id: 'p1234567890ab',
            source: { kind: 'kettu', id: 'acmehelp23' },
            origin: '@acme/helper',
            enabled: true,
            development: false,
            revision: '2.0.0',
            held: null,
            availableUpdate: null,
            recall: null,
            program: null,
            activeMemoryLayers: ['project'],
            contents: {
              name: 'acme-helper',
              title: 'Acme Helper',
              description: 'Synthetic plugin',
              version: '2.0.0',
              author: '@acme',
              permissions: ['tools.read'],
              events: [],
              skills: [],
              servers: [],
              commands: [],
              roles: [],
              workflows: [],
              themes: [],
              templates: [],
              tools: [],
              views: [],
              settings: [],
            },
          }
          state.plugins = [...state.plugins.filter((p) => p.id !== installed.id), installed]
          return structuredClone(installed)
        }
        case 'plugins.discard':
          state.discardedTokens.push(params.token)
          return undefined
        case 'plugins.applyUpdate':
          state.appliedUpdates.push(params.pluginId)
          return undefined
        case 'plugins.uninstall':
          state.uninstalledPlugins.push(params.pluginId)
          state.plugins = state.plugins.filter((p) => p.id !== params.pluginId)
          return undefined
        case 'plugins.startProgram':
          state.startedPrograms.push(params.pluginId)
          return undefined
        default:
          throw new Error(`Unexpected host method on ${state.id}: ${method}`)
      }
    },
  }

  return { state, port, admin }
}

export async function verifyMarketComputers({
  MarketComputers,
  DEFAULT_SETTINGS,
  PortRequestError,
}) {
  const root = await mkdtemp(path.join(tmpdir(), 'kettu-live-market-computers-'))
  const profile = path.join(root, 'profile')
  await mkdir(profile)

  try {
    const githubCatalogServer = {
      id: 'io.github.github/github-mcp-server',
      title: 'GitHub',
      publisher: 'GitHub',
      official: true,
      description: 'GitHub MCP',
      version: '1.0.0',
      updated: null,
      repository: null,
      website: null,
      brand: 'github',
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://api.githubcopilot.com/mcp/',
        headers: [],
        oauth: { flow: 'device' },
      },
    }
    const keyMcpServer = {
      id: 'com.acme/secret-mcp',
      title: 'Acme Key MCP',
      publisher: 'Acme',
      official: false,
      description: 'Needs API key',
      version: '1.0.0',
      updated: null,
      repository: null,
      website: null,
      brand: null,
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://mcp.acme.test/',
        headers: [
          {
            name: 'Authorization',
            input: true,
            secret: true,
            required: true,
            label: 'API Key',
            prefix: 'Bearer ',
          },
        ],
      },
    }
    const plainMcpServer = {
      id: 'com.acme/plain-mcp',
      title: 'Acme Plain MCP',
      publisher: 'Acme',
      official: false,
      description: 'No key needed',
      version: '1.0.0',
      updated: null,
      repository: null,
      website: null,
      brand: null,
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://plain.acme.test/',
        headers: [],
      },
    }

    const catalogList = [githubCatalogServer, keyMcpServer, plainMcpServer]

    let localSettingsData = structuredClone(DEFAULT_SETTINGS)
    localSettingsData.remote.name = 'My MacBook'
    localSettingsData.marketplace.mcp = [
      {
        id: plainMcpServer.id,
        name: 'plain-mcp',
        title: 'Acme Plain MCP',
        source: 'registry',
        version: '1.0.0',
        on: true,
        agents: ['claude-code', 'codex'],
        spec: plainMcpServer.spec,
      },
      {
        id: githubCatalogServer.id,
        name: 'github',
        title: 'GitHub',
        source: 'registry',
        version: '1.0.0',
        on: true,
        agents: 'all',
        spec: githubCatalogServer.spec,
      },
      {
        id: keyMcpServer.id,
        name: 'secret-mcp',
        title: 'Acme Key MCP',
        source: 'registry',
        version: '1.0.0',
        on: true,
        agents: 'all',
        spec: keyMcpServer.spec,
      },
      {
        id: 'plugin:p1234567890ab:owned-srv',
        name: 'owned-srv',
        title: 'Plugin Owned',
        source: 'plugin',
        version: '1.0.0',
        on: true,
        agents: 'all',
        spec: plainMcpServer.spec,
      },
    ]
    localSettingsData.marketplace.skills = [
      {
        id: 'kettu:reviewpr23',
        name: 'review-pr',
        title: 'Review PR',
        description: 'Review PRs',
        source: 'kettu',
        origin: '@kettu/review-pr',
        version: '1.0.0',
        on: true,
        agents: ['claude-code', 'gemini'],
      },
    ]

    const localSettings = {
      snapshot: () => structuredClone(localSettingsData),
      async mutate(fn) {
        localSettingsData = fn(structuredClone(localSettingsData))
      },
      async changeInstalledSkill(fn) {
        localSettingsData = await fn(structuredClone(localSettingsData))
      },
    }

    const localHost = makeSyntheticHost({
      id: 'local',
      name: 'My MacBook',
      platform: process.platform,
      catalog: catalogList,
      plugins: [
        {
          id: 'p1234567890ab',
          source: { kind: 'kettu', id: 'acmehelp23' },
          origin: '@acme/helper',
          enabled: true,
          development: false,
          revision: '2.0.0',
          held: null,
          availableUpdate: { version: '2.1.0' },
          recall: null,
          program: null,
          activeMemoryLayers: ['project'],
          contents: {
            name: 'acme-helper',
            title: 'Acme Helper',
            description: 'Helper',
            version: '2.0.0',
            author: '@acme',
            permissions: ['tools.read'],
            events: [],
            skills: [],
            servers: [],
            commands: [],
            roles: [],
            workflows: [],
            themes: [],
            templates: [],
            tools: [],
            views: [],
            settings: [],
          },
        },
        {
          id: 'p9999999999cd',
          source: { kind: 'kettu', id: 'botplugn23' },
          origin: '@acme/bot-plugin',
          enabled: true,
          development: false,
          revision: '1.0.0',
          held: { version: '1.1.0' },
          availableUpdate: null,
          recall: null,
          program: { state: 'failed', problem: 'Exited with code 1' },
          activeMemoryLayers: [],
          contents: {
            name: 'bot-plugin',
            title: 'Bot Plugin',
            description: 'Needs own bot token',
            version: '1.0.0',
            author: '@acme',
            permissions: ['tools.read'],
            events: [],
            skills: [],
            servers: [],
            commands: [],
            roles: [],
            workflows: [],
            themes: [],
            templates: [],
            tools: [],
            views: [],
            settings: [{ key: 'botToken', type: 'secret', required: true, title: 'Bot Token' }],
          },
        },
      ],
      workflows: [
        {
          id: 'wf-deploy',
          name: 'Deploy Flow',
          source: 'kettu',
          enabled: true,
          approval: 'approved',
          edited: false,
          pending: null,
          problems: [],
          hash: 'b'.repeat(64),
          origin: {
            kind: 'community',
            listingId: 'deployfl23',
            version: '1.0.0',
            handle: 'kettu',
            slug: 'deploy',
            official: true,
          },
        },
      ],
      PortRequestError,
    })

    const macWork = makeSyntheticHost({
      id: 'mac-work',
      name: 'Work Studio',
      platform: 'darwin',
      desktop: true,
      online: true,
      generation: 2,
      agents: ['claude-code'],
      catalog: catalogList,
      servers: [],
      skills: [],
      plugins: [],
      workflows: [],
      PortRequestError,
    })

    const linuxServer = makeSyntheticHost({
      id: 'linux-srv',
      name: 'Build Server',
      platform: 'linux',
      desktop: false,
      online: true,
      generation: 5,
      agents: ['codex'],
      catalog: catalogList,
      servers: [
        {
          // Same spec fingerprint as plainMcpServer, different id -> fingerprint match!
          id: 'manual:00000000-0000-4000-8000-000000000001',
          name: 'plain-alias',
          title: 'Plain Alias',
          source: 'manual',
          version: null,
          on: true,
          agents: 'all',
          spec: plainMcpServer.spec,
        },
      ],
      skills: [
        {
          // Name conflict with `@kettu/review-pr` ("review-pr")!
          id: 'local:custom-review',
          name: 'review-pr',
          title: 'My Custom Review',
          description: 'Local conflict',
          source: 'local',
          origin: '/tmp/review-pr',
          version: null,
          on: true,
          agents: 'all',
        },
      ],
      oldHostWorkflowApprove: true,
      // Different permissions for `package_changed` guard test!
      pluginInspectPlan: {
        token: `${HOST_TOKEN_CANARY}2`,
        replaces: null,
        contents: {
          name: 'acme-helper',
          title: 'Acme Helper',
          description: 'Synthetic plugin',
          version: '2.0.0',
          author: '@acme',
          script: { entry: 'index.js', api: 1 },
          permissions: ['tools.read', 'process.run'],
          events: [],
          skills: [],
          servers: [],
          commands: [],
          roles: [],
          workflows: [],
          themes: [],
          templates: [],
          tools: [],
          views: [],
          settings: [],
        },
        required: [],
        skippedSkills: [],
        recall: null,
        program: null,
        warnings: [],
      },
      PortRequestError,
    })

    const offlineWin = makeSyntheticHost({
      id: 'win-offline',
      name: 'Home PC',
      platform: 'win32',
      desktop: true,
      online: true, // Starts online once so we verify cached inventory after going offline!
      generation: 3,
      catalog: catalogList,
      servers: [
        {
          id: plainMcpServer.id,
          name: 'plain-mcp',
          title: 'Acme Plain MCP',
          source: 'registry',
          version: '1.0.0',
          on: true,
          agents: 'all',
          spec: plainMcpServer.spec,
        },
      ],
      PortRequestError,
    })

    const forbiddenHost = makeSyntheticHost({
      id: 'guest-host',
      name: 'Friend Mac',
      platform: 'darwin',
      desktop: true,
      online: true,
      forbidden: true,
      generation: 1,
      PortRequestError,
    })

    const remotes = new Map([
      ['mac-work', macWork],
      ['linux-srv', linuxServer],
      ['win-offline', offlineWin],
      ['guest-host', forbiddenHost],
    ])

    const hubListeners = new Set()
    const hub = {
      list() {
        return [...remotes.values()].map((h) => ({
          id: h.state.id,
          name: h.state.name,
          platform: h.state.platform,
          online: h.state.online,
          state: h.state.online ? 'online' : 'offline',
          version: '1.0.0',
          via: 'direct',
        }))
      },
      knownHosts() {
        return [...remotes.values()].map((h) => ({
          id: h.state.id,
          name: h.state.name,
          platform: h.state.platform,
          connection: h.state.online
            ? { state: 'online', address: '127.0.0.1' }
            : { state: 'offline' },
          lastOnlineAt: h.state.online ? null : Date.now() - 120_000,
        }))
      },
      settingsGeneration(hostId) {
        const h = remotes.get(hostId)
        return h && h.state.online ? h.state.generation : null
      },
      port(hostId) {
        const h = remotes.get(hostId)
        if (!h || !h.state.online) throw new Error('offline')
        return h.port
      },
      marketAdminPort(hostId) {
        const h = remotes.get(hostId)
        if (!h || !h.state.online) throw new Error('offline')
        return h.admin
      },
      updatesPort(hostId) {
        const h = remotes.get(hostId)
        return {
          async info() {
            return { remoteSwitch: h?.state.desktop === true }
          },
        }
      },
      subscribe(listener) {
        hubListeners.add(listener)
        return () => hubListeners.delete(listener)
      },
      emit(event) {
        for (const fn of [...hubListeners]) fn(event)
      },
    }

    const nativeState = {
      deferred: false,
      updated: false,
      restarted: false,
      activeSessions: 1,
    }
    const native = {
      async listNativePlugins() {
        return [
          {
            id: 'sh.kettu.remote-desktop',
            installState: 'installed',
            installedVersion: '1.0.0',
            latestVersion: '1.1.0',
            updateAvailable: !nativeState.updated,
            updateDeferred: nativeState.deferred,
            activeSessionCount: nativeState.activeSessions,
            platformLabel: 'macOS',
            recall: null,
            runState: {
              state: nativeState.restarted ? 'running' : 'failed',
              detail: 'helper stopped',
            },
            manifest: {
              id: 'sh.kettu.remote-desktop',
              version: '1.0.0',
              platforms: ['darwin', 'win32', 'linux'],
              locales: { en: { title: 'Remote Desktop', description: 'Desktop sharing' } },
            },
          },
        ]
      },
      async deferNativePluginUpdate() {
        nativeState.deferred = true
      },
      async updateNativePlugin() {
        nativeState.updated = true
      },
      async restartNativePlugin() {
        nativeState.restarted = true
      },
    }

    const emitted = []
    const ctx = {
      profile,
      port: localHost.port,
      locale: () => 'en',
      cloud: () => true,
      marketplaceCatalog: () => true,
      emit: (_id, data) => emitted.push(data),
    }

    const service = new MarketComputers(ctx, localSettings, hub, native)

    // 1. Overview with online hosts + forbidden host + offline transition cache.
    const ov1 = await service.handle(0, 1, { action: 'computers.overview', refresh: true })
    assert.equal(ov1.action, 'computers.overview')
    assert.equal(ov1.computers.length, 5)
    const guest = ov1.computers.find((c) => c.id === 'guest-host')
    assert.equal(guest.owned, false, 'forbidden remote host must be marked owned=false')
    const srv = ov1.computers.find((c) => c.id === 'linux-srv')
    assert.equal(srv.desktop, false, 'headless daemon must report desktop=false')
    assert.ok(ov1.setupGap, 'setupGap should be detected')
    assert.equal(ov1.setupGap.from, null)
    assert.equal(ov1.setupGap.to, 'mac-work')
    assert.ok(
      ov1.needsYou.some(
        (n) => n.key === 'native:sh.kettu.remote-desktop' && n.actionKind === 'restartNative',
      ),
    )
    assert.ok(
      ov1.needsYou.some((n) => n.key === 'plugins:botplugn23' && n.actionKind === 'startProgram'),
    )

    // Take win-offline offline -> cached inventory remains visible, no '+' add cell on offline column.
    offlineWin.state.online = false
    const ovOffline = await service.handle(0, 2, {
      action: 'computers.overview',
      compareIds: [null, 'win-offline'],
      onlyDifferences: false,
    })
    const winComp = ovOffline.computers.find((c) => c.id === 'win-offline')
    assert.equal(winComp.online, false)
    assert.equal(winComp.cachedOnly, true)
    const mcpGroup = ovOffline.matrix.find((g) => g.kind === 'mcp')
    const plainRow = mcpGroup.rows.find((r) => r.key === `mcp:${plainMcpServer.id}`)
    assert.equal(plainRow.cells['win-offline'].kind, 'has', 'offline host keeps last known item')
    const ghRow = mcpGroup.rows.find((r) => r.key === `mcp:${githubCatalogServer.id}`)
    assert.equal(ghRow.cells['win-offline'].kind, 'none', 'offline host never offers + add')

    // 2. Item rail: skill name conflict + native desktopOnly/from-there + MCP fingerprint matching.
    const skillRail = await service.handle(0, 3, {
      action: 'computers.itemRail',
      kind: 'skill',
      id: 'kettu:reviewpr23',
      name: 'review-pr',
    })
    const linuxSkillRow = skillRail.rows.find((r) => r.computer.id === 'linux-srv')
    assert.equal(linuxSkillRow.picked, false)
    assert.equal(linuxSkillRow.row.kind, 'cannot')
    assert.equal(linuxSkillRow.row.why.kind, 'conflict')
    const macSkillRow = skillRail.rows.find((r) => r.computer.id === 'mac-work')
    assert.equal(macSkillRow.picked, true)
    const guestSkillRow = skillRail.rows.find((r) => r.computer.id === 'guest-host')
    assert.equal(guestSkillRow.picked, false)
    assert.equal(guestSkillRow.row.kind, 'cannot')
    assert.equal(guestSkillRow.row.why.kind, 'not-yours')

    const installedPlugin = await service.handle(0, 4, {
      action: 'computers.itemRail',
      kind: 'plugin',
      id: 'p1234567890ab',
    })
    assert.equal(installedPlugin.itemKey, 'plugins:acmehelp23')
    assert.equal(installedPlugin.rows.find((r) => r.computer.id === null).installed, true)
    assert.deepEqual(installedPlugin.pluginSource, { kind: 'kettu', id: 'acmehelp23' })

    const nativeRail = await service.handle(0, 4, {
      action: 'computers.itemRail',
      kind: 'native',
      id: 'sh.kettu.remote-desktop',
    })
    assert.equal(
      nativeRail.rows.find((r) => r.computer.id === 'linux-srv').row.why.kind,
      'needs-desktop',
    )
    assert.equal(
      nativeRail.rows.find((r) => r.computer.id === 'mac-work').row.why.kind,
      'from-there',
    )

    const plainMcpRail = await service.handle(0, 5, {
      action: 'computers.itemRail',
      kind: 'mcp',
      id: plainMcpServer.id,
    })
    assert.equal(
      plainMcpRail.rows.find((r) => r.computer.id === 'linux-srv').installed,
      true,
      'MCP rail must match by mcpFingerprint even when id differs',
    )

    // 3. Online generation check + real remote skill & workflow & keyed MCP installs.
    const staleRes = await service.handle(0, 6, {
      action: 'computers.installOn',
      thingKey: 'skills:kettu:reviewpr23',
      hostIds: ['mac-work'],
      expectedGenerations: { 'mac-work': 1 }, // stale! actual is 2
    })
    assert.equal(staleRes.status, 'failed')
    assert.equal(staleRes.results[0].errorCode, 'conflict')
    assert.equal(macWork.state.skills.length, 0)

    const okSkillRes = await service.handle(0, 7, {
      action: 'computers.installOn',
      thingKey: 'skills:kettu:reviewpr23',
      hostIds: ['mac-work'],
      expectedGenerations: { 'mac-work': 2 },
      agents: ['claude-code', 'gemini'],
    })
    assert.equal(okSkillRes.status, 'done')
    assert.equal(macWork.state.skills.length, 1)
    assert.deepEqual(
      macWork.state.skills[0].agents,
      ['claude-code'],
      'agentsOn must drop unregistered agents',
    )

    // Workflow install on old host (falls back to workflows.approve).
    const wfRes = await service.handle(0, 8, {
      action: 'computers.installOn',
      thingKey: 'workflows:deployfl23',
      hostIds: ['linux-srv'],
      expectedGenerations: { 'linux-srv': 5 },
    })
    assert.equal(wfRes.status, 'done')
    assert.equal(linuxServer.state.approvedWorkflows.length, 1)

    // Keyed MCP: asks for keys first (never copies from source), then installs with per-host keychain.
    const keyAsk = await service.handle(0, 9, {
      action: 'computers.installOn',
      thingKey: `mcp:${keyMcpServer.id}`,
      hostIds: ['mac-work'],
    })
    assert.equal(keyAsk.status, 'needsInput')
    assert.equal(keyAsk.queuedAsks[0].askKind, 'mcp-keys')
    assert.equal(macWork.state.servers.length, 0)

    const keyInstall = await service.handle(0, 10, {
      action: 'computers.installOn',
      thingKey: `mcp:${keyMcpServer.id}`,
      hostIds: ['mac-work'],
      expectedGenerations: { 'mac-work': 2 },
      values: { Authorization: SECRET_CANARY },
    })
    assertNoSecrets(keyInstall, 'keyInstall')
    assert.equal(keyInstall.status, 'done')
    assert.equal(macWork.state.keys.get(keyMcpServer.id)?.get('Authorization'), SECRET_CANARY)

    // 4. Per-computer OAuth connect + cancel fresh rollback + push event + detectSignIn.
    const oauthAsk = await service.handle(0, 11, {
      action: 'computers.installOn',
      thingKey: `mcp:${githubCatalogServer.id}`,
      hostIds: ['mac-work'],
    })
    assert.equal(oauthAsk.status, 'needsOAuth')
    assert.equal(oauthAsk.queuedAsks[0].askKind, 'mcp-oauth')

    const oauthStart = await service.handle(0, 12, {
      action: 'computers.mcpOAuthConnect',
      hostId: 'mac-work',
      serverId: githubCatalogServer.id,
      expectedGeneration: 2,
    })
    assertNoSecrets(oauthStart, 'oauthStart')
    assert.equal(oauthStart.oauth.phase, 'waiting')
    assert.equal(oauthStart.oauth.userCode, 'ABCD-1234')
    assert.ok(macWork.state.servers.some((s) => s.id === githubCatalogServer.id))

    // Cancel fresh OAuth -> rolls back server installation on mac-work!
    await service.handle(0, 13, {
      action: 'computers.mcpOAuthCancel',
      hostId: 'mac-work',
      serverId: githubCatalogServer.id,
    })
    assert.equal(
      macWork.state.servers.some((s) => s.id === githubCatalogServer.id),
      false,
      'cancelling fresh OAuth must roll back the newly installed server',
    )

    // Reconnect and finish via hub push event.
    await service.handle(0, 14, {
      action: 'computers.mcpOAuthConnect',
      hostId: 'mac-work',
      serverId: githubCatalogServer.id,
      expectedGeneration: 2,
    })
    macWork.state.connections[githubCatalogServer.id] = {
      state: 'connected',
      account: 'octocat',
    }
    hub.emit({
      type: 'event',
      hostId: 'mac-work',
      event: {
        type: 'market.connectionChanged',
        serverId: githubCatalogServer.id,
        connection: { state: 'connected', account: 'octocat' },
      },
    })
    assert.ok(
      emitted.some(
        (e) =>
          e.event === 'computers.oauth' &&
          e.hostId === 'mac-work' &&
          e.connectionState === 'connected',
      ),
      'hub connectionChanged must emit computers.oauth with hostId',
    )

    const detected = await service.handle(0, 15, {
      action: 'computers.mcpDetectSignIn',
      hostId: 'mac-work',
      url: 'https://mcp.example.test',
    })
    assert.equal(detected.action, 'computers.mcpDetectSignIn')
    assert.equal(detected.detected, true)
    assert.equal(detected.oauthFlow, 'browser')
    assert.equal(macWork.state.detectedSignInCalls, 1)

    // 5. Plugin consent + multi-host `package_changed` guard.
    const pluginAsk = await service.handle(0, 16, {
      action: 'computers.installOn',
      thingKey: 'plugins:acmehelp23',
      hostIds: ['mac-work', 'linux-srv'],
    })
    assert.equal(pluginAsk.status, 'needsConsent')
    assert.equal(pluginAsk.queuedAsks.length, 2)

    const inspected = await service.handle(0, 17, {
      action: 'computers.pluginInspect',
      hostId: 'mac-work',
      thingKey: 'plugins:acmehelp23',
      expectedGeneration: 2,
    })
    assertNoSecrets(inspected, 'pluginInspect')
    assert.match(inspected.handle, /^cmpplan_[0-9a-f]{32}$/)
    assert.ok(inspected.eligibleOtherHostIds.includes('linux-srv'))

    const batchPlugin = await service.handle(0, 18, {
      action: 'computers.pluginInstall',
      handle: inspected.handle,
      hostIds: ['mac-work', 'linux-srv'],
      expectedGenerations: { 'mac-work': 2, 'linux-srv': 5 },
    })
    assert.equal(batchPlugin.allFailed, false, JSON.stringify(batchPlugin.results))
    assert.equal(batchPlugin.shouldClose, true)
    const macPluginRes = batchPlugin.results.find((r) => r.hostId === 'mac-work')
    const linuxPluginRes = batchPlugin.results.find((r) => r.hostId === 'linux-srv')
    assert.equal(macPluginRes.ok, true)
    assert.equal(linuxPluginRes.ok, false)
    assert.equal(linuxPluginRes.errorCode, 'conflict')
    assert.equal(linuxPluginRes.reason, 'package_changed')
    assert.equal(
      linuxServer.state.discardedTokens.length,
      1,
      'mismatched additional host plan token must be discarded immediately',
    )
    assert.equal(linuxServer.state.plugins.length, 0)

    // 6. Set up like plan & run (non-interactive installs immediately; interactive items queue FIFO).
    const plan = await service.handle(0, 19, {
      action: 'computers.setupLikePlan',
      fromHostId: null,
      toHostId: 'mac-work',
    })
    assert.equal(plan.from.id, null)
    assert.equal(plan.to.id, 'mac-work')
    assert.ok(plan.missing.some((m) => m.key === `mcp:${plainMcpServer.id}`))
    assert.ok(plan.missing.some((m) => m.key === 'workflows:deployfl23'))
    assert.ok(plan.missing.some((m) => m.key === 'plugins:botplugn23'))
    assert.equal(
      plan.defaultPicks.includes('plugins:botplugn23'),
      false,
      'ownToken plugin must be unchecked in defaultPicks',
    )

    await assert.rejects(
      () =>
        service.handle(0, 20, {
          action: 'computers.setupLikeRun',
          fromHostId: null,
          toHostId: 'mac-work',
          toGeneration: 99,
          keys: [`mcp:${plainMcpServer.id}`],
        }),
      (err) => err.code === 'conflict',
    )

    const setupRun = await service.handle(0, 21, {
      action: 'computers.setupLikeRun',
      fromHostId: null,
      toHostId: 'mac-work',
      toGeneration: 2,
      keys: [`mcp:${plainMcpServer.id}`, 'workflows:deployfl23', 'plugins:botplugn23'],
    })
    assert.equal(setupRun.done, 2)
    assert.equal(setupRun.asks, 1)
    assert.equal(setupRun.failed, 0)
    assert.equal(setupRun.queuedAsks[0].askKind, 'plugin-consent')
    assert.equal(setupRun.queuedAsks[0].thingKey, 'plugins:botplugn23')
    assert.ok(macWork.state.servers.some((s) => s.id === plainMcpServer.id))
    assert.ok(macWork.state.workflows.some((w) => w.origin?.listingId === 'deployfl23'))

    // 7. Updates, removals, attention retries, and close() cleanup.
    const updNormalPlugin = await service.handle(0, 22, {
      action: 'computers.updateItem',
      hostId: null,
      thingKey: 'plugins:acmehelp23',
    })
    assert.equal(updNormalPlugin.outcome, 'updated')
    assert.deepEqual(localHost.state.appliedUpdates, ['p1234567890ab'])

    const updHeldPlugin = await service.handle(0, 23, {
      action: 'computers.updateItem',
      hostId: null,
      thingKey: 'plugins:botplugn23',
    })
    assert.equal(updHeldPlugin.outcome, 'needsReview')

    const updWorkflow = await service.handle(0, 24, {
      action: 'computers.updateItem',
      hostId: null,
      thingKey: 'workflows:deployfl23',
    })
    assert.equal(updWorkflow.outcome, 'needsReview')

    const updNativeDefer = await service.handle(0, 25, {
      action: 'computers.updateItem',
      hostId: null,
      thingKey: 'native:sh.kettu.remote-desktop',
    })
    assert.equal(updNativeDefer.outcome, 'deferred')
    assert.equal(nativeState.deferred, true)

    nativeState.activeSessions = 0
    const updNativeNow = await service.handle(0, 26, {
      action: 'computers.updateItem',
      hostId: null,
      thingKey: 'native:sh.kettu.remote-desktop',
    })
    assert.equal(updNativeNow.outcome, 'updated')
    assert.equal(nativeState.updated, true)

    // Retry attention: startProgram + restartNative + checkMcp.
    await service.handle(0, 27, {
      action: 'computers.retryAttention',
      hostId: null,
      thingKey: 'plugins:botplugn23',
    })
    assert.deepEqual(localHost.state.startedPrograms, ['p9999999999cd'])

    await service.handle(0, 28, {
      action: 'computers.retryAttention',
      hostId: null,
      thingKey: 'native:sh.kettu.remote-desktop',
    })
    assert.equal(nativeState.restarted, true)

    await service.handle(0, 29, {
      action: 'computers.retryAttention',
      hostId: 'mac-work',
      thingKey: `mcp:${plainMcpServer.id}`,
      expectedGeneration: 2,
    })
    assert.ok(macWork.state.checkedMcps.includes(plainMcpServer.id))

    // Remove requires confirm: true and refuses plugin-owned MCP.
    await assert.rejects(
      () =>
        service.handle(0, 30, {
          action: 'computers.removeItem',
          hostId: 'mac-work',
          thingKey: `mcp:${plainMcpServer.id}`,
          confirm: false,
        }),
      (err) => err.code === 'invalid_request',
    )
    const rmRes = await service.handle(0, 31, {
      action: 'computers.removeItem',
      hostId: 'mac-work',
      thingKey: `mcp:${plainMcpServer.id}`,
      confirm: true,
      expectedGeneration: 2,
    })
    assert.equal(rmRes.removed, true)
    assert.equal(
      macWork.state.servers.some((s) => s.id === plainMcpServer.id),
      false,
    )

    // Stage a plugin plan and verify close() discards it on host and unsubscribes hub.
    const stagedBeforeClose = await service.handle(0, 32, {
      action: 'computers.pluginInspect',
      hostId: 'mac-work',
      thingKey: 'plugins:botplugn23',
      expectedGeneration: 2,
    })
    assert.ok(stagedBeforeClose.handle)
    assert.equal(hubListeners.size, 1)

    await service.close()
    assert.equal(hubListeners.size, 0, 'close() must unsubscribe from RemoteHub')
    assert.ok(
      macWork.state.discardedTokens.length >= 1,
      'close() must discard staged plugin plan tokens on remote host',
    )

    console.log('live-market-computers.test.mjs: all assertions passed')
  } finally {
    await rm(root, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { createServer } = await import('vite')
  const server = await createServer({
    root: import.meta.dirname,
    configFile: false,
    resolve: {
      alias: {
        '@shared': path.resolve(import.meta.dirname, '../../../src/shared'),
      },
    },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  })
  try {
    const [{ MarketComputers }, { DEFAULT_SETTINGS }, { PortRequestError }] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-computers.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/settings.ts')),
      server.ssrLoadModule(path.resolve(import.meta.dirname, '../../../src/shared/port-rpc.ts')),
    ])
    await verifyMarketComputers({ MarketComputers, DEFAULT_SETTINGS, PortRequestError })
  } finally {
    await server.close()
  }
}
