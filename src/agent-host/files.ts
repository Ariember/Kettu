// A project's files for the Files pane: listed, read and searched through git when the project
// is in a repository, and through a bounded walk of the folder when it is not.

import type { Stats } from 'node:fs'
import path from 'node:path'
import {
  FILE_LIST_LIMIT,
  FILE_MATCH_CHARS,
  FILE_READ_LIMIT,
  FILE_SEARCH_LIMIT,
  HTML_PREVIEW_LIMIT,
  fileReadLimit,
  type DeviceFileContent,
  type FileContent,
  type FileList,
  type FileSearch,
  type FileWritten,
  type FolderList,
  type ProjectPathStat,
} from '@shared/files'
import type { MediaFile, MediaGrant } from '@shared/media'
import type { Platform } from '@shared/platform'
import { HostError, invalidParams, notFound } from './errors'
import { commandFailureText, GIT_TIMEOUT_MS, type Exec, type ExecResult } from './git/exec'
import { t } from './i18n'
import { mapLimit } from './map-limit'
import {
  commitRenameNative,
  createEntryNative,
  deleteEntriesNative,
  executeCopyNative,
  executeMoveNative,
  fileStampNative,
  inspectFileNative,
  locateProjectPathNative,
  planMoveLocksNative,
  prepareRenameNative,
  readBytesNative,
  readContentNative,
  readProjectFileNative,
  resolveFolderNative,
  resolveInsideNative,
  saveBytesNative,
  statProjectPathNative,
  uploadBytesNative,
  uploadPathNative,
  writeTextNative,
} from './native-file-io'
import {
  finalizeGitList,
  finalizeWalkList,
  listFolderNative,
  prepareGitList,
  toNativeFsError,
  walkFilesStep,
  type NestedRepoResult,
  type ResolvedNestedSummary,
  type WalkCursor,
  type WalkDelta,
} from './native-file-list'
import { nativeTask } from './native-kernel'
import { isAbsolutePath, pathKey } from './paths'

export interface FilesLimits {
  list: number
  read: number
  /** Read and write limit in bytes for HTML files (`.html` / `.htm`). */
  htmlRead: number
  search: number
  matchChars: number
  /** Files the search reads when the project is not in a repository. */
  scanFiles: number
  /** Total file bytes the non-git search reads before skipping remaining files. */
  scanBytes: number
  /** Directory levels below the project the walk reads. */
  depth: number
  /** Empty folders the list names. */
  folders: number
  /** Entries read on disk to find empty folders among the ones git names untracked. */
  folderScan: number
}

const DEFAULT_LIMITS: FilesLimits = {
  list: FILE_LIST_LIMIT,
  read: FILE_READ_LIMIT,
  htmlRead: HTML_PREVIEW_LIMIT,
  search: FILE_SEARCH_LIMIT,
  matchChars: FILE_MATCH_CHARS,
  scanFiles: 5_000,
  scanBytes: 64 * 1024 * 1024,
  depth: 20,
  folders: 5_000,
  folderScan: 20_000,
}

const GIT_MAX_BUFFER = 64 * 1024 * 1024
const EMPTY_SEARCH: FileSearch = { matches: [], truncated: false }
// Folders one `git check-ignore` is asked about, short of any command line's limit.
const IGNORE_BATCH = 100
const NESTED_REPO_CONCURRENCY = 4
const MAX_NESTED_REPO_DEPTH = 4

export interface FilesServiceDeps {
  /** Runs git; it must give git the agent environment. */
  exec: Exec
  platform: Platform
  /** A grant on the media scheme for a file at its real path, or null when it is no media or document. */
  media(
    real: string,
    info: Pick<Stats, 'size' | 'mtimeMs' | 'ctimeMs' | 'isFile'>,
  ): Promise<MediaGrant | null>
  /** The same file described as media or a document for a paired device, granting nothing. */
  describeMedia(
    real: string,
    info: Pick<Stats, 'size' | 'mtimeMs' | 'ctimeMs' | 'isFile'>,
  ): Promise<Omit<MediaFile, 'path'> | null>
  /** Moves these absolute paths to the system's trash; throws when it could not. */
  trash(paths: string[]): Promise<void>
  /** Replaces the default limits, for tests. */
  limits?: Partial<FilesLimits>
}

