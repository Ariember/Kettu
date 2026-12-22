// Native host-kernel bridge for bounded, read-only streaming ZIP and ZIP64 parsing.
// All agent-install `.zip` decoding goes through the Rust host kernel and fails loudly if the
// binding is missing; output writing, permissions, and path/symlink checks stay in TypeScript.

import { hostKernel } from './native-kernel'

export type NativeZipEntryKind = 'file' | 'directory' | 'symlink' | 'other'

export interface NativeZipOpenOptions {
  maxEntries?: number
  maxTotalBytes?: number
  maxEntryBytes?: number
  maxCdBytes?: number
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
}

export type NativeZipErrorCode =
  | 'TOO_MANY_ENTRIES'
  | 'ENTRY_TOO_LARGE'
  | 'TOTAL_TOO_LARGE'
  | 'CD_TOO_LARGE'
  | 'CRC_MISMATCH'
  | 'UNSUPPORTED'
  | 'CORRUPT_STREAM'
  | 'CORRUPT'
  | 'CLOSED'
  | 'IO'

const ZIP_ERROR_PREFIX =
  /^ZIP_(TOO_MANY_ENTRIES|ENTRY_TOO_LARGE|TOTAL_TOO_LARGE|CD_TOO_LARGE|CRC_MISMATCH|UNSUPPORTED|CORRUPT_STREAM|CORRUPT|CLOSED|IO):\s*(.*)$/s

export class NativeZipError extends Error {
  readonly code: NativeZipErrorCode

  constructor(code: NativeZipErrorCode, message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'NativeZipError'
    this.code = code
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
