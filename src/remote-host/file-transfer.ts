// Data Lane `core:file-transfer` bidirectional streaming service:
// - `pull-file`: stream any host file (project-relative or absolute) with optional offset/length
//   and trailing SHA-256 verification frame; no extension whitelist or size limit.
// - `pull-archive`: stream one or more files/directories as a standard ZIP archive with zero
//   temporary disk copies and immediate cancellation on StreamCancel.
// - `push-file`: stream any file from a paired device directly into either the host's inbox or an
//   explicit target directory on the host using `.part` atomic writes and optional resume offset.

import { randomBytes, randomUUID } from 'node:crypto'
import { mkdir, realpath, stat } from 'node:fs/promises'
import os from 'node:os'
import path from 'node:path'
import { isDirectoryReadError } from '@shared/files'
import { PortRequestError, type PortError } from '@shared/port-rpc'
import type { LaneTarget } from '@shared/remote/data-lane'
import { INBOX_SEND_TIMEOUT_MS, sanitizeInboxFilename } from '@shared/remote/inbox'
import type { MuxStream } from '@shared/remote/stream-mux'
import { DEFAULT_INBOX_DIR_NAME, type RemoteInboxSettings } from '@shared/settings'
import { wholeJson } from '@shared/whole-text'
import type { LogFn } from '../agent-host/storage'
import type { DataLaneRouter, IncomingLaneRequest, OpenDataStreamOptions } from './data-lane'
import { askToReceive, type RequestInboxConfirmation } from './inbox'
import {
  isNativeTransferError,
  openTransferDownload,
  openTransferPartWriter,
  TRANSFER_CHUNK_BYTES,
  type NativeTransferReaderHandle,
  type NativeTransferWriterHandle,
} from './native-transfer'
import {
  ZipArchiveError,
  buildZipInputTargets,
  collectZipEntries,
  isZipLimitError,
  isZipPermissionError,
  streamZipEntries,
  type ArchiveTargetSource,
  type ResolvedZipEntry,
} from './zip-stream'

const CHUNK_BYTES = TRANSFER_CHUNK_BYTES
const MAX_CONTROL_FRAME_BYTES = 16 * 1024
const MAX_ARCHIVE_PATHS = 200
const textEncoder = new TextEncoder()
const textDecoder = new TextDecoder()

export type FileTransferOpenStreamFn = (
  hostId: string,
  target: LaneTarget,
  meta?: Record<string, unknown>,
  options?: OpenDataStreamOptions,
) => Promise<MuxStream>

export type FileTransferMeta =
  | {
      op: 'pull-file'
      path: string
      projectPath?: string
      offset?: number
      length?: number
    }
  | {
      op: 'pull-archive'
      format?: 'zip'
      paths: string[]
      projectPath?: string
      archiveName?: string
    }
  | {
      op: 'push-file'
      transferId?: string
      filename: string
      sizeBytes: number
      sha256?: string
      targetDir?: string
      projectPath?: string
      overwrite?: 'rename' | 'replace'
    }

export interface PullFileAck {
  ok: true
  filename: string
  sizeBytes: number
  offset: number
  length: number
  mtimeMs: number
}

export interface PullArchiveAck {
  ok: true
  archiveName: string
  entryCount: number
}

export interface PushFileAck {
  ok: true
  resumeOffset: number
}

export interface PushFileDone {
  done: true
  savedPath: string
  savedName: string
  bytesWritten: number
  sha256: string
}

export interface TransferErrorFrame {
  ok?: false
  done?: false
  error: string
  message?: string
}

export interface HostFileTransferServiceOptions {
  getInboxConfig: () => RemoteInboxSettings
  defaultInboxDir?: () => string
  /**
   * Asks the user about an upload into the inbox while `requireConfirm` is on; without it such an
   * upload is declined.
   */
  requestConfirmation?: RequestInboxConfirmation
  /** How long the user has to answer; no answer in time declines the upload. */
  confirmTimeoutMs?: number
  log?: LogFn
  openPartWriter?: typeof openTransferPartWriter
}

const defaultInboxDir = (): string => path.join(os.homedir(), 'Downloads', DEFAULT_INBOX_DIR_NAME)

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}

/** Whether two existing folders are one, also through links, mounts and other spellings. */
async function isSameFolder(a: string, b: string): Promise<boolean> {
  try {
    if ((await realpath(a)) === (await realpath(b))) return true
    const [first, second] = await Promise.all([
      stat(a, { bigint: true }),
      stat(b, { bigint: true }),
    ])
    return first.ino !== 0n && first.ino === second.ino && first.dev === second.dev
  } catch {
    return false
  }
}

function encodeNdjson(frame: unknown): Uint8Array<ArrayBuffer> {
  return textEncoder.encode(`${wholeJson(JSON.stringify(frame))}\n`)
}

