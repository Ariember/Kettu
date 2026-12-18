// A simulated port, the real attachment store and a disposable project. No
// account, running agent, desktop profile or production host is involved.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import { log } from 'node:console'
import {
  link,
  mkdir,
  mkdtemp,
  realpath,
  rm,
  stat,
  symlink,
  truncate,
  writeFile,
} from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { runnerImport } from 'vite'

const options = {
  resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
  logLevel: 'silent',
}

const png = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ael8AAAAASUVORK5CYII=',
  'base64',
)

export async function verifyLiveAttachments(LiveClient) {
  const { module: host } = await runnerImport(
    path.resolve(import.meta.dirname, '../../../src/agent-host/attachments.ts'),
    options,
  )
  const root = await realpath(await mkdtemp(path.join(tmpdir(), 'gpui-attachments-')))
  const project = path.join(root, 'project')
  const profile = path.join(root, 'profile')
  const store = new host.Attachments({ userDataPath: profile, log: () => {} })
  const agent = { id: 'codex', name: 'Codex', state: 'ready' }
  const session = {
    id: 'test-session',
    origin: 'user',
    agentId: agent.id,
    projectPath: project,
    createdAt: 1,
    updatedAt: 2,
    permissionCount: 0,
    title: 'Test',
    status: 'running',
  }
  const calls = []
  const frames = []
  const privateText = 'local-selection-test-only'
  const paramsFor = (op) => calls.filter(([name]) => op === name).map(([, params]) => params)
  let fail
  let failAdd = 0
  let failCleanup = false
  let queueId = 'accepted-item'
  const port = {
    async request(method, params) {
      calls.push([method, params])
      if (method === fail || (method === 'attachments.add' && failAdd && --failAdd === 0))
        throw new Error(privateText)
      switch (method) {
        case 'projects.list':
          return [{ name: 'project', path: project, missing: false }]
        case 'agents.list':
        case 'agents.check':
          return [agent]
        case 'agents.options':
        case 'sessions.list':
          return []
        case 'agents.readOptions':
        case 'sessions.watch':
        case 'sessions.unwatch':
        case 'sessions.show':
        case 'sessions.prompt':
        case 'sessions.sendNow':
          return
        case 'sessions.create':
          return session
        case 'sessions.open':
          return {
            session: { ...session, config: [], queue: [], queuePaused: false, usage: null },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        case 'sessions.queue':
          return { itemId: queueId }
        case 'sessions.unqueue':
          return
        case 'attachments.add': {
          const { source, thumb } = params
          assert.equal(thumb, null)
          if ('bytes' in source) return store.add(source, thumb)
          assert.equal(source.projectPath, project)
          const target = path.join(project, source.path)
          return store.addPath(
            target,
            (await stat(target)).isDirectory() ? 'folder' : 'file',
            thumb,
          )
        }
        case 'attachments.remove':
          if (failCleanup) throw new Error(privateText)
          return store.remove(params.id)
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(port, (frame) => {
    const wire = JSON.stringify(frame)
    assert(!wire.includes(privateText) && !wire.includes(png.toString('base64')))
    frames.push(frame)
  })
  async function invoke(data) {
    client.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
    await client.drain()
    return frames.splice(0)
  }
  async function selected(name, kind = 'file') {
    const info = await stat(path.join(project, name))
    return { kind, path: name, size: info.size, modified: Math.floor(info.mtimeMs) }
  }
  try {
    await mkdir(path.join(project, 'docs'), { recursive: true })
    await writeFile(path.join(project, 'read me.txt'), privateText)
    await writeFile(path.join(project, 'photo.png'), png)
    await writeFile(path.join(project, 'fake.png'), 'not an image')
    const large = path.join(project, 'large.bin')
    await writeFile(large, '')
    await truncate(large, 20 * 1024 * 1024)
    await writeFile(path.join(project, 'docs', 'unselected.txt'), 'leave alone')
    await writeFile(path.join(project, '.env'), 'leave alone')
    const other = path.join(root, 'other')
    await mkdir(other)
    await writeFile(path.join(other, 'outside.txt'), 'leave alone')
    await symlink(other, path.join(project, 'alias'), 'junction')
    await link(path.join(other, 'outside.txt'), path.join(project, 'hardlink'))
    await store.load()
    await client.start()
    frames.length = 0
    const file = await selected('read me.txt')
    const image = await selected('photo.png', 'image')
    const folder = { kind: 'folder', path: 'docs' }
    const picture = { kind: 'picture', name: 'Image 1.png', data: png.toString('base64') }
    const copy = {
      kind: 'copy',
      name: 'notes.txt',
      data: Buffer.from(privateText).toString('base64'),
    }
    const create = {
      op: 'create',
      project,
      agent: agent.id,
      epoch: 1,
      text: '',
      attachments: [file, folder, image],
    }
    const prompt = { op: 'prompt', text: 'Describe this', attachments: [picture, copy] }
    const queue = { op: 'queue', text: '', now: false, token: 3, attachments: [picture] }

    // Both session checks and structural validation run before attachments.add.
    assert.equal((await invoke(create))[0].error, 'agent_unavailable')
    assert.equal((await invoke(prompt))[0].error, 'session_not_started')
    for (const invalid of [
      { ...create, attachments: undefined },
      { ...create, attachments: [] },
      { ...create, attachments: [null] },
      { ...create, attachments: [{ ...file, id: 'guessed' }] },
      { ...prompt, attachments: [{ ...picture, mimeType: 'image/png' }] },
      { ...queue, attachments: [folder], content: [] },
      { ...queue, attachments: [{ kind: 'attachment', id: 'guessed' }] },
      { ...queue, attachments: [{ ...folder, path: null }] },
      { ...queue, attachments: Array(21).fill(folder) },
      { ...queue, attachments: [{ ...picture, name: '../file' }] },
      { ...queue, attachments: [{ ...picture, data: 'A'.repeat(5 * 1024 * 1024 + 4) }] },
      { ...create, attachments: [{ ...file, size: -1 }] },
      { ...create, attachments: [{ ...file, modified: 0.5 }] },
      { ...queue, text: '\ud800' },
      { ...queue, now: 'yes' },
      { ...queue, token: -1 },
      { op: 'cancel', attachments: [folder] },
    ]) {
      assert.equal((await invoke(invalid))[0].op, 'error')
    }
    assert.equal(paramsFor('attachments.add').length, 0)
    await invoke({ op: 'checkagent', agent: agent.id, project, token: 1 })
    for (const invalid of [
      { ...folder, path: '..' },
      { ...folder, path: '/absolute' },
      { ...folder, path: 'C:\\Windows' },
      { ...folder, path: 'alias' },
      { ...file, path: 'alias/outside.txt' },
      { ...file, path: 'read me.txt:stream' },
      { ...file, path: 'docs\\unselected.txt' },
      { ...file, path: '.git/config' },
      { ...file, path: 'read me.txt\0' },
      { ...file, path: 'CON' },
      { ...file, path: 'name\u202e.txt' },
      { ...file, size: file.size + 1 },
      { ...file, modified: file.modified - 100 },
      { ...folder, path: file.path },
      { ...picture, data: 'not base64' },
      { ...picture, data: copy.data },
      await selected('hardlink'),
      await selected('.env'),
    ]) {
      const [out] = await invoke({ ...create, attachments: [invalid] })
      assert.equal(out.op, 'failure')
      assert.equal(out.action, 'create')
      assert.equal(out.epoch, 1)
    }
    assert.equal(paramsFor('attachments.add').length, 0)
    assert.equal(paramsFor('sessions.create').length, 0)
    const largeFile = await selected('large.bin')
    for (const attachments of [[file, largeFile], [{ ...largeFile, kind: 'image' }]]) {
      const [rejected] = await invoke({ ...create, attachments })
      assert.equal(rejected.action, 'create')
      assert.equal(rejected.error, 'text_too_long')
    }
    const [badBatch] = await invoke({ ...create, attachments: [file, await selected('.env')] })
    assert.equal(badBatch.error, 'operation_restricted')
    assert.equal(paramsFor('attachments.add').length, 0)

    // No partial send on an add failure. A rejected create can be retried
    // explicitly with new records. A failed open cannot repeat a successful create.
    failAdd = 2
    assert.equal((await invoke(create))[0].op, 'failure')
    assert.equal(paramsFor('sessions.create').length, 0)
    assert.equal(paramsFor('attachments.remove').length, 1)
    fail = 'sessions.create'
    assert.equal((await invoke(create))[0].action, 'create')
    assert.equal(paramsFor('attachments.remove').length, 4)
    fail = 'sessions.open'
    const [created, failed] = await invoke(create)
    assert.equal(created.op, 'created')
    assert.equal(failed.action, 'open')
    assert.equal(paramsFor('attachments.remove').length, 4)
    assert.equal((await invoke(create))[0].error, 'invalid_session_id')
    assert.equal(paramsFor('sessions.create').length, 2)
    const sent = paramsFor('sessions.create').at(-1).prompt
    assert.deepEqual(
      sent.map((item) => item.ref.attachment.type),
      ['file', 'folder', 'image'],
    )
    assert(sent.every((item) => item.type === 'ref' && item.ref.kind === 'attachment'))
    const records = sent.map((item) => store.get(item.ref.attachment.id))
    const deliver = (record, caps) => host.sendAttachment(store, record, caps)
    assert.equal(
      (await deliver(records[0], { embeddedContext: true })).block.resource.text,
      privateText,
    )
    assert.equal((await deliver(records[0], null)).block.type, 'resource_link')
    assert.equal((await deliver(records[1], { embeddedContext: true })).block.type, 'resource_link')
    assert.equal((await deliver(records[2], { image: true })).block.data, picture.data)
    assert.equal((await deliver(records[2], { image: false })).block.type, 'resource_link')
    assert(
      !paramsFor('attachments.add').some(({ source }) => source.path === 'docs/unselected.txt'),
    )

    fail = undefined
    assert.equal((await invoke({ op: 'open', session: session.id, epoch: 2 }))[0].op, 'thread')
    assert.equal((await invoke(prompt))[0].op, 'accepted')
    const { content } = paramsFor('sessions.prompt').at(-1)
    assert.deepEqual(content[0], { type: 'text', text: prompt.text })
    assert.deepEqual(
      content.slice(1).map((item) => item.ref.attachment.type),
      ['image', 'text'],
    )
    const pasted = store.get(content[1].ref.attachment.id)
    assert.equal((await deliver(pasted, { image: true })).block.data, picture.data)
    assert.equal((await deliver(pasted, null)).block.type, 'resource_link')

    fail = 'sessions.prompt'
    assert.equal((await invoke({ ...prompt, attachments: [file] }))[0].action, 'prompt')
    assert.equal(paramsFor('attachments.remove').length, 5)
    fail = 'sessions.queue'
    const [rejected] = await invoke(queue)
    assert.deepEqual(rejected, {
      v: 1,
      op: 'failure',
      id: 0,
      action: 'queue',
      error: 'queue_failed',
      token: 3,
    })
    assert.equal(paramsFor('attachments.remove').length, 6)
    fail = 'sessions.sendNow'
    const [queued, later] = await invoke({ ...queue, now: true })
    assert.deepEqual(queued, { v: 1, op: 'queued', id: 0, token: 3, entry: queueId })
    assert.equal(later.action, 'sendnow')
    assert.equal(paramsFor('attachments.remove').length, 6)
    assert.equal(paramsFor('sessions.queue').at(-1).content[0].ref.attachment.type, 'image')
    assert.deepEqual(await invoke({ op: 'unqueue', entry: queueId }), [
      { v: 1, op: 'removed', id: 0, entry: queueId },
    ])
    assert.deepEqual(paramsFor('sessions.unqueue'), [
      { sessionId: session.id, itemId: queueId, holdForUndo: true },
    ])
    queueId = null
    assert.deepEqual(await invoke({ ...queue, now: true }), [
      { v: 1, op: 'queued', id: 0, token: 3 },
    ])
    assert.equal(paramsFor('sessions.sendNow').length, 1)

    const before = paramsFor('sessions.prompt').length
    const fake = await selected('fake.png', 'image')
    const [rejectedImage] = await invoke({ ...prompt, attachments: [fake] })
    assert.equal(rejectedImage.action, 'prompt')
    assert.equal(rejectedImage.error, 'invalid_path')
    assert.equal(paramsFor('attachments.remove').length, 7)
    assert.equal(paramsFor('sessions.prompt').length, before)
    failCleanup = true
    fail = 'sessions.prompt'
    const [cleanup] = await invoke(prompt)
    assert.equal(cleanup.action, 'prompt')
    assert.equal(cleanup.error, 'cleanup_failed')
    assert.equal(paramsFor('attachments.remove').length, 9)
    failCleanup = false
    fail = undefined

    // Neither a normal path nor a display name in the text is a selection.
    const adds = paramsFor('attachments.add').length
    const text = 'read me.txt\n@docs/unselected.txt'
    assert.equal((await invoke({ op: 'prompt', text }))[0].op, 'accepted')
    assert.deepEqual(paramsFor('sessions.prompt').at(-1).content, [{ type: 'text', text }])
    assert.equal(paramsFor('attachments.add').length, adds)
  } finally {
    await client.close()
    await store.flush()
    await rm(root, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-client.ts'), options)
  await verifyLiveAttachments(module.LiveClient)
  log('Live attachment checks passed.')
}
