// Live turn-undo service for GPUI --live mode. Resolves turn tool entries exclusively
// from the replica anchor, runs read-only preview first via `sessions.previewUndoTurn`,
// keeps real digests and tool entry IDs inside Node behind an expiring single-use handle,
// and re-validates session/turn identity before calling atomic `sessions.undoTurn`.
import { createHash, randomBytes } from 'node:crypto'
import { structuredDiffToPatch } from '@shared/diff-hunks'
import { compactHostDiff } from '../../../src/agent-host/threads/native-diff'
import { redactLogText } from '@shared/log/process-log'
import { PortRequestError } from '@shared/port-rpc'
import type {
  TurnUndoAction,
  TurnUndoFileDigest,
  TurnUndoFilePreview,
  TurnUndoPreview,
  TurnUndoReason,
  TurnUndoResult,
} from '@shared/turn-undo'
import type { ServiceContext } from './live-services'
import { parseEntryId, PreviewError, toSafeErrorCode } from './protocol'
import { patchPreview } from './working'

export interface TurnToolsResolution {
  sessionId: string
  toolIds: string[]
}

type TurnundoServiceContext = ServiceContext & {
  turnTools?(id: number, anchor: string): TurnToolsResolution | undefined
}

export interface TurnundoServiceOptions {
  now?: () => number
  ttlMs?: number
}

const PREVIEW_KEYS = new Set(['action', 'anchor'])
const APPLY_KEYS = new Set(['action', 'anchor', 'handle', 'confirmed'])
const DISCARD_KEYS = new Set(['action', 'handle'])

const HEX_64_RE = /^[a-f0-9]{64}$/
const HEX_48_RE = /^[a-f0-9]{48}$/
const WINDOWS_ABS_RE = /^[A-Za-z]:\//
// eslint-disable-next-line no-control-regex
const CONTROL_CHARS_RE = /[\x00-\x1f\x7f]/g

const TURN_UNDO_TOOL_LIMIT = 200
const TURN_UNDO_DIGEST_LIMIT = 500
const MAX_DISPLAY_FILES = 200
const MAX_DISPLAY_CONFLICTS = 200
const MAX_STORED_PREVIEWS = 32
const DEFAULT_PREVIEW_TTL_MS = 5 * 60 * 1000

const VALID_ACTIONS = new Set<TurnUndoAction>(['revert', 'delete', 'restore'])
const VALID_STATUSES = new Set(['ready', 'conflict', 'unsupported'])
const VALID_REASONS = new Set<TurnUndoReason>([
  'content_mismatch',
  'ambiguous_match',
  'modified_after_turn',
  'file_missing',
  'file_already_exists',
  'missing_before_snapshot',
  'replace_all_unsupported',
  'binary_or_unreadable',
  'outside_workspace',
  'symlink_not_allowed',
  'directory_in_way',
  'too_large',
  'unsupported_operation',
])

export interface WireTurnUndoFile {
  path: string
  rootKey?: string
  rootName?: string
  action: TurnUndoAction
  status: 'ready' | 'conflict' | 'unsupported'
  reason?: TurnUndoReason
  editCount: number
  additions: number
  deletions: number
  preview: string
}

export interface WireTurnUndoConflict {
  path: string
  rootKey?: string
  rootName?: string
  reason: TurnUndoReason
}

export interface WireTurnUndoRoot {
  rootKey: string
  rootName: string
  fileCount: number
  conflictCount: number
}

export interface WireTurnUndoCounts {
  total: number
  revert: number
  delete: number
  restore: number
  conflict: number
  unsupported: number
}

export interface WireTurnUndoPreview {
  kind: 'preview'
  anchor: string
  handle: string | null
  expiresAt: number | null
  canApply: boolean
  alreadyUndone: boolean
  incomplete: boolean
  counts: WireTurnUndoCounts
  files: WireTurnUndoFile[]
  conflicts: WireTurnUndoConflict[]
  roots: WireTurnUndoRoot[]
}

export type WireTurnUndoResponse =
  | WireTurnUndoPreview
  | {
      kind: 'applied'
      anchor: string
      revertedCount: number
      deletedCount: number
      restoredCount: number
      totalCount: number
    }
  | {
      kind: 'stale'
      anchor: string
      changedPaths: string[]
      preview: WireTurnUndoPreview
    }
  | {
      kind: 'conflict'
      anchor: string
      preview: WireTurnUndoPreview
    }
  | {
      kind: 'discarded'
    }

