// Low-level file I/O, locking, encoding-aware reads, and atomic replacement helpers shared by
// FilesService and plugin-runtime file operations while keeping core project I/O on the Rust kernel.

import { execFile, type ExecFileException } from 'node:child_process'
import { createHash, randomBytes } from 'node:crypto'
import type { BigIntStats, Stats } from 'node:fs'
import { lstat, open, rename, unlink, type FileHandle } from 'node:fs/promises'
import path from 'node:path'
import {
  copyFileName,
  isRelativePathWithin,
  type FileContent,
  type FileList,
  type FileWritten,
} from '@shared/files'
import type { Platform } from '@shared/platform'
import { HostError, invalidParams, notFound } from '../errors'
import { t } from '../i18n'
import { decodeText, type EncodingChoice } from '../text-encoding/decode'

// Prefix distinguishes stat+sample tokens for >limit files from raw SHA-256 content hashes.
const OVERSIZE_VERSION_PREFIX = 'stat:'
const OVERSIZE_SAMPLE_BYTES = 8 * 1024
const BACKUP_CHUNK_BYTES = 64 * 1024

// Windows refuses to replace a file another program holds open; a write in place still works.
const RENAME_REFUSED: ReadonlySet<string> = new Set(['EPERM', 'EACCES', 'EBUSY'])

// Filesystems without POSIX mode support (e.g. WSL 9P shares, DrvFS without metadata, SMB/CIFS,
// FAT/exFAT, and some FUSE mounts) reject fchmod on a freshly written temporary file.
const CHMOD_UNSUPPORTED: ReadonlySet<string> = new Set([
  'EPERM',
  'ENOTSUP',
  'EOPNOTSUPP',
  'EINVAL',
  'ENOSYS',
])

// Attached automatically by the macOS 13+ kernel to newly created files and immutable from
// user space, so its sole presence does not require seeding the replacement temp file from `real`.
const KERNEL_MANAGED_MACOS_XATTRS: ReadonlySet<string> = new Set(['com.apple.provenance'])
const MACOS_XATTR_TIMEOUT_MS = 30_000
const MACOS_XATTR_MAX_BUFFER = 4 * 1024 * 1024
const XATTR_UNSUPPORTED_PATTERN =
  /\b(?:ENOTSUP|EOPNOTSUPP|ENOSYS)\b|\[Errno (?:45|78)\]|Operation not supported|Function not implemented/i

/** The encoding the user chose for a file, by its absolute path. */
export type EncodingChoiceOf = (file: string) => Promise<EncodingChoice>

/** `FileContent` with a version token on `binary` and `too-large` results for conflict checks. */
export type VersionedFileContent =
  | Exclude<FileContent, { kind: 'binary' | 'too-large' }>
  | (Extract<FileContent, { kind: 'binary' }> & { version: string })
  | (Extract<FileContent, { kind: 'too-large' }> & { version: string })

export interface InPlaceHandle {
  stat(): Promise<Pick<Stats, 'size'>>
  read(
    buffer: Uint8Array,
    offset: number,
    length: number,
    position: number,
  ): Promise<{ bytesRead: number }>
  write(
    buffer: Uint8Array,
    offset: number,
    length: number,
    position: number,
  ): Promise<{ bytesWritten: number }>
  truncate(len: number): Promise<void>
  sync(): Promise<void>
}

interface InPlaceBackup {
  bytes: Buffer
  complete: boolean
}

export type RunSystemCommand = (
  file: string,
  args: readonly string[],
  options: { timeoutMs: number; maxBuffer: number; env: NodeJS.ProcessEnv },
) => Promise<{ stdout: string; stderr: string }>

export interface MacosExtendedAttributesOps {
  hasExtendedAttributes(sourcePath: string): Promise<boolean>
  copyExtendedAttributes(sourcePath: string, tempPath: string): Promise<void>
}

function byCodeUnit(a: string, b: string): number {
  return a < b ? -1 : a > b ? 1 : 0
}

type LockMode = 'shared' | 'exclusive'

interface LockWaiter {
  mode: LockMode
  grant: () => void
}

interface LockSlot {
  shared: number
  exclusive: boolean
  waiters: LockWaiter[]
}

/** Reader-writer key lock with deterministic ordering to prevent deadlocks across path sets. */
export class KeyLock {
  private readonly slots = new Map<string, LockSlot>()

