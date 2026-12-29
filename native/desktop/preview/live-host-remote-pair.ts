// Remote host detail administration controller for GPUI --live mode:
// 1. Headless daemon `remotePair` (QR/link pairing initiated from a paired host's detail page).
// 2. Remote paired devices list (`remote.status`), device activity (`remote.activity`),
//    self-device rename (`remote.renameDevice`), and self-removal (`remote.removeDevice`).
// Strictly reuses already-online paired host ports and generation fencing without modifying
// `live-remote-hub.ts`.
import { DEVICE_ID, isDeviceName, otherAccount } from '@shared/remote/device'
import type { HostEvent } from '@shared/agent-host'
import type { HostInfo, HostSettingsPart } from '@shared/remote/host-admin'
import { browserLinks, type OwnRelayLinkSource } from '@shared/remote/pair-links'
import { HOSTED_WEB_URL, isPairingState, type PairingState } from '@shared/remote/pairing'
import type { DirectAddress } from '@shared/remote/protocol'
import type { RemoteStatus } from '@shared/remote/status'
import type { AccountService } from './live-account'
import type { RemoteHub } from './live-remote-hub'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_DEVICES = 200
const MAX_ACTIVITY = 100
const MAX_LABEL_CHARS = 128
const MAX_LINK_CHARS = 4096
const MAX_VIA_CHARS = 64
const SENSITIVE_MARKER_RE = /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i

export interface WireRemotePairedDevice {
  id: string
  name: string
  kind: string
  platform?: string
  model?: string
  addedAt?: number
  lastConnectedAt?: number
  online: boolean
  otherAccount: boolean
  via?: string
  selfDevice: boolean
}

export interface WireRemoteDevicesSnapshot {
  action: 'remoteDevices'
  hostId: string
  generation: number
  state: string
  canPair: boolean
  isDaemon: boolean
  webRemoteAdmin: boolean
  plainTextKey: boolean
  service: boolean
  selfDeviceId?: string
  devices: WireRemotePairedDevice[]
}

export interface WireRemoteDeviceActivityItem {
  at: number
  kind: string
  via?: string
}

export interface WireRemoteDeviceActivityReply {
  action: 'remoteDeviceActivity'
  hostId: string
  deviceId: string
  generation: number
  events: WireRemoteDeviceActivityItem[]
}

export interface WireRemotePairBrowser {
  kind: 'hosted' | 'relay' | 'direct'
  label: string
  origin: string
  link: string
}

export interface WireRemotePairShortCodeReply {
  action: 'remotePairShortCode'
  hostId: string
  codeId: number
  code: string
  expiresAt: number
}

export interface WireRemotePairSession {
  action: 'remotePair'
  hostId: string
  generation: number
  codeId: number | null
  phase: 'loading' | 'waiting' | 'confirm' | 'added' | 'void' | 'failed'
  link?: string
  expiresAt?: number
  browsers?: WireRemotePairBrowser[]
  canShortCode?: boolean
  code?: string
  attempt?: string
  deviceName?: string
  deviceKind?: string
  devicePlatform?: string
  deviceModel?: string
  knownDevice?: boolean
  reason?: string
  addedDeviceId?: string
  addedDeviceName?: string
}

type AllowedRemoteAdminMethod =
  | 'host.info'
  | 'settings.get'
  | 'remote.status'
  | 'remote.pair'
  | 'remote.closePairing'
  | 'remote.answerPairing'
  | 'remote.activity'
  | 'remote.renameDevice'
  | 'remote.removeDevice'

export interface RemoteHostAdminOptions {
  cloud?: () => boolean
  shortCodes?: () => Pick<AccountService, 'issuePairingCode' | 'revokePairingCode'>
  now?: () => number
}

type RawPortRequester = {
  request(method: string, params: unknown): Promise<unknown>
}

interface RemoteBrowserContext {
  ownAddresses: DirectAddress[]
  ownRelays: OwnRelayLinkSource[]
  directWeb: boolean
}

