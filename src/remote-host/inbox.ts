// Built-in streaming file inbox primitive (core:inbox) and client streaming helpers.
// Protocol framing, per-device concurrency, disk headroom checks, and interactive confirmation
// stay in Node; file staging, symlink/hardlink checks, resume prefix hashing, streaming writes,
// sidecar persistence, and atomic collision-safe finalization run in the Rust host kernel.

import { createHash, randomUUID } from 'node:crypto'
import { statfs } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { PortRequestError } from '@shared/port-rpc'
import type { LaneTarget } from '@shared/remote/data-lane'
import type { PairedDevice } from '@shared/remote/device'
import {
  encodeInboxControlFrame,
  INBOX_MAX_CONTROL_FRAME_BYTES,
  INBOX_SEND_TIMEOUT_MS,
  parseInboxCompleteReply,
  parseInboxOffer,
  parseInboxOfferReply,
  sanitizeInboxFilename,
  type InboxCompleteErrorCode,
  type InboxCompleteReply,
  type InboxErrorCode,
  type InboxOffer,
  type InboxOfferReply,
  type InboxRecentItem,
} from '@shared/remote/inbox'
import type { MuxStream } from '@shared/remote/stream-mux'
import {
  DEFAULT_INBOX_DIR_NAME,
  DEFAULT_REMOTE_INBOX_SETTINGS,
  type RemoteInboxSettings,
} from '@shared/settings'
import type { LogFn } from '../agent-host/storage'
import type { DataLaneRouter, IncomingLaneRequest, OpenDataStreamOptions } from './data-lane'
import {
  isNativeInboxError,
  openInboxReceiver,
  probeInboxTransfer,
  type NativeInboxReceiverHandle,
} from './native-inbox'
import {
  isNativeTransferError,
  openTransferDownload,
  TRANSFER_CHUNK_BYTES,
  type NativeTransferReaderHandle,
} from './native-transfer'

const SEND_CHUNK_BYTES = TRANSFER_CHUNK_BYTES
const MAX_SEND_CHUNK_BYTES = 1024 * 1024
const DEFAULT_MAX_CONCURRENT_PER_DEVICE = 8
const MAX_RECENT_INBOX_ITEMS = 10

const textDecoder = new TextDecoder()

export type InboxOpenDataStreamFn = (
  hostId: string,
  target: LaneTarget,
  meta?: Record<string, unknown>,
  options?: OpenDataStreamOptions,
) => Promise<MuxStream>

/** Structured inbox transfer error carrying a protocol-level error code. */
export class InboxTransferError extends Error {
  constructor(
    readonly code: InboxErrorCode,
    message?: string,
  ) {
    super(message ?? `Inbox transfer failed (${code})`)
    this.name = 'InboxTransferError'
  }
}

export interface InboxReceivedEvent {
  device: PairedDevice
  offer: InboxOffer
  savedName: string
  savedPath: string
  bytesWritten: number
}

export interface HostInboxServiceOptions {
  /** Reads live inbox settings (target directory, confirmation toggle, minimum disk headroom). */
  getConfig: () => RemoteInboxSettings
  /** Default inbox root when `config.dir === null`; defaults to `~/Downloads/Kettu Drop`. */
  defaultInboxDir?: () => string
  /** Injectable free-disk-space probe in bytes; defaults to `fs.promises.statfs`. */
  checkDiskFreeBytes?: (dirPath: string) => Promise<number>
  /**
   * Explicit host confirmation hook when `config.requireConfirm === true`; fail-closed if unset.
   * `signal` aborts once the answer no longer matters: the sender cancelled, or time ran out.
   */
  requestConfirmation?: RequestInboxConfirmation
  /** Confirmation timeout in milliseconds (defaults to sender timeout); timeout declines the transfer. */
  confirmTimeoutMs?: number
  /** Maximum concurrent inbox transfers per paired device (default 8). */
  maxConcurrentPerDevice?: number
  /** Optional callback fired after verification and atomic publication succeed. */
  onReceived?: (event: InboxReceivedEvent) => void
  log?: LogFn
}

const defaultInboxDirFn = (): string => path.join(os.homedir(), 'Downloads', DEFAULT_INBOX_DIR_NAME)

