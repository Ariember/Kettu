// Native host-kernel bridge for FilesService file I/O (`file_io.rs`).
// All filesystem reads, bounded binary transfers, version checks, atomic writes,
// uploads, copy/move/rename with rollback, and deletions run asynchronously in the
// Rust host kernel without Node fallback.

import type { FileContent, ProjectPathStat } from '@shared/files'
import type { Platform } from '@shared/platform'
import { HostError, invalidParams, notFound } from './errors'
import { t } from './i18n'
import { hostKernel } from './native-kernel'

export type NativeReadContentResult = Exclude<FileContent, { kind: 'media' }> & { version: string }

export interface NativeFileStat {
  size: number
  mtimeMs: number
  ctimeMs: number
  kind: 'file'
}

export interface NativeInspectFileResult {
  relative: string
  real: string
  stat: NativeFileStat
}

export interface NativeFileStamp {
  mtime: number
  size: number
}

export interface NativeLocatedPath {
  path: string
  kind: 'file' | 'folder'
}

export interface NativeResolvedFolder {
  top: string
  real: string
  relative: string
  lockKey: string
}

export interface NativeWriteTextOptions {
  root: string
  relativePath: string
  platform: Platform
  expectedLockKey: string
  expectedVersion?: string
  limit: number
}

export type NativeWriteTextResult =
  { status: 'relock' } | { status: 'written'; version: string; size: number }

export interface NativeSaveBytesOptions {
  root: string
  relativePath: string
  platform: Platform
  replace: boolean
  expectedMtime?: number
  expectedSize?: number
}

export interface NativeRenamePlan {
  source: string
  target: string
  fileId?: string
  realLockKey: string
  destLockKey: string
  createdParents?: string[]
}

export interface NativeMoveLockPlan {
  parentLockKey: string
  lockKeys: string[]
}

export interface NativeExecuteMoveOptions {
  root: string
  relativePaths: string[]
  folder: string
  platform: Platform
  expectedParentLockKey: string
  lockKeys: string[]
}

export interface NativeMoveResult {
  status: 'done' | 'relock'
  moved: string[]
}

export interface NativeExecuteCopyOptions {
  root: string
  relativePaths: string[]
  folder: string
  platform: Platform
  expectedParentLockKey: string
}

export interface NativeCopyResult {
  status: 'done' | 'relock'
  copied: string[]
}

export interface NativeFileIoKernel {
  fileIoReadProjectFile(
    root: string,
    relativePath: string,
    platform: Platform,
    readLimit: number,
    htmlReadLimit: number,
  ): Promise<NativeReadContentResult>
  fileIoInspectFile(
    root: string,
    relativePath: string,
    platform: Platform,
  ): Promise<NativeInspectFileResult>
  fileIoReadContent(real: string, shown: string, limit: number): Promise<NativeReadContentResult>
  fileIoReadBytes(
    root: string,
    relativePath: string,
    platform: Platform,
    limit: number,
  ): Promise<Buffer>
  fileIoFileStamp(
    root: string,
    relativePath: string,
    platform: Platform,
  ): Promise<NativeFileStamp | null>
  fileIoStat(
    root: string,
    relativePath: string,
    platform: Platform,
  ): Promise<ProjectPathStat | null>
  fileIoLocate(root: string, relativePath: string, platform: Platform): Promise<NativeLocatedPath>
  fileIoResolveInside(root: string, relativePath: string, platform: Platform): Promise<string>
  fileIoResolveFolder(
    root: string,
    relativePath: string,
    platform: Platform,
    editableNonEmpty: boolean,
  ): Promise<NativeResolvedFolder>
  fileIoWriteText(options: NativeWriteTextOptions, data: Buffer): Promise<NativeWriteTextResult>
  fileIoCreate(
    root: string,
    relativePath: string,
    kind: 'file' | 'folder',
    platform: Platform,
  ): Promise<void>
  fileIoSaveBytes(options: NativeSaveBytesOptions, data: Buffer): Promise<NativeFileStamp>
  fileIoUploadBytes(
    root: string,
    relativePath: string,
    data: Buffer,
    replace: boolean,
    platform: Platform,
  ): Promise<void>
  fileIoUploadPath(
    root: string,
    relativePath: string,
    sourcePath: string,
    replace: boolean,
    platform: Platform,
  ): Promise<void>
  fileIoPrepareRename(
    root: string,
    from: string,
    to: string,
    platform: Platform,
  ): Promise<NativeRenamePlan | null>
  fileIoCommitRename(root: string, plan: NativeRenamePlan, platform: Platform): Promise<void>
  fileIoPlanMoveLocks(
    root: string,
    relativePaths: string[],
    folder: string,
    platform: Platform,
  ): Promise<NativeMoveLockPlan>
  fileIoExecuteMove(options: NativeExecuteMoveOptions): Promise<NativeMoveResult>
  fileIoExecuteCopy(options: NativeExecuteCopyOptions): Promise<NativeCopyResult>
  fileIoDelete(
    root: string,
    relativePaths: string[],
    permanently: boolean,
    platform: Platform,
  ): Promise<string[]>
}

