// Exercise the actual private-pipe dispatcher with a temporary profile. No
// network, real agent, terminal or user repository is involved in these checks.
import assert from 'node:assert/strict'
import { link, mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setImmediate } from 'node:timers/promises'

export async function verifyLiveSettings(LiveSettings, LiveClient) {
  const profile = await mkdtemp(join(tmpdir(), 'gpui-preferences-'))
  const settings = new LiveSettings(profile, 'en')
  const file = join(profile, 'settings.json')
  const calls = []
  const applied = []
  const frames = []
  const canary = 'private-host-field-041'
  let gate
  const registration = Promise.withResolvers()
  let rejectHost = false
  const knownProject = join(profile, 'demo-project')
  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [{ path: knownProject, name: 'Demo', missing: false }]
        case 'agents.list':
          return []
        case 'agents.options':
          return []
        case 'agents.lightAgents':
          return { agents: [] }
        case 'sessions.idleRelease':
          return {
            memory: 'plenty',
            rule: { now: false, outOfView: 5, inView: 30, limit: null },
            fallback: [],
          }
        case 'sessions.list':
          return [{ origin: 'user', id: 'local-session', agentId: 'codex' }]
        case 'usage.status':
          return {
            scanning: null,
            recordSince: 100,
            unavailable: false,
            fromComputer: false,
            logs: [{ agentId: 'codex', rows: 10, locations: [canary], error: canary }],
          }
        case 'usage.total':
          return { total: 5432, cost: 0.04, unpricedTokens: 123, private: canary }
        case 'usage.sync':
          throw new Error(canary)
        case 'usage.clearRecord':
          return
        default:
          assert.fail('Unexpected agent host request')
      }
    },
  }
  const client = new LiveClient(
    port,
    (frame) => {
      assert(!JSON.stringify(frame).includes(canary))
      frames.push(frame)
    },
    { profile, settings, agentsReady: () => registration.promise },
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
    assert.equal(frames.length, 1)
    return frames.shift()
  }
  try {
    const scan = new LiveSettings(profile, 'en')
    assert.equal(scan.host().initialSetupDone, false)
    const updates = []
    await scan.bind(async (next) => updates.push(next), ['antigravity', 'codex'])
    assert.equal(updates.length, 1)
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
    await rm(file)
    await settings.load()
    await settings.bind(async (next) => {
      if (gate) await gate
      if (rejectHost && next.git.backgroundFetch) throw new Error(canary)
      applied.push(next)
    })
    await client.start()
    assert.equal(frames.shift().op, 'catalog')
    const get = { action: 'get' }
    const initial = (await invoke(get)).data
    assert.equal(initial.general.language, 'system')
    assert.equal(initial.usage.fromComputer, false)
    assert.equal(initial.general.sessionTitles, false)
    assert.equal(initial.cloud.enabled, true)
    assert.equal(initial.lastSession, null)
    assert.equal(initial.lastProject, null)
    // Restoring the workspace can read preferences during discovery, but writes
    // must wait until the host accepts updates for the registered agents.
    send({ action: 'patch', patch: { general: { language: 'en' } } })
    await setImmediate()
    assert.deepEqual(frames, [])
    assert.deepEqual(applied, [])
    registration.resolve()
    await client.drain()
    assert.equal(frames.shift().data.general.language, 'en')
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
    await setImmediate()
    assert.deepEqual(
      frames.map((f) => f.token),
      [other],
    )
    release()
    await client.drain()
    gate = undefined
    assert.deepEqual(
      frames.map((f) => f.token),
      [other, update, read],
    )
    assert.equal(frames[2].data.general.language, 'zh-CN')
    frames.length = 0
    assert.equal(settings.locale(), 'zh-CN')
    assert.equal(settings.cloud(), false)
    assert.equal(applied.at(-1).usage.fromComputer, true)
    assert.equal(applied.at(-1).downloadService, false)
    const patch = {
      appearance: { theme: 'dark', zoom: 1.25, sidebarHidden: ['usage'] },
      terminal: { fontSize: 14, ctrlCopyPaste: true },
    }
    assert.equal((await invoke({ action: 'patch', patch })).data.terminal.fontSize, 14)
    const written = await readFile(file, 'utf8')
    assert(!written.includes(canary))
    const restored = new LiveSettings(profile, 'en')
    await restored.load()
    assert.deepEqual(await restored.handle(0, 1, get), (await invoke(get)).data)
    rejectHost = true
    const failed = await invoke({ action: 'patch', patch: { git: { backgroundFetch: true } } })
    assert.equal(failed.error, 'request_failed')
    assert.equal((await invoke(get)).data.git.backgroundFetch, false)
    assert.equal(await readFile(file, 'utf8'), written)
    const today = (await invoke({ action: 'today' })).data
    assert.equal(today.total, 5432)
    assert.deepEqual(today.logs, [{ agentId: 'codex', rows: 10, failed: true }])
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
        idleSessions: { release: 'custom', outOfView: 15, inView: 60, limit: 3 },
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
  } finally {
    await client.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}