function expandAbsoluteOrHomeHostPath(targetPath: string): string | null {
  if (!targetPath || targetPath.includes('\0')) return null
  const expanded =
    targetPath === '~'
      ? os.homedir()
      : targetPath.startsWith('~/') || targetPath.startsWith('~\\')
        ? path.join(os.homedir(), targetPath.slice(2))
        : targetPath
  return path.isAbsolute(expanded) ? path.normalize(expanded) : null
}

function hasUsableProjectPath(projectPath?: string): projectPath is string {
  return (
    typeof projectPath === 'string' &&
    projectPath.length > 0 &&
    !projectPath.includes('\0') &&
    projectPath.trim() !== ''
  )
}

export function resolveHostPath(targetPath: string, projectPath?: string): string | null {
  if (!targetPath || targetPath.includes('\0')) return null
  const absolute = expandAbsoluteOrHomeHostPath(targetPath)
  if (absolute !== null) return absolute
  if (hasUsableProjectPath(projectPath)) {
    const root = path.resolve(projectPath)
    const resolved = path.resolve(root, targetPath)
    const rel = path.relative(root, resolved)
    if (rel === '..' || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel)) {
      return null
    }
    return resolved
  }
  return null
}

/**
 * When `rawPath` is relative to `projectPath`, verifies that its canonical realpath remains inside
 * `realpath(projectPath)` so symlinks cannot escape project or Bot-granted roots during downloads.
 */
export async function verifyProjectScopedRealPath(
  resolved: string,
  rawPath: string,
  projectPath?: string,
): Promise<{ ok: true; fsPath: string } | { ok: false; reason: 'not_found' | 'outside' }> {
  if (!hasUsableProjectPath(projectPath)) return { ok: true, fsPath: resolved }
  if (expandAbsoluteOrHomeHostPath(rawPath) !== null) {
    return { ok: true, fsPath: resolved }
  }
  let canonicalRoot: string
  let canonicalTarget: string
  try {
    canonicalRoot = await realpath(path.resolve(projectPath))
    canonicalTarget = await realpath(resolved)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    if (code === 'ENOENT' || code === 'ENOTDIR') return { ok: false, reason: 'not_found' }
    return { ok: false, reason: 'outside' }
  }
  const win = process.platform === 'win32'
  const rootKey = win ? canonicalRoot.toLowerCase() : canonicalRoot
  const targetKey = win ? canonicalTarget.toLowerCase() : canonicalTarget
  const prefix = rootKey.endsWith(path.sep) ? rootKey : `${rootKey}${path.sep}`
  if (targetKey !== rootKey && !targetKey.startsWith(prefix)) {
    return { ok: false, reason: 'outside' }
  }
  return { ok: true, fsPath: canonicalTarget }
}

/**
 * Builds a short, fixed-length temporary `.part` path in the same directory as `destPath` so long
 * target filenames (e.g. 205-255 chars) never exceed filesystem path component limits.
 */
export function downloadPartPathFor(destPath: string): string {
  return path.join(path.dirname(destPath), `.kettu-dl-${randomBytes(8).toString('hex')}.part`)
}

export function defaultArchiveFilename(paths: readonly string[]): string {
  if (paths.length === 1) {
    const base = path.basename(paths[0]!.replace(/[\\/]+$/, ''))
    const safe = sanitizeInboxFilename(base || 'archive')
    if (safe) return `${safe}.zip`
  }
  return 'kettu-archive.zip'
}

export class HostFileTransferService {
  private readonly getDefaultInboxDir: () => string

  constructor(private readonly options: HostFileTransferServiceOptions) {
    this.getDefaultInboxDir = options.defaultInboxDir ?? defaultInboxDir
  }

  register(router: DataLaneRouter): () => void {
    return router.registerCore('file-transfer', (req) => this.handleIncoming(req))
  }

  private async handleIncoming(request: IncomingLaneRequest): Promise<void> {
    const meta = request.meta
    if (!isPlainObject(meta) || typeof meta.op !== 'string') {
      request.reject({ code: 'invalid_params', message: 'file-transfer meta.op is required' })
      return
    }
    switch (meta.op) {
      case 'pull-file':
        await this.handlePullFile(request, meta)
        return
      case 'pull-archive':
        await this.handlePullArchive(request, meta)
        return
      case 'push-file':
        await this.handlePushFile(request, meta)
        return
      default:
        request.reject({
          code: 'invalid_params',
          message: `Unsupported file-transfer op: ${meta.op}`,
        })
    }
  }