interface NativeTaggedError extends Error {
  __kettuFileIoKind?: string
  __kettuFileIoSubject?: string
  __kettuFileIoLimit?: number
  __kettuFileIoDetail?: string
}

export function translateFileIoError(error: unknown): Error {
  if (error instanceof HostError) return error
  const tagged = error as NativeTaggedError | undefined
  if (tagged && typeof tagged.__kettuFileIoKind === 'string') {
    const kind = tagged.__kettuFileIoKind
    const subject =
      typeof tagged.__kettuFileIoSubject === 'string' ? tagged.__kettuFileIoSubject : ''
    const limit = typeof tagged.__kettuFileIoLimit === 'number' ? tagged.__kettuFileIoLimit : 0
    const detail = typeof tagged.__kettuFileIoDetail === 'string' ? tagged.__kettuFileIoDetail : ''
    switch (kind) {
      case 'not_exist':
        return notFound(t('files.notExist', { path: subject }))
      case 'outside_project':
        return invalidParams(t('files.outsideProject', { path: subject }), {
          reason: 'outside_project',
        })
      case 'not_folder':
        return invalidParams(t('files.notFolder', { path: subject }))
      case 'not_file':
        return invalidParams(t('files.notFile', { path: subject }))
      case 'is_directory':
        return invalidParams(t('files.notFile', { path: subject }), { reason: 'is_directory' })
      case 'not_file_or_folder':
        return invalidParams(t('files.notFileOrFolder', { path: subject }))
      case 'inside_git':
        return invalidParams(t('files.insideGit', { path: subject }))
      case 'path_nul':
        return invalidParams(t('files.pathNul'))
      case 'path_not_relative':
        return invalidParams(t('files.pathNotRelative'))
      case 'path_dot_dot':
        return invalidParams(t('files.pathDotDot'))
      case 'path_no_name':
        return invalidParams(t('files.pathNoName'))
      case 'text_too_large':
        return invalidParams(t('files.textTooLarge', { bytes: limit }))
      case 'artifact_file_too_large':
        return invalidParams(t('artifacts.fileTooLarge'))
      case 'move_into_itself':
        return invalidParams(t('files.moveIntoItself', { path: subject }))
      case 'copy_into_itself':
        return invalidParams(t('files.copyIntoItself', { path: subject }))
      case 'folder_in_the_way':
        return invalidParams(t('files.folderInTheWay', { path: subject }))
      case 'file_in_the_way':
        return invalidParams(t('files.fileInTheWay', { path: subject }))
      case 'changed_since_read':
        return new HostError('conflict', t('files.changedSinceRead', { path: subject }))
      case 'changed_outside':
        return new HostError('conflict', `${subject} changed outside Kettu since it was opened`)
      case 'already_exists':
        return new HostError('conflict', t('files.alreadyExists', { path: subject }))
      case 'too_many_copies':
        return new HostError('conflict', t('files.tooManyCopies', { name: subject }))
      case 'copy_name_too_long':
        return invalidParams(t('files.copyNameTooLong', { name: subject }))
      case 'xattr_error':
        return new Error(detail || tagged.message)
      default:
        break
    }
  }
  return error instanceof Error ? error : new Error(String(error))
}

async function runNative<T>(operation: Promise<T>): Promise<T> {
  try {
    return await operation
  } catch (error) {
    throw translateFileIoError(error)
  }
}

function asBuffer(data: Uint8Array): Buffer {
  return Buffer.isBuffer(data) ? data : Buffer.from(data.buffer, data.byteOffset, data.byteLength)
}

export function readProjectFileNative(
  root: string,
  relativePath: string,
  platform: Platform,
  readLimit: number,
  htmlReadLimit: number,
): Promise<NativeReadContentResult> {
  return runNative(
    hostKernel().fileIoReadProjectFile(root, relativePath, platform, readLimit, htmlReadLimit),
  )
}