interface ActiveShortCode {
  codeId: number
  link: string
  code: string
  expiresAt: number
  revoke: () => Promise<void>
}

interface ActivePairTracking {
  hostId: string
  generation: number
  codeId: number | null
  browserContext: RemoteBrowserContext
  session: WireRemotePairSession
  early: Map<number, PairingState>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function sanitizeText(value: unknown, maxChars: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const cleaned = value
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned || SENSITIVE_MARKER_RE.test(cleaned)) return undefined
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeTimestamp(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : undefined
}

function isValidDeviceId(value: unknown): value is string {
  return typeof value === 'string' && DEVICE_ID.test(value)
}

function projectRemoteDevices(
  hostId: string,
  generation: number,
  status: RemoteStatus,
  info: HostInfo | null,
  selfDeviceId: string | null,
): WireRemoteDevicesSnapshot {
  const onlineSet = new Set(Array.isArray(status.online) ? status.online : [])
  const sessions = Array.isArray(status.sessions) ? status.sessions : []
  const statusAccount = status.account ?? null
  const devices: WireRemotePairedDevice[] = []
  for (const device of (Array.isArray(status.devices) ? status.devices : []).slice(
    0,
    MAX_DEVICES,
  )) {
    if (!device || typeof device.id !== 'string' || !device.id) continue
    const online = onlineSet.has(device.id)
    const activeSession = online ? sessions.find((s) => s.device === device.id) : undefined
    const via = sanitizeText(activeSession?.via, MAX_VIA_CHARS)
    const name = sanitizeText(device.name, MAX_LABEL_CHARS) ?? device.id
    const kind = sanitizeText(device.kind, 32) ?? 'other'
    const platform = sanitizeText(device.platform, 32)
    const model = sanitizeText(device.model, MAX_LABEL_CHARS)
    const addedAt = sanitizeTimestamp(device.addedAt)
    const lastConnectedAt = sanitizeTimestamp(device.lastConnectedAt)
    devices.push({
      id: device.id,
      name,
      kind,
      ...(platform ? { platform } : {}),
      ...(model ? { model } : {}),
      ...(addedAt !== undefined ? { addedAt } : {}),
      ...(lastConnectedAt !== undefined ? { lastConnectedAt } : {}),
      online,
      otherAccount: otherAccount(device, statusAccount),
      ...(via ? { via } : {}),
      selfDevice: selfDeviceId !== null && device.id === selfDeviceId,
    })
  }
  return {
    action: 'remoteDevices',
    hostId,
    generation,
    state: typeof status.state === 'string' ? status.state : 'off',
    canPair: info?.remotePair === true,
    isDaemon: info?.remoteSwitch === false,
    webRemoteAdmin: info?.webRemoteAdmin === true,
    plainTextKey: status.plainTextKey === true,
    service: status.service === true,
    ...(selfDeviceId ? { selfDeviceId } : {}),
    devices,
  }
}

function buildRemotePairBrowsers(
  appLink: string | undefined,
  context: RemoteBrowserContext,
  cloud: boolean,
): WireRemotePairBrowser[] {
  if (!appLink) return []
  return browserLinks(
    appLink,
    context.ownAddresses,
    cloud,
    context.ownRelays,
    context.directWeb,
  ).flatMap(({ link: target, address, relay: own }) => {
    if (target.length > MAX_LINK_CHARS || /[\p{Cc}\ud800-\udfff]/u.test(target)) return []
    const parsed = URL.parse(target)
    if (!parsed || parsed.username || parsed.password || parsed.search) return []
    const kind: WireRemotePairBrowser['kind'] = own
      ? 'relay'
      : parsed.origin === HOSTED_WEB_URL
        ? 'hosted'
        : 'direct'
    return [
      {
        kind,
        label: sanitizeText(address, MAX_LABEL_CHARS) ?? parsed.host,
        origin: parsed.origin,
        link: target,
      },
    ]
  })
}

function projectPairingState(
  hostId: string,
  generation: number,
  codeId: number | null,
  pairing: PairingState,
  browserContext: RemoteBrowserContext,
  cloud: boolean,
  canShortCode: boolean,
): WireRemotePairSession {
  switch (pairing.state) {
    case 'waiting': {
      const link =
        typeof pairing.link === 'string' &&
        pairing.link.length > 0 &&
        pairing.link.length <= MAX_LINK_CHARS &&
        !/[\p{Cc}\ud800-\udfff]/u.test(pairing.link)
          ? pairing.link
          : undefined
      const browsers = buildRemotePairBrowsers(link, browserContext, cloud)
      return {
        action: 'remotePair',
        hostId,
        generation,
        codeId,
        phase: 'waiting',
        ...(link ? { link } : {}),
        ...(sanitizeTimestamp(pairing.expiresAt) !== undefined
          ? { expiresAt: pairing.expiresAt }
          : {}),
        ...(browsers.length > 0 ? { browsers } : {}),
        canShortCode: canShortCode && cloud,
      }
    }
    case 'confirm':
      return {
        action: 'remotePair',
        hostId,
        generation,
        codeId,
        phase: 'confirm',
        ...(pairing.attempt ? { attempt: pairing.attempt } : {}),
        ...(pairing.code ? { code: pairing.code } : {}),
        ...(sanitizeText(pairing.device.name, MAX_LABEL_CHARS)
          ? { deviceName: sanitizeText(pairing.device.name, MAX_LABEL_CHARS) }
          : {}),
        ...(sanitizeText(pairing.device.kind, 32)
          ? { deviceKind: sanitizeText(pairing.device.kind, 32) }
          : {}),
        ...(sanitizeText(pairing.device.platform, 32)
          ? { devicePlatform: sanitizeText(pairing.device.platform, 32) }
          : {}),
        ...(sanitizeText(pairing.device.model, MAX_LABEL_CHARS)
          ? { deviceModel: sanitizeText(pairing.device.model, MAX_LABEL_CHARS) }
          : {}),
        knownDevice: pairing.device.known === true,
      }
    case 'added':
      return {
        action: 'remotePair',
        hostId,
        generation,
        codeId: null,
        phase: 'added',
        addedDeviceId: pairing.device.id,
        addedDeviceName: sanitizeText(pairing.device.name, MAX_LABEL_CHARS) ?? pairing.device.id,
      }
    case 'void':
      return {
        action: 'remotePair',
        hostId,
        generation,
        codeId: null,
        phase: 'void',
        reason: pairing.reason,
      }
  }
}

export class RemoteHostAdminController {
  private readonly hostInfoCache = new Map<string, { generation: number; info: HostInfo }>()
  private readonly watchedDeviceHosts = new Set<string>()
  private activePair: ActivePairTracking | null = null
  private activeShort: ActiveShortCode | null = null
  private mintingShort: AbortController | null = null
  private readonly revocations = new Set<Promise<void>>()
  private readonly now: () => number

