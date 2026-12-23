// Live protocol-bridge service for GPUI `--live` mode (`service = "providerBridge"`).
// Aligns with upstream `protocolBridge.ensure` + `protocolBridge.changed` (no extra confirmation
// dialog) while remaining wire-compatible with both host RPC and optional local LiveNative backend.
import type { HostEvent } from '@shared/agent-host'
import type { ProtocolBridgeFailureCode, ProtocolBridgeStatus } from '@shared/protocol-bridge'
import { PROTOCOL_BRIDGE_VERSION } from '../../../src/host-services/native-plugins/protocol-bridge'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

export type WireProviderBridgeState = 'idle' | 'installing' | 'ready' | 'failed'

export type WireProviderBridgeReason =
  | 'unsupported'
  | 'not_installed'
  | 'offline'
  | 'version_mismatch'
  | 'signature_invalid'
  | 'verification_failed'
  | 'install_failed'
  | 'download_failed'

export interface WireProviderBridgeSnapshot {
  revision: number
  supported: boolean
  installed: boolean
  version: string
  state: WireProviderBridgeState
  progress?: number
  reason?: WireProviderBridgeReason
}

export interface LocalProviderBridgeBackend {
  providerBridgeStatus(): Promise<WireProviderBridgeSnapshot>
  installProviderBridge(revision: number): Promise<WireProviderBridgeSnapshot>
  ensureProviderBridge?(): Promise<WireProviderBridgeSnapshot>
  ensureProtocolBridge?(onProgress?: (percent: number) => void): Promise<string>
  cancelProviderBridgeInstall(): Promise<WireProviderBridgeSnapshot>
  subscribeProviderBridge(listener: (snapshot: WireProviderBridgeSnapshot) => void): () => void
}

const STATUS_KEYS = new Set(['action'])
const ENSURE_KEYS = new Set(['action'])
const INSTALL_KEYS = new Set(['action', 'confirmed', 'revision'])
const CANCEL_KEYS = new Set(['action'])

type ParsedRequest =
  | { action: 'status' }
  | { action: 'ensure' }
  | { action: 'install'; revision?: number }
  | { action: 'cancel' }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'ensure':
      checkAllowedKeys(data, ENSURE_KEYS)
      return { action: 'ensure' }
    case 'install': {
      checkAllowedKeys(data, INSTALL_KEYS)
      if (
        Object.hasOwn(data, 'confirmed') &&
        data.confirmed !== undefined &&
        data.confirmed !== true
      ) {
        throw new PreviewError('invalid_request')
      }
      let revision: number | undefined
      if (Object.hasOwn(data, 'revision') && data.revision !== undefined) {
        if (
          typeof data.revision !== 'number' ||
          !Number.isSafeInteger(data.revision) ||
          data.revision < 1
        ) {
          throw new PreviewError('invalid_request')
        }
        revision = data.revision
      }
      return revision !== undefined ? { action: 'install', revision } : { action: 'install' }
    }
    case 'cancel':
      checkAllowedKeys(data, CANCEL_KEYS)
      return { action: 'cancel' }
    default:
      throw new PreviewError('invalid_request')
  }
}

function mapFailureCode(code: ProtocolBridgeFailureCode): WireProviderBridgeReason {
  switch (code) {
    case 'network':
      return 'download_failed'
    case 'not_found':
      return 'not_installed'
    case 'invalid':
      return 'verification_failed'
    default:
      return 'install_failed'
  }
}

function projectHostStatus(
  status: ProtocolBridgeStatus,
  version: string,
): Omit<WireProviderBridgeSnapshot, 'revision'> {
  switch (status.state) {
    case 'idle':
      return {
        supported: true,
        installed: false,
        version,
        state: 'idle',
      }
    case 'downloading': {
      const clamped = Number.isFinite(status.percent)
        ? Math.max(0, Math.min(1, Math.round(status.percent) / 100))
        : 0
      return {
        supported: true,
        installed: false,
        version,
        state: 'installing',
        progress: clamped,
      }
    }
    case 'ready':
      return {
        supported: true,
        installed: true,
        version,
        state: 'ready',
      }
    case 'failed':
      return {
        supported: true,
        installed: false,
        version,
        state: 'failed',
        reason: mapFailureCode(status.code),
      }
  }
}

