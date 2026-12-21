import { randomUUID } from 'node:crypto'
import type { AgentAccount, SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import { PortRequestError } from '@shared/port-rpc'
import {
  liveProject,
  liveSummary,
  projectLiveSummaryCache,
  sameLiveSummaryCache,
} from './live-protocol'
import type { ServiceContext } from './live-services'
import { ArchivedLibrary } from './live-admin-archives'
import { parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'

type Summary = ReturnType<typeof liveSummary> & { handle: string; unread?: boolean }
interface CacheSource {
  origin: SessionSummary['origin']
  cache?: SessionSummary['cache']
  model?: SessionSummary['model']
}

interface Entry {
  summary: Summary
  hostProjectPath: string
  rawParentId: string | null
  cacheSource: CacheSource
  row?: number
  archiving: boolean
}

function projectSummary(
  s: SessionSummary,
  handle: string,
  parentId?: string,
  accountKind: AgentAccount['kind'] | null = null,
): Summary {
  const base = liveSummary(s, parentId, accountKind) as ReturnType<typeof liveSummary> & {
    unread?: boolean
  }
  if (typeof base.unread === 'boolean') return { ...base, handle }
  return s.attention === undefined
    ? { ...base, handle }
    : { ...base, unread: s.attention === 'unread', handle }
}

function cacheSourceOf(s: SessionSummary): CacheSource {
  return {
    origin: s.origin,
    cache: s.cache === undefined ? undefined : s.cache ? { ...s.cache } : null,
    model: s.model,
  }
}

function validParentId(sessionId: string, parentId: string | null | undefined): string | null {
  if (parentId == null || parentId === sessionId) return null
  if (parseEntryId(parentId) === undefined || /[\ud800-\udfff]/u.test(parentId)) return null
  return parentId
}

function hasLiveWorktree(s: SessionSummary): boolean {
  const worktree = s.worktree
  return (
    !!worktree &&
    worktree.path !== '' &&
    worktree.branch !== '' &&
    worktree.state !== 'removed' &&
    worktree.state !== 'gone'
  )
}

function portErrorCode(error: unknown): string | undefined {
  if (error instanceof PortRequestError) return error.code
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string'
  )
    return (error as { code: string }).code
  return undefined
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

function sameSessionIdentity(entry: Entry, s: SessionSummary): boolean {
  const known = entry.summary
  // A worktree session must never silently lose its worktree metadata and fall back to projectPath.
  if (known.worktree !== undefined && s.worktree == null) return false
  return (
    userSession(s) &&
    s.id === known.id &&
    Boolean(s.scratch) === Boolean(known.scratch) &&
    s.projectPath === entry.hostProjectPath &&
    (s.scratch ? '' : s.projectPath) === known.projectPath &&
    s.createdAt === known.createdAt
  )
}

function sameSessionAgent(entry: Entry, s: SessionSummary): boolean {
  return sameSessionIdentity(entry, s) && s.agentId === entry.summary.agentId
}

// A missing timestamp must not count as a successful unpin or restore.
function validateRecord(s: SessionSummary): void {
  const timestamp = (value: number | null) =>
    value === null || (Number.isSafeInteger(value) && value >= 0)
  const attentionValid =
    s.attention === undefined ||
    s.attention === 'none' ||
    s.attention === 'permission' ||
    s.attention === 'unread' ||
    s.attention === 'error'
  if (
    !s.projectPath ||
    !Number.isSafeInteger(s.createdAt) ||
    !timestamp(s.pinnedAt) ||
    !timestamp(s.archivedAt) ||
    (s.title !== null && typeof s.title !== 'string') ||
    !attentionValid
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
  private readonly deferred = new Map<string, SessionSummary>()
  private creating = 0
  private readonly byRawParent = new Map<string, Set<Entry>>()
  private childListener?: (sessions: Summary[]) => void

  constructor(
    private readonly pending: (id: number) => boolean,
    private readonly resolveForkReply?: (
      id: number,
      sessionId: string,
      anchor: string,
    ) => string | undefined,
    private readonly publish?: (summary: Summary) => void,
    private readonly accountKindOf?: (agentId: AgentId) => AgentAccount['kind'] | null,
  ) {}

  refreshAgentCache(agentId: AgentId): void {
    const accountKind = this.accountKindOf?.(agentId) ?? null
    for (const entry of this.entries.values()) {
      if (entry.summary.agentId !== agentId || entry.summary.archivedAt != null) continue
      const nextCache = projectLiveSummaryCache(
        {
          agentId,
          origin: entry.cacheSource.origin,
          cache: entry.cacheSource.cache,
          model: entry.cacheSource.model,
        },
        accountKind,
      )
      if (sameLiveSummaryCache(entry.summary.cache, nextCache)) continue
      const next: Summary = { ...entry.summary }
      if (nextCache !== undefined) next.cache = nextCache
      else delete next.cache
      entry.summary = next
      this.publish?.(next)
    }
  }

  onChildrenChanged(listener: ((sessions: Summary[]) => void) | undefined): void {
    this.childListener = listener
  }

  private nextLinkableParent(entry: Entry): Entry | undefined {
    if (entry.rawParentId === null || entry.summary.archivedAt != null) return undefined
    const parent = this.entries.get(entry.rawParentId)
    if (!parent || parent.summary.archivedAt != null) return undefined
    if (parent.summary.id === entry.summary.id) return undefined
    if (Boolean(parent.summary.scratch) !== Boolean(entry.summary.scratch)) return undefined
    if (parent.hostProjectPath !== entry.hostProjectPath) return undefined
    return parent
  }

  private canLinkParent(
    child: { id: string; scratch: boolean; hostProjectPath: string; archivedAt: number | null },
    parent: Entry | undefined,
  ): boolean {
    if (!parent || child.archivedAt != null || parent.summary.archivedAt != null) return false
    if (parent.summary.id === child.id) return false
    if (Boolean(parent.summary.scratch) !== child.scratch) return false
    if (parent.hostProjectPath !== child.hostProjectPath) return false
    // Walk linkable rawParentId edges so cycles break symmetrically regardless of arrival order,
    // while non-cyclic descendants of a cycle remain linked to their now-top-level parent.
    const seen = new Set<string>([child.id])
    let cursor: Entry | undefined = parent
    while (cursor !== undefined) {
      const cid = cursor.summary.id
      if (cid === child.id) return false
      if (seen.has(cid)) return true
      seen.add(cid)
      if (
        cursor.rawParentId === child.id &&
        cursor.summary.archivedAt == null &&
        Boolean(cursor.summary.scratch) === child.scratch &&
        cursor.hostProjectPath === child.hostProjectPath
      ) {
        return false
      }
      cursor = this.nextLinkableParent(cursor)
    }
    return true
  }

  private resolveVisibleParent(
    child: { id: string; scratch: boolean; hostProjectPath: string; archivedAt: number | null },
    rawParentId: string | null,
  ): string | undefined {
    if (rawParentId === null) return undefined
    const parent = this.entries.get(rawParentId)
    return this.canLinkParent(child, parent) ? parent!.summary.id : undefined
  }

  private indexRawParent(entry: Entry, rawParentId: string | null): void {
    if (entry.rawParentId === rawParentId) return
    if (entry.rawParentId !== null) {
      const prior = this.byRawParent.get(entry.rawParentId)
      prior?.delete(entry)
      if (prior && prior.size === 0) this.byRawParent.delete(entry.rawParentId)
    }
    entry.rawParentId = rawParentId
    if (rawParentId !== null) {
      let set = this.byRawParent.get(rawParentId)
      if (!set) {
        set = new Set()
        this.byRawParent.set(rawParentId, set)
      }
      set.add(entry)
    }
  }

  private reconcileDescendantsOf(startId: string, notify: boolean): void {
    const changed: Summary[] = []
    const visited = new Set<string>([startId])
    const queue: string[] = [startId]
    while (queue.length > 0) {
      const pid = queue.shift()!
      const children = this.byRawParent.get(pid)
      if (!children) continue
      const parent = this.entries.get(pid)
      for (const child of children) {
        const prev = child.summary.parentId
        const next = this.canLinkParent(
          {
            id: child.summary.id,
            scratch: Boolean(child.summary.scratch),
            hostProjectPath: child.hostProjectPath,
            archivedAt: child.summary.archivedAt,
          },
          parent,
        )
          ? parent!.summary.id
          : undefined
        if (next !== prev) {
          if (next !== undefined) {
            child.summary.parentId = next
          } else {
            delete child.summary.parentId
          }
          if (notify) changed.push({ ...child.summary })
        }
        if (!visited.has(child.summary.id)) {
          visited.add(child.summary.id)
          queue.push(child.summary.id)
        }
      }
    }
    if (notify && changed.length > 0) {
      this.childListener?.(changed)
    }
  }

  forkReply(id: number, sessionId: string, anchor: string): string | undefined {
    return this.resolveForkReply?.(id, sessionId, anchor)
  }

  get(key: string): Summary | undefined {
    return this.entries.get(key)?.summary
  }

  hostProjectPath(key: string): string | undefined {
    return this.entries.get(key)?.hostProjectPath
  }

  rowKey(id: number): string | undefined {
    return this.rows.get(id)?.summary.id
  }

  has(key: string): boolean {
    const summary = this.get(key)
    return summary !== undefined && summary.archivedAt == null
  }

  // Create, fork and delegate can broadcast before returning their new id.
  // Keep only the latest unseen summaries until the replies claim their rows.
  beginCreation(): () => void {
    this.creating++
    return () => {
      if (--this.creating !== 0) return
      for (const summary of this.deferred.values()) this.receiveSummary(summary)
      this.deferred.clear()
    }
  }

  // False revokes a known row whose identity no longer matches.
  receiveSummary(s: SessionSummary): boolean {
    if (this.entries.has(s.id)) {
      if (!this.matches(s)) return false
    } else {
      if (this.removed.has(s.id) || !userSession(s) || s.archivedAt != null) {
        this.deferred.delete(s.id)
        return true
      }
      if (this.creating) {
        this.deferred.set(s.id, s)
        return true
      }
    }
    const summary = this.track(s)
    this.publish?.(summary)
    return true
  }

  private matches(s: SessionSummary): boolean {
    const known = this.entries.get(s.id)
    if (!known || !sameSessionIdentity(known, s)) return false
    // Archived sessions cannot hand off to another agent, and an archive event must not swap agent.
    if (
      s.agentId !== known.summary.agentId &&
      (known.summary.archivedAt != null || s.archivedAt != null)
    )
      return false
    return true
  }

  matchesAgent(s: SessionSummary): boolean {
    const known = this.entries.get(s.id)
    return !!known && sameSessionAgent(known, s)
  }

  track(s: SessionSummary): Summary {
    this.deferred.delete(s.id)
    const rawParentId = validParentId(s.id, s.parentId)
    const accountKind = this.accountKindOf?.(s.agentId) ?? null
    const known = this.entries.get(s.id)
    if (known) {
      if (!this.matches(s)) throw new PreviewError('invalid_session_id')
      this.indexRawParent(known, rawParentId)
      const parentId = this.resolveVisibleParent(
        {
          id: s.id,
          scratch: Boolean(s.scratch),
          hostProjectPath: known.hostProjectPath,
          archivedAt: s.archivedAt,
        },
        rawParentId,
      )
      known.cacheSource = cacheSourceOf(s)
      known.summary = projectSummary(s, known.summary.handle, parentId, accountKind)
      this.reconcileDescendantsOf(s.id, true)
      return known.summary
    }
    if (!userSession(s) || this.removed.has(s.id)) throw new PreviewError('operation_restricted')
    const parentId = this.resolveVisibleParent(
      {
        id: s.id,
        scratch: Boolean(s.scratch),
        hostProjectPath: s.projectPath,
        archivedAt: s.archivedAt,
      },
      rawParentId,
    )
    const summary = projectSummary(s, randomUUID(), parentId, accountKind)
    const entry: Entry = {
      summary,
      hostProjectPath: s.projectPath,
      rawParentId: null,
      cacheSource: cacheSourceOf(s),
      archiving: false,
    }
    this.entries.set(s.id, entry)
    this.handles.set(summary.handle, entry)
    this.indexRawParent(entry, rawParentId)
    this.reconcileDescendantsOf(s.id, true)
    return summary
  }

  remove(key: string): boolean {
    if (this.deferred.delete(key)) this.removed.add(key)
    const entry = this.entries.get(key)
    if (!entry) return false
    this.indexRawParent(entry, null)
    this.handles.delete(entry.summary.handle)
    this.entries.delete(key)
    this.removed.add(key)
    // Removal already broadcasts `{ event: 'removed', key }`, which clears child links on Rust.
    this.reconcileDescendantsOf(key, false)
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
  | { action: 'markUnread'; handle: string; unread: boolean }
  | { action: 'regenerateTitle'; handle: string; language?: 'en' | 'zh-CN' }
  | { action: 'fork'; handle: string; worktree?: 'new' | 'same'; anchor?: string }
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
    case 'markUnread':
      fields('handle', 'unread')
      if (typeof raw.unread !== 'boolean') throw new PreviewError('invalid_request')
      return { action, handle, unread: raw.unread }
    case 'regenerateTitle': {
      fields('handle', 'language')
      const { language } = raw
      if (language !== undefined && language !== 'en' && language !== 'zh-CN')
        throw new PreviewError('invalid_request')
      return { action, handle, ...(language !== undefined ? { language } : {}) }
    }
    case 'fork': {
      fields('handle', 'worktree', 'anchor')
      const { worktree, anchor } = raw
      if (worktree !== undefined && worktree !== 'new' && worktree !== 'same')
        throw new PreviewError('invalid_request')
      if (anchor !== undefined && (typeof anchor !== 'string' || !/^[a-f0-9]{64}$/.test(anchor)))
        throw new PreviewError('invalid_request')
      return {
        action,
        handle,
        ...(worktree !== undefined ? { worktree } : {}),
        ...(anchor !== undefined ? { anchor } : {}),
      }
    }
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

  private readonly library?: ArchivedLibrary

  constructor(
    private readonly ctx: ServiceContext,
    localProfile?: string,
  ) {
    if (localProfile && localProfile === ctx.profile) {
      this.library = new ArchivedLibrary(ctx, localProfile, (summary) => {
        validateRecord(summary)
        return ctx.sessionDirectory.track(summary)
      })
    }
    this.ctx.sessionDirectory.onChildrenChanged((sessions) => {
      this.ctx.emit(0, { event: 'children', sessions })
    })
  }

  async searchArchives(query: string) {
    if (!this.library) throw new PreviewError('operation_restricted')
    return this.library.searchGlobal(query)
  }

  async close(): Promise<void> {
    this.library?.close()
    this.ctx.sessionDirectory.onChildrenChanged(undefined)
  }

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
      if (seen.has(row.id) || (known && !this.ctx.sessionDirectory.matchesAgent(row)))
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
    if (!sameSessionAgent(entry, summary) || related?.some((parent) => parent.archivedAt != null))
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

  private async fork(
    id: number,
    entry: Entry,
    before: SessionSummary,
    worktree?: 'new' | 'same',
    anchor?: string,
  ) {
    if (before.parentId != null) throw new PreviewError('operation_restricted')
    if (
      before.status === 'starting' ||
      before.status === 'failed' ||
      before.status === 'auth_required'
    )
      throw new PreviewError('session_busy')
    if (worktree === 'same' && !hasLiveWorktree(before))
      throw new PreviewError('operation_restricted')
    let entryId: string | undefined
    if (anchor !== undefined) {
      entryId = this.ctx.sessionDirectory.forkReply(id, before.id, anchor)
      if (!entryId) throw new PreviewError('invalid_entry')
    }
    const forked = await this.ctx.port.request('sessions.fork', {
      sessionId: before.id,
      ...(entryId ? { entryId } : {}),
      ...(worktree ? { worktree } : {}),
    })
    if (!forked || typeof forked !== 'object' || Array.isArray(forked))
      throw new PreviewError('request_failed')
    if (!userSession(forked)) throw new PreviewError('operation_restricted')
    validateRecord(forked)
    if (
      forked.id === before.id ||
      this.ctx.sessionDirectory.get(forked.id) !== undefined ||
      this.ctx.sessionDirectory.get(before.id)?.handle !== entry.summary.handle ||
      forked.archivedAt !== null ||
      forked.pinnedAt !== null ||
      forked.parentId !== null ||
      Boolean(forked.scratch) !== Boolean(before.scratch) ||
      forked.projectPath !== entry.hostProjectPath ||
      (anchor === undefined && forked.agentId !== before.agentId)
    )
      throw new PreviewError('conflict')
    const session = this.ctx.sessionDirectory.track(forked)
    return { action: 'fork', session }
  }

  private async change(id: number, entry: Entry, req: Change) {
    const before = await this.read(entry)
    if ((before.archivedAt != null) !== (req.action === 'restore'))
      throw new PreviewError('conflict')
    const sessionId = before.id
    if (req.action === 'fork') return this.fork(id, entry, before, req.worktree, req.anchor)
    let regeneratedTitle: string | undefined
    switch (req.action) {
      case 'rename':
        await this.ctx.port.request('sessions.rename', { sessionId, title: req.title })
        break
      case 'pin':
        if (before.parentId != null) throw new PreviewError('operation_restricted')
        await this.ctx.port.request('sessions.pin', { sessionId, pinned: req.pinned })
        break
      case 'markUnread':
        await this.ctx.port.request('sessions.markUnread', { sessionId, unread: req.unread })
        break
      case 'regenerateTitle': {
        let generated: { title?: unknown }
        try {
          generated = await this.ctx.port.request('sessions.regenerateTitle', {
            sessionId,
            language: req.language ?? this.ctx.locale(),
          })
        } catch (error) {
          if (portErrorCode(error) === 'conflict') throw new PreviewError('empty_text')
          throw error
        }
        if (
          !generated ||
          typeof generated !== 'object' ||
          typeof generated.title !== 'string' ||
          !generated.title.trim()
        )
          throw new PreviewError('request_failed')
        regeneratedTitle = generated.title
        break
      }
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
      (req.action === 'rename' && req.title !== null && after.title !== req.title) ||
      (req.action === 'regenerateTitle' && after.title !== regeneratedTitle) ||
      (req.action === 'markUnread' &&
        (after.attention === undefined ||
          (req.unread ? after.attention === 'none' : after.attention === 'unread')))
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
    if (data && typeof data === 'object' && 'action' in data && data.action === 'archives') {
      if (!this.library || Array.isArray(data)) throw new PreviewError('operation_restricted')
      try {
        return await this.library.handle(data as Record<string, unknown>)
      } catch (error) {
        throw new PreviewError(error instanceof PreviewError ? error.code : 'request_failed')
      }
    }
    const req = parse(data)
    try {
      if (req.action === 'list') return await this.list(req.page)
      const entry = this.ctx.sessionDirectory.manage(id, req.handle, req.action)
      try {
        return await this.change(id, entry, req)
      } finally {
        entry.archiving = false
      }
    } catch (error) {
      const code = portErrorCode(error)
      if (code === 'agent_unavailable') throw new PreviewError('agent_unavailable')
      if (code === 'auth_required') throw new PreviewError('auth_required')
      if (code === 'busy') throw new PreviewError('session_busy')
      if (code === 'not_found') throw new PreviewError('not_found')
      if (code === 'restricted') throw new PreviewError('operation_restricted')
      if (code === 'invalid_params') throw new PreviewError('invalid_request')
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }
}
