// A fake port records the exact allowlisted host calls. No project or account is opened.
import assert from 'node:assert/strict'
import { Buffer } from 'node:buffer'
import console from 'node:console'
import { createHash } from 'node:crypto'
import { mkdir, mkdtemp, realpath, rm, stat, symlink, truncate, writeFile } from 'node:fs/promises'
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

async function verifyOfficeFailure(
  FilesService,
  extension,
  bytes,
  { readerUnavailable = false } = {},
) {
  const project = 'E:\\project'
  const mimeType = {
    xlsx: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
    docx: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
    pptx: 'application/vnd.openxmlformats-officedocument.presentationml.presentation',
  }[extension]
  const grant = { kind: 'document', mimeType, size: bytes.length, tooLarge: false }
  const service = new FilesService(
    {
      workspace: () => project,
      session: () => 'session',
      port: {
        async request(method, params) {
          if (method === 'files.read') return { kind: 'media', path: params.path, grant }
          if (method === 'media.open') return { kind: 'granted', grant }
          assert.fail('Unexpected Office preview call')
        },
      },
    },
    { allowLocalFileActions: true, readBytes: async () => ({ kind: 'bytes', bytes }) },
  )
  let token = 0
  const send = (action) =>
    service.handle(1, ++token, { project, action, path: `report.${extension}` })
  try {
    if (readerUnavailable) {
      for (const action of ['preview', 'mediaOpen']) {
        await assert.rejects(send(action), {
          name: 'PreviewError',
          code: 'request_failed',
          message: 'request_failed',
        })
      }
    } else {
      assert.deepEqual(await send('preview'), {
        kind: 'media',
        mediaKind: 'document',
        mimeType,
        size: bytes.length,
        tooLarge: false,
        reason: 'unsupported',
      })
      assert.deepEqual(await send('mediaOpen'), { status: 'granted', grant })
    }
  } finally {
    await service.close()
  }
}

async function verifyLauncher(FilesService) {
  const project = 'E:\\project\\app'
  const calls = []
  let active = project
  let changed = 0
  let stale = false
  const service = new FilesService({
    workspace(_id, candidate) {
      assert.equal(candidate, active)
      return active
    },
    port: {
      async request(method, params) {
        calls.push([method, params])
        assert.equal(params.projectPath, project)
        switch (method) {
          case 'git.status':
            return {
              repo: { root: 'E:\\project' },
              head: { branch: 'feature/sidebar' },
              changes: { changed },
              stale,
            }
          case 'git.unwatch':
            return
          case 'git.changes':
            return ['other/hidden', 'app/../outside', 'app/src/one.ts', 'app/docs/README.md'].map(
              (path) => ({
                path,
                oldPath: 'other/hidden',
                status: 'modified',
                insertions: 2,
                deletions: 1,
              }),
            )
          case 'files.list':
            return {
              paths: [
                '.github/pr.md',
                'README.md',
                'docs/one',
                'docs/two',
                '../outside',
                'assets/icon.png',
                'entry/file',
                'AppScope/config',
              ],
              truncated: false,
            }
          default:
            throw new Error('Unexpected launcher request')
        }
      },
    },
  })
  const send = (token) => service.handle(1, token, { action: 'launcher', project })
  try {
    assert.deepEqual(await send(1), {
      branch: 'feature/sidebar',
      clean: true,
      changes: [],
      roots: ['AppScope', 'assets', 'docs', 'entry'].map((name) => ({ name, folder: true })),
    })
    assert.deepEqual(
      calls.map(([name]) => name),
      ['git.status', 'git.unwatch', 'files.list'],
    )
    assert.deepEqual(calls[0][1], calls[1][1])
    assert.notEqual(calls[0][1].watcher, 'gpui-git')
    changed = 2
    assert.deepEqual(await send(2), {
      branch: 'feature/sidebar',
      clean: false,
      roots: [],
      changes: ['src/one.ts', 'docs/README.md'].map((path) => ({
        path,
        oldPath: null,
        status: 'modified',
        insertions: 2,
        deletions: 1,
      })),
    })
    stale = true
    await assert.rejects(send(3), { code: 'request_failed' })
    assert.equal(calls.at(-1)[0], 'git.unwatch')
    const obsolete = send(4)
    active = 'E:\\other'
    await assert.rejects(obsolete, { code: 'operation_restricted' })
    assert.equal(calls.at(-1)[0], 'git.unwatch')
  } finally {
    await service.close()
  }
}

