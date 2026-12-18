// Run alone with `node native/desktop/preview/live-usage.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

const SECRET = 'secret-credential-canary-9182'
const EMAIL = 'private-user@example.com'
const LOG_PATH = '/home/private/.claude/projects/secret.jsonl'

function parts(overrides = {}) {
  return {
    input: 1000,
    output: 500,
    reasoning: 0,
    cacheRead: 2000,
    cacheWrite: 300,
    requests: 4,
    turns: 2,
    cost: 0.12,
    unpricedTokens: 0,
    cacheSaved: 0.04,
    ...overrides,
  }
}

export async function verifyLiveUsage(UsageService) {
  const registeredProject = path.resolve('registered-project')
  const logProject = path.resolve('logged-project')
  const calls = []
  const emitted = []
  let failSummary = false
  let failSync = false
  let summaryFirst = Date.now() - 40 * 86_400_000

  const makeSummary = (params) => ({
    days: [
      { day: Math.max(0, params.dayStarts.length - 2), agentId: 'codex', ...parts() },
      { day: 0, agentId: 'fake-agent', ...parts({ input: 9999 }) },
    ],
    clock: params.clock
      ? [
          { hour: 14, agentId: 'codex', ...parts() },
          { hour: 9, agentId: 'fake-agent', ...parts() },
        ]
      : [],
    models: [
      { agentId: 'codex', model: 'gpt-5.2-codex', ...parts() },
      { agentId: 'fake-agent', model: 'fake-model', ...parts() },
    ],
    projects: [
      { agentId: 'codex', project: logProject, scratch: false, ...parts() },
      { agentId: 'codex', project: '/tmp/scratch', scratch: true, ...parts({ input: 50 }) },
      { agentId: 'fake-agent', project: LOG_PATH, scratch: false, ...parts() },
    ],
    sources: { codex: 'log', 'fake-agent': 'kettu' },
    first: summaryFirst,
    agents: ['codex', 'fake-agent'],
    pricesAsOf: '2026-04-01',
  })

  const rawStatus = {
    fromComputer: true,
    scanning: null,
    recordSince: 1_700_000_000_000,
    unavailable: false,
    logs: [
      {
        agentId: 'codex',
        locations: [LOG_PATH],
        found: true,
        rows: 12,
        first: 1_700_000_000_000,
        last: 1_700_100_000_000,
        syncedAt: 1_700_100_000_000,
        error: SECRET,
      },
      {
        agentId: 'fake-agent',
        locations: [LOG_PATH],
        found: true,
        rows: 5,
        first: 1,
        last: 2,
        syncedAt: 2,
        error: null,
      },
    ],
  }

  const rawAgents = [
    {
      id: 'codex',
      name: 'Codex',
      harnessId: 'codex',
      harnessName: 'Codex',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'ready',
      account: { kind: 'account', label: 'ChatGPT Plus', tier: 'Plus', email: EMAIL },
      apiKey: { set: true, providers: false },
      limits: [
        {
          window: 'seven_day',
          label: 'Weekly',
          usedPercent: 34,
          resetsAt: 1_900_000_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
        {
          window: 'five_hour',
          label: '5-hour',
          usedPercent: 19,
          resetsAt: 1_800_010_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
      ],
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
      state: 'ready',
      account: { kind: 'account', label: 'AI Ultra', email: EMAIL },
      limits: [
        {
          window: 'five_hour_gemini_models',
          label: '5-hour · Gemini Models',
          usedPercent: 7,
          resetsAt: 1_900_000_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
        {
          window: 'seven_day_gemini_models',
          label: 'Weekly · Gemini Models',
          usedPercent: 65,
          resetsAt: 1_900_000_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
        {
          window: 'five_hour_claude_and_gpt_models',
          label: '5-hour · Claude and GPT Models',
          usedPercent: 0,
          resetsAt: 1_900_000_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
        {
          window: 'seven_day_claude_and_gpt_models',
          label: 'Weekly · Claude and GPT Models',
          usedPercent: 52,
          resetsAt: 1_900_000_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
      ],
    },
    {
      id: 'fake-agent',
      name: 'Fake',
      harnessId: 'fake-agent',
      harnessName: 'Fake',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'ready',
      account: { kind: 'account', label: 'Fake Pro', email: EMAIL },
      limits: [
        {
          window: 'five_hour',
          label: '5-hour',
          usedPercent: 50,
          resetsAt: 1_800_010_000_000,
          state: 'ok',
          observedAt: 1_800_000_000_000,
        },
      ],
    },
  ]

  const ctx = {
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'usage.status':
            return rawStatus
          case 'usage.summary':
            if (failSummary) throw new Error(SECRET)
            return makeSummary(params)
          case 'usage.sync':
            if (failSync) throw new Error(SECRET)
            return
          case 'agents.list':
            return rawAgents
          case 'agents.refreshLimits':
            return
          default:
            throw new Error('Unexpected method ' + method)
        }
      },
    },
    project(p) {
      if (p === registeredProject) return registeredProject
      const err = new Error('project_unavailable')
      err.name = 'PreviewError'
      err.code = 'project_unavailable'
      throw err
    },
    session() {
      throw new Error('UsageService must not require a bound session')
    },
    emit(id, data) {
      const text = JSON.stringify(data)
      assert.ok(!text.includes(SECRET), 'Emitted event leaked secret')
      assert.ok(!text.includes(EMAIL), 'Emitted event leaked email')
      assert.ok(!text.includes(LOG_PATH), 'Emitted event leaked log path')
      emitted.push({ id, data })
    },
  }

  const service = new UsageService(ctx)

  // 1. Strict whitelist validation without touching host port.
  for (const [bad, code] of [
    [null, 'invalid_request'],
    [[], 'invalid_request'],
    [{}, 'invalid_request'],
    [{ action: 'clearRecord' }, 'unsupported_op'],
    [{ action: 'reimport' }, 'unsupported_op'],
    [{ action: 'status', extra: 1 }, 'unexpected_field'],
    [{ action: 'limits', extra: 1 }, 'unexpected_field'],
    [{ action: 'limits', refresh: 'yes' }, 'invalid_request'],
    [{ action: 'limits', agentId: 'fake-agent' }, 'invalid_request'],
    [{ action: 'load' }, 'invalid_request'],
    [{ action: 'load', range: '14' }, 'invalid_request'],
    [{ action: 'load', range: '7', scope: 'all' }, 'invalid_request'],
    [{ action: 'load', range: '7', extra: true }, 'unexpected_field'],
    [{ action: 'load', range: '7', model: 'bad\u0000model' }, 'invalid_request'],
    [{ action: 'load', range: '7', model: 'a'.repeat(513) }, 'invalid_request'],
    [{ action: 'load', range: '7', firstDay: 7 }, 'invalid_request'],
    [{ action: 'load', range: '7', project: '/unregistered/folder' }, 'project_unavailable'],
  ]) {
    const before = calls.length
    await assert.rejects(() => service.handle(0, 1, bad), { name: 'PreviewError', code })
    assert.equal(
      calls.length,
      before,
      `Invalid request should not call host: ${JSON.stringify(bad)}`,
    )
  }

  // 2. Status action strips log paths, raw errors and fake-agent.
  const statusRes = await service.handle(0, 2, { action: 'status' })
  const statusJson = JSON.stringify(statusRes)
  assert.ok(!statusJson.includes(SECRET))
  assert.ok(!statusJson.includes(LOG_PATH))
  assert.ok(!statusJson.includes('fake-agent'))
  assert.equal(statusRes.action, 'status')
  assert.equal(statusRes.status.fromComputer, true)
  assert.deepEqual(statusRes.status.foundAgents, ['codex'])
  assert.equal(statusRes.status.hasLogError, true)

  // 3. Load for '1' (Today) is read-only (never calls usage.sync) and fetches hourly + sameTime.
  calls.length = 0
  const todayRes = await service.handle(0, 3, { action: 'load', range: '1', scope: 'computer' })
  const todayJson = JSON.stringify(todayRes)
  assert.ok(!todayJson.includes(SECRET))
  assert.ok(!todayJson.includes(EMAIL))
  assert.ok(!todayJson.includes(LOG_PATH))
  assert.ok(!todayJson.includes('fake-agent'))
  assert.equal(
    calls.some(([m]) => m === 'usage.sync'),
    false,
    'Read-only load must never call usage.sync',
  )
  assert.equal(
    calls.filter(([m]) => m === 'usage.summary').length,
    3,
    'Today range should query daily/heatmap, hourly, and yesterday sameTime',
  )
  assert.equal(todayRes.action, 'load')
  assert.equal(todayRes.compareKind, 'sameTime')
  assert.ok(todayRes.clockFrom < todayRes.rangeFrom, 'Today clock range should cover 30 days')
  assert.equal(todayRes.clockTo, todayRes.rangeTo)
  assert.ok(Array.isArray(todayRes.unreportedAgents))
  assert.ok(Array.isArray(todayRes.hourStarts) && todayRes.hourStarts.length >= 24)
  assert.ok(todayRes.hoursSummary !== null)
  assert.ok(todayRes.sameTimeSummary !== null)
  assert.deepEqual(todayRes.summary.agents, ['codex'])
  assert.equal(todayRes.limits.length, 2)
  assert.equal(todayRes.limits[0].name, 'Codex')
  assert.deepEqual(
    todayRes.limits[0].limits.map((l) => l.pool),
    [null, null],
  )
  assert.deepEqual(
    todayRes.limits[1].limits.map((l) => [l.window, l.pool]),
    [
      ['five_hour_gemini_models', 'Gemini'],
      ['five_hour_claude_and_gpt_models', 'Claude & GPT'],
      ['seven_day_gemini_models', 'Gemini'],
      ['seven_day_claude_and_gpt_models', 'Claude & GPT'],
    ],
  )
  assert.equal(todayRes.limits[0].tier, 'ChatGPT Plus')
  assert.deepEqual(
    todayRes.limits[0].limits.map((l) => l.window),
    ['five_hour', 'seven_day'],
  )
  // Scratch project path is cleared; named project carries basename.
  assert.equal(todayRes.summary.projects[0].project, logProject)
  assert.equal(todayRes.summary.projects[0].name, 'logged-project')
  assert.equal(todayRes.summary.projects[1].project, null)
  assert.equal(todayRes.summary.projects[1].scratch, true)

  // 4. Drill-down allows both seen log projects, registered projects, and '' (no project).
  calls.length = 0
  await service.handle(0, 4, {
    action: 'load',
    range: '7',
    scope: 'kettu',
    project: logProject,
    model: 'gpt-5.2-codex',
  })
  const summaryCall = calls.find(([m]) => m === 'usage.summary')
  assert.equal(summaryCall[1].scope, 'kettu')
  assert.equal(summaryCall[1].project, logProject)
  assert.equal(summaryCall[1].model, 'gpt-5.2-codex')

  await service.handle(0, 5, { action: 'load', range: '30', project: registeredProject })
  await service.handle(0, 6, { action: 'load', range: '30', project: '', model: '' })

  // 5. 'all' range performs second pass when summary.first moves start earlier than today.
  calls.length = 0
  const allRes = await service.handle(0, 7, { action: 'load', range: 'all' })
  assert.equal(
    calls.filter(([m]) => m === 'usage.summary').length,
    2,
    'All-time range should expand on pass 2 when summary.first is earlier than today',
  )
  assert.equal(allRes.compareKind, 'since')
  assert.ok(allRes.rangeFrom < allRes.today)

  // 6. Explicit sync action triggers usage.sync then reloads snapshot.
  calls.length = 0
  const syncRes = await service.handle(0, 8, { action: 'sync', range: '7' })
  assert.equal(syncRes.action, 'sync')
  assert.equal(calls[0][0], 'usage.sync')

  // 7. Host errors are mapped to safe codes without leaking raw error messages.
  failSummary = true
  await assert.rejects(
    () => service.handle(0, 9, { action: 'load', range: '7' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failSummary = false

  failSync = true
  await assert.rejects(
    () => service.handle(0, 10, { action: 'sync', range: '7' }),
    (err) => {
      assert.equal(err.name, 'PreviewError')
      assert.equal(err.code, 'request_failed')
      assert.ok(!err.message.includes(SECRET))
      return true
    },
  )
  failSync = false

  // 8. Lightweight limits action returns cards without touching usage.summary and supports refresh.
  calls.length = 0
  const limitsRes = await service.handle(0, 12, { action: 'limits' })
  assert.equal(limitsRes.action, 'limits')
  assert.equal(
    calls.some(([m]) => m === 'usage.summary'),
    false,
    'Lightweight limits load must not query usage.summary',
  )
  assert.equal(limitsRes.limits.length, 2)
  assert.equal(limitsRes.limits[0].agentName, 'Codex')
  assert.equal(limitsRes.limits[1].limits[0].kind, 'five_hour')
  assert.equal(limitsRes.limits[1].limits[0].scope, 'Gemini Models')

  calls.length = 0
  await service.handle(0, 13, { action: 'limits', refresh: true, agentId: 'antigravity' })
  assert.ok(
    calls.some(([m, p]) => m === 'agents.refreshLimits' && p?.agentId === 'antigravity'),
    'refresh:true with agentId should trigger agents.refreshLimits for that agent',
  )

  // Balance-only agent emits a plan card for the sidebar balance display.
  emitted.length = 0
  service.receive({
    type: 'agent.status',
    status: {
      id: 'deepseek',
      name: 'DeepSeek',
      harnessId: 'deepseek',
      harnessName: 'DeepSeek',
      isDefault: true,
      registered: true,
      hidden: false,
      disabled: false,
      state: 'ready',
      limits: [],
      balances: [{ label: 'Top-up', amount: 12.5, currency: 'CNY' }],
    },
  })
  assert.equal(emitted.length, 1)
  assert.equal(emitted[0].data.event, 'limits')
  assert.equal(emitted[0].data.cards.length, 1)
  assert.equal(emitted[0].data.cards[0].balances[0].amount, 12.5)

  // 9. Host events emit sanitized payloads and stop after close().
  emitted.length = 0
  service.receive({ type: 'usage.changed' })
  service.receive({ type: 'usage.status', status: rawStatus })
  service.receive({ type: 'agent.status', status: rawAgents[0] })
  service.receive({ type: 'agent.status', status: rawAgents[2] })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    ['changed', 'status', 'limits'],
  )
  assert.equal(emitted[2].data.cards.length, 1)

  await service.close()
  emitted.length = 0
  service.receive({ type: 'usage.changed' })
  assert.equal(emitted.length, 0)
  await assert.rejects(() => service.handle(0, 11, { action: 'status' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-usage.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveUsage(module.UsageService)
  console.log('Live usage checks passed.')
}
