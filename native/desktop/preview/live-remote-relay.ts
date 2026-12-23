// In-memory outbound official-relay discovery and session-scoped credential controller for GPUI.
// Strictly separated from inbound hosting, local sharing, self-hosted relays, and SSH.
// Never persists toggle state, reads relay environment redirects, falls back to access/refresh
// tokens, logs credentials/raw exceptions, or performs background discovery polling.
import { Buffer } from 'node:buffer'
import { randomBytes } from 'node:crypto'
import { clearTimeout, setTimeout } from 'node:timers'
import { AccountServiceError } from '@shared/account-api'
import { RegionTimes } from '@shared/remote/region-source'
import { isRegionId } from '@shared/remote/relay-regions'
import {
  MAX_GROUP_HOSTS,
  MIN_GROUP_HOSTS,
  newPairGroup,
  type DiscoveredHost,
  type DiscoveredHosts,
} from '@shared/remote/discovery'
import { PAIRING_URL } from '@shared/remote/pairing'
import { isAccountId } from '@shared/remote/protocol'
import {
  ACCESS_KEY_FEATURE,
  HOSTS_FEATURE,
  MAX_LISTED_HOSTS,
  MAX_PROFILE_NAME,
  MAX_RELAY_MESSAGE,
  RELAY_CLOSE,
  RELAY_URL,
  hostsPath,
  isRelayHostId,
  parseRelayInfo,
  relayInfoPath,
  relayOrigin,
  relayTokenFamily,
  trustedRelay,
  type RelayRegion,
  type RelayGroup,
} from '@shared/remote/relay'
import { NotSignedIn } from '../../../src/host-services/account'
import type { HostClient, HostClientOptions, RelayClient } from '../../../src/remote-host/client'
import {
  jsonOf,
  openRelaySocket,
  relayRequest,
  type RelayRequest,
  type RelayResponse,
} from '../../../src/remote-host/relay-net'
import { PreviewError, toSafeErrorCode } from './protocol'

export interface RelayAccount {
  relayGrant(): Promise<{ account: string; token: string; expiresAt: number; groups: RelayGroup[] }>
  relayAccountId(): string | null
  onRelayAccountChange(listener: () => void): () => void
}

export type WireRelayDiscoveryState = 'off' | 'loading' | 'ready' | 'failed'

export type WireRelayDiscoveryReason =
  'signed_out' | 'cloud_disabled' | 'unavailable' | 'expired' | 'unauthorized' | 'unsupported'

export interface WireRelayCandidate {
  id: string
  name: string
  platform: string
}

export interface WireRelayDiscovery {
  state: WireRelayDiscoveryState
  enabled: boolean
  reason?: WireRelayDiscoveryReason
  candidates: WireRelayCandidate[]
}

/** Optional test-only dependency hooks; official main origin is never overridable. */
export interface LiveRemoteRelayOptions {
  now?: () => number
  ownKey?: () => string | null | Promise<string | null>
  openSocket?: (url: string, pin?: string) => WebSocket
  relayRequest?: (url: string, request: RelayRequest) => Promise<RelayResponse>
  randomId?: () => string
  refreshCooldownMs?: number
  infoTimeoutMs?: number
  hostsTimeoutMs?: number
  maxCandidates?: number
}

interface ActiveGrant {
  account: string
  token: string
  expiresAt: number
}

interface StoredCandidate {
  wire: WireRelayCandidate
  relayId: string
  publicKey: string
}

interface AccountBinding {
  resolve: () => RelayAccount
  cloud: () => boolean
}

const DEFAULT_INFO_TIMEOUT_MS = 15_000
const DEFAULT_HOSTS_TIMEOUT_MS = 8_000
const MAX_URL_CHARS = 2048
const MAX_TOKEN_CHARS = 4096
const MAX_MODEL_CHARS = 128
const MAX_CANDIDATE_ID_CHARS = 128
const MAX_TRACKED_PAIR_IDS = 64
const MAX_TIMER_MS = 2 ** 31 - 1
const X25519_KEY_BYTES = 32
const PLATFORM_RE = /^[a-z0-9_-]{1,32}$/
const CONNECT_PATH_RE = /^\/v1\/hosts\/([a-z2-7]{26})\/connect$/
const PAIRING_LINK_PREFIX = `${PAIRING_URL}#`.toLowerCase()
const SENSITIVE_MARKER_RE = /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i
const EMPTY_STUN_SERVERS: readonly string[] = Object.freeze([])

const OFFICIAL_MAIN_ORIGIN: string = (() => {
  const origin = relayOrigin(RELAY_URL)
  if (!origin || !origin.startsWith('https://')) {
    throw new PreviewError('operation_restricted')
  }
  return origin
})()

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasUnsafeUrlInput(value: string): boolean {
  if (value.length === 0 || value.length > MAX_URL_CHARS) return true
  if (hasControlOrSurrogate(value) || /\s/.test(value)) return true
  if (value.includes('@') || value.includes('\\')) return true
  const lowered = value.toLowerCase()
  if (lowered.includes('..') || lowered.includes('%2e') || lowered.includes('%2f')) return true
  return false
}

function isTrustedOfficialHttpsOrigin(value: string): boolean {
  if (hasUnsafeUrlInput(value)) return false
  const parsed = URL.parse(value)
  if (!parsed) return false
  if (parsed.protocol !== 'https:') return false
  if (parsed.username !== '' || parsed.password !== '' || parsed.port !== '') return false
  if (parsed.pathname !== '/' && parsed.pathname !== '') return false
  if (parsed.search !== '' || parsed.hash !== '') return false
  const origin = parsed.origin
  return relayOrigin(origin) === origin && trustedRelay(origin, OFFICIAL_MAIN_ORIGIN)
}

