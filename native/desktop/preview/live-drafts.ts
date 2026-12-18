// Local persisted plain-text composer drafts and manual prompt stash for live
// synced sessions. Stores a single dedicated JSON file inside the locked GPUI
// profile, enforces symlink/hardlink/size/mode checks and atomic serialized
// writes, gates reads/writes on `general.restoreLastSession`, blocks sensitive
// secrets, slash commands, attachments and non-eligible sessions, and never
// resurrects stale text when a newer draft or stash entry is skipped.
import { Buffer } from 'node:buffer'
import { lstat, mkdir, readFile, unlink } from 'node:fs/promises'
import { dirname, join } from 'node:path'
import { platform } from 'node:process'
import type { HostEvent } from '@shared/agent-host'
import { harnessOf, isAgentId } from '@shared/agents'
import { redactLogText } from '@shared/log/process-log'
import type { SettingsFile } from '@shared/settings'
import type { SessionView } from '@shared/thread'
import { isAbsolutePath, isInside } from '../../../src/agent-host/paths'
import { writeFileAtomic } from '../../../src/host-services/json-file'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

export const DRAFTS_FILE_NAME = 'composer-drafts.json'
export const MAX_ITEM_BYTES = 32 * 1024
export const MAX_STASH_ITEMS = 50
export const MAX_SESSION_BYTES = 128 * 1024
const MAX_STORE_SESSIONS = 64
const MAX_STORE_FILE_BYTES = 2 * 1024 * 1024
const MAX_WIRE_STASH_INPUT = 256
const MAX_WIRE_TEXT_BYTES = 1024 * 1024
const MAX_U32 = 0xffff_ffff

const LOAD_KEYS = new Set(['action'])
const SAVE_KEYS = new Set(['action', 'draft', 'stash'])
const CLEAR_KEYS = new Set(['action'])

const EXTRA_SENSITIVE_RE =
  /(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|Authorization\s*:\s*Bearer\s+\S+|\b(?:sk-[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9]{20,}|xox[baprs]-[A-Za-z0-9-]{10,}|AKIA[0-9A-Z]{16})\b)/

const SKIP_PRIORITY: Readonly<Record<DraftSkipReason, number>> = {
  disabled: 0,
  sensitive: 1,
  command: 2,
  too_large: 3,
}

export type DraftSkipReason = 'disabled' | 'sensitive' | 'command' | 'too_large'

export interface WireDraftsLoadResult {
  action: 'load'
  enabled: boolean
  draft: string | null
  stash: string[]
}

export interface WireDraftsSaveResult {
  action: 'save'
  saved: boolean
  skipped?: DraftSkipReason
}

export interface WireDraftsClearResult {
  action: 'clearDraft'
  cleared: boolean
}

export interface WireDraftsCleanupFailedEvent {
  event: 'cleanupFailed'
  error: SafeErrorCode
}

export type WireDraftsResult = WireDraftsLoadResult | WireDraftsSaveResult | WireDraftsClearResult

export interface DraftsSettings {
  snapshot(): Pick<SettingsFile, 'general'>
  onRestoreLastSessionDisable?(handler: () => Promise<void>): () => void
}

interface StoredSessionDraft {
  draft: string | null
  stash: string[]
  updatedAt: number
}

interface DraftsStoreFile {
  version: 1
  sessions: Record<string, StoredSessionDraft>
}

type ParsedRequest =
  { action: 'load' } | { action: 'save'; draft: string; stash: string[] } | { action: 'clearDraft' }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasForbiddenControl(value: string): boolean {
  for (let i = 0; i < value.length; i += 1) {
    const code = value.charCodeAt(i)
    if (code >= 0xd800 && code <= 0xdfff) {
      // Allow valid UTF-16 surrogate pairs; reject lone surrogates.
      if (code <= 0xdbff && i + 1 < value.length) {
        const next = value.charCodeAt(i + 1)
        if (next >= 0xdc00 && next <= 0xdfff) {
          i += 1
          continue
        }
      }
      return true
    }
    if (code === 0x7f) return true
    if (code < 0x20 && code !== 0x09 && code !== 0x0a && code !== 0x0d) return true
  }
  return false
}

function parseRowId(id: number): number {
  if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 0 || id > MAX_U32) {
    throw new PreviewError('invalid_session_id')
  }
  return id
}

