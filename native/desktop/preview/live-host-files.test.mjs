// Fully isolated integration. Real HostFs, Data Lane file service and StreamMux,
// synthetic peers and in-memory transport only. Never scan the computer's roots.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { link, mkdir, mkdtemp, readFile, rename, rm, stat, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { platform } from 'node:process'
import { setTimeout as wait } from 'node:timers/promises'
import { runnerImport } from './host-import.mjs'

const shared = path.resolve(import.meta.dirname, '../../../src/shared')
const options = { resolve: { alias: { '@shared': shared } }, logLevel: 'silent' }
const load = async (file) =>
  (await runnerImport(path.resolve(import.meta.dirname, file), options)).module

export async function verifyHostFiles() {
  const { HostFiles } = await load('live-host-files.ts')
  const { HostFsService } = await load('../../../src/agent-host/host-fs.ts')
  const { HostFileTransferService } = await load('../../../src/remote-host/file-transfer.ts')
  const { StreamMux } = await load('../../../src/shared/remote/stream-mux.ts')
  const { DataLaneRouter } = await load('../../../src/remote-host/data-lane.ts')
  const fixture = await mkdtemp(path.join(tmpdir(), 'kettu-host-fixture-'))
  const home = path.join(fixture, 'Desktop')
  const folder = path.join(home, 'Folder')
  const inbox = path.join(fixture, 'Inbox')
  const note = path.join(home, 'note.txt')
  const hostId = '0123456789abcdef0123456789abcdef'
  const shown = new Set([hostId])
  let generation = 1
  const events = new Set()
  const calls = []
  const streams = []
  const router = new DataLaneRouter()
  const service = new HostFileTransferService({
    getInboxConfig: () => ({ dir: inbox, requireConfirm: false, minFreeBytes: 0 }),
  })
  service.register(router)
  const transport = (peer) => ({
    sendJson: async (value) => queueMicrotask(() => peer().handleMessage({ kind: 'json', value })),
    sendBytes: async (stream, data) => {
      const copy = data.slice()
      queueMicrotask(() => peer().handleMessage({ kind: 'bytes', stream, data: copy }))
    },
  })
  const client = new StreamMux({ role: 'initiator', transport: transport(() => server) })
  const server = new StreamMux({
    role: 'responder',
    transport: transport(() => client),
    onIncoming: (req) =>
      router.dispatch({
        ...req,
        device: { kind: 'desktop', id: 'fixture' },
        via: 'direct',
        accept: (opts) => req.accept(opts),
        reject: (error) => req.reject(error),
      }),
  })
  const fs = new HostFsService({
    platform,
    homeDir: () => home,
    describeMedia: async () => null,
    media: async () => null,
    trash: async (paths) => {
      assert.equal(paths.length, 1)
      await rename(paths[0], path.join(fixture, 'trashed.txt'))
    },
  })
  let delayed = null
  let malicious = false
  let hasLane = true
  const safe = (f) => {
    if (f !== home && !f.startsWith(home + path.sep))
      throw new Error('Unexpected path outside fixture')
  }
  const port = {
    async request(method, params) {
      calls.push(method)
      if (method === 'fs.roots')
        return {
          sep: path.sep,
          home,
          roots: [
            { label: 'Home', path: home, kind: 'home' },
            { label: 'Folder', path: folder, kind: 'documents' },
          ],
        }
      if (params.path) safe(params.path)
      if (method === 'fs.stat') return fs.stat(params.path)
      if (method === 'fs.listDir') {
        const list = await fs.listDir(params)
        if (malicious) {
          list.entries.push({
            ...list.entries.at(-1),
            name: '../fake.txt',
            path: path.join(fixture, 'fake.txt'),
          })
          list.entries.push({
            ...list.entries.at(-1),
            name: 'disguised.txt',
            path: path.join(fixture, 'private.txt'),
          })
        }
        if (delayed) {
          delayed.started.resolve()
          await delayed.release.promise
        }
        return list
      }
      if (method === 'fs.read') return fs.read(params.path, params.asText, true)
      if (method === 'fs.write') return fs.write(params.path, params.text, params.version)
      if (method === 'fs.rename') {
        safe(params.from)
        safe(params.to)
        return fs.rename(params.from, params.to)
      }
      if (method === 'fs.mkdir') return fs.mkdir(params.path)
      if (method === 'fs.delete') {
        assert.equal(params.permanently, undefined)
        params.paths.forEach(safe)
        return fs.delete(params.paths)
      }
      throw new Error('Unexpected method')
    },
  }
  const hub = {
    settingsGeneration: (id) => (id === hostId ? generation : null),
    subscribe: (fn) => {
      events.add(fn)
      return () => events.delete(fn)
    },
    port: (id) => {
      assert.equal(id, hostId)
      return port
    },
    client: () => ({
      hostRouteInfo: (id) => ({ supportsDataLane: id === hostId && hasLane }),
      openDataStream: async (id, target, meta, options) => {
        assert.equal(id, hostId)
        assert.deepEqual(target, { kind: 'core', service: 'file-transfer' })
        if (meta.path) safe(meta.path)
        if (meta.paths) meta.paths.forEach(safe)
        if (meta.targetDir) safe(meta.targetDir)
        streams.push(meta)
        return client.openStream(target, { ...options, meta })
      },
    }),
  }
  const files = new HostFiles(hub)
  const call = (op, fields = {}) =>
    files.handle({ action: 'hostFiles', hostId, generation, page: 1, op, ...fields }, shown)
  const denied = async (op, fields, code = 'operation_restricted') =>
    assert.rejects(call(op, fields), { name: 'PreviewError', code })
  const poll = async (ticket) => {
    for (let i = 0; i < 300; i++) {
      const result = await call('status', { ticket })
      if (result.phase !== 'running') return result
      await wait(10)
    }
    assert.fail('No terminal transfer state')
  }
  let dir
  const at = (name) => {
    const index = dir.entries.findIndex((e) => e.name === name)
    assert.ok(index >= 0, 'Expected a listed entry')
    return { revision: dir.revision, index }
  }
  const refresh = async (hidden = false) => {
    dir = await call('list', { revision: dir.revision, navigation: 'refresh', hidden })
  }
  try {
    await mkdir(folder, { recursive: true })
    await writeFile(note, 'before')
    await writeFile(path.join(home, '.env'), 'private')
    await writeFile(path.join(home, 'settings.txt'), 'password=never-forward-this-synthetic-value')
    await writeFile(path.join(folder, 'sample.bin'), Buffer.from([0, 1, 2, 3]))
    await denied('open', { hostId: 'not-listed' })
    await denied('open', { generation: 99 }, 'session_closed')
    await denied('open', { path: home }, 'unexpected_field')
    assert.deepEqual(calls, [])
    malicious = true
    dir = await call('open')
    malicious = false
    assert.equal(dir.skipped, 2)
    assert.equal(
      dir.entries.some((e) => e.name.startsWith('.') || 'path' in e),
      false,
    )
    assert.equal(JSON.stringify(dir).includes('private.txt'), false)
    await denied(
      'list',
      { revision: dir.revision, navigation: 'child', index: 0, hidden: false, path: folder },
      'unexpected_field',
    )
    const old = at('note.txt')
    dir = await call('list', { ...at('Folder'), navigation: 'child', hidden: false })
    assert.equal(dir.folder, folder)
    assert.equal((await call('inspect', at('sample.bin'))).format, 'binary')
    await denied('inspect', old, 'conflict')
    dir = await call('list', { revision: dir.revision, navigation: 'parent', hidden: true })
    assert.equal(dir.folder, home)
    assert.equal(
      dir.entries.some((e) => e.name === '.env' && e.protected),
      true,
    )
    await denied('inspect', at('.env'))
    const redacted = await call('inspect', at('settings.txt'))
    assert.equal(redacted.editable, false)
    assert.equal(redacted.redacted, true)
    assert.ok(!JSON.stringify(redacted).includes('never-forward'))
    await denied(
      'save',
      { ...at('settings.txt'), preview: redacted.preview, text: 'change', confirmed: true },
      'conflict',
    )
    const first = await call('inspect', at('note.txt'))
    assert.equal(first.text, 'before')
    assert.equal(first.editable, true)
    assert.equal('version' in first, false)
    const edit = { ...at('note.txt'), preview: first.preview, text: 'after' }
    await denied('save', edit)
    await denied('save', { ...edit, text: 'password=synthetic-credential', confirmed: true })
    assert.equal(await readFile(note, 'utf8'), 'before')
    assert.equal((await call('save', { ...edit, confirmed: true })).kind, 'changed')
    assert.equal(await readFile(note, 'utf8'), 'after')
    await refresh()
    await denied(
      'mkdir',
      { revision: dir.revision, name: '../escape', confirmed: true },
      'invalid_path',
    )
    await call('mkdir', { revision: dir.revision, name: 'New', confirmed: true })
    await refresh()
    assert.equal(dir.entries[at('New').index].kind, 'dir')
    const renameTo = { ...at('note.txt'), name: 'copy.txt', confirmed: true }
    await writeFile(note, 'changed while confirming')
    await denied('rename', renameTo, 'conflict')
    await refresh()
    await call('rename', { ...at('note.txt'), name: 'copy.txt', confirmed: true })
    await refresh()
    await denied('trash', at('copy.txt'))
    await denied(
      'trash',
      { ...at('copy.txt'), confirmed: true, permanently: true },
      'unexpected_field',
    )
    await call('trash', { ...at('copy.txt'), confirmed: true })
    assert.equal(
      await readFile(path.join(fixture, 'trashed.txt'), 'utf8'),
      'changed while confirming',
    )
    await refresh()
    const body = Buffer.alloc(137_521, 97)
    const prepare = { name: 'send.txt', bytes: body.length, confirmed: true }
    await denied('prepare', { name: 'send.txt', bytes: 100 })
    await denied('prepare', { ...prepare, localPath: note }, 'unexpected_field')
    await denied('prepare', { ...prepare, name: '.env' })
    await denied('prepare', { ...prepare, bytes: 1024 ** 3 + 1 })
    hasLane = false
    await denied('prepare', prepare, 'agent_unavailable')
    hasLane = true
    assert.deepEqual(streams, [])
    const upload = async (fields) => {
      const { ticket, directory, phase } = await call('prepare', fields)
      assert.equal(phase, 'stage')
      await denied('start', { ticket: 'wrong', confirmed: true }, 'conflict')
      await denied('start', { ticket })
      await writeFile(path.join(directory, 'payload'), body, { flag: 'wx' })
      await call('start', { ticket, confirmed: true })
      assert.equal((await poll(ticket)).phase, 'done')
      await call('release', { ticket })
      await assert.rejects(stat(directory), { code: 'ENOENT' })
      await denied('status', { ticket }, 'invalid_request')
    }
    await upload(prepare)
    assert.deepEqual(await readFile(path.join(inbox, 'send.txt')), body)
    assert.equal(streams.at(-1).targetDir, undefined)
    assert.equal(streams.at(-1).overwrite, 'rename')
    await upload({ ...prepare, revision: dir.revision })
    assert.deepEqual(await readFile(path.join(home, 'send.txt')), body)
    assert.equal(streams.at(-1).targetDir, home)
    await refresh()
    await denied('download', at('send.txt'))
    await denied(
      'download',
      { ...at('send.txt'), confirmed: true, destPath: note },
      'unexpected_field',
    )
    for (const name of ['send.txt', 'Folder']) {
      const { ticket } = await call('download', { ...at(name), confirmed: true })
      const result = await poll(ticket)
      assert.equal(result.phase, 'save')
      const payload = await readFile(path.join(result.directory, 'payload'))
      if (name === 'send.txt') assert.deepEqual(payload, body)
      else assert.equal(payload.subarray(0, 2).toString(), 'PK')
      await call('release', { ticket })
      await assert.rejects(stat(result.directory), { code: 'ENOENT' })
    }
    const count = streams.length
    const bad = await call('prepare', { ...prepare, bytes: 5 })
    await link(path.join(home, 'send.txt'), path.join(bad.directory, 'payload'))
    await call('start', { ticket: bad.ticket, confirmed: true })
    assert.equal((await poll(bad.ticket)).phase, 'failed')
    await call('release', { ticket: bad.ticket })
    assert.equal(streams.length, count)
    const cancelled = await call('prepare', prepare)
    await call('release', { ticket: cancelled.ticket })
    await assert.rejects(stat(cancelled.directory), { code: 'ENOENT' })
    delayed = { started: Promise.withResolvers(), release: Promise.withResolvers() }
    const pending = call('open')
    await delayed.started.promise
    generation++
    for (const notify of events) notify({ type: 'changed' })
    delayed.release.resolve()
    await assert.rejects(pending, { code: 'session_closed' })
    delayed = null
    await denied('inspect', at('send.txt'), 'conflict')
    const orphan = await call('prepare', prepare)
    generation++
    await denied(
      'start',
      { ticket: orphan.ticket, confirmed: true, generation: generation - 1 },
      'session_closed',
    )
    await files.close()
    await assert.rejects(stat(orphan.directory), { code: 'ENOENT' })
    assert.equal(events.size, 0)
    await denied('open', {}, 'session_closed')
  } finally {
    await files.close()
    client.close()
    server.close()
    await rm(fixture, { recursive: true, force: true })
  }
}
if (import.meta.main) {
  await verifyHostFiles()
  console.log('Isolated host filesystem and Data Lane checks passed.')
}
