// Native host-kernel bridge for 2-byte big-endian length-prefixed Noise stream framing.
// Desktop live bundles run the Rust N-API framer directly without silent fallback;
// daemon builds and source tests run the matching JS implementation.

import { MAX_NOISE_MESSAGE } from '@shared/remote/noise'
import { hostKernel, nativeHost } from '../agent-host/native-kernel'

export const HEADER_BYTES = 2
export const DEFAULT_MAX_BUFFERED_BYTES = 4 * 1024 * 1024
export const MAX_CONFIGURED_BUFFER_BYTES = 64 * 1024 * 1024
export const STREAM_BUFFER_LIMIT_ERROR = 'Stream framer buffer limit exceeded'

const MAX_BATCH = 128

export interface StreamFramerHandle {
  readonly bufferedBytes: number
  push(chunk: Uint8Array): Uint8Array[]
  buffer(chunk: Uint8Array): void
  drain(): Uint8Array[]
  reset(): void
}

export interface NativeStreamKernel {
  encodeStreamFrame(payload: Uint8Array): Buffer
  NativeStreamFramer: new (maxBufferedBytes?: number) => StreamFramerHandle
}

function validateMaxBufferedBytes(maxBufferedBytes: number): number {
  if (
    !Number.isInteger(maxBufferedBytes) ||
    maxBufferedBytes < HEADER_BYTES ||
    maxBufferedBytes > MAX_CONFIGURED_BUFFER_BYTES
  ) {
    throw new RangeError('Invalid stream framer buffer limit')
  }
  return maxBufferedBytes
}

function activeStreamKernel(kernel?: NativeStreamKernel): NativeStreamKernel | undefined {
  if (kernel) return kernel
  if (!nativeHost) return undefined
  return hostKernel()
}

function encodeStreamFrameJs(payload: Uint8Array): Buffer {
  const framed = Buffer.allocUnsafe(HEADER_BYTES + payload.byteLength)
  framed.writeUInt16BE(payload.byteLength, 0)
  framed.set(payload, HEADER_BYTES)
  return framed
}

// Source and daemon builds keep a bounded byte buffer. While paused, thousands
// of small packets occupy this buffer without creating any per-packet objects.
class JsStreamFramer implements StreamFramerHandle {
  private bytes = new Uint8Array(0)
  private head = 0
  private end = 0

  constructor(private readonly limit: number) {}

  get bufferedBytes(): number {
    return this.end - this.head
  }

  reset(): void {
    this.head = this.end = 0
    this.bytes = new Uint8Array(0)
  }

  buffer(chunk: Uint8Array): void {
    if (!chunk.length) return
    const size = this.bufferedBytes + chunk.length
    if (size > this.limit) throw new Error(STREAM_BUFFER_LIMIT_ERROR)
    if (this.end + chunk.length > this.bytes.length) {
      const capacity = Math.min(this.limit, Math.max(size, this.bytes.length * 2, 4096))
      const bytes = size > this.bytes.length ? new Uint8Array(capacity) : this.bytes
      bytes.set(this.bytes.subarray(this.head, this.end))
      this.bytes = bytes
      this.end -= this.head
      this.head = 0
    }
    this.bytes.set(chunk, this.end)
    this.end += chunk.length
  }

  private decode(bytes: Uint8Array): { frames: Uint8Array[]; consumed: number } {
    let consumed = 0
    const frames: Uint8Array[] = []
    while (frames.length < MAX_BATCH && bytes.length - consumed >= HEADER_BYTES) {
      const start = consumed + HEADER_BYTES
      const end = start + (bytes[consumed]! << 8) + bytes[consumed + 1]!
      if (end > bytes.length) break
      frames.push(new Uint8Array(bytes.subarray(start, end)))
      consumed = end
    }
    return { frames, consumed }
  }

  drain(): Uint8Array[] {
    const { frames, consumed } = this.decode(this.bytes.subarray(this.head, this.end))
    this.head += consumed
    if (this.head === this.end) {
      this.head = this.end = 0
      if (this.bytes.length > 128 * 1024) this.reset()
    }
    return frames
  }

  push(chunk: Uint8Array): Uint8Array[] {
    if (this.bufferedBytes > 0) {
      this.buffer(chunk)
      return this.drain()
    }
    const { frames, consumed } = this.decode(chunk)
    this.buffer(chunk.subarray(consumed))
    return frames
  }
}

export function encodeStreamFrame(payload: Uint8Array, kernel?: NativeStreamKernel): Buffer {
  if (payload.byteLength > MAX_NOISE_MESSAGE) throw new RangeError('Noise message is too long')
  const native = activeStreamKernel(kernel)
  if (native) return native.encodeStreamFrame(payload)
  return encodeStreamFrameJs(payload)
}

export function createStreamFramer(
  maxBufferedBytes: number = DEFAULT_MAX_BUFFERED_BYTES,
  kernel?: NativeStreamKernel,
): StreamFramerHandle {
  const limit = validateMaxBufferedBytes(maxBufferedBytes)
  const native = activeStreamKernel(kernel)
  if (native) return new native.NativeStreamFramer(limit)
  return new JsStreamFramer(limit)
}

export function isStreamBufferLimitError(error: unknown): boolean {
  return error instanceof Error && error.message === STREAM_BUFFER_LIMIT_ERROR
}