type ParsedRequest =
  | { action: 'preview'; anchor: string }
  | { action: 'apply'; anchor: string; handle: string; confirmed: boolean }
  | { action: 'discard'; handle: string }

interface StoredPreview {
  handle: string
  rowId: number
  sessionId: string
  anchor: string
  toolIds: readonly string[]
  fingerprint: string
  fileDigests: readonly TurnUndoFileDigest[]
  filesSignature: string
  createdAt: number
  expiresAt: number
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function parseHex(value: unknown, pattern: RegExp): string {
  if (typeof value !== 'string' || !pattern.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const action = data.action
  if (action === 'preview') {
    for (const key of Object.keys(data)) {
      if (!PREVIEW_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    return { action: 'preview', anchor: parseHex(data.anchor, HEX_64_RE) }
  }
  if (action === 'apply') {
    for (const key of Object.keys(data)) {
      if (!APPLY_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    if (typeof data.confirmed !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    return {
      action: 'apply',
      anchor: parseHex(data.anchor, HEX_64_RE),
      handle: parseHex(data.handle, HEX_48_RE),
      confirmed: data.confirmed,
    }
  }
  if (action === 'discard') {
    for (const key of Object.keys(data)) {
      if (!DISCARD_KEYS.has(key)) throw new PreviewError('unexpected_field')
    }
    return { action: 'discard', handle: parseHex(data.handle, HEX_48_RE) }
  }
  throw new PreviewError('unsupported_op')
}

function isPortRequestErrorLike(error: unknown): error is { code: string; data?: unknown } {
  if (error instanceof PortRequestError) return true
  return (
    error instanceof Error &&
    error.name === 'PortRequestError' &&
    typeof (error as { code?: unknown }).code === 'string'
  )
}

function classifyHostError(error: unknown): PreviewError {
  if (error instanceof PreviewError) return error
  if (isPortRequestErrorLike(error)) {
    switch (error.code) {
      case 'busy':
        return new PreviewError('session_busy')
      case 'conflict':
        return new PreviewError('conflict')
      case 'not_found':
        return new PreviewError('not_found')
      case 'invalid_params':
        return new PreviewError('invalid_request')
      case 'restricted':
        return new PreviewError('operation_restricted')
      case 'agent_unavailable':
        return new PreviewError('agent_unavailable')
      case 'auth_required':
        return new PreviewError('auth_required')
    }
  }
  return new PreviewError(toSafeErrorCode(error, 'request_failed'))
}

function stripControl(text: string): string {
  return text.replace(CONTROL_CHARS_RE, '').trim()
}

function sanitizeDisplayPath(raw: string): string {
  const normalized = stripControl(redactLogText(raw)).replaceAll('\\', '/')
  if (!normalized) return 'file'
  if (
    normalized.startsWith('/') ||
    normalized.startsWith('//') ||
    WINDOWS_ABS_RE.test(normalized)
  ) {
    const segments = normalized.split('/').filter((segment) => segment.length > 0)
    const tail = segments.slice(-2).join('/')
    return tail ? `…/${tail}` : '…'
  }
  return normalized
}

function sanitizeRootName(rawName: string | undefined, rawPath: string | undefined): string {
  const candidate = rawName && rawName.trim() ? rawName : (rawPath ?? '')
  const normalized = stripControl(redactLogText(candidate)).replaceAll('\\', '/')
  const leaf = normalized
    .split('/')
    .filter((segment) => segment.length > 0)
    .at(-1)
  return leaf || 'workspace'
}

function isValidDigest(item: unknown): item is TurnUndoFileDigest {
  if (!isRecord(item)) return false
  if (typeof item.path !== 'string' || item.path.length === 0 || item.path.includes('\0')) {
    return false
  }
  if (item.rootPath !== undefined && (typeof item.rootPath !== 'string' || !item.rootPath)) {
    return false
  }
  if (typeof item.exists !== 'boolean') return false
  if (item.sha256 !== null && (typeof item.sha256 !== 'string' || !HEX_64_RE.test(item.sha256))) {
    return false
  }
  if (
    item.size !== null &&
    (typeof item.size !== 'number' || !Number.isSafeInteger(item.size) || item.size < 0)
  ) {
    return false
  }
  return true
}

function digestLookupKey(rootPath: string | undefined, filePath: string): string {
  return `${rootPath ?? ''}\0${filePath}`
}

function sameToolIds(a: readonly string[], b: readonly string[]): boolean {
  if (a.length !== b.length) return false
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false
  }
  return true
}

function buildReversePatch(
  file: TurnUndoFilePreview,
  safePath: string,
): { additions: number; deletions: number; preview: string } {
  if (file.status !== 'ready') {
    return { additions: 0, deletions: 0, preview: '' }
  }
  const oldRaw = file.action === 'restore' ? null : file.beforeText
  const newRaw = file.action === 'delete' ? '' : (file.afterText ?? '')
  const oldText = oldRaw === null ? null : redactLogText(oldRaw).replaceAll('\r\n', '\n')
  const newText = redactLogText(newRaw).replaceAll('\r\n', '\n')
  if (oldText === '' && newText === '') {
    return { additions: 0, deletions: 0, preview: '' }
  }
  const compacted = compactHostDiff(
    {
      type: 'diff',
      path: safePath,
      oldText,
      newText,
    },
    { options: { threshold: 0, maxRatio: 1 } },
  )
  const patch = structuredDiffToPatch(
    compacted.hunks && compacted.hunks.length > 0
      ? compacted
      : {
          type: 'diff',
          path: safePath,
          oldText: oldText ?? '',
          newText,
          oldStart: 1,
          newStart: 1,
          atEnd: true,
        },
    { fileName: safePath },
  )
  if (!patch) {
    return { additions: 0, deletions: 0, preview: '' }
  }
  let additions = 0
  let deletions = 0
  const lines = patch.slice(0, -1).split('\n').slice(3)
  for (const line of lines) {
    if (line.startsWith('+')) additions++
    else if (line.startsWith('-')) deletions++
  }
  return {
    additions,
    deletions,
    preview: patchPreview(lines),
  }
}

export class TurnundoService {
  private readonly context: TurnundoServiceContext
  private readonly now: () => number
  private readonly ttlMs: number
  private readonly previews = new Map<string, StoredPreview>()
  private readonly applyingSessions = new Set<string>()
  private closed = false

  constructor(context: ServiceContext, options?: TurnundoServiceOptions) {
    this.context = context as TurnundoServiceContext
    this.now = options?.now ?? (() => Date.now())
    this.ttlMs = options?.ttlMs ?? DEFAULT_PREVIEW_TTL_MS
  }

  async close(): Promise<void> {
    this.closed = true
    this.previews.clear()
    this.applyingSessions.clear()
  }

  async handle(id: number, _token: number, data: unknown): Promise<WireTurnUndoResponse> {
    if (this.closed) throw new PreviewError('request_failed')
    const req = parseRequest(data)
    this.pruneExpired()

    switch (req.action) {
      case 'discard':
        return this.handleDiscard(id, req.handle)
      case 'preview':
        return this.handlePreview(id, req.anchor)
      case 'apply':
        return this.handleApply(id, req.anchor, req.handle, req.confirmed)
    }
  }

  private pruneExpired(): void {
    const current = this.now()
    for (const [handle, entry] of this.previews) {
      if (current > entry.expiresAt) {
        this.previews.delete(handle)
      }
    }
  }

  private invalidateTurnHandles(rowId: number, anchor: string): void {
    for (const [handle, entry] of this.previews) {
      if (entry.rowId === rowId && entry.anchor === anchor) {
        this.previews.delete(handle)
      }
    }
  }

  private invalidateSessionHandles(sessionId: string): void {
    for (const [handle, entry] of this.previews) {
      if (entry.sessionId === sessionId) {
        this.previews.delete(handle)
      }
    }
  }

  private resolveTurn(id: number, anchor: string): TurnToolsResolution {
    if (typeof this.context.turnTools !== 'function') {
      throw new PreviewError('operation_restricted')
    }
    const boundSessionId = this.context.session(id)
    const resolved = this.context.turnTools(id, anchor)
    if (!resolved) {
      throw new PreviewError('not_found')
    }
    if (typeof resolved.sessionId !== 'string' || resolved.sessionId !== boundSessionId) {
      throw new PreviewError('conflict')
    }
    if (
      !Array.isArray(resolved.toolIds) ||
      resolved.toolIds.length === 0 ||
      resolved.toolIds.length > TURN_UNDO_TOOL_LIMIT
    ) {
      throw new PreviewError('not_found')
    }
    const unique: string[] = []
    const seen = new Set<string>()
    for (const rawId of resolved.toolIds) {
      const parsed = parseEntryId(rawId)
      if (!parsed) throw new PreviewError('invalid_entry')
      if (!seen.has(parsed)) {
        seen.add(parsed)
        unique.push(parsed)
      }
    }
    if (unique.length === 0) {
      throw new PreviewError('not_found')
    }
    return { sessionId: boundSessionId, toolIds: unique }
  }

  private handleDiscard(id: number, handle: string): WireTurnUndoResponse {
    const stored = this.previews.get(handle)
    if (stored && stored.rowId === id) {
      this.previews.delete(handle)
    }
    return { kind: 'discarded' }
  }

  private async handlePreview(id: number, anchor: string): Promise<WireTurnUndoPreview> {
    const turn = this.resolveTurn(id, anchor)
    if (this.applyingSessions.has(turn.sessionId)) {
      throw new PreviewError('session_busy')
    }
    let raw: TurnUndoPreview
    try {
      raw = await this.context.port.request('sessions.previewUndoTurn', {
        sessionId: turn.sessionId,
        toolIds: [...turn.toolIds],
      })
    } catch (error: unknown) {
      throw classifyHostError(error)
    }
    if (this.closed) throw new PreviewError('request_failed')
    // Re-check that the row still maps to the same session and turn after awaiting the host.
    const after = this.resolveTurn(id, anchor)
    if (after.sessionId !== turn.sessionId || !sameToolIds(after.toolIds, turn.toolIds)) {
      throw new PreviewError('conflict')
    }
    return this.projectAndStorePreview(id, turn.sessionId, anchor, turn.toolIds, raw)
  }

  private async handleApply(
    id: number,
    anchor: string,
    handle: string,
    confirmed: boolean,
  ): Promise<WireTurnUndoResponse> {
    if (!confirmed) {
      throw new PreviewError('operation_restricted')
    }

    // Consume the handle atomically before any async boundary so concurrent or repeated
    // calls with the same handle can never replay an undo write.
    const stored = this.previews.get(handle)
    if (!stored) {
      throw new PreviewError('conflict')
    }
    this.previews.delete(handle)

    if (this.now() > stored.expiresAt) {
      throw new PreviewError('conflict')
    }
    if (stored.rowId !== id || stored.anchor !== anchor) {
      throw new PreviewError('conflict')
    }

    const currentTurn = this.resolveTurn(id, anchor)
    if (
      currentTurn.sessionId !== stored.sessionId ||
      !sameToolIds(currentTurn.toolIds, stored.toolIds)
    ) {
      throw new PreviewError('conflict')
    }

    if (this.applyingSessions.has(stored.sessionId)) {
      throw new PreviewError('session_busy')
    }
    this.applyingSessions.add(stored.sessionId)
    try {
      const outcome: TurnUndoResult = await this.context.port.request('sessions.undoTurn', {
        sessionId: stored.sessionId,
        toolIds: [...stored.toolIds],
        expectedDigests: stored.fileDigests.map((digest) => ({ ...digest })),
      })
      if (this.closed) throw new PreviewError('request_failed')
      if (!isRecord(outcome) || typeof outcome.status !== 'string') {
        throw new PreviewError('request_failed')
      }
      if (outcome.status === 'applied') {
        this.invalidateSessionHandles(stored.sessionId)
        const revertedCount = Array.isArray(outcome.revertedFiles)
          ? outcome.revertedFiles.length
          : 0
        const deletedCount = Array.isArray(outcome.deletedFiles) ? outcome.deletedFiles.length : 0
        const restoredCount = Array.isArray(outcome.restoredFiles)
          ? outcome.restoredFiles.length
          : 0
        return {
          kind: 'applied',
          anchor,
          revertedCount,
          deletedCount,
          restoredCount,
          totalCount: revertedCount + deletedCount + restoredCount,
        }
      }
      if (outcome.status === 'stale') {
        const changedPaths = Array.isArray(outcome.changedPaths)
          ? outcome.changedPaths
              .filter((item): item is string => typeof item === 'string' && item.length > 0)
              .slice(0, MAX_DISPLAY_FILES)
              .map(sanitizeDisplayPath)
          : []
        const preview = this.projectAndStorePreview(
          id,
          stored.sessionId,
          anchor,
          stored.toolIds,
          outcome.preview,
        )
        return {
          kind: 'stale',
          anchor,
          changedPaths,
          preview,
        }
      }
      if (outcome.status === 'conflict') {
        const preview = this.projectAndStorePreview(
          id,
          stored.sessionId,
          anchor,
          stored.toolIds,
          outcome.preview,
        )
        return {
          kind: 'conflict',
          anchor,
          preview,
        }
      }
      throw new PreviewError('request_failed')
    } catch (error: unknown) {
      throw classifyHostError(error)
    } finally {
      this.applyingSessions.delete(stored.sessionId)
    }
  }

  private projectAndStorePreview(
    rowId: number,
    sessionId: string,
    anchor: string,
    toolIds: readonly string[],
    raw: unknown,
  ): WireTurnUndoPreview {
    if (!isRecord(raw)) {
      throw new PreviewError('request_failed')
    }
    const fingerprint = typeof raw.fingerprint === 'string' ? raw.fingerprint : ''
    const rawDigests = Array.isArray(raw.fileDigests) ? raw.fileDigests : null
    const rawFiles = Array.isArray(raw.affectedFiles) ? raw.affectedFiles : null
    const rawConflicts = Array.isArray(raw.conflicts) ? raw.conflicts : null
    const rawCanApply = raw.canApply === true
    const alreadyUndone = raw.alreadyUndone === true

    if (!rawDigests || !rawFiles || !rawConflicts) {
      throw new PreviewError('request_failed')
    }

    let incomplete = false
    if (!HEX_64_RE.test(fingerprint) || rawDigests.length > TURN_UNDO_DIGEST_LIMIT) {
      incomplete = true
    }

    const validDigests: TurnUndoFileDigest[] = []
    const digestKeys = new Set<string>()
    for (const item of rawDigests) {
      if (!isValidDigest(item)) {
        incomplete = true
        break
      }
      validDigests.push({
        path: item.path,
        ...(item.rootPath !== undefined ? { rootPath: item.rootPath } : {}),
        exists: item.exists,
        sha256: item.sha256,
        size: item.size,
      })
      digestKeys.add(digestLookupKey(item.rootPath, item.path))
    }

    if (rawFiles.length > MAX_DISPLAY_FILES || rawConflicts.length > MAX_DISPLAY_CONFLICTS) {
      incomplete = true
    }

    const rootKeyByPath = new Map<string, { rootKey: string; rootName: string }>()
    const rootInfoFor = (
      rootPath: string | undefined,
      rootName: string | undefined,
    ): { rootKey: string; rootName: string } | undefined => {
      if (!rootPath) return undefined
      const existing = rootKeyByPath.get(rootPath)
      if (existing) return existing
      const created = {
        rootKey: `r${rootKeyByPath.size}`,
        rootName: sanitizeRootName(rootName, rootPath),
      }
      rootKeyByPath.set(rootPath, created)
      return created
    }

    const counts: WireTurnUndoCounts = {
      total: rawFiles.length,
      revert: 0,
      delete: 0,
      restore: 0,
      conflict: 0,
      unsupported: 0,
    }

    const files: WireTurnUndoFile[] = []
    const signatureParts: string[] = []
    for (const item of rawFiles.slice(0, MAX_DISPLAY_FILES)) {
      if (!isRecord(item)) {
        incomplete = true
        continue
      }
      const rawPath = typeof item.path === 'string' ? item.path : ''
      const action = item.action as TurnUndoAction
      const status = item.status as 'ready' | 'conflict' | 'unsupported'
      const reason = item.reason as TurnUndoReason | undefined
      if (
        !rawPath ||
        rawPath.includes('\0') ||
        !VALID_ACTIONS.has(action) ||
        !VALID_STATUSES.has(status) ||
        (reason !== undefined && !VALID_REASONS.has(reason))
      ) {
        incomplete = true
        continue
      }
      const rootPath =
        typeof item.rootPath === 'string' && item.rootPath ? item.rootPath : undefined
      const rootName = typeof item.rootName === 'string' ? item.rootName : undefined
      const rootInfo = rootInfoFor(rootPath, rootName)
      const rootRelative =
        typeof item.rootRelativePath === 'string' && item.rootRelativePath.trim()
          ? item.rootRelativePath
          : undefined
      const safePath = sanitizeDisplayPath(rootRelative ?? rawPath)

      if (action === 'revert') counts.revert++
      else if (action === 'delete') counts.delete++
      else counts.restore++
      if (status === 'conflict') counts.conflict++
      else if (status === 'unsupported') counts.unsupported++

      if (status === 'ready' && !digestKeys.has(digestLookupKey(rootPath, rawPath))) {
        incomplete = true
      }

      const filePreview: TurnUndoFilePreview = {
        path: rawPath,
        displayPath: typeof item.displayPath === 'string' ? item.displayPath : rawPath,
        ...(rootPath !== undefined ? { rootPath } : {}),
        ...(rootName !== undefined ? { rootName } : {}),
        ...(rootRelative !== undefined ? { rootRelativePath: rootRelative } : {}),
        action,
        status,
        ...(reason !== undefined ? { reason } : {}),
        beforeText: typeof item.beforeText === 'string' ? item.beforeText : null,
        afterText: typeof item.afterText === 'string' ? item.afterText : null,
        editCount:
          typeof item.editCount === 'number' &&
          Number.isSafeInteger(item.editCount) &&
          item.editCount > 0
            ? item.editCount
            : 1,
      }
      const diff = buildReversePatch(filePreview, safePath)
      files.push({
        path: safePath,
        ...(rootInfo ? { rootKey: rootInfo.rootKey, rootName: rootInfo.rootName } : {}),
        action,
        status,
        ...(reason !== undefined ? { reason } : {}),
        editCount: filePreview.editCount,
        additions: diff.additions,
        deletions: diff.deletions,
        preview: diff.preview,
      })
      signatureParts.push(`${rootInfo?.rootKey ?? ''}\0${safePath}\0${action}\0${status}`)
    }

    const conflicts: WireTurnUndoConflict[] = []
    for (const item of rawConflicts.slice(0, MAX_DISPLAY_CONFLICTS)) {
      if (!isRecord(item)) {
        incomplete = true
        continue
      }
      const rawPath = typeof item.path === 'string' ? item.path : ''
      const reason = item.reason as TurnUndoReason
      if (!rawPath || rawPath.includes('\0') || !VALID_REASONS.has(reason)) {
        incomplete = true
        continue
      }
      const rootPath =
        typeof item.rootPath === 'string' && item.rootPath ? item.rootPath : undefined
      const rootName = typeof item.rootName === 'string' ? item.rootName : undefined
      const rootInfo = rootInfoFor(rootPath, rootName)
      conflicts.push({
        path: sanitizeDisplayPath(rawPath),
        ...(rootInfo ? { rootKey: rootInfo.rootKey, rootName: rootInfo.rootName } : {}),
        reason,
      })
    }

    const roots: WireTurnUndoRoot[] = []
    if (Array.isArray(raw.roots)) {
      for (const item of raw.roots) {
        if (!isRecord(item) || typeof item.rootPath !== 'string' || !item.rootPath) continue
        const rootInfo = rootInfoFor(
          item.rootPath,
          typeof item.rootName === 'string' ? item.rootName : undefined,
        )
        if (!rootInfo) continue
        roots.push({
          rootKey: rootInfo.rootKey,
          rootName: rootInfo.rootName,
          fileCount:
            typeof item.fileCount === 'number' &&
            Number.isSafeInteger(item.fileCount) &&
            item.fileCount >= 0
              ? item.fileCount
              : 0,
          conflictCount:
            typeof item.conflictCount === 'number' &&
            Number.isSafeInteger(item.conflictCount) &&
            item.conflictCount >= 0
              ? item.conflictCount
              : 0,
        })
      }
    }

    // Refuse to allow applying unless every file is ready, verified with digests,
    // free of conflicts, and completely represented in the preview.
    const allReady = files.length > 0 && files.every((file) => file.status === 'ready')
    if (rawCanApply && !alreadyUndone && (!allReady || validDigests.length === 0)) {
      incomplete = true
    }

    const canApply =
      rawCanApply &&
      !alreadyUndone &&
      !incomplete &&
      conflicts.length === 0 &&
      allReady &&
      validDigests.length > 0

    // Any refreshed preview supersedes older handles for this turn.
    this.invalidateTurnHandles(rowId, anchor)

    let handle: string | null = null
    let expiresAt: number | null = null
    if (canApply) {
      const createdAt = this.now()
      expiresAt = createdAt + this.ttlMs
      handle = randomBytes(24).toString('hex')
      const filesSignature = createHash('sha256')
        .update(JSON.stringify(signatureParts))
        .digest('hex')
      while (this.previews.size >= MAX_STORED_PREVIEWS) {
        const oldest = this.previews.keys().next().value
        if (!oldest) break
        this.previews.delete(oldest)
      }
      this.previews.set(handle, {
        handle,
        rowId,
        sessionId,
        anchor,
        toolIds: [...toolIds],
        fingerprint,
        fileDigests: validDigests,
        filesSignature,
        createdAt,
        expiresAt,
      })
    }

    return {
      kind: 'preview',
      anchor,
      handle,
      expiresAt,
      canApply,
      alreadyUndone,
      incomplete,
      counts,
      files,
      conflicts,
      roots,
    }
  }
}
