// Native host-kernel bridge for bounded, read-only streaming ZIP and ZIP64 parsing.
// Callers set per-format limits and decide which paths and entry types to accept.

import { setImmediate as yieldToHost } from 'node:timers/promises'
import { hostKernel } from './native-kernel'

export type NativeZipEntryKind = 'file' | 'directory' | 'symlink' | 'other'

export interface NativeZipOpenOptions {
  maxEntries?: number
  maxTotalBytes?: number
  maxEntryBytes?: number
  maxCdBytes?: number
  stripMcpbSignature?: boolean
}

export interface NativeZipEntry {
  index: number
  path: string
  kind: NativeZipEntryKind
  mode: number
  uncompressedSize: number
}

export interface NativeZipReaderHandle {
  entries(start: number): NativeZipEntry[]
  openEntry(index: number, maxBytes?: number): Promise<void>
  readChunk(maxBytes?: number): Promise<Buffer | null>
  close(): Promise<void>
}

export interface NativeZipKernel {
  openZipFile(path: string, options?: NativeZipOpenOptions): Promise<NativeZipReaderHandle>
  openZipBuffer(data: Buffer, options?: NativeZipOpenOptions): Promise<NativeZipReaderHandle>
}

export type NativeZipErrorCode =
  | 'TOO_MANY_ENTRIES'
  | 'ENTRY_TOO_LARGE'
  | 'TOTAL_TOO_LARGE'
  | 'DECLARED_SIZE_EXCEEDED'
  | 'CD_TOO_LARGE'
  | 'CRC_MISMATCH'
  | 'UNSUPPORTED'
  | 'CORRUPT_STREAM'
  | 'CORRUPT'
  | 'CLOSED'
  | 'IO'

const ZIP_ERROR_PREFIX =
  /^ZIP_(TOO_MANY_ENTRIES|ENTRY_TOO_LARGE|TOTAL_TOO_LARGE|DECLARED_SIZE_EXCEEDED|CD_TOO_LARGE|CRC_MISMATCH|UNSUPPORTED|CORRUPT_STREAM|CORRUPT|CLOSED|IO):\s*(.*)$/s

export class NativeZipError extends Error {
  readonly code: NativeZipErrorCode

  constructor(code: NativeZipErrorCode, message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'NativeZipError'
    this.code = code
  }

  get exceedsSizeLimit(): boolean {
    return (
      this.code === 'ENTRY_TOO_LARGE' ||
      this.code === 'TOTAL_TOO_LARGE' ||
      this.code === 'DECLARED_SIZE_EXCEEDED'
    )
  }
}

function normalizeNativeZipError(error: unknown): Error {
  if (error instanceof NativeZipError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  const match = ZIP_ERROR_PREFIX.exec(err.message)
  if (!match) return err
  const code = match[1] as NativeZipErrorCode
  const message = match[2] || err.message
  return new NativeZipError(code, message, { cause: err })
}

async function read<T>(operation: Promise<T>): Promise<T> {
  try {
    return await operation
  } catch (error) {
    throw normalizeNativeZipError(error)
  }
}

async function wrapReader(
  operation: Promise<NativeZipReaderHandle>,
): Promise<NativeZipReaderHandle> {
  const handle = await read(operation)
  return {
    entries: (start) => {
      try {
        return handle.entries(start)
      } catch (error) {
        throw normalizeNativeZipError(error)
      }
    },
    openEntry: (index, maxBytes) => read(handle.openEntry(index, maxBytes)),
    readChunk: (maxBytes) => read(handle.readChunk(maxBytes)),
    close: () => read(handle.close()),
  }
}

export function openZipFile(
  file: string,
  options?: NativeZipOpenOptions,
): Promise<NativeZipReaderHandle> {
  return wrapReader(hostKernel().openZipFile(file, options))
}

export function openZipBuffer(
  data: Uint8Array,
  options?: NativeZipOpenOptions,
): Promise<NativeZipReaderHandle> {
  const buffer = Buffer.isBuffer(data)
    ? data
    : Buffer.from(data.buffer, data.byteOffset, data.byteLength)
  return wrapReader(hostKernel().openZipBuffer(buffer, options))
}

/** Bound the time spent inspecting a large central directory in one turn of the host loop. */
export async function* zipPages(reader: NativeZipReaderHandle): AsyncGenerator<NativeZipEntry[]> {
  for (let offset = 0; ;) {
    const page = reader.entries(offset)
    if (page.length === 0) return
    if (offset > 0) await yieldToHost()
    yield page
    offset += page.length
  }
}

/**
 * Reads a single ZIP entry to EOF, enforcing `maxBytes` and Rust-side size and CRC-32 checks.
 * Always drains to completion so empty entries are verified and the reader returns to idle.
 */
export async function readZipEntry(
  reader: NativeZipReaderHandle,
  entry: NativeZipEntry,
  maxBytes: number,
): Promise<Buffer> {
  await reader.openEntry(entry.index, maxBytes)
  const chunks: Buffer[] = []
  let total = 0
  for (;;) {
    const chunk = await reader.readChunk()
    if (chunk === null) break
    total += chunk.byteLength
    if (total > maxBytes) {
      throw new NativeZipError(
        'ENTRY_TOO_LARGE',
        `Archive entry "${entry.path}" exceeds maximum file size limit.`,
      )
    }
    chunks.push(chunk)
  }
  if (chunks.length === 0) return Buffer.alloc(0)
  if (chunks.length === 1) return chunks[0]!
  return Buffer.concat(chunks, total)
}
