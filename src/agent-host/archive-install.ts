// Installs an agent from the release archive the ACP Registry lists: downloads it into a partial
// directory, checks its SHA-256, extracts the program the registry names, and records the install
// last, so a version directory is either whole or absent. The registry ships .zip, .tar.gz and
// .tar.bz2 archives, and bare executables for a few entries, so the extraction is not the system
// `tar`, which reads neither .zip nor, without bzip2, .tar.bz2 on Linux.

import { createHash, randomBytes } from 'node:crypto'
import { createWriteStream } from 'node:fs'
import {
  chmod,
  lstat,
  mkdir,
  open,
  readFile,
  readdir,
  readlink,
  realpath,
  rm,
  rmdir,
  stat,
  symlink,
  unlink,
  writeFile,
} from 'node:fs/promises'
import path from 'node:path'
import { Readable } from 'node:stream'
import { pipeline } from 'node:stream/promises'
import type { ReadableStream as WebReadableStream } from 'node:stream/web'
import { setImmediate as yieldToHost } from 'node:timers/promises'
import {
  archiveCollisionKey,
  archiveSegmentIssue,
  MAX_SEGMENT_LENGTH,
  type ArchiveSegmentIssue,
} from '@shared/file-name'
import type { Platform } from '@shared/platform'
import type { AgentId } from '@shared/thread'
import {
  INSTALLED_FILE,
  PARTIAL_PREFIX,
  removeStalePartials,
  removeTree,
  renameWithRetry,
} from './adapter-install'
import type { Env } from './find-command'
import { staleInstalls } from './harness-versions'
import { DownloadError, downloadError, downloadFailure } from './download-failure'
import { t } from './i18n'
import {
  NativeArchiveError,
  openTarFile,
  type NativeTarEntry,
  type NativeTarFormat,
  type NativeTarOpenOptions,
  type NativeTarReaderHandle,
} from './native-archive'
import {
  openZipFile,
  type NativeZipEntry,
  type NativeZipOpenOptions,
  type NativeZipReaderHandle,
} from './native-zip'
import { fetchThrough, type Fetch } from './network'

const MIB = 1024 * 1024
/** How many bytes a download grows between two progress lines. */
const REPORT_BYTES = 4 * MIB
/** Default safety bounds against zip/tar bombs during archive extraction. */
const DEFAULT_MAX_ARCHIVE_ENTRIES = 25_000
const DEFAULT_MAX_ARCHIVE_BYTES = 1024 * MIB
const DEFAULT_MAX_ENTRY_BYTES = 512 * MIB
const MAX_ARCHIVE_PATH_CHARS = 4_096
const MAX_META_BLOCK_BYTES = 64 * 1024
const MAX_SYMLINK_HOPS = 40

export interface ArchiveExtractLimits {
  maxEntries?: number
  maxTotalBytes?: number
  maxEntryBytes?: number
  /** Target platform for filename and collision checks; defaults to `process.platform`. */
  platform?: Platform
}

export interface ArchiveInstallOptions {
  /** `<userData>/agents`. */
  root: string
  agentId: AgentId
  /** The registry version; the install's folder is named after it. */
  version: string
  url: string
  /** The hash the registry gives; without one, the measured hash is recorded and warned about. */
  sha256?: string
  /** The program inside the archive, as the registry writes it. */
  cmd: string
  /** Arguments the program needs to speak ACP. */
  args?: string[]
  /** The download is the program itself, so nothing is extracted. */
  bare?: true
  platform: Platform
  /** The agents' environment, whose proxy variables the download takes, as npm and git do. */
  env: Env
  /** The host's fetch; by default through the proxy `env` names. */
  fetch?: Fetch
  timeoutMs: number
  signal?: AbortSignal
  onOutput?(text: string): void
}

/** An archive install on disk, named by its complete `installed.json`. */
export interface InstalledArchive {
  version: string
  dir: string
  url: string
  sha256: string
  cmd: string
  args: string[]
  bare?: true
  installedAt: number
}

interface ArchiveRecord {
  version: string
  url: string
  sha256: string
  cmd: string
  args?: string[]
  bare?: true
  installedAt: number
}

export interface ArchiveEntryLike {
  path: string
  type: 'file' | 'directory' | 'symlink' | 'link'
  mode?: number
  data?: Buffer
  linkname?: string
}

function platformPath(platform: Platform): typeof path.posix {
  return platform === 'win32' ? path.win32 : path.posix
}

/** The absolute path of the program `cmd` names inside `dir`; an absolute or escaping one throws. */
export function programPath(dir: string, cmd: string, platform: Platform): string {
  const p = platformPath(platform)
  const program = p.resolve(dir, cmd)
  const inside = p.relative(dir, program)
  if (p.isAbsolute(cmd) || inside === '' || inside.startsWith('..') || p.isAbsolute(inside)) {
    throw new Error(t('agent.binaryInstall.programOutside', { command: cmd }))
  }
  return program
}

/** The last path segment of an archive URL, for a progress line and the page. */
function downloadName(url: string): string {
  try {
    return decodeURIComponent(new URL(url).pathname.split('/').pop() ?? url) || url
  } catch {
    return url
  }
}

function formatSeconds(ms: number): string {
  return String(Math.round(ms / 100) / 10)
}

