import { clearTimeout, setTimeout } from 'node:timers'
import type { AgentStatus, HostMethod, HostParams, HostResult } from '@shared/agent-host'
import { harnessOf, isAgentId, isFullAccessMode } from '@shared/agents'
import type { Platform } from '@shared/platform'
import {
  applyPatchInPlace,
  applyPatches,
  coalescePatches,
  isToolContentDigest,
  prependEntries,
  threadFromSnapshot,
  toolContentItems,
  UnknownEntryError,
  type FormField,
  type FormValues,
  type OlderPage,
  type Patch,
  type PatchBatch,
  type PlanEntry,
  type QuestionAnswer,
  type SessionSnapshot,
  type SessionView,
  type ThreadEntry,
  type ThreadState,
} from '@shared/thread'
import { checkedValues } from '../../../src/agent-host/elicitation'
import { checkAnswers } from '../../../src/agent-host/question-answers'
import {
  acceptsPermissionChoice,
  diffThreadMessages,
  displayInfo,
  isRunningStatus,
  mapPendingInterSession,
  mapSessionQueue,
  messageAnchor,
  MessageMapper,
  PreviewError,
  sameWireMessage,
  supportedPermissionOption,
  toSafeErrorCode,
  type AdapterRequest,
  type AdapterResponse,
  type PermissionChoice,
  type SentThreadSnapshot,
  type WireMessage,
} from './protocol'
import { validateMarketBrowserUrl } from './authorization-url'
import { isCollaborationOption, modeLabel, modeLook } from './live-agents'
import { projectInterruption } from './live-recovery'
import { LivePlanPanel, type PlanSessions } from './live-plan-panel'
import { hasReplyCommandInMarkdown } from './live-terminal-binding'
import { NO_RECORDS, RecordReads, type WireRecords } from './records'
import { promptPrefix } from './requests'
import { canReadSession, SideChannel, type SideRequest } from './side'
import { PreviewPlan } from './usage'
import { workingDiff, workingKey, type WorkingProject, type WireWorkingDiff } from './working'

export interface HostRequester {
  request<M extends HostMethod>(method: M, params: HostParams<M>): Promise<HostResult<M>>
}

export type ActiveOptions = Readonly<
  Pick<SessionView, 'id' | 'agentId' | 'origin' | 'projectPath' | 'createdAt' | 'status'> & {
    config: Readonly<SessionView['config']>
    heldOutside: boolean
    switchingProvider: boolean
  }
>

export interface ReplicaManagerOptions {
  port: HostRequester
  projectPath: string | null
  live?: boolean
  openAuthorization?: (url: string) => Promise<boolean>
  computerGeneration?: (sessionId: string) => number | undefined
  reviewCapabilities?: import('./protocol').ReviewCapabilities
  isChild?: (parentId: string, childId: string) => boolean
  planSessions?: PlanSessions
  working?: WorkingProject
  emit: (response: AdapterResponse) => void
  batchWindowMs?: number
  maxCoalescedPatches?: number
}

const DEFAULT_BATCH_WINDOW_MS = 16
const BACKGROUND_BATCH_WINDOW_MS = 32
const HIDDEN_WINDOW_BATCH_MS = 250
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
      patch.changes.queuePaused !== undefined ||
      patch.changes.pendingInterSession !== undefined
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

// Resolve field and option indexes only against the bound host schema. The
// desktop cannot supply arbitrary keys, raw enum values or nested objects.
function formValues(fields: FormField[], answers: QuestionAnswer[]): FormValues {
  const pairs = answers.map(({ question, choices, text }): [string, FormValues[string]] => {
    const field = fields[question]!
    switch (field.type) {
      case 'boolean':
        return [field.key, choices[0] === 0]
      case 'choice':
        return [field.key, field.choices[choices[0]!]!.value]
      case 'choices':
        return [field.key, choices.map((i) => field.choices[i]!.value)]
      case 'number': {
        const value = Number(text)
        if (
          !/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(text!.trim()) ||
          !Number.isFinite(value) ||
          (Number.isInteger(value) && !Number.isSafeInteger(value))
        )
          throw new PreviewError('invalid_permission_form')
        return [field.key, value]
      }
      case 'text':
        return [field.key, text!]
    }
  })
  return checkedValues(fields, Object.fromEntries(pairs))
}

// A partial replica ignores updates outside the loaded pages. The header still
// owns the latest plan there until the page containing it arrives.
function patchEarlierPlan(plan: PlanEntry | null, patches: Patch[]): PlanEntry | null {
  if (!plan) return null
  for (const patch of patches) {
    if (patch.op === 'thread.reset') return null
    if (patch.op === 'entry.update' && patch.id === plan.id) {
      plan = { ...plan, ...patch.changes } as PlanEntry
    }
  }
  return plan
}

