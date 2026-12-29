// A project's files for the Files pane: listed, read and searched through git when the project
// is in a repository, and through a bounded walk of the folder when it is not.

import type { Stats } from 'node:fs'
import { realpath, stat, type FileHandle } from 'node:fs/promises'
import path from 'node:path'
import {
  FILE_LIST_LIMIT,
  FILE_MATCH_CHARS,
  FILE_READ_LIMIT,
  FILE_SEARCH_LIMIT,
  HTML_PREVIEW_LIMIT,
  fileReadLimit,
  type DeviceFileContent,
  type FileList,
  type FileSearch,
  type FileWritten,
  type FolderList,
  type ProjectPathStat,
} from '@shared/files'
import type { MediaFile, MediaGrant } from '@shared/media'
import type { Platform } from '@shared/platform'
import { HostError, invalidParams, notFound } from './errors'
import {
  DEFAULT_MACOS_XATTR_OPS,
  KeyLock,
  readContentWithEncoding,
  replaceFileAtomically,
  type EncodingChoiceOf,
  type InPlaceHandle,
  type MacosExtendedAttributesOps,
  type VersionedFileContent,
} from './files/io-helpers'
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
  type InternalFileList,
  type NestedRepoResult,
  type ResolvedNestedSummary,
  type WalkCursor,
  type WalkDelta,
} from './files/native-list'
import { nativeTask } from './native-kernel'
import { canonicalizePath, isAbsolutePath, pathKey } from './paths'

export {
  answerFileList,
  atomicWriteTempPathFor,
  copyName,
  createMacosExtendedAttributesOps,
  isDirectoryRenameIntoItself,
  oversizeVersionFromHandle,
  parsePreservableMacosXattrs,
  preserveFileMode,
  readBytes,
  readBytesAt,
  versionOf,
  writeAll,
  writeHandleInPlace,
  type EncodingChoiceOf,
  type InPlaceHandle,
  type MacosExtendedAttributesOps,
  type RunSystemCommand,
  type VersionedFileContent,
} from './files/io-helpers'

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
  /** Overrides temp-file fchmod during atomic replacement, for tests. */
  chmodHandle?(handle: FileHandle, mode: number): Promise<void>
  /** Wraps the open FileHandle used during in-place writes, for tests. */
  wrapInPlaceHandle?(handle: FileHandle): InPlaceHandle
  /** Overrides macOS extended-attribute detection and migration during atomic replacement, for tests. */
  macosExtendedAttributes?: MacosExtendedAttributesOps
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

const isGone = (error: unknown): boolean => {
  const code = (error as NodeJS.ErrnoException | undefined)?.code
  return code === 'ENOENT' || code === 'ENOTDIR'
}