/**
 * The output of a git command that succeeded; null when git cannot answer here, because it
 * is not installed or the folder is not in a repository; any other failure throws.
 */
function gitOutput(label: string, result: ExecResult): string | null {
  if (result.failure === 'not-found') return null
  if (result.failure === 'cwd-missing') throw notFound(t('files.projectMissing'))
  if (result.failure !== null) throw new HostError('git_error', commandFailureText(label, result))
  return result.code === 0 ? result.stdout : null
}

/** `FileContent` with a version token on `binary` and `too-large` results for conflict checks. */
export type VersionedFileContent =
  | Exclude<FileContent, { kind: 'binary' | 'too-large' }>
  | (Extract<FileContent, { kind: 'binary' }> & { version: string })
  | (Extract<FileContent, { kind: 'too-large' }> & { version: string })

// Filesystems without POSIX mode support (e.g. WSL 9P shares, DrvFS without metadata, SMB/CIFS,
// FAT/exFAT, and some FUSE mounts) reject fchmod on a freshly written temporary file.
const CHMOD_UNSUPPORTED: ReadonlySet<string> = new Set([
  'EPERM',
  'ENOTSUP',
  'EOPNOTSUPP',
  'EINVAL',
  'ENOSYS',
])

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

const BACKUP_CHUNK_BYTES = 64 * 1024

export async function readBytes(
  handle: Pick<InPlaceHandle, 'read'>,
  length: number,
): Promise<Buffer> {
  return readBytesAt(handle, 0, length)
}

async function readBytesAt(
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

/**
 * Captures the original bytes before an in-place overwrite, bounded by `maxBackupBytes`.
 * When the existing file exceeds the cap, captures only the prefix that `writeAll` will overwrite
 * so mid-write failures remain recoverable without unbounded memory use.
 */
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
): Promise<void> {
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
  } catch (error) {
    if (backup.complete || !truncated) {
      await rollbackInPlace(handle, backup).catch(() => {})
    }
    throw error
  }
}

/** What `upload` puts in the project: bytes a window or device sent, or a path main granted. */
export type UploadSource = { bytes: ArrayBuffer } | { path: string }

class KeyLock {
  private readonly tails = new Map<string, Promise<void>>()

  async run<T>(keys: readonly string[], fn: () => Promise<T>): Promise<T> {
    const ordered = [...new Set(keys)].sort()
    return this.acquire(ordered, 0, fn)
  }

  private async acquire<T>(
    keys: readonly string[],
    index: number,
    fn: () => Promise<T>,
  ): Promise<T> {
    if (index >= keys.length) return fn()
    const key = keys[index]!
    const prev = this.tails.get(key) ?? Promise.resolve()
    let release!: () => void
    const next = new Promise<void>((resolve) => {
      release = resolve
    })
    this.tails.set(key, next)
    await prev
    try {
      return await this.acquire(keys, index + 1, fn)
    } finally {
      release()
      if (this.tails.get(key) === next) this.tails.delete(key)
    }
  }
}

export class FilesService {
  private readonly limits: FilesLimits
  private readonly paths: path.PlatformPath
  private readonly locks = new KeyLock()

  constructor(private readonly deps: FilesServiceDeps) {
    this.limits = { ...DEFAULT_LIMITS, ...deps.limits }
    this.paths = deps.platform === 'win32' ? path.win32 : path.posix
  }

  private lockKey(real: string): string {
    const key = pathKey(real, this.deps.platform)
    return this.deps.platform === 'darwin' ? key.toLowerCase() : key
  }

  /** The files under `root`, relative and sorted. `root` is a canonical project path. */
  async list(root: string): Promise<FileList> {
    return (await this.listGit(root, this.limits.list, 0)) ?? this.walk(root, this.limits.list)
  }

