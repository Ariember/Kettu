// Native host-kernel bridge for resumable core:inbox file reception.
// All inbox staging, symlink/hardlink checks, resume prefix SHA-256 hashing,
// streaming chunk writes, sidecar updates, and collision-safe no-overwrite
// finalization execute in Rust on background worker threads.

import { hostKernel } from '../agent-host/native-kernel'

export interface NativeInboxProbeOptions {
  rootDir: string
  transferId: string
  filename: string
  sizeBytes: number
  sha256: string
  deviceId: string
}

export interface NativeInboxProbeResult {
  realRoot: string
  resumeOffset: number
}

export interface NativeInboxOpenOptions {
  realRoot: string
  transferId: string
  filename: string
  sizeBytes: number
  sha256: string
  deviceId: string
  expectedResumeOffset: number
}

export interface NativeInboxFinalizeResult {
  savedName: string
  savedPath: string
  bytesWritten: number
  sha256: string
}

export interface NativeInboxReceiverHandle {
  readonly resumeOffset: number
  readonly bytesWritten: number
  writeChunk(data: Uint8Array): Promise<number>
  finalize(): Promise<NativeInboxFinalizeResult>
  closeKeep(): Promise<void>
  discard(): Promise<void>
}

export interface NativeInboxKernel {
  transferInboxProbe(options: NativeInboxProbeOptions): Promise<NativeInboxProbeResult>
  transferInboxOpen(options: NativeInboxOpenOptions): Promise<NativeInboxReceiverHandle>
}

export type NativeInboxErrorCode =
  | 'invalid_filename'
  | 'size_overflow'
  | 'size_mismatch'
  | 'hash_mismatch'
  | 'disk_full'
  | 'closed'
  | 'io_error'

const TRANSFER_IO_RE = /^TRANSFER_IO:([A-Z0-9_]+):\s*(.*)$/s
const TRANSFER_NAMED_RE =
  /^TRANSFER_(SIZE_OVERFLOW|SIZE_MISMATCH|PERSISTED_SIZE_MISMATCH|COLLISION_LIMIT|CLOSED|IS_DIRECTORY|NOT_FILE|NOT_FOUND|FORBIDDEN):\s*(.*)$/s
const INBOX_NAMED_RE =
  /^INBOX_(INVALID_FILENAME|HASH_MISMATCH|SYMLINK|HARDLINK|PATH_ESCAPE):\s*(.*)$/s

const TRANSFER_CODE_MAP: Record<string, NativeInboxErrorCode> = {
  SIZE_OVERFLOW: 'size_overflow',
  SIZE_MISMATCH: 'size_mismatch',
  PERSISTED_SIZE_MISMATCH: 'io_error',
  COLLISION_LIMIT: 'io_error',
  CLOSED: 'closed',
  IS_DIRECTORY: 'io_error',
  NOT_FILE: 'io_error',
  NOT_FOUND: 'io_error',
  FORBIDDEN: 'io_error',
}

const INBOX_CODE_MAP: Record<string, NativeInboxErrorCode> = {
  INVALID_FILENAME: 'invalid_filename',
  HASH_MISMATCH: 'hash_mismatch',
  SYMLINK: 'io_error',
  HARDLINK: 'io_error',
  PATH_ESCAPE: 'io_error',
}

/** Structured error raised by the Rust inbox receiver without exposing paths or payload bytes. */
export class NativeInboxError extends Error {
  readonly code: NativeInboxErrorCode
  readonly errno?: string

  constructor(code: NativeInboxErrorCode, message: string, errno?: string, options?: ErrorOptions) {
    super(message, options)
    this.name = 'NativeInboxError'
    this.code = code
    if (errno !== undefined) this.errno = errno
  }
}

export function isNativeInboxError(
  error: unknown,
  code?: NativeInboxErrorCode,
): error is NativeInboxError {
  return error instanceof NativeInboxError && (code === undefined || error.code === code)
}

function normalizeInboxError(error: unknown): Error {
  if (error instanceof NativeInboxError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  const ioMatch = TRANSFER_IO_RE.exec(err.message)
  if (ioMatch) {
    const errno = ioMatch[1]!
    const message = ioMatch[2] || err.message
    const code: NativeInboxErrorCode =
      errno === 'ENOSPC' || errno === 'EDQUOT' ? 'disk_full' : 'io_error'
    return new NativeInboxError(code, message, errno, { cause: err })
  }
  const inboxMatch = INBOX_NAMED_RE.exec(err.message)
  if (inboxMatch) {
    const code = INBOX_CODE_MAP[inboxMatch[1]!]
    if (code) {
      return new NativeInboxError(code, inboxMatch[2] || err.message, undefined, { cause: err })
    }
  }
  const transferMatch = TRANSFER_NAMED_RE.exec(err.message)
  if (transferMatch) {
    const code = TRANSFER_CODE_MAP[transferMatch[1]!]
    if (code) {
      return new NativeInboxError(code, transferMatch[2] || err.message, undefined, { cause: err })
    }
  }
  return err
}

async function runNative<T>(operation: () => Promise<T>): Promise<T> {
  try {
    return await operation()
  } catch (error) {
    throw normalizeInboxError(error)
  }
}

function inboxKernel(kernel?: NativeInboxKernel): NativeInboxKernel {
  return kernel ?? hostKernel()
}

function wrapReceiver(handle: NativeInboxReceiverHandle): NativeInboxReceiverHandle {
  return {
    get resumeOffset() {
      return handle.resumeOffset
    },
    get bytesWritten() {
      return handle.bytesWritten
    },
    writeChunk: (data) => runNative(() => handle.writeChunk(data)),
    finalize: () => runNative(() => handle.finalize()),
    closeKeep: () => runNative(() => handle.closeKeep()),
    discard: () => runNative(() => handle.discard()),
  }
}

export function probeInboxTransfer(
  options: NativeInboxProbeOptions,
  kernel?: NativeInboxKernel,
): Promise<NativeInboxProbeResult> {
  return runNative(() => inboxKernel(kernel).transferInboxProbe(options))
}

export async function openInboxReceiver(
  options: NativeInboxOpenOptions,
  kernel?: NativeInboxKernel,
): Promise<NativeInboxReceiverHandle> {
  const handle = await runNative(() => inboxKernel(kernel).transferInboxOpen(options))
  return wrapReceiver(handle)
}
