// Local WSL 2 host discovery, multi-distro adding, and management controller for GPUI --live mode.
// Uses the real host `listWslDistros` and `HostClient` WSL APIs (`addWsl`, `manageWsl`, `closePairing`)
// with bounded validation, secret redaction, and per-distro progress tracking.
import {
  hostDisplayName,
  isWslStartupMode,
  MAX_WSL_DISTRO,
  parseHostPairingState,
  type HostPairingFailure,
  type HostPairingState,
  type KnownHost,
  type WslDistro,
  type WslDistros,
  type WslManageAction,
  type WslManageFailure,
  type WslManageResult,
  type WslRoute,
  type WslStartupMode,
  type WslStep,
} from '@shared/remote/hosts'
import { listWslDistros, type ListWslDistrosOptions } from '../../../src/host-services/wsl-distros'
import { PreviewError, toSafeErrorCode } from './protocol'

const MAX_DISTROS = 100
const MAX_LABEL_CHARS = 128
const MAX_VERSION_CHARS = 64
const MAX_DETAIL_CHARS = 512
const MAX_ACTIVE_WSL_ADDS = 3
const SENSITIVE_MARKER_RE = /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i

export interface WireWslRoute {
  distro: string
  startup: WslStartupMode
  managedRun?: true
}

export interface WireWslDistro {
  name: string
  state: WslDistro['state']
  version: number
  isDefault: boolean
  hostId?: string
}

export type WireWslDistros =
  | { state: 'ok'; distros: WireWslDistro[] }
  | {
      state: 'failed'
      reason: 'unsupported_platform' | 'wsl_missing' | 'failed'
      detail?: string
    }

export interface WireWslAddEntry {
  pairId: number
  distro: string
  startup: WslStartupMode
  phase: 'working' | 'added' | 'failed' | 'cancelled'
  step?: WslStep['step']
  version?: string
  fromVersion?: string
  addedHostId?: string
  addedHostName?: string
  linked?: boolean
  reason?: HostPairingFailure
}

export interface WireWslDistrosReply {
  action: 'wslDistros'
  distros: WireWslDistros
}

export interface WireWslManageReply {
  action: 'wakeWsl' | 'disconnectWsl' | 'setWslStartup' | 'uninstallWsl'
  hostId: string
  ok: boolean
  reason?: WslManageFailure
  detail?: string
}

export interface WslHostClientLike {
  knownHosts?(): KnownHost[]
  addWsl?(pairId: number, distro: string, startup: WslStartupMode, model: string): void
  manageWsl?(id: string, action: WslManageAction): Promise<WslManageResult>
  closePairing?(pairId: number): void
}

export type ListWslDistrosFn = (options?: ListWslDistrosOptions) => Promise<WslDistros>

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