function parseOfficialHttpUrl(
  rawUrl: string,
): { url: string; origin: string; pathname: string } | null {
  if (typeof rawUrl !== 'string' || hasUnsafeUrlInput(rawUrl)) return null
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.protocol !== 'https:') return null
  if (parsed.username !== '' || parsed.password !== '' || parsed.port !== '') return null
  if (parsed.search !== '' || parsed.hash !== '') return null
  if (!isTrustedOfficialHttpsOrigin(parsed.origin)) return null
  return {
    url: `${parsed.origin}${parsed.pathname}`,
    origin: parsed.origin,
    pathname: parsed.pathname,
  }
}

function parseOfficialWsUrl(
  rawUrl: string,
): { url: string; httpsOrigin: string; hostId: string } | null {
  if (typeof rawUrl !== 'string' || hasUnsafeUrlInput(rawUrl)) return null
  const parsed = URL.parse(rawUrl)
  if (!parsed || parsed.protocol !== 'wss:') return null
  if (parsed.username !== '' || parsed.password !== '' || parsed.port !== '') return null
  if (parsed.search !== '' || parsed.hash !== '') return null
  const httpsOrigin = `https://${parsed.host}`
  if (!isTrustedOfficialHttpsOrigin(httpsOrigin)) return null
  const match = CONNECT_PATH_RE.exec(parsed.pathname)
  if (!match || !isRelayHostId(match[1])) return null
  return {
    url: `wss://${parsed.host}${parsed.pathname}`,
    httpsOrigin,
    hostId: match[1],
  }
}

function isValidRelayToken(value: unknown): value is string {
  return (
    typeof value === 'string' &&
    value.length > 0 &&
    value.length <= MAX_TOKEN_CHARS &&
    !/[\s\p{Cc}\ud800-\udfff]/u.test(value)
  )
}

function isValidPublicKeyBase64(value: unknown): value is string {
  if (typeof value !== 'string' || value.length === 0 || value.length > 128) return false
  if (!/^[A-Za-z0-9+/]+=*$/.test(value)) return false
  const bytes = Buffer.from(value, 'base64')
  return bytes.length === X25519_KEY_BYTES && bytes.toString('base64') === value
}

function sanitizeCandidateName(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned) return null
  if (cleaned.toLowerCase().includes(PAIRING_LINK_PREFIX) || SENSITIVE_MARKER_RE.test(cleaned)) {
    return null
  }
  return cleaned.length > MAX_PROFILE_NAME ? cleaned.slice(0, MAX_PROFILE_NAME) : cleaned
}

function isRedirectResponse(response: RelayResponse): boolean {
  if (response.status >= 300 && response.status < 400) return true
  try {
    const location = response.header('location')
    if (location !== null && location.length > 0) return true
  } catch {
    return true
  }
  return false
}

function classifyGrantError(
  error: unknown,
  cloudEnabled: boolean,
  signedIn: boolean,
): WireRelayDiscoveryReason {
  if (!cloudEnabled) return 'cloud_disabled'
  if (error instanceof NotSignedIn || (error instanceof Error && error.name === 'NotSignedIn')) {
    return 'signed_out'
  }
  if (error instanceof PreviewError) {
    if (error.code === 'auth_required') return 'signed_out'
    if (error.code === 'operation_restricted') {
      return !cloudEnabled ? 'cloud_disabled' : !signedIn ? 'signed_out' : 'unavailable'
    }
  }
  if (
    error instanceof AccountServiceError ||
    (error instanceof Error && error.name === 'AccountServiceError')
  ) {
    const code = 'code' in error && typeof error.code === 'string' ? error.code : ''
    const status = 'status' in error && typeof error.status === 'number' ? error.status : 0
    if (
      code === 'invalid_token' ||
      code === 'unauthorized' ||
      code === 'forbidden' ||
      status === 401 ||
      status === 403
    ) {
      return 'unauthorized'
    }
    if (code === 'unsupported' || status === 404 || status === 501) {
      return 'unsupported'
    }
    return 'unavailable'
  }
  if (!signedIn) return 'signed_out'
  return 'unavailable'
}

function defaultRandomId(): string {
  return randomBytes(16).toString('base64url')
}

export class LiveRemoteRelay {
  private readonly now: () => number
  private readonly openSocketFn: (url: string, pin?: string) => WebSocket
  private readonly relayRequestFn: (url: string, request: RelayRequest) => Promise<RelayResponse>
  private readonly randomIdFn: () => string
  private readonly ownKeyFn?: () => string | null | Promise<string | null>
  private readonly refreshCooldownMs: number
  private readonly infoTimeoutMs: number
  private readonly hostsTimeoutMs: number
  private readonly maxCandidates: number

  private closed = false
  private revoking = false
  private discoveryGeneration = 0
  private sessionGeneration = 0
  private binding: AccountBinding | null = null
  private resolvedAccount: RelayAccount | null = null
  private accountUnsub: (() => void) | null = null

  private state: WireRelayDiscoveryState = 'off'
  private enabled = false
  private reason: WireRelayDiscoveryReason | undefined = undefined
  private grant: ActiveGrant | null = null
  private loadingAccountId: string | null = null
  private expiryTimer: ReturnType<typeof setTimeout> | null = null
  private cachedOwnKey: string | null = null
  private lastRefreshAt = -Infinity
  private inFlight: Promise<void> | null = null

  // Restricts HTTP discovery requests to explicit user-driven enable/refresh/pair actions so
  // HostClient.maybeAutoHeal() cannot trigger background relay polling.
  private explicitDiscoveryDepth = 0
  private pairDiscoveryUntil = -Infinity
  private lastProbeUnsupported = false
  private lastFetchUnauthorized = false

  private authorizedOrigins = new Set<string>([OFFICIAL_MAIN_ORIGIN])
  private regions: RelayRegion[] = []
  private times: RegionTimes | undefined
  private wireCandidates: WireRelayCandidate[] = []
  private candidatesByOpaqueId = new Map<string, StoredCandidate>()
  private readonly openSockets = new Set<WebSocket>()
  private readonly activePairIds = new Set<number>()
  private readonly relayClient: RelayClient

