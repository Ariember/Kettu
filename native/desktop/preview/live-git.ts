import type { HostEvent } from '@shared/agent-host'
import { branchProblem, branchTemplateProblem } from '@shared/branch-name'
import { diffLinesMyers, type DiffLineOp } from '@shared/diff-hunks'
import { nativeTask } from '../../../src/agent-host/native-kernel'
import {
  DEFAULT_BRANCH_TEMPLATE,
  GIT_GRAPH_DEFAULT_LIMIT,
  GIT_GRAPH_MAX_LIMIT,
  GIT_GRAPH_MAX_SKIP,
  isValidStashOid,
  isValidStashRef,
  isValidTagName,
  MAX_STASH_ENTRIES,
  MAX_STASH_MESSAGE_LENGTH,
  type BranchGraphPage,
  type ChangedFile,
  type FileDiff,
  type GitStatus,
  type StashEntry,
} from '@shared/git'
import { redactLogText as redact } from '@shared/log/process-log'
import {
  buildPrNoneView,
  clearPrViewState,
  collectBaseChoices,
  createPrViewState,
  isValidCreatedPullRequest,
  loginCommandFor,
  pullRequestForPane,
  recordUsedPrToken,
  resolveToolState,
  validateCreatePrRequest,
  verifyFreshCreatePrStatus,
  type PrViewState,
} from './live-git-pr'
import {
  createRepoScope,
  isSubrepoStillAuthorized,
  isValidRepoHandle,
  projectRepositoriesForPane,
  sameRepoPath,
  subrepoStatusForPane,
  type RepoScope,
} from './live-git-repositories'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'
import { workingPath } from './working'

const watcher = 'gpui-git'
const subrepoWatcher = 'gpui-git-subrepo'
const workspaceWatcher = 'gpui-composer'
const MAX_PATHS = 1_000
// Leave room for UTF-8, escaped fields and the commit message in a 2 MiB pipe request.
const LIST_BUDGET = 512 * 1024
const MAX_PREVIEW_LINES = 200
const MAX_PREVIEW_CHARS = 200_000
const MAX_GRAPH_OIDS = 5_000
const OID_RE = /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i

function requireValid(ok: unknown): asserts ok {
  if (!ok) throw new PreviewError('invalid_request')
}

function fields(data: Record<string, unknown>, ...names: string[]): void {
  const keys = ['project', 'action', ...names]
  requireValid(
    Object.keys(data).length === keys.length && keys.every((k) => Object.hasOwn(data, k)),
  )
}

// File and revision arguments are capabilities from the last view of this project.
// In particular, the client cannot ask fileDiff to read an arbitrary tracked file.
function validPath(value: unknown): value is string {
  return workingPath(value) && !value.includes('\\') && !value.startsWith(':')
}

function normalizeFsPath(value: string): string {
  const slashes = value.replaceAll('\\', '/')
  if (/^[A-Za-z]:\/+$/.test(slashes)) return `${slashes[0]}:/`
  if (/^\/+$/.test(slashes)) return '/'
  return slashes.replace(/\/+$/, '')
}

function workspacePrefixForPane(repoRoot: string, project: string): string | null {
  const root = normalizeFsPath(repoRoot)
  const dir = normalizeFsPath(project)
  if (!root || !dir) return null
  const isWindows = /^[A-Za-z]:\//.test(root) || /^[A-Za-z]:\//.test(dir)
  const eq = (a: string, b: string) => (isWindows ? a.toLowerCase() === b.toLowerCase() : a === b)
  if (eq(root, dir)) return null
  const base = root.endsWith('/') ? root : `${root}/`
  if (dir.length <= base.length || !eq(dir.slice(0, base.length), base)) return null
  const rel = dir.slice(base.length)
  return validPath(rel) ? rel : null
}

function filesForPane(changes: ChangedFile[]) {
  const files: ChangedFile[] = []
  let budget = LIST_BUDGET
  for (const { path, oldPath, status, insertions, deletions } of changes) {
    if (!validPath(path) || (oldPath !== null && !validPath(oldPath))) continue
    budget -= path.length + (oldPath?.length ?? 0) + 100
    if (budget < 0) break
    files.push({ path, oldPath, status, insertions, deletions })
  }
  return { files, omitted: changes.length - files.length }
}

interface View {
  id: number
  project: string
  version: number
  status: GitStatus
  files: ChangedFile[]
  branches: Set<string>
  graphOids: Set<string>
  stashes: Map<string, string>
  pr: PrViewState
  revision?: { oid: string; files: ChangedFile[] }
}

function canWrite(status: GitStatus): boolean {
  return !!status.repo && !status.stale && !status.operation && status.changes.conflicted === 0
}

function hasStashableChanges(status: GitStatus, includeUntracked: boolean): boolean {
  const tracked = (status.changes.staged ?? 0) + (status.changes.unstaged ?? 0)
  const untracked = status.changes.untracked ?? 0
  return tracked > 0 || (includeUntracked && untracked > 0)
}

function fetchTarget(status: GitStatus): string | null {
  if (status.remote && typeof status.remote.name === 'string' && status.remote.name) {
    return status.remote.name
  }
  if (status.push?.kind === 'remote' && status.push.remote) {
    return status.push.remote
  }
  if (status.upstream?.name) {
    const slash = status.upstream.name.indexOf('/')
    if (slash > 0) return status.upstream.name.slice(0, slash)
  }
  return null
}

function remoteForPane(status: GitStatus) {
  const remote = status.remote
  if (!remote || typeof remote.name !== 'string' || !remote.name) return null
  const provider = remote.github ? 'github' : remote.gitlab ? 'gitlab' : null
  return { name: redact(remote.name), provider }
}

