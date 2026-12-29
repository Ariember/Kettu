// Session management and runtime controls over the `sessions` desktop service:
// covers the 17 upstream sessions.* management RPCs plus restart pre-flight
// inspection, non-destructive control state reading, and live state events.
import type { HostEvent, ReturnedMessage, SessionSummary } from '@shared/agent-host'
import { githubReferenceFromLink, githubReferenceOf } from '@shared/git'
import { isIdleArchiveDays, type IdleArchiveDays } from '@shared/idle-archive'
import { PortRequestError } from '@shared/port-rpc'
import type { ProjectConfigSkippedView } from '@shared/project-config-consent'
import { isProviderProtocol, PROVIDER_ID_RE, PROVIDER_MAX_MODEL_ID_CHARS } from '@shared/providers'
import {
  canDismissTurnFailedNotice,
  type PendingSessionProvider,
  type ProjectHooksDecision,
  type SessionProviderView,
  type SessionRestartState,
  type SessionView,
  type ThreadEntry,
  type UserContent,
} from '@shared/thread'
import { isValidAttachmentId, isValidThumbDataUrl } from './live-attachments'
import { LimitNotices } from './live-limit-notice'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode, type WireLimitNotice } from './protocol'

const MAX_HANDLE_CHARS = 64
const MAX_ENTRY_ID_CHARS = 200
const MAX_URL_CHARS = 500
const MAX_OPTION_ID_CHARS = 128
const MAX_OPTION_VALUE_CHARS = 16_384
const MAX_EXCLUDE_HANDLES = 50
const MAX_DRAFT_HANDLES = 10_000
const MAX_MCP_CHANGED = 32
const MAX_SKIPPED_FILES = 16
const MAX_PENDING_HOOKS = 16
const MAX_NOTICES = 16
const MAX_REFERENCES = 16
const MAX_TEXT_CHARS = 65_536

const CONTROL_ACTIONS = new Set([
  'archiveCompletedSubsessions',
  'dismissReference',
  'reportDrafts',
  'countInactive',
  'removeEmpty',
  'takeReturned',
  'cancelContinue',
  'limitAction',
  'dismissNotice',
  'inspectRestart',
  'restart',
  'cancelRestart',
  'dismissRestartHint',
  'refreshModels',
  'applyMcp',
  'setProvider',
  'answerProjectHooks',
  'allowProjectConfig',
  'trustGeminiFolder',
  'readControlState',
])

const HOST_ERROR_CODES: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
  forbidden: 'operation_restricted',
  conflict: 'conflict',
}

export interface WireProjectConfigSkipped {
  settings: boolean
  mcpCount: number
  instructions: boolean
  files: string[]
}

export interface WireHookItem {
  event: string
  target?: string
}

export interface WirePendingHooks {
  entryId: string
  hooks: WireHookItem[]
}

export interface WireDismissibleNotice {
  entryId: string
  title: string
}

export interface WireReferenceItem {
  url: string
  label: string
}

export interface WireSessionControlState {
  handle: string
  restart: SessionRestartState | null
  restartHint: boolean
  mcpChanged: string[]
  projectConfigSkipped: WireProjectConfigSkipped | null
  provider: SessionProviderView | null
  pendingProvider: PendingSessionProvider | null
  continueAt: number | null
  limitNotice?: WireLimitNotice | null
  pendingHooks: WirePendingHooks[]
  notices: WireDismissibleNotice[]
  references: WireReferenceItem[]
}

export interface WireReturnedAttachment {
  id: string
  type: 'image' | 'file' | 'folder' | 'text'
  name: string
  mimeType?: string
  size?: number
  thumb?: string
  animated?: boolean
}

export interface WireTakenReturnedMessage {
  handle: string | null
  text: string
  hasAttachments: boolean
  attachments?: WireReturnedAttachment[]
}

type TakeReturnedScope = 'all' | 'draft' | 'session'

