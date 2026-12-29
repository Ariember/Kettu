// HostAdmin protocol bridge for GPUI HostingService.
// Answers HostAdminMethod calls from paired devices over RemoteServer using upstream trust
// boundaries: desktop hosts keep `remoteSwitch: true`, `remotePair: false`, and
// `allowWebRemoteAdmin: false` (unless explicitly enabled in isolated tests), while enforcing
// `readOnlyHostKeys`, `splitSettingsPatch`, `webRemoteAdmin`, `ownRelay`, discovery, and pairing
// rules identically to src/host-services/host-admin.ts.
import { isDeepStrictEqual } from 'node:util'
import type { AdminAnswer } from '@shared/host-control'
import type { PortErrorCode } from '@shared/port-rpc'
import type { DeviceActivity } from '@shared/remote/activity'
import {
  DEVICE_ID,
  isDesktopPairingDevice,
  isDiscoveryApprovalDevice,
  isWebAdminDevice,
  normalizeDeviceName,
  type PairedDevice,
} from '@shared/remote/device'
import type { DiscoveryApprover, DiscoveryRequestEvent } from '@shared/remote/discovery'
import {
  assertRemoteSettingsPatchAllowed,
  hostSettingsPart,
  isHostAdminMethod,
  readOnlyHostKeys,
  splitSettingsPatch,
  type HostAdminEvent,
  type HostAdminMethod,
  type HostInfo,
  type HostSettingsPart,
  type JoinedDevice,
  type JoinedVia,
} from '@shared/remote/host-admin'
import {
  type AddOwnRelayInput,
  type OwnRelayCheck,
  type OwnRelayInput,
  type UpdateOwnRelayInput,
} from '@shared/remote/own-relay'
import { isPairingAttempt, type PairingState } from '@shared/remote/pairing'
import { isOwnRelayId, type RelayRoutingMode } from '@shared/remote/relay'
import type { RemoteStatus } from '@shared/remote/status'
import type { SettingsFile, SettingsPatch } from '@shared/settings'
import { parseCleanableCategories } from '@shared/storage-cleanup'
import type { AdminStorage } from '../../../src/host-services/host-admin'
import { t } from '../../../src/host-services/i18n'
import {
  parseAddOwnRelayInput,
  parseOwnRelayInput,
  parseRelayModeInput,
  parseRelayOrderInput,
  parseUpdateOwnRelayInput,
} from '../../../src/host-services/own-relay'
import {
  assertSafeScratchSettingsOnDisk,
  mergeSettings,
  SettingsError,
  validateSettingsPatch,
} from '../../../src/host-services/settings-schema'
import { PreviewError } from './protocol'

class HostingAdminError extends Error {
  constructor(
    readonly code: PortErrorCode,
    message: string,
  ) {
    super(message)
  }
}

const invalid = (message: string): HostingAdminError =>
  new HostingAdminError('invalid_params', message)

function fields(value: unknown): Record<string, unknown> {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) {
    throw invalid('Params must be an object')
  }
  return value as Record<string, unknown>
}

function deviceIdArg(value: unknown): string {
  if (typeof value !== 'string' || !DEVICE_ID.test(value)) throw invalid('Not a device id')
  return value
}

function deviceName(value: unknown): string {
  const name = normalizeDeviceName(value)
  if (!name) throw invalid(t('hostAdmin.deviceNeedsName'))
  return name
}

function pairingCode(value: unknown): number {
  if (!Number.isSafeInteger(value)) throw invalid('A pairing code id must be an integer')
  return value as number
}

export interface HostingAdminRemote {
  status(): RemoteStatus
  device(id: string): PairedDevice | undefined
  pair(onChange: (pairing: PairingState) => void): number | null
  closePairing(codeId: number): void
  answerPairing(codeId: number, add: boolean, name: string, attempt: string): void
  pendingDiscovery(): DiscoveryRequestEvent | null
  answerDiscovery(
    requestId: number,
    add: boolean,
    name: string,
    by: DiscoveryApprover,
  ): Promise<boolean>
  renameDevice(id: string, name: string): Promise<boolean>
  removeDevice(id: string): Promise<boolean>
  activity(id: string): DeviceActivity[]
  retryDirect(): Promise<void> | void
  retryRelay(): Promise<void> | void
  measureRelays(): Promise<void> | void
  useOwnRelay(input: OwnRelayInput): Promise<OwnRelayCheck>
  addOwnRelay(input: AddOwnRelayInput): Promise<OwnRelayCheck>
  updateOwnRelay(input: UpdateOwnRelayInput): Promise<OwnRelayCheck>
  removeOwnRelay(id: string): Promise<void>
  reorderRelays(order: string[]): Promise<void>
  setRelayMode(mode: RelayRoutingMode): Promise<void>
}

