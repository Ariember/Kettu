// Standalone verification for `ExtensionUpdates` (`native/desktop/preview/live-extension-updates.ts`):
// covers all 6 extension kinds in summary + updates[], Tier 3 native plugin integration,
// sequential `updateAll()` safety boundaries (held plugins, active-session native defer,
// MCP input review, workflows always held, skill & theme updates), and failure isolation.
// Run with `node native/desktop/preview/live-extension-updates.test.mjs`.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

async function loadModules() {
  const { runnerImport } = await import('vite')
  const previewDir = import.meta.dirname
  const repoRoot = path.resolve(previewDir, '../../..')
  const toImportPath = (filePath) => JSON.stringify(filePath.replace(/\\/g, '/'))

  const { module } = await runnerImport('\0virtual:live-extension-updates-entry', {
    resolve: { alias: { '@shared': path.join(repoRoot, 'src/shared') } },
    plugins: [
      {
        name: 'kettu-test-live-extension-updates-entry',
        resolveId(source) {
          return source === '\0virtual:live-extension-updates-entry' ? source : null
        },
        load(id) {
          if (id !== '\0virtual:live-extension-updates-entry') return null
          return [
            `export { ExtensionUpdates } from ${toImportPath(path.join(previewDir, 'live-extension-updates.ts'))}`,
            `export { REMOTE_DESKTOP_PLUGIN_ID, PROTOCOL_BRIDGE_PLUGIN_ID } from ${toImportPath(path.join(repoRoot, 'src/shared/native-plugins.ts'))}`,
            `export { DEFAULT_SETTINGS } from ${toImportPath(path.join(repoRoot, 'src/shared/settings.ts'))}`,
          ].join('\n')
        },
      },
    ],
    logLevel: 'silent',
  })
  return module
}

function makeNativeRecord(id, remoteDesktopId, overrides = {}) {
  return {
    id,
    manifest: {
      id,
      name: id === remoteDesktopId ? 'Remote Desktop' : 'Protocol converter',
      version: '1.0.0',
      minKettuVersion: '0.1.0',
      official: true,
      platforms: ['win32', 'darwin', 'linux'],
      arch: ['x64', 'arm64'],
      binaryName: 'helper',
      sha256: 'a'.repeat(64),
      sizeBytes: 1024,
      urls: { github: 'https://example.invalid/helper' },
      permissions: { transport: 'stdio-json', title: 'Helper', description: 'Helper' },
      copy: {
        en: {
          title: id === remoteDesktopId ? 'Remote Desktop' : 'Protocol converter',
          summary: 'Official helper',
          description: 'Official helper',
        },
      },
    },
    compatible: true,
    installState: 'installed',
    installedVersion: '1.0.0',
    latestVersion: '1.1.0',
    updateAvailable: true,
    updateDeferred: false,
    enabled: true,
    runState: { state: 'running' },
    activeSessionCount: 0,
    ...overrides,
  }
}

function makePlugin(id, overrides = {}) {
  return {
    id,
    enabled: true,
    development: false,
    source: { kind: 'kettu', id: `list_${id}` },
    revision: '1'.repeat(40),
    contents: {
      name: id,
      title: `Plugin ${id}`,
      titles: {},
      description: 'Test plugin',
      descriptions: {},
      version: '1.0.0',
      native: false,
      permissions: [],
      skills: [],
      servers: [],
      workflows: [],
      commands: [],
      roles: [],
      themes: [],
      templates: [],
      tools: [],
      settings: [],
    },
    held: null,
    availableUpdate: null,
    ...overrides,
  }
}