function sanitizeLine(value: unknown, maxChars: number): string | null {
  if (typeof value !== 'string') return null
  const cleaned = value
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .replace(/\s+/g, ' ')
    .trim()
  if (!cleaned || SENSITIVE_MARKER_RE.test(cleaned)) return null
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeDetail(value: unknown): string | undefined {
  if (typeof value !== 'string') return undefined
  const cleaned = value
    .replace(/\r\n/g, '\n')
    .replace(/[\p{Cc}\ud800-\udfff]/gu, (ch) => (ch === '\n' || ch === '\t' ? ch : ' '))
    .trim()
  if (!cleaned || SENSITIVE_MARKER_RE.test(cleaned)) return undefined
  return cleaned.length > MAX_DETAIL_CHARS ? cleaned.slice(0, MAX_DETAIL_CHARS) : cleaned
}

export function parseWslDistroParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.trim().length === 0 ||
    value.length > MAX_WSL_DISTRO ||
    hasControlOrSurrogate(value) ||
    SENSITIVE_MARKER_RE.test(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  return value.trim()
}

export function parseWslStartupParam(value: unknown): WslStartupMode {
  if (!isWslStartupMode(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

export function projectWslRoute(route: WslRoute | undefined): WireWslRoute | undefined {
  if (!route || typeof route !== 'object') return undefined
  const distro = sanitizeLine(route.distro, MAX_WSL_DISTRO)
  if (!distro || !isWslStartupMode(route.startup)) return undefined
  return {
    distro,
    startup: route.startup,
    ...(route.managedRun === true ? { managedRun: true } : {}),
  }
}

export function sanitizeWslDistros(raw: WslDistros): WireWslDistros {
  if (raw.state === 'failed') {
    const detail = sanitizeDetail(raw.detail)
    return {
      state: 'failed',
      reason: raw.reason,
      ...(detail ? { detail } : {}),
    }
  }
  const distros: WireWslDistro[] = []
  for (const entry of raw.distros.slice(0, MAX_DISTROS)) {
    const name = sanitizeLine(entry.name, MAX_WSL_DISTRO)
    if (!name) continue
    const state =
      entry.state === 'running' || entry.state === 'stopped' || entry.state === 'installing'
        ? entry.state
        : 'other'
    const version = Number.isSafeInteger(entry.version) && entry.version >= 1 ? entry.version : 1
    const hostId = sanitizeLine(entry.hostId, MAX_LABEL_CHARS) ?? undefined
    distros.push({
      name,
      state,
      version,
      isDefault: entry.isDefault === true,
      ...(hostId ? { hostId } : {}),
    })
  }
  return { state: 'ok', distros }
}

const KNOWN_WSL_FAILURES: ReadonlySet<string> = new Set([
  'wsl_missing',
  'wsl_uninitialized',
  'wsl_unsupported',
  'wsl_install',
  'wsl_not_running',
  'wsl_failed',
  'other_host',
  'unknown_host',
  'busy',
  'update_foreground',
  'uninstall_foreign',
  'uninstall_running',
  'uninstall_failed',
])

export class HostWslController {
  private readonly listFn: ListWslDistrosFn
  private readonly hostPlatform: NodeJS.Platform
  private readonly adds = new Map<number, WireWslAddEntry>()
  private readonly byDistro = new Map<string, number>()

  constructor(options?: { listWslDistros?: ListWslDistrosFn; platform?: NodeJS.Platform }) {
    this.listFn = options?.listWslDistros ?? listWslDistros
    this.hostPlatform = options?.platform ?? process.platform
  }

  snapshotAdds(): WireWslAddEntry[] {
    return [...this.adds.values()].map((entry) => ({ ...entry }))
  }

  ownsPairId(pairId: number): boolean {
    return this.adds.has(pairId)
  }

  activeCount(): number {
    let count = 0
    for (const entry of this.adds.values()) {
      if (entry.phase === 'working') count += 1
    }
    return count
  }

  async listDistros(known: readonly KnownHost[]): Promise<WireWslDistrosReply> {
    if (this.hostPlatform !== 'win32') {
      return {
        action: 'wslDistros',
        distros: { state: 'failed', reason: 'unsupported_platform' },
      }
    }
    try {
      const result = await this.listFn({
        platform: this.hostPlatform,
        known,
      })
      return {
        action: 'wslDistros',
        distros: sanitizeWslDistros(result),
      }
    } catch (error) {
      return {
        action: 'wslDistros',
        distros: {
          state: 'failed',
          reason: 'failed',
          detail: toSafeErrorCode(error, 'request_failed'),
        },
      }
    }
  }

  startAdd(
    client: WslHostClientLike,
    pairId: number,
    distro: string,
    startup: WslStartupMode,
    model: string,
  ): void {
    if (this.hostPlatform !== 'win32') {
      throw new PreviewError('unsupported_op')
    }
    if (typeof client.addWsl !== 'function') {
      throw new PreviewError('unsupported_op')
    }
    const key = distro.toLowerCase()
    const existingId = this.byDistro.get(key)
    if (existingId !== undefined) {
      const existing = this.adds.get(existingId)
      if (existing?.phase === 'working') {
        throw new PreviewError('session_busy')
      }
      this.adds.delete(existingId)
      this.byDistro.delete(key)
    }
    if (this.activeCount() >= MAX_ACTIVE_WSL_ADDS) {
      throw new PreviewError('session_busy')
    }
    const entry: WireWslAddEntry = {
      pairId,
      distro,
      startup,
      phase: 'working',
      step: 'waking',
    }
    this.adds.set(pairId, entry)
    this.byDistro.set(key, pairId)
    try {
      client.addWsl(pairId, distro, startup, model)
    } catch (error) {
      this.adds.delete(pairId)
      this.byDistro.delete(key)
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  applyPairingEvent(pairId: number, rawState: HostPairingState): boolean {
    const current = this.adds.get(pairId)
    if (!current || current.phase !== 'working') return false
    const state = parseHostPairingState(rawState)
    if (!state) return false

    switch (state.state) {
      case 'wsl': {
        const version =
          state.step === 'installing'
            ? (sanitizeLine(state.version, MAX_VERSION_CHARS) ?? undefined)
            : state.step === 'updating'
              ? (sanitizeLine(state.to, MAX_VERSION_CHARS) ?? undefined)
              : undefined
        const fromVersion =
          state.step === 'updating'
            ? (sanitizeLine(state.from, MAX_VERSION_CHARS) ?? undefined)
            : undefined
        this.adds.set(pairId, {
          ...current,
          phase: 'working',
          step: state.step,
          ...(version ? { version } : {}),
          ...(fromVersion ? { fromVersion } : {}),
        })
        return true
      }
      case 'added': {
        const addedHostId = sanitizeLine(state.host.id, MAX_LABEL_CHARS) ?? undefined
        const addedHostName =
          sanitizeLine(hostDisplayName(state.host), MAX_LABEL_CHARS) ?? addedHostId
        this.adds.set(pairId, {
          ...current,
          phase: 'added',
          ...(addedHostId ? { addedHostId } : {}),
          ...(addedHostName ? { addedHostName } : {}),
          ...(state.updated === true ? { linked: true } : {}),
        })
        return true
      }
      case 'failed': {
        // Never forward raw stderr detail containing potential secrets.
        this.adds.set(pairId, {
          ...current,
          phase: 'failed',
          reason: state.reason,
        })
        return true
      }
      default:
        return false
    }
  }

  cancelAdd(client: WslHostClientLike, pairId: number): boolean {
    const current = this.adds.get(pairId)
    if (!current) return false
    if (current.phase === 'working') {
      try {
        client.closePairing?.(pairId)
      } catch {
        // Best-effort cancellation.
      }
      this.adds.set(pairId, { ...current, phase: 'cancelled' })
      return true
    }
    return false
  }

  dismissAdd(distro?: string): boolean {
    if (distro) {
      const key = distro.toLowerCase()
      const pairId = this.byDistro.get(key)
      if (pairId === undefined) return false
      const entry = this.adds.get(pairId)
      if (!entry || entry.phase === 'working') return false
      this.adds.delete(pairId)
      this.byDistro.delete(key)
      return true
    }
    let changed = false
    for (const [pairId, entry] of [...this.adds.entries()]) {
      if (entry.phase !== 'working') {
        this.adds.delete(pairId)
        this.byDistro.delete(entry.distro.toLowerCase())
        changed = true
      }
    }
    return changed
  }

  async manage(
    client: WslHostClientLike,
    hostId: string,
    action: WireWslManageReply['action'],
    manageAction: WslManageAction,
  ): Promise<WireWslManageReply> {
    if (typeof client.manageWsl !== 'function') {
      throw new PreviewError('unsupported_op')
    }
    const result = await client.manageWsl(hostId, manageAction)
    if (result.ok) {
      return { action, hostId, ok: true }
    }
    const reason: WslManageFailure = KNOWN_WSL_FAILURES.has(result.reason)
      ? result.reason
      : 'wsl_failed'
    const detail = sanitizeDetail(result.detail)
    return {
      action,
      hostId,
      ok: false,
      reason,
      ...(detail ? { detail } : {}),
    }
  }

  close(client: WslHostClientLike | null): void {
    for (const [pairId, entry] of this.adds.entries()) {
      if (entry.phase === 'working') {
        try {
          client?.closePairing?.(pairId)
        } catch {
          // Best-effort cleanup during shutdown.
        }
      }
    }
    this.adds.clear()
    this.byDistro.clear()
  }
}