async function defaultCheckDiskFreeBytes(dirPath: string): Promise<number> {
  const stats = await statfs(dirPath)
  const avail = Number(stats.bavail) * Number(stats.bsize)
  if (!Number.isFinite(avail) || avail < 0) {
    throw new Error('Could not determine available disk space')
  }
  return avail
}

function abortReasonError(signal: AbortSignal): Error {
  return signal.reason instanceof Error ? signal.reason : new Error('Aborted')
}

function mapNativeWriteError(error: unknown, fallbackMessage: string): InboxTransferError {
  if (error instanceof InboxTransferError) return error
  if (isNativeInboxError(error)) {
    const code: InboxCompleteErrorCode =
      error.code === 'size_overflow' || error.code === 'disk_full' ? error.code : 'io_error'
    return new InboxTransferError(code, error.message || fallbackMessage)
  }
  return new InboxTransferError(
    'io_error',
    error instanceof Error && error.message ? error.message : fallbackMessage,
  )
}

function mapNativeFinalizeError(error: unknown): {
  code: InboxCompleteErrorCode
  message: string
} {
  if (isNativeInboxError(error)) {
    switch (error.code) {
      case 'size_mismatch':
      case 'hash_mismatch':
      case 'disk_full':
      case 'size_overflow':
        return { code: error.code, message: error.message }
      default:
        return { code: 'io_error', message: error.message }
    }
  }
  return {
    code: 'io_error',
    message:
      error instanceof Error && error.message ? error.message : 'Failed to finalize inbox file',
  }
}

async function waitWithTimeout<T>(promise: Promise<T>, timeoutMs: number, fallback: T): Promise<T> {
  if (timeoutMs <= 0) return promise
  let timer: ReturnType<typeof setTimeout> | null = null
  const timeout = new Promise<T>((resolve) => {
    timer = setTimeout(() => resolve(fallback), timeoutMs)
    timer.unref?.()
  })
  try {
    return await Promise.race([promise, timeout])
  } finally {
    if (timer) clearTimeout(timer)
  }
}

export type RequestInboxConfirmation = (
  offer: InboxOffer,
  device: PairedDevice,
  signal: AbortSignal,
) => Promise<boolean>

/**
 * Asks the user of this computer about `offer`. No answer in time or a failed question declines it,
 * and a sender that cancels withdraws the question.
 */
export async function askToReceive(
  requestConfirmation: RequestInboxConfirmation,
  offer: InboxOffer,
  device: PairedDevice,
  stream: MuxStream,
  timeoutMs: number,
): Promise<'accepted' | 'declined' | 'cancelled'> {
  // The sender may already have cancelled: do not ask about it.
  if (stream.closed) return 'cancelled'
  const asking = new AbortController()
  let confirmed: boolean
  try {
    confirmed = await waitWithTimeout(
      Promise.race([
        requestConfirmation(offer, device, asking.signal),
        stream.done.then(() => false),
      ]),
      timeoutMs,
      false,
    )
  } catch {
    confirmed = false
  } finally {
    asking.abort()
  }
  if (stream.closed) return 'cancelled'
  return confirmed ? 'accepted' : 'declined'
}

/**
 * Host streaming file inbox service mounted on `DataLaneRouter` under `core:inbox`.
 */
export class HostInboxService {
  private readonly activeTransfers = new Set<string>()
  private readonly concurrentByDevice = new Map<string, number>()
  private readonly recentItems: InboxRecentItem[] = []
  private readonly defaultInboxDir: () => string
  private readonly checkDiskFreeBytes: (dirPath: string) => Promise<number>
  private readonly confirmTimeoutMs: number
  private readonly maxConcurrentPerDevice: number

  constructor(private readonly options: HostInboxServiceOptions) {
    this.defaultInboxDir = options.defaultInboxDir ?? defaultInboxDirFn
    this.checkDiskFreeBytes = options.checkDiskFreeBytes ?? defaultCheckDiskFreeBytes
    this.confirmTimeoutMs = options.confirmTimeoutMs ?? INBOX_SEND_TIMEOUT_MS
    this.maxConcurrentPerDevice =
      options.maxConcurrentPerDevice ?? DEFAULT_MAX_CONCURRENT_PER_DEVICE
  }

