// Live access & SSH/device management service for GPUI --live mode.
// Connects only to `devices.allowed`, `devices.forget`, `devices.revokeAccess`,
// `ssh.listLeases`, `ssh.listForwards`, `ssh.revokeLease`, and `ssh.stopForward`
// with strict visible-session scoping, whitelist field projection, explicit target
// confirmation, and rejection of any wildcard or implicit revoke-all requests.
import { isDeepStrictEqual } from 'node:util'
import type { HostEvent } from '@shared/agent-host'
import type {
  SshAccessLease,
  SshAccessLevel,
  SshPortForward,
  SshServerTier,
} from '@shared/ssh-vault'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode, type SafeErrorCode } from './protocol'

const LIST_KEYS = new Set(['action'])
const FORGET_DEVICE_KEYS = new Set(['action', 'deviceId', 'confirmed', 'expectedRevision'])
const REVOKE_DEVICE_KEYS = new Set(['action', 'deviceId', 'confirmed', 'expectedRevision'])
const REVOKE_LEASE_KEYS = new Set(['action', 'leaseId', 'confirmed', 'expectedRevision'])
const STOP_FORWARD_KEYS = new Set(['action', 'forwardId', 'confirmed', 'expectedRevision'])

const DEVICE_ID_RE = /^(ios-sim|ios|android|avd):[\w.:\-@]+$/
const MAX_DEVICE_ID_CHARS = 256
const MAX_OBJECT_ID_CHARS = 128
const MAX_LABEL_CHARS = 80
const MAX_ALIAS_CHARS = 64
const MAX_SESSION_TITLE_CHARS = 100
const MAX_DEVICES = 500
const MAX_LEASES = 200
const MAX_FORWARDS = 100
const MAX_VISIBLE_ALIASES = 32
const MIN_PORT = 1
const MAX_PORT = 65535

const ALLOWED_TIERS: ReadonlySet<string> = new Set<SshServerTier>(['standard', 'production'])
const ALLOWED_LEVELS: ReadonlySet<string> = new Set<SshAccessLevel>(['read', 'exec'])
const ALLOWED_REMOTE_HOSTS: ReadonlySet<string> = new Set(['127.0.0.1', '::1', 'localhost'])
const UNAVAILABLE_CODES: ReadonlySet<SafeErrorCode> = new Set([
  'operation_restricted',
  'agent_unavailable',
  'unsupported_op',
])

export type DevicePlatform = 'ios-sim' | 'ios' | 'android' | 'avd'

export interface WireAllowedDevice {
  id: string
  platform: DevicePlatform
  label: string
}

export interface WireSshLease {
  id: string
  agentName: string
  serverAliases: string[]
  serverCount: number
  groupLabel?: string
  tier: SshServerTier
  level: SshAccessLevel
  createdAt: number
  expiresAt: number | null
  isCurrentSession: boolean
  sessionTitle: string | null
}

export interface WireSshForward {
  id: string
  serverAlias: string
  remoteHost: '127.0.0.1' | '::1' | 'localhost'
  remotePort: number
  localHost: '127.0.0.1'
  localPort: number
  createdAt: number
  isCurrentSession: boolean
  sessionTitle: string | null
}

export type WireSection<T> =
  | { status: 'ok'; items: T[] }
  | { status: 'unavailable'; error: SafeErrorCode }
  | { status: 'error'; error: SafeErrorCode }

export interface WireAccessSnapshot {
  revision: number
  activeSessionBound: boolean
  activeSessionTitle: string | null
  remotePairingSupported: false
  devices: WireSection<WireAllowedDevice>
  leases: WireSection<WireSshLease>
  forwards: WireSection<WireSshForward>
}

type SnapshotBody = Omit<WireAccessSnapshot, 'revision'>

type ParsedRequest =
  | { action: 'list' | 'refresh' }
  | { action: 'forgetDevice'; deviceId: string; expectedRevision?: number }
  | { action: 'revokeDevice'; deviceId: string; expectedRevision?: number }
  | { action: 'revokeLease'; leaseId: string; expectedRevision?: number }
  | { action: 'stopForward'; forwardId: string; expectedRevision?: number }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function hasSensitiveMarker(value: string): boolean {
  return /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-|^[a-z][a-z0-9+.-]*:\/\//i.test(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function requireConfirmed(data: Record<string, unknown>): void {
  if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
    throw new PreviewError('invalid_request')
  }
}

