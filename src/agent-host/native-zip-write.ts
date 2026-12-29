// Native host-kernel bridge for bounded, async ZIP32 archive writing.
// All host-side ZIP creation goes through the Rust host kernel and fails loudly if the binding is
// missing.

import { hostKernel } from './native-kernel'

export type NativeZipWriteKind = 'file' | 'directory' | 'symlink'
export type NativeZipWriteCompression = 'deflate' | 'store'

export interface NativeZipWriteEntryInput {
  path: string
  data: Uint8Array | string
  kind?: NativeZipWriteKind
  compression?: NativeZipWriteCompression
  mode?: number
  mtimeMs?: number
}

export interface NativeZipWriteNativeEntry {
  path: string
  data: Buffer
  kind?: NativeZipWriteKind
  compression?: NativeZipWriteCompression
  mode?: number
  mtimeMs?: number
}

export interface NativeZipWriteOptions {
  compression?: NativeZipWriteCompression
  level?: number
  maxEntries?: number
  maxTotalBytes?: number
  maxOutputBytes?: number
}

export interface NativeZipWriteKernel {
  writeZipBuffer(
    entries: NativeZipWriteNativeEntry[],
    options?: NativeZipWriteOptions,
  ): Promise<Buffer>
}

export type NativeZipWriteErrorCode = 'INVALID_ARG' | 'TOO_MANY_ENTRIES' | 'TOO_LARGE' | 'IO'

const ZIP_WRITE_ERROR_PREFIX = /^ZIP_WRITE_(INVALID_ARG|TOO_MANY_ENTRIES|TOO_LARGE|IO):\s*(.*)$/s

export class NativeZipWriteError extends Error {
  readonly code: NativeZipWriteErrorCode

  constructor(code: NativeZipWriteErrorCode, message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'NativeZipWriteError'
    this.code = code
  }
}

function normalizeNativeZipWriteError(error: unknown): Error {
  if (error instanceof NativeZipWriteError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  const match = ZIP_WRITE_ERROR_PREFIX.exec(err.message)
  if (!match) return err
  const code = match[1] as NativeZipWriteErrorCode
  const message = match[2] || err.message
  return new NativeZipWriteError(code, message, { cause: err })
}

function toEntryBuffer(data: Uint8Array | string): Buffer {
  if (typeof data === 'string') return Buffer.from(data, 'utf8')
  return Buffer.isBuffer(data) ? data : Buffer.from(data.buffer, data.byteOffset, data.byteLength)
}

/** Encodes entries into a portable ZIP32 archive buffer on the Rust host kernel blocking pool. */
export async function writeZipBuffer(
  entries: readonly NativeZipWriteEntryInput[],
  options?: NativeZipWriteOptions,
): Promise<Buffer> {
  const nativeEntries: NativeZipWriteNativeEntry[] = entries.map((entry) => ({
    path: entry.path,
    data: toEntryBuffer(entry.data),
    ...(entry.kind !== undefined ? { kind: entry.kind } : {}),
    ...(entry.compression !== undefined ? { compression: entry.compression } : {}),
    ...(entry.mode !== undefined ? { mode: entry.mode } : {}),
    ...(entry.mtimeMs !== undefined ? { mtimeMs: entry.mtimeMs } : {}),
  }))
  try {
    return await hostKernel().writeZipBuffer(nativeEntries, options)
  } catch (error) {
    throw normalizeNativeZipWriteError(error)
  }
}