async function run() {
  const {
    ExtensionUpdates,
    REMOTE_DESKTOP_PLUGIN_ID,
    PROTOCOL_BRIDGE_PLUGIN_ID,
    DEFAULT_SETTINGS,
  } = await loadModules()

  const skillListing = 'sklist2345'
  const mcpCleanListing = 'mcplst2345'
  const mcpAskListing = 'mcpask2345'
  const wfListing = 'wflist2345'
  const themeListing = 'thmlst2345'

  let settingsSnapshot = {
    ...structuredClone(DEFAULT_SETTINGS),
    cloud: { ...DEFAULT_SETTINGS.cloud, enabled: true },
    marketplace: {
      ...DEFAULT_SETTINGS.marketplace,
      mcp: [
        {
          id: `kettu:${mcpCleanListing}`,
          name: 'clean-mcp',
          title: 'Clean MCP',
          source: 'kettu',
          version: '1.0.0',
          spec: {
            type: 'http',
            transport: 'streamable-http',
            url: 'https://mcp.example.com/v1',
            headers: [],
          },
          agents: 'all',
          on: true,
        },
        {
          id: `kettu:${mcpAskListing}`,
          name: 'ask-mcp',
          title: 'Keyed MCP',
          source: 'kettu',
          version: '1.0.0',
          spec: {
            type: 'http',
            transport: 'streamable-http',
            url: 'https://keyed.example.com/v1',
            headers: [],
          },
          agents: 'all',
          on: true,
        },
      ],
      skills: [
        {
          id: `kettu:${skillListing}`,
          name: 'alpha-skill',
          description: 'Alpha',
          source: 'kettu',
          origin: '@alice/alpha-skill',
          version: '1.0.0',
          agents: ['codex'],
          on: true,
        },
      ],
    },
  }

  let pluginsState = [
    makePlugin('p_routine', {
      availableUpdate: { version: '1.2.0', revision: '2'.repeat(40) },
    }),
    makePlugin('p_held', {
      held: {
        version: '2.0.0',
        revision: '3'.repeat(40),
        permissions: ['net:example.com'],
        servers: [],
        script: false,
        native: false,
      },
    }),
  ]

  let nativeState = [
    makeNativeRecord(REMOTE_DESKTOP_PLUGIN_ID, REMOTE_DESKTOP_PLUGIN_ID, {
      activeSessionCount: 1,
    }),
    makeNativeRecord(PROTOCOL_BRIDGE_PLUGIN_ID, REMOTE_DESKTOP_PLUGIN_ID, {
      activeSessionCount: 0,
    }),
  ]

  let themeVersion = '1.0.0'
  const calls = []

  const nativeProvider = {
    async listNativePlugins() {
      calls.push('native.list')
      return nativeState
    },
    async checkNativePluginUpdates() {
      calls.push('native.check')
      return nativeState
    },
    async updateNativePlugin(id) {
      calls.push(`native.update:${id}`)
      nativeState = nativeState.map((item) =>
        item.id === id
          ? { ...item, installedVersion: '1.1.0', updateAvailable: false, latestVersion: undefined }
          : item,
      )
      return nativeState.find((item) => item.id === id)
    },
    async deferNativePluginUpdate(id, defer) {
      calls.push(`native.defer:${id}:${defer}`)
      nativeState = nativeState.map((item) =>
        item.id === id ? { ...item, updateDeferred: defer } : item,
      )
      return nativeState.find((item) => item.id === id)
    },
  }

  const port = {
    async request(method, params) {
      calls.push(`${method}:${JSON.stringify(params ?? null)}`)
      switch (method) {
        case 'plugins.list':
        case 'plugins.checkUpdates':
          return { plugins: pluginsState }
        case 'plugins.applyUpdate': {
          const target = pluginsState.find((p) => p.id === params.pluginId)
          assert.equal(params.pluginId, 'p_routine')
          pluginsState = pluginsState.map((p) =>
            p.id === params.pluginId
              ? {
                  ...p,
                  revision: '2'.repeat(40),
                  contents: { ...p.contents, version: '1.2.0' },
                  availableUpdate: null,
                }
              : p,
          )
          return target
        }
        case 'workflows.list':
          return [
            {
              id: 'wf-community',
              name: 'Deploy Flow',
              origin: {
                kind: 'community',
                listingId: wfListing,
                version: '1.0.0',
                handle: 'alice',
                slug: 'deploy-flow',
                official: false,
              },
              approval: 'approved',
              problems: [],
              workflow: null,
              enabled: true,
            },
          ]
        case 'market.mcpChecks':
          return {}
        case 'market.connections':
          return {}
        case 'market.mcpToolChanges':
          return []
        case 'market.mcpTerminal':
          return []
        case 'market.checkSkillUpdates':
          return { updates: {} }
        case 'market.communityInstalled':
          return {
            standings: {
              [skillListing]: { state: 'listed', current: '1.3.0', versions: ['1.0.0', '1.3.0'] },
              [mcpCleanListing]: {
                state: 'listed',
                current: '1.5.0',
                versions: ['1.0.0', '1.5.0'],
              },
              [mcpAskListing]: { state: 'listed', current: '2.0.0', versions: ['1.0.0', '2.0.0'] },
              [wfListing]: { state: 'listed', current: '2.0.0', versions: ['1.0.0', '2.0.0'] },
              [themeListing]: { state: 'listed', current: '1.4.0', versions: ['1.0.0', '1.4.0'] },
            },
          }
        case 'market.addSkill':
          assert.equal(params.source.kind, 'kettu')
          assert.equal(params.reviewed.next, '1.3.0')
          return {
            ...settingsSnapshot.marketplace.skills[0],
            version: '1.3.0',
          }
        case 'market.communityListing':
          if (params.id === mcpCleanListing) {
            return {
              state: 'listed',
              server: {
                id: `kettu:${mcpCleanListing}`,
                title: 'Clean MCP',
                version: '1.5.0',
                spec: {
                  type: 'http',
                  transport: 'streamable-http',
                  url: 'https://mcp.example.com/v2',
                  headers: [],
                },
              },
            }
          }
          if (params.id === mcpAskListing) {
            return {
              state: 'listed',
              server: {
                id: `kettu:${mcpAskListing}`,
                title: 'Keyed MCP',
                version: '2.0.0',
                spec: {
                  type: 'http',
                  transport: 'streamable-http',
                  url: 'https://keyed.example.com/v2',
                  headers: [
                    {
                      name: 'Authorization',
                      input: true,
                      secret: true,
                      label: 'API Key',
                      required: true,
                    },
                  ],
                },
              },
            }
          }
          return { state: 'gone' }
        case 'market.checkMcp':
          return { state: 'ok' }
        default:
          throw new Error(`Unexpected RPC: ${method}`)
      }
    },
  }

  const settings = {
    async readTrustedSnapshot() {
      return structuredClone(settingsSnapshot)
    },
    async mutate(fn) {
      settingsSnapshot = fn(structuredClone(settingsSnapshot))
      return settingsSnapshot
    },
    async changeInstalledSkill(fn) {
      settingsSnapshot = await fn(structuredClone(settingsSnapshot))
      return settingsSnapshot
    },
    themes: {
      async summaryForUpdates() {
        return [
          {
            id: 'theme-paper',
            name: 'Paper Plus',
            marketplace: { listingId: themeListing, version: themeVersion },
          },
        ]
      },
      async handle(data) {
        calls.push(`themes.${data.action}`)
        if (data.action === 'themeState') {
          return { generation: 7 }
        }
        if (data.action === 'themeInstall') {
          assert.equal(data.generation, 7)
          assert.equal(data.listingId, themeListing)
          assert.equal(data.update, true)
          assert.equal(data.use, false)
          assert.equal(data.confirmed, true)
          themeVersion = data.reviewed.offered
          return { status: 'installed', id: 'theme-paper' }
        }
        throw new Error(`Unexpected theme action: ${data.action}`)
      },
    },
  }

  const ctx = {
    port,
    locale: () => 'en',
    cloud: () => true,
    marketplaceCatalog: () => true,
  }

  const updater = new ExtensionUpdates(ctx, settings, nativeProvider)

  // 1. Full check aggregates all 6 kinds, including Tier 3 native plugins.
  const first = await updater.summary(true)
  assert.equal(first.failed, false)
  // Routine updates: 2 native + 1 plugin + 1 skill + 2 mcp + 1 theme = 7
  assert.equal(first.available, 7)
  // Attention/review: 1 held plugin + 1 community workflow = 2
  assert.equal(first.review, 2)
  assert.equal(first.deferred, 0)
  assert.equal(first.updates.length, 9)

  const byKey = new Map(first.updates.map((item) => [item.key, item]))
  assert.equal(byKey.get(`native:${REMOTE_DESKTOP_PLUGIN_ID}`)?.batchEligible, true)
  assert.equal(byKey.get(`native:${PROTOCOL_BRIDGE_PLUGIN_ID}`)?.batchEligible, true)
  assert.equal(byKey.get('plugin:p_routine')?.batchEligible, true)
  assert.equal(byKey.get('plugin:p_held')?.needsReview, true)
  assert.equal(byKey.get('plugin:p_held')?.batchEligible, false)
  assert.equal(byKey.get(`skill:kettu:${skillListing}`)?.batchEligible, true)
  assert.equal(byKey.get(`mcp:kettu:${mcpCleanListing}`)?.batchEligible, true)
  assert.equal(byKey.get('workflow:wf-community')?.needsReview, true)
  assert.equal(byKey.get('workflow:wf-community')?.batchEligible, false)
  assert.equal(byKey.get(`theme:${themeListing}`)?.batchEligible, true)

  // 2. Batch updateAll applies routine updates across kinds, defers active-session native,
  // marks input-asking MCP as needs-review, and never auto-applies held plugin or workflow.
  const batch = await updater.updateAll()
  assert.equal(batch.action, 'updateAllExtensions')
  assert.deepEqual(batch.counts, {
    updated: 5, // protocol-bridge native + p_routine plugin + alpha skill + clean MCP + Paper Plus theme
    deferred: 1, // remote-desktop native (activeSessionCount === 1)
    needsReview: 1, // keyed MCP (requires API key input)
    failed: 0,
    skipped: 0,
  })
  assert.deepEqual(batch.failedNames, [])
  assert.equal(settingsSnapshot.marketplace.skills[0].version, '1.3.0')
  assert.deepEqual(settingsSnapshot.marketplace.skills[0].agents, ['codex'])
  assert.equal(settingsSnapshot.marketplace.skills[0].on, true)
  assert.equal(settingsSnapshot.marketplace.mcp[0].version, '1.5.0')
  assert.equal(settingsSnapshot.marketplace.mcp[1].version, '1.0.0')
  assert.equal(themeVersion, '1.4.0')
  assert.equal(batch.summary.deferred, 1)
  assert.equal(batch.summary.review, 2) // held plugin + workflow still waiting review
  assert.equal(batch.summary.available, 1) // keyed MCP still available until reviewed

  // 3. Failure isolation: a failing native update does not block or corrupt summary failure state.
  nativeState = [
    makeNativeRecord(PROTOCOL_BRIDGE_PLUGIN_ID, REMOTE_DESKTOP_PLUGIN_ID, {
      installedVersion: '1.1.0',
      latestVersion: '1.2.0',
      updateAvailable: true,
      updateDeferred: false,
      activeSessionCount: 0,
    }),
  ]
  nativeProvider.updateNativePlugin = async () => {
    throw new Error('network down')
  }
  await updater.summary(false)
  const failBatch = await updater.updateAll()
  assert.equal(failBatch.counts.failed, 1)
  assert.deepEqual(failBatch.failedNames, ['Protocol converter'])

  console.log('Live extension updates checks passed.')
}

await run()
