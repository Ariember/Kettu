import { randomUUID } from 'node:crypto'
import type { SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { liveProject, liveSummary } from './live-protocol'
import type { ServiceContext } from './live-services'
import { parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'

type Summary = ReturnType<typeof liveSummary> & { handle: string }
interface Entry {
  summary: Summary
  hostProjectPath: string
  row?: number
  archiving: boolean
}

export function userSession(s: SessionSummary): boolean {
  return (
    s.origin === 'user' &&
    !s.prepared &&
    isAgentId(s.agentId) &&
    harnessOf(s.agentId) !== 'fake-agent' &&
    parseEntryId(s.id) !== undefined &&
    !/[\ud800-\udfff]/u.test(s.id)
  )
}

function sameSession(known: Summary, s: SessionSummary): boolean {
  return (
    userSession(s) &&
    s.id === known.id &&
    s.agentId === known.agentId &&
    Boolean(s.scratch) === Boolean(known.scratch) &&
    (s.scratch ? '' : s.projectPath) === known.projectPath &&
    s.createdAt === known.createdAt
  )
}

// A missing timestamp must not count as a successful unpin or restore.
function validateRecord(s: SessionSummary): void {
  const timestamp = (value: number | null) =>
    value === null || (Number.isSafeInteger(value) && value >= 0)
  if (
    !s.projectPath ||
    !Number.isSafeInteger(s.createdAt) ||
    !timestamp(s.pinnedAt) ||
    !timestamp(s.archivedAt) ||
    (s.title !== null && typeof s.title !== 'string')
  )
    throw new PreviewError('request_failed')
}

// A sidebar row can be managed before it has ever been opened. Its connection-local
// handle grants no replica, terminal, project or settings access.
export class SessionDirectory {
  private readonly entries = new Map<string, Entry>()
  private readonly handles = new Map<string, Entry>()
  private readonly rows = new Map<number, Entry>()
  private readonly removed = new Set<string>()

  constructor(private readonly pending: (id: number) => boolean) {}

  get(key: string): Summary | undefined {
    return this.entries.get(key)?.summary
  }

  has(key: string): boolean {
    const summary = this.get(key)
    return summary !== undefined && summary.archivedAt == null
  }

  matches(s: SessionSummary): boolean {
    const known = this.get(s.id)
    return !!known && sameSession(known, s)
  }

  track(s: SessionSummary): Summary {
    const known = this.entries.get(s.id)
    if (known) {
      if (!sameSession(known.summary, s)) throw new PreviewError('invalid_session_id')
      known.summary = { ...liveSummary(s), handle: known.summary.handle }
      return known.summary
    }
    if (!userSession(s) || this.removed.has(s.id)) throw new PreviewError('operation_restricted')
    const summary = { ...liveSummary(s), handle: randomUUID() }
    const entry = { summary, hostProjectPath: s.projectPath, archiving: false }
    this.entries.set(s.id, entry)
    this.handles.set(summary.handle, entry)
    return summary
  }

  remove(key: string): boolean {
    const entry = this.entries.get(key)
    if (!entry) return false
    this.handles.delete(entry.summary.handle)
    this.entries.delete(key)
    this.removed.add(key)
    return true
  }

  bind(id: number, key: string): void {
    const entry = this.entries.get(key)
    if (!entry) throw new PreviewError('not_found')
    const row = this.rows.get(id)
    if ((row && row !== entry) || (entry.row !== undefined && entry.row !== id))
      throw new PreviewError('invalid_session_id')
    entry.row = id
    this.rows.set(id, entry)
  }

  checkRow(id: number, op: string): void {
    const entry = this.rows.get(id)
    if (!entry || op === 'detach' || op === 'addproject') return
    if (op === 'create' || op === 'checkagent') throw new PreviewError('invalid_session_id')
    if (!this.has(entry.summary.id)) throw new PreviewError('session_closed')
    if (entry.archiving && op !== 'cancel') throw new PreviewError('session_busy')
  }

  manage(id: number, handle: string, action: Change['action']): Entry {
    const entry = this.handles.get(handle)
    if (!entry) throw new PreviewError('not_found')
    if ((entry.summary.archivedAt != null) !== (action === 'restore'))
      throw new PreviewError('operation_restricted')
    if (this.pending(id) || entry.archiving) throw new PreviewError('session_busy')
    this.bind(id, entry.summary.id)
    entry.archiving = action === 'archive'
    return entry
  }
}

type Change =
  | { action: 'rename'; handle: string; title: string | null }
  | { action: 'pin'; handle: string; pinned: boolean }
  | { action: 'archive' | 'restore'; handle: string }

function parse(data: unknown): Change | { action: 'list'; page: number } {
  if (!data || typeof data !== 'object' || Array.isArray(data))
    throw new PreviewError('invalid_request')
  const raw = data as Record<string, unknown>
  const { action, handle } = raw
  const fields = (...keys: string[]): void => {
    if (Object.keys(raw).some((key) => key !== 'action' && !keys.includes(key)))
      throw new PreviewError('unexpected_field')
  }
  if (action === 'list') {
    fields('page')
    const page = parseU32(raw.page)
    if (page === undefined) throw new PreviewError('invalid_request')
    return { action, page }
  }
  if (typeof handle !== 'string' || !handle || handle.length > 64)
    throw new PreviewError('invalid_request')
  switch (action) {
    case 'rename': {
      fields('handle', 'title')
      const { title } = raw
      if (title === null) return { action, handle, title }
      if (
        typeof title !== 'string' ||
        title.length > 200 ||
        !title.trim() ||
        /[\p{Cc}\ud800-\udfff]/u.test(title)
      )
        throw new PreviewError('invalid_request')
      return { action, handle, title: title.trim().replace(/\s+/g, ' ') }
    }
    case 'pin':
      fields('handle', 'pinned')
      if (typeof raw.pinned !== 'boolean') throw new PreviewError('invalid_request')
      return { action, handle, pinned: raw.pinned }
    case 'archive':
    case 'restore':
      fields('handle')
      return { action, handle }
    default:
      throw new PreviewError('unsupported_op')
  }
}

function busy(s: ReturnType<typeof liveSummary>): boolean {
  return (
    s.status === 'starting' ||
    s.status === 'running' ||
    s.status === 'awaiting_permission' ||
    s.permissionCount !== 0 ||
    s.background
  )
}

export class SessionsService {
  // Cursors contain host identifiers. Only accept pages reached through this client's list.
  private readonly cursors: string[] = []

  constructor(private readonly ctx: ServiceContext) {}

  private async list(page: number) {
    if (page > this.cursors.length) throw new PreviewError('invalid_request')
    const result = await this.ctx.port.request('sessions.listArchived', {
      limit: 25,
      ...(page > 0 ? { cursor: this.cursors[page - 1]! } : {}),
    })
    if (
      result.items.length > 25 ||
      (result.nextCursor !== null &&
        (typeof result.nextCursor !== 'string' ||
          !result.nextCursor ||
          result.nextCursor === this.cursors[page - 1]))
    )
      throw new PreviewError('request_failed')
    const rows = result.items
      .map(({ summary }) => summary)
      .filter((s) => userSession(s) && s.archivedAt != null)
    const seen = new Set<string>()
    for (const row of rows) {
      validateRecord(row)
      const known = this.ctx.sessionDirectory.get(row.id)
      if (seen.has(row.id) || (known && !sameSession(known, row)))
        throw new PreviewError('invalid_session_id')
      seen.add(row.id)
    }
    const sessions = rows.map((s) => this.ctx.sessionDirectory.track(s))
    this.cursors.length = page
    if (result.nextCursor !== null) this.cursors.push(result.nextCursor)
    return { action: 'list', page, sessions, more: result.nextCursor !== null }
  }

  private async read(entry: Entry): Promise<SessionSummary> {
    const known = entry.summary
    const { summary, related } = await this.ctx.port.request('sessions.summary', {
      sessionId: known.id,
    })
    if (!summary || this.ctx.sessionDirectory.get(known.id)?.handle !== known.handle)
      throw new PreviewError('not_found')
    if (!sameSession(known, summary) || related?.some((parent) => parent.archivedAt != null))
      throw new PreviewError('operation_restricted')
    validateRecord(summary)
    return summary
  }

  private async archive(entry: Entry): Promise<void> {
    const known = entry.summary
    if (busy(known)) throw new PreviewError('session_busy')
    // Closed or unwatched sessions can still have a paused queue. A snapshot
    // checks it without watching, marking the row as read or opening an agent.
    const sessionId = known.id
    const { session } = await this.ctx.port.request('sessions.snapshot', { sessionId })
    if (
      session.id !== sessionId ||
      session.agentId !== known.agentId ||
      session.projectPath !== entry.hostProjectPath ||
      session.origin !== 'user' ||
      this.ctx.sessionDirectory.get(sessionId)?.handle !== known.handle ||
      entry.summary.archivedAt != null
    )
      throw new PreviewError('operation_restricted')
    if (
      busy(entry.summary) ||
      session.status === 'starting' ||
      session.status === 'running' ||
      session.status === 'awaiting_permission' ||
      session.queue.length ||
      session.pendingInterSession?.length ||
      session.sideChat?.queue?.length ||
      session.sideChat?.entries.some((item) => item.status === 'answering')
    )
      throw new PreviewError('session_busy')
    // An agent can start work or request approval while the host reads a cold thread.
    // This also accounts for its native subagents. Listed child sessions stay open.
    const work = await this.ctx.port.request('sessions.runningWork', { sessionIds: [sessionId] })
    if (work.sessions.some((item) => item.sessionId === sessionId) || busy(entry.summary))
      throw new PreviewError('session_busy')
    if (
      this.ctx.sessionDirectory.get(sessionId)?.handle !== known.handle ||
      entry.summary.archivedAt != null
    )
      throw new PreviewError('conflict')
    await this.ctx.port.request('sessions.archive', { sessionId, subSessions: false })
  }

  private async change(entry: Entry, req: Change) {
    const before = await this.read(entry)
    if ((before.archivedAt != null) !== (req.action === 'restore'))
      throw new PreviewError('conflict')
    const sessionId = before.id
    switch (req.action) {
      case 'rename':
        await this.ctx.port.request('sessions.rename', { sessionId, title: req.title })
        break
      case 'pin':
        if (before.parentId != null) throw new PreviewError('operation_restricted')
        await this.ctx.port.request('sessions.pin', { sessionId, pinned: req.pinned })
        break
      case 'archive':
        if (busy(liveSummary(before))) throw new PreviewError('session_busy')
        await this.archive(entry)
        break
      case 'restore':
        await this.ctx.port.request('sessions.unarchive', { sessionId })
        break
    }
    // The host's write RPCs return void. Read back the effective title and flags
    // even when no summary event was sent (e.g. a no-op or a cleared override).
    const after = await this.read(entry)
    if (
      (after.archivedAt != null) !== (req.action === 'archive') ||
      (req.action === 'pin' && (after.pinnedAt != null) !== req.pinned) ||
      (req.action === 'rename' && req.title !== null && after.title !== req.title)
    )
      throw new PreviewError('conflict')
    const session = this.ctx.sessionDirectory.track(after)
    if (req.action !== 'restore') return { action: req.action, session }
    if (session.scratch) return { action: req.action, session, projectFailed: false }
    // The session is already restored even if refreshing its project fails.
    const project = await this.ctx.restoredProject(session.id).catch(() => undefined)
    const current = this.ctx.sessionDirectory.get(session.id)
    if (!current || current.handle !== session.handle || current.archivedAt != null)
      throw new PreviewError('conflict')
    return {
      action: req.action,
      session: current,
      project: project && liveProject(project),
      projectFailed: !project || project.missing,
    }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    const req = parse(data)
    try {
      if (req.action === 'list') return await this.list(req.page)
      const entry = this.ctx.sessionDirectory.manage(id, req.handle, req.action)
      try {
        return await this.change(entry, req)
      } finally {
        entry.archiving = false
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }
}
