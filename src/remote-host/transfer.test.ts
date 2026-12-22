import {
  mkdir,
  mkdtemp,
  readdir,
  realpath,
  rm,
  symlink,
  truncate,
  writeFile,
} from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { BYTES_PER_FRAME } from '@shared/remote/channel'
import { generateKeyPair } from '@shared/remote/noise'
import { PROTOCOL_VERSION } from '@shared/remote/protocol'
import type { StreamCancel, StreamEnd } from '@shared/remote/streams'
import { ActivityLog } from './activity'
import { DeviceStore } from './devices'
import { chunkStreamSource, Downloads, nativeFileSource } from './downloads'
import { LinkRequests, type RequestWire } from './link-requests'
import { createByteAssembler, isNativeTransferError, openTransferDownload } from './native-transfer'
import { PairingCodes } from './pairing'
import { RemoteServer } from './server'
import { connectDevice } from './testing/device'
import { memoryPorts, memoryTransports } from './testing/memory'
import { clearUploads, UploadCounts, UploadError, Uploads } from './uploads'

const cleanups: (() => Promise<void>)[] = []

afterEach(async () => {
  for (const cleanup of cleanups.splice(0).reverse()) {
    await cleanup()
  }
})

async function tempDir(prefix: string): Promise<string> {
  const dir = await mkdtemp(path.join(os.tmpdir(), prefix))
  cleanups.push(() => rm(dir, { recursive: true, force: true }))
  return dir
}

