import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import console from 'node:console'
import path from 'node:path'

function hit(sessionId, extra = {}) {
  return {
    sessionId,
    pos: 13,
    entryId: 'entry-13',
    role: 'agent',
    snippet: 'Saved conversation',
    matches: 2,
    ...extra,
  }
}

export async function verifyLiveSearch(SearchService) {
  const anchor = (session) =>
    createHash('sha256')
      .update(JSON.stringify([session, 'entry-13']))
      .digest('hex')
  const calls = []
  const visible = new Set(['unopened', 'current', 'archived'])
  let answer
  const service = new SearchService({
    listed: (key) => visible.has(key),
    session: () => assert.fail('Global search must not require a watched replica'),
    port: {
      async request(method, params) {
        calls.push([method, params])
        return answer()
      },
    },
  })
  const search = (query) => service.handle(0, 9, { action: 'search', query })

  for (const data of [
    null,
    [],
    {},
    { action: 'sessions.search', query: 'saved' },
    { action: 'search', query: 'saved', includeArchived: true },
    { action: 'search', query: 'saved', sessionId: 'unopened' },
    { action: 'search', query: 'saved', path: '/other' },
    { action: 'search', query: 'saved', limit: 500 },
    ...[undefined, 42, '', ' ', ' 工 ', '🌍', 'a\u0301', 'ab\ncd', 'ab\0', '\ud800x'].map(
      (query) => ({ action: 'search', query }),
    ),
  ]) {
    await assert.rejects(service.handle(0, 1, data), { name: 'PreviewError' })
  }
  await assert.rejects(search('🌍'.repeat(100) + 'a'), { code: 'text_too_long' })
  assert.deepEqual(calls, [])

  answer = () => ({
    hits: [
      hit('other'),
      hit('archived', { archived: true }),
      hit('unopened', {
        snippet: '  保存\n\t历史  token=fake-private-value  ',
        summary: { title: 'private-title', projectPath: '/other' },
        extra: 'private-field',
      }),
      hit('unopened', { snippet: 'duplicate' }),
      hit('current', { role: 'user', matches: undefined, snippet: '历史' }),
    ],
    indexing: { done: 1, total: 800 },
  })
  assert.deepEqual(await search('  保存 历史  '), {
    hits: [
      {
        sessionId: 'unopened',
        anchor: anchor('unopened'),
        snippet: '保存 历史 token=<redacted>',
        matches: 2,
      },
      { sessionId: 'current', anchor: anchor('current'), snippet: '历史' },
    ],
    indexing: true,
    limited: false,
  })
  assert.deepEqual(calls, [['sessions.search', { query: '保存 历史' }]])

  // The session leaves the catalog between dispatch and the host's answer.
  let resolve
  answer = () =>
    new Promise((done) => {
      resolve = done
    })
  const waiting = search('saved')
  visible.delete('unopened')
  resolve({ hits: [hit('unopened')] })
  assert.deepEqual(await waiting, { hits: [], indexing: false, limited: false })

  const many = Array.from({ length: 60 }, (_, i) => {
    const key = 'saved-' + i
    visible.add(key)
    return hit(key, { snippet: '🌍'.repeat(150) })
  })
  answer = () => ({ hits: [hit('other'), ...many], indexing: null })
  const bounded = await search('🌍'.repeat(100))
  assert.equal(bounded.limited, true)
  assert.equal(bounded.indexing, false)
  assert.equal(bounded.hits.length, 50)
  assert.equal(bounded.hits.at(-1).sessionId, 'saved-49')
  assert.equal(bounded.hits[0].snippet, '🌍'.repeat(99) + '…')

  answer = () => ({ hits: [hit('current', { snippet: 'one\u202e \ud800 two' })] })
  assert.equal((await search('one')).hits[0].snippet, 'one \uFFFD two')
  for (const invalid of [
    {},
    { hits: [hit('current', { role: 'tool' })] },
    { hits: [hit('current', { entryId: '' })] },
    { hits: [hit('current', { matches: -2 })] },
    { hits: [hit('current', { snippet: null })] },
  ]) {
    answer = () => invalid
    await assert.rejects(search('saved'), { name: 'PreviewError', code: 'request_failed' })
  }
  answer = () => {
    throw new Error('private-host-error')
  }
  await assert.rejects(search('saved'), {
    name: 'PreviewError',
    code: 'request_failed',
    message: 'request_failed',
  })

  // Lightweight whitelisted resource projection (tasks + workflows) with partial failure,
  // credential redaction, path stripping, bounds, and push invalidation.
  const emitted = []
  const resourceCalls = []
  let tasksAnswer = () => []
  let workflowsAnswer = () => []
  const resourceService = new SearchService({
    listed: () => true,
    session: () => assert.fail('Resource projection must not require a watched replica'),
    emit: (id, payload) => emitted.push([id, payload]),
    port: {
      async request(method, params) {
        resourceCalls.push([method, params])
        if (method === 'tasks.list') return tasksAnswer()
        if (method === 'workflows.list') return workflowsAnswer()
        assert.fail(`Unexpected host method: ${method}`)
      },
    },
  })

  for (const bad of [
    { action: 'resources' },
    { action: 'resources', kinds: [] },
    { action: 'resources', kinds: ['bots'] },
    { action: 'resources', kinds: ['tasks', 'tasks'] },
    { action: 'resources', kinds: ['tasks'], extra: true },
  ]) {
    await assert.rejects(resourceService.handle(0, 1, bad), { name: 'PreviewError' })
  }
  assert.deepEqual(resourceCalls, [])

  tasksAnswer = () => [
    {
      id: 't-alpha',
      projectPath: 'C:\\Users\\secret\\workspace\\Orbit',
      title: 'Ship release token=sk-live-secret',
      workflowId: 'ship-release',
      workflowName: 'Ship Release',
      status: 'running',
      running: true,
      needsYou: true,
      error: false,
      branch: 'feat/release',
      agents: ['codex'],
      pinnedAt: 1000,
      archivedAt: null,
      updatedAt: 1766010300000,
      worktreePath: 'C:\\Users\\secret\\wt',
      extraSecret: 'must-not-leak',
    },
    {
      id: 't-archived',
      projectPath: '/tmp/Orbit',
      title: 'Archived task',
      workflowId: 'ship',
      workflowName: 'Ship',
      status: 'done',
      running: false,
      needsYou: false,
      error: false,
      branch: null,
      agents: ['codex'],
      pinnedAt: null,
      archivedAt: 1766000000000,
      updatedAt: 1766010000000,
    },
    {
      id: 't-fake',
      projectPath: '/tmp/Orbit',
      title: 'Fake agent task',
      workflowId: 'ship',
      workflowName: 'Ship',
      status: 'running',
      running: true,
      needsYou: false,
      error: false,
      branch: null,
      agents: ['fake~1'],
      pinnedAt: null,
      archivedAt: null,
      updatedAt: 1766010000000,
    },
  ]
  workflowsAnswer = () => [
    {
      id: 'ship-release',
      name: 'Fallback Name',
      source: 'user',
      approval: 'approved',
      enabled: true,
      file: '/secret/home/.kettu/workflows/ship-release.yaml',
      problems: [],
      addedAt: 1766005000000,
      workflow: {
        name: 'Ship Release',
        description: 'Build and verify token=secret-wf-val',
        steps: [{ id: 's1' }, { id: 's2' }],
      },
    },
    {
      id: 'BAD ID',
      name: 'Invalid',
      source: 'user',
      approval: 'approved',
      enabled: true,
      problems: [],
      workflow: null,
    },
    {
      id: 'draft-flow',
      name: 'Draft Flow',
      source: 'agent',
      approval: 'pending',
      enabled: true,
      problems: [],
      workflow: {
        name: 'Draft Flow',
        description: '',
        steps: [{ id: 'a' }],
      },
    },
  ]

  const both = await resourceService.handle(0, 2, {
    action: 'resources',
    kinds: ['tasks', 'workflows'],
  })
  assert.deepEqual(both, {
    action: 'resources',
    tasks: {
      items: [
        {
          id: 't-alpha',
          title: 'Ship release token=<redacted>',
          workflowName: 'Ship Release',
          projectName: 'Orbit',
          branch: 'feat/release',
          status: 'running',
          running: true,
          needsYou: true,
          error: false,
          pinned: true,
          updatedAt: 1766010300000,
        },
      ],
      truncated: false,
      error: null,
    },
    workflows: {
      items: [
        {
          id: 'ship-release',
          name: 'Ship Release',
          description: 'Build and verify token=<redacted>',
          stepCount: 2,
          approval: 'approved',
          enabled: true,
          usable: true,
          addedAt: 1766005000000,
        },
        {
          id: 'draft-flow',
          name: 'Draft Flow',
          description: null,
          stepCount: 1,
          approval: 'pending',
          enabled: true,
          usable: false,
          addedAt: 0,
        },
      ],
      truncated: false,
      error: null,
    },
  })

  // Partial failure: tasks.list fails while workflows.list succeeds.
  tasksAnswer = () => {
    throw new Error('sensitive-host-stack')
  }
  const partial = await resourceService.handle(0, 3, {
    action: 'resources',
    kinds: ['tasks', 'workflows'],
  })
  assert.deepEqual(partial.tasks, { items: [], truncated: false, error: 'request_failed' })
  assert.equal(partial.workflows.error, null)
  assert.equal(partial.workflows.items.length, 2)

  // Single-kind request only calls that host RPC.
  resourceCalls.length = 0
  const onlyWf = await resourceService.handle(0, 4, {
    action: 'resources',
    kinds: ['workflows'],
  })
  assert.deepEqual(resourceCalls, [['workflows.list', undefined]])
  assert.equal('tasks' in onlyWf, false)
  assert.equal(onlyWf.workflows.items.length, 2)

  // Malformed non-array host responses surface safe errors instead of masking failures.
  tasksAnswer = () => ({ notAnArray: true })
  workflowsAnswer = () => null
  const badShapes = await resourceService.handle(0, 5, {
    action: 'resources',
    kinds: ['tasks', 'workflows'],
  })
  assert.deepEqual(badShapes.tasks, { items: [], truncated: false, error: 'request_failed' })
  assert.deepEqual(badShapes.workflows, { items: [], truncated: false, error: 'request_failed' })

  // Bounds > 200 items and marks truncated.
  tasksAnswer = () =>
    Array.from({ length: 205 }, (_, i) => ({
      id: `t-${i}`,
      projectPath: '/tmp/Orbit',
      title: `Task ${i}`,
      workflowId: 'ship',
      workflowName: 'Ship',
      status: 'running',
      running: true,
      needsYou: false,
      error: false,
      branch: null,
      agents: ['codex'],
      pinnedAt: null,
      archivedAt: null,
      updatedAt: 1766010000000 + i,
    }))
  const capped = await resourceService.handle(0, 6, { action: 'resources', kinds: ['tasks'] })
  assert.equal(capped.tasks.error, null)
  assert.equal(capped.tasks.truncated, true)
  assert.equal(capped.tasks.items.length, 200)

  // Push events emit lightweight dirty markers without leaking payloads.
  resourceService.receive({ type: 'task.changed', task: { id: 't-alpha' } })
  resourceService.receive({ type: 'task.removed', taskId: 't-alpha' })
  resourceService.receive({ type: 'workflows.changed' })
  assert.deepEqual(emitted, [
    [0, { event: 'resourcesDirty', kind: 'tasks' }],
    [0, { event: 'resourcesDirty', kind: 'tasks' }],
    [0, { event: 'resourcesDirty', kind: 'workflows' }],
  ])
  await resourceService.close()
  await assert.rejects(resourceService.handle(0, 5, { action: 'resources', kinds: ['tasks'] }), {
    code: 'request_failed',
  })
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-search.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveSearch(module.SearchService)
  console.log('Live search checks passed.')
}
