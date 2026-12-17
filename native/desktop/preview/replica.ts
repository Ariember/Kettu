import { clearTimeout, setTimeout } from 'node:timers'
import type { AgentStatus, HostMethod, HostParams, HostResult } from '@shared/agent-host'
import { isFullAccessMode } from '@shared/agents'
import {
  applyPatches,
  coalescePatches,
  prependEntries,
  threadFromSnapshot,
  UnknownEntryError,
  type OlderPage,
  type Patch,
  type PatchBatch,
  type SessionSnapshot,
  type ThreadState,
} from '@shared/thread'
import {
  acceptsPermissionChoice,
  diffThreadMessages,
  displayInfo,
  isRunningStatus,
  mapSessionQueue,
  MessageMapper,
  PreviewError,
  supportedPermissionOption,
  toSafeErrorCode,
  type AdapterRequest,
  type AdapterResponse,
  type SentThreadSnapshot,
} from './protocol'
import { modeLabel } from './live-agents'
import { NO_RECORDS, RecordReads, type WireRecords } from './records'
import { SideChannel, type SideRequest } from './side'
import { PreviewPlan } from './usage'
import { workingDiff, workingKey, type WorkingProject, type WireWorkingDiff } from './working'

export interface HostRequester {
  request<M extends HostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>>
}

export interface ReplicaManagerOptions {
  port: HostRequester
  projectPath: string | null
  live?: boolean
  working?: WorkingProject
  emit: (response: AdapterResponse) => void
  batchWindowMs?: number
  maxCoalescedPatches?: number
}

const DEFAULT_BATCH_WINDOW_MS = 16
const BACKGROUND_BATCH_WINDOW_MS = 32
const DEFAULT_MAX_COALESCED_PATCHES = 24
const MAX_BUFFERED_BATCHES = 4_096

function firstSeq(batch: PatchBatch): number {
  return batch.from ?? batch.seq
}

function sortBatches(batches: PatchBatch[]): PatchBatch[] {
  return batches.sort((a, b) => firstSeq(a) - firstSeq(b) || a.seq - b.seq)
}

function isUrgentPatch(patch: Patch): boolean {
  if (patch.op === 'session.update') {
    return (
      patch.changes.status !== undefined ||
      patch.changes.context !== undefined ||
      'sideChat' in patch.changes ||
      patch.changes.queue !== undefined ||
      patch.changes.queuePaused !== undefined
    )
  }
  if (patch.op === 'thread.reset' || patch.op === 'thread.truncate') {
    return true
  }
  if (patch.op === 'entry.add') {
    const { entry } = patch
    if (entry.kind === 'user' || entry.kind === 'turn_end' || entry.kind === 'notice') return true
    if (entry.kind === 'tool' && (entry.permission !== null || entry.permissionResult !== null)) {
      return true
    }
    return false
  }
  if (patch.op === 'entry.update') {
    return 'permission' in patch.changes || 'permissionResult' in patch.changes
  }
  return false
}

function isUrgentBatch(batch: PatchBatch): boolean {
  return batch.patches.some(isUrgentPatch)
}

type PermissionChoice = Pick<Extract<AdapterRequest, { op: 'choose' }>, 'request' | 'option'>

interface SessionSlot {
  readonly id: number
  readonly sessionId: string
  gen: number
  state: ThreadState | null
  seq: number
  older: number | null
  pendingBeforeSnapshot: PatchBatch[]
  pendingOverflowed: boolean
  incomingLive: PatchBatch[]
  coalescedPatchCount: number
  snapshotInFlight: { gen: number; promise: Promise<void> } | null
  pageInFlight: Promise<void> | null
  contextInFlight: boolean
  readonly records: RecordReads
  readonly workingReads: Set<number>
  readonly side: SideChannel
  flushTimer: ReturnType<typeof setTimeout> | null
  forceFullEmit: boolean
  suppressEmit: boolean
  lastSent: SentThreadSnapshot | null
  readyWaiters: Set<() => void>
}

export class ReplicaManager {
  private readonly port: HostRequester
  private readonly live: boolean
  private readonly mapper: MessageMapper
  private readonly working: WorkingProject | undefined
  private readonly plan = new PreviewPlan()
  private readonly emit: (response: AdapterResponse) => void
  private readonly batchWindowMs: number
  private readonly maxCoalescedPatches: number
  private readonly slotsById = new Map<number, SessionSlot>()
  private readonly slotsBySessionId = new Map<string, SessionSlot>()
  private activeId: number | null = null
  private nextGen = 0
  private closed = false