  async run<T>(keys: readonly string[], fn: () => Promise<T>): Promise<T> {
    return this.runLock({ exclusive: keys }, fn)
  }

  async runLock<T>(
    locks: { exclusive?: readonly string[]; shared?: readonly string[] },
    fn: () => Promise<T>,
  ): Promise<T> {
    const modes = new Map<string, LockMode>()
    for (const key of locks.shared ?? []) modes.set(key, 'shared')
    for (const key of locks.exclusive ?? []) modes.set(key, 'exclusive')
    const ordered = [...modes.entries()].sort(([a], [b]) => byCodeUnit(a, b))
    return this.acquire(ordered, 0, fn)
  }

  private acquireKey(key: string, mode: LockMode): Promise<void> {
    let slot = this.slots.get(key)
    if (!slot) {
      slot = { shared: 0, exclusive: false, waiters: [] }
      this.slots.set(key, slot)
    }
    if (mode === 'shared') {
      if (!slot.exclusive && slot.waiters.length === 0) {
        slot.shared++
        return Promise.resolve()
      }
    } else if (!slot.exclusive && slot.shared === 0 && slot.waiters.length === 0) {
      slot.exclusive = true
      return Promise.resolve()
    }
    return new Promise<void>((resolve) => {
      slot.waiters.push({ mode, grant: resolve })
    })
  }

  private releaseKey(key: string, mode: LockMode): void {
    const slot = this.slots.get(key)
    if (!slot) return
    if (mode === 'shared') slot.shared--
    else slot.exclusive = false

    if (!slot.exclusive && slot.shared === 0) {
      const next = slot.waiters[0]
      if (next) {
        if (next.mode === 'exclusive') {
          slot.waiters.shift()
          slot.exclusive = true
          next.grant()
        } else {
          while (slot.waiters[0]?.mode === 'shared') {
            const waiter = slot.waiters.shift()!
            slot.shared++
            waiter.grant()
          }
        }
      }
    }
    if (!slot.exclusive && slot.shared === 0 && slot.waiters.length === 0) {
      this.slots.delete(key)
    }
  }

  private async acquire<T>(
    entries: readonly (readonly [string, LockMode])[],
    index: number,
    fn: () => Promise<T>,
  ): Promise<T> {
    if (index >= entries.length) return fn()
    const [key, mode] = entries[index]!
    await this.acquireKey(key, mode)
    try {
      return await this.acquire(entries, index + 1, fn)
    } finally {
      this.releaseKey(key, mode)
    }
  }
}

/** The version of a file read whole, to compare it with later. */
export const versionOf = (bytes: Uint8Array): string =>
  createHash('sha256').update(bytes).digest('hex')

/** A list with its digest, or only the digest when it is the one the caller already holds. */
export function answerFileList(list: FileList, known: string | undefined): FileList {
  const digest = createHash('sha256').update(JSON.stringify(list)).digest('hex').slice(0, 32)
  if (known !== digest) return { ...list, digest }
  return { paths: [], folders: [], truncated: list.truncated, digest, unchanged: true }
}

/** Bounded read from an already authorized handle starting at offset 0. */
export async function readBytes(
  handle: Pick<InPlaceHandle, 'read'>,
  length: number,
): Promise<Buffer> {
  return readBytesAt(handle, 0, length)
}

/** Bounded read from an already authorized handle starting at `position`. */
export async function readBytesAt(
  handle: Pick<InPlaceHandle, 'read'>,
  position: number,
  length: number,
): Promise<Buffer> {
  const buffer = Buffer.allocUnsafe(length)
  let filled = 0
  while (filled < length) {
    const { bytesRead } = await handle.read(buffer, filled, length - filled, position + filled)
    if (bytesRead === 0) break
    filled += bytesRead
  }
  return buffer.subarray(0, filled)
}

/**
 * Computes a conflict-check token for a file larger than the read limit without loading it into
 * memory: combines device, inode, byte size, nanosecond mtime, and bounded head/mid/tail samples.
 */