export interface HostingAdminDeps {
  dataPath: string
  settings(): SettingsFile
  updateSettings(patch: SettingsPatch): Promise<SettingsFile>
  remote: HostingAdminRemote
  info(): HostInfo
  remoteAlwaysOn?: boolean
  remotePair?: boolean
  allowWebRemoteAdmin?: boolean
  storage?: AdminStorage | null
  send(event: HostAdminEvent, deviceId: string | null, except?: string): void
}

export class HostingAdminBridge {
  private readonly codes = new Map<number, string>()
  private sentSettings: string
  private sentRemote: string | null = null
  private online = new Set<string>()

  constructor(private readonly deps: HostingAdminDeps) {
    this.sentSettings = JSON.stringify(this.part(deps.settings()))
  }

  async answer(deviceId: unknown, method: unknown, params: unknown): Promise<AdminAnswer> {
    try {
      if (typeof deviceId !== 'string' || !DEVICE_ID.test(deviceId)) {
        throw invalid('A call names no device')
      }
      if (typeof method !== 'string' || !isHostAdminMethod(method)) {
        throw new HostingAdminError('unknown_method', `Unknown method "${String(method)}"`)
      }
      return { result: await this.run(deviceId, method, params) }
    } catch (error) {
      if (error instanceof HostingAdminError) {
        return { error: { code: error.code, message: error.message } }
      }
      if (error instanceof SettingsError) {
        return { error: { code: 'invalid_params', message: error.message } }
      }
      if (error instanceof PreviewError) {
        const code: PortErrorCode =
          error.code === 'invalid_request'
            ? 'invalid_params'
            : error.code === 'conflict'
              ? 'conflict'
              : error.code === 'not_found'
                ? 'not_found'
                : error.code === 'operation_restricted'
                  ? 'forbidden'
                  : 'unavailable'
        return { error: { code, message: error.message } }
      }
      return { error: { code: 'internal', message: (error as Error)?.message ?? String(error) } }
    }
  }

  settingsChanged(file: SettingsFile): void {
    for (const [codeId, deviceId] of [...this.codes]) {
      if (this.canPairDevice(deviceId, file)) continue
      this.codes.delete(codeId)
      this.deps.remote.closePairing(codeId)
    }
    const part = this.part(file)
    const sent = JSON.stringify(part)
    if (sent === this.sentSettings) return
    this.sentSettings = sent
    this.deps.send({ type: 'settings.changed', settings: part }, null)
  }

  remoteChanged(status: RemoteStatus): void {
    const onlineSet = new Set(status.online)
    for (const [codeId, deviceId] of [...this.codes]) {
      if (onlineSet.has(deviceId)) continue
      this.codes.delete(codeId)
      this.deps.remote.closePairing(codeId)
    }
    const pending = this.deps.remote.pendingDiscovery()
    if (pending) {
      for (const deviceId of status.online) {
        if (this.online.has(deviceId)) continue
        const device = status.devices.find((entry) => entry.id === deviceId)
        if (isDiscoveryApprovalDevice(device)) {
          this.deps.send({ type: 'remote.discovery', event: pending }, deviceId)
        }
      }
    }
    this.online = onlineSet
    const sent = JSON.stringify(status)
    if (sent === this.sentRemote) return
    this.sentRemote = sent
    this.deps.send({ type: 'remote.changed', status }, null)
  }

  discoveryChanged(event: DiscoveryRequestEvent): void {
    const status = this.deps.remote.status()
    const onlineSet = new Set(status.online)
    for (const device of status.devices) {
      if (!onlineSet.has(device.id)) continue
      if (!isDiscoveryApprovalDevice(device)) continue
      this.deps.send({ type: 'remote.discovery', event }, device.id)
    }
  }

  deviceJoined(device: JoinedDevice, via: JoinedVia): void {
    this.deps.send({ type: 'remote.deviceJoined', device, via }, null, device.id)
  }

  closeAllPairing(): void {
    for (const codeId of [...this.codes.keys()]) {
      this.codes.delete(codeId)
      this.deps.remote.closePairing(codeId)
    }
  }

  private part(file: SettingsFile): HostSettingsPart {
    const part = hostSettingsPart(file)
    return {
      ...part,
      remote: {
        ...part.remote,
        webRemoteAdmin: this.isWebRemoteAdminEnabled(file),
      },
    }
  }