  constructor(options: ReplicaManagerOptions) {
    this.port = options.port
    this.live = options.live === true
    this.mapper = new MessageMapper(options.projectPath)
    this.working = options.working?.project === options.projectPath ? options.working : undefined
    this.emit = options.emit
    this.batchWindowMs = options.batchWindowMs ?? DEFAULT_BATCH_WINDOW_MS
    this.maxCoalescedPatches = options.maxCoalescedPatches ?? DEFAULT_MAX_COALESCED_PATCHES
  }

  receiveAgentStatus(status: AgentStatus, initial = false): void {
    if (this.closed || !this.plan.update(status, initial)) return
    for (const slot of this.slotsById.values()) {
      if (slot.state?.session.agentId === status.id) this.scheduleFlush(slot)
    }
  }

  hasSession(id: number): boolean {
    return this.slotsById.has(id)
  }

  sessionIdOf(id: number): string | undefined {
    return this.slotsById.get(id)?.sessionId
  }

  canRetry(id: number): boolean {
    const slot = this.slotsById.get(id)
    if (!slot || this.closed || slot.suppressEmit) return false
    this.applyIncomingLiveBatches(slot)
    if (slot.snapshotInFlight || slot.pendingOverflowed || slot.pendingBeforeSnapshot.length)
      return false
    const status = slot.state?.session.status
    return status === 'failed' || status === 'auth_required'
  }

  /**
   * Registers `(id, sessionId)`, watches and opens the session while buffering any pre-snapshot or
   * out-of-order `session.patches`, and waits until its initial snapshot has settled.
   */
  async attachNewSession(
    id: number,
    sessionId: string,
    options: { suppressInitialEmit?: boolean } = {},
  ): Promise<void> {
    if (this.closed) throw new PreviewError('session_closed')
    const existing = this.slotsById.get(id)
    if (existing) {
      await this.detachSlot(existing)
    }
    const slot: SessionSlot = {
      id,
      sessionId,
      gen: ++this.nextGen,
      state: null,
      seq: 0,
      older: null,
      pendingBeforeSnapshot: [],
      pendingOverflowed: false,
      incomingLive: [],
      coalescedPatchCount: 0,
      snapshotInFlight: null,
      pageInFlight: null,
      contextInFlight: false,
      records: new RecordReads(),
      workingReads: new Set(),
      side: new SideChannel(),
      flushTimer: null,
      forceFullEmit: true,
      suppressEmit: options.suppressInitialEmit === true,
      lastSent: null,
      readyWaiters: new Set(),
    }
    this.slotsById.set(id, slot)
    this.slotsBySessionId.set(sessionId, slot)
    this.activeId = id

    const gen = slot.gen
    const watchReq = this.port.request('sessions.watch', { sessionId })
    const showReq = this.show(sessionId)
    const openPromise = this.fetchSnapshot(slot, 'sessions.open', gen)
    await Promise.all([watchReq, showReq, openPromise])
  }

  private show(sessionId?: string): Promise<void> {
    const sessionIds = this.live ? [...this.slotsBySessionId.keys()] : sessionId ? [sessionId] : []
    return this.port.request('sessions.show', { sessionIds, focused: true })
  }

  async detach(id: number): Promise<void> {
    const slot = this.slotsById.get(id)
    if (!slot) return
    await this.detachSlot(slot)
    await this.show()
  }

  /** Waits until the session status leaves `starting` so `sessions.prompt` is accepted cleanly. */
  async waitUntilPromptable(id: number, timeoutMs = 15_000): Promise<void> {
    const slot = this.slotsById.get(id)
    if (!slot) throw new PreviewError('session_not_started')
    if (slot.snapshotInFlight) await slot.snapshotInFlight.promise
    this.applyIncomingLiveBatches(slot)
    if (slot.state && slot.state.session.status !== 'starting') return

    await new Promise<void>((resolve, reject) => {
      const check = (): void => {
        if (this.closed || this.slotsById.get(id) !== slot) {
          cleanup()
          reject(new PreviewError('session_closed'))
          return
        }
        if (slot.state && slot.state.session.status !== 'starting') {
          cleanup()
          resolve()
        }
      }
      const timer = setTimeout(() => {
        cleanup()
        reject(new PreviewError('startup_timeout'))
      }, timeoutMs)
      const cleanup = (): void => {
        clearTimeout(timer)
        slot.readyWaiters.delete(check)
      }
      slot.readyWaiters.add(check)
    })
  }