export async function oversizeVersionFromHandle(
  handle: FileHandle,
  info: BigIntStats,
): Promise<string> {
  const hash = createHash('sha256')
  hash.update(
    `${info.dev.toString()}:${info.ino.toString()}:${info.size.toString()}:${info.mtimeNs.toString()}\0`,
  )
  if (info.size <= BigInt(Number.MAX_SAFE_INTEGER)) {
    const size = Number(info.size)
    const sample = Math.min(OVERSIZE_SAMPLE_BYTES, size)
    const head = sample > 0 ? await readBytesAt(handle, 0, sample) : Buffer.alloc(0)
    const midStart = Math.max(0, Math.floor((size - sample) / 2))
    const mid = midStart > 0 ? await readBytesAt(handle, midStart, sample) : Buffer.alloc(0)
    const tailStart = Math.max(0, size - sample)
    const tail =
      tailStart > midStart ? await readBytesAt(handle, tailStart, sample) : Buffer.alloc(0)
    for (const chunk of [head, mid, tail]) {
      hash.update(`${chunk.byteLength}:`)
      hash.update(chunk)
      hash.update('\0')
    }
  }
  return `${OVERSIZE_VERSION_PREFIX}${hash.digest('hex')}`
}

/** Writes all of `data` starting at `startOffset`, looping across short writes and failing on zero progress. */
export async function writeAll(
  handle: Pick<InPlaceHandle, 'write'>,
  data: Uint8Array,
  startOffset = 0,
): Promise<void> {
  if (!Number.isInteger(startOffset) || startOffset < 0) {
    throw new RangeError(`Invalid write start offset: ${startOffset}`)
  }
  let written = 0
  while (written < data.byteLength) {
    const remaining = data.byteLength - written
    const { bytesWritten } = await handle.write(data, written, remaining, startOffset + written)
    if (!Number.isInteger(bytesWritten) || bytesWritten <= 0 || bytesWritten > remaining) {
      throw new Error(
        bytesWritten === 0
          ? `Short write made no progress at offset ${startOffset + written} (${remaining} bytes remaining)`
          : `Invalid bytesWritten (${bytesWritten}) at offset ${startOffset + written} (${remaining} bytes remaining)`,
      )
    }
    written += bytesWritten
  }
}

async function readInPlaceBackup(
  handle: Pick<InPlaceHandle, 'stat' | 'read'>,
  writeLength: number,
  maxBackupBytes: number,
): Promise<InPlaceBackup> {
  const before = await handle.stat()
  if (before.size <= maxBackupBytes) {
    const cap = maxBackupBytes + 1
    const firstLength = Math.min(before.size + 1, cap)
    const first = await readBytes(handle, firstLength)
    if (first.byteLength <= before.size) {
      return { bytes: first, complete: true }
    }
    if (first.byteLength >= cap) {
      return { bytes: first.subarray(0, Math.min(writeLength, first.byteLength)), complete: false }
    }
    const chunks: Buffer[] = [first]
    let total = first.byteLength
    while (total < cap) {
      const want = Math.min(BACKUP_CHUNK_BYTES, cap - total)
      const chunk = Buffer.allocUnsafe(want)
      const { bytesRead } = await handle.read(chunk, 0, want, total)
      if (bytesRead === 0) break
      chunks.push(chunk.subarray(0, bytesRead))
      total += bytesRead
    }
    const combined = Buffer.concat(chunks, total)
    if (total <= maxBackupBytes) {
      return { bytes: combined, complete: true }
    }
    return { bytes: combined.subarray(0, Math.min(writeLength, total)), complete: false }
  }
  const prefixLength = Math.min(writeLength, before.size)
  const bytes = prefixLength === 0 ? Buffer.alloc(0) : await readBytes(handle, prefixLength)
  return { bytes, complete: prefixLength > 0 && bytes.byteLength < prefixLength }
}

async function rollbackInPlace(
  handle: Pick<InPlaceHandle, 'stat' | 'write' | 'truncate' | 'sync'>,
  backup: InPlaceBackup,
): Promise<void> {
  try {
    let needsFinalTruncate = backup.complete
    if (backup.complete) {
      const current = await handle.stat().catch(() => null)
      if (current !== null) {
        needsFinalTruncate = false
        if (current.size > backup.bytes.byteLength) {
          // Trim excess growth first so recovery has room even after ENOSPC.
          await handle.truncate(backup.bytes.byteLength).catch(() => {
            needsFinalTruncate = true
          })
        }
      }
    }
    await writeAll(handle, backup.bytes, 0)
    if (needsFinalTruncate) {
      await handle.truncate(backup.bytes.byteLength)
    }
  } finally {
    await handle.sync().catch(() => {})
  }
}