  private deviceOf(deviceId: string): PairedDevice | undefined {
    return this.deps.remote.device(deviceId)
  }

  private deviceNamed(deviceId: string): string {
    return this.deviceOf(deviceId)?.name ?? deviceId.slice(0, 8)
  }

  private isWebRemoteAdminEnabled(file: SettingsFile = this.deps.settings()): boolean {
    return this.deps.allowWebRemoteAdmin === true && file.remote.webRemoteAdmin === true
  }

  private canWebAdminDevice(deviceId: string, file?: SettingsFile): boolean {
    return this.isWebRemoteAdminEnabled(file) && isWebAdminDevice(this.deviceOf(deviceId))
  }

  private canApproveDiscovery(deviceId: string): boolean {
    return isDiscoveryApprovalDevice(this.deviceOf(deviceId))
  }

  private canPairDevice(deviceId: string, file?: SettingsFile): boolean {
    if (this.deps.remotePair !== true) return false
    const device = this.deviceOf(deviceId)
    return (
      isDesktopPairingDevice(device) ||
      (this.isWebRemoteAdminEnabled(file) && isWebAdminDevice(device))
    )
  }

  private ownCode(deviceId: string, value: unknown): number | null {
    const codeId = pairingCode(value)
    return this.codes.get(codeId) === deviceId ? codeId : null
  }

  private remoteStatusFor(deviceId: string): RemoteStatus {
    const status = this.deps.remote.status()
    const known = this.deviceOf(deviceId)
    if (!known) return status
    const hasDevice = status.devices.some((entry) => entry.id === deviceId)
    return hasDevice ? status : { ...status, devices: [...status.devices, known] }
  }

