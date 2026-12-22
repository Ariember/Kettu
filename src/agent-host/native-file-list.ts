// Native host-kernel bridge for file tree enumeration, UTF-16 sorting, fair budget
// selection, and ignored-entry merging (`fileList.*`).

import type { FileList, FolderList } from '@shared/files'
import type { Platform } from '@shared/platform'
import { nativeTask } from './native-kernel'

export interface NativeFsError {
  code?: string
  message: string
}

export type PrepareGitResponse =
  | { kind: 'rootError'; error: NativeFsError }
  | {
      kind: 'ignoredAll'
      paths: string[]
      emptyCandidates: string[]
      own: FolderList
      pathsTruncated: boolean
    }
  | {
      kind: 'ready'
      paths: string[]
      emptyCandidates: string[]
      ignored: string[]
      ignoredFolders: string[]
      truncated: boolean
    }
  | {
      kind: 'needsNested'
      ownGroups: string[][]
      nested: { prefix: string; hasGit: boolean }[]
      subLimit: number
      emptyCandidates: string[]
      ownIgnoredTagged: string[]
      ownIgnoredOverLimit: boolean
    }

export interface NestedRepoResult {
  prefix: string
  sub: FileList
}

export interface WalkCursor {
  top: string
  completedDepth: number
  nextDepth: number
  nextLevel: string[]
  dirGroupCounts: [string, number][]
  overflowDirGroups: string[]
  overflowCount: number
  activeCount: number
  folderCount: number
  externalSymlinkCount: number
  truncated: boolean
}

export interface WalkDelta {
  dirGroups: [string, string[]][]
  folders: string[]
  externalSymlinks: string[]
}

export interface ResolvedNestedSummary {
  pathCount: number
  truncated: boolean
}

export type WalkStepResponse =
  | { kind: 'rootError'; error: NativeFsError }
  | { kind: 'done'; list: FileList }
  | {
      kind: 'nested'
      cursor: WalkCursor
      nestedRepos: string[]
      subLimit: number
      delta: WalkDelta
    }
  | { kind: 'finished'; delta: WalkDelta; truncated: boolean }

export type ListFolderResponse =
  { kind: 'ok'; list: FolderList } | { kind: 'fsError'; error: NativeFsError }

export function toNativeFsError(payload: NativeFsError): NodeJS.ErrnoException {
  const err: NodeJS.ErrnoException = new Error(payload.message)
  if (payload.code) err.code = payload.code
  return err
}

export function prepareGitList(params: {
  root: string
  platform: Platform
  limit: number
  depth: number
  maxNestedDepth: number
  maxDepth: number
  folderLimit: number
  folderScan: number
  cached: string
  extra: string
  gone: string
  folders: string
  ignored: string
}): Promise<PrepareGitResponse> {
  const { cached, extra, gone, folders, ignored, ...meta } = params
  // Pack the five NUL-delimited git outputs verbatim so JSON escaping never runs on them.
  const byteLengths: [number, number, number, number, number] = [
    Buffer.byteLength(cached, 'utf8'),
    Buffer.byteLength(extra, 'utf8'),
    Buffer.byteLength(gone, 'utf8'),
    Buffer.byteLength(folders, 'utf8'),
    Buffer.byteLength(ignored, 'utf8'),
  ]
  const packed = `${cached}${extra}${gone}${folders}${ignored}`
  return nativeTask<PrepareGitResponse>('fileList.prepareGit', { ...meta, byteLengths }, packed)
}

export function finalizeGitList(params: {
  limit: number
  folderLimit: number
  ownGroups: string[][]
  ownEmptyFolders: string[]
  ownIgnoredTagged: string[]
  ownIgnoredOverLimit: boolean
  nested: NestedRepoResult[]
}): Promise<FileList> {
  return nativeTask<FileList>('fileList.finalizeGit', params)
}

export function walkFilesStep(params: {
  root: string
  platform: Platform
  limit: number
  nestedDepth: number
  maxNestedDepth: number
  maxDepth: number
  folderLimit: number
  cursor?: WalkCursor
  resolvedNested?: ResolvedNestedSummary[]
}): Promise<WalkStepResponse> {
  return nativeTask<WalkStepResponse>('fileList.walkStep', params)
}

export function finalizeWalkList(params: {
  limit: number
  folderLimit: number
  deltas: WalkDelta[]
  truncated: boolean
  nested: NestedRepoResult[]
}): Promise<FileList> {
  return nativeTask<FileList>('fileList.finalizeWalk', params)
}

export function listFolderNative(params: {
  top: string
  real: string
  relative: string
  limit: number
  platform: Platform
}): Promise<ListFolderResponse> {
  return nativeTask<ListFolderResponse>('fileList.listFolder', params)
}