function isProtocolBridgeStatus(value: unknown): value is ProtocolBridgeStatus {
  if (!isRecord(value) || typeof value.state !== 'string') return false
  switch (value.state) {
    case 'idle':
    case 'ready':
      return true
    case 'downloading':
      return typeof value.percent === 'number'
    case 'failed':
      return typeof value.code === 'string' && typeof value.message === 'string'
    default:
      return false
  }
}

export class LiveProviderBridgeService {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private revision = 0
  private lastHostStatus: ProtocolBridgeStatus = { state: 'idle' }
  private inFlightEnsure: Promise<WireProviderBridgeSnapshot> | null = null
  private readonly unsubscribe: (() => void) | null
  private readonly version: string

  constructor(
    private readonly ctx: ServiceContext,
    private readonly native?: LocalProviderBridgeBackend,
    options?: { version?: string },
  ) {
    this.version = options?.version ?? PROTOCOL_BRIDGE_VERSION
    this.unsubscribe = native
      ? native.subscribeProviderBridge((snapshot) => {
          if (!this.closed) {
            this.revision = Math.max(this.revision, snapshot.revision)
            this.ctx.emit(0, snapshot)
          }
        })
      : null
  }

  private commitHostStatus(status: ProtocolBridgeStatus): WireProviderBridgeSnapshot {
    this.lastHostStatus = status
    return {
      revision: ++this.revision,
      ...projectHostStatus(status, this.version),
    }
  }

  private async ensureViaHost(): Promise<WireProviderBridgeSnapshot> {
    if (this.inFlightEnsure) return this.inFlightEnsure
    const work = (async () => {
      let raw: unknown
      try {
        raw = await this.ctx.port.request('protocolBridge.ensure', undefined)
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
      if (!isProtocolBridgeStatus(raw)) {
        throw new PreviewError('request_failed')
      }
      return this.commitHostStatus(raw)
    })().finally(() => {
      if (this.inFlightEnsure === work) this.inFlightEnsure = null
    })
    this.inFlightEnsure = work
    return work
  }

  private async installViaNative(requestedRevision?: number): Promise<WireProviderBridgeSnapshot> {
    const native = this.native!
    if (requestedRevision !== undefined) {
      return native.installProviderBridge(requestedRevision)
    }
    if (typeof native.ensureProviderBridge === 'function') {
      return native.ensureProviderBridge()
    }
    if (typeof native.ensureProtocolBridge === 'function') {
      try {
        await native.ensureProtocolBridge()
      } catch {
        // Error state and safe reason are captured in native's bridge snapshot.
      }
      return native.providerBridgeStatus()
    }
    const current = await native.providerBridgeStatus()
    if (current.installed && current.state === 'ready') return current
    return native.installProviderBridge(current.revision)
  }

  receive(event: HostEvent): void {
    if (this.closed || this.native) return
    if (event.type !== 'protocolBridge.changed') return
    if (!isProtocolBridgeStatus(event.status)) return
    this.ctx.emit(0, this.commitHostStatus(event.status))
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseRequest(data)
    try {
      switch (request.action) {
        case 'status':
          return this.native
            ? await this.native.providerBridgeStatus()
            : this.commitHostStatus(this.lastHostStatus)
        case 'ensure':
          return this.native ? await this.installViaNative() : await this.ensureViaHost()
        case 'install':
          return this.native
            ? await this.installViaNative(request.revision)
            : await this.ensureViaHost()
        case 'cancel':
          return this.native
            ? await this.native.cancelProviderBridgeInstall()
            : this.commitHostStatus(this.lastHostStatus)
      }
    } catch (error) {
      if (error instanceof PreviewError) throw error
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.unsubscribe?.()
    if (this.native) {
      try {
        await this.native.cancelProviderBridgeInstall()
      } catch {
        // Local backend may already be closed during outer shutdown.
      }
    }
  }
}