/**
 * Overwrites an already-open file handle in place without pre-truncating: snapshots original bytes,
 * writes the full payload, trims any old tail only after all bytes land, syncs, verifies the synced
 * size on disk, and rolls back on failure without masking the original error.
 */
export async function writeHandleInPlace(
  handle: InPlaceHandle,
  bytes: Uint8Array,
  maxBackupBytes: number,
): Promise<FileWritten> {
  const backup = await readInPlaceBackup(handle, bytes.byteLength, maxBackupBytes)
  let truncated = false
  try {
    await writeAll(handle, bytes, 0)
    await handle.truncate(bytes.byteLength)
    truncated = true
    await handle.sync()
    const synced = await handle.stat()
    if (synced.size !== bytes.byteLength) {
      throw new Error(
        `In-place write size mismatch: expected ${bytes.byteLength} bytes, got ${synced.size}`,
      )
    }
    return { version: versionOf(bytes), size: synced.size }
  } catch (error) {
    if (backup.complete || !truncated) {
      await rollbackInPlace(handle, backup).catch(() => {})
    }
    throw error
  }
}

/**
 * Restores POSIX mode bits on an open temporary file handle where supported. Windows has no POSIX
 * umask or permission bits and 9P/UNC redirectors reject fchmod, so it is skipped on win32; on
 * POSIX, unsupported-filesystem errors are ignored while real I/O errors propagate.
 */
export async function preserveFileMode(
  handle: { chmod(mode: number): Promise<void> },
  mode: number,
  platform: Platform,
): Promise<void> {
  if (platform === 'win32') return
  const bits = mode & 0o7777
  if (bits === 0) return
  try {
    await handle.chmod(bits)
  } catch (error) {
    const code = (error as NodeJS.ErrnoException | undefined)?.code ?? ''
    if (!CHMOD_UNSUPPORTED.has(code)) throw error
  }
}

function runSystemCommand(
  file: string,
  args: readonly string[],
  options: { timeoutMs: number; maxBuffer: number; env: NodeJS.ProcessEnv },
): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    execFile(
      file,
      args,
      {
        encoding: 'utf8',
        timeout: options.timeoutMs,
        maxBuffer: options.maxBuffer,
        env: options.env,
        windowsHide: true,
      },
      (error, stdout, stderr) => {
        if (error) {
          const err = error as ExecFileException & { stdout?: string; stderr?: string }
          err.stdout = stdout
          err.stderr = stderr
          reject(err)
          return
        }
        resolve({ stdout, stderr })
      },
    )
  })
}

/**
 * Parses `/usr/bin/xattr -s` output into attribute names that require migration onto a newly
 * created replacement file, excluding kernel-managed `com.apple.provenance`.
 */
export function parsePreservableMacosXattrs(stdout: string): string[] {
  return stdout
    .split('\n')
    .map((line) => (line.endsWith('\r') ? line.slice(0, -1) : line))
    .filter((line) => line !== '' && !KERNEL_MANAGED_MACOS_XATTRS.has(line))
}

function isXattrUnsupportedError(error: unknown): boolean {
  const err = error as (NodeJS.ErrnoException & { stderr?: string }) | undefined
  const code = typeof err?.code === 'string' ? err.code : ''
  if (code === 'ENOTSUP' || code === 'EOPNOTSUPP' || code === 'ENOSYS') return true
  const detail = `${err?.stderr ?? ''}\n${err?.message ?? ''}`
  return XATTR_UNSUPPORTED_PATTERN.test(detail)
}

