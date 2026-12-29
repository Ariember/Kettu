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
  const scratch = {
    ...session,
    id: 'scratch',
    scratch: true,
    projectPath: path.join(root, 'scratch'),
  }
  const calls = []
  const frames = []
  const grants = []
  const privateText = 'local-selection-test-only'
  const paramsFor = (op) => calls.filter(([name]) => op === name).map(([, params]) => params)
  let fail
  let failAdd = 0
  let failCleanup = false
  let queueId = 'accepted-item'
  async function grantUploadPath(localPath) {
    if (fail === 'grant') throw new Error(privateText)
    const info = await stat(localPath)
    const isDirectory = info.isDirectory()
    const grantId = `grant-${grants.length}`
    const grant = { grantId, path: localPath, kind: isDirectory ? 'folder' : 'file' }
    grants.push(grant)
    store.grant([grant])
    return { grantId, size: isDirectory ? 0 : info.size, isDirectory }
  }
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
        case 'sessions.steer':
          return
        case 'sessions.create':
          return params.projectPath === null ? scratch : session
        case 'sessions.open': {
          const opened = params.sessionId === scratch.id ? scratch : session
          return {
            session: { ...opened, config: [], queue: [], queuePaused: false, usage: null },
            entries: [],
            older: null,
            plan: null,
            seq: 1,
          }
        }
        case 'sessions.queue':
          return { itemId: queueId }
        case 'sessions.unqueue':
          return
        case 'attachments.add': {
          const { source, thumb } = params
          if ('grantId' in source) return store.add(source, thumb)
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
        case 'attachments.read':
          return store.read(params.id)
        case 'attachments.update':
          return store.update(params.id, params.thumb, params.scaled)
        case 'attachments.held':
          return store.held(params.ids)
        default:
          throw new Error('Unexpected host method ' + method)
      }
    },
  }
  const client = new LiveClient(
    port,
    (frame) => {
      const wire = JSON.stringify(frame)
      assert(!wire.includes(privateText) && !wire.includes(png.toString('base64')))
      frames.push(frame)
    },
    { grantUploadPath },
  )
  async function invoke(data) {
    client.processLine(JSON.stringify({ v: 1, id: 0, ...data }))
    await client.drain()
    return frames.splice(0)
  }
  async function selected(name, kind = 'file') {
    const info = await stat(path.join(project, name))
    return { kind, path: name, size: info.size, modified: Math.floor(info.mtimeMs) }
  }
  async function dropped(localPath, kind = 'local') {
    const info = await stat(localPath)
    const size = info.isDirectory() ? null : info.size
    return { kind, localPath, size, modified: Math.floor(info.mtimeMs) }
  }
  try {
    await mkdir(path.join(project, 'docs'), { recursive: true })
    await writeFile(path.join(project, 'read me.txt'), privateText)
    await writeFile(path.join(project, 'photo.png'), png)
    await writeFile(path.join(project, 'fake.png'), 'not an image')
    const large = path.join(project, 'large.bin')
    await writeFile(large, '')
    await truncate(large, 20 * 1024 * 1024 + 1)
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
    const [oversizeImage] = await invoke({
      ...create,
      attachments: [{ ...largeFile, kind: 'image' }],
    })
    assert.equal(oversizeImage.action, 'create')
    assert.equal(oversizeImage.error, 'text_too_long')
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
    fail = 'sessions.steer'
    const [queued, later] = await invoke({ ...queue, now: true })
    assert.deepEqual(queued, { v: 1, op: 'queued', id: 0, token: 3, entry: queueId })
    assert.equal(later.action, 'sendnow')
    assert.deepEqual(paramsFor('sessions.steer'), [{ sessionId: session.id, itemId: queueId }])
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
    assert.equal(paramsFor('sessions.steer').length, 1)
    assert.deepEqual(paramsFor('sessions.sendNow'), [])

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

    // Real attachments.read / attachments.update / attachments.held via AttachmentsService.
    const { module: attachMod } = await runnerImport(
      path.join(import.meta.dirname, 'live-attachments.ts'),
      options,
    )
    const { AttachmentsService } = attachMod
    const imgRecord = await store.add(
      {
        name: 'shot.png',
        mimeType: 'image/png',
        bytes: png.buffer.slice(png.byteOffset, png.byteOffset + png.byteLength),
      },
      null,
    )
    const secretText = 'hello ghp_123456789012345678901234567890123456'
    const textBuf = Buffer.from(secretText, 'utf8')
    const txtRecord = await store.add(
      {
        name: 'snippet.txt',
        mimeType: 'text/plain',
        bytes: textBuf.buffer.slice(textBuf.byteOffset, textBuf.byteOffset + textBuf.byteLength),
      },
      null,
    )
    const binBuf = Buffer.from([0x00, 0x01, 0x02, 0x03, 0xff])
    const binRecord = await store.add(
      {
        name: 'blob.bin',
        mimeType: 'application/octet-stream',
        bytes: binBuf.buffer.slice(binBuf.byteOffset, binBuf.byteOffset + binBuf.byteLength),
      },
      null,
    )
    const servicePort = {
      async request(method, params) {
        switch (method) {
          case 'attachments.read':
            return await store.read(params.id)
          case 'attachments.update':
            return await store.update(params.id, params.thumb, params.scaled)
          case 'attachments.held':
            return store.held(params.ids)
          default:
            throw new Error(`Unexpected service method ${method}`)
        }
      },
    }
    const service = new AttachmentsService({ port: servicePort })
    const readImg = await service.handle(0, 1, { action: 'read', id: imgRecord.id })
    assert.equal(readImg.kind, 'image')
    assert.equal(readImg.mimeType, 'image/png')
    assert.equal(readImg.data, png.toString('base64'))

    const readTxt = await service.handle(0, 2, { action: 'read', id: txtRecord.id })
    assert.equal(readTxt.kind, 'text')
    assert.equal(readTxt.redacted, true)
    assert(!readTxt.text.includes('ghp_1234567890'))

    const readBin = await service.handle(0, 3, { action: 'read', id: binRecord.id })
    assert.equal(readBin.kind, 'binary')
    assert.equal(readBin.size, 5)

    const thumbUrl = `data:image/png;base64,${png.toString('base64')}`
    const updated = await service.handle(0, 4, {
      action: 'update',
      id: imgRecord.id,
      thumb: thumbUrl,
      scaled: { mimeType: 'image/png', dataBase64: png.toString('base64') },
    })
    assert.equal(updated.id, imgRecord.id)
    assert.equal(updated.thumb, thumbUrl)
    assert.equal(updated.size, png.length)

    // Reject invalid thumb scheme and mismatched scaled MIME.
    await assert.rejects(
      service.handle(0, 5, {
        action: 'update',
        id: imgRecord.id,
        thumb: 'javascript:alert(1)',
      }),
      { code: 'invalid_request' },
    )
    await assert.rejects(
      service.handle(0, 6, {
        action: 'update',
        id: imgRecord.id,
        thumb: null,
        scaled: { mimeType: 'image/jpeg', dataBase64: png.toString('base64') },
      }),
      { code: 'invalid_request' },
    )

    // held retains only live IDs and drops unknown/removed ones.
    const heldBefore = await service.handle(0, 7, {
      action: 'held',
      ids: [imgRecord.id, txtRecord.id, 'missing-id', imgRecord.id],
    })
    assert.deepEqual(heldBefore, { ids: [imgRecord.id, txtRecord.id] })
    await store.remove(txtRecord.id)
    const heldAfter = await service.handle(0, 8, {
      action: 'held',
      ids: [imgRecord.id, txtRecord.id],
    })
    assert.deepEqual(heldAfter, { ids: [imgRecord.id] })
    await assert.rejects(service.handle(0, 9, { action: 'held', ids: ['../bad'] }), {
      code: 'invalid_request',
    })
    await service.close()

    // Relative disk references do not count against the inline payload budget either.
    assert.equal((await invoke({ ...prompt, attachments: [file, largeFile] }))[0].op, 'accepted')
    const projectRecords = paramsFor('sessions.prompt').at(-1).content.slice(1)
    assert.deepEqual(
      projectRecords.map(({ ref }) => ref.attachment.size),
      [file.size, largeFile.size],
    )
    assert.equal(grants.length, 0)

    // External drops use single-use grants even without a project. The host owns the
    // path, and only the opaque grant crosses attachments.add for each selection.
    const { sendLiveMessage, parseAttachments } = attachMod
    const clip = path.join(other, 'clip.mp4')
    const big = path.join(other, 'archive.bin')
    const privateFile = path.join(other, 'private.txt')
    await writeFile(privateFile, secretText)
    await writeFile(clip, '')
    await truncate(clip, 5_100_000)
    await writeFile(big, '')
    await truncate(big, 21 * 1024 * 1024)
    const video = await dropped(clip)
    const archive = await dropped(big)
    const directory = await dropped(other)
    const photo = {
      ...(await dropped(path.join(project, 'photo.png'), 'localImage')),
      thumb: thumbUrl,
    }
    const beforeDrops = paramsFor('attachments.add').length
    assert.throws(() => parseAttachments([{ ...video, grantId: 'guessed' }]), {
      code: 'invalid_request',
    })
    for (const opts of [{}, { remote: true, grantUploadPath }]) {
      await assert.rejects(
        sendLiveMessage(
          port,
          { text: '', attachments: parseAttachments([video]) },
          () => assert.fail('no project'),
          () => assert.fail('unauthorized drop'),
          opts,
        ),
        { code: 'operation_restricted' },
      )
    }
    for (const invalid of [
      { ...archive, modified: archive.modified - 100 },
      { ...archive, size: archive.size + 1 },
      { ...video, localPath: 'clip.mp4' },
      { ...directory, localPath: path.parse(clip).root },
      await dropped(privateFile),
      await dropped(path.join(project, 'alias', 'clip.mp4')),
      await dropped(path.join(project, 'hardlink')),
      await dropped(path.join(project, '.env')),
    ]) {
      assert.equal((await invoke({ ...prompt, attachments: [video, invalid] }))[0].op, 'failure')
    }
    assert.equal(grants.length, 0)
    fail = 'grant'
    assert.equal((await invoke({ ...prompt, attachments: [video] }))[0].op, 'failure')
    fail = undefined
    assert.equal(paramsFor('attachments.add').length, beforeDrops)

    await invoke({ op: 'checkagent', id: 1, agent: agent.id, project: '', token: 4 })
    const drops = [video, archive, directory, photo]
    const [started] = await invoke({ ...create, id: 1, project: '', attachments: drops })
    assert.equal(started.op, 'created')
    const createdDrop = paramsFor('sessions.create').at(-1)
    assert.equal(createdDrop.projectPath, null)
    assert.deepEqual(
      grants.map((g) => g.path),
      drops.map((d) => d.localPath),
    )
    assert.deepEqual(
      paramsFor('attachments.add').slice(beforeDrops),
      grants.map(({ grantId }, index) => ({
        source: { grantId },
        thumb: drops[index].thumb ?? null,
      })),
    )
    for (const { grantId } of grants) assert.throws(() => store.takeGrant(grantId))
    const droppedRecords = createdDrop.prompt.map((item) => store.get(item.ref.attachment.id))
    assert.deepEqual(
      droppedRecords.map((r) => r.type),
      ['file', 'file', 'folder', 'image'],
    )
    for (const record of droppedRecords.slice(0, 3)) {
      assert.equal((await deliver(record, { embeddedContext: true })).block.type, 'resource_link')
    }
    assert.equal((await deliver(droppedRecords[3], { image: true })).block.data, picture.data)
    const followUp = { ...prompt, id: 1, attachments: [video] }
    assert.equal((await invoke(followUp))[0].op, 'accepted')
    assert.equal((await invoke({ ...queue, id: 1, attachments: [archive] }))[0].op, 'queued')
    assert.equal(paramsFor('sessions.queue').at(-1).content[0].ref.attachment.size, archive.size)
    fail = 'sessions.prompt'
    assert.equal((await invoke(followUp))[0].op, 'failure')
    fail = undefined
    const failedDrop = paramsFor('sessions.prompt').at(-1).content[1].ref.attachment
    assert.equal(paramsFor('attachments.remove').at(-1).id, failedDrop.id)

    const request = { id: 1, op: 'service', service: 'attachments' }
    const [staged] = await invoke({
      ...request,
      token: 9,
      data: { action: 'stage', selection: archive },
    })
    assert.equal(staged.op, 'service')
    const stagedDrop = staged.data
    assert.equal(stagedDrop.name, 'archive.bin')
    assert.equal(stagedDrop.size, archive.size)
    assert.equal('uri' in stagedDrop, false)
    const [removed] = await invoke({
      ...request,
      token: 10,
      data: { action: 'remove', id: stagedDrop.id },
    })
    assert.deepEqual(removed.data, { id: stagedDrop.id, removed: true })
    assert.equal(paramsFor('attachments.remove').at(-1).id, stagedDrop.id)
    assert.deepEqual(store.held([stagedDrop.id]), [])

    // Large files stay on disk, both inside the project and in a native selection outside it.
    const filePath = path.join(other, 'screen recording.MP4')
    await writeFile(filePath, '')
    await truncate(filePath, 32 * 1024 * 1024)
    const movie = await dropped(filePath)
    const addsBeforeMovie = paramsFor('attachments.add').length
    for (const invalid of [
      { ...movie, localPath: 'relative.mp4' },
      { ...movie, localPath: path.join(project, 'alias', 'screen recording.MP4') },
      { ...movie, localPath: path.join(other, '.env') },
      { ...movie, size: movie.size + 1 },
      { ...movie, modified: movie.modified - 100 },
    ]) {
      const [frame] = await invoke({ ...prompt, attachments: [file, invalid] })
      assert.equal(frame.op, 'failure')
      assert(['invalid_path', 'operation_restricted'].includes(frame.error))
    }
    assert.equal(paramsFor('attachments.add').length, addsBeforeMovie)
    const files = [file, largeFile, movie, picture]
    assert.equal((await invoke({ ...queue, attachments: files }))[0].op, 'queued')
    const queuedFiles = paramsFor('sessions.queue')
      .at(-1)
      .content.map((c) => c.ref.attachment)
    assert.deepEqual(
      queuedFiles.map((a) => a.name),
      ['read me.txt', 'large.bin', 'screen recording.MP4', picture.name],
    )
    const movieRecord = store.get(queuedFiles[2].id)
    assert.equal(movieRecord.hash, null)
    assert.equal(movieRecord.mimeType, 'video/mp4')
    assert.equal(grants.at(-1).path, filePath)
    assert.deepEqual(paramsFor('attachments.add').at(-2).source, { grantId: grants.at(-1).grantId })
    const linked = await deliver(movieRecord, { embeddedContext: true, embeddedMedia: true })
    assert.equal(linked.block.type, 'resource_link')
    assert.match(linked.block.uri, /screen%20recording\.MP4$/)
    const bin = Buffer.from([0, 255, 7]).toString('base64')
    const copies = ['a.webm', 'b.wav', 'c.pdf', 'd.zip', 'raw'].map((name) => ({
      kind: 'copy',
      name,
      data: bin,
    }))
    assert.equal((await invoke({ ...prompt, attachments: copies }))[0].op, 'accepted')
    const uploaded = paramsFor('sessions.prompt')
      .at(-1)
      .content.slice(1)
      .map((c) => c.ref.attachment)
    assert.deepEqual(
      uploaded.map((a) => a.mimeType),
      ['video/webm', 'audio/wav', 'application/pdf', 'application/zip', 'application/octet-stream'],
    )
    const embedded = await deliver(store.get(uploaded[0].id), {
      embeddedContext: true,
      embeddedMedia: true,
    })
    assert.equal(embedded.block.resource.blob, bin)
    const unsupported = await deliver(store.get(uploaded[0].id), { embeddedContext: true })
    assert.equal(unsupported.block.type, 'resource_link')

    // Remote projectSource alignment: never touches local disk for remote POSIX/Windows paths,
    // delegates containment/size validation to the remote host, and enforces batch limits on reply.
    const remoteAdds = []
    const remoteRemovals = []
    let nextRemoteId = 1
    let oversizedRemoteSize = false
    const remotePort = {
      async request(method, params) {
        if (method === 'attachments.add') {
          remoteAdds.push(params)
          const { source } = params
          assert('projectPath' in source && 'path' in source)
          const name = path.posix.basename(source.path)
          const id = `rem-att-${nextRemoteId++}`
          if (source.path === 'docs') {
            return {
              id,
              type: 'folder',
              name,
              mimeType: null,
              size: null,
              thumb: null,
              sent: null,
            }
          }
          if (source.path.endsWith('.png')) {
            return {
              id,
              type: 'image',
              name,
              mimeType: 'image/png',
              size: oversizedRemoteSize ? 4 * 1024 * 1024 : png.length,
              thumb: null,
              sent: null,
            }
          }
          return {
            id,
            type: 'file',
            name,
            mimeType: 'text/plain',
            size: oversizedRemoteSize ? 21 * 1024 * 1024 : 42,
            thumb: null,
            sent: null,
          }
        }
        if (method === 'attachments.remove') {
          remoteRemovals.push(params.id)
          return
        }
        throw new Error(`Unexpected remote method ${method}`)
      },
    }
    const remoteSelections = parseAttachments([
      { kind: 'file', path: 'src/app.ts' },
      { kind: 'image', path: 'assets/logo.png' },
      { kind: 'folder', path: 'docs' },
      { kind: 'file', path: 'assets/sniffed.png', size: 0, modified: 0 },
    ])
    const sentRemote = await sendLiveMessage(
      remotePort,
      { text: 'Check remote files', attachments: remoteSelections },
      () => '/nonexistent/remote-linux-host/repo',
      async (content) => content,
      { remote: true },
    )
    assert.equal(remoteAdds.length, 4)
    assert.deepEqual(remoteAdds[0].source, {
      projectPath: '/nonexistent/remote-linux-host/repo',
      path: 'src/app.ts',
    })
    assert.deepEqual(
      sentRemote.slice(1).map((c) => c.ref.attachment.type),
      ['file', 'image', 'folder', 'image'],
    )
    // Remote Windows root also passes without local disk access.
    await sendLiveMessage(
      remotePort,
      { text: '', attachments: parseAttachments([{ kind: 'file', path: 'README.md' }]) },
      () => 'Z:\\remote-win-host\\project',
      async (content) => content,
      { remote: true },
    )
    // Local mode (remote omitted/false) still rejects missing size/modified and non-existent roots.
    await assert.rejects(
      sendLiveMessage(
        remotePort,
        { text: '', attachments: parseAttachments([{ kind: 'file', path: 'README.md' }]) },
        () => '/nonexistent/remote-linux-host/repo',
        async (content) => content,
      ),
      { code: 'invalid_request' },
    )
    // Remote mode still blocks sensitive paths, traversal, and UNC project roots before RPC.
    for (const [rootPath, rel] of [
      ['/nonexistent/remote-linux-host/repo', '.env'],
      ['/nonexistent/remote-linux-host/repo', '../secret.txt'],
      ['\\\\server\\share\\repo', 'README.md'],
    ]) {
      const beforeAdds = remoteAdds.length
      await assert.rejects(
        sendLiveMessage(
          remotePort,
          { text: '', attachments: [{ kind: 'file', path: rel }] },
          () => rootPath,
          async (content) => content,
          { remote: true },
        ),
        { code: 'operation_restricted' },
      )
      assert.equal(remoteAdds.length, beforeAdds)
    }
    // Authoritative remote size exceeding limits triggers text_too_long and rolls back via remove.
    oversizedRemoteSize = true
    const removalsBefore = remoteRemovals.length
    for (const item of [
      { kind: 'image', path: 'assets/huge.png' },
      { kind: 'file', path: 'large.bin' },
    ]) {
      await assert.rejects(
        sendLiveMessage(
          remotePort,
          { text: '', attachments: parseAttachments([item]) },
          () => '/nonexistent/remote-linux-host/repo',
          async (content) => content,
          { remote: true },
        ),
        { code: 'text_too_long' },
      )
    }
    assert.equal(remoteRemovals.length, removalsBefore + 2)

    // Optional validated thumb on picture / image passes through to attachments.add;
    // invalid thumb URLs and client-supplied id fields are rejected.
    {
      const thumbAdds = []
      const thumbPort = {
        async request(method, params) {
          if (method === 'attachments.add') {
            thumbAdds.push(params)
            if ('bytes' in params.source) return store.add(params.source, params.thumb)
            return store.addPath(path.join(project, params.source.path), 'file', params.thumb)
          }
          if (method === 'attachments.remove') return store.remove(params.id)
          throw new Error(`Unexpected thumb method ${method}`)
        },
      }
      const validThumb = `data:image/png;base64,${png.toString('base64')}`
      const sentWithThumb = await sendLiveMessage(
        thumbPort,
        {
          text: 'Screenshot',
          attachments: parseAttachments([
            {
              kind: 'picture',
              name: 'screenshot.png',
              data: png.toString('base64'),
              thumb: validThumb,
            },
            { ...image, thumb: validThumb },
          ]),
        },
        () => project,
        async (content) => content,
      )
      assert.equal(thumbAdds.length, 2)
      assert.equal(thumbAdds[0].thumb, validThumb)
      assert.equal(thumbAdds[1].thumb, validThumb)
      assert.equal(sentWithThumb[1].ref.attachment.thumb, validThumb)
      assert.equal(sentWithThumb[2].ref.attachment.thumb, validThumb)

      assert.throws(
        () =>
          parseAttachments([
            {
              kind: 'picture',
              name: 'screenshot.png',
              data: png.toString('base64'),
              thumb: 'javascript:alert(1)',
            },
          ]),
        { code: 'invalid_request' },
      )
      assert.throws(
        () =>
          parseAttachments([
            {
              kind: 'picture',
              name: 'screenshot.png',
              data: png.toString('base64'),
              id: 'guessed-id',
            },
          ]),
        { code: 'invalid_request' },
      )
    }

    // AttachmentsService full stage -> read (including >4 MiB & animated GIF) -> update -> held -> remove.
    {
      // Minimal valid 2-frame animated GIF89a.
      const animGif = Buffer.from([
        0x47,
        0x49,
        0x46,
        0x38,
        0x39,
        0x61, // GIF89a
        0x01,
        0x00,
        0x01,
        0x00, // 1x1
        0x80,
        0x00,
        0x00, // GCT 2 colors
        0x00,
        0x00,
        0x00,
        0xff,
        0xff,
        0xff,
        0x2c,
        0x00,
        0x00,
        0x00,
        0x00,
        0x01,
        0x00,
        0x01,
        0x00,
        0x00,
        0x02,
        0x02,
        0x44,
        0x01,
        0x00,
        0x2c,
        0x00,
        0x00,
        0x00,
        0x00,
        0x01,
        0x00,
        0x01,
        0x00,
        0x00,
        0x02,
        0x02,
        0x44,
        0x01,
        0x00,
        0x3b,
      ])
      // 4.2 MiB PNG-prefixed buffer to verify >4 MiB host images remain readable for client downscaling.
      const largePng = Buffer.concat([png, Buffer.alloc(4_200_000)])
      const largeRec = await store.add(
        {
          name: 'retina-5k.png',
          mimeType: 'image/png',
          bytes: largePng.buffer.slice(
            largePng.byteOffset,
            largePng.byteOffset + largePng.byteLength,
          ),
        },
        null,
      )
      const gifRec = await store.add(
        {
          name: 'loop.gif',
          mimeType: 'image/gif',
          bytes: animGif.buffer.slice(animGif.byteOffset, animGif.byteOffset + animGif.byteLength),
        },
        null,
      )
      const fullPort = {
        async request(method, params) {
          switch (method) {
            case 'attachments.add':
              if ('bytes' in params.source) return store.add(params.source, params.thumb)
              return store.addPath(
                path.join(project, params.source.path),
                (await stat(path.join(project, params.source.path))).isDirectory()
                  ? 'folder'
                  : 'file',
                params.thumb,
              )
            case 'attachments.read':
              return store.read(params.id)
            case 'attachments.update':
              return store.update(params.id, params.thumb, params.scaled)
            case 'attachments.held':
              return store.held(params.ids)
            case 'attachments.remove':
              return store.remove(params.id)
            default:
              throw new Error(`Unexpected full service method ${method}`)
          }
        },
      }
      const fullService = new AttachmentsService({
        port: fullPort,
        workspace: () => project,
      })

      // >4 MiB image reads as kind: 'image' so client can downscale and call update.
      const readLarge = await fullService.handle(0, 10, { action: 'read', id: largeRec.id })
      assert.equal(readLarge.kind, 'image')
      assert.equal(readLarge.size, largePng.length)

      // Animated GIF read preserves animated: true.
      const readGif = await fullService.handle(0, 11, { action: 'read', id: gifRec.id })
      assert.equal(readGif.kind, 'image')
      assert.equal(readGif.mimeType, 'image/gif')
      assert.equal(readGif.animated, true)

      // Stage a picture with thumb -> verify held -> update -> remove -> verify gone.
      const stagedPic = await fullService.handle(0, 12, {
        action: 'stage',
        selection: {
          kind: 'picture',
          name: 'capture.png',
          data: png.toString('base64'),
          thumb: thumbUrl,
        },
      })
      assert.equal(stagedPic.type, 'image')
      assert.equal(stagedPic.name, 'capture.png')
      assert.equal(stagedPic.thumb, thumbUrl)
      assert.deepEqual(
        await fullService.handle(0, 13, { action: 'held', ids: [stagedPic.id, 'missing'] }),
        { ids: [stagedPic.id] },
      )
      const removed = await fullService.handle(0, 14, { action: 'remove', id: stagedPic.id })
      assert.deepEqual(removed, { id: stagedPic.id, removed: true })
      assert.deepEqual(await fullService.handle(0, 15, { action: 'held', ids: [stagedPic.id] }), {
        ids: [],
      })

      // Stage a project file and block sensitive files before RPC.
      const stagedFile = await fullService.handle(0, 16, {
        action: 'stage',
        selection: file,
        project,
      })
      assert.equal(stagedFile.type, 'file')
      assert.equal(stagedFile.name, 'read me.txt')
      await assert.rejects(
        fullService.handle(0, 17, {
          action: 'stage',
          selection: await selected('.env'),
          project,
        }),
        { code: 'operation_restricted' },
      )
      await fullService.handle(0, 18, { action: 'remove', id: stagedFile.id })
      await fullService.close()
    }

    // Scratch / project-less session accesses `service: "attachments"` directly over LiveClient
    // without requiring a workspace folder or `files` service proxy.
    {
      const scratchRec = await store.add(
        {
          name: 'scratch-shot.png',
          mimeType: 'image/png',
          bytes: png.buffer.slice(png.byteOffset, png.byteOffset + png.byteLength),
        },
        null,
      )
      const [heldFrame] = await invoke({
        op: 'service',
        service: 'attachments',
        token: 41,
        data: { action: 'held', ids: [scratchRec.id, 'expired-id'] },
      })
      assert.equal(heldFrame.op, 'service')
      assert.equal(heldFrame.service, 'attachments')
      assert.deepEqual(heldFrame.data, { ids: [scratchRec.id] })

      const scratchThumb = 'data:image/png;base64,iVBORw0KGgo='
      const [updFrame] = await invoke({
        op: 'service',
        service: 'attachments',
        token: 42,
        data: { action: 'update', id: scratchRec.id, thumb: scratchThumb, scaled: null },
      })
      assert.equal(updFrame.op, 'service')
      assert.equal(updFrame.data.thumb, scratchThumb)

      const [rmFrame] = await invoke({
        op: 'service',
        service: 'attachments',
        token: 43,
        data: { action: 'remove', id: scratchRec.id },
      })
      assert.deepEqual(rmFrame.data, { id: scratchRec.id, removed: true })
    }

    // Validated terminalRefs pass through parseLiveRequest (prompt/create/queue) and emit
    // `{ type: 'ref', ref: { kind: 'terminal', terminalId, name } }` blocks via sendLiveMessage.
    {
      const { module: protoMod } = await runnerImport(
        path.join(import.meta.dirname, 'live-protocol.ts'),
        options,
      )
      const { module: attachMod } = await runnerImport(
        path.join(import.meta.dirname, 'live-attachments.ts'),
        options,
      )
      const termRef = { terminalId: 'term-9a8b7c6d-1234', name: 'pnpm dev' }
      const computer = {
        marker: '[@Server]',
        hostId: 'host-1',
        name: 'Server',
        platform: 'linux',
        status: 'standby',
      }
      const withComputer = (changes = {}) =>
        protoMod.parseLiveRequest(
          JSON.stringify({
            v: 1,
            id: 0,
            op: 'prompt',
            text: 'Check [@Server] and keep [[host:gpui1]]',
            hostMentions: [computer],
            ...changes,
          }),
        )
      for (const request of [
        withComputer(),
        withComputer({ op: 'create', epoch: 1, project, agent: 'codex' }),
        withComputer({ op: 'queue', now: true, quickReply: true, token: 9 }),
      ]) {
        assert.match(request.text, /Referenced computer /)
        assert.ok(request.text.includes('host-1'))
        assert.ok(request.text.includes('keep [[host:gpui1]]'))
      }
      for (const changes of [
        { text: 'literal text only' },
        { text: '[@Server] '.repeat(9) },
        { hostMentions: [{ ...computer, status: 'offline' }] },
        { hostMentions: [{ ...computer, hostId: 'host\nother' }] },
        { hostMentions: [{ ...computer, extra: true }] },
      ]) {
        assert.throws(() => withComputer(changes), /invalid_request/)
      }
      const promptReq = protoMod.parseLiveRequest(
        JSON.stringify({
          v: 1,
          op: 'prompt',
          id: 0,
          text: 'Inspect @terminal:term9a8b',
          terminalRefs: [termRef],
        }),
      )
      assert.deepEqual(promptReq.terminalRefs, [termRef])
      const createReq = protoMod.parseLiveRequest(
        JSON.stringify({
          v: 1,
          op: 'create',
          id: 0,
          epoch: 1,
          project,
          agent: 'codex',
          text: 'Check @terminal:term9a8b',
          terminalRefs: [termRef],
        }),
      )
      assert.deepEqual(createReq.terminalRefs, [termRef])
      const queueReq = protoMod.parseLiveRequest(
        JSON.stringify({
          v: 1,
          op: 'queue',
          id: 0,
          now: false,
          token: 9,
          text: 'Follow up @terminal:term9a8b',
          terminalRefs: [termRef],
        }),
      )
      assert.deepEqual(queueReq.terminalRefs, [termRef])

      for (const bad of [
        [],
        [{ terminalId: '', name: 'zsh' }],
        [{ terminalId: 't1', name: 'n'.repeat(257) }],
        [{ terminalId: 't1', name: 'zsh', extra: true }],
        [{ terminalId: 't1\n', name: 'zsh' }],
      ]) {
        assert.throws(() => attachMod.parseTerminalRefs(bad), { code: 'invalid_request' })
      }

      let delivered = null
      await attachMod.sendLiveMessage(
        {
          async request() {
            throw new Error('terminalRefs must not call attachments.add')
          },
        },
        { text: 'Inspect @terminal:term9a8b', terminalRefs: [termRef] },
        () => project,
        async (content) => {
          delivered = content
        },
      )
      assert.deepEqual(delivered, [
        { type: 'text', text: 'Inspect @terminal:term9a8b' },
        {
          type: 'ref',
          ref: { kind: 'terminal', terminalId: termRef.terminalId, name: termRef.name },
        },
      ])
    }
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
