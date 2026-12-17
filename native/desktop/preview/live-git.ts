import type { HostEvent } from '@shared/agent-host'
import { diffLinesMyers } from '@shared/diff-hunks'
import { isValidTagName, type ChangedFile, type FileDiff, type GitStatus } from '@shared/git'
import { redactLogText as redact } from '@shared/log/process-log'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'
import { workingPath } from './working'

const watcher = 'gpui-git'
const MAX_PATHS = 1_000
// Leave room for UTF-8, escaped fields and the commit message in a 2 MiB pipe request.
const LIST_BUDGET = 512 * 1024
const MAX_PREVIEW_LINES = 200
const MAX_PREVIEW_CHARS = 200_000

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
  revision?: { oid: string; files: ChangedFile[] }
}

function canWrite(status: GitStatus): boolean {
  return !!status.repo && !status.stale && !status.operation && status.changes.conflicted === 0
}

// Diff before crossing the pipe. Mask whole sides first, including multi-line keys,
// so that neither raw file contents nor fragments of a redacted key reach GPUI.
function preview(diff: FileDiff, file: ChangedFile) {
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
      : diffLinesMyers(old, next)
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
  private watching?: string
  private writing = false
  private closed = false

  constructor(private readonly ctx: ServiceContext) {}

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    try {
      requireValid(!this.closed && Number.isInteger(token) && token > 0 && token <= 0xffff_ffff)
      requireValid(typeof data === 'object' && data !== null && !Array.isArray(data))
      const req = data as Record<string, unknown>
      const project = this.ctx.project(req.project)
      if (req.action === 'status') {
        fields(req)
        return await this.status(id, token, project)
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
              /^[0-9a-f]{40}(?:[0-9a-f]{24})?$/i.test(oid) &&
              view.status.commits.some((c) => c.oid === oid),
          )
          const details = await this.ctx.port.request('git.commit', { projectPath: project, oid })
          requireValid(details.oid === oid)
          const list = filesForPane(details.files)
          view.revision = { oid, files: list.files }
          return { ...list, author: redact(details.authorName), subject: redact(details.subject) }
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
          return preview(diff, file)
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
        default:
          throw new PreviewError('invalid_request')
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async status(id: number, version: number, project: string) {
    this.view = undefined
    if (this.watching && this.watching !== project) await this.unwatch()
    requireValid(!this.closed)
    this.watching = project
    const status = await this.ctx.port.request('git.status', { projectPath: project, watcher })
    if (status.stale) return { kind: 'stale' }
    if (!status.repo) return { kind: 'empty' }
    // The host may announce a second edit while it is reading the file list.
    // Publish the version first so that the event can retire this in-flight response.
    const view: View = { id, project, version, status, files: [], branches: new Set() }
    this.view = view
    let list: ReturnType<typeof filesForPane>
    try {
      list = filesForPane(await this.ctx.port.request('git.changes', { projectPath: project }))
    } catch (error) {
      if (this.view === view) this.view = undefined
      throw error
    }
    if (this.view !== view) return { kind: 'stale' }
    view.files = list.files
    const { head, operation, upstream, changes, commits } = status
    return {
      kind: 'repo',
      branch: head.branch === null ? null : redact(head.branch),
      oid: head.oid,
      detached: head.detached,
      upstream: upstream && {
        name: redact(upstream.name),
        ahead: upstream.ahead,
        behind: upstream.behind,
      },
      operation: operation?.kind ?? null,
      conflicts: changes.conflicted,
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

  private async write(view: View, paths: string[] | null, run: () => Promise<unknown>) {
    if (this.writing || !canWrite(view.status)) throw new PreviewError('operation_restricted')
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
      if (
        this.closed ||
        this.view !== view ||
        !canWrite(status) ||
        this.ctx.project(view.project) !== view.project ||
        status.repo?.root !== view.status.repo?.root ||
        status.head.oid !== view.status.head.oid ||
        status.head.branch !== view.status.head.branch
      )
        throw new PreviewError('operation_restricted')
      // Consume this confirmation before awaiting Git. Never return a GitOperation's log.
      this.view = undefined
      await run()
      return { kind: 'done' }
    } finally {
      // A failed preflight also needs a fresh review before another attempt.
      if (this.view === view) this.view = undefined
      this.writing = false
    }
  }

  receive(event: HostEvent): void {
    const view = this.view
    if (!view || event.type !== 'git.changed' || event.status.projectPath !== view.project) return
    if (event.status.updatedAt === view.status.updatedAt && !event.status.stale) return
    this.view = undefined
    this.ctx.emit(view.id, { action: 'changed', project: view.project, version: view.version })
  }

  private async unwatch(): Promise<void> {
    if (!this.watching) return
    await this.ctx.port.request('git.unwatch', { projectPath: this.watching, watcher })
    this.watching = undefined
  }

  async close(): Promise<void> {
    this.closed = true
    this.view = undefined
    try {
      await this.unwatch()
    } catch {
      throw new PreviewError('cleanup_failed')
    }
  }
}