  private async handlePullFile(
    request: IncomingLaneRequest,
    meta: Record<string, unknown>,
  ): Promise<void> {
    const rawPath = typeof meta.path === 'string' ? meta.path : ''
    const projectPath = typeof meta.projectPath === 'string' ? meta.projectPath : undefined
    const resolved = resolveHostPath(rawPath, projectPath)
    if (!resolved) {
      request.reject({ code: 'invalid_params', message: 'Invalid file path' })
      return
    }
    const offset =
      typeof meta.offset === 'number' && Number.isSafeInteger(meta.offset) && meta.offset >= 0
        ? meta.offset
        : 0
    const requestedLen =
      typeof meta.length === 'number' && Number.isSafeInteger(meta.length) && meta.length >= 0
        ? meta.length
        : undefined

    // Guard leading/trailing whitespace paths before native download open so spaces around
    // `/` or `~` never bypass project-root containment in the Rust kernel.
    let downloadTarget = resolved
    let passProjectToNative = Boolean(projectPath)
    if (
      hasUsableProjectPath(projectPath) &&
      (rawPath !== rawPath.trim() || projectPath !== projectPath.trim())
    ) {
      const scoped = await verifyProjectScopedRealPath(resolved, rawPath, projectPath)
      if (!scoped.ok) {
        if (scoped.reason === 'outside') {
          request.reject({ code: 'invalid_params', message: 'File path escapes project root' })
        } else {
          request.reject({ code: 'not_found', message: 'File not found' })
        }
        return
      }
      downloadTarget = scoped.fsPath
      passProjectToNative = false
    }

    let reader: NativeTransferReaderHandle
    try {
      reader = await openTransferDownload(downloadTarget, {
        offset,
        ...(requestedLen === undefined ? {} : { length: requestedLen }),
        ...(passProjectToNative && projectPath ? { projectPath, rawPath } : {}),
      })
    } catch (error) {
      if (isNativeTransferError(error, 'outside')) {
        request.reject({ code: 'invalid_params', message: 'File path escapes project root' })
      } else if (isNativeTransferError(error, 'not_found')) {
        request.reject({ code: 'not_found', message: 'File not found' })
      } else if (isNativeTransferError(error, 'is_directory')) {
        request.reject({
          code: 'invalid_params',
          message: 'Target path is a directory',
          data: { reason: 'is_directory' },
        })
      } else if (isNativeTransferError(error, 'not_file')) {
        request.reject({ code: 'invalid_params', message: 'Target path is not a regular file' })
      } else if (isNativeTransferError(error, 'offset_exceeds_size')) {
        request.reject({ code: 'invalid_params', message: 'offset exceeds file size' })
      } else {
        request.reject({ code: 'forbidden', message: 'Unable to open file for reading' })
      }
      return
    }

    const stream = request.accept()
    let cancelled = false
    stream.onClose(() => {
      cancelled = true
      reader.cancel()
    })

    try {
      const ack: PullFileAck = {
        ok: true,
        filename: path.basename(resolved),
        sizeBytes: reader.size,
        offset: reader.offset,
        length: reader.length,
        mtimeMs: reader.mtimeMs,
      }
      await stream.write(encodeNdjson(ack))

      while (!cancelled && !stream.closed) {
        const chunk = await reader.readNext(CHUNK_BYTES)
        if (!chunk || cancelled || stream.closed) break
        await stream.write(chunk)
      }
      if (!cancelled && !stream.closed) {
        await stream.end()
      }
    } catch (error) {
      if (!stream.closed) {
        void stream.cancel({
          code: 'internal',
          message: error instanceof Error ? error.message : 'File read failed',
        })
      }
    } finally {
      await reader.close().catch(() => {})
    }
  }