interface SessionSlot {
  readonly permissionReplies: Map<string, string>
  readonly entryAnchors: Map<string, string>
  replyAnchorState: ThreadState | null
  replyByAnchor: Map<string, string | null>
  readonly id: number
  readonly sessionId: string
  gen: number
  state: ThreadState | null
  seq: number
  older: number | null
  earlierPlan: PlanEntry | null
  planPanel: LivePlanPanel | undefined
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
  private readonly openAuthorization: ((url: string) => Promise<boolean>) | undefined
  private readonly mapper: MessageMapper
  private readonly planSessions: PlanSessions | undefined
  private readonly working: WorkingProject | undefined
  private readonly plans = new Map<string, PreviewPlan>()
  private readonly emit: (response: AdapterResponse) => void
  private readonly batchWindowMs: number
  private readonly maxCoalescedPatches: number
  private readonly slotsById = new Map<number, SessionSlot>()
  private readonly slotsBySessionId = new Map<string, SessionSlot>()
  private activeId: number | null = null
  private windowVisible = true
  private nextGen = 0
  private closed = false

  constructor(options: ReplicaManagerOptions) {
    this.port = options.port
    this.live = options.live === true
    this.openAuthorization =
      this.live && typeof options.openAuthorization === 'function'
        ? options.openAuthorization
        : undefined
    this.planSessions = this.live ? options.planSessions : undefined
    this.mapper = new MessageMapper(
      options.projectPath,
      this.live,
      !!this.openAuthorization,
      options.computerGeneration,
      options.reviewCapabilities,
      options.isChild,
    )
    this.working = options.working?.project === options.projectPath ? options.working : undefined
    this.emit = options.emit
    this.batchWindowMs = options.batchWindowMs ?? DEFAULT_BATCH_WINDOW_MS
    this.maxCoalescedPatches = options.maxCoalescedPatches ?? DEFAULT_MAX_COALESCED_PATCHES
  }

  setWindowVisible(visible: boolean): void {
    if (this.closed || this.windowVisible === visible) return
    this.windowVisible = visible
    for (const slot of this.slotsById.values()) {
      if (slot.flushTimer === null) continue
      this.clearSlotTimer(slot)
      if (visible) this.flushSlot(slot)
      else this.scheduleFlush(slot)
    }
  }