type ControlRequest =
  | {
      action: 'archiveCompletedSubsessions'
      handle: string
      includeFailed?: boolean
      excludeHandles?: string[]
    }
  | { action: 'dismissReference'; handle: string; url: string }
  | { action: 'reportDrafts'; handles: string[] }
  | { action: 'countInactive'; days: IdleArchiveDays }
  | { action: 'removeEmpty'; keepHandles: string[] }
  | { action: 'takeReturned'; scope: TakeReturnedScope; handle?: string }
  | { action: 'cancelContinue'; handle: string }
  | {
      action: 'limitAction'
      handle: string
      choice: 'cancel' | 'plan' | 'retry' | 'backup'
      at: number
      agent: string
      backup?: string
    }
  | { action: 'dismissNotice'; handle: string; entryId: string }
  | { action: 'inspectRestart'; handle: string }
  | { action: 'restart'; handle: string; when: 'now' | 'afterTurn' }
  | { action: 'cancelRestart'; handle: string }
  | { action: 'dismissRestartHint'; handle: string }
  | { action: 'refreshModels'; handle: string }
  | { action: 'applyMcp'; handle: string }
  | {
      action: 'setProvider'
      handle: string
      provider: SessionProviderView | null
      sameProtocol?: boolean
    }
  | {
      action: 'answerProjectHooks'
      handle: string
      entryId: string
      decision: ProjectHooksDecision
    }
  | { action: 'allowProjectConfig'; handle: string }
  | {
      action: 'trustGeminiFolder'
      handle: string
      optionId?: string
      value?: string | boolean
    }
  | { action: 'readControlState'; handle: string }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function portErrorCode(error: unknown): string | undefined {
  if (error instanceof PortRequestError) return error.code
  if (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string'
  ) {
    return (error as { code: string }).code
  }
  return undefined
}