export function inspectFileNative(
  root: string,
  relativePath: string,
  platform: Platform,
): Promise<NativeInspectFileResult> {
  return runNative(hostKernel().fileIoInspectFile(root, relativePath, platform))
}

export function readContentNative(
  real: string,
  shown: string,
  limit: number,
): Promise<NativeReadContentResult> {
  return runNative(hostKernel().fileIoReadContent(real, shown, limit))
}

export function readBytesNative(
  root: string,
  relativePath: string,
  platform: Platform,
  limit: number,
): Promise<Buffer> {
  return runNative(hostKernel().fileIoReadBytes(root, relativePath, platform, limit))
}

export function fileStampNative(
  root: string,
  relativePath: string,
  platform: Platform,
): Promise<NativeFileStamp | null> {
  return runNative(hostKernel().fileIoFileStamp(root, relativePath, platform))
}

export function statProjectPathNative(
  root: string,
  relativePath: string,
  platform: Platform,
): Promise<ProjectPathStat | null> {
  return runNative(hostKernel().fileIoStat(root, relativePath, platform))
}

export function locateProjectPathNative(
  root: string,
  relativePath: string,
  platform: Platform,
): Promise<NativeLocatedPath> {
  return runNative(hostKernel().fileIoLocate(root, relativePath, platform))
}

export function resolveInsideNative(
  root: string,
  relativePath: string,
  platform: Platform,
): Promise<string> {
  return runNative(hostKernel().fileIoResolveInside(root, relativePath, platform))
}

export function resolveFolderNative(
  root: string,
  relativePath: string,
  platform: Platform,
  editableNonEmpty: boolean,
): Promise<NativeResolvedFolder> {
  return runNative(hostKernel().fileIoResolveFolder(root, relativePath, platform, editableNonEmpty))
}

export function writeTextNative(
  options: NativeWriteTextOptions,
  data: Uint8Array,
): Promise<NativeWriteTextResult> {
  return runNative(hostKernel().fileIoWriteText(options, asBuffer(data)))
}

export function createEntryNative(
  root: string,
  relativePath: string,
  kind: 'file' | 'folder',
  platform: Platform,
): Promise<void> {
  return runNative(hostKernel().fileIoCreate(root, relativePath, kind, platform))
}

export function saveBytesNative(
  options: NativeSaveBytesOptions,
  data: Uint8Array,
): Promise<NativeFileStamp> {
  return runNative(hostKernel().fileIoSaveBytes(options, asBuffer(data)))
}

export function uploadBytesNative(
  root: string,
  relativePath: string,
  data: Uint8Array,
  replace: boolean,
  platform: Platform,
): Promise<void> {
  return runNative(
    hostKernel().fileIoUploadBytes(root, relativePath, asBuffer(data), replace, platform),
  )
}

export function uploadPathNative(
  root: string,
  relativePath: string,
  sourcePath: string,
  replace: boolean,
  platform: Platform,
): Promise<void> {
  return runNative(hostKernel().fileIoUploadPath(root, relativePath, sourcePath, replace, platform))
}

export function prepareRenameNative(
  root: string,
  from: string,
  to: string,
  platform: Platform,
): Promise<NativeRenamePlan | null> {
  return runNative(hostKernel().fileIoPrepareRename(root, from, to, platform))
}

export function commitRenameNative(
  root: string,
  plan: NativeRenamePlan,
  platform: Platform,
): Promise<void> {
  return runNative(hostKernel().fileIoCommitRename(root, plan, platform))
}

export function planMoveLocksNative(
  root: string,
  relativePaths: string[],
  folder: string,
  platform: Platform,
): Promise<NativeMoveLockPlan> {
  return runNative(hostKernel().fileIoPlanMoveLocks(root, relativePaths, folder, platform))
}

export function executeMoveNative(options: NativeExecuteMoveOptions): Promise<NativeMoveResult> {
  return runNative(hostKernel().fileIoExecuteMove(options))
}

export function executeCopyNative(options: NativeExecuteCopyOptions): Promise<NativeCopyResult> {
  return runNative(hostKernel().fileIoExecuteCopy(options))
}

export function deleteEntriesNative(
  root: string,
  relativePaths: string[],
  permanently: boolean,
  platform: Platform,
): Promise<string[]> {
  return runNative(hostKernel().fileIoDelete(root, relativePaths, permanently, platform))
}