export async function verifyLiveFiles(FilesService) {
  await verifyLauncher(FilesService)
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
            case 'files.upload':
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

  // Only an open file tab gets verbatim text. Hover reads keep their existing policy.
  const tab = { path: 'src/live-settings.ts', editor: true }
  const source = [
    'function handle(token: number) { return token }',
    'const apiKey = "editor-canary"',
    'const placeholder = "<redacted>"',
  ].join('\n')
  read = { kind: 'text', version, size: source.length, text: source, editable: true }
  for (const action of ['read', 'preview']) {
    assert.deepEqual(await send(action, tab), {
      kind: 'text',
      text: source,
      version,
      size: source.length,
      redacted: false,
    })
  }
  assert.deepEqual(await send('probe', tab), {
    kind: 'text',
    version,
    size: source.length,
    redacted: false,
  })
  assert.equal((await send('read', { path: tab.path })).redacted, true)
  assert.equal((await send('read', { ...tab, path: '.env.local' })).text, source)
  await assert.rejects(send('read', { ...tab, editor: 'true' }), invalid)
  await assert.rejects(send('read', { ...tab, path: '../outside' }), { code: 'invalid_path' })
  const edited = source + '\n// edit'
  await assert.rejects(send('write', { ...tab, version, text: 'bad\0text' }), invalid)
  await assert.rejects(send('write', { ...tab, version: next, text: edited }), { code: 'conflict' })
  await send('write', { ...tab, version, text: edited })
  assert.equal(writes().at(-1)[1].text, edited)
  const copyStart = calls.length
  await assert.rejects(send('saveCopy', { ...tab, text: 'bad\0text' }), invalid)
  await send('saveCopy', { ...tab, text: edited })
  assert.deepEqual(calls.slice(copyStart), [
    [
      'files.upload',
      {
        projectPath: project,
        path: 'src/live-settings copy.ts',
        source: { bytes: new TextEncoder().encode(edited).buffer },
        replace: false,
      },
    ],
  ])
  read.editable = false
  const readonly = await send('read', tab)
  assert.equal(readonly.text, source)
  assert.equal(readonly.version, null)
  await assert.rejects(send('write', { ...tab, version, text: edited }), blocked)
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

  // Upstream parity extensions: digest list, stat, statOutside, linkTarget, setEncoding,
  // batch move (with legacy fallback), upload (bytes + localPath + conflict), direct batch delete
  // (no prepareDelete round-trip + no-trash fallback), saveCopy, changes/diff, open, htmlPreview,
  // HTML 10 MB read/write limit, and directory/versioned-binary conflict probing.
  {
    const extRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-ext-'))
    const outsideUpload = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-up-'))
    try {
      const canonicalExt = await realpath(extRoot)
      await mkdir(path.join(extRoot, 'docs'), { recursive: true })
      const docPath = path.join(extRoot, 'docs', 'spec.pdf')
      await writeFile(docPath, Buffer.from('%PDF-1.4\n'))
      const uploadSrc = path.join(outsideUpload, 'import.txt')
      await writeFile(uploadSrc, 'imported-from-disk')

      const extCalls = []
      const openCalls = []
      let moveMode = 'native'
      let statOutsideUnknown = false
      let linkTargetMode = 'outside'
      let deleteUnavailable = false
      const uploadConflicts = new Set(['docs/existing.txt', 'src/a copy.ts'])
      let readPayload = {
        kind: 'text',
        size: 5,
        text: 'hello',
        version,
        editable: true,
        encoding: { used: 'gb18030', chosen: 'gb18030' },
      }
      let diffPayload = {
        path: 'src/a.ts',
        oldText: 'line1\nsecret=private-host-field\nline3\n',
        newText: 'line1\nupdated\nline3\n',
        binary: false,
        tooLarge: false,
        encoding: { before: 'utf-8', after: 'utf-8', chosen: null },
      }
      let htmlPreviewUrl = 'http://127.0.0.1:43210/preview/index.html'

      const extService = new FilesService(
        {
          workspace: (_id, candidate) => {
            if (candidate !== extRoot) throw new Error('workspace_mismatch')
            return extRoot
          },
          project: () => {
            throw new Error('must-not-use-ctx-project')
          },
          session: (id) => (id === 1 ? 'sess-1' : ''),
          emit() {},
          port: {
            async request(method, params) {
              extCalls.push([method, params])
              switch (method) {
                case 'files.watch':
                case 'files.unwatch':
                  return
                case 'files.list':
                  if (params.known === 'sha-digest-1') {
                    return {
                      paths: [],
                      folders: [],
                      truncated: false,
                      digest: 'sha-digest-1',
                      unchanged: true,
                    }
                  }
                  return {
                    paths: ['src/a.ts'],
                    folders: [],
                    ignored: [],
                    ignoredFolders: [],
                    partialFolders: ['huge'],
                    externalSymlinks: ['ext-link'],
                    truncated: true,
                    digest: 'sha-digest-1',
                  }
                case 'files.stat':
                  return params.path === 'missing.txt' ? null : { kind: 'file', path: params.path }
                case 'files.statOutside':
                  if (statOutsideUnknown) {
                    throw Object.assign(new Error('unknown'), { code: 'unknown_method' })
                  }
                  return { kind: 'file', path: params.path }
                case 'files.linkTarget':
                  if (linkTargetMode === 'unknown') {
                    throw Object.assign(new Error('unknown'), { code: 'unknown_method' })
                  }
                  if (linkTargetMode === 'loop') return { kind: 'loop' }
                  return {
                    kind: 'outside',
                    path: params.path,
                    target: '/shared/lib',
                    add: { state: 'ok' },
                  }
                case 'files.setEncoding':
                  return
                case 'files.read':
                  if (readPayload === 'is_directory') {
                    throw Object.assign(new Error('is dir'), {
                      code: 'invalid_params',
                      data: { reason: 'is_directory' },
                    })
                  }
                  return { path: params.path, ...readPayload }
                case 'files.write':
                  return { size: Buffer.byteLength(params.text, 'utf8'), version: next }
                case 'files.move':
                  if (moveMode === 'unknown') {
                    throw Object.assign(new Error('unknown'), { code: 'unknown_method' })
                  }
                  return params.paths.map((p) => {
                    const name = p.slice(p.lastIndexOf('/') + 1)
                    return params.folder ? `${params.folder}/${name}` : name
                  })
                case 'files.rename':
                  return
                case 'files.upload':
                  if (params.path === 'src/fail copy.ts') throw new Error('disk full')
                  if (!params.replace && uploadConflicts.has(params.path)) {
                    throw Object.assign(new Error('exists'), { code: 'conflict' })
                  }
                  return
                case 'files.delete':
                  if (deleteUnavailable && !params.permanently) {
                    throw Object.assign(new Error('no trash'), { code: 'unavailable' })
                  }
                  return
                case 'git.changes':
                  return [
                    {
                      path: 'src/a.ts',
                      oldPath: null,
                      status: 'modified',
                      insertions: 2,
                      deletions: 1,
                    },
                    {
                      path: '../escape.ts',
                      oldPath: null,
                      status: 'modified',
                      insertions: 1,
                      deletions: 0,
                    },
                  ]
                case 'git.fileDiff':
                  return diffPayload
                case 'files.preview':
                  return htmlPreviewUrl
                default:
                  throw new Error(`unexpected ext call: ${method}`)
              }
            },
          },
        },
        {
          allowLocalFileActions: true,
          openPath: async (target) => {
            openCalls.push(target)
            return true
          },
        },
      )

      let extTok = 0
      const extSend = (action, extra = {}) =>
        extService.handle(1, ++extTok, { project: extRoot, action, ...extra })

      // 1. Digest list & partialFolders pass-through.
      const listed = await extSend('list')
      assert.deepEqual(listed.partialFolders, ['huge'])
      assert.equal(listed.digest, 'sha-digest-1')
      const unchanged = await extSend('list', { known: 'sha-digest-1' })
      assert.equal(unchanged.unchanged, true)
      assert.equal(unchanged.digest, 'sha-digest-1')

      // 2. stat, statOutside, linkTarget, setEncoding + encoding projection on read.
      assert.deepEqual(await extSend('stat', { path: 'src/a.ts' }), {
        kind: 'file',
        path: 'src/a.ts',
      })
      assert.equal(await extSend('stat', { path: 'missing.txt' }), null)
      assert.deepEqual(await extSend('statOutside', { path: '~/notes.md' }), {
        kind: 'file',
        path: '~/notes.md',
      })
      assert.equal(await extSend('statOutside', { path: '\\\\server\\share\\x' }), null)
      statOutsideUnknown = true
      assert.equal(await extSend('statOutside', { path: '/tmp/foo.txt' }), null)
      statOutsideUnknown = false

      assert.deepEqual(await extSend('linkTarget', { path: 'ext-link' }), {
        kind: 'outside',
        path: 'ext-link',
        target: '/shared/lib',
        add: { state: 'ok' },
      })
      linkTargetMode = 'loop'
      assert.deepEqual(await extSend('linkTarget', { path: 'ext-link' }), { kind: 'loop' })
      linkTargetMode = 'unknown'
      assert.equal(await extSend('linkTarget', { path: 'ext-link' }), null)

      assert.equal(
        await extSend('setEncoding', { path: 'src/a.ts', encoding: 'gb18030', repository: true }),
        null,
      )
      assert.equal(await extSend('setEncoding', { path: 'src/a.ts', encoding: null }), null)
      await assert.rejects(
        extSend('setEncoding', { path: 'src/a.ts', encoding: 'not-an-encoding' }),
        invalid,
      )
      await assert.rejects(
        extSend('setEncoding', { path: '.env.local', encoding: 'utf-8' }),
        blocked,
      )

      const encodedRead = await extSend('read', { path: 'src/a.ts' })
      assert.deepEqual(encodedRead.encoding, { used: 'gb18030', chosen: 'gb18030' })

      // 3. HTML 10 MB read/write limit (> 1 MB allowed for .html, blocked for .txt).
      const bigHtml = '<div>' + 'a'.repeat(1_200_000) + '</div>'
      readPayload = {
        kind: 'text',
        size: Buffer.byteLength(bigHtml, 'utf8'),
        text: bigHtml,
        version,
        editable: true,
      }
      const htmlRead = await extSend('read', { path: 'page.html' })
      assert.equal(htmlRead.kind, 'text')
      assert.equal(htmlRead.text.length, bigHtml.length)
      const htmlSaved = await extSend('write', {
        path: 'page.html',
        version,
        text: bigHtml,
      })
      assert.equal(htmlSaved.version, next)

      // 4. Probe directory replacement & versioned binary overwrite.
      readPayload = 'is_directory'
      assert.deepEqual(await extSend('probe', { path: 'src/a.ts' }), { kind: 'directory' })
      readPayload = { kind: 'binary', size: 64, version: next }
      assert.deepEqual(await extSend('probe', { path: 'src/a.ts' }), {
        kind: 'binary',
        size: 64,
        version: next,
      })
      assert.deepEqual(
        await extSend('write', { path: 'src/a.ts', version: next, text: 'kept-mine' }),
        { size: 9, version: next },
      )

      // 5. A copy is created with its full contents and never replaces an existing file.
      const text = 'my edits \u2713'
      const copySaved = await extSend('saveCopy', { path: 'src/a.ts', text })
      assert.deepEqual(copySaved, {
        path: 'src/a copy 2.ts',
        size: Buffer.byteLength(text),
        version: createHash('sha256').update(text).digest('hex'),
      })
      const beforeFailure = extCalls.length
      await assert.rejects(extSend('saveCopy', { path: 'src/fail.ts', text }), {
        code: 'request_failed',
      })
      assert.deepEqual(
        extCalls.slice(beforeFailure).map(([method]) => method),
        ['files.upload'],
      )
      await assert.rejects(extSend('saveCopy', { path: '.env.local', text: 'x' }), blocked)

      // 6. Batch move (atomic files.move + legacy files.rename fallback + validation).
      await assert.rejects(extSend('move', { paths: ['dir'], folder: 'dir/sub' }), {
        code: 'invalid_path',
      })
      await assert.rejects(extSend('move', { paths: ['a/same.ts', 'b/same.ts'], folder: 'out' }), {
        code: 'conflict',
      })
      const moved = await extSend('move', {
        paths: ['dir', 'dir/nested.ts', 'other.ts'],
        folder: 'dest',
      })
      assert.deepEqual(moved, { paths: ['dest/dir', 'dest/other.ts'] })
      moveMode = 'unknown'
      const movedLegacy = await extSend('move', { paths: ['x/one.ts'], folder: 'y' })
      assert.deepEqual(movedLegacy, { paths: ['y/one.ts'] })
      const beforeBatch = extCalls.length
      await assert.rejects(extSend('move', { paths: ['x/a.ts', 'x/b.ts'], folder: 'y' }), {
        code: 'unsupported_version',
      })
      assert.deepEqual(
        extCalls.slice(beforeBatch).map(([method]) => method),
        ['files.move'],
      )

      // 7. Upload via base64 bytes and localPath, preserving conflict until replace: true.
      await assert.rejects(
        extSend('upload', {
          folder: 'docs',
          name: 'existing.txt',
          dataBase64: Buffer.from('hello').toString('base64'),
        }),
        { code: 'conflict' },
      )
      const uploadedReplace = await extSend('upload', {
        folder: 'docs',
        name: 'existing.txt',
        replace: true,
        dataBase64: Buffer.from('hello').toString('base64'),
      })
      assert.deepEqual(uploadedReplace, { path: 'docs/existing.txt', size: 5 })
      const uploadedLocal = await extSend('upload', {
        folder: 'docs',
        name: 'import.txt',
        localPath: uploadSrc,
      })
      assert.deepEqual(uploadedLocal, { path: 'docs/import.txt', size: 18 })

      // 8. Direct batch delete (single confirm, no prepareDelete round-trip) + no-trash fallback.
      await assert.rejects(
        extSend('delete', { paths: ['src/a.ts'], permanently: false, confirmed: false }),
        blocked,
      )
      assert.deepEqual(
        await extSend('delete', {
          paths: ['dir', 'dir/a.ts', 'other.ts'],
          permanently: false,
          confirmed: true,
        }),
        { status: 'done', paths: ['dir', 'other.ts'] },
      )
      deleteUnavailable = true
      assert.deepEqual(
        await extSend('delete', {
          paths: ['src/a.ts'],
          permanently: false,
          confirmed: true,
        }),
        { status: 'no-trash', paths: ['src/a.ts'] },
      )
      deleteUnavailable = false

      // 9. Git changes & diff comparison (Myers hunks + secret redaction + binary/too-large/same).
      const changesRes = await extSend('changes')
      assert.equal(changesRes.files.length, 1)
      assert.equal(changesRes.files[0].path, 'src/a.ts')
      assert.equal(changesRes.files[0].status, 'modified')

      const diffRes = await extSend('diff', { path: 'src/a.ts' })
      assert.equal(diffRes.kind, 'text')
      assert.equal(diffRes.additions, 1)
      assert.equal(diffRes.deletions, 1)
      assert.equal(diffRes.hunks.length, 1)
      assert.deepEqual(diffRes.encoding, { before: 'utf-8', after: 'utf-8', chosen: null })
      assert(!JSON.stringify(diffRes).includes('private-host-field'))
      await assert.rejects(extSend('diff', { path: '.env.local' }), blocked)
      diffPayload.oldText = undefined
      await assert.rejects(extSend('diff', { path: 'src/a.ts' }), { code: 'request_failed' })

      const prefix = 'same\r\n'.repeat(10_000)
      diffPayload = {
        path: 'src/a.ts',
        oldText: prefix + 'old\r\nend',
        newText: prefix.replaceAll('\r\n', '\n') + 'new\u202e\nend\n',
        binary: false,
        tooLarge: false,
      }
      const sparse = await extSend('diff', { path: 'src/a.ts' })
      assert.equal(sparse.hunks.length, 1)
      assert.deepEqual(sparse.hunks[0], {
        oldStart: 9998,
        oldLines: 5,
        newStart: 9998,
        newLines: 5,
        lines: [
          ...[9998, 9999, 10000].map((n) => ({
            kind: 'context',
            oldLine: n,
            newLine: n,
            text: 'same',
          })),
          { kind: 'remove', oldLine: 10001, newLine: null, text: 'old' },
          { kind: 'add', oldLine: null, newLine: 10001, text: 'new' },
          { kind: 'context', oldLine: 10002, newLine: 10002, text: 'end' },
        ],
      })
      assert.equal(sparse.truncated, false)
      diffPayload.oldText = '\ud800'
      diffPayload.newText = '\ud801'
      await assert.rejects(extSend('diff', { path: 'src/a.ts' }), { code: 'request_failed' })
      diffPayload.oldText = '😀\r\n\r\n旧\r\n尾'
      diffPayload.newText = '😀\n\n新😀\n尾\n'
      const mixedText = await extSend('diff', { path: 'src/a.ts' })
      assert.deepEqual(
        mixedText.hunks[0].lines.map((line) => line.text),
        ['😀', '', '旧', '新😀', '尾'],
      )
      const longLine = '\u001b'.repeat(1024 * 1024)
      diffPayload.oldText = longLine + 'a'
      diffPayload.newText = longLine + 'b'
      const escaped = await extSend('diff', { path: 'src/a.ts' })
      assert.equal(escaped.additions, 1)
      assert.equal(escaped.deletions, 1)
      assert.equal(escaped.truncated, true)
      assert.deepEqual(escaped.hunks, [])
      diffPayload.oldText = null
      diffPayload.newText = 'insert\n'.repeat(2_500)
      const inserted = await extSend('diff', { path: 'src/a.ts' })
      assert.equal(inserted.additions, 2500)
      assert.equal(inserted.deletions, 0)
      assert.equal(inserted.hunks[0].lines.length, 2000)
      assert.equal(inserted.hunks[0].oldStart, 0)
      assert.equal(inserted.truncated, true)
      diffPayload.newText = 'small\n' + '界'.repeat(175_000)
      const bounded = await extSend('diff', { path: 'src/a.ts' })
      assert.equal(bounded.additions, 2)
      assert.equal(bounded.truncated, true)
      assert.equal(bounded.hunks[0].newLines, 1)
      diffPayload.newText = 'insert\n'.repeat(20_001)
      assert.deepEqual(await extSend('diff', { path: 'src/a.ts' }), {
        kind: 'too-large',
        path: 'src/a.ts',
        reason: 'diff-too-large',
      })

      diffPayload = {
        path: 'src/a.ts',
        oldText: 'same\n',
        newText: 'same\n',
        binary: false,
        tooLarge: false,
      }
      assert.deepEqual(await extSend('diff', { path: 'src/a.ts' }), {
        kind: 'same',
        path: 'src/a.ts',
      })
      diffPayload = {
        path: 'src/a.bin',
        oldText: null,
        newText: null,
        binary: true,
        tooLarge: false,
      }
      assert.deepEqual(await extSend('diff', { path: 'src/a.bin' }), {
        kind: 'binary',
        path: 'src/a.bin',
      })
      diffPayload = {
        path: 'src/big.ts',
        oldText: null,
        newText: null,
        binary: false,
        tooLarge: true,
        patch: '@@ -1,2 +1,2 @@\n a\n-old\n+new\n',
      }
      const patchDiff = await extSend('diff', { path: 'src/big.ts' })
      assert.equal(patchDiff.kind, 'text')
      assert.equal(patchDiff.partial, true)
      assert.equal(patchDiff.additions, 1)
      assert.equal(patchDiff.deletions, 1)

      // 10. Local open & htmlPreview (loopback-only).
      assert.equal(await extSend('open', { path: 'docs/spec.pdf' }), null)
      assert.deepEqual(openCalls, [path.join(canonicalExt, 'docs', 'spec.pdf')])
      assert.deepEqual(await extSend('htmlPreview', { path: 'page.html' }), {
        url: htmlPreviewUrl,
      })
      await assert.rejects(extSend('htmlPreview', { path: 'src/a.ts' }), blocked)
      htmlPreviewUrl = 'https://evil.example.com/x.html'
      await assert.rejects(extSend('htmlPreview', { path: 'page.html' }), {
        code: 'request_failed',
      })

      // 11. Remote/non-local FilesService blocks localPath upload & local open, never touches local
      //     disk for preview/headTail, allows bytes upload, routes trash delete to the remote host
      //     and returns no-trash when the remote host reports unavailable, and uses remote POSIX
      //     case rules for move/saveCopy.
      const remoteExtCalls = []
      let remoteTrashUnavailable = false
      const remotePosixRoot = '/srv/remote-only-repo'
      const remoteExt = new FilesService(
        {
          workspace: (_id, candidate) => {
            if (candidate !== remotePosixRoot) throw new Error('workspace_mismatch')
            return remotePosixRoot
          },
          project: () => {
            throw new Error('must-not-use-ctx-project')
          },
          emit() {},
          port: {
            async request(method, params) {
              remoteExtCalls.push([method, params])
              if (method === 'files.upload') return
              if (method === 'files.delete') {
                if (!params.permanently && remoteTrashUnavailable) {
                  throw Object.assign(new Error('no trash'), { code: 'unavailable' })
                }
                return
              }
              if (method === 'files.move') {
                return params.paths.map((p) => {
                  const base = p.slice(p.lastIndexOf('/') + 1)
                  return params.folder ? `${params.folder}/${base}` : base
                })
              }
              if (method === 'files.read') {
                return {
                  kind: 'media',
                  path: params.path,
                  grant: {
                    url: 'kettu-media://remote/demo.mp4',
                    kind: 'video',
                    mimeType: 'video/mp4',
                    size: 4096,
                    width: 1280,
                    height: 720,
                  },
                }
              }
              throw new Error(`unexpected remote ext call: ${method}`)
            },
          },
        },
        {
          remote: true,
          allowLocalFileActions: false,
        },
      )
      await assert.rejects(
        remoteExt.handle(1, 1, { project: remotePosixRoot, action: 'open', path: 'docs/spec.pdf' }),
        blocked,
      )
      await assert.rejects(
        remoteExt.handle(1, 2, {
          project: remotePosixRoot,
          action: 'upload',
          folder: 'docs',
          name: 'import.txt',
          localPath: uploadSrc,
        }),
        blocked,
      )
      assert.deepEqual(
        await remoteExt.handle(1, 3, {
          project: remotePosixRoot,
          action: 'upload',
          folder: 'docs',
          name: 'remote.txt',
          dataBase64: Buffer.from('remote-bytes').toString('base64'),
        }),
        { path: 'docs/remote.txt', size: 12 },
      )
      // Remote paired desktop with working trash moves to remote trash directly.
      assert.deepEqual(
        await remoteExt.handle(1, 4, {
          project: remotePosixRoot,
          action: 'delete',
          paths: ['docs/remote.txt'],
          permanently: false,
          confirmed: true,
        }),
        { status: 'done', paths: ['docs/remote.txt'] },
      )
      // Headless remote host returning unavailable yields no-trash without auto-escalating.
      remoteTrashUnavailable = true
      assert.deepEqual(
        await remoteExt.handle(1, 5, {
          project: remotePosixRoot,
          action: 'delete',
          paths: ['docs/remote.txt'],
          permanently: false,
          confirmed: true,
        }),
        { status: 'no-trash', paths: ['docs/remote.txt'] },
      )
      assert.equal(
        remoteExtCalls.filter(([m, p]) => m === 'files.delete' && p.permanently === true).length,
        0,
        'remote no-trash must never auto-escalate to permanent delete',
      )
      // Remote POSIX workspace allows case-differing siblings in batch move even on Windows clients.
      assert.deepEqual(
        await remoteExt.handle(1, 6, {
          project: remotePosixRoot,
          action: 'move',
          paths: ['a/Foo.ts', 'b/foo.ts'],
          folder: 'dest',
        }),
        { paths: ['dest/Foo.ts', 'dest/foo.ts'] },
      )
      // Remote video preview falls back to grant metadata without touching local disk.
      const remoteVideo = await remoteExt.handle(1, 7, {
        project: remotePosixRoot,
        action: 'preview',
        path: 'media/demo.mp4',
      })
      assert.equal(remoteVideo.kind, 'video')
      assert.equal(remoteVideo.width, 1280)
      assert.equal(remoteVideo.height, 720)
      await assert.rejects(
        remoteExt.handle(1, 8, {
          project: remotePosixRoot,
          action: 'revealOutside',
          path: uploadSrc,
        }),
        blocked,
      )
      await assert.rejects(
        remoteExt.handle(1, 9, {
          project: remotePosixRoot,
          action: 'openOutside',
          path: uploadSrc,
        }),
        blocked,
      )
      await remoteExt.close()

      await extService.close()
    } finally {
      await rm(extRoot, { recursive: true, force: true })
      await rm(outsideUpload, { recursive: true, force: true })
    }
  }

  // 12. Native Office (DOCX/XLSX/PPTX), PDF (Flate + encrypted), Audio, Video,
  //     agentFolder / readAgentFile, outside reveal/open, and companion attachmentMeta.
  {
    const { deflateSync } = await import('node:zlib')
    const { default: JSZip } = await import('jszip')
    const excelMod = await import('exceljs')
    // A truncated ZIP and a DOCX without its document part are content errors.
    const truncated = Buffer.from('PK\x03\x04broken')
    await verifyOfficeFailure(FilesService, 'xlsx', truncated)
    await verifyOfficeFailure(FilesService, 'pptx', truncated)
    await verifyOfficeFailure(
      FilesService,
      'docx',
      await new JSZip().generateAsync({ type: 'nodebuffer' }),
    )
    const WorkbookCtor = excelMod.Workbook ?? excelMod.default.Workbook
    const richRoot = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-rich-'))
    const outsideDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-out2-'))
    const agentBrainDir = await mkdtemp(path.join(tmpdir(), 'kettu-live-files-brain-'))
    try {
      const canonicalRich = await realpath(richRoot)
      const canonicalOutside = await realpath(outsideDir)
      const canonicalBrain = await realpath(agentBrainDir)
      await mkdir(path.join(richRoot, 'media'), { recursive: true })
      await mkdir(path.join(richRoot, 'docs'), { recursive: true })

      // Synthetic DOCX
      const docxZip = new JSZip()
      docxZip.file(
        'word/document.xml',
        `<?xml version="1.0" encoding="UTF-8"?>
        <w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
          <w:body>
            <w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>Quarterly Report</w:t></w:r></w:p>
            <w:p><w:r><w:t>Revenue grew 25% year over year.</w:t></w:r></w:p>
            <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Metric</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Value</w:t></w:r></w:p></w:tc></w:tr></w:tbl>
          </w:body>
        </w:document>`,
      )
      const docxBytes = await docxZip.generateAsync({ type: 'nodebuffer' })
      await writeFile(path.join(richRoot, 'docs', 'report.docx'), docxBytes)

      // A different XML namespace prefix needs the full Word reader.
      const alternate = new JSZip()
      alternate.file(
        'word/document.xml',
        `<d:document xmlns:d="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
           <d:body><d:p><d:r><d:t>Alternate prefix</d:t></d:r></d:p></d:body>
         </d:document>`,
      )
      await writeFile(
        path.join(richRoot, 'docs', 'alternate.docx'),
        await alternate.generateAsync({ type: 'nodebuffer' }),
      )

      // Synthetic XLSX
      const wb = new WorkbookCtor()
      const s1 = wb.addWorksheet('Summary')
      s1.addRow(['Region', 'Sales'])
      s1.addRow(['APAC', 1200])
      const s2 = wb.addWorksheet('Details')
      s2.addRow(['Item', 'Count'])
      const xlsxBytes = Buffer.from(await wb.xlsx.writeBuffer())
      await writeFile(path.join(richRoot, 'docs', 'sheet.xlsx'), xlsxBytes)

      // Synthetic PPTX with slide + speaker notes
      const pptxZip = new JSZip()
      pptxZip.file(
        'ppt/slides/slide1.xml',
        `<?xml version="1.0" encoding="UTF-8"?>
        <p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
          <p:cSld><p:spTree>
            <p:sp><p:nvSpPr><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr><p:txBody><a:p><a:r><a:t>Architecture Overview</a:t></a:r></a:p></p:txBody></p:sp>
            <p:sp><p:txBody><a:p><a:r><a:t>Zero UI thread blocking</a:t></a:r></a:p></p:txBody></p:sp>
          </p:spTree></p:cSld>
        </p:sld>`,
      )
      pptxZip.file(
        'ppt/slides/_rels/slide1.xml.rels',
        `<Relationships><Relationship Target="../notesSlides/notesSlide1.xml"/></Relationships>`,
      )
      pptxZip.file(
        'ppt/notesSlides/notesSlide1.xml',
        `<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><p:cSld><p:spTree><p:sp><p:txBody><a:p><a:r><a:t>Remind audience about GPUI frame budget</a:t></a:r></a:p></p:txBody></p:sp></p:spTree></p:cSld></p:notes>`,
      )
      const pptxBytes = await pptxZip.generateAsync({ type: 'nodebuffer' })
      await writeFile(path.join(richRoot, 'docs', 'deck.pptx'), pptxBytes)

      // Synthetic PDF (with FlateDecode text stream) + Encrypted PDF
      const compressedStream = deflateSync(
        Buffer.from('BT /F1 12 Tf (Hello Native PDF) Tj ET', 'latin1'),
      )
      const pdfBytes = Buffer.concat([
        Buffer.from(
          '%PDF-1.7\n1 0 obj << /Type /Pages /Count 2 >> endobj\n2 0 obj << /Title (Design Spec) /Author (Kettu) >> endobj\n3 0 obj << /Filter /FlateDecode /Length ' +
            compressedStream.length +
            ' >>\nstream\n',
          'latin1',
        ),
        compressedStream,
        Buffer.from('\nendstream\nendobj\n%%EOF\n', 'latin1'),
      ])
      await writeFile(path.join(richRoot, 'docs', 'spec.pdf'), pdfBytes)
      const encPdfBytes = Buffer.from(
        '%PDF-1.7\n1 0 obj << /Type /Pages /Count 3 /Title (Hidden) /Author (Hidden) >> endobj\n' +
          '<<>>stream\nBT (Hidden text) Tj ET\nendstream\n2 0 obj << /Encrypt 5 0 R >> endobj\n%%EOF\n',
        'latin1',
      )
      await writeFile(path.join(richRoot, 'docs', 'locked.pdf'), encPdfBytes)
      const textPdf = Buffer.from(
        '%PDF-1.7\n<< /Title (Bearer ' +
          secretToken +
          ') /Author () /Author <feff0041> >>\n' +
          '<< /Subtype /Image >>stream\nBT (Skip image) Tj ET\nendstream\n' +
          '<<>>stream\nBT [(Bearer) -180 (' +
          secretToken +
          ')] TJ ET\n' +
          'BT <feff0041202e0042> Tj ET\n' +
          'BT (left \t \nright   kept) Tj ET\nendstream\n' +
          '<<>>stream\n' +
          'BT (row) Tj ET\n'.repeat(130) +
          'endstream\n<<>>stream\nBT (a' +
          ' '.repeat(8192) +
          'b) Tj ET\n' +
          'endstream\n%%EOF\n',
        'latin1',
      )
      await writeFile(path.join(richRoot, 'docs', 'text.pdf'), textPdf)
      const longPage = '<<>>stream\nBT <feff' + 'd83edd8a'.repeat(4001) + '> Tj ET\nendstream\n'
      await writeFile(path.join(richRoot, 'docs', 'long.pdf'), '%PDF-1.7\n' + longPage.repeat(20))

      // Synthetic WAV audio (44-byte header + 160 bytes PCM)
      const wavBytes = Buffer.alloc(44 + 160)
      wavBytes.write('RIFF', 0, 'ascii')
      wavBytes.writeUInt32LE(36 + 160, 4)
      wavBytes.write('WAVEfmt ', 8, 'ascii')
      wavBytes.writeUInt32LE(16, 16)
      wavBytes.writeUInt16LE(1, 20)
      wavBytes.writeUInt16LE(1, 22)
      wavBytes.writeUInt32LE(8000, 24)
      wavBytes.writeUInt32LE(16000, 28)
      wavBytes.writeUInt16LE(2, 32)
      wavBytes.writeUInt16LE(16, 34)
      wavBytes.write('data', 36, 'ascii')
      wavBytes.writeUInt32LE(160, 40)
      await writeFile(path.join(richRoot, 'media', 'clip.wav'), wavBytes)

      // Synthetic MP4 video with ftyp + moov (mvhd + trak/tkhd + stsd avc1)
      const box = (type, payload) => {
        const hdr = Buffer.alloc(8)
        hdr.writeUInt32BE(8 + payload.length, 0)
        hdr.write(type, 4, 'latin1')
        return Buffer.concat([hdr, payload])
      }
      const mvhdBody = Buffer.alloc(24)
      mvhdBody.writeUInt32BE(1000, 12) // timescale = 1000
      mvhdBody.writeUInt32BE(4500, 16) // duration = 4500ms
      const tkhdBody = Buffer.alloc(84)
      tkhdBody.writeUInt32BE(1920 << 16, 76)
      tkhdBody.writeUInt32BE(1080 << 16, 80)
      const stsdBody = Buffer.alloc(16)
      stsdBody.write('avc1', 12, 'latin1')
      const moov = box(
        'moov',
        Buffer.concat([
          box('mvhd', mvhdBody),
          box('trak', Buffer.concat([box('tkhd', tkhdBody), box('stsd', stsdBody)])),
        ]),
      )
      const mp4Bytes = Buffer.concat([box('ftyp', Buffer.from('isom\0\0\0\0', 'latin1')), moov])
      await writeFile(path.join(richRoot, 'media', 'demo.mp4'), mp4Bytes)

      // Outside file & agent brain file
      const outsideNote = path.join(canonicalOutside, 'notes.md')
      const outsideSecret = path.join(canonicalOutside, '.env')
      await writeFile(outsideNote, '# Outside Note\n')
      await writeFile(outsideSecret, 'SECRET=1\n')
      const agentPlan = path.join(canonicalBrain, 'plan.md')
      await writeFile(agentPlan, '# Plan\n- Step 1\n')

      const richRevealCalls = []
      const richOpenCalls = []
      const richStats = async (rel) => {
        const full = path.join(richRoot, ...rel.split('/'))
        const st = await stat(full)
        return { size: st.size, mtimeMs: st.mtimeMs }
      }
      const richService = new FilesService(
        {
          workspace: (_id, candidate) => {
            if (candidate !== richRoot) throw new Error('workspace_mismatch')
            return richRoot
          },
          session: () => 'sess-rich',
          project: () => {
            throw new Error('must-not-use-ctx-project')
          },
          emit() {},
          port: {
            async request(method, params) {
              if (method === 'files.read') {
                const map = {
                  'docs/report.docx': {
                    kind: 'document',
                    mimeType:
                      'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
                  },
                  'docs/alternate.docx': {
                    kind: 'document',
                    mimeType:
                      'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
                  },
                  'docs/sheet.xlsx': {
                    kind: 'document',
                    mimeType: 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet',
                  },
                  'docs/deck.pptx': {
                    kind: 'document',
                    mimeType:
                      'application/vnd.openxmlformats-officedocument.presentationml.presentation',
                  },
                  'docs/spec.pdf': { kind: 'document', mimeType: 'application/pdf' },
                  'docs/locked.pdf': { kind: 'document', mimeType: 'application/pdf' },
                  'docs/text.pdf': { kind: 'document', mimeType: 'application/pdf' },
                  'docs/long.pdf': { kind: 'document', mimeType: 'application/pdf' },
                  'media/clip.wav': { kind: 'audio', mimeType: 'audio/wav' },
                  'media/demo.mp4': { kind: 'video', mimeType: 'video/mp4' },
                }
                const info = map[params.path]
                const st = await richStats(params.path)
                return {
                  kind: 'media',
                  path: params.path,
                  grant: {
                    url: `kettu-media://aaaaaaaaaaaaaaaaaaaaaaaaaa/${path.basename(params.path)}`,
                    kind: info.kind,
                    mimeType: info.mimeType,
                    size: st.size,
                    mtimeMs: st.mtimeMs,
                  },
                }
              }
              if (method === 'files.agentFolder') {
                assert.equal(params.sessionId, 'sess-rich')
                return canonicalBrain
              }
              if (method === 'files.readAgentFile') {
                assert.equal(params.sessionId, 'sess-rich')
                if (params.path === agentPlan) {
                  return {
                    kind: 'text',
                    path: agentPlan,
                    size: 16,
                    text: '# Plan\n- Step 1\n',
                    version: 'a'.repeat(64),
                    editable: true,
                  }
                }
                return {
                  kind: 'media',
                  path: params.path,
                  grant: {
                    url: 'kettu-media://aaaaaaaaaaaaaaaaaaaaaaaaaa/x.png',
                    kind: 'image',
                    mimeType: 'image/png',
                    size: 10,
                  },
                }
              }
              if (method === 'files.statOutside') {
                if (params.path === outsideNote) return { kind: 'file', path: outsideNote }
                if (params.path === outsideSecret) return { kind: 'file', path: outsideSecret }
                if (params.path === canonicalOutside)
                  return { kind: 'folder', path: canonicalOutside }
                return null
              }
              if (method === 'media.open') {
                assert.equal(params.sessionId, 'sess-rich')
                if (params.path === 'media/clip.wav') {
                  const st = await richStats('media/clip.wav')
                  return {
                    kind: 'granted',
                    grant: {
                      url: 'kettu-media://aaaaaaaaaaaaaaaaaaaaaaaaaa/clip.wav',
                      kind: 'audio',
                      mimeType: 'audio/wav',
                      size: st.size,
                      mtimeMs: st.mtimeMs,
                    },
                  }
                }
                if (params.path === 'media/demo.mp4') {
                  const st = await richStats('media/demo.mp4')
                  return {
                    kind: 'granted',
                    grant: {
                      url: 'kettu-media://aaaaaaaaaaaaaaaaaaaaaaaaaa/demo.mp4',
                      kind: 'video',
                      mimeType: 'video/mp4',
                      size: st.size,
                      mtimeMs: st.mtimeMs,
                    },
                  }
                }
                if (params.path === '/etc/forbidden.png') return { kind: 'forbidden' }
                if (params.path === 'docs/missing.png') return { kind: 'not_found' }
                return { kind: 'not_media' }
              }
              if (method === 'attachments.read') {
                const payload = Buffer.from('attachment hello', 'utf8')
                return {
                  mimeType: 'text/plain',
                  bytes: payload.buffer.slice(
                    payload.byteOffset,
                    payload.byteOffset + payload.byteLength,
                  ),
                }
              }
              if (method === 'attachments.update') {
                return {
                  id: params.id,
                  type: 'image',
                  name: 'shot.png',
                  mimeType: 'image/png',
                  size: TINY_PNG.length,
                  thumb: params.thumb,
                  sent: null,
                }
              }
              if (method === 'attachments.held') {
                return params.ids.filter((id) => id === 'att-live-1')
              }
              throw new Error(`unexpected rich port call: ${method}`)
            },
          },
        },
        {
          allowLocalFileActions: true,
          revealPath: async (target, isDir) => {
            richRevealCalls.push([target, isDir])
            return true
          },
          openPath: async (target) => {
            richOpenCalls.push(target)
            return true
          },
        },
      )
      let richTok = 1
      const richSend = (action, extra = {}) =>
        richService.handle(1, richTok++, { project: richRoot, action, ...extra })

      const docxPrev = await richSend('preview', { path: 'docs/report.docx' })
      assert.equal(docxPrev.kind, 'office')
      assert.equal(docxPrev.format, 'docx')
      assert.equal(docxPrev.headings, 1)
      assert.equal(docxPrev.blocks[0].text, 'Quarterly Report')
      assert.equal(docxPrev.tables[0][0][0], 'Metric')

      const alternatePrev = await richSend('preview', { path: 'docs/alternate.docx' })
      assert.deepEqual(alternatePrev.blocks, [{ heading: 0, text: 'Alternate prefix' }])

      const xlsxPrev = await richSend('preview', { path: 'docs/sheet.xlsx' })
      assert.equal(xlsxPrev.kind, 'office')
      assert.equal(xlsxPrev.format, 'xlsx')
      assert.equal(xlsxPrev.sheets.length, 2)
      assert.equal(xlsxPrev.sheets[0].name, 'Summary')
      assert.deepEqual(xlsxPrev.sheets[0].rows[1], ['APAC', '1200'])

      const pptxPrev = await richSend('preview', { path: 'docs/deck.pptx' })
      assert.equal(pptxPrev.kind, 'office')
      assert.equal(pptxPrev.format, 'pptx')
      assert.equal(pptxPrev.slides[0].title, 'Architecture Overview')
      assert.equal(pptxPrev.slides[0].blocks[0], 'Zero UI thread blocking')
      assert.match(pptxPrev.slides[0].notes, /GPUI frame budget/)

      const pdfPrev = await richSend('preview', { path: 'docs/spec.pdf' })
      assert.equal(pdfPrev.kind, 'pdf')
      assert.equal(pdfPrev.version, '1.7')
      assert.equal(pdfPrev.title, 'Design Spec')
      assert.equal(pdfPrev.author, 'Kettu')
      assert.equal(pdfPrev.pageCount, 2)
      assert.equal(pdfPrev.encrypted, false)
      assert.match(pdfPrev.pages[0].text, /Hello Native PDF/)

      const lockedPdf = await richSend('preview', { path: 'docs/locked.pdf' })
      assert.equal(lockedPdf.kind, 'pdf')
      assert.equal(lockedPdf.encrypted, true)
      assert.equal(lockedPdf.title, null)
      assert.equal(lockedPdf.author, null)
      assert.equal(lockedPdf.pages.length, 0)

      const extracted = await richSend('preview', { path: 'docs/text.pdf' })
      assert.equal(extracted.title, 'Bearer <redacted>')
      assert.equal(extracted.author, 'A')
      assert.deepEqual(extracted.pages, [
        { number: 1, text: 'Bearer <redacted>\nAB\nleft\nright   kept' },
        { number: 2, text: Array(130).fill('row').join('\n') },
        { number: 3, text: 'a' + ' '.repeat(3999) + '…' },
      ])
      assert(!JSON.stringify(extracted).includes(secretToken))
      const long = await richSend('preview', { path: 'docs/long.pdf' })
      assert.equal(long.truncated, true)
      const clipped = '🦊'.repeat(4000) + '…'
      assert.equal(long.pages[0].text, clipped)
      assert.equal(long.pages.length, Math.floor((200 * 1024) / (Buffer.byteLength(clipped) + 16)))

      const audioPrev = await richSend('preview', { path: 'media/clip.wav' })
      assert.equal(audioPrev.kind, 'audio')
      assert.equal(audioPrev.mimeType, 'audio/wav')
      assert.equal(Buffer.from(audioPrev.data, 'base64').length, wavBytes.length)

      const videoPrev = await richSend('preview', { path: 'media/demo.mp4' })
      assert.equal(videoPrev.kind, 'video')
      assert.equal(videoPrev.container, 'MP4')
      assert.equal(videoPrev.width, 1920)
      assert.equal(videoPrev.height, 1080)
      assert.equal(videoPrev.durationMs, 4500)
      assert.equal(videoPrev.videoCodec, 'H.264')

      // agentFolder & readAgentFile (strictly read-only, rejects media)
      assert.deepEqual(await richSend('agentFolder'), { folder: canonicalBrain })
      const agentRead = await richSend('readAgentFile', { path: agentPlan })
      assert.equal(agentRead.kind, 'text')
      assert.equal(agentRead.version, null, 'agent file must always stay read-only')
      assert.match(agentRead.text, /Step 1/)
      await assert.rejects(
        richSend('readAgentFile', { path: path.join(canonicalBrain, 'pic.png') }),
        blocked,
      )

      // revealOutside & openOutside (blocks sensitive outside files)
      assert.equal(await richSend('revealOutside', { path: outsideNote }), null)
      assert.equal(await richSend('revealOutside', { path: canonicalOutside }), null)
      assert.deepEqual(richRevealCalls, [
        [outsideNote, false],
        [canonicalOutside, true],
      ])
      assert.equal(await richSend('openOutside', { path: outsideNote }), null)
      assert.deepEqual(richOpenCalls, [outsideNote])
      await assert.rejects(richSend('openOutside', { path: outsideSecret }), blocked)
      await assert.rejects(richSend('openOutside', { path: canonicalOutside }), blocked)

      // attachmentMeta for local project file and verified outside file
      const attLocal = await richSend('attachmentMeta', { path: 'docs/spec.pdf' })
      assert.equal(attLocal.path, 'docs/spec.pdf')
      assert.equal(attLocal.absolutePath, path.join(canonicalRich, 'docs', 'spec.pdf'))
      assert.equal(attLocal.mimeType, 'application/pdf')
      assert.equal(attLocal.embedMode, 'inline-media')
      assert.equal(attLocal.withinLimit, true)

      const movie = path.join(canonicalRich, 'media', 'long.mp4')
      await writeFile(movie, '')
      await truncate(movie, 32 * 1024 * 1024)
      const movieMeta = await richSend('attachmentMeta', { path: 'media/long.mp4' })
      assert.equal(movieMeta.withinLimit, true)
      assert.equal(movieMeta.embedMode, 'link')
      assert.equal(movieMeta.mimeType, 'video/mp4')

      const attOutside = await richSend('attachmentMeta', { path: outsideNote, outside: true })
      assert.equal(attOutside.path, outsideNote)
      assert.equal(attOutside.mimeType, 'text/markdown')
      assert.equal(attOutside.embedMode, 'inline-text')
      await assert.rejects(
        richSend('attachmentMeta', { path: outsideSecret, outside: true }),
        blocked,
      )

      // media.open real grant + preview + forbidden/not_found/not_media handling
      const openedAudio = await richSend('mediaOpen', { path: 'media/clip.wav' })
      assert.equal(openedAudio.status, 'granted')
      assert.equal(openedAudio.grant.kind, 'audio')
      assert.equal(openedAudio.preview.kind, 'audio')
      const openedVideo = await richSend('mediaOpen', { path: 'media/demo.mp4' })
      assert.equal(openedVideo.status, 'granted')
      assert.equal(openedVideo.preview.kind, 'video')
      assert.equal(openedVideo.preview.width, 1920)
      assert.deepEqual(await richSend('mediaOpen', { path: '/etc/forbidden.png' }), {
        status: 'forbidden',
      })
      assert.deepEqual(await richSend('mediaOpen', { path: 'docs/missing.png' }), {
        status: 'not_found',
      })
      assert.deepEqual(await richSend('mediaOpen', { path: 'docs/spec.pdf' }), {
        status: 'not_media',
      })

      // attachmentRead / attachmentUpdate / attachmentHeld proxied through FilesService
      const attRead = await richSend('attachmentRead', { id: 'att-live-1' })
      assert.equal(attRead.kind, 'text')
      assert.equal(attRead.text, 'attachment hello')
      const thumb = `data:image/png;base64,${TINY_PNG.toString('base64')}`
      const attUpd = await richSend('attachmentUpdate', { id: 'att-live-1', thumb })
      assert.equal(attUpd.thumb, thumb)
      assert.deepEqual(await richSend('attachmentHeld', { ids: ['att-live-1', 'att-expired'] }), {
        ids: ['att-live-1'],
      })

      await richService.close()
    } finally {
      await rm(richRoot, { recursive: true, force: true })
      await rm(outsideDir, { recursive: true, force: true })
      await rm(agentBrainDir, { recursive: true, force: true })
    }
  }

  // 12. Multi-root workspace resolution, authorized secondary root operations, secondary watch
  // forwarding, and per-file Git history (with rename tracking & remote safety).
  {
    const remoteHostPrefix = 'kettu-host:0123456789abcdef0123456789abcdef:'
    const primaryRoot = `${remoteHostPrefix}/srv/alpha/api`
    const secondaryRoot = `${remoteHostPrefix}/srv/beta/api`
    const missingRoot = `${remoteHostPrefix}/srv/gamma/missing`
    const foreignRoot = `${remoteHostPrefix}/srv/other/secret`
    const multiEvents = []
    const multiCalls = []
    const multiService = new FilesService(
      {
        workspace(rowId, requestedPath) {
          assert.equal(rowId, 1)
          assert.equal(requestedPath, primaryRoot)
          return primaryRoot
        },
        emit(rowId, data) {
          multiEvents.push({ rowId, data })
        },
        port: {
          async request(method, params) {
            multiCalls.push([method, params])
            if (method === 'projects.list') {
              return [
                {
                  path: primaryRoot,
                  name: 'api',
                  missing: false,
                  folders: [primaryRoot, secondaryRoot, missingRoot],
                  missingFolders: [missingRoot],
                },
              ]
            }
            if (method === 'files.watch' || method === 'files.unwatch') return null
            if (method === 'files.list') {
              return {
                paths: params.projectPath === secondaryRoot ? ['lib/extra.ts'] : ['src/main.ts'],
                folders: params.projectPath === secondaryRoot ? ['lib'] : ['src'],
                ignored: [],
                ignoredFolders: [],
                externalSymlinks: [],
                truncated: false,
              }
            }
            if (method === 'files.read') {
              return {
                kind: 'text',
                path: params.path,
                size: 16,
                text: `from:${params.projectPath}`,
                version: 'a'.repeat(64),
                editable: true,
              }
            }
            if (method === 'git.graph') {
              if (params.projectPath === secondaryRoot) {
                throw Object.assign(new Error('not a repo'), { code: 'not_a_repo' })
              }
              return {
                commits: [
                  { oid: '1111111111111111111111111111111111111111' },
                  { oid: '2222222222222222222222222222222222222222' },
                  { oid: '3333333333333333333333333333333333333333' },
                ],
                hasMore: false,
              }
            }
            if (method === 'git.commit') {
              if (params.oid.startsWith('1111')) {
                return {
                  oid: params.oid,
                  subject: 'Rename entry to main.ts',
                  authorName: 'Alice',
                  authoredAt: 1700000300000,
                  files: [
                    {
                      path: 'src/main.ts',
                      oldPath: 'src/index.ts',
                      status: 'renamed',
                      insertions: 4,
                      deletions: 1,
                    },
                  ],
                }
              }
              if (params.oid.startsWith('2222')) {
                return {
                  oid: params.oid,
                  subject: 'Unrelated docs tweak',
                  authorName: 'Bob',
                  authoredAt: 1700000200000,
                  files: [{ path: 'README.md', status: 'modified', insertions: 2, deletions: 0 }],
                }
              }
              return {
                oid: params.oid,
                subject: 'Initial index.ts',
                authorName: 'Alice',
                authoredAt: 1700000100000,
                files: [{ path: 'src/index.ts', status: 'added', insertions: 20, deletions: 0 }],
              }
            }
            throw new Error(`unexpected multi-root call: ${method}`)
          },
        },
      },
      { remote: true, allowLocalFileActions: false },
    )
    let mTok = 0
    const mSend = (action, extra = {}) =>
      multiService.handle(1, ++mTok, { project: primaryRoot, action, ...extra })

    // Resolve roots with disambiguating parent hints and missing folder filtered out.
    const rootsRes = await mSend('roots')
    assert.deepEqual(rootsRes.roots, [
      { path: primaryRoot, name: 'api', hint: 'alpha', label: 'alpha/api', isPrimary: true },
      { path: secondaryRoot, name: 'api', hint: 'beta', label: 'beta/api', isPrimary: false },
    ])

    // List and read against authorized secondary root work and keep primary watch intact.
    await mSend('list')
    const secList = await mSend('list', { root: secondaryRoot })
    assert.deepEqual(secList.paths, ['lib/extra.ts'])
    const secRead = await mSend('read', { path: 'lib/extra.ts', root: secondaryRoot })
    assert.equal(secRead.kind, 'text')
    assert.equal(secRead.text, `from:${secondaryRoot}`)

    // Unauthorized foreign root is rejected with operation_restricted.
    await assert.rejects(mSend('list', { root: foreignRoot }), blocked)
    await assert.rejects(mSend('read', { path: 'x.ts', root: missingRoot }), blocked)

    // Secondary root files.changed forwards with primary project and secondary root tag.
    multiService.receive({ type: 'files.changed', projectPath: secondaryRoot })
    assert.deepEqual(multiEvents, [
      { rowId: 1, data: { event: 'changed', project: primaryRoot, root: secondaryRoot } },
    ])

    // Per-file Git history follows renames across commits and ignores unrelated commits.
    const hist = await mSend('fileHistory', { path: 'src/main.ts', limit: 10 })
    assert.equal(hist.isRepo, true)
    assert.equal(hist.commits.length, 2)
    assert.equal(hist.commits[0].shortOid, '1111111')
    assert.equal(hist.commits[0].status, 'renamed')
    assert.equal(hist.commits[0].oldPath, 'src/index.ts')
    assert.equal(hist.commits[1].shortOid, '3333333')
    assert.equal(hist.commits[1].path, 'src/index.ts')
    assert.equal(hist.commits[1].status, 'added')

    // Non-repo root returns empty history gracefully without throwing.
    const nonRepoHist = await mSend('fileHistory', {
      path: 'lib/extra.ts',
      root: secondaryRoot,
    })
    assert.deepEqual(nonRepoHist, { commits: [], nextSkip: 0, hasMore: false, isRepo: false })

    // Sensitive file history is blocked.
    await assert.rejects(mSend('fileHistory', { path: '.env' }), blocked)

    await multiService.close()
  }

  // 13. Remote media preview & mediaOpen via `media.read` bytes pipeline (zero local disk access,
  // never calls main-only `media.open` on remote workspaces), including multi-chunk assembly,
  // video head+tail probing, 4-part/3-part version verification, outside-project mediaOpen, and
  // secondary-root routing.
  {
    const remoteRoot = 'kettu-host:0123456789abcdef0123456789abcdef:/srv/remote-media'
    const remoteSecondaryRoot = 'kettu-host:0123456789abcdef0123456789abcdef:/srv/remote-assets'
    const makeWav = (pcmBytes) => {
      const wav = Buffer.alloc(44 + pcmBytes)
      wav.write('RIFF', 0, 'ascii')
      wav.writeUInt32LE(36 + pcmBytes, 4)
      wav.write('WAVEfmt ', 8, 'ascii')
      wav.writeUInt32LE(16, 16)
      wav.writeUInt16LE(1, 20)
      wav.writeUInt16LE(1, 22)
      wav.writeUInt32LE(8000, 24)
      wav.writeUInt32LE(16000, 28)
      wav.writeUInt16LE(2, 32)
      wav.writeUInt16LE(16, 34)
      wav.write('data', 36, 'ascii')
      wav.writeUInt32LE(pcmBytes, 40)
      return wav
    }
    const remoteWav = makeWav(80)
    // >1 MiB WAV to exercise multi-chunk `media.read` assembly.
    const remoteBigWav = makeWav(1024 * 1024 + 256)

    // Synthetic MP4 > 512 KiB with `ftyp` at head and `moov` at tail to exercise head+tail probing.
    const mp4Box = (type, payload) => {
      const hdr = Buffer.alloc(8)
      hdr.writeUInt32BE(8 + payload.length, 0)
      hdr.write(type, 4, 'latin1')
      return Buffer.concat([hdr, payload])
    }
    const rMvhd = Buffer.alloc(24)
    rMvhd.writeUInt32BE(1000, 12)
    rMvhd.writeUInt32BE(6200, 16)
    const rTkhd = Buffer.alloc(84)
    rTkhd.writeUInt32BE(1280 << 16, 76)
    rTkhd.writeUInt32BE(720 << 16, 80)
    const rStsd = Buffer.alloc(16)
    rStsd.write('avc1', 12, 'latin1')
    const remoteMp4 = Buffer.concat([
      mp4Box('ftyp', Buffer.from('isom\0\0\0\0', 'latin1')),
      mp4Box('mdat', Buffer.alloc(600 * 1024)),
      mp4Box(
        'moov',
        Buffer.concat([
          mp4Box('mvhd', rMvhd),
          mp4Box('trak', Buffer.concat([mp4Box('tkhd', rTkhd), mp4Box('stsd', rStsd)])),
        ]),
      ),
    ])

    const remotePdf = Buffer.from(
      '%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n' +
        '2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n' +
        '3 0 obj << /Type /Page /Parent 2 0 R /Contents 4 0 R >> endobj\n' +
        '4 0 obj << /Length 28 >> stream\nBT (Remote PDF OK) Tj ET\nendstream endobj\n%%EOF\n',
      'latin1',
    )

    const { default: JSZip } = await import('jszip')
    const remoteDocxZip = new JSZip()
    remoteDocxZip.file(
      'word/document.xml',
      '<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>Remote DOCX Body</w:t></w:r></w:p></w:body></w:document>',
    )
    const remoteDocx = await remoteDocxZip.generateAsync({ type: 'nodebuffer' })

    const headHashOf = (bytes) =>
      createHash('sha256')
        .update(bytes.subarray(0, Math.min(bytes.length, 64 * 1024)))
        .digest('hex')
        .slice(0, 16)
    const grantVersionOf = (bytes, mtime = 1700000000000) =>
      `${bytes.length}:${mtime}:${mtime}:${headHashOf(bytes)}`

    const remoteFiles = new Map([
      [`${remoteRoot}\0img/logo.png`, { kind: 'image', mimeType: 'image/png', bytes: TINY_PNG }],
      [
        `${remoteRoot}\0img/subms.png`,
        {
          kind: 'image',
          mimeType: 'image/png',
          bytes: TINY_PNG,
          // Simulate remote-host/server.ts 3-part fallback version when fstat mtimeMs differs by <1ms.
          mediaReadVersion: `${TINY_PNG.length}:1700000000000.2:1700000000000`,
          mediaReadMtime: 1700000000000.2,
        },
      ],
      [
        `${remoteRoot}\0img/tampered.png`,
        {
          kind: 'image',
          mimeType: 'image/png',
          bytes: TINY_PNG,
          // Serve different valid PNG bytes than grant.version's headHash expects.
          mediaReadBytes: pngWithDimensions(2, 2),
          mediaReadVersion: `${TINY_PNG.length}:1700000000000.2:1700000000000`,
        },
      ],
      [`${remoteRoot}\0audio/beep.wav`, { kind: 'audio', mimeType: 'audio/wav', bytes: remoteWav }],
      [
        `${remoteRoot}\0audio/long.wav`,
        { kind: 'audio', mimeType: 'audio/wav', bytes: remoteBigWav },
      ],
      [
        `${remoteRoot}\0audio/mutating.wav`,
        { kind: 'audio', mimeType: 'audio/wav', bytes: remoteBigWav, mutateSecondChunk: true },
      ],
      [`${remoteRoot}\0video/demo.mp4`, { kind: 'video', mimeType: 'video/mp4', bytes: remoteMp4 }],
      [
        `${remoteRoot}\0docs/remote.pdf`,
        { kind: 'document', mimeType: 'application/pdf', bytes: remotePdf },
      ],
      [
        `${remoteRoot}\0docs/remote.docx`,
        {
          kind: 'document',
          mimeType: 'application/vnd.openxmlformats-officedocument.wordprocessingml.document',
          bytes: remoteDocx,
        },
      ],
      [
        `${remoteRoot}\0/tmp/remote-shot.png`,
        { kind: 'image', mimeType: 'image/png', bytes: TINY_PNG, requireSession: true },
      ],
      [
        `${remoteSecondaryRoot}\0icons/badge.png`,
        { kind: 'image', mimeType: 'image/png', bytes: TINY_PNG },
      ],
    ])
    const remoteCalls = []
    const remoteMediaService = new FilesService(
      {
        workspace(rowId, requestedPath) {
          assert.equal(rowId, 1)
          assert.equal(requestedPath, remoteRoot)
          return remoteRoot
        },
        session(rowId) {
          assert.equal(rowId, 1)
          return 'sess-remote-1'
        },
        emit() {},
        port: {
          async request(method, params) {
            remoteCalls.push([method, params])
            if (method === 'media.open') {
              throw new Error('remote workspace must never call main-only media.open')
            }
            if (method === 'projects.list') {
              return [
                {
                  path: remoteRoot,
                  name: 'remote-media',
                  folders: [remoteRoot, remoteSecondaryRoot],
                  missing: false,
                  lastOpenedAt: 1,
                },
              ]
            }
            if (method === 'files.read') {
              const entry = remoteFiles.get(`${params.projectPath}\0${params.path}`)
              assert(entry, `missing fixture ${params.projectPath} :: ${params.path}`)
              return {
                kind: 'media',
                path: params.path,
                grant: {
                  url: '',
                  kind: entry.kind,
                  mimeType: entry.mimeType,
                  size: entry.bytes.length,
                  mtimeMs: 1700000000000,
                  version: grantVersionOf(entry.bytes),
                },
              }
            }
            if (method === 'media.read') {
              if (params.path === '/etc/secret.png') return { kind: 'forbidden' }
              const entry = remoteFiles.get(`${params.projectPath}\0${params.path}`)
              if (!entry) return { kind: 'not_found' }
              if (entry.requireSession && params.sessionId !== 'sess-remote-1') {
                return { kind: 'forbidden' }
              }
              const sourceBytes = entry.mediaReadBytes ?? entry.bytes
              const offset = params.offset ?? 0
              const length = params.length ?? sourceBytes.length - offset
              const slice = sourceBytes.subarray(offset, offset + length)
              const ab = slice.buffer.slice(slice.byteOffset, slice.byteOffset + slice.byteLength)
              const version =
                entry.mutateSecondChunk && offset > 0
                  ? grantVersionOf(sourceBytes, 1700000009999)
                  : (entry.mediaReadVersion ?? grantVersionOf(sourceBytes))
              return {
                kind: 'granted',
                media: {
                  name: path.basename(params.path),
                  kind: entry.kind,
                  mimeType: entry.mimeType,
                  size: entry.bytes.length,
                  mtimeMs: entry.mediaReadMtime ?? 1700000000000,
                  version,
                },
                offset,
                length: slice.length,
                bytes: ab,
              }
            }
            throw new Error(`unexpected remote media call: ${method}`)
          },
        },
      },
      // Exact option shape passed by live-services.ts for remote workspaces.
      { readBytes: async () => ({ kind: 'unavailable' }) },
    )
    let rmTok = 0
    const rmSend = (action, extra = {}) =>
      remoteMediaService.handle(1, ++rmTok, { project: remoteRoot, action, ...extra })

    const part = (path, offset = 0, stream = null) => rmSend('viewerPart', { path, offset, stream })
    await assert.rejects(part('img/logo.png'))
    const first = await part('audio/long.wav')
    assert.equal(first.mimeType, 'audio/wav')
    assert.equal(first.size, remoteBigWav.length)
    assert.equal(first.end, 512 * 1024)
    await assert.rejects(part('audio/beep.wav', first.end, first.stream))
    await assert.rejects(part('audio/long.wav', first.end, 'stale'))
    await assert.rejects(part('audio/long.wav', first.end + 1, first.stream))
    let last = first
    const chunks = [Buffer.from(first.data, 'base64')]
    while (last.end < last.size) {
      last = await part('audio/long.wav', last.end, first.stream)
      chunks.push(Buffer.from(last.data, 'base64'))
    }
    assert.deepEqual(Buffer.concat(chunks), remoteBigWav)
    await assert.rejects(part('audio/long.wav', last.end, first.stream))
    remoteCalls.length = 0
    const rImg = await rmSend('preview', { path: 'img/logo.png' })
    assert.equal(rImg.kind, 'image')
    assert.equal(rImg.mimeType, 'image/png')
    assert.equal(Buffer.from(rImg.data, 'base64').length, TINY_PNG.length)

    // 3-part fallback version within 1ms mtime tolerance still passes cryptographic headHash check.
    const rSubMs = await rmSend('preview', { path: 'img/subms.png' })
    assert.equal(rSubMs.kind, 'image')
    // Tampered bytes with 3-part fallback version must fail fingerprint verification safely.
    const rTampered = await rmSend('preview', { path: 'img/tampered.png' })
    assert.equal(rTampered.kind, 'media')
    assert.equal(rTampered.reason, 'unsupported')

    const rAudio = await rmSend('preview', { path: 'audio/beep.wav' })
    assert.equal(rAudio.kind, 'audio')
    assert.equal(rAudio.mimeType, 'audio/wav')

    // Multi-chunk (>1 MiB) audio assembly succeeds across 2 `media.read` calls.
    const rBigAudio = await rmSend('preview', { path: 'audio/long.wav' })
    assert.equal(rBigAudio.kind, 'audio')
    assert.equal(rBigAudio.size, remoteBigWav.length)
    assert.equal(Buffer.from(rBigAudio.data, 'base64').length, remoteBigWav.length)

    // Mid-stream version mutation across chunks aborts cleanly.
    const rMutating = await rmSend('preview', { path: 'audio/mutating.wav' })
    assert.equal(rMutating.kind, 'media')
    assert.equal(rMutating.reason, 'unsupported')

    // Video head+tail remote probing parses resolution and duration from tail `moov`.
    const rVideo = await rmSend('preview', { path: 'video/demo.mp4' })
    assert.equal(rVideo.kind, 'video')
    assert.equal(rVideo.width, 1280)
    assert.equal(rVideo.height, 720)
    assert.equal(rVideo.durationMs, 6200)

    const rPdf = await rmSend('preview', { path: 'docs/remote.pdf' })
    assert.equal(rPdf.kind, 'pdf')
    assert.match(rPdf.pages[0].text, /Remote PDF OK/)

    const rDocx = await rmSend('preview', { path: 'docs/remote.docx' })
    assert.equal(rDocx.kind, 'office')
    assert.equal(rDocx.format, 'docx')
    assert.equal(rDocx.blocks[0].text, 'Remote DOCX Body')

    // Secondary-root remote media routes `projectPath` to the authorized secondary root.
    const rSecondary = await rmSend('preview', {
      path: 'icons/badge.png',
      root: remoteSecondaryRoot,
    })
    assert.equal(rSecondary.kind, 'image')
    assert(
      remoteCalls.some(
        ([m, p]) =>
          m === 'media.read' &&
          p.projectPath === remoteSecondaryRoot &&
          p.path === 'icons/badge.png',
      ),
      'secondary root remote media must query media.read with secondary projectPath',
    )

    const rOpenImg = await rmSend('mediaOpen', { path: 'img/logo.png' })
    assert.equal(rOpenImg.status, 'granted')
    assert.equal(rOpenImg.preview.kind, 'image')

    // Outside-project remote media authorized by sessionId via `media.read` probe + download.
    const rOpenOutside = await rmSend('mediaOpen', { path: '/tmp/remote-shot.png' })
    assert.equal(rOpenOutside.status, 'granted')
    assert.equal(rOpenOutside.preview.kind, 'image')
    assert(
      remoteCalls.some(
        ([m, p]) =>
          m === 'media.read' &&
          p.path === '/tmp/remote-shot.png' &&
          p.sessionId === 'sess-remote-1' &&
          p.length === 0,
      ),
      'remote outside mediaOpen must probe via media.read with sessionId and length 0',
    )

    const rOpenPdf = await rmSend('mediaOpen', { path: 'docs/remote.pdf' })
    assert.equal(rOpenPdf.status, 'granted')
    assert.equal(rOpenPdf.preview.kind, 'pdf')

    assert.deepEqual(await rmSend('mediaOpen', { path: '/etc/secret.png' }), {
      status: 'forbidden',
    })
    assert.deepEqual(await rmSend('mediaOpen', { path: 'missing.png' }), {
      status: 'not_found',
    })
    assert(
      !remoteCalls.some(([m]) => m === 'media.open'),
      'remote workspace must route mediaOpen through media.read',
    )

    // Remote workspaces must reject local-only editors actions.
    await assert.rejects(rmSend('editorsList'), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })
    await assert.rejects(rmSend('editorsOpen', { editorId: 'vscode', path: 'img/logo.png' }), {
      name: 'PreviewError',
      code: 'operation_restricted',
    })

    await remoteMediaService.close()
  }

  // 14. Local folder & >20 MB file upload via host grantId + local external editors actions.
  {
    const localDir = await mkdtemp(path.join(tmpdir(), 'kettu-files-grant-ed-'))
    const projDir = path.join(localDir, 'repo')
    const dropDir = path.join(localDir, 'drop-folder')
    const bigDrop = path.join(localDir, 'big-video.bin')
    await mkdir(path.join(projDir, 'src'), { recursive: true })
    await mkdir(dropDir, { recursive: true })
    await writeFile(path.join(projDir, 'src', 'index.ts'), 'export const x = 1\n', 'utf8')
    await writeFile(path.join(projDir, '.env'), 'SECRET=1\n', 'utf8')
    await writeFile(bigDrop, 'placeholder', 'utf8')

    const canonicalProj = await realpath(projDir)
    const uploadCalls = []
    const grantedPaths = []
    const editorCalls = []
    const fakeEditors = {
      async list() {
        return {
          editors: [{ id: 'vscode', name: 'Visual Studio Code', kind: 'editor', icon: null }],
          last: 'vscode',
        }
      },
      async open(editorId, target) {
        editorCalls.push(['open', editorId, target])
        return {
          editors: [{ id: 'vscode', name: 'Visual Studio Code', kind: 'editor', icon: null }],
          last: editorId,
        }
      },
      async chooseApp(programPath, target) {
        editorCalls.push(['choose', programPath, target])
        return {
          editors: [
            { id: 'vscode', name: 'Visual Studio Code', kind: 'editor', icon: null },
            { id: 'custom:abcdef123456', name: 'MyIDE', kind: 'editor', icon: null },
          ],
          last: 'custom:abcdef123456',
        }
      },
    }

    const grantService = new FilesService(
      {
        workspace(rowId, requestedPath) {
          assert.equal(rowId, 1)
          assert.equal(requestedPath, canonicalProj)
          return canonicalProj
        },
        emit() {},
        port: {
          async request(method, params) {
            if (method === 'files.upload') {
              uploadCalls.push(params)
              return null
            }
            throw new Error(`unexpected grant/editor call: ${method}`)
          },
        },
      },
      {
        allowLocalFileActions: true,
        grantUploadPath: async (localPath) => {
          grantedPaths.push(localPath)
          if (localPath === dropDir) {
            return { grantId: 'grant-folder-1', size: 0, isDirectory: true }
          }
          return { grantId: 'grant-big-2', size: 42 * 1024 * 1024, isDirectory: false }
        },
        editors: fakeEditors,
      },
    )
    let gTok = 0
    const gSend = (action, extra = {}) =>
      grantService.handle(1, ++gTok, { project: canonicalProj, action, ...extra })

    try {
      // Folder upload with replace: true (merge) routes via grantId, no byte copy.
      const dirRes = await gSend('upload', {
        folder: 'src',
        name: 'drop-folder',
        localPath: dropDir,
        replace: true,
      })
      assert.deepEqual(dirRes, { path: 'src/drop-folder', size: 0 })
      assert.deepEqual(uploadCalls[0], {
        projectPath: canonicalProj,
        path: 'src/drop-folder',
        source: { grantId: 'grant-folder-1' },
        replace: true,
      })

      // >20 MB local file routes via grantId with full reported size (no 20 MB cap).
      const bigRes = await gSend('upload', {
        folder: '',
        name: 'big-video.bin',
        localPath: bigDrop,
        replace: false,
      })
      assert.deepEqual(bigRes, { path: 'big-video.bin', size: 42 * 1024 * 1024 })
      assert.deepEqual(uploadCalls[1], {
        projectPath: canonicalProj,
        path: 'big-video.bin',
        source: { grantId: 'grant-big-2' },
        replace: false,
      })
      assert.deepEqual(grantedPaths, [dropDir, bigDrop])

      // External editors: list, open file, open project root (''), choose app, block sensitive file.
      const listed = await gSend('editorsList')
      assert.equal(listed.last, 'vscode')
      assert.equal(listed.editors[0].id, 'vscode')

      const openedFile = await gSend('editorsOpen', { editorId: 'vscode', path: 'src/index.ts' })
      assert.equal(openedFile.last, 'vscode')
      assert.equal(editorCalls[0][0], 'open')
      assert.equal(editorCalls[0][1], 'vscode')
      assert.equal(editorCalls[0][2], path.join(canonicalProj, 'src', 'index.ts'))

      await gSend('editorsOpen', { editorId: 'vscode', path: '' })
      assert.equal(editorCalls[1][2], canonicalProj)

      const customAppPath =
        process.platform === 'win32' ? 'C:\\Apps\\MyIDE.exe' : '/Applications/MyIDE.app'
      const chosen = await gSend('editorsChoose', {
        programPath: customAppPath,
        path: 'src',
      })
      assert.equal(chosen.last, 'custom:abcdef123456')
      assert.equal(editorCalls[2][0], 'choose')
      assert.equal(editorCalls[2][2], path.join(canonicalProj, 'src'))

      await assert.rejects(gSend('editorsOpen', { editorId: 'vscode', path: '.env' }), {
        name: 'PreviewError',
        code: 'operation_restricted',
      })

      await grantService.close()
    } finally {
      await rm(localDir, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })
    }
  }
}