export function createMacosExtendedAttributesOps(
  runCommand: RunSystemCommand = runSystemCommand,
): MacosExtendedAttributesOps {
  return {
    async hasExtendedAttributes(sourcePath: string): Promise<boolean> {
      try {
        const { stdout, stderr } = await runCommand('/usr/bin/xattr', ['-s', '--', sourcePath], {
          timeoutMs: MACOS_XATTR_TIMEOUT_MS,
          maxBuffer: MACOS_XATTR_MAX_BUFFER,
          env: { ...process.env, LC_ALL: 'C' },
        })
        if (stderr.trim() !== '') {
          throw new Error(`Failed to inspect macOS extended attributes: ${stderr.trim()}`)
        }
        return parsePreservableMacosXattrs(stdout).length > 0
      } catch (error) {
        if (isXattrUnsupportedError(error)) return false
        const detail =
          (error as { stderr?: string } | undefined)?.stderr?.trim() ||
          (error instanceof Error ? error.message : String(error))
        throw new Error(
          `Unable to inspect macOS extended attributes before replacing file: ${detail}`,
          { cause: error },
        )
      }
    },

    async copyExtendedAttributes(sourcePath: string, tempPath: string): Promise<void> {
      try {
        const { stderr } = await runCommand('/bin/cp', ['--', sourcePath, tempPath], {
          timeoutMs: MACOS_XATTR_TIMEOUT_MS,
          maxBuffer: MACOS_XATTR_MAX_BUFFER,
          env: { ...process.env, LC_ALL: 'C' },
        })
        if (stderr.trim() !== '') {
          throw new Error(`macOS extended attributes copy reported a warning: ${stderr.trim()}`)
        }
      } catch (error) {
        const detail =
          (error as { stderr?: string } | undefined)?.stderr?.trim() ||
          (error instanceof Error ? error.message : String(error))
        throw new Error(
          `Unable to preserve macOS extended attributes before replacing file: ${detail}`,
          { cause: error },
        )
      }
    },
  }
}

export const DEFAULT_MACOS_XATTR_OPS = createMacosExtendedAttributesOps()

/**
 * The name of the `n`th copy of `name`: `a copy.ts`, `a copy 2.ts`; a folder keeps no extension.
 * Clamps the stem to stay within the platform's 255-unit filename component limit, or returns
 * `null` when even one stem character plus suffix and extension cannot fit.
 */
export function copyName(
  name: string,
  n: number,
  folder: boolean,
  platform?: Platform,
): string | null {
  return copyFileName(name, n, folder, platform)
}

/**
 * Builds a short, fixed-length sibling temporary path in the same directory as `real` so atomic
 * replacement of long filenames (e.g. 236-255 chars/bytes) never exceeds filesystem filename
 * component limits.
 */
export function atomicWriteTempPathFor(
  real: string,
  platform: Platform = process.platform === 'win32' ? 'win32' : 'linux',
): string {
  const paths = platform === 'win32' ? path.win32 : path.posix
  return paths.join(paths.dirname(real), `.kettu-${randomBytes(8).toString('hex')}.kettu-tmp`)
}

/**
 * Whether renaming directory `source` to `target` places it inside itself based on platform path
 * rules (`win32` folds case; `darwin`/`linux` check exact prefixes here).
 */
export function isDirectoryRenameIntoItself(
  source: string,
  target: string,
  platform: Platform,
): boolean {
  const slash = target.lastIndexOf('/')
  const parent = slash < 0 ? '' : target.slice(0, slash)
  if (parent === '') return false
  if (platform === 'win32') return isRelativePathWithin(parent, source, 'win32')
  return parent === source || parent.startsWith(`${source}/`)
}

export interface AtomicReplaceOptions {
  platform: Platform
  macosXattrs: MacosExtendedAttributesOps | null
  chmodHandle?(handle: FileHandle, mode: number): Promise<void>
  wrapInPlaceHandle?(handle: FileHandle): InPlaceHandle
  check?: () => Promise<void>
}