  /** Registers `core:inbox` on the Data Lane router and returns an unregister callback. */
  register(router: DataLaneRouter): () => void {
    return router.registerCore('inbox', (request) => this.handleInbox(request))
  }

  /** Number of currently active inbox transfers. */
  get activeCount(): number {
    return this.activeTransfers.size
  }

  /** Returns the currently configured inbox directory path. */
  getResolvedDir(): string {
    const config = this.options.getConfig() ?? DEFAULT_REMOTE_INBOX_SETTINGS
    return config.dir ?? this.defaultInboxDir()
  }

  /** Returns recently verified and finalized inbox items (newest first). */
  listRecent(): InboxRecentItem[] {
    return this.recentItems.map((item) => ({ ...item }))
  }

  private async replyAndEnd(
    stream: MuxStream,
    frame: InboxOfferReply | InboxCompleteReply,
  ): Promise<void> {
    if (stream.closed || stream.localEnded) return
    try {
      await stream.write(encodeInboxControlFrame(frame))
      await stream.end()
    } catch {
      if (!stream.closed) void stream.cancel().catch(() => {})
    }
  }

  private async handleInbox(request: IncomingLaneRequest): Promise<void> {
    const deviceId = request.device.id
    const currentDeviceCount = this.concurrentByDevice.get(deviceId) ?? 0
    if (currentDeviceCount >= this.maxConcurrentPerDevice) {
      request.reject({
        code: 'busy',
        message: `Device exceeded maximum concurrent inbox transfers (${this.maxConcurrentPerDevice})`,
      })
      return
    }

    const stream = request.accept()
    this.concurrentByDevice.set(deviceId, currentDeviceCount + 1)

    let transferLockKey: string | null = null
    const releaseDeviceSlot = (): void => {
      const remaining = (this.concurrentByDevice.get(deviceId) ?? 1) - 1
      if (remaining > 0) this.concurrentByDevice.set(deviceId, remaining)
      else this.concurrentByDevice.delete(deviceId)
      if (transferLockKey) {
        this.activeTransfers.delete(transferLockKey)
        transferLockKey = null
      }
    }

    try {
      const parsedOffer = parseInboxOffer(request.meta)
      if (!parsedOffer.ok) {
        await this.replyAndEnd(stream, {
          ok: false,
          error: parsedOffer.error,
          message: parsedOffer.message,
        })
        return
      }
      const offer = parsedOffer.offer

      if (path.basename(offer.filename) !== offer.filename) {
        await this.replyAndEnd(stream, {
          ok: false,
          error: 'invalid_filename',
          message: 'Inbox filename must not contain directory components',
        })
        return
      }

      const config = this.options.getConfig() ?? DEFAULT_REMOTE_INBOX_SETTINGS
      const configuredRoot = config.dir ?? this.defaultInboxDir()

      let realRoot: string
      let resumeOffset: number
      try {
        const probe = await probeInboxTransfer({
          rootDir: configuredRoot,
          transferId: offer.transferId,
          filename: offer.filename,
          sizeBytes: offer.sizeBytes,
          sha256: offer.sha256,
          deviceId,
        })
        realRoot = probe.realRoot
        resumeOffset = probe.resumeOffset
      } catch (error) {
        const errorCode = isNativeInboxError(error, 'invalid_filename')
          ? 'invalid_filename'
          : 'io_error'
        await this.replyAndEnd(stream, {
          ok: false,
          error: errorCode,
          message:
            error instanceof Error && error.message
              ? error.message
              : 'Could not prepare inbox directory',
        })
        return
      }

      transferLockKey = `${realRoot}\0${offer.transferId}`
      if (this.activeTransfers.has(transferLockKey)) {
        transferLockKey = null
        await this.replyAndEnd(stream, {
          ok: false,
          error: 'busy',
          message: `Transfer ${offer.transferId} is already in progress`,
        })
        return
      }
      this.activeTransfers.add(transferLockKey)

      const remainingBytes = offer.sizeBytes - resumeOffset

      let freeBytes: number
      try {
        freeBytes = await this.checkDiskFreeBytes(realRoot)
      } catch (error) {
        await this.replyAndEnd(stream, {
          ok: false,
          error: 'io_error',
          message:
            error instanceof Error && error.message
              ? error.message
              : 'Failed to check disk free space',
        })
        return
      }

      if (freeBytes < remainingBytes || freeBytes - remainingBytes < config.minFreeBytes) {
        await this.replyAndEnd(stream, {
          ok: false,
          error: 'disk_full',
          message: 'Insufficient disk space headroom in inbox directory',
        })
        return
      }

      if (config.requireConfirm) {
        if (!this.options.requestConfirmation) {
          await this.replyAndEnd(stream, {
            ok: false,
            error: 'declined',
            message: 'Host requires confirmation for inbox transfers',
          })
          return
        }
        const answer = await askToReceive(
          this.options.requestConfirmation,
          offer,
          request.device,
          stream,
          this.confirmTimeoutMs,
        )
        // A cancelled transfer frees its lock and slot now, even if the approval came with it.
        if (answer === 'cancelled') return
        if (answer === 'declined') {
          await this.replyAndEnd(stream, {
            ok: false,
            error: 'declined',
            message: 'Inbox transfer declined or timed out',
          })
          return
        }
      }

      let receiver: NativeInboxReceiverHandle
      try {
        receiver = await openInboxReceiver({
          realRoot,
          transferId: offer.transferId,
          filename: offer.filename,
          sizeBytes: offer.sizeBytes,
          sha256: offer.sha256,
          deviceId,
          expectedResumeOffset: resumeOffset,
        })
      } catch (error) {
        const errorCode = isNativeInboxError(error, 'invalid_filename')
          ? 'invalid_filename'
          : isNativeInboxError(error, 'disk_full')
            ? 'disk_full'
            : 'io_error'
        await this.replyAndEnd(stream, {
          ok: false,
          error: errorCode,
          message:
            error instanceof Error && error.message
              ? error.message
              : 'Failed to open inbox part file',
        })
        return
      }

      await this.receiveAndFinalize(stream, offer, request.device, receiver)
    } finally {
      releaseDeviceSlot()
    }
  }