  private async handlePullArchive(
    request: IncomingLaneRequest,
    meta: Record<string, unknown>,
  ): Promise<void> {
    if (
      !Array.isArray(meta.paths) ||
      meta.paths.length === 0 ||
      meta.paths.length > MAX_ARCHIVE_PATHS
    ) {
      request.reject({ code: 'invalid_params', message: 'paths must be a non-empty array' })
      return
    }
    const projectPath = typeof meta.projectPath === 'string' ? meta.projectPath : undefined
    const targetSources: ArchiveTargetSource[] = []
    for (const raw of meta.paths) {
      if (typeof raw !== 'string') {
        request.reject({ code: 'invalid_params', message: 'Every path must be a string' })
        return
      }
      const resolved = resolveHostPath(raw, projectPath)
      if (!resolved) {
        request.reject({ code: 'invalid_params', message: `Invalid path: ${raw}` })
        return
      }
      const scoped = await verifyProjectScopedRealPath(resolved, raw, projectPath)
      if (!scoped.ok) {
        if (scoped.reason === 'outside') {
          request.reject({ code: 'invalid_params', message: `Path escapes project root: ${raw}` })
          return
        }
        continue
      }
      targetSources.push({ fsPath: scoped.fsPath, resolvedPath: resolved })
    }
    const targets = buildZipInputTargets(targetSources)

    const abort = new AbortController()
    let entries: ResolvedZipEntry[]
    try {
      entries = await collectZipEntries(targets, abort.signal)
    } catch (error) {
      if (error instanceof ZipArchiveError) {
        request.reject({
          code: isZipPermissionError(error)
            ? 'forbidden'
            : isZipLimitError(error)
              ? 'invalid_params'
              : 'internal',
          message: error.message,
          data: { archivePath: error.archivePath, errno: error.code },
        })
      } else {
        request.reject({
          code: isZipPermissionError(error) ? 'forbidden' : 'internal',
          message:
            error instanceof Error && error.message
              ? error.message
              : 'Unable to read files for archive',
        })
      }
      return
    }
    if (entries.length === 0) {
      request.reject({ code: 'not_found', message: 'No readable files found for archive' })
      return
    }

    const rawName =
      typeof meta.archiveName === 'string' ? sanitizeInboxFilename(meta.archiveName) : null
    const archiveName = rawName
      ? rawName.toLowerCase().endsWith('.zip')
        ? rawName
        : `${rawName}.zip`
      : defaultArchiveFilename(targets.map((t) => t.fsPath))

    const stream = request.accept()
    stream.onClose(() => abort.abort())

    try {
      const ack: PullArchiveAck = {
        ok: true,
        archiveName,
        entryCount: entries.length,
      }
      await stream.write(encodeNdjson(ack))
      for await (const chunk of streamZipEntries(entries, abort.signal)) {
        if (abort.signal.aborted || stream.closed) break
        await stream.write(chunk)
      }
      if (!abort.signal.aborted && !stream.closed) {
        await stream.end()
      }
    } catch (error) {
      if (!stream.closed) {
        const portError: PortError =
          error instanceof ZipArchiveError
            ? {
                code: isZipPermissionError(error)
                  ? 'forbidden'
                  : isZipLimitError(error)
                    ? 'invalid_params'
                    : 'internal',
                message: error.message,
                data: { archivePath: error.archivePath, errno: error.code },
              }
            : {
                code: isZipPermissionError(error) ? 'forbidden' : 'internal',
                message: error instanceof Error ? error.message : 'Archive stream failed',
              }
        void stream.cancel(portError)
      }
    }
  }