  constructor(
    private readonly hub: RemoteHub,
    private readonly emitEvent: (payload: unknown) => void,
    private readonly options: RemoteHostAdminOptions = {},
  ) {
    this.now = options.now ?? Date.now
  }

  private isCloudEnabled(): boolean {
    return this.options.cloud ? this.options.cloud() : false
  }

  private hasShortCodes(): boolean {
    return typeof this.options.shortCodes === 'function'
  }

  private clearShortCode(): void {
    this.mintingShort?.abort()
    this.mintingShort = null
    const short = this.activeShort
    this.activeShort = null
    if (short && this.isCloudEnabled()) {
      const task = short
        .revoke()
        .catch(() => {})
        .finally(() => {
          this.revocations.delete(task)
        })
      this.revocations.add(task)
    }
  }

  private async readBrowserContext(hostId: string): Promise<RemoteBrowserContext> {
    const empty: RemoteBrowserContext = { ownAddresses: [], ownRelays: [], directWeb: false }
    const [statusResult, settingsResult] = await Promise.allSettled([
      typeof this.hub.readRemoteStatus === 'function'
        ? this.hub.readRemoteStatus(hostId).then((r) => r.status)
        : this.requestAdmin<RemoteStatus>(hostId, 'remote.status', undefined).then((r) => r.result),
      this.requestAdmin<HostSettingsPart>(hostId, 'settings.get', undefined).then((r) => r.result),
    ])
    const status = statusResult.status === 'fulfilled' ? statusResult.value : null
    const settings = settingsResult.status === 'fulfilled' ? settingsResult.value : null
    const ownRelays: OwnRelayLinkSource[] = []
    const relay = status?.relay
    if (relay?.ownRelays && relay.ownRelays.length > 0) {
      for (const entry of relay.ownRelays) {
        if (entry.enabled !== false && typeof entry.url === 'string') {
          ownRelays.push({ url: entry.url, web: entry.web === true, name: entry.name ?? null })
        }
      }
    } else if (relay?.own && typeof relay.own.url === 'string') {
      ownRelays.push({
        url: relay.own.url,
        web: relay.own.web === true,
        name: relay.own.name ?? null,
      })
    }
    const directSettings = settings?.remote?.direct
    const ownAddresses = Array.isArray(directSettings?.addresses) ? directSettings.addresses : []
    const directWeb =
      directSettings?.web === true &&
      directSettings?.enabled !== false &&
      status?.direct?.state === 'listening'
    return {
      ...empty,
      ownAddresses,
      ownRelays,
      directWeb,
    }
  }