  setSuppressEmit(id: number, suppress: boolean): void {
    const slot = this.slotsById.get(id)
    if (!slot) return
    slot.suppressEmit = suppress
    if (!suppress) {
      this.flushSlot(slot, true)
    }
  }

  /**
   * Switches the active shown session to `id`. Discards stale replies from any superseded
   * subscription generation and emits a full `from: 0` thread snapshot for `id`.
   */
  async watch(id: number): Promise<void> {
    if (this.closed) throw new PreviewError('session_closed')
    this.activeId = id
    const slot = this.slotsById.get(id)
    if (!slot) {
      await this.port.request('sessions.show', { sessionIds: [], focused: true })
      this.emit({
        v: 1,
        op: 'thread',
        id,
        from: 0,
        messages: [],
        info: null,
        running: false,
        more: false,
        queue: [],
        paused: false,
      })
      return
    }

    await this.port.request('sessions.show', { sessionIds: [slot.sessionId], focused: true })

    if (!slot.state) {
      const gen = ++slot.gen
      slot.pendingBeforeSnapshot = []
      slot.pendingOverflowed = false
      slot.incomingLive = []
      slot.coalescedPatchCount = 0
      const watchReq = this.port.request('sessions.watch', { sessionId: slot.sessionId })
      const snapReq = this.fetchSnapshot(slot, 'sessions.open', gen)
      await Promise.all([watchReq, snapReq])
    } else {
      if (slot.snapshotInFlight) {
        await slot.snapshotInFlight.promise
      }
      await this.port.request('sessions.watch', { sessionId: slot.sessionId })
    }

    slot.forceFullEmit = true
    this.flushSlot(slot, true)
  }

  async sideCommand(request: SideRequest, closing: () => boolean): Promise<boolean | null> {
    const slot = this.slotsById.get(request.id)
    if (!slot) return false
    const gen = slot.gen
    const current = () =>
      !this.closed && !closing() && slot.gen === gen && this.slotsById.get(request.id) === slot
    const session = () =>
      !slot.suppressEmit &&
      !slot.snapshotInFlight &&
      slot.lastSent?.messages.length &&
      slot.state?.session.id === slot.sessionId
        ? slot.state.session
        : undefined
    if (!session()) return false
    return slot.side.dispatch(this.port, request, session, current)
  }

  async readWorkingDiff(
    { id, token, path }: Extract<AdapterRequest, { op: 'workingdiff' }>,
    closing: () => boolean,
  ): Promise<WireWorkingDiff | null> {
    const slot = this.slotsById.get(id)
    const working = this.working
    if (!slot || !working) return { kind: 'failed' }
    if (slot.workingReads.has(token)) return null
    if (slot.workingReads.size >= 8) return { kind: 'failed' }
    const gen = slot.gen
    const current = () =>
      !closing() && !this.closed && slot.gen === gen && this.slotsById.get(id) === slot
    const key = workingKey(path)
    const reported = (): string | undefined => {
      // In particular, an undo or thread reset may still be queued for display.
      if (slot.flushTimer !== null || slot.incomingLive.length) this.flushSlot(slot)
      const session = slot.state?.session
      if (
        slot.snapshotInFlight ||
        slot.pendingOverflowed ||
        slot.pendingBeforeSnapshot.length ||
        slot.suppressEmit ||
        session?.agentId !== 'fake-agent' ||
        session.origin === 'subagent' ||
        session.id !== slot.sessionId ||
        !session.projectPath ||
        workingKey(session.projectPath) !== workingKey(working.project)
      )
        return undefined
      let found: string | undefined
      for (const message of slot.lastSent?.messages ?? []) {
        if (message.kind !== 'tool' || !message.info) continue
        for (const change of message.info.changes) {
          if (workingKey(change.path) !== key) continue
          if (found !== undefined && found !== change.path) return undefined
          found = change.path
        }
      }
      return found
    }
    slot.workingReads.add(token)
    try {
      if (!current()) return null
      const file = reported()
      if (!file) return { kind: 'failed' }
      const result = await workingDiff(working, file)
      if (!current()) return null
      return reported() === file ? result : { kind: 'failed' }
    } finally {
      slot.workingReads.delete(token)
    }
  }

