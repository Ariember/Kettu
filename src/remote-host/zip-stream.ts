// Streaming ZIP archive generator (STORE + Data Descriptor + UTF-8 flag).
// Delegates target naming, directory traversal, disk streaming, CRC-32 hashing,
// and ZIP/ZIP64 wire framing to the Rust host kernel with bounded chunk memory,
// pull-based backpressure, and immediate cancellation.

import type { Dirent, Stats } from 'node:fs'
import { lstat, readdir, stat } from 'node:fs/promises'
import path from 'node:path'
import {
  ZipArchiveError,
  buildNativeCentralHeader,
  buildNativeDataDescriptor,
  buildNativeZipEndRecords,
  buildNativeZipInputTargets,
  collectNativeZipEntries,
  createNativeZipCollectSession,
  errnoCode,
  isZipGrownError,
  isZipLimitError,
  isZipPermissionError,
  normalizeNativeZipStreamError,
  streamNativeZipEntries,
  type NativeZipCollectStep,
  type NativeZipStatKind,
} from './native-zip-stream'

export { ZipArchiveError, isZipGrownError, isZipLimitError, isZipPermissionError }

export interface ZipInputTarget {
  /** Absolute path on host disk. */
  fsPath: string
  /** Archive entry name or folder prefix (using `/` separators, no leading `/`). */
  archiveName: string
}

export interface ArchiveTargetSource {
  /** Canonical path on host disk to read from. */
  fsPath: string
  /** Logical resolved path used to preserve relative folder hierarchy across multi-selected items. */
  resolvedPath: string
}

export interface BuildZipInputTargetsOptions {
  pathApi?: typeof path.posix | typeof path.win32
  caseInsensitive?: boolean
}

export interface ResolvedZipEntry {
  archivePath: string
  fsPath: string | null // null for directory entries
  mtimeMs: number
  /** The size at collection picks the local header. Directories have size zero. */
  size: number
}

export interface ZipCollectFs {
  stat?: (fsPath: string) => Promise<Stats>
  lstat?: (fsPath: string) => Promise<Stats>
  readdir?: (fsPath: string, options: { withFileTypes: true }) => Promise<Dirent[]>
}

export interface CollectZipEntriesOptions {
  fs?: ZipCollectFs
}

export interface StreamZipOptions {
  /** Lower the ZIP64 size threshold for tests. */
  sizeLimit?: number
}

interface CentralDirRecord {
  nameBytes: Uint8Array
  flags: number
  dosTime: number
  dosDate: number
  crc32: number
  size: number
  localHeaderOffset: number
  isDir: boolean
  zip64?: boolean
}

/**
 * Assigns archive entry names to one or more resolved host paths:
 * - Single selection or sibling selections in the same folder keep clean basenames.
 * - Multi-directory selections preserve paths relative to their lowest common ancestor directory
 *   so same-named items from different folders (e.g. `A/note.txt` and `B/note.txt`) stay distinct.
 * - Cross-root selections (e.g. Windows multi-drive) prefix each root group cleanly.
 */
export function buildZipInputTargets(
  sources: readonly ArchiveTargetSource[],
  options?: BuildZipInputTargetsOptions,
): ZipInputTarget[] {
  if (sources.length === 0) return []
  const pathApi = options?.pathApi ?? path
  const isWin32 = pathApi === path.win32
  const caseInsensitive = options?.caseInsensitive ?? isWin32
  return buildNativeZipInputTargets(sources, isWin32, caseInsensitive)
}

async function collectWithCustomFs(
  targets: readonly ZipInputTarget[],
  customFs: ZipCollectFs,
  signal?: AbortSignal,
): Promise<ResolvedZipEntry[]> {
  if (signal?.aborted) throw new Error('Archive cancelled')
  const statFn = customFs.stat ?? stat
  const lstatFn = customFs.lstat ?? lstat
  const readdirFn =
    customFs.readdir ?? ((fsPath: string, opts: { withFileTypes: true }) => readdir(fsPath, opts))

  const session = createNativeZipCollectSession(targets)
  for (;;) {
    if (signal?.aborted) throw new Error('Archive cancelled')
    let step: NativeZipCollectStep
    try {
      step = session.nextStep()
    } catch (error) {
      throw normalizeNativeZipStreamError(error)
    }
    if (step.kind === 'done') return session.finish()
    const fsPath = step.fsPath!
    if (step.kind === 'stat' || step.kind === 'lstat') {
      let info: Stats
      try {
        info = step.kind === 'stat' ? await statFn(fsPath) : await lstatFn(fsPath)
      } catch (error) {
        if (signal?.aborted) throw new Error('Archive cancelled', { cause: error })
        try {
          session.provideStatError(errnoCode(error) ?? 'EIO')
        } catch (nativeError) {
          throw normalizeNativeZipStreamError(nativeError, error)
        }
        continue
      }
      const kind: NativeZipStatKind = info.isSymbolicLink()
        ? 'symlink'
        : info.isFile()
          ? 'file'
          : info.isDirectory()
            ? 'directory'
            : 'other'
      try {
        session.provideStat(kind, info.mtimeMs, info.size)
      } catch (error) {
        throw normalizeNativeZipStreamError(error)
      }
    } else {
      let children: Dirent[]
      try {
        children = await readdirFn(fsPath, { withFileTypes: true })
      } catch (error) {
        if (signal?.aborted) throw new Error('Archive cancelled', { cause: error })
        try {
          session.provideReaddirError(errnoCode(error) ?? 'EIO')
        } catch (nativeError) {
          throw normalizeNativeZipStreamError(nativeError, error)
        }
        continue
      }
      try {
        session.provideReaddir(
          children.map((child) => ({
            name: child.name,
            isSymlink: child.isSymbolicLink(),
          })),
        )
      } catch (error) {
        throw normalizeNativeZipStreamError(error)
      }
    }
  }
}

/**
 * Expands files and directories into flat archive entries without reading file contents.
 * Symlinks are skipped to avoid directory cycles and escaping out of requested roots.
 * Directory, depth-limit, and metadata read errors fail fast instead of silently truncating the archive.
 */
export async function collectZipEntries(
  targets: readonly ZipInputTarget[],
  signal?: AbortSignal,
  options?: CollectZipEntriesOptions,
): Promise<ResolvedZipEntry[]> {
  const customFs = options?.fs
  if (!customFs || (!customFs.stat && !customFs.lstat && !customFs.readdir)) {
    return collectNativeZipEntries(targets, signal)
  }
  return collectWithCustomFs(targets, customFs, signal)
}

export function buildDataDescriptor(crc32: number, size: number, zip64: boolean): Uint8Array {
  return buildNativeDataDescriptor(crc32, size, zip64)
}

export function buildCentralHeader(rec: CentralDirRecord): Uint8Array {
  return buildNativeCentralHeader(rec)
}

export function buildZipEndRecords(
  entryCount: number,
  centralSize: number,
  centralOffset: number,
  forceZip64 = false,
): Uint8Array {
  return buildNativeZipEndRecords(entryCount, centralSize, centralOffset, forceZip64)
}

/**
 * Streams a ZIP archive for `entries` directly as Uint8Array chunks, automatically emitting ZIP64
 * records when entry counts, entry sizes, or archive offsets reach ZIP64 thresholds.
 */
export async function* streamZipEntries(
  entries: readonly ResolvedZipEntry[],
  signal?: AbortSignal,
  options?: StreamZipOptions,
): AsyncGenerator<Uint8Array> {
  yield* streamNativeZipEntries(entries, signal, options?.sizeLimit)
}