  private onlinePort(hostId: string): { generation: number; port: RawPortRequester } {
    const bound = this.hub.workspacePort(hostId)
    return {
      generation: bound.generation,
      port: bound.port as unknown as RawPortRequester,
    }
  }

  private async requestAdmin<T>(
    hostId: string,
    method: AllowedRemoteAdminMethod,
    params: unknown,
  ): Promise<{ generation: number; result: T }> {
    const { generation, port } = this.onlinePort(hostId)
    const result = (await port.request(method, params)) as T
    const currentGen = this.currentGeneration(hostId)
    if (currentGen !== generation) {
      throw new PreviewError('session_closed')
    }
    return { generation, result }
  }

  private currentGeneration(hostId: string): number | null {
    try {
      return this.hub.workspacePort(hostId).generation
    } catch {
      return null
    }
  }

  private selfDeviceId(): string | null {
    return typeof this.hub.deviceId === 'function' ? this.hub.deviceId() : null
  }

  private async readHostInfo(
    hostId: string,
  ): Promise<{ generation: number; info: HostInfo | null }> {
    const { generation } = this.onlinePort(hostId)
    const cached = this.hostInfoCache.get(hostId)
    if (cached && cached.generation === generation) {
      return { generation, info: cached.info }
    }
    try {
      const info =
        typeof this.hub.updatesPort === 'function'
          ? await this.hub.updatesPort(hostId).info()
          : (await this.requestAdmin<HostInfo>(hostId, 'host.info', undefined)).result
      if (this.currentGeneration(hostId) !== generation) {
        throw new PreviewError('session_closed')
      }
      if (info && typeof info === 'object') {
        this.hostInfoCache.set(hostId, { generation, info })
        return { generation, info }
      }
    } catch (error) {
      if (error instanceof PreviewError && error.code === 'session_closed') throw error
      // Older hosts may not answer host.info; treat remotePair as unavailable.
    }
    return { generation, info: null }
  }

  async readDevices(hostId: string): Promise<WireRemoteDevicesSnapshot> {
    const [{ generation, info }, statusReply] = await Promise.all([
      this.readHostInfo(hostId),
      typeof this.hub.readRemoteStatus === 'function'
        ? this.hub.readRemoteStatus(hostId)
        : this.requestAdmin<RemoteStatus>(hostId, 'remote.status', undefined).then((reply) => ({
            generation: reply.generation,
            status: reply.result,
          })),
    ])
    if (statusReply.generation !== generation || this.currentGeneration(hostId) !== generation) {
      throw new PreviewError('session_closed')
    }
    this.watchedDeviceHosts.add(hostId)
    return projectRemoteDevices(hostId, generation, statusReply.status, info, this.selfDeviceId())
  }