  /**
   * Lists a git repository's files, entering nested repositories (both untracked repositories
   * reported with a trailing slash and tracked gitlink submodules) instead of dropping them.
   * Returns null when `root` is not in a git repository or git is unavailable.
   */
  private async listGit(root: string, limit: number, depth: number): Promise<FileList | null> {
    const [staged, others, deleted, untracked, excluded] = await Promise.all([
      this.git(root, ['ls-files', '-z', '--stage']),
      this.git(root, ['ls-files', '-z', '--others', '--exclude-standard']),
      this.git(root, ['ls-files', '-z', '--deleted']),
      // Untracked folders, each once as `name/` however much it holds, where empty ones may be.
      this.git(root, ['ls-files', '-z', '--others', '--directory', '--exclude-standard']),
      // An ignored folder once as `name/`, which git does not go into.
      this.git(root, [
        'ls-files',
        '-z',
        '--others',
        '--ignored',
        '--directory',
        '--exclude-standard',
      ]),
    ])
    const cached = gitOutput('git ls-files --stage', staged)
    const extra = gitOutput('git ls-files --others', others)
    const gone = gitOutput('git ls-files --deleted', deleted)
    const folders = gitOutput('git ls-files --directory', untracked)
    const ignored = gitOutput('git ls-files --ignored', excluded)
    if (
      cached === null ||
      extra === null ||
      gone === null ||
      folders === null ||
      ignored === null
    ) {
      return null
    }
    const prepared = await prepareGitList({
      root,
      platform: this.deps.platform,
      limit,
      depth,
      maxNestedDepth: MAX_NESTED_REPO_DEPTH,
      maxDepth: this.limits.depth,
      folderLimit: this.limits.folders,
      folderScan: this.limits.folderScan,
      cached,
      extra,
      gone,
      folders,
      ignored,
    })
    if (prepared.kind === 'rootError') {
      throw this.fsError(toNativeFsError(prepared.error), root)
    }
    const empty = await this.filterIgnoredFolders(root, prepared.emptyCandidates)
    // Git names the project's own folder when it ignores all of it, so nothing else is listed.
    if (prepared.kind === 'ignoredAll') {
      return {
        paths: prepared.paths,
        folders: empty,
        ignored: prepared.own.files,
        ignoredFolders: prepared.own.folders,
        ...(prepared.own.externalSymlinks && { externalSymlinks: prepared.own.externalSymlinks }),
        truncated: prepared.pathsTruncated || prepared.own.truncated,
      }
    }
    if (prepared.kind === 'ready') {
      return {
        paths: prepared.paths,
        folders: empty,
        ignored: prepared.ignored,
        ignoredFolders: prepared.ignoredFolders,
        truncated: prepared.truncated,
      }
    }

    const results = await mapLimit(
      prepared.nested,
      NESTED_REPO_CONCURRENCY,
      async ({ prefix, hasGit }) => {
        const subRoot = this.paths.join(root, ...prefix.split('/'))
        try {
          const sub = hasGit
            ? await this.listGit(subRoot, prepared.subLimit, depth + 1)
            : await this.walk(subRoot, prepared.subLimit, depth + 1)
          return sub ? { prefix, sub } : null
        } catch {
          return null
        }
      },
    )
    const nestedResults: NestedRepoResult[] = results.filter(
      (item): item is NestedRepoResult => item !== null,
    )
    return finalizeGitList({
      limit,
      folderLimit: this.limits.folders,
      ownGroups: prepared.ownGroups,
      ownEmptyFolders: empty,
      ownIgnoredTagged: prepared.ownIgnoredTagged,
      ownIgnoredOverLimit: prepared.ownIgnoredOverLimit,
      nested: nestedResults,
    })
  }

  /**
   * Filters empty-folder candidates already sorted in UTF-16 order, leaving out folders git
   * ignores or cannot check.
   */
  private async filterIgnoredFolders(
    root: string,
    candidates: readonly string[],
  ): Promise<string[]> {
    if (candidates.length === 0) return []
    const ignored = new Set<string>()
    for (let from = 0; from < candidates.length; from += IGNORE_BATCH) {
      const batch = candidates.slice(from, from + IGNORE_BATCH)
      // `-z` takes only `--stdin`, so paths come one a line; one git cannot check is left out.
      const result = await this.git(root, ['check-ignore', '--', ...batch])
      if (result.failure !== null || (result.code !== 0 && result.code !== 1)) {
        for (const folder of batch) ignored.add(folder)
        continue
      }
      for (const line of result.stdout.split('\n')) ignored.add(line.replace(/\/$/, ''))
    }
    return candidates.filter((folder) => !ignored.has(folder))
  }