/** Writes beside `real`, runs `check`, and renames over it, falling back to in-place on win32 locks. */
export async function replaceFileAtomically(
  real: string,
  bytes: Buffer,
  mode: number,
  maxBackupBytes: number,
  options: AtomicReplaceOptions,
): Promise<FileWritten> {
  const temp = atomicWriteTempPathFor(real, options.platform)
  const fileMode = mode & 0o7777
  const xattrOps = options.macosXattrs
  const preserveXattrs = xattrOps !== null && (await xattrOps.hasExtendedAttributes(real))
  // Keep temp owner-writable while migrating xattrs from read-only sources; restore mode before sync.
  const openMode = preserveXattrs ? (fileMode || 0o666) | 0o600 : fileMode || 0o666
  const handle = await open(temp, 'wx', openMode)
  try {
    if (preserveXattrs && xattrOps) {
      if (((await handle.stat()).mode & 0o600) !== 0o600) {
        await preserveFileMode(handle, openMode, options.platform)
      }
      await xattrOps.copyExtendedAttributes(real, temp)
      const [handleInfo, tempInfo] = await Promise.all([handle.stat(), lstat(temp)])
      if (
        !tempInfo.isFile() ||
        tempInfo.ino !== handleInfo.ino ||
        tempInfo.dev !== handleInfo.dev
      ) {
        throw new Error(
          `Temporary file identity changed while preserving extended attributes: ${temp}`,
        )
      }
      await handle.truncate(0)
      await writeAll(handle, bytes, 0)
    } else {
      await handle.writeFile(bytes)
    }
    const chmodTarget = options.chmodHandle
      ? { chmod: (nextMode: number) => options.chmodHandle!(handle, nextMode) }
      : handle
    await preserveFileMode(chmodTarget, fileMode, options.platform)
    await handle.sync()
  } catch (error) {
    await handle.close().catch(() => {})
    await unlink(temp).catch(() => {})
    throw error
  }
  await handle.close()
  try {
    await options.check?.()
    await rename(temp, real)
  } catch (error) {
    await unlink(temp).catch(() => {})
    const code = (error as NodeJS.ErrnoException | undefined)?.code ?? ''
    if (options.platform !== 'win32' || !RENAME_REFUSED.has(code)) throw error
    await options.check?.()
    const rawHandle = await open(real, 'r+')
    const inPlaceHandle: InPlaceHandle = options.wrapInPlaceHandle
      ? options.wrapInPlaceHandle(rawHandle)
      : rawHandle
    let written: FileWritten
    try {
      written = await writeHandleInPlace(inPlaceHandle, bytes, maxBackupBytes)
    } catch (inPlaceError) {
      await rawHandle.close().catch(() => {})
      throw inPlaceError
    }
    await rawHandle.close()
    return written
  }
  return { version: versionOf(bytes), size: bytes.length }
}

function mapReadFsError(error: unknown, shown: string): Error {
  const code = (error as NodeJS.ErrnoException | undefined)?.code
  if (code === 'ENOENT' || code === 'ENOTDIR') return notFound(t('files.notExist', { path: shown }))
  if (code === 'EISDIR') {
    return invalidParams(t('files.notFile', { path: shown }), { reason: 'is_directory' })
  }
  return error instanceof Error ? error : new Error(String(error))
}

/**
 * Reads an already-validated regular file at `real` using the chosen or recognized text encoding,
 * keeping non-UTF-8 or lossy decodes read-only (`editable: false`) and reporting oversize files
 * with a `stat:` conflict token.
 */
export async function readContentWithEncoding(
  real: string,
  shown: string,
  limit: number,
  choice: EncodingChoice,
): Promise<VersionedFileContent> {
  let handle: FileHandle
  try {
    handle = await open(real, 'r')
  } catch (error) {
    throw mapReadFsError(error, shown)
  }
  try {
    const current = await handle.stat({ bigint: true })
    if (!current.isFile()) {
      throw invalidParams(
        t('files.notFile', { path: shown }),
        current.isDirectory() ? { reason: 'is_directory' } : undefined,
      )
    }
    const size = Number(current.size)
    if (size > limit) {
      const version = await oversizeVersionFromHandle(handle, current)
      return { kind: 'too-large', path: shown, size, limit, version }
    }
    let bytes = await readBytes(handle, size)
    // Re-check for growth during the read so we never hash a truncated prefix.
    const probe = Buffer.allocUnsafe(1)
    const { bytesRead } = await handle.read(probe, 0, 1, bytes.byteLength)
    if (bytesRead > 0) {
      const grown = await handle.stat({ bigint: true })
      const grownSize = Number(grown.size)
      if (grownSize > limit) {
        const version = await oversizeVersionFromHandle(handle, grown)
        return { kind: 'too-large', path: shown, size: grownSize, limit, version }
      }
      const rest = await readBytesAt(handle, bytes.byteLength, grownSize - bytes.byteLength)
      bytes = Buffer.concat([bytes, rest])
    }
    const read = decodeText(bytes, choice)
    const file = { path: shown, size: bytes.byteLength, version: versionOf(bytes) }
    if (!read) return { kind: 'binary', ...file, encoding: { used: null, chosen: choice.file } }
    return {
      kind: 'text',
      ...file,
      text: read.text,
      // Saving writes UTF-8, which would convert a file shown in any other encoding.
      editable: read.encoding === 'utf-8' && read.exact,
      encoding: {
        used: read.encoding,
        chosen: read.chosen,
        ...(read.passedOver && { passedOver: read.passedOver }),
      },
    }
  } catch (error) {
    if (error instanceof HostError) throw error
    throw mapReadFsError(error, shown)
  } finally {
    await handle.close()
  }
}
