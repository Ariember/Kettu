import assert from 'node:assert/strict'
import console from 'node:console'
import { realpath } from 'node:fs/promises'
import path from 'node:path'
import { setImmediate } from 'node:timers/promises'

export async function verifyLiveProjects(LiveClient) {
  const hidden = 'private-project-field'
  const project = {
    path: await realpath(import.meta.dirname),
    name: 'same',
    missing: false,
    archivedAt: null,
    pinnedAt: null,
    scripts: [hidden],
    folders: [hidden],
  }
  const other = { ...project, path: path.resolve('second', 'same'), missing: true, pinnedAt: 0 }
  const archived = { ...project, path: path.resolve('archived'), archivedAt: 0 }
  const legacy = { ...project, path: path.resolve('legacy'), pinnedAt: undefined, handle: hidden }
  const records = [project, other, archived, legacy]
  const session = {
    id: 'in-folder',
    projectPath: project.path,
    agentId: 'codex',
    origin: 'user',
    status: 'closed',
    parentId: null,
    archivedAt: null,
    pinnedAt: 3,
    pinScope: 'project',
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 0,
    title: 'Pinned session',
  }
  const frames = []
  const writes = []
  let client
  let token = 0
  let list
  let write
  const port = {
    async request(method, params) {
      switch (method) {
        case 'projects.list':
          assert.equal(params, undefined)
          return list ? list() : records.map((p) => ({ ...p }))
        case 'agents.list':
          return []
        case 'sessions.list':
          return [session, { ...session, id: 'global', pinScope: 'global' }]
        case 'projects.add':
          assert.deepEqual(params, { path: project.path })
          return { ...project }
        case 'projects.pin': {
          writes.push(params)
          if (write) return write(params)
          const row = records.find((p) => p.path === params.path)
          row.pinnedAt = params.pinned ? 42 : null
          client.receive({ type: 'projects.changed', projects: records })
          return
        }
        default:
          assert.fail('Unexpected host request')
      }
    },
  }

  async function connect() {
    client = new LiveClient(port, (frame) => frames.push(frame))
    await client.start()
    const catalog = frames.shift()
    assert.equal(catalog.op, 'catalog')
    assert.deepEqual(
      catalog.sessions.map(({ id, pinnedAt, pinScope }) => [id, pinnedAt, pinScope]),
      [
        ['in-folder', 3, 'project'],
        ['global', 3, undefined],
      ],
    )
    assert(!JSON.stringify(catalog).includes(hidden))
    return catalog.projects
  }
  function send(data, id = 0) {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'projects', id, token: ++token, data }),
    )
  }
  async function invoke(data, id = 0) {
    send(data, id)
    await client.drain()
    assert.equal(frames.length, 1)
    const frame = frames.shift()
    assert.equal(frame.op, 'service')
    assert.equal(frame.service, 'projects')
    assert.equal(frame.id, id)
    assert.equal(frame.token, token)
    assert(!JSON.stringify(frame).includes(hidden))
    return frame
  }

  const catalog = await connect()
  assert.equal(catalog.length, 3)
  const [first, second, unsupported] = catalog
  assert.deepEqual(first, {
    name: project.name,
    path: project.path,
    missing: false,
    pinnedAt: null,
    handle: first.handle,
  })
  assert.equal(typeof first.handle, 'string')
  assert.notEqual(first.handle, second.handle)
  assert.equal(second.pinnedAt, 0)
  assert(!('pinnedAt' in unsupported || 'handle' in unsupported))
  const pin = { action: 'pin', handle: first.handle, pinned: true }
  const unpin = { ...pin, pinned: false }
  for (const bad of [
    null,
    [],
    { ...pin, action: 'projects.pin' },
    { ...pin, action: 'remove' },
    { ...pin, path: other.path },
    { ...pin, project: project.path },
    { ...pin, handle: other.path },
    { ...pin, handle: archived.path },
    { ...pin, handle: undefined },
    { ...pin, handle: hidden },
    { ...pin, pinned: 1 },
    { ...pin, pinned: null },
  ]) {
    assert.ok((await invoke(bad)).error)
  }
  assert.ok((await invoke(pin, 1)).error)
  assert.deepEqual(writes, [])

  // A changed event can arrive before the write resolves or even rejects.
  let reject
  write = () =>
    new Promise((_, fail) => {
      client.receive({ type: 'projects.changed', projects: [{ ...project, pinnedAt: 22 }, other] })
      reject = fail
    })
  send(pin)
  await setImmediate()
  assert.deepEqual(frames, [])
  reject(new Error(hidden))
  await client.drain()
  assert.equal(frames.length, 1)
  assert.equal(frames.shift().error, 'request_failed')

  write = () => undefined
  assert.equal((await invoke(pin)).error, 'conflict')
  write = undefined
  const confirmed = await invoke(pin)
  assert.deepEqual(confirmed.data, { action: 'pin', project: { ...first, pinnedAt: 42 } })
  assert.deepEqual(writes.at(-1), { path: project.path, pinned: true })
  assert.equal(other.pinnedAt, 0)
  assert.equal((await invoke({ ...unpin, handle: second.handle })).data.project.pinnedAt, null)
  assert.deepEqual(writes.at(-1), { path: other.path, pinned: false })
  assert.equal(project.pinnedAt, 42)

  const before = writes.length
  for (const rows of [
    [other],
    [project, project],
    [{ ...project, pinnedAt: 48 }],
    [{ ...project, archivedAt: 9 }],
    [{ ...project, pinnedAt: undefined }],
  ]) {
    list = () => rows
    assert.ok((await invoke(unpin)).error)
  }
  assert.equal(writes.length, before)

  // A stale list cannot authorize a write after the project disappears.
  list = () => {
    client.receive({ type: 'projects.changed', projects: [other] })
    return records
  }
  assert.equal((await invoke(unpin)).error, 'conflict')
  assert.equal(writes.length, before)

  list = undefined
  write = () => {
    list = () => {
      client.receive({ type: 'projects.changed', projects: [project, other] })
      return [{ ...project, pinnedAt: null }]
    }
  }
  assert.equal((await invoke(unpin)).error, 'conflict')

  // Never infer a successful unpin from a missing field, a different project
  // with the same name or an invalid host timestamp.
  for (const rows of [
    [other],
    [{ ...project, pinnedAt: null, archivedAt: 9 }],
    ...[undefined, -1, '0', 1.5, Number.MAX_SAFE_INTEGER + 1].map((pinnedAt) => [
      { ...project, pinnedAt },
    ]),
  ]) {
    list = undefined
    write = () => {
      list = () => rows
    }
    assert.ok((await invoke(unpin)).error)
  }
  write = list = undefined
  await client.close()
  const [restored] = await connect()
  assert.equal(restored.pinnedAt, 42)
  assert.notEqual(restored.handle, first.handle)
  const count = writes.length
  assert.equal((await invoke(unpin)).error, 'project_unavailable')
  assert.equal(writes.length, count)
  assert.equal((await invoke({ ...unpin, handle: restored.handle })).data.project.pinnedAt, null)
  await client.close()

  const [again] = await connect()
  assert.equal(again.pinnedAt, null)
  client.processLine(JSON.stringify({ v: 1, op: 'addproject', id: 1, path: project.path }))
  await client.drain()
  const opened = frames.shift()
  assert.equal(opened.op, 'project')
  assert.equal(opened.project.path, project.path)
  assert.equal(opened.project.pinnedAt, null)
  assert.notEqual(opened.project.handle, again.handle)
  assert.equal((await invoke({ ...pin, handle: again.handle })).error, 'project_unavailable')
  let release
  list = () => new Promise((resolve) => (release = resolve))
  send({ ...pin, handle: opened.project.handle })
  await setImmediate()
  const closing = client.close()
  release(records)
  await closing
  assert.deepEqual(frames, [])
  assert.equal(project.pinnedAt, null)

  await verifyProjectManagement(LiveClient, project.path)
}