function pushForPane(status: GitStatus) {
  const push = status.push
  if (!push) return null
  switch (push.kind) {
    case 'remote': {
      const remote = redact(push.remote)
      const branch = redact(push.branch)
      const allowed =
        remote === push.remote && branch === push.branch && remote.length > 0 && branch.length > 0
      return {
        kind: 'remote' as const,
        remote,
        branch,
        setUpstream: Boolean(push.setUpstream),
        allowed,
      }
    }
    case 'otherName':
      return { kind: 'otherName' as const, upstream: redact(push.upstream) }
    case 'noRemote':
    case 'unknownRemote':
    case 'localUpstream':
      return { kind: push.kind }
  }
}

function graphForPane(page: BranchGraphPage, graphOids: Set<string>) {
  const commits = []
  let budget = LIST_BUDGET
  for (const commit of page.commits) {
    if (!OID_RE.test(commit.oid)) continue
    const subject = redact(commit.subject)
    const author = redact(commit.authorName)
    const refs = []
    for (const ref of commit.refs.slice(0, 8)) {
      if (
        ref.kind !== 'head' &&
        ref.kind !== 'local' &&
        ref.kind !== 'remote' &&
        ref.kind !== 'tag'
      ) {
        continue
      }
      refs.push({ name: redact(ref.name), kind: ref.kind, current: Boolean(ref.current) })
    }
    const parents = commit.parents.filter((oid) => OID_RE.test(oid))
    budget -= subject.length + author.length + parents.length * 44 + refs.length * 48 + 128
    if (budget < 0) break
    if (graphOids.size < MAX_GRAPH_OIDS) graphOids.add(commit.oid)
    commits.push({
      oid: commit.oid,
      shortOid: commit.shortOid || commit.oid.slice(0, 7),
      parents,
      subject,
      author,
      authoredAt: typeof commit.authoredAt === 'number' ? commit.authoredAt : 0,
      refs,
    })
  }
  return {
    commits,
    headOid: page.headOid,
    currentBranch: page.currentBranch === null ? null : redact(page.currentBranch),
    detached: Boolean(page.detached),
    hasMore: Boolean(page.hasMore),
    nextSkip: page.nextSkip,
    omitted: page.commits.length - commits.length,
  }
}

function stashesForPane(entries: StashEntry[], allowed: Map<string, string>) {
  allowed.clear()
  const list = []
  let budget = LIST_BUDGET
  const capped = entries.slice(0, MAX_STASH_ENTRIES)
  for (const entry of capped) {
    if (!isValidStashRef(entry.ref) || !isValidStashOid(entry.oid)) continue
    const message = redact(entry.message)
    const branch = entry.branch === null ? null : redact(entry.branch)
    budget -= message.length + (branch?.length ?? 0) + 128
    if (budget < 0) break
    allowed.set(entry.ref, entry.oid)
    list.push({
      index: entry.index,
      ref: entry.ref,
      oid: entry.oid,
      branch,
      message,
      createdAt: typeof entry.createdAt === 'number' ? entry.createdAt : 0,
    })
  }
  return { entries: list, omitted: entries.length - list.length }
}

function uncommittedCount(status: GitStatus): number {
  const c = status.changes
  return (c.staged ?? 0) + (c.unstaged ?? 0) + (c.untracked ?? 0) + (c.conflicted ?? 0)
}

function switchFailureKind(error: unknown): 'busy' | 'localChanges' | 'exists' | 'failed' {
  if (error instanceof PreviewError && error.code === 'session_busy') return 'busy'
  const message = error instanceof Error ? error.message : ''
  if (/already running|another git/i.test(message)) return 'busy'
  if (
    /your local changes to the following files would be overwritten|would be overwritten by checkout|untracked working tree files would be overwritten|please commit your changes or stash them|cannot switch branch|overwrite untracked/i.test(
      message,
    )
  ) {
    return 'localChanges'
  }
  if (/already exists/i.test(message)) return 'exists'
  return 'failed'
}

// Diff before crossing the pipe. Mask whole sides first, including multi-line keys,
// so that neither raw file contents nor fragments of a redacted key reach GPUI.
async function preview(diff: FileDiff, file: ChangedFile) {
  if (diff.binary) return { kind: 'binary' }
  if (diff.tooLarge) return { kind: 'large' }
  const { oldText, newText } = diff
  if (oldText === newText && file.status === 'renamed') return { kind: 'renamed' }
  if (oldText === null && newText === '') return { kind: 'emptyAdded' }
  if (oldText === '' && newText === null) return { kind: 'emptyDeleted' }
  if (oldText === newText) return { kind: 'same' }
  if ((oldText?.length ?? 0) + (newText?.length ?? 0) > MAX_PREVIEW_CHARS) return { kind: 'large' }

  const before = redact(oldText ?? '')
  const after = redact(newText ?? '')
  const masked = before !== (oldText ?? '') || after !== (newText ?? '')
  if (before === after) return { kind: 'masked' }
  const lines = (s: string) => (s ? s.split(/(?<=\n)/) : [])
  const old = lines(before)
  const next = lines(after)
  // New and deleted files need no edit-distance search.
  const ops =
    !old.length || !next.length
      ? (old.length ? old : next).slice(0, MAX_PREVIEW_LINES + 1).map((line) => ({
          type: old.length ? ('delete' as const) : ('insert' as const),
          line,
        }))
      : await (nativeTask<DiffLineOp[] | null>('diff.lines', { oldLines: old, newLines: next }) ??
          diffLinesMyers(old, next))
  if (!ops) return { kind: 'large' }

  const rows: [number | null, number | null, string][] = []
  let left = 0
  let right = 0
  let lastChange = -4
  let remaining = 64 * 1024
  let truncated = false
  for (let i = 0; i < ops.length; ++i) {
    const op = ops[i]!
    const a = op.type === 'insert' ? null : ++left
    const b = op.type === 'delete' ? null : ++right
    if (op.type !== 'equal') lastChange = i
    else if (i - lastChange > 3 && !ops.slice(i + 1, i + 4).some((next) => next.type !== 'equal'))
      continue
    if (op.line.length > 8192) return { kind: 'large' }
    remaining -= op.line.length
    if (rows.length >= MAX_PREVIEW_LINES || remaining < 0) {
      truncated = true
      break
    }
    rows.push([a, b, op.line.replace(/\r?\n$/, '')])
    if (!op.line.endsWith('\n') && op.type !== 'equal') {
      if (rows.length < MAX_PREVIEW_LINES) rows.push([null, null, ''])
      else truncated = true
    }
  }
  return { kind: 'text', rows, truncated, masked }
}

