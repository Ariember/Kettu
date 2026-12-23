// Run alone with `node native/desktop/preview/live-desktop-calls.test.mjs`.
// Uses only temporary profiles under os.tmpdir(); never touches a real user profile.
import assert from 'node:assert/strict'
import console from 'node:console'
import { link, mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'

const CANARY = 'secret-desktop-call-canary-7731'

function createMockHost() {
  const browser = []
  const openBrowser = []
  const settings = new Map()
  const themes = new Map()
  const waiters = new Map()

  const record = (map, callId, answer) => {
    const list = map.get(callId) ?? []
    list.push(answer)
    map.set(callId, list)
    const waiter = waiters.get(callId)
    if (waiter) {
      waiters.delete(callId)
      waiter(answer)
    }
  }

  return {
    browser,
    openBrowser,
    settings,
    themes,
    wait(callId) {
      const existing = settings.get(callId)?.[0] ?? themes.get(callId)?.[0]
      if (existing !== undefined) return Promise.resolve(existing)
      return new Promise((resolve) => {
        waiters.set(callId, resolve)
      })
    },
    host: {
      browserResult(callId, value, error) {
        browser.push([callId, value, error])
      },
      openBrowserResult(callId, ok) {
        openBrowser.push([callId, ok])
      },
      settingsResult(callId, answer) {
        assert.equal(
          JSON.stringify(answer).includes(CANARY),
          false,
          `Canary leaked in settingsResult(${callId})`,
        )
        record(settings, callId, answer)
      },
      themeResult(callId, answer) {
        assert.equal(
          JSON.stringify(answer).includes(CANARY),
          false,
          `Canary leaked in themeResult(${callId})`,
        )
        record(themes, callId, answer)
      },
    },
  }
}

export async function verifyLiveDesktopCalls({
  LiveDesktopCalls,
  answerUnboundDesktopCall,
  LiveSettings,
  SettingsTools,
  DEFAULT_SETTINGS,
}) {
  // 1. Unbound / non-live calls always refuse explicitly.
  {
    const mock = createMockHost()
    answerUnboundDesktopCall(mock.host, {
      type: 'host:browser-call',
      callId: 1,
      tool: 'browser_snapshot',
    })
    answerUnboundDesktopCall(mock.host, {
      type: 'host:open-browser',
      callId: 2,
      url: 'https://example.com',
    })
    answerUnboundDesktopCall(mock.host, {
      type: 'host:settings-call',
      callId: 3,
      call: { kind: 'read' },
    })
    answerUnboundDesktopCall(mock.host, {
      type: 'host:settings-call',
      callId: 4,
      call: { kind: 'change', patch: { appearance: { theme: 'dark' } } },
    })
    answerUnboundDesktopCall(mock.host, {
      type: 'host:theme-call',
      callId: 5,
      call: { kind: 'list' },
    })
    answerUnboundDesktopCall(mock.host, {
      type: 'host:settings-call',
      callId: Number.NaN,
      call: { kind: 'read' },
    })
    assert.equal(mock.browser.length, 1)
    assert.equal(mock.browser[0][0], 1)
    assert.equal(mock.browser[0][1], undefined)
    assert.equal(mock.browser[0][2].code, 'unavailable')
    assert.deepEqual(mock.openBrowser, [[2, false]])
    assert.deepEqual(mock.settings.get(3), [{ error: 'settings_unavailable' }])
    assert.deepEqual(mock.settings.get(4), [{ error: 'settings_unavailable' }])
    assert.deepEqual(mock.themes.get(5), [{ error: 'themes_unavailable' }])
    assert.equal(mock.settings.size, 2)
  }

  const profile = await mkdtemp(path.join(tmpdir(), 'gpui-desktop-calls-'))
  const file = path.join(profile, 'settings.json')
  try {
    const settings = new LiveSettings(profile, 'en')
    await settings.load()
    const calls = new LiveDesktopCalls(settings)
    const mock = createMockHost()
    let nextCallId = 100

    const invokeSettings = (call) => {
      const callId = ++nextCallId
      calls.handle(mock.host, { type: 'host:settings-call', callId, call })
      return mock.wait(callId).then((answer) => ({ callId, answer }))
    }
    const invokeTheme = (call) => {
      const callId = ++nextCallId
      calls.handle(mock.host, { type: 'host:theme-call', callId, call })
      return mock.wait(callId).then((answer) => ({ callId, answer }))
    }

    // 2. Before settings.bind(), both reads and writes (ordinary and plugins) are refused.
    const unboundRead = await invokeSettings({ kind: 'read' })
    assert.deepEqual(unboundRead.answer, { error: 'settings_unavailable' })

    const unboundWrite = await invokeSettings({
      kind: 'change',
      patch: { appearance: { theme: 'dark' } },
    })
    assert.deepEqual(unboundWrite.answer, { error: 'settings_unavailable' })
    const unboundPluginWrite = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: { marketplace: { skillsEdit: { remove: [], put: [] } } },
    })
    assert.deepEqual(unboundPluginWrite.answer, { error: 'settings_unavailable' })
    await assert.rejects(() => stat(file), { code: 'ENOENT' })

    // 3. Bind LiveSettings and verify reads, clone isolation, and approved changes persist atomically.
    let failNextApply = false
    const applied = []
    await settings.bind(async (next) => {
      if (failNextApply) {
        failNextApply = false
        throw new Error(`host apply failed ${CANARY}`)
      }
      applied.push(next)
    })

    const initialRead = await invokeSettings({ kind: 'read' })
    assert.equal(initialRead.answer.result.desktop, true)
    assert.deepEqual(initialRead.answer.result.facts, {})
    assert.equal(initialRead.answer.result.file.appearance.theme, 'system')
    assert.equal(initialRead.answer.result.file.terminal.fontSize, 13)
    assert.deepEqual(initialRead.answer.result.file.marketplace.skills, [])
    assert.deepEqual(initialRead.answer.result.file.marketplace.mcp, [])

    // Mutating the returned snapshot must never mutate LiveSettings' internal state.
    initialRead.answer.result.file.appearance.theme = 'dark'
    const reread = await invokeSettings({ kind: 'read' })
    assert.equal(reread.answer.result.file.appearance.theme, 'system')

    const updated = await invokeSettings({
      kind: 'change',
      patch: { appearance: { theme: 'dark' }, terminal: { fontSize: 14 } },
    })
    assert.equal(updated.answer.result.file.appearance.theme, 'dark')
    assert.equal(updated.answer.result.file.terminal.fontSize, 14)
    const savedText = await readFile(file, 'utf8')
    const reopened = new LiveSettings(profile, 'en')
    await reopened.load()
    assert.equal(reopened.snapshot().appearance.theme, 'dark')
    assert.equal(reopened.snapshot().terminal.fontSize, 14)

    // 4. End-to-end SettingsTools approval gate: denied / bot_work changes never write;
    // each approved change persists on the same queue as desktop preferences.
    let nextDecision = 'keep'
    const askLog = []
    const settingsTools = new SettingsTools({
      platform: process.platform,
      read: async () => {
        const { answer } = await invokeSettings({ kind: 'read' })
        if ('error' in answer) throw new Error(answer.error)
        return answer.result
      },
      apply: async (patch) => {
        const { answer } = await invokeSettings({ kind: 'change', patch })
        if ('error' in answer) throw new Error(answer.error)
        return answer.result
      },
      setPluginSetting: async () => {
        throw new Error('plugin settings unavailable')
      },
      local: async () => ({
        agents: [{ id: 'codex', name: 'Codex' }],
        harnesses: [{ id: 'codex', name: 'Codex' }],
        modes: {},
        plugins: [],
        facts: {},
      }),
      directAccess: () => false,
      isBotWork: (sessionId) => sessionId === 'bot-work-1',
      ask: (_sessionId, ask) => {
        askLog.push(ask)
        return {
          entryId: `entry-${askLog.length}`,
          answer: Promise.resolve({ decision: nextDecision }),
        }
      },
      recorded: () => null,
      settle: () => {},
      open: () => false,
      words: (key) => key,
      english: (key) => key,
    })

    const found = await settingsTools.call(
      { sessionId: 'session-1', external: false },
      'find_settings',
      { query: 'appearance.colorMode.name' },
    )
    assert.equal(found.isError, undefined)
    assert.equal(found.structuredContent.rows.length > 0, true)

    // Unapproved change (user chooses Don't change): nothing changes on disk.
    nextDecision = 'keep'
    const denied = await settingsTools.call(
      { sessionId: 'session-1', external: false },
      'change_settings',
      { changes: [{ id: 'appearance.color-mode', value: 'light' }] },
    )
    assert.equal(denied.structuredContent.changed, false)
    assert.equal(settings.snapshot().appearance.theme, 'dark')
    assert.equal(await readFile(file, 'utf8'), savedText)

    // Bot work session: refused without asking or mutating.
    const botWorkRefused = await settingsTools.call(
      { sessionId: 'bot-work-1', external: false },
      'change_settings',
      { changes: [{ id: 'appearance.color-mode', value: 'light' }] },
    )
    assert.equal(botWorkRefused.isError, true)
    assert.equal(settings.snapshot().appearance.theme, 'dark')

    // Approved supported change: persists atomically to settings.json.
    nextDecision = 'change'
    const approved = await settingsTools.call(
      { sessionId: 'session-2', external: false },
      'change_settings',
      {
        changes: [
          { id: 'appearance.color-mode', value: 'light' },
          { id: 'terminal.font-size', value: 12 },
        ],
      },
    )
    assert.equal(approved.isError, undefined)
    assert.equal(approved.structuredContent.changed, true)
    assert.equal(settings.snapshot().appearance.theme, 'light')
    assert.equal(settings.snapshot().terminal.fontSize, 12)

    // SettingsTools owns the approval. The desktop must not ask again or drop it.
    const previousAskCount = askLog.length
    const strictAttempt = await settingsTools.call(
      { sessionId: 'session-3', external: false },
      'change_settings',
      { changes: [{ id: 'general.strict-permissions', value: true }] },
    )
    assert.equal(strictAttempt.isError, undefined)
    assert.equal(strictAttempt.structuredContent.changed, true)
    assert.equal(askLog.length, previousAskCount + 1)
    assert.equal(settings.snapshot().general.strictPermissions, true)

    const agentChanges = {
      general: {
        agentPasswords: true,
        lightModel: { mode: 'session' },
        thinkingTranslationModel: { mode: 'follow' },
        scratchSessionSubdirs: true,
      },
      appearance: {
        sidebarStyle: 'activity',
        sidebarActivityTime: false,
        uiSize: 15,
        codeLigatures: true,
      },
      notifications: { island: false, plugins: false },
      thread: { autoTranslateThoughts: true },
      idleSessions: { compact: true },
      remote: { name: 'Desk', direct: { web: true } },
      computerUse: { pauseOnUse: true },
      updates: { checkAgents: false },
      agents: { codex: { autoUpdate: false } },
      mcp: { kettu: { external: { enabled: true, httpEnabled: false, port: 4321 } } },
      agentOrder: ['antigravity', 'codex'],
      shortcuts: { overrides: {} },
    }
    const stored = await invokeSettings({ kind: 'change', patch: agentChanges })
    assert.equal(stored.answer.error, undefined)
    const restart = new LiveSettings(profile, 'en')
    await restart.load()
    for (const file of [stored.answer.result.file, restart.snapshot()]) {
      assert.equal(file.general.strictPermissions, true)
      assert.equal(file.general.agentPasswords, true)
      assert.equal(file.general.lightModel.mode, 'session')
      assert.equal(file.appearance.sidebarStyle, 'activity')
      assert.equal(file.appearance.sidebarActivityTime, false)
      assert.equal(file.appearance.uiSize, 15)
      assert.equal(file.appearance.codeLigatures, true)
      assert.equal(file.thread.autoTranslateThoughts, true)
      assert.equal(file.notifications.island, false)
      assert.equal(file.idleSessions.compact, true)
      assert.equal(file.remote.direct.web, true)
      assert.equal(file.computerUse.pauseOnUse, true)
      assert.equal(file.updates.checkAgents, false)
      assert.equal(file.agents.codex.autoUpdate, false)
      assert.deepEqual(file.agentOrder, agentChanges.agentOrder)
      assert.deepEqual(file.mcp.kettu.external, agentChanges.mcp.kettu.external)
    }
    // 5. Reject invalid values, plugin escalation and malformed calls without writes.
    const appliedBefore = applied.length
    const diskBefore = await readFile(file, 'utf8')
    const rejectedCases = [
      [{ kind: 'read', extra: true }, 'invalid_settings_call'],
      [{ kind: 'unknown' }, 'invalid_settings_call'],
      [null, 'invalid_settings_call'],
      [
        { kind: 'change', plugins: true, patch: { appearance: { theme: 'dark' } } },
        'settings_plugins_forbidden',
      ],
      [
        { kind: 'change', plugins: false, patch: { appearance: { theme: 'dark' } } },
        'settings_plugins_forbidden',
      ],
      [
        { kind: 'change', patch: { appearance: { theme: 'dark' } }, extra: 1 },
        'invalid_settings_call',
      ],
      [{ kind: 'change', patch: {} }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { general: {} } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { general: { strictPermissions: 1 } } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { general: { agentPasswords: 1 } } }, 'invalid_settings_patch'],
      [
        { kind: 'change', patch: { general: { lightModel: { mode: 'bogus' } } } },
        'invalid_settings_patch',
      ],
      [
        { kind: 'change', patch: { general: { thinkingTranslationModel: { mode: 'bogus' } } } },
        'invalid_settings_patch',
      ],
      [
        { kind: 'change', patch: { general: { defaultAgent: 'fake-agent' } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { appearance: { colorTheme: 'bad/id' } } },
        'invalid_settings_patch',
      ],
      [{ kind: 'change', patch: { terminal: { shellPath: '/bin/sh' } } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { git: { worktreeRoot: 'relative' } } }, 'invalid_settings_patch'],
      [
        {
          kind: 'change',
          patch: { marketplace: { mcpEdit: { put: [] } }, appearance: { theme: 'light' } },
        },
        'invalid_settings_call',
      ],
      [{ kind: 'change', patch: { remote: { enabled: 'yes' } } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { proxy: { mode: 'custom' } } }, 'invalid_settings_patch'],
      [
        { kind: 'change', patch: { browser: { defaultEngine: 'unknown' } } },
        'invalid_settings_patch',
      ],
      [{ kind: 'change', patch: { computerUse: { enabled: 7 } } }, 'invalid_settings_patch'],
      [
        { kind: 'change', patch: { agents: { codex: { enabled: 'false' } } } },
        'invalid_settings_patch',
      ],
      [{ kind: 'change', patch: { shortcuts: { overrides: true } } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { usage: { indicators: 0 } } }, 'invalid_settings_patch'],
      [
        { kind: 'change', patch: JSON.parse('{"__proto__":{"polluted":true}}') },
        'settings_change_unsupported',
      ],
      [{ kind: 'change', patch: { constructor: {} } }, 'settings_change_unsupported'],
      [{ kind: 'change', patch: { terminal: { fontSize: 999 } } }, 'invalid_settings_patch'],
      [{ kind: 'change', patch: { appearance: { zoom: 2.5 } } }, 'invalid_settings_patch'],
    ]
    for (const [badCall, expectedError] of rejectedCases) {
      const { answer } = await invokeSettings(badCall)
      assert.deepEqual(
        answer,
        { error: expectedError },
        `Expected ${expectedError} for ${JSON.stringify(badCall)}`,
      )
    }
    assert.equal(applied.length, appliedBefore)
    assert.equal(await readFile(file, 'utf8'), diskBefore)

    // 5b. Narrow trusted PluginsService marketplace.skillsEdit / mcpEdit flow:
    // install, readback, toggle off/on, ordinary patch preservation, rollback on failure,
    // GPUI projection isolation, uninstall, and strict boundary rejections.
    const pluginId = 'p1234567890ab'
    const pluginRoot = path.join(profile, 'marketplace', 'kettu-plugins', pluginId)
    const pluginPkgDir = path.join(pluginRoot, 'v-abcdef123456')
    const pluginDataDir = path.join(pluginRoot, 'data')
    const pluginSkill = {
      id: `plugin:${pluginId}:lint-check`,
      name: 'lint-check',
      description: 'Run lint checklist',
      source: 'plugin',
      origin: 'demo-pack',
      version: '1.0.0',
      agents: 'all',
      on: true,
    }
    const pluginHttpServer = {
      id: `plugin:${pluginId}:docs-http`,
      name: 'docs-http',
      title: 'Docs HTTP',
      source: 'plugin',
      version: '1.0.0',
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://mcp.example.com/docs',
        headers: [
          { name: 'X-Plugin-Client', value: 'demo-pack' },
          { name: 'Authorization', input: true, secret: true, required: true, prefix: 'Bearer ' },
        ],
      },
      agents: ['codex'],
      on: true,
    }
    const pluginStdioServer = {
      id: `plugin:${pluginId}:local-tool`,
      name: 'local-tool',
      title: 'Local Tool',
      source: 'plugin',
      version: '1.0.0',
      spec: {
        type: 'stdio',
        command: path.join(pluginPkgDir, 'bin', 'server.js'),
        args: ['--data', pluginDataDir],
        env: [
          { name: 'NODE_ENV', value: 'production' },
          { name: 'PLUGIN_ROOT', value: pluginPkgDir },
          { name: 'PLUGIN_DATA', value: pluginDataDir },
          { name: 'API_TOKEN', input: true, secret: true, required: false },
        ],
      },
      agents: 'all',
      on: true,
    }

    // Empty no-op plugin edit (e.g. plugin with no skills/servers) is accepted cleanly.
    const noopPluginEdit = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: { remove: [], put: [] },
          mcpEdit: { remove: [], put: [] },
        },
      },
    })
    assert.deepEqual(noopPluginEdit.answer.result.file.marketplace.skills, [])
    assert.deepEqual(noopPluginEdit.answer.result.file.marketplace.mcp, [])

    // Install plugin skills + servers via plugins:true editSettings call.
    const pluginInstalled = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: { remove: [], put: [pluginSkill] },
          mcpEdit: { remove: [], put: [pluginHttpServer, pluginStdioServer] },
        },
      },
    })
    assert.equal(pluginInstalled.answer.result.file.marketplace.skills.length, 1)
    assert.equal(pluginInstalled.answer.result.file.marketplace.skills[0].id, pluginSkill.id)
    assert.equal(pluginInstalled.answer.result.file.marketplace.mcp.length, 2)
    assert.equal(applied.at(-1).marketplace.skills.length, 1)
    assert.equal(applied.at(-1).marketplace.mcp.length, 2)

    // GPUI public settings projection must NEVER expose marketplace/commands/headers/env/URLs.
    const gpuiWire = await settings.handle(0, 1, { action: 'get' })
    const gpuiWireJson = JSON.stringify(gpuiWire)
    assert.equal('marketplace' in gpuiWire, false)
    assert.equal('pluginMarketplace' in gpuiWire, false)
    assert.equal(gpuiWireJson.includes('docs-http'), false)
    assert.equal(gpuiWireJson.includes('local-tool'), false)
    assert.equal(gpuiWireJson.includes('mcp.example.com'), false)
    assert.equal(gpuiWireJson.includes('X-Plugin-Client'), false)
    assert.equal(gpuiWireJson.includes('PLUGIN_ROOT'), false)
    assert.equal(gpuiWireJson.includes(pluginPkgDir), false)

    // GPUI wire cannot patch marketplace or pluginMarketplace directly.
    await assert.rejects(
      () =>
        settings.handle(0, 1, {
          action: 'patch',
          patch: { marketplace: { skillsEdit: { remove: [pluginSkill.id] } } },
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )
    await assert.rejects(
      () =>
        settings.handle(0, 1, {
          action: 'patch',
          patch: { pluginMarketplace: { skills: [], mcp: [] } },
        }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )

    // PluginsService toggle off & on flow: read -> flip `on` -> editSettings(plugins:true).
    const beforeDisable = await invokeSettings({ kind: 'read' })
    const disabled = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: {
            put: beforeDisable.answer.result.file.marketplace.skills.map((s) => ({
              ...s,
              on: false,
            })),
          },
          mcpEdit: {
            put: beforeDisable.answer.result.file.marketplace.mcp.map((m) => ({
              ...m,
              on: false,
            })),
          },
        },
      },
    })
    assert.equal(disabled.answer.result.file.marketplace.skills[0].on, false)
    assert.equal(disabled.answer.result.file.marketplace.mcp[0].on, false)

    // Subsequent ordinary preference patch must preserve persisted pluginMarketplace items.
    const ordinaryAfterPlugin = await invokeSettings({
      kind: 'change',
      patch: { appearance: { theme: 'dark' } },
    })
    assert.equal(ordinaryAfterPlugin.answer.result.file.appearance.theme, 'dark')
    assert.equal(ordinaryAfterPlugin.answer.result.file.marketplace.skills.length, 1)
    assert.equal(ordinaryAfterPlugin.answer.result.file.marketplace.mcp.length, 2)

    // Reload from disk into a fresh LiveSettings and verify strict load preserves everything.
    const reloadedPlugin = new LiveSettings(profile, 'en')
    await reloadedPlugin.load()
    assert.equal(reloadedPlugin.snapshot().appearance.theme, 'dark')
    assert.equal(reloadedPlugin.snapshot().marketplace.skills.length, 1)
    assert.equal(reloadedPlugin.snapshot().marketplace.skills[0].on, false)
    assert.equal(reloadedPlugin.snapshot().marketplace.mcp.length, 2)
    assert.equal(reloadedPlugin.snapshot().marketplace.mcp[0].on, false)

    // Failed apply or failed atomic write during plugins:true edit rolls back and never fakes success.
    const diskBeforePluginFail = await readFile(file, 'utf8')
    failNextApply = true
    const failedApplyPlugin = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: { put: [{ ...pluginSkill, on: true }] },
        },
      },
    })
    assert.deepEqual(failedApplyPlugin.answer, { error: 'settings_update_failed' })
    assert.equal(settings.snapshot().marketplace.skills[0].on, false)
    assert.equal(await readFile(file, 'utf8'), diskBeforePluginFail)

    const guardFile = path.join(profile, 'guard-target')
    await writeFile(guardFile, 'keep-me')
    await link(guardFile, `${file}.tmp`)
    const failedDiskPlugin = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: { put: [{ ...pluginSkill, on: true }] },
        },
      },
    })
    assert.deepEqual(failedDiskPlugin.answer, { error: 'settings_update_failed' })
    assert.equal(settings.snapshot().marketplace.skills[0].on, false)
    assert.equal(applied.at(-1).marketplace.skills[0].on, false)
    assert.equal(await readFile(guardFile, 'utf8'), 'keep-me')
    await rm(`${file}.tmp`)
    await rm(guardFile)

    // Reject privileged escalation, non-plugin items, extra fields, out-of-profile paths,
    // plaintext credentials, and schema conflicts on plugins:true calls.
    const pluginDiskBeforeRejects = await readFile(file, 'utf8')
    const pluginAppliedBeforeRejects = applied.length
    const pluginRejectedCases = [
      // Extra fields / bad plugins flag / mixing ordinary settings
      [
        {
          kind: 'change',
          plugins: true,
          patch: { marketplace: { skillsEdit: { put: [] } } },
          extra: true,
        },
        'invalid_settings_call',
      ],
      [
        {
          kind: 'change',
          plugins: 1,
          patch: { marketplace: { skillsEdit: { put: [] } } },
        },
        'settings_plugins_forbidden',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: { skillsEdit: { put: [] } },
            general: { language: 'zh-CN' },
          },
        },
        'settings_plugins_forbidden',
      ],
      // Whole-list replace or disabledBuiltinSkills forbidden even with plugins:true
      [
        { kind: 'change', plugins: true, patch: { marketplace: { skills: [] } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', plugins: true, patch: { marketplace: { mcp: [] } } },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: { marketplace: { disabledBuiltinSkills: ['foo'] } },
        },
        'settings_change_unsupported',
      ],
      [{ kind: 'change', plugins: true, patch: { marketplace: {} } }, 'invalid_settings_patch'],
      [
        { kind: 'change', plugins: true, patch: { marketplace: { skillsEdit: {} } } },
        'invalid_settings_patch',
      ],
      // Non-plugin put/remove rejected
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              skillsEdit: {
                put: [
                  {
                    ...pluginSkill,
                    id: 'local:00000000-0000-4000-8000-000000000000',
                    source: 'local',
                    origin: profile,
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              skillsEdit: { remove: ['owner/repo:some-user-skill'] },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: { remove: ['io.github.example/user-server'] },
            },
          },
        },
        'settings_change_unsupported',
      ],
      // fake-agent or disallowed server fields (`importedFrom`, `projects`, `oauth`)
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              skillsEdit: { put: [{ ...pluginSkill, agents: ['fake-agent'] }] },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [{ ...pluginHttpServer, importedFrom: [{ path: path.join(profile, 'x') }] }],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [{ ...pluginHttpServer, projects: { mode: 'only', paths: [profile] } }],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginHttpServer,
                    spec: { ...pluginHttpServer.spec, oauth: { flow: 'browser' } },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      // Credentials in HTTP URL / headers / secret default / env
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginHttpServer,
                    spec: {
                      ...pluginHttpServer.spec,
                      url: `https://user:${CANARY}@mcp.example.com/docs`,
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginHttpServer,
                    spec: { ...pluginHttpServer.spec, url: 'http://mcp.example.com/insecure' },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginHttpServer,
                    spec: {
                      ...pluginHttpServer.spec,
                      headers: [{ name: 'Authorization', value: `Bearer ${CANARY}` }],
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginHttpServer,
                    spec: {
                      ...pluginHttpServer.spec,
                      headers: [
                        {
                          name: 'Authorization',
                          input: true,
                          secret: true,
                          required: true,
                          default: CANARY,
                        },
                      ],
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginStdioServer,
                    spec: {
                      ...pluginStdioServer.spec,
                      env: [{ name: 'OPENAI_API_KEY', value: CANARY }],
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      // Stdio command or PLUGIN_ROOT/PLUGIN_DATA escaping the plugin folder
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginStdioServer,
                    spec: {
                      ...pluginStdioServer.spec,
                      command: path.join(profile, 'outside-bin'),
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginStdioServer,
                    spec: {
                      ...pluginStdioServer.spec,
                      command: path.join(pluginPkgDir, '..', '..', 'escape'),
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              mcpEdit: {
                put: [
                  {
                    ...pluginStdioServer,
                    spec: {
                      ...pluginStdioServer.spec,
                      env: [{ name: 'PLUGIN_ROOT', value: profile }],
                    },
                  },
                ],
              },
            },
          },
        },
        'settings_change_unsupported',
      ],
      // Duplicate skill name rejected by real mergeSettings rule (no raw error leaked)
      [
        {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              skillsEdit: {
                put: [{ ...pluginSkill, id: `plugin:p9999999999cd:lint-check` }],
              },
            },
          },
        },
        'invalid_settings_patch',
      ],
    ]
    for (const [badCall, expectedError] of pluginRejectedCases) {
      const { answer } = await invokeSettings(badCall)
      assert.deepEqual(
        answer,
        { error: expectedError },
        `Expected ${expectedError} for ${JSON.stringify(badCall)}`,
      )
    }
    assert.equal(applied.length, pluginAppliedBeforeRejects)
    assert.equal(await readFile(file, 'utf8'), pluginDiskBeforeRejects)

    // Uninstall plugin removes all items cleanly and persists empty lists across reload.
    const uninstalled = await invokeSettings({
      kind: 'change',
      plugins: true,
      patch: {
        marketplace: {
          skillsEdit: { remove: [pluginSkill.id] },
          mcpEdit: { remove: [pluginHttpServer.id, pluginStdioServer.id] },
        },
      },
    })
    assert.deepEqual(uninstalled.answer.result.file.marketplace.skills, [])
    assert.deepEqual(uninstalled.answer.result.file.marketplace.mcp, [])
    assert.equal((await readFile(file, 'utf8')).includes('pluginMarketplace'), false)
    const afterUninstall = new LiveSettings(profile, 'en')
    await afterUninstall.load()
    assert.deepEqual(afterUninstall.snapshot().marketplace.skills, [])
    assert.deepEqual(afterUninstall.snapshot().marketplace.mcp, [])

    // Trusted host edits and local skill resyncs survive restart without entering the UI snapshot.
    const hostMarket = (marketplace, options = {}) =>
      invokeSettings({ kind: 'change', ...options, patch: { marketplace } })
    const local = {
      ...pluginSkill,
      id: 'local:01234567-1234-1234-1234-123456789012',
      source: 'local',
      origin: path.join(profile, 'alpha'),
      version: null,
    }
    const installedSkill = await hostMarket({ skillsEdit: { put: [local] } }, { copies: true })
    assert.deepEqual(installedSkill.answer.result.file.marketplace.skills, [local])
    const registry = { ...pluginHttpServer, id: 'io.github.example/srv', source: 'registry' }
    const community = {
      ...registry,
      id: 'kettu:abcdef2345',
      source: 'kettu',
      name: 'community-http',
    }
    const addedServers = await hostMarket({
      mcpEdit: { put: [registry, community] },
      disabledBuiltinSkills: ['kettu-artifacts'],
    })
    assert.deepEqual(addedServers.answer.result.file.marketplace.mcp, [registry, community])
    const disabledServer = { ...registry, on: false }
    const disabledMcp = await hostMarket({ mcpEdit: { put: [disabledServer] } })
    assert.deepEqual(disabledMcp.answer.result.file.marketplace.mcp, [disabledServer, community])
    const afterMarket = new LiveSettings(profile, 'en')
    await afterMarket.load()
    const restoredMarket = afterMarket.snapshot().marketplace
    assert.deepEqual(restoredMarket.skills, [local])
    assert.deepEqual(restoredMarket.mcp, [disabledServer, community])
    assert.deepEqual(restoredMarket.disabledBuiltinSkills, ['kettu-artifacts'])
    const wire = await afterMarket.handle(0, 0, { action: 'get' })
    assert.equal(Object.hasOwn(wire, 'marketplace'), false)
    assert.equal(JSON.stringify(wire).includes('community-http'), false)
    const cleared = await hostMarket({
      mcpEdit: { remove: [registry.id, community.id] },
      disabledBuiltinSkills: [],
    })
    assert.deepEqual(cleared.answer.result.file.marketplace.mcp, [])
    const removed = await hostMarket({ skillsEdit: { remove: [local.id] } }, { copies: true })
    assert.deepEqual(removed.answer.result.file.marketplace.skills, [])
    assert.deepEqual(
      (
        await invokeSettings({
          kind: 'addAgent',
          harnessId: 'fake-agent',
          name: 'try',
          configDir: profile,
        })
      ).answer,
      { error: 'invalid_settings_patch' },
    )

    // 6. Local theme calls share the installed store and update the active desktop theme.
    const themeList = await invokeTheme({ kind: 'list' })
    assert.deepEqual(themeList.answer, {
      result: {
        kind: 'list',
        chosen: 'kettu',
        themes: [{ id: 'kettu', name: 'Kettu', active: true, source: 'builtin' }],
      },
    })
    const themeFile = path.join(profile, 'theme.json')
    await writeFile(
      themeFile,
      JSON.stringify({
        kettuTheme: 2,
        name: 'Local indigo',
        dark: { colors: { 'bg-app': '#10141d', 'text-primary': '#f1f5f9' } },
      }),
    )
    const installedTheme = (await invokeTheme({ kind: 'installLocal', path: themeFile, use: true }))
      .answer.result
    assert.equal(installedTheme.result.status, 'installed')
    assert.equal(installedTheme.chosen, installedTheme.result.id)
    const id = installedTheme.result.id
    assert.equal(settings.snapshot().appearance.colorTheme, id)
    const refreshed = (await invokeTheme({ kind: 'list', force: true })).answer.result
    assert.ok(refreshed.themes.some((theme) => theme.id === id && theme.active))
    const located = (await invokeTheme({ kind: 'path', id })).answer.result.path
    assert.equal(JSON.parse(await readFile(located, 'utf8')).name, 'Local indigo')
    assert.deepEqual((await invokeTheme({ kind: 'path', id: 'kettu' })).answer.result, {
      kind: 'path',
      path: null,
    })
    assert.equal((await invokeTheme({ kind: 'remove', id })).answer.result.removed, true)
    assert.equal(settings.snapshot().appearance.colorTheme, 'kettu')
    assert.deepEqual((await invokeTheme({ kind: 'remove', id: 'kettu' })).answer, {
      error: 'Not a removable theme id.',
    })
    assert.deepEqual(
      (await invokeTheme({ kind: 'installMarketplace', listingId: 'listing-1', use: true })).answer,
      { error: 'Not a theme listing id.' },
    )
    assert.deepEqual((await invokeTheme(null)).answer, { error: 'Not a theme call.' })
    calls.handle(mock.host, { type: 'host:browser-call', callId: 901, tool: 'browser_navigate' })
    calls.handle(mock.host, { type: 'host:open-browser', callId: 902, url: 'https://example.com' })
    assert.equal(mock.browser.length, 1)
    assert.equal(mock.browser[0][0], 901)
    assert.equal(mock.browser[0][2].code, 'unavailable')
    assert.deepEqual(mock.openBrowser, [[902, false]])

    await calls.close()

    // Every handled callId settled exactly once.
    for (const [callId, answers] of mock.settings.entries()) {
      assert.equal(answers.length, 1, `settings callId ${callId} settled ${answers.length} times`)
    }
    for (const [callId, answers] of mock.themes.entries()) {
      assert.equal(answers.length, 1, `theme callId ${callId} settled ${answers.length} times`)
    }
  } finally {
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }

  // 7. Sanitization, zero raw error leaks, and exact-once settlement across close/disconnect.
  {
    const polluted = structuredClone(DEFAULT_SETTINGS)
    polluted.proxy = { mode: 'custom', customUrl: `http://user:${CANARY}@proxy.local:8080` }
    polluted.terminal.shellPath = `/private/${CANARY}/zsh`
    polluted.git.worktreeRoot = `/private/${CANARY}/worktrees`
    polluted.addedAgents = [
      { id: 'codex-2', name: 'Work', configDir: `/private/${CANARY}/codex`, created: true },
    ]
    polluted.agents = { codex: { enabled: true, binary: `/private/${CANARY}/codex` } }
    polluted.marketplace = {
      mcp: [
        {
          id: 'srv',
          name: 'srv',
          title: 'srv',
          source: 'registry',
          spec: { transport: 'http', url: `https://${CANARY}.internal` },
          agents: 'all',
          on: true,
        },
      ],
      skills: [],
    }

    let gate = Promise.withResolvers()
    let throwOnHandle = true
    const calls = new LiveDesktopCalls({
      snapshot: () => polluted,
      handle: async () => {
        await gate.promise
        if (throwOnHandle) throw new Error(`disk failure at /secret/${CANARY}`)
        return {}
      },
    })
    const mock = createMockHost()

    // Read strips every polluted/sensitive field.
    calls.handle(mock.host, { type: 'host:settings-call', callId: 501, call: { kind: 'read' } })
    const readRes = await mock.wait(501)
    assert.equal(JSON.stringify(readRes).includes(CANARY), false)
    assert.equal(readRes.result.file.terminal.shellPath, undefined)
    assert.equal(readRes.result.file.git.worktreeRoot, null)
    assert.deepEqual(readRes.result.file.addedAgents, [])
    assert.deepEqual(readRes.result.file.agents, {})
    assert.deepEqual(readRes.result.file.marketplace.mcp, [])

    // Raw thrown error is replaced with safe code without leaking canary.
    gate.resolve()
    calls.handle(mock.host, {
      type: 'host:settings-call',
      callId: 502,
      call: { kind: 'change', patch: { appearance: { theme: 'dark' } } },
    })
    const failedRes = await mock.wait(502)
    assert.deepEqual(failedRes, { error: 'settings_update_failed' })

    // In-flight + queued calls settle exactly once when close() interrupts them.
    gate = Promise.withResolvers()
    throwOnHandle = false
    calls.handle(mock.host, {
      type: 'host:settings-call',
      callId: 503,
      call: { kind: 'change', patch: { appearance: { theme: 'dark' } } },
    })
    calls.handle(mock.host, {
      type: 'host:settings-call',
      callId: 504,
      call: { kind: 'read' },
    })
    const closing = calls.close()
    // Pending calls are already settled on disconnect before the gated writer completes.
    assert.deepEqual(mock.settings.get(503), [{ error: 'settings_unavailable' }])
    assert.deepEqual(mock.settings.get(504), [{ error: 'settings_unavailable' }])
    gate.resolve()
    await closing

    // Post-close calls still receive exactly one refusal.
    calls.handle(mock.host, { type: 'host:settings-call', callId: 505, call: { kind: 'read' } })
    calls.handle(mock.host, { type: 'host:theme-call', callId: 506, call: { kind: 'list' } })
    assert.deepEqual(mock.settings.get(505), [{ error: 'settings_unavailable' }])
    assert.deepEqual(mock.themes.get(506), [{ error: 'themes_unavailable' }])

    // Exact-once invariant for every callId.
    for (const id of [501, 502, 503, 504, 505]) {
      assert.equal(mock.settings.get(id)?.length, 1, `settings callId ${id} must settle once`)
    }
    assert.equal(mock.themes.get(506)?.length, 1)

    // Throwing host callback (disconnected host) never throws unhandled error.
    const brokenCalls = new LiveDesktopCalls({
      snapshot: () => {
        throw new Error(`snapshot boom ${CANARY}`)
      },
      handle: async () => ({}),
    })
    const throwingHost = {
      browserResult() {
        throw new Error('disconnected')
      },
      openBrowserResult() {
        throw new Error('disconnected')
      },
      settingsResult(_callId, answer) {
        assert.deepEqual(answer, { error: 'settings_unavailable' })
        throw new Error('disconnected')
      },
      themeResult() {
        throw new Error('disconnected')
      },
    }
    brokenCalls.handle(throwingHost, {
      type: 'host:browser-call',
      callId: 601,
      tool: 'browser_snapshot',
    })
    brokenCalls.handle(throwingHost, {
      type: 'host:settings-call',
      callId: 602,
      call: { kind: 'read' },
    })
    brokenCalls.handle(throwingHost, {
      type: 'host:theme-call',
      callId: 603,
      call: { kind: 'list' },
    })
    await brokenCalls.close()
  }

  // 8. Concurrent GPUI writes + AgentHost settings-call writes/reads serialize on
  // the single LiveSettings queue, emit filtered external updates only on host-initiated
  // ordinary changes, and never lose edits or swallow errors.
  {
    const syncProfile = await mkdtemp(path.join(tmpdir(), 'gpui-sync-interleave-'))
    try {
      const settings = new LiveSettings(syncProfile, 'en')
      await settings.load()
      let applyGate
      let failApplyOnce = false
      await settings.bind(async () => {
        if (applyGate) await applyGate
        if (failApplyOnce) {
          failApplyOnce = false
          throw new Error(`interleaved apply error ${CANARY}`)
        }
      })

      const externalUpdates = []
      const unsubscribe = settings.onExternalChange((update) => {
        assert.equal(JSON.stringify(update).includes(CANARY), false)
        externalUpdates.push(update)
      })
      const calls = new LiveDesktopCalls(settings)
      const mock = createMockHost()

      let releaseGate
      applyGate = new Promise((resolve) => {
        releaseGate = resolve
      })

      // Kick off GPUI patch, host settings-call change, host read, remember, and plugin edit concurrently.
      const gpuiPatch = settings.handle(0, 1, {
        action: 'patch',
        patch: { git: { backgroundFetch: true }, general: { restoreLastSession: true } },
      })
      calls.handle(mock.host, {
        type: 'host:settings-call',
        callId: 701,
        call: {
          kind: 'change',
          patch: { appearance: { theme: 'dark' }, terminal: { fontSize: 14 } },
        },
      })
      const rememberPromise = settings.remember('session-sync-1')
      const pluginId = 'p1234567890ab'
      calls.handle(mock.host, {
        type: 'host:settings-call',
        callId: 702,
        call: {
          kind: 'change',
          plugins: true,
          patch: {
            marketplace: {
              skillsEdit: {
                put: [
                  {
                    id: `plugin:${pluginId}:sync-skill`,
                    name: 'sync-skill',
                    description: 'Sync check',
                    source: 'plugin',
                    origin: 'sync-pack',
                    version: '1.0.0',
                    agents: 'all',
                    on: true,
                  },
                ],
              },
            },
          },
        },
      })
      calls.handle(mock.host, {
        type: 'host:settings-call',
        callId: 703,
        call: { kind: 'read' },
      })

      releaseGate()
      applyGate = undefined

      const [gpuiRes, hostChangeRes, hostPluginRes, hostReadRes] = await Promise.all([
        gpuiPatch,
        mock.wait(701),
        mock.wait(702),
        mock.wait(703),
        rememberPromise,
      ])

      assert.equal(gpuiRes.git.backgroundFetch, true)
      assert.equal(hostChangeRes.result.file.git.backgroundFetch, true)
      assert.equal(hostChangeRes.result.file.appearance.theme, 'dark')
      assert.equal(hostChangeRes.result.file.terminal.fontSize, 14)
      assert.equal(hostPluginRes.result.file.marketplace.skills.length, 1)
      assert.equal(hostReadRes.result.file.git.backgroundFetch, true)
      assert.equal(hostReadRes.result.file.appearance.theme, 'dark')
      assert.equal(hostReadRes.result.file.terminal.fontSize, 14)
      assert.equal(hostReadRes.result.file.marketplace.skills.length, 1)

      // Exactly one external update emitted (for callId 701 only; NOT for GPUI patch or plugin edit).
      assert.equal(externalUpdates.length, 1)
      assert.equal(externalUpdates[0].settings.appearance.theme, 'dark')
      assert.equal(externalUpdates[0].settings.terminal.fontSize, 14)
      assert.equal(externalUpdates[0].settings.git.backgroundFetch, true)
      assert.equal('marketplace' in externalUpdates[0].settings, false)
      assert.equal('pluginMarketplace' in externalUpdates[0].settings, false)

      // Failed host change does not emit external update and does not block next write.
      failApplyOnce = true
      calls.handle(mock.host, {
        type: 'host:settings-call',
        callId: 704,
        call: { kind: 'change', patch: { usage: { fromComputer: true } } },
      })
      const failedHostChange = await mock.wait(704)
      assert.deepEqual(failedHostChange, { error: 'settings_update_failed' })
      assert.equal(externalUpdates.length, 1)

      calls.handle(mock.host, {
        type: 'host:settings-call',
        callId: 705,
        call: { kind: 'change', patch: { usage: { fromComputer: true } } },
      })
      const recoveredHostChange = await mock.wait(705)
      assert.equal(recoveredHostChange.result.file.usage.fromComputer, true)
      assert.equal(externalUpdates.length, 2)
      assert(externalUpdates[1].revision > externalUpdates[0].revision)

      // Disk reload keeps every committed field intact.
      const reloaded = new LiveSettings(syncProfile, 'en')
      await reloaded.load()
      assert.equal(reloaded.snapshot().git.backgroundFetch, true)
      assert.equal(reloaded.snapshot().appearance.theme, 'dark')
      assert.equal(reloaded.snapshot().terminal.fontSize, 14)
      assert.equal(reloaded.snapshot().usage.fromComputer, true)
      assert.equal(reloaded.snapshot().marketplace.skills.length, 1)
      assert.equal((await reloaded.handle(0, 1, { action: 'get' })).lastSession, 'session-sync-1')

      unsubscribe()
      await calls.close()
    } finally {
      await rm(syncProfile, { recursive: true, force: true, maxRetries: 3 })
    }
  }

  // 11. Supplemental host:* callId fallbacks and OS proxy resolution hygiene.
  {
    const createExtendedMockHost = () => {
      const base = createMockHost()
      const calls = {
        device: [],
        terminal: [],
        pluginRemote: [],
        decisionRender: [],
        trash: [],
        revealPath: [],
        trashById: new Map(),
        revealPathById: new Map(),
        fileAccessProbe: [],
        fileAccessPickCopy: [],
        fileAccessCopyProtected: [],
        fileAccessReopen: [],
        mcpInstall: [],
        proxy: new Map(),
      }
      const proxyWaiters = new Map()
      const trashWaiters = new Map()
      const revealWaiters = new Map()
      const recordProxy = (callId, proxy) => {
        const list = calls.proxy.get(callId) ?? []
        list.push(proxy)
        calls.proxy.set(callId, list)
        const waiter = proxyWaiters.get(callId)
        if (waiter) {
          proxyWaiters.delete(callId)
          waiter(proxy)
        }
      }
      const recordTrash = (callId, error) => {
        calls.trash.push([callId, error])
        const list = calls.trashById.get(callId) ?? []
        list.push(error)
        calls.trashById.set(callId, list)
        const waiter = trashWaiters.get(callId)
        if (waiter) {
          trashWaiters.delete(callId)
          waiter(error)
        }
      }
      const recordReveal = (callId, ok) => {
        calls.revealPath.push([callId, ok])
        const list = calls.revealPathById.get(callId) ?? []
        list.push(ok)
        calls.revealPathById.set(callId, list)
        const waiter = revealWaiters.get(callId)
        if (waiter) {
          revealWaiters.delete(callId)
          waiter(ok)
        }
      }
      return {
        ...base,
        calls,
        waitProxy(callId) {
          const existing = calls.proxy.get(callId)?.[0]
          if (existing !== undefined) return Promise.resolve(existing)
          return new Promise((resolve) => {
            proxyWaiters.set(callId, resolve)
          })
        },
        waitTrash(callId) {
          const existing = calls.trashById.get(callId)
          if (existing && existing.length > 0) return Promise.resolve(existing[0])
          return new Promise((resolve, reject) => {
            const guard = setTimeout(
              () => reject(new Error(`Timed out waiting for trashResult(${callId})`)),
              5_000,
            )
            trashWaiters.set(callId, (error) => {
              clearTimeout(guard)
              resolve(error)
            })
          })
        },
        waitReveal(callId) {
          const existing = calls.revealPathById.get(callId)
          if (existing && existing.length > 0) return Promise.resolve(existing[0])
          return new Promise((resolve, reject) => {
            const guard = setTimeout(
              () => reject(new Error(`Timed out waiting for revealPathResult(${callId})`)),
              5_000,
            )
            revealWaiters.set(callId, (ok) => {
              clearTimeout(guard)
              resolve(ok)
            })
          })
        },
        host: {
          ...base.host,
          deviceResult(callId, answer) {
            calls.device.push([callId, answer])
          },
          terminalResult(callId, answer) {
            calls.terminal.push([callId, answer])
          },
          pluginRemoteResult(callId, answer) {
            calls.pluginRemote.push([callId, answer])
          },
          decisionRenderResult(callId, pngBase64) {
            calls.decisionRender.push([callId, pngBase64])
          },
          trashResult(callId, error) {
            assert.equal(
              String(error ?? '').includes(CANARY),
              false,
              `Canary leaked in trashResult(${callId})`,
            )
            recordTrash(callId, error)
          },
          revealPathResult(callId, ok) {
            recordReveal(callId, ok)
          },
          fileAccessProbeResult(callId, status) {
            calls.fileAccessProbe.push([callId, status])
          },
          fileAccessPickCopyResult(callId, res) {
            calls.fileAccessPickCopy.push([callId, res])
          },
          fileAccessCopyProtectedResult(callId, copiedPath, error) {
            calls.fileAccessCopyProtected.push([callId, copiedPath, error])
          },
          fileAccessReopenResult(callId, ok, error) {
            calls.fileAccessReopen.push([callId, ok, error])
          },
          mcpInstallResult(callId, error) {
            calls.mcpInstall.push([callId, error])
          },
          proxyResult(callId, proxy) {
            assert.equal(
              String(proxy ?? '').includes(CANARY),
              false,
              `Canary leaked in proxyResult(${callId})`,
            )
            recordProxy(callId, proxy)
          },
        },
      }
    }

    const unsupportedMessages = (baseId) => [
      { type: 'host:device-call', callId: baseId + 1, call: { kind: 'list', sessionId: 's1' } },
      { type: 'host:terminal-call', callId: baseId + 2, call: { kind: 'list', sessionId: 's1' } },
      {
        type: 'host:plugin-remote-call',
        callId: baseId + 3,
        pluginId: 'demo',
        call: { kind: 'hosts.list' },
      },
      {
        type: 'host:decision-render',
        callId: baseId + 4,
        target: { kind: 'html', html: '<p>x</p>', width: 320, height: 200 },
      },
      { type: 'host:file-access-probe', callId: baseId + 7 },
      {
        type: 'host:file-access-pick-copy',
        callId: baseId + 8,
        sessionId: 's1',
        defaultPath: '/tmp',
        destDir: '/tmp/dest',
      },
      {
        type: 'host:file-access-copy-protected',
        callId: baseId + 9,
        sourcePath: '/tmp/a',
        destDir: '/tmp/dest',
      },
      {
        type: 'host:file-access-reopen',
        callId: baseId + 10,
        sessionId: 's1',
        entryId: 'e1',
        paths: ['/tmp/a'],
        access: 'read',
        source: 'tool',
      },
      { type: 'host:mcp-install', callId: baseId + 11, entries: [] },
    ]

    const assertUnsupportedReplies = (rec, baseId) => {
      assert.equal(rec.device.length, 1)
      assert.equal(rec.device[0][0], baseId + 1)
      assert.equal(rec.device[0][1].error.code, 'unavailable')

      assert.equal(rec.terminal.length, 1)
      assert.equal(rec.terminal[0][0], baseId + 2)
      assert.equal(rec.terminal[0][1].error.code, 'unavailable')

      assert.equal(rec.pluginRemote.length, 1)
      assert.equal(rec.pluginRemote[0][0], baseId + 3)
      assert.equal(rec.pluginRemote[0][1].ok, false)
      assert.equal(rec.pluginRemote[0][1].code, 'unavailable')

      assert.deepEqual(rec.decisionRender, [[baseId + 4, null]])
      assert.deepEqual(rec.fileAccessProbe, [[baseId + 7, 'unknown']])

      assert.equal(rec.fileAccessPickCopy.length, 1)
      assert.equal(rec.fileAccessPickCopy[0][0], baseId + 8)
      assert.equal(typeof rec.fileAccessPickCopy[0][1].error, 'string')
      assert(rec.fileAccessPickCopy[0][1].error.length > 0)

      assert.equal(rec.fileAccessCopyProtected.length, 1)
      assert.equal(rec.fileAccessCopyProtected[0][0], baseId + 9)
      assert.equal(rec.fileAccessCopyProtected[0][1], null)
      assert.equal(typeof rec.fileAccessCopyProtected[0][2], 'string')

      assert.equal(rec.fileAccessReopen.length, 1)
      assert.equal(rec.fileAccessReopen[0][0], baseId + 10)
      assert.equal(rec.fileAccessReopen[0][1], false)
      assert.equal(typeof rec.fileAccessReopen[0][2], 'string')

      assert.equal(rec.mcpInstall.length, 1)
      assert.equal(rec.mcpInstall[0][0], baseId + 11)
      assert.equal(typeof rec.mcpInstall[0][1], 'string')
      assert(rec.mcpInstall[0][1].length > 0)
    }

    // Legacy 4-method mock host still works without throwing for all new messages.
    const minimalMock = createMockHost()
    for (const msg of unsupportedMessages(800)) {
      answerUnboundDesktopCall(minimalMock.host, msg)
    }
    answerUnboundDesktopCall(minimalMock.host, {
      type: 'host:resolve-proxy',
      callId: 820,
      url: 'https://api.example.com/v1',
    })
    answerUnboundDesktopCall(minimalMock.host, {
      type: 'host:trash-call',
      callId: 821,
      paths: [path.join(tmpdir(), 'example.txt')],
    })
    answerUnboundDesktopCall(minimalMock.host, {
      type: 'host:reveal-path',
      callId: 822,
      path: path.join(tmpdir(), 'example.txt'),
      isDirectory: false,
    })

    // Unbound path answers every newly covered callId promptly with typed refusals
    // and leaves calls owned by other handlers untouched.
    const unboundMock = createExtendedMockHost()
    for (const msg of unsupportedMessages(830)) {
      answerUnboundDesktopCall(unboundMock.host, msg)
    }
    answerUnboundDesktopCall(unboundMock.host, {
      type: 'host:trash-call',
      callId: 835,
      paths: [path.join(tmpdir(), 'example.txt')],
    })
    answerUnboundDesktopCall(unboundMock.host, {
      type: 'host:reveal-path',
      callId: 836,
      path: path.join(tmpdir(), 'example.txt'),
      isDirectory: false,
    })
    answerUnboundDesktopCall(unboundMock.host, {
      type: 'host:resolve-proxy',
      callId: 850,
      url: `https://user:${CANARY}@api.example.com/v1?token=${CANARY}`,
    })
    answerUnboundDesktopCall(unboundMock.host, {
      type: 'host:device-call',
      callId: Number.NaN,
      call: { kind: 'list', sessionId: 's1' },
    })
    for (const other of [
      { type: 'host:market-call', callId: 860, call: {} },
      { type: 'host:bridge-call', callId: 861, call: {} },
      { type: 'host:bot-remote-call', callId: 862, call: {} },
      { type: 'host:protocol-bridge', callId: 863 },
      { type: 'host:mcp-backup-key', callId: 864 },
      { type: 'host:plugin-secret', callId: 865, pluginId: 'p', key: 'k', value: null },
      { type: 'host:provider-key', callId: 866, providerId: 'openai', value: null },
    ]) {
      answerUnboundDesktopCall(unboundMock.host, other)
    }
    assertUnsupportedReplies(unboundMock.calls, 830)
    assert.equal(unboundMock.calls.trash.length, 1)
    assert.equal(unboundMock.calls.trash[0][0], 835)
    assert.equal(typeof unboundMock.calls.trash[0][1], 'string')
    assert(unboundMock.calls.trash[0][1].length > 0)
    assert.deepEqual(unboundMock.calls.revealPath, [[836, false]])
    assert.deepEqual(unboundMock.calls.proxy.get(850), [null])

    // LiveDesktopCalls: unsupported calls match unbound refusals, and host:resolve-proxy
    // validates URLs, strips credentials/query/path, and settles exact-once on close.
    const seenUrls = []
    let proxyGate = null
    let proxyMode = 'ok'
    const proxyCalls = new LiveDesktopCalls(
      {
        snapshot: () => structuredClone(DEFAULT_SETTINGS),
        handle: async () => ({}),
      },
      {
        resolveSystemProxy: async (url) => {
          seenUrls.push(url)
          if (proxyGate) await proxyGate.promise
          if (proxyMode === 'throw') throw new Error(`proxy error ${CANARY}`)
          if (proxyMode === 'bad-output') return 'http://127.0.0.1:7890\nEvil: 1'
          return 'http://127.0.0.1:7890'
        },
      },
    )
    const liveMock = createExtendedMockHost()
    for (const msg of unsupportedMessages(900)) {
      proxyCalls.handle(liveMock.host, msg)
    }
    assertUnsupportedReplies(liveMock.calls, 900)

    // Valid URL with credentials, path, query and fragment: only origin reaches resolver.
    proxyCalls.handle(liveMock.host, {
      type: 'host:resolve-proxy',
      callId: 920,
      url: `https://alice:${CANARY}@api.example.com:8443/v1/chat?api_key=${CANARY}#frag`,
    })
    assert.equal(await liveMock.waitProxy(920), 'http://127.0.0.1:7890')
    assert.deepEqual(seenUrls, ['https://api.example.com:8443/'])

    // Invalid schemes, control chars, oversized URLs, non-strings and loopback never invoke resolver.
    const invalidUrls = [
      'file:///etc/passwd',
      'ftp://example.com/resource',
      'javascript:alert(1)',
      'https://example.com\nX-Test: 1',
      `https://${'a'.repeat(2050)}.example.com/`,
      'http://127.0.0.1:8080/local',
      'http://localhost:3000/local',
      'http://[::1]:8080/local',
      '',
      123,
    ]
    for (const [idx, badUrl] of invalidUrls.entries()) {
      const id = 930 + idx
      proxyCalls.handle(liveMock.host, {
        type: 'host:resolve-proxy',
        callId: id,
        url: badUrl,
      })
      assert.deepEqual(liveMock.calls.proxy.get(id), [null])
    }
    assert.equal(seenUrls.length, 1)

    // Resolver failure and malformed output settle cleanly with null without leaking CANARY.
    proxyMode = 'throw'
    proxyCalls.handle(liveMock.host, {
      type: 'host:resolve-proxy',
      callId: 950,
      url: 'https://api.example.com/v1',
    })
    assert.equal(await liveMock.waitProxy(950), null)

    proxyMode = 'bad-output'
    proxyCalls.handle(liveMock.host, {
      type: 'host:resolve-proxy',
      callId: 951,
      url: 'https://api.example.com/v1',
    })
    assert.equal(await liveMock.waitProxy(951), null)

    // In-flight resolve-proxy settles synchronously with null on close() and never double-settles.
    proxyMode = 'ok'
    proxyGate = Promise.withResolvers()
    proxyCalls.handle(liveMock.host, {
      type: 'host:resolve-proxy',
      callId: 960,
      url: 'https://api.example.com/v1',
    })
    const closingProxy = proxyCalls.close()
    assert.deepEqual(liveMock.calls.proxy.get(960), [null])
    proxyGate.resolve()
    await closingProxy

    // Post-close resolve-proxy settles synchronously with null without invoking resolver.
    const countBeforePostClose = seenUrls.length
    proxyCalls.handle(liveMock.host, {
      type: 'host:resolve-proxy',
      callId: 961,
      url: 'https://api.example.com/v1',
    })
    assert.deepEqual(liveMock.calls.proxy.get(961), [null])
    assert.equal(seenUrls.length, countBeforePostClose)

    // Exact-once settlement across all proxy callIds.
    for (const id of [920, 950, 951, 960, 961]) {
      assert.equal(liveMock.calls.proxy.get(id)?.length, 1, `proxy callId ${id} must settle once`)
    }

    // 12. Bound LiveDesktopCalls host:trash-call and host:reveal-path:
    // validation, async settlement, timeout, close cancellation, no silent success or canary leak.
    const seenTrash = []
    const seenReveal = []
    let trashGate = null
    let revealGate = null
    let trashMode = 'ok'
    let revealMode = 'ok'
    const fileActionCalls = new LiveDesktopCalls(
      {
        snapshot: () => structuredClone(DEFAULT_SETTINGS),
        handle: async () => ({}),
      },
      {
        trashTimeoutMs: 40,
        revealTimeoutMs: 40,
        trashPaths: async (paths, signal) => {
          seenTrash.push({ paths: [...paths], signal })
          if (trashGate) await trashGate.promise
          if (trashMode === 'throw') throw new Error(`trash boom ${CANARY}`)
          if (trashMode === 'bad-string') return `bad\nerror`
          if (trashMode === 'bad-type') return undefined
          if (trashMode === 'fail') return 'This computer has no trash that Kettu can use.'
          return null
        },
        revealPath: async (target, isDirectory, signal) => {
          seenReveal.push({ target, isDirectory, signal })
          if (revealGate) await revealGate.promise
          if (revealMode === 'throw') throw new Error(`reveal boom ${CANARY}`)
          if (revealMode === 'truthy-non-bool') return 'yes'
          if (revealMode === 'false') return false
          return true
        },
      },
    )
    const fileMock = createExtendedMockHost()
    const validFilePath = path.join(tmpdir(), 'kettu-live-desktop-calls-sample.txt')
    const validDirPath = path.join(tmpdir(), 'kettu-live-desktop-calls-dir')

    // Valid async trash & reveal succeed and pass canonicalized path + AbortSignal.
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1001,
      paths: [validFilePath],
    })
    assert.equal(await fileMock.waitTrash(1001), null)
    assert.equal(seenTrash.length, 1)
    assert.equal(seenTrash[0].paths.length, 1)
    assert.equal(seenTrash[0].signal.aborted, false)

    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1002,
      path: validDirPath,
      isDirectory: true,
    })
    assert.equal(await fileMock.waitReveal(1002), true)
    assert.equal(seenReveal.length, 1)
    assert.equal(seenReveal[0].isDirectory, true)
    assert.equal(seenReveal[0].signal.aborted, false)

    // Invalid inputs settle synchronously without invoking adapters.
    const invalidTrashInputs = [
      [],
      'not-an-array',
      ['relative/file.txt'],
      [path.parse(tmpdir()).root],
      ['\\\\server\\share\\file.txt'],
      ['C:\\dir\\CON'],
      [`${validFilePath}\0bad`],
    ]
    for (const [idx, badPaths] of invalidTrashInputs.entries()) {
      const id = 1010 + idx
      fileActionCalls.handle(fileMock.host, {
        type: 'host:trash-call',
        callId: id,
        paths: badPaths,
      })
      const reply = fileMock.calls.trashById.get(id)
      assert.equal(reply?.length, 1)
      assert.equal(typeof reply[0], 'string')
      assert(reply[0].length > 0)
    }
    const invalidRevealInputs = [
      { path: 'relative/file.txt', isDirectory: false },
      { path: path.parse(tmpdir()).root, isDirectory: true },
      { path: '\\\\server\\share\\file.txt', isDirectory: false },
      { path: validFilePath, isDirectory: 'false' },
      { path: `${validFilePath}\nline`, isDirectory: false },
    ]
    for (const [idx, bad] of invalidRevealInputs.entries()) {
      const id = 1030 + idx
      fileActionCalls.handle(fileMock.host, {
        type: 'host:reveal-path',
        callId: id,
        path: bad.path,
        isDirectory: bad.isDirectory,
      })
      assert.deepEqual(fileMock.calls.revealPathById.get(id), [false])
    }
    // Non-safe callId ignored without invoking adapters.
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: Number.NaN,
      paths: [validFilePath],
    })
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: Number.POSITIVE_INFINITY,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(seenTrash.length, 1)
    assert.equal(seenReveal.length, 1)

    // Adapter failures, thrown errors with CANARY, and non-boolean/non-string returns never silently succeed.
    trashMode = 'throw'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1050,
      paths: [validFilePath],
    })
    assert.equal(typeof (await fileMock.waitTrash(1050)), 'string')

    trashMode = 'bad-string'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1051,
      paths: [validFilePath],
    })
    const badStringReply = await fileMock.waitTrash(1051)
    assert.equal(typeof badStringReply, 'string')
    assert.equal(badStringReply.includes('\n'), false)

    trashMode = 'bad-type'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1052,
      paths: [validFilePath],
    })
    assert.equal(typeof (await fileMock.waitTrash(1052)), 'string')

    trashMode = 'fail'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1053,
      paths: [validFilePath],
    })
    assert.equal(await fileMock.waitTrash(1053), 'This computer has no trash that Kettu can use.')

    revealMode = 'throw'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1054,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(await fileMock.waitReveal(1054), false)

    revealMode = 'truthy-non-bool'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1055,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(await fileMock.waitReveal(1055), false)

    revealMode = 'false'
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1056,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(await fileMock.waitReveal(1056), false)

    // Timeout aborts signal and settles exact-once even when adapter ignores signal and resolves late.
    trashMode = 'ok'
    trashGate = Promise.withResolvers()
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1060,
      paths: [validFilePath],
    })
    const trashTimeoutReply = await fileMock.waitTrash(1060)
    assert.equal(typeof trashTimeoutReply, 'string')
    assert(trashTimeoutReply.toLowerCase().includes('timed out'))
    assert.equal(seenTrash.at(-1).signal.aborted, true)
    trashGate.resolve()
    trashGate = null

    revealMode = 'ok'
    revealGate = Promise.withResolvers()
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1061,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(await fileMock.waitReveal(1061), false)
    assert.equal(seenReveal.at(-1).signal.aborted, true)
    revealGate.resolve()
    revealGate = null

    // In-flight trash & reveal abort signal and settle synchronously exact-once on close().
    trashGate = Promise.withResolvers()
    revealGate = Promise.withResolvers()
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1070,
      paths: [validFilePath],
    })
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1071,
      path: validFilePath,
      isDirectory: false,
    })
    const closingFileActions = fileActionCalls.close()
    assert.equal(fileMock.calls.trashById.get(1070)?.length, 1)
    assert.equal(typeof fileMock.calls.trashById.get(1070)[0], 'string')
    assert.deepEqual(fileMock.calls.revealPathById.get(1071), [false])
    assert.equal(seenTrash.at(-1).signal.aborted, true)
    assert.equal(seenReveal.at(-1).signal.aborted, true)
    trashGate.resolve()
    revealGate.resolve()
    await closingFileActions

    // Post-close calls settle synchronously without invoking adapters.
    const trashCountClosed = seenTrash.length
    const revealCountClosed = seenReveal.length
    fileActionCalls.handle(fileMock.host, {
      type: 'host:trash-call',
      callId: 1072,
      paths: [validFilePath],
    })
    fileActionCalls.handle(fileMock.host, {
      type: 'host:reveal-path',
      callId: 1073,
      path: validFilePath,
      isDirectory: false,
    })
    assert.equal(fileMock.calls.trashById.get(1072)?.length, 1)
    assert.equal(typeof fileMock.calls.trashById.get(1072)[0], 'string')
    assert.deepEqual(fileMock.calls.revealPathById.get(1073), [false])
    assert.equal(seenTrash.length, trashCountClosed)
    assert.equal(seenReveal.length, revealCountClosed)

    for (const id of [1001, 1050, 1051, 1052, 1053, 1060, 1070, 1072]) {
      assert.equal(
        fileMock.calls.trashById.get(id)?.length,
        1,
        `trash callId ${id} must settle once`,
      )
    }
    for (const id of [1002, 1054, 1055, 1056, 1061, 1071, 1073]) {
      assert.equal(
        fileMock.calls.revealPathById.get(id)?.length,
        1,
        `reveal callId ${id} must settle once`,
      )
    }

    // Wired renderDecision forwards PNG + dimensions and settles cleanly on errors or close().
    const tinyPng =
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='
    const renderReplies = []
    let releasePendingRender
    const renderCalls = new LiveDesktopCalls(
      {
        snapshot: () => structuredClone(DEFAULT_SETTINGS),
        handle: async () => ({}),
      },
      {
        renderDecision: async (callId, target) => {
          if (callId === 1201) {
            assert.equal(target.kind, 'html')
            return { pngBase64: tinyPng, width: 320, height: 200 }
          }
          if (callId === 1202) throw new Error('render boom')
          return await new Promise((resolve) => {
            releasePendingRender = resolve
          })
        },
      },
    )
    const renderHost = {
      ...createMockHost().host,
      decisionRenderResult(callId, pngBase64, width, height) {
        renderReplies.push({ callId, pngBase64, width, height })
      },
    }
    renderCalls.handle(renderHost, {
      type: 'host:decision-render',
      callId: 1201,
      target: { kind: 'html', html: '<p>ok</p>', width: 320, height: 200 },
    })
    renderCalls.handle(renderHost, {
      type: 'host:decision-render',
      callId: 1202,
      target: { kind: 'html', html: '<p>fail</p>', width: 320, height: 200 },
    })
    renderCalls.handle(renderHost, {
      type: 'host:decision-render',
      callId: 1203,
      target: { kind: 'html', html: '<p>inflight</p>', width: 320, height: 200 },
    })
    await new Promise((r) => setTimeout(r, 20))
    assert.deepEqual(
      renderReplies.find((r) => r.callId === 1201),
      { callId: 1201, pngBase64: tinyPng, width: 320, height: 200 },
    )
    assert.deepEqual(
      renderReplies.find((r) => r.callId === 1202),
      { callId: 1202, pngBase64: null, width: undefined, height: undefined },
    )
    await renderCalls.close()
    releasePendingRender?.({ pngBase64: tinyPng, width: 1, height: 1 })
    await new Promise((r) => setTimeout(r, 10))
    const closeReplies = renderReplies.filter((r) => r.callId === 1203)
    assert.equal(closeReplies.length, 1)
    assert.equal(closeReplies[0].pngBase64, null)

    // Wired fileAccess handlers settle probe, pick-copy, copy-protected, and reopen exact-once,
    // validate malformed payloads, and settle safely on close().
    let releasePendingPick
    let probeOutcome = 'granted'
    const faReplies = {
      probe: [],
      pick: [],
      copy: [],
      reopen: [],
    }
    const faCalls = new LiveDesktopCalls(
      {
        snapshot: () => structuredClone(DEFAULT_SETTINGS),
        handle: async () => ({}),
      },
      {
        fileAccess: {
          probe: async () => probeOutcome,
          pickAndCopy: async ({ sessionId, defaultPath, signal }) => {
            if (sessionId === 'pending-close') {
              return await new Promise((resolve) => {
                releasePendingPick = resolve
                signal?.addEventListener('abort', () => resolve({ cancelled: true }), {
                  once: true,
                })
              })
            }
            if (sessionId === 'cancel-me') return { cancelled: true }
            return {
              copied: {
                originalPath: defaultPath,
                copiedPath: '/tmp/profile/attachments/sent/sessions/s1/abc/note.txt',
                name: 'note.txt',
              },
            }
          },
          copyProtected: async ({ sourcePath, destDir }) => {
            if (sourcePath.includes('fail')) return { copiedPath: null, error: 'copy failed' }
            return { copiedPath: `${destDir}/fa-1234/note.txt` }
          },
          reopen: async (item) => {
            if (item.sessionId === 'reopen-fail') return { ok: false, error: 'manual restart' }
            return { ok: true }
          },
        },
      },
    )
    const faHost = {
      ...createMockHost().host,
      fileAccessProbeResult(callId, status) {
        faReplies.probe.push([callId, status])
      },
      fileAccessPickCopyResult(callId, res) {
        faReplies.pick.push([callId, res])
      },
      fileAccessCopyProtectedResult(callId, copiedPath, error) {
        faReplies.copy.push([callId, copiedPath, error])
      },
      fileAccessReopenResult(callId, ok, error) {
        faReplies.reopen.push([callId, ok, error])
      },
    }
    faCalls.handle(faHost, { type: 'host:file-access-probe', callId: 1301 })
    faCalls.handle(faHost, {
      type: 'host:file-access-pick-copy',
      callId: 1302,
      sessionId: 's1',
      defaultPath: '/Users/test/Desktop/note.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-pick-copy',
      callId: 1303,
      sessionId: 'cancel-me',
      defaultPath: '/Users/test/Desktop/note.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-pick-copy',
      callId: 1304,
      sessionId: '',
      defaultPath: '/Users/test/Desktop/note.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-copy-protected',
      callId: 1305,
      sourcePath: '/Users/test/Desktop/note.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-copy-protected',
      callId: 1306,
      sourcePath: '/Users/test/Desktop/fail.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-reopen',
      callId: 1307,
      sessionId: 's1',
      entryId: 'e1',
      paths: ['/Users/test/Desktop/note.txt'],
      access: 'read',
      source: 'tool',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-reopen',
      callId: 1308,
      sessionId: 'reopen-fail',
      entryId: 'e2',
      paths: ['/Users/test/Desktop/note.txt'],
      access: 'read',
      source: 'fallback',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-reopen',
      callId: 1309,
      sessionId: '',
      entryId: 'e3',
      paths: [],
      access: 'read',
      source: 'tool',
    })
    faCalls.handle(faHost, {
      type: 'host:file-access-pick-copy',
      callId: 1310,
      sessionId: 'pending-close',
      defaultPath: '/Users/test/Desktop/note.txt',
      destDir: '/tmp/profile/attachments/sent',
    })
    await new Promise((r) => setTimeout(r, 25))
    assert.deepEqual(faReplies.probe, [[1301, 'granted']])
    assert.equal(
      faReplies.pick.find(([id]) => id === 1302)[1].copied.copiedPath,
      '/tmp/profile/attachments/sent/sessions/s1/abc/note.txt',
    )
    assert.deepEqual(faReplies.pick.find(([id]) => id === 1303)[1], { cancelled: true })
    assert.equal(typeof faReplies.pick.find(([id]) => id === 1304)[1].error, 'string')
    assert.deepEqual(
      faReplies.copy.find(([id]) => id === 1305),
      [1305, '/tmp/profile/attachments/sent/fa-1234/note.txt', undefined],
    )
    assert.deepEqual(
      faReplies.copy.find(([id]) => id === 1306),
      [1306, null, 'copy failed'],
    )
    assert.deepEqual(
      faReplies.reopen.find(([id]) => id === 1307),
      [1307, true, undefined],
    )
    assert.deepEqual(
      faReplies.reopen.find(([id]) => id === 1308),
      [1308, false, 'manual restart'],
    )
    assert.equal(faReplies.reopen.find(([id]) => id === 1309)[1], false)

    probeOutcome = 'denied'
    await faCalls.close()
    releasePendingPick?.({ cancelled: true })
    await new Promise((r) => setTimeout(r, 15))
    const closedPickReplies = faReplies.pick.filter(([id]) => id === 1310)
    assert.equal(closedPickReplies.length, 1)
    assert.equal(typeof closedPickReplies[0][1].error, 'string')
  }
}

if (import.meta.main) {
  const { writeFile } = await import('node:fs/promises')
  const { runnerImport } = await import('./host-import.mjs')
  const dir = await mkdtemp(path.join(tmpdir(), 'kettu-live-desktop-calls-'))
  try {
    const entry = path.join(dir, 'entry.ts')
    await writeFile(
      entry,
      `export { LiveDesktopCalls, answerUnboundDesktopCall } from ${JSON.stringify(
        path.join(import.meta.dirname, 'live-desktop-calls.ts'),
      )}\n` +
        `export { LiveSettings } from ${JSON.stringify(
          path.join(import.meta.dirname, 'live-settings.ts'),
        )}\n` +
        `export { SettingsTools } from ${JSON.stringify(
          path.resolve(import.meta.dirname, '../../../src/agent-host/settings/tools.ts'),
        )}\n` +
        `export { DEFAULT_SETTINGS } from '@shared/settings'\n`,
    )
    const { module } = await runnerImport(entry, {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    })
    await verifyLiveDesktopCalls(module)
    console.log('Live desktop calls checks passed.')
  } finally {
    await rm(dir, { recursive: true, force: true })
  }
}
