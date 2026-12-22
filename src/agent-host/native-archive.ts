// Native host-kernel bridge for bounded, read-only streaming decompression and TAR parsing.
// All `.tar`, `.tar.gz`, and `.tar.bz2` decoding goes through the Rust host kernel and fails
// loudly if the binding is missing; output writing and path/symlink checks stay in TypeScript.

import { hostKernel } from './native-kernel'

export type NativeTarFormat = 'auto' | 'tar' | 'gzip' | 'bzip2'

export type NativeTarEntryKind = 'file' | 'directory' | 'symlink' | 'link' | 'other'

export interface NativeTarOpenOptions {
  format?: NativeTarFormat
  maxEntries?: number
  maxTotalBytes?: number
  maxEntryBytes?: number
  maxStreamBytes?: number
  maxMetaBytes?: number
}

export interface NativeTarEntry {
  path: string
  kind: NativeTarEntryKind
  rawType: string
  mode: number
  size: number
  linkname: string | null
}

export interface NativeTarReaderHandle {
  nextEntry(): Promise<NativeTarEntry | null>
  readChunk(maxBytes?: number): Promise<Buffer | null>
  paxComment(): string | null
  close(): Promise<void>
}

export interface NativeArchiveKernel {
  openTarFile(path: string, options?: NativeTarOpenOptions): Promise<NativeTarReaderHandle>
  openTarBuffer(data: Buffer, options?: NativeTarOpenOptions): Promise<NativeTarReaderHandle>
}

export type NativeArchiveErrorCode =
  | 'UNSUPPORTED_FORMAT'
  | 'STREAM_TOO_LARGE'
  | 'TOTAL_TOO_LARGE'
  | 'ENTRY_TOO_LARGE'
  | 'TOO_MANY_ENTRIES'
  | 'META_TOO_LARGE'
  | 'CORRUPT_STREAM'
  | 'CORRUPT_TAR'
  | 'CLOSED'
  | 'IO'

const ARCHIVE_ERROR_PREFIX =
  /^ARCHIVE_(UNSUPPORTED_FORMAT|STREAM_TOO_LARGE|TOTAL_TOO_LARGE|ENTRY_TOO_LARGE|TOO_MANY_ENTRIES|META_TOO_LARGE|CORRUPT_STREAM|CORRUPT_TAR|CLOSED|IO):\s*(.*)$/s

export class NativeArchiveError extends Error {
  readonly code: NativeArchiveErrorCode

  constructor(code: NativeArchiveErrorCode, message: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'NativeArchiveError'
    this.code = code
  }
}

function normalizeNativeArchiveError(error: unknown): Error {
  if (error instanceof NativeArchiveError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  const match = ARCHIVE_ERROR_PREFIX.exec(err.message)
  if (!match) return err
  const code = match[1] as NativeArchiveErrorCode
  const message = match[2] || err.message
  return new NativeArchiveError(code, message, { cause: err })
}

async function read<T>(operation: Promise<T>): Promise<T> {
  try {
    return await operation
  } catch (error) {
    throw normalizeNativeArchiveError(error)
  }
}

async function wrapReader(
  operation: Promise<NativeTarReaderHandle>,
): Promise<NativeTarReaderHandle> {
  const handle = await read(operation)
  return {
    nextEntry: () => read(handle.nextEntry()),
    readChunk: (maxBytes) => read(handle.readChunk(maxBytes)),
    paxComment: () => handle.paxComment(),
    close: () => read(handle.close()),
  }
}

export function openTarFile(
  file: string,
  options?: NativeTarOpenOptions,
): Promise<NativeTarReaderHandle> {
  return wrapReader(hostKernel().openTarFile(file, options))
}

export function openTarBuffer(
  data: Buffer,
  options?: NativeTarOpenOptions,
): Promise<NativeTarReaderHandle> {
  return wrapReader(hostKernel().openTarBuffer(data, options))
}