export class GitService {
  private view?: View
  private repoScope?: RepoScope
  private watching?: string
  private subrepoWatching?: string
  private workspaceWatching?: { id: number; project: string }
  private usedPrTokens = new Set<string>()
  private writing = false
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    try {
      requireValid(!this.closed && Number.isInteger(token) && token > 0 && token <= 0xffff_ffff)
      requireValid(typeof data === 'object' && data !== null && !Array.isArray(data))
      const req = data as Record<string, unknown>
      if (req.action === 'workspace') {
        fields(req)
        return await this.workspaceStatus(id, this.ctx.project(req.project))
      }
      if (req.action === 'workspaceBranches') {
        fields(req)
        return await this.workspaceBranches(this.ctx.project(req.project))
      }
      if (req.action === 'workspaceSwitch') {
        fields(req, 'branch', 'create')
        return await this.workspaceSwitch(this.ctx.project(req.project), req.branch, req.create)
      }
      if (req.action === 'workspaceTemplate') {
        fields(req, 'branchTemplate')
        return await this.workspaceTemplate(this.ctx.project(req.project), req.branchTemplate)
      }
      const project = this.ctx.workspace(id, req.project)
      if (req.action === 'status') {
        fields(req)
        return await this.status(id, token, project)
      }
      if (req.action === 'repositories') {
        fields(req, 'version')
        const scope = this.repoScope
        requireValid(
          scope && scope.id === id && scope.workspace === project && scope.version === req.version,
        )
        return await this.repositories(scope)
      }
      if (req.action === 'subrepoStatus') {
        fields(req, 'version', 'handle')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoStatus(scope, req.handle)
      }
      if (req.action === 'subrepoDetails') {
        fields(req, 'version', 'handle', 'oid')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoDetails(scope, req.handle, req.oid)
      }
      if (req.action === 'subrepoDiff') {
        fields(req, 'version', 'handle', 'path', 'oid')
        const scope = this.repoScope
        requireValid(
          scope &&
            scope.id === id &&
            scope.workspace === project &&
            scope.version === req.version &&
            isValidRepoHandle(req.handle),
        )
        return await this.subrepoDiff(scope, req.handle, req.path, req.oid)
      }
      const view = this.view
      requireValid(
        view && view.id === id && view.project === project && view.version === req.version,
      )
      switch (req.action) {
        case 'branches': {
          fields(req, 'version')
          const data = await this.ctx.port.request('git.branches', { projectPath: project })
          const branches = []
          let budget = LIST_BUDGET
          view.branches.clear()
          for (const { name, current, worktree } of data.branches) {
            budget -= name.length + 64
            if (budget < 0) break
            const safe = redact(name)
            const selectable = !current && !worktree && isValidTagName(name) && safe === name
            if (selectable) view.branches.add(name)
            branches.push({ name: safe, current, remote: false, selectable })
          }
          for (const { name } of data.remoteBranches) {
            budget -= name.length + 64
            if (budget < 0) break
            branches.push({ name: redact(name), current: false, remote: true, selectable: false })
          }
          return {
            branches,
            omitted: data.branches.length + data.remoteBranches.length - branches.length,
          }
        }
        case 'details': {
          fields(req, 'version', 'oid')
          const oid = req.oid
          requireValid(
            typeof oid === 'string' &&
              OID_RE.test(oid) &&
              (view.status.commits.some((c) => c.oid === oid) || view.graphOids.has(oid)),
          )
          const details = await this.ctx.port.request('git.commit', { projectPath: project, oid })
          requireValid(details.oid === oid)
          const list = filesForPane(details.files)
          view.revision = { oid, files: list.files }
          return {
            ...list,
            oid: details.oid,
            author: redact(details.authorName),
            subject: redact(details.subject),
            body: typeof details.body === 'string' ? redact(details.body) : '',
            authoredAt: typeof details.authoredAt === 'number' ? details.authoredAt : null,
          }
        }
        case 'graph': {
          fields(req, 'version', 'limit', 'skip')
          const limit = req.limit === null ? GIT_GRAPH_DEFAULT_LIMIT : req.limit
          const skip = req.skip === null ? 0 : req.skip
          requireValid(
            typeof limit === 'number' &&
              Number.isInteger(limit) &&
              limit >= 1 &&
              limit <= GIT_GRAPH_MAX_LIMIT &&
              typeof skip === 'number' &&
              Number.isInteger(skip) &&
              skip >= 0 &&
              skip <= GIT_GRAPH_MAX_SKIP,
          )
          const page = await this.ctx.port.request('git.graph', {
            projectPath: project,
            limit,
            skip,
          })
          return graphForPane(page, view.graphOids)
        }
        case 'stashes': {
          fields(req, 'version')
          const entries = await this.ctx.port.request('git.stashes', { projectPath: project })
          return stashesForPane(entries, view.stashes)
        }
        case 'pr': {
          fields(req, 'version')
          clearPrViewState(view.pr)
          const remote = view.status.remote
          const provider = remote?.github ? 'github' : remote?.gitlab ? 'gitlab' : null
          if (!provider) return { kind: 'unsupported' }
          const tools = await this.ctx.port.request('git.tools', undefined)
          const toolState = resolveToolState(tools, view.status)
          if (toolState !== 'ready') {
            return {
              kind: 'toolUnavailable',
              provider,
              state: toolState,
              loginCommand: loginCommandFor(view.status),
            }
          }
          const pr = await this.ctx.port.request('git.currentPullRequest', {
            projectPath: project,
          })
          if (pr) return pullRequestForPane(pr, view.status)
          if (provider === 'gitlab') {
            return buildPrNoneView(view.status, null, view.pr)
          }
          const branchList = await this.ctx.port.request('git.branches', { projectPath: project })
          return buildPrNoneView(view.status, branchList, view.pr)
        }
        case 'createPr': {
          fields(
            req,
            'version',
            'confirmed',
            'confirmToken',
            'title',
            'body',
            'base',
            'draft',
            'expected',
          )
          const validated = validateCreatePrRequest(req, view.status, view.pr, this.usedPrTokens)
          // Single-use confirmation token: consume before any async preflight or write.
          clearPrViewState(view.pr)
          recordUsedPrToken(this.usedPrTokens, validated.confirmToken)
          return await this.createPr(view, validated)
        }
        case 'diff': {
          fields(req, 'version', 'path', 'oid')
          const { path, oid } = req
          requireValid(validPath(path))
          requireValid(oid === null || (typeof oid === 'string' && view.revision?.oid === oid))
          const file = (oid === null ? view.files : view.revision?.files)?.find(
            (f) => f.path === path,
          )
          requireValid(file)
          const diff = await this.ctx.port.request('git.fileDiff', {
            projectPath: project,
            path,
            oldPath: file.oldPath,
            ref: oid,
          })
          requireValid(diff.path === path)
          return await preview(diff, file)
        }
        case 'commit': {
          fields(req, 'version', 'confirmed', 'message', 'paths')
          const { message, paths } = req
          requireValid(
            req.confirmed === true &&
              typeof message === 'string' &&
              message.trim() &&
              message.length <= 65_536 &&
              !/[\0\ud800-\udfff]/u.test(message) &&
              redact(message) === message,
          )
          requireValid(Array.isArray(paths) && paths.length > 0 && paths.length <= MAX_PATHS)
          const allowed = new Set(
            view.files.filter((f) => f.status !== 'conflicted').map((f) => f.path),
          )
          requireValid(
            new Set(paths).size === paths.length &&
              paths.every((p) => validPath(p) && allowed.has(p)),
          )
          const selected = [...paths] as string[]
          return await this.write(view, selected, () =>
            this.ctx.port.request('git.commitChanges', {
              projectPath: project,
              message: message.trim(),
              paths: selected,
            }),
          )
        }
        case 'switch': {
          fields(req, 'version', 'confirmed', 'branch')
          const branch = req.branch
          requireValid(
            req.confirmed === true && typeof branch === 'string' && view.branches.has(branch),
          )
          return await this.write(view, null, () =>
            this.ctx.port.request('git.switchBranch', {
              projectPath: project,
              branch,
              create: false,
            }),
          )
        }
        case 'stashPush': {
          fields(req, 'version', 'confirmed', 'message', 'includeUntracked')
          const { message, includeUntracked } = req
          requireValid(
            req.confirmed === true &&
              typeof includeUntracked === 'boolean' &&
              (message === null ||
                (typeof message === 'string' &&
                  message.length <= MAX_STASH_MESSAGE_LENGTH &&
                  !/[\0\r\n\ud800-\udfff]/u.test(message) &&
                  redact(message) === message)),
          )
          if (
            view.status.head.oid === null ||
            !hasStashableChanges(view.status, includeUntracked)
          ) {
            throw new PreviewError('operation_restricted')
          }
          const trimmed = typeof message === 'string' ? message.trim() : ''
          return await this.write(
            view,
            null,
            () =>
              this.ctx.port.request('git.stashPush', {
                projectPath: project,
                ...(trimmed ? { message: trimmed } : {}),
                includeUntracked,
              }),
            {
              verifyFresh: (fresh) =>
                fresh.head.oid !== null && hasStashableChanges(fresh, includeUntracked),
            },
          )
        }
        case 'stashApply': {
          fields(req, 'version', 'confirmed', 'ref', 'oid')
          const { ref, oid } = req
          requireValid(
            req.confirmed === true &&
              typeof ref === 'string' &&
              isValidStashRef(ref) &&
              typeof oid === 'string' &&
              isValidStashOid(oid) &&
              view.stashes.get(ref) === oid,
          )
          return await this.write(
            view,
            null,
            () =>
              this.ctx.port.request('git.stashApply', {
                projectPath: project,
                ref,
                oid,
              }),
            {
              verifyFresh: async () => {
                const latest = await this.ctx.port.request('git.stashes', {
                  projectPath: project,
                })
                return latest.some((entry) => entry.ref === ref && entry.oid === oid)
              },
            },
          )
        }
        case 'fetch': {
          fields(req, 'version', 'confirmed', 'remote')
          const remote = req.remote
          const expected = fetchTarget(view.status)
          requireValid(req.confirmed === true && typeof remote === 'string' && remote.length > 0)
          if (!expected || redact(expected) !== remote) {
            throw new PreviewError('operation_restricted')
          }
          return await this.write(
            view,
            null,
            () => this.ctx.port.request('git.fetch', { projectPath: project }),
            {
              allowBlocked: true,
              verifyFresh: (fresh) => fetchTarget(fresh) === expected,
            },
          )
        }
        case 'pull': {
          fields(req, 'version', 'confirmed', 'upstream')
          const upstream = req.upstream
          requireValid(
            req.confirmed === true && typeof upstream === 'string' && upstream.length > 0,
          )
          const currentUpstream = view.status.upstream
          if (
            view.status.head.detached ||
            view.status.head.branch === null ||
            view.status.head.oid === null ||
            !currentUpstream ||
            currentUpstream.name !== upstream ||
            redact(upstream) !== upstream ||
            (currentUpstream.ahead > 0 && currentUpstream.behind > 0)
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.write(
            view,
            null,
            () => this.ctx.port.request('git.pull', { projectPath: project }),
            {
              verifyFresh: (fresh) =>
                !fresh.head.detached &&
                fresh.head.branch !== null &&
                fresh.head.oid !== null &&
                fresh.upstream?.name === upstream &&
                !(fresh.upstream.ahead > 0 && fresh.upstream.behind > 0),
            },
          )
        }
        case 'push': {
          fields(req, 'version', 'confirmed', 'remote', 'branch')
          const { remote, branch } = req
          requireValid(
            req.confirmed === true &&
              typeof remote === 'string' &&
              remote.length > 0 &&
              typeof branch === 'string' &&
              branch.length > 0,
          )
          const target = view.status.push
          const upstream = view.status.upstream
          if (
            view.status.head.detached ||
            view.status.head.branch === null ||
            view.status.head.oid === null ||
            target?.kind !== 'remote' ||
            target.remote !== remote ||
            target.branch !== branch ||
            redact(remote) !== remote ||
            redact(branch) !== branch ||
            (upstream && upstream.name === `${remote}/${branch}` && upstream.behind > 0)
          ) {
            throw new PreviewError('operation_restricted')
          }
          return await this.write(
            view,
            null,
            () =>
              this.ctx.port.request('git.push', {
                projectPath: project,
                remote,
                branch,
              }),
            {
              verifyFresh: (fresh) =>
                !fresh.head.detached &&
                fresh.head.branch !== null &&
                fresh.head.oid !== null &&
                fresh.push?.kind === 'remote' &&
                fresh.push.remote === remote &&
                fresh.push.branch === branch &&
                !(
                  fresh.upstream &&
                  fresh.upstream.name === `${remote}/${branch}` &&
                  fresh.upstream.behind > 0
                ),
            },
          )
        }
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async status(id: number, version: number, project: string) {
    this.view = undefined
    this.repoScope = undefined
    if (this.subrepoWatching) await this.unwatchSubrepo()
    if (this.watching && this.watching !== project) await this.unwatch()
    requireValid(!this.closed)
    this.watching = project
    const status = await this.ctx.port.request('git.status', { projectPath: project, watcher })
    if (status.stale) return { kind: 'stale' }
    if (!status.repo) {
      let currentWorkspace: string
      try {
        currentWorkspace = this.ctx.workspace(id, project)
      } catch {
        return { kind: 'stale' }
      }
      if (this.closed || currentWorkspace !== project) return { kind: 'stale' }
      this.repoScope = createRepoScope(id, project, version, false, null)
      return { kind: 'empty' }
    }
    // The host may announce a second edit while it is reading the file list.
    // Publish the version first so that the event can retire this in-flight response.
    const view: View = {
      id,
      project,
      version,
      status,
      files: [],
      branches: new Set(),
      graphOids: new Set(),
      stashes: new Map(),
      pr: createPrViewState(),
    }
    const scope = createRepoScope(id, project, version, true, status.repo.root)
    this.view = view
    this.repoScope = scope
    let list: ReturnType<typeof filesForPane>
    try {
      list = filesForPane(await this.ctx.port.request('git.changes', { projectPath: project }))
    } catch (error) {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      throw error
    }
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(id, project)
    } catch {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      return { kind: 'stale' }
    }
    if (this.view !== view || this.repoScope !== scope || currentWorkspace !== project) {
      if (this.view === view) this.view = undefined
      if (this.repoScope === scope) this.repoScope = undefined
      return { kind: 'stale' }
    }
    view.files = list.files
    const { head, operation, upstream, changes, commits } = status
    return {
      kind: 'repo',
      workspacePrefix: workspacePrefixForPane(status.repo.root, project),
      branch: head.branch === null ? null : redact(head.branch),
      oid: head.oid,
      detached: head.detached,
      upstream: upstream && {
        name: redact(upstream.name),
        ahead: upstream.ahead,
        behind: upstream.behind,
      },
      remote: remoteForPane(status),
      push: pushForPane(status),
      lastFetchedAt: typeof status.lastFetchedAt === 'number' ? status.lastFetchedAt : null,
      operation: operation?.kind ?? null,
      conflicts: changes.conflicted,
      tracked: (changes.staged ?? 0) + (changes.unstaged ?? 0),
      untracked: changes.untracked ?? 0,
      insertions: changes.insertions,
      deletions: changes.deletions,
      commits: commits.map(({ subject, oid, pushed }) => ({
        subject: redact(subject),
        oid,
        pushed,
      })),
      ...list,
    }
  }

  private async repositories(scope: RepoScope) {
    const summaries = await this.ctx.port.request('git.repositories', {
      projectPath: scope.workspace,
    })
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (this.closed || this.repoScope !== scope || currentWorkspace !== scope.workspace) {
      throw new PreviewError('operation_restricted')
    }
    const payload = projectRepositoriesForPane(scope, summaries, this.ctx.projectDirectory)
    if (!scope.activeSubrepo && this.subrepoWatching) {
      await this.unwatchSubrepo()
    }
    return payload
  }

  private async subrepoStatus(scope: RepoScope, handle: string) {
    const entry = scope.handles.get(handle)
    requireValid(entry)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    scope.activeSubrepo = undefined
    if (this.subrepoWatching && !sameRepoPath(this.subrepoWatching, entry.root)) {
      await this.unwatchSubrepo()
    }
    requireValid(!this.closed && this.repoScope === scope)
    this.subrepoWatching = entry.root
    const status = await this.ctx.port.request('git.status', {
      projectPath: entry.root,
      watcher: subrepoWatcher,
    })
    if (status.stale) return { kind: 'stale' }
    if (!status.repo) return { kind: 'empty' }
    if (!sameRepoPath(status.repo.root, entry.root)) {
      throw new PreviewError('operation_restricted')
    }
    const active = {
      handle,
      root: entry.root,
      name: entry.name,
      location: entry.location,
      status,
      files: [] as ChangedFile[],
    }
    scope.activeSubrepo = active
    let list: ReturnType<typeof filesForPane>
    try {
      list = filesForPane(await this.ctx.port.request('git.changes', { projectPath: entry.root }))
    } catch (error) {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      throw error
    }
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      return { kind: 'stale' }
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      scope.handles.get(handle)?.root !== entry.root ||
      currentWorkspace !== scope.workspace ||
      !isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)
    ) {
      if (scope.activeSubrepo === active) scope.activeSubrepo = undefined
      return { kind: 'stale' }
    }
    active.files = list.files
    return subrepoStatusForPane(entry, status, list)
  }