  receiveAgentStatus(status: AgentStatus, initial = false): void {
    if (this.closed) return
    if (
      this.live
        ? !isAgentId(status.id) || harnessOf(status.id) === 'fake-agent'
        : status.id !== 'fake-agent'
    )
      return
    const plan = this.plans.get(status.id) ?? new PreviewPlan(status.id)
    this.plans.set(status.id, plan)
    if (!plan.update(status, initial)) return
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

  refreshPlanTime(sessionId: string): void {
    const slot = this.slotsBySessionId.get(sessionId)
    // The exact turn timestamp may arrive in a summary after the idle patch.
    if (slot?.state && slot.lastSent?.info.taskPlan?.current) this.scheduleFlush(slot)
  }

  refreshChildLinks(parentId: string): void {
    const slot = this.slotsBySessionId.get(parentId)
    if (!slot?.state) return
    // A directory update changes the projection even if a text append is the only queued patch.
    slot.state = { ...slot.state }
    this.scheduleFlush(slot)
  }

  showsChild(parentId: string, childId: string): boolean {
    const slot = this.slotsBySessionId.get(parentId)
    return (
      !slot?.suppressEmit &&
      !!slot?.lastSent?.messages.some(
        (message) => message.kind === 'subagent' && message.sessionId === childId,
      )
    )
  }

  // A provider prompt is only a lookup key. The excerpt comes from an already displayed message.
  requestContext(id: number) {
    const slot = this.slotsById.get(id)
    const visible = slot?.suppressEmit ? undefined : slot?.lastSent
    const prompts = new Set<string>()
    for (const message of visible?.messages ?? []) {
      if (message.kind === 'user') prompts.add(promptPrefix(message.text))
    }
    return { prompts, running: visible?.running === true }
  }

  sessionProjectPath(id: number): string | undefined {
    return this.slotsById.get(id)?.state?.session.projectPath
  }

  findEntry(id: number, entryId: string): ThreadEntry | undefined {
    const slot = this.slotsById.get(id)
    if (!slot || this.closed || slot.suppressEmit) return undefined
    return slot.state?.byId[entryId]
  }

  activeOptions(id: number): ActiveOptions | undefined {
    const slot = this.slotsById.get(id)
    if (!this.live || this.closed || !slot || slot.suppressEmit || !slot.lastSent) return
    // A queued config patch may remove a choice or expose a gap before the next paint.
    this.applyIncomingLiveBatches(slot)
    if (slot.snapshotInFlight || slot.pendingOverflowed || slot.pendingBeforeSnapshot.length) return
    const session = slot.state?.session
    if (!session || session.id !== slot.sessionId) return
    const { agentId, origin, projectPath, createdAt, status, config } = session
    return {
      id: session.id,
      agentId,
      origin,
      projectPath,
      createdAt,
      status,
      config,
      heldOutside: session.heldOutside === true,
      switchingProvider: session.pendingProvider != null,
    }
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

  subagentAllows(id: number, sessionId: string, cancel: boolean): boolean {
    const session = this.liveSlot(id, sessionId)?.state.session
    if (session?.origin !== 'subagent') return false
    const worker = session.subagent?.swarmMember
    return (
      (cancel && session.subagent?.canCancel === true) ||
      (worker?.directPromptable === true && worker.killed !== true)
    )
  }

  /**
   * Resolves an opaque live message anchor in the currently visible replica to its unique
   * non-streaming agent entry id. Rejects fake, stale, detached, non-agent or ambiguous anchors.
   */
  forkReplyEntry(id: number, sessionId: string, anchor: string): string | undefined {
    if (!this.live || this.closed || !/^[a-f0-9]{64}$/.test(anchor)) return undefined
    const slot = this.slotsById.get(id)
    if (!slot || slot.sessionId !== sessionId || this.slotsBySessionId.get(sessionId) !== slot)
      return undefined
    if (slot.suppressEmit || !slot.lastSent) return undefined
    this.applyIncomingLiveBatches(slot)
    if (slot.snapshotInFlight || slot.pendingOverflowed || slot.pendingBeforeSnapshot.length)
      return undefined
    const state = slot.state
    if (!state || state.session.id !== slot.sessionId) return undefined

    let paintedMatches = 0
    for (const message of slot.lastSent.messages) {
      if (message.kind === 'assistant' && message.anchor === anchor) {
        if (++paintedMatches > 1) return undefined
      }
    }
    if (paintedMatches !== 1) return undefined

    if (slot.replyAnchorState !== state) {
      const byAnchor = new Map<string, string | null>()
      for (const entryId of state.order) {
        const entry = state.byId[entryId]
        if (entry?.kind !== 'agent' || entry.streaming || entry.markdown.length === 0) continue
        let key = slot.entryAnchors.get(entryId)
        if (key === undefined) {
          key = messageAnchor(slot.sessionId, entryId)
          slot.entryAnchors.set(entryId, key)
        }
        byAnchor.set(key, byAnchor.has(key) ? null : entryId)
      }
      slot.replyByAnchor = byAnchor
      slot.replyAnchorState = state
    }

    const entryId = slot.replyByAnchor.get(anchor)
    if (!entryId) return undefined
    const entry = state.byId[entryId]
    return entry?.kind === 'agent' && !entry.streaming && entry.markdown.length > 0
      ? entryId
      : undefined
  }

  /**
   * Verifies that `command` matches a complete runnable shell code block in the currently visible,
   * synced, non-streaming, unique assistant agent message identified by `anchor`. Rejects user
   * messages, notices, streaming or unsynced replies, non-shell fences, and partial substrings.
   */
  hasReplyCommand(
    id: number,
    sessionId: string,
    anchor: string,
    command: string,
    platform: Platform,
  ): boolean {
    if (!/^[a-f0-9]{64}$/.test(anchor) || typeof command !== 'string') return false
    const active = this.liveSlot(id, sessionId)
    if (!active) return false
    const entryId = this.forkReplyEntry(id, sessionId, anchor)
    if (!entryId) return false
    const entry = active.state.byId[entryId]
    if (!entry || entry.kind !== 'agent' || entry.streaming || entry.markdown.length === 0) {
      return false
    }
    let painted: WireMessage | undefined
    for (const message of active.lastSent.messages) {
      if (message.anchor !== anchor) continue
      if (painted !== undefined || message.kind !== 'assistant') return false
      painted = message
    }
    if (!painted || painted.kind !== 'assistant' || painted.text !== entry.markdown) return false
    return hasReplyCommandInMarkdown(entry.markdown, command, platform)
  }

  private liveSlot(
    id: number,
    sessionId: string,
  ): { slot: SessionSlot; state: ThreadState; lastSent: SentThreadSnapshot } | undefined {
    if (!this.live || this.closed) return undefined
    const slot = this.slotsById.get(id)
    if (!slot || slot.sessionId !== sessionId || this.slotsBySessionId.get(sessionId) !== slot)
      return undefined
    if (slot.suppressEmit || !slot.lastSent) return undefined
    this.applyIncomingLiveBatches(slot)
    if (
      slot.snapshotInFlight ||
      slot.pendingOverflowed ||
      slot.pendingBeforeSnapshot.length ||
      slot.forceFullEmit
    )
      return undefined
    const state = slot.state
    if (
      !state ||
      state.session.id !== slot.sessionId ||
      !isAgentId(state.session.agentId) ||
      harnessOf(state.session.agentId) === 'fake-agent'
    )
      return undefined
    return { slot, state, lastSent: slot.lastSent }
  }

  /**
   * Resolves an opaque live message anchor in the currently visible replica to its unique
   * projected review entry. Rejects ordinary tools, stale or reset replicas, and ambiguous anchors.
   */
  reviewEntry(id: number, sessionId: string, anchor: string): ThreadEntry | undefined {
    if (!/^[a-f0-9]{64}$/.test(anchor)) return undefined
    const active = this.liveSlot(id, sessionId)
    if (!active) return undefined
    const { slot, state, lastSent } = active

    let painted: WireMessage | undefined
    for (const message of lastSent.messages) {
      if (message.anchor !== anchor) continue
      if (painted !== undefined || message.kind !== 'tool' || !message.info?.review)
        return undefined
      painted = message
    }
    if (!painted) return undefined

    let matched: ThreadEntry | undefined
    for (const entryId of state.order) {
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) continue
      let key = slot.entryAnchors.get(entryId)
      if (key === undefined) {
        key = messageAnchor(slot.sessionId, entryId)
        slot.entryAnchors.set(entryId, key)
      }
      if (key !== anchor) continue
      if (matched !== undefined) return undefined
      matched = entry
    }
    if (!matched) return undefined

    const current = this.mapper.review(matched, slot.sessionId)
    if (!current || current.kind !== 'tool' || !current.info?.review) return undefined
    return sameWireMessage(painted, current) ? matched : undefined
  }

  private entryAnchor(slot: SessionSlot, entryId: string): string {
    let key = slot.entryAnchors.get(entryId)
    if (key === undefined) {
      key = messageAnchor(slot.sessionId, entryId)
      slot.entryAnchors.set(entryId, key)
    }
    return key
  }

  /**
   * Returns the row's current replica session view when its interruption timestamp and reason
   * still match the most recent painted projection. For in-process Node services only.
   */
  recoverySession(id: number, sessionId: string): SessionView | undefined {
    const active = this.liveSlot(id, sessionId)
    if (!active) return undefined
    const { state, lastSent } = active
    const projected = lastSent.info.interruption ?? null
    const current = projectInterruption(state.session)
    if (projected === null && current === null) return state.session
    if (!projected || !current) return undefined
    if (current.at !== projected.at || current.reason !== projected.reason) return undefined
    return state.session
  }

  /**
   * Checks whether any currently projected `user` or `assistant` message in the row's live
   * replica satisfies `matchText`. Rejects hidden tools, unpaged history, stale or detached
   * replicas, and fake-agent sessions without exposing raw message text outside Node.
   */
  hasPaintedMessageMatch(
    id: number,
    sessionId: string,
    matchText: (text: string) => boolean,
  ): boolean {
    const active = this.liveSlot(id, sessionId)
    if (!active) return false
    for (const message of active.lastSent.messages) {
      if (message.kind !== 'user' && message.kind !== 'assistant') continue
      if (message.text && matchText(message.text)) return true
    }
    return false
  }

  /**
   * Resolves a closing non-streaming assistant anchor in the currently visible replica to the
   * complete set of completed edit tool entry IDs for that single user turn (after the previous
   * user message up to before the next user message, including trailing tools). Rejects stale,
   * truncated, cross-turn, incomplete, or ambiguous anchors. For in-process Node services only.
   */
  turnTools(
    id: number,
    sessionId: string,
    anchor: string,
  ): { sessionId: string; toolIds: string[] } | undefined {
    if (!/^[a-f0-9]{64}$/.test(anchor)) return undefined
    const active = this.liveSlot(id, sessionId)
    if (!active) return undefined
    const { slot, state, lastSent } = active

    let paintedReplyIx = -1
    for (let i = 0; i < lastSent.messages.length; i++) {
      const message = lastSent.messages[i]!
      if (message.anchor !== anchor) continue
      if (paintedReplyIx !== -1) return undefined
      paintedReplyIx = i
    }
    if (paintedReplyIx === -1) return undefined
    const paintedReply = lastSent.messages[paintedReplyIx]!
    if (paintedReply.kind !== 'assistant' || paintedReply.text.trim().length === 0) {
      return undefined
    }

    let paintedPrevUserIx = -1
    for (let i = paintedReplyIx - 1; i >= 0; i--) {
      if (lastSent.messages[i]!.kind === 'user') {
        paintedPrevUserIx = i
        break
      }
    }
    const paintedTurnStart = paintedPrevUserIx >= 0 ? paintedPrevUserIx + 1 : 0
    let paintedTurnEnd = lastSent.messages.length
    let paintedHasNextUser = false
    for (let i = paintedReplyIx + 1; i < lastSent.messages.length; i++) {
      const next = lastSent.messages[i]!
      if (next.kind === 'user') {
        paintedTurnEnd = i
        paintedHasNextUser = true
        break
      }
      if (next.kind === 'assistant' && next.text.trim().length > 0) return undefined
    }
    if (
      !paintedHasNextUser &&
      (lastSent.running ||
        isRunningStatus(state.session.status) ||
        state.session.status === 'starting' ||
        lastSent.messages.some((m) => m.kind === 'permission' && m.approved === null))
    ) {
      return undefined
    }

    const paintedVisibleByAnchor = new Map<string, WireMessage>()
    const paintedChangedToolAnchors = new Set<string>()
    for (let i = paintedTurnStart; i < paintedTurnEnd; i++) {
      const message = lastSent.messages[i]!
      if (!message.anchor || paintedVisibleByAnchor.has(message.anchor)) return undefined
      paintedVisibleByAnchor.set(message.anchor, message)
      if (
        message.kind === 'tool' &&
        message.info &&
        !message.info.review &&
        message.info.status === 'completed' &&
        message.info.changes.length > 0
      ) {
        paintedChangedToolAnchors.add(message.anchor)
      }
    }
    if (paintedChangedToolAnchors.size === 0) return undefined

    let replyEntryIx = -1
    for (let i = 0; i < state.order.length; i++) {
      const entryId = state.order[i]!
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) continue
      if (this.entryAnchor(slot, entryId) !== anchor) continue
      if (replyEntryIx !== -1) return undefined
      replyEntryIx = i
    }
    if (replyEntryIx === -1) return undefined
    const replyEntry = state.byId[state.order[replyEntryIx]!]
    if (
      !replyEntry ||
      replyEntry.kind !== 'agent' ||
      replyEntry.streaming ||
      replyEntry.markdown.trim().length === 0 ||
      replyEntry.markdown !== paintedReply.text
    ) {
      return undefined
    }

    let prevUserIx = -1
    for (let i = replyEntryIx - 1; i >= 0; i--) {
      const entryId = state.order[i]!
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) return undefined
      if (entry.kind === 'user' && !entry.approval) {
        prevUserIx = i
        break
      }
    }
    if (prevUserIx === -1) {
      if (slot.older !== null || paintedPrevUserIx !== -1) return undefined
    } else {
      if (paintedPrevUserIx < 0) return undefined
      const prevUser = state.byId[state.order[prevUserIx]!]!
      if (lastSent.messages[paintedPrevUserIx]!.anchor !== this.entryAnchor(slot, prevUser.id)) {
        return undefined
      }
    }
    const entryTurnStart = prevUserIx >= 0 ? prevUserIx + 1 : 0