  async readDeviceActivity(
    hostId: string,
    deviceId: string,
  ): Promise<WireRemoteDeviceActivityReply> {
    if (!isValidDeviceId(deviceId)) throw new PreviewError('invalid_request')
    const { generation, result } = await this.requestAdmin<unknown>(hostId, 'remote.activity', {
      id: deviceId,
    })
    const events: WireRemoteDeviceActivityItem[] = []
    if (Array.isArray(result)) {
      for (const raw of result.slice(0, MAX_ACTIVITY)) {
        if (!isRecord(raw)) continue
        const at = sanitizeTimestamp(raw.at)
        const kind = sanitizeText(raw.kind, 48)
        if (at === undefined || !kind) continue
        const via = sanitizeText(raw.via, MAX_VIA_CHARS)
        events.push({ at, kind, ...(via ? { via } : {}) })
      }
    }
    return {
      action: 'remoteDeviceActivity',
      hostId,
      deviceId,
      generation,
      events,
    }
  }

  async renameDevice(
    hostId: string,
    deviceId: string,
    name: string,
  ): Promise<WireRemoteDevicesSnapshot> {
    if (!isValidDeviceId(deviceId) || !isDeviceName(name)) {
      throw new PreviewError('invalid_request')
    }
    const { result } = await this.requestAdmin<string | null>(hostId, 'remote.renameDevice', {
      id: deviceId,
      name,
    })
    if (result === 'not_renamed') {
      throw new PreviewError('conflict')
    }
    return await this.readDevices(hostId)
  }

  async removeSelfDevice(
    hostId: string,
    deviceId: string,
    confirmed: boolean,
  ): Promise<{ action: 'remoteRemoveDevice'; hostId: string; deviceId: string; removed: boolean }> {
    if (!isValidDeviceId(deviceId) || confirmed !== true) {
      throw new PreviewError('invalid_request')
    }
    const selfId = this.selfDeviceId()
    if (!selfId || deviceId !== selfId) {
      throw new PreviewError('operation_restricted')
    }
    const { result } = await this.requestAdmin<string | null>(hostId, 'remote.removeDevice', {
      id: deviceId,
    })
    if (result === 'not_removed') {
      throw new PreviewError('conflict')
    }
    this.watchedDeviceHosts.delete(hostId)
    return { action: 'remoteRemoveDevice', hostId, deviceId, removed: true }
  }

