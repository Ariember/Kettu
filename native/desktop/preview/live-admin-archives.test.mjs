import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setImmediate } from 'node:timers/promises'

function archiveSignature(s) {
  return createHash('sha256')
    .update(
      JSON.stringify([
        s.id,
        s.origin,
        s.parentId,
        s.agentId,
        s.projectPath,
        s.projectOwner,
        s.scratch,
        s.archivedAt,
        s.updatedAt,
        s.title,
        s.bot?.botId,
        s.bot?.requestId,
      ]),
    )
    .digest('hex')
}

// The actual sessions dispatcher and directory with a private fake port. All
// mutation targets are in this Map, never on the user's host.
export async function verifyArchivedSettings({
  SessionsService,
  SessionDirectory,
  SearchService,
  LiveServices,
}) {
  const profile = await mkdtemp(join(tmpdir(), 'archive-settings-'))
  const project = join(profile, 'private-ancestor', 'Test')
  const secret = 'private-host-canary'
  const records = new Map()
  const seed = (id, fields = {}) =>
    records.set(id, {
      id,
      agentId: 'codex',
      projectPath: project,
      origin: 'user',
      title: 'Test title ' + id,
      status: 'closed',
      scratch: false,
      parentId: null,
      permissionCount: 0,
      createdAt: 1,
      updatedAt: 9,
      archivedAt: 10,
      pinnedAt: null,
      acpSessionId: secret,
      error: secret,
      ...fields,
    })
  const updates = []
  const requests = []
  const reads = []
  let hits = []
  let fail
  let block
  let family = []
  let projectSaved = true
  let failTaskRestore = false
  const taskStore = new Map([
    [
      'task-active',
      {
        id: 'task-active',
        title: 'Active task',
        workflowName: 'Ship',
        status: 'running',
        projectPath: project,
        archivedAt: null,
        updatedAt: 90,
        steps: [{ id: 's1', state: 'running' }],
      },
    ],
    [
      'task-arch-old',
      {
        id: 'task-arch-old',
        title: 'Older archived task',
        workflowName: 'Ship',
        status: 'done',
        projectPath: project,
        archivedAt: 100,
        updatedAt: 100,
        steps: [{ id: 's1', state: 'done' }],
      },
    ],
    [
      'task-arch-new',
      {
        id: 'task-arch-new',
        title: `Newer archived task`,
        workflowName: 'Audit',
        status: 'cancelled',
        projectPath: project,
        archivedAt: 200,
        updatedAt: 200,
        steps: [
          { id: 's1', state: 'done' },
          { id: 's2', state: 'error' },
        ],
      },
    ],
  ])
  const removed = []
  const context = {
    profile,
    listed: (id) => id === 'normal',
    sessionDirectory: new SessionDirectory(() => false),
    projectForPin: (handle) =>
      handle === 'active-project' ? { path: project, archivedAt: null } : undefined,
    projectDirectory: {
      forUnarchive: (handle) =>
        handle === 'issued-project' && projectSaved ? { path: project, archivedAt: 42 } : undefined,
      syncArchived: () => {},
    },
    port: {
      async request(method, params) {
        if (method === 'projects.list')
          return projectSaved ? [{ name: 'Test', path: project, archivedAt: 42 }] : []
        if (method === 'tasks.list') return [...taskStore.values()]
        if (method === 'tasks.update') {
          const item = taskStore.get(params.taskId)
          if (!item) throw Error('not_found')
          if (failTaskRestore) return { ...item }
          item.archivedAt = params.archived ? 300 : null
          return { ...item }
        }
        if (method === 'sessions.list') return [...records.values()]
        if (method === 'bots.list')
          return { bots: [{ id: 'work-owner', privateValue: secret }, { id: 'unrelated-owner' }] }
        if (method === 'projects.remove') {
          removed.push(params.path)
          projectSaved = false
          return
        }
        const { sessionId } = params
        if (method === 'sessions.listArchived') {
          requests.push(params)
          let items = [...records.values()].filter((s) => s.archivedAt !== null)
          const count = items.length
          if (params.query) items = items.filter((s) => s.title.includes(params.query))
          if ('projectPath' in params)
            items = items.filter((s) => s.projectPath === params.projectPath)
          if (params.agentId) items = items.filter((s) => s.agentId === params.agentId)
          const cursor = params.cursor ? 2 : 0
          return {
            total: items.length,
            totalArchived: count,
            nextCursor: items.length > cursor + 2 ? 'opaque-cursor-' + secret : null,
            items: items
              .slice(cursor, cursor + 2)
              .map((summary) => ({ summary, parentTitle: null, subSessionCount: 0 })),
            projectFacets: [{ projectPath: project, count }],
            agentFacets: [{ agentId: 'codex', count }],
          }
        }
        if (method === 'sessions.search') {
          assert.deepEqual(params, { query: 'Hello', includeArchived: true })
          return { hits, indexing: { done: 1, total: 5 } }
        }
        if (method === 'sessions.snapshot') {
          reads.push(sessionId)
          const summary = records.get(sessionId)
          const entries = [
            { kind: 'user', id: 'turn', content: [{ type: 'text', text: 'Hello' }] },
            { kind: 'agent', id: 'response', markdown: 'Answer' },
            {
              kind: 'tool',
              id: 'private',
              title: 'Search',
              rawInput: secret,
              output: secret,
              status: 'completed',
            },
            {
              kind: 'user',
              id: 'secret',
              content: [{ type: 'text', text: 'Authorization: Bearer ' + secret }],
            },
            {
              kind: 'user',
              id: 'injected',
              kettu: true,
              content: [{ type: 'text', text: secret }],
            },
          ]
          return { session: summary, older: 5, entries }
        }
        if (method === 'sessions.page') {
          assert.equal(params.before, 5)
          return { entries: [{ kind: 'agent', id: 'older', markdown: 'Earlier' }], older: null }
        }
        if (method === 'sessions.summary') {
          if (block) await block.promise
          return { summary: records.get(sessionId) ?? null, related: family }
        }
        if (sessionId === fail) throw Error(secret)
        updates.push([method, sessionId])
        if (method === 'sessions.unarchive') {
          records.get(sessionId).archivedAt = null
        } else if (method === 'sessions.delete') {
          records.delete(sessionId)
        } else assert.fail(method)
      },
    },
  }
  let token = 0
  const query = {
    action: 'archives',
    request: 'list',
    query: '',
    project: 0,
    agent: 0,
    revision: 0,
    more: false,
  }
  const service = new SessionsService(context, profile)
  const run = (request) => service.handle(0, ++token, { action: 'archives', ...request })
  const bad = async (request, code) =>
    assert.rejects(
      () => run(request),
      (err) => {
        assert.equal(err.code, code)
        assert(!String(err).includes(secret))
        return true
      },
    )
  try {
    for (const local of [undefined, profile + '-other']) {
      const restricted = new SessionsService(
        { ...context, sessionDirectory: new SessionDirectory(() => false) },
        local,
      )
      await assert.rejects(() => restricted.handle(0, 1, query), { code: 'operation_restricted' })
      await restricted.close()
    }
    seed('first', { branch: 'docs-main' })
    seed('second', { title: 'Authorization: Bearer ' + secret })
    seed('third')
    // Pre-filtering by authorized project handle or null (No project) works without exposing paths.
    const byHandle = await run({ ...query, projectHandle: 'active-project' })
    assert.equal(byHandle.selectedProject, byHandle.projects[0].key)
    assert.equal(byHandle.total, 3)
    assert(!JSON.stringify(byHandle).includes('private-ancestor'))
    const byNoProject = await run({ ...query, projectHandle: null })
    assert.equal(typeof byNoProject.selectedProject, 'number')
    assert.equal(byNoProject.total, 0)
    await bad({ ...query, projectHandle: 'forged-handle' }, 'operation_restricted')
    await bad({ ...query, projectHandle: 123 }, 'invalid_request')
    const first = await run(query)
    assert.equal(first.more, true)
    assert.equal(first.totalArchived, 3)
    assert.equal(first.items[0].branch, 'docs-main')
    assert.equal(first.items[1].title, '')
    const raw = JSON.stringify(first)
    assert(!raw.includes(secret) && !raw.includes('private-ancestor'))
    assert.equal(first.projects[0].label, 'Test')
    const open = (key, older = false) => ({ request: 'read', revision: first.revision, key, older })
    await bad({ ...open(first.items[0].key), sessionId: 'guessed' }, 'unexpected_field')
    await bad(open(99999999), 'operation_restricted')
    const recent = await run(open(first.items[0].key))
    assert.equal(recent.more, true)
    assert.deepEqual(
      recent.entries.slice(0, 3).map((entry) => entry.text),
      ['Hello', 'Answer', 'Search'],
    )
    assert(!JSON.stringify(recent).includes(secret))
    await bad(open(first.items[1].key, true), 'operation_restricted')
    const earlier = await run(open(first.items[0].key, true))
    assert.equal(earlier.more, false)
    assert.equal(earlier.entries[0].text, 'Earlier')
    const globalSearch = new SearchService(context, (query) => service.searchArchives(query))
    const find = (overrides = {}) =>
      globalSearch.handle(0, ++token, {
        action: 'search',
        query: 'Hello',
        includeArchived: true,
        ...overrides,
      })
    const search = async () => (await find()).archives
    await assert.rejects(() => find({ includeArchived: 1 }), { code: 'invalid_request' })
    await assert.rejects(() => find({ query: 'x' }), { code: 'invalid_request' })
    await assert.rejects(() => find({ query: 'x'.repeat(201) }), { code: 'text_too_long' })
    await assert.rejects(() => find({ sessionId: 'forged' }), { code: 'unexpected_field' })
    records.get('third').title = 'Hello title'
    seed('active-private-id', { archivedAt: null })
    seed('child-private-id', { parentId: 'first', archivedAt: null, title: 'Child' })
    seed('prepared-private-id', { prepared: true })
    seed('other-private-id', { origin: 'subagent' })
    seed('loop-private-id', { parentId: 'loop-private-id', archivedAt: null })
    const hit = (id, extra = {}) => ({
      sessionId: id,
      archived: true,
      summary: { ...records.get(id) },
      role: 'user',
      matches: 2,
      snippet: 'Hello from archive',
      ...extra,
    })
    hits = [
      {
        sessionId: 'normal',
        entryId: 'message',
        pos: 1,
        role: 'agent',
        snippet: 'Hello from active',
      },
      hit('active-private-id', { archived: false }),
      hit('active-private-id'),
      hit('third', { summary: records.get('second') }),
      hit('third', { summary: { ...records.get('third'), updatedAt: 1 } }),
      hit('prepared-private-id'),
      hit('other-private-id'),
      hit('loop-private-id'),
      hit('first'),
      hit('first'),
      hit('child-private-id', { snippet: 'Authorization: Bearer ' + secret }),
    ]
    family = [records.get('first'), records.get('loop-private-id')]
    const result = await find()
    assert.equal(result.indexing, true)
    assert.deepEqual(
      result.hits.map((hit) => hit.sessionId),
      ['normal'],
    )
    const found = result.archives
    assert.equal(found.revision, first.revision)
    assert.deepEqual(
      found.items.map((item) => item.title),
      ['Test title first', 'Child', 'Hello title'],
    )
    assert.equal(found.items[0].snippet, 'Hello from archive')
    assert.equal(found.items[0].matches, 2)
    assert(!found.items.some((item) => item.deletable))
    assert(!JSON.stringify(found).includes('private-'))
    assert.notEqual(found.items[0].key, first.items[0].key)
    const readChild = open(found.items[1].key)
    assert.equal((await run(readChild)).entries[0].text, 'Hello')
    assert.equal((await run(open(found.items[2].key))).entries[0].text, 'Hello')
    assert.equal(found.items[2].snippet, undefined)
    const snapshotsBeforeChange = reads.length
    records.get('first').archivedAt = null
    await bad(readChild, 'conflict')
    await bad(open(found.items[0].key), 'conflict')
    assert.equal(reads.length, snapshotsBeforeChange)
    records.get('first').archivedAt = 10
    await bad(
      { request: 'restore', keys: [found.items[0].key], revision: first.revision, confirmed: true },
      'operation_restricted',
    )
    const secondSearch = await search()
    await bad(
      { request: 'review', keys: [secondSearch.items[0].key], revision: first.revision },
      'operation_restricted',
    )
    const finalSearch = await search()
    await bad(readChild, 'operation_restricted')
    await run({ request: 'cancel', revision: first.revision })
    await bad(open(finalSearch.items[0].key), 'operation_restricted')
    const expiring = await search()
    const started = Date.now
    try {
      Date.now = () => started() + 6 * 60_000
      await bad(open(expiring.items[0].key), 'conflict')
    } finally {
      Date.now = started
    }
    block = Promise.withResolvers()
    const searching = service.searchArchives('Hello')
    await run({ request: 'cancel', revision: first.revision })
    block.resolve()
    await assert.rejects(searching, { code: 'session_closed' })
    block = undefined
    // Exercise the actual lanes as well. A cancellation must overtake a pending
    // read, and a remote workspace must never gain the local projection bridge.
    for (const remote of [true, false]) {
      const frames = []
      const services = new LiveServices(
        { ...context, sessionDirectory: new SessionDirectory(() => false) },
        (frame) => frames.push(frame),
        { profile, settings: { locale: () => 'en' } },
        remote,
      )
      const send = (service, token, data) => services.process({ id: 0, service, token, data })
      try {
        const before = requests.length
        send('search', 1, { action: 'search', query: 'Hello', includeArchived: true })
        await services.drain()
        if (remote) {
          assert.equal(frames[0].error, 'operation_restricted')
          assert.equal(requests.length, before)
          continue
        }
        const result = frames[0].data
        assert.deepEqual(
          result.hits.map((hit) => hit.sessionId),
          ['normal'],
        )
        assert.deepEqual(
          result.archives.items.map((hit) => hit.title),
          ['Test title first', 'Child', 'Hello title'],
        )
        const { revision, items } = result.archives
        const request = {
          action: 'archives',
          request: 'read',
          revision,
          older: false,
          key: items[1].key,
        }
        send('sessions', 2, request)
        await services.drain()
        assert.equal(frames[1].data.entries[0].text, 'Hello')
        const beforeRead = reads.length
        block = Promise.withResolvers()
        send('sessions', 3, request)
        await setImmediate()
        send('sessions', 4, { action: 'archives', request: 'cancel', revision })
        await setImmediate()
        assert.equal(frames.at(-1).token, 4)
        assert.equal(frames.at(-1).data.request, 'cancel')
        block.resolve()
        await services.drain()
        assert.equal(frames.at(-1).token, 3)
        assert.equal(frames.at(-1).error, 'session_closed')
        assert.equal(reads.length, beforeRead)
        assert(!JSON.stringify(frames).includes('private-'))
      } finally {
        block?.resolve()
        block = undefined
        await services.close()
      }
    }
    family = []
    await globalSearch.close()
    records.get('third').title = 'Test title third'
    for (const id of [...records.keys()]) if (id.endsWith('-private-id')) records.delete(id)
    assert.deepEqual(updates, [])
    const projectPage = { request: 'project', revision: first.revision, handle: 'issued-project' }
    await bad({ ...projectPage, handle: 'guessed-project' }, 'operation_restricted')
    const expanded = await run(projectPage)
    assert.equal(expanded.items.length, 3)
    assert.equal(requests.at(-1).projectPath, project)
    assert.equal(requests.at(-1).limit, 200)
    assert(!JSON.stringify(expanded).includes(secret))
    assert.equal((await run(open(expanded.items[2].key))).entries[0].text, 'Hello')
    await bad(
      {
        request: 'restore',
        revision: first.revision,
        keys: [expanded.items[0].key],
        confirmed: true,
      },
      'operation_restricted',
    )
    assert.deepEqual(updates, [])
    await bad({ ...query, cursor: 'arbitrary' }, 'unexpected_field')
    await bad({ ...query, project: 999 }, 'operation_restricted')
    await bad({ ...query, more: true }, 'conflict')
    const next = await run({ ...query, more: true, revision: first.revision })
    assert.equal(requests.at(-1).cursor, 'opaque-cursor-' + secret)
    assert.equal(next.items.length, 1)
    assert.equal(next.more, false)
    const filtered = await run({
      ...query,
      project: first.projects[0].key,
      agent: first.agents[0].key,
      query: 'third',
    })
    assert.equal(filtered.items.length, 1)
    assert.equal(requests.at(-1).projectPath, project)
    assert.equal(requests.at(-1).agentId, 'codex')
    await run({ request: 'group', revision: filtered.revision, group: 'project' })
    const reopened = new SessionsService(
      { ...context, sessionDirectory: new SessionDirectory(() => false) },
      profile,
    )
    assert.equal((await reopened.handle(0, 1, query)).group, 'project')
    await reopened.close()
    let page = await run(query)
    const review = () =>
      run({ request: 'review', revision: page.revision, keys: [page.items[0].key] })
    const deletion = (nonce) => ({
      request: 'delete',
      confirmed: true,
      nonce,
      revision: page.revision,
    })
    await bad(
      { request: 'review', revision: page.revision, keys: [first.items[0].key] },
      'operation_restricted',
    )
    await bad(
      { request: 'review', revision: page.revision, keys: [page.items[0].key, page.items[0].key] },
      'invalid_request',
    )
    await bad({ ...deletion('not-reviewed'), sessionId: 'first' }, 'unexpected_field')
    await bad(deletion('not-reviewed'), 'operation_restricted')
    let check = await review()
    await bad({ ...deletion(check.nonce), confirmed: false }, 'operation_restricted')
    await bad(deletion(check.nonce), 'operation_restricted')
    check = await review()
    await run({ request: 'cancel', revision: page.revision })
    await bad(deletion(check.nonce), 'operation_restricted')
    check = await review()
    const now = Date.now
    try {
      Date.now = () => now() + 90_000
      await bad(deletion(check.nonce), 'operation_restricted')
    } finally {
      Date.now = now
    }
    check = await review()
    records.get('first').updatedAt++
    const stale = await run(deletion(check.nonce))
    assert.equal(stale.done.length, 0)
    page = await run(query)
    check = await review()
    family = [{ ...records.get('first'), id: 'unexpected-child', parentId: 'first' }]
    const changed = await run(deletion(check.nonce))
    assert.equal(changed.done.length, 0)
    family = []
    assert.deepEqual(updates, [])
    page = await run(query)
    check = await review()
    const deleted = await run(deletion(check.nonce))
    assert.deepEqual(deleted.done, [page.items[0].key])
    await bad(deletion(check.nonce), 'conflict')
    assert.deepEqual(updates, [['sessions.delete', 'first']])
    records.get('second').title = 'normal'
    page = await run(query)
    fail = 'third'
    const restored = await run({
      request: 'restore',
      revision: page.revision,
      confirmed: true,
      keys: page.items.map((item) => item.key),
    })
    assert.equal(restored.total, 2)
    assert.equal(restored.done.length, 1)
    assert.equal(restored.restored[0].archivedAt, null)
    assert.equal(restored.restored[0].id, 'second')
    assert(!JSON.stringify(restored).includes(secret))
    assert.deepEqual(updates, [
      ['sessions.delete', 'first'],
      ['sessions.unarchive', 'second'],
    ])
    fail = undefined
    seed('bot', {
      origin: 'bot_work',
      status: 'running',
      bot: { botId: secret, botName: 'Test bot' },
    })
    page = await run(query)
    assert.equal(page.items[1].deletable, false)
    assert(!JSON.stringify(page).includes(secret))
    await bad(
      { request: 'review', revision: page.revision, keys: [page.items[1].key] },
      'operation_restricted',
    )
    records.get('bot').status = 'closed'
    records.get('bot').bot.botId = 'work-owner'
    page = await run(query)
    const ownerCheck = await run({
      request: 'review',
      revision: page.revision,
      keys: [page.items[1].key],
    })
    assert.deepEqual(ownerCheck.bots, ['work-owner'])
    assert(!JSON.stringify(ownerCheck).includes(secret))
    await run({ request: 'cancel', revision: page.revision })
    await bad(deletion(ownerCheck.nonce), 'operation_restricted')
    records.get('bot').status = 'running'
    page = await run(query)
    block = Promise.withResolvers()
    const reviewing = review()
    await run({ request: 'cancel', revision: page.revision })
    block.resolve()
    await assert.rejects(reviewing, { code: 'session_closed' })
    block = undefined
    const projectReview = () =>
      run({ request: 'reviewProject', handle: 'issued-project', revision: page.revision })
    const projectRemove = (nonce) => ({
      request: 'removeProject',
      confirmed: true,
      nonce,
      revision: page.revision,
    })
    await bad(
      { request: 'reviewProject', handle: 'guessed', revision: page.revision },
      'operation_restricted',
    )
    let reviewProject = await projectReview()
    assert.equal(reviewProject.running, 1)
    assert.equal(reviewProject.sessions, 3)
    assert(!JSON.stringify(reviewProject).includes(project))
    await bad({ ...projectRemove(reviewProject.nonce), path: project }, 'unexpected_field')
    await bad(projectRemove(reviewProject.nonce), 'operation_restricted')
    reviewProject = await projectReview()
    await run({ request: 'cancel', revision: page.revision })
    await bad(projectRemove(reviewProject.nonce), 'operation_restricted')
    reviewProject = await projectReview()
    records.get('bot').status = 'closed'
    await bad(projectRemove(reviewProject.nonce), 'conflict')
    assert.deepEqual(removed, [])
    reviewProject = await projectReview()
    assert.equal(reviewProject.running, 0)
    await run(projectRemove(reviewProject.nonce))
    await bad(projectRemove(reviewProject.nonce), 'conflict')
    assert.deepEqual(removed, [project])

    // Archived tasks listing and one-click restore with strict verification.
    const listedTasks = await run({ request: 'listTasks' })
    assert.equal(listedTasks.request, 'listTasks')
    assert.deepEqual(
      listedTasks.tasks.map((t) => t.id),
      ['task-arch-new', 'task-arch-old'],
    )
    assert.equal(listedTasks.tasks[0].stepDone, 1)
    assert.equal(listedTasks.tasks[0].stepTotal, 2)
    await bad(
      { request: 'restoreTask', taskId: 'task-active', confirmed: true },
      'operation_restricted',
    )
    await bad(
      { request: 'restoreTask', taskId: 'task-arch-new', confirmed: false },
      'operation_restricted',
    )
    failTaskRestore = true
    await bad({ request: 'restoreTask', taskId: 'task-arch-new', confirmed: true }, 'conflict')
    failTaskRestore = false
    const restoredTask = await run({
      request: 'restoreTask',
      taskId: 'task-arch-new',
      confirmed: true,
    })
    assert.equal(restoredTask.request, 'restoreTask')
    assert.equal(restoredTask.taskId, 'task-arch-new')
    assert.deepEqual(
      restoredTask.tasks.map((t) => t.id),
      ['task-arch-old'],
    )

    page = await run(query)
    check = await review()
    block = Promise.withResolvers()
    const pending = run(deletion(check.nonce))
    await service.close()
    block.resolve()
    await assert.rejects(pending, { code: 'session_closed' })
    assert(records.has('third'))
  } finally {
    await service.close()
    await rm(profile, { recursive: true, force: true })
  }
}

