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
  console.log('Live project pin checks passed.')
}