async function verifyProjectManagement(LiveClient, realDir) {
  const secret = 'secret-project-token-9911'
  const secondPath = path.resolve('second', 'beta')
  const archivedPath = path.resolve('archived', 'gamma')
  const projects = [
    {
      path: realDir,
      name: 'Alpha',
      missing: false,
      archivedAt: null,
      pinnedAt: null,
      order: 0,
      lastActivityAt: 1000,
      scripts: [secret],
      folders: [realDir, secret],
      repositories: [{ path: realDir, name: 'Alpha', source: 'primary', git: true }],
      secretField: secret,
    },
    {
      path: secondPath,
      name: 'Beta',
      missing: true,
      archivedAt: null,
      pinnedAt: 10,
      order: 1,
      lastActivityAt: 2000,
      scripts: [secret],
    },
    {
      path: archivedPath,
      name: 'Gamma',
      missing: false,
      archivedAt: 5,
      pinnedAt: null,
      scripts: [secret],
    },
  ]
  let groups = [{ id: 'grp-1', name: 'Core', order: 0, secret }]
  const noProject = {
    pinnedAt: null,
    sessionSort: undefined,
    pinnedSessionSort: undefined,
    secretField: [secret],
  }
  const calls = []
  const frames = []
  let token = 0
  let failGroups = false
  let client

  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return projects.map((p) => ({ ...p }))
        case 'projects.groups':
          if (failGroups) throw new Error(secret)
          return groups.map((g) => ({ ...g }))
        case 'projects.noProject':
          return { ...noProject }
        case 'sessions.list':
        case 'agents.list':
          return []
        case 'projects.createGroup': {
          const created = {
            id: `grp-${groups.length + 1}`,
            name: params.name,
            order: groups.length,
          }
          groups.push(created)
          return { ...created, secret }
        }
        case 'projects.renameGroup': {
          const target = groups.find((g) => g.id === params.id)
          assert.ok(target)
          target.name = params.name
          return { ...target, secret }
        }
        case 'projects.deleteGroup': {
          groups = groups.filter((g) => g.id !== params.id).map((g, order) => ({ ...g, order }))
          for (const row of projects) {
            if (row.groupId === params.id) delete row.groupId
          }
          return
        }
        case 'projects.reorderGroups': {
          const byId = new Map(groups.map((g) => [g.id, g]))
          groups = params.ids.map((id, order) => ({ ...byId.get(id), order }))
          return groups.map((g) => ({ ...g }))
        }
        case 'projects.move': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          if (params.groupId === null) delete row.groupId
          else if (params.groupId !== undefined) row.groupId = params.groupId
          const ordered = projects.filter((p) => p !== row)
          const idx = params.before
            ? ordered.findIndex((p) => p.path === params.before)
            : ordered.length
          ordered.splice(idx < 0 ? ordered.length : idx, 0, row)
          ordered.forEach((p, order) => (p.order = order))
          projects.splice(0, projects.length, ...ordered)
          return
        }
        case 'projects.update': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          if (params.name !== undefined) {
            const trimmed = params.name === null ? '' : params.name.trim()
            if (!trimmed) {
              row.name = path.basename(row.path)
              delete row.customName
            } else {
              row.name = trimmed
              row.customName = true
            }
          }
          if (params.groupId !== undefined) {
            if (params.groupId === null) delete row.groupId
            else row.groupId = params.groupId
          }
          return { ...row, secret }
        }
        case 'projects.setSessionSort': {
          if (params.pinned) {
            noProject.pinnedSessionSort = params.sort === 'pin' ? undefined : params.sort
            if (params.order !== undefined) noProject.pinnedSessionOrder = [...params.order]
          } else if (params.path === null) {
            noProject.sessionSort = params.sort === 'activity' ? undefined : params.sort
            if (params.order !== undefined) noProject.sessionOrder = [...params.order]
          } else {
            const row = projects.find((p) => p.path === params.path)
            assert.ok(row)
            row.sessionSort = params.sort === 'activity' ? undefined : params.sort
            if (params.order !== undefined) row.sessionOrder = [...params.order]
          }
          return
        }
        default:
          assert.fail(`Unexpected host request: ${method}`)
      }
    },
  }

  async function invoke(data) {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'projects', id: 0, token: ++token, data }),
    )
    await client.drain()
    assert.equal(frames.length, 1)
    const frame = frames.shift()
    assert.equal(frame.op, 'service')
    assert.equal(frame.service, 'projects')
    assert.equal(frame.token, token)
    assert(!JSON.stringify(frame).includes(secret), 'Secret leaked in projects reply')
    return frame
  }

  client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  const catalog = frames.shift()
  assert.equal(catalog.op, 'catalog')
  const [alpha, beta] = catalog.projects
  assert.ok(alpha.handle && beta.handle)

  // Real load failure surfaces safe error code without leaking host error details.
  failGroups = true
  const failedList = await invoke({ action: 'list' })
  assert.equal(failedList.error, 'request_failed')
  failGroups = false

  // Successful list projects only allowlisted fields and omits archived projects.
  const listed = await invoke({ action: 'list' })
  assert.equal(listed.data.action, 'list')
  assert.deepEqual(listed.data.groups, [{ id: 'grp-1', name: 'Core', order: 0 }])
  assert.equal(listed.data.projects.length, 2)
  assert.equal(listed.data.projects[0].path, realDir)
  assert.equal('scripts' in listed.data.projects[0], false)
  assert.equal('secretField' in listed.data.noProject, false)

  // Reject raw paths, unknown handles, unknown fields, invalid names, and self-move.
  const callsBeforeReject = calls.length
  for (const bad of [
    { action: 'list', extra: 1 },
    { action: 'createGroup', name: '   ' },
    { action: 'createGroup', name: 'Bad\nName' },
    { action: 'createGroup', name: 'Valid', handle: realDir },
    { action: 'renameGroup', id: 'grp-1', name: '' },
    { action: 'move', handle: realDir, groupId: 'grp-1' },
    { action: 'move', handle: alpha.handle },
    { action: 'move', handle: alpha.handle, beforeHandle: alpha.handle },
    { action: 'move', handle: alpha.handle, path: secondPath, groupId: 'grp-1' },
    { action: 'update', handle: archivedPath, name: 'Nope' },
    { action: 'update', handle: alpha.handle },
    { action: 'update', handle: alpha.handle, name: 'x'.repeat(201) },
    { action: 'setSessionSort', target: 'project', handle: alpha.handle, sort: 'pin' },
    { action: 'setSessionSort', target: 'noProject', handle: alpha.handle, sort: 'name' },
    { action: 'setSessionSort', target: 'pinned', handle: alpha.handle, sort: 'name' },
    { action: 'setSessionSort', target: 'other', sort: 'name' },
    { action: 'setSessionSort', target: 'pinned', sort: 'custom', order: ['bad id with space'] },
    { action: 'setSessionSort', target: 'noProject', sort: 'custom', order: [''] },
  ]) {
    assert.ok((await invoke(bad)).error, `Expected rejection for ${JSON.stringify(bad)}`)
  }
  assert.equal(calls.length, callsBeforeReject)

  // Create group and assign project atomically via handle.
  const created = await invoke({
    action: 'createGroup',
    name: '  AI Tools  ',
    handle: alpha.handle,
  })
  assert.equal(created.data.group.name, 'AI Tools')
  assert.equal(created.data.groups.length, 2)
  assert.equal(
    created.data.projects.find((p) => p.path === realDir)?.groupId,
    created.data.group.id,
  )

  // Rename and reorder groups.
  const renamed = await invoke({ action: 'renameGroup', id: created.data.group.id, name: 'Agents' })
  assert.equal(renamed.data.group.name, 'Agents')
  const reordered = await invoke({ action: 'reorderGroups', ids: [created.data.group.id, 'grp-1'] })
  assert.deepEqual(
    reordered.data.groups.map((g) => g.id),
    [created.data.group.id, 'grp-1'],
  )

  // Move project before another handle & ungroup (groupId: null).
  const moved = await invoke({
    action: 'move',
    handle: beta.handle,
    beforeHandle: alpha.handle,
    groupId: 'grp-1',
  })
  assert.equal(moved.data.projects.find((p) => p.path === secondPath)?.groupId, 'grp-1')
  assert.equal(moved.data.projects[0].path, secondPath)
  const ungrouped = await invoke({ action: 'move', handle: alpha.handle, groupId: null })
  assert.equal(ungrouped.data.projects.find((p) => p.path === realDir)?.groupId, undefined)

  // Rename project display name & reset to folder basename with null.
  const renamedProj = await invoke({ action: 'update', handle: alpha.handle, name: 'Kettu Main' })
  assert.equal(renamedProj.data.project.name, 'Kettu Main')
  assert.equal(renamedProj.data.projects.find((p) => p.path === realDir)?.customName, true)
  const resetProj = await invoke({ action: 'update', handle: alpha.handle, name: null })
  assert.equal(resetProj.data.project.name, path.basename(realDir))
  assert.equal(resetProj.data.projects.find((p) => p.path === realDir)?.customName, undefined)

  // Persist session sort across project, noProject, and pinned scopes (including created).
  const sortedProj = await invoke({
    action: 'setSessionSort',
    target: 'project',
    handle: alpha.handle,
    sort: 'created',
  })
  assert.equal(sortedProj.data.projects.find((p) => p.path === realDir)?.sessionSort, 'created')
  const sortedProjName = await invoke({
    action: 'setSessionSort',
    target: 'project',
    handle: alpha.handle,
    sort: 'name',
  })
  assert.equal(sortedProjName.data.projects.find((p) => p.path === realDir)?.sessionSort, 'name')
  const sortedNoProj = await invoke({
    action: 'setSessionSort',
    target: 'noProject',
    sort: 'created',
  })
  assert.equal(sortedNoProj.data.noProject.sessionSort, 'created')
  const sortedPinned = await invoke({
    action: 'setSessionSort',
    target: 'pinned',
    sort: 'created',
  })
  assert.equal(sortedPinned.data.noProject.pinnedSessionSort, 'created')
  const rereadAfterSort = await invoke({ action: 'list' })
  assert.equal(rereadAfterSort.data.projects.find((p) => p.path === realDir)?.sessionSort, 'name')
  assert.equal(rereadAfterSort.data.noProject.sessionSort, 'created')
  assert.equal(rereadAfterSort.data.noProject.pinnedSessionSort, 'created')

  // Persist custom session order across project, noProject, and pinned scopes.
  const customProj = await invoke({
    action: 'setSessionSort',
    target: 'project',
    handle: alpha.handle,
    sort: 'custom',
    order: ['sess-2', 'sess-1', 'sess-2'],
  })
  assert.equal(customProj.data.projects.find((p) => p.path === realDir)?.sessionSort, 'custom')
  assert.deepEqual(customProj.data.projects.find((p) => p.path === realDir)?.sessionOrder, [
    'sess-2',
    'sess-1',
  ])
  const customNoProj = await invoke({
    action: 'setSessionSort',
    target: 'noProject',
    sort: 'custom',
    order: ['scratch-b', 'scratch-a'],
  })
  assert.deepEqual(customNoProj.data.noProject.sessionOrder, ['scratch-b', 'scratch-a'])
  const customPinned = await invoke({
    action: 'setSessionSort',
    target: 'pinned',
    sort: 'custom',
    order: ['pin-2', 'pin-1'],
  })
  assert.equal(customPinned.data.noProject.pinnedSessionSort, 'custom')
  assert.deepEqual(customPinned.data.noProject.pinnedSessionOrder, ['pin-2', 'pin-1'])
  const rereadCustom = await invoke({ action: 'list' })
  assert.deepEqual(rereadCustom.data.projects.find((p) => p.path === realDir)?.sessionOrder, [
    'sess-2',
    'sess-1',
  ])
  assert.deepEqual(rereadCustom.data.noProject.pinnedSessionOrder, ['pin-2', 'pin-1'])

  // Dissolve group without removing projects.
  const deleted = await invoke({ action: 'deleteGroup', id: 'grp-1' })
  assert.equal(deleted.data.groups.length, 1)
  assert.equal(deleted.data.projects.length, 2)
  assert.equal(deleted.data.projects.find((p) => p.path === secondPath)?.groupId, undefined)

  // External projects.changed while idle pushes a reload trigger to the UI.
  client.receive({ type: 'projects.changed', projects, projectGroups: groups, noProject })
  assert.deepEqual(frames.shift(), {
    v: 1,
    op: 'service',
    service: 'projects',
    id: 0,
    token: 0,
    data: { event: 'changed' },
  })

  // Closing stops push events and rejects stale handles across reconnects without calling host.
  const oldHandle = alpha.handle
  await client.close()
  const callsAfterClose = calls.length
  client.receive({ type: 'projects.changed', projects, projectGroups: groups, noProject })
  assert.deepEqual(frames, [])
  assert.equal(calls.length, callsAfterClose)

  client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  frames.shift()
  const callsBeforeStale = calls.length
  const stale = await invoke({ action: 'update', handle: oldHandle, name: 'Stale' })
  assert.equal(stale.error, 'project_unavailable')
  assert.equal(calls.length, callsBeforeStale)
  await client.close()

  await verifyArchiveRescanAndPinnedOrder(LiveClient, realDir)
}

