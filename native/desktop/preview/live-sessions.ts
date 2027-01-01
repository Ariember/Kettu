import { randomUUID } from 'node:crypto'
import path from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import type { AgentAccount, HostEvent, RunningWork, SessionSummary } from '@shared/agent-host'
import { harnessOf, isAgentId, type AgentId } from '@shared/agents'
import type { WorktreeInspection } from '@shared/git'
import { PortRequestError } from '@shared/port-rpc'
import { subagentRunning } from '@shared/session-groups'
import {
  liveProject,
  liveSummary,
  projectLiveSummaryCache,
  sameLiveSummaryCache,
  type SubagentDigest,
} from './live-protocol'
import type { ServiceContext } from './live-services'
import type { ArchiveResume, ArchivedHandles } from './live-sidecar'
import { ArchivedLibrary } from './live-admin-archives'
import { isSessionControlAction, SessionControls } from './live-session-controls'
import {
  isSessionLifecycleAction,
  SessionLifecycle,
  type PreparedCreateMatch,
} from './live-session-controls-lifecycle'
import type { PreparedCreateSource } from './live-sessions-create-adapter'
import { parseEntryId, parseU32, PreviewError, toSafeErrorCode } from './protocol'

type Summary = ReturnType<typeof liveSummary> & {
  handle: string
  unread?: boolean
  autoArchived?: true
}
type CacheSource = Parameters<typeof projectLiveSummaryCache>[0]
type PreparedSource = PreparedCreateSource &
  Pick<SessionLifecycle, 'preparedCommands' | 'nativeOptions' | 'sleepNative'>

interface Entry {
  summary: Summary
  rawSummary: SessionSummary
  hostProjectPath: string
  rawParentId: string | null
  cacheSource: CacheSource | undefined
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
    autoArchived?: true
  }
  if (s.archivedAt != null && s.autoArchived != null) base.autoArchived = true
  if (s.origin === 'subagent' && (typeof base.title !== 'string' || !base.title.trim())) {
    base.title = sanitizeLabel(s.description) || null
  }
  if (parentId && subagentRunning(s)) {
    const startedAt = s.turnStartedAt
    if (startedAt != null && Number.isSafeInteger(startedAt) && startedAt > 0) {
      base.digest = { startedAt }
    }
  } else if (parentId && s.lastTurn) {
    const { workedMs, reason } = s.lastTurn
    if (workedMs != null && Number.isSafeInteger(workedMs) && workedMs >= 0) {
      base.digest = { durationMs: workedMs }
    }
    if (reason === 'cancelled') base.digest = { ...base.digest, cancelled: true }
    if (reason === 'failed') base.digest = { ...base.digest, taskFailed: true }
  }
  if (typeof base.unread === 'boolean') return { ...base, handle }
  return s.attention === undefined
    ? { ...base, handle }
    : { ...base, unread: s.attention === 'unread', handle }
}

function cacheSourceOf(s: SessionSummary): CacheSource | undefined {
  // Only an estimated expiry can change when the agent's account changes.
  if (s.cache?.ttl !== null || s.origin === 'subagent') return
  return { agentId: s.agentId, origin: s.origin, cache: { ...s.cache }, model: s.model }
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
  return s.origin === 'user' && linkableSession(s)
}