  constructor(
    private readonly getClient: () => HostClient | null,
    private readonly changed: () => void,
    options: LiveRemoteRelayOptions = {},
  ) {
    this.now = options.now ?? Date.now
    this.openSocketFn = options.openSocket ?? openRelaySocket
    this.relayRequestFn = options.relayRequest ?? relayRequest
    this.randomIdFn = options.randomId ?? defaultRandomId
    this.ownKeyFn = options.ownKey
    this.refreshCooldownMs = Math.max(0, options.refreshCooldownMs ?? 0)
    this.infoTimeoutMs = Math.max(1, options.infoTimeoutMs ?? DEFAULT_INFO_TIMEOUT_MS)
    this.hostsTimeoutMs = Math.max(1, options.hostsTimeoutMs ?? DEFAULT_HOSTS_TIMEOUT_MS)
    this.maxCandidates = Math.max(
      1,
      Math.min(MAX_LISTED_HOSTS, options.maxCandidates ?? MAX_LISTED_HOSTS),
    )

    this.relayClient = {
      main: OFFICIAL_MAIN_ORIGIN,
      discovered: {
        officialNodes: () =>
          this.activeToken()
            ? this.regions.map((region) => ({ ...region, rtt: this.times?.rtt(region) ?? null }))
            : [],
        measureClientRelays: () => this.measureRegions(),
      },
      token: () => this.activeToken(),
      openSocket: (url, pin) => this.guardedOpenSocket(url, pin),
      fetchJson: (url, token, pin) => this.guardedFetchJson(url, token, pin),
      unauthorized: (token) => this.handleUnauthorized(token),
    }
  }

  /**
   * Lazily binds the account resolver and cloud-enabled gate. Never resolves the account or
   * queries cloud status until the user explicitly calls `enable()`.
   */
  bindAccount(resolve: () => RelayAccount, cloud: () => boolean): () => void {
    if (this.closed) return () => {}
    if (this.binding) {
      this.detachAccountSubscription()
      if (this.enabled || this.grant || this.state !== 'off') {
        this.revokeToOff({ notify: 'sync' })
      }
    }
    const next: AccountBinding = { resolve, cloud }
    this.binding = next
    return () => {
      if (this.binding !== next) return
      this.binding = null
      this.detachAccountSubscription()
      if (!this.closed) {
        this.revokeToOff({ notify: 'sync' })
      }
    }
  }

  clientOptions(): Pick<HostClientOptions, 'relay' | 'account'> {
    return {
      relay: this.relayClient,
      account: () => this.activeAccountId(),
    }
  }

  /** Returns only verified STUN servers; never falls back to public STUN pools. */
  stunServers(): readonly string[] {
    return EMPTY_STUN_SERVERS
  }

  snapshot(): WireRelayDiscovery {
    if (this.enabled && !this.closed) {
      this.enforceLiveInvariants({ notify: 'microtask' })
    }
    const visibleCandidates = this.visibleWireCandidates()
    return {
      state: this.state,
      enabled: this.enabled,
      ...(this.reason !== undefined ? { reason: this.reason } : {}),
      candidates: visibleCandidates.map((candidate) => ({ ...candidate })),
    }
  }

  async enable(): Promise<void> {
    if (this.closed) return
    const gen = ++this.discoveryGeneration
    const run = this.runEnable(gen)
    this.inFlight = run
    try {
      await run
    } finally {
      if (this.inFlight === run) this.inFlight = null
    }
  }

  async refresh(): Promise<void> {
    if (this.closed) return
    if (!this.enabled) return
    if (!this.grant) {
      // Enable is already fetching an initial grant/discovery; wait for it rather than racing.
      if (this.inFlight) await this.inFlight
      return
    }
    if (!this.enforceLiveInvariants({ notify: 'sync' })) return
    const now = this.now()
    if (
      this.refreshCooldownMs > 0 &&
      this.state === 'ready' &&
      now - this.lastRefreshAt < this.refreshCooldownMs
    ) {
      return
    }
    const gen = ++this.discoveryGeneration
    const run = this.runRefresh(gen)
    this.inFlight = run
    try {
      await run
    } finally {
      if (this.inFlight === run) this.inFlight = null
    }
  }

  disable(): void {
    if (this.closed) return
    this.detachAccountSubscription()
    this.revokeToOff({ notify: 'sync' })
  }

  pair(pairId: number, candidateId: string, model: string): void {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (typeof pairId !== 'number' || !Number.isSafeInteger(pairId) || pairId < 1) {
      throw new PreviewError('invalid_request')
    }
    if (
      typeof candidateId !== 'string' ||
      candidateId.length === 0 ||
      candidateId.length > MAX_CANDIDATE_ID_CHARS ||
      hasControlOrSurrogate(candidateId)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (
      typeof model !== 'string' ||
      model.length > MAX_MODEL_CHARS ||
      hasControlOrSurrogate(model)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (!this.enabled || !this.grant) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', { notify: 'sync' })
      throw new PreviewError('operation_restricted')
    }
    const currentAccount = this.safeRelayAccountId()
    if (currentAccount === null) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      throw new PreviewError('auth_required')
    }
    if (currentAccount !== this.grant.account) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      throw new PreviewError('conflict')
    }
    if (this.now() >= this.grant.expiresAt) {
      this.revokeAndFail('expired', { notify: 'sync' })
      throw new PreviewError('auth_required')
    }
    const client = this.safeClient()
    if (!client || typeof client.pairDiscovered !== 'function') {
      throw new PreviewError('session_not_started')
    }
    const entry = this.candidatesByOpaqueId.get(candidateId)
    if (!entry) {
      throw new PreviewError('not_found')
    }
    if (!isRelayHostId(entry.relayId) || this.isAlreadyPaired(client, entry)) {
      this.candidatesByOpaqueId.delete(candidateId)
      this.wireCandidates = this.wireCandidates.filter((item) => item.id !== candidateId)
      throw new PreviewError('conflict')
    }