async function verifyViewerResume({ FilesService, parseResume, createServer, baseConfig }) {
  const PART_BYTES = 512 * 1024
  const VALID_STREAM = '11111111-2222-4333-8444-555555555555'
  const OTHER_STREAM = 'aaaaaaaa-bbbb-4ccc-9ddd-eeeeeeeeeeee'
  const sha256Hex = (buf) => createHash('sha256').update(buf).digest('hex')
  const makeWav = (totalBytes, fillByte = 0x41) => {
    const buf = Buffer.alloc(totalBytes, fillByte)
    buf.write('RIFF', 0, 'ascii')
    buf.writeUInt32LE(Math.max(0, totalBytes - 8), 4)
    buf.write('WAVE', 8, 'ascii')
    buf.write('fmt ', 12, 'ascii')
    buf.writeUInt32LE(16, 16)
    buf.writeUInt16LE(1, 20)
    buf.writeUInt16LE(1, 22)
    buf.writeUInt32LE(44100, 24)
    buf.writeUInt32LE(88200, 28)
    buf.writeUInt16LE(2, 32)
    buf.writeUInt16LE(16, 34)
    buf.write('data', 36, 'ascii')
    buf.writeUInt32LE(Math.max(0, totalBytes - 44), 40)
    return buf
  }
  const makePdf = (totalBytes, tag = 'A') => {
    const head = Buffer.from(`%PDF-1.4\n% ${tag}\n`, 'ascii')
    const tail = Buffer.from('\n%%EOF\n', 'ascii')
    const pad = Buffer.alloc(Math.max(0, totalBytes - head.length - tail.length), 0x20)
    return Buffer.concat([head, pad, tail])
  }

  const localDir = await mkdtemp(path.join(tmpdir(), 'kettu-files-viewer-resume-'))
  try {
    const priDir = path.join(localDir, 'primary')
    const secDir = path.join(localDir, 'secondary')
    const outDir = path.join(localDir, 'outside')
    await mkdir(path.join(priDir, 'audio'), { recursive: true })
    await mkdir(path.join(secDir, 'docs'), { recursive: true })
    await mkdir(outDir, { recursive: true })

    const wavBytes = makeWav(PART_BYTES * 2 + 1234, 0x33)
    const wavSha = sha256Hex(wavBytes)
    const pdfBytes = makePdf(PART_BYTES + 4096, 'SEC')
    const pdfSha = sha256Hex(pdfBytes)
    const wavDiskPath = path.join(priDir, 'audio', 'clip.wav')
    const pdfDiskPath = path.join(secDir, 'docs', 'manual.pdf')
    const outsideFilePath = path.join(outDir, 'secret.wav')
    await writeFile(wavDiskPath, wavBytes)
    await writeFile(pdfDiskPath, pdfBytes)
    await writeFile(outsideFilePath, wavBytes)

    const canonicalPri = await realpath(priDir)
    const canonicalSec = await realpath(secDir)
    const nowBase = Date.now()

    // 1. parseResume strict validation of Resume.viewer
    const baseResume = (overrides = {}) => ({
      projects: [[canonicalPri, '00000000-0000-4000-8000-000000000001']],
      sessions: [['sess-1', '00000000-0000-4000-8000-000000000002']],
      rows: {
        1: { op: 'open', id: 1, epoch: 1, session: 'sess-1' },
      },
      visible: true,
      ...overrides,
    })
    const validViewer = (overrides = {}) => ({
      id: 1,
      session: 'sess-1',
      project: canonicalPri,
      root: canonicalPri,
      path: 'audio/clip.wav',
      stream: VALID_STREAM,
      mimeType: 'audio/wav',
      size: wavBytes.length,
      offset: PART_BYTES,
      sha256: wavSha,
      expiresAt: nowBase + 25_000,
      ...overrides,
    })

    const parsedBound = parseResume(JSON.stringify(baseResume({ viewer: validViewer() })))
    assert.deepEqual(parsedBound.viewer, validViewer())

    const parsedDraft = parseResume(
      JSON.stringify(
        baseResume({
          rows: {},
          viewer: validViewer({
            id: 0,
            session: null,
            root: canonicalSec,
            path: 'docs/manual.pdf',
            mimeType: 'application/pdf',
            size: pdfBytes.length,
            sha256: pdfSha,
          }),
        }),
      ),
    )
    assert.equal(parsedDraft.viewer.session, null)
    assert.equal(parsedDraft.viewer.root, canonicalSec)

    for (const badViewer of [
      null,
      [],
      'viewer',
      { ...validViewer(), extra: true },
      { ...validViewer(), bytes: 'AAAA' },
      (() => {
        const v = validViewer()
        delete v.sha256
        return v
      })(),
      validViewer({ id: -1 }),
      validViewer({ id: 1.5 }),
      validViewer({ id: 0x1_0000_0000 }),
      validViewer({ session: '' }),
      validViewer({ session: 'bad\nsession' }),
      validViewer({ session: 'sess-2' }), // contradicts rows["1"]
      validViewer({ session: null }), // contradicts open rows["1"]
      validViewer({ id: 9, session: 'sess-1' }), // row 9 is not open on sess-1
      validViewer({ project: 'relative/path' }),
      validViewer({ project: `${canonicalPri}/../escape` }),
      validViewer({ project: `kettu-host:${'a'.repeat(32)}:${canonicalPri}` }),
      validViewer({ project: '\\\\server\\share\\proj' }),
      validViewer({ root: 'relative/root' }),
      validViewer({ root: `${canonicalPri}\0bad` }),
      validViewer({ path: '../outside.wav' }),
      validViewer({ path: 'audio\\clip.wav' }),
      validViewer({ path: '.env' }),
      validViewer({ path: '.ssh/id_rsa' }),
      validViewer({ path: 'audio/\u202eclip.wav' }),
      validViewer({ stream: 'not-a-uuid' }),
      validViewer({ stream: '11111111-2222-1333-8444-555555555555' }), // UUIDv1, not v4
      validViewer({ mimeType: 'image/png' }),
      validViewer({ mimeType: 'text/plain' }),
      validViewer({ mimeType: 'application/octet-stream' }),
      validViewer({ size: PART_BYTES }), // must be > offset
      validViewer({ mimeType: 'application/pdf', size: 25_000_001 }),
      validViewer({ mimeType: 'audio/wav', size: 128 * 1024 * 1024 + 1 }),
      validViewer({ offset: 0 }),
      validViewer({ offset: PART_BYTES + 1 }),
      validViewer({ offset: -PART_BYTES }),
      validViewer({ offset: wavBytes.length }),
      validViewer({ sha256: wavSha.toUpperCase() }),
      validViewer({ sha256: wavSha.slice(0, 63) }),
      validViewer({ sha256: 'z'.repeat(64) }),
      validViewer({ expiresAt: 0 }),
      validViewer({ expiresAt: -10 }),
      validViewer({ expiresAt: 123.45 }),
    ]) {
      assert.throws(
        () => parseResume(JSON.stringify(baseResume({ viewer: badViewer }))),
        /Invalid desktop viewer/,
        `expected parseResume to reject ${JSON.stringify(badViewer)}`,
      )
    }

    // 2. Direct FilesService continuation: real disk reads, grant checks, multi-root, mutation,
    //    expiry, replay, concurrency, unbind, new preview, and remote refusal.
    let clock = 1_700_000_000_000
    let boundMap = new Map([[1, 'sess-1']])
    let projectActive = true
    let multiRootEnabled = true
    let overrideMime = null
    let overrideKind = null
    let overrideTooLarge = false
    let overrideGrantSize = null
    let pauseNextRead = null
    const readCalls = []

    const makeService = (extraOptions = {}, extraCtx = {}) =>
      new FilesService(
        {
          workspace(rowId, candidate) {
            if (!projectActive) throw new Error('project_unavailable')
            if (candidate !== canonicalPri) throw new Error('project_unavailable')
            if (rowId === 1 && boundMap.get(1) === undefined) throw new Error('session_closed')
            return canonicalPri
          },
          boundSession(rowId) {
            if (rowId === 1) return boundMap.get(1)
            if (rowId === 0) return null
            return undefined
          },
          emit() {},
          port: {
            async request(method, params) {
              if (method === 'projects.list') {
                return [
                  {
                    path: canonicalPri,
                    name: 'primary',
                    folders: multiRootEnabled ? [canonicalPri, canonicalSec] : [canonicalPri],
                    missing: false,
                    lastOpenedAt: 1,
                  },
                ]
              }
              if (method === 'files.read') {
                readCalls.push(params)
                if (pauseNextRead) {
                  const gate = pauseNextRead
                  pauseNextRead = null
                  await gate
                }
                const abs = path.join(params.projectPath, ...params.path.split('/'))
                const info = await stat(abs)
                const isPdf = params.path.endsWith('.pdf')
                const currentBytes = await (await import('node:fs/promises')).readFile(abs)
                if (overrideKind === 'text') {
                  return {
                    kind: 'text',
                    path: params.path,
                    size: info.size,
                    text: 'changed to text',
                    editable: true,
                    version: sha256Hex(currentBytes),
                  }
                }
                return {
                  kind: 'media',
                  path: params.path,
                  grant: {
                    url: '',
                    kind: overrideKind ?? (isPdf ? 'document' : 'audio'),
                    mimeType: overrideMime ?? (isPdf ? 'application/pdf' : 'audio/wav'),
                    size: overrideGrantSize ?? info.size,
                    mtimeMs: info.mtimeMs,
                    version: grantVersion(
                      currentBytes,
                      Math.trunc(info.mtimeMs),
                      Math.trunc(info.ctimeMs),
                    ),
                    ...(overrideTooLarge ? { tooLarge: true } : {}),
                  },
                }
              }
              throw new Error(`unexpected port call: ${method}`)
            },
          },
          ...extraCtx,
        },
        {
          allowLocalFileActions: true,
          now: () => clock,
          ...extraOptions,
        },
      )

    const svc = makeService()
    let tok = 0
    const call = (action, extra = {}, id = 1) =>
      svc.handle(id, ++tok, { project: canonicalPri, action, ...extra })

    try {
      // Service requests can never inject resume metadata or arbitrary bytes.
      await assert.rejects(
        call('viewerPart', {
          path: 'audio/clip.wav',
          offset: PART_BYTES,
          stream: VALID_STREAM,
          sha256: wavSha,
        }),
        { code: 'invalid_request' },
      )
      await assert.rejects(
        call('viewerPart', {
          path: 'audio/clip.wav',
          offset: PART_BYTES,
          stream: VALID_STREAM,
          bytes: 'AAAA',
        }),
        { code: 'invalid_request' },
      )
      await assert.rejects(call('restoreViewer', { viewer: validViewer() }), {
        code: 'invalid_request',
      })
      assert.equal(readCalls.length, 0)

      // Restore valid continuation: zero I/O during restoreViewer, clamps >30s expiresAt.
      svc.restoreViewer(
        validViewer({
          expiresAt: clock + 600_000,
        }),
      )
      assert.equal(readCalls.length, 0)
      assert.equal(svc.hasActiveViewer(), true)

      // Wrong row, wrong path, wrong stream, wrong offset, wrong root all reject WITHOUT files.read
      // and leave the valid resumed viewer intact.
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }, 0),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        call('viewerPart', { path: 'audio/other.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: OTHER_STREAM }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        call('viewerPart', {
          path: 'audio/clip.wav',
          offset: PART_BYTES * 2,
          stream: VALID_STREAM,
        }),
        { code: 'operation_restricted' },
      )
      await assert.rejects(
        call('viewerPart', {
          path: 'audio/clip.wav',
          root: canonicalSec,
          offset: PART_BYTES,
          stream: VALID_STREAM,
        }),
        { code: 'operation_restricted' },
      )
      assert.equal(readCalls.length, 0)
      assert.equal(svc.hasActiveViewer(), true)

      // Concurrent duplicate continuation: second call rejects immediately; only 1 files.read runs.
      let releaseRead
      pauseNextRead = new Promise((resolve) => {
        releaseRead = resolve
      })
      const firstCont = call('viewerPart', {
        path: 'audio/clip.wav',
        offset: PART_BYTES,
        stream: VALID_STREAM,
      })
      await new Promise((resolve) => setImmediate(resolve))
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )
      releaseRead()
      const part1 = await firstCont
      assert.equal(readCalls.length, 1)
      assert.equal(part1.stream, VALID_STREAM)
      assert.equal(part1.offset, PART_BYTES)
      assert.equal(part1.end, PART_BYTES * 2)
      assert.equal(part1.size, wavBytes.length)
      assert.equal(part1.mimeType, 'audio/wav')
      assert.deepEqual(
        Buffer.from(part1.data, 'base64'),
        wavBytes.subarray(PART_BYTES, PART_BYTES * 2),
      )
      assert.equal(svc.hasActiveViewer(), true)

      // Replaying chunk 1 after advancing to chunk 2 is rejected.
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )

      // Sliding 30s TTL refreshed on part 1: advance 29_999ms -> still valid for final chunk.
      clock += 29_999
      assert.equal(svc.hasActiveViewer(), true)
      const part2 = await call('viewerPart', {
        path: 'audio/clip.wav',
        offset: PART_BYTES * 2,
        stream: VALID_STREAM,
      })
      assert.equal(readCalls.length, 1, 'subsequent chunks serve from materialized active viewer')
      assert.equal(part2.end, wavBytes.length)
      assert.deepEqual(
        Buffer.from(part2.data, 'base64'),
        wavBytes.subarray(PART_BYTES * 2, wavBytes.length),
      )
      assert.equal(svc.hasActiveViewer(), false)

      // Replay after completion is rejected.
      await assert.rejects(
        call('viewerPart', {
          path: 'audio/clip.wav',
          offset: PART_BYTES * 2,
          stream: VALID_STREAM,
        }),
        { code: 'operation_restricted' },
      )

      // Multi-root continuation on unbound draft row (id=0, session=null).
      readCalls.length = 0
      svc.restoreViewer(
        validViewer({
          id: 0,
          session: null,
          project: canonicalPri,
          root: canonicalSec,
          path: 'docs/manual.pdf',
          mimeType: 'application/pdf',
          size: pdfBytes.length,
          offset: PART_BYTES,
          sha256: pdfSha,
          expiresAt: clock + 20_000,
        }),
      )
      // Omitting root (primary) must fail without files.read.
      await assert.rejects(
        call(
          'viewerPart',
          { path: 'docs/manual.pdf', offset: PART_BYTES, stream: VALID_STREAM },
          0,
        ),
        { code: 'operation_restricted' },
      )
      assert.equal(readCalls.length, 0)
      const secPart = await call(
        'viewerPart',
        {
          path: 'docs/manual.pdf',
          root: canonicalSec,
          offset: PART_BYTES,
          stream: VALID_STREAM,
        },
        0,
      )
      assert.equal(readCalls.length, 1)
      assert.equal(readCalls[0].projectPath, canonicalSec)
      assert.equal(secPart.end, pdfBytes.length)
      assert.deepEqual(Buffer.from(secPart.data, 'base64'), pdfBytes.subarray(PART_BYTES))
      assert.equal(svc.hasActiveViewer(), false)

      // Revoked multi-root fails before files.read.
      readCalls.length = 0
      multiRootEnabled = false
      const svcNoMulti = makeService()
      svcNoMulti.restoreViewer(
        validViewer({
          id: 0,
          session: null,
          project: canonicalPri,
          root: canonicalSec,
          path: 'docs/manual.pdf',
          mimeType: 'application/pdf',
          size: pdfBytes.length,
          offset: PART_BYTES,
          sha256: pdfSha,
          expiresAt: clock + 20_000,
        }),
      )
      await assert.rejects(
        svcNoMulti.handle(0, 1, {
          project: canonicalPri,
          root: canonicalSec,
          action: 'viewerPart',
          path: 'docs/manual.pdf',
          offset: PART_BYTES,
          stream: VALID_STREAM,
        }),
        { code: 'operation_restricted' },
      )
      assert.equal(readCalls.length, 0)
      await svcNoMulti.close()
      multiRootEnabled = true

      // File mutation past 64 KiB head hash window (same size, same head hash) caught by full sha256!
      readCalls.length = 0
      const mutatedWav = Buffer.from(wavBytes)
      mutatedWav[PART_BYTES + 100] ^= 0xff
      await writeFile(wavDiskPath, mutatedWav)
      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'conflict' },
      )
      assert.equal(svc.hasActiveViewer(), false)
      // Restoring original file still cannot replay the consumed continuation.
      await writeFile(wavDiskPath, wavBytes)
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )

      // Size change, MIME change, non-media replacement, and tooLarge are rejected properly.
      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      overrideMime = 'audio/mpeg'
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'conflict' },
      )
      overrideMime = null

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      overrideGrantSize = wavBytes.length + 1
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'conflict' },
      )
      overrideGrantSize = null

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      overrideKind = 'text'
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )
      overrideKind = null

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      overrideTooLarge = true
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'text_too_long' },
      )
      overrideTooLarge = false

      // Clamped expiry: expiresAt far in future still expires at +30_000ms with zero files.read.
      readCalls.length = 0
      svc.restoreViewer(validViewer({ expiresAt: clock + 999_999 }))
      clock += 29_999
      assert.equal(svc.hasActiveViewer(), true)
      clock += 1
      assert.equal(svc.hasActiveViewer(), false)
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )
      assert.equal(readCalls.length, 0)

      // Opening a new preview (even one that fails) clears any pending resumed viewer.
      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      assert.equal(svc.hasActiveViewer(), true)
      await assert.rejects(call('viewerPart', { path: '.env', offset: 0, stream: null }), {
        code: 'operation_restricted',
      })
      // Sensitive path failed before clearing; now test a valid path with offset:0 & stream:null.
      overrideKind = 'text'
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: 0, stream: null }),
        { code: 'operation_restricted' },
      )
      overrideKind = null
      assert.equal(svc.hasActiveViewer(), false)
      await assert.rejects(
        call('viewerPart', { path: 'audio/clip.wav', offset: PART_BYTES, stream: VALID_STREAM }),
        { code: 'operation_restricted' },
      )

      // Session rebind, session removal, archive, detachRow, and project revocation all clear viewer.
      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      svc.detachRow(99)
      assert.equal(svc.hasActiveViewer(), true)
      svc.detachRow(1)
      assert.equal(svc.hasActiveViewer(), false)

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      svc.receive({ type: 'session.removed', sessionId: 'sess-1' })
      assert.equal(svc.hasActiveViewer(), false)

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      svc.receive({
        type: 'session.summary',
        summary: {
          id: 'sess-1',
          agentId: 'codex',
          projectPath: canonicalPri,
          title: null,
          createdAt: 1,
          pinnedAt: null,
          archivedAt: 123,
        },
      })
      assert.equal(svc.hasActiveViewer(), false)

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      boundMap.set(1, 'sess-other')
      assert.equal(svc.hasActiveViewer(), false)
      boundMap.set(1, 'sess-1')

      svc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      projectActive = false
      svc.receive({ type: 'projects.changed', projects: [] })
      assert.equal(svc.hasActiveViewer(), false)
      projectActive = true

      // Symlink replacement on disk is blocked by resolveProjectEntry even with matching grant.
      try {
        const linkPath = path.join(priDir, 'audio', 'link.wav')
        await symlink(outsideFilePath, linkPath)
        svc.restoreViewer(validViewer({ path: 'audio/link.wav', expiresAt: clock + 20_000 }))
        await assert.rejects(
          call('viewerPart', { path: 'audio/link.wav', offset: PART_BYTES, stream: VALID_STREAM }),
          { code: 'operation_restricted' },
        )
        assert.equal(svc.hasActiveViewer(), false)
      } catch (err) {
        if (!['EPERM', 'EACCES', 'ENOTSUP'].includes(err?.code)) throw err
      }

      // Remote workspace refuses restoreViewer completely.
      const remoteSvc = makeService({ remote: true }, { remoteWorkspace: true })
      remoteSvc.restoreViewer(validViewer({ expiresAt: clock + 20_000 }))
      assert.equal(remoteSvc.hasActiveViewer(), false)
      await remoteSvc.close()
    } finally {
      await svc.close()
    }

    // 3. End-to-end LiveClient + LiveServices + parseResume lazy-loading & canSleep tests.
    let liveFilesLoads = 0
    const lazyServer = await createServer({
      ...baseConfig,
      plugins: [
        {
          name: 'track-live-files-load',
          enforce: 'pre',
          load(id) {
            if (id.replace(/\\/g, '/').endsWith('/live-files.ts')) {
              liveFilesLoads += 1
            }
          },
        },
      ],
    })
    try {
      const { LiveClient } = await lazyServer.ssrLoadModule(
        path.join(import.meta.dirname, 'live-client.ts'),
      )
      const { parseResume: lazyParseResume } = await lazyServer.ssrLoadModule(
        path.join(import.meta.dirname, 'live-sidecar.ts'),
      )

      const makePort = (calls) => ({
        async request(method, params) {
          calls.push([method, params])
          switch (method) {
            case 'projects.list':
              return [
                {
                  path: canonicalPri,
                  name: 'primary',
                  folders: [canonicalPri, canonicalSec],
                  missing: false,
                  lastOpenedAt: 1,
                },
              ]
            case 'sessions.list':
              return [
                {
                  id: 'sess-1',
                  agentId: 'codex',
                  projectPath: canonicalPri,
                  title: 'Test',
                  createdAt: 1,
                  updatedAt: 2,
                  pinnedAt: null,
                  archivedAt: null,
                  permissionCount: 0,
                  status: 'closed',
                  origin: 'user',
                },
              ]
            case 'sessions.open':
              return {
                session: {
                  id: 'sess-1',
                  agentId: 'codex',
                  projectPath: canonicalPri,
                  title: 'Test',
                  createdAt: 1,
                  updatedAt: 2,
                  pinnedAt: null,
                  archivedAt: null,
                  permissionCount: 0,
                  status: 'closed',
                  origin: 'user',
                  config: [],
                  queue: [],
                  queuePaused: false,
                  usage: null,
                },
                entries: [],
                older: null,
                plan: null,
                seq: 1,
              }
            case 'sessions.watch':
            case 'sessions.unwatch':
            case 'sessions.show':
              return
            case 'files.read': {
              const abs = path.join(params.projectPath, ...params.path.split('/'))
              const info = await stat(abs)
              const currentBytes = await (await import('node:fs/promises')).readFile(abs)
              return {
                kind: 'media',
                path: params.path,
                grant: {
                  url: '',
                  kind: 'audio',
                  mimeType: 'audio/wav',
                  size: info.size,
                  mtimeMs: info.mtimeMs,
                  version: grantVersion(
                    currentBytes,
                    Math.trunc(info.mtimeMs),
                    Math.trunc(info.ctimeMs),
                  ),
                },
              }
            }
            default:
              throw new Error(`unexpected port call: ${method}`)
          }
        },
      })

      // 3a. Regular cold start WITHOUT viewer never imports live-files.ts and can sleep.
      const callsA = []
      const clientA = new LiveClient(makePort(callsA), () => {})
      const resumeNoViewer = lazyParseResume(JSON.stringify(baseResume()))
      await clientA.start(resumeNoViewer)
      await clientA.restoreRows(resumeNoViewer)
      assert.equal(liveFilesLoads, 0, 'normal cold start must not load live-files.ts')
      assert.equal(
        callsA.some(([m]) => m === 'files.read'),
        false,
      )
      assert.ok(clientA.sleepState(), 'normal cold start without viewer must allow sleep')
      await clientA.close()

      // 3b. Cold start WITH short-TTL viewer blocks sleep without loading live-files.ts,
      //     and allows sleep once idle-expired (still without loading live-files.ts).
      const callsB = []
      const clientB = new LiveClient(makePort(callsB), () => {})
      const shortResume = lazyParseResume(
        JSON.stringify(baseResume({ viewer: validViewer({ expiresAt: Date.now() + 250 }) })),
      )
      await clientB.start(shortResume)
      await clientB.restoreRows(shortResume)
      assert.equal(liveFilesLoads, 0, 'cold restore with viewer must stay lazy')
      assert.equal(
        callsB.some(([m]) => m === 'files.read'),
        false,
        'cold restore with viewer must not read file immediately',
      )
      assert.equal(clientB.sleepState(), undefined, 'unexpired resumed viewer must block sleep')
      await new Promise((resolve) => setTimeout(resolve, 320))
      assert.ok(clientB.sleepState(), 'idle-expired viewer must allow sleep')
      assert.equal(liveFilesLoads, 0, 'expired unused viewer must never load live-files.ts')
      await clientB.close()

      // 3c. Cold start WITH viewer -> detach row -> clears viewer & allows sleep immediately.
      const callsC = []
      const framesC = []
      const clientC = new LiveClient(makePort(callsC), (frame) => framesC.push(frame))
      const detachResume = lazyParseResume(
        JSON.stringify(baseResume({ viewer: validViewer({ expiresAt: Date.now() + 25_000 }) })),
      )
      await clientC.start(detachResume)
      await clientC.restoreRows(detachResume)
      assert.equal(clientC.sleepState(), undefined)
      clientC.processLine(JSON.stringify({ v: 1, op: 'detach', id: 1, epoch: 1 }))
      await clientC.drain()
      assert.ok(clientC.sleepState(), 'detaching owner row must clear viewer and allow sleep')
      await clientC.close()

      // 3d. Cold start WITH viewer -> continuation lazily loads FilesService, streams all chunks,
      //     keeps sleep blocked mid-stream, and allows sleep after completion.
      const callsD = []
      const framesD = []
      const clientD = new LiveClient(makePort(callsD), (frame) => framesD.push(frame))
      const activeResume = lazyParseResume(
        JSON.stringify(baseResume({ viewer: validViewer({ expiresAt: Date.now() + 25_000 }) })),
      )
      await clientD.start(activeResume)
      await clientD.restoreRows(activeResume)
      assert.equal(liveFilesLoads, 0)
      assert.equal(clientD.sleepState(), undefined)

      framesD.length = 0
      clientD.processLine(
        JSON.stringify({
          v: 1,
          op: 'service',
          service: 'files',
          id: 1,
          token: 10,
          data: {
            action: 'viewerPart',
            project: canonicalPri,
            path: 'audio/clip.wav',
            offset: PART_BYTES,
            stream: VALID_STREAM,
          },
        }),
      )
      await clientD.drain()
      assert.equal(liveFilesLoads, 1, 'continuation must lazily load live-files.ts once')
      const reply1 = framesD.find((f) => f.op === 'service' && f.token === 10)
      assert.ok(reply1 && !reply1.error, `expected chunk 1 reply, got ${JSON.stringify(reply1)}`)
      assert.equal(reply1.data.offset, PART_BYTES)
      assert.equal(reply1.data.end, PART_BYTES * 2)
      assert.equal(clientD.sleepState(), undefined, 'mid-stream active viewer must block sleep')

      framesD.length = 0
      clientD.processLine(
        JSON.stringify({
          v: 1,
          op: 'service',
          service: 'files',
          id: 1,
          token: 11,
          data: {
            action: 'viewerPart',
            project: canonicalPri,
            path: 'audio/clip.wav',
            offset: PART_BYTES * 2,
            stream: VALID_STREAM,
          },
        }),
      )
      await clientD.drain()
      const reply2 = framesD.find((f) => f.op === 'service' && f.token === 11)
      assert.ok(reply2 && !reply2.error)
      assert.equal(reply2.data.end, wavBytes.length)
      assert.deepEqual(
        Buffer.concat([
          wavBytes.subarray(0, PART_BYTES),
          Buffer.from(reply1.data.data, 'base64'),
          Buffer.from(reply2.data.data, 'base64'),
        ]),
        wavBytes,
      )
      assert.ok(clientD.sleepState(), 'completed viewer stream must allow sleep')

      // 3e. Node-started active viewerPart also blocks sleep until completed.
      framesD.length = 0
      clientD.processLine(
        JSON.stringify({
          v: 1,
          op: 'service',
          service: 'files',
          id: 1,
          token: 12,
          data: {
            action: 'viewerPart',
            project: canonicalPri,
            path: 'audio/clip.wav',
            offset: 0,
            stream: null,
          },
        }),
      )
      await clientD.drain()
      const fresh0 = framesD.find((f) => f.op === 'service' && f.token === 12)
      assert.ok(fresh0 && !fresh0.error)
      assert.equal(fresh0.data.end, PART_BYTES)
      assert.equal(clientD.sleepState(), undefined, 'active Node viewer must block sleep')
      let nextOff = fresh0.data.end
      let nextTok = 13
      while (nextOff < wavBytes.length) {
        framesD.length = 0
        const curTok = nextTok++
        clientD.processLine(
          JSON.stringify({
            v: 1,
            op: 'service',
            service: 'files',
            id: 1,
            token: curTok,
            data: {
              action: 'viewerPart',
              project: canonicalPri,
              path: 'audio/clip.wav',
              offset: nextOff,
              stream: fresh0.data.stream,
            },
          }),
        )
        await clientD.drain()
        const chunkReply = framesD.find((f) => f.op === 'service' && f.token === curTok)
        assert.ok(chunkReply && !chunkReply.error)
        nextOff = chunkReply.data.end
      }
      assert.ok(clientD.sleepState(), 'completed Node viewer must allow sleep')
      await clientD.close()
    } finally {
      await lazyServer.close()
    }
  } finally {
    await rm(localDir, { recursive: true, force: true, maxRetries: 6, retryDelay: 25 })
  }
}