  private async handlePushFile(
    request: IncomingLaneRequest,
    meta: Record<string, unknown>,
  ): Promise<void> {
    const rawName = typeof meta.filename === 'string' ? sanitizeInboxFilename(meta.filename) : null
    if (!rawName) {
      request.reject({ code: 'invalid_params', message: 'Invalid filename' })
      return
    }
    const sizeBytes =
      typeof meta.sizeBytes === 'number' &&
      Number.isSafeInteger(meta.sizeBytes) &&
      meta.sizeBytes >= 0
        ? meta.sizeBytes
        : -1
    if (sizeBytes < 0) {
      request.reject({ code: 'invalid_params', message: 'Invalid sizeBytes' })
      return
    }
    const expectedSha256 =
      typeof meta.sha256 === 'string' && /^[a-f0-9]{64}$/i.test(meta.sha256)
        ? meta.sha256.toLowerCase()
        : null
    const overwrite = meta.overwrite === 'replace' ? 'replace' : 'rename'
    const transferId =
      typeof meta.transferId === 'string' && meta.transferId.trim() !== ''
        ? meta.transferId
        : randomUUID()
    const inboxConfig = this.options.getInboxConfig()
    const inboxRoot = inboxConfig.dir?.trim() || this.getDefaultInboxDir()
    const projectPath = typeof meta.projectPath === 'string' ? meta.projectPath : undefined
    let targetRoot: string
    if (typeof meta.targetDir === 'string' && meta.targetDir.length > 0) {
      const resolved = resolveHostPath(meta.targetDir, projectPath)
      if (!resolved) {
        request.reject({ code: 'invalid_params', message: 'Invalid targetDir' })
        return
      }
      targetRoot = resolved
    } else if (hasUsableProjectPath(projectPath)) {
      targetRoot = path.resolve(projectPath)
    } else {
      targetRoot = inboxRoot
    }

    try {
      await mkdir(targetRoot, { recursive: true })
      targetRoot = await realpath(targetRoot)
    } catch {
      request.reject({ code: 'forbidden', message: 'Unable to prepare target directory' })
      return
    }

    // Push always starts at offset zero. Each request owns a fresh staging
    // file, even if two peers happen to send the same transfer id.
    const partPath = path.join(targetRoot, `.kettu-upload-${randomUUID()}.part`)
    const askFirst = inboxConfig.requireConfirm && (await isSameFolder(targetRoot, inboxRoot))
    const stream = request.accept()
    if (askFirst) {
      const { requestConfirmation, confirmTimeoutMs } = this.options
      const answer = requestConfirmation
        ? await askToReceive(
            requestConfirmation,
            { transferId, filename: rawName, sizeBytes, sha256: expectedSha256 ?? '' },
            request.device,
            stream,
            confirmTimeoutMs ?? INBOX_SEND_TIMEOUT_MS,
          )
        : 'declined'
      if (answer === 'cancelled') return
      if (answer === 'declined') {
        try {
          await stream.write(
            encodeNdjson({
              ok: false,
              error: 'declined',
              message: requestConfirmation
                ? 'Inbox transfer declined or timed out'
                : 'Host requires confirmation for inbox transfers',
            } satisfies TransferErrorFrame),
          )
          await stream.end()
        } catch {
          if (!stream.closed) void stream.cancel().catch(() => {})
        }
        return
      }
    }
    let writer: NativeTransferWriterHandle | null = null
    let writeError: Error | null = null
    let aborted = false
    let writeChain: Promise<void> = Promise.resolve()

    const abortWriter = async (): Promise<void> => {
      const active = writer
      writer = null
      await active?.abort().catch(() => {})
    }

    try {
      writer = await (this.options.openPartWriter ?? openTransferPartWriter)({
        partPath,
        declaredSize: sizeBytes,
        computeSha256: true,
        mode: 0o600,
      })
      await stream.write(encodeNdjson({ ok: true, resumeOffset: 0 } satisfies PushFileAck))

      await new Promise<void>((resolve) => {
        stream.onData((chunk) => {
          if (writeError || aborted) {
            stream.consume(chunk.byteLength)
            return
          }
          writeChain = writeChain.then(async () => {
            try {
              if (writeError || aborted || !writer) return
              await writer.writeChunk(chunk)
            } catch (err) {
              if (isNativeTransferError(err, 'size_overflow')) {
                writeError = new Error('Received more bytes than declared sizeBytes')
              } else {
                writeError = err instanceof Error ? err : new Error(String(err))
              }
            } finally {
              stream.consume(chunk.byteLength)
            }
          })
        })
        stream.onEnd(() => resolve())
        stream.onClose((err) => {
          if (err || !stream.remoteEnded) aborted = true
          resolve()
        })
      })

      await writeChain

      if (aborted) {
        await abortWriter()
        return
      }
      const failedWrite = writeError as Error | null
      if (failedWrite) {
        await abortWriter()
        await stream.write(
          encodeNdjson({ done: false, error: 'io_error', message: failedWrite.message }),
        )
        await stream.end()
        return
      }
      if (!writer || writer.bytesWritten !== sizeBytes) {
        await abortWriter()
        await stream.write(
          encodeNdjson({ done: false, error: 'size_mismatch', message: 'Incomplete file upload' }),
        )
        await stream.end()
        return
      }

      let finished
      try {
        finished = await writer.finish(true)
      } catch (err) {
        await abortWriter()
        await stream.write(
          encodeNdjson({
            done: false,
            error: 'io_error',
            message: err instanceof Error ? err.message : 'Failed to persist uploaded file',
          }),
        )
        await stream.end()
        return
      }

      const actualSha = finished.sha256
      if (!actualSha) throw new Error('Missing upload digest')
      if (expectedSha256 && actualSha !== expectedSha256) {
        await abortWriter()
        await stream.write(
          encodeNdjson({ done: false, error: 'checksum_mismatch', message: 'SHA-256 mismatch' }),
        )
        await stream.end()
        return
      }

      let final: { savedName: string; savedPath: string }
      try {
        final = await writer.commitToDir(targetRoot, rawName, overwrite === 'replace')
        writer = null
      } catch (err) {
        await abortWriter()
        await stream.write(
          encodeNdjson({
            done: false,
            error: 'io_error',
            message: err instanceof Error ? err.message : 'Failed to finalize uploaded file',
          }),
        )
        await stream.end()
        return
      }
      await stream.write(
        encodeNdjson({
          done: true,
          savedPath: final.savedPath,
          savedName: final.savedName,
          bytesWritten: finished.bytesWritten,
          sha256: actualSha,
        } satisfies PushFileDone),
      )
      await stream.end()
    } catch (error) {
      await abortWriter()
      if (!stream.closed) {
        void stream.cancel({
          code: 'internal',
          message: error instanceof Error ? error.message : 'Upload failed',
        })
      }
    }
  }
}

function transferCancelledError(signal?: AbortSignal): Error {
  if (signal?.reason instanceof Error) return signal.reason
  return new PortRequestError({ code: 'unavailable', message: 'Cancelled by user' })
}

function throwIfAborted(signal?: AbortSignal): void {
  if (signal?.aborted) throw transferCancelledError(signal)
}

async function openTransferStream(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  meta: FileTransferMeta,
  signal?: AbortSignal,
): Promise<MuxStream> {
  throwIfAborted(signal)
  const openPromise = openDataStream(
    hostId,
    { kind: 'core', service: 'file-transfer' },
    meta,
    signal ? { signal } : undefined,
  )
  if (!signal) return openPromise

  let settled = false
  return new Promise<MuxStream>((resolve, reject) => {
    const cancelLateStream = (stream: MuxStream): void => {
      if (!stream.closed) {
        void stream.cancel({ code: 'unavailable', message: 'Cancelled by user' })
      }
    }
    const onAbort = (): void => {
      if (settled) return
      settled = true
      reject(transferCancelledError(signal))
    }
    signal.addEventListener('abort', onAbort, { once: true })
    openPromise.then(
      (stream) => {
        signal.removeEventListener('abort', onAbort)
        if (settled || signal.aborted) {
          cancelLateStream(stream)
          if (!settled) {
            settled = true
            reject(transferCancelledError(signal))
          }
          return
        }
        settled = true
        resolve(stream)
      },
      (err) => {
        signal.removeEventListener('abort', onAbort)
        if (settled) return
        settled = true
        reject(signal.aborted ? transferCancelledError(signal) : err)
      },
    )
  })
}

