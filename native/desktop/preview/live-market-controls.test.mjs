// Run alone with `node native/desktop/preview/live-market-controls.test.mjs`.
// Synthetic in-memory verification for installed plugin controls aligned with upstream
// plugin-contract.ts, plugin-choices.ts, plugin-controls.ts, plugin-settings.ts,
// plugin-activity.ts, plugin-native.ts, plugin-background.ts, and plugin-recalls.ts.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET_CANARY = 'sk-plugin-controls-secret-canary-449911'
const BEARER_CANARY = `Bearer ${SECRET_CANARY}`
const RAW_ERR_CANARY = `EACCES /Users/private/.secret token=${SECRET_CANARY}`

function assertNoCanaries(value, label) {
  const serialized = JSON.stringify(value)
  assert.equal(serialized.includes(SECRET_CANARY), false, `${label} leaked SECRET_CANARY`)
  assert.equal(serialized.includes(BEARER_CANARY), false, `${label} leaked BEARER_CANARY`)
}

export async function verifyLiveMarketControls({ MarketControls, PreviewError }) {
  const PLUGIN_ID = 'p112233445566'
  const DEV_PLUGIN_ID = 'paabbccddeeff'
  let nowMs = 1_700_000_000_000
  let cloudEnabled = true
  let supportActivity = true

  const makeBasePlugin = (overrides = {}) => ({
    id: PLUGIN_ID,
    source: { kind: 'kettu', id: 'listing-linear-helper' },
    development: false,
    enabled: true,
    installedAt: 1_699_990_000_000,
    updatedAt: 1_699_995_000_000,
    revision: '1.0.0',
    origin: '@kettu/linear-helper',
    contents: {
      name: 'linear-helper',
      title: 'Linear Helper',
      description: 'Connects Linear issues to Kettu sessions.',
      version: '1.0.0',
      author: 'Kettu',
      homepage: 'https://kettu.sh/plugins/linear',
      repository: 'https://github.com/kettu/linear-helper',
      license: 'MIT',
      titles: { 'zh-CN': 'Linear 助手', en: 'Linear Helper' },
      descriptions: { 'zh-CN': '将 Linear 议题接入 Kettu 会话。' },
      kettu: '>=1.0.0',
      icon: null,
      skills: [{ name: 'triage', description: 'Triage issues', path: 'skills/triage' }],
      servers: [],
      commands: [],
      roles: [],
      workflows: [],
      themes: [],
      templates: [
        { name: 'spec', title: 'Spec', description: 'Spec template', path: 'templates/spec' },
      ],
      script: { entry: 'index.js', api: 1 },
      permissions: [
        'tools',
        'projects.add',
        'sessions.start',
        'requests.decide',
        'network.listen',
        'files.read',
        'network:api.linear.app',
      ],
      events: ['session.started'],
      settings: [],
      allSettings: [
        {
          key: 'workspaceUrl',
          type: 'url',
          title: 'Workspace URL',
          titles: { 'zh-CN': '工作区地址' },
          description: 'Base endpoint for your Linear workspace.',
          required: true,
        },
        {
          key: 'apiKey',
          type: 'secret',
          title: 'API Key',
          titles: { 'zh-CN': 'API 密钥' },
          description: 'Stored in host keychain.',
          required: true,
        },
        {
          key: 'syncMode',
          type: 'select',
          title: 'Sync mode',
          default: 'manual',
          options: [
            { value: 'manual', title: 'Manual' },
            { value: 'auto', title: 'Automatic' },
          ],
        },
        {
          key: 'pollMinutes',
          type: 'number',
          title: 'Poll interval',
          default: 5,
          min: 1,
          max: 60,
          step: 1,
          unit: 'min',
          showWhen: { key: 'syncMode', is: ['auto'] },
        },
        {
          key: 'notifyOnAssign',
          type: 'boolean',
          title: 'Notify on assign',
          default: false,
        },
        {
          key: 'labels',
          type: 'multiselect',
          title: 'Watched labels',
          options: [
            { value: 'bug', title: 'Bug' },
            { value: 'feature', title: 'Feature' },
          ],
        },
        {
          key: 'accentColor',
          type: 'color',
          title: 'Badge color',
        },
        {
          key: 'dueDate',
          type: 'date',
          title: 'Target date',
        },
        {
          key: 'exportDir',
          type: 'folder',
          title: 'Export folder',
        },
        {
          key: 'preferredAgent',
          type: 'agent',
          title: 'Default agent',
        },
        {
          key: 'preferredModel',
          type: 'model',
          title: 'Summary model',
        },
        {
          key: 'quickShortcut',
          type: 'shortcut',
          title: 'Quick capture shortcut',
        },
        {
          key: 'promptNotes',
          type: 'text',
          title: 'Prompt template',
        },
        {
          key: 'teamPrefix',
          type: 'string',
          title: 'Team prefix',
          default: 'ENG',
        },
      ],
      settingSections: [
        { before: 'workspaceUrl', title: 'Connection', description: 'API credentials' },
        { before: 'syncMode', title: 'Sync behavior' },
      ],
      tools: [
        {
          name: 'list_issues',
          description: 'List open issues',
          inputSchema: { type: 'object', properties: {}, additionalProperties: false },
        },
      ],
      views: [{ id: 'board', title: { en: 'Issue Board' }, pane: true, page: true }],
      actions: [{ id: 'sync_now', title: { en: 'Sync now' }, description: { en: 'Fetch latest' } }],
      mentions: [{ id: 'issue', title: { en: 'Linear issue' } }],
      links: [{ id: 'linear', patterns: ['https://linear.app/*'] }],
      channels: [],
      botChannels: [],
      syncBackend: null,
      memoryBackend: null,
      quotaSource: null,
      programs: {
        source: 'https://github.com/kettu/linear-helper',
        start: 'auto',
        headless: true,
        programs: [
          {
            platform: 'win32',
            arch: 'x64',
            run: 'linear-daemon.exe',
            path: 'bin/linear-daemon.exe',
          },
        ],
      },
      provides: [{ name: 'syncIssues', description: 'Trigger an issue sync' }],
      hooks: false,
      warnings: [],
    },
    kept: { skills: [], servers: [], workflows: [] },
    previous: { version: '0.9.0', revision: '0.9.0', automatic: false },
    held: null,
    availableUpdate: null,
    skippedUpdate: null,
    updateError: null,
    skipped: [],
    values: {
      workspaceUrl: '',
      syncMode: 'manual',
      pollMinutes: 5,
      notifyOnAssign: false,
      labels: [],
      accentColor: '',
      dueDate: '',
      exportDir: '',
      preferredAgent: '',
      preferredModel: null,
      quickShortcut: '',
      promptNotes: '',
      teamPrefix: 'ENG',
    },
    reach: {
      exportDir: 'open',
    },
    secretsSet: [],
    channelKinds: {},
    scriptState: 'active',
    status: 'Signed in as @dev',
    toolAgents: 'all',
    controls: {
      sessionsAtOnce: 2,
      sessionsPerDay: 20,
      widestMode: 'default-to-auto',
      approves: false,
    },
    listenLan: false,
    listeners: [
      {
        name: 'Webhook',
        address: 'http://127.0.0.1:41990/wh/secret-token-xyz',
        lanAddress: null,
      },
    ],
    background: {
      start: true,
      lastWokeAt: nowMs - 120_000,
      schedules: [{ name: 'default', every: 900_000, nextAt: nowMs + 780_000 }],
    },
    shortcuts: ['Mod+Shift+L'],
    program: {
      bar: null,
      own: {
        platform: 'win32',
        arch: 'x64',
        run: 'linear-daemon.exe',
        path: 'bin/linear-daemon.exe',
      },
      state: 'down',
      problem: `Process exited unexpectedly (${BEARER_CANARY})`,
      firstStart: null,
    },
    requires: [{ plugin: '@kettu/core', pluginId: DEV_PLUGIN_ID, state: 'installed' }],
    address: '@kettu/linear-helper',
    recall: null,
    activeMemoryLayers: [],
    ...overrides,
  })

  const makeDevPlugin = () =>
    makeBasePlugin({
      id: DEV_PLUGIN_ID,
      source: { kind: 'local', path: '/Users/dev/plugins/local-tool' },
      development: true,
      origin: null,
      previous: null,
      program: undefined,
      contents: {
        ...makeBasePlugin().contents,
        name: 'local-tool',
        title: 'Local Tool',
        titles: {},
        descriptions: {},
        version: '0.1.0',
        programs: null,
      },
    })

  let plugins = [makeBasePlugin(), makeDevPlugin()]
  let logsByPlugin = {
    [PLUGIN_ID]: [
      { id: 1, at: nowMs - 20_000, level: 'info', source: 'host', text: 'Activated plugin' },
      {
        id: 2,
        at: nowMs - 10_000,
        level: 'warn',
        source: 'plugin',
        text: `Auth header failed: ${BEARER_CANARY}`,
      },
      {
        id: 3,
        at: nowMs - 5_000,
        level: 'error',
        source: 'plugin',
        text: 'Timeout fetching issues',
      },
    ],
    [DEV_PLUGIN_ID]: [],
  }
  let activityByPlugin = {
    [PLUGIN_ID]: [
      {
        kind: 'network',
        target: 'api.linear.app',
        count: 14,
        sent: 4096,
        received: 32768,
        firstAt: nowMs - 300_000,
        lastAt: nowMs - 5_000,
      },
      {
        kind: 'command',
        target: `linear-daemon.exe --token ${BEARER_CANARY}`,
        count: 2,
        firstAt: nowMs - 200_000,
        lastAt: nowMs - 60_000,
      },
    ],
  }
  let pendingAsks = [
    {
      requestId: 'ask-001',
      pluginId: PLUGIN_ID,
      pluginName: 'linear-helper',
      pluginTitle: 'Linear Helper',
      pluginIcon: null,
      path: '/Users/dev/work/demo-app',
      folderName: 'demo-app',
      name: 'Demo App',
      customName: true,
      reason: 'Link repository to Linear project',
      hostName: 'Workstation',
      expiresAt: nowMs + 60_000,
    },
  ]
  let projectConsents = [
    {
      folder: '/users/dev/work/demo-app',
      path: '/Users/dev/work/demo-app',
      name: 'Demo App',
      status: 'skipped',
      all: false,
      allowedCount: 0,
      skippedCount: 2,
      harnesses: ['claude-code'],
      hasMcp: true,
    },
  ]
  const agents = [
    { id: 'claude-code', name: 'Claude Code', state: 'available', disabled: false },
    { id: 'codex', name: 'Codex', state: 'available', disabled: false },
    { id: 'fake-agent', name: 'Fake Agent', state: 'available', disabled: false },
  ]
  const storedSecrets = new Map()
  const emitted = []
  const rpcLog = []
  let checkOutcomeMode = 'up-to-date'

  const ctx = {
    profile: '/tmp/test-controls',
    locale: () => 'en',
    cloud: () => cloudEnabled,
    emit: (id, data) => emitted.push({ id, data }),
    session: () => '',
    listed: () => false,
    port: {
      async request(method, params) {
        rpcLog.push({ method, params: structuredClone(params) })
        switch (method) {
          case 'plugins.list':
            return { plugins: structuredClone(plugins) }
          case 'agents.list':
            return structuredClone(agents)
          case 'providers.list':
            return [
              {
                id: 'openai',
                name: 'OpenAI',
                kind: 'preset',
                enabled: true,
                models: [
                  { id: 'gpt-4o', name: 'GPT-4o', enabled: true },
                  { id: 'disabled-m', name: 'Disabled', enabled: false },
                ],
              },
            ]
          case 'agents.options':
            return [
              {
                agentId: 'claude-code',
                config: [
                  {
                    id: 'model',
                    name: 'Model',
                    category: 'model',
                    type: 'select',
                    value: 'claude-sonnet-4',
                    choices: [
                      { value: 'claude-sonnet-4', name: 'Claude Sonnet 4' },
                      { value: 'claude-opus-4', name: 'Claude Opus 4' },
                    ],
                  },
                ],
                levels: {},
                remembered: {},
                observedAt: nowMs,
              },
            ]
          case 'plugins.logs':
            return { logs: structuredClone(logsByPlugin[params.pluginId] ?? []), limit: 200 }
          case 'plugins.clearLogs':
            logsByPlugin[params.pluginId] = []
            return undefined
          case 'plugins.activity':
            if (!supportActivity) throw new Error('Unknown method: plugins.activity')
            return { entries: structuredClone(activityByPlugin[params.pluginId] ?? []) }
          case 'plugins.clearActivity':
            activityByPlugin[params.pluginId] = []
            return undefined
          case 'plugins.templates':
            return {
              templates: [
                {
                  id: 'linear-helper:spec',
                  pluginId: PLUGIN_ID,
                  name: 'spec',
                  title: 'Spec Doc',
                  summary: 'Product spec template',
                  type: 'document',
                  files: ['index.md'],
                },
              ],
            }
          case 'plugins.pendingProjectAdds':
            return { asks: structuredClone(pendingAsks) }
          case 'plugins.answerProjectAdd': {
            const idx = pendingAsks.findIndex((a) => a.requestId === params.requestId)
            if (idx < 0) throw new PreviewError('not_found')
            pendingAsks.splice(idx, 1)
            return undefined
          }
          case 'projectConfig.consents':
            return structuredClone(projectConsents)
          case 'projectConfig.allow': {
            const row = projectConsents.find((r) => r.folder === params.folder)
            if (!row) throw new PreviewError('not_found')
            row.status = 'allowed'
            row.all = true
            row.allowedCount = 2
            row.skippedCount = 0
            return undefined
          }
          case 'projectConfig.reset':
            projectConsents = projectConsents.filter((r) => r.folder !== params.folder)
            return undefined
          case 'plugins.setEnabled': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            if (params.enabled && p.recall?.stopped) {
              if (params.acceptRecall !== p.recall.id) {
                throw new PreviewError('conflict')
              }
              p.recall = { ...p.recall, stopped: false }
            }
            p.enabled = params.enabled
            if (params.enabled && p.scriptState === 'disabled') p.scriptState = 'active'
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.setSetting': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            p.values[params.key] = params.value
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.setSecret': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            const k = `${params.pluginId}:${params.key}`
            if (params.value === null) {
              storedSecrets.delete(k)
              p.secretsSet = p.secretsSet.filter((x) => x !== params.key)
            } else {
              storedSecrets.set(k, params.value)
              if (!p.secretsSet.includes(params.key)) p.secretsSet.push(params.key)
            }
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.setToolAgents': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            p.toolAgents = structuredClone(params.agents)
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.setControls': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            p.controls = { ...p.controls, ...params.controls }
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.setListenLan': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            p.listenLan = params.open
            p.listeners = [
              {
                name: 'Webhook',
                address: 'http://127.0.0.1:41990/wh/secret-token-xyz',
                lanAddress: params.open ? 'http://192.168.1.20:41990/wh/secret-token-xyz' : null,
              },
            ]
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.startProgram': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p || !p.program) throw new PreviewError('not_found')
            p.program = { ...p.program, state: 'running', problem: null }
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.reload': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p || !p.development) throw new PreviewError('operation_restricted')
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.checkUpdates': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p) throw new PreviewError('not_found')
            if (checkOutcomeMode === 'available') {
              p.availableUpdate = { version: '1.1.0', revision: '1.1.0', foundAt: nowMs }
              p.held = null
              p.updateError = null
            } else if (checkOutcomeMode === 'held') {
              p.held = {
                version: '2.0.0',
                revision: '2.0.0',
                script: false,
                permissions: ['sessions.content'],
                declared: [...p.contents.permissions, 'sessions.content'],
                servers: [],
                native: false,
                foundAt: nowMs,
              }
              p.availableUpdate = null
              p.updateError = null
            } else if (checkOutcomeMode === 'error') {
              p.updateError = RAW_ERR_CANARY
            } else {
              p.held = null
              p.availableUpdate = null
              p.updateError = null
            }
            return { plugins: structuredClone(plugins) }
          }
          case 'plugins.applyUpdate': {
            const p = plugins.find((x) => x.id === params.pluginId)
            const target = p.held ?? p.availableUpdate
            if (!target) throw new PreviewError('conflict')
            p.previous = { version: p.contents.version, revision: p.revision, automatic: false }
            p.contents.version = target.version
            p.revision = target.revision
            if (p.held) {
              p.contents.permissions = [
                ...new Set([...p.contents.permissions, ...p.held.permissions]),
              ]
            }
            p.held = null
            p.availableUpdate = null
            p.skippedUpdate = null
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.declineUpdate': {
            const p = plugins.find((x) => x.id === params.pluginId)
            const pending = p.held ?? p.availableUpdate
            if (!pending) throw new PreviewError('conflict')
            p.skippedUpdate = {
              version: pending.version,
              revision: pending.revision,
              held: p.held,
              skippedAt: nowMs,
            }
            p.held = null
            p.availableUpdate = null
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.restoreUpdate': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p.skippedUpdate) throw new PreviewError('conflict')
            if (p.skippedUpdate.held) {
              p.held = p.skippedUpdate.held
            } else {
              p.availableUpdate = {
                version: p.skippedUpdate.version,
                revision: p.skippedUpdate.revision,
                foundAt: nowMs,
              }
            }
            p.skippedUpdate = null
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.rollBack': {
            const p = plugins.find((x) => x.id === params.pluginId)
            if (!p.previous) throw new PreviewError('conflict')
            p.contents.version = p.previous.version
            p.revision = p.previous.revision
            p.previous = null
            p.held = null
            p.availableUpdate = null
            p.updatedAt = ++nowMs
            return structuredClone(p)
          }
          case 'plugins.actionRun':
            if (params.actionId === 'sync_now') {
              return { ok: true, notice: 'Synced 3 issues', open: { view: 'board' } }
            }
            return {
              ok: false,
              error: { code: 'failed', detail: `Action failed: ${BEARER_CANARY}` },
            }
          default:
            throw new Error(`Unexpected RPC: ${method}`)
        }
      },
    },
  }

  const controls = new MarketControls(ctx, undefined, () => nowMs)

  // 1. Input validation: reject non-controls actions, unknown keys, invalid IDs, fake-agent.
  await assert.rejects(() => controls.handle(0, 1, { action: 'overview' }), {
    code: 'invalid_request',
  })
  await assert.rejects(
    () => controls.handle(0, 1, { action: 'controls.get', pluginId: PLUGIN_ID, hostMethod: 'x' }),
    { code: 'unexpected_field' },
  )
  await assert.rejects(
    () => controls.handle(0, 1, { action: 'controls.get', pluginId: '../bad' }),
    {
      code: 'invalid_request',
    },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 1, {
        action: 'controls.setToolAgents',
        pluginId: PLUGIN_ID,
        agents: ['fake-agent'],
      }),
    { code: 'invalid_request' },
  )

  // 2. Full snapshot: showWhen hides pollMinutes when syncMode === 'manual', includes guardrails,
  // program, listeners, background, activity, logs (redacted), project adds & consents.
  const snap = await controls.handle(0, 2, { action: 'controls.get', pluginId: PLUGIN_ID })
  assert.equal(snap.action, 'controls.get')
  assert.equal(snap.state, 'needsSetup')
  assert.deepEqual(snap.missingSettingTitles, ['Workspace URL', 'API Key'])
  assert.equal(
    snap.settings.some((s) => s.key === 'pollMinutes'),
    false,
    'showWhen should hide pollMinutes when syncMode is manual',
  )
  assert.equal(snap.settingSections.length, 2)
  assert.equal(snap.guardrails.offerLimits, true)
  assert.equal(snap.guardrails.offerWidestMode, true)
  assert.equal(snap.guardrails.offerApproves, true)
  assert.equal(snap.program.state, 'down')
  assert.equal(snap.program.canStartAgain, true)
  assert.equal(snap.activitySupported, true)
  assert.equal(snap.activity.length, 2)
  assert.equal(snap.hasListeners, true)
  assert.equal(snap.listeners.length, 1)
  assert.equal(snap.background.start, true)
  assert.deepEqual(snap.background.shortcuts, ['Mod+Shift+L'])
  assert.equal(snap.availableAgents.length, 2)
  assert.equal(snap.modelProviders.length, 1)
  assert.equal(snap.modelProviders[0].models.length, 1)
  assert.equal(snap.modelProviders[0].models[0].id, 'gpt-4o')
  assert.equal(snap.agentModels.length, 1)
  assert.equal(snap.agentModels[0].agentId, 'claude-code')
  assert.equal(snap.agentModels[0].models.length, 2)
  assertNoCanaries(snap, 'initial snapshot')

  // 3. Settings form mutations across types + showWhen activation.
  await assert.rejects(
    () =>
      controls.handle(0, 3, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'workspaceUrl',
        value: 'javascript:alert(1)',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 4, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'pollMinutes',
        value: 999,
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 5, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'accentColor',
        value: 'not-a-color',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 6, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'dueDate',
        value: '2026-02-31',
      }),
    { code: 'invalid_request' },
  )

  const afterSelect = await controls.handle(0, 7, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'syncMode',
    value: 'auto',
  })
  assert.equal(
    afterSelect.settings.some((s) => s.key === 'pollMinutes'),
    true,
    'pollMinutes should appear when syncMode is auto',
  )

  const afterNum = await controls.handle(0, 8, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'pollMinutes',
    value: 15,
  })
  assert.equal(afterNum.settings.find((s) => s.key === 'pollMinutes').value, 15)

  const afterMulti = await controls.handle(0, 9, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'labels',
    value: ['feature', 'bug'],
  })
  assert.deepEqual(afterMulti.settings.find((s) => s.key === 'labels').value, ['bug', 'feature'])

  const afterColor = await controls.handle(0, 10, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'accentColor',
    value: '#AbC',
  })
  assert.equal(afterColor.settings.find((s) => s.key === 'accentColor').value, '#aabbcc')

  const afterDate = await controls.handle(0, 11, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'dueDate',
    value: '2026-12-31',
  })
  assert.equal(afterDate.settings.find((s) => s.key === 'dueDate').value, '2026-12-31')

  // Shortcut, model, and multi-line text settings validation & persistence.
  await assert.rejects(
    () =>
      controls.handle(0, 110, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'quickShortcut',
        value: 'Mod+K',
      }),
    { code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 111, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'quickShortcut',
        value: 'Alt+F4',
      }),
    { code: 'invalid_request' },
  )
  const afterShortcut = await controls.handle(0, 112, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'quickShortcut',
    value: 'Mod+Shift+K',
  })
  assert.equal(afterShortcut.settings.find((s) => s.key === 'quickShortcut').value, 'Mod+Shift+K')

  const afterProvModel = await controls.handle(0, 113, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'preferredModel',
    value: { provider: 'openai', model: 'gpt-4o' },
  })
  assert.deepEqual(afterProvModel.settings.find((s) => s.key === 'preferredModel').value, {
    provider: 'openai',
    model: 'gpt-4o',
  })
  const afterAgentModel = await controls.handle(0, 114, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'preferredModel',
    value: { agent: 'claude-code', model: 'claude-sonnet-4' },
  })
  assert.deepEqual(afterAgentModel.settings.find((s) => s.key === 'preferredModel').value, {
    agent: 'claude-code',
    model: 'claude-sonnet-4',
  })
  const afterText = await controls.handle(0, 115, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'promptNotes',
    value: 'Line 1\nLine 2',
  })
  assert.equal(afterText.settings.find((s) => s.key === 'promptNotes').value, 'Line 1\nLine 2')

  const afterUrl = await controls.handle(0, 12, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'workspaceUrl',
    value: 'https://api.linear.app/graphql',
  })
  assert.deepEqual(afterUrl.missingSettingTitles, ['API Key'])

  // Secret save & clear: never leaks value.
  const afterSecret = await controls.handle(0, 13, {
    action: 'controls.setSecret',
    pluginId: PLUGIN_ID,
    key: 'apiKey',
    value: SECRET_CANARY,
  })
  assert.equal(afterSecret.isSet, true)
  assert.equal(afterSecret.state, 'ready')
  assert.equal(afterSecret.settings.find((s) => s.key === 'apiKey').value, null)
  assertNoCanaries(afterSecret, 'afterSecret')

  const afterClearSecret = await controls.handle(0, 14, {
    action: 'controls.setSecret',
    pluginId: PLUGIN_ID,
    key: 'apiKey',
    value: null,
  })
  assert.equal(afterClearSecret.isSet, false)
  assert.equal(afterClearSecret.state, 'needsSetup')

  // 4. Guardrails (plugins.setControls) + Listen LAN + Start Program.
  await assert.rejects(
    () =>
      controls.handle(0, 15, {
        action: 'controls.setControls',
        pluginId: PLUGIN_ID,
        sessionsAtOnce: 0,
      }),
    { code: 'invalid_request' },
  )
  const afterGuardrails = await controls.handle(0, 16, {
    action: 'controls.setControls',
    pluginId: PLUGIN_ID,
    sessionsAtOnce: 5,
    widestMode: 'auto',
    approves: true,
  })
  assert.equal(afterGuardrails.guardrails.sessionsAtOnce, 5)
  assert.equal(afterGuardrails.guardrails.widestMode, 'auto')
  assert.equal(afterGuardrails.guardrails.approves, true)

  const afterLan = await controls.handle(0, 17, {
    action: 'controls.setListenLan',
    pluginId: PLUGIN_ID,
    open: true,
  })
  assert.equal(afterLan.listenLan, true)
  assert.equal(afterLan.listeners.length, 2)

  const afterStartProgram = await controls.handle(0, 18, {
    action: 'controls.startProgram',
    pluginId: PLUGIN_ID,
  })
  assert.equal(afterStartProgram.program.state, 'running')
  assert.equal(afterStartProgram.program.canStartAgain, false)

  // 5. Tool agents selection.
  const afterAgents = await controls.handle(0, 19, {
    action: 'controls.setToolAgents',
    pluginId: PLUGIN_ID,
    agents: ['claude-code', 'claude-code'],
  })
  assert.deepEqual(afterAgents.toolAgents, ['claude-code'])

  // 6. Logs & Activity fetch + clear + older-host fallback.
  const fetchedLogs = await controls.handle(0, 20, { action: 'controls.logs', pluginId: PLUGIN_ID })
  assert.equal(fetchedLogs.logs.length, 3)
  assertNoCanaries(fetchedLogs, 'fetchedLogs')
  const clearedLogs = await controls.handle(0, 21, {
    action: 'controls.clearLogs',
    pluginId: PLUGIN_ID,
  })
  assert.deepEqual(clearedLogs.logs, [])

  const fetchedActivity = await controls.handle(0, 22, {
    action: 'controls.activity',
    pluginId: PLUGIN_ID,
  })
  assert.equal(fetchedActivity.entries.length, 2)
  assertNoCanaries(fetchedActivity, 'fetchedActivity')
  const clearedActivity = await controls.handle(0, 23, {
    action: 'controls.clearActivity',
    pluginId: PLUGIN_ID,
  })
  assert.deepEqual(clearedActivity.entries, [])

  supportActivity = false
  const olderHostSnap = await controls.handle(0, 24, {
    action: 'controls.get',
    pluginId: PLUGIN_ID,
  })
  assert.equal(olderHostSnap.activitySupported, false)
  supportActivity = true

  // 7. Dev reload.
  await assert.rejects(
    () => controls.handle(0, 25, { action: 'controls.reload', pluginId: PLUGIN_ID }),
    { code: 'operation_restricted' },
  )
  const reloaded = await controls.handle(0, 26, {
    action: 'controls.reload',
    pluginId: DEV_PLUGIN_ID,
  })
  assert.equal(reloaded.pluginId, DEV_PLUGIN_ID)

  // 8. Updates: check, available apply, held confirm, decline -> skippedUpdate -> restoreUpdate, rollback.
  cloudEnabled = false
  await assert.rejects(
    () => controls.handle(0, 27, { action: 'controls.checkUpdates', pluginId: PLUGIN_ID }),
    { code: 'operation_restricted' },
  )
  cloudEnabled = true

  checkOutcomeMode = 'available'
  const checkedAvail = await controls.handle(0, 28, {
    action: 'controls.checkUpdates',
    pluginId: PLUGIN_ID,
  })
  assert.equal(checkedAvail.outcome, 'available')
  // A delayed plugins.changed echo from checkUpdates must NOT break the staged handle
  // as long as the underlying update state on host is unchanged.
  nowMs += 500
  controls.receive({ type: 'plugins.changed' })
  const appliedAvail = await controls.handle(0, 29, {
    action: 'controls.applyUpdate',
    pluginId: PLUGIN_ID,
    reviewHandle: checkedAvail.reviewHandle,
  })
  assert.equal(appliedAvail.version, '1.1.0')
  assert.equal(appliedAvail.previous.version, '1.0.0')

  checkOutcomeMode = 'held'
  const checkedHeld = await controls.handle(0, 30, {
    action: 'controls.checkUpdates',
    pluginId: PLUGIN_ID,
  })
  assert.equal(checkedHeld.outcome, 'held')
  await assert.rejects(
    () =>
      controls.handle(0, 31, {
        action: 'controls.applyUpdate',
        pluginId: PLUGIN_ID,
        reviewHandle: checkedHeld.reviewHandle,
        confirmed: false,
      }),
    { code: 'operation_restricted' },
  )

  // Decline creates skippedUpdate; restoreUpdate brings held update back!
  const reSnapHeld = await controls.handle(0, 32, { action: 'controls.get', pluginId: PLUGIN_ID })
  const declined = await controls.handle(0, 33, {
    action: 'controls.declineUpdate',
    pluginId: PLUGIN_ID,
    reviewHandle: reSnapHeld.reviewHandle,
  })
  assert.equal(declined.heldUpdate, null)
  assert.equal(declined.skippedUpdate.version, '2.0.0')
  assert.equal(declined.skippedUpdate.permissions.length, 1)

  const restored = await controls.handle(0, 34, {
    action: 'controls.restoreUpdate',
    pluginId: PLUGIN_ID,
    reviewHandle: declined.reviewHandle,
  })
  assert.equal(restored.skippedUpdate, null)
  assert.equal(restored.heldUpdate.version, '2.0.0')

  const appliedHeld = await controls.handle(0, 35, {
    action: 'controls.applyUpdate',
    pluginId: PLUGIN_ID,
    reviewHandle: restored.reviewHandle,
    confirmed: true,
  })
  assert.equal(appliedHeld.version, '2.0.0')

  const rolledBack = await controls.handle(0, 36, {
    action: 'controls.rollBack',
    pluginId: PLUGIN_ID,
    reviewHandle: appliedHeld.reviewHandle,
  })
  assert.equal(rolledBack.version, '1.1.0')
  assert.equal(rolledBack.previous, null)

  // Update error redaction.
  checkOutcomeMode = 'error'
  const checkedErr = await controls.handle(0, 37, {
    action: 'controls.checkUpdates',
    pluginId: PLUGIN_ID,
  })
  assert.equal(checkedErr.outcome, 'error')
  assertNoCanaries(checkedErr, 'update error')

  // Recall acceptance via controls.setEnabled(acceptRecall).
  plugins[0].enabled = false
  plugins[0].recall = {
    id: 'recall-2026-01',
    reason: { en: 'Security advisory', 'zh-CN': '安全通告' },
    recalledAt: nowMs,
    stopped: true,
  }
  const recalledSnap = await controls.handle(0, 38, { action: 'controls.get', pluginId: PLUGIN_ID })
  assert.equal(recalledSnap.state, 'recalled')
  // Turning on a recalled plugin without accepting its recall must be rejected by the host.
  await assert.rejects(
    () =>
      controls.handle(0, 381, {
        action: 'controls.setEnabled',
        pluginId: PLUGIN_ID,
        enabled: true,
      }),
    { code: 'conflict' },
  )
  await assert.rejects(
    () =>
      controls.handle(0, 382, {
        action: 'controls.setEnabled',
        pluginId: PLUGIN_ID,
        enabled: true,
        acceptRecall: 'recall-wrong-id',
      }),
    { code: 'conflict' },
  )
  const reEnabled = await controls.handle(0, 39, {
    action: 'controls.setEnabled',
    pluginId: PLUGIN_ID,
    enabled: true,
    acceptRecall: 'recall-2026-01',
  })
  assert.equal(reEnabled.enabled, true)
  assert.equal(reEnabled.recall.stopped, false)

  // 9. Project-add asks & project config consents.
  const answered = await controls.handle(0, 40, {
    action: 'controls.answerProjectAdd',
    pluginId: PLUGIN_ID,
    requestId: 'ask-001',
    allow: true,
  })
  assert.equal(answered.asks.length, 0)

  const consentsSnap = await controls.handle(0, 41, { action: 'controls.projectConsents' })
  const consentHandle = consentsSnap.items[0].handle
  await assert.rejects(
    () =>
      controls.handle(0, 42, {
        action: 'controls.allowProjectConsent',
        handle: consentHandle,
        revision: consentsSnap.revision + 99,
      }),
    { code: 'conflict' },
  )
  const allowedConsent = await controls.handle(0, 43, {
    action: 'controls.allowProjectConsent',
    handle: consentHandle,
    revision: consentsSnap.revision,
  })
  assert.equal(allowedConsent.items[0].status, 'allowed')

  const resetConsent = await controls.handle(0, 44, {
    action: 'controls.resetProjectConsent',
    handle: consentHandle,
    revision: allowedConsent.revision,
  })
  assert.equal(resetConsent.items.length, 0)

  // 10. Search action execution (official PluginViewActionResult: notice + open).
  const actionRes = await controls.handle(0, 45, {
    action: 'controls.runAction',
    pluginId: PLUGIN_ID,
    actionId: 'sync_now',
  })
  assert.equal(actionRes.ok, true)
  assert.equal(actionRes.message, 'Synced 3 issues')
  assert.equal(actionRes.openView, 'board')

  // 10b. Remote host mode (settings = undefined, marketplaceCatalog = true):
  // typed absolute folder paths (POSIX & Windows) succeed; relative paths are rejected.
  const remoteControls = new MarketControls(
    {
      ...ctx,
      cloud: () => false,
      marketplaceCatalog: () => true,
    },
    undefined,
    () => nowMs,
  )
  const remoteSnap = await remoteControls.handle(0, 450, {
    action: 'controls.get',
    pluginId: PLUGIN_ID,
  })
  assert.equal(remoteSnap.cloudEnabled, true)
  const posixSet = await remoteControls.handle(0, 451, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'exportDir',
    value: '/srv/remote/exports',
  })
  assert.equal(posixSet.settings.find((s) => s.key === 'exportDir')?.value, '/srv/remote/exports')
  const winSet = await remoteControls.handle(0, 452, {
    action: 'controls.setSetting',
    pluginId: PLUGIN_ID,
    key: 'exportDir',
    value: 'C:\\Users\\alice\\exports',
  })
  assert.equal(
    winSet.settings.find((s) => s.key === 'exportDir')?.value,
    'C:\\Users\\alice\\exports',
  )
  await assert.rejects(
    () =>
      remoteControls.handle(0, 453, {
        action: 'controls.setSetting',
        pluginId: PLUGIN_ID,
        key: 'exportDir',
        value: 'relative/exports',
      }),
    { code: 'invalid_request' },
  )
  await remoteControls.close()

  // 11. Events (including providers.changed) & close.
  emitted.length = 0
  nowMs += 1_000
  controls.receive({ type: 'plugins.changed' })
  controls.receive({ type: 'providers.changed' })
  controls.receive({
    type: 'plugins.projectAddAsked',
    ask: {
      requestId: 'ask-002',
      pluginId: PLUGIN_ID,
      pluginName: 'linear-helper',
      pluginTitle: 'Linear Helper',
      pluginIcon: null,
      path: '/Users/dev/work/next-app',
      folderName: 'next-app',
      name: 'next-app',
      hostName: 'Workstation',
      expiresAt: nowMs + 90_000,
    },
  })
  controls.receive({ type: 'plugins.projectAddSettled', requestId: 'ask-002' })
  controls.receive({ type: 'projectConfig.consentsChanged' })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    [
      'controls.changed',
      'controls.changed',
      'controls.projectAddAsked',
      'controls.projectAddSettled',
      'controls.projectConsentsChanged',
    ],
  )
  assert.equal(emitted[0].data.scope, 'plugins')
  assert.equal(emitted[1].data.scope, 'providers')

  await controls.close()
  await assert.rejects(
    () => controls.handle(0, 46, { action: 'controls.get', pluginId: PLUGIN_ID }),
    {
      code: 'operation_restricted',
    },
  )
  assert.ok(rpcLog.length > 0)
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
    const [controlsMod, protoMod] = await Promise.all([
      server.ssrLoadModule(path.join(import.meta.dirname, 'live-market-controls.ts')),
      server.ssrLoadModule(path.join(import.meta.dirname, 'protocol.ts')),
    ])
    await verifyLiveMarketControls({
      MarketControls: controlsMod.MarketControls,
      PreviewError: protoMod.PreviewError,
    })
    console.log('Live market controls checks passed.')
  } finally {
    await server.close()
  }
}
