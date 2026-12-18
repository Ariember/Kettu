// Run alone with `node native/desktop/preview/live-desktop-calls.test.mjs`.
// Uses only temporary profiles under os.tmpdir(); never touches a real user profile.
import assert from 'node:assert/strict'
import console from 'node:console'
import { mkdtemp, readFile, rm, stat } from 'node:fs/promises'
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

    // 2. Before settings.bind(), reads work on the loaded profile while changes are refused.
    const initialRead = await invokeSettings({ kind: 'read' })
    assert.equal(initialRead.answer.result.desktop, true)
    assert.deepEqual(initialRead.answer.result.facts, {})
    assert.equal(initialRead.answer.result.file.appearance.theme, 'system')
    assert.equal(initialRead.answer.result.file.terminal.fontSize, 13)

    // Mutating the returned snapshot must never mutate LiveSettings' internal state.
    initialRead.answer.result.file.appearance.theme = 'dark'
    const reread = await invokeSettings({ kind: 'read' })
    assert.equal(reread.answer.result.file.appearance.theme, 'system')

    const unboundWrite = await invokeSettings({
      kind: 'change',
      patch: { appearance: { theme: 'dark' } },
    })
    assert.deepEqual(unboundWrite.answer, { error: 'settings_unavailable' })
    await assert.rejects(() => stat(file), { code: 'ENOENT' })

    // 3. Bind LiveSettings and verify approved/supported changes persist atomically.
    const applied = []
    await settings.bind(async (next) => {
      applied.push(next)
    })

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
    // approved supported changes persist; sensitive `ask` rows remain rejected at host boundary.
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

    // Sensitive security-boundary setting (`general.strict-permissions`) is still refused
    // at the desktop-call boundary even if a card were approved.
    const strictAttempt = await settingsTools.call(
      { sessionId: 'session-3', external: false },
      'change_settings',
      { changes: [{ id: 'general.strict-permissions', value: true }] },
    )
    assert.equal(strictAttempt.isError, true)
    assert.equal(settings.snapshot().general.strictPermissions, false)

    // 5. Reject plugin escalation, out-of-scope/sensitive patches, prototype pollution,
    // malformed payloads and invalid values without touching disk or calling apply.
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
      [
        { kind: 'change', patch: { general: { strictPermissions: true } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { general: { agentPasswords: true } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { general: { lightModel: { mode: 'session' } } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { general: { thinkingTranslationModel: { mode: 'follow' } } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { general: { defaultAgent: 'fake-agent' } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { appearance: { colorTheme: 'custom' } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { terminal: { shellPath: '/bin/sh' } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { git: { worktreeRoot: profile } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { marketplace: { mcpEdit: { put: [] } } } },
        'settings_change_unsupported',
      ],
      [{ kind: 'change', patch: { remote: { enabled: true } } }, 'settings_change_unsupported'],
      [{ kind: 'change', patch: { proxy: { mode: 'custom' } } }, 'settings_change_unsupported'],
      [
        { kind: 'change', patch: { browser: { defaultEngine: 'extension' } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { computerUse: { enabled: true } } },
        'settings_change_unsupported',
      ],
      [
        { kind: 'change', patch: { agents: { codex: { enabled: false } } } },
        'settings_change_unsupported',
      ],
      [{ kind: 'change', patch: { shortcuts: { overrides: {} } } }, 'settings_change_unsupported'],
      [{ kind: 'change', patch: { usage: { indicators: [] } } }, 'settings_change_unsupported'],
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

    // 6. Read-only theme list works in live mode; theme mutations/path lookups & browser stay refused.
    const themeList = await invokeTheme({ kind: 'list' })
    assert.deepEqual(themeList.answer, {
      result: {
        kind: 'list',
        chosen: 'kettu',
        themes: [{ id: 'kettu', name: 'Kettu', active: true, source: 'builtin' }],
      },
    })
    for (const badThemeCall of [
      { kind: 'list', extra: true },
      { kind: 'installMarketplace', listingId: 'listing-1', use: true },
      { kind: 'installLocal', path: profile, use: true },
      { kind: 'path', id: 'kettu' },
      { kind: 'remove', id: 'custom-theme' },
      null,
    ]) {
      const { answer } = await invokeTheme(badThemeCall)
      assert.deepEqual(answer, { error: 'themes_unavailable' })
    }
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
}

if (import.meta.main) {
  const { writeFile } = await import('node:fs/promises')
  const { runnerImport } = await import('vite')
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
