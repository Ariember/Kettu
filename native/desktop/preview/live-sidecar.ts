// Only the local desktop pipe accepts this header. Nothing in it grants a new
// project, session, or permission. The live catalog and request parser do that.
import type { MergeMethod } from '@shared/git'
import type { LiveRequest } from './live-protocol'
import { parseLiveRequest } from './live-protocol'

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

export interface Resume {
  git?: GitResume
  projects: [string, string][]
  sessions: [string, string][]
  rows: Record<string, Extract<LiveRequest, { op: 'open' | 'checkagent' }>>
  visible: boolean
}

export function parseResume(line: string): Resume {
  const value = JSON.parse(line) as Resume
  const seen = new Set<string>()
  for (const pairs of [value.projects, value.sessions]) {
    if (!Array.isArray(pairs)) throw new Error('Invalid desktop directory')
    for (const pair of pairs) {
      if (
        !Array.isArray(pair) ||
        pair.length !== 2 ||
        typeof pair[0] !== 'string' ||
        typeof pair[1] !== 'string' ||
        !/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(pair[1]) ||
        seen.has(pair[1])
      )
        throw new Error('Invalid desktop handle')
      seen.add(pair[1])
    }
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
  return value
}
