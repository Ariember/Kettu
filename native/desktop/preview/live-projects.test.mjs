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
    sessionOrder: [secret],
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
          } else if (params.path === null) {
            noProject.sessionSort = params.sort === 'activity' ? undefined : params.sort
          } else {
            const row = projects.find((p) => p.path === params.path)
            assert.ok(row)
            row.sessionSort = params.sort === 'activity' ? undefined : params.sort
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
  assert.equal('sessionOrder' in listed.data.noProject, false)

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
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-client.ts'), {
    configFile: false,
    envDir: false,
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveProjects(module.LiveClient)
  console.log('Live project checks passed.')
}