function linkableSession(s: SessionSummary): boolean {
  return (
    ['user', 'routine', 'task', 'bot_main', 'bot_work', 'subagent'].includes(s.origin) &&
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
    linkableSession(s) &&
    (s.origin === entry.rawSummary.origin ||
      (entry.rawSummary.origin === 'bot_work' && s.origin === 'user' && !s.bot)) &&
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
  private readonly pendingSubagents = new Map<string, Map<string, SessionSummary>>()
  private readonly pendingParents = new Map<string, string>()
  private creating = 0
  private readonly byRawParent = new Map<string, Set<Entry>>()
  private childListener?: (sessions: Summary[]) => void
  private prepared?: PreparedSource

  constructor(
    private readonly pending: (id: number) => boolean | Promise<void>,
    private readonly resolveForkReply?: (
      id: number,
      sessionId: string,
      anchor: string,
    ) => string | undefined,
    private readonly publish?: (summary: Summary) => void,
    private readonly accountKindOf?: (agentId: AgentId) => AgentAccount['kind'] | null,
    private readonly refreshChildLinks?: (parentId: string) => void,
    private readonly refreshPlanTime?: (id: string) => void,
  ) {}

  refreshAgentCache(agentId: AgentId): void {
    const accountKind = this.accountKindOf?.(agentId) ?? null
    for (const entry of this.entries.values()) {
      const source = entry.cacheSource
      if (source?.agentId !== agentId || entry.summary.archivedAt != null) continue
      const nextCache = projectLiveSummaryCache(source, accountKind)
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

  bindPreparedSource(source: PreparedSource | undefined): void {
    this.prepared = source
  }

  preparedSource(): PreparedSource | undefined {
    return this.prepared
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
    if (!this.byRawParent.has(startId)) return
    const changed: Summary[] = []
    const visited = new Set<string>([startId])
    const queue: string[] = [startId]
    for (const pid of queue) {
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
          if (prev) this.refreshChildLinks?.(prev)
          if (next) this.refreshChildLinks?.(next)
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

  planChildren(parentId: string): Record<string, SessionSummary> {
    const children: Record<string, SessionSummary> = Object.create(null)
    for (const child of this.byRawParent.get(parentId) ?? []) {
      // Use vetted directory links. An agent's proposed step ids grant no session access.
      if (child.summary.parentId === parentId && !child.rawSummary.prepared) {
        children[child.summary.id] = child.rawSummary
      }
    }
    return children
  }

  rawSummary(key: string): SessionSummary | undefined {
    return this.entries.get(key)?.rawSummary
  }

  setDigest(key: string, digest: SubagentDigest): void {
    const entry = this.entries.get(key)
    if (!entry?.summary.parentId || isDeepStrictEqual(entry.summary.digest, digest)) return
    entry.summary = { ...entry.summary, digest }
    this.publish?.(entry.summary)
  }

  handleOf(key: string): string | undefined {
    return this.entries.get(key)?.summary.handle
  }

  resolveHandle(handle: string):
    | {
        id: string
        handle: string
        archived: boolean
        hostProjectPath: string
        agentId: AgentId
        scratch: boolean
      }
    | undefined {
    const entry = this.handles.get(handle)
    if (!entry) return undefined
    return {
      id: entry.summary.id,
      handle: entry.summary.handle,
      archived: entry.summary.archivedAt != null,
      hostProjectPath: entry.hostProjectPath,
      agentId: entry.summary.agentId,
      scratch: Boolean(entry.summary.scratch),
    }
  }

  entryByHandle(handle: string): Entry | undefined {
    return this.handles.get(handle)
  }

  descendantIds(rootId: string, includeArchived = false): string[] {
    const root = this.entries.get(rootId)
    if (!root) return []
    if (!includeArchived && root.summary.archivedAt != null) return []
    const visited = new Set<string>([rootId])
    const out: string[] = []
    const queue: string[] = [rootId]
    for (const pid of queue) {
      const parent = this.entries.get(pid)
      const children = this.byRawParent.get(pid)
      if (!children) continue
      for (const child of children) {
        const cid = child.summary.id
        if (visited.has(cid)) continue
        if (!includeArchived && child.summary.archivedAt != null) continue
        if (
          !includeArchived &&
          !this.canLinkParent(
            {
              id: cid,
              scratch: Boolean(child.summary.scratch),
              hostProjectPath: child.hostProjectPath,
              archivedAt: child.summary.archivedAt,
            },
            parent,
          )
        ) {
          continue
        }
        visited.add(cid)
        out.push(cid)
        queue.push(cid)
      }
    }
    return out
  }

  rootEntries(entries: readonly Entry[]): Entry[] {
    const picked = new Set(entries.map((entry) => entry.summary.id))
    const seen = new Set<string>()
    const roots: Entry[] = []
    for (const entry of entries) {
      const id = entry.summary.id
      if (seen.has(id)) continue
      seen.add(id)
      const chain = new Set<string>([id])
      let parentId = entry.rawParentId
      let covered = false
      while (parentId && !chain.has(parentId)) {
        if (picked.has(parentId)) {
          covered = true
          break
        }
        chain.add(parentId)
        parentId = this.entries.get(parentId)?.rawParentId ?? null
      }
      if (!covered) roots.push(entry)
    }
    return roots
  }

  hostProjectPath(key: string): string | undefined {
    return this.entries.get(key)?.hostProjectPath
  }

  browserRow(key: string): number | undefined {
    const entry = this.entries.get(key)
    if (
      !entry ||
      entry.archiving ||
      entry.summary.archivedAt != null ||
      entry.rawSummary.origin === 'bot_work'
    )
      return undefined
    return entry.row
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

  // The host sorts its catalog newest first, so a nested child may precede all its ancestors.
  // Keep unlinked records out of the desktop catalog until their parent is actually available.
  catalog(sessions: SessionSummary[], previous?: ReadonlyMap<string, string>): Summary[] {
    const rows: Summary[] = []
    for (const s of sessions) {
      if (s.archivedAt != null) continue
      if (userSession(s)) rows.push(this.track(s))
      else if (previous?.has(s.id) && linkableSession(s) && !s.missing) {
        // Only a link opened in this desktop can survive a sidecar restart.
        validateRecord(s)
        rows.push(this.track(s, 'link'))
      } else this.deferSubagent(s)
    }
    this.resolveSubagents(rows)
    // A saved handle can only name a row authorized by this fresh catalog.
    for (const row of rows) {
      const handle = previous?.get(row.id)
      const entry = this.handles.get(row.handle)
      if (entry && handle && !this.handles.has(handle)) {
        this.handles.delete(row.handle)
        row.handle = handle
        entry.summary.handle = handle
        this.handles.set(handle, entry)
      }
    }
    return rows
  }

  // The header only preserves identity. Check an archived session against the
  // host lazily, so waking a single agent never enumerates every archived thread.
  private readonly savedArchives = new Map<string, [number, string]>()
  readonly archiveCursors: string[] = []

  desktopHandles(): [string, string][] {
    return [...this.entries].flatMap(([id, entry]): [string, string][] =>
      entry.summary.archivedAt == null ? [[id, entry.summary.handle]] : [],
    )
  }

  resumeArchives(state: ArchiveResume | undefined): void {
    if (!state) return
    for (const [key, pair] of Object.entries(state.archivedSessions ?? {})) {
      if (!this.entries.has(key) && !this.removed.has(key) && parseEntryId(key))
        this.savedArchives.set(key, pair)
    }
    for (const cursor of state.cursors ?? []) this.archiveCursors.push(cursor)
  }

  archiveState(archivedProjects: ArchivedHandles): ArchiveResume | undefined {
    const saved = new Map(this.savedArchives)
    for (const [id, { summary }] of this.entries) {
      if (summary.archivedAt != null) saved.set(id, [summary.archivedAt, summary.handle])
    }
    if (!saved.size && !this.archiveCursors.length && !Object.keys(archivedProjects).length) return
    return {
      archivedProjects,
      archivedSessions: Object.fromEntries(saved),
      cursors: [...this.archiveCursors],
    }
  }

  async resolveArchive(key: string, port: ServiceContext['port']): Promise<void> {
    const saved = this.savedArchives.get(key)
    if (!saved) return
    const { summary } = await port.request('sessions.summary', { sessionId: key })
    if (this.savedArchives.get(key) !== saved) return
    if (
      !summary ||
      summary.id !== key ||
      summary.archivedAt !== saved[0] ||
      !userSession(summary)
    ) {
      this.savedArchives.delete(key)
      return
    }
    validateRecord(summary)
    this.track(summary)
  }

  async resolveHandles(handles: string[], port: ServiceContext['port']): Promise<void> {
    if (!this.savedArchives.size) return
    const keys = new Set(handles)
    for (const [id, [, handle]] of this.savedArchives) {
      if (keys.has(handle)) await this.resolveArchive(id, port)
    }
  }

  private deferSubagent(s: SessionSummary): void {
    if (s.origin !== 'subagent' || s.missing || !linkableSession(s)) return
    const parent = validParentId(s.id, s.parentId)
    if (!parent || this.removed.has(parent)) return
    const siblings = this.pendingSubagents.get(parent) ?? new Map<string, SessionSummary>()
    siblings.set(s.id, s)
    this.pendingSubagents.set(parent, siblings)
    this.pendingParents.set(s.id, parent)
  }

  private dropPendingSubagent(id: string): boolean {
    const parent = this.pendingParents.get(id)
    if (!parent) return false
    this.pendingParents.delete(id)
    const siblings = this.pendingSubagents.get(parent)
    siblings?.delete(id)
    if (!siblings?.size) this.pendingSubagents.delete(parent)
    return true
  }

  private resolveSubagents(rows: Summary[]): void {
    if (this.pendingSubagents.size === 0) return
    // Appending to the queue visits each reachable descendant once, in parent-first order.
    for (const parent of rows) {
      const children = this.pendingSubagents.get(parent.id)
      if (!children) continue
      this.pendingSubagents.delete(parent.id)
      for (const child of children.values()) {
        this.pendingParents.delete(child.id)
        if (
          this.entries.has(child.id) ||
          this.removed.has(child.id) ||
          !this.canLinkParent(
            {
              id: child.id,
              archivedAt: child.archivedAt,
              scratch: Boolean(child.scratch),
              hostProjectPath: child.projectPath,
            },
            this.entries.get(parent.id),
          )
        )
          continue
        rows.push(this.track(child, 'link'))
      }
    }
  }

  publishSubagents(parentId: string): void {
    if (!this.pendingSubagents.has(parentId)) return
    const parent = this.get(parentId)
    if (!parent || parent.archivedAt != null) return
    const rows = [parent]
    this.resolveSubagents(rows)
    for (const child of rows.slice(1)) this.publish?.(child)
  }

  // False revokes a known row whose identity no longer matches.
  receiveSummary(s: SessionSummary): boolean {
    const known = this.entries.has(s.id)
    if (known) {
      if (!this.matches(s)) return false
    } else {
      this.dropPendingSubagent(s.id)
      if (
        this.removed.has(s.id) ||
        s.archivedAt != null ||
        (!userSession(s) && s.origin !== 'subagent')
      ) {
        this.deferred.delete(s.id)
        return true
      }
      if (this.creating) {
        this.deferred.set(s.id, s)
        return true
      }
      if (s.origin === 'subagent') {
        this.deferSubagent(s)
        if (s.parentId) this.publishSubagents(s.parentId)
        return true
      }
    }
    const summary = this.track(s)
    this.publish?.(summary)
    if (!known) this.publishSubagents(summary.id)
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

  track(s: SessionSummary, source: 'catalog' | 'link' = 'catalog'): Summary {
    this.deferred.delete(s.id)
    const rawParentId = validParentId(s.id, s.parentId)
    const accountKind = this.accountKindOf?.(s.agentId) ?? null
    const known = this.entries.get(s.id)
    if (known) {
      if (!this.matches(s)) throw new PreviewError('invalid_session_id')
      // The session identity check fixes its project and scratch status. Only
      // these two changes can affect the links of existing descendants.
      const linksChanged =
        known.rawParentId !== rawParentId ||
        (known.summary.archivedAt != null) !== (s.archivedAt != null)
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
      const endedAt = known.rawSummary.lastTurn?.endedAt
      known.cacheSource = cacheSourceOf(s)
      known.rawSummary = s
      if (endedAt !== s.lastTurn?.endedAt) this.refreshPlanTime?.(s.id)
      const previous = known.summary
      known.summary = projectSummary(s, known.summary.handle, parentId, accountKind)
      if (previous.parentId !== parentId) {
        if (previous.parentId) this.refreshChildLinks?.(previous.parentId)
        if (parentId) this.refreshChildLinks?.(parentId)
      } else if (
        previous.digest &&
        previous.status === s.status &&
        (previous.updatedAt === s.updatedAt || subagentRunning(s)) &&
        previous.agentId === s.agentId &&
        previous.origin === 'subagent'
      ) {
        known.summary.digest = { ...previous.digest, ...known.summary.digest }
      }
      if (linksChanged) this.reconcileDescendantsOf(s.id, true)
      return known.summary
    }
    if (!(source === 'link' ? linkableSession(s) : userSession(s)) || this.removed.has(s.id))
      throw new PreviewError('operation_restricted')
    const parentId = this.resolveVisibleParent(
      {
        id: s.id,
        scratch: Boolean(s.scratch),
        hostProjectPath: s.projectPath,
        archivedAt: s.archivedAt,
      },
      rawParentId,
    )
    const saved = this.savedArchives.get(s.id)
    this.savedArchives.delete(s.id)
    const handle =
      saved && saved[0] === s.archivedAt && !this.handles.has(saved[1]) ? saved[1] : randomUUID()
    const summary = projectSummary(s, handle, parentId, accountKind)
    const entry: Entry = {
      summary,
      rawSummary: s,
      hostProjectPath: s.projectPath,
      rawParentId: null,
      cacheSource: cacheSourceOf(s),
      archiving: false,
    }
    this.entries.set(s.id, entry)
    this.handles.set(summary.handle, entry)
    this.indexRawParent(entry, rawParentId)
    if (parentId) this.refreshChildLinks?.(parentId)
    this.reconcileDescendantsOf(s.id, true)
    return summary
  }

  remove(key: string): boolean {
    this.savedArchives.delete(key)
    if (this.dropPendingSubagent(key)) this.removed.add(key)
    if (this.deferred.delete(key)) this.removed.add(key)
    const entry = this.entries.get(key)
    if (!entry) return false
    if (entry.summary.parentId) this.refreshChildLinks?.(entry.summary.parentId)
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

  canReadThread(key: string): boolean {
    const entry = this.entries.get(key)
    return !!entry && (entry.summary.archivedAt == null || userSession(entry.rawSummary))
  }

  checkRow(id: number, op: string, unarchive = false): void {
    const entry = this.rows.get(id)
    if (!entry || op === 'detach' || op === 'addproject') return
    if (op === 'create' || op === 'checkagent') throw new PreviewError('invalid_session_id')
    if (!this.has(entry.summary.id)) {
      const reading = op === 'open' || op === 'page'
      const replying = unarchive && (op === 'prompt' || op === 'queue')
      if ((!reading && !replying) || !this.canReadThread(entry.summary.id)) {
        throw new PreviewError('session_closed')
      }
    }
    if (entry.archiving && op !== 'cancel') throw new PreviewError('session_busy')
  }

  async manage(id: number, handle: string, action: Change['action']): Promise<Entry> {
    const entry = this.handles.get(handle)
    if (!entry) throw new PreviewError('not_found')
    if (action !== 'delete' && (entry.summary.archivedAt != null) !== (action === 'restore'))
      throw new PreviewError('operation_restricted')
    // Archived deletes use the service row (0). A previously opened session may still be bound.
    const row = id !== 0 ? id : action === 'delete' ? entry.row : undefined
    if (row !== undefined) {
      // Navigation can queue a detach behind an open. Stop waiting immediately on any write.
      let pending = this.pending(row)
      while (action === 'delete' && typeof pending !== 'boolean') {
        await pending
        if (this.handles.get(handle) !== entry) throw new PreviewError('not_found')
        pending = this.pending(row)
      }
      if (pending) throw new PreviewError('session_busy')
    }
    if (entry.archiving) throw new PreviewError('session_busy')
    if (id !== 0 || action !== 'delete') this.bind(id, entry.summary.id)
    entry.archiving = action === 'archive' || action === 'delete' || action === 'restore'
    return entry
  }
}

type DeleteWorktreeChoice = 'none' | 'keep_branch' | 'delete_branch'

type Change =
  | { action: 'rename'; handle: string; title: string | null }
  | { action: 'pin'; handle: string; pinned: boolean; scope?: 'global' | 'project' }
  | { action: 'markUnread'; handle: string; unread: boolean }
  | { action: 'regenerateTitle'; handle: string; language?: 'en' | 'zh-CN' }
  | { action: 'fork'; handle: string; worktree?: 'new' | 'same'; anchor?: string }
  | { action: 'archive'; handle: string; subSessions?: boolean }
  | { action: 'restore'; handle: string }
  | { action: 'delete'; handle: string; removeWorktree?: DeleteWorktreeChoice }

type SessionRequest =
  | Change
  | { action: 'list'; page: number }
  | { action: 'inspectDelete'; handles: string[] }
  | { action: 'inspectArchive'; handles: string[] }

const MAX_BATCH_HANDLES = 100

function parseBatchHandles(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length === 0 || raw.length > MAX_BATCH_HANDLES)
    throw new PreviewError('invalid_request')
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of raw) {
    if (
      typeof item !== 'string' ||
      !item ||
      item.length > 64 ||
      /[\p{Cc}\ud800-\udfff]/u.test(item)
    )
      throw new PreviewError('invalid_request')
    if (!seen.has(item)) {
      seen.add(item)
      out.push(item)
    }
  }
  return out
}

function parse(data: unknown): SessionRequest {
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
  if (action === 'inspectDelete' || action === 'inspectArchive') {
    fields('handles')
    return { action, handles: parseBatchHandles(raw.handles) }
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
    case 'pin': {
      fields('handle', 'pinned', 'scope')
      if (typeof raw.pinned !== 'boolean') throw new PreviewError('invalid_request')
      const { scope } = raw
      if (scope !== undefined) {
        if (!raw.pinned || (scope !== 'global' && scope !== 'project'))
          throw new PreviewError('invalid_request')
        return { action, handle, pinned: raw.pinned, scope }
      }
      return { action, handle, pinned: raw.pinned }
    }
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
    case 'archive': {
      fields('handle', 'subSessions')
      const { subSessions } = raw
      if (subSessions !== undefined && typeof subSessions !== 'boolean')
        throw new PreviewError('invalid_request')
      return { action, handle, ...(subSessions !== undefined ? { subSessions } : {}) }
    }
    case 'restore':
      fields('handle')
      return { action, handle }
    case 'delete': {
      fields('handle', 'removeWorktree')
      const { removeWorktree } = raw
      if (
        removeWorktree !== undefined &&
        removeWorktree !== 'none' &&
        removeWorktree !== 'keep_branch' &&
        removeWorktree !== 'delete_branch'
      )
        throw new PreviewError('invalid_request')
      return { action, handle, ...(removeWorktree !== undefined ? { removeWorktree } : {}) }
    }
    default:
      throw new PreviewError('unsupported_op')
  }
}

interface WireRunningWorkItem {
  kind: 'turn' | 'waiting' | 'command' | 'task' | 'subagent' | 'scheduled' | 'background'
  name: string
  count: number
  handle: string | null
}

interface WireDeleteFolderStake {
  folderName: string
  files: number | null
  isWorktree: boolean
  branch: string | null
}

interface WireDeleteWorktreeStake {
  handle: string
  branch: string
  folderName: string
  exists: boolean
  branchExists: boolean
  uncommitted: number
  unpushed: number
  merged: boolean
  othersCount: number
  inspectFailed: boolean
}

function sanitizeLabel(value: unknown, max = 160): string {
  if (typeof value !== 'string') return ''
  return value
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .slice(0, max)
}

function folderBasename(folder: string): string {
  const cleaned = folder.replace(/[\\/]+$/, '')
  if (!cleaned) return folder
  return sanitizeLabel(path.basename(cleaned), 120) || sanitizeLabel(cleaned, 120)
}

function projectRunningWorkItems(
  work: RunningWork,
  directory: SessionDirectory,
): WireRunningWorkItem[] {
  const handle = directory.handleOf(work.sessionId) ?? null
  const label =
    sanitizeLabel(work.title, 120) || sanitizeLabel(directory.get(work.sessionId)?.title, 120)
  const items: WireRunningWorkItem[] = []
  if (work.turn) items.push({ kind: 'turn', name: label, count: 0, handle })
  if (typeof work.waiting === 'number' && work.waiting > 0) {
    items.push({ kind: 'waiting', name: label, count: work.waiting, handle })
  }
  if (Array.isArray(work.commands)) {
    for (const cmd of work.commands.slice(0, 16)) {
      items.push({ kind: 'command', name: sanitizeLabel(cmd, 120), count: 0, handle })
    }
  }
  if (Array.isArray(work.tasks)) {
    for (const task of work.tasks.slice(0, 16)) {
      items.push({ kind: 'task', name: sanitizeLabel(task, 120), count: 0, handle })
    }
  }
  if (Array.isArray(work.subagents)) {
    for (const sub of work.subagents.slice(0, 16)) {
      items.push({ kind: 'subagent', name: sanitizeLabel(sub, 120), count: 0, handle })
    }
  }
  if (typeof work.scheduled === 'number' && work.scheduled > 0) {
    items.push({ kind: 'scheduled', name: label, count: work.scheduled, handle })
  }
  if (work.unnamed) items.push({ kind: 'background', name: label, count: 0, handle })
  return items
}

function stakeFolderOf(entry: Entry): string | null {
  const raw = entry.rawSummary
  if (raw.worktree) return hasLiveWorktree(raw) ? raw.worktree.path : null
  return entry.hostProjectPath || null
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
  private get cursors(): string[] {
    return this.ctx.sessionDirectory.archiveCursors
  }

  private readonly library?: ArchivedLibrary
  private readonly controls: SessionControls
  private readonly lifecycle: SessionLifecycle

  constructor(
    private readonly ctx: ServiceContext,
    localProfile?: string,
  ) {
    this.controls = new SessionControls(ctx)
    this.lifecycle = new SessionLifecycle(ctx)
    if (localProfile && localProfile === ctx.profile) {
      this.library = new ArchivedLibrary(ctx, localProfile, (summary) => {
        validateRecord(summary)
        return ctx.sessionDirectory.track(summary)
      })
    }
    this.ctx.sessionDirectory.bindPreparedSource(this.lifecycle)
    this.ctx.sessionDirectory.onChildrenChanged((sessions) => {
      this.ctx.emit(0, { event: 'children', sessions })
    })
  }

  restoreSearchArchives(state: unknown): void {
    if (!this.library) throw new PreviewError('operation_restricted')
    this.library.restoreSearchArchives(state)
  }

  restorePrepared(value: Parameters<SessionLifecycle['restoreNative']>[0]): void {
    this.lifecycle.restoreNative(value)
  }

  hasActiveArchiveState(): boolean {
    return this.library?.hasActiveState() === true
  }

  receive(event: HostEvent): void {
    this.controls.receive(event)
    this.lifecycle.receive(event)
  }

  claimPreparedForCreate(match: PreparedCreateMatch): string | null {
    return this.lifecycle.claimPreparedForCreate(match)
  }

  settlePreparedAfterCreate(
    match: Pick<PreparedCreateMatch, 'agentId' | 'projectPath' | 'parentId'>,
    createdSessionId: string | null,
    claimedPreparedId: string | null,
  ): Promise<void> {
    return this.lifecycle.settlePreparedAfterCreate(match, createdSessionId, claimedPreparedId)
  }

  async searchArchives(query: string) {
    if (!this.library) throw new PreviewError('operation_restricted')
    return this.library.searchGlobal(query)
  }

  async close(): Promise<void> {
    this.library?.close()
    this.controls.close()
    await this.lifecycle.close()
    this.ctx.sessionDirectory.bindPreparedSource(undefined)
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
    const summary = await this.lookup(entry, false)
    if (!summary) throw new PreviewError('not_found')
    return summary
  }

  private async lookup(entry: Entry, allowArchivedParent: boolean): Promise<SessionSummary | null> {
    const known = entry.summary
    const { summary, related } = await this.ctx.port.request('sessions.summary', {
      sessionId: known.id,
    })
    if (this.ctx.sessionDirectory.get(known.id)?.handle !== known.handle)
      throw new PreviewError('not_found')
    if (summary === null) return null
    if (!summary) throw new PreviewError('request_failed')
    if (
      !sameSessionAgent(entry, summary) ||
      (!allowArchivedParent && related?.some((parent) => parent.archivedAt != null))
    )
      throw new PreviewError('operation_restricted')
    validateRecord(summary)
    return summary
  }

  private async archive(entry: Entry, subSessions: boolean): Promise<void> {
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
    // This also accounts for its native subagents. When subSessions is true, descendants
    // are archived too so their running work also blocks archiving without confirmation.
    const coveredIds = subSessions
      ? new Set([sessionId, ...this.ctx.sessionDirectory.descendantIds(sessionId)])
      : new Set([sessionId])
    const work = await this.ctx.port.request('sessions.runningWork', { sessionIds: [sessionId] })
    if (work.sessions.some((item) => coveredIds.has(item.sessionId)) || busy(entry.summary))
      throw new PreviewError('session_busy')
    if (
      this.ctx.sessionDirectory.get(sessionId)?.handle !== known.handle ||
      entry.summary.archivedAt != null
    )
      throw new PreviewError('conflict')
    await this.ctx.port.request('sessions.archive', { sessionId, subSessions })
  }

  private async inspectRunningWork(
    sessionIds: readonly string[],
  ): Promise<{ items: WireRunningWorkItem[]; unverified: boolean }> {
    if (sessionIds.length === 0) return { items: [], unverified: false }
    try {
      const result = await this.ctx.port.request('sessions.runningWork', {
        sessionIds: [...sessionIds],
      })
      if (!result || !Array.isArray(result.sessions)) {
        return { items: [], unverified: true }
      }
      const items = result.sessions.flatMap((work) =>
        projectRunningWorkItems(work, this.ctx.sessionDirectory),
      )
      return { items, unverified: false }
    } catch {
      return { items: [], unverified: true }
    }
  }

  private async inspectArchive(handles: readonly string[]) {
    const entries = handles
      .map((handle) => this.ctx.sessionDirectory.entryByHandle(handle))
      .filter((entry): entry is Entry => entry !== undefined && entry.summary.archivedAt == null)
    if (entries.length === 0) throw new PreviewError('not_found')
    const picked = new Set(entries.map((entry) => entry.summary.id))
    let subSessionCount = 0
    for (const entry of entries) {
      for (const childId of this.ctx.sessionDirectory.descendantIds(entry.summary.id)) {
        if (!picked.has(childId)) subSessionCount += 1
      }
    }
    const runningWork = await this.inspectRunningWork(entries.map((entry) => entry.summary.id))
    return {
      action: 'inspectArchive',
      handles: entries.map((entry) => entry.summary.handle),
      subSessionCount,
      runningWork,
    }
  }

  private async inspectDelete(handles: readonly string[]) {
    const entries = handles
      .map((handle) => this.ctx.sessionDirectory.entryByHandle(handle))
      .filter((entry): entry is Entry => entry !== undefined)
    if (entries.length !== handles.length || entries.length === 0)
      throw new PreviewError('not_found')
    const roots = this.ctx.sessionDirectory.rootEntries(entries)
    const descendantSet = new Set<string>()
    for (const root of roots) {
      for (const childId of this.ctx.sessionDirectory.descendantIds(root.summary.id, true)) {
        descendantSet.add(childId)
      }
    }
    const rootIds = roots.map((entry) => entry.summary.id)
    const worktreeByPath = new Map<string, Entry>()
    const folderBranches = new Map<string, string>()
    const uniqueFolders: string[] = []
    const seenFolders = new Set<string>()
    for (const entry of entries) {
      const folder = stakeFolderOf(entry)
      if (folder && !seenFolders.has(folder)) {
        seenFolders.add(folder)
        uniqueFolders.push(folder)
      }
      if (hasLiveWorktree(entry.rawSummary)) {
        const wt = entry.rawSummary.worktree!
        folderBranches.set(wt.path, wt.branch)
        if (entry.rawSummary.parentId === null && !worktreeByPath.has(wt.path)) {
          worktreeByPath.set(wt.path, entry)
        }
      }
    }
    const [folderStakes, runningWork, worktrees] = await Promise.all([
      Promise.all(
        uniqueFolders.map(async (folder): Promise<WireDeleteFolderStake> => {
          const branch = folderBranches.get(folder) ?? null
          const isWorktree = branch !== null || /[\\/]worktrees[\\/][^\\/]+$/.test(folder)
          const files = await this.ctx.port.request('git.changes', { projectPath: folder }).then(
            (changes) => (Array.isArray(changes) ? changes.length : null),
            () => null,
          )
          return {
            folderName: folderBasename(folder),
            files,
            isWorktree,
            branch: branch ? sanitizeLabel(branch, 120) : null,
          }
        }),
      ),
      this.inspectRunningWork(rootIds),
      Promise.all(
        [...worktreeByPath.values()].map(async (entry): Promise<WireDeleteWorktreeStake> => {
          const wt = entry.rawSummary.worktree!
          const branch = sanitizeLabel(wt.branch, 120)
          const folderName = folderBasename(wt.path)
          try {
            const inspected = await this.ctx.port.request('worktrees.inspect', {
              sessionId: entry.summary.id,
            })
            return {
              handle: entry.summary.handle,
              branch,
              folderName,
              exists: Boolean(inspected?.exists),
              branchExists: Boolean(inspected?.branchExists),
              uncommitted:
                typeof inspected?.uncommitted === 'number' &&
                Number.isSafeInteger(inspected.uncommitted) &&
                inspected.uncommitted >= 0
                  ? inspected.uncommitted
                  : 0,
              unpushed:
                typeof inspected?.unpushed === 'number' &&
                Number.isSafeInteger(inspected.unpushed) &&
                inspected.unpushed >= 0
                  ? inspected.unpushed
                  : 0,
              merged: Boolean(inspected?.merged),
              othersCount: Array.isArray(inspected?.others) ? inspected.others.length : 0,
              inspectFailed: false,
            }
          } catch {
            return {
              handle: entry.summary.handle,
              branch,
              folderName,
              exists: true,
              branchExists: true,
              uncommitted: 0,
              unpushed: 0,
              merged: false,
              othersCount: 0,
              inspectFailed: true,
            }
          }
        }),
      ),
    ])
    const hasRemovableWorktree = worktrees.some(
      (wt) => wt.inspectFailed || (wt.othersCount === 0 && (wt.exists || wt.branchExists)),
    )
    const canDeleteAtOnce =
      !runningWork.unverified &&
      runningWork.items.length === 0 &&
      descendantSet.size === 0 &&
      !hasRemovableWorktree &&
      folderStakes.every((folder) => folder.files === 0)
    const canArchive = entries.every(
      (entry) => entry.summary.archivedAt == null && !busy(entry.summary),
    )
    return {
      action: 'inspectDelete',
      handles: entries.map((entry) => entry.summary.handle),
      rootHandles: roots.map((entry) => entry.summary.handle),
      descendantCount: descendantSet.size,
      folders: folderStakes,
      runningWork,
      worktrees,
      canDeleteAtOnce,
      canArchive,
    }
  }

  private async deleteSession(entry: Entry, removeWorktree: DeleteWorktreeChoice = 'none') {
    const sessionId = entry.summary.id
    let worktreeRemoved = false
    const alreadyGone = () => {
      // Missing only on this host. It said nothing about the cached children.
      this.ctx.sessionDirectory.remove(sessionId)
      return {
        action: 'delete' as const,
        key: sessionId,
        deleted: [sessionId],
        worktreeRemoved,
        alreadyGone: true,
      }
    }
    const before = await this.lookup(entry, true)
    if (!before) return alreadyGone()
    if (before.archivedAt == null && busy(liveSummary(before))) {
      throw new PreviewError('session_busy')
    }
    if (
      (removeWorktree === 'keep_branch' || removeWorktree === 'delete_branch') &&
      before.parentId === null &&
      hasLiveWorktree(before)
    ) {
      const inspected = await this.ctx.port.request('worktrees.inspect', { sessionId })
      if (
        inspected &&
        Array.isArray(inspected.others) &&
        inspected.others.length === 0 &&
        (inspected.exists || inspected.branchExists)
      ) {
        const expected: WorktreeInspection = {
          exists: Boolean(inspected.exists),
          branchExists: Boolean(inspected.branchExists),
          head: inspected.head ?? null,
          uncommitted: inspected.uncommitted,
          unpushed: inspected.unpushed,
          merged: Boolean(inspected.merged),
          ...(inspected.repositories ? { repositories: inspected.repositories } : {}),
        }
        await this.ctx.port.request('worktrees.remove', {
          sessionId,
          branch: removeWorktree === 'delete_branch' ? 'delete' : 'keep',
          expected,
        })
        worktreeRemoved = true
      }
    }
    const affected = [sessionId, ...this.ctx.sessionDirectory.descendantIds(sessionId, true)]
    try {
      await this.ctx.port.request('sessions.delete', { sessionId })
    } catch (error) {
      // A missing resource (for instance an agent thread) need not mean the
      // session itself is gone. Verify the same handle with its owning host.
      if (portErrorCode(error) === 'not_found' && !(await this.lookup(entry, true))) {
        return alreadyGone()
      }
      throw error
    }
    for (const key of affected) {
      this.ctx.sessionDirectory.remove(key)
    }
    return {
      action: 'delete',
      key: sessionId,
      deleted: affected,
      worktreeRemoved,
    }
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

  // A composer owns a pending send on its bound row. An inbox reply is authorized by
  // its originating message instead and must never bind the currently focused row.
  async restoreForSend(
    id: number | null,
    sessionId: string,
    current: () => boolean,
  ): Promise<void> {
    const directory = this.ctx.sessionDirectory
    if (id === null && !directory.get(sessionId)) {
      // The active catalog omits archived sessions, including those behind auto summaries.
      if (!current() || !parseEntryId(sessionId)) throw new PreviewError('invalid_session_id')
      const { summary } = await this.ctx.port.request('sessions.summary', { sessionId })
      if (!current() || directory.get(sessionId)) throw new PreviewError('session_closed')
      if (
        !summary ||
        summary.id !== sessionId ||
        summary.archivedAt == null ||
        !userSession(summary)
      )
        throw new PreviewError('operation_restricted')
      validateRecord(summary)
      directory.track(summary, 'link')
    }
    const handle = directory.handleOf(sessionId)
    const entry = handle ? directory.entryByHandle(handle) : undefined
    if (!handle || !entry || !userSession(entry.rawSummary) || entry.summary.archivedAt == null)
      throw new PreviewError('operation_restricted')
    const row = entry.row
    const bound = () =>
      current() &&
      (id === null ? entry.row === row : directory.rowKey(id) === sessionId) &&
      directory.entryByHandle(handle) === entry
    if (!bound()) throw new PreviewError('session_closed')
    if (entry.archiving) throw new PreviewError('session_busy')
    if (id === null && row !== undefined) await directory.manage(row, handle, 'restore')
    else entry.archiving = true
    try {
      await this.change(id ?? row ?? 0, entry, { action: 'restore', handle }, bound)
      if (!bound() || entry.summary.archivedAt != null) throw new PreviewError('session_closed')
    } finally {
      entry.archiving = false
    }
  }

  private async change(id: number, entry: Entry, req: Change, restoringSend?: () => boolean) {
    if (req.action === 'delete') return this.deleteSession(entry, req.removeWorktree)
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
        await this.ctx.port.request('sessions.pin', {
          sessionId,
          pinned: req.pinned,
          ...(req.scope !== undefined ? { scope: req.scope } : {}),
        })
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
        await this.archive(entry, req.subSessions ?? false)
        break
      case 'restore':
        if (restoringSend && (!restoringSend() || entry.summary.archivedAt == null)) {
          throw new PreviewError('session_closed')
        }
        await this.ctx.port.request('sessions.unarchive', { sessionId })
        break
    }
    // The host's write RPCs return void. Read back the effective title and flags
    // even when no summary event was sent (e.g. a no-op or a cleared override).
    const after = await this.read(entry)
    if (
      (after.archivedAt != null) !== (req.action === 'archive') ||
      (req.action === 'pin' &&
        ((after.pinnedAt != null) !== req.pinned ||
          (req.pinned &&
            req.scope === 'project' &&
            !before.scratch &&
            after.pinScope !== 'project') ||
          (req.pinned && req.scope === 'global' && after.pinScope === 'project'))) ||
      (req.action === 'rename' && req.title !== null && after.title !== req.title) ||
      (req.action === 'regenerateTitle' && after.title !== regeneratedTitle) ||
      (req.action === 'markUnread' &&
        (after.attention === undefined ||
          (req.unread ? after.attention === 'none' : after.attention === 'unread')))
    )
      throw new PreviewError('conflict')
    // A legacy send has no separate restore reply frame. Publish the verified summary if
    // the old host did not push it before acknowledging sessions.unarchive.
    if (restoringSend && entry.summary.archivedAt != null) {
      if (!this.ctx.sessionDirectory.receiveSummary(after)) throw new PreviewError('conflict')
    } else {
      this.ctx.sessionDirectory.track(after)
    }
    const session = entry.summary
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

  async handle(id: number, token: number, data: unknown): Promise<unknown> {
    if (data && typeof data === 'object' && 'action' in data && data.action === 'openLinked') {
      if (
        !('sessionId' in data) ||
        Object.keys(data).length !== 2 ||
        typeof data.sessionId !== 'string' ||
        !parseEntryId(data.sessionId)
      )
        throw new PreviewError('invalid_request')
      const sessionId = data.sessionId
      const directory = this.ctx.sessionDirectory
      const before = directory.get(sessionId)
      const { summary } = await this.ctx.port.request('sessions.summary', { sessionId })
      if (!summary || (summary.archivedAt != null && !userSession(summary)))
        throw new PreviewError('not_found')
      if (summary.id !== sessionId || !linkableSession(summary))
        throw new PreviewError('invalid_session_id')
      validateRecord(summary)
      // A newer push may have reached the directory while we waited for the host.
      const current = directory.get(sessionId)
      if (before !== current && (!current || current.archivedAt != null))
        throw new PreviewError('session_closed')
      const session = current && before !== current ? current : directory.track(summary, 'link')
      return { action: 'openLinked', session }
    }
    if (data && typeof data === 'object' && 'action' in data && data.action === 'archives') {
      if (!this.library || Array.isArray(data)) throw new PreviewError('operation_restricted')
      try {
        return await this.library.handle(data as Record<string, unknown>)
      } catch (error) {
        throw new PreviewError(error instanceof PreviewError ? error.code : 'request_failed')
      }
    }
    if (isSessionControlAction(data)) {
      return await this.controls.handle(id, token, data)
    }
    if (isSessionLifecycleAction(data)) {
      return await this.lifecycle.handle(id, token, data)
    }
    const req = parse(data)
    try {
      if (req.action === 'list') return await this.list(req.page)
      if (req.action === 'inspectDelete') {
        await this.ctx.sessionDirectory.resolveHandles(req.handles, this.ctx.port)
        return await this.inspectDelete(req.handles)
      }
      if (req.action === 'inspectArchive') return await this.inspectArchive(req.handles)
      if (req.action === 'delete' || req.action === 'restore')
        await this.ctx.sessionDirectory.resolveHandles([req.handle], this.ctx.port)
      const entry = await this.ctx.sessionDirectory.manage(id, req.handle, req.action)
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