async function verifyArchiveRescanAndPinnedOrder(LiveClient, realDir) {
  const secret = 'archive-secret-canary-4021'
  const secondPath = path.resolve('second', 'beta')
  const preArchivedPath = path.resolve('archived', 'omega')
  const roguePath = path.resolve('rogue', 'unknown')
  const projects = [
    {
      path: realDir,
      name: 'Alpha',
      missing: false,
      archivedAt: null,
      pinnedAt: 10,
      repositories: [{ path: realDir, name: 'Alpha', source: 'primary', git: false }],
      scripts: [secret],
      folders: [realDir],
    },
    {
      path: secondPath,
      name: 'Beta',
      missing: false,
      archivedAt: null,
      pinnedAt: 20,
      repositories: [{ path: secondPath, name: 'Beta', source: 'primary', git: true }],
      scripts: [secret],
    },
    {
      path: preArchivedPath,
      name: 'Omega',
      missing: false,
      archivedAt: 500,
      pinnedAt: null,
      scripts: [secret],
    },
  ]
  let sessions = []
  let runningWorkIds = []
  const noProject = { pinnedAt: null, pinnedProjectOrder: null }
  const frames = []
  let token = 0
  let client

  const port = {
    async request(method, params) {
      switch (method) {
        case 'projects.list':
          return projects.map((p) => ({ ...p }))
        case 'projects.groups':
          return []
        case 'projects.noProject':
          return { ...noProject }
        case 'sessions.list':
          return sessions.map((s) => ({ ...s }))
        case 'sessions.runningWork':
          return {
            sessions: params.sessionIds
              .filter((id) => runningWorkIds.includes(id))
              .map((sessionId) => ({ sessionId })),
          }
        case 'agents.list':
          return []
        case 'projects.setPinnedOrder':
          noProject.pinnedProjectOrder = [...params.order]
          return
        case 'projects.rescan': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          row.repositories = [{ path: row.path, name: row.name, source: 'primary', git: true }]
          return { ...row, secret }
        }
        case 'projects.archive': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          row.archivedAt = 900
          row.pinnedAt = null
          return { ...row, secret }
        }
        case 'projects.unarchive': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          row.archivedAt = null
          return { ...row, secret }
        }
        default:
          assert.fail(`Unexpected host request: ${method}`)
      }
    },
  }

  async function invoke(data) {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'projects', id: 0, token: ++token, data }),
    )
    await client.drain()
    assert.equal(frames.length, 1)
    const frame = frames.shift()
    assert.equal(frame.op, 'service')
    assert.equal(frame.service, 'projects')
    assert.equal(frame.token, token)
    assert(!JSON.stringify(frame).includes(secret), 'Secret leaked in archive/rescan reply')
    return frame
  }

  client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  const catalog = frames.shift()
  assert.equal(catalog.op, 'catalog')
  const [alpha, beta] = catalog.projects

  // List exposes allowlisted archived projects with opaque handles, never registering active roots.
  const listed = await invoke({ action: 'list' })
  assert.equal(listed.data.archivedProjects.length, 1)
  const omegaArchived = listed.data.archivedProjects[0]
  assert.equal(omegaArchived.path, preArchivedPath)
  assert.equal(omegaArchived.archivedAt, 500)
  assert.equal(typeof omegaArchived.handle, 'string')
  assert.equal('scripts' in omegaArchived, false)

  // Archived handle cannot be used as active handle; raw paths are rejected for archive/unarchive/rescan/setPinnedOrder.
  for (const bad of [
    { action: 'archive', handle: realDir },
    { action: 'archive', handle: omegaArchived.handle },
    { action: 'unarchive', handle: preArchivedPath },
    { action: 'unarchive', handle: alpha.handle },
    { action: 'rescan', handle: realDir },
    { action: 'rescan', handle: omegaArchived.handle },
    { action: 'setPinnedOrder', handles: [] },
    { action: 'setPinnedOrder', handles: [realDir] },
    { action: 'setPinnedOrder', handles: [alpha.handle, alpha.handle] },
  ]) {
    assert.ok((await invoke(bad)).error, `Expected rejection for ${JSON.stringify(bad)}`)
  }

  // setPinnedOrder persists pinned project order via active handles.
  const reorderedPins = await invoke({
    action: 'setPinnedOrder',
    handles: [beta.handle, alpha.handle],
  })
  assert.deepEqual(reorderedPins.data.noProject.pinnedProjectOrder, [secondPath, realDir])

  // rescan refreshes git/missing metadata via active handle.
  const rescanned = await invoke({ action: 'rescan', handle: alpha.handle })
  assert.equal(rescanned.data.project.path, realDir)
  assert.equal(rescanned.data.project.git, true)

  // Archive is blocked when host reports a running or background session in the project.
  sessions = [
    {
      id: 'sess-running',
      projectPath: realDir,
      agentId: 'codex',
      origin: 'user',
      status: 'running',
      parentId: null,
      archivedAt: null,
      pinnedAt: null,
      createdAt: 1,
      updatedAt: 2,
      permissionCount: 0,
      title: 'Busy',
    },
  ]
  assert.equal((await invoke({ action: 'archive', handle: alpha.handle })).error, 'session_busy')
  sessions[0].status = 'closed'
  runningWorkIds = ['sess-running']
  assert.equal((await invoke({ action: 'archive', handle: alpha.handle })).error, 'session_busy')
  runningWorkIds = []

  // Archive succeeds when idle, clears pin, revokes active handle and blocks file/project ops.
  const archived = await invoke({ action: 'archive', handle: alpha.handle })
  assert.equal(archived.data.archivedPath, realDir)
  assert.equal(
    archived.data.projects.some((p) => p.path === realDir),
    false,
  )
  const alphaArchived = archived.data.archivedProjects.find((p) => p.path === realDir)
  assert.ok(alphaArchived && alphaArchived.archivedAt === 900)
  assert.equal(
    (await invoke({ action: 'rescan', handle: alpha.handle })).error,
    'project_unavailable',
  )

  // Archived project cannot be used by files service after revocation.
  client.processLine(
    JSON.stringify({
      v: 1,
      op: 'service',
      service: 'files',
      id: 0,
      token: ++token,
      data: { action: 'list', project: realDir },
    }),
  )
  await client.drain()
  const filesErr = frames.shift()
  assert.equal(filesErr.error, 'project_unavailable')

  // Unarchive restores project via opaque archive handle and mints a fresh active handle.
  const restored = await invoke({ action: 'unarchive', handle: alphaArchived.handle })
  assert.equal(restored.data.project.path, realDir)
  assert.equal(typeof restored.data.project.handle, 'string')
  assert.notEqual(restored.data.project.handle, alpha.handle)
  assert.equal(
    restored.data.projects.some((p) => p.path === realDir),
    true,
  )
  // Fresh handle works for active operations; old archiveHandle is rejected.
  assert.equal(
    (await invoke({ action: 'unarchive', handle: alphaArchived.handle })).error,
    'project_unavailable',
  )
  assert.equal(
    (await invoke({ action: 'rescan', handle: restored.data.project.handle })).data.project.git,
    true,
  )

  // External projects.changed revokes archived beta without registering unknown roguePath.
  projects[1].archivedAt = 999
  client.receive({
    type: 'projects.changed',
    projects: [
      ...projects,
      { path: roguePath, name: 'Rogue', missing: false, archivedAt: null, pinnedAt: null },
    ],
  })
  assert.equal(frames.shift().data.event, 'changed')
  assert.equal(
    (await invoke({ action: 'rescan', handle: beta.handle })).error,
    'project_unavailable',
  )

  await client.close()

  // Missing projectDirectory/projectBusy context disables high-risk archive/unarchive.
  const { runnerImport } = await import('vite')
  const { module: projMod } = await runnerImport(
    path.join(import.meta.dirname, 'live-projects.ts'),
    {
      configFile: false,
      envDir: false,
      resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
      logLevel: 'silent',
    },
  )
  const restricted = new projMod.ProjectsService({
    port,
    projectForPin: () => undefined,
    emit: () => {},
  })
  await assert.rejects(
    () => restricted.handle(0, 1, { action: 'archive', handle: 'h1' }),
    (err) => err?.code === 'operation_restricted',
  )
  await assert.rejects(
    () => restricted.handle(0, 2, { action: 'unarchive', handle: 'h1' }),
    (err) => err?.code === 'operation_restricted',
  )

  await verifyUpstreamProjectFeatures(LiveClient, realDir)
}

