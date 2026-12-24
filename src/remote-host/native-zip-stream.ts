// Native host-kernel bridge for streaming ZIP / ZIP64 archive collection and generation.
// Runs directory traversal, file streaming, CRC-32 hashing, and ZIP/ZIP64 framing in Rust
// on Tokio's blocking pool with bounded ~64 KiB chunks, pull-based backpressure, and
// immediate cancellation/handle cleanup.

import { t } from '@shared/hosts-text'
import { hostKernel } from '../agent-host/native-kernel'

const ZIP_STREAM_CANCELLED_PREFIX = 'ZIP_STREAM_CANCELLED:'
const ZIP_STREAM_ERR_PREFIX = 'ZIP_STREAM_ERR:'

export interface NativeZipTargetSource {
  fsPath: string
  resolvedPath: string
}

export interface NativeZipInputTarget {
  fsPath: string
  archiveName: string
}

export interface NativeZipResolvedEntry {
  archivePath: string
  fsPath: string | null
  mtimeMs: number
  size: number
}

export interface NativeZipStreamEntryInput {
  archivePath: string
  fsPath?: string | null
  mtimeMs: number
  size: number
}

export type NativeZipCollectStepKind = 'stat' | 'lstat' | 'readdir' | 'done'

export interface NativeZipCollectStep {
  kind: NativeZipCollectStepKind
  fsPath: string | null
  archivePath: string | null
}

export interface NativeZipDirChild {
  name: string
  isSymlink: boolean
}

export type NativeZipStatKind = 'file' | 'directory' | 'symlink' | 'other'

export interface NativeZipCentralRecordInput {
  nameBytes: Buffer
  flags: number
  dosTime: number
  dosDate: number
  crc32: number
  size: number
  localHeaderOffset: number
  isDir: boolean
  zip64?: boolean
}

export interface NativeZipCollectCancelHandle {
  cancel(): void
  collect(targets: NativeZipInputTarget[], isWindows?: boolean): Promise<NativeZipResolvedEntry[]>
}

export interface NativeZipCollectSessionHandle {
  nextStep(): NativeZipCollectStep
  provideStat(kind: NativeZipStatKind, mtimeMs: number, size: number): void
  provideStatError(code: string): void
  provideReaddir(children: NativeZipDirChild[]): void
  provideReaddirError(code: string): void
  finish(): NativeZipResolvedEntry[]
}

export interface NativeZipStreamWriterHandle {
  nextChunk(): Promise<Buffer | null>
  cancel(): void
  close(): Promise<void>
}

export interface NativeZipStreamKernel {
  zipStreamBuildTargets(
    sources: NativeZipTargetSource[],
    isWin32: boolean,
    caseInsensitive: boolean,
  ): NativeZipInputTarget[]
  createZipCollectCancel(): NativeZipCollectCancelHandle
  createZipCollectSession(
    targets: NativeZipInputTarget[],
    isWindows?: boolean,
  ): NativeZipCollectSessionHandle
  createZipStreamWriter(
    entries: NativeZipStreamEntryInput[],
    sizeLimit?: number,
  ): NativeZipStreamWriterHandle
  zipStreamBuildDataDescriptor(crc32: number, size: number, zip64: boolean): Buffer
  zipStreamBuildCentralHeader(record: NativeZipCentralRecordInput): Buffer
  zipStreamBuildEndRecords(
    entryCount: number,
    centralSize: number,
    centralOffset: number,
    forceZip64?: boolean,
  ): Buffer
}

export class ZipArchiveError extends Error {
  readonly code: string
  readonly archivePath: string

  constructor(message: string, options: { code: string; archivePath: string; cause?: unknown }) {
    super(message, options.cause !== undefined ? { cause: options.cause } : undefined)
    this.name = 'ZipArchiveError'
    this.code = options.code
    this.archivePath = options.archivePath
  }
}

export function errnoCode(error: unknown): string | undefined {
  if (typeof error === 'object' && error !== null && 'code' in error) {
    const code = (error as { code?: unknown }).code
    if (typeof code === 'string' && code.length > 0) return code
  }
  return undefined
}

export function isZipPermissionError(error: unknown): boolean {
  const code = errnoCode(error)
  return code === 'EACCES' || code === 'EPERM'
}

export function isZipLimitError(error: unknown): boolean {
  if (!(error instanceof ZipArchiveError)) return false
  return error.code === 'DEPTH_LIMIT' || error.code === 'ENTRY_LIMIT'
}

export function isZipGrownError(error: unknown): boolean {
  return error instanceof ZipArchiveError && error.code === 'FILE_GREW'
}

export function normalizeNativeZipStreamError(error: unknown, cause?: unknown): Error {
  if (error instanceof ZipArchiveError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  if (err.message.startsWith(ZIP_STREAM_CANCELLED_PREFIX)) {
    const message = err.message.slice(ZIP_STREAM_CANCELLED_PREFIX.length) || 'Archive cancelled'
    return cause !== undefined ? new Error(message, { cause }) : new Error(message)
  }
  if (err.message.startsWith(ZIP_STREAM_ERR_PREFIX)) {
    const raw = err.message.slice(ZIP_STREAM_ERR_PREFIX.length)
    try {
      const parsed = JSON.parse(raw) as {
        code?: unknown
        archivePath?: unknown
        message?: unknown
      }
      if (
        typeof parsed.code === 'string' &&
        typeof parsed.archivePath === 'string' &&
        typeof parsed.message === 'string'
      ) {
        const message = parsed.code === 'FILE_GREW' ? t('remote.archiveFileGrew') : parsed.message
        return new ZipArchiveError(message, {
          code: parsed.code,
          archivePath: parsed.archivePath,
          cause: cause ?? err,
        })
      }
    } catch {
      // Fall through to rethrow the raw error if the payload is malformed.
    }
  }
  return err
}

function toUint8Array(buf: Buffer): Uint8Array {
  return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength)
}

