// Native host-kernel bridge for remote large file chunked transfers.
// All file range reads, upload temp files, part writers, streaming SHA-256 hashing,
// and bounded byte-stream reassembly execute in Rust without falling back to Node FS loops.

import { hostKernel } from '../agent-host/native-kernel'

export const TRANSFER_CHUNK_BYTES = 64 * 1024
export const MAX_TRANSFER_ASSEMBLER_BYTES = 64 * 1024 * 1024

export interface NativeDownloadOpenOptions {
  offset?: number
  length?: number
  verifyExactRealpath?: boolean
  projectPath?: string
  rawPath?: string
}

export interface NativeTransferReaderHandle {
  readonly size: number
  readonly mtimeMs: number
  readonly ctimeMs: number
  readonly offset: number
  readonly length: number
  readonly fsPath: string
  readAt(relativeOffset: number, count: number): Promise<Buffer>
  readNext(maxBytes?: number): Promise<Buffer | null>
  hashSha256(): Promise<string>
  cancel(): void
  close(): Promise<void>
}

export interface NativePartWriterOptions {
  partPath: string
  declaredSize?: number
  computeSha256?: boolean
  mode?: number
  createParentDir?: boolean
}

export interface NativeTransferFinishResult {
  bytesWritten: number
  sha256: string | null
}

export interface NativeCommitResult {
  savedName: string
  savedPath: string
}

export interface NativeTransferWriterHandle {
  readonly bytesWritten: number
  readonly partPath: string
  setExpectedSize(size: number): void
  writeChunk(data: Uint8Array): Promise<number>
  finish(sync?: boolean): Promise<NativeTransferFinishResult>
  readAndCleanup(): Promise<Buffer>
  commitToPath(destPath: string): Promise<void>
  commitToDir(targetDir: string, safeName: string, replace: boolean): Promise<NativeCommitResult>
  cancel(): void
  abort(): Promise<void>
}

export interface NativeByteAssemblerHandle {
  readonly received: number
  readonly expectedSize: number
  push(chunk: Uint8Array): number
  finish(): Uint8Array
  reset(): void
}

export interface NativeTransferKernel {
  transferOpenDownloadFile(
    path: string,
    options?: NativeDownloadOpenOptions,
  ): Promise<NativeTransferReaderHandle>
  transferClearUploads(folder: string): Promise<void>
  transferOpenUploadTemp(folder: string, declaredSize: number): Promise<NativeTransferWriterHandle>
  transferOpenPartWriter(options: NativePartWriterOptions): Promise<NativeTransferWriterHandle>
  NativeByteAssembler: new (expectedSize: number, maxBytes?: number) => NativeByteAssemblerHandle
}

export type NativeTransferErrorCode =
  | 'outside'
  | 'realpath_mismatch'
  | 'not_found'
  | 'forbidden'
  | 'is_directory'
  | 'not_file'
  | 'offset_exceeds_size'
  | 'ended_early'
  | 'size_overflow'
  | 'size_mismatch'
  | 'persisted_size_mismatch'
  | 'collision_limit'
  | 'closed'
  | 'io'

const IO_ERROR_RE = /^TRANSFER_IO:([A-Z0-9_]+):\s*(.*)$/s
const NAMED_ERROR_RE =
  /^TRANSFER_(OUTSIDE_PROJECT|REALPATH_MISMATCH|NOT_FOUND|FORBIDDEN|IS_DIRECTORY|NOT_FILE|OFFSET_EXCEEDS_SIZE|ENDED_EARLY|SIZE_OVERFLOW|SIZE_MISMATCH|PERSISTED_SIZE_MISMATCH|COLLISION_LIMIT|CLOSED):\s*(.*)$/s

const CODE_MAP: Record<string, NativeTransferErrorCode> = {
  OUTSIDE_PROJECT: 'outside',
  REALPATH_MISMATCH: 'realpath_mismatch',
  NOT_FOUND: 'not_found',
  FORBIDDEN: 'forbidden',
  IS_DIRECTORY: 'is_directory',
  NOT_FILE: 'not_file',
  OFFSET_EXCEEDS_SIZE: 'offset_exceeds_size',
  ENDED_EARLY: 'ended_early',
  SIZE_OVERFLOW: 'size_overflow',
  SIZE_MISMATCH: 'size_mismatch',
  PERSISTED_SIZE_MISMATCH: 'persisted_size_mismatch',
  COLLISION_LIMIT: 'collision_limit',
  CLOSED: 'closed',
}

/** Structured error raised by the Rust transfer kernel without exposing paths or payload bytes. */
export class NativeTransferError extends Error {
  readonly code: NativeTransferErrorCode
  readonly errno?: string

  constructor(
    code: NativeTransferErrorCode,
    message: string,
    errno?: string,
    options?: ErrorOptions,
  ) {
    super(message, options)
    this.name = 'NativeTransferError'
    this.code = code
    if (errno !== undefined) this.errno = errno
  }
}

export function isNativeTransferError(
  error: unknown,
  code?: NativeTransferErrorCode,
): error is NativeTransferError {
  return error instanceof NativeTransferError && (code === undefined || error.code === code)
}