  private async receiveAndFinalize(
    stream: MuxStream,
    offer: InboxOffer,
    device: PairedDevice,
    receiver: NativeInboxReceiverHandle,
  ): Promise<void> {
    const resumeOffset = receiver.resumeOffset
    let bytesReceived = resumeOffset
    let writeError: InboxTransferError | null = null
    let aborted = false
    let remoteEnded = false
    let writeChain: Promise<void> = Promise.resolve()

    let resolveStreamDone!: () => void
    const streamDone = new Promise<void>((resolve) => {
      resolveStreamDone = resolve
    })

    // Bind stream handlers before sending `{ ok: true, resumeOffset }` to avoid racing first chunk.
    stream.onData((chunk) => {
      if (aborted || writeError || chunk.length === 0) return
      bytesReceived += chunk.length
      if (bytesReceived > offer.sizeBytes) {
        writeError = new InboxTransferError(
          'size_overflow',
          `Incoming bytes (${bytesReceived}) exceeded declared sizeBytes (${offer.sizeBytes})`,
        )
        resolveStreamDone()
        return
      }
      const copy = chunk.slice()
      writeChain = writeChain.then(async () => {
        if (writeError) return
        try {
          await receiver.writeChunk(copy)
          // Release flow-control credits only after disk persistence so disk speed drives backpressure.
          stream.consume(copy.length)
        } catch (error) {
          writeError = mapNativeWriteError(error, 'Failed to write chunk to disk')
          resolveStreamDone()
        }
      })
    })

    stream.onEnd(() => {
      remoteEnded = true
      resolveStreamDone()
    })

    stream.onClose(() => {
      if (!remoteEnded) aborted = true
      resolveStreamDone()
    })

    try {
      try {
        await stream.write(encodeInboxControlFrame({ ok: true, resumeOffset }))
      } catch {
        aborted = true
        resolveStreamDone()
      }

      await streamDone
      await writeChain.catch(() => {})

      if (writeError) {
        const err: InboxTransferError = writeError
        if (err.code === 'size_overflow') {
          await receiver.discard().catch(() => {})
        } else {
          await receiver.closeKeep().catch(() => {})
        }
        await this.replyAndEnd(stream, {
          done: false,
          error: err.code === 'size_overflow' || err.code === 'disk_full' ? err.code : 'io_error',
          message: err.message,
        })
        return
      }

      if (aborted || !remoteEnded) {
        await receiver.closeKeep().catch(() => {})
        this.options.log?.(
          'info',
          `Inbox transfer ${offer.transferId} interrupted at ${receiver.bytesWritten}/${offer.sizeBytes} bytes; partial file kept for resume`,
        )
        return
      }

      try {
        const { savedName, savedPath, bytesWritten, sha256 } = await receiver.finalize()
        await this.replyAndEnd(stream, {
          done: true,
          savedName,
          bytesWritten,
          sha256,
        })
        const receivedItem: InboxRecentItem = {
          transferId: offer.transferId,
          filename: savedName,
          savedPath,
          sizeBytes: bytesWritten,
          deviceId: device.id,
          deviceName: device.name || device.id,
          receivedAt: Date.now(),
          sha256Verified: true,
        }
        this.recentItems.unshift(receivedItem)
        if (this.recentItems.length > MAX_RECENT_INBOX_ITEMS) {
          this.recentItems.length = MAX_RECENT_INBOX_ITEMS
        }
        this.options.onReceived?.({
          device,
          offer,
          savedName,
          savedPath,
          bytesWritten,
        })
      } catch (error) {
        const { code, message } = mapNativeFinalizeError(error)
        await this.replyAndEnd(stream, {
          done: false,
          error: code,
          message,
        })
      }
    } finally {
      await receiver.closeKeep().catch(() => {})
    }
  }
}

