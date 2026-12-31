// Only the local desktop pipe accepts this header. Nothing in it grants a new
// project, session, or permission. The live catalog and request parser do that.
import type { MergeMethod } from '@shared/git'
import type { LiveRequest } from './live-protocol'
import { parseLiveRequest } from './live-protocol'
import { validateSearchArchives } from './live-admin-archives'
import { validateWorktreesResume } from './live-worktrees'
import { parseViewerResume, type ViewerResume } from './live-viewer-resume'

export type { ViewerResume }

import type { CommitContext } from '../../../src/agent-host/git/commit-context'
import type { PullRequestContext } from '../../../src/agent-host/git/pull-request-context'
import type { PullRequestExpected } from './live-git-pr'

export type NativeGitDraft = { token: number; root: string } & (
  | { action: 'commitMessage'; paths: string[]; context: CommitContext }
  | { action: 'prDraft'; base: string; context: PullRequestContext }
)

export interface GitRepoResume {
  kind?: string
  branch?: string | null
  oid?: string | null
  operation?: string | null
  files?: Array<{
    path: string
    status: string
    oldPath: string | null
    insertions?: number | null
    deletions?: number | null
  }> | null
  branches?: string[]
  remotes?: string[]
  stashes?: [string, string][]
  revision?: string
  graphOids?: string[]
  createPr?: { expected: PullRequestExpected; bases: string[]; token: string }
  openPr?: { url: string; merge?: { headOid: string; base: string; methods: MergeMethod[] } }
}

export interface GitResume {
  workspace?: { id: number; project: string }
  draft?: NativeGitDraft
  view?: GitRepoResume & {
    id: number
    project: string
    version: number
    handles?: [string, string][]
    active?: GitRepoResume & { handle: string; root: string }
  }
}

export type ArchivedHandles = Record<string, [number, string]>

export interface ArchiveResume {
  archivedSessions?: ArchivedHandles
  archivedProjects?: ArchivedHandles
  cursors?: string[]
}

export interface Resume {
  archives?: ArchiveResume
  searchArchives?: unknown
  nativeThemeIcons?: string[]
  git?: GitResume
  worktrees?: unknown
  sshRevision?: number
  viewer?: ViewerResume
  projects: [string, string][]
  sessions: [string, string][]
  rows: Record<string, Extract<LiveRequest, { op: 'open' | 'checkagent' }>>
  visible: boolean
}

export function parseResume(line: string): Resume {
  const value = JSON.parse(line) as Resume
  const seen = new Set<string>()
  const validHandle = (handle: unknown): handle is string =>
    typeof handle === 'string' &&
    /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(handle) &&
    !seen.has(handle)
  const catalogs = [value.projects, value.sessions]
  const active = new Set<string>()
  for (const pairs of catalogs) {
    active.clear()
    if (!Array.isArray(pairs)) throw new Error('Invalid desktop directory')
    for (const pair of pairs) {
      if (
        !Array.isArray(pair) ||
        pair.length !== 2 ||
        typeof pair[0] !== 'string' ||
        active.has(pair[0]) ||
        !validHandle(pair[1])
      )
        throw new Error('Invalid desktop handle')
      active.add(pair[0])
      seen.add(pair[1])
    }
  }
  if (
    value.sshRevision !== undefined &&
    (!Number.isSafeInteger(value.sshRevision) || value.sshRevision < 1)
  )
    throw new Error('Invalid desktop SSH revision')
  if (value.worktrees !== undefined) validateWorktreesResume(value.worktrees)
  if (value.searchArchives !== undefined) validateSearchArchives(value.searchArchives)
  if (
    value.nativeThemeIcons !== undefined &&
    (!Array.isArray(value.nativeThemeIcons) ||
      value.nativeThemeIcons.length > 4096 ||
      value.nativeThemeIcons.some(
        (name) => typeof name !== 'string' || !/^[A-Za-z0-9]{1,96}$/.test(name),
      ))
  )
    throw new Error('Invalid desktop theme icons')
  const archives = value.archives
  if (archives !== undefined) {
    if (!archives || Array.isArray(archives) || typeof archives !== 'object')
      throw new Error('Invalid desktop archives')
    const archived = [archives.archivedProjects, archives.archivedSessions]
    for (const [i, records] of archived.entries()) {
      if (records === undefined) continue
      if (!records || Array.isArray(records) || typeof records !== 'object')
        throw new Error('Invalid desktop archives')
      const current = new Map(catalogs[i])
      for (const [key, pair] of Object.entries(records)) {
        if (
          !key ||
          current.has(key) ||
          !Array.isArray(pair) ||
          pair.length !== 2 ||
          !Number.isSafeInteger(pair[0]) ||
          pair[0] < 0 ||
          !validHandle(pair[1])
        )
          throw new Error('Invalid archived handle')
        seen.add(pair[1])
      }
    }
    if (
      archives.cursors !== undefined &&
      (!Array.isArray(archives.cursors) ||
        archives.cursors.some((cursor) => typeof cursor !== 'string' || !/^\d+:.+$/u.test(cursor)))
    )
      throw new Error('Invalid archive cursor')
  }
  if (typeof value.visible !== 'boolean' || !value.rows || typeof value.rows !== 'object')
    throw new Error('Invalid desktop state')
  for (const [key, row] of Object.entries(value.rows)) {
    const req = parseLiveRequest(JSON.stringify({ ...row, v: 1 }))
    if (
      String(req.id) !== key ||
      (req.op !== 'open' && req.op !== 'checkagent') ||
      (req.op === 'checkagent' && (req.preview || req.accept !== undefined))
    )
      throw new Error('Invalid desktop row')
    value.rows[key] = req
  }
  if (value.viewer !== undefined) {
    const viewer = parseViewerResume(value.viewer)
    const row = value.rows[String(viewer.id)]
    const boundSession = row?.op === 'open' ? row.session : null
    if (viewer.session !== boundSession) throw new Error('Invalid desktop viewer')
    value.viewer = viewer
  }
  return value
}
