// A fake port records the exact allowlisted host calls. No project or account is opened.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, realpath, rm, stat, symlink, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import process from 'node:process'

const TINY_PNG = Buffer.from(
  '89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c4890000000a49444154789c63000100000500010d0a2db40000000049454e44ae426082',
  'hex',
)

function pngWithDimensions(width, height, animated = false) {
  const sig = Buffer.from('89504e470d0a1a0a', 'hex')
  const ihdrData = Buffer.alloc(13)
  ihdrData.writeUInt32BE(width, 0)
  ihdrData.writeUInt32BE(height, 4)
  ihdrData[8] = 8
  ihdrData[9] = 6
  const chunk = (type, data) => {
    const len = Buffer.alloc(4)
    len.writeUInt32BE(data.length, 0)
    return Buffer.concat([len, Buffer.from(type, 'ascii'), data, Buffer.alloc(4)])
  }
  const chunks = [sig, chunk('IHDR', ihdrData)]
  if (animated) chunks.push(chunk('acTL', Buffer.alloc(8)))
  chunks.push(chunk('IDAT', Buffer.from([0x00])), chunk('IEND', Buffer.alloc(0)))
  return Buffer.concat(chunks)
}

function gifWithFrames(width, height, frames) {
  const head = Buffer.alloc(13)
  head.write('GIF89a', 0, 'ascii')
  head.writeUInt16LE(width, 6)
  head.writeUInt16LE(height, 8)
  const parts = [head]
  for (let i = 0; i < frames; i += 1) {
    const desc = Buffer.alloc(10)
    desc[0] = 0x2c
    desc.writeUInt16LE(width, 5)
    desc.writeUInt16LE(height, 7)
    // LZW min code size = 2, one 1-byte sub-block, terminator 0
    parts.push(desc, Buffer.from([0x02, 0x01, 0x00, 0x00]))
  }
  parts.push(Buffer.from([0x3b]))
  return Buffer.concat(parts)
}

function animatedWebp(width, height) {
  const buf = Buffer.alloc(30)
  buf.write('RIFF', 0, 'ascii')
  buf.writeUInt32LE(22, 4)
  buf.write('WEBP', 8, 'ascii')
  buf.write('VP8X', 12, 'ascii')
  buf.writeUInt32LE(10, 16)
  buf[20] = 0x02 // ANIM flag
  const w = width - 1
  const h = height - 1
  buf[24] = w & 0xff
  buf[25] = (w >> 8) & 0xff
  buf[26] = (w >> 16) & 0xff
  buf[27] = h & 0xff
  buf[28] = (h >> 8) & 0xff
  buf[29] = (h >> 16) & 0xff
  return buf
}

function grantVersion(bytes, mtimeMs = 1000, ctimeMs = 1000) {
  const hash = createHash('sha256')
    .update(bytes.subarray(0, Math.min(bytes.length, 64 * 1024)))
    .digest('hex')
    .slice(0, 16)
  return `${bytes.length}:${mtimeMs}:${ctimeMs}:${hash}`
}