function parseRequestToken(token: number): number {
  if (typeof token !== 'number' || !Number.isSafeInteger(token) || token < 1 || token > MAX_U32) {
    throw new PreviewError('invalid_token')
  }
  return token
}

function assertAllowedKeys(obj: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(obj)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data)) throw new PreviewError('invalid_request')
  const { action } = data
  if (typeof action !== 'string') throw new PreviewError('invalid_request')
  if (action === 'load') {
    assertAllowedKeys(data, LOAD_KEYS)
    return { action: 'load' }
  }
  if (action === 'clearDraft') {
    assertAllowedKeys(data, CLEAR_KEYS)
    return { action: 'clearDraft' }
  }
  if (action !== 'save') throw new PreviewError('unsupported_op')

  assertAllowedKeys(data, SAVE_KEYS)
  if (typeof data.draft !== 'string' || !Array.isArray(data.stash)) {
    throw new PreviewError('invalid_request')
  }
  if (data.stash.length > MAX_WIRE_STASH_INPUT) {
    throw new PreviewError('text_too_long')
  }
  if (Buffer.byteLength(data.draft, 'utf8') > MAX_WIRE_TEXT_BYTES) {
    throw new PreviewError('text_too_long')
  }
  if (hasForbiddenControl(data.draft)) {
    throw new PreviewError('invalid_request')
  }
  const stash: string[] = []
  for (const item of data.stash) {
    if (typeof item !== 'string' || hasForbiddenControl(item)) {
      throw new PreviewError('invalid_request')
    }
    if (Buffer.byteLength(item, 'utf8') > MAX_WIRE_TEXT_BYTES) {
      throw new PreviewError('text_too_long')
    }
    stash.push(item)
  }
  return { action: 'save', draft: data.draft, stash }
}

function isSensitiveText(text: string): boolean {
  return redactLogText(text) !== text || EXTRA_SENSITIVE_RE.test(text)
}

function isSlashCommandText(text: string): boolean {
  return text.trimStart().startsWith('/')
}

function pickSkipReason(
  current: DraftSkipReason | undefined,
  next: DraftSkipReason,
): DraftSkipReason {
  if (!current) return next
  return SKIP_PRIORITY[next] < SKIP_PRIORITY[current] ? next : current
}

function classifyPersistableText(text: string): 'ok' | Exclude<DraftSkipReason, 'disabled'> {
  if (isSensitiveText(text)) return 'sensitive'
  if (isSlashCommandText(text)) return 'command'
  if (Buffer.byteLength(text, 'utf8') > MAX_ITEM_BYTES) return 'too_large'
  return 'ok'
}

function isEligibleOrigin(origin: SessionView['origin'] | undefined): boolean {
  return origin === undefined || origin === 'user' || origin === 'bot_main'
}

function resolveStorePath(profile: string): string {
  if (!profile || !isAbsolutePath(profile, platform)) {
    throw new PreviewError('operation_restricted')
  }
  const target = join(profile, DRAFTS_FILE_NAME)
  if (!isInside(target, profile, platform)) {
    throw new PreviewError('operation_restricted')
  }
  return target
}

async function assertSafeProfileDir(profile: string): Promise<void> {
  const info = await lstat(profile).catch(() => null)
  if (!info || info.isSymbolicLink() || !info.isDirectory()) {
    throw new PreviewError('request_failed')
  }
}

async function assertSafeRegularOrMissing(filePath: string, maxBytes?: number): Promise<boolean> {
  let info
  try {
    info = await lstat(filePath)
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'ENOENT') return false
    throw new PreviewError('request_failed')
  }
  if (info.isSymbolicLink() || !info.isFile() || info.nlink !== 1) {
    throw new PreviewError('request_failed')
  }
  if (maxBytes !== undefined && info.size > maxBytes) {
    throw new PreviewError('request_failed')
  }
  return true
}