  private async subrepoDetails(scope: RepoScope, handle: string, oid: unknown) {
    const active = scope.activeSubrepo
    const entry = scope.handles.get(handle)
    requireValid(active && entry && active.handle === handle)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    requireValid(
      typeof oid === 'string' &&
        OID_RE.test(oid) &&
        active.status.commits.some((commit) => commit.oid === oid),
    )
    const details = await this.ctx.port.request('git.commit', {
      projectPath: active.root,
      oid,
    })
    requireValid(details.oid === oid)
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      currentWorkspace !== scope.workspace
    ) {
      throw new PreviewError('operation_restricted')
    }
    const list = filesForPane(details.files)
    active.revision = { oid, files: list.files }
    return {
      ...list,
      oid: details.oid,
      author: redact(details.authorName),
      subject: redact(details.subject),
      body: typeof details.body === 'string' ? redact(details.body) : '',
      authoredAt: typeof details.authoredAt === 'number' ? details.authoredAt : null,
    }
  }

  private async subrepoDiff(scope: RepoScope, handle: string, path: unknown, oid: unknown) {
    const active = scope.activeSubrepo
    const entry = scope.handles.get(handle)
    requireValid(active && entry && active.handle === handle)
    if (!isSubrepoStillAuthorized(scope.workspace, entry, this.ctx.projectDirectory)) {
      throw new PreviewError('operation_restricted')
    }
    requireValid(validPath(path))
    requireValid(oid === null || (typeof oid === 'string' && active.revision?.oid === oid))
    const file = (oid === null ? active.files : active.revision?.files)?.find(
      (item) => item.path === path,
    )
    requireValid(file)
    const diff = await this.ctx.port.request('git.fileDiff', {
      projectPath: active.root,
      path,
      oldPath: file.oldPath,
      ref: oid,
    })
    requireValid(diff.path === path)
    let currentWorkspace: string
    try {
      currentWorkspace = this.ctx.workspace(scope.id, scope.workspace)
    } catch {
      throw new PreviewError('operation_restricted')
    }
    if (
      this.closed ||
      this.repoScope !== scope ||
      scope.activeSubrepo !== active ||
      currentWorkspace !== scope.workspace
    ) {
      throw new PreviewError('operation_restricted')
    }
    return preview(diff, file)
  }

  private async write(
    view: View,
    paths: string[] | null,
    run: () => Promise<unknown>,
    options: {
      allowBlocked?: boolean
      verifyFresh?: (fresh: GitStatus) => boolean | Promise<boolean>
    } = {},
  ) {
    const canProceed = (status: GitStatus) =>
      options.allowBlocked ? !!status.repo && !status.stale : canWrite(status)
    if (this.writing || !canProceed(view.status)) throw new PreviewError('operation_restricted')
    this.writing = true
    try {
      const status = await this.ctx.port.request('git.status', {
        projectPath: view.project,
        watcher,
      })
      // The host also accepts the old name of a rename. Never let a path the
      // user reviewed silently select a different entry after a rename.
      if (paths) {
        const changes = await this.ctx.port.request('git.changes', { projectPath: view.project })
        const actual = new Map(changes.map((file) => [file.path, file]))
        const selected = new Set(paths)
        for (const file of view.files) {
          if (!selected.has(file.path)) continue
          const fresh = actual.get(file.path)
          if (
            !fresh ||
            fresh.status !== file.status ||
            fresh.oldPath !== file.oldPath ||
            fresh.insertions !== file.insertions ||
            fresh.deletions !== file.deletions
          )
            throw new PreviewError('operation_restricted')
        }
      }
      let currentWorkspace: string
      try {
        currentWorkspace = this.ctx.workspace(view.id, view.project)
      } catch {
        throw new PreviewError('operation_restricted')
      }
      if (
        this.closed ||
        this.view !== view ||
        !canProceed(status) ||
        currentWorkspace !== view.project ||
        status.repo?.root !== view.status.repo?.root ||
        status.head.oid !== view.status.head.oid ||
        status.head.branch !== view.status.head.branch
      )
        throw new PreviewError('operation_restricted')
      if (options.verifyFresh && !(await options.verifyFresh(status))) {
        throw new PreviewError('operation_restricted')
      }
      // Consume this confirmation before awaiting Git. Never return a GitOperation's log.
      this.view = undefined
      if (this.repoScope?.workspace === view.project) this.repoScope = undefined
      await run()
      return { kind: 'done' }
    } finally {
      // A failed preflight also needs a fresh review before another attempt.
      if (this.view === view) {
        this.view = undefined
        if (this.repoScope?.workspace === view.project) this.repoScope = undefined
      }
      this.writing = false
    }
  }

  private async createPr(
    view: View,
    validated: ReturnType<typeof validateCreatePrRequest>,
  ): Promise<unknown> {
    if (this.writing || !canWrite(view.status)) throw new PreviewError('operation_restricted')
    this.writing = true
    try {
      const fresh = await this.ctx.port.request('git.status', {
        projectPath: view.project,
        watcher,
      })
      let currentWorkspace: string
      try {
        currentWorkspace = this.ctx.workspace(view.id, view.project)
      } catch {
        throw new PreviewError('operation_restricted')
      }
      if (
        this.closed ||
        this.view !== view ||
        !canWrite(fresh) ||
        currentWorkspace !== view.project ||
        fresh.repo?.root !== view.status.repo?.root ||
        fresh.head.oid !== view.status.head.oid ||
        fresh.head.branch !== view.status.head.branch ||
        !verifyFreshCreatePrStatus(fresh, validated.expected, validated.base)
      ) {
        throw new PreviewError('operation_restricted')
      }
      const tools = await this.ctx.port.request('git.tools', undefined)
      if (resolveToolState(tools, fresh) !== 'ready') {
        throw new PreviewError('auth_required')
      }
      const existing = await this.ctx.port.request('git.currentPullRequest', {
        projectPath: view.project,
      })
      if (existing !== null) {
        throw new PreviewError('conflict')
      }
      const branchList = await this.ctx.port.request('git.branches', {
        projectPath: view.project,
      })
      if (!collectBaseChoices(fresh, branchList).includes(validated.base)) {
        throw new PreviewError('operation_restricted')
      }
      let finalWorkspace: string
      try {
        finalWorkspace = this.ctx.workspace(view.id, view.project)
      } catch {
        throw new PreviewError('operation_restricted')
      }
      if (this.closed || this.view !== view || finalWorkspace !== view.project) {
        throw new PreviewError('operation_restricted')
      }
      // Consume this view before dispatching the external publish call.
      this.view = undefined
      if (this.repoScope?.workspace === view.project) this.repoScope = undefined
      const params = {
        projectPath: view.project,
        title: validated.title,
        body: validated.body,
        base: validated.base,
        draft: validated.draft,
        expected: validated.expected,
      }
      try {
        const created = await this.ctx.port.request('git.createPullRequest', params)
        if (!isValidCreatedPullRequest(created)) {
          return { kind: 'uncertain' }
        }
        return { kind: 'created', pr: pullRequestForPane(created, fresh) }
      } catch {
        // The external publish request was already dispatched; ask user to refresh and verify.
        return { kind: 'uncertain' }
      }
    } finally {
      if (this.view === view) {
        this.view = undefined
        if (this.repoScope?.workspace === view.project) this.repoScope = undefined
      }
      this.writing = false
    }
  }

  private async workspaceStatus(id: number, project: string) {
    if (this.workspaceWatching && this.workspaceWatching.project !== project) {
      await this.unwatchWorkspace()
    }
    requireValid(!this.closed)
    this.workspaceWatching = { id, project }
    const status = await this.ctx.port.request('git.status', {
      projectPath: project,
      watcher: workspaceWatcher,
    })
    if (!status.repo || status.head.oid === null) {
      return status.stale ? { kind: 'stale' } : { kind: 'empty' }
    }
    let branchTemplate = DEFAULT_BRANCH_TEMPLATE
    let defaultWorkspace: 'inherit' | 'local' | 'worktree' = 'inherit'
    let templateFailed = false
    try {
      const settings = await this.ctx.port.request('projects.worktreeSettings', { path: project })
      branchTemplate = settings.branchTemplate || DEFAULT_BRANCH_TEMPLATE
      defaultWorkspace = settings.defaultWorkspace ?? 'inherit'
    } catch {
      templateFailed = true
    }
    return {
      kind: 'repo',
      branch: status.head.branch === null ? null : redact(status.head.branch),
      oid: status.head.oid,
      detached: status.head.detached,
      defaultBranch: status.defaultBranch ? redact(status.defaultBranch) : null,
      uncommitted: uncommittedCount(status),
      branchTemplate: redact(branchTemplate),
      defaultWorkspace,
      templateFailed,
    }
  }

  private async workspaceBranches(project: string) {
    const data = await this.ctx.port.request('git.branches', { projectPath: project })
    const branches = []
    const remoteBranches = []
    let budget = LIST_BUDGET
    for (const { name, current, oid, committedAt, worktree } of data.branches) {
      budget -= name.length + 96
      if (budget < 0) break
      branches.push({
        name: redact(name),
        current,
        oid,
        committedAt,
        inWorktree: Boolean(worktree),
      })
    }
    for (const { name, oid, committedAt } of data.remoteBranches) {
      budget -= name.length + 96
      if (budget < 0) break
      remoteBranches.push({
        name: redact(name),
        oid,
        committedAt,
      })
    }
    return {
      branches,
      remoteBranches,
      omitted:
        data.branches.length + data.remoteBranches.length - branches.length - remoteBranches.length,
    }
  }

  private async workspaceSwitch(project: string, branch: unknown, create: unknown) {
    requireValid(
      typeof branch === 'string' &&
        typeof create === 'boolean' &&
        branchProblem(branch) === null &&
        redact(branch) === branch,
    )
    if (this.writing) {
      return { ok: false, kind: 'busy' as const, suggestWorktree: false }
    }
    this.writing = true
    let uncommitted = 0
    try {
      const before = await this.ctx.port.request('git.status', {
        projectPath: project,
        watcher: workspaceWatcher,
      })
      if (!before.repo || before.stale || before.operation || before.changes.conflicted > 0) {
        return { ok: false, kind: 'failed' as const, suggestWorktree: false }
      }
      uncommitted = uncommittedCount(before)
      const result = await this.ctx.port.request('git.switchBranch', {
        projectPath: project,
        branch,
        create,
      })
      if (this.view?.project === project) {
        const stale = this.view
        this.view = undefined
        if (this.repoScope?.workspace === project) this.repoScope = undefined
        this.ctx.emit(stale.id, {
          action: 'changed',
          project: stale.project,
          version: stale.version,
        })
      }
      const next = result.status
      return {
        ok: true,
        branch: next.head.branch === null ? null : redact(next.head.branch),
        oid: next.head.oid,
        detached: next.head.detached,
        uncommitted: uncommittedCount(next),
      }
    } catch (error) {
      const kind = switchFailureKind(error)
      return {
        ok: false,
        kind,
        suggestWorktree: kind !== 'busy' && (kind === 'localChanges' || uncommitted > 0),
      }
    } finally {
      this.writing = false
    }
  }

  private async workspaceTemplate(project: string, branchTemplate: unknown) {
    requireValid(
      typeof branchTemplate === 'string' &&
        branchTemplateProblem(branchTemplate) === null &&
        redact(branchTemplate) === branchTemplate,
    )
    const current = await this.ctx.port.request('projects.worktreeSettings', { path: project })
    const next = { ...current, branchTemplate }
    await this.ctx.port.request('projects.setWorktreeSettings', { path: project, settings: next })
    return { branchTemplate }
  }

  receive(event: HostEvent): void {
    if (event.type !== 'git.changed') return
    const view = this.view
    if (view && event.status.projectPath === view.project) {
      if (event.status.updatedAt !== view.status.updatedAt || event.status.stale) {
        this.view = undefined
        if (this.repoScope?.workspace === view.project) this.repoScope = undefined
        this.ctx.emit(view.id, { action: 'changed', project: view.project, version: view.version })
      }
    } else if (
      !view &&
      this.repoScope &&
      !this.repoScope.rootIsRepo &&
      event.status.projectPath === this.repoScope.workspace &&
      (event.status.repo !== null || event.status.stale)
    ) {
      const scope = this.repoScope
      this.repoScope = undefined
      this.ctx.emit(scope.id, {
        action: 'changed',
        project: scope.workspace,
        version: scope.version,
      })
    }
    const scope = this.repoScope
    const activeSubrepo = scope?.activeSubrepo
    if (scope && activeSubrepo && sameRepoPath(event.status.projectPath, activeSubrepo.root)) {
      if (event.status.updatedAt !== activeSubrepo.status.updatedAt || event.status.stale) {
        const handle = activeSubrepo.handle
        scope.activeSubrepo = undefined
        this.ctx.emit(scope.id, {
          action: 'subrepoChanged',
          project: scope.workspace,
          version: scope.version,
          handle,
        })
      }
    }
    const workspace = this.workspaceWatching
    if (workspace && event.status.projectPath === workspace.project) {
      this.ctx.emit(workspace.id, { action: 'workspaceChanged', project: workspace.project })
    }
  }

  private async unwatch(): Promise<void> {
    if (!this.watching) return
    await this.ctx.port.request('git.unwatch', { projectPath: this.watching, watcher })
    this.watching = undefined
  }

  private async unwatchSubrepo(): Promise<void> {
    if (!this.subrepoWatching) return
    await this.ctx.port.request('git.unwatch', {
      projectPath: this.subrepoWatching,
      watcher: subrepoWatcher,
    })
    this.subrepoWatching = undefined
  }

  private async unwatchWorkspace(): Promise<void> {
    if (!this.workspaceWatching) return
    await this.ctx.port.request('git.unwatch', {
      projectPath: this.workspaceWatching.project,
      watcher: workspaceWatcher,
    })
    this.workspaceWatching = undefined
  }

  async close(): Promise<void> {
    this.closed = true
    this.view = undefined
    this.repoScope = undefined
    try {
      await this.unwatch()
      await this.unwatchSubrepo()
      await this.unwatchWorkspace()
    } catch {
      throw new PreviewError('cleanup_failed')
    }
  }
}