describe('Downloads with native transfer reader', () => {
  it('streams multi-frame file ranges with backpressure, fairness, and cancellation', async () => {
    const dir = await tempDir('kettu-dl-native-')
    const fileA = path.join(dir, 'alpha.bin')
    const fileB = path.join(dir, 'beta.bin')
    const dataA = Buffer.alloc(BYTES_PER_FRAME * 2 + 123, 0x41)
    const dataB = Buffer.alloc(BYTES_PER_FRAME * 2 + 77, 0x42)
    await writeFile(fileA, dataA)
    await writeFile(fileB, dataB)

    const frames: Array<{ stream: number; data: Uint8Array }> = []
    const notices: Array<StreamEnd | StreamCancel> = []
    const failedLogs: string[] = []
    let bufferedBytes = 0
    let drainResolve: (() => void) | null = null
    let drainPromise = Promise.resolve()

    const downloads = new Downloads({
      channel: {
        send: async (message) => {
          if (message.kind === 'bytes') {
            frames.push({ stream: message.stream, data: message.data.slice() })
          }
        },
      },
      transport: {
        buffered: () => bufferedBytes,
        drained: () => drainPromise,
      },
      send: (message) => notices.push(message),
      failed: (reason) => failedLogs.push(reason),
      highWater: 1024,
    })

    const readerA = await openTransferDownload(fileA, { offset: 10, length: dataA.length - 20 })
    const readerB = await openTransferDownload(fileB)
    const dlA = downloads.open(nativeFileSource(readerA))
    const dlB = downloads.open(nativeFileSource(readerB))

    // Hold backpressure until released.
    bufferedBytes = 2048
    drainPromise = new Promise<void>((resolve) => {
      drainResolve = resolve
    })

    downloads.start(dlA.stream)
    downloads.start(dlB.stream)
    await new Promise<void>((resolve) => setImmediate(resolve))
    expect(frames).toEqual([])

    // Cancelling B while waiting on backpressure settles immediately without sending frames.
    downloads.cancel(dlB.stream)
    await dlB.finished

    // Releasing backpressure lets A complete cleanly.
    bufferedBytes = 0
    drainResolve!()
    await dlA.finished

    const receivedA = Buffer.concat(
      frames.filter((f) => f.stream === dlA.stream).map((f) => Buffer.from(f.data)),
    )
    expect(receivedA).toEqual(dataA.subarray(10, dataA.length - 10))
    expect(frames.some((f) => f.stream === dlB.stream)).toBe(false)
    expect(notices).toEqual([{ type: 'stream.end', stream: dlA.stream }])
    expect(failedLogs).toEqual([])
  })

  it('cancels with sanitized error when a native download file is truncated mid-stream', async () => {
    const dir = await tempDir('kettu-dl-trunc-')
    const secretFile = path.join(dir, 'super-secret-filename.bin')
    await writeFile(secretFile, Buffer.alloc(BYTES_PER_FRAME * 2 + 50, 0x7a))

    const notices: Array<StreamEnd | StreamCancel> = []
    const failedLogs: string[] = []
    let sentFrames = 0

    const downloads = new Downloads({
      channel: {
        send: async (message) => {
          if (message.kind === 'bytes') {
            sentFrames++
            if (sentFrames === 1) {
              await truncate(secretFile, BYTES_PER_FRAME + 10)
            }
          }
        },
      },
      transport: { buffered: () => 0, drained: () => Promise.resolve() },
      send: (message) => notices.push(message),
      failed: (reason) => failedLogs.push(reason),
    })

    const reader = await openTransferDownload(secretFile)
    const { stream, finished } = downloads.open(nativeFileSource(reader))
    downloads.start(stream)
    await finished

    expect(notices).toHaveLength(1)
    expect(notices[0]!.type).toBe('stream.cancel')
    expect((notices[0] as StreamCancel).error?.code).toBe('internal')
    expect(failedLogs).toHaveLength(1)
    expect(failedLogs[0]).not.toContain('super-secret-filename.bin')
  })

  it('keeps chunkStreamSource compatible with arbitrary-size archive chunks', async () => {
    const chunks: Uint8Array[] = []
    const notices: Array<StreamEnd | StreamCancel> = []
    let closed = false

    const downloads = new Downloads({
      channel: {
        send: async (message) => {
          if (message.kind === 'bytes') chunks.push(message.data.slice())
        },
      },
      transport: { buffered: () => 0, drained: () => Promise.resolve() },
      send: (message) => notices.push(message),
      failed: () => {},
    })

    const payload = Buffer.alloc(BYTES_PER_FRAME + 512, 0x55)
    async function* source() {
      yield payload
    }
    const { stream, finished } = downloads.open(
      chunkStreamSource(source(), {
        close: () => {
          closed = true
        },
      }),
    )
    downloads.start(stream)
    await finished

    expect(chunks).toHaveLength(2)
    expect(chunks[0]!.byteLength).toBe(BYTES_PER_FRAME)
    expect(chunks[1]!.byteLength).toBe(512)
    expect(Buffer.concat(chunks)).toEqual(payload)
    expect(notices).toEqual([{ type: 'stream.end', stream }])
    expect(closed).toBe(true)
  })
})