function mapError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  const code = portErrorCode(error)
  if (code && Object.hasOwn(HOST_ERROR_CODES, code)) {
    return new PreviewError(HOST_ERROR_CODES[code]!)
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function assertAllowedKeys(raw: Record<string, unknown>, allowed: readonly string[]): void {
  for (const key of Object.keys(raw)) {
    if (key !== 'action' && !allowed.includes(key)) {
      throw new PreviewError('unexpected_field')
    }
  }
}

function parseHandle(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HANDLE_CHARS ||
    /[\p{Cc}\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseHandleArray(value: unknown, max: number): string[] {
  if (!Array.isArray(value) || value.length > max) {
    throw new PreviewError('invalid_request')
  }
  return value.map((item) => parseHandle(item))
}

function parseEntryId(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_ENTRY_ID_CHARS ||
    /[\p{Cc}\ud800-\udfff]/u.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseProvider(value: unknown): SessionProviderView | null {
  if (value === null) return null
  if (!isRecord(value)) throw new PreviewError('invalid_request')
  for (const key of Object.keys(value)) {
    if (key !== 'providerId' && key !== 'model' && key !== 'protocol') {
      throw new PreviewError('unexpected_field')
    }
  }
  const { providerId, model, protocol } = value
  if (typeof providerId !== 'string' || !PROVIDER_ID_RE.test(providerId.trim())) {
    throw new PreviewError('invalid_request')
  }
  if (typeof model !== 'string') throw new PreviewError('invalid_request')
  const trimmedModel = model.trim()
  if (
    trimmedModel.length === 0 ||
    trimmedModel.length > PROVIDER_MAX_MODEL_ID_CHARS ||
    /\s|\0/.test(trimmedModel)
  ) {
    throw new PreviewError('invalid_request')
  }
  if (protocol !== undefined) {
    if (!isProviderProtocol(protocol)) throw new PreviewError('invalid_request')
    return { providerId: providerId.trim(), model: trimmedModel, protocol }
  }
  return { providerId: providerId.trim(), model: trimmedModel }
}

export function isSessionControlAction(data: unknown): boolean {
  return isRecord(data) && typeof data.action === 'string' && CONTROL_ACTIONS.has(data.action)
}

function parseControlRequest(data: unknown): ControlRequest {
  if (!isRecord(data) || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'archiveCompletedSubsessions': {
      assertAllowedKeys(data, ['handle', 'includeFailed', 'excludeHandles'])
      const handle = parseHandle(data.handle)
      if (data.includeFailed !== undefined && typeof data.includeFailed !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      const excludeHandles =
        data.excludeHandles === undefined
          ? undefined
          : parseHandleArray(data.excludeHandles, MAX_EXCLUDE_HANDLES)
      return {
        action: 'archiveCompletedSubsessions',
        handle,
        ...(data.includeFailed !== undefined ? { includeFailed: data.includeFailed } : {}),
        ...(excludeHandles !== undefined ? { excludeHandles } : {}),
      }
    }
    case 'dismissReference': {
      assertAllowedKeys(data, ['handle', 'url'])
      const handle = parseHandle(data.handle)
      if (
        typeof data.url !== 'string' ||
        data.url.length === 0 ||
        data.url.length > MAX_URL_CHARS
      ) {
        throw new PreviewError('invalid_request')
      }
      const ref = githubReferenceOf(data.url) ?? githubReferenceFromLink(data.url)
      if (!ref) throw new PreviewError('invalid_request')
      return { action: 'dismissReference', handle, url: ref.url }
    }
    case 'reportDrafts': {
      assertAllowedKeys(data, ['handles'])
      return { action: 'reportDrafts', handles: parseHandleArray(data.handles, MAX_DRAFT_HANDLES) }
    }
    case 'countInactive': {
      assertAllowedKeys(data, ['days'])
      if (!isIdleArchiveDays(data.days)) throw new PreviewError('invalid_request')
      return { action: 'countInactive', days: data.days }
    }
    case 'removeEmpty': {
      assertAllowedKeys(data, ['keepHandles'])
      return {
        action: 'removeEmpty',
        keepHandles: parseHandleArray(data.keepHandles, MAX_DRAFT_HANDLES),
      }
    }
    case 'takeReturned': {
      assertAllowedKeys(data, ['scope', 'handle'])
      const scope = data.scope === undefined ? 'all' : data.scope
      if (scope !== 'all' && scope !== 'draft' && scope !== 'session') {
        throw new PreviewError('invalid_request')
      }
      if (scope === 'session') {
        return { action: 'takeReturned', scope, handle: parseHandle(data.handle) }
      }
      if (data.handle !== undefined) throw new PreviewError('invalid_request')
      return { action: 'takeReturned', scope }
    }
    case 'limitAction': {
      const { choice, at, agent, backup } = data
      assertAllowedKeys(data, [
        'handle',
        'choice',
        'at',
        'agent',
        ...(choice === 'backup' ? ['backup'] : []),
      ])
      if (
        (choice !== 'cancel' && choice !== 'plan' && choice !== 'retry' && choice !== 'backup') ||
        !Number.isSafeInteger(at) ||
        typeof at !== 'number' ||
        at < 0 ||
        typeof agent !== 'string' ||
        !agent ||
        agent.length > 256 ||
        (choice === 'backup' && (typeof backup !== 'string' || !backup || backup.length > 256))
      )
        throw new PreviewError('invalid_request')
      return {
        action: data.action,
        handle: parseHandle(data.handle),
        choice,
        at,
        agent,
        ...(typeof backup === 'string' ? { backup } : {}),
      }
    }
    case 'cancelContinue':
    case 'inspectRestart':
    case 'cancelRestart':
    case 'dismissRestartHint':
    case 'refreshModels':
    case 'applyMcp':
    case 'allowProjectConfig':
    case 'readControlState': {
      assertAllowedKeys(data, ['handle'])
      return { action: data.action, handle: parseHandle(data.handle) }
    }
    case 'dismissNotice': {
      assertAllowedKeys(data, ['handle', 'entryId'])
      return {
        action: 'dismissNotice',
        handle: parseHandle(data.handle),
        entryId: parseEntryId(data.entryId),
      }
    }
    case 'restart': {
      assertAllowedKeys(data, ['handle', 'when'])
      if (data.when !== 'now' && data.when !== 'afterTurn') {
        throw new PreviewError('invalid_request')
      }
      return { action: 'restart', handle: parseHandle(data.handle), when: data.when }
    }
    case 'setProvider': {
      assertAllowedKeys(data, ['handle', 'provider', 'sameProtocol'])
      const handle = parseHandle(data.handle)
      if (!Object.prototype.hasOwnProperty.call(data, 'provider')) {
        throw new PreviewError('invalid_request')
      }
      const provider = parseProvider(data.provider)
      if (data.sameProtocol !== undefined && typeof data.sameProtocol !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'setProvider',
        handle,
        provider,
        ...(data.sameProtocol !== undefined ? { sameProtocol: data.sameProtocol } : {}),
      }
    }
    case 'answerProjectHooks': {
      assertAllowedKeys(data, ['handle', 'entryId', 'decision'])
      if (data.decision !== 'use' && data.decision !== 'all' && data.decision !== 'skip') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'answerProjectHooks',
        handle: parseHandle(data.handle),
        entryId: parseEntryId(data.entryId),
        decision: data.decision,
      }
    }
    case 'trustGeminiFolder': {
      assertAllowedKeys(data, ['handle', 'optionId', 'value'])
      const handle = parseHandle(data.handle)
      const hasOption = data.optionId !== undefined
      const hasValue = data.value !== undefined
      if (hasOption !== hasValue) throw new PreviewError('invalid_request')
      if (!hasOption) return { action: 'trustGeminiFolder', handle }
      if (
        typeof data.optionId !== 'string' ||
        data.optionId.length === 0 ||
        data.optionId.length > MAX_OPTION_ID_CHARS ||
        /[\p{Cc}\ud800-\udfff]/u.test(data.optionId)
      ) {
        throw new PreviewError('invalid_request')
      }
      const value = data.value
      if (typeof value !== 'boolean' && typeof value !== 'string') {
        throw new PreviewError('invalid_request')
      }
      if (
        typeof value === 'string' &&
        (value.length === 0 || value.length > MAX_OPTION_VALUE_CHARS || value.includes('\0'))
      ) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'trustGeminiFolder', handle, optionId: data.optionId, value }
    }
    default:
      throw new PreviewError('unsupported_op')
  }
}

function sanitizeText(value: unknown, max: number): string {
  if (typeof value !== 'string') return ''
  return value.replace(/\0/g, '').slice(0, max)
}

function sanitizeProviderView(value: unknown): SessionProviderView | null {
  if (!isRecord(value)) return null
  if (typeof value.providerId !== 'string' || typeof value.model !== 'string') return null
  const providerId = value.providerId.trim()
  const model = value.model.trim()
  if (!providerId || !model) return null
  if (value.protocol !== undefined && isProviderProtocol(value.protocol)) {
    return { providerId, model, protocol: value.protocol }
  }
  return { providerId, model }
}

function sanitizePendingProvider(value: unknown): PendingSessionProvider | null {
  if (!isRecord(value)) return null
  return {
    provider: value.provider === null ? null : sanitizeProviderView(value.provider),
    sameProtocol: value.sameProtocol === true,
  }
}

function sanitizeSkippedConfig(
  value: ProjectConfigSkippedView | null | undefined,
): WireProjectConfigSkipped | null {
  if (!value || typeof value !== 'object') return null
  const files = Array.isArray(value.files)
    ? value.files
        .filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
        .slice(0, MAX_SKIPPED_FILES)
        .map((item) => sanitizeText(item.trim(), 200))
    : []
  return {
    settings: value.settings === true,
    mcpCount:
      typeof value.mcpCount === 'number' &&
      Number.isSafeInteger(value.mcpCount) &&
      value.mcpCount > 0
        ? value.mcpCount
        : 0,
    instructions: value.instructions === true,
    files,
  }
}

function sanitizeMcpChanged(value: unknown): string[] {
  if (!Array.isArray(value)) return []
  return value
    .filter((item): item is string => typeof item === 'string' && item.trim().length > 0)
    .slice(0, MAX_MCP_CHANGED)
    .map((item) => sanitizeText(item.trim(), 120))
}

function sanitizeRestartState(value: unknown): SessionRestartState | null {
  return value === 'waiting' || value === 'running' ? value : null
}

function extractEntriesControls(entries: readonly ThreadEntry[]): {
  pendingHooks: WirePendingHooks[]
  notices: WireDismissibleNotice[]
} {
  const pendingHooks: WirePendingHooks[] = []
  const notices: WireDismissibleNotice[] = []
  const order: string[] = []
  const byId: Record<string, ThreadEntry> = {}
  for (const entry of entries) {
    if (!entry || typeof entry !== 'object') continue
    order.push(entry.id)
    byId[entry.id] = entry
  }
  const threadState = { order, byId }
  for (const entry of entries) {
    if (!entry || typeof entry !== 'object') continue
    if (entry.kind === 'project_hooks' && entry.decision === null) {
      if (pendingHooks.length < MAX_PENDING_HOOKS) {
        const hooks = Array.isArray(entry.hooks)
          ? entry.hooks.slice(0, 16).map((hook) => ({
              event: sanitizeText(hook.event, 80),
              ...(typeof hook.target === 'string' && hook.target.trim()
                ? { target: sanitizeText(hook.target.trim(), 160) }
                : {}),
            }))
          : []
        pendingHooks.push({ entryId: sanitizeText(entry.id, MAX_ENTRY_ID_CHARS), hooks })
      }
    } else if (
      entry.kind === 'notice' &&
      canDismissTurnFailedNotice(threadState, entry.id) &&
      notices.length < MAX_NOTICES
    ) {
      const label = entry.title.trim() || 'Turn failed'
      notices.push({
        entryId: sanitizeText(entry.id, MAX_ENTRY_ID_CHARS),
        title: sanitizeText(label, 200),
      })
    }
  }
  return { pendingHooks, notices }
}

function sanitizeContinueAt(summary: SessionSummary | undefined): number | null {
  const value = summary?.lastTurn?.continuesAt
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? value : null
}

function sanitizeReferences(summary: SessionSummary | undefined): WireReferenceItem[] {
  const prs = summary?.prs
  if (!Array.isArray(prs)) return []
  const dismissed = new Set(summary?.dismissedReferences ?? [])
  const out: WireReferenceItem[] = []
  for (const pr of prs) {
    if (out.length >= MAX_REFERENCES) break
    if (!pr || typeof pr.url !== 'string') continue
    const ref = githubReferenceOf(pr.url)
    if (!ref || dismissed.has(ref.url)) continue
    const owner = typeof pr.owner === 'string' ? pr.owner : ''
    const repo = typeof pr.repo === 'string' ? pr.repo : ''
    const num = typeof pr.number === 'number' && Number.isSafeInteger(pr.number) ? pr.number : 0
    const label = owner && repo && num > 0 ? `${owner}/${repo}#${num}` : ref.url
    out.push({ url: ref.url, label: sanitizeText(label, 120) })
  }
  return out
}

function projectSessionControls(
  handle: string,
  session: SessionView,
  entries: readonly ThreadEntry[],
  summary?: SessionSummary,
): WireSessionControlState {
  const extracted = extractEntriesControls(entries)
  return {
    handle,
    restart: sanitizeRestartState(session.restart),
    restartHint: session.restartHint === true,
    mcpChanged: sanitizeMcpChanged(session.mcpChanged),
    projectConfigSkipped: sanitizeSkippedConfig(session.projectConfigSkipped),
    provider: sanitizeProviderView(session.provider),
    pendingProvider: sanitizePendingProvider(session.pendingProvider),
    continueAt: sanitizeContinueAt(summary),
    pendingHooks: extracted.pendingHooks,
    notices: extracted.notices,
    references: sanitizeReferences(summary),
  }
}

const RETURNED_ATTACHMENT_TYPES = new Set(['image', 'file', 'folder', 'text'])

function sanitizeReturnedAttachment(raw: unknown): WireReturnedAttachment | null {
  if (!isRecord(raw) || !isValidAttachmentId(raw.id)) return null
  if (typeof raw.type !== 'string' || !RETURNED_ATTACHMENT_TYPES.has(raw.type)) return null
  if (typeof raw.name !== 'string') return null
  const name = raw.name
    .replace(/[\0\r\n]/g, '')
    .trim()
    .slice(0, 255)
  if (!name) return null
  const out: WireReturnedAttachment = {
    id: raw.id,
    type: raw.type as WireReturnedAttachment['type'],
    name,
  }
  if (typeof raw.mimeType === 'string' && raw.mimeType.length > 0 && raw.mimeType.length <= 128) {
    out.mimeType = raw.mimeType
  }
  if (typeof raw.size === 'number' && Number.isSafeInteger(raw.size) && raw.size >= 0) {
    out.size = raw.size
  }
  if (typeof raw.thumb === 'string' && isValidThumbDataUrl(raw.thumb)) {
    out.thumb = raw.thumb
  }
  if (raw.animated === true) {
    out.animated = true
  }
  return out
}

function extractReturnedText(content: readonly UserContent[]): {
  text: string
  hasAttachments: boolean
  attachments: WireReturnedAttachment[]
} {
  const texts: string[] = []
  const attachments: WireReturnedAttachment[] = []
  const seenIds = new Set<string>()
  let hasAttachments = false
  for (const part of content) {
    if (!part || typeof part !== 'object') continue
    if (part.type === 'text' && typeof part.text === 'string') {
      texts.push(part.text)
    } else {
      hasAttachments = true
      if (
        part.type === 'ref' &&
        isRecord(part.ref) &&
        part.ref.kind === 'attachment' &&
        attachments.length < 20
      ) {
        const sanitized = sanitizeReturnedAttachment(part.ref.attachment)
        if (sanitized && !seenIds.has(sanitized.id)) {
          seenIds.add(sanitized.id)
          attachments.push(sanitized)
        }
      }
    }
  }
  const text = sanitizeText(texts.join('\n').trim(), MAX_TEXT_CHARS)
  return { text, hasAttachments, attachments }
}

export class SessionControls {
  private readonly summaries = new Map<string, SessionSummary>()

  private readonly limits: LimitNotices

  constructor(private readonly ctx: ServiceContext) {
    this.limits = new LimitNotices(ctx)
  }

  close(): void {
    this.summaries.clear()
    this.limits.close()
  }

  private resolveActive(handle: string): { id: string; handle: string } {
    const resolved = this.ctx.sessionDirectory.resolveHandle(handle)
    if (!resolved) throw new PreviewError('not_found')
    if (resolved.archived) throw new PreviewError('operation_restricted')
    return { id: resolved.id, handle: resolved.handle }
  }

  private resolveHandleIds(handles: readonly string[], activeOnly: boolean): string[] {
    const ids: string[] = []
    const seen = new Set<string>()
    for (const handle of handles) {
      const resolved = this.ctx.sessionDirectory.resolveHandle(handle)
      if (!resolved) continue
      if (activeOnly && resolved.archived) continue
      if (seen.has(resolved.id)) continue
      seen.add(resolved.id)
      ids.push(resolved.id)
    }
    return ids
  }

  receive(event: HostEvent): void {
    if (
      event.type === 'agent.status' ||
      event.type === 'agent.removed' ||
      event.type === 'agent.options'
    ) {
      this.limits.agentsChanged()
      return
    }
    if (event.type === 'session.summary') {
      const { summary } = event
      const prev = this.summaries.get(summary.id)
      this.summaries.set(summary.id, summary)
      this.limits.summary(summary)
      const handle = this.ctx.sessionDirectory.handleOf(summary.id)
      if (!handle || summary.archivedAt != null) return
      const prevRestart = sanitizeRestartState(prev?.restart)
      const restart = sanitizeRestartState(summary.restart)
      const prevContinueAt = sanitizeContinueAt(prev)
      const continueAt = sanitizeContinueAt(summary)
      const prevRefs = sanitizeReferences(prev)
      const references = sanitizeReferences(summary)
      const restartChanged = restart !== prevRestart
      const continueChanged = continueAt !== prevContinueAt
      const refsChanged =
        references.length !== prevRefs.length ||
        references.some(
          (item, i) => item.url !== prevRefs[i]?.url || item.label !== prevRefs[i]?.label,
        )
      if (restartChanged || continueChanged || refsChanged) {
        this.ctx.emit(0, {
          event: 'controlPatch',
          handle,
          ...(restartChanged ? { restart } : {}),
          ...(continueChanged ? { continueAt } : {}),
          ...(refsChanged ? { references } : {}),
        })
      }
      return
    }
    if (event.type === 'session.removed') {
      this.summaries.delete(event.sessionId)
      this.limits.forget(event.sessionId)
      return
    }
    if (event.type !== 'session.patches') return
    const handle = this.ctx.sessionDirectory.handleOf(event.batch.sessionId)
    if (!handle) return
    const patchPayload: Record<string, unknown> = { event: 'controlPatch', handle }
    let relevant = false
    for (const patch of event.batch.patches) {
      if (patch.op === 'session.update') {
        const s = patch.changes
        if (
          'status' in s ||
          'config' in s ||
          'provider' in s ||
          'pendingProvider' in s ||
          'agentId' in s ||
          'heldOutside' in s ||
          'waitingBackground' in s
        )
          this.limits.change(event.batch.sessionId, s)
        if ('restart' in s) {
          patchPayload.restart = sanitizeRestartState(s.restart)
          relevant = true
        }
        if ('restartHint' in s) {
          patchPayload.restartHint = s.restartHint === true
          relevant = true
        }
        if ('mcpChanged' in s) {
          patchPayload.mcpChanged = sanitizeMcpChanged(s.mcpChanged)
          relevant = true
        }
        if ('projectConfigSkipped' in s) {
          patchPayload.projectConfigSkipped = sanitizeSkippedConfig(s.projectConfigSkipped)
          relevant = true
        }
        if ('provider' in s) {
          patchPayload.provider = sanitizeProviderView(s.provider)
          relevant = true
        }
        if ('pendingProvider' in s) {
          patchPayload.pendingProvider = sanitizePendingProvider(s.pendingProvider)
          relevant = true
        }
      } else if (patch.op === 'entry.add') {
        const entry = patch.entry
        if (entry.kind === 'project_hooks' || entry.kind === 'notice') {
          patchPayload.stale = true
          relevant = true
        }
      } else if (patch.op === 'entry.update') {
        const changes = patch.changes as Record<string, unknown>
        if ('decision' in changes || 'dismissed' in changes) {
          patchPayload.stale = true
          relevant = true
        }
      }
    }
    if (relevant) {
      this.ctx.emit(0, patchPayload)
    }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    const req = parseControlRequest(data)
    try {
      switch (req.action) {
        case 'archiveCompletedSubsessions': {
          const target = this.resolveActive(req.handle)
          const excludeIds =
            req.excludeHandles === undefined
              ? undefined
              : this.resolveHandleIds(req.excludeHandles, false)
          const result = await this.ctx.port.request('sessions.archiveCompletedSubsessions', {
            sessionId: target.id,
            ...(req.includeFailed !== undefined ? { includeFailed: req.includeFailed } : {}),
            ...(excludeIds !== undefined ? { excludeIds } : {}),
          })
          return {
            action: 'archiveCompletedSubsessions',
            handle: target.handle,
            archived: Array.isArray(result?.archived)
              ? result.archived.map((item) => ({
                  id: sanitizeText(item.id, 128),
                  title: sanitizeText(item.title, 200),
                }))
              : [],
            skipped: Array.isArray(result?.skipped)
              ? result.skipped.map((item) => ({
                  id: sanitizeText(item.id, 128),
                  title: sanitizeText(item.title, 200),
                  reason: sanitizeText(item.reason, 120),
                }))
              : [],
          }
        }
        case 'dismissReference': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.dismissReference', {
            sessionId: target.id,
            url: req.url,
          })
          return { action: 'dismissReference', handle: target.handle, url: req.url }
        }
        case 'reportDrafts': {
          const sessionIds = this.resolveHandleIds(req.handles, true)
          await this.ctx.port.request('sessions.reportDrafts', { sessionIds })
          return { action: 'reportDrafts', count: sessionIds.length }
        }
        case 'countInactive': {
          const result = await this.ctx.port.request('sessions.countInactive', { days: req.days })
          const count =
            result &&
            typeof result.count === 'number' &&
            Number.isSafeInteger(result.count) &&
            result.count >= 0
              ? result.count
              : null
          if (count === null) throw new PreviewError('request_failed')
          return { action: 'countInactive', days: req.days, count }
        }
        case 'removeEmpty': {
          const keep = this.resolveHandleIds(req.keepHandles, false)
          await this.ctx.port.request('sessions.removeEmpty', { keep })
          return { action: 'removeEmpty', kept: keep.length }
        }
        case 'takeReturned': {
          let params: { sessionId?: string | null }
          if (req.scope === 'all') {
            params = {}
          } else if (req.scope === 'draft') {
            params = { sessionId: null }
          } else {
            const target = this.resolveActive(req.handle!)
            params = { sessionId: target.id }
          }
          const returned: ReturnedMessage[] = await this.ctx.port.request(
            'sessions.takeReturned',
            params,
          )
          if (!Array.isArray(returned)) throw new PreviewError('request_failed')
          const messages: WireTakenReturnedMessage[] = []
          for (const item of returned) {
            if (!item || !Array.isArray(item.content)) continue
            const handle =
              item.sessionId === null
                ? null
                : (this.ctx.sessionDirectory.handleOf(item.sessionId) ?? null)
            if (item.sessionId !== null && handle === null) continue
            const extracted = extractReturnedText(item.content)
            messages.push({
              handle,
              text: extracted.text,
              hasAttachments: extracted.hasAttachments,
              ...(extracted.attachments.length > 0 ? { attachments: extracted.attachments } : {}),
            })
          }
          return { action: 'takeReturned', scope: req.scope, messages }
        }
        case 'limitAction': {
          const target = this.resolveActive(req.handle)
          const current = this.limits.current(_id, target.id, target.handle)
          if (
            !current ||
            current.notice.kind !== 'stopped' ||
            current.notice.at !== req.at ||
            current.notice.agentId !== req.agent
          )
            throw new PreviewError('conflict')
          const { notice, backup } = current
          if (req.choice === 'backup' && backup && backup.agentId === req.backup) {
            await this.ctx.port.request('sessions.retry', {
              sessionId: target.id,
              switchAgent: {
                agentId: backup.agentId,
                options: backup.options,
                provider: null,
                language: this.ctx.locale(),
              },
            })
          } else if (req.choice === 'cancel' && notice.continuesAt !== null) {
            await this.ctx.port.request('sessions.cancelContinue', { sessionId: target.id })
          } else if (req.choice === 'retry' && notice.resetPassed && !notice.heldOutside) {
            await this.ctx.port.request('sessions.retry', { sessionId: target.id })
          } else if (
            req.choice === 'plan' &&
            notice.continuesAt === null &&
            !notice.resetPassed &&
            !notice.heldOutside
          ) {
            await this.ctx.port.request('sessions.planContinue', { sessionId: target.id })
          } else throw new PreviewError('conflict')
          return { action: 'limitAction', handle: target.handle, choice: req.choice }
        }
        case 'cancelContinue': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.cancelContinue', { sessionId: target.id })
          return { action: 'cancelContinue', handle: target.handle }
        }
        case 'dismissNotice': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.dismissNotice', {
            sessionId: target.id,
            entryId: req.entryId,
          })
          return { action: 'dismissNotice', handle: target.handle, entryId: req.entryId }
        }
        case 'inspectRestart': {
          const target = this.resolveActive(req.handle)
          let work: Awaited<ReturnType<typeof this.ctx.port.request<'sessions.runningWork'>>> | null
          let unverified = false
          try {
            work = await this.ctx.port.request('sessions.runningWork', {
              sessionIds: [target.id],
            })
          } catch {
            work = null
            unverified = true
          }
          const item = work?.sessions.find((entry) => entry.sessionId === target.id)
          const waiting = typeof item?.waiting === 'number' ? item.waiting : 0
          const turn = Boolean(item?.turn) || waiting > 0
          const tasks = item
            ? (Array.isArray(item.commands) ? item.commands.length : 0) +
              (Array.isArray(item.tasks) ? item.tasks.length : 0) +
              (Array.isArray(item.subagents) ? item.subagents.length : 0) +
              (typeof item.scheduled === 'number' ? item.scheduled : 0) +
              (item.unnamed ? 1 : 0)
            : 0
          return {
            action: 'inspectRestart',
            handle: target.handle,
            turn,
            waiting,
            tasks,
            unverified,
          }
        }
        case 'restart': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.restart', {
            sessionId: target.id,
            when: req.when,
          })
          return { action: 'restart', handle: target.handle, when: req.when }
        }
        case 'cancelRestart': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.cancelRestart', { sessionId: target.id })
          return { action: 'cancelRestart', handle: target.handle }
        }
        case 'dismissRestartHint': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.dismissRestartHint', { sessionId: target.id })
          return { action: 'dismissRestartHint', handle: target.handle }
        }
        case 'refreshModels': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.refreshModels', { sessionId: target.id })
          return { action: 'refreshModels', handle: target.handle }
        }
        case 'applyMcp': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.applyMcp', { sessionId: target.id })
          return { action: 'applyMcp', handle: target.handle }
        }
        case 'setProvider': {
          const target = this.resolveActive(req.handle)
          const result = await this.ctx.port.request('sessions.setProvider', {
            sessionId: target.id,
            provider: req.provider,
            ...(req.sameProtocol !== undefined ? { sameProtocol: req.sameProtocol } : {}),
          })
          return {
            action: 'setProvider',
            handle: target.handle,
            applied: result?.applied === 'next-turn' ? 'next-turn' : 'in-place',
            pending: result?.pending === true,
            provider: sanitizeProviderView(result?.provider),
          }
        }
        case 'answerProjectHooks': {
          const target = this.resolveActive(req.handle)
          await this.ctx.port.request('sessions.answerProjectHooks', {
            sessionId: target.id,
            entryId: req.entryId,
            decision: req.decision,
          })
          return {
            action: 'answerProjectHooks',
            handle: target.handle,
            entryId: req.entryId,
            decision: req.decision,
          }
        }
        case 'allowProjectConfig': {
          const target = this.resolveActive(req.handle)
          const result = await this.ctx.port.request('sessions.allowProjectConfig', {
            sessionId: target.id,
          })
          return {
            action: 'allowProjectConfig',
            handle: target.handle,
            reloaded: result?.reloaded === true,
            pending: result?.pending === true,
          }
        }
        case 'trustGeminiFolder': {
          const target = this.resolveActive(req.handle)
          const result = await this.ctx.port.request('sessions.trustGeminiFolder', {
            sessionId: target.id,
            ...(req.optionId !== undefined ? { optionId: req.optionId, value: req.value } : {}),
          })
          return {
            action: 'trustGeminiFolder',
            handle: target.handle,
            reloaded: result?.reloaded === true,
            pending: result?.pending === true,
            modeApplied: result?.modeApplied === true,
          }
        }
        case 'readControlState': {
          const target = this.resolveActive(req.handle)
          const snap = await this.ctx.port.request('sessions.snapshot', { sessionId: target.id })
          if (!snap?.session || snap.session.id !== target.id) {
            throw new PreviewError('not_found')
          }
          const summary =
            this.summaries.get(target.id) ?? this.ctx.sessionDirectory.rawSummary(target.id)
          const state = projectSessionControls(
            target.handle,
            snap.session,
            Array.isArray(snap.entries) ? snap.entries : [],
            summary,
          )
          state.limitNotice = this.limits.watch(_id, target.handle, snap.session, summary)
          return { action: 'readControlState', state }
        }
      }
    } catch (error) {
      throw mapError(error)
    }
  }
}