  private async run(deviceId: string, method: HostAdminMethod, params: unknown): Promise<unknown> {
    const { remote } = this.deps
    switch (method) {
      case 'host.info':
        return {
          ...this.deps.info(),
          webRemoteAdmin: this.isWebRemoteAdminEnabled(),
          storage: Boolean(this.deps.storage),
        }
      case 'settings.get':
        return this.part(this.deps.settings())
      case 'settings.update': {
        const update = fields(params)
        const record = fields(update.patch)
        const webRemoteAdmin = this.canWebAdminDevice(deviceId)
        const readOnly = readOnlyHostKeys(record, { webRemoteAdmin })
        if (readOnly.length > 0) {
          throw invalid(`Only the host itself can change these settings: ${readOnly.join(', ')}`)
        }
        const { client } = splitSettingsPatch(record as SettingsPatch, { webRemoteAdmin })
        if (client) {
          const keys = Object.keys(client).join(', ')
          throw invalid(`A device keeps these settings itself, not the host: ${keys}`)
        }
        if (this.deps.remoteAlwaysOn && (record as SettingsPatch).remote?.enabled === false) {
          throw invalid(t('hostAdmin.remoteAlwaysOn'))
        }
        const current = this.deps.settings()
        assertRemoteSettingsPatchAllowed(current, record)
        const validated = validateSettingsPatch(record)
        const merged = mergeSettings(current, validated)
        await assertSafeScratchSettingsOnDisk(merged, validated, {
          userDataPath: this.deps.dataPath,
        })
        if (Object.hasOwn(update, 'expectedComputerApps')) {
          const expected = update.expectedComputerApps
          if (
            !Array.isArray(expected) ||
            !isDeepStrictEqual(current.computerUse.allowedApps, expected)
          ) {
            throw new HostingAdminError('conflict', 'Allowed apps changed on host')
          }
        }
        const next = await this.deps.updateSettings(validated)
        this.settingsChanged(next)
        return this.part(next)
      }
      case 'remote.status':
        return this.remoteStatusFor(deviceId)
      case 'remote.pair': {
        if (!this.canPairDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.pairHostOnly'))
        }
        let codeId: number | null = null
        const early: PairingState[] = []
        const forward = (id: number, pairing: PairingState): void => {
          if (pairing.state === 'added' || pairing.state === 'void') this.codes.delete(id)
          this.deps.send({ type: 'remote.pairing', event: { codeId: id, pairing } }, deviceId)
        }
        codeId = remote.pair((pairing) => {
          if (codeId === null) {
            early.push(pairing)
            return
          }
          forward(codeId, pairing)
        })
        if (codeId !== null) {
          this.codes.set(codeId, deviceId)
          for (const pairing of early) forward(codeId, pairing)
        }
        return codeId
      }
      case 'remote.closePairing': {
        if (!this.canPairDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.pairHostOnly'))
        }
        const owned = this.ownCode(deviceId, fields(params).codeId)
        if (owned !== null) {
          this.codes.delete(owned)
          remote.closePairing(owned)
        }
        return null
      }
      case 'remote.answerPairing': {
        if (!this.canPairDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.pairHostOnly'))
        }
        const { codeId, add, name, attempt } = fields(params)
        if (!isPairingAttempt(attempt))
          throw invalid('"attempt" must be a valid pairing attempt id')
        if (typeof add !== 'boolean') throw invalid('"add" must be a boolean')
        const owned = this.ownCode(deviceId, codeId)
        if (owned !== null) remote.answerPairing(owned, add, add ? deviceName(name) : '', attempt)
        return null
      }
      case 'remote.pendingDiscovery':
        return this.canApproveDiscovery(deviceId) ? remote.pendingDiscovery() : null
      case 'remote.answerDiscovery': {
        if (!this.canApproveDiscovery(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.discoveryHostOnly'))
        }
        const { requestId, add, name } = fields(params)
        if (typeof add !== 'boolean') throw invalid('"add" must be a boolean')
        const counted = await remote.answerDiscovery(
          pairingCode(requestId),
          add,
          add ? deviceName(name) : '',
          { id: deviceId, name: this.deviceNamed(deviceId) },
        )
        return counted ? null : 'gone'
      }
      case 'remote.renameDevice': {
        const { id, name } = fields(params)
        return (await remote.renameDevice(deviceIdArg(id), deviceName(name))) ? null : 'not_renamed'
      }
      case 'remote.removeDevice': {
        const targetId = deviceIdArg(fields(params).id)
        if (targetId !== deviceId) {
          throw new HostingAdminError('forbidden', t('hostAdmin.removeOtherDeviceHostOnly'))
        }
        return (await remote.removeDevice(targetId)) ? null : 'not_removed'
      }
      case 'remote.disconnectDevice':
        throw new HostingAdminError('forbidden', t('hostAdmin.disconnectHostOnly'))
      case 'remote.reset':
        throw new HostingAdminError('forbidden', t('hostAdmin.resetHostOnly'))
      case 'remote.activity':
        return remote.activity(deviceIdArg(fields(params).id))
      case 'remote.retryDirect':
        await remote.retryDirect()
        return null
      case 'remote.retryRelay':
        await remote.retryRelay()
        return null
      case 'remote.measureRelays':
        await remote.measureRelays()
        return null
      case 'remote.useOwnRelay': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const input = parseOwnRelayInput(params)
        if (!input) {
          throw invalid('Own relay input must specify a relay URL and optional key or pin')
        }
        return await remote.useOwnRelay(input)
      }
      case 'remote.addOwnRelay': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const input = parseAddOwnRelayInput(params)
        if (!input) {
          throw invalid('Add own relay input must specify a relay URL and valid key/pin/name')
        }
        return await remote.addOwnRelay(input)
      }
      case 'remote.updateOwnRelay': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const input = parseUpdateOwnRelayInput(params)
        if (!input) {
          throw invalid('Update own relay input must specify a valid own relay id and fields')
        }
        return await remote.updateOwnRelay(input)
      }
      case 'remote.removeOwnRelay': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const id = fields(params).id
        if (!isOwnRelayId(id)) throw invalid('"id" must be a valid own relay identifier')
        await remote.removeOwnRelay(id)
        return null
      }
      case 'remote.reorderRelays': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const order = parseRelayOrderInput(fields(params).order)
        if (!order) throw invalid('"order" must be an array of relay slot identifiers')
        await remote.reorderRelays(order)
        return null
      }
      case 'remote.setRelayMode': {
        if (!this.canWebAdminDevice(deviceId)) {
          throw new HostingAdminError('forbidden', t('hostAdmin.ownRelayHostOnly'))
        }
        const mode = parseRelayModeInput(fields(params).mode)
        if (!mode) throw invalid('"mode" must be "priority" or "auto"')
        await remote.setRelayMode(mode)
        return null
      }
      case 'storage.scan': {
        if (!this.deps.storage) {
          throw new HostingAdminError('unavailable', t('hostAdmin.noStorage'))
        }
        return this.deps.storage.scan()
      }
      case 'storage.clean': {
        if (!this.deps.storage) {
          throw new HostingAdminError('unavailable', t('hostAdmin.noStorage'))
        }
        const categories = parseCleanableCategories(fields(params).categories)
        if (!categories) {
          throw invalid('categories must be a non-empty list of cleanable storage categories')
        }
        return this.deps.storage.clean(categories)
      }
      default:
        throw new HostingAdminError('unavailable', `Admin method "${method}" is unavailable`)
    }
  }
}