function parsePullFileAck(rawHeader: unknown): PullFileAck {
  if (!isPlainObject(rawHeader) || rawHeader.ok !== true) {
    throw new Error(
      isPlainObject(rawHeader) && typeof rawHeader.message === 'string'
        ? rawHeader.message
        : 'Remote file pull rejected',
    )
  }
  if (
    typeof rawHeader.length !== 'number' ||
    !Number.isSafeInteger(rawHeader.length) ||
    rawHeader.length < 0
  ) {
    throw new Error('Remote file pull ACK missing valid length')
  }
  return rawHeader as unknown as PullFileAck
}

/** Wait for the full response. The ACK can share its packet with the first body bytes. */
function readFirstFrameAndRemainder<T extends PullFileAck | PullArchiveAck>(
  stream: MuxStream,
  parseHeader: (raw: unknown) => T,
  onBodyChunk: (chunk: Uint8Array) => Promise<void>,
): Promise<T> {
  return new Promise((resolve, reject) => {
    let header: T | undefined
    let failed = false
    let headerBuf = new Uint8Array(0)
    let chain = Promise.resolve()
    const fail = (error: unknown): void => {
      failed = true
      reject(error)
    }
    stream.onData((chunk) => {
      chain = chain
        .then(async () => {
          try {
            if (failed) return
            let body = chunk
            if (!header) {
              const nl = chunk.indexOf(10)
              const prefix = nl < 0 ? chunk : chunk.subarray(0, nl)
              if (headerBuf.length + prefix.length > MAX_CONTROL_FRAME_BYTES) {
                throw new Error('Control frame exceeded limit')
              }
              const merged = new Uint8Array(headerBuf.length + prefix.length)
              merged.set(headerBuf)
              merged.set(prefix, headerBuf.length)
              if (nl < 0) {
                headerBuf = merged
                return
              }
              header = parseHeader(JSON.parse(textDecoder.decode(merged)))
              body = chunk.subarray(nl + 1)
            }
            if (body.length) await onBodyChunk(body)
          } finally {
            stream.consume(chunk.byteLength)
          }
        })
        .catch(fail)
    })
    stream.onEnd(() => {
      void chain.then(() => {
        if (failed) return
        if (header) resolve(header)
        else fail(new Error('Stream ended before control header'))
      })
    })
    stream.onClose((error) => {
      if (error || !stream.remoteEnded) {
        fail(new PortRequestError(error ?? { code: 'unavailable', message: 'Transfer cancelled' }))
      }
    })
  })
}

export interface PullTransferProgress {
  bytesReceived: number
  totalBytes: number | null
}

export type RemoteTransferTargetKind = 'file' | 'directory' | 'unknown'

/** Returns true when a `pull-file` rejection indicates the remote path is a directory. */
export function isPullFileDirectoryError(error: unknown): boolean {
  if (isDirectoryReadError(error)) return true
  if (error instanceof PortRequestError) {
    return error.code === 'invalid_params' && error.message === 'Target path is not a regular file'
  }
  return false
}

/**
 * Probes whether a remote transfer path is a regular file or a directory using a zero-byte
 * `pull-file` request so no file data is transferred and older hosts remain supported.
 */
export async function probeRemoteFileTarget(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  params: { path: string; projectPath?: string },
  options?: { signal?: AbortSignal },
): Promise<RemoteTransferTargetKind> {
  const signal = options?.signal
  let stream: MuxStream
  try {
    stream = await openTransferStream(
      openDataStream,
      hostId,
      {
        op: 'pull-file',
        path: params.path,
        ...(params.projectPath ? { projectPath: params.projectPath } : {}),
        offset: 0,
        length: 0,
      },
      signal,
    )
  } catch (error) {
    return isPullFileDirectoryError(error) ? 'directory' : 'unknown'
  }

  const onAbortSignal = (): void => {
    if (!stream.closed) {
      void stream.cancel({ code: 'unavailable', message: 'Probe cancelled' })
    }
  }
  if (signal?.aborted) {
    onAbortSignal()
    return 'unknown'
  }
  signal?.addEventListener('abort', onAbortSignal, { once: true })

  try {
    await readFirstFrameAndRemainder(stream, parsePullFileAck, async () => {})
    await stream.end()
    return 'file'
  } catch {
    if (!stream.closed) {
      void stream.cancel({ code: 'unavailable', message: 'Probe closed' })
    }
    return 'unknown'
  } finally {
    signal?.removeEventListener('abort', onAbortSignal)
  }
}

