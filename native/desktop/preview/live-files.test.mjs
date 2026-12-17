// A fake port records the exact allowlisted host calls. No project or account is opened.
import assert from 'node:assert/strict'

export async function verifyLiveFiles(FilesService) {
  const project = 'E:\\project'
  const version = 'a'.repeat(64)
  const next = 'b'.repeat(64)
  const calls = []
  const events = []
  let read = { kind: 'text', version, size: 4, text: 'test', editable: true }
  let writeError
  const service = new FilesService({
    project(path) {
      if (path !== project) throw new Error('private-host-field')
      return project
    },
    emit(id, data) {
      events.push({ id, data })
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        switch (method) {
          case 'files.list':
            return {
              paths: ['dir/a.txt', '../outside', 'a//b', 'password=hidden'],
              folders: ['empty'],
              ignoredFolders: ['cache'],
              externalSymlinks: ['link'],
              truncated: false,
            }
          case 'files.listFolder':
            return { files: ['cache/log'], folders: ['cache/sub'], truncated: false }
          case 'files.read':
            return { path: params.path, ...read, private: 'private-host-field' }
          case 'files.write':
            if (writeError) throw writeError
            return { size: 5, version: next, private: 'private-host-field' }
          case 'files.watch':
          case 'files.unwatch':
          case 'files.rename':
          case 'files.create':
          case 'files.delete':
            return
          default:
            throw new Error('unexpected call')
        }
      },
    },
  })
  let token = 0
  const send = (action, data = {}, id = 1) =>
    service.handle(id, ++token, { project, action, ...data })
  const path = 'dir/a.txt'
  const writes = () => calls.filter(([method]) => method === 'files.write')
  const deletes = () => calls.filter(([method]) => method === 'files.delete')
  const invalid = { code: 'invalid_request' }
  const blocked = { code: 'operation_restricted' }
  for (const data of [null, [], 'files.list', { project, action: 'fs.read' }])
    await assert.rejects(service.handle(1, ++token, data), invalid)
  await assert.rejects(send('list', { other: true }), invalid)
  await assert.rejects(send('read', { path, project: 'E:\\elsewhere' }), { code: 'request_failed' })
  for (const bad of [
    '',
    '.',
    '..',
    'a/../b',
    'dir//entry',
    '/other',
    '\\\\host\\share',
    'c:stream',
    'a\\b',
    'a\0b',
    '.GiT/config',
    'NUL.txt',
    'dir./file',
    'name ',
    'a/<redacted>',
    'a/\u202efake',
    'token=hidden',
  ]) {
    await assert.rejects(send('read', { path: bad }), { code: 'invalid_path' })
    await assert.rejects(send('rename', { from: path, to: bad }), { code: 'invalid_path' })
    await assert.rejects(send('create', { path: bad, kind: 'folder' }), { code: 'invalid_path' })
    await assert.rejects(send('prepareDelete', { path: bad }), { code: 'invalid_path' })
  }
  await assert.rejects(send('read', { path: '.env.local' }), blocked)
  await assert.rejects(send('create', { path, kind: 'link' }), invalid)
  await assert.rejects(send('write', { path, text: 'plain', version: null }), invalid)
  await assert.rejects(send('write', { path, text: 'password=private', version }), blocked)
  await assert.rejects(send('write', { path, text: 'x'.repeat(1024 * 1024 + 1), version }), {
    code: 'text_too_long',
  })
  assert.deepEqual(calls, [])

  const list = await send('list')
  assert.deepEqual(list.paths, [path])
  assert.deepEqual(list.externalSymlinks, ['link'])
  assert.deepEqual(list.ignoredFolders, ['cache'])
  assert.equal(list.truncated, true)
  await send('list')
  assert.equal(calls.filter(([name]) => name === 'files.watch').length, 1)
  const folder = await send('folder', { path: 'cache' })
  assert.deepEqual(folder.paths, ['cache/log'])
  service.receive({ type: 'files.changed', projectPath: project })
  service.receive({ type: 'files.changed', projectPath: 'other' })
  assert.deepEqual(events, [{ id: 1, data: { project, event: 'changed' } }])

  const original = await send('read', { path })
  assert.deepEqual(original, { kind: 'text', text: 'test', version, redacted: false, size: 4 })
  const save = () => send('write', { path, text: 'saved', version })
  read.text = 'password=private-host-field'
  const hidden = await send('read', { path })
  assert.equal(hidden.redacted, true)
  assert.equal(hidden.version, null)
  assert(!JSON.stringify(hidden).includes('private-host-field'))
  await assert.rejects(save(), blocked)
  read.text = 'test'
  read.editable = false
  await assert.rejects(save(), blocked)
  read.editable = true
  read.version = next
  await assert.rejects(save(), { code: 'conflict' })
  assert.deepEqual(writes(), [])
  read.version = version
  writeError = Object.assign(new Error('private-host-field'), { code: 'conflict' })
  await assert.rejects(save(), { code: 'conflict', message: 'conflict' })
  writeError = undefined
  assert.deepEqual(await save(), { size: 5, version: next })
  assert.deepEqual(writes().at(-1), [
    'files.write',
    { projectPath: project, path, text: 'saved', version },
  ])
  read = { kind: 'binary', size: 100 }
  assert.deepEqual(await send('read', { path }), { kind: 'binary', size: 100 })
  read = { kind: 'too-large', size: 9999999 }
  assert.deepEqual(await send('read', { path }), { kind: 'too-large', size: 9999999 })

  await send('create', { path: 'docs', kind: 'folder' })
  await send('create', { path: 'docs/new', kind: 'file' })
  await send('rename', { from: 'docs/new', to: 'docs/note' })
  assert.deepEqual(calls.slice(-3), [
    ['files.create', { projectPath: project, path: 'docs', kind: 'folder' }],
    ['files.create', { projectPath: project, path: 'docs/new', kind: 'file' }],
    ['files.rename', { projectPath: project, from: 'docs/new', to: 'docs/note' }],
  ])
  const confirm = (nonce, target = path, id = 1) =>
    send('delete', { path: target, nonce, permanently: true }, id)
  await assert.rejects(confirm('guessed'), blocked)
  const first = await send('prepareDelete', { path })
  await assert.rejects(confirm(first.nonce, path, 2), blocked)
  await assert.rejects(confirm(first.nonce, 'other'), blocked)
  await assert.rejects(confirm(first.nonce), blocked)
  const stale = await send('prepareDelete', { path })
  service.receive({ type: 'files.changed', projectPath: project })
  await assert.rejects(confirm(stale.nonce), blocked)
  const nonPermanent = await send('prepareDelete', { path })
  await assert.rejects(
    send('delete', { path, nonce: nonPermanent.nonce, permanently: false }),
    blocked,
  )
  const second = await send('prepareDelete', { path })
  assert.deepEqual(deletes(), [])
  await confirm(second.nonce)
  await assert.rejects(confirm(second.nonce), blocked)
  assert.deepEqual(deletes(), [
    ['files.delete', { projectPath: project, paths: [path], permanently: true }],
  ])
  await service.close()
  assert.deepEqual(calls.at(-1), ['files.unwatch', { projectPath: project }])
}
