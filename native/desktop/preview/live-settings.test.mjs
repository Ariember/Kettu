// Exercise the actual private-pipe dispatcher with a temporary profile. No
// network, real agent, terminal or user repository is involved in these checks.
import assert from 'node:assert/strict'
import console from 'node:console'
import { link, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { platform, tmpdir } from 'node:os'
import path, { join } from 'node:path'
import { execPath } from 'node:process'
import { DatabaseSync } from 'node:sqlite'
import { setImmediate } from 'node:timers/promises'
import { verifySiteVisits } from './live-site-visits.test.mjs'
import { verifyPluginUpdates } from './live-plugin-updates.test.mjs'
import { verifyInstalledItems } from './live-installed-items.test.mjs'
import { verifyInstalledWorkflows } from './live-installed-workflows.test.mjs'
import { verifyComputerApps } from './live-computer-apps.test.mjs'

export async function verifyLiveSettings(LiveSettings, LiveClient) {
  await verifyPluginUpdates(LiveSettings, LiveClient)
  await verifyInstalledItems(LiveSettings, LiveClient)
  await verifyInstalledWorkflows(LiveSettings, LiveClient)
  await verifyComputerApps(LiveSettings, LiveClient)
  const profile = await mkdtemp(join(tmpdir(), 'gpui-preferences-'))
  const settings = new LiveSettings(profile, 'en')
  const file = join(profile, 'settings.json')
  const calls = []
  const applied = []
  const frames = []
  const usageReply = Promise.withResolvers()
  const canary = 'private-host-field-041'
  let gate
  const registration = Promise.withResolvers()
  let rejectHost = false
  let mockAgents = []
  let lightAgents = []
  let modelBindings = {}
  let modelProviders = []
  const usageLog = {
    agentId: 'codex',
    rows: 10,
    locations: [canary],
    error: canary,
    found: true,
    first: 100,
    syncedAt: 200,
  }
  const usageStatus = {
    scanning: null,
    recordSince: 100,
    unavailable: false,
    fromComputer: true,
    logs: [usageLog],
  }
  const workflow = {
    suggest: true,
    agents: [{ agentId: 'codex', allowed: true, byDefault: true, private: canary }],
    autoModelPool: null,
  }
  let mockOptions = []
  let mockEnvironment = {
    source: 'login-shell',
    shell: `/bin/${canary}`,
    resolvedAt: 1_700_000_000_000,
    durationMs: 42,
    warning: null,
    nodeVersion: 'v22.12.0',
    npmPath: `/usr/local/bin/${canary}`,
  }
  let mockAutoCompact = {
    unit: 'window',
    min: 100_000,
    max: 1_000_000,
    all: 200_000,
    allOther: null,
    models: [
      { model: 'claude-sonnet-4-6', name: 'Claude Sonnet 4.6', value: 256_000, other: null },
      { model: 'claude-opus-4-6', name: 'Claude Opus 4.6', value: null, other: null },
    ],
    file: `/home/user/${canary}/settings.json`,
  }
  let checkUpdatesError = null
  let setPinnedError = null
  let optionsReadError = null
  let autoCompactReadError = null
  let autoCompactWriteError = null
  let installOfferVersion = '1.4.0'
  let installOfferGate = null
  let installGate = null
  let installNextOutcome = 'succeeded'
  let updateNextOutcome = 'succeeded'
  let skipUpdateError = null
  const makePortError = (code) => {
    const err = new Error(canary)
    err.name = 'PortRequestError'
    err.code = code
    return err
  }
  let repository = { gh: null, starred: false, private: canary }
  let starSuccess = false
  let onStarAdd
  let pluginCheckError = false
  let failWorkflows = false
  let malformedDisplayTitle = false
  let managedServer = ''
  let managedSkill = ''
  let skillAvailable = true
  const knownProject = join(profile, 'demo-project')
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'star.state':
          return repository
        case 'star.add':
          repository = { gh: starSuccess, starred: starSuccess, private: canary }
          onStarAdd?.()
          return starSuccess
        case 'star.opened':
          return undefined
        case 'plugins.list':
        case 'plugins.checkUpdates':
          return {
            plugins: [
              {
                id: 'p_routine',
                source: { kind: 'github' },
                enabled: true,
                updateError: pluginCheckError ? canary : null,
                contents: { title: 'Update', titles: {}, settings: [] },
                held: null,
                availableUpdate: { version: '2', private: canary },
              },
              {
                id: 'p_held',
                source: { kind: 'kettu' },
                enabled: true,
                contents: {
                  title: malformedDisplayTitle ? 'token=' + canary : 'Review',
                  titles: {},
                  settings: [],
                },
                held: { version: '3', private: canary },
              },
            ],
          }
        case 'workflows.list':
          if (failWorkflows) throw new Error(canary)
          return []
        case 'market.mcpChecks':
        case 'market.connections':
          return {}
        case 'market.mcpToolChanges':
          return managedServer ? [{ serverId: managedServer, private: canary }] : []
        case 'market.mcpTerminal':
          return []
        case 'market.checkSkillUpdates':
          return {
            updates: {
              [managedSkill]: { id: managedSkill, hasUpdate: skillAvailable, private: canary },
            },
          }
        case 'workflows.settings':
          return { ...workflow, private: canary }
        case 'providers.list':
          return modelProviders
        case 'agentProviders.listAll':
          return modelBindings
        case 'workflows.setSettings':
          if ('suggest' in params) workflow.suggest = params.suggest
          if ('autoModelPool' in params) workflow.autoModelPool = params.autoModelPool
          if (params.autoPick) {
            workflow.agents[0].allowed = params.autoPick.codex ?? workflow.agents[0].byDefault
          }
          return workflow
        case 'projects.list':
          return [{ path: knownProject, name: 'Demo', missing: false }]
        case 'market.commandsAndRoles': {
          const commandsDir = join(profile, 'marketplace', 'commands')
          return {
            commandsDir,
            commands: [
              {
                name: 'review',
                description: 'Review',
                origin: 'user',
                file: join(commandsDir, 'review.md'),
                private: canary,
              },
              { name: 'plugin-only', description: canary, origin: 'plugin', file: canary },
            ],
          }
        }
        case 'agents.list':
          return mockAgents
        case 'agentProviders.get':
          return { officialDisabled: false, bindings: [] }
        case 'agents.setApiKey':
        case 'agents.clearApiKey': {
          const status = mockAgents.find((agent) => agent.id === params.agentId)
          assert(['glm', 'claude-code'].includes(status?.harnessId))
          if (method === 'agents.setApiKey') assert.equal(params.key, canary)
          status.apiKey.set = method === 'agents.setApiKey'
          return
        }
        case 'agents.authenticate':
        case 'agents.logout':
          return null
        case 'agents.startAgyLogin':
          return { url: 'https://accounts.google.com/login?mock=' + canary }
        case 'agents.finishAgyLogin':
          return { email: canary }
        case 'agents.cancelAgyLogin':
          return null
        case 'agents.options':
          if (optionsReadError) throw optionsReadError
          return mockOptions
        case 'agents.environment':
          return mockEnvironment
        case 'agents.check':
          if (params?.agentId) {
            mockAgents = mockAgents.map((a) =>
              a.id === params.agentId ? { ...a, version: '2.1.20', state: 'ready' } : a,
            )
          } else {
            mockAgents = mockAgents.map((a) => ({ ...a, state: 'ready' }))
          }
          return mockAgents
        case 'agents.reloadEnvironment':
          mockEnvironment = { ...mockEnvironment, resolvedAt: 1_700_000_123_000 }
          return mockAgents
        case 'agents.checkUpdates':
          if (checkUpdatesError) throw checkUpdatesError
          mockAgents = mockAgents.map((a) =>
            a.id === 'claude-code'
              ? {
                  ...a,
                  updateCheckedAt: 1_700_000_200_000,
                  cli: {
                    command: 'claude',
                    installed: {
                      path: `/secret/${canary}/claude`,
                      version: '2.1.20',
                      variable: null,
                      problem: null,
                    },
                    method: 'npm',
                    update: { version: '2.2.0', command: `npm i -g ${canary}` },
                    checkable: true,
                    newerVersion: '2.2.0',
                  },
                }
              : a,
          )
          return mockAgents
        case 'agents.setPinnedModels': {
          if (setPinnedError) throw setPinnedError
          const existing = mockOptions.find((o) => o.agentId === params.agentId)
          if (existing) {
            existing.pinned = [...params.models]
          } else {
            mockOptions.push({
              agentId: params.agentId,
              config: [],
              levels: {},
              remembered: {},
              observedAt: 1_700_000_000_000,
              pinned: [...params.models],
            })
          }
          return
        }
        case 'agents.autoCompact':
          if (autoCompactReadError) throw autoCompactReadError
          return structuredClone(mockAutoCompact)
        case 'agents.setAutoCompact': {
          if (autoCompactWriteError) throw autoCompactWriteError
          if (params.change.model === null) {
            mockAutoCompact = { ...mockAutoCompact, all: params.change.value, allOther: null }
          } else {
            mockAutoCompact = {
              ...mockAutoCompact,
              models: (mockAutoCompact.models ?? []).map((row) =>
                row.model === params.change.model
                  ? { ...row, value: params.change.value, other: null }
                  : row,
              ),
            }
          }
          return
        }
        case 'agents.installOffer':
          if (installOfferGate) await installOfferGate.promise
          return {
            guide: `https://example.invalid/${canary}`,
            routes: [
              {
                id: 'script',
                command: `curl https://example.invalid/${canary} | sh`,
                available: true,
                details: {
                  what: { kind: 'command' },
                  version: null,
                  source: { kind: 'vendor', url: `https://example.invalid/${canary}` },
                  folder: `/secret/${canary}/bin`,
                  size: null,
                  needs: [],
                },
              },
              {
                id: 'npm',
                command: `npm i -g @vendor/cli --token=${canary}`,
                available: true,
                details: {
                  what: { kind: 'npm', name: '@vendor/cli' },
                  version: installOfferVersion,
                  source: { kind: 'npm', registry: `https://registry.invalid/${canary}` },
                  folder: `/secret/${canary}/global`,
                  size: { bytes: 8_400_000, packageOnly: true },
                  needs: [
                    { kind: 'node', minimum: '20.0.0', found: '22.12.0', ok: true },
                    { kind: 'npm', ok: true },
                  ],
                },
              },
              {
                id: 'copy',
                command: null,
                available: true,
                details: {
                  what: { kind: 'npm', name: '@kettu/adapter-codex' },
                  version: installOfferVersion,
                  source: { kind: 'npm', registry: `https://registry.invalid/${canary}` },
                  folder: `/secret/${canary}/adapters`,
                  size: { bytes: 4_200_000, packageOnly: false },
                  needs: [
                    { kind: 'node', minimum: '20.0.0', found: '22.12.0', ok: true },
                    { kind: 'npm', ok: true },
                  ],
                },
              },
            ],
          }
        case 'agents.install':
          if (installGate) {
            mockAgents = mockAgents.map((a) =>
              a.id === params.agentId
                ? {
                    ...a,
                    task: {
                      kind: 'install',
                      state: 'running',
                      command: `npm i ${canary}`,
                      method: params.method ?? null,
                      progress: [`running ${canary}`],
                      error: null,
                    },
                  }
                : a,
            )
            await installGate.promise
            // Real agents.ts runTask resolves without throwing when aborted via cancelTask.
            if (installNextOutcome === 'aborted') {
              mockAgents = mockAgents.map((a) =>
                a.id === params.agentId ? { ...a, task: null } : a,
              )
              return
            }
          }
          if (installNextOutcome === 'vanished') {
            mockAgents = mockAgents.filter((a) => a.id !== params.agentId)
            return
          }
          mockAgents = mockAgents.map((a) => {
            if (a.id !== params.agentId) return a
            if (installNextOutcome === 'failed') {
              return {
                ...a,
                task: {
                  kind: 'install',
                  state: 'failed',
                  command: `npm i ${canary}`,
                  method: params.method ?? null,
                  progress: [`stderr ${canary}`],
                  error: `path ${canary}`,
                },
              }
            }
            return {
              ...a,
              state: 'ready',
              version: installOfferVersion,
              package: {
                name: '@kettu/adapter-codex',
                version: installOfferVersion,
                installed: true,
              },
              task: null,
            }
          })
          return
        case 'agents.update':
          mockAgents = mockAgents.map((a) => {
            if (a.id !== params.agentId) return a
            if (updateNextOutcome === 'stale') {
              // Resolves without changing version (e.g., aborted or no-op); must NOT report succeeded.
              return { ...a, task: null }
            }
            if (updateNextOutcome === 'failed') {
              return {
                ...a,
                task: {
                  kind: 'update',
                  state: 'failed',
                  command: `npm i ${canary}`,
                  method: 'npm',
                  progress: [`stderr ${canary}`],
                  error: `path ${canary}`,
                },
              }
            }
            const nextVer = a.update?.cliVersion ?? a.update?.adapterVersion ?? '2.3.0'
            return {
              ...a,
              version: nextVer,
              package: a.package ? { ...a.package, version: nextVer } : a.package,
              update: null,
              updateSkipped: false,
              task: null,
            }
          })
          return
        case 'agents.cancelTask':
          if (installGate) {
            installNextOutcome = 'aborted'
            installGate.resolve()
          }
          mockAgents = mockAgents.map((a) => (a.id === params.agentId ? { ...a, task: null } : a))
          return
        case 'agents.skipUpdate':
          if (skipUpdateError) throw skipUpdateError
          mockAgents = mockAgents.map((a) =>
            a.id === params.agentId ? { ...a, updateSkipped: true } : a,
          )
          return
        case 'agents.unskipUpdate':
          if (skipUpdateError) throw skipUpdateError
          mockAgents = mockAgents.map((a) =>
            a.id === params.agentId ? { ...a, updateSkipped: false } : a,
          )
          return
        case 'agents.lightAgents':
          return { agents: lightAgents }
        case 'agents.readFirstOptions':
          throw makePortError('agent_unavailable')
        case 'git.tools':
          return {
            git: { found: true, version: '2.50.0.windows.1', path: canary },
            gh: { state: 'ready', version: '2.90.0', account: 'octo', auth: canary },
            glab: { hosts: { [canary]: {} } },
          }
        case 'sessions.idleRelease':
          return {
            memory: 'plenty',
            rule: { now: false, outOfView: 5, inView: 30, limit: null },
            fallback: [],
          }
        case 'sessions.list':
          return [{ origin: 'user', id: 'local-session', agentId: 'codex' }]
        case 'sessions.removeAll':
          return
        case 'usage.status':
          return usageStatus
        case 'usage.reimport':
          return
        case 'usage.total':
          return { total: 5432, cost: 0.04, unpricedTokens: 123, private: canary }
        case 'usage.sync':
          throw new Error(canary)
        case 'usage.clearRecord':
          return
        default:
          assert.fail(`Unexpected agent host request: ${method}`)
      }
    },
  }
  let agentsReadyCalls = 0
  const client = new LiveClient(
    port,
    (frame) => {
      assert(!JSON.stringify(frame).includes(canary))
      frames.push(frame)
      if (frame.service === 'usage' && frame.token > 0) usageReply.resolve(frame)
    },
    {
      profile,
      settings,
      agentsReady: () => {
        agentsReadyCalls += 1
        return registration.promise
      },
    },
  )
  let token = 0
  const send = (data, extra) => {
    client.processLine(
      JSON.stringify({
        v: 1,
        id: 2,
        op: 'service',
        service: 'settings',
        token: ++token,
        data,
        ...extra,
      }),
    )
    return token
  }
  async function invoke(data, extra) {
    send(data, extra)
    await client.drain()
    if (
      data.action === 'patch' &&
      data.patch.updates?.channel &&
      frames.at(-1)?.error === undefined
    ) {
      const updateStatus = frames.shift()
      assert.equal(updateStatus.token, 0)
      assert.deepEqual(updateStatus.data, { event: 'desktopUpdate' })
    }
    assert.equal(frames.length, 1)
    return frames.shift()
  }
  try {
    // Reproduce lockProfile's first-open boundary without starting any real
    // agent, account, network or extension runtime.
    {
      const root = join(profile, 'extension-update-defaults')
      const locked = join(root, 'Kettu GPUI Dev')
      const file = join(locked, 'settings.json')
      await mkdir(locked, { recursive: true })
      const lock = new DatabaseSync(join(locked, 'gpui-lock.sqlite'))
      const open = async () => {
        const prefs = new LiveSettings(locked, 'en')
        await prefs.load()
        return prefs
      }
      try {
        lock.exec('BEGIN EXCLUSIVE')
        const fresh = await open()
        assert.equal(fresh.host().autoUpdateSafeExtensions, true)
        assert.deepEqual(fresh.snapshot().onboarding, { done: false, step: 'welcome' })
        assert.equal(fresh.host().promptSuggestions, true)
        assert.equal(fresh.host().replyCards, 'auto')
        assert.equal(fresh.snapshot().general.replyCards, 'auto')
        assert.equal(
          JSON.parse(await readFile(file, 'utf8')).updates.autoUpdateSafeExtensions,
          true,
        )
        await mkdir(join(locked, 'state'))
        assert.equal((await open()).host().autoUpdateSafeExtensions, true)
        const applied = []
        await fresh.bind(async (next) => applied.push(next.autoUpdateSafeExtensions))
        await fresh.handle(0, 1, {
          action: 'patch',
          patch: { updates: { autoUpdateSafeExtensions: false } },
        })
        assert.deepEqual(applied, [false])
        assert.equal((await open()).host().autoUpdateSafeExtensions, false)
        for (const [updates, expected] of [
          [undefined, false],
          [{ automatic: 'off' }, false],
          [{ autoUpdateSafeExtensions: false }, false],
          [{ autoUpdateSafeExtensions: true }, true],
        ]) {
          const previous = JSON.stringify({ version: 1, general: { language: 'zh-CN' }, updates })
          await writeFile(file, previous)
          const existing = await open()
          assert.equal(existing.host().autoUpdateSafeExtensions, expected)
          assert.equal(existing.snapshot().onboarding.done, true)
          assert.equal(await readFile(file, 'utf8'), previous)
        }
        await rm(file)
        assert.equal((await open()).host().autoUpdateSafeExtensions, false)
        await assert.rejects(readFile(file), { code: 'ENOENT' })
      } finally {
        lock.close()
      }
    }
    // Older desktop builds wrote the old default even on unrelated preference changes.
    {
      const dir = join(profile, 'legacy-prompt-suggestions')
      await mkdir(dir)
      const saved = { version: 1, general: { promptSuggestions: false, language: 'zh-CN' } }
      await writeFile(join(dir, 'settings.json'), JSON.stringify(saved))
      const prefs = new LiveSettings(dir, 'en')
      await prefs.load()
      assert.equal(prefs.host().promptSuggestions, true)
      assert.equal(prefs.snapshot().general.language, 'zh-CN')
      await prefs.bind(async () => {})
      await prefs.handle(0, 1, {
        action: 'patch',
        patch: { general: { promptSuggestions: false } },
      })
      const reopened = new LiveSettings(dir, 'en')
      await reopened.load()
      assert.equal(reopened.host().promptSuggestions, false)
    }
    // Limit rules and desktop-editable agent options must survive a restart.
    {
      const dir = join(profile, 'at-limit')
      await mkdir(dir)
      const prefs = new LiveSettings(dir, 'en')
      await prefs.load()
      await prefs.bind(async () => {})
      const edit = (patch) => prefs.handle(0, 1, { action: 'patch', patch })
      const rule = { mode: 'swap', to: [{ agent: 'claude-code', model: 'sonnet' }] }
      const changed = await edit({
        atLimit: { codex: rule },
        general: { toolLoopAbortCap: 12 },
        agents: { antigravity: { autoCompactThreshold: 75 } },
        idleSessions: { compactMinPercent: 60, compactLeadMinutes: 10, compactShortCache: true },
        usage: { turnDisplay: 'both' },
        notifications: { toastDuration: 'manual' },
        appearance: { powerSaving: true, newSessionGlow: false },
      })
      assert.deepEqual(changed.atLimit.codex, rule)
      assert.deepEqual(changed.agents, { antigravity: { autoCompactThreshold: 75 } })
      assert.deepEqual(prefs.host().atLimit.codex, rule)
      assert.equal(prefs.host().toolLoopAbortCap, 12)
      await assert.rejects(edit({ agents: { antigravity: { binaryPath: canary } } }), {
        code: 'unexpected_field',
      })
      await assert.rejects(
        edit({ atLimit: { codex: { mode: 'swap', to: [{ agent: 'codex' }] } } }),
        { code: 'invalid_request' },
      )
      const reopened = new LiveSettings(dir, 'en')
      await reopened.load()
      const snapshot = reopened.snapshot()
      assert.deepEqual(snapshot.atLimit.codex, rule)
      assert.equal(snapshot.agents.antigravity.autoCompactThreshold, 75)
      assert.equal(snapshot.idleSessions.compactLeadMinutes, 10)
      assert.equal(snapshot.usage.turnDisplay, 'both')
      assert.equal(snapshot.notifications.toastDuration, 'manual')
      assert.equal(snapshot.appearance.powerSaving, true)
      assert.equal(snapshot.appearance.newSessionGlow, false)
      await reopened.bind(async () => {})
      await reopened.handle(0, 2, { action: 'patch', patch: { atLimit: { codex: null } } })
      const cleared = new LiveSettings(dir, 'en')
      await cleared.load()
      assert.deepEqual(cleared.snapshot().atLimit, {})
      assert.equal(cleared.snapshot().agents.antigravity.autoCompactThreshold, 75)
    }
    // User preferences round-trip independently of the local sharing permission.
    {
      const dir = join(profile, 'remote-desktop-preferences')
      await mkdir(dir)
      const prefs = new LiveSettings(dir, 'en')
      await prefs.load()
      await prefs.bind(async () => {})
      const edit = (remoteDesktop) =>
        prefs.handle(0, 1, { action: 'patch', patch: { remoteDesktop } })
      const changedKeys = []
      const unsubscribe = prefs.onRemoteDesktopChange(() => {
        changedKeys.push(prefs.snapshot().remoteDesktop.shareClipboard)
      })
      const values = {
        defaultQuality: 'crisp',
        autoLockOnDisconnect: true,
        shareClipboard: false,
        smartModifierMap: false,
      }
      for (const [key, value] of Object.entries(values)) {
        const changed = await edit({ [key]: value })
        assert.equal(changed.remoteDesktop[key], value)
        assert.equal(prefs.snapshot().remoteDesktop[key], value)
      }
      await assert.rejects(edit({ enabled: true }), { code: 'unexpected_field' })
      await assert.rejects(edit({ defaultQuality: 'invalid' }), { code: 'invalid_request' })
      assert.deepEqual(changedKeys, [true, true, false, false])
      unsubscribe()
      const reopened = new LiveSettings(dir, 'en')
      await reopened.load()
      assert.deepEqual((await reopened.handle(0, 2, { action: 'get' })).remoteDesktop, values)
      assert.equal(reopened.snapshot().remoteDesktop.enabled, false)
    }
    // Only next-message suggestions start enabled. Explicit changes must reach
    // the running host and survive the next launch.
    {
      const dir = join(profile, 'background-options')
      await mkdir(dir)
      const prefs = new LiveSettings(dir, 'en')
      await prefs.load()
      const fields = [
        'sessionTitles',
        'localizeUpstreamTitles',
        'promptSuggestions',
        'continueAfterLimit',
        'autoResumeAfterUpdate',
      ]
      const read = (value) => fields.map((key) => value[key])
      const current = (enabled) => fields.map(() => enabled)
      const applied = []
      let reject = false
      await prefs.bind(async (value) => {
        applied.push(read(value))
        if (reject && !value.continueAfterLimit) throw new Error('isolated host rejected change')
      })
      assert.deepEqual(
        read(prefs.host()),
        fields.map((key) => key === 'promptSuggestions'),
      )
      const patch = (enabled) =>
        prefs.handle(0, 1, {
          action: 'patch',
          patch: { general: Object.fromEntries(fields.map((key) => [key, enabled])) },
        })
      await patch(true)
      assert.deepEqual(applied.at(-1), current(true))
      const reload = async () => {
        const reopened = new LiveSettings(dir, 'en')
        await reopened.load()
        return read(reopened.host())
      }
      assert.deepEqual(await reload(), current(true))
      reject = true
      await assert.rejects(patch(false), { code: 'request_failed' })
      assert.deepEqual(applied.slice(-2), [current(false), current(true)])
      assert.deepEqual(read(prefs.host()), current(true))
      assert.deepEqual(await reload(), current(true))
      reject = false
      await patch(false)
      assert.deepEqual(applied.at(-1), current(false))
      assert.deepEqual(await reload(), current(false))
    }
    for (const [system, launch] of [
      ['en', 'zh-CN'],
      ['zh-CN', 'en'],
    ]) {
      const dir = join(profile, `launch-${launch}`)
      await mkdir(dir)
      const cli = new LiveSettings(dir, system, launch)
      await cli.load()
      const applied = []
      const events = []
      let rejectLocale = false
      await cli.bind(async (next) => {
        if (rejectLocale && next.locale === system) throw new Error('locale rejected')
        applied.push(next.locale)
      })
      cli.onExternalChange((update) => events.push(update))
      assert.equal(cli.host().locale, launch)
      assert.equal(cli.locale(), launch)
      assert.equal(cli.snapshot().general.language, 'system')
      await cli.applyExternalPatch({ general: { restoreLastSession: false } })
      assert.equal(cli.host().locale, launch)
      assert.equal(cli.locale(), launch)
      assert.equal(events.length, 1)
      assert.equal(events[0].languageSelected, undefined)
      const reconnect = new LiveSettings(dir, system, launch)
      await reconnect.load()
      assert.equal(reconnect.snapshot().general.language, 'system')
      assert.equal(reconnect.host().locale, launch)
      rejectLocale = true
      await assert.rejects(
        cli.applyExternalPatch({ general: { language: 'system' } }),
        (error) => error.code === 'request_failed',
      )
      assert.equal(events.length, 1)
      assert.equal(cli.locale(), launch)
      assert.equal(applied.at(-1), launch)
      rejectLocale = false
      await cli.applyExternalPatch({ general: { language: 'system' } })
      assert.equal(events.length, 2)
      assert.equal(events[1].languageSelected, true)
      assert.equal(applied.at(-1), system)
      assert.equal(cli.host().locale, system)
      assert.equal(cli.locale(), system)

      // A launch flag temporarily overrides a saved explicit preference, too.
      await cli.applyExternalPatch({ general: { language: system } })
      const saved = new LiveSettings(dir, system, launch)
      await saved.load()
      await saved.bind(async (next) => applied.push(next.locale))
      assert.equal(saved.host().locale, launch)
      assert.equal(saved.snapshot().general.language, system)
      await saved.handle(0, 1, { action: 'patch', patch: { general: { language: 'system' } } })
      assert.equal(saved.host().locale, system)
      assert.equal(applied.at(-1), system)
      assert.equal(saved.snapshot().general.language, 'system')
    }

    {
      const dir = join(profile, 'custom-program')
      await mkdir(dir)
      const saved = new LiveSettings(dir, 'en')
      await saved.load()
      await saved.bind(async () => {})
      await saved.mutate(
        (current) => ({
          ...current,
          agents: { ...current.agents, codex: { enabled: true, binaryPath: execPath } },
        }),
        true,
      )
      const reload = new LiveSettings(dir, 'en')
      await reload.load()
      await reload.bind(async () => {})
      const custom = (await reload.readTrustedSnapshot()).agents.codex
      assert.equal(custom.enabled, true)
      assert.equal(custom.binaryPath, execPath)
      await reload.mutate(
        (current) => ({ ...current, agents: { ...current.agents, codex: { enabled: true } } }),
        true,
      )
      const reset = new LiveSettings(dir, 'en')
      await reset.load()
      await reset.bind(async () => {})
      assert.equal((await reset.readTrustedSnapshot()).agents.codex.binaryPath, undefined)
    }

    {
      const dir = join(profile, 'automatic-daemons')
      await mkdir(dir)
      const saved = new LiveSettings(dir, 'en')
      await saved.load()
      await saved.bind(async () => {})
      const changes = []
      const unsubscribe = saved.onSshAutoUpdateChange((enabled) => {
        changes.push([enabled, saved.snapshot().remote.autoUpdateSshDaemons])
      })
      const set = (enabled) =>
        saved.mutate((current) => ({
          ...current,
          remote: { ...current.remote, autoUpdateSshDaemons: enabled },
        }))
      await set(true)
      await set(true)
      assert.deepEqual(changes, [[true, true]])
      const reload = new LiveSettings(dir, 'en')
      await reload.load()
      assert.equal(reload.snapshot().remote.autoUpdateSshDaemons, true)
      const pinned = join(dir, 'hardlink.json')
      await link(join(dir, 'settings.json'), pinned)
      await assert.rejects(() => set(false), { code: 'request_failed' })
      assert.deepEqual(changes, [[true, true]])
      assert.equal(saved.snapshot().remote.autoUpdateSshDaemons, true)
      await rm(pinned)
      await set(false)
      unsubscribe()
      await set(true)
      assert.deepEqual(changes, [
        [true, true],
        [false, false],
      ])
    }

    const scan = new LiveSettings(profile, 'en')
    assert.equal(scan.host().initialSetupDone, false)
    const updates = []
    await scan.bind(async (next) => updates.push(next), ['antigravity', 'codex'])
    assert.equal(updates.length, 1)
    assert.deepEqual(
      (await scan.rememberTerminalDock({ placement: 'side', height: 260 })).terminalDock,
      { placement: 'side', height: 260 },
    )
    const resume = new LiveSettings(profile, 'en')
    await resume.load()
    assert.equal(resume.host().initialSetupDone, true)
    assert.equal(resume.defaultAgent(), 'codex')
    assert(!('detected' in (await resume.handle(0, 1, { action: 'get' }))))
    await resume.bind(async (next) => updates.push(next), ['codex', 'antigravity'])
    assert.equal(updates.length, 1)
    await resume.bind(async (next) => updates.push(next), ['antigravity'])
    assert.equal(updates.length, 2)
    assert.equal(resume.defaultAgent(), 'antigravity')
    await resume.rememberAgent('codex')
    assert.equal(resume.defaultAgent(), 'codex')
    const used = new LiveSettings(profile, 'en')
    await used.load()
    assert.equal(used.defaultAgent(), 'codex')
    await resume.handle(0, 1, {
      action: 'patch',
      patch: { general: { defaultAgent: null, defaultAgentUnset: 'ask' } },
    })
    await resume.rememberAgent('antigravity')
    assert.equal(resume.defaultAgent(), null)
    await resume.handle(0, 2, { action: 'patch', patch: { general: { defaultAgent: 'codex' } } })
    await resume.rememberAgent('antigravity')
    assert.equal(resume.defaultAgent(), 'codex')
    await rm(file)
    // Workspace metadata writes must reject before load() or after a failed load().
    const preDock = { placement: 'bottom', height: 240 }
    const preBoard = { placement: 'side', newSession: 'last', lastOpen: true }
    const preSplit = {
      root: {
        kind: 'split',
        direction: 'row',
        share: 1,
        children: [
          { kind: 'pane', session: 'local-session', share: 0.5 },
          { kind: 'pane', session: 'other-session', share: 0.5 },
        ],
      },
      focus: 'local-session',
    }
    for (const write of [
      () => settings.remember('local-session'),
      () => settings.rememberProject(knownProject),
      () => settings.rememberSplit(preSplit),
      () => settings.rememberBoardView(preBoard),
      () => settings.rememberTerminalDock(preDock),
    ]) {
      await assert.rejects(write, { code: 'operation_restricted' })
    }
    assert.throws(() => settings.trustedSnapshot(), { code: 'operation_restricted' })
    await assert.rejects(() => readFile(file, 'utf8'), { code: 'ENOENT' })
    await writeFile(file, '{"version":99}\n')
    const failedLoad = new LiveSettings(profile, 'en')
    await assert.rejects(() => failedLoad.load(), { code: 'host_start_failed' })
    await assert.rejects(() => failedLoad.rememberTerminalDock(preDock), {
      code: 'operation_restricted',
    })
    assert.equal(await readFile(file, 'utf8'), '{"version":99}\n')
    await rm(file)
    await settings.load()
    await client.start()
    assert.equal(frames.shift().op, 'catalog')
    const get = { action: 'get' }
    const initial = (await invoke(get)).data
    await verifySiteVisits(invoke, profile, LiveSettings)
    assert.equal(initial.general.language, 'system')
    assert.equal(initial.general.openAtLogin, false)
    assert.equal(initial.general.background, false)
    assert.equal(initial.general.trayIcon, true)
    assert.equal(initial.notificationBadge, 0)
    assert.equal(settings.notifications.handle({ type: 'host:badge', count: 3 }), true)
    assert.deepEqual(frames.shift().data, { event: 'badge', count: 3 })
    assert.equal((await invoke(get)).data.notificationBadge, 3)
    settings.notifications.handle({ type: 'host:badge', count: -1 })
    settings.notifications.handle({ type: 'host:sound', scenario: 'unknown' })
    settings.notifications.handle({ type: 'host:attention', kind: 'error', title: canary })
    assert.equal(frames.length, 0)
    settings.notifications.handle({ type: 'host:sound', scenario: 'subtask' })
    assert.deepEqual(frames.shift().data, { event: 'sound', scenario: 'subtask' })
    settings.notifications.handle({
      type: 'host:attention',
      kind: 'turn-ended',
      title: canary,
      body: canary,
      soundScenario: 'bot',
      sessionId: 'local-session',
    })
    assert.deepEqual(frames.shift().data, {
      event: 'attention',
      kind: 'turn-ended',
      scenario: 'bot',
      sessionId: 'local-session',
    })
    for (const sessionId of ['related-session', '', 'a'.repeat(201)]) {
      settings.notifications.handle({
        type: 'host:attention',
        kind: 'task-ended',
        taskId: 'local-task',
        sessionId,
        title: canary,
        body: canary,
      })
      assert.deepEqual(frames.shift().data, {
        event: 'attention',
        kind: 'task-ended',
        scenario: 'turnEnded',
        taskId: 'local-task',
        ...(sessionId === 'related-session' && { relatedSessionId: sessionId }),
      })
    }
    settings.notifications.handle({
      type: 'host:attention',
      kind: 'plan-limit',
      level: 'reached',
      agentId: 'codex',
      key: canary,
      title: canary,
      body: canary,
    })
    assert.deepEqual(frames.shift().data, {
      event: 'attention',
      kind: 'plan-limit',
      level: 'reached',
      scenario: 'error',
    })
    assert.equal(initial.usage.fromComputer, false)
    assert.equal(initial.general.sessionTitles, false)
    assert.equal(initial.cloud.enabled, true)
    assert.equal(initial.lastSession, null)
    assert.equal(initial.lastProject, null)
    // Pure workspace metadata persists after load() without waiting for agent registration,
    // while invalid/unauthorized values, trustedSnapshot and ordinary writes remain gated.
    assert.deepEqual(
      (await invoke({ action: 'rememberTerminalDock', terminalDock: preDock })).data.terminalDock,
      preDock,
    )
    assert.deepEqual(
      (await invoke({ action: 'rememberBoardView', boardView: preBoard })).data.boardView,
      preBoard,
    )
    assert.equal(
      (await invoke({ action: 'rememberProject', project: knownProject })).data.remembered,
      true,
    )
    assert.equal(
      (await invoke({ action: 'remember', session: 'local-session' })).data.remembered,
      true,
    )
    await settings.rememberSplit(preSplit)
    assert.deepEqual(applied, [])
    assert.equal(agentsReadyCalls, 0)
    assert.equal(
      (
        await invoke({
          action: 'rememberTerminalDock',
          terminalDock: { placement: 'left', height: 240 },
        })
      ).error,
      'invalid_request',
    )
    assert.equal(
      (await invoke({ action: 'rememberProject', project: join(profile, 'untracked') })).error,
      'project_unavailable',
    )
    assert.equal(
      (await invoke({ action: 'remember', session: 'unknown' })).error,
      'invalid_request',
    )
    await assert.rejects(
      () =>
        settings.rememberSplit({
          root: { kind: 'pane', session: 'local-session', share: 1 },
          focus: 'local-session',
        }),
      { code: 'invalid_request' },
    )
    assert.throws(() => settings.trustedSnapshot(), { code: 'operation_restricted' })
    await assert.rejects(
      () => settings.handle(0, 1, { action: 'patch', patch: { general: { language: 'en' } } }),
      { code: 'operation_restricted' },
    )
    // Restoring the workspace can read preferences during discovery, but writes
    // must wait until the host accepts updates for the registered agents.
    send({ action: 'patch', patch: { general: { language: 'en' } } })
    send({ action: 'agentsOverview' })
    await setImmediate()
    assert.equal(agentsReadyCalls, 1)
    assert.deepEqual(frames, [])
    assert.deepEqual(applied, [])
    assert(!calls.some(([method]) => method.startsWith('agents.')))
    await settings.bind(
      async (next) => {
        if (gate) await gate
        if (rejectHost && next.git.backgroundFetch) throw new Error(canary)
        applied.push(next)
      },
      ['antigravity', 'codex'],
    )
    assert.equal(frames.length, 1)
    const bindUpdate = frames.shift()
    assert.equal(bindUpdate.token, 0)
    assert.equal(bindUpdate.data.event, 'updated')
    assert.deepEqual(bindUpdate.data.settings.terminalDock, preDock)
    assert.deepEqual(bindUpdate.data.settings.boardView, preBoard)
    assert.equal(bindUpdate.data.settings.lastProject, knownProject)
    assert.equal(bindUpdate.data.settings.lastSession, 'local-session')
    assert.deepEqual(bindUpdate.data.settings.lastSplit, preSplit)
    assert.equal(bindUpdate.data.settings.general.defaultAgent, null)
    assert.equal(bindUpdate.data.settings.general.defaultAgentUnset, 'last')
    assert.equal(bindUpdate.data.settings.general.lastUsedAgent, 'codex')
    registration.resolve()
    await client.drain()
    assert.equal(frames.shift().data.general.language, 'en')
    assert.deepEqual(frames.shift().data.agents, [])
    const afterRegister = new LiveSettings(profile, 'en')
    await afterRegister.load()
    const reloaded = await afterRegister.handle(0, 1, get)
    assert.deepEqual(reloaded.terminalDock, preDock)
    assert.deepEqual(reloaded.boardView, preBoard)
    assert.equal(reloaded.lastProject, knownProject)
    assert.equal(reloaded.lastSession, 'local-session')
    assert.deepEqual(reloaded.lastSplit, preSplit)
    assert.equal(reloaded.general.language, 'en')
    assert.equal(reloaded.general.defaultAgent, null)
    assert.equal(reloaded.general.defaultAgentUnset, 'last')
    assert.equal(reloaded.general.lastUsedAgent, 'codex')
    assert.equal(reloaded.shortcuts.toggleWindow, '')
    {
      const register = (toggleWindow) =>
        invoke({ action: 'patch', patch: { shortcuts: { toggleWindow } } })
      assert.equal(
        (await register('shift+alt+space')).data.shortcuts.toggleWindow,
        'Alt+Shift+Space',
      )
      const saved = new LiveSettings(profile, 'en')
      await saved.load()
      assert.equal((await saved.handle(0, 1, get)).shortcuts.toggleWindow, 'Alt+Shift+Space')
      for (const invalid of [
        'X',
        'Shift+Space',
        'Mod+C',
        'Alt+F4',
        platform() === 'darwin' ? 'Mod+H' : 'Ctrl+C',
        null,
      ]) {
        assert.equal((await register(invalid)).error, 'invalid_request')
      }
      assert.equal((await invoke(get)).data.shortcuts.toggleWindow, 'Alt+Shift+Space')
      assert.equal((await register('')).data.shortcuts.toggleWindow, '')
    }
    {
      const policy = {
        bots: { maxConcurrent: 50, allowAgentHandoff: false },
        general: { autoArchiveFinishedBotWork: true },
        workflow: {
          enabled: false,
          maxWorkingSteps: 12,
          defaultStepAgent: { mode: 'pinned', agentId: 'codex', model: 'example', effort: 'high' },
          customModels: { codex: ['example'] },
          customModelTiers: { 'codex:example': 'strong' },
        },
      }
      const changedPolicy = (await invoke({ action: 'patch', patch: policy })).data
      assert.deepEqual(changedPolicy.bots, policy.bots)
      assert.deepEqual(changedPolicy.workflow, policy.workflow)
      assert.equal(applied.at(-1).autoArchiveFinishedBotWork, true)
      assert.deepEqual(applied.at(-1).bots, policy.bots)
      assert.deepEqual(applied.at(-1).workflow, policy.workflow)
      const restoredPolicy = new LiveSettings(profile, 'en')
      await restoredPolicy.load()
      const restored = await restoredPolicy.handle(0, 1, get)
      assert.deepEqual(restored.bots, policy.bots)
      assert.deepEqual(restored.workflow, policy.workflow)
      assert.equal(restored.general.autoArchiveFinishedBotWork, true)
      for (const patch of [
        { bots: { maxConcurrent: 0 } },
        { bots: { maxConcurrent: 51 } },
        { bots: { allowAgentHandoff: 1 } },
        { workflow: { maxWorkingSteps: 13 } },
        { workflow: { defaultStepAgent: { mode: 'pinned', agentId: 'codex', model: '' } } },
      ]) {
        assert.equal((await invoke({ action: 'patch', patch })).error, 'invalid_request')
      }
      assert.deepEqual((await invoke(get)).data.bots, policy.bots)
      const reset = await invoke({
        action: 'patch',
        patch: {
          bots: reloaded.bots,
          general: { autoArchiveFinishedBotWork: reloaded.general.autoArchiveFinishedBotWork },
          workflow: reloaded.workflow,
        },
      })
      assert.deepEqual(reset.data.bots, { maxConcurrent: null, allowAgentHandoff: true })
      assert.deepEqual(reset.data.workflow, reloaded.workflow)
      const choices = (change) =>
        invoke({ action: 'workflowSettings', ...(change === undefined ? {} : { change }) })
      assert.deepEqual((await invoke({ action: 'workflowModels' })).data, [])
      assert.equal(
        (await invoke({ action: 'workflowModels', id: canary })).error,
        'unexpected_field',
      )
      assert.deepEqual((await choices()).data, {
        suggest: true,
        agents: [{ agentId: 'codex', allowed: true, byDefault: true }],
        autoModelPool: null,
      })
      const pair = { agentId: 'codex', model: 'example' }
      const restricted = await choices({
        suggest: false,
        autoPick: { codex: false },
        autoModelPool: [pair, pair],
      })
      assert.equal(restricted.data.agents[0].allowed, false)
      assert.equal(restricted.data.suggest, false)
      assert.deepEqual(restricted.data.autoModelPool, [pair])
      assert.deepEqual((await choices({ autoModelPool: [] })).data.autoModelPool, [])
      const unrestricted = await choices({ autoPick: { codex: null }, autoModelPool: null })
      assert.equal(unrestricted.data.agents[0].allowed, true)
      assert.equal(unrestricted.data.autoModelPool, null)
      const beforeInvalidChoice = calls.length
      for (const invalid of [
        { suggest: 'true' },
        { autoPick: { codex: 1 } },
        { autoModelPool: Array(65).fill(pair) },
        { autoModelPool: [{ ...pair, path: canary }] },
        { autoModelPool: [{ agentId: 'codex', model: '  ' }] },
      ]) {
        assert.equal((await choices(invalid)).error, 'invalid_request')
      }
      assert.equal((await choices({ other: canary })).error, 'unexpected_field')
      assert.equal(calls.length, beforeInvalidChoice)
    }
    await invoke({ action: 'patch', patch: { general: { language: 'system' } } })
    applied.length = 0
    assert.equal(
      (await invoke({ action: 'remember', session: 'unknown' })).error,
      'invalid_request',
    )
    assert.equal(
      (await invoke({ action: 'remember', session: 'local-session' })).data.remembered,
      true,
    )
    const reopened = new LiveSettings(profile, 'en')
    await reopened.load()
    assert.equal((await reopened.handle(0, 1, get)).lastSession, 'local-session')
    await invoke({ action: 'patch', patch: { general: { restoreLastSession: false } } })
    assert.equal((await invoke(get)).data.lastSession, null)
    assert.equal(
      (await invoke({ action: 'remember', session: 'local-session' })).error,
      'operation_restricted',
    )
    // Last selected project stays persisted even when restoreLastSession is off.
    assert.equal(
      (await invoke({ action: 'rememberProject', project: join(profile, 'untracked') })).error,
      'project_unavailable',
    )
    assert.equal(
      (await invoke({ action: 'rememberProject', project: knownProject })).data.remembered,
      true,
    )
    const reopenedProject = new LiveSettings(profile, 'en')
    await reopenedProject.load()
    assert.equal((await reopenedProject.handle(0, 1, get)).lastProject, knownProject)
    assert.equal((await invoke({ action: 'rememberProject', project: null })).data.remembered, true)
    assert.equal((await invoke(get)).data.lastProject, null)
    assert(!('agents' in initial || 'proxy' in initial || 'mcp' in initial))
    assert.equal((await invoke(get, { token: 0 })).error, 'invalid_token')
    assert.equal((await invoke(get, { service: 'sessions.create' })).error, 'unsupported_op')
    assert.equal((await invoke(get, { path: canary })).error, 'unexpected_field')
    for (const patch of [
      { general: { language: 'no-such-locale' } },
      { general: { agentPasswords: true } },
      { terminal: { shellPath: canary } },
      { appearance: { zoom: 2.5 } },
      { appearance: { thisComputerName: 'custom' } },
      { remote: { name: 'unexpected' } },
      { mcp: {} },
      { remote: { enabled: true } },
      { constructor: {} },
    ]) {
      const response = await invoke({ action: 'patch', patch })
      assert.equal(response.op, 'service')
      assert.equal(response.token, token)
      assert(['invalid_request', 'unexpected_field'].includes(response.error))
    }
    assert.equal(applied.length, 0)
    assert.equal(
      (await invoke({ action: 'list', project: profile }, { service: 'files' })).error,
      'project_unavailable',
    )
    assert(!calls.some(([method]) => method.startsWith('files.')))
    let release
    gate = new Promise((resolve) => {
      release = resolve
    })
    const update = send({
      action: 'patch',
      patch: {
        general: { language: 'zh-CN' },
        cloud: { enabled: false },
        usage: { fromComputer: true },
      },
    })
    const read = send(get)
    const other = send({ action: 'status' }, { service: 'usage' })
    // The first usage request may need to load its handler before replying.
    const timeout = setTimeout(() => {
      usageReply.reject(new Error('Usage did not reply while the settings update was pending'))
    }, 10_000)
    try {
      const reply = await usageReply.promise
      assert.equal(reply.error, undefined)
      assert.equal(reply.data.action, 'status')
      assert.deepEqual(
        frames.map((f) => f.token),
        [other],
      )
    } finally {
      clearTimeout(timeout)
      release()
    }
    await client.drain()
    gate = undefined
    assert.deepEqual(
      frames.map((f) => f.token),
      [other, 0, update, read],
    )
    assert.deepEqual(frames[1].data, { event: 'desktopUpdate' })
    assert.equal(frames[3].data.general.language, 'zh-CN')
    frames.length = 0
    assert.equal(settings.locale(), 'zh-CN')
    assert.equal(settings.cloud(), false)
    assert.equal(applied.at(-1).usage.fromComputer, true)
    assert.equal(applied.at(-1).downloadService, false)
    assert.equal(applied.at(-1).autoUpdateSafeExtensions, false)
    assert.match((await invoke({ action: 'systemName' })).data.system, /\S/)
    {
      const request = (operation, extra = {}) =>
        invoke({ action: 'repositoryStar', operation, ...extra })
      assert.equal((await request('add', { confirmed: true })).error, 'operation_restricted')
      assert.equal((await request('status', { url: canary })).error, 'unexpected_field')
      const unknown = (await request('status')).data
      assert.deepEqual(unknown, { gh: null, starred: false, revision: 1 })
      repository = { ...repository, gh: true }
      client.receive({ type: 'star.changed', state: repository })
      const state = frames.shift().data
      assert.deepEqual(state, { event: 'repositoryStar', revision: 2, gh: true, starred: false })
      const confirm = { revision: state.revision, confirmed: true }
      assert.equal(
        (await request('add', { revision: state.revision })).error,
        'operation_restricted',
      )
      assert.equal(
        (await request('add', { ...confirm, revision: unknown.revision })).error,
        'operation_restricted',
      )
      assert.equal(
        (await request('add', { ...confirm, command: canary })).error,
        'unexpected_field',
      )
      assert.equal((await request('opened', confirm)).error, 'operation_restricted')
      repository.gh = false
      assert.equal((await request('add', confirm)).error, 'operation_restricted')
      assert(!calls.some(([method]) => method === 'star.add'))
      repository.gh = true
      const retry = (await request('status')).data
      const fallback = (await request('add', { revision: retry.revision, confirmed: true })).data
      assert.equal(fallback.browser, true)
      assert.equal(fallback.starred, false)
      assert.deepEqual(
        (await request('opened', { revision: fallback.revision, confirmed: true })).data,
        { recorded: true },
      )
      repository.gh = true
      starSuccess = true
      const before = (await request('status')).data
      const add = { revision: before.revision, confirmed: true }
      const starred = (await request('add', add)).data
      assert.equal(starred.starred, true)
      assert.equal(starred.browser, false)
      assert.equal((await request('add', add)).error, 'operation_restricted')
      assert.deepEqual(
        calls.filter(([method]) => method === 'star.add'),
        [
          ['star.add', undefined],
          ['star.add', undefined],
        ],
      )
      // The account's newer state wins if the CLI reply arrives afterwards.
      repository = { ...repository, gh: true, starred: false }
      const changed = (await request('status')).data
      starSuccess = false
      onStarAdd = () => {
        repository = { ...repository, gh: true, starred: true }
        client.receive({ type: 'star.changed', state: repository })
      }
      send({
        action: 'repositoryStar',
        operation: 'add',
        confirmed: true,
        revision: changed.revision,
      })
      await client.drain()
      onStarAdd = undefined
      assert.equal(frames.length, 2)
      const event = frames.shift().data
      assert.equal(event.event, 'repositoryStar')
      assert.deepEqual(frames.shift().data, {
        gh: true,
        starred: true,
        revision: event.revision,
        browser: false,
      })
      assert.equal(
        (await request('add', { confirmed: true, revision: changed.revision })).error,
        'operation_restricted',
      )
    }
    {
      const initial = calls.length
      const passive = { action: 'extensionStatus' }
      const check = { action: 'checkExtensionUpdates' }
      const expected = {
        available: 1,
        updates: [
          {
            key: 'plugin:p_routine',
            id: 'p_routine',
            kind: 'plugin',
            title: 'Update',
            currentVersion: null,
            nextVersion: '2',
            needsReview: false,
            deferred: false,
            batchEligible: true,
          },
          {
            key: 'plugin:p_held',
            id: 'p_held',
            kind: 'plugin',
            title: 'Review',
            currentVersion: null,
            nextVersion: '3',
            needsReview: true,
            deferred: false,
            batchEligible: false,
          },
        ],
        review: 1,
        deferred: 0,
        names: 'Review, Update',
        failed: false,
        inventory: { skills: [], workflows: [] },
        byKind: {
          plugins: { attention: 1, updates: 1 },
          skills: { attention: 0, updates: 0 },
          mcp: { attention: 0, updates: 0 },
          workflows: { attention: 0, updates: 0 },
        },
      }
      assert.deepEqual((await invoke(passive)).data, expected)
      assert.equal((await invoke({ ...check, ids: ['forged'] })).error, 'unexpected_field')
      assert.equal((await invoke({ ...passive, refresh: true })).error, 'unexpected_field')
      assert(
        !calls
          .slice(initial)
          .some(([m]) =>
            [
              'plugins.checkUpdates',
              'market.communityInstalled',
              'market.checkSkillUpdates',
            ].includes(m),
          ),
      )
      pluginCheckError = true
      assert.deepEqual((await invoke(passive)).data, { ...expected, failed: true })
      pluginCheckError = false
      malformedDisplayTitle = true
      failWorkflows = true
      assert.deepEqual((await invoke(check)).data, {
        ...expected,
        names: 'Update',
        updates: [expected.updates[0], { ...expected.updates[1], title: 'p_held' }],
        failed: true,
      })
      malformedDisplayTitle = false
      failWorkflows = false
      assert.equal((await invoke(passive)).data.failed, true)
      assert.deepEqual((await invoke(check)).data, expected)
    }
    const network = { action: 'networkProxy' }
    const custom = {
      action: 'setNetworkProxy',
      mode: 'custom',
      url: 'http://proxy.invalid:9191',
      noProxy: 'localhost, .local',
    }
    assert.deepEqual((await invoke(network)).data, { mode: 'environment' })
    for (const invalid of [
      { url: 'bad' },
      { url: 'http://proxy.invalid/?q=' + canary },
      { url: 'socks5://test:' + canary + '@invalid' },
      { noProxy: 'http://test@invalid' },
      { keepUrl: true },
      { mode: 'off' },
    ])
      assert.equal((await invoke({ ...custom, ...invalid })).error, 'invalid_request')
    assert.equal((await invoke(custom)).data.url, custom.url)
    assert.equal(applied.at(-1).proxy.url, custom.url)
    assert.equal((await invoke(get)).data.proxy, undefined)
    const authUrl = 'http://test:' + canary + '@proxy.invalid:9191'
    if (process.platform === 'win32') {
      assert.equal((await invoke({ ...custom, url: authUrl })).data.authenticated, true)
      assert.equal((await invoke(network)).data.url, custom.url)
      assert.equal(
        (await invoke({ ...custom, keepUrl: true, url: 'http://other.invalid' })).error,
        'invalid_request',
      )
      assert.equal(
        (await invoke({ ...custom, keepUrl: true, noProxy: '127.0.0.1' })).data.noProxy,
        '127.0.0.1',
      )
      assert.equal(applied.at(-1).proxy.url, authUrl)
      assert(!(await readFile(file, 'utf8')).includes(canary))
    } else {
      assert.equal((await invoke({ ...custom, url: authUrl })).error, 'operation_restricted')
    }
    const browserProxy = { action: 'browserProxy' }
    const browserCustom = {
      ...custom,
      action: 'setBrowserProxy',
      url: 'http://browser.invalid:9090',
    }
    assert.deepEqual((await invoke(browserProxy)).data, { mode: 'follow' })
    assert.equal(
      (await invoke({ ...browserCustom, applyToBrowser: true })).error,
      'unexpected_field',
    )
    assert.equal(
      (await invoke({ ...browserCustom, keepUrl: true, url: custom.url })).error,
      'invalid_request',
    )
    assert.equal((await invoke({ ...custom, applyToBrowser: 'true' })).error, 'invalid_request')
    assert.equal(
      (await invoke({ ...custom, keepUrl: true, applyToBrowser: true })).data.applyToBrowser,
      true,
    )
    const browserAuth = 'http://test:' + canary + '@browser.invalid:9090'
    if (process.platform === 'win32') {
      assert.equal((await invoke({ ...browserCustom, url: browserAuth })).data.authenticated, true)
      assert.equal(
        (await invoke({ ...browserCustom, keepUrl: true, noProxy: '.local' })).data.url,
        browserCustom.url,
      )
    } else {
      assert.equal(
        (await invoke({ ...browserCustom, url: browserAuth })).error,
        'operation_restricted',
      )
      assert.equal((await invoke(browserCustom)).data.url, browserCustom.url)
    }
    assert.equal(
      (await invoke({ ...browserCustom, keepUrl: true, url: custom.url })).error,
      'invalid_request',
    )
    assert.equal((await invoke(network)).data.url, custom.url)
    assert.equal((await invoke(get)).data.browser.proxy, undefined)
    assert(!(await readFile(file, 'utf8')).includes(canary))
    const restoredProxy = new LiveSettings(profile, 'en')
    await restoredProxy.load()
    assert.equal(
      restoredProxy.host().proxy.url,
      process.platform === 'win32' ? authUrl : custom.url,
    )
    await restoredProxy.bind(async () => {})
    const restoredNetwork = await restoredProxy.readTrustedSnapshot()
    assert.equal(restoredNetwork.proxy.applyToBrowser, true)
    assert.equal(
      restoredNetwork.browser.proxy.url,
      process.platform === 'win32' ? browserAuth : browserCustom.url,
    )
    assert.deepEqual((await invoke({ action: 'setBrowserProxy', mode: 'direct' })).data, {
      mode: 'direct',
    })
    const direct = new LiveSettings(profile, 'en')
    await direct.load()
    await direct.bind(async () => {})
    assert.deepEqual((await direct.readTrustedSnapshot()).browser.proxy, { mode: 'direct' })
    assert.deepEqual((await invoke({ action: 'setBrowserProxy', mode: 'follow' })).data, {
      mode: 'follow',
    })
    assert(!Object.hasOwn(JSON.parse(await readFile(file, 'utf8')), 'browserProxy'))
    assert.deepEqual((await invoke({ action: 'setNetworkProxy', mode: 'environment' })).data, {
      mode: 'environment',
    })
    assert(!Object.hasOwn(JSON.parse(await readFile(file, 'utf8')), 'networkProxy'))
    assert.deepEqual((await invoke({ action: 'gitTools' })).data, {
      gitFound: true,
      gitVersion: '2.50.0.windows.1',
      ghState: 'ready',
      ghVersion: '2.90.0',
      ghAccount: 'octo',
    })
    const permission = (field, value, extra) =>
      invoke({ action: 'setDesktopPermission', field, value, ...extra })
    for (const field of ['allowRemoteAgentAutomation', 'agentPasswords']) {
      assert.equal((await permission(field, true)).error, 'operation_restricted')
      assert.equal((await permission(field, true, { confirmed: true })).data[field], true)
      assert.equal((await permission(field, false)).data[field], false)
    }
    assert.equal((await permission('allowedApps', [])).error, 'invalid_request')
    assert.equal((await permission('stopShortcut', 'K')).error, 'invalid_request')
    assert.equal(
      (await permission('stopShortcut', 'Control+Alt+Shift+P')).data.stopShortcut,
      'Control+Alt+Shift+P',
    )
    assert.equal((await permission('documentProjectFiles', true)).data.documentProjectFiles, true)
    assert.equal(applied.at(-1).documentProjectFiles, true)
    assert.equal((await permission('pauseOnUse', false)).data.pauseOnUse, false)
    assert.equal(applied.at(-1).computerUse.pauseOnUse, false)
    assert.equal((await invoke(get)).data.computerUse, undefined)
    assert.equal((await invoke({ action: 'desktopFolders' })).data.profile, profile)
    const sitesFile = join(profile, 'state', 'browser-origins.json')
    const sites = () => invoke({ action: 'browserSites' })
    const revoke = (revision, index = 0) => invoke({ action: 'removeBrowserSite', revision, index })
    assert.deepEqual((await sites()).data.sites, [])
    await mkdir(join(profile, 'state'), { recursive: true })
    const alpha = join(profile, 'alpha')
    const beta = join(profile, 'beta')
    const sharedOrigin = 'https://site.invalid'
    const projects = { [alpha]: [sharedOrigin, 'https://keep.invalid'], [beta]: [sharedOrigin] }
    const saveSites = (projects) => writeFile(sitesFile, JSON.stringify({ version: 1, projects }))
    await saveSites(projects)
    const listing = (await sites()).data
    assert.deepEqual(listing.sites, [
      { name: 'site.invalid', projects: ['alpha', 'beta'] },
      { name: 'keep.invalid', projects: ['alpha'] },
    ])
    assert(!JSON.stringify(listing).includes(profile))
    assert.equal((await revoke(listing.revision, 10)).error, 'operation_restricted')
    await saveSites({ ...projects, [join(profile, 'other')]: [sharedOrigin] })
    assert.equal((await revoke(listing.revision)).error, 'operation_restricted')
    const revoked = (await revoke((await sites()).data.revision)).data
    assert.equal(revoked.removed, 'site.invalid')
    assert.deepEqual(JSON.parse(await readFile(sitesFile, 'utf8')).projects, {
      [alpha]: ['https://keep.invalid'],
    })
    assert.equal((await revoke(listing.revision)).error, 'operation_restricted')
    await saveSites({ [alpha]: ['https://test:' + canary + '@site.invalid'] })
    assert.equal((await sites()).error, 'request_failed')
    await rm(sitesFile)
    await link(file, sitesFile)
    assert.equal((await sites()).error, 'operation_restricted')
    await rm(sitesFile)
    const scratch = (path) => invoke({ action: 'setScratchRoot', path })
    assert.equal((await scratch(execPath)).error, 'invalid_request')
    assert.equal((await scratch('relative')).error, 'invalid_request')
    assert.equal((await scratch(profile)).data.scratchRoot, profile)
    const restoredDesktop = new LiveSettings(profile, 'en')
    await restoredDesktop.load()
    assert.equal(restoredDesktop.host().scratchRoot, profile)
    assert.equal(restoredDesktop.host().computerUse.stopShortcut, 'Control+Alt+Shift+P')
    assert.equal(restoredDesktop.host().documentProjectFiles, true)
    await permission('pauseOnUse', true)
    await permission('documentProjectFiles', false)
    await permission('stopShortcut', '')
    assert.equal(
      (await invoke({ action: 'patch', patch: { general: { scratchSessionSubdirs: false } } }))
        .error,
      undefined,
    )
    assert.equal((await invoke({ action: 'desktopFolders' })).data.scratchSessionSubdirs, false)
    const clearedScratch = (await scratch(null)).data
    assert.equal(clearedScratch.scratchRoot, null)
    assert.equal(clearedScratch.scratchSessionSubdirs, true)
    assert.equal(applied.at(-1).scratchSessionSubdirs, true)
    const review = () => invoke({ action: 'reviewRemoveSessions' })
    const firstReview = (await review()).data
    assert.equal(firstReview.count, 1)
    const clear = (reviewed) =>
      invoke({ action: 'confirmRemoveSessions', ...reviewed, confirmed: true })
    assert.equal((await clear({ ...firstReview, count: 2 })).error, 'operation_restricted')
    assert.equal((await clear(firstReview)).error, 'operation_restricted')
    assert.equal((await clear((await review()).data)).data.removed, 1)
    assert.equal(calls.filter(([method]) => method === 'sessions.removeAll').length, 1)
    const paths = { action: 'developerPaths' }
    const pick = (field, path) => invoke({ action: 'pickDeveloperPath', field, path })
    assert.deepEqual((await invoke(paths)).data, { shellPath: null, worktreeRoot: null })
    for (const [field, candidate] of [
      ['shellPath', profile],
      ['shellPath', 'relative-shell'],
      ['worktreeRoot', execPath],
      ['worktreeRoot', 'relative-folder'],
      ['other', profile],
    ]) {
      assert.equal((await pick(field, candidate)).error, 'invalid_request')
    }
    assert.equal((await pick('worktreeRoot', profile)).data.worktreeRoot, profile)
    assert.equal((await pick('shellPath', execPath)).data.shellPath, execPath)
    assert.equal(applied.at(-1).terminalShellPath, execPath)
    assert.equal(applied.at(-1).git.worktreeRoot, profile)
    for (const patch of [
      { git: { worktreeRoot: profile } },
      { terminal: { shellPath: execPath } },
      { git: { autoFixMaxFailures: 0 } },
      { git: { autoFixMaxFailures: 21 } },
      { browser: { proxy: { mode: 'direct' } } },
      { updates: { source: 'invalid' } },
      { updates: { channel: 'invalid' } },
      { updates: { automatic: true } },
      { terminal: { fontFamily: 'not\na font' } },
    ]) {
      assert(
        ['unexpected_field', 'invalid_request'].includes(
          (await invoke({ action: 'patch', patch })).error,
        ),
      )
    }
    const developerSettings = await invoke({
      action: 'patch',
      patch: {
        terminal: { fontFamily: 'Cascadia Mono' },
        git: { autoFixMaxFailures: 20 },
        updates: {
          autoUpdateSafeExtensions: true,
          automatic: 'notify',
          channel: 'beta',
          source: 'github',
        },
      },
    })
    assert.equal(developerSettings.data.git.worktreeRoot, undefined)
    assert.equal(developerSettings.data.terminal.shellPath, undefined)
    assert.equal(developerSettings.data.terminal.fontFamily, 'Cascadia Mono')
    assert.equal(applied.at(-1).git.autoFixMaxFailures, 20)
    assert.equal(applied.at(-1).autoUpdateSafeExtensions, true)
    const reloadDeveloper = new LiveSettings(profile, 'en')
    await reloadDeveloper.load()
    assert.equal(reloadDeveloper.host().git.worktreeRoot, profile)
    assert.equal(reloadDeveloper.host().terminalShellPath, execPath)
    assert.equal(reloadDeveloper.host().autoUpdateSafeExtensions, true)
    assert.deepEqual(reloadDeveloper.snapshot().updates, {
      checkAgents: true,
      autoUpdateSafeExtensions: true,
      automatic: 'notify',
      channel: 'beta',
      source: 'github',
    })
    assert.equal(reloadDeveloper.snapshot().terminal.fontFamily, 'Cascadia Mono')
    assert.equal((await pick('worktreeRoot', null)).data.worktreeRoot, null)
    assert.equal((await pick('shellPath', null)).data.shellPath, null)
    assert.equal(applied.at(-1).terminalShellPath, null)
    assert.equal(applied.at(-1).git.worktreeRoot, null)
    assert.equal(
      (
        await invoke({
          action: 'patch',
          patch: {
            terminal: { fontFamily: null },
            git: { autoFixMaxFailures: 3 },
            updates: {
              autoUpdateSafeExtensions: false,
              automatic: 'download',
              channel: 'stable',
              source: 'auto',
            },
          },
        })
      ).data.terminal.fontFamily,
      undefined,
    )
    const appearance = {
      theme: 'dark',
      thisComputerName: 'systemName',
      appIcon: 'origami-night',
      trayIconStyle: 'color',
      trayIconColor: '#3C85E9',
      effortStyle: 'harmonic',
      effortGlow: true,
      zoom: 1.25,
      alwaysOnTop: true,
      sidebarAutoFollow: false,
      sidebarOrder: ['usage', 'artifacts', 'routines', 'marketplace', 'overview', 'remoteDesktop'],
      sidebarArrangement: 'flat',
      sidebarHidden: ['usage'],
      toolbarLeft: ['pin', 'activity'],
      toolbarRight: ['new-session', 'search', 'overview', 'all-history', 'terminal', 'settings'],
      toolbarHidden: ['history', 'overview'],
      fonts: { prose: 'A User Face', code: 'Cascadia Mono', uiCjk: '思源黑体' },
    }
    const patch = {
      appearance,
      terminal: { fontSize: 14, ctrlCopyPaste: true },
    }
    const appearances = []
    const unsubscribeAppearance = settings.onAppearanceChange(() => {
      appearances.push(settings.snapshot().appearance.sidebarHidden)
    })
    assert.equal((await invoke({ action: 'patch', patch })).data.terminal.fontSize, 14)
    assert.deepEqual(appearances, [['usage']])
    unsubscribeAppearance()
    const written = await readFile(file, 'utf8')
    assert(!written.includes(canary))
    const restored = new LiveSettings(profile, 'en')
    await restored.load()
    const {
      revision: restoredRev,
      notificationBadge: restoredBadge,
      ...restoredSnap
    } = await restored.handle(0, 1, get)
    const {
      revision: liveRev,
      notificationBadge: liveBadge,
      ...liveSnap
    } = (await invoke(get)).data
    assert.equal(restoredRev, 0)
    assert(liveRev > 0)
    assert.equal(restoredBadge, 0)
    assert.equal(liveBadge, 3)
    assert(!Object.hasOwn(JSON.parse(written), 'notificationBadge'))
    assert.deepEqual(restoredSnap, liveSnap)
    for (const [key, expected] of Object.entries(appearance)) {
      assert.deepEqual(restoredSnap.appearance[key], expected, key)
    }
    rejectHost = true
    const failed = await invoke({ action: 'patch', patch: { git: { backgroundFetch: true } } })
    assert.equal(failed.error, 'request_failed')
    assert.equal((await invoke(get)).data.git.backgroundFetch, false)
    assert.equal(await readFile(file, 'utf8'), written)
    const today = (await invoke({ action: 'today' })).data
    assert.equal(today.total, 5432)
    assert.deepEqual(today.logs, [
      { agentId: 'codex', rows: 10, failed: true, found: true, first: 100, syncedAt: 200 },
    ])
    assert(!JSON.stringify(today).includes(canary))
    {
      const reimport = { action: 'reimport', agentId: 'codex', confirm: true }
      for (const request of [
        { action: 'reimport', agentId: 'codex' },
        { ...reimport, confirm: false },
        { ...reimport, agentId: 'claude-code' },
        { ...reimport, location: 'untrusted' },
      ])
        assert.equal((await invoke(request)).error, 'invalid_request')
      usageLog.found = false
      assert.equal((await invoke(reimport)).error, 'invalid_request')
      usageLog.found = true
      usageLog.sharedWith = 'claude-code'
      assert.equal((await invoke(reimport)).error, 'invalid_request')
      delete usageLog.sharedWith
      usageStatus.scanning = { bytes: 200, doneBytes: 30, files: 10, private: canary }
      assert.deepEqual((await invoke({ action: 'today' })).data.progress, { bytes: 200, done: 30 })
      assert.equal((await invoke(reimport)).error, 'invalid_request')
      usageStatus.scanning = null
      usageStatus.fromComputer = false
      assert.equal((await invoke(reimport)).error, 'invalid_request')
      usageStatus.fromComputer = true
      assert(!calls.some(([method]) => method === 'usage.reimport'))
      assert.deepEqual((await invoke(reimport)).data, { reimported: true })
      assert.deepEqual(
        calls.filter(([method]) => method === 'usage.reimport'),
        [['usage.reimport', { agentId: 'codex' }]],
      )
    }
    assert.equal((await invoke({ action: 'sync' })).error, 'request_failed')
    assert.equal((await invoke({ action: 'clearRecord' })).error, 'invalid_request')
    assert(!calls.some(([method]) => method === 'usage.clearRecord'))
    assert.deepEqual((await invoke({ action: 'clearRecord', confirm: true })).data, {
      cleared: true,
    })
    client.receive({ type: 'usage.changed' })
    assert(
      frames.some((f) => f.service === 'settings' && f.token === 0 && f.data.event === 'usage'),
    )
    frames.length = 0
    const protectedFile = join(profile, 'unrelated')
    await writeFile(protectedFile, 'untouched')
    await link(protectedFile, file + '.tmp')
    assert.equal((await invoke({ action: 'patch', patch })).error, 'request_failed')
    assert.equal(await readFile(protectedFile, 'utf8'), 'untouched')
    await rm(file + '.tmp')
    await rm(file)
    await mkdir(file)
    const failedWrite = await invoke({ action: 'patch', patch: { usage: { fromComputer: false } } })
    assert.equal(failedWrite.error, 'request_failed')
    assert.equal(applied.at(-1).usage.fromComputer, true)
    assert.equal((await invoke(get)).data.usage.fromComputer, true)
    await rm(file, { recursive: true, force: true })
    rejectHost = false
    const patchedAgentsPrefs = await invoke({
      action: 'patch',
      patch: {
        general: {
          defaultAgent: 'codex',
          localizeUpstreamTitles: true,
          sessionTitleConstraints: 'Always zh-CN',
          autoSwitchAccountOnLimit: true,
          autoArchiveFinishedSessions: false,
          lightModel: { mode: 'session' },
          thinkingTranslationModel: { mode: 'follow' },
        },
        idleSessions: { release: 'custom', outOfView: 15, inView: 60, limit: 3, compact: true },
        startedSessions: { working: 4, reports: 12, unarchived: null },
      },
    })
    assert.equal(patchedAgentsPrefs.data.general.defaultAgent, 'codex')
    assert.equal(patchedAgentsPrefs.data.general.localizeUpstreamTitles, true)
    assert.equal(patchedAgentsPrefs.data.general.sessionTitleConstraints, 'Always zh-CN')
    assert.equal(patchedAgentsPrefs.data.general.autoSwitchAccountOnLimit, true)
    assert.equal(patchedAgentsPrefs.data.general.autoArchiveFinishedSessions, false)
    assert.deepEqual(patchedAgentsPrefs.data.idleSessions, {
      release: 'custom',
      outOfView: 15,
      compact: true,
      compactMinPercent: 50,
      compactLeadMinutes: 5,
      compactShortCache: false,
      inView: 60,
      limit: 3,
    })
    assert.deepEqual(patchedAgentsPrefs.data.startedSessions, {
      working: 4,
      reports: 12,
      unarchived: null,
    })
    const overview = (await invoke({ action: 'agentsOverview' })).data
    assert.deepEqual(overview.agents, [])
    assert.equal(overview.idleRelease.memory, 'plenty')
    assert.equal(overview.environment.source, 'login-shell')
    assert.equal(overview.environment.nodeVersion, 'v22.12.0')
    assert.equal(overview.environment.npmAvailable, true)
    assert.equal('shell' in overview.environment, false)
    assert.equal('npmPath' in overview.environment, false)
    assert.equal(overview.maxPinnedModels, 8)
    assert.deepEqual((await invoke({ action: 'agentCommands' })).data, {
      commands: [{ name: 'review', description: 'Review' }],
    })
    assert.equal(
      (await invoke({ action: 'agentCommands', file: canary })).error,
      'unexpected_field',
    )
    assert.equal(
      (await invoke({ action: 'agentShowCommand', name: '../review' })).error,
      'invalid_request',
    )
    assert.equal(
      (await invoke({ action: 'agentShowCommand', name: 'plugin-only' })).error,
      'not_found',
    )

    // Populate mock agents + options to verify CLI check, environment reload,
    // update status, pinned models, and auto-compact with readback and capability errors.
    mockAgents = [
      {
        id: 'claude-code',
        name: 'Claude Code',
        harnessId: 'claude-code',
        harnessName: 'Claude Code',
        isDefault: true,
        registered: true,
        hidden: false,
        disabled: false,
        apiKey: { set: false, providers: false },
        state: 'available',
        version: '2.1.12',
        package: null,
        signIn: 'signed-in',
        authMethods: [],
        canLogout: true,
        account: { kind: 'account', label: 'Claude Max', email: 'dev@example.com' },
        limits: [],
        detail: null,
        installUrl: null,
        progress: [],
        launchCommand: `claude --secret ${canary}`,
        binaryOverride: null,
        binaryCommand: 'claude',
        update: null,
        updateCheckedAt: null,
        updateSkipped: false,
        task: null,
        installMethods: [],
        cli: {
          command: 'claude',
          installed: {
            path: `/secret/${canary}/claude`,
            version: '2.1.12',
            variable: null,
            problem: null,
          },
          method: 'npm',
          update: null,
          checkable: true,
          newerVersion: null,
        },
        configDir: null,
        kettuServer: { runs: true, active: true },
        capabilities: {
          loadSession: true,
          listSessions: true,
          resumeSession: true,
          closeSession: true,
          deleteSession: true,
          forkSession: true,
          forkAtMessage: false,
          steering: true,
          reports: true,
          context: true,
          liveContext: true,
          account: true,
          mcpHttp: true,
          prompt: null,
        },
      },
      {
        id: 'antigravity',
        name: 'Google Antigravity',
        harnessId: 'antigravity',
        harnessName: 'Google Antigravity',
        isDefault: true,
        registered: true,
        hidden: false,
        disabled: false,
        apiKey: null,
        state: 'ready',
        version: '1.6.2',
        package: null,
        signIn: 'signed-in',
        authMethods: [],
        canLogout: false,
        account: null,
        limits: [],
        detail: null,
        installUrl: null,
        progress: [],
        launchCommand: 'agy acp',
        binaryOverride: null,
        binaryCommand: 'agy',
        update: null,
        updateCheckedAt: null,
        updateSkipped: false,
        task: null,
        installMethods: [],
        cli: null,
        configDir: null,
        kettuServer: { runs: true, active: true },
        capabilities: {
          loadSession: true,
          listSessions: true,
          resumeSession: true,
          closeSession: true,
          deleteSession: true,
          forkSession: true,
          forkAtMessage: false,
          steering: true,
          reports: false,
          context: false,
          liveContext: false,
          account: false,
          mcpHttp: true,
          prompt: null,
        },
      },
    ]
    mockOptions = [
      {
        agentId: 'claude-code',
        config: [
          {
            id: 'model',
            name: 'Model',
            type: 'select',
            category: 'model',
            currentValue: 'claude-sonnet-4-6',
            options: [
              { value: 'claude-sonnet-4-6', name: 'Claude Sonnet 4.6' },
              { value: 'claude-opus-4-6', name: 'Claude Opus 4.6' },
              { value: 'claude-haiku-4-5', name: 'Claude Haiku 4.5' },
            ],
          },
        ],
        levels: {},
        remembered: {},
        observedAt: 1_700_000_000_000,
        pinned: ['claude-sonnet-4-6'],
      },
    ]

    const roleQuery = { action: 'agentPage', op: 'roleModels', roles: [] }
    assert.equal((await invoke({ ...roleQuery, path: canary })).error, 'unexpected_field')
    assert.equal(
      (await invoke({ action: 'agentPage', op: 'dsh', agentId: 'codex' })).error,
      'invalid_request',
    )
    assert.equal(
      (await invoke({ action: 'agentRemove', agentId: 'codex', permanent: true })).error,
      'invalid_request',
    )

    // Re-detect single agent and all agents, reload environment, and check updates (never install/upgrade).
    const checkedOne = await invoke({ action: 'agentCheck', agentId: 'claude-code' })
    assert.equal(checkedOne.error, undefined)
    assert.equal(checkedOne.data.agents[0].version, '2.1.20')
    assert.equal(checkedOne.data.agents[0].cliCommand, 'claude')
    assert.equal(checkedOne.data.agents[0].cliFound, true)
    assert.equal(checkedOne.data.agents[0].takesAutoCompact, true)
    assert.deepEqual(checkedOne.data.agents[0].pinnedModels, ['claude-sonnet-4-6'])
    assert.equal(checkedOne.data.agents[0].canBeLightTask, false)
    assert.deepEqual(checkedOne.data.agents[0].proxy, { mode: 'follow' })
    const agentProxy = (proxy, agentId = 'claude-code') =>
      invoke({ action: 'agentSetProxy', agentId, proxy })
    const endpoint = 'http://agent.invalid:8123'
    const auth = 'http://test:' + canary + '@agent.invalid:8123'
    const rawProxy = { mode: 'custom', url: endpoint, noProxy: 'localhost' }
    assert.equal(
      (await agentProxy({ ...rawProxy, applyToBrowser: true })).error,
      'unexpected_field',
    )
    assert.equal((await agentProxy({ ...rawProxy, keepUrl: true })).error, 'invalid_request')
    assert.equal((await agentProxy({ mode: 'environment' })).error, 'invalid_request')
    assert.equal(
      (await agentProxy({ ...rawProxy, url: 'socks5://test:pass@agent.invalid' })).error,
      'invalid_request',
    )
    const privateAgentProxy = await agentProxy({ ...rawProxy, url: auth })
    if (process.platform !== 'win32') {
      assert.equal(privateAgentProxy.error, 'operation_restricted')
      assert.equal((await agentProxy(rawProxy)).error, undefined)
    } else {
      assert.equal(privateAgentProxy.error, undefined)
      assert.deepEqual(privateAgentProxy.data.agents[0].proxy, { ...rawProxy, authenticated: true })
      assert(!JSON.stringify(privateAgentProxy).includes(canary))
    }
    const retained = { ...rawProxy, keepUrl: true, noProxy: '.internal' }
    assert.equal(
      (await agentProxy({ ...retained, url: 'http://elsewhere.invalid' })).error,
      'invalid_request',
    )
    assert.equal((await agentProxy(retained, 'antigravity')).error, 'invalid_request')
    assert.equal((await agentProxy(retained)).data.agents[0].proxy.noProxy, '.internal')
    const chosen = process.platform === 'win32' ? auth : endpoint
    assert.equal(applied.at(-1).agentProxies['claude-code'].url, chosen)
    assert.equal((await invoke(get)).data.agentProxies, undefined)
    assert(!(await readFile(file, 'utf8')).includes(canary))
    const restoredAgentProxy = new LiveSettings(profile, 'en')
    await restoredAgentProxy.load()
    await restoredAgentProxy.bind(async () => {})
    assert.deepEqual((await restoredAgentProxy.readTrustedSnapshot()).agentProxies['claude-code'], {
      ...rawProxy,
      url: chosen,
      noProxy: '.internal',
    })
    assert.deepEqual((await agentProxy({ mode: 'direct' })).data.agents[0].proxy, {
      mode: 'direct',
    })
    assert.deepEqual((await agentProxy({ mode: 'follow' })).data.agents[0].proxy, {
      mode: 'follow',
    })
    assert.equal(applied.at(-1).agentProxies['claude-code'], undefined)
    const sourceOptions = await invoke({ action: 'agentAddSources' })
    assert.equal(sourceOptions.error, undefined)
    assert(Array.isArray(sourceOptions.data))
    assert(!JSON.stringify(sourceOptions).includes(canary))
    const vendor = {
      ...mockAgents[0],
      id: 'glm',
      harnessId: 'glm',
      name: 'GLM Agent',
      harnessName: 'GLM Agent',
      apiKey: { set: false, providers: false },
      account: null,
    }
    mockAgents.push(vendor)
    const changeKey = { action: 'agentApiKey', agentId: 'glm', op: 'set', confirmed: true }
    assert.equal(
      (await invoke({ ...changeKey, key: canary, agentId: 'codex' })).error,
      'agent_unavailable',
    )
    const claude = await invoke({ ...changeKey, key: canary, agentId: 'claude-code' })
    assert.equal(claude.data.agents.find((a) => a.id === 'claude-code').apiKeySet, true)
    assert(!JSON.stringify(claude).includes(canary))
    const claudeClear = await invoke({ ...changeKey, op: 'clear', agentId: 'claude-code' })
    assert.equal(claudeClear.data.agents.find((a) => a.id === 'claude-code').apiKeySet, false)
    const keyResponse = await invoke({ ...changeKey, key: canary })
    assert.equal(keyResponse.data.agents.find((a) => a.id === 'glm').apiKeySet, true)
    assert(!JSON.stringify(keyResponse).includes(canary))
    assert(!(await readFile(file, 'utf8')).includes(canary))
    const cleared = await invoke({ ...changeKey, op: 'clear' })
    assert.equal(cleared.data.agents.find((a) => a.id === 'glm').apiKeySet, false)
    mockAgents.pop()
    const google = checkedOne.data.agents.find((a) => a.id === 'antigravity').googleSignIn
    const requestGoogle = (op, extra = {}) =>
      invoke({
        action: 'agentGoogleLogin',
        agentId: 'antigravity',
        flow: 81,
        op,
        ...extra,
      })
    assert.equal(
      (await requestGoogle('start', { key: google.key, confirmed: false })).error,
      'invalid_request',
    )
    const googleStart = await requestGoogle('start', { key: google.key, confirmed: true })
    assert.deepEqual(googleStart.data, { origin: 'https://accounts.google.com' })
    assert.equal((await requestGoogle('finish', { code: 'abc\nxyz' })).error, 'invalid_request')
    const googleFinish = await requestGoogle('finish', { code: 'dummy-callback' })
    assert.equal(googleFinish.error, undefined)
    assert(!JSON.stringify(googleFinish).includes(canary))
    assert.equal(
      (await requestGoogle('finish', { code: 'dummy-callback' })).error,
      'operation_restricted',
    )

    // The list of agents able to remove temporary sessions is authoritative.
    // Cached labels are safe to read on load. First discovery needs an open menu.
    const light = (read) => invoke({ action: 'agentLightModels', read })
    assert.deepEqual((await light(true)).data, [])
    assert.equal(
      (await invoke({ action: 'agentLightModels', read: 'true' })).error,
      'invalid_request',
    )
    const originalOptions = mockOptions
    const originalAgents = mockAgents
    const codex = { ...mockAgents[0], id: 'codex', harnessId: 'codex', name: 'Codex' }
    mockAgents = [...mockAgents, codex]
    lightAgents = [{ agentId: 'codex' }, { agentId: 'claude-code' }, { agentId: 'antigravity' }]
    const choices = Array.from({ length: 14 }, (_, index) => ({
      value: 'model-' + index,
      name: 'Model ' + index,
      group: 'Official',
    }))
    mockOptions = ['claude-code', 'codex'].map((agentId) => ({
      agentId,
      provisional: agentId === 'codex',
      config: [
        {
          id: 'model',
          type: 'select',
          category: 'model',
          choices: [
            ...choices,
            { value: 'hidden', name: 'Hidden', shownAs: 'alias' },
            { value: 'kettu_partial', name: 'Internal' },
            { value: 'kettu-provider:forged/test', name: 'Forged' },
          ],
        },
      ],
    }))
    modelBindings = { codex: { officialDisabled: true, bindings: [{ providerId: 'relay' }] } }
    modelProviders = [
      {
        id: 'relay',
        name: 'Relay',
        endpoints: { responses: 'https://example.invalid/' + canary },
        models: [
          { id: 'api/model', name: 'API model', enabled: true, private: canary },
          { id: 'off', enabled: false },
          { id: 'missing', enabled: true, missingUpstream: true },
        ],
      },
    ]
    const cached = (await light(false)).data
    assert.deepEqual(
      cached.map((a) => a.id),
      ['codex', 'claude-code', 'antigravity'],
    )
    assert.equal(cached[1].models.length, 14)
    assert.equal(cached[1].models.at(-1).id, 'model-13')
    assert.deepEqual(cached[0].models, [
      { id: 'kettu-provider:relay/api/model', name: 'API model', group: 'Relay', provider: true },
    ])
    assert(!JSON.stringify(cached).includes(canary))
    assert(!calls.some(([m]) => m === 'agents.readFirstOptions'))
    const readModels = (await light(true)).data
    assert.equal(readModels[2].failed, true)
    assert.deepEqual(
      calls.filter(([m]) => m === 'agents.readFirstOptions'),
      [['agents.readFirstOptions', { agentId: 'antigravity' }]],
    )
    mockAgents = originalAgents
    mockOptions = originalOptions
    modelProviders = []
    modelBindings = {}
    lightAgents = []

    // Only an advertised, current login is selectable. Authentication commands
    // and internal method IDs are never serialized to the GPUI client.
    const loginStatus = mockAgents.find((a) => a.id === 'claude-code')
    loginStatus.authMethods = [
      { type: 'agent', id: canary, name: 'Sign in with browser' },
      { type: 'terminal', id: 'cli', name: 'Terminal', command: 'claude login --folder ' + canary },
      {
        type: 'env',
        id: 'env',
        name: 'API key',
        envVars: [{ name: 'ANTHROPIC_API_KEY', optional: false, set: true, value: canary }],
      },
    ]
    const methods = (await invoke({ action: 'agentsOverview' })).data.agents[0].signInMethods
    assert.deepEqual(
      methods.map((m) => m.kind),
      ['agent', 'terminal', 'env'],
    )
    assert(!JSON.stringify(methods).includes(canary))
    assert.deepEqual(methods[2].variables, [
      { name: 'ANTHROPIC_API_KEY', optional: false, set: true },
    ])
    const login = {
      action: 'agentAuthenticate',
      agentId: 'claude-code',
      key: methods[0].key,
      confirmed: true,
    }
    assert.equal((await invoke({ ...login, confirmed: false })).error, 'invalid_request')
    assert.equal((await invoke({ ...login, command: 'echo forged' })).error, 'invalid_request')
    assert.equal((await invoke({ ...login, key: methods[1].key })).error, 'operation_restricted')
    assert.equal((await invoke(login)).error, undefined)
    assert.deepEqual(
      calls.filter(([method]) => method === 'agents.authenticate'),
      [['agents.authenticate', { agentId: 'claude-code', methodId: canary }]],
    )
    loginStatus.authMethods = []
    assert.equal((await invoke(login)).error, 'operation_restricted')
    loginStatus.sharesSignIn = true
    const logout = { action: 'agentLogout', agentId: 'claude-code', confirmed: false }
    assert.equal((await invoke(logout)).error, 'operation_restricted')
    assert(!calls.some(([method]) => method === 'agents.logout'))
    assert.equal((await invoke({ ...logout, confirmed: true })).error, undefined)
    loginStatus.sharesSignIn = false

    assert.equal(
      (await invoke({ action: 'agentCheck', agentId: 'fake-agent' })).error,
      'invalid_request',
    )
    const checkedAll = await invoke({ action: 'agentCheck' })
    assert.equal(checkedAll.error, undefined)

    const reloadedEnv = await invoke({ action: 'agentReloadEnvironment' })
    assert.equal(reloadedEnv.error, undefined)
    assert.equal(reloadedEnv.data.environment.resolvedAt, 1_700_000_123_000)

    const updatesChecked = await invoke({ action: 'agentCheckUpdates' })
    assert.equal(updatesChecked.error, undefined)
    assert.equal(updatesChecked.data.agents[0].updateAvailable, true)
    assert.equal(updatesChecked.data.agents[0].updateVersion, '2.2.0')
    assert.equal(updatesChecked.data.agents[0].updateCheckedAt, 1_700_000_200_000)
    assert(
      !calls.some(
        ([m]) => m === 'agents.update' || m === 'agents.updateCli' || m === 'agents.install',
      ),
    )

    checkUpdatesError = makePortError('agent_unavailable')
    assert.equal((await invoke({ action: 'agentCheckUpdates' })).error, 'agent_unavailable')
    checkUpdatesError = makePortError('unknown_method')
    assert.equal((await invoke({ action: 'agentCheckUpdates' })).error, 'unsupported_op')
    checkUpdatesError = null

    // Pinned models: persist + readback, limit enforcement, readback failure, and unsupported host.
    const maxPinned = Array.from({ length: 8 }, (_, i) => 'm' + (i + 1))
    const filled = await invoke({
      action: 'agentSetPinnedModels',
      agentId: 'claude-code',
      models: maxPinned,
    })
    assert.deepEqual(filled.data.agents[0].pinnedModels, maxPinned)
    const pinnedRes = await invoke({
      action: 'agentSetPinnedModels',
      agentId: 'claude-code',
      models: ['claude-opus-4-6', 'claude-sonnet-4-6'],
    })
    assert.equal(pinnedRes.error, undefined)
    assert.deepEqual(pinnedRes.data.agents[0].pinnedModels, [
      'claude-opus-4-6',
      'claude-sonnet-4-6',
    ])
    assert.equal(
      (
        await invoke({
          action: 'agentSetPinnedModels',
          agentId: 'claude-code',
          models: ['m1', 'm2', 'm3', 'm4', 'm5', 'm6', 'm7', 'm8', 'm9'],
        })
      ).error,
      'conflict',
    )
    assert.equal(
      (
        await invoke({
          action: 'agentSetPinnedModels',
          agentId: 'claude-code',
          models: [' bad '],
        })
      ).error,
      'invalid_request',
    )
    optionsReadError = new Error(canary)
    assert.equal(
      (
        await invoke({
          action: 'agentSetPinnedModels',
          agentId: 'claude-code',
          models: ['claude-sonnet-4-6'],
        })
      ).error,
      'request_failed',
    )
    optionsReadError = null
    setPinnedError = makePortError('unknown_method')
    assert.equal(
      (
        await invoke({
          action: 'agentSetPinnedModels',
          agentId: 'claude-code',
          models: ['claude-sonnet-4-6'],
        })
      ).error,
      'unsupported_op',
    )
    setPinnedError = null

    // Auto-compact: unsupported harness vs ready read + write readback + validation + host errors.
    const unsupportedCompact = await invoke({
      action: 'agentAutoCompact',
      agentId: 'antigravity',
    })
    assert.deepEqual(unsupportedCompact.data, { agentId: 'antigravity', status: 'unsupported' })
    assert.equal(
      (
        await invoke({
          action: 'agentSetAutoCompact',
          agentId: 'antigravity',
          model: null,
          value: 200_000,
        })
      ).error,
      'unsupported_op',
    )

    const compactRead = await invoke({ action: 'agentAutoCompact', agentId: 'claude-code' })
    assert.equal(compactRead.data.status, 'ready')
    assert.equal(compactRead.data.unit, 'window')
    assert.equal(compactRead.data.all, 200_000)
    assert.equal('file' in compactRead.data, false)
    assert.equal(compactRead.data.models.length, 2)

    const compactSaved = await invoke({
      action: 'agentSetAutoCompact',
      agentId: 'claude-code',
      model: 'claude-opus-4-6',
      value: 300_000,
    })
    assert.equal(compactSaved.error, undefined)
    assert.equal(compactSaved.data.models.find((m) => m.model === 'claude-opus-4-6').value, 300_000)
    assert.equal(
      (
        await invoke({
          action: 'agentSetAutoCompact',
          agentId: 'claude-code',
          model: null,
          value: 5,
        })
      ).error,
      'invalid_request',
    )
    assert.equal(
      (
        await invoke({
          action: 'agentSetAutoCompact',
          agentId: 'codex',
          model: 'gpt-5',
          value: 200_000,
        })
      ).error,
      'invalid_request',
    )

    autoCompactReadError = makePortError('unknown_method')
    assert.deepEqual((await invoke({ action: 'agentAutoCompact', agentId: 'claude-code' })).data, {
      agentId: 'claude-code',
      status: 'unsupported',
    })
    autoCompactReadError = new Error(canary)
    assert.equal(
      (await invoke({ action: 'agentAutoCompact', agentId: 'claude-code' })).error,
      'request_failed',
    )
    autoCompactReadError = null
    autoCompactWriteError = makePortError('unsupported')
    assert.equal(
      (
        await invoke({
          action: 'agentSetAutoCompact',
          agentId: 'claude-code',
          model: null,
          value: 256_000,
        })
      ).error,
      'unsupported_op',
    )
    autoCompactWriteError = null

    client.receive({
      type: 'agent.options',
      options: mockOptions[0],
    })
    assert(
      frames.some((f) => f.service === 'settings' && f.token === 0 && f.data.event === 'agents'),
    )
    frames.length = 0

    const toggled = await invoke({ action: 'agentToggle', agentId: 'codex', enabled: false })
    assert.equal(toggled.error, undefined)
    assert.deepEqual(applied.at(-1).disabledAgents, ['codex'])
    const startModeRes = await invoke({
      action: 'agentStartMode',
      agentId: 'codex',
      mode: 'read-only',
    })
    assert.equal(startModeRes.error, undefined)
    assert.equal(applied.at(-1).startModes.codex, 'read-only')

    // W13: Kettu-managed install & update confirmation, drift/busy rejection, skip/unskip & cancelTask.
    mockAgents.push({
      id: 'codex',
      name: 'Codex',
      harnessId: 'codex',
      harnessName: 'Codex',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      apiKey: null,
      state: 'not-installed',
      version: null,
      package: { name: '@kettu/adapter-codex', version: '1.4.0', installed: false },
      signIn: 'unknown',
      authMethods: [],
      canLogout: false,
      account: null,
      limits: [],
      detail: null,
      installUrl: null,
      progress: [],
      launchCommand: `codex ${canary}`,
      binaryOverride: null,
      binaryCommand: 'codex',
      update: null,
      updateCheckedAt: null,
      updateSkipped: false,
      task: null,
      installMethods: [],
      cli: null,
      configDir: null,
      kettuServer: { runs: true, active: null },
      capabilities: {
        loadSession: true,
        listSessions: true,
        resumeSession: true,
        closeSession: true,
        deleteSession: true,
        forkSession: true,
        forkAtMessage: false,
        steering: true,
        reports: false,
        context: false,
        liveContext: false,
        account: false,
        mcpHttp: true,
        prompt: null,
      },
    })

    // Unregistered default harnesses still appear in the install catalog, but not in the
    // agent list. Never expose a launch command or arguments from a user's path override.
    const unregistered = mockAgents.at(-1)
    unregistered.registered = false
    unregistered.program = { command: 'codex --token=' + canary }
    const catalog = (await invoke({ action: 'agentsOverview' })).data
    assert(!catalog.agents.some((agent) => agent.id === 'codex'))
    const missingHarness = catalog.harnesses.find((item) => item.id === 'codex')
    assert.equal(missingHarness.installed, false)
    assert.equal(missingHarness.command, null)
    assert.equal(missingHarness.canInstall, false)
    assert.equal(
      (await invoke({ action: 'harnessUninstall', agentId: 'codex', removeProgram: true })).error,
      'invalid_request',
    )
    assert.equal(
      (await invoke({ action: 'harnessUpdateCli', agentId: 'codex', confirmed: true })).error,
      'conflict',
    )
    assert.equal(
      (await invoke({ action: 'harnessAutoUpdate', agentId: 'codex', enabled: false })).error,
      'unsupported_op',
    )
    assert.equal(
      (await invoke({ action: 'harnessReinstall', agentId: 'codex', confirmed: true })).error,
      'conflict',
    )
    unregistered.registered = true
    delete unregistered.program
    // Disabled agents are not eligible for install until re-enabled.
    const disabledOffer = await invoke({ action: 'agentInstallOffer', agentId: 'codex' })
    assert.equal(disabledOffer.error, undefined)
    assert.equal(disabledOffer.data.eligible, false)
    await invoke({ action: 'agentToggle', agentId: 'codex', enabled: true })

    const offerRes = await invoke({ action: 'agentInstallOffer', agentId: 'codex' })
    assert.equal(offerRes.error, undefined)
    assert.equal(offerRes.data.eligible, true)
    assert.equal(offerRes.data.routes.length, 2)
    assert.equal(offerRes.data.routes[0].id, 'copy')
    assert.equal(offerRes.data.routes[0].managedByKettu, true)
    assert.equal(offerRes.data.routes[1].id, 'npm')
    assert(!offerRes.data.routes.some((r) => r.id === 'script'))
    assert(!('command' in offerRes.data.routes[0]))
    assert(!('folder' in offerRes.data.routes[0]))
    const copyFp = offerRes.data.routes[0].fingerprint

    // Reject unconfirmed, script route, custom args, busy, and version drift.
    assert.equal(
      (
        await invoke({
          action: 'agentInstall',
          agentId: 'codex',
          routeId: 'copy',
          fingerprint: copyFp,
          confirmed: false,
        })
      ).error,
      'invalid_request',
    )
    assert.equal(
      (
        await invoke({
          action: 'agentInstall',
          agentId: 'codex',
          routeId: 'script',
          fingerprint: copyFp,
          confirmed: true,
        })
      ).error,
      'invalid_request',
    )
    assert.equal(
      (
        await invoke({
          action: 'agentInstall',
          agentId: 'codex',
          routeId: 'copy',
          fingerprint: copyFp,
          confirmed: true,
          extraArg: canary,
        })
      ).error,
      'invalid_request',
    )
    // Version drift between offer and confirm must reject with conflict.
    installOfferVersion = '1.4.1'
    assert.equal(
      (
        await invoke({
          action: 'agentInstall',
          agentId: 'codex',
          routeId: 'copy',
          fingerprint: copyFp,
          confirmed: true,
        })
      ).error,
      'conflict',
    )
    const freshOffer = (await invoke({ action: 'agentInstallOffer', agentId: 'codex' })).data
    const freshFp = freshOffer.routes[0].fingerprint

    // Busy task must reject install with session_busy, and cancelTask clears it.
    mockAgents = mockAgents.map((a) =>
      a.id === 'codex'
        ? {
            ...a,
            task: {
              kind: 'install',
              state: 'running',
              command: `npm i ${canary}`,
              method: 'npm',
              progress: [`log ${canary}`],
              error: null,
            },
          }
        : a,
    )
    assert.equal(
      (
        await invoke({
          action: 'agentInstall',
          agentId: 'codex',
          routeId: 'copy',
          fingerprint: freshFp,
          confirmed: true,
        })
      ).error,
      'session_busy',
    )
    // agentCancelTask rejects malformed params and verifies real host state & kind.
    assert.equal(
      (await invoke({ action: 'agentCancelTask', agentId: 'codex' })).error,
      'invalid_request',
    )
    const cancelCountBefore = calls.filter(([m]) => m === 'agents.cancelTask').length
    const mismatchDismiss = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'failed',
      expectedKind: 'install',
    })
    assert.equal(mismatchDismiss.data.status, 'mismatch')
    const mismatchKind = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'update',
    })
    assert.equal(mismatchKind.data.status, 'mismatch')
    assert.equal(calls.filter(([m]) => m === 'agents.cancelTask').length, cancelCountBefore)

    const cancelledRes = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'install',
    })
    assert.equal(cancelledRes.error, undefined)
    assert.equal(cancelledRes.data.status, 'cancelled')
    assert.equal(cancelledRes.data.overview.agents.find((a) => a.id === 'codex').taskState, null)

    // Already-ended task returns already_ended without calling agents.cancelTask.
    const cancelCountAfterRunning = calls.filter(([m]) => m === 'agents.cancelTask').length
    const alreadyEnded = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'install',
    })
    assert.equal(alreadyEnded.data.status, 'already_ended')
    assert.equal(calls.filter(([m]) => m === 'agents.cancelTask').length, cancelCountAfterRunning)

    // Concurrent in-flight install on dedicated lane does NOT block agentsOverview or cancelTask,
    // and aborted install (which resolves cleanly in agents.ts) reports 'cancelled', never 'succeeded'.
    installGate = Promise.withResolvers()
    installNextOutcome = 'succeeded'
    const runTok = send({
      action: 'agentInstall',
      agentId: 'codex',
      routeId: 'copy',
      fingerprint: freshFp,
      confirmed: true,
    })
    await setImmediate()
    await setImmediate()
    const ovTok = send({ action: 'agentsOverview' })
    await setImmediate()
    await setImmediate()
    const ovFrame = frames.find((f) => f.token === ovTok)
    assert(ovFrame, 'agentsOverview must not be blocked by in-flight agentInstall')
    assert.equal(ovFrame.data.agents.find((a) => a.id === 'codex').taskState, 'running')
    frames.splice(frames.indexOf(ovFrame), 1)

    const liveCancelTok = send({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'install',
    })
    await client.drain()
    installGate = null
    const liveCancelFrame = frames.find((f) => f.token === liveCancelTok)
    const runFrame = frames.find((f) => f.token === runTok)
    assert.equal(liveCancelFrame.data.status, 'cancelled')
    assert.equal(runFrame.data.outcome, 'cancelled')
    frames.length = 0

    // Cancel arriving during precheck (before host started task) returns not_started and skips agents.install.
    const installCallsBeforePre = calls.filter(([m]) => m === 'agents.install').length
    installOfferGate = Promise.withResolvers()
    const preRunTok = send({
      action: 'agentInstall',
      agentId: 'codex',
      routeId: 'copy',
      fingerprint: freshFp,
      confirmed: true,
    })
    await setImmediate()
    await setImmediate()
    const preCancelTok = send({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'install',
    })
    await setImmediate()
    await setImmediate()
    const preCancelFrame = frames.find((f) => f.token === preCancelTok)
    assert.equal(preCancelFrame.data.status, 'not_started')
    installOfferGate.resolve()
    await client.drain()
    installOfferGate = null
    const preRunFrame = frames.find((f) => f.token === preRunTok)
    assert.equal(preRunFrame.data.outcome, 'cancelled')
    assert.equal(calls.filter(([m]) => m === 'agents.install').length, installCallsBeforePre)
    frames.length = 0

    // Missing post-readback agent (updated === undefined) MUST report 'failed', never 'succeeded'.
    const savedCodex = structuredClone(mockAgents.find((a) => a.id === 'codex'))
    installNextOutcome = 'vanished'
    const vanishedInstall = await invoke({
      action: 'agentInstall',
      agentId: 'codex',
      routeId: 'copy',
      fingerprint: freshFp,
      confirmed: true,
    })
    assert.equal(vanishedInstall.error, undefined)
    assert.equal(vanishedInstall.data.outcome, 'failed')
    mockAgents.push(savedCodex)

    // Failed install readback surfaces outcome 'failed' without leaking raw task error,
    // and running-cancel does NOT clear failed state; only failed-dismiss returns 'cleared'.
    installNextOutcome = 'failed'
    const failedInstall = await invoke({
      action: 'agentInstall',
      agentId: 'codex',
      routeId: 'copy',
      fingerprint: freshFp,
      confirmed: true,
    })
    assert.equal(failedInstall.error, undefined)
    assert.equal(failedInstall.data.outcome, 'failed')
    assert.equal(
      failedInstall.data.overview.agents.find((a) => a.id === 'codex').taskHasError,
      true,
    )
    const cancelFailedAsRunning = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'running',
      expectedKind: 'install',
    })
    assert.equal(cancelFailedAsRunning.data.status, 'already_ended')
    assert.equal(
      cancelFailedAsRunning.data.overview.agents.find((a) => a.id === 'codex').taskHasError,
      true,
    )
    const clearedFailed = await invoke({
      action: 'agentCancelTask',
      agentId: 'codex',
      expectedState: 'failed',
      expectedKind: 'install',
    })
    assert.equal(clearedFailed.data.status, 'cleared')
    assert.equal(clearedFailed.data.overview.agents.find((a) => a.id === 'codex').taskState, null)

    // Successful install readback confirms installed state and passes no method for 'copy'.
    installNextOutcome = 'succeeded'
    const okInstall = await invoke({
      action: 'agentInstall',
      agentId: 'codex',
      routeId: 'copy',
      fingerprint: freshFp,
      confirmed: true,
    })
    assert.equal(okInstall.error, undefined)
    assert.equal(okInstall.data.outcome, 'succeeded')
    assert.equal(okInstall.data.overview.agents.find((a) => a.id === 'codex').canInstall, false)
    assert.deepEqual(calls.filter(([m]) => m === 'agents.install').at(-1)[1], { agentId: 'codex' })

    // Kettu-managed update plan, skip/unskip, drift rejection, and confirmed update with readback.
    mockAgents = mockAgents.map((a) =>
      a.id === 'codex'
        ? {
            ...a,
            update: { adapterVersion: '1.5.0', cliVersion: '1.5.0' },
            automatic: { on: false, moved: null, back: false, follows: 'kettu' },
          }
        : a,
    )
    const planRes = await invoke({ action: 'agentUpdatePlan', agentId: 'codex' })
    assert.equal(planRes.error, undefined)
    assert.equal(planRes.data.eligible, true)
    assert.equal(planRes.data.targetVersion, '1.5.0')
    assert.equal(planRes.data.sourceKind, 'kettu')
    const updateFp = planRes.data.fingerprint

    // Skip & unskip current update with drift protection.
    assert.equal(
      (
        await invoke({
          action: 'agentSkipUpdate',
          agentId: 'codex',
          fingerprint: '0000000000000000',
        })
      ).error,
      'conflict',
    )
    const skippedRes = await invoke({
      action: 'agentSkipUpdate',
      agentId: 'codex',
      fingerprint: updateFp,
    })
    assert.equal(skippedRes.data.agents.find((a) => a.id === 'codex').updateSkipped, true)
    const unskippedRes = await invoke({ action: 'agentUnskipUpdate', agentId: 'codex' })
    assert.equal(unskippedRes.data.agents.find((a) => a.id === 'codex').updateSkipped, false)

    skipUpdateError = makePortError('unknown_method')
    assert.equal(
      (await invoke({ action: 'agentUnskipUpdate', agentId: 'codex' })).error,
      'unsupported_op',
    )
    skipUpdateError = null

    // Version drift before update confirm rejects with conflict.
    mockAgents = mockAgents.map((a) =>
      a.id === 'codex' ? { ...a, update: { adapterVersion: '1.5.1', cliVersion: '1.5.1' } } : a,
    )
    assert.equal(
      (
        await invoke({
          action: 'agentUpdate',
          agentId: 'codex',
          fingerprint: updateFp,
          confirmed: true,
        })
      ).error,
      'conflict',
    )

    const freshPlan = (await invoke({ action: 'agentUpdatePlan', agentId: 'codex' })).data
    // Update resolving without reaching target version must report 'failed', never 'succeeded'.
    updateNextOutcome = 'stale'
    const staleUpdate = await invoke({
      action: 'agentUpdate',
      agentId: 'codex',
      fingerprint: freshPlan.fingerprint,
      confirmed: true,
    })
    assert.equal(staleUpdate.error, undefined)
    assert.equal(staleUpdate.data.outcome, 'failed')
    updateNextOutcome = 'succeeded'

    const okUpdate = await invoke({
      action: 'agentUpdate',
      agentId: 'codex',
      fingerprint: freshPlan.fingerprint,
      confirmed: true,
    })
    assert.equal(okUpdate.error, undefined)
    assert.equal(okUpdate.data.outcome, 'succeeded')
    assert.equal(okUpdate.data.overview.agents.find((a) => a.id === 'codex').version, '1.5.1')
    assert.equal(okUpdate.data.overview.agents.find((a) => a.id === 'codex').canUpdate, false)
    assert(!calls.some(([m]) => m === 'agents.uninstall' || m === 'agents.updateCli'))
    // Restore disabledAgents=['codex'] expected by subsequent coexistence checks.
    await invoke({ action: 'agentToggle', agentId: 'codex', enabled: false })

    // Internal plugin marketplace persistence coexists with agent fields, reloads strictly,
    // and never leaks commands/headers/env/URLs onto the GPUI wire.
    const pluginId = 'p1234567890ab'
    const pluginPkgDir = join(profile, 'marketplace', 'kettu-plugins', pluginId, 'v-1234567890ab')
    const pluginDataDir = join(profile, 'marketplace', 'kettu-plugins', pluginId, 'data')
    await settings.applyPluginMarketplaceEdit({
      skillsEdit: {
        put: [
          {
            id: `plugin:${pluginId}:review-helper`,
            name: 'review-helper',
            description: 'Plugin review skill',
            source: 'plugin',
            origin: 'review-pack',
            version: '1.0.0',
            agents: 'all',
            on: true,
          },
        ],
      },
      mcpEdit: {
        put: [
          {
            id: `plugin:${pluginId}:helper-srv`,
            name: 'helper-srv',
            title: 'Helper Server',
            source: 'plugin',
            version: '1.0.0',
            spec: {
              type: 'stdio',
              command: join(pluginPkgDir, 'bin', 'helper.js'),
              args: ['--dir', pluginDataDir],
              env: [
                { name: 'PLUGIN_ROOT', value: pluginPkgDir },
                { name: 'PLUGIN_DATA', value: pluginDataDir },
              ],
            },
            agents: 'all',
            on: true,
          },
        ],
      },
    })
    assert.equal(applied.at(-1).marketplace.skills.length, 1)
    assert.equal(applied.at(-1).marketplace.mcp.length, 1)
    {
      managedServer = applied.at(-1).marketplace.mcp[0].id
      managedSkill = applied.at(-1).marketplace.skills[0].id
      const before = calls.length
      const checked = (await invoke({ action: 'checkExtensionUpdates' })).data
      assert.equal(checked.review, 2)
      assert.equal(checked.available, 2)
      assert.equal(checked.failed, false)
      assert.equal(checked.names, 'Helper Server, Review, Review helper…')
      assert.equal(checked.byKind.mcp.attention, 1)
      assert.equal(checked.byKind.skills.updates, 1)
      const reread = (await invoke({ action: 'extensionStatus' })).data
      assert.equal(checked.inventory.skills[0].title, 'Review helper')
      assert.match(checked.inventory.skills[0].key, /^skill_[0-9a-f]{32}$/)
      assert.notEqual(checked.inventory.skills[0].key, reread.inventory.skills[0].key)
      assert.deepEqual(reread, {
        ...checked,
        inventory: {
          ...checked.inventory,
          skills: [{ ...checked.inventory.skills[0], key: reread.inventory.skills[0].key }],
        },
      })
      assert.equal(calls.slice(before).filter(([m]) => m === 'market.checkSkillUpdates').length, 1)
      assert(!calls.slice(before).some(([m]) => m === 'market.communityInstalled'))
      skillAvailable = false
      assert.equal(
        (await invoke({ action: 'checkExtensionUpdates' })).data.byKind.skills.updates,
        0,
      )
      managedServer = ''
      managedSkill = ''
    }
    const publicAfterPlugin = (await invoke(get)).data
    assert.equal('marketplace' in publicAfterPlugin, false)
    assert.equal('pluginMarketplace' in publicAfterPlugin, false)
    assert.equal(JSON.stringify(publicAfterPlugin).includes('helper-srv'), false)
    assert.equal(JSON.stringify(publicAfterPlugin).includes('PLUGIN_ROOT'), false)
    assert.equal(
      (await invoke({ action: 'patch', patch: { marketplace: { skillsEdit: { put: [] } } } }))
        .error,
      'unexpected_field',
    )

    // Reload preserves pluginMarketplace together with disabledAgents and startModes.
    const reloadedAll = new LiveSettings(profile, 'en')
    await reloadedAll.load()
    assert.deepEqual(reloadedAll.snapshot().disabledAgents, ['codex'])
    assert.equal(reloadedAll.snapshot().startModes.codex, 'read-only')
    assert.equal(reloadedAll.snapshot().marketplace.skills.length, 1)
    assert.equal(reloadedAll.snapshot().marketplace.mcp.length, 1)
    // Unbound reloaded instance refuses trustedSnapshot() and applyPluginMarketplaceEdit().
    assert.throws(() => reloadedAll.trustedSnapshot(), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await assert.rejects(
      () => reloadedAll.applyPluginMarketplaceEdit({ skillsEdit: { remove: [] } }),
      { name: 'PreviewError', code: 'operation_restricted' },
    )

    // Tampered pluginMarketplace on disk (non-plugin item / out-of-profile binary / secret header)
    // is rejected strictly on load().
    const savedObj = JSON.parse(await readFile(file, 'utf8'))
    for (const tampered of [
      { skills: [{ id: 'owner/repo:bad', name: 'bad', source: 'catalog' }] },
      {
        mcp: [
          {
            id: `plugin:${pluginId}:bad-cmd`,
            name: 'bad-cmd',
            title: 'Bad',
            source: 'plugin',
            version: '1.0.0',
            spec: { type: 'stdio', command: join(profile, 'escape'), args: [], env: [] },
            agents: 'all',
            on: true,
          },
        ],
      },
      {
        mcp: [
          {
            id: `plugin:${pluginId}:bad-hdr`,
            name: 'bad-hdr',
            title: 'Bad',
            source: 'plugin',
            version: '1.0.0',
            spec: {
              type: 'http',
              transport: 'streamable-http',
              url: 'https://mcp.example.com',
              headers: [{ name: 'Authorization', value: `Bearer ${canary}` }],
            },
            agents: 'all',
            on: true,
          },
        ],
      },
    ]) {
      const badProfile = await mkdtemp(join(tmpdir(), 'gpui-bad-plugin-'))
      try {
        await writeFile(
          join(badProfile, 'settings.json'),
          JSON.stringify({ ...savedObj, pluginMarketplace: tampered }),
        )
        const badLoader = new LiveSettings(badProfile, 'en')
        await assert.rejects(() => badLoader.load(), {
          name: 'PreviewError',
          code: 'host_start_failed',
        })
      } finally {
        await rm(badProfile, { recursive: true, force: true })
      }
    }

    // Strict manual MCP persistence via settings.mutate() coexists with pluginMarketplace,
    // validates partitions before applying or saving, reloads cleanly, stays isolated from
    // settings.patch / plugin entry points / wire projections, and rejects tampered or
    // conflicting entries on disk.
    const manualHttpServer = {
      id: 'manual:11111111-2222-4333-8444-555555555555',
      name: 'sentry-api',
      title: 'sentry-api',
      source: 'manual',
      version: null,
      spec: {
        type: 'http',
        transport: 'streamable-http',
        url: 'https://mcp.sentry.dev/mcp',
        headers: [{ name: 'Authorization', input: true, secret: true, required: true }],
      },
      agents: 'all',
      on: true,
    }
    const manualStdioServer = {
      id: 'manual:aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee',
      name: 'memory-pkg',
      title: 'memory-pkg',
      source: 'manual',
      version: null,
      spec: {
        type: 'stdio',
        command: 'npx',
        args: ['-y', '@modelcontextprotocol/server-memory'],
        env: [{ name: 'MEMORY_TOKEN', value: '${MEMORY_TOKEN}' }],
      },
      agents: 'all',
      on: true,
      importedFrom: [
        {
          path: join(profile, 'mock-claude.json'),
          agentId: 'claude-code',
          entryName: 'memory-pkg',
        },
      ],
    }
    const mutateManualMcp = (nextList) =>
      settings.mutate((current) => ({
        ...current,
        marketplace: {
          ...current.marketplace,
          mcp: typeof nextList === 'function' ? nextList(current.marketplace.mcp) : nextList,
        },
      }))
    await mutateManualMcp((mcp) => [...mcp, manualHttpServer, manualStdioServer])
    assert.equal(applied.at(-1).marketplace.mcp.length, 3)
    assert.equal(
      applied.at(-1).marketplace.mcp.some((s) => s.id === `plugin:${pluginId}:helper-srv`),
      true,
    )
    assert.equal(
      applied.at(-1).marketplace.mcp.some((s) => s.id === manualHttpServer.id),
      true,
    )
    assert.equal(
      applied.at(-1).marketplace.mcp.some((s) => s.id === manualStdioServer.id),
      true,
    )
    const diskWithManual = JSON.parse(await readFile(file, 'utf8'))
    assert.equal(diskWithManual.pluginMarketplace.mcp.length, 1)
    assert.equal(diskWithManual.manualMcp.length, 2)
    // Wire get & settings.patch remain completely isolated from manualMcp.
    const publicAfterManual = (await invoke(get)).data
    assert.equal('manualMcp' in publicAfterManual, false)
    assert.equal('marketplace' in publicAfterManual, false)
    assert.equal(JSON.stringify(publicAfterManual).includes('sentry-api'), false)
    assert.equal(JSON.stringify(publicAfterManual).includes('memory-pkg'), false)
    assert.equal(
      (await invoke({ action: 'patch', patch: { manualMcp: [manualHttpServer] } })).error,
      'unexpected_field',
    )
    assert.equal(
      (
        await invoke({
          action: 'patch',
          patch: { marketplace: { mcpEdit: { put: [manualHttpServer] } } },
        })
      ).error,
      'unexpected_field',
    )
    // Plugin entry point cannot add or remove manual servers.
    await assert.rejects(
      () => settings.applyPluginMarketplaceEdit({ mcpEdit: { put: [manualHttpServer] } }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )
    await assert.rejects(
      () => settings.applyPluginMarketplaceEdit({ mcpEdit: { remove: [manualHttpServer.id] } }),
      { name: 'PreviewError', code: 'unexpected_field' },
    )
    // mutateLocked pre-persist partition guard rejects conflicts, builtin takeover, secret args,
    // malformed environment inputs, and unsupported sources before touching host or disk.
    const appliedCountBeforeReject = applied.length
    const diskBeforeReject = await readFile(file, 'utf8')
    await assert.rejects(
      () =>
        mutateManualMcp((mcp) => [
          ...mcp,
          {
            ...manualHttpServer,
            id: 'manual:99999999-2222-4333-8444-555555555555',
            name: 'helper-srv',
            title: 'helper-srv',
          },
        ]),
      { name: 'PreviewError', code: 'conflict' },
    )
    await assert.rejects(
      () =>
        mutateManualMcp((mcp) => [
          ...mcp,
          {
            ...manualHttpServer,
            id: 'manual:99999999-2222-4333-8444-555555555555',
            name: 'kettu',
            title: 'kettu',
          },
        ]),
      { name: 'PreviewError', code: 'conflict' },
    )
    await assert.rejects(
      () =>
        mutateManualMcp((mcp) => [
          ...mcp,
          {
            ...manualHttpServer,
            id: 'manual:99999999-2222-4333-8444-555555555555',
            name: 'bad-arg',
            title: 'bad-arg',
            spec: {
              type: 'stdio',
              command: 'npx',
              args: ['-y', '@scope/pkg', 'bad\0argument'],
              env: [],
            },
          },
        ]),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        mutateManualMcp((mcp) => [
          ...mcp,
          {
            ...manualStdioServer,
            id: 'manual:88888888-2222-4333-8444-555555555555',
            name: 'bad-env',
            title: 'bad-env',
            spec: {
              ...manualStdioServer.spec,
              env: [{ name: 'MY BAD=ENV', input: true, secret: true, required: true }],
            },
          },
        ]),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        mutateManualMcp((mcp) => [
          ...mcp,
          {
            ...manualHttpServer,
            id: 'io.github.example/srv',
            source: 'invalid-source',
            name: 'reg-srv',
            title: 'reg-srv',
          },
        ]),
      { name: 'PreviewError', code: 'invalid_request' },
    )
    assert.equal(applied.length, appliedCountBeforeReject)
    assert.equal(await readFile(file, 'utf8'), diskBeforeReject)

    // Registry, community and scoped manual entries keep their order alongside plugin-owned servers.
    const originalServers = settings.snapshot().marketplace.mcp
    const registry = {
      ...manualHttpServer,
      id: 'io.github.example/srv',
      name: 'reg-srv',
      title: 'Registry',
      source: 'registry',
    }
    const community = {
      ...manualHttpServer,
      id: 'kettu:abcdef2345',
      name: 'community-srv',
      title: 'Community',
      source: 'kettu',
      version: '1.0.0',
    }
    const scoped = {
      ...manualHttpServer,
      id: 'manual:77777777-2222-4333-8444-555555555555',
      name: 'scoped-srv',
      agents: ['codex'],
    }
    const imported = {
      ...manualStdioServer,
      id: 'manual:88888888-2222-4333-8444-555555555555',
      name: 'imported-env',
      title: 'Imported',
      spec: {
        ...manualStdioServer.spec,
        args: ['-y', '@scope/pkg', '--token=' + canary],
        env: [{ name: 'NODE_OPTIONS', input: true, secret: true, required: true }],
      },
    }
    const combined = [
      community,
      originalServers[0],
      registry,
      scoped,
      imported,
      ...originalServers.slice(1),
    ]
    await mutateManualMcp(combined)
    assert.equal(JSON.stringify(await invoke({ action: 'get' })).includes(canary), false)
    if (process.platform === 'win32')
      assert.equal((await readFile(file, 'utf8')).includes(canary), false)
    const restoredServers = new LiveSettings(profile, 'en')
    await restoredServers.load()
    assert.deepEqual(restoredServers.snapshot().marketplace.mcp, combined)
    await mutateManualMcp(originalServers)
    // Toggle and restart recovery preserve both pluginMarketplace and manualMcp together.
    await mutateManualMcp((mcp) =>
      mcp.map((s) => (s.id === manualHttpServer.id ? { ...s, on: false } : s)),
    )
    const reloadedWithManual = new LiveSettings(profile, 'en')
    await reloadedWithManual.load()
    assert.equal(reloadedWithManual.snapshot().marketplace.skills.length, 1)
    assert.equal(reloadedWithManual.snapshot().marketplace.mcp.length, 3)
    assert.equal(
      reloadedWithManual.snapshot().marketplace.mcp.find((s) => s.id === manualHttpServer.id)?.on,
      false,
    )
    assert.deepEqual(
      reloadedWithManual.snapshot().marketplace.mcp.find((s) => s.id === manualStdioServer.id)
        ?.importedFrom,
      manualStdioServer.importedFrom,
    )
    await assert.rejects(() => reloadedWithManual.mutate((current) => current), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })

    const baseDiskFor = (targetDir) => {
      const copy = structuredClone(diskWithManual)
      const pkgDir = join(targetDir, 'marketplace', 'kettu-plugins', pluginId, 'v-1234567890ab')
      const dataDir = join(targetDir, 'marketplace', 'kettu-plugins', pluginId, 'data')
      copy.pluginMarketplace.mcp[0].spec.command = join(pkgDir, 'bin', 'helper.js')
      copy.pluginMarketplace.mcp[0].spec.args = ['--dir', dataDir]
      copy.pluginMarketplace.mcp[0].spec.env = [
        { name: 'PLUGIN_ROOT', value: pkgDir },
        { name: 'PLUGIN_DATA', value: dataDir },
      ]
      return copy
    }

    // Legacy settings.json without manualMcp still loads cleanly alongside pluginMarketplace.
    const legacyNoManualProfile = await mkdtemp(join(tmpdir(), 'gpui-legacy-no-manual-'))
    try {
      const legacyCopy = baseDiskFor(legacyNoManualProfile)
      delete legacyCopy.manualMcp
      await writeFile(join(legacyNoManualProfile, 'settings.json'), JSON.stringify(legacyCopy))
      const legacyLoader = new LiveSettings(legacyNoManualProfile, 'en')
      await legacyLoader.load()
      assert.equal(legacyLoader.snapshot().marketplace.mcp.length, 1)
      assert.equal(legacyLoader.snapshot().marketplace.mcp[0].source, 'plugin')
    } finally {
      await rm(legacyNoManualProfile, { recursive: true, force: true })
    }

    // Tampered or conflicting manualMcp on disk is rejected strictly on load().
    const badManualProfile = await mkdtemp(join(tmpdir(), 'gpui-bad-manual-'))
    try {
      const validBase = baseDiskFor(badManualProfile)
      await writeFile(join(badManualProfile, 'settings.json'), JSON.stringify(validBase))
      const baselineLoader = new LiveSettings(badManualProfile, 'en')
      await baselineLoader.load()
      assert.equal(baselineLoader.snapshot().marketplace.mcp.length, 3)

      for (const tamperedManual of [
        'not-an-array',
        [{ ...manualHttpServer, source: 'plugin', id: `plugin:${pluginId}:forged` }],
        [{ ...manualHttpServer, name: 'helper-srv', title: 'helper-srv' }],
        [{ ...manualHttpServer, name: 'kettu', title: 'kettu' }],
        [manualHttpServer, manualHttpServer],
        [{ ...manualHttpServer, agents: ['codex'] }],
        [{ ...manualHttpServer, extraField: true }],
        [{ ...manualHttpServer, projects: { mode: 'only', paths: [knownProject] } }],
        [
          {
            ...manualStdioServer,
            importedFrom: [{ path: join(knownProject, '.mcp.json'), project: knownProject }],
          },
        ],
        [
          {
            ...manualHttpServer,
            spec: {
              ...manualHttpServer.spec,
              headers: [{ name: 'Authorization', value: `Bearer ${canary}` }],
            },
          },
        ],
        [
          {
            ...manualHttpServer,
            spec: {
              ...manualHttpServer.spec,
              url: `https://mcp.example.com/mcp?api_key=${canary}`,
            },
          },
        ],
        [
          {
            ...manualStdioServer,
            spec: {
              ...manualStdioServer.spec,
              env: [{ name: 'NODE_OPTIONS', input: true, secret: true, required: true }],
            },
          },
        ],
      ]) {
        await writeFile(
          join(badManualProfile, 'settings.json'),
          JSON.stringify({ ...validBase, manualMcp: tamperedManual }),
        )
        const badLoader = new LiveSettings(badManualProfile, 'en')
        await assert.rejects(() => badLoader.load(), {
          name: 'PreviewError',
          code: 'host_start_failed',
        })
      }
    } finally {
      await rm(badManualProfile, { recursive: true, force: true })
    }

    // Removing all manual servers omits manualMcp on disk while keeping pluginMarketplace intact.
    await mutateManualMcp((mcp) =>
      mcp.filter((s) => s.id !== manualHttpServer.id && s.id !== manualStdioServer.id),
    )
    const diskAfterManualRemove = JSON.parse(await readFile(file, 'utf8'))
    assert.equal('manualMcp' in diskAfterManualRemove, false)
    assert.equal(diskAfterManualRemove.pluginMarketplace.mcp.length, 1)
    assert.equal(settings.snapshot().marketplace.mcp.length, 1)

    // External host-confirmed settings updates emit a filtered `updated` event to GPUI
    // with monotonic revision, never leaking plugin/marketplace/agent secrets; failed
    // external writes and plugin marketplace edits do not emit `updated`.
    frames.length = 0
    const beforeExtRev = (await invoke(get)).data.revision
    const extResult = await settings.applyExternalPatch({
      appearance: { theme: 'light' },
      terminal: { fontSize: 12 },
    })
    assert(extResult.revision > beforeExtRev)
    const updatedFrames = frames.filter(
      (f) => f.service === 'settings' && f.token === 0 && f.data?.event === 'updated',
    )
    assert.equal(updatedFrames.length, 1)
    assert.equal(updatedFrames[0].data.revision, extResult.revision)
    assert.equal(updatedFrames[0].data.settings.appearance.theme, 'light')
    assert.equal(updatedFrames[0].data.settings.terminal.fontSize, 12)
    assert.equal('marketplace' in updatedFrames[0].data.settings, false)
    assert.equal('pluginMarketplace' in updatedFrames[0].data.settings, false)
    assert.equal('agents' in updatedFrames[0].data.settings, false)
    frames.length = 0

    // Failed external write does not emit `updated` or corrupt subsequent writes.
    rejectHost = true
    await assert.rejects(() => settings.applyExternalPatch({ git: { backgroundFetch: true } }), {
      name: 'PreviewError',
      code: 'request_failed',
    })
    rejectHost = false
    assert.equal(frames.length, 0)

    // Interleaved GPUI patch + external patch + remember + rememberProject + mutate + plugin edit
    // serialize on the single LiveSettings write queue without losing updates or deadlocking.
    await invoke({ action: 'patch', patch: { general: { restoreLastSession: true } } })
    frames.length = 0
    let releaseInterleave
    gate = new Promise((resolve) => {
      releaseInterleave = resolve
    })
    const gpuiPatchToken = send({
      action: 'patch',
      patch: { git: { backgroundFetch: true } },
    })
    const extPromise = settings.applyExternalPatch({
      appearance: { theme: 'dark' },
      terminal: { fontSize: 14 },
    })
    const rememberSessionPromise = settings.remember('local-session')
    const rememberProjectPromise = settings.rememberProject(knownProject)
    const mutatePromise = settings.mutate((current) => ({
      ...current,
      disabledAgents: ['antigravity'],
    }))
    const pluginPromise = settings.applyPluginMarketplaceEdit({
      skillsEdit: {
        put: [
          {
            id: `plugin:${pluginId}:review-helper`,
            name: 'review-helper',
            description: 'Plugin review skill updated',
            source: 'plugin',
            origin: 'review-pack',
            version: '1.0.1',
            agents: 'all',
            on: false,
          },
        ],
      },
    })
    await setImmediate()
    releaseInterleave()
    gate = undefined
    await Promise.all([
      client.drain(),
      extPromise,
      rememberSessionPromise,
      rememberProjectPromise,
      mutatePromise,
      pluginPromise,
    ])
    const gpuiReply = frames.find((f) => f.token === gpuiPatchToken)
    assert.equal(gpuiReply?.data?.git?.backgroundFetch, true)
    assert(
      frames.some(
        (f) =>
          f.service === 'settings' &&
          f.token === 0 &&
          f.data?.event === 'updated' &&
          f.data?.settings?.appearance?.theme === 'dark' &&
          f.data?.settings?.terminal?.fontSize === 14,
      ),
    )
    frames.length = 0

    // Reload from disk verifies every interleaved write persisted without overwriting any other.
    const reloadedInterleaved = new LiveSettings(profile, 'en')
    await reloadedInterleaved.load()
    const snap = reloadedInterleaved.snapshot()
    assert.equal(snap.git.backgroundFetch, true)
    assert.equal(snap.appearance.theme, 'dark')
    assert.equal(snap.terminal.fontSize, 14)
    assert.deepEqual(snap.disabledAgents, ['antigravity'])
    assert.equal(snap.marketplace.skills[0].on, false)
    assert.equal(snap.marketplace.skills[0].version, '1.0.1')
    const wireAfterReload = await reloadedInterleaved.handle(0, 1, get)
    assert.equal(wireAfterReload.lastSession, 'local-session')
    assert.equal(wireAfterReload.lastProject, knownProject)

    // Shared Conversation & Notifications preferences round-trip cleanly, preserve other
    // notification sound scenarios on partial approval updates, and reject unsupported modes.
    for (const invalidPatch of [
      { thread: { thoughtExpand: 'streaming' } },
      { notifications: { sounds: { approval: 'invalid-tone' } } },
      { notifications: { sounds: { unknownScenario: 'glass' } } },
    ]) {
      const rejected = await invoke({ action: 'patch', patch: invalidPatch })
      assert.equal(rejected.error, 'invalid_request')
    }

    // Seed non-default sounds for other scenarios externally, then patch only approval from GPUI.
    await settings.applyExternalPatch({
      notifications: {
        sounds: { turnEnded: 'chime', error: 'none' },
      },
    })
    frames.length = 0
    for (const bad of [
      { thread: { openLinksIn: 'file' } },
      { thread: { alwaysOpenIn: { 'https://example.com/private?secret': 'browser' } } },
      { thread: { alwaysOpenIn: { 'example.com': 'ask' } } },
      { browser: { defaultEngine: 'unsafe' } },
      { browser: { idleDetach: 'unknown' } },
      { browser: { autoCloseTabs: 'yes' } },
    ]) {
      assert.equal((await invoke({ action: 'patch', patch: bad })).error, 'invalid_request')
    }
    const browserPrefs = {
      defaultEngine: 'extension',
      isolateTabs: false,
      autoCloseTabs: false,
      idleDetach: '5m',
      autoTakeOverOnInteract: true,
    }
    const rememberedSites = { 'z.example': 'browser', 'a.example': 'session' }
    const appliedBeforeBotWork = applied.length
    const sharedPatchReply = (
      await invoke({
        action: 'patch',
        patch: {
          general: {
            newSessionList: 'artifacts',
            replyCards: 'ask',
            background: true,
            trayIcon: false,
            openAtLogin: true,
            autoResumeAfterUpdate: false,
          },
          appearance: { codeBlockExpand: true },
          browser: browserPrefs,
          thread: {
            autoExpandDepth: 'full',
            openLinksIn: 'ask',
            confirmLinks: false,
            alwaysOpenIn: rememberedSites,
            outlineSummaries: false,
            webLinkPreviews: false,
            promptCacheDropNotice: true,
            autoHideFloatingBoard: false,
            thoughtExpand: 'expanded',
          },
          notifications: {
            routines: false,
            botWork: true,
            updates: false,
            planLimits: false,
            soundTiming: 'always',
            sounds: { approval: 'tink' },
          },
        },
      })
    ).data
    assert.equal(sharedPatchReply.general.newSessionList, 'artifacts')
    assert.equal(sharedPatchReply.general.replyCards, 'ask')
    assert.equal(applied.at(-1).replyCards, 'ask')
    assert.equal(sharedPatchReply.general.background, true)
    assert.equal(sharedPatchReply.general.trayIcon, false)
    assert.equal(sharedPatchReply.general.openAtLogin, true)
    assert.equal(sharedPatchReply.general.autoResumeAfterUpdate, false)
    assert.equal(sharedPatchReply.appearance.codeBlockExpand, true)
    assert.deepEqual(sharedPatchReply.browser, browserPrefs)
    assert.equal(sharedPatchReply.thread.openLinksIn, 'ask')
    assert.equal(sharedPatchReply.thread.confirmLinks, false)
    assert.deepEqual(sharedPatchReply.thread.alwaysOpenIn, rememberedSites)
    assert.equal(sharedPatchReply.thread.autoExpandDepth, 'full')
    assert.equal(sharedPatchReply.thread.outlineSummaries, false)
    assert.equal(sharedPatchReply.thread.webLinkPreviews, false)
    assert.equal(sharedPatchReply.thread.promptCacheDropNotice, true)
    assert.equal(sharedPatchReply.thread.autoHideFloatingBoard, false)
    assert.equal(sharedPatchReply.thread.thoughtExpand, 'expanded')
    assert.equal(sharedPatchReply.notifications.routines, false)
    assert.equal(sharedPatchReply.notifications.botWork, true)
    assert.equal(sharedPatchReply.notifications.updates, false)
    assert.equal(sharedPatchReply.notifications.planLimits, false)
    assert.equal(sharedPatchReply.notifications.soundTiming, 'always')
    assert.deepEqual(sharedPatchReply.notifications.sounds, {
      approval: 'tink',
      turnEnded: 'chime',
      bot: 'tink',
      subtask: 'none',
      error: 'none',
    })
    assert(applied.length > appliedBeforeBotWork)
    assert.equal(applied.at(-1).botWorkNotifications, true)

    // Concurrent GPUI approval sound patch + external turnEnded sound patch preserve both.
    let releaseSoundInterleave
    gate = new Promise((resolve) => {
      releaseSoundInterleave = resolve
    })
    const soundGpuiToken = send({
      action: 'patch',
      patch: { notifications: { sounds: { approval: 'none' } } },
    })
    const soundExtPromise = settings.applyExternalPatch({
      notifications: { sounds: { turnEnded: 'basso', subtask: 'pop' } },
    })
    await setImmediate()
    releaseSoundInterleave()
    gate = undefined
    await Promise.all([client.drain(), soundExtPromise])
    const soundGpuiReply = frames.find((f) => f.token === soundGpuiToken)
    assert.equal(soundGpuiReply?.data?.notifications?.sounds?.approval, 'none')

    const reloadedShared = new LiveSettings(profile, 'en')
    await reloadedShared.load()
    const reloadedSharedWire = await reloadedShared.handle(0, 1, get)
    assert.equal(reloadedSharedWire.general.newSessionList, 'artifacts')
    assert.equal(reloadedSharedWire.general.replyCards, 'ask')
    assert.equal(reloadedShared.host().replyCards, 'ask')
    assert.equal(reloadedSharedWire.general.background, true)
    assert.equal(reloadedSharedWire.general.trayIcon, false)
    assert.equal(reloadedSharedWire.general.openAtLogin, true)
    assert.equal(reloadedSharedWire.general.autoResumeAfterUpdate, false)
    assert.equal(reloadedSharedWire.appearance.codeBlockExpand, true)
    assert.deepEqual(reloadedSharedWire.browser, browserPrefs)
    assert.equal(reloadedSharedWire.thread.openLinksIn, 'ask')
    assert.equal(reloadedSharedWire.thread.confirmLinks, false)
    assert.deepEqual(
      Object.entries(reloadedSharedWire.thread.alwaysOpenIn),
      Object.entries(rememberedSites),
    )
    const forgotten = await settings.handle(0, 1, {
      action: 'patch',
      patch: { thread: { alwaysOpenIn: {} } },
    })
    assert.deepEqual(forgotten.thread.alwaysOpenIn, {})
    assert.equal(reloadedSharedWire.thread.autoExpandDepth, 'full')
    assert.equal(reloadedSharedWire.thread.outlineSummaries, false)
    assert.equal(reloadedSharedWire.thread.webLinkPreviews, false)
    assert.equal(reloadedSharedWire.thread.promptCacheDropNotice, true)
    assert.equal(reloadedSharedWire.thread.autoHideFloatingBoard, false)
    assert.equal(reloadedSharedWire.thread.thoughtExpand, 'expanded')
    assert.equal(reloadedSharedWire.notifications.routines, false)
    assert.equal(reloadedSharedWire.notifications.botWork, true)
    assert.equal(reloadedSharedWire.notifications.updates, false)
    assert.equal(reloadedSharedWire.notifications.planLimits, false)
    assert.equal(reloadedSharedWire.notifications.soundTiming, 'always')
    assert.deepEqual(reloadedSharedWire.notifications.sounds, {
      approval: 'none',
      turnEnded: 'basso',
      bot: 'tink',
      subtask: 'pop',
      error: 'none',
    })

    // Onboarding state: fresh profile starts unfinished, persists step/done without clobbering
    // other settings, serializes with concurrent preference patches, and skips legacy profiles.
    const onboardingProfile = await mkdtemp(join(tmpdir(), 'kettu-live-onboarding-'))
    try {
      const fresh = new LiveSettings(onboardingProfile, 'en')
      await fresh.load()
      await fresh.bind(async () => {}, ['codex'])
      const initialOb = await fresh.handle(0, 1, get)
      assert.deepEqual(initialOb.onboarding, { done: false, step: 'welcome' })

      // A restart before finishing onboarding must resume at the saved unfinished state.
      const resumedBeforeStep = new LiveSettings(onboardingProfile, 'en')
      await resumedBeforeStep.load()
      assert.deepEqual((await resumedBeforeStep.handle(0, 1, get)).onboarding, {
        done: false,
        step: 'welcome',
      })

      // Interleaved language choice and onboarding step save must serialize without clobbering.
      const [langReply, stepReply] = await Promise.all([
        fresh.handle(0, 2, { action: 'patch', patch: { general: { language: 'zh-CN' } } }),
        fresh.handle(0, 3, { action: 'patch', patch: { onboarding: { step: 'agents' } } }),
      ])
      assert.equal(langReply.general.language, 'zh-CN')
      assert.equal(stepReply.general.language, 'zh-CN')
      assert.deepEqual(stepReply.onboarding, { done: false, step: 'agents' })
      assert.ok(stepReply.revision > langReply.revision)

      // Invalid onboarding patches are rejected without mutating saved state.
      for (const badPatch of [
        { onboarding: { step: 'not-a-step' } },
        { onboarding: { done: 'yes' } },
        { onboarding: { extra: true } },
      ]) {
        await assert.rejects(
          () => fresh.handle(0, 4, { action: 'patch', patch: badPatch }),
          (err) => err?.code === 'invalid_request' || err?.code === 'unexpected_field',
        )
      }

      const resumedAgents = new LiveSettings(onboardingProfile, 'en')
      await resumedAgents.load()
      await resumedAgents.bind(async () => {})
      const resumedAgentsWire = await resumedAgents.handle(0, 5, get)
      assert.equal(resumedAgentsWire.general.language, 'zh-CN')
      assert.deepEqual(resumedAgentsWire.onboarding, { done: false, step: 'agents' })

      const doneReply = await resumedAgents.handle(0, 6, {
        action: 'patch',
        patch: { onboarding: { done: true } },
      })
      assert.deepEqual(doneReply.onboarding, { done: true, step: 'agents' })

      const reloadedDone = new LiveSettings(onboardingProfile, 'en')
      await reloadedDone.load()
      const reloadedDoneWire = await reloadedDone.handle(0, 7, get)
      assert.deepEqual(reloadedDoneWire.onboarding, { done: true, step: 'agents' })
      assert.equal(reloadedDoneWire.general.language, 'zh-CN')

      // Legacy GPUI settings.json written before onboarding support (no onboarding key) must
      // load as completed so existing users are never re-prompted.
      const onDisk = JSON.parse(
        await readFile(path.join(onboardingProfile, 'settings.json'), 'utf8'),
      )
      delete onDisk.onboarding
      await writeFile(path.join(onboardingProfile, 'settings.json'), JSON.stringify(onDisk) + '\n')

      const legacyLoaded = new LiveSettings(onboardingProfile, 'en')
      await legacyLoaded.load()
      const legacyWire = await legacyLoaded.handle(0, 8, get)
      assert.deepEqual(legacyWire.onboarding, { done: true, step: 'welcome' })
      assert.equal(legacyWire.general.language, 'zh-CN')

      // Corrupted onboarding on disk still fails strict load.
      await writeFile(
        path.join(onboardingProfile, 'settings.json'),
        JSON.stringify({ ...onDisk, onboarding: { done: 'invalid', step: 'welcome' } }) + '\n',
      )
      const corruptLoaded = new LiveSettings(onboardingProfile, 'en')
      await assert.rejects(() => corruptLoaded.load())
    } finally {
      await rm(onboardingProfile, { recursive: true, force: true, maxRetries: 3 })
    }

    // Split layout persistence: validates tree/panes/depth/duplicates/shares/keys, deduplicates
    // identical writes, clears when restoreLastSession turns off, and ignores corrupt on-disk
    // split payloads without blocking startup or losing other preferences.
    const splitProfile = await mkdtemp(join(tmpdir(), 'kettu-live-split-'))
    const splitSessions = ['sess-a', 'sess-b', 'sess-c', 'sess-d']
    const splitFrames = []
    let splitToken = 0
    const splitSettings = new LiveSettings(splitProfile, 'en')
    const splitPort = {
      request: async (method) => {
        if (method === 'projects.list') return []
        if (method === 'agents.list') return []
        if (method === 'sessions.list') {
          return splitSessions.map((id) => ({
            origin: 'user',
            id,
            agentId: 'codex',
          }))
        }
        return undefined
      },
      subscribe: () => () => {},
    }
    const splitClient = new LiveClient(splitPort, (frame) => splitFrames.push(frame), {
      profile: splitProfile,
      settings: splitSettings,
      agentsReady: () => Promise.resolve(),
    })
    const invokeSplit = async (data) => {
      const token = (splitToken += 1)
      splitClient.processLine(
        JSON.stringify({ v: 1, id: 2, op: 'service', service: 'settings', token, data }),
      )
      await splitClient.drain()
      return splitFrames.find((frame) => frame.token === token)
    }
    try {
      await splitSettings.load()
      await splitSettings.bind(async () => {})
      await splitClient.start()

      const initialSplit = (await invokeSplit(get)).data
      assert.equal(initialSplit.lastSplit, null)

      const nested = {
        root: {
          kind: 'split',
          direction: 'row',
          share: 1,
          children: [
            { kind: 'pane', session: 'sess-a', share: 0.4 },
            {
              kind: 'split',
              direction: 'column',
              share: 0.6,
              children: [
                { kind: 'pane', session: 'sess-b', share: 1 / 3 },
                { kind: 'pane', session: 'sess-c', share: 2 / 3 },
              ],
            },
          ],
        },
        focus: 'sess-b',
      }
      assert.equal(
        (await invokeSplit({ action: 'rememberSplit', split: nested })).data.remembered,
        true,
      )
      const afterSave = (await invokeSplit(get)).data
      assert.deepEqual(afterSave.lastSplit, {
        root: {
          kind: 'split',
          direction: 'row',
          share: 1,
          children: [
            { kind: 'pane', session: 'sess-a', share: 0.4 },
            {
              kind: 'split',
              direction: 'column',
              share: 0.6,
              children: [
                { kind: 'pane', session: 'sess-b', share: 0.3333 },
                { kind: 'pane', session: 'sess-c', share: 0.6667 },
              ],
            },
          ],
        },
        focus: 'sess-b',
      })
      const savedRevision = afterSave.revision

      // Identical normalized layout write must be deduplicated without bumping revision.
      assert.equal(
        (await invokeSplit({ action: 'rememberSplit', split: nested })).data.remembered,
        true,
      )
      assert.equal((await invokeSplit(get)).data.revision, savedRevision)

      // Strict write rejection: unlisted session, >9 panes, depth >9, duplicates, bad shares,
      // missing focus, absolute path session key, extra fields / draft / projectPath.
      const tooManyPanes = {
        root: {
          kind: 'split',
          direction: 'row',
          share: 1,
          children: Array.from({ length: 10 }, (_, idx) => ({
            kind: 'pane',
            session: `sess-${idx}`,
            share: 0.1,
          })),
        },
        focus: 'sess-0',
      }
      let tooDeep = {
        kind: 'split',
        direction: 'row',
        share: 1,
        children: [
          { kind: 'pane', session: 'sess-a', share: 0.5 },
          { kind: 'pane', session: 'sess-b', share: 0.5 },
        ],
      }
      for (let d = 0; d < 10; d += 1) {
        tooDeep = {
          kind: 'split',
          direction: d % 2 === 0 ? 'column' : 'row',
          share: 1,
          children: [tooDeep, { kind: 'pane', session: `sess-c`, share: 0.5 }],
        }
      }
      const badSplits = [
        // Unlisted session
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 0.5 },
              { kind: 'pane', session: 'unlisted-session', share: 0.5 },
            ],
          },
          focus: 'sess-a',
        },
        // Duplicate session
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 0.5 },
              { kind: 'pane', session: 'sess-a', share: 0.5 },
            ],
          },
          focus: 'sess-a',
        },
        // >9 panes
        tooManyPanes,
        // Depth >9
        { root: tooDeep, focus: 'sess-a' },
        // Invalid share (zero / negative / >1 / degenerate)
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 0 },
              { kind: 'pane', session: 'sess-b', share: 1 },
            ],
          },
          focus: 'sess-a',
        },
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 1e-8 },
              { kind: 'pane', session: 'sess-b', share: 1 },
            ],
          },
          focus: 'sess-a',
        },
        // Focus not in tree
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 0.5 },
              { kind: 'pane', session: 'sess-b', share: 0.5 },
            ],
          },
          focus: 'sess-d',
        },
        // Extra draft/path fields must be rejected
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'sess-a', share: 0.5, draft: 'secret' },
              { kind: 'pane', session: 'sess-b', share: 0.5 },
            ],
          },
          focus: 'sess-a',
        },
        {
          root: {
            kind: 'split',
            direction: 'row',
            share: 1,
            children: [
              { kind: 'pane', session: 'C:\\secret\\project', share: 0.5 },
              { kind: 'pane', session: 'sess-b', share: 0.5 },
            ],
          },
          focus: 'sess-b',
        },
        // Single pane is not a split
        { root: { kind: 'pane', session: 'sess-a', share: 1 }, focus: 'sess-a' },
      ]
      for (const bad of badSplits) {
        assert.equal(
          (await invokeSplit({ action: 'rememberSplit', split: bad })).error,
          'invalid_request',
        )
      }

      // Reload persists valid split without leaking paths/drafts.
      const reloadedSplit = new LiveSettings(splitProfile, 'en')
      await reloadedSplit.load()
      const reloadedSplitWire = await reloadedSplit.handle(0, 1, get)
      assert.deepEqual(reloadedSplitWire.lastSplit, afterSave.lastSplit)

      // Turning restoreLastSession off clears stored split immediately and blocks new writes.
      await invokeSplit({
        action: 'patch',
        patch: { general: { restoreLastSession: false, language: 'zh-CN' } },
      })
      const afterDisable = (await invokeSplit(get)).data
      assert.equal(afterDisable.lastSplit, null)
      assert.equal(
        (await invokeSplit({ action: 'rememberSplit', split: nested })).error,
        'operation_restricted',
      )

      // Re-enable, save, then corrupt lastSplit on disk: load must succeed with lastSplit: null
      // and preserve language + onboarding + other preferences intact.
      await invokeSplit({
        action: 'patch',
        patch: { general: { restoreLastSession: true }, onboarding: { done: true } },
      })
      assert.equal(
        (await invokeSplit({ action: 'rememberSplit', split: nested })).data.remembered,
        true,
      )
      const splitDisk = JSON.parse(await readFile(join(splitProfile, 'settings.json'), 'utf8'))
      await writeFile(
        join(splitProfile, 'settings.json'),
        JSON.stringify({ ...splitDisk, lastSplit: { root: 'corrupt', focus: 'sess-a' } }) + '\n',
      )
      const recovered = new LiveSettings(splitProfile, 'en')
      await recovered.load()
      const recoveredWire = await recovered.handle(0, 1, get)
      assert.equal(recoveredWire.lastSplit, null)
      assert.equal(recoveredWire.general.language, 'zh-CN')
      assert.deepEqual(recoveredWire.onboarding, { done: true, step: 'welcome' })

      // Legacy profile missing lastSplit key loads cleanly.
      delete splitDisk.lastSplit
      await writeFile(join(splitProfile, 'settings.json'), JSON.stringify(splitDisk) + '\n')
      const legacyNoSplit = new LiveSettings(splitProfile, 'en')
      await legacyNoSplit.load()
      assert.equal((await legacyNoSplit.handle(0, 1, get)).lastSplit, null)
    } finally {
      await splitClient.close()
      await rm(splitProfile, { recursive: true, force: true, maxRetries: 3 })
    }

    // Board view persistence: validates placement/newSession/lastOpen, never writes host settings,
    // deduplicates, preserves final state under rapid concurrent writes, survives restoreLastSession
    // toggles, and ignores corrupt/missing on-disk values without migration or blocking startup.
    const boardProfile = await mkdtemp(join(tmpdir(), 'kettu-live-board-view-'))
    const boardFrames = []
    const boardHostApplies = []
    let boardToken = 0
    const boardSettings = new LiveSettings(boardProfile, 'en')
    const boardPort = {
      request: async (method) => {
        if (method === 'projects.list') return []
        if (method === 'agents.list') return []
        if (method === 'sessions.list') return []
        return undefined
      },
      subscribe: () => () => {},
    }
    const boardClient = new LiveClient(boardPort, (frame) => boardFrames.push(frame), {
      profile: boardProfile,
      settings: boardSettings,
      agentsReady: () => Promise.resolve(),
    })
    const invokeBoard = async (data) => {
      const token = (boardToken += 1)
      boardClient.processLine(
        JSON.stringify({ v: 1, id: 2, op: 'service', service: 'settings', token, data }),
      )
      await boardClient.drain()
      return boardFrames.find((frame) => frame.token === token)
    }
    try {
      await boardSettings.load()
      await boardSettings.bind(async (next) => {
        boardHostApplies.push(next)
      })
      await boardClient.start()

      const initialBoard = (await invokeBoard(get)).data
      assert.equal(initialBoard.boardView, null)

      const firstView = { placement: 'side', newSession: 'last', lastOpen: true }
      const firstReply = (await invokeBoard({ action: 'rememberBoardView', boardView: firstView }))
        .data
      assert.equal(firstReply.remembered, true)
      assert.deepEqual(firstReply.boardView, firstView)
      assert.equal(boardHostApplies.length, 0)

      // Deduplicate identical write without bumping revision or touching host settings.
      const dedupReply = (await invokeBoard({ action: 'rememberBoardView', boardView: firstView }))
        .data
      assert.equal(dedupReply.revision, firstReply.revision)
      assert.equal(boardHostApplies.length, 0)

      // Reject invalid boardView payloads and reject boardView inside ordinary patch.
      for (const badView of [
        null,
        {},
        { placement: 'side', newSession: 'last' },
        { placement: 'top', newSession: 'last', lastOpen: true },
        { placement: 'floating', newSession: 'always', lastOpen: true },
        { placement: 'floating', newSession: 'off', lastOpen: 'yes' },
        { placement: 'floating', newSession: 'off', lastOpen: false, extra: 1 },
        ...[259, 561, 300.5, '320', null].map((width) => ({ ...firstView, width })),
      ]) {
        assert.equal(
          (await invokeBoard({ action: 'rememberBoardView', boardView: badView })).error,
          'invalid_request',
        )
      }
      assert.equal(
        (
          await invokeBoard({
            action: 'rememberBoardView',
            boardView: firstView,
            extra: true,
          })
        ).error,
        'invalid_request',
      )
      assert.equal(
        (await invokeBoard({ action: 'patch', patch: { boardView: firstView } })).error,
        'unexpected_field',
      )

      // Rapid sequential writes + interleaved preference patch preserve final boardView state.
      const finalView = { placement: 'floating', newSession: 'off', lastOpen: false, width: 384 }
      const [r1, r2, r3] = await Promise.all([
        boardSettings.rememberBoardView({ placement: 'side', newSession: 'wide', lastOpen: true }),
        boardSettings.handle(0, 99, {
          action: 'patch',
          patch: { general: { language: 'zh-CN', restoreLastSession: false } },
        }),
        boardSettings.rememberBoardView(finalView),
      ])
      assert.ok(r3.revision > r1.revision)
      assert.equal(r2.general.language, 'zh-CN')
      assert.deepEqual(r3.boardView, finalView)

      // Reload verifies boardView survives restoreLastSession: false and preserves language.
      const reloadedBoard = new LiveSettings(boardProfile, 'en')
      await reloadedBoard.load()
      const reloadedBoardWire = await reloadedBoard.handle(0, 1, get)
      assert.deepEqual(reloadedBoardWire.boardView, finalView)
      assert.equal(reloadedBoardWire.general.language, 'zh-CN')
      assert.equal(reloadedBoardWire.general.restoreLastSession, false)

      // Corrupt on-disk boardView does not block startup or clobber other settings.
      const boardDisk = JSON.parse(await readFile(join(boardProfile, 'settings.json'), 'utf8'))
      await writeFile(
        join(boardProfile, 'settings.json'),
        JSON.stringify({ ...boardDisk, boardView: { placement: 'broken', lastOpen: 1 } }) + '\n',
      )
      const recoveredBoard = new LiveSettings(boardProfile, 'en')
      await recoveredBoard.load()
      const recoveredBoardWire = await recoveredBoard.handle(0, 1, get)
      assert.equal(recoveredBoardWire.boardView, null)
      assert.equal(recoveredBoardWire.general.language, 'zh-CN')

      // Legacy profile missing boardView loads cleanly without migration.
      delete boardDisk.boardView
      await writeFile(join(boardProfile, 'settings.json'), JSON.stringify(boardDisk) + '\n')
      const legacyNoBoard = new LiveSettings(boardProfile, 'en')
      await legacyNoBoard.load()
      assert.equal((await legacyNoBoard.handle(0, 1, get)).boardView, null)

      // W24-T: restoreLastSession cleanup handler runs on committed true->false and before
      // persisted false->true re-enable (guarding cross-process failed purges), never on no-ops
      // or rolled-back writes, and surfaces failures explicitly.
      let disableCalls = 0
      let failDisable = false
      const unsubRestore = boardSettings.onRestoreLastSessionDisable(async () => {
        disableCalls += 1
        if (failDisable) throw new Error('purge failed')
      })
      // boardSettings starts at restoreLastSession=false -> re-enabling runs pre-enable cleanup once.
      await boardSettings.handle(0, 100, {
        action: 'patch',
        patch: { general: { restoreLastSession: true } },
      })
      assert.equal(disableCalls, 1)
      // Normal enabled true->true patch (e.g. changing language) must never purge drafts.
      await boardSettings.handle(0, 1001, {
        action: 'patch',
        patch: { general: { language: 'en', restoreLastSession: true } },
      })
      assert.equal(disableCalls, 1)
      await boardSettings.handle(0, 101, {
        action: 'patch',
        patch: { general: { restoreLastSession: false } },
      })
      assert.equal(disableCalls, 2)
      // No-op false->false does not re-run.
      await boardSettings.handle(0, 102, {
        action: 'patch',
        patch: { general: { restoreLastSession: false } },
      })
      assert.equal(disableCalls, 2)
      // Failure on false->true keeps restoreLastSession=false and rejects explicitly.
      failDisable = true
      await assert.rejects(
        () =>
          boardSettings.handle(0, 103, {
            action: 'patch',
            patch: { general: { restoreLastSession: true } },
          }),
        { code: 'request_failed' },
      )
      assert.equal(disableCalls, 3)
      assert.equal(boardSettings.snapshot().general.restoreLastSession, false)
      // Once cleanup succeeds, re-enable commits true, then a failing true->false keeps false and rejects.
      failDisable = false
      await boardSettings.handle(0, 1031, {
        action: 'patch',
        patch: { general: { restoreLastSession: true } },
      })
      assert.equal(disableCalls, 4)
      assert.equal(boardSettings.snapshot().general.restoreLastSession, true)
      failDisable = true
      await assert.rejects(
        () =>
          boardSettings.handle(0, 104, {
            action: 'patch',
            patch: { general: { restoreLastSession: false } },
          }),
        { code: 'request_failed' },
      )
      assert.equal(disableCalls, 5)
      assert.equal(boardSettings.snapshot().general.restoreLastSession, false)
      failDisable = false
      unsubRestore()
      await boardSettings.handle(0, 105, {
        action: 'patch',
        patch: { general: { restoreLastSession: true } },
      })
      await boardSettings.handle(0, 106, {
        action: 'patch',
        patch: { general: { restoreLastSession: false } },
      })
      assert.equal(disableCalls, 5)

      // W25-O: terminalDock persistence validates placement/height, rounds finite heights,
      // deduplicates, never writes host settings, preserves boardView/W24-T/other preferences,
      // and ignores corrupt or missing on-disk values without blocking startup.
      assert.equal((await invokeBoard(get)).data.terminalDock, null)
      const beforeHostApplies = boardHostApplies.length
      const dockReply = (
        await invokeBoard({
          action: 'rememberTerminalDock',
          terminalDock: { placement: 'bottom', height: 312.6 },
        })
      ).data
      assert.equal(dockReply.remembered, true)
      assert.deepEqual(dockReply.terminalDock, { placement: 'bottom', height: 313 })
      assert.equal(boardHostApplies.length, beforeHostApplies)

      // Deduplicate identical normalized write without bumping revision.
      const dockDedup = (
        await invokeBoard({
          action: 'rememberTerminalDock',
          terminalDock: { placement: 'bottom', height: 313 },
        })
      ).data
      assert.equal(dockDedup.revision, dockReply.revision)

      // Reject invalid terminalDock payloads and reject terminalDock inside ordinary patch.
      for (const badDock of [
        null,
        {},
        { placement: 'bottom' },
        { placement: 'top', height: 260 },
        { placement: 'bottom', height: 139 },
        { placement: 'bottom', height: 2401 },
        { placement: 'bottom', height: '260' },
        { placement: 'side', height: 260, open: true },
      ]) {
        assert.equal(
          (await invokeBoard({ action: 'rememberTerminalDock', terminalDock: badDock })).error,
          'invalid_request',
        )
      }
      assert.equal(
        (
          await invokeBoard({
            action: 'rememberTerminalDock',
            terminalDock: { placement: 'side', height: 260 },
            extra: 1,
          })
        ).error,
        'invalid_request',
      )
      assert.equal(
        (
          await invokeBoard({
            action: 'patch',
            patch: { terminalDock: { placement: 'bottom', height: 260 } },
          })
        ).error,
        'unexpected_field',
      )

      // Concurrent terminalDock + boardView + preference patch serialize cleanly without loss.
      const finalDock = { placement: 'side', height: 420 }
      const [td1, bv1, td2] = await Promise.all([
        boardSettings.rememberTerminalDock({ placement: 'bottom', height: 280 }),
        boardSettings.rememberBoardView({ placement: 'side', newSession: 'last', lastOpen: true }),
        boardSettings.rememberTerminalDock(finalDock),
      ])
      assert.ok(td2.revision > td1.revision)
      assert.deepEqual(bv1.boardView, { placement: 'side', newSession: 'last', lastOpen: true })
      assert.deepEqual(td2.terminalDock, finalDock)

      // Reload persists terminalDock alongside boardView and language (even with restoreLastSession off).
      const reloadedDock = new LiveSettings(boardProfile, 'en')
      await reloadedDock.load()
      const reloadedDockWire = await reloadedDock.handle(0, 1, get)
      assert.deepEqual(reloadedDockWire.terminalDock, finalDock)
      assert.deepEqual(reloadedDockWire.boardView, {
        placement: 'side',
        newSession: 'last',
        lastOpen: true,
      })

      // Corrupt on-disk terminalDock falls back to null without losing boardView or other settings.
      const dockDisk = JSON.parse(await readFile(join(boardProfile, 'settings.json'), 'utf8'))
      await writeFile(
        join(boardProfile, 'settings.json'),
        JSON.stringify({ ...dockDisk, terminalDock: { placement: 'left', height: -50 } }) + '\n',
      )
      const recoveredDock = new LiveSettings(boardProfile, 'en')
      await recoveredDock.load()
      const recoveredDockWire = await recoveredDock.handle(0, 1, get)
      assert.equal(recoveredDockWire.terminalDock, null)
      assert.deepEqual(recoveredDockWire.boardView, {
        placement: 'side',
        newSession: 'last',
        lastOpen: true,
      })

      // Legacy profile missing terminalDock loads cleanly as null.
      delete dockDisk.terminalDock
      await writeFile(join(boardProfile, 'settings.json'), JSON.stringify(dockDisk) + '\n')
      const legacyNoDock = new LiveSettings(boardProfile, 'en')
      await legacyNoDock.load()
      assert.equal((await legacyNoDock.handle(0, 1, get)).terminalDock, null)
    } finally {
      await boardClient.close()
      await rm(boardProfile, { recursive: true, force: true, maxRetries: 3 })
    }

    // Failed registration rolls back partial host updates, avoids persisting unapplied
    // probes, keeps workspace metadata writable when rollback succeeds, and disables
    // metadata writes if rollback also fails.
    const failProfile = await mkdtemp(join(tmpdir(), 'gpui-bind-rollback-'))
    try {
      const failSettings = new LiveSettings(failProfile, 'en')
      await failSettings.load()
      const savedBoard = { placement: 'floating', newSession: 'wide', lastOpen: false }
      const savedDock = { placement: 'bottom', height: 240 }
      await failSettings.rememberBoardView(savedBoard)
      await failSettings.rememberTerminalDock(savedDock)

      const initialHost = failSettings.host()
      let hostState = structuredClone(initialHost)
      const bindApplyCalls = []
      await assert.rejects(() =>
        failSettings.bind(
          async (next) => {
            bindApplyCalls.push(next)
            // Mirror AgentHost.updateSettings: mutate host state before failing on candidate.
            hostState = next
            if (next.initialSetupDone) throw new Error(canary)
          },
          ['codex'],
        ),
      )
      assert.equal(bindApplyCalls.length, 2)
      assert.equal(bindApplyCalls[0].initialSetupDone, true)
      assert.equal(bindApplyCalls[1].initialSetupDone, false)
      assert.deepEqual(hostState, initialHost)
      assert.equal(failSettings.defaultAgent(), null)
      assert.throws(() => failSettings.trustedSnapshot(), { code: 'operation_restricted' })

      const updatedDock = { placement: 'side', height: 280 }
      assert.deepEqual(
        (await failSettings.rememberTerminalDock(updatedDock)).terminalDock,
        updatedDock,
      )
      const failDiskText = await readFile(join(failProfile, 'settings.json'), 'utf8')
      assert(!failDiskText.includes(canary))
      const failDisk = JSON.parse(failDiskText)
      assert.equal(failDisk.detected, undefined)
      assert.equal(failDisk.general.defaultAgent, null)
      assert.deepEqual(failDisk.boardView, savedBoard)
      assert.deepEqual(failDisk.terminalDock, updatedDock)

      let rollbackFailCalls = 0
      await assert.rejects(() =>
        failSettings.bind(async () => {
          rollbackFailCalls += 1
          throw new Error(canary)
        }, ['codex']),
      )
      assert.equal(rollbackFailCalls, 2)
      for (const write of [
        () => failSettings.remember('local-session'),
        () => failSettings.rememberProject(null),
        () => failSettings.rememberSplit(null),
        () => failSettings.rememberBoardView(savedBoard),
        () => failSettings.rememberTerminalDock(savedDock),
      ]) {
        await assert.rejects(write, { code: 'operation_restricted' })
      }
      await assert.rejects(() => failSettings.handle(0, 1, get), { code: 'request_failed' })
      assert.deepEqual(
        JSON.parse(await readFile(join(failProfile, 'settings.json'), 'utf8')),
        failDisk,
      )
    } finally {
      await rm(failProfile, { recursive: true, force: true, maxRetries: 3 })
    }

    // Account sync & privacy listeners: local changes notify sync without looping on
    // sync-originated patches, and privacy.hideAccount emits real-time updates.
    const syncNotifyProfile = await mkdtemp(join(tmpdir(), 'kettu-live-settings-sync-'))
    try {
      const syncSettings = new LiveSettings(syncNotifyProfile, 'en')
      await syncSettings.load()
      await syncSettings.bind(async () => {})
      let localSyncHits = 0
      const privacyEvents = []
      const offSync = syncSettings.onLocalSyncChange(() => {
        localSyncHits += 1
      })
      const offPrivacy = syncSettings.onPrivacyChange((hidden) => {
        privacyEvents.push(hidden)
      })
      await syncSettings.handle(0, 1, { action: 'patch', patch: { appearance: { zoom: 1.1 } } })
      assert.equal(localSyncHits, 1)
      assert.deepEqual(privacyEvents, [])

      // Sync-applied external patch must NOT re-trigger onLocalSyncChange (no feedback loop).
      await syncSettings.applyExternalPatch({ appearance: { zoom: 1.25 } }, { fromSync: true })
      assert.equal(localSyncHits, 1)
      assert.equal(syncSettings.snapshot().appearance.zoom, 1.25)

      // Host-initiated non-sync external patch DOES notify local sync.
      await syncSettings.applyExternalPatch({ appearance: { zoom: 1.5 } })
      assert.equal(localSyncHits, 2)

      // Toggling privacy.hideAccount fires onPrivacyChange immediately.
      await syncSettings.mutate((cur) => ({ ...cur, privacy: { hideAccount: true } }))
      await syncSettings.mutate((cur) => ({ ...cur, privacy: { hideAccount: false } }))
      assert.deepEqual(privacyEvents, [true, false])
      offSync()
      offPrivacy()
      await syncSettings.mutate((cur) => ({ ...cur, privacy: { hideAccount: true } }))
      assert.deepEqual(privacyEvents, [true, false])
    } finally {
      await rm(syncNotifyProfile, { recursive: true, force: true, maxRetries: 3 })
    }

    // Legacy on-disk preferences with retired keys (e.g. appearance.sidebarPins) or
    // older migrated shapes (e.g. codeSize offsets, incomplete toolbar/sidebar lists)
    // must load cleanly, ignore host-only keys placed inside desktop sections, and
    // still fail closed on unknown top-level sections or corrupt known fields.
    const legacyProfile = await mkdtemp(join(tmpdir(), 'kettu-live-settings-legacy-'))
    try {
      const legacyFile = join(legacyProfile, 'settings.json')
      await writeFile(
        legacyFile,
        JSON.stringify({
          version: 1,
          general: {
            language: 'zh-CN',
            scratchRoot: '/should-not-apply',
            agentPasswords: true,
          },
          appearance: {
            sidebarPins: 'byHost',
            textSize: 'default',
            codeSize: -1,
            zoom: 1.1,
            sidebarOrder: ['overview', 'artifacts'],
            toolbarLeft: ['pin'],
            toolbarRight: ['search', 'settings'],
            toolbarHidden: ['overview'],
          },
          bots: {
            maxConcurrent: 2,
            archivedWorkRetentionDays: 30,
          },
          terminal: {
            fontSize: 13,
            ctrlCopyPaste: false,
            fontFamily: null,
            shellPath: '/bin/evil',
          },
          git: {
            backgroundFetch: true,
            worktreeRoot: '/should-not-apply',
          },
          browser: {
            defaultEngine: 'builtin',
            proxy: { mode: 'custom', url: 'http://127.0.0.1:8080', noProxy: '' },
          },
          onboarding: { done: true, step: 'welcome' },
        }) + '\n',
      )
      const legacySettings = new LiveSettings(legacyProfile, 'en')
      await legacySettings.load()
      const loadedSnap = legacySettings.snapshot()
      assert.equal(loadedSnap.general.language, 'zh-CN')
      assert.equal(loadedSnap.general.scratchRoot, null)
      assert.equal(loadedSnap.general.agentPasswords, false)
      assert.equal(loadedSnap.appearance.textSize, 15)
      assert.equal(loadedSnap.appearance.codeSize, 11)
      assert.equal(loadedSnap.appearance.zoom, 1.1)
      assert.equal(loadedSnap.appearance.sidebarOrder.includes('remoteDesktop'), true)
      assert.equal(loadedSnap.appearance.toolbarRight.includes('activity'), true)
      assert.equal(loadedSnap.bots.maxConcurrent, 2)
      assert.equal(loadedSnap.terminal.shellPath, undefined)
      assert.equal(loadedSnap.git.worktreeRoot, null)
      assert.equal(loadedSnap.browser.proxy.mode, 'follow')

      // Saving cleans up retired keys from settings.json.
      await legacySettings.bind(async () => {})
      await legacySettings.handle(0, 1, {
        action: 'patch',
        patch: { general: { language: 'en' } },
      })
      const cleanedOnDisk = JSON.parse(await readFile(legacyFile, 'utf8'))
      assert.equal('sidebarPins' in cleanedOnDisk.appearance, false)
      assert.equal('archivedWorkRetentionDays' in cleanedOnDisk.bots, false)

      // Unknown top-level section still fails closed.
      await writeFile(
        legacyFile,
        JSON.stringify({
          version: 1,
          proxy: { mode: 'custom', url: 'http://127.0.0.1:8080', noProxy: '' },
        }) + '\n',
      )
      const unknownSection = new LiveSettings(legacyProfile, 'en')
      await assert.rejects(() => unknownSection.load(), {
        name: 'PreviewError',
        code: 'host_start_failed',
      })

      // Live IPC settings.patch remains strict against retired keys and invalid replyCards modes.
      await assert.rejects(
        () =>
          legacySettings.handle(0, 2, {
            action: 'patch',
            patch: { appearance: { sidebarPins: 'byHost' } },
          }),
        { name: 'PreviewError', code: 'unexpected_field' },
      )
      await assert.rejects(
        () =>
          legacySettings.handle(0, 3, {
            action: 'patch',
            patch: { general: { replyCards: 'invalid' } },
          }),
        { name: 'PreviewError', code: 'invalid_request' },
      )
    } finally {
      await rm(legacyProfile, { recursive: true, force: true, maxRetries: 3 })
    }
  } finally {
    registration.resolve()
    await client.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const { LiveSettings, LiveClient } = await load('live-client.ts')
    await verifyLiveSettings(LiveSettings, LiveClient)
  })
  console.log('Live settings checks passed.')
}
