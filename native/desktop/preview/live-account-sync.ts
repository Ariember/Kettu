// Official Kettu cloud config sync transport, strict wire validation, and safe
// local recovery-code clipboard helpers used by AccountService.
import { spawn } from 'node:child_process'
import { win32 } from 'node:path'
import { ACCOUNT_URL } from '@shared/account-api'
import {
  isConfigSyncDomain,
  isValidSyncItemId,
  OFFICIAL_SYNC_BACKEND_ID,
  SYNC_MAX_BACKUPS,
  type ConfigSyncDomain,
  type SyncDeleteResult,
  type SyncPutResult,
  type SyncRemoteGetResult,
  type SyncRemoteItemMeta,
  type SyncRemoteStatus,
  type SyncStorageBackend,
} from '@shared/config-sync'
import { NotSignedIn } from '../../../src/host-services/account'
import {
  KettuCloudSyncBackend,
  SyncBackendError,
  type SyncBackendErrorCode,
} from '../../../src/host-services/sync/cloud-backend'
import {
  parseBotTakeoverFallback,
  parseTakeoverBotId,
} from '../../../src/host-services/sync/validation'
import type {
  LiveConfigSync,
  LiveConfigSyncDeps,
  TakeoverBotRequest,
  WireSyncAction as SyncAction,
  WireSyncProblem,
  WireSyncSnapshot,
  WireSyncState,
  WireTakeoverBotResult,
} from './live-config-sync'
import { parseBackupIndex, parseSyncExtras, parseSyncPreferences } from './live-sync-options'
import { parseReviewRequest, projectWorkspace } from './live-sync-review'
import { projectClientConflict } from './live-client-prefs'
import { parseHandoff, parseHandoffChoice, projectPeers } from './live-sync-handoff'
import { PreviewError } from './protocol'
import { registerReset } from './live-sync-reset'
import { parseStarter } from './live-sync-start'

export type {
  LiveConfigSyncDeps,
  SyncAction,
  TakeoverBotRequest,
  WireSyncProblem,
  WireSyncSnapshot,
  WireSyncState,
  WireTakeoverBotResult,
}

export type LiveConfigSyncHandle = Pick<LiveConfigSync, 'handle' | 'invalidate' | 'close'> &
  Partial<
    Pick<
      LiveConfigSync,
      | 'resume'
      | 'running'
      | 'compare'
      | 'takeoverBot'
      | 'startAutomatic'
      | 'localChanged'
      | 'resumed'
      | 'onAccountChanged'
      | 'flushAutomatic'
    >
  >

export const OFFICIAL_SYNC_ORIGIN = new URL(ACCOUNT_URL).origin
export const OFFICIAL_SYNC_BASE_PATH = '/api/v1/sync'

const DEFAULT_SYNC_TIMEOUT_MS = 30_000
const MAX_SYNC_TIMEOUT_MS = 60_000
const DEFAULT_CLIPBOARD_TIMEOUT_MS = 5_000
const MAX_RECOVERY_CODE_INPUT_CHARS = 1024
const MAX_CLIPBOARD_CODE_CHARS = 256
const SAFE_DEVICE_ID_RE = /^[a-zA-Z0-9._:-]{1,128}$/
const PRINTABLE_ASCII_RE = /^[\x20-\x7e]+$/
const WINDOWS_SYSTEM_ROOT_RE = /^[A-Za-z]:\\[^<>:"|?*\0]+$/
const ENCODED_SLASH_RE = /%2f|%5c/i
const DIGIT_RE = /^\d+$/
const TOKEN_SENTINEL = 'kettu-scoped-sync-token'

const SYNC_ACTIONS: ReadonlySet<string> = new Set<SyncAction>([
  'syncStatus',
  'syncCreate',
  'syncEnableFresh',
  'syncCopy',
  'syncRestore',
  'syncNow',
  'syncRollback',
  'syncConfigure',
  'syncHandoff',
  'syncReview',
  'syncResetReview',
  'syncResetVault',
])

const WIRE_SYNC_STATES: ReadonlySet<string> = new Set<WireSyncState>([
  'cloud-off',
  'signed-out',
  'unavailable',
  'no-key',
  'ready',
  'error',
])

const WIRE_SYNC_PROBLEMS: ReadonlySet<string> = new Set<WireSyncProblem>([
  'network',
  'storage',
  'account',
  'key',
  'vault-not-empty',
  'generation',
  'conflict',
  'clipboard',
  'sync',
  'permissions',
  'review',
  'reset-unknown',
  'reset-local',
  'reset-cancelled',
])

const ALLOWED_LIST_QUERY_KEYS: ReadonlySet<string> = new Set(['domain', 'since', 'includeDeleted'])

function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function hasControlOrSpace(value: string): boolean {
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i)
    if (code <= 0x20 || code === 0x7f || (code >= 0x80 && code <= 0x9f)) {
      return true
    }
  }
  return false
}