async function verifyUpstreamProjectFeatures(LiveClient, realDir) {
  const secret = 'upstream-project-secret-7741'
  const extraDir = path.resolve(realDir, 'packages', 'api')
  const addedFolder = path.resolve('external', 'shared-lib')
  const newProjectDir = path.resolve('workspace', 'new-app')
  const projects = [
    {
      path: realDir,
      name: 'Alpha',
      missing: false,
      archivedAt: null,
      pinnedAt: null,
      folders: [realDir],
      repositories: [{ path: realDir, name: 'Alpha', source: 'root', git: true }],
      suggestedFolders: [{ path: addedFolder, name: 'shared-lib' }],
      scripts: [secret],
    },
  ]
  const worktreeSettings = {
    branchTemplate: 'kettu/{slug}',
    copy: ['.env'],
    setup: 'pnpm install',
    waitForSetup: true,
    defaultWorkspace: 'inherit',
    botsOnCurrentBranch: false,
  }
  let useLegacyWorktreeSettings = false
  let useLegacyPlaces = false
  const calls = []
  const frames = []
  let token = 0
  let client

  const makeUnknownMethod = (method) => {
    const err = new Error(`Unknown method: ${method}`)
    err.name = 'PortRequestError'
    err.code = 'unknown_method'
    return err
  }

  const port = {
    async request(method, params) {
      calls.push([method, params])
      switch (method) {
        case 'projects.list':
          return projects.map((p) => ({ ...p }))
        case 'projects.groups':
          return []
        case 'projects.noProject':
          return { pinnedAt: null }
        case 'sessions.list':
          return [
            {
              id: 'sess-active-1',
              projectPath: realDir,
              agentId: 'codex',
              origin: 'user',
              status: 'running',
              parentId: null,
              archivedAt: null,
              pinnedAt: null,
              createdAt: 1,
              updatedAt: 2,
              permissionCount: 0,
              title: 'Running',
            },
          ]
        case 'sessions.runningWork':
          return { sessions: [{ sessionId: 'sess-active-1' }] }
        case 'agents.list':
          return []
        case 'projects.detectIcons':
          return [
            {
              relativePath: 'public/logo.png',
              mimeType: 'image/png',
              dataUrl: 'data:image/png;base64,iVBORw0KGgo=',
              width: 32,
              height: 32,
            },
            {
              relativePath: '../escape.png',
              mimeType: 'image/png',
              dataUrl: 'data:image/png;base64,AAAA',
            },
          ]
        case 'projects.deepScan': {
          client.receive({
            type: 'projects.deepScanProgress',
            progress: {
              path: params.path,
              scanId: params.scanId,
              scannedDirs: 12,
              maxDirs: 500,
              foundCount: 1,
              currentDepth: 2,
              maxDepth: 6,
            },
          })
          projects[0].repositories = [
            ...projects[0].repositories,
            { path: extraDir, name: 'api', source: 'discovered', git: true },
          ]
          return {
            project: { ...projects[0] },
            scannedDirs: 12,
            maxDirs: 500,
            maxDepth: 6,
            added: [extraDir],
            foundCount: 2,
            truncated: false,
            cancelled: false,
          }
        }
        case 'projects.cancelDeepScan':
          return { cancelled: true }
        case 'projects.addRepository': {
          const already = projects[0].repositories.some((r) => r.path === params.repositoryPath)
          if (!already) {
            projects[0].repositories = [
              ...projects[0].repositories,
              {
                path: params.repositoryPath,
                name: path.basename(params.repositoryPath),
                source: 'added',
                git: true,
              },
            ]
          }
          return {
            project: { ...projects[0] },
            repositoryPath: params.repositoryPath,
            alreadyPresent: already,
          }
        }
        case 'projects.touch':
          return undefined
        case 'projects.mcp':
          return {
            folder: params.path,
            consentStatus: 'skipped',
            declared: [
              {
                name: 'filesystem',
                target: 'npx @mcp/fs',
                files: ['.mcp.json'],
                filePath: path.join(params.path, '.mcp.json'),
                consent: 'skipped',
              },
            ],
          }
        case 'projects.worktreeSettings':
          return { ...worktreeSettings }
        case 'projects.updateWorktreeSettings':
          if (useLegacyWorktreeSettings) throw makeUnknownMethod(method)
          Object.assign(worktreeSettings, params.changes)
          return { ...worktreeSettings }
        case 'projects.setWorktreeSettings':
          Object.assign(worktreeSettings, params.settings)
          return undefined
        case 'projects.update': {
          const row = projects.find((p) => p.path === params.path)
          assert.ok(row)
          if (params.folders !== undefined) row.folders = params.folders
          if (params.icon !== undefined) row.icon = params.icon ?? undefined
          if (params.ignoreRepositories !== undefined) {
            row.ignoreRepositories = params.ignoreRepositories
          }
          return { ...row }
        }
        case 'projects.archive': {
          const row = projects.find((p) => p.path === params.path)
          row.archivedAt = 1234
          return { ...row }
        }
        case 'projects.remove': {
          const idx = projects.findIndex((p) => p.path === params.path)
          if (idx >= 0) projects.splice(idx, 1)
          return undefined
        }
        case 'projects.add': {
          const created = {
            path: params.path,
            name: path.basename(params.path),
            missing: false,
            archivedAt: null,
            pinnedAt: null,
          }
          projects.push(created)
          return { ...created }
        }
        case 'paths.places':
          if (useLegacyPlaces) throw makeUnknownMethod(method)
          return {
            home: realDir,
            volumes: [{ name: 'Workspace', path: path.dirname(realDir) }],
          }
        case 'paths.drives':
          return process.platform === 'win32' ? ['C:\\', 'E:\\'] : []
        case 'paths.complete':
          return {
            folder: params.path === '~' ? realDir : params.path,
            entries: [
              { name: 'packages', kind: 'folder', executable: false, repo: true },
              { name: 'README.md', kind: 'file', executable: false },
            ],
            exact: { kind: 'folder', executable: false },
          }
        case 'paths.mkdir':
          return { path: path.join(params.parent, params.name) }
        default:
          assert.fail(`Unexpected host request in upstream test: ${method}`)
      }
    },
  }

  async function invoke(data) {
    client.processLine(
      JSON.stringify({ v: 1, op: 'service', service: 'projects', id: 0, token: ++token, data }),
    )
    await client.drain()
    const replyIdx = frames.findIndex((f) => f.token === token)
    assert.ok(replyIdx >= 0, `Expected reply frame for token ${token}`)
    const [frame] = frames.splice(replyIdx, 1)
    assert(!JSON.stringify(frame).includes(secret), 'Secret leaked in upstream project reply')
    return frame
  }

  client = new LiveClient(port, (frame) => frames.push(frame))
  await client.start()
  const catalog = frames.shift()
  const [alpha] = catalog.projects

  // 1. detectIcons filters unsafe traversal paths and returns safe candidates.
  const icons = await invoke({ action: 'detectIcons', handle: alpha.handle })
  assert.equal(icons.data.action, 'detectIcons')
  assert.equal(icons.data.icons.length, 1)
  assert.equal(icons.data.icons[0].relativePath, 'public/logo.png')

  // 2. deepScan streams deepScanProgress push events and returns updated snapshot.
  const scanned = await invoke({ action: 'deepScan', handle: alpha.handle, scanId: 'scan-1' })
  assert.equal(scanned.data.action, 'deepScan')
  assert.deepEqual(scanned.data.result.added, [extraDir])
  assert.equal(scanned.data.result.foundCount, 2)
  assert.ok(
    frames.some(
      (f) =>
        f.token === 0 &&
        f.data?.event === 'deepScanProgress' &&
        f.data?.progress?.scanId === 'scan-1',
    ),
  )
  frames.length = 0

  // 3. cancelDeepScan forwards scanId and reports cancellation.
  const cancelled = await invoke({
    action: 'cancelDeepScan',
    handle: alpha.handle,
    scanId: 'scan-1',
  })
  assert.equal(cancelled.data.cancelled, true)

  // 4. addRepository persists chosen repository path.
  const addedRepo = await invoke({
    action: 'addRepository',
    handle: alpha.handle,
    repositoryPath: addedFolder,
  })
  assert.equal(addedRepo.data.repositoryPath, addedFolder)
  assert.equal(addedRepo.data.alreadyPresent, false)

  // 5. touch updates lastOpenedAt on host.
  const touched = await invoke({ action: 'touch', handle: alpha.handle })
  assert.equal(touched.data.path, realDir)

  // 6. mcp returns sanitized declared project MCP overview.
  const mcp = await invoke({ action: 'mcp', handle: alpha.handle })
  assert.equal(mcp.data.overview.consentStatus, 'skipped')
  assert.equal(mcp.data.overview.declared.length, 1)
  assert.equal(mcp.data.overview.declared[0].name, 'filesystem')

  // 7. worktreeSettings + updateWorktreeSettings (upstream protocol + legacy fallback).
  const wtSettings = await invoke({ action: 'worktreeSettings', handle: alpha.handle })
  assert.equal(wtSettings.data.settings.branchTemplate, 'kettu/{slug}')
  assert.equal(wtSettings.data.settings.botsOnCurrentBranch, false)

  const updatedWt = await invoke({
    action: 'updateWorktreeSettings',
    handle: alpha.handle,
    changes: { defaultWorkspace: 'worktree', botsOnCurrentBranch: true },
  })
  assert.equal(updatedWt.data.settings.defaultWorkspace, 'worktree')
  assert.equal(updatedWt.data.settings.botsOnCurrentBranch, true)

  useLegacyWorktreeSettings = true
  const updatedLegacy = await invoke({
    action: 'updateWorktreeSettings',
    handle: alpha.handle,
    changes: { setup: 'npm ci', waitForSetup: false },
  })
  assert.equal(updatedLegacy.data.settings.setup, 'npm ci')
  assert.equal(updatedLegacy.data.settings.waitForSetup, false)
  assert.ok(calls.some(([m]) => m === 'projects.setWorktreeSettings'))
  useLegacyWorktreeSettings = false

  // 8. update supports folders, built-in icon, custom image upload (value: '' + dataUrl), and ignoreRepositories.
  const updatedProj = await invoke({
    action: 'update',
    handle: alpha.handle,
    folders: [realDir, addedFolder],
    icon: { kind: 'icon', value: 'rocket', color: 'blue' },
    ignoreRepositories: ['packages/api'],
  })
  const alphaMeta = updatedProj.data.projects.find((p) => p.path === realDir)
  assert.deepEqual(alphaMeta.icon, { kind: 'icon', value: 'rocket', color: 'blue' })
  assert.deepEqual(alphaMeta.ignoreRepositories, ['packages/api'])
  assert.deepEqual(alphaMeta.folders, [realDir, addedFolder])

  const imageUpload = await invoke({
    action: 'update',
    handle: alpha.handle,
    icon: {
      kind: 'image',
      value: '',
      dataUrl: 'data:image/png;base64,iVBORw0KGgo=',
    },
  })
  const uploadedMeta = imageUpload.data.projects.find((p) => p.path === realDir)
  assert.equal(uploadedMeta.icon.kind, 'image')
  assert.equal(uploadedMeta.icon.dataUrl, 'data:image/png;base64,iVBORw0KGgo=')

  // 9. paths.places, paths.drives, paths.complete, paths.mkdir, and addProject work locally too.
  const places = await invoke({ action: 'pathPlaces' })
  assert.equal(places.data.supported, true)
  assert.equal(places.data.home, realDir)
  assert.equal(places.data.volumes.length, 1)

  useLegacyPlaces = true
  const fallbackPlaces = await invoke({ action: 'pathPlaces' })
  assert.equal(fallbackPlaces.data.supported, false)
  assert.equal(fallbackPlaces.data.home, realDir)
  useLegacyPlaces = false

  const drives = await invoke({ action: 'pathDrives' })
  assert.equal(drives.data.supported, true)

  const completed = await invoke({ action: 'pathComplete', path: realDir })
  assert.equal(completed.data.entries.length, 2)
  assert.equal(completed.data.entries[0].repo, true)

  const createdDir = await invoke({ action: 'pathMkdir', parent: realDir, name: 'new-sub' })
  assert.equal(createdDir.data.path, path.join(realDir, 'new-sub'))
  assert.equal(
    (await invoke({ action: 'pathMkdir', parent: realDir, name: '../bad' })).error,
    'invalid_request',
  )

  const addedProj = await invoke({ action: 'addProject', path: newProjectDir })
  assert.equal(addedProj.data.project.path, newProjectDir)
  assert.ok(addedProj.data.project.handle)

  // 10. archiveCheck reports running work, and force archive succeeds after user confirms.
  const check = await invoke({ action: 'archiveCheck', handle: alpha.handle })
  assert.equal(check.data.needsConfirm, true)
  assert.equal(check.data.runningSessions, 1)

  // 11. remove unregisters the project and revokes its handle.
  const removed = await invoke({ action: 'remove', handle: addedProj.data.project.handle })
  assert.equal(removed.data.removedPath, newProjectDir)
  assert.equal(
    (await invoke({ action: 'touch', handle: addedProj.data.project.handle })).error,
    'project_unavailable',
  )

  const forceArchived = await invoke({ action: 'archive', handle: alpha.handle, force: true })
  assert.equal(forceArchived.data.archivedPath, realDir)

  await client.close()
}