export async function verifyLiveFiles(FilesService) {
  const project = 'E:\\project'
  const version = 'a'.repeat(64)
  const next = 'b'.repeat(64)
  const calls = []
  const events = []
  let read = { kind: 'text', version, size: 4, text: 'test', editable: true }
  let writeError
  let searchResult = { matches: [], truncated: false }
  let copyResult = ['dir/a copy.txt']
  let previewBytes = { kind: 'bytes', bytes: TINY_PNG }
  const service = new FilesService(
    {
      workspace(_id, candidate) {
        if (candidate !== project) throw new Error('private-host-field')
        return project
      },
      project() {
        throw new Error('must-not-use-ctx-project')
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
            case 'files.search':
              return searchResult
            case 'files.copy':
              return copyResult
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
    },
    {
      readBytes: async () => previewBytes,
    },
  )
  let token = 0
  const send = (action, data = {}, id = 1) =>
    service.handle(id, ++token, { project, action, ...data })
  const filePath = 'dir/a.txt'
  const writes = () => calls.filter(([method]) => method === 'files.write')
  const deletes = () => calls.filter(([method]) => method === 'files.delete')
  const invalid = { code: 'invalid_request' }
  const blocked = { code: 'operation_restricted' }
  for (const data of [null, [], 'files.list', { project, action: 'fs.read' }])
    await assert.rejects(service.handle(1, ++token, data), invalid)
  await assert.rejects(send('list', { other: true }), invalid)
  await assert.rejects(send('read', { path: filePath, project: 'E:\\elsewhere' }), {
    code: 'request_failed',
  })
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
    await assert.rejects(send('preview', { path: bad }), { code: 'invalid_path' })
    await assert.rejects(send('rename', { from: filePath, to: bad }), { code: 'invalid_path' })
    await assert.rejects(send('create', { path: bad, kind: 'folder' }), { code: 'invalid_path' })
    await assert.rejects(send('prepareDelete', { path: bad }), { code: 'invalid_path' })
    await assert.rejects(send('reveal', { path: bad }), { code: 'invalid_path' })
    await assert.rejects(send('copy', { paths: [bad], folder: '' }), { code: 'invalid_path' })
  }
  await assert.rejects(send('read', { path: '.env.local' }), blocked)
  await assert.rejects(send('preview', { path: '.env.local' }), blocked)
  await assert.rejects(send('create', { path: filePath, kind: 'link' }), invalid)
  await assert.rejects(send('write', { path: filePath, text: 'plain', version: null }), invalid)
  await assert.rejects(
    send('write', { path: filePath, text: 'password=private', version }),
    blocked,
  )
  await assert.rejects(
    send('write', { path: filePath, text: 'x'.repeat(1024 * 1024 + 1), version }),
    {
      code: 'text_too_long',
    },
  )
  for (const query of [undefined, 123, '', '   ', 'a\nb', 'a\0b', '\ud800bad']) {
    await assert.rejects(send('search', { query }), invalid)
  }
  await assert.rejects(send('search', { query: 'x'.repeat(257) }), { code: 'text_too_long' })
  await assert.rejects(send('copy', { paths: [], folder: '' }), invalid)
  await assert.rejects(
    send('copy', { paths: Array.from({ length: 51 }, (_, i) => `f${i}.txt`), folder: '' }),
    invalid,
  )
  await assert.rejects(send('copy', { paths: ['dir'], folder: 'dir' }), { code: 'invalid_path' })
  await assert.rejects(send('copy', { paths: ['dir'], folder: 'dir/sub' }), {
    code: 'invalid_path',
  })
  await assert.rejects(send('prepareDelete', { path: filePath, permanently: false }), blocked)
  for (const badPerm of [null, undefined, 'false', 0, 1]) {
    await assert.rejects(send('prepareDelete', { path: filePath, permanently: badPerm }), invalid)
    await assert.rejects(
      send('delete', { path: filePath, nonce: 'n', permanently: badPerm }),
      invalid,
    )
  }
  await assert.rejects(
    send('prepareDelete', { path: filePath, permanently: true, extra: true }),
    invalid,
  )
  await assert.rejects(send('delete', { path: filePath, nonce: 'n' }), invalid)
  await assert.rejects(send('reveal', { path: filePath, extra: true }), invalid)
  await assert.rejects(send('reveal', { path: filePath }), blocked)
  assert.deepEqual(calls, [])

  const list = await send('list')
  assert.deepEqual(list.paths, [filePath])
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

  const original = await send('read', { path: filePath })
  assert.deepEqual(original, { kind: 'text', text: 'test', version, redacted: false, size: 4 })
  const save = () => send('write', { path: filePath, text: 'saved', version })
  read.text = 'password=private-host-field'
  const hidden = await send('read', { path: filePath })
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
    { projectPath: project, path: filePath, text: 'saved', version },
  ])
  read = { kind: 'binary', size: 100 }
  assert.deepEqual(await send('read', { path: filePath }), { kind: 'binary', size: 100 })
  read = { kind: 'too-large', size: 9999999 }
  assert.deepEqual(await send('read', { path: filePath }), { kind: 'too-large', size: 9999999 })

  // Content search: trims query, drops sensitive/unsafe paths, redacts secrets, deduplicates lines.
  searchResult = {
    matches: [
      { path: '.env.local', line: 1, text: 'API_KEY=secret-value' },
      { path: '../outside.txt', line: 2, text: 'escape' },
      {
        path: 'src/app.ts',
        line: 12,
        text: 'const x = "token=private-host-field"\u202e\nnext',
        extra: 'private-host-field',
      },
      { path: 'src/app.ts', line: 12, text: 'duplicate line' },
      { path: 'src/app.ts', line: 20, text: 'a'.repeat(350) },
    ],
    truncated: false,
  }
  const found = await send('search', { query: '  token  ' })
  assert.deepEqual(calls.at(-1), ['files.search', { projectPath: project, query: 'token' }])
  assert.equal(found.truncated, false)
  assert.equal(found.matches.length, 2)
  assert.deepEqual(found.matches[0], {
    path: 'src/app.ts',
    line: 12,
    text: 'const x = "token=<redacted>" next',
  })
  assert.equal(found.matches[1].text.length, 300)
  assert(!JSON.stringify(found).includes('private-host-field'))

  // Search enforces match count cap and flags truncation.
  searchResult = {
    matches: Array.from({ length: 505 }, (_, i) => ({
      path: 'src/many.ts',
      line: i + 1,
      text: `hit ${i + 1}`,
    })),
    truncated: false,
  }
  const capped = await send('search', { query: 'hit' })
  assert.equal(capped.matches.length, 500)
  assert.equal(capped.truncated, true)

  // Malformed search payload fails safely.
  searchResult = { matches: [{ path: 'src/a.ts', line: 0, text: 'bad' }], truncated: false }
  await assert.rejects(send('search', { query: 'bad' }), { code: 'request_failed' })

  // Safe raster preview verifies grant fingerprint, parses real dimensions, and hides tokens.
  const secretToken = 'abcdefghijklmnopqrstuvwxyz'
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/logo.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: TINY_PNG.length,
      width: 1,
      height: 1,
      version: grantVersion(TINY_PNG),
    },
  }
  previewBytes = { kind: 'bytes', bytes: TINY_PNG }
  const imgPreview = await send('preview', { path: 'assets/logo.png' })
  assert.deepEqual(calls.at(-1), [
    'files.read',
    { projectPath: project, path: 'assets/logo.png', asText: false },
  ])
  assert.deepEqual(imgPreview, {
    kind: 'image',
    mimeType: 'image/png',
    size: TINY_PNG.length,
    width: 1,
    height: 1,
    data: TINY_PNG.toString('base64'),
  })
  assert(!JSON.stringify(imgPreview).includes(secretToken))

  // Decompression bomb: small compressed PNG claiming huge pixels (> 16 MP) is blocked!
  const bombPng = pngWithDimensions(5000, 5000)
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/bomb.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: bombPng.length,
      version: grantVersion(bombPng),
    },
  }
  previewBytes = { kind: 'bytes', bytes: bombPng }
  const blockedBomb = await send('preview', { path: 'assets/bomb.png' })
  assert.deepEqual(blockedBomb, {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/png',
    size: bombPng.length,
    width: 5000,
    height: 5000,
    tooLarge: true,
    limit: 4 * 1024 * 1024,
    reason: 'too-large',
  })

  // Animated images (APNG, multi-frame GIF, animated WebP) are explicitly blocked.
  const apng = pngWithDimensions(64, 64, true)
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/anim.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: apng.length,
      version: grantVersion(apng),
    },
  }
  previewBytes = { kind: 'bytes', bytes: apng }
  assert.deepEqual(await send('preview', { path: 'assets/anim.png' }), {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/png',
    size: apng.length,
    width: 64,
    height: 64,
    tooLarge: false,
    reason: 'animated',
  })

  const animGif = gifWithFrames(32, 32, 2)
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/anim.gif?v=1`,
      kind: 'image',
      mimeType: 'image/gif',
      size: animGif.length,
      version: grantVersion(animGif),
    },
  }
  previewBytes = { kind: 'bytes', bytes: animGif }
  assert.deepEqual(await send('preview', { path: 'assets/anim.gif' }), {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/gif',
    size: animGif.length,
    width: 32,
    height: 32,
    tooLarge: false,
    reason: 'animated',
  })

  const staticGif = gifWithFrames(32, 32, 1)
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/still.gif?v=1`,
      kind: 'image',
      mimeType: 'image/gif',
      size: staticGif.length,
      version: grantVersion(staticGif),
    },
  }
  previewBytes = { kind: 'bytes', bytes: staticGif }
  assert.equal((await send('preview', { path: 'assets/still.gif' })).kind, 'image')

  const animWebp = animatedWebp(100, 80)
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/anim.webp?v=1`,
      kind: 'image',
      mimeType: 'image/webp',
      size: animWebp.length,
      version: grantVersion(animWebp),
    },
  }
  previewBytes = { kind: 'bytes', bytes: animWebp }
  assert.deepEqual(await send('preview', { path: 'assets/anim.webp' }), {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/webp',
    size: animWebp.length,
    width: 100,
    height: 80,
    tooLarge: false,
    reason: 'animated',
  })

  // Grant fingerprint mismatch (TOCTOU swap between files.read and handle read) blocks inline bytes.
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/swapped.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: TINY_PNG.length,
      version: `${TINY_PNG.length}:1000:1000:${'0'.repeat(16)}`,
    },
  }
  previewBytes = { kind: 'bytes', bytes: TINY_PNG }
  assert.deepEqual(await send('preview', { path: 'assets/swapped.png' }), {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/png',
    size: TINY_PNG.length,
    tooLarge: false,
    reason: 'unsupported',
  })

  // Oversized image stays metadata-only with explicit limit.
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/big.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: 6 * 1024 * 1024,
      width: 4000,
      height: 3000,
    },
  }
  const bigImage = await send('preview', { path: 'assets/big.png' })
  assert.deepEqual(bigImage, {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/png',
    size: 6 * 1024 * 1024,
    width: 4000,
    height: 3000,
    tooLarge: true,
    limit: 4 * 1024 * 1024,
    reason: 'too-large',
  })
  assert(!JSON.stringify(bigImage).includes(secretToken))

  // Magic-byte mismatch falls back to safe metadata instead of shipping unverified bytes.
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/fake.png?v=1`,
      kind: 'image',
      mimeType: 'image/png',
      size: 10,
    },
  }
  previewBytes = { kind: 'bytes', bytes: Buffer.from('not-a-png!') }
  const mismatch = await send('preview', { path: 'assets/fake.png' })
  assert.deepEqual(mismatch, {
    kind: 'media',
    mediaKind: 'image',
    mimeType: 'image/png',
    size: 10,
    tooLarge: false,
    reason: 'unsupported',
  })

  // Non-image media (PDF/video) projects metadata only and never leaks tokens.
  read = {
    kind: 'media',
    grant: {
      url: `kettu-media://${secretToken}/spec.pdf?v=1`,
      kind: 'document',
      mimeType: 'application/pdf',
      size: 12345,
    },
  }
  const docPreview = await send('preview', { path: 'docs/spec.pdf' })
  assert.deepEqual(docPreview, {
    kind: 'media',
    mediaKind: 'document',
    mimeType: 'application/pdf',
    size: 12345,
    tooLarge: false,
    reason: 'unsupported',
  })
  assert(!JSON.stringify(docPreview).includes(secretToken))

  // Too-large with explicit limit passes limit through cleanly.
  read = { kind: 'too-large', size: 2_000_000, limit: 1_048_576 }
  assert.deepEqual(await send('preview', { path: 'big.log' }), {
    kind: 'too-large',
    size: 2_000_000,
    limit: 1_048_576,
  })

  // Copy deduplicates nested paths and validates returned paths.
  copyResult = ['dest/dir copy', 'dest/note copy.md']
  const copied = await send('copy', {
    paths: ['dir', 'dir/a.txt', 'dir', 'note.md'],
    folder: 'dest',
  })
  assert.deepEqual(calls.at(-1), [
    'files.copy',
    { projectPath: project, paths: ['dir', 'note.md'], folder: 'dest' },
  ])
  assert.deepEqual(copied, { paths: ['dest/dir copy', 'dest/note copy.md'] })
  copyResult = ['../escape.txt']
  await assert.rejects(send('copy', { paths: ['note.md'], folder: '' }), {
    code: 'request_failed',
  })

  await send('create', { path: 'docs', kind: 'folder' })
  await send('create', { path: 'docs/new', kind: 'file' })
  await send('rename', { from: 'docs/new', to: 'docs/note' })
  assert.deepEqual(calls.slice(-3), [
    ['files.create', { projectPath: project, path: 'docs', kind: 'folder' }],
    ['files.create', { projectPath: project, path: 'docs/new', kind: 'file' }],
    ['files.rename', { projectPath: project, from: 'docs/new', to: 'docs/note' }],
  ])
  const confirm = (nonce, target = filePath, id = 1) =>
    send('delete', { path: target, nonce, permanently: true }, id)
  await assert.rejects(confirm('guessed'), blocked)
  const first = await send('prepareDelete', { path: filePath })
  await assert.rejects(confirm(first.nonce, filePath, 2), blocked)
  await assert.rejects(confirm(first.nonce, 'other'), blocked)
  await assert.rejects(confirm(first.nonce), blocked)
  const stale = await send('prepareDelete', { path: filePath })
  service.receive({ type: 'files.changed', projectPath: project })
  await assert.rejects(confirm(stale.nonce), blocked)
  const nonPermanent = await send('prepareDelete', { path: filePath })
  await assert.rejects(
    send('delete', { path: filePath, nonce: nonPermanent.nonce, permanently: false }),
    blocked,
  )
  const second = await send('prepareDelete', { path: filePath })
  assert.deepEqual(deletes(), [])
  await confirm(second.nonce)
  await assert.rejects(confirm(second.nonce), blocked)
  assert.deepEqual(deletes(), [
    ['files.delete', { projectPath: project, paths: [filePath], permanently: true }],
  ])
  await service.close()
  assert.deepEqual(calls.at(-1), ['files.unwatch', { projectPath: project }])

  // Verify default filesystem preview reader enforces no-symlink, no-directory-swap, and host grant consistency.
  const tempRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-'))
  const outsideRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-out-'))
  try {
    const okPath = path.join(tempRoot, 'ok.png')
    await writeFile(okPath, TINY_PNG)
    await mkdir(path.join(tempRoot, 'subdir.png'))
    await writeFile(path.join(outsideRoot, 'secret.png'), TINY_PNG)
    const okStat = await stat(okPath)
    let symlinkCreated = false
    try {
      await symlink(path.join(outsideRoot, 'secret.png'), path.join(tempRoot, 'escape.png'))
      symlinkCreated = true
    } catch {
      // Symlink creation may require elevated privilege on Windows; skip escape symlink case if denied.
    }
    let grantOverride = null
    const fsService = new FilesService({
      workspace: (_id, candidate) => {
        if (candidate !== tempRoot) throw new Error('workspace-mismatch')
        return tempRoot
      },
      project: () => {
        throw new Error('must-not-use-ctx-project')
      },
      emit() {},
      port: {
        async request(method, params) {
          assert.equal(method, 'files.read')
          return {
            kind: 'media',
            path: params.path,
            grant: {
              url: `kettu-media://${secretToken}/${params.path}?v=1`,
              kind: 'image',
              mimeType: 'image/png',
              size: TINY_PNG.length,
              mtimeMs: okStat.mtimeMs,
              version: grantVersion(TINY_PNG, okStat.mtimeMs, okStat.ctimeMs),
              width: 1,
              height: 1,
              ...grantOverride,
            },
          }
        },
      },
    })
    const realImg = await fsService.handle(1, 1, {
      project: tempRoot,
      action: 'preview',
      path: 'ok.png',
    })
    assert.equal(realImg.kind, 'image')
    assert.equal(realImg.data, TINY_PNG.toString('base64'))
    // Directory masquerading as a file path is rejected.
    await assert.rejects(
      fsService.handle(1, 2, {
        project: tempRoot,
        action: 'preview',
        path: 'subdir.png',
      }),
      blocked,
    )
    // Stale mtimeMs mismatch against host grant refuses inline bytes.
    grantOverride = { mtimeMs: okStat.mtimeMs - 5000 }
    const staleMtime = await fsService.handle(1, 3, {
      project: tempRoot,
      action: 'preview',
      path: 'ok.png',
    })
    assert.equal(staleMtime.kind, 'media')
    assert.equal(staleMtime.reason, 'unsupported')
    grantOverride = null
    if (symlinkCreated) {
      await assert.rejects(
        fsService.handle(1, 4, {
          project: tempRoot,
          action: 'preview',
          path: 'escape.png',
        }),
        blocked,
      )
    }
  } finally {
    await rm(tempRoot, { recursive: true, force: true })
    await rm(outsideRoot, { recursive: true, force: true })
  }

  // Workspace isolation: worktree subfolder differs from main project, unready worktrees reject,
  // row switches prune watchers/confirmations, and delayed pre-read writes never mutate wrong dirs.
  const mainRepo = 'E:\\project'
  const worktreeCwd = 'E:\\worktrees\\feat-1\\packages\\app'
  const wsCalls = []
  const wsEvents = []
  const rowBindings = new Map([
    [1, mainRepo],
    [2, mainRepo],
    [3, worktreeCwd],
    [4, null], // unready worktree (creating / setup-failed / gone / corrupted)
  ])
  let releaseRead
  let pauseNextRead = false
  let pauseNextList = false
  let releaseList
  const wsService = new FilesService(
    {
      workspace(rowId, requestedPath) {
        const bound = rowBindings.get(rowId)
        if (!bound) {
          throw Object.assign(new Error('worktree_unavailable'), { code: 'project_unavailable' })
        }
        if (requestedPath !== bound) {
          throw Object.assign(new Error('workspace_mismatch'), { code: 'operation_restricted' })
        }
        return bound
      },
      project() {
        throw new Error('must-not-use-ctx-project')
      },
      emit(rowId, data) {
        wsEvents.push({ id: rowId, data })
      },
      port: {
        async request(method, params) {
          wsCalls.push([method, params])
          switch (method) {
            case 'files.watch':
            case 'files.unwatch':
            case 'files.create':
            case 'files.rename':
            case 'files.delete':
              return
            case 'files.list':
              if (pauseNextList) {
                pauseNextList = false
                await new Promise((resolve) => {
                  releaseList = resolve
                })
              }
              return {
                paths: ['src/index.ts'],
                folders: [],
                ignoredFolders: [],
                externalSymlinks: [],
                truncated: false,
              }
            case 'files.read':
              if (pauseNextRead) {
                pauseNextRead = false
                await new Promise((resolve) => {
                  releaseRead = resolve
                })
              }
              return {
                path: params.path,
                kind: 'text',
                version,
                size: 4,
                text: 'test',
                editable: true,
              }
            case 'files.write':
              return { size: 5, version: next }
            case 'files.search':
              return {
                matches: [{ path: 'src/index.ts', line: 3, text: 'hello' }],
                truncated: false,
              }
            default:
              throw new Error(`unexpected call: ${method}`)
          }
        },
      },
    },
    { readBytes: async () => previewBytes },
  )

  let wsToken = 0
  const wsSend = (rowId, targetPath, action, extra = {}) =>
    wsService.handle(rowId, ++wsToken, { project: targetPath, action, ...extra })

  // Worktree row operates strictly on worktreeCwd and rejects mainRepo.
  const failed = { code: 'request_failed' }
  await assert.rejects(wsSend(3, mainRepo, 'list'), failed)
  await assert.rejects(wsSend(3, mainRepo, 'read', { path: 'src/index.ts' }), failed)
  await assert.rejects(
    wsSend(3, mainRepo, 'write', { path: 'src/index.ts', version, text: 'nope' }),
    failed,
  )
  await assert.rejects(wsSend(4, mainRepo, 'list'), failed)
  await assert.rejects(wsSend(4, worktreeCwd, 'read', { path: 'src/index.ts' }), failed)
  assert.deepEqual(wsCalls, [])

  const wtList = await wsSend(3, worktreeCwd, 'list')
  assert.deepEqual(wtList.paths, ['src/index.ts'])
  await wsSend(3, worktreeCwd, 'search', { query: 'hello' })
  await wsSend(3, worktreeCwd, 'write', { path: 'src/index.ts', version, text: 'saved' })
  assert.deepEqual(
    wsCalls.filter(([m]) => m === 'files.search' || m === 'files.write'),
    [
      ['files.search', { projectPath: worktreeCwd, query: 'hello' }],
      ['files.write', { projectPath: worktreeCwd, path: 'src/index.ts', version, text: 'saved' }],
    ],
  )

  // Two rows watch mainRepo; when row 1 switches to worktreeCwd, mainRepo changes route only to row 2.
  await wsSend(1, mainRepo, 'list')
  await wsSend(2, mainRepo, 'list')
  const delPromptMain = await wsSend(2, mainRepo, 'prepareDelete', { path: 'src/index.ts' })
  const delPromptWt = await wsSend(3, worktreeCwd, 'prepareDelete', { path: 'src/index.ts' })

  // Change in worktreeCwd invalidates worktree delete confirmation only, not mainRepo's.
  wsService.receive({ type: 'files.changed', projectPath: worktreeCwd })
  assert.deepEqual(wsEvents, [{ id: 3, data: { event: 'changed', project: worktreeCwd } }])
  await assert.rejects(
    wsSend(3, worktreeCwd, 'delete', {
      path: 'src/index.ts',
      nonce: delPromptWt.nonce,
      permanently: true,
    }),
    blocked,
  )

  // Switch row 1 away from mainRepo; mainRepo event prunes row 1 and notifies row 2.
  rowBindings.set(1, worktreeCwd)
  wsEvents.length = 0
  wsService.receive({ type: 'files.changed', projectPath: mainRepo })
  assert.deepEqual(wsEvents, [{ id: 2, data: { event: 'changed', project: mainRepo } }])
  // Confirm mainRepo delete prompt was invalidated by mainRepo change.
  await assert.rejects(
    wsSend(2, mainRepo, 'delete', {
      path: 'src/index.ts',
      nonce: delPromptMain.nonce,
      permanently: true,
    }),
    blocked,
  )

  // When no row remains bound to mainRepo, files.changed emits nothing and unwatches mainRepo.
  rowBindings.set(2, null)
  wsEvents.length = 0
  wsService.receive({ type: 'files.changed', projectPath: mainRepo })
  assert.deepEqual(wsEvents, [])
  assert(
    wsCalls.some(([m, p]) => m === 'files.unwatch' && p.projectPath === mainRepo),
    'should unwatch directory when no valid watcher row remains',
  )

  // Delayed pre-read write: row 3 becomes unavailable mid-read -> write is rejected without calling files.write.
  const writeCountBefore = wsCalls.filter(([m]) => m === 'files.write').length
  pauseNextRead = true
  const delayedWrite = wsSend(3, worktreeCwd, 'write', {
    path: 'src/index.ts',
    version,
    text: 'late',
  })
  await new Promise((resolve) => setTimeout(resolve, 0))
  rowBindings.set(3, null)
  releaseRead()
  await assert.rejects(delayedWrite, blocked)
  assert.equal(wsCalls.filter(([m]) => m === 'files.write').length, writeCountBefore)

  // Delayed list: row 1 switches directory mid-list -> rejected without leaking stale listing.
  rowBindings.set(1, worktreeCwd)
  pauseNextList = true
  const delayedList = wsSend(1, worktreeCwd, 'list')
  await new Promise((resolve) => setTimeout(resolve, 0))
  rowBindings.set(1, mainRepo)
  releaseList()
  await assert.rejects(delayedList, blocked)

  // Controlled conflict probe & strong-version overwrite flow (strictly mock, no blind writes).
  const v3 = 'c'.repeat(64)
  let diskState = {
    kind: 'text',
    version: next,
    size: 12,
    text: 'external edit',
    editable: true,
  }
  const conflictCalls = []
  let pauseProbe = false
  let releaseProbe
  const conflictBindings = new Map([[1, worktreeCwd]])
  const conflictService = new FilesService({
    workspace(rowId, requestedPath) {
      const bound = conflictBindings.get(rowId)
      if (!bound || requestedPath !== bound) throw new Error('workspace_mismatch')
      return bound
    },
    project() {
      throw new Error('must-not-use-ctx-project')
    },
    emit() {},
    port: {
      async request(method, params) {
        conflictCalls.push([method, params])
        if (method === 'files.read') {
          if (pauseProbe) {
            pauseProbe = false
            await new Promise((resolve) => {
              releaseProbe = resolve
            })
          }
          return { path: params.path, ...diskState, private: 'private-host-field' }
        }
        if (method === 'files.write') {
          if (params.version !== diskState.version) {
            throw Object.assign(new Error('disk-changed'), { code: 'conflict' })
          }
          diskState = {
            kind: 'text',
            version: v3,
            size: Buffer.byteLength(params.text),
            text: params.text,
            editable: true,
          }
          return { size: diskState.size, version: v3 }
        }
        throw new Error(`unexpected call: ${method}`)
      },
    },
  })
  let cTok = 0
  const cSend = (action, extra = {}) =>
    conflictService.handle(1, ++cTok, { project: worktreeCwd, action, ...extra })

  // Sensitive file probe is still blocked.
  await assert.rejects(cSend('probe', { path: '.env.local' }), blocked)
  // Stale baseline write conflicts without mutating disk.
  await assert.rejects(cSend('write', { path: 'src/a.ts', version, text: 'mine' }), {
    code: 'conflict',
  })
  assert.equal(conflictCalls.filter(([m]) => m === 'files.write').length, 0)
  // Blind overwrite with null version is rejected.
  await assert.rejects(cSend('write', { path: 'src/a.ts', version: null, text: 'mine' }), invalid)

  // Probe returns minimal metadata (no file body / no private fields) and latest strong version.
  const probed = await cSend('probe', { path: 'src/a.ts' })
  assert.deepEqual(probed, { kind: 'text', size: 12, version: next, redacted: false })
  assert(!JSON.stringify(probed).includes('external edit'))
  assert(!JSON.stringify(probed).includes('private-host-field'))

  // Redacted or read-only files probe with version: null and remain unwritable.
  diskState = {
    kind: 'text',
    version: next,
    size: 20,
    text: 'token=private-host-field',
    editable: true,
  }
  assert.deepEqual(await cSend('probe', { path: 'src/a.ts' }), {
    kind: 'text',
    size: 20,
    version: null,
    redacted: true,
  })
  await assert.rejects(cSend('write', { path: 'src/a.ts', version: next, text: 'mine' }), blocked)

  diskState = { kind: 'text', version: next, size: 10, text: 'readonly', editable: false }
  assert.deepEqual(await cSend('probe', { path: 'src/a.ts' }), {
    kind: 'text',
    size: 10,
    version: null,
    redacted: false,
  })
  await assert.rejects(cSend('write', { path: 'src/a.ts', version: next, text: 'mine' }), blocked)

  // Binary / too-large probe reports non-text metadata cleanly.
  diskState = { kind: 'binary', size: 88 }
  assert.deepEqual(await cSend('probe', { path: 'src/a.ts' }), { kind: 'binary', size: 88 })

  // Second external change between probe (next) and confirmed write rejects again with conflict.
  diskState = { kind: 'text', version: v3, size: 14, text: 'newer external', editable: true }
  await assert.rejects(cSend('write', { path: 'src/a.ts', version: next, text: 'mine' }), {
    code: 'conflict',
  })
  assert.equal(conflictCalls.filter(([m]) => m === 'files.write').length, 0)

  // Confirmed write with the latest probed strong version (v3) succeeds.
  const probedAgain = await cSend('probe', { path: 'src/a.ts' })
  assert.deepEqual(probedAgain, { kind: 'text', size: 14, version: v3, redacted: false })
  assert.deepEqual(await cSend('write', { path: 'src/a.ts', version: v3, text: 'mine' }), {
    size: 4,
    version: v3,
  })

  // Delayed probe rejected if row leaves workspace mid-probe.
  pauseProbe = true
  const delayedProbe = cSend('probe', { path: 'src/a.ts' })
  await new Promise((resolve) => setTimeout(resolve, 0))
  conflictBindings.set(1, mainRepo)
  releaseProbe()
  await assert.rejects(delayedProbe, blocked)
  await conflictService.close()

  // Unwatch failure visibility, pending-unwatch release on close, re-watch protection,
  // and no automatic retry/polling loop.
  const dirA = 'E:\\secret-workspace\\alpha'
  const dirB = 'E:\\secret-workspace\\beta'
  const leakSecret = 'token=ghp_super_secret_unwatch_canary'
  const uwCalls = []
  const uwErrors = []
  const uwBindings = new Map([
    [1, dirA],
    [2, dirB],
  ])
  let failUnwatchFor = new Set([dirA])
  let pauseUnwatch = false
  let releaseUnwatch
  const uwService = new FilesService(
    {
      workspace(rowId, requestedPath) {
        const bound = uwBindings.get(rowId)
        if (!bound || requestedPath !== bound) throw new Error('workspace_mismatch')
        return bound
      },
      project() {
        throw new Error('must-not-use-ctx-project')
      },
      emit() {},
      port: {
        async request(method, params) {
          uwCalls.push([method, params])
          if (method === 'files.watch') return
          if (method === 'files.list') {
            return {
              paths: ['a.txt'],
              folders: [],
              ignoredFolders: [],
              externalSymlinks: [],
              truncated: false,
            }
          }
          if (method === 'files.unwatch') {
            if (pauseUnwatch) {
              pauseUnwatch = false
              await new Promise((resolve) => {
                releaseUnwatch = resolve
              })
            }
            if (failUnwatchFor.has(params.projectPath)) {
              throw new Error(`unwatch failed for ${params.projectPath} (${leakSecret})`)
            }
            return
          }
          throw new Error(`unexpected call: ${method}`)
        },
      },
    },
    {
      onUnwatchError(code) {
        uwErrors.push(code)
      },
    },
  )
  let uwTok = 0
  const uwSend = (rowId, targetPath, action) =>
    uwService.handle(rowId, ++uwTok, { project: targetPath, action })

  // 1. Row 1 watches dirA then switches to dirB; dirA background unwatch fails with visible safe code
  //    (no raw path / secret) and stays pending without auto-retry polling until close().
  await uwSend(1, dirA, 'list')
  uwBindings.set(1, dirB)
  await uwSend(1, dirB, 'list')
  await new Promise((resolve) => setTimeout(resolve, 15))
  assert.deepEqual(uwErrors, ['cleanup_failed'])
  assert(!JSON.stringify(uwErrors).includes(dirA))
  assert(!JSON.stringify(uwErrors).includes(leakSecret))
  assert.equal(
    uwCalls.filter(([m, p]) => m === 'files.unwatch' && p.projectPath === dirA).length,
    1,
    'must not auto-retry/poll failed unwatch in background',
  )

  // 2. Re-watching dirA while it is in pendingUnwatch clears stale cleanup so dirA stays watched,
  //    and in-flight unwatch settles before a new watch starts (never unwatches re-watched dir).
  uwBindings.set(2, dirA)
  await uwSend(2, dirA, 'list')
  assert.equal(uwCalls.filter(([m, p]) => m === 'files.watch' && p.projectPath === dirA).length, 2)
  // Trigger an in-flight unwatch for dirA, then immediately re-watch dirA before unwatch finishes.
  failUnwatchFor = new Set()
  pauseUnwatch = true
  uwBindings.set(2, null)
  uwService.receive({ type: 'session.summary', summary: { id: 's2' } })
  uwBindings.set(2, dirA)
  const rewatchPromise = uwSend(2, dirA, 'list')
  await new Promise((resolve) => setTimeout(resolve, 0))
  const watchCountBeforeRelease = uwCalls.filter(
    ([m, p]) => m === 'files.watch' && p.projectPath === dirA,
  ).length
  releaseUnwatch()
  await rewatchPromise
  assert.equal(
    uwCalls.filter(([m, p]) => m === 'files.watch' && p.projectPath === dirA).length,
    watchCountBeforeRelease + 1,
    're-watch must run after in-flight unwatch settles',
  )
  const dirAEvents = uwCalls
    .filter(([, p]) => p.projectPath === dirA && p.projectPath)
    .map(([m]) => m)
  assert.equal(dirAEvents.at(-2), 'files.watch')
  assert.equal(dirAEvents.at(-1), 'files.list')

  // 3. Failed background unwatch on dirB is retained and released on close();
  //    if close() also fails unwatch, close() surfaces PreviewError('cleanup_failed').
  failUnwatchFor = new Set([dirB])
  uwBindings.set(1, null)
  uwService.receive({ type: 'session.summary', summary: { id: 's1' } })
  await new Promise((resolve) => setTimeout(resolve, 0))
  assert.deepEqual(uwErrors, ['cleanup_failed', 'cleanup_failed'])

  // Allow dirB unwatch to succeed at close(): both active dirA and pending dirB are released.
  failUnwatchFor = new Set()
  const callsBeforeClose = uwCalls.length
  await uwService.close()
  const closeUnwatches = uwCalls
    .slice(callsBeforeClose)
    .filter(([m]) => m === 'files.unwatch')
    .map(([, p]) => p.projectPath)
    .sort()
  assert.deepEqual(closeUnwatches, [dirA, dirB].sort())

  // 4. Default stderr error reporter never leaks raw paths or credentials, and close() reports cleanup_failed.
  const stderrChunks = []
  const origStderrWrite = process.stderr.write.bind(process.stderr)
  process.stderr.write = (chunk) => {
    stderrChunks.push(String(chunk))
    return true
  }
  try {
    const leakBindings = new Map([[1, dirA]])
    const leakService = new FilesService({
      workspace(rowId, requestedPath) {
        const bound = leakBindings.get(rowId)
        if (!bound || requestedPath !== bound) throw new Error('workspace_mismatch')
        return bound
      },
      project() {
        throw new Error('must-not-use-ctx-project')
      },
      emit() {},
      port: {
        async request(method, params) {
          if (method === 'files.watch') return
          if (method === 'files.list') {
            return {
              paths: [],
              folders: [],
              ignoredFolders: [],
              externalSymlinks: [],
              truncated: false,
            }
          }
          if (method === 'files.unwatch') {
            throw new Error(`boom ${params.projectPath} ${leakSecret}`)
          }
          throw new Error(`unexpected: ${method}`)
        },
      },
    })
    await leakService.handle(1, 1, { project: dirA, action: 'list' })
    leakBindings.set(1, null)
    leakService.receive({ type: 'session.summary', summary: { id: 's-leak' } })
    await new Promise((resolve) => setTimeout(resolve, 0))
    const written = stderrChunks.join('')
    assert(
      written.includes('cleanup_failed'),
      `expected safe error code in stderr, got: ${written}`,
    )
    assert(!written.includes(dirA), 'stderr must never include raw projectPath')
    assert(!written.includes(leakSecret), 'stderr must never include credentials')
    await assert.rejects(leakService.close(), { code: 'cleanup_failed' })
  } finally {
    process.stderr.write = origStderrWrite
  }

  // Session summary/removal immediately prunes stale delete confirmations and watchers.
  await wsSend(1, mainRepo, 'list')
  const delAfterSummary = await wsSend(1, mainRepo, 'prepareDelete', { path: 'src/index.ts' })
  rowBindings.set(1, null)
  wsService.receive({ type: 'session.summary', summary: { id: 's-row-1' } })
  assert(
    wsCalls.filter(([m, p]) => m === 'files.unwatch' && p.projectPath === mainRepo).length >= 2,
    'session.summary should unwatch directory when its last bound row becomes unavailable',
  )
  rowBindings.set(1, mainRepo)
  await assert.rejects(
    wsSend(1, mainRepo, 'delete', {
      path: 'src/index.ts',
      nonce: delAfterSummary.nonce,
      permanently: true,
    }),
    blocked,
  )

  await wsService.close()

  // Local file actions: trash-mode delete (permanently: false), explicit permanent delete,
  // strict confirmation binding (project/path/mode/expiry), no failure escalation, and reveal.
  const localTempRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-local-'))
  const localOutsideRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-local-out-'))
  try {
    const canonicalLocalRoot = await realpath(localTempRoot)
    const nestedDir = path.join(localTempRoot, 'src', 'nested')
    await mkdir(nestedDir, { recursive: true })
    const sampleFile = path.join(localTempRoot, 'src', 'app.ts')
    const envFile = path.join(localTempRoot, '.env.local')
    const outsideFile = path.join(localOutsideRoot, 'secret.txt')
    await writeFile(sampleFile, 'export const ok = true\n')
    await writeFile(envFile, 'TOKEN=local-only\n')
    await writeFile(outsideFile, 'outside-secret\n')

    let fileSymlinkCreated = false
    let insideSymlinkCreated = false
    let dirLinkCreated = false
    try {
      await symlink(outsideFile, path.join(localTempRoot, 'escape-file.txt'))
      fileSymlinkCreated = true
    } catch {
      // File symlink creation may require elevated privilege on Windows.
    }
    try {
      await symlink(sampleFile, path.join(localTempRoot, 'inside-link.ts'))
      insideSymlinkCreated = true
    } catch {
      // File symlink creation may require elevated privilege on Windows.
    }
    try {
      await symlink(
        localOutsideRoot,
        path.join(localTempRoot, 'escape-dir'),
        process.platform === 'win32' ? 'junction' : 'dir',
      )
      dirLinkCreated = true
    } catch {
      // Directory link creation may be denied in restricted environments.
    }

    const localCalls = []
    const revealCalls = []
    let deleteError = null
    let revealBehavior = async () => true
    const localBindings = new Map([
      [1, localTempRoot],
      [2, localTempRoot],
    ])
    const localService = new FilesService(
      {
        workspace(rowId, requestedPath) {
          const bound = localBindings.get(rowId)
          if (!bound) {
            throw Object.assign(new Error('workspace_unavailable'), {
              code: 'project_unavailable',
            })
          }
          if (requestedPath !== bound) {
            throw Object.assign(new Error('workspace_mismatch'), { code: 'operation_restricted' })
          }
          return bound
        },
        project() {
          throw new Error('must-not-use-ctx-project')
        },
        emit() {},
        port: {
          async request(method, params) {
            localCalls.push([method, params])
            if (method === 'files.delete') {
              if (deleteError) throw deleteError
              return
            }
            throw new Error(`unexpected call: ${method}`)
          },
        },
      },
      {
        allowLocalFileActions: true,
        readBytes: async () => previewBytes,
        revealPath: async (target, isDirectory) => {
          revealCalls.push({ target, isDirectory })
          return revealBehavior(target, isDirectory)
        },
      },
    )
    let localToken = 0
    const localSend = (action, extra = {}, rowId = 1, targetProject = localTempRoot) =>
      localService.handle(rowId, ++localToken, { project: targetProject, action, ...extra })
    const localDeletes = () => localCalls.filter(([method]) => method === 'files.delete')

    // 1. Trash mode prepareDelete + delete uses files.delete with permanently: false.
    const trashPrompt = await localSend('prepareDelete', {
      path: 'src/app.ts',
      permanently: false,
    })
    assert.equal(typeof trashPrompt.nonce, 'string')
    assert.equal(
      await localSend('delete', {
        path: 'src/app.ts',
        nonce: trashPrompt.nonce,
        permanently: false,
      }),
      null,
    )
    assert.deepEqual(localDeletes(), [
      ['files.delete', { projectPath: localTempRoot, paths: ['src/app.ts'], permanently: false }],
    ])
    // One-time confirmation cannot be replayed.
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: trashPrompt.nonce,
        permanently: false,
      }),
      blocked,
    )

    // 2. Strict mode binding: trash nonce cannot escalate to permanent, and legacy/default
    //    permanent nonce cannot downgrade to trash; both consume the nonce on mismatch.
    const noEscalate = await localSend('prepareDelete', {
      path: 'src/app.ts',
      permanently: false,
    })
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: noEscalate.nonce,
        permanently: true,
      }),
      blocked,
    )
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: noEscalate.nonce,
        permanently: false,
      }),
      blocked,
    )

    const legacyPerm = await localSend('prepareDelete', { path: 'src/app.ts' })
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: legacyPerm.nonce,
        permanently: false,
      }),
      blocked,
    )
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: legacyPerm.nonce,
        permanently: true,
      }),
      blocked,
    )

    // 3. Explicit permanent mode works on local service only when both steps bind true.
    const explicitPerm = await localSend('prepareDelete', {
      path: 'src/app.ts',
      permanently: true,
    })
    assert.equal(
      await localSend('delete', {
        path: 'src/app.ts',
        nonce: explicitPerm.nonce,
        permanently: true,
      }),
      null,
    )
    assert.deepEqual(localDeletes().at(-1), [
      'files.delete',
      { projectPath: localTempRoot, paths: ['src/app.ts'], permanently: true },
    ])

    // 4. Expiry and files.changed invalidate trash confirmations cleanly.
    const changedTrash = await localSend('prepareDelete', {
      path: 'src/app.ts',
      permanently: false,
    })
    localService.receive({ type: 'files.changed', projectPath: localTempRoot })
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: changedTrash.nonce,
        permanently: false,
      }),
      blocked,
    )

    const origNow = Date.now
    try {
      let fakeNow = 1_700_000_000_000
      Date.now = () => fakeNow
      const expiring = await localSend('prepareDelete', {
        path: 'src/app.ts',
        permanently: false,
      })
      fakeNow += 60_000
      await assert.rejects(
        localSend('delete', {
          path: 'src/app.ts',
          nonce: expiring.nonce,
          permanently: false,
        }),
        blocked,
      )
    } finally {
      Date.now = origNow
    }

    // 5. Trash failure (via host:trash-call -> unavailable) surfaces clean error and NEVER
    //    escalates to permanent delete.
    const deletesBeforeFail = localDeletes().length
    const failPrompt = await localSend('prepareDelete', {
      path: 'src/app.ts',
      permanently: false,
    })
    deleteError = Object.assign(
      new Error(`trash failed for ${localTempRoot} token=ghp_trash_secret`),
      { code: 'unavailable' },
    )
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: failPrompt.nonce,
        permanently: false,
      }),
      { code: 'request_failed', message: 'request_failed' },
    )
    deleteError = null
    assert.deepEqual(localDeletes().slice(deletesBeforeFail), [
      ['files.delete', { projectPath: localTempRoot, paths: ['src/app.ts'], permanently: false }],
    ])
    // Failed trash attempt already consumed its confirmation nonce.
    await assert.rejects(
      localSend('delete', {
        path: 'src/app.ts',
        nonce: failPrompt.nonce,
        permanently: false,
      }),
      blocked,
    )

    // 6. Reveal: verifies existing file/directory inside workspace, passes canonical path + isDirectory.
    assert.equal(await localSend('reveal', { path: 'src/app.ts' }), null)
    assert.deepEqual(revealCalls.at(-1), {
      target: path.join(canonicalLocalRoot, 'src', 'app.ts'),
      isDirectory: false,
    })
    assert.equal(await localSend('reveal', { path: 'src/nested' }), null)
    assert.deepEqual(revealCalls.at(-1), {
      target: path.join(canonicalLocalRoot, 'src', 'nested'),
      isDirectory: true,
    })
    assert.equal(await localSend('reveal', { path: '.env.local' }), null)
    assert.deepEqual(revealCalls.at(-1), {
      target: path.join(canonicalLocalRoot, '.env.local'),
      isDirectory: false,
    })

    // 7. Reveal rejects missing entries, file-as-parent, traversal, symlinks/junctions, and bad roots.
    const revealCountBeforeErrors = revealCalls.length
    await assert.rejects(localSend('reveal', { path: 'src/missing.ts' }), { code: 'not_found' })
    await assert.rejects(localSend('reveal', { path: 'src/app.ts/child' }), blocked)
    await assert.rejects(localSend('reveal', { path: '../escape.txt' }), { code: 'invalid_path' })
    await assert.rejects(localSend('reveal', { path: '.git/config' }), { code: 'invalid_path' })
    await assert.rejects(localSend('reveal', { path: '' }), { code: 'invalid_path' })
    if (fileSymlinkCreated) {
      await assert.rejects(localSend('reveal', { path: 'escape-file.txt' }), blocked)
    }
    if (insideSymlinkCreated) {
      await assert.rejects(localSend('reveal', { path: 'inside-link.ts' }), blocked)
    }
    if (dirLinkCreated) {
      await assert.rejects(localSend('reveal', { path: 'escape-dir' }), blocked)
      await assert.rejects(localSend('reveal', { path: 'escape-dir/secret.txt' }), blocked)
    }
    assert.equal(revealCalls.length, revealCountBeforeErrors)

    // 8. Reveal rejects non-absolute, UNC, file, or missing workspace roots without invoking revealPath.
    for (const [badRoot, expectedCode] of [
      ['relative/project', 'operation_restricted'],
      ...(process.platform === 'win32' ? [['\\\\host\\share', 'operation_restricted']] : []),
      [sampleFile, 'operation_restricted'],
      [path.join(localTempRoot, 'nonexistent-root'), 'project_unavailable'],
    ]) {
      localBindings.set(2, badRoot)
      await assert.rejects(localSend('reveal', { path: 'src/app.ts' }, 2, badRoot), {
        code: expectedCode,
      })
    }
    assert.equal(revealCalls.length, revealCountBeforeErrors)

    // 9. Reveal surfaces clean PreviewError when revealPath returns false or throws secrets/paths.
    revealBehavior = async () => false
    await assert.rejects(localSend('reveal', { path: 'src/app.ts' }), {
      code: 'request_failed',
      message: 'request_failed',
    })
    revealBehavior = async () => {
      throw new Error(`explorer failed on ${localTempRoot} token=ghp_reveal_secret`)
    }
    await assert.rejects(localSend('reveal', { path: 'src/app.ts' }), {
      code: 'request_failed',
      message: 'request_failed',
    })
    revealBehavior = async () => true

    // 10. Remote/default service with allowLocalFileActions: false blocks reveal even when revealPath is passed.
    let remoteRevealCalled = false
    const remoteFilesService = new FilesService(
      {
        workspace: (_id, candidate) => {
          if (candidate !== localTempRoot) throw new Error('workspace_mismatch')
          return localTempRoot
        },
        project: () => {
          throw new Error('must-not-use-ctx-project')
        },
        emit() {},
        port: {
          async request(method) {
            throw new Error(`unexpected remote call: ${method}`)
          },
        },
      },
      {
        allowLocalFileActions: false,
        revealPath: async () => {
          remoteRevealCalled = true
          return true
        },
      },
    )
    await assert.rejects(
      remoteFilesService.handle(1, 1, {
        project: localTempRoot,
        action: 'prepareDelete',
        path: 'src/app.ts',
        permanently: false,
      }),
      blocked,
    )
    await assert.rejects(
      remoteFilesService.handle(1, 2, {
        project: localTempRoot,
        action: 'reveal',
        path: 'src/app.ts',
      }),
      blocked,
    )
    assert.equal(remoteRevealCalled, false)
    await remoteFilesService.close()

    await localService.close()
    await assert.rejects(localSend('reveal', { path: 'src/app.ts' }), { code: 'session_closed' })
  } finally {
    await rm(localTempRoot, { recursive: true, force: true })
    await rm(localOutsideRoot, { recursive: true, force: true })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(path.join(import.meta.dirname, 'live-files.ts'), {
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveFiles(module.FilesService)
  console.log('Live files checks passed.')
}