  async startPair(hostId: string): Promise<WireRemotePairSession> {
    const { generation, info } = await this.readHostInfo(hostId)
    if (info?.remotePair !== true) {
      throw new PreviewError('operation_restricted')
    }
    await this.closeActivePairBestEffort()
    const browserContext = await this.readBrowserContext(hostId)
    if (this.currentGeneration(hostId) !== generation) {
      throw new PreviewError('session_closed')
    }

    const tracking: ActivePairTracking = {
      hostId,
      generation,
      codeId: null,
      browserContext,
      session: {
        action: 'remotePair',
        hostId,
        generation,
        codeId: null,
        phase: 'loading',
        canShortCode: this.isCloudEnabled() && this.hasShortCodes(),
      },
      early: new Map(),
    }
    this.activePair = tracking

    try {
      const { generation: replyGen, result } = await this.requestAdmin<number | null>(
        hostId,
        'remote.pair',
        undefined,
      )
      if (this.activePair !== tracking || replyGen !== generation) {
        if (typeof result === 'number' && Number.isSafeInteger(result)) {
          void this.requestAdmin(hostId, 'remote.closePairing', { codeId: result }).catch(() => {})
        }
        throw new PreviewError('session_closed')
      }
      if (result === null) {
        tracking.session = {
          action: 'remotePair',
          hostId,
          generation,
          codeId: null,
          phase: 'void',
          reason: 'stopped',
        }
        return { ...tracking.session }
      }
      if (typeof result !== 'number' || !Number.isSafeInteger(result)) {
        throw new PreviewError('request_failed')
      }
      tracking.codeId = result
      tracking.session = { ...tracking.session, codeId: result }
      const earlyState = tracking.early.get(result)
      tracking.early.clear()
      if (earlyState) {
        tracking.session = projectPairingState(
          hostId,
          generation,
          result,
          earlyState,
          tracking.browserContext,
          this.isCloudEnabled(),
          this.hasShortCodes(),
        )
      }
      return { ...tracking.session }
    } catch (error) {
      if (this.activePair === tracking) {
        const code = toSafeErrorCode(error, 'request_failed')
        tracking.session = {
          action: 'remotePair',
          hostId,
          generation,
          codeId: null,
          phase: 'failed',
          reason: code,
        }
      }
      throw error instanceof PreviewError
        ? error
        : new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async answerPair(
    hostId: string,
    codeId: number,
    add: boolean,
    name: string,
    attempt?: string,
  ): Promise<WireRemotePairSession> {
    if (!Number.isSafeInteger(codeId) || codeId < 1 || typeof add !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (add && !isDeviceName(name)) {
      throw new PreviewError('invalid_request')
    }
    const tracking = this.activePair
    if (!tracking || tracking.hostId !== hostId || tracking.codeId !== codeId) {
      throw new PreviewError('conflict')
    }
    if (tracking.session.phase !== 'confirm' || tracking.session.attempt !== attempt) {
      throw new PreviewError('conflict')
    }
    await this.requestAdmin(hostId, 'remote.answerPairing', {
      codeId,
      ...(attempt && { attempt }),
      add,
      name: add ? name : '',
    })
    return { ...tracking.session }
  }

  async createShortCode(hostId: string, codeId: number): Promise<WireRemotePairShortCodeReply> {
    if (!Number.isSafeInteger(codeId) || codeId < 1) {
      throw new PreviewError('invalid_request')
    }
    if (!this.isCloudEnabled() || !this.options.shortCodes) {
      throw new PreviewError('operation_restricted')
    }
    const tracking = this.activePair
    if (
      !tracking ||
      tracking.hostId !== hostId ||
      tracking.codeId !== codeId ||
      tracking.session.phase !== 'waiting' ||
      !tracking.session.link ||
      tracking.session.expiresAt === undefined ||
      tracking.session.expiresAt <= this.now()
    ) {
      throw new PreviewError('conflict')
    }
    const link = tracking.session.link
    const linkExpiresAt = tracking.session.expiresAt
    if (
      this.activeShort &&
      this.activeShort.codeId === codeId &&
      this.activeShort.link === link &&
      this.activeShort.expiresAt > this.now()
    ) {
      return {
        action: 'remotePairShortCode',
        hostId,
        codeId,
        code: this.activeShort.code,
        expiresAt: this.activeShort.expiresAt,
      }
    }
    if (this.mintingShort) throw new PreviewError('conflict')
    const account = this.options.shortCodes()
    const controller = new AbortController()
    this.mintingShort = controller
    try {
      const result = await account.issuePairingCode(link, linkExpiresAt, controller.signal)
      if (!result) throw new PreviewError('request_failed')
      const expiresAt = Math.min(result.expiresAt, linkExpiresAt)
      if (
        controller.signal.aborted ||
        this.activePair !== tracking ||
        tracking.codeId !== codeId ||
        tracking.session.phase !== 'waiting' ||
        tracking.session.link !== link ||
        !this.isCloudEnabled() ||
        !Number.isSafeInteger(expiresAt) ||
        expiresAt <= this.now()
      ) {
        if (this.isCloudEnabled()) {
          void account.revokePairingCode(result.code).catch(() => {})
        }
        throw new PreviewError('conflict')
      }
      this.activeShort = {
        codeId,
        link,
        code: result.code,
        expiresAt,
        revoke: () => account.revokePairingCode(result.code),
      }
      return {
        action: 'remotePairShortCode',
        hostId,
        codeId,
        code: result.code,
        expiresAt,
      }
    } catch (error) {
      throw error instanceof PreviewError
        ? error
        : new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      if (this.mintingShort === controller) this.mintingShort = null
    }
  }

  async closePair(hostId: string, codeId?: number): Promise<WireRemotePairSession> {
    const tracking = this.activePair
    if (!tracking || tracking.hostId !== hostId) {
      return {
        action: 'remotePair',
        hostId,
        generation: this.currentGeneration(hostId) ?? 0,
        codeId: null,
        phase: 'void',
        reason: 'closed',
      }
    }
    const targetCode = codeId ?? tracking.codeId
    this.activePair = null
    this.clearShortCode()
    if (typeof targetCode === 'number' && Number.isSafeInteger(targetCode)) {
      await this.requestAdmin(hostId, 'remote.closePairing', { codeId: targetCode }).catch(() => {})
    }
    return {
      action: 'remotePair',
      hostId,
      generation: tracking.generation,
      codeId: null,
      phase: 'void',
      reason: 'closed',
    }
  }

  onHostEvent(hostId: string, event: HostEvent): void {
    const raw = event as unknown as Record<string, unknown>
    if (raw.type === 'remote.pairing') {
      const codeId = raw.codeId
      const pairing = raw.pairing
      if (typeof codeId !== 'number' || !Number.isSafeInteger(codeId) || !isPairingState(pairing)) {
        return
      }
      const tracking = this.activePair
      if (!tracking || tracking.hostId !== hostId) return
      if (tracking.codeId === null) {
        tracking.early.set(codeId, pairing)
        return
      }
      if (tracking.codeId !== codeId) return
      if (pairing.state !== 'waiting') {
        this.clearShortCode()
      }
      tracking.session = projectPairingState(
        hostId,
        tracking.generation,
        codeId,
        pairing,
        tracking.browserContext,
        this.isCloudEnabled(),
        this.hasShortCodes(),
      )
      if (tracking.session.phase === 'added' || tracking.session.phase === 'void') {
        tracking.codeId = null
      }
      this.emitEvent({ event: 'remotePair', session: { ...tracking.session } })
      return
    }

    if (
      raw.type === 'remote.status' &&
      this.watchedDeviceHosts.has(hostId) &&
      isRecord(raw.status)
    ) {
      const generation = this.currentGeneration(hostId)
      if (generation === null) return
      const cachedInfo = this.hostInfoCache.get(hostId)
      const info = cachedInfo && cachedInfo.generation === generation ? cachedInfo.info : null
      const snapshot = projectRemoteDevices(
        hostId,
        generation,
        raw.status as unknown as RemoteStatus,
        info,
        this.selfDeviceId(),
      )
      this.emitEvent({ event: 'remoteDevices', snapshot })
    }
  }

  onHostClosed(hostId: string): void {
    this.hostInfoCache.delete(hostId)
    this.watchedDeviceHosts.delete(hostId)
    if (this.activePair?.hostId === hostId) {
      this.clearShortCode()
      const closedSession: WireRemotePairSession = {
        action: 'remotePair',
        hostId,
        generation: this.activePair.generation,
        codeId: null,
        phase: 'void',
        reason: 'stopped',
      }
      this.activePair = null
      this.emitEvent({ event: 'remotePair', session: closedSession })
    }
  }

  async close(): Promise<void> {
    this.clearShortCode()
    await this.closeActivePairBestEffort()
    await Promise.all([...this.revocations])
    this.hostInfoCache.clear()
    this.watchedDeviceHosts.clear()
  }

  private async closeActivePairBestEffort(): Promise<void> {
    this.clearShortCode()
    const tracking = this.activePair
    this.activePair = null
    if (!tracking || tracking.codeId === null) return
    await this.requestAdmin(tracking.hostId, 'remote.closePairing', {
      codeId: tracking.codeId,
    }).catch(() => {})
  }
}