/** Lightweight NDJSON line reader over `MuxStream` preserving control-frame boundaries. */
class MuxLineReader {
  private readonly chunks: Uint8Array[] = []
  private bufferedBytes = 0
  private readonly readyLines: string[] = []
  private readonly waiters: Array<{
    resolve: (line: string) => void
    reject: (error: Error) => void
  }> = []
  private ended = false
  private closedError: Error | null = null

  constructor(private readonly stream: MuxStream) {
    stream.onData((chunk) => this.push(chunk))
    stream.onEnd(() => {
      this.ended = true
      this.flushTailIfAny()
      this.failWaiters(new Error('Inbox control stream ended before reply'))
    })
    stream.onClose((error) => {
      this.ended = true
      const err = error
        ? new PortRequestError(error)
        : new Error('Inbox control stream closed before reply')
      this.closedError = err
      this.failWaiters(err)
    })
  }

  readLine(signal?: AbortSignal): Promise<string> {
    if (this.readyLines.length > 0) {
      return Promise.resolve(this.readyLines.shift()!)
    }
    if (this.closedError) return Promise.reject(this.closedError)
    if (this.ended) return Promise.reject(new Error('Inbox control stream ended before reply'))
    if (signal?.aborted) {
      return Promise.reject(
        signal.reason instanceof Error ? signal.reason : new Error('Inbox transfer aborted'),
      )
    }

    return new Promise<string>((resolve, reject) => {
      const waiter = {
        resolve: (line: string) => {
          cleanup()
          resolve(line)
        },
        reject: (err: Error) => {
          cleanup()
          reject(err)
        },
      }
      const onAbort = (): void => {
        const idx = this.waiters.indexOf(waiter)
        if (idx >= 0) this.waiters.splice(idx, 1)
        reject(
          signal?.reason instanceof Error ? signal.reason : new Error('Inbox transfer aborted'),
        )
      }
      const cleanup = (): void => {
        signal?.removeEventListener('abort', onAbort)
      }
      signal?.addEventListener('abort', onAbort, { once: true })
      this.waiters.push(waiter)
    })
  }

  private push(chunk: Uint8Array): void {
    this.stream.consume(chunk.length)
    let start = 0
    for (let i = 0; i < chunk.length; i++) {
      if (chunk[i] === 0x0a) {
        const tail = chunk.subarray(start, i)
        if (this.bufferedBytes + tail.length > INBOX_MAX_CONTROL_FRAME_BYTES) {
          this.closedError = new Error('Inbox control frame exceeded maximum length')
          this.failWaiters(this.closedError)
          return
        }
        const combined = this.takeBuffered(tail)
        this.deliverLine(textDecoder.decode(combined))
        start = i + 1
      }
    }
    if (start < chunk.length) {
      const rest = chunk.subarray(start)
      if (this.bufferedBytes + rest.length > INBOX_MAX_CONTROL_FRAME_BYTES) {
        this.closedError = new Error('Inbox control frame exceeded maximum length')
        this.failWaiters(this.closedError)
        return
      }
      this.chunks.push(rest.slice())
      this.bufferedBytes += rest.length
    }
  }