export async function verifyProjectsServiceDirect(
  ProjectsService,
  ProjectDirectory,
  defaultSettings,
) {
  const realDir = await realpath(import.meta.dirname)
  class DirectClient {
    constructor(port, emitFrame) {
      this.port = port
      this.emitFrame = emitFrame
      this.dir = new ProjectDirectory(process.platform, false)
      this.queue = Promise.resolve()
      this.service = new ProjectsService({
        port,
        projectDirectory: this.dir,
        projectBusy: () => false,
        projectForPin: (handle) => this.dir.forPin(handle),
        emit: (id, data) =>
          this.emitFrame({ v: 1, op: 'service', service: 'projects', id, token: 0, data }),
      })
    }
    async start() {
      const raw = await this.port.request('projects.list', undefined)
      this.emitFrame({ v: 1, op: 'catalog', projects: this.dir.catalog(raw), sessions: [] })
    }
    receive(event) {
      this.service.receive(event)
    }
    processLine(line) {
      const req = JSON.parse(line)
      this.queue = this.queue.then(async () => {
        try {
          const data = await this.service.handle(req.id, req.token, req.data)
          this.emitFrame({
            v: 1,
            op: 'service',
            service: 'projects',
            id: req.id,
            token: req.token,
            data,
          })
        } catch (err) {
          this.emitFrame({
            v: 1,
            op: 'service',
            service: 'projects',
            id: req.id,
            token: req.token,
            error: err?.code ?? 'request_failed',
          })
        }
      })
    }
    async drain() {
      await this.queue
    }
    async close() {
      await this.queue
      await this.service.close()
    }
  }
  await verifyUpstreamProjectFeatures(DirectClient, realDir)
  await verifyProjectMcpControls(ProjectsService, ProjectDirectory, realDir, defaultSettings)
  await verifyProjectEditors(ProjectsService, ProjectDirectory, realDir)
}