    let nextUserIx = state.order.length
    for (let i = replyEntryIx + 1; i < state.order.length; i++) {
      const entryId = state.order[i]!
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) return undefined
      if (entry.kind === 'user' && !entry.approval) {
        nextUserIx = i
        break
      }
    }
    if (nextUserIx < state.order.length) {
      if (!paintedHasNextUser) return undefined
      const nextUser = state.byId[state.order[nextUserIx]!]!
      if (lastSent.messages[paintedTurnEnd]!.anchor !== this.entryAnchor(slot, nextUser.id)) {
        return undefined
      }
    } else if (paintedHasNextUser) {
      return undefined
    }

    const toolIds: string[] = []
    const seenAnchors = new Set<string>()
    const matchedChangedAnchors = new Set<string>()
    for (let i = entryTurnStart; i < nextUserIx; i++) {
      const entryId = state.order[i]!
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) return undefined
      const key = this.entryAnchor(slot, entryId)
      if (seenAnchors.has(key)) return undefined
      seenAnchors.add(key)

      if (entry.kind === 'agent') {
        if (entry.streaming) return undefined
        if (i > replyEntryIx && entry.markdown.trim().length > 0) return undefined
        continue
      }
      if (entry.kind === 'notice' && !entry.dismissed && i > replyEntryIx) {
        const mapped = this.mapper.entry(entry, slot.sessionId)
        if (mapped?.kind === 'assistant' && mapped.text.trim().length > 0) return undefined
        continue
      }
      if (entry.kind !== 'tool') continue
      if (entry.permission !== null) return undefined
      const hasDiff = toolContentItems(entry).some((item) =>
        isToolContentDigest(item) ? item.of === 'diff' : item.type === 'diff',
      )
      const isEditKind =
        entry.toolKind === 'edit' || entry.toolKind === 'delete' || entry.toolKind === 'move'
      if (!isEditKind && !hasDiff) continue
      if (entry.status === 'pending' || entry.status === 'in_progress') return undefined
      if (entry.status !== 'completed') continue

      const painted = paintedVisibleByAnchor.get(key)
      const current = this.mapper.entry(entry, slot.sessionId)
      if (!painted || !current || !sameWireMessage(painted, current)) return undefined
      toolIds.push(entry.id)
      if (paintedChangedToolAnchors.has(key)) {
        matchedChangedAnchors.add(key)
      }
    }
    if (toolIds.length === 0 || matchedChangedAnchors.size !== paintedChangedToolAnchors.size) {
      return undefined
    }
    return { sessionId: slot.sessionId, toolIds }
  }

  /**
   * Resolves a currently visible, synced, real non-fake user message anchor to its raw
   * `ThreadEntry`. Rejects detached/wrong rows, stale or unsynced threads, non-user/approval
   * entries, altered content, incomplete projections, and ambiguous anchors. Node-only.
   */
  rewindTarget(
    id: number,
    sessionId: string,
    anchor: string,
  ): { sessionId: string; entry: ThreadEntry } | undefined {
    if (!/^[a-f0-9]{64}$/.test(anchor)) return undefined
    const active = this.liveSlot(id, sessionId)
    if (!active) return undefined
    const { slot, state, lastSent } = active

    let paintedIx = -1
    for (let i = 0; i < lastSent.messages.length; i++) {
      const message = lastSent.messages[i]!
      if (message.anchor !== anchor) continue
      if (paintedIx !== -1) return undefined
      paintedIx = i
    }
    if (paintedIx === -1) return undefined
    const painted = lastSent.messages[paintedIx]!
    if (painted.kind !== 'user' || painted.text.length === 0) return undefined

    let matchedIx = -1
    for (let i = 0; i < state.order.length; i++) {
      const entryId = state.order[i]!
      const entry = state.byId[entryId]
      if (!entry || entry.id !== entryId) return undefined
      if (this.entryAnchor(slot, entryId) !== anchor) continue
      if (matchedIx !== -1) return undefined
      matchedIx = i
    }
    if (matchedIx === -1) return undefined
    const matched = state.byId[state.order[matchedIx]!]!
    if (matched.kind !== 'user' || matched.approval) return undefined

    const current = this.mapper.entry(matched, slot.sessionId)
    if (!current || current.kind !== 'user' || current.text.length === 0) return undefined
    if (!sameWireMessage(painted, current)) return undefined

    const currentMessages = this.mapper.mapThread(state)
    if (currentMessages.length !== lastSent.messages.length) return undefined
    if (currentMessages[paintedIx]?.anchor !== anchor) return undefined
    for (let i = paintedIx; i < currentMessages.length; i++) {
      if (!sameWireMessage(lastSent.messages[i]!, currentMessages[i]!)) return undefined
    }
    return { sessionId: slot.sessionId, entry: matched }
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
      permissionReplies: new Map(),
      entryAnchors: new Map(),
      replyAnchorState: null,
      replyByAnchor: new Map(),
      id,
      sessionId,
      gen: ++this.nextGen,
      state: null,
      seq: 0,
      older: null,
      earlierPlan: null,
      planPanel: this.planSessions ? new LivePlanPanel(this.planSessions) : undefined,
      pendingBeforeSnapshot: [],
      pendingOverflowed: false,
      incomingLive: [],
      coalescedPatchCount: 0,
      snapshotInFlight: null,
      pageInFlight: null,
      contextInFlight: false,
      records: new RecordReads(),
      workingReads: new Set(),
      side: new SideChannel(this.live),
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
    return this.port.request('sessions.show', { sessionIds, focused: true, reminders: true })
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
      await this.port.request('sessions.show', { sessionIds: [], focused: true, reminders: true })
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

    await this.port.request('sessions.show', {
      sessionIds: [slot.sessionId],
      focused: true,
      reminders: true,
    })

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
      !session ||
      session.id !== slot.sessionId ||
      !canReadSession(session, this.live) ||
      session.status !== 'ready' ||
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
        const plan = slot.earlierPlan
        const entries = plan
          ? page.entries.map((entry) => (entry.id === plan.id ? plan : entry))
          : page.entries
        slot.state = prependEntries(slot.state, entries)
        if (plan && (slot.state.byId[plan.id] || page.older === null)) slot.earlierPlan = null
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
  hasPermissionEntry(id: number, entryId: string, request?: string): boolean {
    const entry = this.slotsById.get(id)?.state?.byId[entryId]
    if (request !== undefined)
      return (
        entry?.kind === 'tool' && entry.id === entryId && entry.permission?.requestId === request
      )
    return entry?.kind === 'tool' && (entry.permission !== null || entry.permissionResult !== null)
  }

  /** Old clients can only answer once. Explicit choices are bound to one live request. */
  async respondPermission(
    id: number,
    entryId: string,
    choice: boolean | PermissionChoice,
    canOpenAuthorization?: () => boolean,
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
    if (!entry || entry.id !== entryId || entry.kind !== 'tool' || entry.permission === null) {
      throw new PreviewError('permission_not_pending')
    }
    const { requestId, options } = entry.permission
    if (typeof choice !== 'boolean' && choice.request !== requestId) {
      throw new PreviewError('permission_request_mismatch')
    }
    if (this.live) {
      if (
        typeof choice === 'boolean' ||
        slot.suppressEmit ||
        slot.state?.session.id !== slot.sessionId ||
        this.slotsBySessionId.get(slot.sessionId) !== slot
      )
        throw new PreviewError('permission_request_mismatch')
      const card = this.mapper.permission(entry, slot.sessionId)
      if (card.unsupported) throw new PreviewError('permission_unsupported')
      const painted = slot.lastSent?.messages.filter(
        (m) => m.kind === 'permission' && m.request === requestId,
      )
      if (
        painted?.length !== 1 ||
        !sameWireMessage(painted[0]!, card) ||
        !card.binding ||
        card.binding !== choice.binding
      )
        throw new PreviewError('permission_request_mismatch')
      if (slot.permissionReplies.has(requestId))
        throw new PreviewError('permission_already_answered')
      const params: HostParams<'permissions.respond'> = { sessionId: slot.sessionId, requestId }
      const { questions, elicitation } = entry.permission
      let authorizationUrl: string | null = null
      if (questions) {
        if (!choice.answers || choice.option !== undefined || choice.note !== undefined)
          throw new PreviewError('invalid_permission_answers')
        try {
          checkAnswers(questions, choice.answers)
        } catch {
          throw new PreviewError('invalid_permission_answers')
        }
        params.answers = choice.answers
      } else {
        const picked = card.options?.find((o) => o.id === choice.option)
        if (!picked || choice.answers !== undefined)
          throw new PreviewError('permission_option_missing')
        if (elicitation?.kind === 'form' && picked.kind === 'allow_once') {
          if (!choice.fields || choice.note !== undefined || !card.questions)
            throw new PreviewError('invalid_permission_form')
          try {
            checkAnswers(card.questions, choice.fields)
            params.values = formValues(elicitation.fields, choice.fields)
          } catch {
            throw new PreviewError('invalid_permission_form')
          }
        } else {
          if (choice.fields !== undefined) throw new PreviewError('invalid_permission_form')
          if (choice.note !== undefined && !picked.note)
            throw new PreviewError('invalid_permission_note')
          if (elicitation?.kind === 'url' || card.authorization !== undefined) {
            if (
              elicitation?.kind !== 'url' ||
              card.authorization === undefined ||
              typeof card.authorization.server !== 'string' ||
              !card.authorization.server.trim() ||
              card.quickActions ||
              card.form !== undefined ||
              card.questions !== undefined ||
              entry.permission.plan !== undefined ||
              (elicitation as { fields?: unknown }).fields !== undefined ||
              picked.note ||
              choice.note !== undefined ||
              (picked.kind !== 'allow_once' && picked.kind !== 'reject_once') ||
              (entry.elicitation !== undefined &&
                (entry.elicitation.kind !== 'url' ||
                  entry.elicitation.server !== elicitation.server ||
                  (entry.elicitation.url !== undefined &&
                    entry.elicitation.url !== elicitation.url)))
            ) {
              throw new PreviewError('permission_unsupported')
            }
            if (picked.kind === 'allow_once') {
              if (!card.authorization.canOpen || !this.openAuthorization) {
                throw new PreviewError('permission_unsupported')
              }
              const safeUrl = validateMarketBrowserUrl(elicitation.url)
              const parsed = safeUrl ? URL.parse(safeUrl) : null
              if (
                !safeUrl ||
                !parsed ||
                !card.authorization.origin ||
                parsed.origin !== card.authorization.origin
              ) {
                throw new PreviewError('permission_unsupported')
              }
              authorizationUrl = safeUrl
            }
          }
          params.optionId = picked.id
          if (choice.note !== undefined) params.note = choice.note
        }
      }
      const launcher = authorizationUrl ? this.openAuthorization : undefined
      const slotGen = slot.gen
      const sessionId = slot.sessionId
      // A second click can reach the adapter before the settling patch does.
      slot.permissionReplies.set(requestId, entryId)
      try {
        await this.port.request('permissions.respond', params)
      } catch (error) {
        slot.permissionReplies.delete(requestId)
        throw error
      }
      if (authorizationUrl) {
        // The host has already accepted allow_once; never release the reply lock
        // or re-open if session state changed or the system browser fails to launch.
        if (this.closed) throw new PreviewError('session_closed')
        const currentEntry = slot.state?.byId[entryId]
        const settledWithoutAllow =
          currentEntry?.kind === 'tool' &&
          currentEntry.permissionResult !== null &&
          (currentEntry.permissionResult === 'cancelled' ||
            currentEntry.permissionResult === 'withdrawn' ||
            currentEntry.permissionResult.kind !== 'allow_once')
        if (
          !launcher ||
          this.slotsById.get(id) !== slot ||
          slot.gen !== slotGen ||
          this.slotsBySessionId.get(sessionId) !== slot ||
          slot.state?.session.id !== sessionId ||
          slot.suppressEmit ||
          settledWithoutAllow ||
          (canOpenAuthorization && !canOpenAuthorization())
        ) {
          throw new PreviewError('permission_browser_failed')
        }
        let opened: boolean
        try {
          opened = (await launcher(authorizationUrl)) === true
        } catch {
          opened = false
        }
        if (!opened) {
          throw new PreviewError('permission_browser_failed')
        }
      }
      return
    }
    if (
      typeof choice !== 'boolean' &&
      (choice.note !== undefined ||
        choice.fields !== undefined ||
        choice.answers !== undefined ||
        choice.binding !== undefined)
    )
      throw new PreviewError('permission_unsupported')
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
    let earlierPlan = snapshot.plan ?? null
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
        earlierPlan = patchEarlierPlan(earlierPlan, batch.patches)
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
    slot.earlierPlan = earlierPlan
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

  private applyIncomingLiveBatches(slot: SessionSlot): string {
    if (!slot.state || slot.incomingLive.length === 0) return ''
    if (slot.snapshotInFlight && slot.snapshotInFlight.gen === slot.gen) return ''

    const batches = sortBatches(slot.incomingLive)
    slot.incomingLive = []
    slot.coalescedPatchCount = 0
    let appended = ''

    for (let i = 0; i < batches.length; i++) {
      const batch = batches[i]!
      if (batch.seq <= slot.seq) continue
      if (firstSeq(batch) !== slot.seq + 1) {
        slot.pendingBeforeSnapshot = batches.slice(i).filter((item) => item.seq > slot.seq)
        this.triggerBackgroundRefetch(slot, slot.gen)
        return ''
      }
      try {
        const resets = batch.patches.some((patch) => patch.op === 'thread.reset')
        const state = slot.state
        const tailId = state.order.at(-1)
        const tail =
          tailId !== undefined && Object.hasOwn(state.byId, tailId) ? state.byId[tailId] : undefined
        if (
          this.live &&
          batch.patches.every((patch) => {
            if (patch.op === 'session.update') return !('id' in patch.changes)
            if (patch.op === 'entry.appendOutput')
              return patch.id === tailId && tail?.kind === 'tool'
            return (
              patch.op === 'entry.appendText' &&
              patch.id === tailId &&
              (tail?.kind === 'agent' || tail?.kind === 'thought' || tail?.kind === 'compaction')
            )
          })
        ) {
          // Only these patches leave the projected prefix intact. Keep the
          // replica's index and state identity, replacing the session view as needed.
          for (const patch of batch.patches) {
            state.session = applyPatchInPlace(state, patch).session
            if (patch.op === 'entry.appendText') appended += patch.text
            if (patch.op !== 'session.update') slot.replyAnchorState = null
          }
        } else {
          slot.state = applyPatches(slot.state, batch.patches, { partial: slot.older !== null })
        }
        slot.earlierPlan = patchEarlierPlan(slot.earlierPlan, batch.patches)
        slot.seq = batch.seq
        if (resets) {
          slot.older = null
          slot.forceFullEmit = true
        }
      } catch (error) {
        if (error instanceof UnknownEntryError) {
          slot.pendingBeforeSnapshot = batches.slice(i + 1).filter((item) => item.seq > slot.seq)
          this.triggerBackgroundRefetch(slot, slot.gen)
          return ''
        }
        throw error
      }
    }

    this.notifyReadyWaiters(slot)
    return appended
  }

  private scheduleFlush(slot: SessionSlot): void {
    if (slot.flushTimer !== null || this.closed) return
    const background = this.activeId !== null && this.activeId !== slot.id
    const delay = Math.max(
      this.batchWindowMs,
      background ? BACKGROUND_BATCH_WINDOW_MS : 0,
      this.windowVisible ? 0 : HIDDEN_WINDOW_BATCH_MS,
    )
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
    const appended = this.applyIncomingLiveBatches(slot)
    if (slot.suppressEmit || !slot.state) return
    if (slot.snapshotInFlight && slot.snapshotInFlight.gen === slot.gen) return

    const plan = this.plans.get(slot.state.session.agentId)
    const pendingInterSession = mapPendingInterSession(slot.state.session.pendingInterSession)
    const hadPendingInterSession = (slot.lastSent?.pendingInterSession?.length ?? 0) > 0
    const info = displayInfo(
      slot.state.session,
      plan?.forSession(slot.state.session),
      plan?.accountKind,
    )
    const useFull = forceFull || slot.forceFullEmit
    const tail =
      !useFull && slot.lastSent
        ? this.mapper.reuseThread(slot.state, slot.lastSent, info, slot.earlierPlan, appended)
        : null
    const nextSnapshot: SentThreadSnapshot = {
      messages:
        tail && slot.lastSent
          ? slot.lastSent.messages
          : this.mapper.mapThread(slot.state, info, slot.earlierPlan, slot.planPanel),
      info,
      running: isRunningStatus(slot.state.session.status),
      more: slot.older !== null,
      queue: mapSessionQueue(slot.state.session.queue, this.live),
      paused: slot.state.session.queuePaused,
      ...(pendingInterSession.length > 0 ? { pendingInterSession } : {}),
    }
    if (info.taskPlan?.current && slot.planPanel) {
      const stoppedAt = nextSnapshot.running
        ? undefined
        : slot.planPanel.stoppedAt(slot.state, info.taskPlan.updatedAt)
      if (stoppedAt !== info.taskPlan.stoppedAt) {
        // Reusable tails share the previous snapshot, so never mutate its metadata.
        info.taskPlan = { ...info.taskPlan }
        if (stoppedAt === undefined) delete info.taskPlan.stoppedAt
        else info.taskPlan.stoppedAt = stoppedAt
      }
    }
    if (this.live) {
      for (const [request, id] of slot.permissionReplies) {
        const entry = slot.state.byId[id]
        if (entry?.kind !== 'tool' || entry.permission?.requestId !== request)
          slot.permissionReplies.delete(request)
      }
      const { agentId, status, config } = slot.state.session
      const collaboration = config.find((option) => isCollaborationOption(agentId, option))
      if (collaboration) nextSnapshot.info.collaboration = collaboration.value
      const mode = config.find((option) => option.category === 'mode' && option.type === 'select')
      nextSnapshot.info.status = status
      nextSnapshot.info.fullAccess =
        typeof mode?.value === 'string' && isFullAccessMode(mode.value, agentId)
      if (mode && typeof mode.value === 'string') {
        nextSnapshot.info.mode =
          modeLabel(slot.state.session.agentId, mode, mode.value) ?? nextSnapshot.info.mode
        nextSnapshot.info.modeLook = modeLook(mode.value, agentId)
      }
    }
    slot.forceFullEmit = false

    const diff =
      tail && tail !== 'unchanged'
        ? tail
        : diffThreadMessages(slot.lastSent, nextSnapshot, useFull, this.live)
    if (diff || emitEvenIfUnchanged) {
      if (diff) slot.lastSent = nextSnapshot
      this.emit({
        v: 1,
        op: 'thread',
        id: slot.id,
        from: diff?.from ?? nextSnapshot.messages.length,
        // Snapshot arrays are private: subsequent appends replace the tail slot.
        messages:
          this.live && diff?.messages === nextSnapshot.messages
            ? diff.messages.slice()
            : (diff?.messages ?? []),
        ...(diff?.append ? { append: diff.append } : {}),
        info: nextSnapshot.info,
        running: nextSnapshot.running,
        more: nextSnapshot.more,
        queue: nextSnapshot.queue,
        paused: nextSnapshot.paused,
        ...(pendingInterSession.length > 0 || hadPendingInterSession
          ? { pendingInterSession }
          : {}),
      })
    }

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