  async readRecords(
    { id, token, turn }: Extract<AdapterRequest, { op: 'records' }>,
    closing: () => boolean,
  ): Promise<WireRecords | null> {
    const slot = this.slotsById.get(id)
    const session = slot?.state?.session
    if (
      !slot ||
      slot.snapshotInFlight ||
      slot.suppressEmit ||
      session?.agentId !== 'fake-agent' ||
      !session.acpSessionId ||
      session.id !== slot.sessionId ||
      session.origin === 'subagent'
    ) {
      return NO_RECORDS
    }
    const gen = slot.gen
    const acpSessionId = session.acpSessionId
    const current = () =>
      !this.closed &&
      !closing() &&
      slot.gen === gen &&
      this.slotsById.get(id) === slot &&
      slot.state?.session.agentId === 'fake-agent' &&
      slot.state.session.acpSessionId === acpSessionId
    return slot.records.read(this.port, slot.sessionId, acpSessionId, turn, token, current)
  }

  // The host reports loading, errors and the latest applicable classification through
  // session patches. A read may outlive its slot. Never forward its raw reply or error.
  async readContext(id: number): Promise<'ok' | 'failed' | 'ignored'> {
    const slot = this.slotsById.get(id)
    if (this.closed || slot?.contextInFlight) return 'ignored'
    const session = slot?.state?.session
    if (
      !slot ||
      slot.snapshotInFlight ||
      slot.suppressEmit ||
      session?.agentId !== 'fake-agent' ||
      session.status !== 'ready' ||
      session.origin === 'subagent' ||
      session.usage?.pending
    ) {
      return 'failed'
    }
    const gen = slot.gen
    slot.contextInFlight = true
    let failed = false
    try {
      await this.port.request('sessions.context', { sessionId: slot.sessionId })
    } catch {
      failed = true
    } finally {
      slot.contextInFlight = false
    }
    if (this.closed || slot.gen !== gen || this.slotsById.get(id) !== slot) return 'ignored'
    return failed ? 'failed' : 'ok'
  }

  /** Loads the older history page before `slot.older` and emits the prepended thread from index 0. */
  async loadOlderPage(id: number): Promise<void> {
    if (this.closed) throw new PreviewError('session_closed')
    const slot = this.slotsById.get(id)
    if (!slot) throw new PreviewError('session_not_started')

    if (slot.snapshotInFlight) {
      await slot.snapshotInFlight.promise
    }
    if (slot.pageInFlight) {
      await slot.pageInFlight
      return
    }

    this.applyIncomingLiveBatches(slot)
    if (!slot.state || slot.older === null) {
      this.flushSlot(slot, false, true)
      return
    }

    const before = slot.older
    const gen = slot.gen
    const run = this.port
      .request('sessions.page', { sessionId: slot.sessionId, before })
      .then((page: OlderPage) => {
        if (this.closed || slot.gen !== gen || this.slotsById.get(id) !== slot) return
        this.applyIncomingLiveBatches(slot)
        if (!slot.state || slot.older !== before) return
        slot.state = prependEntries(slot.state, page.entries)
        slot.older = page.older
        slot.forceFullEmit = true
        this.flushSlot(slot, true, true)
      })
      .finally(() => {
        if (slot.pageInFlight === run) slot.pageInFlight = null
      })

    slot.pageInFlight = run
    await run
  }

  /** Error frames may correlate a known card, never an arbitrary id from stdin. */
  hasPermissionEntry(id: number, entryId: string): boolean {
    const entry = this.slotsById.get(id)?.state?.byId[entryId]
    return entry?.kind === 'tool' && (entry.permission !== null || entry.permissionResult !== null)
  }

