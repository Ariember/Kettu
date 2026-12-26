// Run alone with `node native/desktop/preview/live-usage.test.mjs` or pass the bundled class.
import assert from 'node:assert/strict'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'

const SECRET = 'secret-credential-canary-9182'
const EMAIL = 'private-user@example.com'
const LOG_PATH = '/home/private/.claude/projects/secret.jsonl'
const CODEX_IDENTITY_HASH = createHash('sha256')
  .update(`kettu:quota-account:v1\0codex\0${EMAIL.toLowerCase()}`)
  .digest('hex')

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
  const tempProfile = await mkdtemp(path.join(os.tmpdir(), 'kettu-live-usage-test-'))
  try {
    await runVerifyLiveUsage(UsageService, tempProfile)
  } finally {
    await rm(tempProfile, { recursive: true, force: true })
  }
}

async function runVerifyLiveUsage(UsageService, tempProfile) {
  const registeredProject = path.resolve('registered-project')
  const logProject = path.resolve('logged-project')
  const calls = []
  const emitted = []
  let failSummary = false
  let failSync = false
  let failExternal = false
  let unsupportedExternal = false
  let summaryFirst = Date.now() - 40 * 86_400_000

  let rawExternalQuotas = {
    sources: [
      {
        sourceKey: 'provider:relay-1',
        kind: 'provider',
        id: 'relay-1',
        providerId: 'relay-1',
        title: 'Relay Gateway',
        description: 'Pool quotas',
        state: 'ready',
        readAt: 1_800_000_020_000,
        error: null,
        minRefreshSeconds: 60,
      },
      {
        sourceKey: 'plugin:quota-ext:main',
        kind: 'plugin',
        id: 'main',
        pluginId: 'quota-ext',
        title: 'Quota Plugin',
        state: 'error',
        readAt: 1_800_000_010_000,
        error: `Failed with ${SECRET} for ${EMAIL} at ${LOG_PATH}`,
        minRefreshSeconds: 60,
      },
    ],
    cards: [
      // Duplicate of native Codex account (newer reading -> merges into native Codex card).
      {
        key: 'ext:provider:relay-1:codex-dup',
        id: 'codex-dup',
        sourceKey: 'provider:relay-1',
        sourceKind: 'provider',
        sourceTitle: 'Relay Gateway',
        title: 'Codex Duplicate',
        brand: 'codex',
        tier: 'Plus',
        pooled: null,
        accountIdentityHash: CODEX_IDENTITY_HASH,
        limits: [
          {
            window: 'five_hour',
            label: '5-hour',
            usedPercent: 28,
            resetsAt: 1_800_010_000_000,
            state: 'ok',
            observedAt: 1_800_000_050_000,
          },
          {
            window: 'seven_day',
            label: 'Weekly',
            usedPercent: 36,
            resetsAt: 1_900_000_000_000,
            state: 'ok',
            observedAt: 1_800_000_050_000,
          },
        ],
        balances: [],
        state: 'ready',
        error: null,
        observedAt: 1_800_000_050_000,
        route: { providerId: 'relay-1', active: true },
      },
      // Pooled summary card stays in Relay Gateway external section.
      {
        key: 'ext:provider:relay-1:pool-1',
        id: 'pool-1',
        sourceKey: 'provider:relay-1',
        sourceKind: 'provider',
        sourceTitle: 'Relay Gateway',
        title: 'Team Pool',
        brand: 'claude',
        tier: 'Max',
        pooled: { count: 4 },
        accountIdentityHash: null,
        limits: [
          {
            window: 'five_hour',
            label: '5-hour',
            usedPercent: 44,
            resetsAt: 1_800_020_000_000,
            state: 'ok',
            observedAt: 1_800_000_020_000,
          },
        ],
        balances: [{ label: 'Credit', amount: 25.5, currency: 'USD' }],
        state: 'ready',
        error: SECRET,
        observedAt: 1_800_000_020_000,
        route: { providerId: 'relay-1', active: true },
      },
    ],
    updatedAt: 1_800_000_050_000,
  }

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
    profile: tempProfile,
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
          case 'usage.externalQuotas':
            if (unsupportedExternal) throw new Error('Unknown method: usage.externalQuotas')
            if (failExternal) throw new Error(SECRET)
            return structuredClone(rawExternalQuotas)
          case 'usage.refreshExternalQuotas':
            if (unsupportedExternal) throw new Error('Unknown method: usage.refreshExternalQuotas')
            if (failExternal) throw new Error(SECRET)
            rawExternalQuotas = {
              ...rawExternalQuotas,
              updatedAt: rawExternalQuotas.updatedAt + 1000,
            }
            return structuredClone(rawExternalQuotas)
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
    [{ action: 'externalQuotas', extra: 1 }, 'unexpected_field'],
    [{ action: 'refreshExternalQuotas', extra: 1 }, 'unexpected_field'],
    [{ action: 'refreshExternalQuotas', sourceKey: 'bad key!' }, 'invalid_request'],
    [{ action: 'refreshExternalQuotas', force: 'yes' }, 'invalid_request'],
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
  // Newer external Codex reading merged into native Codex card via zero-PII N-to-1 dedup.
  assert.equal(todayRes.limits[0].limits[0].usedPercent, 28)
  assert.equal(todayRes.limits[0].mergedExternalCount, 1)
  assert.equal(todayRes.limits[0].provenance.length, 2)
  // External quotas contain pooled card & error flag without leaking SECRET/EMAIL/LOG_PATH.
  assert.equal(todayRes.externalQuotas.totalMergedCount, 1)
  assert.equal(todayRes.externalQuotas.groups.length, 2)
  const relayGroup = todayRes.externalQuotas.groups.find(
    (g) => g.source.sourceKey === 'provider:relay-1',
  )
  assert.equal(relayGroup.mergedCount, 1)
  assert.equal(relayGroup.cards.length, 1)
  assert.equal(relayGroup.cards[0].pooledCount, 4)
  assert.equal(relayGroup.cards[0].activeRoute, true)
  assert.equal(relayGroup.cards[0].hasError, true)
  const pluginGroup = todayRes.externalQuotas.groups.find(
    (g) => g.source.sourceKey === 'plugin:quota-ext:main',
  )
  assert.equal(pluginGroup.source.state, 'error')
  assert.equal(pluginGroup.source.hasError, true)
  // Scratch project path is cleared; named project carries basename.
  assert.equal(todayRes.summary.projects[0].project, logProject)
  assert.equal(todayRes.summary.projects[0].name, 'logged-project')
  assert.equal(todayRes.summary.projects[1].project, null)
  assert.equal(todayRes.summary.projects[1].scratch, true)

  // 4. Drill-down allows both seen log projects, registered projects, and '' (no project).
  calls.length = 0
  const filtered = await service.handle(0, 4, {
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
  const recent = calls.find(([m, args]) => m === 'usage.summary' && args.scope === 'computer')
  assert.deepEqual(recent[1].dayStarts, filtered.starts.slice(-31))
  assert.equal(recent[1].model, undefined)
  assert.equal(recent[1].project, undefined)
  assert.deepEqual(filtered.recentDays, [{ ...todayRes.summary.days[0], day: 29 }])
  assert.equal(todayRes.recentDays, undefined)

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

  // 8b. Dedicated externalQuotas and refreshExternalQuotas actions + unsupported fallback.
  calls.length = 0
  const extRes = await service.handle(0, 14, { action: 'externalQuotas' })
  const extJson = JSON.stringify(extRes)
  assert.ok(!extJson.includes(SECRET))
  assert.ok(!extJson.includes(EMAIL))
  assert.ok(!extJson.includes(LOG_PATH))
  assert.equal(extRes.action, 'externalQuotas')
  assert.equal(extRes.externalQuotas.groups.length, 2)
  assert.ok(calls.some(([m]) => m === 'usage.externalQuotas'))

  calls.length = 0
  const refreshExtRes = await service.handle(0, 15, {
    action: 'refreshExternalQuotas',
    sourceKey: 'provider:relay-1',
    force: true,
  })
  assert.equal(refreshExtRes.action, 'externalQuotas')
  assert.ok(
    calls.some(
      ([m, p]) =>
        m === 'usage.refreshExternalQuotas' &&
        p?.sourceKey === 'provider:relay-1' &&
        p?.force === true,
    ),
  )

  failExternal = true
  await assert.rejects(() => service.handle(0, 16, { action: 'externalQuotas' }), {
    name: 'PreviewError',
    code: 'request_failed',
  })
  failExternal = false

  unsupportedExternal = true
  const unsupportedRes = await service.handle(0, 17, { action: 'externalQuotas' })
  assert.deepEqual(unsupportedRes.externalQuotas.groups, [])
  unsupportedExternal = false

  // 8c. Custom date range validation, single-day hourly breakdown, and multi-day comparison.
  const nowDate = new Date()
  const todayStart = new Date(
    nowDate.getFullYear(),
    nowDate.getMonth(),
    nowDate.getDate(),
  ).getTime()
  const dayAgo = (n) =>
    new Date(nowDate.getFullYear(), nowDate.getMonth(), nowDate.getDate() - n).getTime()

  await assert.rejects(() => service.handle(0, 18, { action: 'load', range: 'custom' }), {
    name: 'PreviewError',
    code: 'invalid_request',
  })
  await assert.rejects(
    () => service.handle(0, 19, { action: 'load', range: '7', from: dayAgo(6), to: todayStart }),
    { name: 'PreviewError', code: 'unexpected_field' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 20, { action: 'load', range: 'custom', from: todayStart, to: dayAgo(2) }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 21, {
        action: 'load',
        range: 'custom',
        from: todayStart,
        to: dayAgo(-5),
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  const singleCustom = await service.handle(0, 22, {
    action: 'load',
    range: 'custom',
    from: dayAgo(1),
    to: dayAgo(1),
  })
  assert.equal(singleCustom.range, 'custom')
  assert.equal(singleCustom.rangeFrom, dayAgo(1))
  assert.equal(singleCustom.rangeTo, todayStart)
  assert.ok(Array.isArray(singleCustom.hourStarts) && singleCustom.hourStarts.length >= 24)
  assert.ok(singleCustom.hoursSummary !== null)
  assert.equal(singleCustom.compareKind, 'before')

  const multiCustom = await service.handle(0, 23, {
    action: 'load',
    range: 'custom',
    from: dayAgo(10),
    to: dayAgo(4),
  })
  assert.equal(multiCustom.range, 'custom')
  assert.equal(multiCustom.rangeFrom, dayAgo(10))
  assert.equal(multiCustom.rangeTo, dayAgo(3))
  assert.equal(multiCustom.hourStarts, null)
  assert.equal(multiCustom.compareKind, 'before')
  assert.equal(multiCustom.compareFrom, dayAgo(17))
  assert.equal(multiCustom.compareTo, dayAgo(10))

  // 8d. Quota preferences persist to local profile file without modifying shared settings schema.
  await assert.rejects(
    () =>
      service.handle(0, 24, {
        action: 'saveQuotaPrefs',
        quotaSort: 'invalid',
        cardOrder: [],
        ringSources: [],
        collapsedSources: [],
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )
  await assert.rejects(
    () =>
      service.handle(0, 25, {
        action: 'saveQuotaPrefs',
        quotaSort: 'custom',
        cardOrder: ['codex'],
        ringSources: ['../evil-source'],
        collapsedSources: [],
      }),
    { name: 'PreviewError', code: 'invalid_request' },
  )

  const savedPrefs = await service.handle(0, 26, {
    action: 'saveQuotaPrefs',
    quotaSort: 'custom',
    cardOrder: ['antigravity', 'codex', 'codex'],
    ringSources: ['provider:relay-1'],
    collapsedSources: ['plugin:quota-ext:main'],
  })
  assert.equal(savedPrefs.action, 'saveQuotaPrefs')
  assert.deepEqual(savedPrefs.quotaPrefs, {
    quotaSort: 'custom',
    cardOrder: ['antigravity', 'codex'],
    ringSources: ['provider:relay-1'],
    collapsedSources: ['plugin:quota-ext:main'],
  })

  const rawPrefsFile = JSON.parse(
    await readFile(path.join(tempProfile, 'usage-quota-prefs.json'), 'utf8'),
  )
  assert.equal(rawPrefsFile.version, 1)
  assert.equal(rawPrefsFile.quotaSort, 'custom')

  // Fresh UsageService instance hydrates saved preferences automatically.
  const freshService = new UsageService(ctx)
  const hydratedLimits = await freshService.handle(0, 27, { action: 'limits' })
  assert.deepEqual(hydratedLimits.quotaPrefs, savedPrefs.quotaPrefs)
  const hydratedLoad = await freshService.handle(0, 28, { action: 'load', range: '7' })
  assert.deepEqual(hydratedLoad.quotaPrefs, savedPrefs.quotaPrefs)
  await freshService.close()

  // 9. Host events emit sanitized payloads and stop after close().
  emitted.length = 0
  service.receive({ type: 'usage.changed' })
  service.receive({ type: 'usage.externalQuotasChanged' })
  service.receive({ type: 'usage.status', status: rawStatus })
  service.receive({ type: 'agent.status', status: rawAgents[0] })
  service.receive({ type: 'agent.status', status: rawAgents[2] })
  assert.deepEqual(
    emitted.map((e) => e.data.event),
    ['changed', 'externalQuotasChanged', 'status', 'limits'],
  )
  assert.equal(emitted[3].data.cards.length, 1)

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