describe('Uploads with native temp files', () => {
  it('clears stale files, streams chunks to temp files, claims exact bytes, and cleans up', async () => {
    const dir = await tempDir('kettu-up-native-')
    const folder = path.join(dir, 'uploads')
    await mkdir(folder, { recursive: true })
    await writeFile(path.join(folder, 'stale.part'), 'leftover')

    await clearUploads(folder)
    expect(await readdir(folder)).toEqual([])

    const counts = new UploadCounts(2, 16)
    let paused = 0
    let resumed = 0
    const cancelled: Array<{ stream: number; code: string }> = []
    const uploads = new Uploads({
      folder,
      deviceId: 'dev-1',
      counts,
      transport: {
        pause: () => paused++,
        resume: () => resumed++,
      },
      cancelled: (stream, error) => cancelled.push({ stream, code: error.code }),
      maxBytes: 256 * 1024,
      idleMs: 10_000,
    })

    // Multi-chunk upload exceeding maxUnwritten triggers pause and resumes once written.
    const body = Buffer.alloc(4096)
    for (let i = 0; i < body.length; i++) body[i] = (i * 17) & 0xff
    expect(uploads.open(1, body.length)).toBe(true)
    uploads.bytes(1, body.subarray(0, 1024))
    uploads.bytes(1, body.subarray(1024, 3000))
    uploads.bytes(1, body.subarray(3000))
    uploads.end(1)

    const claimed = await uploads.claim(1)
    expect(claimed).toBeInstanceOf(ArrayBuffer)
    expect(claimed.byteLength).toBe(body.length)
    expect(Buffer.from(claimed)).toEqual(body)
    expect(paused).toBeGreaterThanOrEqual(1)
    expect(resumed).toBe(paused)
    expect(counts.of('dev-1')).toBe(0)
    expect(counts.unwritten('dev-1')).toBe(0)
    await expect.poll(() => readdir(folder)).toEqual([])

    // Zero-byte upload succeeds cleanly.
    expect(uploads.open(3, 0)).toBe(true)
    uploads.end(3)
    const empty = await uploads.claim(3)
    expect(empty.byteLength).toBe(0)
    await expect.poll(() => readdir(folder)).toEqual([])

    // Overflow and premature end are rejected and cleaned up.
    expect(uploads.open(5, 4)).toBe(true)
    uploads.bytes(5, new Uint8Array([1, 2, 3, 4, 5]))
    expect(cancelled.at(-1)).toEqual({ stream: 5, code: 'invalid_params' })

    expect(uploads.open(7, 4)).toBe(true)
    uploads.bytes(7, new Uint8Array([1, 2]))
    uploads.end(7)
    expect(cancelled.at(-1)).toEqual({ stream: 7, code: 'invalid_params' })

    // dropUnfinished drops incomplete uploads while preserving finished ones.
    expect(uploads.open(9, 3)).toBe(true)
    uploads.bytes(9, new Uint8Array([1, 2, 3]))
    uploads.end(9)
    expect(uploads.open(11, 5)).toBe(true)
    uploads.bytes(11, new Uint8Array([9]))
    uploads.dropUnfinished()
    await expect(uploads.claim(11)).rejects.toBeInstanceOf(UploadError)
    const kept = await uploads.claim(9)
    expect(new Uint8Array(kept)).toEqual(new Uint8Array([1, 2, 3]))

    uploads.closeAll()
    await expect.poll(() => readdir(folder)).toEqual([])
  })

  it('expires stalled and unclaimed uploads and deletes their native temp files', async () => {
    const dir = await tempDir('kettu-up-idle-')
    const folder = path.join(dir, 'uploads')
    await clearUploads(folder)

    const cancelled: Array<{ stream: number; code: string }> = []
    const uploads = new Uploads({
      folder,
      deviceId: 'dev-idle',
      counts: new UploadCounts(),
      transport: { pause: () => {}, resume: () => {} },
      cancelled: (stream, error) => cancelled.push({ stream, code: error.code }),
      idleMs: 40,
    })

    expect(uploads.open(1, 10)).toBe(true)
    await expect.poll(() => cancelled.length).toBe(1)
    expect(cancelled[0]).toEqual({ stream: 1, code: 'invalid_params' })

    expect(uploads.open(3, 2)).toBe(true)
    uploads.bytes(3, new Uint8Array([7, 8]))
    uploads.end(3)
    await expect.poll(() => cancelled.length).toBe(2)
    expect(cancelled[1]).toEqual({ stream: 3, code: 'invalid_params' })

    uploads.closeAll()
    await expect.poll(() => readdir(folder)).toEqual([])
  })
})