function toBuffer(bytes: Uint8Array): Buffer {
  return Buffer.isBuffer(bytes)
    ? bytes
    : Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength)
}

export function buildNativeZipInputTargets(
  sources: readonly NativeZipTargetSource[],
  isWin32: boolean,
  caseInsensitive: boolean,
  kernel?: NativeZipStreamKernel,
): NativeZipInputTarget[] {
  if (sources.length === 0) return []
  const binding = kernel ?? hostKernel()
  return binding.zipStreamBuildTargets(
    sources.map((source) => ({
      fsPath: source.fsPath,
      resolvedPath: source.resolvedPath,
    })),
    isWin32,
    caseInsensitive,
  )
}

export function createNativeZipCollectSession(
  targets: readonly NativeZipInputTarget[],
  isWindows: boolean = process.platform === 'win32',
  kernel?: NativeZipStreamKernel,
): NativeZipCollectSessionHandle {
  const binding = kernel ?? hostKernel()
  return binding.createZipCollectSession(
    targets.map((target) => ({
      fsPath: target.fsPath,
      archiveName: target.archiveName,
    })),
    isWindows,
  )
}

export async function collectNativeZipEntries(
  targets: readonly NativeZipInputTarget[],
  signal?: AbortSignal,
  kernel?: NativeZipStreamKernel,
): Promise<NativeZipResolvedEntry[]> {
  if (signal?.aborted) throw new Error('Archive cancelled')
  const binding = kernel ?? hostKernel()
  const handle = binding.createZipCollectCancel()
  const onAbort = (): void => {
    handle.cancel()
  }
  signal?.addEventListener('abort', onAbort, { once: true })
  if (signal?.aborted) handle.cancel()
  try {
    return await handle.collect(
      targets.map((target) => ({
        fsPath: target.fsPath,
        archiveName: target.archiveName,
      })),
      process.platform === 'win32',
    )
  } catch (error) {
    if (signal?.aborted) throw new Error('Archive cancelled', { cause: error })
    throw normalizeNativeZipStreamError(error)
  } finally {
    signal?.removeEventListener('abort', onAbort)
    handle.cancel()
  }
}

export function buildNativeDataDescriptor(
  crc32: number,
  size: number,
  zip64: boolean,
  kernel?: NativeZipStreamKernel,
): Uint8Array {
  const binding = kernel ?? hostKernel()
  try {
    return toUint8Array(binding.zipStreamBuildDataDescriptor(crc32 >>> 0, size, zip64))
  } catch (error) {
    throw normalizeNativeZipStreamError(error)
  }
}

export function buildNativeCentralHeader(
  record: {
    nameBytes: Uint8Array
    flags: number
    dosTime: number
    dosDate: number
    crc32: number
    size: number
    localHeaderOffset: number
    isDir: boolean
    zip64?: boolean
  },
  kernel?: NativeZipStreamKernel,
): Uint8Array {
  const binding = kernel ?? hostKernel()
  try {
    return toUint8Array(
      binding.zipStreamBuildCentralHeader({
        nameBytes: toBuffer(record.nameBytes),
        flags: record.flags >>> 0,
        dosTime: record.dosTime >>> 0,
        dosDate: record.dosDate >>> 0,
        crc32: record.crc32 >>> 0,
        size: record.size,
        localHeaderOffset: record.localHeaderOffset,
        isDir: record.isDir,
        zip64: record.zip64,
      }),
    )
  } catch (error) {
    throw normalizeNativeZipStreamError(error)
  }
}

export function buildNativeZipEndRecords(
  entryCount: number,
  centralSize: number,
  centralOffset: number,
  forceZip64 = false,
  kernel?: NativeZipStreamKernel,
): Uint8Array {
  const binding = kernel ?? hostKernel()
  try {
    return toUint8Array(
      binding.zipStreamBuildEndRecords(entryCount, centralSize, centralOffset, forceZip64),
    )
  } catch (error) {
    throw normalizeNativeZipStreamError(error)
  }
}

export async function* streamNativeZipEntries(
  entries: readonly NativeZipResolvedEntry[],
  signal?: AbortSignal,
  sizeLimit?: number,
  kernel?: NativeZipStreamKernel,
): AsyncGenerator<Uint8Array> {
  if (signal?.aborted) throw new Error('Archive cancelled')
  const binding = kernel ?? hostKernel()
  let writer: NativeZipStreamWriterHandle
  try {
    writer = binding.createZipStreamWriter(
      entries.map((entry) => ({
        archivePath: entry.archivePath,
        ...(entry.fsPath !== null ? { fsPath: entry.fsPath } : {}),
        mtimeMs: entry.mtimeMs,
        size: entry.size,
      })),
      sizeLimit,
    )
  } catch (error) {
    throw normalizeNativeZipStreamError(error)
  }

  const onAbort = (): void => {
    writer.cancel()
  }
  signal?.addEventListener('abort', onAbort, { once: true })
  if (signal?.aborted) writer.cancel()
  try {
    for (;;) {
      if (signal?.aborted) throw new Error('Archive cancelled')
      let chunk: Buffer | null
      try {
        chunk = await writer.nextChunk()
      } catch (error) {
        if (signal?.aborted) throw new Error('Archive cancelled', { cause: error })
        throw normalizeNativeZipStreamError(error)
      }
      if (chunk === null) return
      if (signal?.aborted) throw new Error('Archive cancelled')
      yield toUint8Array(chunk)
    }
  } finally {
    signal?.removeEventListener('abort', onAbort)
    writer.cancel()
    await writer.close().catch(() => {})
  }
}
