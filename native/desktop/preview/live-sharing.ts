// Live local desktop sharing service (`service = "sharing"`) for GPUI `--live` mode.
// Preserves session-only sharing, explicit revision-bound confirmation for install/start,
// immediate confirmation-free stop, and immediate confirmation-free `disconnectAll` to
// disconnect connected remote viewers without turning off local desktop sharing.
import type { WireSharingSnapshot } from './live-native'
import type { Service, ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const STATUS_KEYS = new Set(['action'])
const INSTALL_KEYS = new Set(['action', 'confirmed', 'revision'])
const START_KEYS = new Set(['action', 'confirmed', 'revision'])
const STOP_KEYS = new Set(['action'])
const DISCONNECT_ALL_KEYS = new Set(['action'])

export type ParsedSharingRequest =
  | { action: 'status' }
  | { action: 'install'; revision: number }
  | { action: 'start'; revision: number }
  | { action: 'stop' }
  | { action: 'disconnectAll' }

export interface SharingNativeBackend {
  subscribe(listener: (snapshot: WireSharingSnapshot) => void): () => void
  status(): Promise<WireSharingSnapshot>
  install(revision: number): Promise<WireSharingSnapshot>
  start(revision: number): Promise<WireSharingSnapshot>
  stop(): Promise<WireSharingSnapshot>
  disconnectAllViewers?: () => Promise<WireSharingSnapshot>
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function checkAllowedKeys(data: Record<string, unknown>, allowed: ReadonlySet<string>): void {
  for (const key of Object.keys(data)) {
    if (!allowed.has(key)) throw new PreviewError('unexpected_field')
  }
}

function requirePositiveInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function parseSharingRequest(data: unknown): ParsedSharingRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'status':
      checkAllowedKeys(data, STATUS_KEYS)
      return { action: 'status' }
    case 'install':
      checkAllowedKeys(data, INSTALL_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'install', revision: requirePositiveInt(data.revision) }
    case 'start':
      checkAllowedKeys(data, START_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      return { action: 'start', revision: requirePositiveInt(data.revision) }
    case 'stop':
      checkAllowedKeys(data, STOP_KEYS)
      return { action: 'stop' }
    case 'disconnectAll':
      checkAllowedKeys(data, DISCONNECT_ALL_KEYS)
      return { action: 'disconnectAll' }
    default:
      throw new PreviewError('invalid_request')
  }
}

export class LiveSharingService implements Service {
  private closed = false
  private closingPromise: Promise<void> | null = null
  private readonly unsubscribe: () => void

  constructor(
    private readonly ctx: ServiceContext,
    private readonly native: SharingNativeBackend,
  ) {
    this.unsubscribe = this.native.subscribe((snapshot) => {
      if (!this.closed) {
        this.ctx.emit(0, snapshot)
      }
    })
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (id !== 0) throw new PreviewError('invalid_session_id')
    const request = parseSharingRequest(data)
    try {
      switch (request.action) {
        case 'status':
          return await this.native.status()
        case 'install':
          return await this.native.install(request.revision)
        case 'start':
          return await this.native.start(request.revision)
        case 'stop':
          return await this.native.stop()
        case 'disconnectAll':
          if (typeof this.native.disconnectAllViewers !== 'function') {
            throw new PreviewError('unsupported_op')
          }
          return await this.native.disconnectAllViewers()
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  close(): Promise<void> {
    return (this.closingPromise ??= this.closeOnce())
  }

  private async closeOnce(): Promise<void> {
    this.closed = true
    this.unsubscribe()
    try {
      await this.native.stop()
    } catch {
      // Native backend may already be closed during outer shutdown.
    }
  }
}

export { LiveSharingService as SharingService }
