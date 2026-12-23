// Standalone verification for `native/desktop/preview/live-workspace-index.ts`.
// Run with `node native/desktop/preview/live-workspace-index.test.mjs`.
// Uses only in-memory isolated host doubles: never touches real user hosts or credentials.
import assert from 'node:assert/strict'
import console from 'node:console'
import path from 'node:path'

function makePortError(code) {
  const err = new Error(code)
  err.name = 'PortRequestError'
  err.code = code
  return err
}

function makeSession(index, overrides = {}) {
  return {
    id: `sess-real-${index}`,
    agentId: 'codex',
    projectPath: `/workspace/project-${index % 3}`,
    scratch: false,
    title: `Session title ${index}`,
    status: 'ready',
    attention: 'none',
    permissionCount: 0,
    createdAt: 1_700_000_000_000 + index,
    updatedAt: 1_700_000_100_000 + index * 1000,
    parentId: null,
    origin: 'user',
    routine: null,
    description: null,
    missing: false,
    branch: 'main',
    pr: null,
    cache: null,
    model: null,
    pinnedAt: null,
    archivedAt: null,
    acpSessionId: null,
    ...overrides,
  }
}

export async function verifyLiveWorkspaceIndex(LiveWorkspaceIndex) {
  const HOST_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa'
  const HOST_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb'
  const HOST_OLD = 'cccccccccccccccccccccccccccccccc'
  const HOST_SLOW = 'dddddddddddddddddddddddddddddddd'

  // 1. All 6 resource kinds + 60-item pagination without item loss or harsh text truncation.
  {
    const longTitle =
      'Quarterly architecture deep dive covering multi-host workspace aggregation, real host identifiers, incremental event invalidation, and zero harsh text truncation across long descriptive headers'
    const sessions = Array.from({ length: 135 }, (_, i) =>
      makeSession(i + 1, {
        ...(i === 134
          ? {
              id: 'sess-origin-verbatim-999',
              title: longTitle,
              attention: 'unread',
              permissionCount: 1,
            }
          : {}),
      }),
    )
    // Add entries that MUST be filtered out (subagent, archived, fake agent, missing).
    sessions.push(
      makeSession(901, { id: 'sess-sub', origin: 'subagent', parentId: 'sess-real-1' }),
      makeSession(902, { id: 'sess-arch', archivedAt: 1_700_000_999_000 }),
      makeSession(903, { id: 'sess-fake', agentId: 'fake~codex' }),
      makeSession(904, { id: 'sess-missing', missing: true }),
    )

    const rpcCounts = new Map()
    const portA = {
      async request(method, params) {
        rpcCounts.set(method, (rpcCounts.get(method) ?? 0) + 1)
        switch (method) {
          case 'sessions.list':
            assert.deepEqual(params, { excludeArchived: true })
            return sessions
          case 'tasks.list':
            return [
              {
                id: 'task-real-42',
                projectPath: '/work/repo-alpha',
                title: 'Migrate database schema',
                workflowId: 'db-migrate',
                workflowName: 'Schema Flow',
                status: 'running',
                end: null,
                steps: [],
                at: 2,
                needsYou: true,
                error: false,
                running: true,
                branch: 'feat/schema',
                worktreePath: null,
                agents: ['codex'],
                pinnedAt: null,
                archivedAt: null,
                unread: false,
                createdAt: 1000,
                updatedAt: 5000,
              },
              {
                id: 'task-archived',
                projectPath: '/work/repo-alpha',
                title: 'Old archived task',
                workflowId: 'old',
                workflowName: 'Old',
                status: 'done',
                end: 'done',
                steps: [],
                at: 1,
                needsYou: false,
                error: false,
                running: false,
                branch: null,
                worktreePath: null,
                agents: ['codex'],
                pinnedAt: null,
                archivedAt: 2000,
                unread: false,
                createdAt: 1000,
                updatedAt: 2000,
              },
            ]
          case 'routines.list':
            return {
              routines: [
                {
                  id: 'routine-nightly-1',
                  name: 'Nightly CI Triage',
                  prompt: 'Inspect overnight CI failures and summarize root causes',
                  agentId: 'codex',
                  projectPath: '/work/kettu',
                  enabled: true,
                  state: 'on',
                  nextRunAt: 9000,
                  pause: null,
                  activeRun: null,
                  lastRun: {
                    id: 'run-1',
                    routineId: 'routine-nightly-1',
                    trigger: 'schedule',
                    scheduledFor: 4000,
                    count: 1,
                    status: 'done',
                    reason: null,
                    sessionId: null,
                    startedAt: 4000,
                    endedAt: 4500,
                    workingMs: 500,
                    stopReason: 'end_turn',
                    error: null,
                    output: 'All 12 checks green',
                    changedFiles: [],
                    usage: null,
                    seen: false,
                  },
                  unseen: { failed: 0, ended: 1 },
                  runs: 1,
                  sessions: 1,
                  createdAt: 1000,
                  updatedAt: 4200,
                },
              ],
              problem: null,
            }
          case 'artifacts.list':
            assert.deepEqual(params, { deleted: false })
            return [
              {
                id: 'art_01JREALARTIFACT',
                title: 'Architecture Blueprint',
                project: '/work/kettu',
                scratch: false,
                sessionId: 'sess-real-1',
                version: 3,
                pages: 2,
                canvas: true,
                files: 4,
                size: 2048,
                createdAt: 1000,
                updatedAt: 7000,
                deletedAt: null,
                editing: [],
                type: null,
                seen: 2,
                projectFile: 'docs/blueprint.md',
              },
            ]
          case 'bots.list':
            return {
              bots: [
                {
                  id: 'bot-coordinator-7',
                  name: 'Release Captain',
                  handle: 'captain',
                  description: 'Tracks release blockers and PR readiness',
                  paused: false,
                  status: 'idle',
                  unread: true,
                  needsYouCount: 0,
                  lastActivityAt: 8000,
                  createdAt: 1000,
                  updatedAt: 7500,
                },
              ],
              requests: [],
              channels: [],
            }
          case 'plugins.list':
            return {
              plugins: [
                {
                  id: 'plug_linear_sync',
                  enabled: true,
                  development: false,
                  installedAt: 1000,
                  updatedAt: 6500,
                  revision: '1.2.0',
                  origin: '@acme/linear-sync',
                  held: null,
                  updateError: null,
                  previous: null,
                  kept: { skills: [], servers: [], workflows: [] },
                  contents: {
                    name: 'linear-sync',
                    title: 'Linear Sync',
                    description: 'Sync Linear issues into Kettu',
                    titles: { 'zh-CN': 'Linear 同步' },
                    descriptions: { 'zh-CN': '将 Linear 议题同步到 Kettu' },
                    settings: [],
                    tags: ['issues', 'linear'],
                  },
                },
              ],
            }
          case 'projects.list':
            return [
              {
                path: '/work/repo-alpha',
                name: 'Repo Alpha',
                missing: false,
                lastOpenedAt: 3000,
                lastActivityAt: 9500,
                archivedAt: null,
              },
              {
                path: '/work/archived-repo',
                name: 'Archived Repo',
                missing: false,
                lastOpenedAt: 1000,
                archivedAt: 2000,
              },
              {
                path: '/work/missing-repo',
                name: 'Missing Repo',
                missing: true,
                lastOpenedAt: 1000,
              },
            ]
          case 'workflows.list':
            return [
              {
                id: 'wf-release-flow',
                source: 'user',
                approval: 'approved',
                name: 'Release Flow',
                hash: 'abc',
                origin: null,
                file: '/work/.kettu/workflows/release.yaml',
                addedAt: 2000,
                approvedAt: 2500,
                changedAt: 8500,
                problems: [],
                pins: {},
                enabled: true,
                workflow: {
                  format: 2,
                  name: 'Release Flow',
                  description: 'Automates release verification and tagging',
                  locales: {
                    'zh-CN': {
                      name: '发布流程',
                      description: '自动验证发布并打标签',
                    },
                  },
                  steps: [],
                  sendBackLimit: 2,
                },
              },
            ]
          case 'sessions.search': {
            const q = String(params?.query ?? '').toLowerCase()
            if (q.includes('blueprint') || q.includes('release')) {
              return {
                hits: [
                  {
                    sessionId: 'sess-real-10',
                    pos: 4,
                    entryId: 'entry-4',
                    role: 'agent',
                    snippet: 'Discussed the release blueprint in detail',
                    matches: 2,
                  },
                  {
                    // Also hits an already-matched session without duplicating it.
                    sessionId: 'sess-origin-verbatim-999',
                    pos: 1,
                    entryId: 'entry-1',
                    role: 'user',
                    snippet: 'Multi-host blueprint discussion',
                    matches: 1,
                  },
                  {
                    // Archived hits must be excluded when includeArchived is not enabled.
                    sessionId: 'sess-arch',
                    pos: 2,
                    entryId: 'entry-2',
                    role: 'user',
                    snippet: 'Archived blueprint note',
                    archived: true,
                  },
                ],
              }
            }
            return { hits: [] }
          }
          default:
            throw makePortError('unknown_method')
        }
      },
    }

    let currentGen = 3
    let locale = 'en'
    const changedEvents = []
    const index = new LiveWorkspaceIndex({
      getPort(hostId) {
        if (hostId !== HOST_A) throw new Error('unexpected host')
        return { generation: currentGen, port: portA }
      },
      currentGeneration: (hostId) => (hostId === HOST_A ? currentGen : null),
      locale: () => locale,
      onChanged: (hostId, kind) => changedEvents.push({ hostId, kind }),
    })

    // Page 1, 2, 3 of sessions: 60 + 60 + 15 = 135 (zero items lost, 1 RPC served all 3 pages).
    const p1 = await index.handle({ action: 'workspacePage', hostId: HOST_A, kind: 'sessions' })
    assert.equal(p1.action, 'workspacePage')
    assert.equal(p1.hostId, HOST_A)
    assert.equal(p1.kind, 'sessions')
    assert.equal(p1.items.length, 60)
    assert.equal(p1.total, 135)
    assert.equal(p1.next, 'g3:60')
    assert.equal(p1.items[0].id, 'sess-origin-verbatim-999')
    assert.equal(p1.items[0].title, longTitle)
    assert.equal(p1.items[0].status, 'awaiting_permission')
    assert.equal(p1.items[0].unread, true)
    assert.equal(p1.items[0].target, 'sessions')

    const p2 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'sessions',
      cursor: p1.next,
    })
    assert.equal(p2.items.length, 60)
    assert.equal(p2.next, 'g3:120')

    const p3 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'sessions',
      cursor: p2.next,
    })
    assert.equal(p3.items.length, 15)
    assert.equal(p3.next, undefined)
    assert.equal(p3.total, 135)
    assert.equal(rpcCounts.get('sessions.list'), 1)

    // Verify tasks, routines, artifacts, bots, plugins keep real host IDs & fields.
    const tasksPage = await index.handle({ action: 'workspacePage', hostId: HOST_A, kind: 'tasks' })
    assert.equal(tasksPage.total, 1)
    assert.equal(tasksPage.items[0].id, 'task-real-42')
    assert.equal(tasksPage.items[0].status, 'needs_you')
    assert.equal(tasksPage.items[0].unread, true)
    assert.equal(tasksPage.items[0].project, 'repo-alpha')
    assert.equal(tasksPage.items[0].target, 'tasks')

    const routinesPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'routines',
    })
    assert.equal(routinesPage.items[0].id, 'routine-nightly-1')
    assert.equal(routinesPage.items[0].description, 'All 12 checks green')
    assert.equal(routinesPage.items[0].unread, true)
    assert.equal(routinesPage.items[0].target, 'routines')

    const artifactsPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'artifacts',
    })
    assert.equal(artifactsPage.items[0].id, 'art_01JREALARTIFACT')
    assert.equal(artifactsPage.items[0].status, 'canvas')
    assert.equal(artifactsPage.items[0].unread, true)
    assert.equal(artifactsPage.items[0].project, 'kettu')
    assert.equal(artifactsPage.items[0].target, 'artifacts')

    const botsPage = await index.handle({ action: 'workspacePage', hostId: HOST_A, kind: 'bots' })
    assert.equal(botsPage.items[0].id, 'bot-coordinator-7')
    assert.equal(botsPage.items[0].title, 'Release Captain')
    assert.match(botsPage.items[0].description, /@captain/)
    assert.equal(botsPage.items[0].unread, true)
    assert.equal(botsPage.items[0].target, 'bots')

    locale = 'zh-CN'
    const pluginsPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'plugins',
    })
    assert.equal(pluginsPage.items[0].id, 'plug_linear_sync')
    assert.equal(pluginsPage.items[0].title, 'Linear 同步')
    assert.equal(pluginsPage.items[0].status, 'ready')
    assert.equal(pluginsPage.items[0].target, 'plugins')

    // Verify projects, workflows, and conversations kinds + single-kind filtered queries.
    const projectsPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'projects',
    })
    assert.equal(projectsPage.total, 1)
    assert.equal(projectsPage.items[0].id, '/work/repo-alpha')
    assert.equal(projectsPage.items[0].title, 'Repo Alpha')
    assert.equal(projectsPage.items[0].description, '/work')
    assert.equal(projectsPage.items[0].target, 'projects')

    const workflowsPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'workflows',
    })
    assert.equal(workflowsPage.total, 1)
    assert.equal(workflowsPage.items[0].id, 'wf-release-flow')
    assert.equal(workflowsPage.items[0].title, '发布流程')
    assert.equal(workflowsPage.items[0].description, '自动验证发布并打标签')
    assert.equal(workflowsPage.items[0].target, 'workflows')

    const filteredWorkflows = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'workflows',
      query: 'release',
    })
    assert.equal(filteredWorkflows.items.length, 1)
    assert.equal(filteredWorkflows.items[0].id, 'wf-release-flow')

    // Single-kind filtered sessions query supports pagination without running All-kind search.
    const filteredSessionsP1 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'sessions',
      query: 'session title',
    })
    assert.equal(filteredSessionsP1.items.length, 60)
    assert.equal(filteredSessionsP1.total, 134)
    assert.equal(filteredSessionsP1.next, 'g3:60')
    const filteredSessionsP2 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'sessions',
      query: 'session title',
      cursor: filteredSessionsP1.next,
    })
    assert.equal(filteredSessionsP2.items.length, 60)
    assert.equal(filteredSessionsP2.next, 'g3:120')

    // Dedicated conversations kind requires longEnough query and excludes archived hits.
    const shortConv = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'conversations',
      query: 'a',
    })
    assert.deepEqual(shortConv.items, [])
    assert.equal(shortConv.total, 0)

    const convPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'conversations',
      query: 'blueprint',
    })
    assert.equal(convPage.total, 2)
    assert.ok(convPage.items.every((item) => item.target === 'sessions' && item.id !== 'sess-arch'))

    index.onHostEvent(HOST_A, { type: 'workflows.changed' })
    assert.deepEqual(changedEvents.at(-1), { hostId: HOST_A, kind: 'workflows' })

    // Upstream search alignment: metadata ranking + conversation hits without duplicate session IDs
    // and without mutating cached session items.
    const searchPage = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'search',
      query: 'blueprint',
    })
    const ids = searchPage.items.map((item) => `${item.target}:${item.id}`)
    assert.ok(ids.includes('artifacts:art_01JREALARTIFACT'))
    assert.ok(ids.includes('sessions:sess-real-10'))
    assert.ok(!ids.includes('sessions:sess-arch'))
    assert.equal(
      searchPage.items.filter((i) => i.target === 'sessions' && i.id === 'sess-real-10').length,
      1,
    )
    assert.equal(
      searchPage.items.find((i) => i.id === 'sess-real-10').description,
      'Discussed the release blueprint in detail',
    )
    // Verify cached sessions page was NOT mutated with search snippet.
    const cachedP1 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'sessions',
    })
    assert.notEqual(cachedP1.items[0].description, 'Multi-host blueprint discussion')

    // Exact @handle match ranks bot at the top.
    const botSearch = await index.handle({
      action: 'workspacePage',
      hostId: HOST_A,
      kind: 'search',
      query: '@captain',
    })
    assert.equal(botSearch.items[0].id, 'bot-coordinator-7')
    assert.equal(botSearch.items[0].target, 'bots')

    // Stale cursor from old generation is rejected with conflict.
    currentGen = 4
    index.syncGenerations(new Map([[HOST_A, 4]]))
    assert.deepEqual(changedEvents.at(-1), { hostId: HOST_A, kind: undefined })
    await assert.rejects(
      () =>
        index.handle({
          action: 'workspacePage',
          hostId: HOST_A,
          kind: 'sessions',
          cursor: 'g3:60',
        }),
      { code: 'conflict' },
    )

    // Invalid cursors & unexpected fields are rejected cleanly.
    await assert.rejects(
      () =>
        index.handle({
          action: 'workspacePage',
          hostId: HOST_A,
          kind: 'sessions',
          cursor: 'bad-cursor',
        }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      () =>
        index.handle({
          action: 'workspacePage',
          hostId: HOST_A,
          kind: 'sessions',
          extra: true,
        }),
      { code: 'unexpected_field' },
    )

    index.close()
  }

  // 2. Remote unsupported, timeout, empty, stale in-flight invalidation, and parallel isolation.
  {
    const slowGate = Promise.withResolvers()
    const inFlightGate = Promise.withResolvers()
    let fastCalls = 0
    const ports = new Map([
      [
        HOST_OLD,
        {
          async request(method) {
            if (method === 'sessions.list') {
              return [makeSession(1, { id: 'sess-old-1', title: 'Legacy session' })]
            }
            throw makePortError('unknown_method')
          },
        },
      ],
      [
        HOST_SLOW,
        {
          async request() {
            return await slowGate.promise
          },
        },
      ],
      [
        HOST_B,
        {
          async request(method) {
            if (method === 'sessions.list') {
              fastCalls += 1
              if (fastCalls === 1) return await inFlightGate.promise
              return [makeSession(2, { id: 'sess-fresh-2', title: 'Fresh after event' })]
            }
            return []
          },
        },
      ],
    ])
    const gens = new Map([
      [HOST_OLD, 1],
      [HOST_SLOW, 1],
      [HOST_B, 1],
    ])
    const events = []
    const index = new LiveWorkspaceIndex({
      getPort(hostId) {
        const gen = gens.get(hostId)
        const port = ports.get(hostId)
        if (!gen || !port) {
          const err = new Error('agent_unavailable')
          err.name = 'PreviewError'
          err.code = 'agent_unavailable'
          throw err
        }
        return { generation: gen, port }
      },
      currentGeneration: (hostId) => gens.get(hostId) ?? null,
      locale: () => 'en',
      onChanged: (hostId, kind) => events.push({ hostId, kind }),
      requestTimeoutMs: 60,
    })

    // Specific unsupported kind surfaces `unsupported_op`.
    await assert.rejects(
      () => index.handle({ action: 'workspacePage', hostId: HOST_OLD, kind: 'bots' }),
      { code: 'unsupported_op' },
    )

    // Aggregate search on older host degrades unsupported kinds gracefully and keeps supported ones.
    const oldSearch = await index.handle({
      action: 'workspacePage',
      hostId: HOST_OLD,
      kind: 'search',
      query: 'legacy',
    })
    assert.equal(oldSearch.items.length, 1)
    assert.equal(oldSearch.items[0].id, 'sess-old-1')

    // Timeout rejects cleanly without blocking other hosts.
    const timedOut = assert.rejects(
      () => index.handle({ action: 'workspacePage', hostId: HOST_SLOW, kind: 'sessions' }),
      { code: 'request_failed' },
    )

    // In-flight fetch invalidated by HostEvent must NOT poison cache when it later resolves.
    const firstFetch = index.handle({ action: 'workspacePage', hostId: HOST_B, kind: 'sessions' })
    await new Promise((r) => setTimeout(r, 10))
    index.onHostEvent(HOST_B, { type: 'session.summary', summary: makeSession(2) })
    assert.deepEqual(events.at(-1), { hostId: HOST_B, kind: 'sessions' })

    inFlightGate.resolve([makeSession(1, { id: 'sess-stale-1', title: 'Stale before event' })])
    const firstResult = await firstFetch
    assert.equal(firstResult.items[0].id, 'sess-stale-1')

    const secondResult = await index.handle({
      action: 'workspacePage',
      hostId: HOST_B,
      kind: 'sessions',
    })
    assert.equal(secondResult.items[0].id, 'sess-fresh-2')
    assert.equal(fastCalls, 2)

    await timedOut
    slowGate.resolve([])
    index.close()
  }

  // 4. Remote archived session filtering (`includeArchived: true`) & remote plugin `search.source`.
  {
    const HOST_C = 'host-archive-plugin'
    const calls = []
    let pluginsVersion = 1
    const port = {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'sessions.list':
            return [
              makeSession(1, { id: 'sess-active-1', title: 'Deploy active', updatedAt: 5000 }),
            ]
          case 'sessions.listArchived':
            return {
              items: [
                {
                  summary: makeSession(2, {
                    id: 'sess-arch-1',
                    title: 'Deploy archive',
                    archivedAt: 4000,
                    updatedAt: 4500,
                  }),
                },
                {
                  summary: makeSession(3, {
                    id: 'sess-active-1',
                    title: 'Duplicate active',
                    archivedAt: 3000,
                    updatedAt: 3500,
                  }),
                },
              ],
              nextCursor: null,
              total: 2,
            }
          case 'sessions.search':
            return {
              hits: [
                {
                  sessionId: 'sess-active-1',
                  entryId: 'e1',
                  role: 'agent',
                  snippet: 'active deploy hit',
                  archived: false,
                },
                ...(params?.includeArchived
                  ? [
                      {
                        sessionId: 'sess-arch-conv-2',
                        entryId: 'e2',
                        role: 'user',
                        snippet: 'archived deploy hit',
                        archived: true,
                        summary: makeSession(4, {
                          id: 'sess-arch-conv-2',
                          title: 'Old deploy chat',
                          archivedAt: 2000,
                          updatedAt: 2500,
                        }),
                      },
                    ]
                  : []),
              ],
            }
          case 'plugins.list':
            return {
              plugins: [
                {
                  id: 'p0123456789ab',
                  enabled: true,
                  contents: {
                    name: 'acme.tracker',
                    title: pluginsVersion === 1 ? 'Tracker' : 'Tracker v2',
                    slots: [
                      { slot: 'search.source', id: 'issues', title: { en: 'Issues' } },
                      { slot: 'search.source', id: 'broken', title: { en: 'Broken' } },
                    ],
                  },
                },
                {
                  id: 'p0000000000cd',
                  enabled: true,
                  contents: {
                    name: 'needs.setup',
                    title: 'Unconfigured',
                    settings: [{ key: 'apiKey', title: 'API Key', required: true, type: 'secret' }],
                    slots: [{ slot: 'search.source', id: 'skip', title: { en: 'Skip' } }],
                  },
                  values: {},
                  secretsSet: [],
                },
                {
                  id: 'p0000000000ef',
                  enabled: false,
                  contents: {
                    name: 'off.plugin',
                    title: 'Disabled',
                    slots: [{ slot: 'search.source', id: 'off', title: { en: 'Off' } }],
                  },
                },
              ],
            }
          case 'plugins.slotSearch':
            if (params.entryId === 'issues') {
              return {
                ok: true,
                rows: [
                  {
                    id: 'ISS-42',
                    title: 'Fix deploy pipeline',
                    subtitle: 'Open · P1',
                    open: { view: 'issue-detail', params: { issueId: 'ISS-42' } },
                  },
                  {
                    id: 'ISS-99',
                    title: 'Deploy docs',
                    url: 'https://example.com/deploy',
                  },
                  {
                    id: 'ISS-XSS',
                    title: 'Bad link',
                    url: 'javascript:alert(1)',
                  },
                ],
              }
            }
            if (params.entryId === 'broken') {
              return {
                ok: false,
                error: { code: 'timeout', detail: 'tracker timed out' },
              }
            }
            return assert.fail(`Unexpected slotSearch source: ${JSON.stringify(params)}`)
          case 'tasks.list':
          case 'artifacts.list':
          case 'projects.list':
          case 'workflows.list':
            return []
          case 'routines.list':
            return { routines: [] }
          case 'bots.list':
            return { bots: [] }
          default:
            throw new Error(`Unexpected method ${method}`)
        }
      },
    }

    const index = new LiveWorkspaceIndex({
      getPort: () => ({ generation: 1, port }),
      currentGeneration: () => 1,
      locale: () => 'en',
      onChanged: () => {},
    })

    // Rejects non-boolean includeArchived.
    await assert.rejects(
      () =>
        index.handle({
          action: 'workspacePage',
          hostId: HOST_C,
          kind: 'sessions',
          includeArchived: 'yes',
        }),
      { code: 'invalid_request' },
    )

    // Sessions with includeArchived: true merges archived rows without polluting active cache.
    const sessArchived = await index.handle({
      action: 'workspacePage',
      hostId: HOST_C,
      kind: 'sessions',
      query: 'deploy',
      includeArchived: true,
    })
    assert.deepEqual(
      sessArchived.items.map((i) => [i.id, Boolean(i.archived)]),
      [
        ['sess-active-1', false],
        ['sess-arch-1', true],
      ],
    )
    const sessActiveOnly = await index.handle({
      action: 'workspacePage',
      hostId: HOST_C,
      kind: 'sessions',
      query: 'deploy',
    })
    assert.deepEqual(
      sessActiveOnly.items.map((i) => i.id),
      ['sess-active-1'],
    )

    // Conversations with includeArchived: true passes flag to host and marks archived hit.
    const convArchived = await index.handle({
      action: 'workspacePage',
      hostId: HOST_C,
      kind: 'conversations',
      query: 'deploy',
      includeArchived: true,
    })
    assert.deepEqual(
      convArchived.items.map((i) => [i.id, Boolean(i.archived)]),
      [
        ['sess-active-1', false],
        ['sess-arch-conv-2', true],
      ],
    )

    // Aggregate search merges archived sessions, archived conversations, and ready plugin search.source rows.
    const agg = await index.handle({
      action: 'workspacePage',
      hostId: HOST_C,
      kind: 'search',
      query: 'deploy',
      includeArchived: true,
    })
    const pluginItems = agg.items.filter((i) => i.target === 'plugin_result')
    assert.equal(pluginItems.length, 4)
    assert.deepEqual(pluginItems[0], {
      id: 'p0123456789ab/issues/0:ISS-42',
      title: 'Fix deploy pipeline',
      description: 'Open · P1',
      project: 'Tracker',
      status: 'Issues',
      target: 'plugin_result',
      pluginId: 'p0123456789ab',
      entryId: 'issues',
      rowId: 'ISS-42',
      view: 'issue-detail',
      params: { issueId: 'ISS-42' },
    })
    assert.equal(pluginItems[1].url, 'https://example.com/deploy')
    assert.equal(pluginItems[2].url, undefined)
    assert.deepEqual(pluginItems[3], {
      id: 'p0123456789ab/broken/error',
      title: 'Tracker search failed',
      description: 'tracker timed out',
      project: 'Tracker',
      status: 'Broken',
      target: 'plugin_result',
      pluginId: 'p0123456789ab',
      entryId: 'broken',
      openHome: true,
    })
    assert.equal(
      agg.items.some((i) => i.id === 'sess-arch-1' && i.archived === true),
      true,
    )
    assert.equal(
      agg.items.some((i) => i.id === 'sess-arch-conv-2' && i.archived === true),
      true,
    )
    // Unconfigured & disabled plugins were never queried via plugins.slotSearch.
    assert.equal(
      calls.some(([m, p]) => m === 'plugins.slotSearch' && p.pluginId !== 'p0123456789ab'),
      false,
    )

    // plugins.changed clears cached plugin search sources so refreshed metadata is picked up.
    pluginsVersion = 2
    index.onHostEvent(HOST_C, { type: 'plugins.changed' })
    const agg2 = await index.handle({
      action: 'workspacePage',
      hostId: HOST_C,
      kind: 'search',
      query: 'deploy',
    })
    assert.equal(
      agg2.items.find((i) => i.target === 'plugin_result' && i.rowId === 'ISS-42')?.project,
      'Tracker v2',
    )
    index.close()
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const alias = { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') }
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-workspace-index.ts'), {
    configFile: false,
    envDir: false,
    resolve: { alias },
    logLevel: 'silent',
  })
  await verifyLiveWorkspaceIndex(module.LiveWorkspaceIndex)
  console.log('Live workspace index checks passed.')
}