    this.trackPairId(pairId)
    this.pairDiscoveryUntil = Math.max(
      this.pairDiscoveryUntil,
      this.now() + this.infoTimeoutMs + this.hostsTimeoutMs,
    )
    try {
      // Never pass a batch group or trigger reverse-host grants.
      client.pairDiscovered(pairId, entry.relayId, this.cachedOwnKey, model, null)
    } catch (error) {
      this.activePairIds.delete(pairId)
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  pairGroup(
    pairs: ReadonlyArray<{ pairId: number; candidateId: string }>,
    model: string,
  ): ReadonlyMap<number, string> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!Array.isArray(pairs) || pairs.length < MIN_GROUP_HOSTS || pairs.length > MAX_GROUP_HOSTS) {
      throw new PreviewError('invalid_request')
    }
    if (
      typeof model !== 'string' ||
      model.length > MAX_MODEL_CHARS ||
      hasControlOrSurrogate(model)
    ) {
      throw new PreviewError('invalid_request')
    }
    if (!this.enabled || !this.grant) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', { notify: 'sync' })
      throw new PreviewError('operation_restricted')
    }
    const currentAccount = this.safeRelayAccountId()
    if (currentAccount === null) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      throw new PreviewError('auth_required')
    }
    if (currentAccount !== this.grant.account) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      throw new PreviewError('conflict')
    }
    if (this.now() >= this.grant.expiresAt) {
      this.revokeAndFail('expired', { notify: 'sync' })
      throw new PreviewError('auth_required')
    }
    const client = this.safeClient()
    if (!client || typeof client.pairDiscovered !== 'function') {
      throw new PreviewError('session_not_started')
    }

    const seenPairIds = new Set<number>()
    const seenCandidates = new Set<string>()
    const seenRelayIds = new Set<string>()
    const resolved: Array<{ pairId: number; entry: StoredCandidate }> = []
    for (const item of pairs) {
      if (
        !item ||
        typeof item.pairId !== 'number' ||
        !Number.isSafeInteger(item.pairId) ||
        item.pairId < 1 ||
        seenPairIds.has(item.pairId)
      ) {
        throw new PreviewError('invalid_request')
      }
      if (
        typeof item.candidateId !== 'string' ||
        item.candidateId.length === 0 ||
        item.candidateId.length > MAX_CANDIDATE_ID_CHARS ||
        hasControlOrSurrogate(item.candidateId) ||
        seenCandidates.has(item.candidateId)
      ) {
        throw new PreviewError('invalid_request')
      }
      const entry = this.candidatesByOpaqueId.get(item.candidateId)
      if (!entry) {
        throw new PreviewError('not_found')
      }
      if (
        !isRelayHostId(entry.relayId) ||
        seenRelayIds.has(entry.relayId) ||
        this.isAlreadyPaired(client, entry)
      ) {
        this.candidatesByOpaqueId.delete(item.candidateId)
        this.wireCandidates = this.wireCandidates.filter((wire) => wire.id !== item.candidateId)
        throw new PreviewError('conflict')
      }
      seenPairIds.add(item.pairId)
      seenCandidates.add(item.candidateId)
      seenRelayIds.add(entry.relayId)
      resolved.push({ pairId: item.pairId, entry })
    }

    const group = newPairGroup(resolved.map((item) => item.entry.relayId))
    this.pairDiscoveryUntil = Math.max(
      this.pairDiscoveryUntil,
      this.now() + this.infoTimeoutMs + this.hostsTimeoutMs,
    )
    const started: number[] = []
    const relayIdByPair = new Map<number, string>()
    try {
      for (const { pairId, entry } of resolved) {
        this.trackPairId(pairId)
        client.pairDiscovered(pairId, entry.relayId, this.cachedOwnKey, model, group)
        started.push(pairId)
        relayIdByPair.set(pairId, entry.relayId)
      }
    } catch (error) {
      for (const { pairId } of resolved) {
        this.activePairIds.delete(pairId)
      }
      for (const pairId of started) {
        try {
          client.closePairing?.(pairId)
        } catch {
          // Best-effort rollback on partial batch start failure.
        }
      }
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    return relayIdByPair
  }

  close(): void {
    if (this.closed) return
    this.closed = true
    this.binding = null
    this.detachAccountSubscription()
    this.revokeToOff({ notify: 'none', forceClientCleanup: true })
  }

  private async runEnable(gen: number): Promise<void> {
    if (this.closed || this.discoveryGeneration !== gen) return
    if (!this.binding) {
      this.revokeAndFail('unavailable', { notify: 'sync' })
      return
    }
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', { notify: 'sync' })
      return
    }
    const client = this.safeClient()
    if (!client || typeof client.discover !== 'function') {
      this.revokeAndFail('unsupported', { notify: 'sync' })
      return
    }

    let account: RelayAccount
    try {
      account = this.resolveBoundAccount()
    } catch (error) {
      this.revokeAndFail(classifyGrantError(error, this.safeCloudEnabled(), false), {
        notify: 'sync',
      })
      return
    }

    const previousAccount = this.grant?.account ?? null
    const initialAccountId = this.safeRelayAccountId()
    this.loadingAccountId = initialAccountId
    this.enabled = true
    this.state = 'loading'
    this.reason = undefined
    this.clearCandidates()
    this.notifyChanged()

    let rawGrant: { account: string; token: string; expiresAt: number }
    try {
      rawGrant = await account.relayGrant()
    } catch (error) {
      if (this.closed || this.discoveryGeneration !== gen || !this.enabled) return
      const signedIn = this.safeRelayAccountId() !== null
      this.revokeAndFail(classifyGrantError(error, this.safeCloudEnabled(), signedIn), {
        notify: 'sync',
      })
      return
    }

    if (this.closed || this.discoveryGeneration !== gen || !this.enabled) return
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', { notify: 'sync' })
      return
    }
    if (
      !rawGrant ||
      typeof rawGrant !== 'object' ||
      !isAccountId(rawGrant.account) ||
      rawGrant.account.trim() !== rawGrant.account ||
      !isValidRelayToken(rawGrant.token) ||
      typeof rawGrant.expiresAt !== 'number' ||
      !Number.isFinite(rawGrant.expiresAt)
    ) {
      this.revokeAndFail('unavailable', { notify: 'sync' })
      return
    }
    const liveAccountId = this.safeRelayAccountId()
    if (liveAccountId === null || liveAccountId !== rawGrant.account) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      return
    }
    if (rawGrant.expiresAt <= this.now()) {
      this.revokeAndFail('expired', { notify: 'sync' })
      return
    }

    this.sessionGeneration++
    this.grant = {
      account: rawGrant.account,
      token: rawGrant.token,
      expiresAt: rawGrant.expiresAt,
    }
    this.loadingAccountId = rawGrant.account
    this.resetRegions()
    this.armExpiryTimer(rawGrant.expiresAt)
    if (previousAccount !== rawGrant.account) {
      this.callClientAccountChanged()
    }

    await this.runDiscovery(gen, true)
  }

  private async runRefresh(gen: number): Promise<void> {
    if (this.closed || this.discoveryGeneration !== gen || !this.enabled || !this.grant) return
    this.state = 'loading'
    this.reason = undefined
    this.clearCandidates()
    this.notifyChanged()
    await this.runDiscovery(gen, false)
  }

  private async runDiscovery(gen: number, isEnable: boolean): Promise<void> {
    const client = this.safeClient()
    if (!client || typeof client.discover !== 'function') {
      this.revokeAndFail('unsupported', { notify: 'sync' })
      return
    }

    const ownKey = await this.resolveOwnKey(client)
    if (this.closed || this.discoveryGeneration !== gen || !this.enabled || !this.grant) return
    if (!this.enforceLiveInvariants({ notify: 'sync' })) return
    this.cachedOwnKey = ownKey

    this.lastProbeUnsupported = false
    this.lastFetchUnauthorized = false

    let discovered: DiscoveredHosts
    this.explicitDiscoveryDepth++
    try {
      discovered = await client.discover(ownKey)
    } catch {
      if (this.closed || this.discoveryGeneration !== gen || !this.enabled) return
      if (this.lastFetchUnauthorized) {
        this.revokeAndFail('unauthorized', { notify: 'sync' })
        return
      }
      this.failDiscoveryUnavailable(isEnable)
      return
    } finally {
      this.explicitDiscoveryDepth = Math.max(0, this.explicitDiscoveryDepth - 1)
    }

    if (this.closed || this.discoveryGeneration !== gen || !this.enabled || !this.grant) return
    if (!this.enforceLiveInvariants({ notify: 'sync' })) return
    if (this.lastFetchUnauthorized) {
      this.revokeAndFail('unauthorized', { notify: 'sync' })
      return
    }

    if (discovered.state === 'signed_out') {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      return
    }
    if (discovered.state === 'unavailable') {
      if (this.lastProbeUnsupported) {
        this.revokeAndFail('unsupported', { notify: 'sync' })
        return
      }
      this.failDiscoveryUnavailable(isEnable)
      return
    }

    this.applyDiscoveredHosts(client, discovered.hosts, ownKey)
    this.lastRefreshAt = this.now()
    this.state = 'ready'
    this.enabled = true
    this.reason = undefined
    this.notifyChanged()
  }

  private failDiscoveryUnavailable(isEnable: boolean): void {
    if (isEnable) {
      this.revokeAndFail('unavailable', { notify: 'sync' })
      return
    }
    this.clearCandidates()
    this.state = 'failed'
    this.reason = 'unavailable'
    this.notifyChanged()
  }

  private applyDiscoveredHosts(
    client: HostClient,
    hosts: readonly DiscoveredHost[],
    ownKey: string | null,
  ): void {
    this.clearCandidates()
    const pairedKeys = new Set<string>()
    const pairedRelayIds = new Set<string>()
    for (const host of this.safeHostList(client)) {
      if (host.removed) continue
      if (typeof host.publicKey === 'string' && host.publicKey.length > 0) {
        pairedKeys.add(host.publicKey)
      }
      if (host.relay?.id && isRelayHostId(host.relay.id)) {
        pairedRelayIds.add(host.relay.id)
      }
    }

    const deviceKey = this.readDeviceKeyBase64(client)
    const ownClientId = this.grant ? relayTokenFamily(this.grant.token) : null
    const seenRelayIds = new Set<string>()
    const seenKeys = new Set<string>()

    for (const host of hosts) {
      if (this.wireCandidates.length >= this.maxCandidates) break
      if (!host || typeof host !== 'object') continue
      if (host.ownRelay !== undefined) continue
      if (!isRelayHostId(host.relayId)) continue
      if (!isValidPublicKeyBase64(host.publicKey)) continue
      if (ownKey !== null && host.publicKey === ownKey) continue
      if (deviceKey !== null && host.publicKey === deviceKey) continue
      if (ownClientId !== null && host.clientId === ownClientId) continue
      if (pairedKeys.has(host.publicKey) || pairedRelayIds.has(host.relayId)) continue
      if (seenRelayIds.has(host.relayId) || seenKeys.has(host.publicKey)) continue

      const name = sanitizeCandidateName(host.name)
      if (!name) continue
      if (typeof host.platform !== 'string' || !PLATFORM_RE.test(host.platform)) continue

      const opaqueId = this.nextOpaqueId(host.relayId, host.publicKey)
      const wire: WireRelayCandidate = {
        id: opaqueId,
        name,
        platform: host.platform,
      }
      seenRelayIds.add(host.relayId)
      seenKeys.add(host.publicKey)
      this.wireCandidates.push(wire)
      this.candidatesByOpaqueId.set(opaqueId, {
        wire,
        relayId: host.relayId,
        publicKey: host.publicKey,
      })
    }
  }

  private visibleWireCandidates(): WireRelayCandidate[] {
    if (this.wireCandidates.length === 0) return []
    const client = this.safeClient()
    if (!client) return this.wireCandidates
    const pairedKeys = new Set<string>()
    const pairedRelayIds = new Set<string>()
    for (const host of this.safeHostList(client)) {
      if (host.removed) continue
      if (typeof host.publicKey === 'string' && host.publicKey.length > 0) {
        pairedKeys.add(host.publicKey)
      }
      if (host.relay?.id && isRelayHostId(host.relay.id)) {
        pairedRelayIds.add(host.relay.id)
      }
    }
    if (pairedKeys.size === 0 && pairedRelayIds.size === 0) return this.wireCandidates
    const kept: WireRelayCandidate[] = []
    for (const wire of this.wireCandidates) {
      const entry = this.candidatesByOpaqueId.get(wire.id)
      if (!entry) continue
      if (pairedKeys.has(entry.publicKey) || pairedRelayIds.has(entry.relayId)) {
        this.candidatesByOpaqueId.delete(wire.id)
        continue
      }
      kept.push(wire)
    }
    this.wireCandidates = kept
    return kept
  }

  private isAlreadyPaired(client: HostClient, entry: StoredCandidate): boolean {
    for (const host of this.safeHostList(client)) {
      if (host.removed) continue
      if (host.publicKey === entry.publicKey) return true
      if (host.relay?.id === entry.relayId) return true
    }
    return false
  }

  private nextOpaqueId(relayId: string, publicKey: string): string {
    for (let attempt = 0; attempt < 8; attempt++) {
      const id = this.randomIdFn()
      if (
        typeof id === 'string' &&
        id.length >= 8 &&
        id.length <= MAX_CANDIDATE_ID_CHARS &&
        !hasControlOrSurrogate(id) &&
        id !== relayId &&
        id !== publicKey &&
        !this.candidatesByOpaqueId.has(id)
      ) {
        return id
      }
    }
    return defaultRandomId()
  }

  private resolveBoundAccount(): RelayAccount {
    if (!this.binding) throw new PreviewError('operation_restricted')
    const account = this.binding.resolve()
    if (this.resolvedAccount !== account) {
      this.detachAccountSubscription()
      this.resolvedAccount = account
      this.accountUnsub = account.onRelayAccountChange(() => this.handleAccountChange())
    }
    return account
  }

  private detachAccountSubscription(): void {
    const unsub = this.accountUnsub
    this.accountUnsub = null
    this.resolvedAccount = null
    if (unsub) {
      try {
        unsub()
      } catch {
        // Ignore teardown listener failures.
      }
    }
  }

  private handleAccountChange(): void {
    if (this.closed) return
    if (!this.enabled && !this.grant) return
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', { notify: 'sync' })
      return
    }
    const nextAccountId = this.safeRelayAccountId()
    if (nextAccountId === null) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
      return
    }
    if (this.grant) {
      if (nextAccountId !== this.grant.account) {
        this.revokeAndFail('signed_out', { notify: 'sync' })
      }
      return
    }
    // During cold-start enable(), AccountService may hydrate from null to the signed-in account.
    if (this.loadingAccountId === null) {
      this.loadingAccountId = nextAccountId
      return
    }
    if (nextAccountId !== this.loadingAccountId) {
      this.revokeAndFail('signed_out', { notify: 'sync' })
    }
  }

  private handleUnauthorized(refusedToken: string): void {
    if (this.closed || !this.enabled || !this.grant) return
    if (typeof refusedToken !== 'string' || refusedToken !== this.grant.token) return
    this.lastFetchUnauthorized = true
    this.revokeAndFail('unauthorized', { notify: 'sync' })
  }

  private activeAccountId(): string | null {
    if (this.closed || !this.enabled || !this.grant) return null
    if (!this.enforceLiveInvariants({ notify: 'microtask' })) return null
    return this.grant?.account ?? null
  }

  private activeToken(): string | null {
    if (this.closed || !this.enabled || !this.grant) return null
    if (!this.enforceLiveInvariants({ notify: 'microtask' })) return null
    return this.grant?.token ?? null
  }

  private enforceLiveInvariants(options: { notify: 'sync' | 'microtask' | 'none' }): boolean {
    if (this.closed || !this.enabled) return false
    if (!this.safeCloudEnabled()) {
      this.revokeAndFail('cloud_disabled', options)
      return false
    }
    if (this.grant) {
      const currentAccount = this.safeRelayAccountId()
      if (currentAccount === null || currentAccount !== this.grant.account) {
        this.revokeAndFail('signed_out', options)
        return false
      }
      if (this.now() >= this.grant.expiresAt) {
        this.revokeAndFail('expired', options)
        return false
      }
    }
    return true
  }

  private resetRegions(): void {
    this.authorizedOrigins = new Set([OFFICIAL_MAIN_ORIGIN])
    this.regions = []
    this.times = undefined
  }

  // Timing is initiated by Settings. Only the public ping resource of a
  // currently admitted official endpoint is used, with no account header.
  private async measureRegions(): Promise<void> {
    const active = this.authorizedOrigins
    if (!this.activeToken() || !this.regions.length) throw new PreviewError('operation_restricted')
    const current = () => this.authorizedOrigins === active && !!this.activeToken()
    const times = new RegionTimes({
      now: this.now,
      changed: () => {},
      ping: async (region, url) => {
        if (!current() || !active.has(region.url) || !isTrustedOfficialHttpsOrigin(region.url))
          throw new PreviewError('operation_restricted')
        const response = await this.relayRequestFn(url, {
          method: 'GET',
          headers: {},
          timeoutMs: 5000,
        })
        if (response.status < 200 || response.status >= 300 || isRedirectResponse(response))
          throw new PreviewError('request_failed')
      },
    })
    await times.measure(this.regions, true)
    if (!current()) throw new PreviewError('conflict')
    this.times = times
    if (!this.regions.some((item) => times.rtt(item) !== null)) {
      this.notifyChanged()
      throw new PreviewError('request_failed')
    }
  }

  private isDiscoveryFetchPermitted(): boolean {
    if (this.explicitDiscoveryDepth > 0) return true
    return this.activePairIds.size > 0 && this.now() < this.pairDiscoveryUntil
  }

  private async guardedFetchJson(
    rawUrl: string,
    token?: string,
    pin?: string,
  ): Promise<{ status: number; body: unknown }> {
    if (this.closed || !this.enabled || !this.grant) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.isDiscoveryFetchPermitted()) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.enforceLiveInvariants({ notify: 'microtask' })) {
      throw new PreviewError('operation_restricted')
    }
    // Reject all self-signed/pinned endpoints since there is no verified signed region list.
    if (pin !== undefined && pin !== '') {
      throw new PreviewError('operation_restricted')
    }

    const parsed = parseOfficialHttpUrl(rawUrl)
    if (!parsed) {
      throw new PreviewError('operation_restricted')
    }

    const sessionGen = this.sessionGeneration
    if (parsed.pathname === relayInfoPath()) {
      if (parsed.origin !== OFFICIAL_MAIN_ORIGIN) {
        throw new PreviewError('operation_restricted')
      }
      let response: RelayResponse
      try {
        response = await this.relayRequestFn(parsed.url, {
          method: 'GET',
          headers: {},
          timeoutMs: this.infoTimeoutMs,
        })
      } catch {
        throw new PreviewError('request_failed')
      }
      if (isRedirectResponse(response) || response.text.length > MAX_RELAY_MESSAGE) {
        throw new PreviewError('operation_restricted')
      }
      if (this.closed || !this.enabled || this.sessionGeneration !== sessionGen || !this.grant) {
        throw new PreviewError('operation_restricted')
      }
      if (response.status !== 200) {
        return { status: response.status, body: null }
      }
      const info = parseRelayInfo(jsonOf(response.text))
      if (!info) return { status: 200, body: null }
      if (info.features.includes(ACCESS_KEY_FEATURE) || !info.features.includes(HOSTS_FEATURE)) {
        this.lastProbeUnsupported = true
        return {
          status: 200,
          body: {
            ...info,
            regions: [],
            features: info.features.filter((feature) => feature !== HOSTS_FEATURE),
          },
        }
      }
      const safeRegions: RelayRegion[] = []
      const nextAuthorized = new Set<string>([OFFICIAL_MAIN_ORIGIN])
      for (const region of info.regions) {
        if (region.pin !== undefined) continue
        if (!isTrustedOfficialHttpsOrigin(region.url)) continue
        if (nextAuthorized.has(region.url)) continue
        nextAuthorized.add(region.url)
        safeRegions.push({ id: region.id, url: region.url })
      }
      this.authorizedOrigins = nextAuthorized
      const ids = new Set(['main'])
      this.regions = [{ id: 'main', url: OFFICIAL_MAIN_ORIGIN }]
      for (const item of safeRegions) {
        if (ids.has(item.id) || !isRegionId(item.id)) continue
        ids.add(item.id)
        this.regions.push(item)
      }
      return {
        status: 200,
        body: {
          ...info,
          regions: safeRegions,
        },
      }
    }

    if (parsed.pathname === hostsPath()) {
      if (!this.authorizedOrigins.has(parsed.origin)) {
        throw new PreviewError('operation_restricted')
      }
      const active = this.activeToken()
      if (!active || typeof token !== 'string' || token !== active) {
        throw new PreviewError('operation_restricted')
      }
      let response: RelayResponse
      try {
        response = await this.relayRequestFn(parsed.url, {
          method: 'GET',
          headers: { authorization: `Bearer ${active}` },
          timeoutMs: this.hostsTimeoutMs,
        })
      } catch {
        throw new PreviewError('request_failed')
      }
      if (isRedirectResponse(response) || response.text.length > MAX_RELAY_MESSAGE) {
        throw new PreviewError('operation_restricted')
      }
      if (response.status === 401 || response.status === 403) {
        this.handleUnauthorized(active)
        return { status: 401, body: null }
      }
      if (
        this.closed ||
        !this.enabled ||
        this.sessionGeneration !== sessionGen ||
        !this.grant ||
        this.grant.token !== active
      ) {
        throw new PreviewError('operation_restricted')
      }
      return {
        status: response.status,
        body: response.status === 200 ? jsonOf(response.text) : null,
      }
    }

    throw new PreviewError('operation_restricted')
  }

  private guardedOpenSocket(rawUrl: string, pin?: string): WebSocket {
    if (this.closed || !this.enabled || !this.grant) {
      throw new PreviewError('operation_restricted')
    }
    if (pin !== undefined && pin !== '') {
      throw new PreviewError('operation_restricted')
    }
    const active = this.activeToken()
    if (!active) {
      throw new PreviewError('operation_restricted')
    }
    const parsed = parseOfficialWsUrl(rawUrl)
    if (!parsed || !this.authorizedOrigins.has(parsed.httpsOrigin)) {
      throw new PreviewError('operation_restricted')
    }
    let socket: WebSocket
    try {
      socket = this.openSocketFn(parsed.url)
    } catch {
      throw new PreviewError('request_failed')
    }
    this.openSockets.add(socket)
    const handleCloseCode = (code: number | undefined): void => {
      this.openSockets.delete(socket)
      if (code === RELAY_CLOSE.unauthorized) {
        this.handleUnauthorized(active)
      }
    }
    if (typeof socket.addEventListener === 'function') {
      socket.addEventListener('close', (event) => handleCloseCode(event.code), { once: true })
    } else {
      const emitter = socket as unknown as {
        once?: (name: string, listener: (code: number) => void) => void
      }
      emitter.once?.('close', (code) => handleCloseCode(code))
    }
    return socket
  }

  private armExpiryTimer(expiresAt: number): void {
    this.clearExpiryTimer()
    const remaining = expiresAt - this.now()
    if (remaining <= 0) {
      this.revokeAndFail('expired', { notify: 'sync' })
      return
    }
    const delay = Math.min(MAX_TIMER_MS, Math.max(1, Math.ceil(remaining)))
    this.expiryTimer = setTimeout(() => {
      this.expiryTimer = null
      if (this.closed || !this.enabled || !this.grant) return
      if (this.now() >= this.grant.expiresAt) {
        this.revokeAndFail('expired', { notify: 'sync' })
      } else {
        this.armExpiryTimer(this.grant.expiresAt)
      }
    }, delay)
    this.expiryTimer.unref?.()
  }

  private clearExpiryTimer(): void {
    if (this.expiryTimer) {
      clearTimeout(this.expiryTimer)
      this.expiryTimer = null
    }
  }

  private clearCandidates(): void {
    this.wireCandidates = []
    this.candidatesByOpaqueId.clear()
  }

  private trackPairId(pairId: number): void {
    if (this.activePairIds.size >= MAX_TRACKED_PAIR_IDS) {
      const oldest = this.activePairIds.values().next().value
      if (oldest !== undefined) this.activePairIds.delete(oldest)
    }
    this.activePairIds.add(pairId)
  }

  private closeTrackedSockets(): void {
    const sockets = [...this.openSockets]
    this.openSockets.clear()
    for (const socket of sockets) {
      try {
        socket.close()
      } catch {
        // Ignore close failures on already-closed sockets.
      }
    }
  }

  private closeTrackedPairings(): void {
    const pairIds = [...this.activePairIds]
    this.activePairIds.clear()
    this.pairDiscoveryUntil = -Infinity
    const client = this.safeClient()
    if (!client || typeof client.closePairing !== 'function') return
    for (const pairId of pairIds) {
      try {
        client.closePairing(pairId)
      } catch {
        // Ignore cleanup errors on already-ended pairings.
      }
    }
  }

  private revokeAndFail(
    reason: WireRelayDiscoveryReason,
    options: { notify: 'sync' | 'microtask' | 'none' },
  ): void {
    if (this.revoking) return
    const hadGrantOrActivity =
      this.grant !== null || this.openSockets.size > 0 || this.activePairIds.size > 0
    const changed =
      this.state !== 'failed' ||
      this.enabled !== false ||
      this.reason !== reason ||
      this.wireCandidates.length > 0

    this.revoking = true
    try {
      this.discoveryGeneration++
      this.sessionGeneration++
      this.clearExpiryTimer()
      this.grant = null
      this.loadingAccountId = null
      this.enabled = false
      this.state = 'failed'
      this.reason = reason
      this.clearCandidates()
      this.resetRegions()
      this.detachAccountSubscription()
      this.closeTrackedPairings()
      this.closeTrackedSockets()
      if (hadGrantOrActivity) {
        this.callClientLeaveRelay()
        this.callClientAccountChanged()
      }
    } finally {
      this.revoking = false
    }

    if (changed) {
      this.scheduleNotify(options.notify)
    }
  }

  private revokeToOff(options: {
    notify: 'sync' | 'microtask' | 'none'
    forceClientCleanup?: boolean
  }): void {
    if (this.revoking) return
    const hadGrantOrActivity =
      this.grant !== null || this.openSockets.size > 0 || this.activePairIds.size > 0
    const changed =
      this.state !== 'off' ||
      this.enabled !== false ||
      this.reason !== undefined ||
      this.wireCandidates.length > 0

    this.revoking = true
    try {
      this.discoveryGeneration++
      this.sessionGeneration++
      this.clearExpiryTimer()
      this.grant = null
      this.loadingAccountId = null
      this.enabled = false
      this.state = 'off'
      this.reason = undefined
      this.clearCandidates()
      this.resetRegions()
      this.closeTrackedPairings()
      this.closeTrackedSockets()
      if (hadGrantOrActivity || options.forceClientCleanup) {
        this.callClientLeaveRelay()
        this.callClientAccountChanged()
      }
    } finally {
      this.revoking = false
    }

    if (changed) {
      this.scheduleNotify(options.notify)
    }
  }

  private scheduleNotify(mode: 'sync' | 'microtask' | 'none'): void {
    if (mode === 'none' || this.closed) return
    if (mode === 'microtask') {
      queueMicrotask(() => {
        if (!this.closed) this.notifyChanged()
      })
      return
    }
    this.notifyChanged()
  }

  private notifyChanged(): void {
    if (this.closed) return
    try {
      this.changed()
    } catch {
      // Isolate hub notification errors.
    }
  }

  private callClientLeaveRelay(): void {
    const client = this.safeClient()
    if (!client || typeof client.leaveRelay !== 'function') return
    try {
      client.leaveRelay()
    } catch {
      // Ignore HostClient teardown errors.
    }
  }

  private callClientAccountChanged(): void {
    const client = this.safeClient()
    if (!client || typeof client.accountChanged !== 'function') return
    try {
      client.accountChanged()
    } catch {
      // Ignore HostClient teardown errors.
    }
  }

  private safeClient(): HostClient | null {
    try {
      return this.getClient()
    } catch {
      return null
    }
  }

  private safeCloudEnabled(): boolean {
    if (!this.binding) return false
    try {
      return this.binding.cloud() === true
    } catch {
      return false
    }
  }

  private safeRelayAccountId(): string | null {
    if (!this.resolvedAccount) return null
    try {
      const id = this.resolvedAccount.relayAccountId()
      return isAccountId(id) && id.trim() === id ? id : null
    } catch {
      return null
    }
  }

  private safeHostList(client: HostClient): ReturnType<HostClient['list']> {
    if (typeof client.list !== 'function') return []
    try {
      return client.list()
    } catch {
      return []
    }
  }

  private readDeviceKeyBase64(client: HostClient): string | null {
    try {
      const pub = client.options?.key?.publicKey
      if (pub instanceof Uint8Array && pub.length === X25519_KEY_BYTES) {
        return Buffer.from(pub).toString('base64')
      }
      return null
    } catch {
      return null
    }
  }

  private async resolveOwnKey(client: HostClient): Promise<string | null> {
    if (this.ownKeyFn) {
      try {
        const value = await this.ownKeyFn()
        if (isValidPublicKeyBase64(value)) return value
      } catch {
        // Ignore ownKey lookup errors; fallback checks still apply.
      }
    }
    return this.readDeviceKeyBase64(client)
  }
}