  /**
   * The files and folders directly in a folder of the project, sorted, leaving out `.git`. A link
   * to a file is a file; a link to a folder stays in `folders` while inside the project, and is
   * reported under `externalSymlinks` when pointing outside so the UI can explain why it is not
   * expanded without relaxing workspace boundaries.
   */
  async listFolder(root: string, relativePath: string): Promise<FolderList> {
    const { top, real, relative } = await resolveFolderNative(
      root,
      relativePath,
      this.deps.platform,
      true,
    )
    return this.children(top, real, relative)
  }

  /**
   * What `listFolder` gives for the folder at the real path `real`, '' being the project's own;
   * `top` is the project's real path.
   */
  private async children(
    top: string,
    real: string,
    relative: string,
    limit = this.limits.list,
  ): Promise<FolderList> {
    const result = await listFolderNative({
      top,
      real,
      relative,
      limit,
      platform: this.deps.platform,
    })
    if (result.kind === 'fsError') {
      throw this.fsError(toNativeFsError(result.error), relative)
    }
    return result.list
  }

  /**
   * A file's text, or its grant when it is media or a document, or why there is none.
   * `relativePath` uses `/` between segments. A file named as media is one only if its first
   * bytes say so; `asText` reads
   * it as any other file. A paired `device` gets media described instead of granted.
   */
  read(root: string, relativePath: string, asText?: boolean): Promise<VersionedFileContent>
  read(
    root: string,
    relativePath: string,
    asText: boolean | undefined,
    device: boolean,
  ): Promise<VersionedFileContent | DeviceFileContent>
  async read(
    root: string,
    relativePath: string,
    asText = false,
    device = false,
  ): Promise<VersionedFileContent | DeviceFileContent> {
    if (asText) {
      return readProjectFileNative(
        root,
        relativePath,
        this.deps.platform,
        this.limits.read,
        this.limits.htmlRead,
      )
    }
    const {
      relative,
      real,
      stat: nativeStat,
    } = await inspectFileNative(root, relativePath, this.deps.platform)
    const info = { ...nativeStat, isFile: () => nativeStat.kind === 'file' }
    if (device) {
      const media = await this.deps.describeMedia(real, info)
      if (media) return { kind: 'media', path: relative, media }
    } else {
      const grant = await this.deps.media(real, info)
      if (grant) return { kind: 'media', path: relative, grant }
    }
    return readContentNative(real, relative, this.readLimit(relative))
  }

  /**
   * The regular file at `real`, a real path the caller has allowed, read as `read` reads a file
   * named as no media, under the name `shown`.
   */
  async readAllowed(real: string, shown: string): Promise<VersionedFileContent> {
    return readContentNative(real, shown, this.readLimit(shown))
  }

  private readLimit(shown: string): number {
    return fileReadLimit(shown, this.limits.read, this.limits.htmlRead)
  }

  /**
   * Checks whether `relativePath` exists strictly inside `root` as a regular file or folder.
   * Returns `null` when missing; rejects invalid paths and symlinks escaping `root`.
   */
  async stat(root: string, relativePath: string): Promise<ProjectPathStat | null> {
    return statProjectPathNative(root, relativePath, this.deps.platform)
  }

  /**
   * A file or folder of the project for an `@` mention, checked as `read` checks a path: its path
   * under `root`, as the project names it, and what it is.
   */
  async locate(
    root: string,
    relativePath: string,
  ): Promise<{ path: string; kind: 'file' | 'folder' }> {
    return locateProjectPathNative(root, relativePath, this.deps.platform)
  }