function normalizeTransferError(error: unknown): Error {
  if (error instanceof NativeTransferError) return error
  const err = error instanceof Error ? error : new Error(String(error))
  const ioMatch = IO_ERROR_RE.exec(err.message)
  if (ioMatch) {
    const errno = ioMatch[1]!
    const message = ioMatch[2] || err.message
    return new NativeTransferError('io', message, errno, { cause: err })
  }
  const namedMatch = NAMED_ERROR_RE.exec(err.message)
  if (namedMatch) {
    const code = CODE_MAP[namedMatch[1]!]
    if (code) {
      return new NativeTransferError(code, namedMatch[2] || err.message, undefined, { cause: err })
    }
  }
  return err
}

async function runNative<T>(operation: () => Promise<T>): Promise<T> {
  try {
    return await operation()
  } catch (error) {
    throw normalizeTransferError(error)
  }
}

function runNativeSync<T>(operation: () => T): T {
  try {
    return operation()
  } catch (error) {
    throw normalizeTransferError(error)
  }
}

function transferKernel(kernel?: NativeTransferKernel): NativeTransferKernel {
  return kernel ?? hostKernel()
}

function wrapReader(handle: NativeTransferReaderHandle): NativeTransferReaderHandle {
  return {
    get size() {
      return handle.size
    },
    get mtimeMs() {
      return handle.mtimeMs
    },
    get ctimeMs() {
      return handle.ctimeMs
    },
    get offset() {
      return handle.offset
    },
    get length() {
      return handle.length
    },
    get fsPath() {
      return handle.fsPath
    },
    readAt: (relativeOffset, count) => runNative(() => handle.readAt(relativeOffset, count)),
    readNext: (maxBytes) => runNative(() => handle.readNext(maxBytes)),
    hashSha256: () => runNative(() => handle.hashSha256()),
    cancel: () => handle.cancel(),
    close: () => runNative(() => handle.close()),
  }
}

function wrapWriter(handle: NativeTransferWriterHandle): NativeTransferWriterHandle {
  return {
    get bytesWritten() {
      return handle.bytesWritten
    },
    get partPath() {
      return handle.partPath
    },
    setExpectedSize: (size) => runNativeSync(() => handle.setExpectedSize(size)),
    writeChunk: (data) => runNative(() => handle.writeChunk(data)),
    finish: (sync) => runNative(() => handle.finish(sync)),
    readAndCleanup: () => runNative(() => handle.readAndCleanup()),
    commitToPath: (destPath) => runNative(() => handle.commitToPath(destPath)),
    commitToDir: (targetDir, safeName, replace) =>
      runNative(() => handle.commitToDir(targetDir, safeName, replace)),
    cancel: () => handle.cancel(),
    abort: () => runNative(() => handle.abort()),
  }
}

/** Returns an exact-length ArrayBuffer view without extra copies when already tightly backed. */
export function toExactArrayBuffer(bytes: Uint8Array): ArrayBuffer {
  if (
    bytes.byteOffset === 0 &&
    bytes.byteLength === bytes.buffer.byteLength &&
    bytes.buffer instanceof ArrayBuffer
  ) {
    return bytes.buffer
  }
  return new Uint8Array(bytes).buffer
}

export async function openTransferDownload(
  filePath: string,
  options?: NativeDownloadOpenOptions,
  kernel?: NativeTransferKernel,
): Promise<NativeTransferReaderHandle> {
  const handle = await runNative(() =>
    transferKernel(kernel).transferOpenDownloadFile(filePath, options),
  )
  return wrapReader(handle)
}

export function clearTransferUploads(folder: string, kernel?: NativeTransferKernel): Promise<void> {
  return runNative(() => transferKernel(kernel).transferClearUploads(folder))
}

export async function openUploadTemp(
  folder: string,
  declaredSize: number,
  kernel?: NativeTransferKernel,
): Promise<NativeTransferWriterHandle> {
  const handle = await runNative(() =>
    transferKernel(kernel).transferOpenUploadTemp(folder, declaredSize),
  )
  return wrapWriter(handle)
}

export async function openTransferPartWriter(
  options: NativePartWriterOptions,
  kernel?: NativeTransferKernel,
): Promise<NativeTransferWriterHandle> {
  const handle = await runNative(() => transferKernel(kernel).transferOpenPartWriter(options))
  return wrapWriter(handle)
}

export function createByteAssembler(
  expectedSize: number,
  maxBytes: number = MAX_TRANSFER_ASSEMBLER_BYTES,
  kernel?: NativeTransferKernel,
): NativeByteAssemblerHandle {
  if (!Number.isInteger(maxBytes) || maxBytes < 0 || maxBytes > MAX_TRANSFER_ASSEMBLER_BYTES) {
    throw new RangeError('Invalid byte assembler maxBytes limit')
  }
  if (!Number.isInteger(expectedSize) || expectedSize < 0) {
    throw new RangeError('Invalid byte assembler expectedSize')
  }
  const binding = transferKernel(kernel)
  const handle = runNativeSync(() => new binding.NativeByteAssembler(expectedSize, maxBytes))
  return {
    get received() {
      return handle.received
    },
    get expectedSize() {
      return handle.expectedSize
    },
    push: (chunk) => runNativeSync(() => handle.push(chunk)),
    finish: () => runNativeSync(() => handle.finish()),
    reset: () => handle.reset(),
  }
}
