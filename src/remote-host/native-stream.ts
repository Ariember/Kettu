// Native host-kernel bridge for 2-byte big-endian length-prefixed Noise stream framing.
// All host runtimes use the Rust N-API framer directly without fallback.

import { MAX_NOISE_MESSAGE } from '@shared/remote/noise'
import { hostKernel } from '../agent-host/native-kernel'

export const HEADER_BYTES = 2
export const DEFAULT_MAX_BUFFERED_BYTES = 4 * 1024 * 1024
export const MAX_CONFIGURED_BUFFER_BYTES = 64 * 1024 * 1024
export const STREAM_BUFFER_LIMIT_ERROR = 'Stream framer buffer limit exceeded'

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

export function encodeStreamFrame(payload: Uint8Array, kernel?: NativeStreamKernel): Buffer {
  if (payload.byteLength > MAX_NOISE_MESSAGE) throw new RangeError('Noise message is too long')
  return (kernel ?? hostKernel()).encodeStreamFrame(payload)
}

export function createStreamFramer(
  maxBufferedBytes: number = DEFAULT_MAX_BUFFERED_BYTES,
  kernel?: NativeStreamKernel,
): StreamFramerHandle {
  const limit = validateMaxBufferedBytes(maxBufferedBytes)
  return new (kernel ?? hostKernel()).NativeStreamFramer(limit)
}

export function isStreamBufferLimitError(error: unknown): boolean {
  return error instanceof Error && error.message === STREAM_BUFFER_LIMIT_ERROR
}