  /**
   * Replaces the text of a file that exists. With a `version`, the file must still have it, or
   * nothing is written and the answer is `conflict`; null writes regardless.
   */
  async write(
    root: string,
    relativePath: string,
    text: string,
    version: string | null,
  ): Promise<FileWritten> {
    const relative = this.editable(relativePath)
    const limit = this.readLimit(relative)
    const bytes = Buffer.from(text, 'utf8')
    if (bytes.length > limit) {
      throw invalidParams(t('files.textTooLarge', { bytes: limit }))
    }
    // Serialize version check and atomic commit per canonical file identity so concurrent saves
    // against the same base version cannot both pass before either writes.
    for (let attempt = 0; attempt < 4; attempt++) {
      const real = await resolveInsideNative(root, relative, this.deps.platform)
      const key = this.lockKey(real)
      const written = await this.locks.run([key], async () => {
        const result = await writeTextNative(
          {
            root,
            relativePath: relative,
            platform: this.deps.platform,
            expectedLockKey: key,
            ...(version !== null ? { expectedVersion: version } : {}),
            limit,
          },
          bytes,
        )
        if (result.status === 'relock') return null
        return { version: result.version, size: result.size }
      })
      if (written !== null) return written
    }
    throw new HostError('conflict', t('files.changedSinceRead', { path: relative }))
  }

  /** A new empty file or folder at `relativePath`, with the folders above it made when missing. */
  async create(root: string, relativePath: string, kind: 'file' | 'folder'): Promise<void> {
    return createEntryNative(root, relativePath, kind, this.deps.platform)
  }

  /**
   * Moves the entry at `from` to `to`: a link itself, never what it points to. A name that only
   * changes case is the same entry on a file system that ignores case, and is renamed.
   */
  async rename(root: string, from: string, to: string): Promise<void> {
    const plan = await prepareRenameNative(root, from, to, this.deps.platform)
    if (plan === null) return
    await this.locks.run([plan.realLockKey, plan.destLockKey], () =>
      commitRenameNative(root, plan, this.deps.platform),
    )
  }

  /**
   * Moves each of `relativePaths` into `folder` ('' for the project's own), keeping each entry's
   * name. Links are moved themselves, never what they point to. Entries already directly inside
   * `folder` are left in place and omitted from the result. All sources and destinations are
   * validated before any filesystem mutation so an invalid batch target leaves zero partial moves.
   */
  async move(root: string, relativePaths: string[], folder: string): Promise<string[]> {
    for (let attempt = 0; attempt < 4; attempt++) {
      const plan = await planMoveLocksNative(root, relativePaths, folder, this.deps.platform)
      const result = await this.locks.run(plan.lockKeys, () =>
        executeMoveNative({
          root,
          relativePaths,
          folder,
          platform: this.deps.platform,
          expectedParentLockKey: plan.parentLockKey,
          lockKeys: plan.lockKeys,
        }),
      )
      if (result.status === 'done') return result.moved
    }
    const into = this.normalizeFolder(folder)
    throw new HostError('conflict', t('files.changedSinceRead', { path: into || '.' }))
  }

  /**
   * Copies each of `relativePaths` into `folder` ('' for the project's own), naming a copy whose
   * name is taken there `name copy.ext`. Links are copied as links. All sources and destinations
   * are validated before any filesystem mutation so an invalid batch target leaves zero partial
   * copies on disk.
   */
  async copy(root: string, relativePaths: string[], folder: string): Promise<string[]> {
    for (let attempt = 0; attempt < 4; attempt++) {
      const parent = await resolveFolderNative(root, folder, this.deps.platform, false)
      const result = await this.locks.run([parent.lockKey], () =>
        executeCopyNative({
          root,
          relativePaths,
          folder,
          platform: this.deps.platform,
          expectedParentLockKey: parent.lockKey,
        }),
      )
      if (result.status === 'done') return result.copied
    }
    const into = this.normalizeFolder(folder)
    throw new HostError('conflict', t('files.changedSinceRead', { path: into || '.' }))
  }

  /**
   * Puts what the user dropped or chose at `relativePath`, in a folder that is there: bytes as a
   * file, a granted file or folder copied, a folder's links as links and without its `.git`.
   * Something there already is `conflict` unless `replace`: then a file replaces a file or a link
   * itself, never what a link points to, and a folder goes into the folder there, its files
   * replacing those of the same names.
   */
  async upload(
    root: string,
    relativePath: string,
    source: UploadSource,
    replace: boolean,
  ): Promise<void> {
    if ('bytes' in source) {
      return uploadBytesNative(
        root,
        relativePath,
        new Uint8Array(source.bytes),
        replace,
        this.deps.platform,
      )
    }
    return uploadPathNative(root, relativePath, source.path, replace, this.deps.platform)
  }