export function isSyncAction(value: unknown): value is SyncAction {
  return typeof value === 'string' && SYNC_ACTIONS.has(value)
}

function hasExactKeys(obj: Record<string, unknown>, expected: readonly string[]): boolean {
  const keys = Object.keys(obj)
  if (keys.length !== expected.length) return false
  for (const key of expected) {
    if (!Object.hasOwn(obj, key)) return false
  }
  return true
}

/**
 * Recognizes an explicit offline-remote Bot takeover request on the `account`
 * service and validates its `botId` and optional fallback persona snapshot
 * against the upstream sync validation contract.
 * Returns `null` when `data` is not targeting `takeoverBot`.
 */
export function parseTakeoverBotRequest(data: unknown): TakeoverBotRequest | null {
  if (!isPlainObject(data) || !Object.hasOwn(data, 'action') || data.action !== 'takeoverBot') {
    return null
  }
  const hasFallback = Object.hasOwn(data, 'fallback')
  const expectedKeys = hasFallback ? ['action', 'botId', 'fallback'] : ['action', 'botId']
  if (!hasExactKeys(data, expectedKeys)) {
    throw new PreviewError('invalid_request')
  }
  if (
    hasFallback &&
    data.fallback !== undefined &&
    data.fallback !== null &&
    !isPlainObject(data.fallback)
  ) {
    throw new PreviewError('invalid_request')
  }
  try {
    const botId = parseTakeoverBotId(data.botId)
    const fallback = hasFallback ? parseBotTakeoverFallback(data.fallback) : undefined
    return {
      action: 'takeoverBot',
      botId,
      ...(fallback ? { fallback } : {}),
    }
  } catch {
    throw new PreviewError('invalid_request')
  }
}

/**
 * Projects a `takeoverBot` handler response onto the fixed allowlisted wire shape.
 */
export function projectWireTakeoverBotResult(raw: unknown): WireTakeoverBotResult {
  if (!isPlainObject(raw) || raw.action !== 'takeoverBot') {
    throw new PreviewError('request_failed')
  }
  let botId: string
  try {
    botId = parseTakeoverBotId(raw.botId)
  } catch {
    throw new PreviewError('request_failed')
  }
  if ((raw.source !== 'backup' && raw.source !== 'fallback') || typeof raw.synced !== 'boolean') {
    throw new PreviewError('request_failed')
  }
  const out: WireTakeoverBotResult = {
    action: 'takeoverBot',
    botId,
    source: raw.source,
    synced: raw.synced,
  }
  if (raw.sync !== undefined) {
    out.sync = projectWireSyncSnapshot(raw.sync)
  }
  return out
}

/**
 * Recognizes sync actions on the `account` service and validates their top-level
 * wire shape before delegating to `LiveConfigSync.handle(data)`.
 * Returns `null` when `data` is not targeting a sync action.
 */
export function validateSyncWireRequest(data: unknown): SyncAction | null {
  if (!isPlainObject(data) || !Object.hasOwn(data, 'action')) return null
  const action = data.action
  if (!isSyncAction(action)) return null
  if (action === 'syncStatus') {
    if (!hasExactKeys(data, ['action'])) {
      throw new PreviewError('invalid_request')
    }
    return action
  }
  const expectedKeys = ['action', 'confirmed', 'revision']
  if (action === 'syncRestore') expectedKeys.push('recoveryCode')
  if (action === 'syncHandoff') {
    parseHandoffChoice(data)
    expectedKeys.push('choice', 'index')
  }
  if (action === 'syncEnableFresh') {
    parseStarter(data.starter)
    expectedKeys.push('starter')
  }
  if (action === 'syncConfigure') {
    parseSyncPreferences(data.preferences)
    expectedKeys.push('preferences')
  }
  if (action === 'syncReview') {
    parseReviewRequest(data)
    expectedKeys.push('choice', 'index')
  }
  if (action === 'syncRollback') {
    parseBackupIndex(data)
    expectedKeys.push('backup')
  }
  if ((action === 'syncNow' || action === 'syncRollback') && Object.hasOwn(data, 'extras')) {
    parseSyncExtras(data)
    expectedKeys.push('extras')
  }
  if (!hasExactKeys(data, expectedKeys)) {
    throw new PreviewError('invalid_request')
  }
  if (
    data.confirmed !== true ||
    typeof data.revision !== 'number' ||
    !Number.isSafeInteger(data.revision) ||
    data.revision < 0
  ) {
    throw new PreviewError('invalid_request')
  }
  if (
    action === 'syncRestore' &&
    (typeof data.recoveryCode !== 'string' ||
      data.recoveryCode.length > MAX_RECOVERY_CODE_INPUT_CHARS)
  ) {
    throw new PreviewError('invalid_request')
  }
  return action
}