function validateStoredEntry(raw: unknown): StoredSessionDraft {
  if (!isRecord(raw)) throw new PreviewError('request_failed')
  const { draft, stash, updatedAt } = raw
  if (draft !== null && typeof draft !== 'string') throw new PreviewError('request_failed')
  if (!Array.isArray(stash) || stash.length > MAX_STASH_ITEMS) {
    throw new PreviewError('request_failed')
  }
  if (typeof updatedAt !== 'number' || !Number.isSafeInteger(updatedAt) || updatedAt < 0) {
    throw new PreviewError('request_failed')
  }
  let sessionBytes = 0
  let cleanDraft: string | null = null
  if (draft !== null) {
    if (hasForbiddenControl(draft) || classifyPersistableText(draft) !== 'ok') {
      throw new PreviewError('request_failed')
    }
    sessionBytes += Buffer.byteLength(draft, 'utf8')
    cleanDraft = draft
  }
  const cleanStash: string[] = []
  for (const item of stash) {
    if (
      typeof item !== 'string' ||
      item.trim().length === 0 ||
      hasForbiddenControl(item) ||
      classifyPersistableText(item) !== 'ok'
    ) {
      throw new PreviewError('request_failed')
    }
    sessionBytes += Buffer.byteLength(item, 'utf8')
    if (sessionBytes > MAX_SESSION_BYTES) throw new PreviewError('request_failed')
    cleanStash.push(item)
  }
  return { draft: cleanDraft, stash: cleanStash, updatedAt }
}

function parseStoreFile(raw: unknown): DraftsStoreFile {
  if (!isRecord(raw) || raw.version !== 1 || !isRecord(raw.sessions)) {
    throw new PreviewError('request_failed')
  }
  const sessions: Record<string, StoredSessionDraft> = Object.create(null)
  const entries = Object.entries(raw.sessions)
  if (entries.length > MAX_STORE_SESSIONS) throw new PreviewError('request_failed')
  for (const [sessionId, value] of entries) {
    if (
      !sessionId ||
      sessionId.length > 512 ||
      hasForbiddenControl(sessionId) ||
      sessionId === '__proto__' ||
      sessionId === 'constructor' ||
      sessionId === 'prototype'
    ) {
      throw new PreviewError('request_failed')
    }
    sessions[sessionId] = validateStoredEntry(value)
  }
  return { version: 1, sessions }
}

function pruneStore(store: DraftsStoreFile, keepSessionId?: string): void {
  const keys = Object.keys(store.sessions)
  if (keys.length <= MAX_STORE_SESSIONS) return
  const removable = keys
    .filter((key) => key !== keepSessionId)
    .sort((a, b) => store.sessions[a]!.updatedAt - store.sessions[b]!.updatedAt)
  let excess = keys.length - MAX_STORE_SESSIONS
  for (const key of removable) {
    if (excess <= 0) break
    delete store.sessions[key]
    excess -= 1
  }
}

async function readStore(profile: string): Promise<DraftsStoreFile> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  const exists = await assertSafeRegularOrMissing(filePath, MAX_STORE_FILE_BYTES)
  if (!exists) {
    return { version: 1, sessions: Object.create(null) }
  }
  let text: string
  try {
    text = await readFile(filePath, 'utf8')
  } catch {
    throw new PreviewError('request_failed')
  }
  if (Buffer.byteLength(text, 'utf8') > MAX_STORE_FILE_BYTES) {
    throw new PreviewError('request_failed')
  }
  let parsed: unknown
  try {
    parsed = JSON.parse(text) as unknown
  } catch {
    throw new PreviewError('request_failed')
  }
  return parseStoreFile(parsed)
}

async function writeOrRemoveStore(profile: string, store: DraftsStoreFile): Promise<void> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  const tmpPath = `${filePath}.tmp`
  await assertSafeRegularOrMissing(filePath)
  await assertSafeRegularOrMissing(tmpPath)

  const sessionKeys = Object.keys(store.sessions)
  if (sessionKeys.length === 0) {
    try {
      await unlink(filePath)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
        throw new PreviewError('request_failed')
      }
    }
    return
  }

  const serialized = `${JSON.stringify({ version: 1, sessions: store.sessions }, null, 2)}\n`
  if (Buffer.byteLength(serialized, 'utf8') > MAX_STORE_FILE_BYTES) {
    throw new PreviewError('text_too_long')
  }
  try {
    await mkdir(dirname(filePath), { recursive: true, mode: 0o700 })
    await writeFileAtomic(filePath, serialized, 0o600)
  } catch {
    throw new PreviewError('request_failed')
  }
}

/**
 * Safely deletes the dedicated GPUI drafts store file (and any stale `.tmp`) inside
 * `profile` after verifying directory and regular-file ownership. Never touches any
 * other file in the profile.
 */