  /** Old clients can only answer once. Explicit choices are bound to one live request. */
  async respondPermission(
    id: number,
    entryId: string,
    choice: boolean | PermissionChoice,
  ): Promise<void> {
    if (this.closed) throw new PreviewError('session_closed')
    const slot = this.slotsById.get(id)
    if (!slot) throw new PreviewError('session_not_started')

    // Applying a batch can itself detect a sequence gap and start a snapshot.
    this.applyIncomingLiveBatches(slot)
    while (slot.snapshotInFlight) {
      await slot.snapshotInFlight.promise
      if (this.closed || this.slotsById.get(id) !== slot) throw new PreviewError('session_closed')
      this.applyIncomingLiveBatches(slot)
    }
    if (slot.pendingOverflowed || slot.pendingBeforeSnapshot.length) {
      throw new PreviewError('snapshot_failed')
    }
    const entry = slot.state?.byId[entryId]
    if (!entry || entry.kind !== 'tool' || entry.permission === null) {
      throw new PreviewError('permission_not_pending')
    }
    const { requestId, options } = entry.permission
    if (typeof choice !== 'boolean' && choice.request !== requestId) {
      throw new PreviewError('permission_request_mismatch')
    }
    if (!acceptsPermissionChoice(entry)) throw new PreviewError('permission_unsupported')
    const picked =
      typeof choice === 'boolean'
        ? options.find(
            (option) => !option.note && option.kind === (choice ? 'allow_once' : 'reject_once'),
          )
        : options.find((option) => option.id === choice.option)
    if (!picked) throw new PreviewError('permission_option_missing')
    // The port takes only an id. Ambiguous ids could resolve to a different grant.
    if (
      !supportedPermissionOption(picked) ||
      picked.note ||
      options.some((option) => option !== picked && option.id === picked.id)
    ) {
      throw new PreviewError('permission_unsupported')
    }
    await this.port.request('permissions.respond', {
      sessionId: slot.sessionId,
      requestId,
      optionId: picked.id,
    })
  }

  /** Receives a `session.patches` batch from `AgentHost`. */
  receivePatchBatch(batch: PatchBatch): void {
    if (this.closed) return
    const slot = this.slotsBySessionId.get(batch.sessionId)
    if (!slot) return

    if (!slot.state || (slot.snapshotInFlight && slot.snapshotInFlight.gen === slot.gen)) {
      this.bufferPreSnapshotBatch(slot, batch)
      return
    }

    if (batch.seq <= slot.seq && slot.incomingLive.length === 0) return

    const urgent = isUrgentBatch(batch)
    const last = slot.incomingLive.at(-1)
    if (last && firstSeq(batch) === last.seq + 1) {
      const tail = last.patches.pop()
      last.patches.push(...coalescePatches(tail ? [tail, ...batch.patches] : batch.patches))
      last.seq = batch.seq
    } else {
      slot.incomingLive.push({
        sessionId: batch.sessionId,
        seq: batch.seq,
        from: firstSeq(batch),
        patches: [...batch.patches],
      })
    }
    slot.coalescedPatchCount += batch.patches.length

    if (urgent || slot.coalescedPatchCount >= this.maxCoalescedPatches) {
      this.flushSlot(slot)
      return
    }
    this.scheduleFlush(slot)
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    const slots = [...this.slotsById.values()]
    this.slotsById.clear()
    this.slotsBySessionId.clear()

    let failed = false
    for (const slot of slots) {
      this.clearSlotTimer(slot)
      for (const waiter of slot.readyWaiters) waiter()
      slot.readyWaiters.clear()
    }
    const results = await Promise.allSettled(
      slots.map((slot) => this.port.request('sessions.unwatch', { sessionId: slot.sessionId })),
    )
    for (const result of results) {
      if (result.status === 'rejected') failed = true
    }
    if (failed) {
      throw new PreviewError('cleanup_failed')
    }
  }

  private async detachSlot(slot: SessionSlot): Promise<void> {
    slot.gen = ++this.nextGen
    this.clearSlotTimer(slot)
    for (const waiter of slot.readyWaiters) waiter()
    slot.readyWaiters.clear()
    this.slotsById.delete(slot.id)
    if (this.slotsBySessionId.get(slot.sessionId) === slot) {
      this.slotsBySessionId.delete(slot.sessionId)
    }
    await this.port.request('sessions.unwatch', { sessionId: slot.sessionId })
  }

