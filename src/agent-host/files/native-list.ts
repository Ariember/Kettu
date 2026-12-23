// Extended native host-kernel bridge for file tree enumeration with `partialFolders` and
// `rootTruncated` propagation across nested git repositories and bounded walks (`fileList.*`).

import type { FileList, FolderList } from '@shared/files'
import type { Platform } from '@shared/platform'
import { nativeTask } from '../native-kernel'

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
      partialFolders?: string[]
      rootTruncated?: boolean
    }
  | {
      kind: 'ready'
      paths: string[]
      emptyCandidates: string[]
      ignored: string[]
      ignoredFolders: string[]
      partialFolders?: string[]
      rootTruncated?: boolean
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
  rootTruncated?: boolean
}

export interface InternalFileList {
  list: FileList
  rootTruncated: boolean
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
  walkRootTruncated?: boolean
}

export interface WalkDelta {
  dirGroups: [string, string[]][]
  folders: string[]
  externalSymlinks: string[]
  partialFolders?: string[]
}

export interface ResolvedNestedSummary {
  pathCount: number
  truncated: boolean
}

export type WalkStepResponse =
  | { kind: 'rootError'; error: NativeFsError }
  | { kind: 'done'; list: FileList; rootTruncated?: boolean }
  | {
      kind: 'nested'
      cursor: WalkCursor
      nestedRepos: string[]
      subLimit: number
      delta: WalkDelta
    }
  | { kind: 'finished'; delta: WalkDelta; truncated: boolean; walkRootTruncated?: boolean }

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

export async function finalizeGitList(params: {
  limit: number
  folderLimit: number
  ownGroups: string[][]
  ownEmptyFolders: string[]
  ownIgnoredTagged: string[]
  ownIgnoredOverLimit: boolean
  nested: NestedRepoResult[]
}): Promise<InternalFileList> {
  const raw = await nativeTask<InternalFileList | FileList>('fileList.finalizeGit', {
    ...params,
    includeRootTruncated: true,
  })
  return 'list' in raw ? raw : { list: raw, rootTruncated: false }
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

export async function finalizeWalkList(params: {
  limit: number
  folderLimit: number
  deltas: WalkDelta[]
  truncated: boolean
  walkRootTruncated: boolean
  nested: NestedRepoResult[]
}): Promise<InternalFileList> {
  const raw = await nativeTask<InternalFileList | FileList>('fileList.finalizeWalk', {
    ...params,
    includeRootTruncated: true,
  })
  return 'list' in raw ? raw : { list: raw, rootTruncated: false }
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