  private flushTailIfAny(): void {
    if (this.bufferedBytes === 0) return
    const combined = this.takeBuffered(new Uint8Array(0))
    const text = textDecoder.decode(combined).trim()
    if (text) this.deliverLine(text)
  }

  private takeBuffered(tail: Uint8Array): Uint8Array {
    const out = new Uint8Array(this.bufferedBytes + tail.length)
    let offset = 0
    for (const part of this.chunks) {
      out.set(part, offset)
      offset += part.length
    }
    out.set(tail, offset)
    this.chunks.length = 0
    this.bufferedBytes = 0
    return out
  }

  private deliverLine(line: string): void {
    const waiter = this.waiters.shift()
    if (waiter) waiter.resolve(line)
    else this.readyLines.push(line)
  }

  private failWaiters(error: Error): void {
    for (const waiter of this.waiters.splice(0)) {
      waiter.reject(error)
    }
  }
}

/** Computes the streaming lowercase hex SHA-256 digest of a local file via the native reader. */
export async function computeFileSha256(filePath: string, signal?: AbortSignal): Promise<string> {
  if (signal?.aborted) {
    throw abortReasonError(signal)
  }
  const reader = await openTransferDownload(filePath)
  const onAbort = (): void => {
    reader.cancel()
  }
  signal?.addEventListener('abort', onAbort, { once: true })
  try {
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }
    const digest = await reader.hashSha256()
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }
    return digest
  } catch (error) {
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }
    throw error
  } finally {
    signal?.removeEventListener('abort', onAbort)
    await reader.close().catch(() => {})
  }
}

/** Computes the lowercase hex SHA-256 digest of an in-memory byte buffer. */
export function computeBytesSha256(bytes: Uint8Array): string {
  return createHash('sha256').update(bytes).digest('hex')
}

export interface InboxSendProgress {
  transferId: string
  sentBytes: number
  totalBytes: number
  resumeOffset: number
}

export interface SendFileToInboxOptions {
  /** Optional transfer ID (reuse across retries for resume); defaults to a fresh UUID. */
  transferId?: string
  /** Optional filename presented to the host; defaults to `path.basename(filePath)`. */
  filename?: string
  /** Optional MIME type hint. */
  mimeType?: string
  /** Optional precomputed SHA-256 hex digest to skip re-hashing on retry. */
  sha256?: string
  /** Streaming read chunk size in bytes; defaults to 64 KiB. */
  chunkBytes?: number
  /** Progress callback invoked on resume offset and after each chunk write. */
  onProgress?: (progress: InboxSendProgress) => void
  /** Optional cancellation signal. */
  signal?: AbortSignal
  /** Options forwarded to `openDataStream`. */
  streamOptions?: OpenDataStreamOptions
}

export interface SendBytesToInboxOptions {
  /** Destination filename sent in the inbox offer. */
  filename: string
  /** Optional transfer ID (generated automatically if omitted). */
  transferId?: string
  /** Optional MIME type hint. */
  mimeType?: string
  /** Optional precomputed SHA-256 hex digest. */
  sha256?: string
  /** Streaming write chunk size in bytes; defaults to 64 KiB. */
  chunkBytes?: number
  /** Progress callback invoked on resume offset and after each chunk write. */
  onProgress?: (progress: InboxSendProgress) => void
  /** Optional cancellation signal. */
  signal?: AbortSignal
  /** Options forwarded to `openDataStream`. */
  streamOptions?: OpenDataStreamOptions
}

export interface InboxSendResult {
  transferId: string
  savedName: string
  bytesWritten: number
  sha256: string
  resumedFrom: number
}