  private bufferPreSnapshotBatch(slot: SessionSlot, batch: PatchBatch): void {
    if (slot.pendingOverflowed) return
    if (slot.pendingBeforeSnapshot.length >= MAX_BUFFERED_BATCHES) {
      slot.pendingBeforeSnapshot = []
      slot.pendingOverflowed = true
      return
    }
    slot.pendingBeforeSnapshot.push({
      sessionId: batch.sessionId,
      seq: batch.seq,
      from: firstSeq(batch),
      patches: [...batch.patches],
    })
  }

  private triggerBackgroundRefetch(slot: SessionSlot, gen: number): void {
    void this.fetchSnapshot(slot, 'sessions.snapshot', gen).catch((error: unknown) => {
      if (this.closed || slot.gen !== gen || this.slotsById.get(slot.id) !== slot) return
      this.emit({
        v: 1,
        op: 'error',
        id: slot.id,
        error: toSafeErrorCode(error, 'snapshot_failed'),
      })
    })
  }

  private fetchSnapshot(
    slot: SessionSlot,
    method: 'sessions.open' | 'sessions.snapshot',
    gen = slot.gen,
  ): Promise<void> {
    if (slot.snapshotInFlight && slot.snapshotInFlight.gen === gen) {
      return slot.snapshotInFlight.promise
    }
    this.clearSlotTimer(slot)
    if (slot.incomingLive.length > 0) {
      for (const queued of slot.incomingLive) {
        this.bufferPreSnapshotBatch(slot, queued)
      }
      slot.incomingLive = []
      slot.coalescedPatchCount = 0
    }

    const request =
      method === 'sessions.snapshot' && slot.state !== null
        ? this.port.request('sessions.snapshot', {
            sessionId: slot.sessionId,
            from: slot.older ?? 0,
          })
        : this.port.request(method, { sessionId: slot.sessionId })

    const promise = request
      .then((snapshot) => {
        if (slot.snapshotInFlight?.promise === promise) {
          slot.snapshotInFlight = null
        }
        if (this.closed || slot.gen !== gen || this.slotsById.get(slot.id) !== slot) return
        this.receiveSnapshot(slot, snapshot, gen)
      })
      .catch((error: unknown) => {
        if (slot.snapshotInFlight?.promise === promise) {
          slot.snapshotInFlight = null
        }
        if (this.closed || slot.gen !== gen || this.slotsById.get(slot.id) !== slot) return
        throw error
      })

    slot.snapshotInFlight = { gen, promise }
    return promise
  }

  private receiveSnapshot(slot: SessionSlot, snapshot: SessionSnapshot, gen: number): void {
    if (this.live && snapshot.session.id !== slot.sessionId)
      throw new PreviewError('snapshot_failed')
    let state = threadFromSnapshot(snapshot)
    let seq = snapshot.seq
    const older = snapshot.older
    const partial = older !== null
    const overflowed = slot.pendingOverflowed
    slot.pendingOverflowed = false

    const buffered = sortBatches(slot.pendingBeforeSnapshot)
    slot.pendingBeforeSnapshot = []
    let needsRefetch = overflowed

    for (let i = 0; i < buffered.length; i++) {
      const batch = buffered[i]!
      if (batch.seq <= seq) continue
      if (firstSeq(batch) !== seq + 1) {
        needsRefetch = true
        slot.pendingBeforeSnapshot = buffered.slice(i).filter((item) => item.seq > seq)
        break
      }
      try {
        state = applyPatches(state, batch.patches, { partial })
        seq = batch.seq
      } catch (error) {
        if (error instanceof UnknownEntryError) {
          needsRefetch = true
          slot.pendingBeforeSnapshot = buffered.slice(i + 1).filter((item) => item.seq > seq)
          break
        }
        throw error
      }
    }

    slot.state = state
    slot.seq = seq
    slot.older = older
    slot.forceFullEmit = slot.lastSent === null
    this.notifyReadyWaiters(slot)

    if (needsRefetch) {
      this.triggerBackgroundRefetch(slot, gen)
      return
    }
    this.flushSlot(slot)
  }