/** What `upload` puts in the project: bytes a window or device sent, or a path main granted. */
export type UploadSource = { bytes: ArrayBuffer } | { path: string }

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

  /**
   * Runs `fn` while nothing else of the host writes, moves or renames the entries at the real paths
   * `reals`, which are inside `top`. For a caller that has checked them itself.
   */
  exclusive<T>(top: string, reals: readonly string[], fn: () => Promise<T>): Promise<T> {
    return this.locks.runLock(
      {
        exclusive: reals.map((real) => this.lockKey(real)),
        shared: reals.flatMap((real) => this.ancestorLockKeys(top, real)),
      },
      fn,
    )
  }

  /**
   * Replaces the regular file at the real path `real` as `write` does, for a caller that has
   * checked it and holds it with `exclusive`. `check` runs once the new bytes are beside the file
   * and stops them from taking its place by throwing.
   */
  replaceAllowed(
    real: string,
    bytes: Buffer,
    mode: number,
    check: () => Promise<void>,
  ): Promise<FileWritten> {
    return replaceFileAtomically(real, bytes, mode, this.limits.read, {
      platform: this.deps.platform,
      macosXattrs: this.macosXattrs(),
      chmodHandle: this.deps.chmodHandle,
      wrapInPlaceHandle: this.deps.wrapInPlaceHandle,
      check,
    })
  }

  /** Canonical lock keys for every ancestor directory strictly between `top` and `real`. */
  private ancestorLockKeys(top: string, real: string): string[] {
    const topKey = this.lockKey(top)
    const keys: string[] = []
    let current = this.paths.dirname(real)
    while (current !== real) {
      const key = this.lockKey(current)
      if (key === topKey || !this.within(top, current)) break
      keys.push(key)
      const parent = this.paths.dirname(current)
      if (parent === current) break
      current = parent
    }
    return keys
  }

  /** Whether the real path `inner` is `outer` or inside it. */
  private within(outer: string, inner: string): boolean {
    const outerKey = pathKey(outer, this.deps.platform)
    const innerKey = pathKey(inner, this.deps.platform)
    const prefix = outerKey.endsWith(this.paths.sep) ? outerKey : outerKey + this.paths.sep
    return innerKey === outerKey || innerKey.startsWith(prefix)
  }

  private macosXattrs(): MacosExtendedAttributesOps | null {
    if (this.deps.platform !== 'darwin') return null
    if (this.deps.macosExtendedAttributes) return this.deps.macosExtendedAttributes
    return process.platform === 'darwin' ? DEFAULT_MACOS_XATTR_OPS : null
  }

  /** The files under `root`, relative and sorted. `root` is a canonical project path. */
  async list(root: string): Promise<FileList> {
    return (
      (await this.listGit(root, this.limits.list, 0)) ?? (await this.walk(root, this.limits.list))
    ).list
  }

  /**
   * Lists a git repository's files, entering nested repositories (both untracked repositories
   * reported with a trailing slash and tracked gitlink submodules) instead of dropping them.
   * Returns null when `root` is not in a git repository or git is unavailable.
   */
  private async listGit(
    root: string,
    limit: number,
    depth: number,
  ): Promise<InternalFileList | null> {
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
        list: {
          paths: prepared.paths,
          folders: empty,
          ignored: prepared.own.files,
          ignoredFolders: prepared.own.folders,
          ...(prepared.partialFolders && { partialFolders: prepared.partialFolders }),
          ...(prepared.own.externalSymlinks && { externalSymlinks: prepared.own.externalSymlinks }),
          truncated: prepared.pathsTruncated || prepared.own.truncated,
        },
        rootTruncated: prepared.rootTruncated === true,
      }
    }
    if (prepared.kind === 'ready') {
      return {
        list: {
          paths: prepared.paths,
          folders: empty,
          ignored: prepared.ignored,
          ignoredFolders: prepared.ignoredFolders,
          ...(prepared.partialFolders && { partialFolders: prepared.partialFolders }),
          truncated: prepared.truncated,
        },
        rootTruncated: prepared.rootTruncated === true,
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
          return sub ? { prefix, sub: sub.list, rootTruncated: sub.rootTruncated } : null
        } catch {
          return null
        }
      },
    )
    const nestedResults: NestedRepoResult[] = results.filter((item) => item !== null)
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
   * bytes say so; `asText` reads it as any other file. A paired `device` gets media described
   * instead of granted. With `choiceOf` the text is for showing: in the encoding chosen or
   * recognized. Without it, as for agents, it is always read as UTF-8.
   */
  read(root: string, relativePath: string, asText?: boolean): Promise<VersionedFileContent>
  read(
    root: string,
    relativePath: string,
    asText: boolean | undefined,
    device: boolean,
    choiceOf?: EncodingChoiceOf,
  ): Promise<VersionedFileContent | DeviceFileContent>
  async read(
    root: string,
    relativePath: string,
    asText = false,
    device = false,
    choiceOf?: EncodingChoiceOf,
  ): Promise<VersionedFileContent | DeviceFileContent> {
    if (asText && !choiceOf) {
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
    if (!asText) {
      const info = { ...nativeStat, isFile: () => nativeStat.kind === 'file' }
      if (device) {
        const media = await this.deps.describeMedia(real, info)
        if (media) return { kind: 'media', path: relative, media }
      } else {
        const grant = await this.deps.media(real, info)
        if (grant) return { kind: 'media', path: relative, grant }
      }
    }
    if (choiceOf) {
      const choice = await choiceOf(this.paths.join(root, relative))
      return readContentWithEncoding(real, relative, this.readLimit(relative), choice)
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
   * Where the link at `relativePath`, or the first link above it that leaves the project, leads. It
   * goes no further than that link, so nothing beyond it can be asked about, and reads nothing there.
   */
  async linkTarget(
    root: string,
    relativePath: string,
  ): Promise<
    | { kind: 'outside'; path: string; target: string }
    | { kind: 'inside' | 'file' | 'missing' | 'loop' }
  > {
    const relative = this.editable(relativePath)
    let top: string
    try {
      top = await canonicalizePath(root, this.deps.platform, (value) => realpath(value))
    } catch (error) {
      throw this.fsError(error, root)
    }
    const segments = relative.split('/')
    let real = top
    for (const [i, segment] of segments.entries()) {
      try {
        real = await canonicalizePath(this.paths.join(real, segment), this.deps.platform, (value) =>
          realpath(value),
        )
        if (this.within(top, real)) continue
        if (!(await stat(real)).isDirectory()) return { kind: 'file' }
      } catch (error) {
        if (isGone(error)) return { kind: 'missing' }
        if ((error as NodeJS.ErrnoException).code === 'ELOOP') return { kind: 'loop' }
        throw this.fsError(error, relative)
      }
      return { kind: 'outside', path: segments.slice(0, i + 1).join('/'), target: real }
    }
    return { kind: 'inside' }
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
    // against the same base version cannot both pass before either writes, and take shared locks
    // on ancestor folders so a concurrent parent directory rename waits for the write.
    for (let attempt = 0; attempt < 4; attempt++) {
      const real = await resolveInsideNative(root, relative, this.deps.platform)
      const key = this.lockKey(real)
      const written = await this.exclusive(root, [real], async () => {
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
    await this.locks.runLock(
      {
        exclusive: [plan.realLockKey, plan.destLockKey],
        shared: [
          ...this.ancestorLockKeys(root, plan.source),
          ...this.ancestorLockKeys(root, plan.target),
        ],
      },
      () => commitRenameNative(root, plan, this.deps.platform),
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
  ): Promise<{ mtime: number; size: number }> {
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
  async search(root: string, query: string, limit = this.limits.search): Promise<FileSearch> {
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
        ...(await this.parseGrepOutput(result.stdout, query, limit)),
        truncated: true,
      }
    }
    // Without --full-name the paths are relative to `root`, which may be below the repository's top.
    if (result.failure === null && result.code === 1) return EMPTY_SEARCH
    const output = gitOutput('git grep', result)
    if (output === null) return this.scan(root, query, limit)
    return this.parseGrepOutput(output, query, limit)
  }

  private async parseGrepOutput(output: string, query: string, limit: number): Promise<FileSearch> {
    if (output === '') return EMPTY_SEARCH
    return nativeTask<FileSearch>(
      'files.parseGrep',
      {
        query,
        limit,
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
  ): Promise<InternalFileList> {
    const deltas: WalkDelta[] = []
    const nestedResults: NestedRepoResult[] = []
    let cursor: WalkCursor | undefined
    let resolvedNested: ResolvedNestedSummary[] | undefined
    let truncated: boolean
    let walkRootTruncated: boolean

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
        return { list: step.list, rootTruncated: step.rootTruncated === true }
      }
      if (step.kind === 'finished') {
        deltas.push(step.delta)
        truncated = step.truncated
        walkRootTruncated = step.walkRootTruncated === true
        break
      }

      deltas.push(step.delta)
      truncated = step.cursor.truncated
      walkRootTruncated = step.cursor.walkRootTruncated === true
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
          return { prefix, sub: sub.list, rootTruncated: sub.rootTruncated }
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
      walkRootTruncated,
      nested: nestedResults,
    })
  }

  /** Search for a project that git cannot answer for: scans walked files in the host kernel. */
  private async scan(root: string, query: string, limit: number): Promise<FileSearch> {
    const {
      list: { paths, truncated: walkTruncated },
    } = await this.walk(root, this.limits.scanFiles)
    if (paths.length === 0) return { matches: [], truncated: walkTruncated }
    return nativeTask<FileSearch>('files.scanFiles', {
      root,
      paths,
      query,
      platform: this.deps.platform,
      walkTruncated,
      readLimit: this.limits.read,
      htmlReadLimit: this.limits.htmlRead,
      searchLimit: limit,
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
    if (code === 'EISDIR') {
      return invalidParams(t('files.notFile', { path: subject }), { reason: 'is_directory' })
    }
    return error instanceof Error ? error : new Error(String(error))
  }
}