describe('LinkRequests with NativeByteAssembler', () => {
  it('reassembles binary fields, enforces bounds, and resets on cancel or lose', () => {
    const delivered: unknown[] = []
    const sent: unknown[] = []
    let nextStream = 1
    const links = new LinkRequests({
      toMain: (msg) => delivered.push(msg),
      nextStream: () => {
        const id = nextStream
        nextStream += 2
        return id
      },
      log: () => {},
    })
    const wire: RequestWire = {
      send: (value) => sent.push(value),
      sendBytes: async () => {},
      buffered: () => 0,
      drained: async () => {},
      bytes: true,
    }
    links.attach(wire, 0)

    // 1. Multi-chunk field download delivers an exact ArrayBuffer.
    links.request({ type: 'request', id: 1, method: 'files.readBytes', params: {} })
    const wireId1 = (sent.at(-1) as { id: number }).id
    links.received({
      type: 'response',
      id: wireId1,
      result: { bytes: { $stream: 2, size: 6 } },
    })
    links.bytes(2, new Uint8Array([10, 20]))
    links.bytes(2, new Uint8Array([30, 40, 50, 60]))
    links.received({ type: 'stream.end', stream: 2 })
    const msg1 = delivered.at(-1) as { type: string; id: number; result: { bytes: ArrayBuffer } }
    expect(msg1.type).toBe('response')
    expect(msg1.id).toBe(1)
    expect(msg1.result.bytes).toBeInstanceOf(ArrayBuffer)
    expect(new Uint8Array(msg1.result.bytes)).toEqual(new Uint8Array([10, 20, 30, 40, 50, 60]))

    // 2. Overflow fails the request and cancels the stream.
    links.request({ type: 'request', id: 2, method: 'files.readBytes', params: {} })
    const wireId2 = (sent.at(-1) as { id: number }).id
    links.received({
      type: 'response',
      id: wireId2,
      result: { bytes: { $stream: 4, size: 3 } },
    })
    links.bytes(4, new Uint8Array([1, 2, 3, 4]))
    expect(delivered.at(-1)).toEqual({
      type: 'error',
      id: 2,
      error: { code: 'internal', message: 'The host sent more bytes than it said' },
    })
    expect(sent.at(-1)).toEqual({ type: 'stream.cancel', stream: 4 })

    // 3. Premature stream.end fails with streamShort.
    links.request({ type: 'request', id: 3, method: 'files.readBytes', params: {} })
    const wireId3 = (sent.at(-1) as { id: number }).id
    links.received({
      type: 'response',
      id: wireId3,
      result: { bytes: { $stream: 6, size: 5 } },
    })
    links.bytes(6, new Uint8Array([1, 2]))
    links.received({ type: 'stream.end', stream: 6 })
    expect((delivered.at(-1) as { type: string; id: number }).type).toBe('error')
    expect((delivered.at(-1) as { id: number }).id).toBe(3)

    // Direct assembler boundary verification.
    const asm = createByteAssembler(4, 16)
    expect(asm.push(new Uint8Array([1, 2]))).toBe(2)
    expect(asm.received).toBe(2)
    expect(() => asm.push(new Uint8Array([3, 4, 5]))).toThrow()
    try {
      asm.finish()
    } catch (error) {
      expect(isNativeTransferError(error, 'size_mismatch')).toBe(true)
    }
    asm.reset()
  })
})