  private applyIncomingLiveBatches(slot: SessionSlot): boolean {
    if (!slot.state || slot.incomingLive.length === 0) return false
    if (slot.snapshotInFlight && slot.snapshotInFlight.gen === slot.gen) return false

    const batches = sortBatches(slot.incomingLive)
    slot.incomingLive = []
    slot.coalescedPatchCount = 0

    for (let i = 0; i < batches.length; i++) {
      const batch = batches[i]!
      if (batch.seq <= slot.seq) continue
      if (firstSeq(batch) !== slot.seq + 1) {
        slot.pendingBeforeSnapshot = batches.slice(i).filter((item) => item.seq > slot.seq)
        this.triggerBackgroundRefetch(slot, slot.gen)
        return false
      }
      try {
        const resets = batch.patches.some((patch) => patch.op === 'thread.reset')
        slot.state = applyPatches(slot.state, batch.patches, { partial: slot.older !== null })
        slot.seq = batch.seq
        if (resets) {
          slot.older = null
          slot.forceFullEmit = true
        }
      } catch (error) {
        if (error instanceof UnknownEntryError) {
          slot.pendingBeforeSnapshot = batches.slice(i + 1).filter((item) => item.seq > slot.seq)
          this.triggerBackgroundRefetch(slot, slot.gen)
          return false
        }
        throw error
      }
    }

    this.notifyReadyWaiters(slot)
    return true
  }

  private scheduleFlush(slot: SessionSlot): void {
    if (slot.flushTimer !== null || this.closed) return
    const delay =
      this.activeId === null || this.activeId === slot.id
        ? this.batchWindowMs
        : Math.max(this.batchWindowMs, BACKGROUND_BATCH_WINDOW_MS)
    slot.flushTimer = setTimeout(() => {
      slot.flushTimer = null
      this.flushSlot(slot)
    }, delay)
  }

  private clearSlotTimer(slot: SessionSlot): void {
    if (slot.flushTimer !== null) {
      clearTimeout(slot.flushTimer)
      slot.flushTimer = null
    }
  }

  private flushSlot(slot: SessionSlot, forceFull = false, emitEvenIfUnchanged = false): void {
    this.clearSlotTimer(slot)
    if (this.closed) return
    this.applyIncomingLiveBatches(slot)
    if (slot.suppressEmit || !slot.state) return
    if (slot.snapshotInFlight && slot.snapshotInFlight.gen === slot.gen) return

    const nextSnapshot: SentThreadSnapshot = {
      messages: this.mapper.mapThread(slot.state),
      info: displayInfo(slot.state.session, this.plan.forSession(slot.state.session)),
      running: isRunningStatus(slot.state.session.status),
      more: slot.older !== null,
      queue: mapSessionQueue(slot.state.session.queue),
      paused: slot.state.session.queuePaused,
    }
    if (this.live) {
      const { status, config } = slot.state.session
      const mode = config.find((option) => option.category === 'mode' && option.type === 'select')
      nextSnapshot.info.status = status
      nextSnapshot.info.fullAccess = typeof mode?.value === 'string' && isFullAccessMode(mode.value)
      if (mode && typeof mode.value === 'string') {
        nextSnapshot.info.mode =
          modeLabel(slot.state.session.agentId, mode, mode.value) ?? nextSnapshot.info.mode
      }
    }
    const useFull = forceFull || slot.forceFullEmit
    slot.forceFullEmit = false

    const diff = diffThreadMessages(slot.lastSent, nextSnapshot, useFull)
    if (diff || emitEvenIfUnchanged) {
      if (diff) slot.lastSent = nextSnapshot
      this.emit({
        v: 1,
        op: 'thread',
        id: slot.id,
        from: diff?.from ?? nextSnapshot.messages.length,
        messages: diff?.messages ?? [],
        info: nextSnapshot.info,
        running: nextSnapshot.running,
        more: nextSnapshot.more,
        queue: nextSnapshot.queue,
        paused: nextSnapshot.paused,
      })
    }

    if (this.live) return
    // A side-only patch changes no main messages. Conversely a forced replay of
    // the main thread (watch / page) must not replay an unchanged side history.
    const chat = slot.side.changed(
      slot.state.session,
      slot.state.session.id === slot.sessionId && nextSnapshot.messages.length > 0,
    )
    if (chat) this.emit({ v: 1, op: 'side', id: slot.id, chat })
  }

  private notifyReadyWaiters(slot: SessionSlot): void {
    if (slot.readyWaiters.size === 0) return
    for (const waiter of [...slot.readyWaiters]) {
      waiter()
    }
  }
}