  /**
   * The bytes of the file at `relativePath`, which must be in the project, as `read` checks a path;
   * refused past `limit` bytes.
   */
  async fileBytes(root: string, relativePath: string, limit: number): Promise<Buffer> {
    return readBytesNative(root, relativePath, this.deps.platform, limit)
  }

  /**
   * The modified time and size of the file at `relativePath`, which must be in the project; null
   * when nothing is there.
   */
  async fileStamp(
    root: string,
    relativePath: string,
  ): Promise<{ mtime: number; size: number } | null> {
    return fileStampNative(root, relativePath, this.deps.platform)
  }

  /**
   * Writes `bytes` to the file at `relativePath`, making the folders above it, which must lead to
   * folders in the project; `replace` puts it in place of a file there, else that is `conflict`.
   * When `expectedStamp` is given, replacement proceeds only if the existing file still matches
   * that modified time and size immediately before renaming over it; otherwise it throws
   * `conflict` and leaves the existing file untouched.
   */
  async save(
    root: string,
    relativePath: string,
    bytes: Uint8Array,
    replace: boolean,
    expectedStamp?: { mtime: number; size: number },
  ): Promise<void> {
    return saveBytesNative(
      {
        root,
        relativePath,
        platform: this.deps.platform,
        replace,
        ...(expectedStamp
          ? { expectedMtime: expectedStamp.mtime, expectedSize: expectedStamp.size }
          : {}),
      },
      bytes,
    )
  }

  /** Moves each entry to the system's trash, or removes it for good; one already gone is skipped. */
  async delete(root: string, relativePaths: string[], permanently: boolean): Promise<void> {
    const entries = await deleteEntriesNative(root, relativePaths, permanently, this.deps.platform)
    if (!permanently && entries.length > 0) {
      await this.deps.trash(entries)
    }
  }

  /** Lines that contain `query`, ignoring case. The query is literal text, not a pattern. */
  async search(root: string, query: string): Promise<FileSearch> {
    if (query === '') throw invalidParams('query must not be empty')
    // Matching is by line, and git would take a line break as two patterns.
    if (/[\r\n]/.test(query)) return EMPTY_SEARCH
    const result = await this.git(root, [
      'grep',
      '-z',
      '-n',
      '-I',
      '-i',
      '-F',
      '--untracked',
      '--exclude-standard',
      '--no-color',
      '-e',
      query,
      '--',
    ])
    if (result.failure === 'max-buffer') {
      return {
        ...(await this.parseGrepOutput(result.stdout, query)),
        truncated: true,
      }
    }
    // Without --full-name the paths are relative to `root`, which may be below the repository's top.
    if (result.failure === null && result.code === 1) return EMPTY_SEARCH
    const output = gitOutput('git grep', result)
    if (output === null) return this.scan(root, query)
    return this.parseGrepOutput(output, query)
  }

  private async parseGrepOutput(output: string, query: string): Promise<FileSearch> {
    if (output === '') return EMPTY_SEARCH
    return nativeTask<FileSearch>(
      'files.parseGrep',
      {
        query,
        limit: this.limits.search,
        matchChars: this.limits.matchChars,
      },
      output,
    )
  }

  private git(root: string, args: string[]): Promise<ExecResult> {
    return this.deps.exec('git', ['-c', 'core.quotepath=off', ...args], {
      cwd: root,
      timeoutMs: GIT_TIMEOUT_MS,
      maxBuffer: GIT_MAX_BUFFER,
    })
  }