function parseOptionalRevision(data: Record<string, unknown>): number | undefined {
  if (!Object.hasOwn(data, 'expectedRevision') || data.expectedRevision === undefined) {
    return undefined
  }
  const value = data.expectedRevision
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseDeviceIdParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_DEVICE_ID_CHARS ||
    !DEVICE_ID_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseExactObjectIdParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_OBJECT_ID_CHARS ||
    value.trim() !== value ||
    /\s/.test(value) ||
    hasControlOrSurrogate(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  const lowered = value.toLowerCase()
  if (value === '*' || value.includes('*') || lowered === 'all') {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list':
    case 'refresh':
      checkAllowedKeys(data, LIST_KEYS)
      return { action: data.action }
    case 'forgetDevice': {
      checkAllowedKeys(data, FORGET_DEVICE_KEYS)
      requireConfirmed(data)
      const expectedRevision = parseOptionalRevision(data)
      return {
        action: 'forgetDevice',
        deviceId: parseDeviceIdParam(data.deviceId),
        ...(expectedRevision !== undefined ? { expectedRevision } : {}),
      }
    }
    case 'revokeDevice': {
      checkAllowedKeys(data, REVOKE_DEVICE_KEYS)
      requireConfirmed(data)
      const expectedRevision = parseOptionalRevision(data)
      return {
        action: 'revokeDevice',
        deviceId: parseDeviceIdParam(data.deviceId),
        ...(expectedRevision !== undefined ? { expectedRevision } : {}),
      }
    }
    case 'revokeLease': {
      checkAllowedKeys(data, REVOKE_LEASE_KEYS)
      requireConfirmed(data)
      const expectedRevision = parseOptionalRevision(data)
      return {
        action: 'revokeLease',
        leaseId: parseExactObjectIdParam(data.leaseId),
        ...(expectedRevision !== undefined ? { expectedRevision } : {}),
      }
    }
    case 'stopForward': {
      checkAllowedKeys(data, STOP_FORWARD_KEYS)
      requireConfirmed(data)
      const expectedRevision = parseOptionalRevision(data)
      return {
        action: 'stopForward',
        forwardId: parseExactObjectIdParam(data.forwardId),
        ...(expectedRevision !== undefined ? { expectedRevision } : {}),
      }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function parseSafeTimestamp(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('request_failed')
  }
  return value
}

function parseSafePort(value: unknown): number {
  if (
    typeof value !== 'number' ||
    !Number.isSafeInteger(value) ||
    value < MIN_PORT ||
    value > MAX_PORT
  ) {
    throw new PreviewError('request_failed')
  }
  return value
}

function parseSafeLabel(value: unknown, maxChars: number): string {
  if (typeof value !== 'string' || hasControlOrSurrogate(value)) {
    throw new PreviewError('request_failed')
  }
  const normalized = value.trim().replace(/\s+/g, ' ')
  if (!normalized || hasSensitiveMarker(normalized)) {
    throw new PreviewError('request_failed')
  }
  return normalized.length > maxChars ? normalized.slice(0, maxChars) : normalized
}

function sanitizeSessionTitle(raw: string | null | undefined): string | null {
  if (typeof raw !== 'string') return null
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned) return null
  return cleaned.length > MAX_SESSION_TITLE_CHARS
    ? cleaned.slice(0, MAX_SESSION_TITLE_CHARS)
    : cleaned
}

function projectAllowedDevices(raw: unknown): WireAllowedDevice[] {
  if (!isRecord(raw) || !Array.isArray(raw.deviceIds)) {
    throw new PreviewError('request_failed')
  }
  const seen = new Set<string>()
  const out: WireAllowedDevice[] = []
  for (const item of raw.deviceIds) {
    if (
      typeof item !== 'string' ||
      item.length === 0 ||
      item.length > MAX_DEVICE_ID_CHARS ||
      !DEVICE_ID_RE.test(item)
    ) {
      throw new PreviewError('request_failed')
    }
    if (seen.has(item)) continue
    seen.add(item)
    const colon = item.indexOf(':')
    const platform = item.slice(0, colon) as DevicePlatform
    const label = item.slice(colon + 1, colon + 1 + 120)
    out.push({ id: item, platform, label })
    if (out.length >= MAX_DEVICES) break
  }
  return out
}

function validateRawLeaseList(raw: unknown): SshAccessLease[] {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const out: SshAccessLease[] = []
  for (const item of raw) {
    if (!isRecord(item) || typeof item.id !== 'string' || typeof item.sessionId !== 'string') {
      throw new PreviewError('request_failed')
    }
    out.push(item as unknown as SshAccessLease)
  }
  return out
}

function validateRawForwardList(raw: unknown): SshPortForward[] {
  if (!Array.isArray(raw)) throw new PreviewError('request_failed')
  const out: SshPortForward[] = []
  for (const item of raw) {
    if (!isRecord(item) || typeof item.id !== 'string' || typeof item.sessionId !== 'string') {
      throw new PreviewError('request_failed')
    }
    out.push(item as unknown as SshPortForward)
  }
  return out
}

const PORT_ERROR_MAP: Readonly<Record<string, SafeErrorCode>> = {
  busy: 'session_busy',
  not_found: 'not_found',
  invalid_params: 'invalid_request',
  agent_unavailable: 'agent_unavailable',
  auth_required: 'auth_required',
  restricted: 'operation_restricted',
}

const KNOWN_PREVIEW_CODES: ReadonlySet<SafeErrorCode> = new Set([
  'invalid_request',
  'invalid_session_id',
  'unexpected_field',
  'session_not_started',
  'session_busy',
  'session_closed',
  'agent_unavailable',
  'auth_required',
  'operation_restricted',
  'not_found',
  'conflict',
  'unsupported_op',
  'request_failed',
])

function safeErrorCodeOf(error: unknown): SafeErrorCode {
  const mapped = toSafeErrorCode(error, 'request_failed')
  if (mapped !== 'request_failed') return mapped
  if (
    error instanceof Error &&
    'code' in error &&
    typeof (error as { code?: unknown }).code === 'string'
  ) {
    const rawCode = (error as { code: string }).code
    if (error.name === 'PortRequestError' && Object.hasOwn(PORT_ERROR_MAP, rawCode)) {
      return PORT_ERROR_MAP[rawCode]!
    }
    if (error.name === 'PreviewError' && KNOWN_PREVIEW_CODES.has(rawCode as SafeErrorCode)) {
      return rawCode as SafeErrorCode
    }
  }
  return 'request_failed'
}

function classifyFailure<T>(error: unknown): WireSection<T> {
  const code = safeErrorCodeOf(error)
  if (UNAVAILABLE_CODES.has(code)) {
    return { status: 'unavailable', error: code }
  }
  return { status: 'error', error: code }
}

export class AccessService {
  private closed = false
  private revision = 0
  private lastRowId: number | null = null
  private lastBody: SnapshotBody | null = null
  private cachedDevices: WireSection<WireAllowedDevice> | null = null
  private cachedLeases: WireSection<WireSshLease> | null = null
  private cachedForwards: WireSection<WireSshForward> | null = null

  constructor(private readonly ctx: ServiceContext) {}

  private resolveActiveSession(rowId: number | null): {
    sessionId: string | null
    title: string | null
  } {
    if (rowId === null) return { sessionId: null, title: null }
    try {
      const sessionId = this.ctx.session(rowId)
      if (!this.ctx.listed(sessionId)) return { sessionId: null, title: null }
      const summary = this.ctx.sessionDirectory?.get(sessionId)
      return { sessionId, title: sanitizeSessionTitle(summary?.title) }
    } catch {
      return { sessionId: null, title: null }
    }
  }

  private sessionTitleOf(sessionId: string): string | null {
    return sanitizeSessionTitle(this.ctx.sessionDirectory?.get(sessionId)?.title)
  }

  private projectLeases(raw: unknown, activeSessionId: string | null): WireSshLease[] {
    const list = validateRawLeaseList(raw)
    const seen = new Set<string>()
    const out: WireSshLease[] = []
    for (const item of list) {
      if (!this.ctx.listed(item.sessionId)) continue
      const id = parseExactObjectIdParam(item.id)
      if (seen.has(id)) continue
      seen.add(id)

      const tier = item.tier
      const level = item.level
      if (typeof tier !== 'string' || !ALLOWED_TIERS.has(tier)) {
        throw new PreviewError('request_failed')
      }
      if (typeof level !== 'string' || !ALLOWED_LEVELS.has(level)) {
        throw new PreviewError('request_failed')
      }
      if (!Array.isArray(item.serverAliases) || !Array.isArray(item.serverIds)) {
        throw new PreviewError('request_failed')
      }

      const serverAliases: string[] = []
      for (const alias of item.serverAliases) {
        serverAliases.push(parseSafeLabel(alias, MAX_ALIAS_CHARS))
        if (serverAliases.length >= MAX_VISIBLE_ALIASES) break
      }
      const serverCount = Math.max(item.serverIds.length, item.serverAliases.length)
      const agentName = parseSafeLabel(item.agentName, MAX_LABEL_CHARS)
      const createdAt = parseSafeTimestamp(item.createdAt)
      const expiresAt = item.expiresAt === null ? null : parseSafeTimestamp(item.expiresAt)
      const groupLabel =
        item.groupLabel === undefined || item.groupLabel === null || item.groupLabel === ''
          ? undefined
          : parseSafeLabel(item.groupLabel, MAX_LABEL_CHARS)

      out.push({
        id,
        agentName,
        serverAliases,
        serverCount,
        ...(groupLabel !== undefined ? { groupLabel } : {}),
        tier: tier as SshServerTier,
        level: level as SshAccessLevel,
        createdAt,
        expiresAt,
        isCurrentSession: activeSessionId !== null && item.sessionId === activeSessionId,
        sessionTitle: this.sessionTitleOf(item.sessionId),
      })
      if (out.length >= MAX_LEASES) break
    }
    return out
  }

  private projectForwards(raw: unknown, activeSessionId: string | null): WireSshForward[] {
    const list = validateRawForwardList(raw)
    const seen = new Set<string>()
    const out: WireSshForward[] = []
    for (const item of list) {
      if (!this.ctx.listed(item.sessionId)) continue
      const id = parseExactObjectIdParam(item.id)
      if (seen.has(id)) continue
      seen.add(id)

      if (typeof item.remoteHost !== 'string' || !ALLOWED_REMOTE_HOSTS.has(item.remoteHost)) {
        throw new PreviewError('request_failed')
      }
      if (item.localHost !== '127.0.0.1') {
        throw new PreviewError('request_failed')
      }

      out.push({
        id,
        serverAlias: parseSafeLabel(item.serverAlias, MAX_ALIAS_CHARS),
        remoteHost: item.remoteHost as WireSshForward['remoteHost'],
        remotePort: parseSafePort(item.remotePort),
        localHost: '127.0.0.1',
        localPort: parseSafePort(item.localPort),
        createdAt: parseSafeTimestamp(item.createdAt),
        isCurrentSession: activeSessionId !== null && item.sessionId === activeSessionId,
        sessionTitle: this.sessionTitleOf(item.sessionId),
      })
      if (out.length >= MAX_FORWARDS) break
    }
    return out
  }

  private buildBody(
    active: { sessionId: string | null; title: string | null },
    devices: WireSection<WireAllowedDevice>,
    leases: WireSection<WireSshLease>,
    forwards: WireSection<WireSshForward>,
  ): SnapshotBody {
    return {
      activeSessionBound: active.sessionId !== null,
      activeSessionTitle: active.title,
      remotePairingSupported: false,
      devices,
      leases,
      forwards,
    }
  }

  private commitSnapshot(body: SnapshotBody, alwaysIncrement: boolean): WireAccessSnapshot | null {
    if (!alwaysIncrement && this.lastBody && isDeepStrictEqual(this.lastBody, body)) {
      return null
    }
    this.lastBody = body
    this.cachedDevices = body.devices
    this.cachedLeases = body.leases
    this.cachedForwards = body.forwards
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private async readSnapshot(rowId: number): Promise<WireAccessSnapshot> {
    this.lastRowId = rowId
    const active = this.resolveActiveSession(rowId)
    const [devicesRes, leasesRes, forwardsRes] = await Promise.allSettled([
      this.ctx.port.request('devices.allowed', {}),
      this.ctx.port.request('ssh.listLeases', undefined),
      this.ctx.port.request('ssh.listForwards', undefined),
    ])

    let devices: WireSection<WireAllowedDevice>
    if (devicesRes.status === 'fulfilled') {
      try {
        devices = { status: 'ok', items: projectAllowedDevices(devicesRes.value) }
      } catch (error) {
        devices = classifyFailure(error)
      }
    } else {
      devices = classifyFailure(devicesRes.reason)
    }

    let leases: WireSection<WireSshLease>
    if (leasesRes.status === 'fulfilled') {
      try {
        leases = { status: 'ok', items: this.projectLeases(leasesRes.value, active.sessionId) }
      } catch (error) {
        leases = classifyFailure(error)
      }
    } else {
      leases = classifyFailure(leasesRes.reason)
    }

    let forwards: WireSection<WireSshForward>
    if (forwardsRes.status === 'fulfilled') {
      try {
        forwards = {
          status: 'ok',
          items: this.projectForwards(forwardsRes.value, active.sessionId),
        }
      } catch (error) {
        forwards = classifyFailure(error)
      }
    } else {
      forwards = classifyFailure(forwardsRes.reason)
    }

    if (devices.status !== 'ok' && leases.status !== 'ok' && forwards.status !== 'ok') {
      const code =
        devices.status === 'error'
          ? devices.error
          : leases.status === 'error'
            ? leases.error
            : forwards.status === 'error'
              ? forwards.error
              : devices.error
      throw new PreviewError(code)
    }

    const body = this.buildBody(active, devices, leases, forwards)
    return this.commitSnapshot(body, true)!
  }

  private checkExpectedRevision(expectedRevision: number | undefined): void {
    if (expectedRevision !== undefined && this.revision > 0 && expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
  }

  private async forgetDevice(
    rowId: number,
    deviceId: string,
    expectedRevision: number | undefined,
  ): Promise<WireAccessSnapshot> {
    this.checkExpectedRevision(expectedRevision)

    const rawAllowed = await this.ctx.port.request('devices.allowed', {})
    const currentDevices = projectAllowedDevices(rawAllowed)
    if (!currentDevices.some((item) => item.id === deviceId)) {
      const wasKnown =
        this.cachedDevices?.status === 'ok' &&
        this.cachedDevices.items.some((item) => item.id === deviceId)
      throw new PreviewError(wasKnown ? 'conflict' : 'not_found')
    }

    await this.ctx.port.request('devices.forget', { deviceId })
    const next = await this.readSnapshot(rowId)
    if (next.devices.status !== 'ok') {
      throw new PreviewError(next.devices.error)
    }
    if (next.devices.items.some((item) => item.id === deviceId)) {
      throw new PreviewError('request_failed')
    }
    return next
  }

  private async revokeDevice(
    rowId: number,
    deviceId: string,
    expectedRevision: number | undefined,
  ): Promise<WireAccessSnapshot> {
    this.checkExpectedRevision(expectedRevision)
    const sessionId = this.ctx.session(rowId)
    if (!this.ctx.listed(sessionId)) {
      throw new PreviewError('operation_restricted')
    }

    const rawAllowed = await this.ctx.port.request('devices.allowed', {})
    const currentDevices = projectAllowedDevices(rawAllowed)
    if (!currentDevices.some((item) => item.id === deviceId)) {
      const wasKnown =
        this.cachedDevices?.status === 'ok' &&
        this.cachedDevices.items.some((item) => item.id === deviceId)
      throw new PreviewError(wasKnown ? 'conflict' : 'not_found')
    }

    await this.ctx.port.request('devices.revokeAccess', { sessionId, deviceId })
    return this.readSnapshot(rowId)
  }

  private async revokeLease(
    rowId: number,
    leaseId: string,
    expectedRevision: number | undefined,
  ): Promise<WireAccessSnapshot> {
    this.checkExpectedRevision(expectedRevision)
    const rawLeases = await this.ctx.port.request('ssh.listLeases', undefined)
    const list = validateRawLeaseList(rawLeases)
    const target = list.find((item) => item.id === leaseId)
    if (!target) {
      const wasKnown =
        this.cachedLeases?.status === 'ok' &&
        this.cachedLeases.items.some((item) => item.id === leaseId)
      throw new PreviewError(wasKnown ? 'conflict' : 'not_found')
    }
    if (!this.ctx.listed(target.sessionId)) {
      throw new PreviewError('operation_restricted')
    }

    const result = await this.ctx.port.request('ssh.revokeLease', { leaseId })
    if (
      !isRecord(result) ||
      typeof result.revoked !== 'number' ||
      !Number.isSafeInteger(result.revoked) ||
      result.revoked < 0
    ) {
      throw new PreviewError('request_failed')
    }
    if (result.revoked === 0) {
      throw new PreviewError('conflict')
    }
    return this.readSnapshot(rowId)
  }

  private async stopForward(
    rowId: number,
    forwardId: string,
    expectedRevision: number | undefined,
  ): Promise<WireAccessSnapshot> {
    this.checkExpectedRevision(expectedRevision)
    const rawForwards = await this.ctx.port.request('ssh.listForwards', undefined)
    const list = validateRawForwardList(rawForwards)
    const target = list.find((item) => item.id === forwardId)
    if (!target) {
      const wasKnown =
        this.cachedForwards?.status === 'ok' &&
        this.cachedForwards.items.some((item) => item.id === forwardId)
      throw new PreviewError(wasKnown ? 'conflict' : 'not_found')
    }
    if (!this.ctx.listed(target.sessionId)) {
      throw new PreviewError('operation_restricted')
    }

    const result = await this.ctx.port.request('ssh.stopForward', { id: forwardId })
    if (
      !isRecord(result) ||
      typeof result.stopped !== 'number' ||
      !Number.isSafeInteger(result.stopped) ||
      result.stopped < 0
    ) {
      throw new PreviewError('request_failed')
    }
    if (result.stopped === 0) {
      throw new PreviewError('conflict')
    }
    return this.readSnapshot(rowId)
  }

  async handle(id: number, _token: number, data: unknown): Promise<WireAccessSnapshot> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (!Number.isSafeInteger(id) || id < 0) throw new PreviewError('invalid_session_id')
    const request = parseRequest(data)
    try {
      switch (request.action) {
        case 'list':
        case 'refresh':
          return await this.readSnapshot(id)
        case 'forgetDevice':
          return await this.forgetDevice(id, request.deviceId, request.expectedRevision)
        case 'revokeDevice':
          return await this.revokeDevice(id, request.deviceId, request.expectedRevision)
        case 'revokeLease':
          return await this.revokeLease(id, request.leaseId, request.expectedRevision)
        case 'stopForward':
          return await this.stopForward(id, request.forwardId, request.expectedRevision)
      }
    } catch (error) {
      throw new PreviewError(safeErrorCodeOf(error))
    }
  }

  receive(event: HostEvent): void {
    if (
      this.closed ||
      !this.lastBody ||
      !this.cachedDevices ||
      !this.cachedLeases ||
      !this.cachedForwards
    ) {
      return
    }
    if (event.type !== 'ssh.leases' && event.type !== 'ssh.forwards') return

    const active = this.resolveActiveSession(this.lastRowId)
    let nextLeases = this.cachedLeases
    let nextForwards = this.cachedForwards

    if (event.type === 'ssh.leases') {
      try {
        nextLeases = { status: 'ok', items: this.projectLeases(event.leases, active.sessionId) }
      } catch (error) {
        nextLeases = classifyFailure(error)
      }
    } else {
      try {
        nextForwards = {
          status: 'ok',
          items: this.projectForwards(event.forwards, active.sessionId),
        }
      } catch (error) {
        nextForwards = classifyFailure(error)
      }
    }

    const body = this.buildBody(active, this.cachedDevices, nextLeases, nextForwards)
    const snapshot = this.commitSnapshot(body, false)
    if (snapshot) {
      this.ctx.emit(0, snapshot)
    }
  }

  async close(): Promise<void> {
    this.closed = true
  }
}