async function verifyProjectEditors(ProjectsService, ProjectDirectory, realDir) {
  const opened = []
  const chosen = []
  const fakeEditors = {
    async list() {
      return {
        editors: [{ id: 'vscode', name: 'Visual Studio Code', kind: 'editor', icon: null }],
        last: 'vscode',
      }
    },
    async open(editorId, targetDir) {
      opened.push([editorId, targetDir])
      return { editorId, last: editorId }
    },
    async chooseApp(programPath, targetDir) {
      chosen.push([programPath, targetDir])
      return {
        editors: [
          { id: 'vscode', name: 'Visual Studio Code', kind: 'editor', icon: null },
          { id: 'custom-1', name: 'Sublime', kind: 'editor', icon: null },
        ],
        last: 'custom-1',
        editorId: 'custom-1',
      }
    },
  }
  const dir = new ProjectDirectory(process.platform, false)
  const [listed] = dir.catalog([{ path: realDir, name: 'Demo', missing: false, pinnedAt: null }])
  const ctx = {
    port: {
      async request() {
        return []
      },
    },
    projectDirectory: dir,
    projectBusy: () => false,
    projectForPin: (handle) => dir.forPin(handle),
    emit: () => {},
  }
  const service = new ProjectsService(ctx, { editors: fakeEditors })
  const listedReply = await service.handle(0, 1, { action: 'editorsList' })
  assert.equal(listedReply.action, 'editorsList')
  assert.equal(listedReply.last, 'vscode')
  assert.equal(listedReply.editors.length, 1)

  const openReply = await service.handle(0, 2, {
    action: 'editorsOpen',
    handle: listed.handle,
    editorId: 'vscode',
  })
  assert.equal(openReply.action, 'editorsOpen')
  assert.deepEqual(opened, [['vscode', realDir]])

  const sampleProg = process.platform === 'win32' ? 'C:\\Apps\\editor.exe' : '/usr/bin/editor'
  const chooseReply = await service.handle(0, 3, {
    action: 'editorsChoose',
    handle: listed.handle,
    programPath: sampleProg,
  })
  assert.equal(chooseReply.action, 'editorsChoose')
  assert.equal(chooseReply.last, 'custom-1')
  assert.deepEqual(chosen, [[sampleProg, realDir]])

  await assert.rejects(
    () => service.handle(0, 4, { action: 'editorsOpen', handle: 'forged', editorId: 'vscode' }),
    (err) => err?.code === 'project_unavailable',
  )
  await service.close()

  const remoteDir = new ProjectDirectory(process.platform, true)
  const remoteService = new ProjectsService(
    { ...ctx, projectDirectory: remoteDir, projectForPin: (h) => remoteDir.forPin(h) },
    { editors: fakeEditors },
  )
  await assert.rejects(
    () => remoteService.handle(0, 1, { action: 'editorsList' }),
    (err) => err?.code === 'operation_restricted',
  )
  await remoteService.close()
}