describe('RemoteServer media.read and uploads over native transfer', () => {
  it('streams media ranges, enforces exact realpath, and claims device uploads cleanly', async () => {
    const dir = await tempDir('kettu-srv-transfer-')
    const uploadsDir = path.join(dir, 'uploads')
    await clearUploads(uploadsDir)

    const mediaPath = path.join(dir, 'clip.bin')
    const mediaBytes = Buffer.alloc(BYTES_PER_FRAME + 321)
    for (let i = 0; i < mediaBytes.length; i++) mediaBytes[i] = (i * 13) & 0xff
    await writeFile(mediaPath, mediaBytes)
    const realMediaPath = await realpath(mediaPath)

    const linkPath = path.join(dir, 'link.bin')
    let symlinkCreated: boolean
    try {
      await symlink(mediaPath, linkPath)
      symlinkCreated = true
    } catch (error) {
      if (process.platform !== 'win32' || (error as NodeJS.ErrnoException).code !== 'EPERM') {
        throw error
      }
      symlinkCreated = false
    }

    const log = (): void => {}
    const devices = await DeviceStore.load(dir, log)
    const activity = await ActivityLog.load(dir, log)
    const hostKey = await generateKeyPair()
    const phoneKey = await generateKeyPair()
    await devices.add({
      publicKey: Buffer.from(phoneKey.publicKey).toString('base64'),
      name: 'Phone',
      kind: 'ios',
      platform: 'ios',
      model: 'iPhone',
    })

    const receivedUploads: Uint8Array[] = []
    const server = new RemoteServer({
      staticKey: hostKey,
      host: { name: 'Studio', platform: process.platform, version: '1.0.0-test' },
      devices,
      activity,
      pairing: new PairingCodes({
        hostKey: hostKey.publicKey,
        addresses: () => [],
        send: () => {},
      }),
      uploads: uploadsDir,
      openAgentPort: async () => {
        const [serverSide, agentSide] = memoryPorts()
        agentSide.onMessage((msg) => {
          const req = msg as { type?: string; id?: number; method?: string; params?: unknown }
          if (req.type !== 'request' || typeof req.id !== 'number') return
          if (req.method === 'media.authorize') {
            const target = (req.params as { path?: string }).path
            agentSide.send({
              type: 'response',
              id: req.id,
              result: {
                kind: 'granted',
                file: {
                  path: target === 'link' ? linkPath : realMediaPath,
                  mime: 'application/octet-stream',
                  size: mediaBytes.length,
                  version: 'v1',
                },
              },
            })
            return
          }
          if (req.method === 'attachments.put') {
            const bytes = (req.params as { data: ArrayBuffer }).data
            receivedUploads.push(new Uint8Array(bytes))
            agentSide.send({
              type: 'response',
              id: req.id,
              result: { ok: true, size: bytes.byteLength },
            })
          }
        })
        return serverSide
      },
      changed: () => {},
      log,
    })
    cleanups.push(() => server.stop('stopping'))

    const [a, b] = memoryTransports()
    server.accept(a, 'direct')
    const device = await connectDevice({
      transport: b,
      hostKey: hostKey.publicKey,
      key: phoneKey,
      hello: { protocol: { min: 1, max: PROTOCOL_VERSION }, features: ['bytes'] },
    })
    cleanups.push(async () => device.close())
    await device.first

    // 1. media.read streams exact byte range via nativeFileSource.
    const mediaRes = (await (device.port.request as (m: string, p: unknown) => Promise<unknown>)(
      'media.read',
      { projectPath: dir, path: 'clip.bin', offset: 100, length: BYTES_PER_FRAME + 50 },
    )) as {
      kind: 'granted'
      offset: number
      length: number
      bytes: { $stream: number; size: number }
    }
    expect(mediaRes.kind).toBe('granted')
    expect(mediaRes.offset).toBe(100)
    expect(mediaRes.length).toBe(BYTES_PER_FRAME + 50)
    const downloaded = await device.download(mediaRes.bytes.$stream)
    expect(Buffer.from(downloaded)).toEqual(mediaBytes.subarray(100, 100 + BYTES_PER_FRAME + 50))

    // 2. media.read rejects offset past file size.
    await expect(
      (device.port.request as (m: string, p: unknown) => Promise<unknown>)('media.read', {
        projectPath: dir,
        path: 'clip.bin',
        offset: mediaBytes.length + 1,
      }),
    ).rejects.toThrow(/past the end/i)

    // 3. media.read returns not_found when authorized path is a symlink (realpath mismatch).
    if (symlinkCreated) {
      const linkRes = await (device.port.request as (m: string, p: unknown) => Promise<unknown>)(
        'media.read',
        { projectPath: dir, path: 'link' },
      )
      expect(linkRes).toEqual({ kind: 'not_found' })
    }

    // 4. Device upload stream is assembled in Rust temp file, claimed into request, and deleted.
    const uploadPayload = Buffer.alloc(70 * 1024, 0x3c)
    const stream = await device.upload(uploadPayload, { chunk: 16 * 1024 })
    const putRes = await (device.port.request as (m: string, p: unknown) => Promise<unknown>)(
      'attachments.put',
      { data: { $stream: stream } },
    )
    expect(putRes).toEqual({ ok: true, size: uploadPayload.length })
    expect(receivedUploads).toHaveLength(1)
    expect(Buffer.from(receivedUploads[0]!)).toEqual(uploadPayload)
    await expect.poll(() => readdir(uploadsDir)).toEqual([])
  })
})