/**
 * Projects a sync handler response onto the fixed allowlisted wire snapshot so
 * keys, recovery codes, account IDs, or unexpected fields can never cross the wire.
 */
export function projectWireSyncSnapshot(raw: unknown): WireSyncSnapshot {
  if (!isPlainObject(raw)) {
    throw new PreviewError('request_failed')
  }
  if (
    raw.action !== 'sync' ||
    typeof raw.revision !== 'number' ||
    !Number.isSafeInteger(raw.revision) ||
    raw.revision < 0 ||
    typeof raw.state !== 'string' ||
    !WIRE_SYNC_STATES.has(raw.state) ||
    typeof raw.hasKey !== 'boolean'
  ) {
    throw new PreviewError('request_failed')
  }
  const snapshot: WireSyncSnapshot = {
    action: 'sync',
    revision: raw.revision,
    state: raw.state as WireSyncState,
    hasKey: raw.hasKey,
  }
  if (raw.lastSyncAt !== undefined) {
    if (
      typeof raw.lastSyncAt !== 'number' ||
      !Number.isSafeInteger(raw.lastSyncAt) ||
      raw.lastSyncAt < 0
    ) {
      throw new PreviewError('request_failed')
    }
    snapshot.lastSyncAt = raw.lastSyncAt
  }
  if (raw.pulled !== undefined) {
    if (typeof raw.pulled !== 'number' || !Number.isSafeInteger(raw.pulled) || raw.pulled < 0) {
      throw new PreviewError('request_failed')
    }
    snapshot.pulled = raw.pulled
  }
  if (raw.pushed !== undefined) {
    if (typeof raw.pushed !== 'number' || !Number.isSafeInteger(raw.pushed) || raw.pushed < 0) {
      throw new PreviewError('request_failed')
    }
    snapshot.pushed = raw.pushed
  }
  if (raw.backupCount !== undefined) {
    if (
      typeof raw.backupCount !== 'number' ||
      !Number.isSafeInteger(raw.backupCount) ||
      raw.backupCount < 0
    ) {
      throw new PreviewError('request_failed')
    }
    snapshot.backupCount = raw.backupCount
  }
  if (raw.backups !== undefined) {
    if (
      !Array.isArray(raw.backups) ||
      raw.backups.length > SYNC_MAX_BACKUPS ||
      raw.backups.length !== snapshot.backupCount
    ) {
      throw new PreviewError('request_failed')
    }
    snapshot.backups = raw.backups.map((entry: unknown) => {
      if (
        !isPlainObject(entry) ||
        typeof entry.createdAt !== 'number' ||
        !Number.isSafeInteger(entry.createdAt) ||
        entry.createdAt < 0 ||
        typeof entry.sizeBytes !== 'number' ||
        !Number.isSafeInteger(entry.sizeBytes) ||
        entry.sizeBytes < 0
      ) {
        throw new PreviewError('request_failed')
      }
      return { createdAt: entry.createdAt, sizeBytes: entry.sizeBytes }
    })
  }
  for (const key of ['usedBytes', 'quotaBytes'] as const) {
    const value = raw[key]
    if (value === undefined) continue
    if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0)
      throw new PreviewError('request_failed')
    snapshot[key] = value
  }
  if (raw.problem !== undefined) {
    if (typeof raw.problem !== 'string' || !WIRE_SYNC_PROBLEMS.has(raw.problem)) {
      throw new PreviewError('request_failed')
    }
    snapshot.problem = raw.problem as WireSyncProblem
  }
  if (raw.clientConflict !== undefined) {
    if (snapshot.problem !== 'conflict' || snapshot.state !== 'error')
      throw new PreviewError('request_failed')
    snapshot.clientConflict = projectClientConflict(raw.clientConflict)
  }
  if (raw.rolledBack !== undefined) {
    if (typeof raw.rolledBack !== 'boolean') throw new PreviewError('request_failed')
    snapshot.rolledBack = raw.rolledBack
  }
  if (raw.copied !== undefined) {
    if (typeof raw.copied !== 'boolean') {
      throw new PreviewError('request_failed')
    }
    snapshot.copied = raw.copied
  }
  if (raw.preferences !== undefined) {
    if (!snapshot.hasKey) throw new PreviewError('request_failed')
    try {
      snapshot.preferences = parseSyncPreferences(raw.preferences)
    } catch {
      throw new PreviewError('request_failed')
    }
  }
  if (raw.freshThemes !== undefined) {
    if (snapshot.hasKey || snapshot.state !== 'no-key' || typeof raw.freshThemes !== 'boolean')
      throw new PreviewError('request_failed')
    snapshot.freshThemes = raw.freshThemes
  }
  if (raw.statistics !== undefined) {
    const stats = raw.statistics
    if (
      !snapshot.preferences?.enabled ||
      !isPlainObject(stats) ||
      typeof stats.objects !== 'number' ||
      !Number.isSafeInteger(stats.objects) ||
      stats.objects < 0 ||
      typeof stats.domains !== 'number' ||
      !Number.isSafeInteger(stats.domains) ||
      stats.domains < 0 ||
      stats.domains > stats.objects
    )
      throw new PreviewError('request_failed')
    snapshot.statistics = { objects: stats.objects, domains: stats.domains }
  }
  if (raw.resetReview !== undefined) {
    if (
      raw.resetReview !== true ||
      snapshot.state !== 'ready' ||
      !snapshot.hasKey ||
      !snapshot.preferences ||
      snapshot.problem
    )
      throw new PreviewError('request_failed')
    snapshot.resetReview = true
  }
  if (raw.resetCompleted !== undefined) {
    if (
      raw.resetCompleted !== true ||
      snapshot.state !== 'no-key' ||
      snapshot.hasKey ||
      snapshot.problem ||
      snapshot.resetReview
    )
      throw new PreviewError('request_failed')
    snapshot.resetCompleted = true
  }
  if (raw.workspace !== undefined) {
    if (!snapshot.preferences) throw new PreviewError('request_failed')
    snapshot.workspace = projectWorkspace(raw.workspace)
  }
  if (raw.handoff !== undefined) {
    snapshot.handoff = parseHandoff(raw.handoff)
    if (
      !['ready', 'no-key', 'error'].includes(snapshot.state) ||
      (snapshot.handoff.direction === 'incoming' && !snapshot.hasKey)
    )
      throw new PreviewError('request_failed')
  }
  if (raw.handoffPeers !== undefined) {
    if (
      (snapshot.hasKey &&
        !(
          snapshot.state === 'error' &&
          (snapshot.problem === 'key' || snapshot.problem === 'generation')
        )) ||
      !['no-key', 'error'].includes(snapshot.state)
    )
      throw new PreviewError('request_failed')
    snapshot.handoffPeers = projectPeers(raw.handoffPeers)
  }
  for (const field of ['relayAvailable', 'relayFailed'] as const) {
    if (raw[field] === undefined) continue
    if (typeof raw[field] !== 'boolean' || !snapshot.preferences)
      throw new PreviewError('request_failed')
    snapshot[field] = raw[field]
  }
  return snapshot
}

