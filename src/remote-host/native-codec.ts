// Native host-kernel bridge for RFC 1951 raw DEFLATE compression and bounded
// decompression. All remote-host runtimes run compression/decompression
// asynchronously in the Rust host kernel without falling back to Node's zlib.

import { hostKernel } from '../agent-host/native-kernel'

export const MAX_CODEC_BYTES = 64 * 1024 * 1024

const CODEC_ERROR_PREFIX = 'CODEC: '

export interface NativeRemoteCodecKernel {
  deflateRaw(input: Uint8Array): Promise<Uint8Array>
  inflateRaw(input: Uint8Array, maxOutputBytes: number): Promise<Uint8Array | null>
}

/** Error raised by the Rust raw DEFLATE codec for invalid or oversized payloads. */
export class RemoteCodecError extends Error {
  constructor(message: string) {
    super(message)
    this.name = 'RemoteCodecError'
  }
}

function toExactUint8Array(bytes: Uint8Array): Uint8Array {
  if (
    bytes instanceof Uint8Array &&
    !Buffer.isBuffer(bytes) &&
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength
  ) {
    return bytes
  }
  return new Uint8Array(bytes)
}

function rethrowCodecError(error: unknown): never {
  if (error instanceof Error && error.message.startsWith(CODEC_ERROR_PREFIX)) {
    throw new RemoteCodecError(error.message.slice(CODEC_ERROR_PREFIX.length))
  }
  throw error
}

function validateInflateLimit(limit: number): number | null {
  if (typeof limit !== 'number' || Number.isNaN(limit) || limit < 0) return null
  if (!Number.isSafeInteger(limit) || limit > MAX_CODEC_BYTES) {
    throw new RangeError('Invalid inflate output limit')
  }
  return limit
}

/** Compresses `body` using RFC 1951 raw DEFLATE asynchronously in the Rust host kernel. */
export async function deflateRaw(
  body: Uint8Array,
  kernel?: NativeRemoteCodecKernel,
): Promise<Uint8Array> {
  if (body.byteLength > MAX_CODEC_BYTES) {
    throw new RemoteCodecError('Raw deflate input exceeds limit')
  }
  const binding = kernel ?? hostKernel()
  try {
    return toExactUint8Array(await binding.deflateRaw(body))
  } catch (error) {
    rethrowCodecError(error)
  }
}

/**
 * Decompresses RFC 1951 raw DEFLATE `body` asynchronously in the Rust host kernel.
 * Returns `null` as soon as the output would exceed `limit` bytes.
 */
export async function inflateRaw(
  body: Uint8Array,
  limit: number,
  kernel?: NativeRemoteCodecKernel,
): Promise<Uint8Array | null> {
  const checked = validateInflateLimit(limit)
  if (checked === null) return null
  const binding = kernel ?? hostKernel()
  try {
    const result = await binding.inflateRaw(body, checked)
    return result === null ? null : toExactUint8Array(result)
  } catch (error) {
    rethrowCodecError(error)
  }
}