export async function verifySearchArchivesHandoff({ ArchivedLibrary, validateSearchArchives }) {
  // 1. Static import hygiene: live-sidecar.ts imports validateSearchArchives, so
  // live-admin-archives.ts must not statically pull in heavy host modules.
  const source = await readFile(new URL('./live-admin-archives.ts', import.meta.url), 'utf8')
  for (const heavy of ['./live-account', './live-projects', './live-bots', 'json-file']) {
    const staticRe = new RegExp(
      `^\\s*import\\s+(?!type\\b)[^;\\n]*['"][^'"]*${heavy.replace('.', '\\.')}`,
      'm',
    )
    assert.equal(staticRe.test(source), false, `unexpected static value import of ${heavy}`)
  }

  // 2. Cross-language SHA-256 signature parity check with Rust archive_signature().
  const knownSig = archiveSignature({
    id: 'arch-root',
    origin: 'user',
    parentId: null,
    agentId: 'codex',
    projectPath: '/ws/Orbit',
    projectOwner: undefined,
    scratch: false,
    archivedAt: 5000,
    updatedAt: 9000,
    title: 'Deploy "v2" \\ Café',
    bot: undefined,
  })
  assert.equal(knownSig, '342e7a6713c8bdc7492eb3ed810ba5dcb199a5796fd1fef272d78beee4939fa7')

  // 3. Strict validation in validateSearchArchives.
  const sigA = 'a'.repeat(64)
  const sigB = 'b'.repeat(64)
  const validBase = {
    revision: 1,
    ttlMs: 120_000,
    items: [
      { key: 0x1000_0001, id: 'first', signature: sigA, agent: 'codex', project: '/ws/Test' },
      {
        key: 0x1000_0002,
        id: 'child',
        signature: sigB,
        ancestor: sigA,
        agent: 'claude-code',
        project: '/ws/Test',
      },
    ],
    history: { key: 0x1000_0001, older: 15 },
  }
  validateSearchArchives(validBase)
  validateSearchArchives({
    revision: 2,
    ttlMs: 0,
    items: [{ key: 0x1000_0001, id: 'first', signature: sigA, agent: 'codex', project: '' }],
    history: { key: 0x1000_0001, older: 0 },
  })

  const customProto = Object.create({ injected: true })
  Object.assign(customProto, validBase)
  for (const invalid of [
    null,
    undefined,
    42,
    'bad',
    [],
    new Map(),
    customProto,
    { ...validBase, rows: [] },
    { ...validBase, entries: [] },
    { ...validBase, revision: 0 },
    { ...validBase, revision: -1 },
    { ...validBase, revision: 1.5 },
    { ...validBase, ttlMs: -1 },
    { ...validBase, ttlMs: 300_001 },
    { ...validBase, ttlMs: 0 }, // ttlMs=0 with 2 items must fail
    { revision: 1, ttlMs: 0, items: [validBase.items[0]] }, // ttlMs=0 without history must fail
    { ...validBase, items: [] },
    {
      ...validBase,
      items: Array.from({ length: 151 }, (_, i) => ({
        key: i + 1,
        id: `s-${i}`,
        signature: sigA,
        agent: 'codex',
        project: '/ws/Test',
      })),
    },
    {
      ...validBase,
      items: [validBase.items[0], { ...validBase.items[0], id: 'other' }], // duplicate key
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], key: 0 }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], key: 0x1_0000_0000_0000 }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], deletable: true }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], owner: 'issued-project' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], id: 'bad\nid' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], signature: 'not-a-sha256' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], signature: 'A'.repeat(64) }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], ancestor: sigA }], // self-ancestor rejected
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], ancestor: undefined }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], agent: 'fake-agent' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], agent: 'not-an-agent' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], project: '/ws/bad\x00path' }],
    },
    {
      ...validBase,
      items: [{ ...validBase.items[0], project: 'p'.repeat(4097) }],
    },
    {
      ...validBase,
      history: { key: 0x1000_9999, older: 5 }, // unknown history key
    },
    {
      ...validBase,
      history: { key: 0x1000_0001, older: null },
    },
    {
      ...validBase,
      history: { key: 0x1000_0001, older: -1 },
    },
    {
      ...validBase,
      history: { key: 0x1000_0001, older: 5, rows: [] },
    },
  ]) {
    assert.throws(() => validateSearchArchives(invalid), /Invalid search archives/)
  }

  // 4. End-to-end Rust -> Node read-only handoff & hasActiveState() lifecycle.
  const profile = await mkdtemp(join(tmpdir(), 'archive-handoff-'))
  const project = join(profile, 'private-ancestor', 'Test')
  const records = new Map()
  const seed = (id, fields = {}) =>
    records.set(id, {
      id,
      agentId: 'codex',
      projectPath: project,
      origin: 'user',
      title: 'Title ' + id,
      status: 'closed',
      scratch: false,
      parentId: null,
      permissionCount: 0,
      createdAt: 1,
      updatedAt: 9,
      archivedAt: 10,
      pinnedAt: null,
      ...fields,
    })
  seed('root', { title: 'Root archived' })
  seed('child', { agentId: 'claude-code', parentId: 'root', archivedAt: null, title: 'Child' })
  let snapshotProjectOverride = null
  const pageCalls = []
  const snapshotCalls = []
  const ctx = {
    profile,
    projectForPin: () => undefined,
    projectDirectory: {
      forUnarchive: (h) => (h === 'issued' ? { path: project, archivedAt: 42 } : undefined),
      syncArchived: () => {},
    },
    port: {
      async request(method, params) {
        if (method === 'sessions.summary') {
          const summary = records.get(params.sessionId) ?? null
          const related = params.sessionId === 'child' ? [records.get('root')] : []
          return { summary, related }
        }
        if (method === 'sessions.snapshot') {
          snapshotCalls.push(params.sessionId)
          const base = records.get(params.sessionId)
          return {
            session: snapshotProjectOverride
              ? { ...base, projectPath: snapshotProjectOverride }
              : base,
            older: 15,
            entries: [
              { kind: 'user', id: 'u-recent', content: [{ type: 'text', text: 'Recent' }] },
            ],
          }
        }
        if (method === 'sessions.page') {
          pageCalls.push(params)
          assert.equal(params.before, 15)
          return {
            entries: [{ kind: 'agent', id: 'a-old', markdown: 'Older page from Node' }],
            older: null,
          }
        }
        if (method === 'sessions.listArchived') {
          return {
            total: 1,
            totalArchived: 1,
            nextCursor: null,
            items: [{ summary: records.get('root'), parentTitle: null, subSessionCount: 0 }],
            projectFacets: [{ projectPath: project, count: 1 }],
            agentFacets: [{ agentId: 'codex', count: 1 }],
          }
        }
        if (method === 'sessions.list') return [...records.values()]
        if (method === 'projects.list') return [{ name: 'Test', path: project, archivedAt: 42 }]
        if (method === 'tasks.list') {
          return [
            {
              id: 'task-arch-1',
              title: 'Task',
              workflowName: 'WF',
              status: 'done',
              projectPath: project,
              archivedAt: 100,
              updatedAt: 100,
              steps: [],
            },
          ]
        }
        assert.fail(`unexpected method ${method}`)
      },
    },
  }

  const library = new ArchivedLibrary(ctx, profile, () => {})
  try {
    assert.equal(library.hasActiveState(), false)

    const rootKey = 0x2000_0001
    const childKey = 0x2000_0002
    const exportedFromRust = {
      revision: 1,
      ttlMs: 120_000,
      items: [
        {
          key: rootKey,
          id: 'root',
          signature: archiveSignature(records.get('root')),
          agent: 'codex',
          project,
        },
        {
          key: childKey,
          id: 'child',
          signature: archiveSignature(records.get('child')),
          ancestor: archiveSignature(records.get('root')),
          agent: 'claude-code',
          project,
        },
      ],
      history: { key: rootKey, older: 15 },
    }
    library.restoreSearchArchives(exportedFromRust)
    assert.equal(library.hasActiveState(), true)

    // Continuing read(older: true) on the opened Rust key works on the same revision.
    const olderPage = await library.handle({
      request: 'read',
      revision: 1,
      key: rootKey,
      older: true,
    })
    assert.equal(olderPage.revision, 1)
    assert.equal(olderPage.key, rootKey)
    assert.equal(olderPage.more, false)
    assert.deepEqual(olderPage.entries, [{ kind: 'agent', text: 'Older page from Node' }])
    assert.deepEqual(pageCalls, [{ sessionId: 'root', before: 15 }])

    // Opening another search hit with read(older: false) works on the same revision.
    const childPage = await library.handle({
      request: 'read',
      revision: 1,
      key: childKey,
      older: false,
    })
    assert.equal(childPage.revision, 1)
    assert.equal(childPage.key, childKey)
    assert.equal(childPage.more, true)
    assert.deepEqual(childPage.entries, [{ kind: 'user', text: 'Recent' }])

    // Read-only guarantee: restored search keys never authorize restore, review, or delete.
    await assert.rejects(
      () => library.handle({ request: 'restore', revision: 1, keys: [rootKey], confirmed: true }),
      { code: 'invalid_request' },
    )
    library.restoreSearchArchives(exportedFromRust)
    await assert.rejects(
      () => library.handle({ request: 'review', revision: 1, keys: [rootKey] }),
      { code: 'invalid_request' },
    )
    library.restoreSearchArchives(exportedFromRust)
    await assert.rejects(
      () => library.handle({ request: 'delete', revision: 1, nonce: 'forged', confirmed: true }),
      { code: 'operation_restricted' },
    )

    // Even when management rows are populated at the same revision, restored search keys
    // stay strictly inside searchRows and cannot authorize restore or review.
    const listed = await library.handle({
      request: 'list',
      query: '',
      project: 0,
      agent: 0,
      revision: 0,
      more: false,
    })
    assert.equal(listed.items.length, 1)
    library.restoreSearchArchives({ ...exportedFromRust, revision: listed.revision })
    await assert.rejects(
      () =>
        library.handle({
          request: 'restore',
          revision: listed.revision,
          keys: [rootKey],
          confirmed: true,
        }),
      { code: 'operation_restricted' },
    )
    library.restoreSearchArchives({ ...exportedFromRust, revision: listed.revision })
    await assert.rejects(
      () => library.handle({ request: 'review', revision: listed.revision, keys: [rootKey] }),
      { code: 'operation_restricted' },
    )

    // Re-restore on a clean library instance for projectPath, ancestor, expiry, and lifecycle checks.
    library.close()
    const fresh = new ArchivedLibrary(ctx, profile, () => {})
    try {
      fresh.restoreSearchArchives(exportedFromRust)
      snapshotProjectOverride = join(profile, 'other-project')
      await assert.rejects(
        () => fresh.handle({ request: 'read', revision: 1, key: childKey, older: false }),
        { code: 'conflict' },
      )
      snapshotProjectOverride = null

      records.get('root').archivedAt = null
      const snapsBefore = snapshotCalls.length
      await assert.rejects(
        () => fresh.handle({ request: 'read', revision: 1, key: childKey, older: false }),
        { code: 'conflict' },
      )
      assert.equal(snapshotCalls.length, snapsBefore)
      records.get('root').archivedAt = 10

      // Expired search grant with open history (ttlMs: 0): older:true succeeds, then once
      // exhausted hasActiveState() drops to false; older:false fails with conflict.
      fresh.restoreSearchArchives({
        revision: 1,
        ttlMs: 0,
        items: [exportedFromRust.items[0]],
        history: { key: rootKey, older: 15 },
      })
      assert.equal(fresh.hasActiveState(), true)
      const afterExpiryOlder = await fresh.handle({
        request: 'read',
        revision: 1,
        key: rootKey,
        older: true,
      })
      assert.equal(afterExpiryOlder.more, false)
      assert.equal(fresh.hasActiveState(), false)
      await assert.rejects(
        () => fresh.handle({ request: 'read', revision: 1, key: rootKey, older: false }),
        { code: 'conflict' },
      )

      // Unexpired search grant without history becomes inactive once TTL elapses.
      fresh.restoreSearchArchives({
        revision: 1,
        ttlMs: 60_000,
        items: [exportedFromRust.items[0]],
      })
      assert.equal(fresh.hasActiveState(), true)
      const realNow = Date.now
      try {
        Date.now = () => realNow() + 120_000
        assert.equal(fresh.hasActiveState(), false)
        await assert.rejects(
          () => fresh.handle({ request: 'read', revision: 1, key: rootKey, older: false }),
          { code: 'conflict' },
        )
      } finally {
        Date.now = realNow
      }

      // Cancel clears searchRows/history and drops hasActiveState() back to false.
      fresh.restoreSearchArchives(exportedFromRust)
      assert.equal(fresh.hasActiveState(), true)
      await fresh.handle({ request: 'cancel', revision: 1 })
      assert.equal(fresh.hasActiveState(), false)

      // Management states keep hasActiveState() true, and expired removal does not pin awake.
      await fresh.handle({ request: 'reviewProject', revision: 1, handle: 'issued' })
      assert.equal(fresh.hasActiveState(), true)
      try {
        Date.now = () => realNow() + 90_000
        assert.equal(fresh.hasActiveState(), false)
      } finally {
        Date.now = realNow
      }
      await fresh.handle({ request: 'cancel', revision: 1 })
      assert.equal(fresh.hasActiveState(), false)

      await fresh.handle({ request: 'listTasks' })
      assert.equal(fresh.hasActiveState(), true)

      fresh.close()
      assert.equal(fresh.hasActiveState(), false)
    } finally {
      fresh.close()
    }
  } finally {
    library.close()
    await rm(profile, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { withHostModules } = await import('./host-import.mjs')
  await withHostModules(async (load) => {
    const archives = await load('live-admin-archives.ts')
    await verifySearchArchivesHandoff(archives)
    const sessions = await load('live-sessions.ts')
    const { SearchService } = await load('live-search.ts')
    const { LiveServices } = await load('live-services.ts')
    await verifyArchivedSettings({ ...sessions, SearchService, LiveServices })
  })
  console.log('Live admin archives checks passed.')
}