if (import.meta.main) {
  // Keep the module runner alive for the on-demand Office imports.
  const { createServer } = await import('vite')
  const { testKernelDefines } = await import('../../host-kernel/build.mjs')
  const config = {
    root: import.meta.dirname,
    configFile: false,
    define: await testKernelDefines(),
    resolve: { alias: { '@shared': path.resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
    server: { middlewareMode: true, watch: null, hmr: false },
    optimizeDeps: { noDiscovery: true },
    appType: 'custom',
  }
  const { default: JSZip } = await import('jszip')
  const archive = await new JSZip().generateAsync({ type: 'nodebuffer' })
  // Leave JSZip available in the first run so the additional Word reader is reached.
  for (const readers of [['exceljs', 'mammoth'], ['jszip']]) {
    const loaded = new Set()
    const missing = await createServer({
      ...config,
      ssr: { noExternal: readers },
      plugins: [
        {
          name: 'missing-office-reader',
          enforce: 'pre',
          resolveId(id) {
            if (readers.includes(id)) return `\0missing:${id}`
          },
          load(id) {
            if (!id.startsWith('\0missing:')) return
            loaded.add(id.slice('\0missing:'.length))
            return 'throw new Error("private-reader-path"); export default null'
          },
        },
      ],
    })
    try {
      const { FilesService } = await missing.ssrLoadModule(
        path.join(import.meta.dirname, 'live-files.ts'),
      )
      assert.equal(loaded.size, 0, 'Office readers must stay unloaded during startup')
      for (const extension of readers.includes('jszip') ? ['docx', 'pptx'] : ['xlsx', 'docx']) {
        await verifyOfficeFailure(FilesService, extension, archive, { readerUnavailable: true })
      }
      assert.deepEqual(loaded, new Set(readers))
    } finally {
      await missing.close()
    }
  }
  const server = await createServer(config)
  try {
    const module = await server.ssrLoadModule(path.join(import.meta.dirname, 'live-files.ts'))
    await verifyLiveFiles(module.FilesService)
    const { parseResume } = await server.ssrLoadModule(
      path.join(import.meta.dirname, 'live-sidecar.ts'),
    )
    await verifyViewerResume({
      FilesService: module.FilesService,
      parseResume,
      createServer,
      baseConfig: config,
    })
    const { encodeLiveJsonFrame } = await server.ssrLoadModule(
      path.join(import.meta.dirname, 'live-protocol.ts'),
    )
    const { createRedactor } = await server.ssrLoadModule('@shared/log/redact')
    const text = 'const token = "editor-canary"'
    const project = 'E:\\project'
    const service = new module.FilesService({
      workspace: () => project,
      port: {
        request: async (_, { path }) => ({
          path,
          kind: 'text',
          text,
          editable: true,
          version: 'a'.repeat(64),
          size: text.length,
        }),
      },
    })
    const file = await service.handle(1, 1, { project, action: 'read', path: 'a.ts', editor: true })
    const wire = (data, overrides = {}) =>
      JSON.parse(
        encodeLiveJsonFrame(
          { v: 1, op: 'service', service: 'files', id: 1, token: 1, data, ...overrides },
          createRedactor(),
        ).toString(),
      ).data
    assert.equal(wire(file).text, text)
    const remote = (service) =>
      wire(
        { event: 'frame', frame: { v: 1, op: 'service', service, id: 1, token: 1, data: file } },
        { service: 'remote', id: 0, token: 0 },
      )
    assert.equal(remote('files').frame.data.text, text)
    for (const other of [
      remote('git'),
      wire({ ...file }),
      wire(file, { service: 'git' }),
      wire(file, { token: 0 }),
      wire({ nested: file }),
    ]) {
      assert(!JSON.stringify(other).includes('editor-canary'))
    }
    await service.close()
    console.log('Live files checks passed.')
  } finally {
    await server.close()
  }
}