async function streamSourceToInbox(
  openDataStream: InboxOpenDataStreamFn,
  hostId: string,
  params: {
    transferId: string
    filename: string
    sizeBytes: number
    sha256: string
    mimeType?: string
    onProgress?: (progress: InboxSendProgress) => void
    signal?: AbortSignal
    streamOptions?: OpenDataStreamOptions
    writeFrom: (
      stream: MuxStream,
      resumeOffset: number,
      onSent: (sentBytes: number) => void,
    ) => Promise<void>
  },
): Promise<InboxSendResult> {
  const { signal, transferId, filename, sizeBytes, sha256 } = params
  if (signal?.aborted) {
    throw abortReasonError(signal)
  }

  const offer: InboxOffer = {
    transferId,
    filename,
    sizeBytes,
    sha256,
    ...(params.mimeType !== undefined ? { mimeType: params.mimeType } : {}),
  }

  const stream = await openDataStream(
    hostId,
    { kind: 'core', service: 'inbox' },
    offer as unknown as Record<string, unknown>,
    {
      ...params.streamOptions,
      ...(signal ? { signal } : {}),
    },
  )

  const reader = new MuxLineReader(stream)

  try {
    // 1. Wait for the host's OfferReply control frame.
    const offerLine = await reader.readLine(signal)
    let rawOfferReply: unknown
    try {
      rawOfferReply = JSON.parse(offerLine)
    } catch {
      throw new InboxTransferError('io_error', 'Host returned invalid JSON for inbox offer reply')
    }
    const offerReply = parseInboxOfferReply(rawOfferReply)
    if (!offerReply) {
      throw new InboxTransferError('io_error', 'Host returned malformed inbox offer reply')
    }
    if (!offerReply.ok) {
      throw new InboxTransferError(offerReply.error, offerReply.message)
    }

    const resumeOffset = offerReply.resumeOffset
    if (resumeOffset > sizeBytes) {
      throw new InboxTransferError(
        'size_overflow',
        `Host resumeOffset (${resumeOffset}) exceeded local file size (${sizeBytes})`,
      )
    }

    params.onProgress?.({
      transferId,
      sentBytes: resumeOffset,
      totalBytes: sizeBytes,
      resumeOffset,
    })

    // 2. Stream remaining payload bytes starting at resumeOffset.
    if (resumeOffset < sizeBytes) {
      await params.writeFrom(stream, resumeOffset, (sentBytes) => {
        params.onProgress?.({ transferId, sentBytes, totalBytes: sizeBytes, resumeOffset })
      })
    }

    // 3. Half-close the outbound stream so the host verifies SHA-256 and finalizes the file.
    await stream.end()

    // 4. Read the host's final CompleteReply frame.
    const completeLine = await reader.readLine(signal)
    let rawCompleteReply: unknown
    try {
      rawCompleteReply = JSON.parse(completeLine)
    } catch {
      throw new InboxTransferError('io_error', 'Host returned invalid JSON for inbox completion')
    }
    const completeReply = parseInboxCompleteReply(rawCompleteReply)
    if (!completeReply) {
      throw new InboxTransferError('io_error', 'Host returned malformed inbox completion reply')
    }
    if (!completeReply.done) {
      throw new InboxTransferError(completeReply.error, completeReply.message)
    }

    return {
      transferId,
      savedName: completeReply.savedName,
      bytesWritten: completeReply.bytesWritten,
      sha256: completeReply.sha256,
      resumedFrom: resumeOffset,
    }
  } catch (error) {
    if (!stream.closed) {
      await stream.cancel().catch(() => {})
    }
    throw error
  }
}

/**
 * Streams an in-memory bounded byte buffer directly to a paired host's `core:inbox` without
 * accessing any local filesystem path.
 */