interface PullToPathOptions {
  signal?: AbortSignal
  onProgress?: (progress: PullTransferProgress) => void
  openPartWriter?: typeof openTransferPartWriter
}

/** Keep protocol flow control tied to the actual completion of each disk write. */
async function pullRemoteToPath<T extends PullFileAck | PullArchiveAck>(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  meta: Extract<FileTransferMeta, { op: 'pull-file' | 'pull-archive' }>,
  destPath: string,
  parse: (raw: unknown) => T,
  options?: PullToPathOptions,
): Promise<{ ack: T; bytesWritten: number; sha256: string | null }> {
  const signal = options?.signal
  const stream = await openTransferStream(openDataStream, hostId, meta, signal)
  let writer: NativeTransferWriterHandle | undefined
  const onAbort = (): void => {
    writer?.cancel()
    if (!stream.closed) void stream.cancel({ code: 'unavailable', message: 'Cancelled by user' })
  }
  signal?.addEventListener('abort', onAbort, { once: true })
  try {
    throwIfAborted(signal)
    const part = await (options?.openPartWriter ?? openTransferPartWriter)({
      partPath: downloadPartPathFor(destPath),
      computeSha256: meta.op === 'pull-file',
      mode: 0o644,
      createParentDir: true,
    })
    writer = part
    throwIfAborted(signal)
    let totalBytes: number | null = null
    const ack = await readFirstFrameAndRemainder(
      stream,
      (raw) => {
        const header = parse(raw)
        if ('length' in header) {
          totalBytes = header.length
          part.setExpectedSize(totalBytes)
          options?.onProgress?.({ bytesReceived: 0, totalBytes })
        }
        return header
      },
      async (chunk) => {
        throwIfAborted(signal)
        try {
          const bytesReceived = await part.writeChunk(chunk)
          throwIfAborted(signal)
          options?.onProgress?.({ bytesReceived, totalBytes })
        } catch (error) {
          if (isNativeTransferError(error, 'size_overflow')) {
            throw new Error(`Remote file download exceeded declared length (${totalBytes} bytes)`, {
              cause: error,
            })
          }
          throw error
        }
      },
    )
    throwIfAborted(signal)
    if ('length' in ack && part.bytesWritten !== ack.length) {
      throw new Error(
        `Incomplete remote file download: received ${part.bytesWritten} of ${ack.length} bytes`,
      )
    }
    const persisted = await part.finish(true)
    if (meta.op === 'pull-file' && !persisted.sha256) throw new Error('Missing file digest')
    await stream.end()
    throwIfAborted(signal)
    await part.commitToPath(destPath)
    return { ack, ...persisted }
  } catch (err) {
    if (!stream.closed) {
      void stream.cancel({
        code: 'unavailable',
        message: err instanceof Error ? err.message : 'Transfer failed',
      })
    }
    await writer?.abort()
    throw signal?.aborted ? transferCancelledError(signal) : err
  } finally {
    signal?.removeEventListener('abort', onAbort)
  }
}

/** Pulls any remote file over Data Lane directly into `destPath` on local disk. */
export async function pullRemoteFileToPath(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  params: { path: string; projectPath?: string; destPath: string },
  options?: PullToPathOptions,
): Promise<{ filename: string; bytesWritten: number; sha256: string }> {
  const { ack, bytesWritten, sha256 } = await pullRemoteToPath(
    openDataStream,
    hostId,
    {
      op: 'pull-file',
      path: params.path,
      ...(params.projectPath ? { projectPath: params.projectPath } : {}),
    },
    params.destPath,
    parsePullFileAck,
    options,
  )
  return { filename: ack.filename, bytesWritten, sha256: sha256! }
}

/** Pulls one or more remote files/directories as a streaming ZIP directly into `destPath`. */
export async function pullRemoteArchiveToPath(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  params: { paths: string[]; projectPath?: string; archiveName?: string; destPath: string },
  options?: PullToPathOptions,
): Promise<{ archiveName: string; entryCount: number; bytesWritten: number }> {
  const { ack, bytesWritten } = await pullRemoteToPath(
    openDataStream,
    hostId,
    {
      op: 'pull-archive',
      format: 'zip',
      paths: params.paths,
      ...(params.projectPath ? { projectPath: params.projectPath } : {}),
      ...(params.archiveName ? { archiveName: params.archiveName } : {}),
    },
    params.destPath,
    (raw): PullArchiveAck => {
      if (
        !isPlainObject(raw) ||
        raw.ok !== true ||
        typeof raw.archiveName !== 'string' ||
        typeof raw.entryCount !== 'number' ||
        !Number.isSafeInteger(raw.entryCount) ||
        raw.entryCount < 0
      ) {
        throw new Error(
          isPlainObject(raw) && typeof raw.message === 'string'
            ? raw.message
            : 'Remote archive pull rejected',
        )
      }
      return { ok: true, archiveName: raw.archiveName, entryCount: raw.entryCount }
    },
    options,
  )
  return { archiveName: ack.archiveName, entryCount: ack.entryCount, bytesWritten }
}