export async function purgeDraftsStore(profile: string): Promise<void> {
  const filePath = resolveStorePath(profile)
  await assertSafeProfileDir(profile)
  for (const candidate of [filePath, `${filePath}.tmp`]) {
    const exists = await assertSafeRegularOrMissing(candidate)
    if (!exists) continue
    try {
      await unlink(candidate)
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== 'ENOENT') {
        throw new PreviewError('request_failed')
      }
    }
  }
}

export class DraftsService {
  private queue: Promise<void> = Promise.resolve()
  private closed = false
  private purgePending = false
  private readonly failedSessionPurges = new Set<string>()
  private readonly trackedRows = new Map<string, number>()
  private readonly unsubRestore?: () => void

  constructor(
    private readonly context: ServiceContext,
    private readonly settings: DraftsSettings,
    options?: { registerDisableHandler?: boolean },
  ) {
    if (options?.registerDisableHandler !== false) {
      this.unsubRestore = settings.onRestoreLastSessionDisable?.(() => this.purgeForDisable())
    }
  }

  private restoreEnabled(): boolean {
    return this.settings.snapshot().general.restoreLastSession === true
  }

  private serialize<T>(work: () => Promise<T>): Promise<T> {
    const run = this.queue.then(work, work)
    this.queue = run.then(
      () => undefined,
      () => undefined,
    )
    return run
  }