function createAbortError(message: string): Error {
  const error = new Error(message)
  error.name = 'AbortError'
  return error
}

function createSanitizedError(message: string): Error {
  return new Error(message)
}

class SyncUnauthorizedError extends Error {
  constructor() {
    super('Unauthorized')
    this.name = 'SyncUnauthorizedError'
  }
}

class SyncRedirectError extends Error {
  constructor() {
    super('Redirect blocked')
    this.name = 'SyncRedirectError'
  }
}

function isNotSignedInError(error: unknown): boolean {
  return error instanceof NotSignedIn || (error instanceof Error && error.name === 'NotSignedIn')
}

function isSyncUnauthorizedError(error: unknown): boolean {
  return error instanceof SyncUnauthorizedError
}

function safeBackendMessage(code: SyncBackendErrorCode): string {
  switch (code) {
    case 'pro_required':
      return 'Subscription required for cloud sync'
    case 'unauthorized':
      return 'Cloud sync authorization failed'
    case 'etag_mismatch':
      return 'Cloud sync item conflict'
    case 'vault_generation_mismatch':
      return 'Cloud sync vault generation mismatch'
    case 'quota_exceeded':
      return 'Cloud sync storage quota exceeded'
    case 'http_error':
      return 'Cloud sync service error'
    case 'network':
      return 'Cloud sync request failed'
  }
}

/**
 * Validates that a sync request strictly targets the official Kettu origin and
 * an allowlisted `/api/v1/sync` endpoint (never `/reset`, external origins, or
 * arbitrary account API paths).
 */