/** Pushes any local file directly to a remote host's targetDir (or default inbox) over Data Lane. */
export async function pushLocalFileToRemote(
  openDataStream: FileTransferOpenStreamFn,
  hostId: string,
  params: {
    localPath: string
    filename?: string
    targetDir?: string
    projectPath?: string
    overwrite?: 'rename' | 'replace'
  },
  options?: {
    signal?: AbortSignal
    onProgress?: (progress: { bytesSent: number; totalBytes: number }) => void
  },
): Promise<PushFileDone> {
  const signal = options?.signal
  throwIfAborted(signal)

  let reader: NativeTransferReaderHandle
  try {
    reader = await openTransferDownload(params.localPath)
  } catch (error) {
    if (isNativeTransferError(error, 'is_directory') || isNativeTransferError(error, 'not_file')) {
      throw new Error('Only regular files can be pushed', { cause: error })
    }
    throw error
  }

  const onAbortReader = (): void => {
    reader.cancel()
  }
  signal?.addEventListener('abort', onAbortReader, { once: true })

  try {
    throwIfAborted(signal)
    // Compute SHA-256 on the open native reader before streaming for end-to-end integrity.
    const sha256 = await reader.hashSha256()
    throwIfAborted(signal)
    const fileSize = reader.size
    const filename = params.filename ?? path.basename(params.localPath)

    const stream = await openTransferStream(
      openDataStream,
      hostId,
      {
        op: 'push-file',
        transferId: randomUUID(),
        filename,
        sizeBytes: fileSize,
        sha256,
        ...(params.targetDir ? { targetDir: params.targetDir } : {}),
        ...(params.projectPath ? { projectPath: params.projectPath } : {}),
        ...(params.overwrite ? { overwrite: params.overwrite } : {}),
      },
      signal,
    )
    const onAbortSignal = (): void => {
      reader.cancel()
      if (!stream.closed) {
        void stream.cancel({ code: 'unavailable', message: 'Cancelled by user' })
      }
    }
    signal?.addEventListener('abort', onAbortSignal, { once: true })

    const frames: unknown[] = []
    let frameWaiter: (() => void) | null = null
    let streamError: Error | null = null
    let buf = ''
    stream.onData((chunk) => {
      buf += textDecoder.decode(chunk, { stream: true })
      stream.consume(chunk.byteLength)
      for (;;) {
        const nl = buf.indexOf('\n')
        if (nl < 0) break
        const line = buf.slice(0, nl).trim()
        buf = buf.slice(nl + 1)
        if (line) {
          try {
            frames.push(JSON.parse(line))
          } catch (err) {
            streamError = err instanceof Error ? err : new Error('Malformed server frame')
          }
          frameWaiter?.()
        }
      }
    })
    stream.onClose((error) => {
      if (error || frames.length === 0) {
        streamError = new PortRequestError(
          error ?? { code: 'unavailable', message: 'Upload cancelled' },
        )
        frameWaiter?.()
      }
    })

    const nextFrame = async (): Promise<unknown> => {
      while (frames.length === 0) {
        if (streamError) throw streamError
        throwIfAborted(signal)
        await new Promise<void>((res) => {
          frameWaiter = () => {
            frameWaiter = null
            res()
          }
        })
      }
      return frames.shift()
    }

    try {
      throwIfAborted(signal)
      const ack = await nextFrame()
      if (!isPlainObject(ack) || ack.ok !== true) {
        throw new Error(
          isPlainObject(ack) && typeof ack.message === 'string' ? ack.message : 'Upload rejected',
        )
      }
      let bytesSent = 0
      for (;;) {
        throwIfAborted(signal)
        const chunk = await reader.readNext(CHUNK_BYTES)
        if (!chunk) break
        await stream.write(chunk, signal ? { signal } : undefined)
        bytesSent += chunk.byteLength
        options?.onProgress?.({ bytesSent, totalBytes: fileSize })
      }
      throwIfAborted(signal)
      await stream.end()

      const done = await nextFrame()
      if (!isPlainObject(done) || done.done !== true) {
        throw new Error(
          isPlainObject(done) && typeof done.message === 'string' ? done.message : 'Upload failed',
        )
      }
      return done as unknown as PushFileDone
    } catch (err) {
      if (!stream.closed) {
        void stream.cancel({
          code: 'unavailable',
          message: err instanceof Error ? err.message : 'Upload failed',
        })
      }
      throw err
    } finally {
      signal?.removeEventListener('abort', onAbortSignal)
    }
  } finally {
    signal?.removeEventListener('abort', onAbortReader)
    await reader.close().catch(() => {})
  }
}