  /**
   * Breadth-first walk for folders outside git, keeping shallow files when truncated. Nested git
   * repositories discovered at each level are listed via `listGit` at that level before descending
   * further into plain folders, and the list budget is shared fairly across top-level branches and
   * nested repositories so one oversized folder cannot starve sibling projects.
   */
  private async walk(
    root: string,
    limit: number,
    nestedDepth = 0,
    maxDepth = this.limits.depth,
  ): Promise<FileList> {
    const deltas: WalkDelta[] = []
    const nestedResults: NestedRepoResult[] = []
    let cursor: WalkCursor | undefined
    let resolvedNested: ResolvedNestedSummary[] | undefined
    let truncated: boolean

    for (;;) {
      const step = await walkFilesStep({
        root,
        platform: this.deps.platform,
        limit,
        nestedDepth,
        maxNestedDepth: MAX_NESTED_REPO_DEPTH,
        maxDepth,
        folderLimit: this.limits.folders,
        ...(cursor ? { cursor, resolvedNested } : {}),
      })
      if (step.kind === 'rootError') {
        throw this.fsError(toNativeFsError(step.error), root)
      }
      if (step.kind === 'done') {
        return step.list
      }
      if (step.kind === 'finished') {
        deltas.push(step.delta)
        truncated = step.truncated
        break
      }

      deltas.push(step.delta)
      truncated = step.cursor.truncated
      const results = await mapLimit(step.nestedRepos, NESTED_REPO_CONCURRENCY, async (prefix) => {
        const subRoot = this.paths.join(root, ...prefix.split('/'))
        const prefixDepth = prefix.split('/').length
        try {
          const sub =
            (await this.listGit(subRoot, step.subLimit, nestedDepth + 1)) ??
            (await this.walk(
              subRoot,
              step.subLimit,
              nestedDepth + 1,
              Math.max(0, maxDepth - prefixDepth),
            ))
          return { prefix, sub }
        } catch {
          return null
        }
      })
      const levelSummaries: ResolvedNestedSummary[] = []
      for (const item of results) {
        if (!item) continue
        nestedResults.push(item)
        levelSummaries.push({
          pathCount: item.sub.paths.length,
          truncated: item.sub.truncated,
        })
      }
      if (step.cursor.nextLevel.length === 0) break
      cursor = step.cursor
      resolvedNested = levelSummaries
    }

    return finalizeWalkList({
      limit,
      folderLimit: this.limits.folders,
      deltas,
      truncated,
      nested: nestedResults,
    })
  }

  /** Search for a project that git cannot answer for: scans walked files in the host kernel. */
  private async scan(root: string, query: string): Promise<FileSearch> {
    const { paths, truncated: walkTruncated } = await this.walk(root, this.limits.scanFiles)
    if (paths.length === 0) return { matches: [], truncated: walkTruncated }
    return nativeTask<FileSearch>('files.scanFiles', {
      root,
      paths,
      query,
      platform: this.deps.platform,
      walkTruncated,
      readLimit: this.limits.read,
      htmlReadLimit: this.limits.htmlRead,
      searchLimit: this.limits.search,
      matchChars: this.limits.matchChars,
      scanBytes: this.limits.scanBytes,
    })
  }

  /** The path as `/`-separated segments, or `invalid_params` when it could leave the project. */
  private normalize(value: string): string {
    const windows = this.deps.platform === 'win32'
    if (value.includes('\0')) throw invalidParams(t('files.pathNul'))
    if (
      isAbsolutePath(value, this.deps.platform) ||
      value.startsWith('/') ||
      (windows && value.startsWith('\\'))
    ) {
      throw invalidParams(t('files.pathNotRelative'))
    }
    const segments = value.split(windows ? /[\\/]/ : '/').filter((s) => s !== '' && s !== '.')
    if (segments.includes('..')) throw invalidParams(t('files.pathDotDot'))
    // A colon on Windows is a drive or an alternate data stream.
    if (windows && segments.some((segment) => segment.includes(':'))) {
      throw invalidParams(t('files.pathNotRelative'))
    }
    if (segments.length === 0) throw invalidParams(t('files.pathNoName'))
    return segments.join('/')
  }

  /** A path an operation may change: not the project itself and nothing in `.git`. */
  private editable(value: string): string {
    const relative = this.normalize(value)
    if (relative.split('/').includes('.git'))
      throw invalidParams(t('files.insideGit', { path: relative }))
    return relative
  }

  /** A folder's path as `normalize` gives it, with '' for the project's own. */
  private normalizeFolder(value: string): string {
    return value === '' || value === '.' ? '' : this.normalize(value)
  }

  private fsError(error: unknown, subject: string): Error {
    const code = (error as NodeJS.ErrnoException | undefined)?.code
    if (code === 'ENOENT' || code === 'ENOTDIR')
      return notFound(t('files.notExist', { path: subject }))
    return error instanceof Error ? error : new Error(String(error))
  }
}
