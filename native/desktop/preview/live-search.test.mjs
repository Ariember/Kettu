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

  // Remote/legacy host capability errors map cleanly without leaking messages.
  tasksAnswer = () => {
    throw Object.assign(new Error('Unknown method: tasks.list'), {
      name: 'PortRequestError',
      code: 'unknown_method',
    })
  }
  workflowsAnswer = () => {
    throw Object.assign(new Error('Forbidden on remote host'), {
      name: 'PortRequestError',
      code: 'forbidden',
    })
  }
  const capabilityErrors = await resourceService.handle(0, 30, {
    action: 'resources',
    kinds: ['tasks', 'workflows'],
  })
  assert.deepEqual(capabilityErrors.tasks, {
    items: [],
    truncated: false,
    error: 'unsupported_op',
  })
  assert.deepEqual(capabilityErrors.workflows, {
    items: [],
    truncated: false,
    error: 'operation_restricted',
  })

  // Restore workflows answer for the following single-kind check.
  workflowsAnswer = () => [
    {
      id: 'ship-release',
      name: 'Fallback Name',
      source: 'user',
      approval: 'approved',
      enabled: true,
      problems: [],
      addedAt: 1766005000000,
      workflow: {
        name: 'Ship Release',
        description: 'Build and verify',
        steps: [{ id: 's1' }, { id: 's2' }],
      },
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

  // Single-kind request only calls that host RPC.
  resourceCalls.length = 0
  const onlyWf = await resourceService.handle(0, 4, {
    action: 'resources',
    kinds: ['workflows'],
  })
  assert.deepEqual(resourceCalls, [['workflows.list', undefined]])
  assert.equal('tasks' in onlyWf, false)
  assert.equal(onlyWf.workflows.items.length, 2)

  // Localized workflow titles & descriptions resolve via locales even when base description is omitted.
  const zhService = new SearchService({
    listed: () => true,
    locale: () => 'zh-CN',
    session: () => assert.fail('Resource projection must not require a watched replica'),
    port: {
      async request(method) {
        if (method === 'workflows.list') {
          return [
            {
              id: 'deploy-prod',
              name: 'Deploy',
              source: 'user',
              approval: 'approved',
              enabled: true,
              problems: [],
              addedAt: 1766005000000,
              workflow: {
                name: 'Deploy',
                locales: {
                  'zh-CN': { name: '发布生产', description: '构建并验证上线' },
                },
                steps: [{ id: 's1' }],
              },
            },
          ]
        }
        assert.fail(`Unexpected host method: ${method}`)
      },
    },
  })
  const zhWf = await zhService.handle(0, 40, { action: 'resources', kinds: ['workflows'] })
  assert.deepEqual(zhWf.workflows.items, [
    {
      id: 'deploy-prod',
      name: '发布生产',
      description: '构建并验证上线',
      stepCount: 1,
      approval: 'approved',
      enabled: true,
      usable: true,
      addedAt: 1766005000000,
    },
  ])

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

  // Session-scoped read-only find (`sessions.find`) and stored outline (`sessions.outline`).
  // Must resolve bound row session strictly, never call `sessions.outlineTitles`, redact secrets,
  // convert entry IDs to opaque anchors, bound responses, and map legacy/permission errors safely.
  const sessionAnchor = (sessionId, entryId) =>
    createHash('sha256')
      .update(JSON.stringify([sessionId, entryId]))
      .digest('hex')
  const sessionCalls = []
  const sessionBindings = new Map([
    [1, 'sess-live'],
    [2, 'sess-archived'],
    [3, 'sess-fake'],
    [4, 'sess-subagent'],
  ])
  const sessionListed = new Set(['sess-live', 'sess-fake', 'sess-subagent'])
  const sessionSummaries = new Map([
    ['sess-live', { id: 'sess-live', agentId: 'claude-code', archivedAt: null }],
    ['sess-archived', { id: 'sess-archived', agentId: 'claude-code', archivedAt: 1700000000000 }],
    ['sess-fake', { id: 'sess-fake', agentId: 'fake-agent', archivedAt: null }],
    ['sess-subagent', { id: 'sess-subagent', agentId: 'codex', archivedAt: null }],
  ])
  const sessionViews = new Map([
    [1, { id: 'sess-live', agentId: 'claude-code', origin: 'user' }],
    [4, { id: 'sess-subagent', agentId: 'codex', origin: 'subagent' }],
  ])
  let findAnswer = () => ({ matches: [], capped: false, indexing: null })
  let outlineAnswer = () => ({ entries: [] })
  const sessionService = new SearchService({
    listed: (key) => sessionListed.has(key),
    session: (rowId) => {
      const key = sessionBindings.get(rowId)
      if (!key) {
        const err = new Error('session_not_started')
        err.name = 'PreviewError'
        err.code = 'session_not_started'
        throw err
      }
      return key
    },
    sessionDirectory: {
      get: (key) => sessionSummaries.get(key),
    },
    recoverySession: (rowId) => sessionViews.get(rowId),
    port: {
      async request(method, params) {
        sessionCalls.push([method, params])
        if (method === 'sessions.find') return findAnswer()
        if (method === 'sessions.outline') return outlineAnswer()
        assert.fail(`Forbidden or unexpected host method: ${method}`)
      },
    },
  })

  // Reject malformed payloads, extra fields, bad row/token, unbound/archived/fake/subagent rows.
  for (const bad of [
    { action: 'sessionFind', query: 'hello', sessionId: 'sess-live' },
    { action: 'sessionFind', query: 'hello', limit: 10 },
    { action: 'sessionFind', query: '' },
    { action: 'sessionFind', query: 'a' },
    { action: 'sessionFind', query: 'ab\ncd' },
    { action: 'sessionFind', query: '\ud800x' },
    { action: 'sessionOutline', generate: true },
    { action: 'sessionOutline', sessionId: 'sess-live' },
  ]) {
    await assert.rejects(sessionService.handle(1, 10, bad), { name: 'PreviewError' })
  }
  await assert.rejects(
    sessionService.handle(1, 10, { action: 'sessionFind', query: '🌍'.repeat(100) + 'a' }),
    { code: 'text_too_long' },
  )
  await assert.rejects(sessionService.handle(1, 0, { action: 'sessionOutline' }), {
    code: 'invalid_token',
  })
  await assert.rejects(sessionService.handle(-1, 10, { action: 'sessionOutline' }), {
    code: 'invalid_session_id',
  })
  await assert.rejects(sessionService.handle(99, 10, { action: 'sessionFind', query: 'hello' }), {
    code: 'session_not_started',
  })
  await assert.rejects(sessionService.handle(2, 10, { action: 'sessionFind', query: 'hello' }), {
    code: 'session_closed',
  })
  await assert.rejects(sessionService.handle(3, 10, { action: 'sessionOutline' }), {
    code: 'operation_restricted',
  })
  await assert.rejects(sessionService.handle(4, 10, { action: 'sessionOutline' }), {
    code: 'operation_restricted',
  })
  assert.deepEqual(sessionCalls, [])

  // Valid sessionFind projects opaque anchors, deduplicates, drops pos/entryId, maps indexing.
  findAnswer = () => ({
    matches: [
      { pos: 1, entryId: 'u-1', role: 'user', occurrences: 2, extra: 'drop-me' },
      { pos: 1, entryId: 'u-1', role: 'user', occurrences: 2 },
      { pos: 4, entryId: 'a-4', role: 'agent' },
    ],
    capped: false,
    indexing: { done: 3, total: 9 },
  })
  assert.deepEqual(
    await sessionService.handle(1, 11, { action: 'sessionFind', query: '  alpha beta  ' }),
    {
      action: 'sessionFind',
      matches: [
        { anchor: sessionAnchor('sess-live', 'u-1'), role: 'user', occurrences: 2 },
        { anchor: sessionAnchor('sess-live', 'a-4'), role: 'agent' },
      ],
      capped: false,
      indexing: true,
    },
  )
  assert.deepEqual(sessionCalls, [
    ['sessions.find', { sessionId: 'sess-live', query: 'alpha beta' }],
  ])

  // Caps matches > 500 and marks capped: true.
  findAnswer = () => ({
    matches: Array.from({ length: 505 }, (_, i) => ({
      pos: i,
      entryId: `e-${i}`,
      role: i % 2 === 0 ? 'user' : 'agent',
      occurrences: 1,
    })),
    capped: false,
    indexing: null,
  })
  const cappedFind = await sessionService.handle(1, 12, {
    action: 'sessionFind',
    query: 'alpha',
  })
  assert.equal(cappedFind.capped, true)
  assert.equal(cappedFind.indexing, false)
  assert.equal(cappedFind.matches.length, 500)

  // Rejects malformed sessionFind payloads.
  for (const invalid of [
    null,
    { matches: 'nope', capped: false },
    { matches: [], capped: 'nope' },
    { matches: [{ pos: 0, entryId: '', role: 'user' }], capped: false },
    { matches: [{ pos: 0, entryId: 'u-1', role: 'tool' }], capped: false },
    { matches: [{ pos: 0, entryId: 'u-1', role: 'user', occurrences: 0 }], capped: false },
  ]) {
    findAnswer = () => invalid
    await assert.rejects(sessionService.handle(1, 13, { action: 'sessionFind', query: 'alpha' }), {
      code: 'request_failed',
    })
  }

  // Legacy host unknown_method maps cleanly to unsupported_op.
  const unknownMethodErr = Object.assign(new Error('Unknown method: sessions.find'), {
    name: 'PortRequestError',
    code: 'unknown_method',
  })
  findAnswer = () => {
    throw unknownMethodErr
  }
  await assert.rejects(sessionService.handle(1, 14, { action: 'sessionFind', query: 'alpha' }), {
    code: 'unsupported_op',
  })

  // Session switched mid-flight fails with conflict instead of leaking stale hits.
  let resolveFind
  findAnswer = () =>
    new Promise((done) => {
      resolveFind = done
    })
  const inflightFind = sessionService.handle(1, 15, { action: 'sessionFind', query: 'alpha' })
  sessionBindings.set(1, 'sess-other')
  resolveFind({ matches: [{ pos: 0, entryId: 'u-1', role: 'user' }], capped: false })
  await assert.rejects(inflightFind, { code: 'conflict' })
  sessionBindings.set(1, 'sess-live')

  // Valid sessionOutline reads stored titles only via sessions.outline (never sessions.outlineTitles),
  // redacts credentials, strips control/bidi/surrogate chars and drops raw pos/entryId.
  sessionCalls.length = 0
  outlineAnswer = () => ({
    entries: [
      {
        pos: 0,
        entryId: 'u-1',
        text: 'First\nline token=secret-1',
        title: 'Stored summary token=secret-2',
        body: 'First\nline token=secret-1\nmore detail \u202e \ud800 end',
        at: 1700000000000,
      },
      {
        pos: 0,
        entryId: 'u-1',
        text: 'duplicate',
        title: null,
      },
      {
        pos: 2,
        entryId: 'u-2',
        text: 'Second prompt',
        title: null,
        body: 'Second prompt',
      },
    ],
  })
  assert.deepEqual(await sessionService.handle(1, 16, { action: 'sessionOutline' }), {
    action: 'sessionOutline',
    entries: [
      {
        anchor: sessionAnchor('sess-live', 'u-1'),
        text: 'First line token=<redacted>',
        title: 'Stored summary token=<redacted>',
        body: 'First line token=<redacted> more detail \uFFFD end',
        at: 1700000000000,
      },
      {
        anchor: sessionAnchor('sess-live', 'u-2'),
        text: 'Second prompt',
        title: null,
      },
    ],
    truncated: false,
  })
  assert.deepEqual(sessionCalls, [['sessions.outline', { sessionId: 'sess-live' }]])

  // A single-line prompt is both the label and the body. Their UTF-16 limits differ.
  const singleLine = 'Prompt \u202e token=secret-3'
  const wideLine = '🌍'.repeat(120)
  outlineAnswer = () => ({
    entries: [
      { entryId: 'same', text: singleLine, body: singleLine, title: null },
      { entryId: 'wide', text: wideLine, body: wideLine, title: null },
    ],
  })
  const singleLines = await sessionService.handle(1, 16, { action: 'sessionOutline' })
  assert.deepEqual(singleLines.entries, [
    {
      anchor: sessionAnchor('sess-live', 'same'),
      text: 'Prompt token=<redacted>',
      title: null,
    },
    {
      anchor: sessionAnchor('sess-live', 'wide'),
      text: '🌍'.repeat(99) + '…',
      body: wideLine,
      title: null,
    },
  ])

  // Invalid or absent timestamps stay unknown and cannot pass through extra host fields.
  const invalidTimes = [null, '1700000000000', -1, 1.5, NaN, Infinity, Number.MAX_SAFE_INTEGER + 1]
  outlineAnswer = () => ({
    entries: invalidTimes.map((at, i) => ({
      entryId: `invalid-${i}`,
      pos: i,
      text: 'Prompt',
      title: null,
      at,
      metadata: { original: 'private' },
    })),
  })
  const invalidClock = await sessionService.handle(1, 16, { action: 'sessionOutline' })
  assert.deepEqual(
    invalidClock.entries,
    invalidTimes.map((_, i) => ({
      anchor: sessionAnchor('sess-live', `invalid-${i}`),
      text: 'Prompt',
      title: null,
    })),
  )

  // Caps outline entries > 1000 and marks truncated: true.
  outlineAnswer = () => ({
    entries: Array.from({ length: 1005 }, (_, i) => ({
      pos: i * 2,
      entryId: `u-${i}`,
      text: `Turn ${i}`,
      title: null,
    })),
  })
  const cappedOutline = await sessionService.handle(1, 17, { action: 'sessionOutline' })
  assert.equal(cappedOutline.truncated, true)
  assert.equal(cappedOutline.entries.length, 1000)

  // Maps legacy host unknown_method on outline to unsupported_op and rejects malformed outline.
  outlineAnswer = () => {
    throw Object.assign(new Error('Unknown method: sessions.outline'), {
      name: 'PortRequestError',
      code: 'unknown_method',
    })
  }
  await assert.rejects(sessionService.handle(1, 18, { action: 'sessionOutline' }), {
    code: 'unsupported_op',
  })
  outlineAnswer = () => ({ entries: [{ pos: 0, entryId: 'u-1', text: 'ok', title: 123 }] })
  await assert.rejects(sessionService.handle(1, 19, { action: 'sessionOutline' }), {
    code: 'request_failed',
  })

  await sessionService.close()
  await assert.rejects(sessionService.handle(1, 20, { action: 'sessionOutline' }), {
    code: 'request_failed',
  })

  // Remote host search service (no local archive callback): supports non-archived search,
  // tasks/workflows resource projections, and maps unknown_method cleanly, while refusing
  // includeArchived requests with operation_restricted.
  const remoteCalls = []
  let remoteSearchErr = null
  const remoteService = new SearchService({
    listed: (key) => key === 'remote-sess',
    session: () => assert.fail('Global remote search must not require a watched replica'),
    port: {
      async request(method, params) {
        remoteCalls.push([method, params])
        if (method === 'sessions.search') {
          if (remoteSearchErr) throw remoteSearchErr
          return { hits: [hit('remote-sess', { snippet: 'Remote hit' })], indexing: null }
        }
        if (method === 'tasks.list') {
          return [
            {
              id: 'rt-1',
              projectPath: '/srv/repo',
              title: 'Remote deploy',
              workflowName: 'Deploy',
              status: 'running',
              running: true,
              needsYou: false,
              error: false,
              branch: 'main',
              agents: ['codex'],
              pinnedAt: null,
              archivedAt: null,
              updatedAt: 1766010300000,
            },
          ]
        }
        if (method === 'workflows.list') {
          return [
            {
              id: 'remote-deploy',
              name: 'Deploy',
              source: 'user',
              approval: 'approved',
              enabled: true,
              problems: [],
              addedAt: 1766005000000,
              workflow: { name: 'Deploy', description: 'Remote pipeline', steps: [{ id: 's1' }] },
            },
          ]
        }
        assert.fail(`Unexpected remote host method: ${method}`)
      },
    },
  })
  const remoteHits = await remoteService.handle(0, 1, { action: 'search', query: 'remote' })
  assert.equal(remoteHits.hits.length, 1)
  assert.equal(remoteHits.hits[0].sessionId, 'remote-sess')
  await assert.rejects(
    remoteService.handle(0, 2, { action: 'search', query: 'remote', includeArchived: true }),
    { code: 'operation_restricted' },
  )
  const remoteRes = await remoteService.handle(0, 3, {
    action: 'resources',
    kinds: ['tasks', 'workflows'],
  })
  assert.equal(remoteRes.tasks.error, null)
  assert.equal(remoteRes.tasks.items[0].id, 'rt-1')
  assert.equal(remoteRes.workflows.error, null)
  assert.equal(remoteRes.workflows.items[0].id, 'remote-deploy')
  remoteSearchErr = Object.assign(new Error('Unknown method: sessions.search'), {
    name: 'PortRequestError',
    code: 'unknown_method',
  })
  await assert.rejects(remoteService.handle(0, 4, { action: 'search', query: 'remote' }), {
    code: 'unsupported_op',
  })
  assert.deepEqual(remoteCalls, [
    ['sessions.search', { query: 'remote' }],
    ['tasks.list', undefined],
    ['workflows.list', undefined],
    ['sessions.search', { query: 'remote' }],
  ])
  await remoteService.close()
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