export function validateOfficialSyncUrl(input: unknown, method: string): string {
  if (typeof input !== 'string' || input.length === 0 || hasControlOrSpace(input)) {
    throw new SyncBackendError('network', safeBackendMessage('network'))
  }
  if (input.includes('\\')) {
    throw new SyncBackendError('network', safeBackendMessage('network'))
  }
  const queryStart = input.indexOf('?')
  const rawWithoutQuery = queryStart >= 0 ? input.slice(0, queryStart) : input
  const schemeIdx = rawWithoutQuery.indexOf('://')
  if (schemeIdx < 0) {
    throw new SyncBackendError('network', safeBackendMessage('network'))
  }
  const rawAfterOrigin = rawWithoutQuery.slice(schemeIdx + 3)
  const rawPathStart = rawAfterOrigin.indexOf('/')
  const rawPath = rawPathStart >= 0 ? rawAfterOrigin.slice(rawPathStart) : ''
  if (
    rawPath.includes('//') ||
    rawPath.includes('..') ||
    rawPath.endsWith('/') ||
    ENCODED_SLASH_RE.test(rawPath)
  ) {
    throw new SyncBackendError('network', safeBackendMessage('network'))
  }

  const parsed = URL.parse(input)
  if (
    !parsed ||
    parsed.protocol !== 'https:' ||
    parsed.origin !== OFFICIAL_SYNC_ORIGIN ||
    parsed.username !== '' ||
    parsed.password !== '' ||
    parsed.hash !== ''
  ) {
    throw new SyncBackendError('network', safeBackendMessage('network'))
  }

  const upperMethod = method.toUpperCase()
  const pathname = parsed.pathname

  if (pathname === `${OFFICIAL_SYNC_BASE_PATH}/status`) {
    if (upperMethod !== 'GET' || parsed.search !== '') {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    return parsed.href
  }

  if (pathname === `${OFFICIAL_SYNC_BASE_PATH}/items`) {
    if (upperMethod !== 'GET') {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    for (const [key, value] of parsed.searchParams.entries()) {
      if (!ALLOWED_LIST_QUERY_KEYS.has(key)) {
        throw new SyncBackendError('network', safeBackendMessage('network'))
      }
      if (key === 'domain' && !isConfigSyncDomain(value)) {
        throw new SyncBackendError('network', safeBackendMessage('network'))
      }
      if (key === 'since' && !DIGIT_RE.test(value)) {
        throw new SyncBackendError('network', safeBackendMessage('network'))
      }
      if (key === 'includeDeleted' && value !== '1' && value !== '0') {
        throw new SyncBackendError('network', safeBackendMessage('network'))
      }
    }
    return parsed.href
  }

  const itemPrefix = `${OFFICIAL_SYNC_BASE_PATH}/items/`
  if (pathname.startsWith(itemPrefix)) {
    if (
      (upperMethod !== 'GET' && upperMethod !== 'PUT' && upperMethod !== 'DELETE') ||
      parsed.search !== ''
    ) {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    const segments = pathname.slice(itemPrefix.length).split('/')
    if (segments.length !== 2 || !segments[0] || !segments[1]) {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    let domain: string
    let itemId: string
    try {
      domain = decodeURIComponent(segments[0])
      itemId = decodeURIComponent(segments[1])
    } catch {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    if (!isConfigSyncDomain(domain) || !isValidSyncItemId(itemId)) {
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
    return parsed.href
  }

  throw new SyncBackendError('network', safeBackendMessage('network'))
}

export interface OfficialSyncBackendOptions {
  deviceId: string
  accountId: string
  signal: AbortSignal
  isActive: () => boolean
  withAccessToken: <T>(
    call: (token: string) => Promise<T>,
    refused: (error: unknown) => boolean,
  ) => Promise<T>
  request: (url: string, init: RequestInit) => Promise<Response>
  timeoutMs?: number
}

function normalizeTimeoutMs(raw: number | undefined, fallback: number, max: number): number {
  if (typeof raw !== 'number' || !Number.isFinite(raw) || raw <= 0) return fallback
  return Math.min(Math.trunc(raw), max)
}

/**
 * Creates a locked-down official `KettuCloudSyncBackend` bound to a single
 * signed-in account and lifecycle signal. Enforces official origin/path, blocks
 * redirects and ordinary `/reset` requests, propagates abort/timeout, and scopes access tokens
 * exclusively to validated official sync requests.
 */
export function createOfficialSyncBackend(options: OfficialSyncBackendOptions): SyncStorageBackend {
  if (
    typeof options.deviceId !== 'string' ||
    !SAFE_DEVICE_ID_RE.test(options.deviceId) ||
    typeof options.accountId !== 'string' ||
    options.accountId.trim().length === 0
  ) {
    throw new PreviewError('operation_restricted')
  }

  const timeoutMs = normalizeTimeoutMs(
    options.timeoutMs,
    DEFAULT_SYNC_TIMEOUT_MS,
    MAX_SYNC_TIMEOUT_MS,
  )

  const assertActive = (): void => {
    if (options.signal.aborted) {
      throw createAbortError('Cloud sync request aborted')
    }
    if (!options.isActive()) {
      throw new SyncBackendError('unauthorized', safeBackendMessage('unauthorized'), {
        status: 401,
      })
    }
  }

  const guardedFetch: typeof fetch = async (input, init) => {
    assertActive()
    const method = (init?.method ?? 'GET').toUpperCase()
    return authorizedFetch(validateOfficialSyncUrl(input, method), method, init, false)
  }

  const authorizedFetch = async (
    validatedUrl: string,
    method: string,
    init: RequestInit | undefined,
    resetting: boolean,
  ): Promise<Response> => {
    const baseHeaders = new Headers(init?.headers)
    baseHeaders.delete('authorization')
    let sent = false

    try {
      return await options.withAccessToken(
        async (token) => {
          assertActive()
          if (typeof token !== 'string' || token.length === 0) {
            throw new SyncUnauthorizedError()
          }
          const headers = new Headers(baseHeaders)
          headers.set('Authorization', `Bearer ${token}`)
          const signal = init?.signal
            ? AbortSignal.any([options.signal, init.signal])
            : options.signal

          if (resetting && sent) throw new PreviewError('operation_restricted')
          sent = true
          const res = await options.request(validatedUrl, {
            method,
            headers,
            ...(init?.body !== undefined ? { body: init.body } : {}),
            redirect: 'error',
            signal,
          })

          if (
            res.redirected ||
            res.type === 'opaqueredirect' ||
            (res.status >= 300 && res.status < 400)
          ) {
            throw new SyncRedirectError()
          }
          assertActive()
          if (res.status === 401) {
            throw new SyncUnauthorizedError()
          }
          return res
        },
        resetting ? () => false : isSyncUnauthorizedError,
      )
    } catch (error) {
      if (options.signal.aborted) {
        throw createAbortError('Cloud sync request aborted')
      }
      if (isSyncUnauthorizedError(error) || isNotSignedInError(error) || !options.isActive()) {
        return new Response('{"error":"unauthorized"}', {
          status: 401,
          headers: { 'Content-Type': 'application/json' },
        })
      }
      if (error instanceof SyncRedirectError) {
        throw createSanitizedError('Cloud sync redirect blocked')
      }
      throw createSanitizedError('Cloud sync request failed')
    }
  }

  const inner = new KettuCloudSyncBackend({
    id: OFFICIAL_SYNC_BACKEND_ID,
    accountUrl: ACCOUNT_URL,
    getAccessToken: async () => {
      assertActive()
      return TOKEN_SENTINEL
    },
    deviceId: options.deviceId,
    fetch: guardedFetch,
    timeoutMs,
  })

  const runGuarded = async <T>(work: () => Promise<T>): Promise<T> => {
    assertActive()
    try {
      const result = await work()
      assertActive()
      return result
    } catch (error) {
      if (options.signal.aborted) {
        throw createAbortError('Cloud sync request aborted')
      }
      if (!options.isActive()) {
        throw new SyncBackendError('unauthorized', safeBackendMessage('unauthorized'), {
          status: 401,
        })
      }
      if (error instanceof SyncBackendError) {
        throw new SyncBackendError(error.code, safeBackendMessage(error.code), {
          status: error.status,
          currentEtag: error.currentEtag,
          serverGeneration: error.serverGeneration,
        })
      }
      throw new SyncBackendError('network', safeBackendMessage('network'))
    }
  }

  const backend: SyncStorageBackend = {
    id: OFFICIAL_SYNC_BACKEND_ID,
    status: (): Promise<SyncRemoteStatus> => runGuarded(() => inner.status()),
    list: (params?: {
      domain?: ConfigSyncDomain
      since?: number
      includeDeleted?: boolean
    }): Promise<{
      vaultGeneration: number
      nextCursor: number
      items: SyncRemoteItemMeta[]
    }> => runGuarded(() => inner.list(params)),
    get: (domain: ConfigSyncDomain, itemId: string): Promise<SyncRemoteGetResult> =>
      runGuarded(() => inner.get(domain, itemId)),
    put: (params: {
      domain: ConfigSyncDomain
      itemId: string
      schemaVersion: number
      vaultGeneration: number
      ciphertext: Uint8Array
      ifMatch?: string
      ifNoneMatch?: '*'
      deviceId?: string
    }): Promise<SyncPutResult> => runGuarded(() => inner.put(params)),
    delete: (params: {
      domain: ConfigSyncDomain
      itemId: string
      vaultGeneration: number
      ifMatch?: string
    }): Promise<SyncDeleteResult> => runGuarded(() => inner.delete(params)),
    reset: async (): Promise<{ vaultGeneration: number; usedBytes: number }> => {
      throw new PreviewError('operation_restricted')
    },
  }

  // An explicitly reviewed reset is the only request outside the ordinary
  // URL allowlist. Construct it here, with no caller-supplied URL or body.
  registerReset(backend, () =>
    runGuarded(async () => {
      const response = await authorizedFetch(
        OFFICIAL_SYNC_ORIGIN + OFFICIAL_SYNC_BASE_PATH + '/reset',
        'POST',
        { signal: AbortSignal.timeout(timeoutMs) },
        true,
      )
      if (!response.ok) throw new PreviewError('request_failed')
      const result: unknown = await response.json()
      if (
        !isPlainObject(result) ||
        typeof result.vaultGeneration !== 'number' ||
        !Number.isSafeInteger(result.vaultGeneration) ||
        result.usedBytes !== 0
      )
        throw new PreviewError('request_failed')
      return { vaultGeneration: result.vaultGeneration, usedBytes: 0 }
    }),
  )
  return backend
}

export interface ClipboardCommandSpec {
  command: string
  args: readonly string[]
}

export type ClipboardRunner = (
  spec: ClipboardCommandSpec,
  input: string,
  signal: AbortSignal,
  timeoutMs: number,
) => Promise<void>

export interface ClipboardCopyOptions {
  platform?: NodeJS.Platform
  env?: NodeJS.ProcessEnv
  timeoutMs?: number
  runner?: ClipboardRunner
}

class ClipboardNotFoundError extends Error {
  constructor() {
    super('Clipboard helper not found')
    this.name = 'ClipboardNotFoundError'
  }
}

function safeWindowsSystemRoot(env: NodeJS.ProcessEnv): string {
  const raw = env.SystemRoot?.trim()
  if (raw && WINDOWS_SYSTEM_ROOT_RE.test(raw) && !raw.includes('..')) {
    return raw
  }
  return 'C:\\Windows'
}

/**
 * Resolves trusted absolute clipboard helper paths and fixed arguments per OS.
 * Secrets are never placed in arguments; callers write only to stdin.
 */
export function resolveClipboardCandidates(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): ClipboardCommandSpec[] {
  if (platform === 'win32') {
    const systemRoot = safeWindowsSystemRoot(env)
    return [{ command: win32.join(systemRoot, 'System32', 'clip.exe'), args: [] }]
  }
  if (platform === 'darwin') {
    return [{ command: '/usr/bin/pbcopy', args: [] }]
  }
  const hasWayland =
    typeof env.WAYLAND_DISPLAY === 'string' && env.WAYLAND_DISPLAY.trim().length > 0
  const hasX11 = typeof env.DISPLAY === 'string' && env.DISPLAY.trim().length > 0
  const candidates: ClipboardCommandSpec[] = []
  if (hasWayland) {
    candidates.push(
      { command: '/usr/bin/wl-copy', args: ['--type', 'text/plain;charset=utf-8'] },
      { command: '/usr/local/bin/wl-copy', args: ['--type', 'text/plain;charset=utf-8'] },
    )
  }
  if (hasX11) {
    candidates.push(
      { command: '/usr/bin/xclip', args: ['-selection', 'clipboard'] },
      { command: '/usr/local/bin/xclip', args: ['-selection', 'clipboard'] },
      { command: '/usr/bin/xsel', args: ['--clipboard', '--input'] },
      { command: '/usr/local/bin/xsel', args: ['--clipboard', '--input'] },
    )
  }
  return candidates
}

function spawnClipboardCommand(
  spec: ClipboardCommandSpec,
  input: string,
  signal: AbortSignal,
  timeoutMs: number,
): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal.aborted) {
      reject(createAbortError('Clipboard copy aborted'))
      return
    }
    let settled = false
    let stdinFailed = false
    let child: ReturnType<typeof spawn> | undefined
    let timer: ReturnType<typeof setTimeout> | undefined

    const cleanup = (): void => {
      if (timer) {
        clearTimeout(timer)
        timer = undefined
      }
      signal.removeEventListener('abort', onAbort)
    }

    const fail = (error: Error): void => {
      if (settled) return
      settled = true
      cleanup()
      reject(error)
    }

    const succeed = (): void => {
      if (settled) return
      settled = true
      cleanup()
      resolve()
    }

    const killChild = (): void => {
      if (!child) return
      try {
        child.kill()
      } catch {
        // Ignore kill failures if process already exited.
      }
    }

    const onAbort = (): void => {
      killChild()
      fail(createAbortError('Clipboard copy aborted'))
    }

    signal.addEventListener('abort', onAbort, { once: true })
    timer = setTimeout(() => {
      killChild()
      fail(new Error('Clipboard copy failed'))
    }, timeoutMs)

    try {
      child = spawn(spec.command, [...spec.args], {
        stdio: ['pipe', 'ignore', 'ignore'],
        windowsHide: true,
        shell: false,
      })
    } catch (error) {
      const errno = error as NodeJS.ErrnoException
      fail(
        errno?.code === 'ENOENT'
          ? new ClipboardNotFoundError()
          : new Error('Clipboard copy failed'),
      )
      return
    }

    child.on('error', (error: NodeJS.ErrnoException) => {
      fail(
        error?.code === 'ENOENT'
          ? new ClipboardNotFoundError()
          : new Error('Clipboard copy failed'),
      )
    })

    child.on('close', (exitCode, exitSignal) => {
      if (signal.aborted) {
        fail(createAbortError('Clipboard copy aborted'))
        return
      }
      if (!stdinFailed && exitCode === 0 && exitSignal === null) {
        succeed()
      } else {
        fail(new Error('Clipboard copy failed'))
      }
    })

    if (!child.stdin) {
      killChild()
      fail(new Error('Clipboard copy failed'))
      return
    }

    child.stdin.on('error', () => {
      stdinFailed = true
    })
    child.stdin.end(input, 'utf8')
  })
}

/**
 * Copies a recovery code to the local system clipboard over stdin using trusted
 * OS binary locations and fixed arguments. Errors never include the secret.
 */
export async function copyRecoveryCodeToClipboard(
  code: string,
  signal: AbortSignal,
  options: ClipboardCopyOptions = {},
): Promise<void> {
  if (signal.aborted) {
    throw createAbortError('Clipboard copy aborted')
  }
  if (
    typeof code !== 'string' ||
    code.length === 0 ||
    code.length > MAX_CLIPBOARD_CODE_CHARS ||
    !PRINTABLE_ASCII_RE.test(code)
  ) {
    throw new Error('Clipboard copy failed')
  }

  await copyTrustedText(code, signal, options)
}

/** Only for a host-resolved terminal sign-in, which can include a Unicode configuration folder. */
export async function copyTerminalLoginToClipboard(
  command: string,
  signal: AbortSignal,
  options: ClipboardCopyOptions = {},
): Promise<void> {
  if (signal.aborted) throw createAbortError('Clipboard copy aborted')
  if (
    typeof command !== 'string' ||
    !command.trim() ||
    command.length > 16_384 ||
    /[\p{Cc}\u202a-\u202e\u2066-\u2069\ud800-\udfff]/u.test(command)
  ) {
    throw new Error('Clipboard copy failed')
  }
  await copyTrustedText(command, signal, options)
}

async function copyTrustedText(
  code: string,
  signal: AbortSignal,
  options: ClipboardCopyOptions,
): Promise<void> {
  const candidates = resolveClipboardCandidates(options.platform, options.env)
  if (candidates.length === 0) {
    throw new Error('Clipboard copy failed')
  }

  const timeoutMs = normalizeTimeoutMs(
    options.timeoutMs,
    DEFAULT_CLIPBOARD_TIMEOUT_MS,
    MAX_SYNC_TIMEOUT_MS,
  )
  const runner = options.runner ?? spawnClipboardCommand

  for (const spec of candidates) {
    if (signal.aborted) {
      throw createAbortError('Clipboard copy aborted')
    }
    try {
      await runner(spec, code, signal, timeoutMs)
      if (signal.aborted) {
        throw createAbortError('Clipboard copy aborted')
      }
      return
    } catch (error) {
      if (signal.aborted || (error instanceof Error && error.name === 'AbortError')) {
        throw createAbortError('Clipboard copy aborted')
      }
      if (error instanceof ClipboardNotFoundError) {
        continue
      }
      // Continue trying remaining helpers (e.g. X11 fallback on Linux) without leaking details.
    }
  }

  throw new Error('Clipboard copy failed')
}
