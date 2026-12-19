import assert from 'node:assert/strict'
import console from 'node:console'
import { link, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { crc32, deflateSync } from 'node:zlib'
import JSZip from 'jszip'

// Synthetic image with two contrasting pixels. These tests never access a
// desktop, a real user profile or a live account.
function imageFixture(width = 2, metadata = false) {
  const chunk = (type, bytes) => {
    const result = Buffer.alloc(12 + bytes.length)
    result.writeUInt32BE(bytes.length)
    result.write(type, 4, 4, 'ascii')
    bytes.copy(result, 8)
    result.writeUInt32BE(crc32(result.subarray(4, -4)), result.length - 4)
    return result
  }
  const header = Buffer.alloc(13)
  header.writeUInt32BE(width)
  header.writeUInt32BE(1, 4)
  header[8] = 8
  header[9] = 6
  return Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', header),
    ...(metadata ? [chunk('tEXt', Buffer.from('hidden'))] : []),
    chunk('IDAT', deflateSync(Buffer.from([0, 255, 0, 0, 255, 0, 0, 255, 255]))),
    chunk('IEND', Buffer.alloc(0)),
  ])
}

export async function verifyLiveDiagnostics(LiveDiagnostics) {
  const profile = await mkdtemp(join(tmpdir(), 'gpui-diagnostics-'))
  const now = Date.now()
  let at = now
  const canary = 'private-host-field-041'
  const options = () => ({
    general: { language: 'en' },
    appearance: { theme: 'dark', zoom: 1 },
    terminal: { fontSize: 13, shellPath: canary },
    git: { autoFixMaxFailures: 3 },
    proxy: { mode: 'custom', url: canary },
    updates: { autoUpdateSafeExtensions: true },
  })
  const live = () => new LiveDiagnostics(profile, options, () => at)
  let service = live()
  const request = (command, fields) => service.handle({ action: 'diagnostics', command, ...fields })
  const report = (range = 'hour', verbose = false) =>
    request('prepare', { range, verbose, description: 'token=' + canary })
  try {
    // No inspector is opened; a flag without a matching local confirmation must fail closed.
    assert.equal(service.journalState, 'unavailable')
    await service.start(true)
    assert.equal(service.journalState, 'available')
    const { folder, failed, inspectorPort, debugFailed } = await request('status')
    assert.equal(folder, join(profile, 'logs'))
    assert.equal(failed, false)
    assert.equal(inspectorPort, null)
    assert.equal(debugFailed, true)
    await assert.rejects(request('status', { extra: canary }), { code: 'unexpected_field' })
    await assert.rejects(report('recording'), { code: 'invalid_request' })
    service.record('settings', canary, true, 45)
    at += 100
    let logMaintenance = 0
    const maintain = (dir = profile) =>
      service.withRotatedLogs(dir, async () => {
        logMaintenance++
      })
    await assert.rejects(maintain(join(profile, 'other')), { code: 'operation_restricted' })
    await maintain()
    assert.equal(logMaintenance, 1)
    const started = await request('start')
    assert.equal(service.journalState, 'recording')
    await assert.rejects(maintain(), { code: 'operation_restricted' })
    assert.equal(logMaintenance, 1)
    assert.equal(started.recordingUntil, at + 30 * 60 * 1000)
    await assert.rejects(request('delete'), { code: 'operation_restricted' })
    await assert.rejects(request('start'), { code: 'invalid_request' })
    service.record('git', 'refresh', false, 40)
    service.record('account', canary, true, 4)
    at += 100
    await request('stop')
    assert.equal(service.journalState, 'available')
    const prepared = await report('recording', true)
    const log = prepared.files.find((f) => f.path.startsWith('logs/verbose-'))
    const { text } = await request('preview', { id: prepared.id, file: log.path, offset: 0 })
    assert(!text.includes(canary))
    assert(text.includes('"action":"refresh"'))
    assert(!text.includes('"service":"settings"'))
    await assert.rejects(
      request('preview', { id: prepared.id, file: '../settings.json', offset: 0 }),
      { code: 'invalid_request' },
    )
    const bytes = Buffer.from((await request('archive', { id: prepared.id })).zip, 'base64')
    assert.equal(bytes.length, prepared.size)
    const zip = await JSZip.loadAsync(bytes)
    assert.equal(await zip.file(log.path).async('text'), text)
    for (const entry of prepared.files) {
      assert(!(await zip.file(entry.path).async('text')).includes(canary))
    }
    await request('drop', { id: prepared.id })
    await assert.rejects(request('archive', { id: prepared.id }), { code: 'not_found' })
    let titleReads = 0
    let messageReads = 0
    const createMessage = (time, content, method = 'session/prompt') => ({
      at: time,
      method,
      message: {
        params: {
          prompt: [
            { type: 'text', text: content },
            { type: 'image', data: canary },
          ],
          _meta: canary,
        },
      },
    })
    service.bindReportSources({
      sessions: () => {
        titleReads++
        return [
          {
            origin: 'user',
            updatedAt: at,
            title: 'Example token=' + canary,
            projectPath: 'local',
            branch: 'dev',
            error: canary,
          },
          { origin: 'bot_main', updatedAt: at, title: canary },
          { origin: 'user', updatedAt: at - 2 * 60 * 60 * 1000, title: canary },
        ]
      },
      messages: () => {
        messageReads++
        return [
          createMessage(at, 'Hello token=' + canary),
          createMessage(at, canary, 'filesystem/read'),
          createMessage(at - 2 * 60 * 60 * 1000, canary),
          ...['Welcome token=', canary.slice(0, 10), canary.slice(10)].map((text) => ({
            at,
            method: 'session/update',
            message: {
              params: {
                sessionId: canary,
                update: {
                  sessionUpdate: 'agent_message_chunk',
                  content: { type: 'text', text },
                },
              },
            },
          })),
          {
            at,
            method: 'session/update',
            message: {
              params: {
                update: { sessionUpdate: 'tool_call', content: { type: 'text', text: canary } },
              },
            },
          },
        ]
      },
    })
    const uploads = []
    const access = async () => async (data) => {
      uploads.push(data)
      return { ok: true, id: 'KR-7F3K2Q', secret: canary }
    }
    const build = (extra = {}) =>
      service.handle(
        {
          action: 'diagnostics',
          command: 'prepare',
          range: 'hour',
          verbose: false,
          description: 'A test ' + 'token=' + canary,
          ...extra,
        },
        access,
      )
    const firstFile = async (view) =>
      request('preview', { id: view.id, file: view.files[0].path, offset: 0 })
    await assert.rejects(build({ description: '  ' }), { code: 'invalid_request' })
    await assert.rejects(build({ titles: true }), { code: 'operation_restricted' })
    await assert.rejects(build({ messages: true, confirmed: false }), {
      code: 'operation_restricted',
    })
    assert.deepEqual([titleReads, messageReads], [0, 0])
    const titles = await build({ titles: true, confirmed: true })
    assert.equal(titles.localOnly, true)
    const titleFile = await request('preview', { id: titles.id, file: 'sessions.json', offset: 0 })
    assert.equal(titleFile.approval, undefined)
    assert(!titleFile.text.includes(canary))
    assert(titleFile.text.includes('Example'))
    assert.deepEqual([titleReads, messageReads], [1, 0])
    await assert.rejects(request('submit', { id: titles.id, approval: 'wrong', confirmed: true }), {
      code: 'operation_restricted',
    })
    const messages = await build({ messages: true, confirmed: true })
    assert.equal(messages.localOnly, true)
    const textFile = await request('preview', { id: messages.id, file: 'messages.json', offset: 0 })
    assert(!textFile.text.includes(canary))
    assert.equal(JSON.parse(textFile.text).length, 2)
    assert(textFile.text.includes('Welcome') && textFile.text.includes('Hello'))
    assert.deepEqual([titleReads, messageReads], [1, 1])
    const image = imageFixture()
    const screenshot = image.toString('base64')
    const corrupt = Buffer.from(image)
    corrupt[47] ^= 0xff
    await assert.rejects(build({ screenshot }), { code: 'operation_restricted' })
    for (const invalid of [
      'file:///not-a-selection',
      'x'.repeat(5 * 1024 * 1024 + 1),
      imageFixture(8193).toString('base64'),
      imageFixture(2, true).toString('base64'),
      corrupt.toString('base64'),
      Buffer.concat([image, Buffer.from(canary)]).toString('base64'),
    ]) {
      await assert.rejects(build({ screenshot: invalid, confirmed: true }), {
        code: 'invalid_request',
      })
    }
    const withImage = await service.handle(
      {
        action: 'diagnostics',
        command: 'prepare',
        range: 'hour',
        verbose: false,
        description: 'Local image',
        screenshot,
        confirmed: true,
      },
      async () => assert.fail('Private reports must not request upload access'),
    )
    assert.equal(withImage.localOnly, true)
    assert(!JSON.stringify(withImage).includes(screenshot))
    const item = withImage.files.find((file) => file.path === 'screenshot.png')
    assert.equal(item.kind, 'image')
    assert.equal(item.size, image.length)
    await assert.rejects(request('preview', { id: withImage.id, file: item.path, offset: 0 }), {
      code: 'invalid_request',
    })
    await assert.rejects(
      request('submit', { id: withImage.id, confirmed: true, approval: 'wrong' }),
      { code: 'operation_restricted' },
    )
    const localZip = await JSZip.loadAsync(
      Buffer.from((await request('archive', { id: withImage.id })).zip, 'base64'),
    )
    assert.deepEqual(await localZip.file(item.path).async('nodebuffer'), image)
    const longText = 'x '.repeat(2047) + 'y🐾 tail'
    const long = await build({ description: longText })
    const tail = () => request('preview', { id: long.id, file: 'description.txt', offset: 4096 })
    assert.equal((await tail()).approval, undefined)
    const head = await firstFile(long)
    assert.equal(head.approval, undefined)
    const last = await tail()
    assert.equal(typeof last.approval, 'string')
    assert.equal(head.text + last.text, longText + '\n')
    assert(head.text.isWellFormed() && last.text.isWellFormed())
    const review = await build()
    assert.equal(review.localOnly, false)
    assert.deepEqual([titleReads, messageReads], [1, 1])
    const send = (params) => request('submit', { id: review.id, confirmed: true, ...params })
    await assert.rejects(send({}), { code: 'operation_restricted' })
    const { approval } = await firstFile(review)
    assert.equal(typeof approval, 'string')
    await assert.rejects(send({ approval, confirmed: false }), { code: 'operation_restricted' })
    await assert.rejects(send({ approval, bundle: canary }), { code: 'unexpected_field' })
    await assert.rejects(send({ approval: approval + 'x' }), { code: 'operation_restricted' })
    assert.equal(uploads.length, 0)
    const expected = Buffer.from((await request('archive', { id: review.id })).zip, 'base64')
    assert.deepEqual(await send({ approval }), { submitted: 'KR-7F3K2Q' })
    assert.equal(uploads.length, 1)
    assert.deepEqual(Buffer.from(uploads[0].bundle), expected)
    assert(!uploads[0].description.includes(canary))
    await assert.rejects(send({ approval }), { code: 'operation_restricted' })
    const expiring = await build()
    const expiry = (await firstFile(expiring)).approval
    at += 60 * 60 * 1000
    await assert.rejects(
      request('submit', { id: expiring.id, approval: expiry, confirmed: true }),
      { code: 'not_found' },
    )
    assert.equal(uploads.length, 1)
    const when = at + 24 * 60 * 60 * 1000
    assert.equal((await request('details', { enabled: true })).verboseUntil, when)
    const expired = []
    service.listen((autoReport) => expired.push(autoReport))
    await request('start')
    at += 30 * 60 * 1000
    assert.equal((await request('status')).recordingUntil, 0)
    assert.deepEqual(expired, [true])
    await request('prepareDebug')
    await service.close()
    service = live()
    await service.start(false)
    const persisted = await request('status')
    assert.equal(persisted.inspectorPort, null)
    assert.equal(persisted.verboseUntil, when)
    assert(!(await readdir(folder)).includes('debug-once.json'))
    at = when + 1
    assert.equal((await request('status')).verboseUntil, 0)
    await request('delete')
    assert(!(await readdir(folder)).some((name) => name.startsWith('verbose-')))
    assert((await readdir(folder)).some((name) => name.startsWith('gpui-')))
    const target = join(profile, 'private')
    await writeFile(target, canary)
    const foreign = join(folder, 'verbose-gpui-2001-01-01.log')
    await link(target, foreign)
    await assert.rejects(request('delete'), { code: 'operation_restricted' })
    assert.equal(await readFile(target, 'utf8'), canary)
    await rm(foreign)
    await service.close()
    at += 15 * 24 * 60 * 60 * 1000
    service = live()
    await service.start(false)
    assert(!(await readdir(folder)).some((name) => name.endsWith('.log')))
    // A failed write can be retried without losing unwritten records or
    // modifying a linked file. This test uses only the temporary profile.
    const blockedLog = join(folder, 'gpui-' + new Date(at).toISOString().slice(0, 10) + '.log')
    await link(target, blockedLog)
    service.record('terminal', 'list', true, 10)
    await assert.rejects(report(), { code: 'operation_restricted' })
    assert.equal((await request('status')).failed, true)
    await rm(blockedLog)
    assert.equal((await request('status')).failed, false)
    assert((await readFile(blockedLog, 'utf8')).includes('"service":"terminal"'))
    assert.equal(await readFile(target, 'utf8'), canary)
    await service.close()
    const blockedProfile = join(profile, 'blocked')
    await writeFile(blockedProfile, canary)
    service = new LiveDiagnostics(blockedProfile, options, () => at)
    await service.start(false)
    assert.equal((await request('status')).failed, true)
    await rm(blockedProfile)
    const retried = await request('status')
    assert.equal(retried.failed, false)
    assert.equal(retried.inspectorPort, null)
  } finally {
    await service.close()
    await rm(profile, { recursive: true, force: true, maxRetries: 3 })
  }
}

if (import.meta.main) {
  const { runnerImport } = await import('vite')
  const { module } = await runnerImport(join(import.meta.dirname, 'live-diagnostics.ts'), {
    resolve: { alias: { '@shared': resolve(import.meta.dirname, '../../../src/shared') } },
    logLevel: 'silent',
  })
  await verifyLiveDiagnostics(module.LiveDiagnostics)
  console.log('Live diagnostics checks passed.')
}