export async function sendBytesToInbox(
  openDataStream: InboxOpenDataStreamFn,
  hostId: string,
  bytes: Uint8Array,
  options: SendBytesToInboxOptions,
): Promise<InboxSendResult> {
  const signal = options.signal
  if (signal?.aborted) {
    throw abortReasonError(signal)
  }
  if (!(bytes instanceof Uint8Array)) {
    throw new InboxTransferError('invalid_offer', 'Source payload must be a Uint8Array')
  }

  const sizeBytes = bytes.byteLength
  const transferId = options.transferId ?? randomUUID()
  const filename = options.filename
  const sha256 = options.sha256 ?? computeBytesSha256(bytes)
  const chunkBytes = Math.max(4096, options.chunkBytes ?? SEND_CHUNK_BYTES)

  return streamSourceToInbox(openDataStream, hostId, {
    transferId,
    filename,
    sizeBytes,
    sha256,
    ...(options.mimeType !== undefined ? { mimeType: options.mimeType } : {}),
    ...(options.onProgress ? { onProgress: options.onProgress } : {}),
    ...(signal ? { signal } : {}),
    ...(options.streamOptions ? { streamOptions: options.streamOptions } : {}),
    writeFrom: async (stream, resumeOffset, onSent) => {
      let sentBytes = resumeOffset
      while (sentBytes < sizeBytes) {
        if (signal?.aborted) {
          throw abortReasonError(signal)
        }
        const nextEnd = Math.min(sizeBytes, sentBytes + chunkBytes)
        const chunkCopy = Uint8Array.from(bytes.subarray(sentBytes, nextEnd))
        await stream.write(chunkCopy, signal ? { signal } : undefined)
        sentBytes = nextEnd
        onSent(sentBytes)
      }
    },
  })
}

/**
 * Streams a local file to a paired host's `core:inbox` using a single native reader handle
 * for metadata, SHA-256 hashing, and offset-based chunk streaming with resume support.
 */
export async function sendFileToInbox(
  openDataStream: InboxOpenDataStreamFn,
  hostId: string,
  filePath: string,
  options: SendFileToInboxOptions = {},
): Promise<InboxSendResult> {
  const signal = options.signal
  if (signal?.aborted) {
    throw abortReasonError(signal)
  }

  let reader: NativeTransferReaderHandle
  try {
    reader = await openTransferDownload(filePath)
  } catch (error) {
    if (isNativeTransferError(error, 'is_directory') || isNativeTransferError(error, 'not_file')) {
      throw new InboxTransferError('invalid_offer', 'Source path is not a regular file')
    }
    throw error
  }

  const onAbortReader = (): void => {
    reader.cancel()
  }
  signal?.addEventListener('abort', onAbortReader, { once: true })

  try {
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }

    const sizeBytes = reader.size
    const transferId = options.transferId ?? randomUUID()
    const rawFilename = options.filename ?? path.basename(filePath)
    // Preserve explicit caller filename (including malformed test inputs) for host validation.
    const filename =
      options.filename !== undefined
        ? rawFilename
        : (sanitizeInboxFilename(rawFilename) ?? rawFilename)
    const sha256 = options.sha256 ?? (await reader.hashSha256())
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }
    const chunkBytes = Math.min(
      Math.max(4096, options.chunkBytes ?? SEND_CHUNK_BYTES),
      MAX_SEND_CHUNK_BYTES,
    )

    return await streamSourceToInbox(openDataStream, hostId, {
      transferId,
      filename,
      sizeBytes,
      sha256,
      ...(options.mimeType !== undefined ? { mimeType: options.mimeType } : {}),
      ...(options.onProgress ? { onProgress: options.onProgress } : {}),
      ...(signal ? { signal } : {}),
      ...(options.streamOptions ? { streamOptions: options.streamOptions } : {}),
      writeFrom: async (stream, resumeOffset, onSent) => {
        let sentBytes = resumeOffset
        while (sentBytes < sizeBytes) {
          if (signal?.aborted) {
            throw abortReasonError(signal)
          }
          const toRead = Math.min(chunkBytes, sizeBytes - sentBytes)
          const chunk = await reader.readAt(sentBytes, toRead)
          if (signal?.aborted) {
            throw abortReasonError(signal)
          }
          if (chunk.byteLength < toRead) {
            throw new InboxTransferError(
              'size_mismatch',
              'Source file changed size during transfer',
            )
          }
          await stream.write(chunk, signal ? { signal } : undefined)
          sentBytes += chunk.byteLength
          onSent(sentBytes)
        }
      },
    })
  } catch (error) {
    if (signal?.aborted) {
      throw abortReasonError(signal)
    }
    throw error
  } finally {
    signal?.removeEventListener('abort', onAbortReader)
    await reader.close().catch(() => {})
  }
}