function formatSize(bytes: number): string {
  if (bytes >= MIB) return `${(bytes / MIB).toFixed(1)} MB`
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${bytes} B`
}

/**
 * Reclassifies archive directory entries that lack Unix or DOS directory attributes and are
 * marked solely by a trailing slash so they are not written as regular files beside children.
 */
export function normalizeArchiveEntry<T extends ArchiveEntryLike>(entry: T): T {
  if (entry.type !== 'file' || !/[\\/]$/.test(entry.path)) return entry
  const trimmed = entry.path.replace(/[\\/]+$/, '')
  return {
    ...entry,
    path: trimmed || entry.path,
    type: 'directory',
    mode: entry.mode === 0o644 ? 0o755 : entry.mode,
  }
}

type ArchiveEntryKind = 'file' | 'directory' | 'symlink'

interface ValidatedArchivePath {
  kind: 'root' | 'entry'
  relPath: string
  parts: string[]
}

interface ResolvedLimits {
  maxEntries: number
  maxTotalBytes: number
  maxEntryBytes: number
  platform: Platform
}

function resolveLimits(limits?: ArchiveExtractLimits): ResolvedLimits {
  const maxEntries = limits?.maxEntries ?? DEFAULT_MAX_ARCHIVE_ENTRIES
  const maxTotalBytes = limits?.maxTotalBytes ?? DEFAULT_MAX_ARCHIVE_BYTES
  const maxEntryBytes = Math.min(limits?.maxEntryBytes ?? DEFAULT_MAX_ENTRY_BYTES, maxTotalBytes)
  const platform = limits?.platform ?? process.platform
  return { maxEntries, maxTotalBytes, maxEntryBytes, platform }
}

function normalizeForContainment(filePath: string): string {
  const resolved = path.resolve(filePath)
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved
}

/** True when `candidate` is strictly inside `root` (never equal to `root` or a sibling prefix). */
function isStrictlyInside(root: string, candidate: string): boolean {
  const normRoot = normalizeForContainment(root)
  const normCand = normalizeForContainment(candidate)
  const prefix = normRoot.endsWith(path.sep) ? normRoot : `${normRoot}${path.sep}`
  if (!normCand.startsWith(prefix)) return false
  const rel = path.relative(normRoot, normCand)
  return rel !== '' && !rel.startsWith('..') && !path.isAbsolute(rel)
}

function archiveSegmentErrorMessage(issue: ArchiveSegmentIssue, rawPath: string): string {
  const label = rawPath.slice(0, 120)
  switch (issue) {
    case 'colon':
      return `Archive entry path must not contain ":": "${label}"`
    case 'tooLong':
      return `Archive entry path segment exceeds ${MAX_SEGMENT_LENGTH} UTF-8 bytes: "${label}"`
    case 'windowsTrailing':
      return `Archive entry path segment cannot end with a period or space on Windows: "${label}"`
    case 'windowsChars':
      return `Archive entry path contains characters not allowed on Windows: "${label}"`
    case 'windowsReserved':
      return `Archive entry path uses a reserved device name on Windows: "${label}"`
  }
}

/**
 * Validates one archive entry path against Zip/Tar Slip and cross-platform filename rules:
 * rejects absolute paths, `..` segments, backslashes, Windows drive prefixes, colons, NUL/control
 * characters, empty segments, segments over 255 UTF-8 bytes, and Windows-disallowed names.
 */
function validateArchiveEntryPath(
  rawPath: string,
  isDirectory: boolean,
  platform: Platform,
): ValidatedArchivePath {
  if (
    typeof rawPath !== 'string' ||
    rawPath.length === 0 ||
    rawPath.length > MAX_ARCHIVE_PATH_CHARS
  ) {
    throw new Error('Archive contains an entry with an invalid path.')
  }
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x1f\x7f]/.test(rawPath)) {
    throw new Error(`Archive entry path contains control characters: "${rawPath.slice(0, 120)}"`)
  }
  if (rawPath.includes('\\')) {
    throw new Error(`Archive entry path must not contain backslashes: "${rawPath.slice(0, 120)}"`)
  }
  if (rawPath.startsWith('/')) {
    throw new Error(`Archive entry path must be relative: "${rawPath.slice(0, 120)}"`)
  }
  if (/^[A-Za-z]:/.test(rawPath)) {
    throw new Error(
      `Archive entry path must not contain a drive prefix: "${rawPath.slice(0, 120)}"`,
    )
  }

  let cleaned = isDirectory ? rawPath.replace(/\/+$/, '') : rawPath
  if (cleaned.endsWith('/')) {
    throw new Error(`Archive non-directory entry ends with "/": "${rawPath.slice(0, 120)}"`)
  }
  while (cleaned.startsWith('./')) {
    cleaned = cleaned.slice(2)
  }
  if (cleaned === '' || cleaned === '.') {
    if (isDirectory) return { kind: 'root', relPath: '', parts: [] }
    throw new Error(`Archive contains an invalid root file entry: "${rawPath.slice(0, 120)}"`)
  }

  const parts = cleaned.split('/')
  for (const part of parts) {
    if (part === '' || part === '.' || part === '..' || /^[A-Za-z]:/.test(part)) {
      throw new Error(`Archive entry path escapes extraction root: "${rawPath.slice(0, 120)}"`)
    }
    const issue = archiveSegmentIssue(part, platform)
    if (issue !== null) {
      throw new Error(archiveSegmentErrorMessage(issue, rawPath))
    }
  }
  return { kind: 'entry', relPath: parts.join('/'), parts }
}

/**
 * Validates that a relative symlink target stays strictly inside the archive root lexically
 * without climbing above root at any intermediate step, and obeys segment filename rules.
 */
function validateRelativeSymlinkTarget(
  linkParts: readonly string[],
  rawTarget: string,
  platform: Platform,
): string {
  if (
    typeof rawTarget !== 'string' ||
    rawTarget.length === 0 ||
    rawTarget.length > MAX_ARCHIVE_PATH_CHARS
  ) {
    throw new Error(`Archive symlink "${linkParts.join('/')}" has an empty or oversized target.`)
  }
  // eslint-disable-next-line no-control-regex
  if (/[\x00-\x1f\x7f]/.test(rawTarget)) {
    throw new Error(`Archive symlink "${linkParts.join('/')}" target contains control characters.`)
  }
  if (rawTarget.includes('\\')) {
    throw new Error(`Archive symlink "${linkParts.join('/')}" target contains backslashes.`)
  }
  if (rawTarget.startsWith('/') || /^[A-Za-z]:/.test(rawTarget)) {
    throw new Error(`Archive symlink "${linkParts.join('/')}" points to an absolute path.`)
  }

  const stack = linkParts.slice(0, -1)
  for (const seg of rawTarget.split('/')) {
    if (seg === '' || seg === '.') continue
    if (seg === '..') {
      if (stack.length === 0) {
        throw new Error(`Archive symlink "${linkParts.join('/')}" escapes extraction directory.`)
      }
      stack.pop()
      continue
    }
    if (/^[A-Za-z]:/.test(seg)) {
      throw new Error(`Archive symlink "${linkParts.join('/')}" target contains a drive prefix.`)
    }
    const issue = archiveSegmentIssue(seg, platform)
    if (issue !== null) {
      throw new Error(archiveSegmentErrorMessage(issue, rawTarget))
    }
    stack.push(seg)
  }
  if (stack.length === 0) {
    throw new Error(`Archive symlink "${linkParts.join('/')}" points to the extraction root.`)
  }
  return rawTarget
}

/**
 * Tracks extracted entry paths and ancestor directories to block normalization, trailing dot/space,
 * platform case-folding collisions, duplicate files/symlinks, and file/symlink conflicts with
 * ancestor directory paths.
 */
class EntryRegistry {
  private readonly entries = new Map<string, { relPath: string; type: ArchiveEntryKind }>()
  private readonly ancestors = new Set<string>()

  constructor(private readonly platform: Platform) {}

  register(
    relPath: string,
    parts: readonly string[],
    type: ArchiveEntryKind,
  ): 'ok' | 'duplicate_dir' {
    const key = archiveCollisionKey(relPath, this.platform)
    const existing = this.entries.get(key)
    if (existing) {
      if (existing.type === 'directory' && type === 'directory' && existing.relPath === relPath) {
        return 'duplicate_dir'
      }
      throw new Error(`Archive contains conflicting or duplicate entry "${relPath}".`)
    }
    if (type !== 'directory' && this.ancestors.has(key)) {
      throw new Error(`Archive entry "${relPath}" conflicts with a directory path.`)
    }

    // Check every ancestor prefix is not already occupied by a file or symlink.
    for (let i = 1; i < parts.length; i++) {
      const prefix = archiveCollisionKey(parts.slice(0, i).join('/'), this.platform)
      const ancestorEntry = this.entries.get(prefix)
      if (ancestorEntry && ancestorEntry.type !== 'directory') {
        throw new Error(
          `Archive entry "${relPath}" traverses non-directory "${ancestorEntry.relPath}".`,
        )
      }
      this.ancestors.add(prefix)
    }

    this.entries.set(key, { relPath, type })
    return 'ok'
  }
}

interface PendingSymlink {
  relPath: string
  parts: string[]
  target: string
}

/**
 * Verifies a set of relative symlinks cannot escape the archive root even via chained symlinks
 * (pure logical check used both before extraction and in single-entry tar scans).
 */
function verifyLogicalSymlinkChains(symlinks: readonly PendingSymlink[], platform: Platform): void {
  if (symlinks.length === 0) return
  const byKey = new Map<string, string>()
  for (const link of symlinks) {
    byKey.set(archiveCollisionKey(link.relPath, platform), link.target)
  }

  for (const link of symlinks) {
    let queue = link.target.split('/').filter((s) => s !== '' && s !== '.')
    const current = link.parts.slice(0, -1)
    let hops = 0

    while (queue.length > 0) {
      const seg = queue.shift()!
      if (seg === '' || seg === '.') continue
      if (seg === '..') {
        if (current.length === 0) {
          throw new Error(`Archive symlink "${link.relPath}" escapes extraction directory.`)
        }
        current.pop()
        continue
      }
      current.push(seg)
      const curKey = archiveCollisionKey(current.join('/'), platform)
      const nestedTarget = byKey.get(curKey)
      if (nestedTarget !== undefined) {
        hops++
        if (hops > MAX_SYMLINK_HOPS) {
          throw new Error(`Archive symlink "${link.relPath}" exceeds maximum symlink depth.`)
        }
        current.pop()
        const expanded = nestedTarget.split('/').filter((s) => s !== '' && s !== '.')
        queue = [...expanded, ...queue]
      }
    }
    if (current.length === 0) {
      throw new Error(`Archive symlink "${link.relPath}" resolves to the extraction root.`)
    }
  }
}

// Stream readers may reject a later header or checksum after earlier files were written.
// Record only successful exclusive creations so rollback preserves other entries, including
// those inside pre-existing directories and the archive in an install's partial directory.
class ExtractionWrites {
  private readonly created: Array<{ file: string; directory: boolean }> = []

  async root(output: string): Promise<string> {
    if ((await mkdir(output, { recursive: true })) !== undefined) {
      this.created.push({ file: output, directory: true })
    }
    return realpath(output)
  }

  async directory(file: string): Promise<void> {
    await mkdir(file, { mode: 0o755 })
    this.created.push({ file, directory: true })
  }

  async create(file: string, mode: number): Promise<Awaited<ReturnType<typeof open>>> {
    const handle = await open(file, 'wx', mode)
    this.created.push({ file, directory: false })
    return handle
  }

  async link(target: string, file: string): Promise<void> {
    await symlink(target, file)
    this.created.push({ file, directory: false })
  }

  async rollback(cause: unknown): Promise<never> {
    const failures: unknown[] = []
    for (const { file, directory } of this.created.reverse()) {
      try {
        if (directory) await rmdir(file)
        else await unlink(file)
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== 'ENOENT') failures.push(error)
      }
    }
    if (failures.length) {
      throw new AggregateError([cause, ...failures], 'Failed to clean up incomplete archive.', {
        cause,
      })
    }
    throw cause
  }
}

/**
 * Ensures all ancestor directories of `parts` exist inside `realOutput` without traversing
 * any symlink or non-directory component, and verifies `realpath` containment.
 */
async function ensureSafeParentDir(
  realOutput: string,
  parts: readonly string[],
  writes: ExtractionWrites,
): Promise<string> {
  let cur = realOutput
  for (let i = 0; i < parts.length - 1; i++) {
    cur = path.resolve(cur, parts[i]!)
    if (!isStrictlyInside(realOutput, cur)) {
      throw new Error(`Archive parent path escapes extraction directory: "${parts.join('/')}"`)
    }
    const info = await lstat(cur).catch((err: NodeJS.ErrnoException) => {
      if (err.code === 'ENOENT') return null
      throw err
    })
    if (info === null) {
      await writes.directory(cur)
    } else if (info.isSymbolicLink()) {
      throw new Error(
        `Refusing to traverse symlink directory while extracting "${parts.join('/')}"`,
      )
    } else if (!info.isDirectory()) {
      throw new Error(`Archive parent component is not a directory: "${parts.join('/')}"`)
    }
  }
  const realParent = await realpath(cur)
  if (
    normalizeForContainment(realParent) !== normalizeForContainment(realOutput) &&
    !isStrictlyInside(realOutput, realParent)
  ) {
    throw new Error(`Archive parent directory resolved outside extraction root.`)
  }
  return cur
}

async function ensureSafeDirectory(
  realOutput: string,
  parts: readonly string[],
  writes: ExtractionWrites,
): Promise<void> {
  await ensureSafeParentDir(realOutput, parts, writes)
  const dest = path.resolve(realOutput, ...parts)
  if (!isStrictlyInside(realOutput, dest)) {
    throw new Error(`Archive directory escapes extraction root: "${parts.join('/')}"`)
  }
  const info = await lstat(dest).catch((err: NodeJS.ErrnoException) => {
    if (err.code === 'ENOENT') return null
    throw err
  })
  if (info === null) {
    await writes.directory(dest)
  } else if (info.isSymbolicLink() || !info.isDirectory()) {
    throw new Error(`Archive directory conflicts with existing non-directory: "${parts.join('/')}"`)
  }
}

function safeFileMode(rawMode: number | undefined): number {
  const mode = typeof rawMode === 'number' ? rawMode : 0o644
  return (mode & 0o111) !== 0 ? 0o755 : 0o644
}

async function writeFullBuffer(fh: Awaited<ReturnType<typeof open>>, chunk: Buffer): Promise<void> {
  let offset = 0
  while (offset < chunk.length) {
    const { bytesWritten } = await fh.write(chunk, offset, chunk.length - offset)
    if (bytesWritten <= 0) throw new Error('Short write while extracting archive entry.')
    offset += bytesWritten
  }
}

/**
 * Verifies every created symlink on disk resolves strictly inside `realOutput` by walking
 * symlink hops with `lstat` / `readlink`, catching chained or escaping symlinks.
 */
async function verifyExtractedSymlinksOnDisk(
  realOutput: string,
  symlinks: readonly PendingSymlink[],
): Promise<void> {
  for (const link of symlinks) {
    let queue = link.target.split('/').filter((s) => s !== '' && s !== '.')
    const current = link.parts.slice(0, -1)
    let hops = 0

    while (queue.length > 0) {
      const seg = queue.shift()!
      if (seg === '' || seg === '.') continue
      if (seg === '..') {
        if (current.length === 0) {
          throw new Error(`Extracted symlink "${link.relPath}" escapes extraction directory.`)
        }
        current.pop()
        continue
      }
      current.push(seg)
      const candidate = path.resolve(realOutput, ...current)
      if (!isStrictlyInside(realOutput, candidate)) {
        throw new Error(`Extracted symlink "${link.relPath}" escapes extraction directory.`)
      }
      const st = await lstat(candidate).catch((err: NodeJS.ErrnoException) => {
        if (err.code === 'ENOENT' || err.code === 'ENOTDIR') return null
        throw err
      })
      if (st?.isSymbolicLink()) {
        hops++
        if (hops > MAX_SYMLINK_HOPS) {
          throw new Error(`Extracted symlink "${link.relPath}" exceeds maximum symlink depth.`)
        }
        const nestedTarget = await readlink(candidate)
        if (
          nestedTarget.startsWith('/') ||
          nestedTarget.includes('\\') ||
          /^[A-Za-z]:/.test(nestedTarget)
        ) {
          throw new Error(`Extracted symlink "${link.relPath}" chains to an unsafe target.`)
        }
        current.pop()
        const expanded = nestedTarget.split('/').filter((s) => s !== '' && s !== '.')
        queue = [...expanded, ...queue]
      }
    }

    if (current.length === 0) {
      throw new Error(`Extracted symlink "${link.relPath}" resolves to the extraction root.`)
    }
    const finalPath = path.resolve(realOutput, ...current)
    if (!isStrictlyInside(realOutput, finalPath)) {
      throw new Error(`Extracted symlink "${link.relPath}" resolves outside extraction directory.`)
    }
    const existingReal = await realpath(path.resolve(realOutput, ...link.parts)).catch(() => null)
    if (existingReal !== null && !isStrictlyInside(realOutput, existingReal)) {
      throw new Error(`Extracted symlink "${link.relPath}" resolves outside extraction directory.`)
    }
  }
}

/** Phase 2: creates validated relative symlinks after all directories and files exist on disk. */
async function materializePendingSymlinks(
  realOutput: string,
  symlinks: readonly PendingSymlink[],
  platform: Platform,
  writes: ExtractionWrites,
): Promise<void> {
  if (symlinks.length === 0) return
  verifyLogicalSymlinkChains(symlinks, platform)
  for (const link of symlinks) {
    await ensureSafeParentDir(realOutput, link.parts, writes)
    const dest = path.resolve(realOutput, ...link.parts)
    if (!isStrictlyInside(realOutput, dest)) {
      throw new Error(`Archive symlink escapes extraction root: "${link.relPath}"`)
    }
    const exists = await lstat(dest).catch((err: NodeJS.ErrnoException) => {
      if (err.code === 'ENOENT') return null
      throw err
    })
    if (exists !== null) {
      throw new Error(`Archive symlink conflicts with existing path: "${link.relPath}"`)
    }
    const osTarget = process.platform === 'win32' ? link.target.replace(/\//g, '\\') : link.target
    await writes.link(osTarget, dest)
  }
  await verifyExtractedSymlinksOnDisk(realOutput, symlinks)
}

function tarOpenOptions(format: NativeTarFormat, limits: ResolvedLimits): NativeTarOpenOptions {
  return {
    format,
    maxEntries: limits.maxEntries,
    maxTotalBytes: limits.maxTotalBytes,
    maxEntryBytes: limits.maxEntryBytes,
    // Allow tar 512-byte headers and padding overhead on top of maxTotalBytes.
    maxStreamBytes: limits.maxTotalBytes + limits.maxEntries * 1024 + MIB,
    maxMetaBytes: MAX_META_BLOCK_BYTES,
  }
}

function classifyTarInstallEntry(entry: NativeTarEntry): ArchiveEntryKind {
  if (entry.kind === 'link') {
    throw new Error(`Refusing to extract hardlink entry "${entry.path}".`)
  }
  if (entry.kind === 'file' || entry.kind === 'directory' || entry.kind === 'symlink') {
    return entry.kind
  }
  throw new Error(
    `Refusing to extract unsupported tar entry type "${entry.rawType}" ("${entry.path}").`,
  )
}

async function extractTarArchiveSafely(
  file: string,
  output: string,
  limits: ResolvedLimits,
  writes: ExtractionWrites,
): Promise<void> {
  const reader = await openTarFile(file, tarOpenOptions('auto', limits))
  try {
    const realOutput = await writes.root(output)
    const registry = new EntryRegistry(limits.platform)
    const pendingSymlinks: PendingSymlink[] = []

    for (;;) {
      const entry = await reader.nextEntry()
      if (entry === null) break
      const type = classifyTarInstallEntry(entry)
      const validated = validateArchiveEntryPath(entry.path, type === 'directory', limits.platform)
      if (validated.kind === 'root') continue

      const status = registry.register(validated.relPath, validated.parts, type)
      if (status === 'duplicate_dir') continue

      if (type === 'directory') {
        await ensureSafeDirectory(realOutput, validated.parts, writes)
        continue
      }

      if (type === 'symlink') {
        const safeTarget = validateRelativeSymlinkTarget(
          validated.parts,
          entry.linkname ?? '',
          limits.platform,
        )
        pendingSymlinks.push({
          relPath: validated.relPath,
          parts: validated.parts,
          target: safeTarget,
        })
        continue
      }

      await ensureSafeParentDir(realOutput, validated.parts, writes)
      const dest = path.resolve(realOutput, ...validated.parts)
      if (!isStrictlyInside(realOutput, dest)) {
        throw new Error(`Archive file escapes extraction root: "${validated.relPath}"`)
      }
      const mode = safeFileMode(entry.mode)
      const fh = await writes.create(dest, mode)
      try {
        for (;;) {
          const chunk = await reader.readChunk()
          if (chunk === null) break
          await writeFullBuffer(fh, chunk)
        }
        if (process.platform !== 'win32' && mode === 0o755) {
          await fh.chmod(0o755)
        }
      } finally {
        await fh.close()
      }
    }

    await materializePendingSymlinks(realOutput, pendingSymlinks, limits.platform, writes)
  } finally {
    await reader.close()
  }
}

function zipOpenOptions(limits: ResolvedLimits): NativeZipOpenOptions {
  return {
    maxEntries: limits.maxEntries,
    maxTotalBytes: limits.maxTotalBytes,
    maxEntryBytes: limits.maxEntryBytes,
  }
}

function classifyZipInstallEntry(entry: NativeZipEntry): ArchiveEntryKind {
  if (entry.kind === 'file' || entry.kind === 'directory' || entry.kind === 'symlink') {
    return entry.kind
  }
  throw new Error(`Refusing to extract unsupported ZIP entry type for "${entry.path}".`)
}

async function readZipEntryUtf8(
  reader: NativeZipReaderHandle,
  index: number,
  maxBytes: number,
): Promise<string> {
  await reader.openEntry(index, maxBytes)
  const chunks: Buffer[] = []
  let total = 0
  for (;;) {
    const chunk = await reader.readChunk()
    if (chunk === null) break
    total += chunk.byteLength
    if (total > maxBytes) {
      throw new Error('Archive symlink target exceeds maximum length.')
    }
    chunks.push(chunk)
  }
  return Buffer.concat(chunks).toString('utf8')
}

async function extractZipFileSafely(
  file: string,
  output: string,
  limits: ResolvedLimits,
  writes: ExtractionWrites,
): Promise<void> {
  const reader = await openZipFile(file, zipOpenOptions(limits))
  try {
    const registry = new EntryRegistry(limits.platform)
    let declaredTotal = 0
    const planned: {
      entry: NativeZipEntry
      type: ArchiveEntryKind
      validated: ValidatedArchivePath
    }[] = []

    for (let offset = 0; ;) {
      const entries = reader.entries(offset)
      if (entries.length === 0) break
      if (offset > 0) await yieldToHost()
      offset += entries.length
      if (offset > limits.maxEntries) {
        throw new Error(`Archive exceeds maximum entry count (${limits.maxEntries}).`)
      }
      for (const entry of entries) {
        const type = classifyZipInstallEntry(entry)
        const validated = validateArchiveEntryPath(
          entry.path,
          type === 'directory',
          limits.platform,
        )
        if (validated.kind === 'root') continue

        const reg = registry.register(validated.relPath, validated.parts, type)
        if (reg === 'duplicate_dir') continue

        if (type === 'file') {
          if (entry.uncompressedSize > limits.maxEntryBytes) {
            throw new Error(`Archive entry "${entry.path}" exceeds maximum file size limit.`)
          }
          declaredTotal += entry.uncompressedSize
          if (declaredTotal > limits.maxTotalBytes) {
            throw new Error('Archive exceeds maximum total decompressed size limit.')
          }
        }

        planned.push({ entry, type, validated })
      }
    }

    // Validate every symlink target and chained symlink resolution before creating any file on disk.
    const pendingSymlinks: PendingSymlink[] = []
    for (const item of planned) {
      if (item.type !== 'symlink') continue
      const rawTarget = await readZipEntryUtf8(reader, item.entry.index, MAX_ARCHIVE_PATH_CHARS)
      const safeTarget = validateRelativeSymlinkTarget(
        item.validated.parts,
        rawTarget,
        limits.platform,
      )
      pendingSymlinks.push({
        relPath: item.validated.relPath,
        parts: item.validated.parts,
        target: safeTarget,
      })
    }
    verifyLogicalSymlinkChains(pendingSymlinks, limits.platform)

    const realOutput = await writes.root(output)

    for (const item of planned) {
      if (item.type === 'symlink') continue
      if (item.type === 'directory') {
        await ensureSafeDirectory(realOutput, item.validated.parts, writes)
        continue
      }

      await ensureSafeParentDir(realOutput, item.validated.parts, writes)
      const dest = path.resolve(realOutput, ...item.validated.parts)
      if (!isStrictlyInside(realOutput, dest)) {
        throw new Error(`Archive file escapes extraction root: "${item.validated.relPath}"`)
      }
      await reader.openEntry(item.entry.index)
      const mode = safeFileMode(item.entry.mode)
      const fh = await writes.create(dest, mode)
      try {
        for (;;) {
          const chunk = await reader.readChunk()
          if (chunk === null) break
          await writeFullBuffer(fh, chunk)
        }
        if (process.platform !== 'win32' && mode === 0o755) {
          await fh.chmod(0o755)
        }
      } finally {
        await fh.close()
      }
    }

    await materializePendingSymlinks(realOutput, pendingSymlinks, limits.platform, writes)
  } finally {
    await reader.close()
  }
}

async function isZipFile(file: string): Promise<boolean> {
  const fh = await open(file, 'r')
  const header = Buffer.alloc(4)
  let bytesRead: number
  try {
    const res = await fh.read(header, 0, 4, 0)
    bytesRead = res.bytesRead
  } finally {
    await fh.close()
  }
  return (
    bytesRead >= 4 &&
    header[0] === 0x50 &&
    header[1] === 0x4b &&
    ((header[2] === 0x03 && header[3] === 0x04) ||
      (header[2] === 0x05 && header[3] === 0x06) ||
      (header[2] === 0x07 && header[3] === 0x08))
  )
}

/**
 * Safely extracts a `.zip`, `.tar.gz`, `.tar`, or `.tar.bz2` archive into `output`.
 * Enforces strict path containment, rejects traversal/absolute/backslash/drive paths,
 * hardlinks, escaping symlinks, platform-specific collisions, and size/entry limits.
 */
export async function extractArchive(
  file: string,
  output: string,
  limits?: ArchiveExtractLimits,
): Promise<void> {
  const resolvedLimits = resolveLimits(limits)
  const writes = new ExtractionWrites()
  try {
    if (await isZipFile(file)) {
      await extractZipFileSafely(file, output, resolvedLimits, writes)
    } else {
      await extractTarArchiveSafely(file, output, resolvedLimits, writes)
    }
  } catch (error) {
    await writes.rollback(error)
  }
}

/**
 * Streams a `.tar.gz` archive, validates every entry against Tar Slip, hardlink, symlink escape,
 * and bomb limits, and extracts only the expected regular binary entry directly to `stagedFile`
 * (matching `entryName` at top level or one directory level down).
 */
export async function extractSingleTarGzEntry(
  archiveFile: string,
  stagedFile: string,
  entryName: string,
  limits?: ArchiveExtractLimits,
): Promise<boolean> {
  if (
    !entryName ||
    entryName === '.' ||
    entryName === '..' ||
    entryName.includes('/') ||
    entryName.includes('\\') ||
    entryName.includes('\0')
  ) {
    throw new Error(`Invalid archive binary entry name: "${entryName}"`)
  }

  const resolvedLimits = resolveLimits(limits)
  let reader: NativeTarReaderHandle
  try {
    reader = await openTarFile(archiveFile, tarOpenOptions('gzip', resolvedLimits))
  } catch (error) {
    if (error instanceof NativeArchiveError && error.code === 'UNSUPPORTED_FORMAT') {
      throw new Error('Expected a gzip-compressed tar archive.', { cause: error })
    }
    throw error
  }

  const registry = new EntryRegistry(resolvedLimits.platform)
  const pendingSymlinks: PendingSymlink[] = []
  let staged = false
  let matchedTopLevel = false

  try {
    for (;;) {
      const entry = await reader.nextEntry()
      if (entry === null) break
      const type = classifyTarInstallEntry(entry)
      const validated = validateArchiveEntryPath(
        entry.path,
        type === 'directory',
        resolvedLimits.platform,
      )
      if (validated.kind === 'root') continue

      const reg = registry.register(validated.relPath, validated.parts, type)
      if (reg === 'duplicate_dir') continue

      if (type === 'symlink') {
        const safeTarget = validateRelativeSymlinkTarget(
          validated.parts,
          entry.linkname ?? '',
          resolvedLimits.platform,
        )
        pendingSymlinks.push({
          relPath: validated.relPath,
          parts: validated.parts,
          target: safeTarget,
        })
        continue
      }

      if (type !== 'file') continue

      const isTopLevel = validated.parts.length === 1 && validated.parts[0] === entryName
      const isNested = validated.parts.length === 2 && validated.parts[1] === entryName
      if ((!isTopLevel && !isNested) || (staged && (matchedTopLevel || !isTopLevel))) {
        continue
      }

      if (staged) {
        await rm(stagedFile, { force: true })
        staged = false
      }
      const fh = await open(stagedFile, 'wx', 0o600)
      staged = true
      try {
        for (;;) {
          const chunk = await reader.readChunk()
          if (chunk === null) break
          await writeFullBuffer(fh, chunk)
        }
      } finally {
        await fh.close()
      }
      matchedTopLevel = isTopLevel
    }

    verifyLogicalSymlinkChains(pendingSymlinks, resolvedLimits.platform)
    return staged
  } catch (error) {
    if (staged) await rm(stagedFile, { force: true })
    throw error
  } finally {
    await reader.close()
  }
}

interface Download {
  sha256: string
}

/** Streams the file to disk while hashing it, so a large archive costs no second read. */
async function download(
  options: ArchiveInstallOptions,
  file: string,
  timeout: AbortSignal,
): Promise<Download> {
  const signal = options.signal ? AbortSignal.any([options.signal, timeout]) : timeout
  options.onOutput?.(
    `${t('agent.binaryInstall.downloadStart', { name: downloadName(options.url) })}\n`,
  )
  let response: Response
  try {
    response = await (options.fetch ?? fetchThrough(() => options.env, options.platform))(
      options.url,
      {
        signal,
        redirect: 'follow',
      },
    )
  } catch (error) {
    throw failedDownload(options, timeout, error)
  }
  if (!response.ok || !response.body) {
    void response.body?.cancel()
    throw new Error(
      t('agent.binaryInstall.downloadFailed', {
        url: options.url,
        status: String(response.status),
      }),
    )
  }
  const hash = createHash('sha256')
  let bytes = 0
  let reported = 0
  const source = Readable.fromWeb(response.body as WebReadableStream<Uint8Array>)
  source.on('data', (chunk: Buffer) => {
    hash.update(chunk)
    bytes += chunk.length
    if (bytes - reported < REPORT_BYTES) return
    reported = bytes
    options.onOutput?.(`${t('agent.binaryInstall.downloading', { size: formatSize(bytes) })}\n`)
  })
  try {
    await pipeline(source, createWriteStream(file, { mode: 0o600 }))
  } catch (error) {
    throw failedDownload(options, timeout, error, response)
  }
  const sha256 = hash.digest('hex')
  const expected = options.sha256?.toLowerCase()
  if (expected && sha256 !== expected) {
    throw new Error(t('agent.binaryInstall.hashMismatch', { expected, actual: sha256 }))
  }
  return { sha256 }
}

/** Why a download stopped: the user cancelled it, it ran past the limit, or the network failed. */
function failedDownload(
  options: ArchiveInstallOptions,
  timeout: AbortSignal,
  error: unknown,
  answer?: Response,
): Error {
  if (options.signal?.aborted) return new Error(t('agent.installStopped'))
  if (timeout.aborted) {
    return new DownloadError(
      t('agent.binaryInstall.downloadTimedOut', {
        name: downloadName(options.url),
        seconds: formatSeconds(options.timeoutMs),
      }),
    )
  }
  const name = downloadName(options.url)
  const failure = downloadFailure(error, options.url, answer)
  return downloadError(
    t('agent.binaryInstall.downloadError', { name, reason: failure.message }),
    failure,
    error,
  )
}

function isRecord(value: unknown): value is ArchiveRecord {
  const record = value as ArchiveRecord | null
  return (
    typeof record === 'object' &&
    record !== null &&
    typeof record.version === 'string' &&
    typeof record.url === 'string' &&
    typeof record.sha256 === 'string' &&
    typeof record.cmd === 'string' &&
    typeof record.installedAt === 'number'
  )
}

async function readRecord(dir: string): Promise<InstalledArchive | null> {
  let parsed: unknown
  try {
    parsed = JSON.parse(await readFile(path.join(dir, INSTALLED_FILE), 'utf8')) as unknown
  } catch {
    return null
  }
  if (!isRecord(parsed)) return null
  const record = parsed
  return {
    version: record.version,
    dir,
    url: record.url,
    sha256: record.sha256,
    cmd: record.cmd,
    args: Array.isArray(record.args) ? record.args : [],
    ...(record.bare ? { bare: true as const } : {}),
    installedAt: record.installedAt,
  }
}

async function isFile(file: string): Promise<boolean> {
  try {
    return (await stat(file)).isFile()
  } catch {
    return false
  }
}

/** The archive installs for an agent, oldest first; a directory without its record is no install. */
export async function listArchiveInstalls(
  root: string,
  agentId: AgentId,
): Promise<InstalledArchive[]> {
  const agentDir = path.join(root, agentId)
  const names = await readdir(agentDir).catch(() => [] as string[])
  const found = await Promise.all(
    names
      .filter((name) => !name.startsWith(PARTIAL_PREFIX))
      .map((name) => readRecord(path.join(agentDir, name))),
  )
  return found.filter((install) => install !== null).sort((a, b) => a.installedAt - b.installedAt)
}

/**
 * Deletes the installs `staleInstalls` names once `keep` runs, so the one before it stays to fall
 * back to, and returns their folder names. Any folder that holds no install record stays.
 */
export async function removeStaleArchives(
  root: string,
  agentId: AgentId,
  keep: InstalledArchive,
): Promise<string[]> {
  const stale = staleInstalls(await listArchiveInstalls(root, agentId), keep)
  await Promise.all(stale.map((install) => removeTree(install.dir)))
  return stale.map((install) => path.basename(install.dir))
}

/**
 * Downloads and installs one archive in a partial directory, then renames it into place. A failed
 * or cancelled install deletes the directory, so nothing is left behind.
 */
export async function installArchive(options: ArchiveInstallOptions): Promise<InstalledArchive> {
  const { root, agentId } = options
  const p = platformPath(options.platform)
  const agentDir = p.join(root, agentId)
  await mkdir(agentDir, { recursive: true })
  await removeStalePartials(agentDir, options.timeoutMs)
  const partial = p.join(agentDir, `${PARTIAL_PREFIX}${randomBytes(6).toString('hex')}`)
  const file = `${partial}.download`
  const timeout = AbortSignal.timeout(options.timeoutMs)
  await mkdir(partial)
  try {
    // Refused before anything is downloaded, when the catalog names a path outside the install.
    const program = programPath(partial, options.cmd, options.platform)
    const downloaded = await download(options, file, timeout)
    if (options.signal?.aborted) throw new Error(t('agent.installStopped'))
    if (options.bare) {
      await mkdir(p.dirname(program), { recursive: true })
      await renameWithRetry(file, program, options.platform)
      if (options.platform !== 'win32') await chmod(program, 0o755)
    } else {
      options.onOutput?.(`${t('agent.binaryInstall.extracting')}\n`)
      await extractArchive(file, partial, { platform: options.platform })
      await rm(file, { force: true })
      if (!(await isFile(program))) {
        throw new Error(t('agent.binaryInstall.programMissing', { command: options.cmd }))
      }
    }
    if (timeout.aborted) {
      throw new Error(
        t('agent.binaryInstall.downloadTimedOut', {
          name: downloadName(options.url),
          seconds: formatSeconds(options.timeoutMs),
        }),
      )
    }
    if (options.signal?.aborted) throw new Error(t('agent.installStopped'))
    const record: ArchiveRecord = {
      version: options.version,
      url: options.url,
      sha256: downloaded.sha256,
      cmd: options.cmd,
      ...(options.args && options.args.length > 0 ? { args: options.args } : {}),
      ...(options.bare ? { bare: true as const } : {}),
      installedAt: Date.now(),
    }
    await writeFile(path.join(partial, INSTALLED_FILE), `${JSON.stringify(record, null, 2)}\n`)
    const target = p.join(agentDir, options.version)
    const existing = await stat(target).catch(() => null)
    if (existing) {
      // A complete install of this version is kept; an incomplete one is replaced.
      const current = await readRecord(target)
      if (current?.version === options.version) {
        await removeTree(partial)
        return current
      }
      await removeTree(target)
    }
    await renameWithRetry(partial, target, options.platform)
    const installed = await readRecord(target)
    if (installed?.version !== options.version) {
      throw new Error(t('agent.incompleteInstall', { name: options.version }))
    }
    return installed
  } catch (error) {
    await removeTree(partial).catch(() => {})
    await rm(file, { force: true }).catch(() => {})
    throw error
  }
}