  private resolveEligibleSession(rowId: number, expectedSessionId?: string): string {
    const sessionId = this.context.session(rowId)
    if (typeof sessionId !== 'string' || !sessionId || !this.context.listed(sessionId)) {
      throw new PreviewError('session_not_started')
    }
    if (expectedSessionId !== undefined && sessionId !== expectedSessionId) {
      throw new PreviewError('conflict')
    }
    const summary = this.context.sessionDirectory.get(sessionId)
    if (!summary) throw new PreviewError('session_not_started')
    if (summary.archivedAt != null) throw new PreviewError('session_closed')
    if (summary.child) throw new PreviewError('operation_restricted')
    if (!isAgentId(summary.agentId) || harnessOf(summary.agentId) === 'fake-agent') {
      throw new PreviewError('operation_restricted')
    }
    if (typeof this.context.recoverySession !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const view = this.context.recoverySession(rowId)
    if (!view) throw new PreviewError('session_not_started')
    if (view.id !== sessionId || view.agentId !== summary.agentId) {
      throw new PreviewError('conflict')
    }
    if (view.parentId != null || !isEligibleOrigin(view.origin)) {
      throw new PreviewError('operation_restricted')
    }
    return sessionId
  }

  private assertStable(rowId: number, sessionId: string): void {
    if (this.closed) throw new PreviewError('request_failed')
    this.resolveEligibleSession(rowId, sessionId)
  }

  async handle(id: number, token: number, data: unknown): Promise<WireDraftsResult> {
    if (this.closed) throw new PreviewError('request_failed')
    const rowId = parseRowId(id)
    parseRequestToken(token)
    const request = parseRequest(data)
    const profile = this.context.profile
    resolveStorePath(profile)

    const sessionId = this.resolveEligibleSession(rowId)

    return this.serialize(async () => {
      this.assertStable(rowId, sessionId)

      if (!this.restoreEnabled()) {
        switch (request.action) {
          case 'load':
            return { action: 'load', enabled: false, draft: null, stash: [] }
          case 'save':
            return { action: 'save', saved: false, skipped: 'disabled' }
          case 'clearDraft':
            return { action: 'clearDraft', cleared: false }
        }
      }

      if (this.purgePending) {
        await purgeDraftsStore(profile)
        this.purgePending = false
        this.failedSessionPurges.clear()
      }
      if (this.failedSessionPurges.has(sessionId)) {
        throw new PreviewError('request_failed')
      }
      this.trackedRows.set(sessionId, rowId)

      if (request.action === 'load') {
        const store = await readStore(profile)
        this.assertStable(rowId, sessionId)
        if (!this.restoreEnabled()) {
          return { action: 'load', enabled: false, draft: null, stash: [] }
        }
        const entry = store.sessions[sessionId]
        return {
          action: 'load',
          enabled: true,
          draft: entry?.draft ?? null,
          stash: entry ? [...entry.stash] : [],
        }
      }

      if (request.action === 'clearDraft') {
        const store = await readStore(profile)
        this.assertStable(rowId, sessionId)
        if (!this.restoreEnabled()) {
          return { action: 'clearDraft', cleared: false }
        }
        const existing = store.sessions[sessionId]
        if (!existing || existing.draft === null) {
          return { action: 'clearDraft', cleared: false }
        }
        if (existing.stash.length === 0) {
          delete store.sessions[sessionId]
        } else {
          store.sessions[sessionId] = {
            draft: null,
            stash: existing.stash,
            updatedAt: Date.now(),
          }
        }
        await writeOrRemoveStore(profile, store)
        this.assertStable(rowId, sessionId)
        return { action: 'clearDraft', cleared: true }
      }

      // action === 'save'
      let skipped: DraftSkipReason | undefined
      let sessionBytes = 0
      let nextDraft: string | null = null

      if (request.draft.trim().length > 0) {
        const verdict = classifyPersistableText(request.draft)
        if (verdict === 'ok') {
          nextDraft = request.draft
          sessionBytes += Buffer.byteLength(request.draft, 'utf8')
        } else {
          skipped = pickSkipReason(skipped, verdict)
        }
      }

      const nextStash: string[] = []
      for (const item of request.stash) {
        if (item.trim().length === 0) continue
        if (nextStash.length >= MAX_STASH_ITEMS) {
          skipped = pickSkipReason(skipped, 'too_large')
          break
        }
        const verdict = classifyPersistableText(item)
        if (verdict !== 'ok') {
          skipped = pickSkipReason(skipped, verdict)
          continue
        }
        const itemBytes = Buffer.byteLength(item, 'utf8')
        if (sessionBytes + itemBytes > MAX_SESSION_BYTES) {
          skipped = pickSkipReason(skipped, 'too_large')
          continue
        }
        nextStash.push(item)
        sessionBytes += itemBytes
      }

      const store = await readStore(profile)
      this.assertStable(rowId, sessionId)
      if (!this.restoreEnabled()) {
        return { action: 'save', saved: false, skipped: 'disabled' }
      }

      if (nextDraft === null && nextStash.length === 0) {
        delete store.sessions[sessionId]
      } else {
        store.sessions[sessionId] = {
          draft: nextDraft,
          stash: nextStash,
          updatedAt: Date.now(),
        }
        pruneStore(store, sessionId)
      }

      await writeOrRemoveStore(profile, store)
      this.assertStable(rowId, sessionId)

      return skipped === undefined
        ? { action: 'save', saved: true }
        : { action: 'save', saved: false, skipped }
    })
  }

  /**
   * Serializes store removal after `restoreLastSession` commits to `false`, and
   * again before a persisted `false -> true` re-enable (so an earlier failed
   * purge across a process restart can never resurrect stale drafts).
   */
  async purgeForDisable(): Promise<void> {
    const profile = this.context.profile
    this.purgePending = true
    return this.serialize(async () => {
      await purgeDraftsStore(profile)
      this.purgePending = false
      this.failedSessionPurges.clear()
      this.trackedRows.clear()
    })
  }

  private async purgeSession(sessionId: string): Promise<void> {
    const profile = this.context.profile
    const rowId = this.trackedRows.get(sessionId) ?? 0
    return this.serialize(async () => {
      if (this.closed) return
      try {
        if (!this.restoreEnabled()) {
          this.trackedRows.delete(sessionId)
          return
        }
        const store = await readStore(profile)
        if (!Object.hasOwn(store.sessions, sessionId)) {
          this.failedSessionPurges.delete(sessionId)
          this.trackedRows.delete(sessionId)
          return
        }
        delete store.sessions[sessionId]
        await writeOrRemoveStore(profile, store)
        this.failedSessionPurges.delete(sessionId)
        this.trackedRows.delete(sessionId)
      } catch (error) {
        this.failedSessionPurges.add(sessionId)
        if (!this.closed) {
          this.context.emit(rowId, {
            event: 'cleanupFailed',
            error: toSafeErrorCode(error, 'cleanup_failed'),
          } satisfies WireDraftsCleanupFailedEvent)
        }
      }
    })
  }

  receive(event: HostEvent): void {
    if (this.closed || !isRecord(event)) return
    if (event.type === 'session.removed' && typeof event.sessionId === 'string') {
      void this.purgeSession(event.sessionId)
      return
    }
    if (
      event.type === 'session.summary' &&
      isRecord(event.summary) &&
      typeof event.summary.id === 'string' &&
      event.summary.archivedAt != null
    ) {
      void this.purgeSession(event.summary.id)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.unsubRestore?.()
    await this.queue
  }
}