async function verifyProjectMcpControls(
  ProjectsService,
  ProjectDirectory,
  realDir,
  defaultSettings,
) {
  const secretToken = 'sk-super-secret-mcp-token-8821'
  const extraFolder = path.resolve(realDir, '..', 'extra-root')
  const suggestedFolder = path.resolve(realDir, '..', 'suggested-workspace-folder')
  let consentAllowed = false
  const projectRow = {
    path: realDir,
    name: 'Alpha',
    missing: false,
    archivedAt: null,
    pinnedAt: null,
    folders: [realDir, extraFolder],
    missingFolders: [extraFolder],
    suggestedFolders: [{ path: suggestedFolder, name: 'suggested-workspace-folder' }],
    repositories: [
      { path: realDir, name: 'Alpha', source: 'root', git: true },
      { path: extraFolder, name: 'extra-root', source: 'added', git: false, missing: true },
    ],
  }
  const skill = (name) => ({
    id: `kettu:${name.padEnd(10, 'x')}`,
    name,
    description: 'A skill.',
    source: 'kettu',
    origin: `@amigoer/${name}`,
    version: '1.0.0',
    agents: 'all',
    on: true,
  })
  const disabledSkill = { ...skill('paused'), on: false }
  const pluginSkill = {
    ...skill('review'),
    id: 'plugin:p0123456789ab:review',
    source: 'plugin',
    origin: 'review-kit',
  }
  const settingsState = {
    ...(defaultSettings ? structuredClone(defaultSettings) : { appearance: {}, general: {} }),
    marketplace: {
      ...(defaultSettings?.marketplace ? structuredClone(defaultSettings.marketplace) : {}),
      skills: [skill('build'), skill('deploy'), disabledSkill, pluginSkill],
      mcp: [
        {
          id: 'manual:11111111-1111-4111-8111-111111111111',
          name: 'linear',
          title: 'Linear',
          source: 'manual',
          version: null,
          agents: 'all',
          on: true,
          spec: {
            type: 'http',
            transport: 'streamable-http',
            url: 'https://mcp.linear.app/sse',
            headers: [{ name: 'Authorization', value: `Bearer ${secretToken}` }],
          },
        },
        {
          id: 'manual:22222222-2222-4222-8222-222222222222',
          name: 'disabled-srv',
          title: 'Disabled',
          source: 'manual',
          version: null,
          agents: 'all',
          on: false,
          spec: { type: 'stdio', command: 'npx', args: ['disabled-srv'], env: [] },
        },
        {
          id: 'plugin:p0123456789ab:mcp',
          name: 'plug-mcp',
          title: 'Plugin MCP',
          source: 'plugin',
          version: '1.0.0',
          agents: 'all',
          on: true,
          spec: { type: 'stdio', command: 'npx', args: ['plug-mcp'], env: [] },
        },
      ],
    },
  }
  const dir = new ProjectDirectory(process.platform, false)
  const portCalls = []
  const port = {
    async request(method, params) {
      portCalls.push([method, params])
      switch (method) {
        case 'projects.list':
          return [{ ...projectRow }]
        case 'projects.groups':
          return []
        case 'projects.noProject':
          return { pinnedAt: null }
        case 'projects.skills':
          assert.deepEqual(params, { path: realDir })
          return {
            skills: [
              {
                name: 'format',
                description: 'Format source.',
                folder: '.agents/skills/format',
                path: path.join(realDir, '.agents', 'skills', 'format'),
              },
            ],
          }
        case 'projects.mcp':
          return {
            folder: realDir,
            consentStatus: consentAllowed ? 'allowed' : 'skipped',
            declared: [
              {
                name: 'local-fs',
                target: 'npx @mcp/fs',
                files: ['.mcp.json'],
                filePath: path.join(realDir, '.mcp.json'),
                consent: consentAllowed ? 'allowed' : 'skipped',
              },
            ],
          }
        case 'projectConfig.allow':
          assert.deepEqual(params, { folder: realDir })
          consentAllowed = true
          return undefined
        case 'plugins.list':
          return { plugins: [{ id: 'p0123456789ab', enabled: false }] }
        case 'projects.update':
          if (params.folders !== undefined) {
            projectRow.folders = params.folders
            projectRow.missingFolders = params.folders.includes(extraFolder) ? [extraFolder] : []
          }
          return { ...projectRow }
        default:
          assert.fail(`Unexpected host request in verifyProjectMcpControls: ${method}`)
      }
    },
  }
  const fakeSettings = {
    snapshot: () => structuredClone(settingsState),
    mutate: async (fn) => {
      const next = fn(structuredClone(settingsState))
      settingsState.marketplace = next.marketplace
    },
  }
  const service = new ProjectsService(
    {
      port,
      projectDirectory: dir,
      projectBusy: () => false,
      projectForPin: (handle) => dir.forPin(handle),
      emit: () => {},
    },
    { settings: fakeSettings },
  )
  const [listed] = dir.catalog([{ ...projectRow }])

  // 1. list preserves multi-root folders, missingFolders, suggestedFolders, and repositories.
  const snap = await service.handle(0, 1, { action: 'list' })
  assert.deepEqual(snap.projects[0].folders, [realDir, extraFolder])
  assert.deepEqual(snap.projects[0].missingFolders, [extraFolder])
  assert.deepEqual(snap.projects[0].suggestedFolders, [
    { path: suggestedFolder, name: 'suggested-workspace-folder' },
  ])

  // 2. mcp returns both declared and managed servers without leaking header secrets.
  const mcp = await service.handle(0, 2, { action: 'mcp', handle: listed.handle })
  assert(!JSON.stringify(mcp).includes(secretToken), 'MCP header secret must never leak')
  assert.equal(mcp.managedSupported, true)
  assert.equal(mcp.overview.consentStatus, 'skipped')
  const linear = mcp.managed.find((s) => s.id === 'manual:11111111-1111-4111-8111-111111111111')
  assert.equal(linear.active, true)
  assert.equal(linear.scope, 'global')
  assert.equal(linear.canToggle, true)
  const offSrv = mcp.managed.find((s) => s.id === 'manual:22222222-2222-4222-8222-222222222222')
  assert.equal(offSrv.scope, 'disabled-global')
  assert.equal(offSrv.canToggle, false)
  const plugSrv = mcp.managed.find((s) => s.id === 'plugin:p0123456789ab:mcp')
  assert.equal(plugSrv.pluginDisabled, true)
  assert.equal(plugSrv.canToggle, false)

  // 3. toggleMcp reverse-edits server projects scope rule cleanly; globally off servers reject.
  const toggledOff = await service.handle(0, 3, {
    action: 'toggleMcp',
    handle: listed.handle,
    serverId: 'manual:11111111-1111-4111-8111-111111111111',
    enabled: false,
  })
  assert(!JSON.stringify(toggledOff).includes(secretToken))
  const linearAfterOff = toggledOff.managed.find(
    (s) => s.id === 'manual:11111111-1111-4111-8111-111111111111',
  )
  assert.equal(linearAfterOff.active, false)
  assert.equal(linearAfterOff.scope, 'disabled-project')
  assert.deepEqual(settingsState.marketplace.mcp[0].projects, {
    mode: 'except',
    paths: [realDir],
  })

  const toggledOn = await service.handle(0, 4, {
    action: 'toggleMcp',
    handle: listed.handle,
    serverId: 'manual:11111111-1111-4111-8111-111111111111',
    enabled: true,
  })
  assert.equal(
    toggledOn.managed.find((s) => s.id === 'manual:11111111-1111-4111-8111-111111111111').active,
    true,
  )
  assert.equal(settingsState.marketplace.mcp[0].projects, undefined)

  await assert.rejects(
    () =>
      service.handle(0, 5, {
        action: 'toggleMcp',
        handle: listed.handle,
        serverId: 'manual:22222222-2222-4222-8222-222222222222',
        enabled: true,
      }),
    (err) => err?.code === 'operation_restricted',
  )

  // 4. allowMcpConfig authorizes canonical folder via projectConfig.allow and refreshes overview.
  const allowed = await service.handle(0, 6, { action: 'allowMcpConfig', handle: listed.handle })
  assert.equal(allowed.overview.consentStatus, 'allowed')
  assert.equal(allowed.overview.declared[0].consent, 'allowed')
  assert.ok(portCalls.some(([m]) => m === 'projectConfig.allow'))

  // 5. Removing secondary folder via update clears missingFolders cleanly.
  const removedExtra = await service.handle(0, 7, {
    action: 'update',
    handle: listed.handle,
    folders: [realDir],
  })
  assert.deepEqual(removedExtra.projects[0].folders, [realDir])
  assert.equal(removedExtra.projects[0].missingFolders, undefined)

  const skills = await service.handle(0, 8, { action: 'skills', handle: listed.handle })
  assert.deepEqual(skills.own, [
    { name: 'format', description: 'Format source.', folder: '.agents/skills/format' },
  ])
  assert.equal(skills.managed.find((s) => s.id === pluginSkill.id).pluginDisabled, true)
  assert.equal(skills.managed.find((s) => s.id === disabledSkill.id).canToggle, false)
  assert.equal(
    skills.managed.some((s) => 'origin' in s),
    false,
  )
  const changeSkills = (ids, enabled) =>
    service.handle(0, 9, { action: 'toggleSkills', handle: listed.handle, ids, enabled })
  const ids = [skill('build').id, skill('deploy').id]
  await assert.rejects(
    () => changeSkills([ids[0], disabledSkill.id], false),
    (err) => err?.code === 'operation_restricted',
  )
  await assert.rejects(
    () => changeSkills([pluginSkill.id], true),
    (err) => err?.code === 'operation_restricted',
  )
  await assert.rejects(
    () => changeSkills(['format'], false),
    (err) => err?.code === 'not_found',
  )
  await assert.rejects(
    () => changeSkills([ids[0], ids[0]], false),
    (err) => err?.code === 'invalid_request',
  )
  assert.equal(
    settingsState.marketplace.skills.every((s) => !s.projects),
    true,
  )
  const off = await changeSkills(ids, false)
  assert.equal(off.managed.filter((s) => s.active).length, 0)
  for (const id of ids) {
    const stored = settingsState.marketplace.skills.find((s) => s.id === id)
    assert.equal(stored.on, true)
    assert.deepEqual(stored.projects, { mode: 'except', paths: [realDir] })
  }
  const restored = await changeSkills([ids[0]], true)
  assert.deepEqual(
    restored.managed.filter((s) => s.active).map((s) => s.id),
    [ids[0]],
  )
  assert.equal(portCalls.filter(([method]) => method === 'projects.skills').length, 1)

  await service.close()
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const opts = {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  }
  if (process.argv.includes('--direct')) {
    const [{ module }, { module: settingsMod }] = await Promise.all([
      runnerImport(path.join(import.meta.dirname, 'live-projects.ts'), opts),
      runnerImport(path.join(import.meta.dirname, '../../../src/shared/settings.ts'), opts),
    ])
    await verifyProjectsServiceDirect(
      module.ProjectsService,
      module.ProjectDirectory,
      settingsMod.DEFAULT_SETTINGS,
    )
    console.log('Direct live project checks passed.')
  } else {
    const { withHostModules } = await import('./host-import.mjs')
    await withHostModules(async (load) =>
      verifyLiveProjects((await load('live-client.ts')).LiveClient),
    )
    console.log('Live project checks passed.')
  }
}
