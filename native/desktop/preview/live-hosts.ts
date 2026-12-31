// Live remote hosts management service for GPUI --live mode.
// Lazily starts the shared RemoteHub on explicit user requests and uses
// HostClient's existing APIs with strict schema validation, pairing link
// secrecy, SSH deploy confirmation, snapshot-bound known-ID checks, and safe errors.
import { isDeepStrictEqual } from 'node:util'
import { DEVICE_ID, isDeviceName } from '@shared/remote/device'
import { addressText, isPort, parseDirectAddress } from '@shared/remote/address'
import { groupCodeOf, MAX_GROUP_HOSTS, type PairTranscript } from '@shared/remote/discovery'
import {
  hostDisplayName,
  hostOriginalName,
  isHostOnDemandStandby,
  nextRemoteHostName,
  parseHostPairingState,
  parseSshAddress,
  type ClientRelayNodes,
  type HostPairingFailure,
  type HostPairingState,
  type HostStatus,
  type HostStop,
  type RelayProblem,
  type SshAddress,
  type SshStep,
  type WslPauseReason,
  type WslStartupMode,
} from '@shared/remote/hosts'
import {
  PAIRING_URL,
  isPairingAttempt,
  normalizeShortPairingCode,
  parsePairingLink,
} from '@shared/remote/pairing'
import type { RedeemShortPairingResult } from '@shared/remote/short-pairing'
import {
  handleSshHost,
  projectSshHost,
  type WireSshHostFields,
  type WireSshHostReply,
} from './live-ssh-hosts'
import type { RemoteEvent, RemoteHostRow, RemoteHub, RemoteIdentityStatus } from './live-remote-hub'
import type {
  LiveRemoteRelay,
  WireRelayCandidate,
  WireRelayDiscovery,
  WireRelayDiscoveryReason,
  WireRelayDiscoveryState,
} from './live-remote-relay'
import type { ServiceContext } from './live-services'
import type { HostsDesktopResume } from './live-sidecar'
import { PreviewError, toSafeErrorCode } from './protocol'
import { readHostSettings, type HostSettingsView } from './live-host-settings'
import { HostFiles, type HostFilesView } from './live-host-files'
import {
  hostAddresses,
  hostMode,
  hostRoutes,
  clientRelayNodes,
  type HostRoutes,
  type RelayNodes,
} from './live-host-routes'
import {
  FleetTopologyStatuses,
  isHostExplicitlyDisconnected,
  projectFleetStatus,
  projectHostLink,
  type WireFleetStatus,
  type WireHostLink,
} from './live-hosts-topology'
import { buildHostRelayChain } from '@shared/remote/relay-ui-model'
import { isRegionId } from '@shared/remote/relay-regions'
import type { LiveSettings } from './live-settings'
import { FleetUpdates, type FleetView } from './live-fleet-updates'
import {
  LiveWorkspaceIndex,
  type WorkspaceChangedEvent,
  type WorkspaceItemTarget,
  type WorkspacePageItem,
  type WorkspacePageKind,
  type WorkspacePageResponse,
} from './live-workspace-index'
import {
  HostWslController,
  parseWslDistroParam,
  parseWslStartupParam,
  projectWslRoute,
  type ListWslDistrosFn,
  type WireWslAddEntry,
  type WireWslDistro,
  type WireWslDistros,
  type WireWslDistrosReply,
  type WireWslManageReply,
  type WireWslRoute,
  type WslHostClientLike,
} from './live-host-wsl'
import {
  HostSshController,
  type ListSshConfigFn,
  type SshHostClientLike,
  type WireSshConfigHost,
  type WireSshConfigHosts,
  type WireSshConfigReply,
  type WireSshManageReply,
} from './live-host-ssh'
import {
  RemoteHostAdminController,
  type WireRemoteDeviceActivityItem,
  type WireRemoteDeviceActivityReply,
  type WireRemoteDevicesSnapshot,
  type WireRemotePairBrowser,
  type WireRemotePairSession,
  type WireRemotePairShortCodeReply,
  type WireRemotePairedDevice,
} from './live-host-remote-pair'
import type { AccountService } from './live-account'

export type { HostsDesktopResume }

export type {
  ListSshConfigFn,
  ListWslDistrosFn,
  WireFleetStatus,
  WireHostLink,
  WireRelayCandidate,
  WireRelayDiscovery,
  WireRelayDiscoveryReason,
  WireRelayDiscoveryState,
  WireRemoteDeviceActivityItem,
  WireRemoteDeviceActivityReply,
  WireRemoteDevicesSnapshot,
  WireRemotePairBrowser,
  WireRemotePairSession,
  WireRemotePairShortCodeReply,
  WireRemotePairedDevice,
  WireSshConfigHost,
  WireSshConfigHosts,
  WireSshConfigReply,
  WireSshManageReply,
  WireWslAddEntry,
  WireWslDistro,
  WireWslDistros,
  WireWslDistrosReply,
  WireWslManageReply,
  WireWslRoute,
  WorkspaceChangedEvent,
  WorkspaceItemTarget,
  WorkspacePageItem,
  WorkspacePageKind,
  WorkspacePageResponse,
}

const DEVICE_MODEL = 'Oinas Desktop'

const LIST_KEYS = new Set(['action'])
const PAIR_KEYS = new Set(['action', 'link'])
const ADD_SSH_KEYS = new Set(['action', 'target', 'sshPort', 'identityFile', 'confirmedDeploy'])
const SSH_CONFIG_KEYS = new Set(['action'])
const CHANGE_SSH_KEYS = new Set(['action', 'hostId', 'target', 'sshPort', 'identityFile'])
const UNINSTALL_SSH_KEYS = new Set(['action', 'hostId', 'confirmed', 'data'])
const CANCEL_PAIRING_KEYS = new Set(['action', 'pairId'])
const DISMISS_PAIRING_KEYS = new Set(['action'])
const RECONNECT_KEYS = new Set(['action', 'hostId'])
const DISCONNECT_KEYS = new Set(['action', 'hostId', 'confirmed', 'expectedRevision'])
const RENAME_KEYS = new Set(['action', 'hostId', 'generation', 'expectedRevision', 'name'])
const REMOVE_KEYS = new Set(['action', 'hostId', 'confirmed', 'expectedRevision'])
const ENABLE_RELAY_KEYS = new Set(['action', 'confirmed', 'revision'])
const REFRESH_RELAY_KEYS = new Set(['action'])
const DISABLE_RELAY_KEYS = new Set(['action'])
const PAIR_RELAY_KEYS = new Set(['action', 'candidateId', 'confirmed', 'revision'])
const PAIR_RELAY_ALL_KEYS = new Set(['action', 'revision', 'candidateIds'])
const MATCH_PAIRING_KEYS = new Set(['action', 'pairId', 'match', 'reverse'])
const MATCH_PAIRING_ALL_KEYS = new Set(['action', 'match'])
const CANCEL_PAIRING_ALL_KEYS = new Set(['action'])
const DISMISS_PAIRING_ALL_KEYS = new Set(['action'])
const WSL_DISTROS_KEYS = new Set(['action'])
const ADD_WSL_KEYS = new Set(['action', 'distro', 'startup'])
const CANCEL_WSL_ADD_KEYS = new Set(['action', 'pairId'])
const DISMISS_WSL_ADD_KEYS = new Set(['action', 'distro'])
const WAKE_WSL_KEYS = new Set(['action', 'hostId'])
const DISCONNECT_WSL_KEYS = new Set(['action', 'hostId'])
const SET_WSL_STARTUP_KEYS = new Set(['action', 'hostId', 'startup'])
const UNINSTALL_WSL_KEYS = new Set(['action', 'hostId', 'confirmed', 'data'])
const REMOTE_DEVICES_KEYS = new Set(['action', 'hostId'])
const REMOTE_DEVICE_ACTIVITY_KEYS = new Set(['action', 'hostId', 'deviceId'])
const REMOTE_RENAME_DEVICE_KEYS = new Set(['action', 'hostId', 'deviceId', 'name'])
const REMOTE_REMOVE_DEVICE_KEYS = new Set(['action', 'hostId', 'deviceId', 'confirmed'])
const REMOTE_PAIR_START_KEYS = new Set(['action', 'hostId'])
const REMOTE_PAIR_ANSWER_KEYS = new Set(['action', 'hostId', 'codeId', 'add', 'name', 'attempt'])
const REMOTE_PAIR_CLOSE_KEYS = new Set(['action', 'hostId', 'codeId'])
const REMOTE_PAIR_SHORT_CODE_KEYS = new Set(['action', 'hostId', 'codeId'])
const FLEET_TOPOLOGY_KEYS = new Set(['action', 'active'])

const MAX_LINK_CHARS = 4096
const MAX_HOST_ID_CHARS = 128
const MAX_CANDIDATE_ID_CHARS = 128
const MAX_LABEL_CHARS = 128
const MAX_VERSION_CHARS = 64
const MAX_VIA_CHARS = 64
const MAX_HOSTS = 200

const KNOWN_STATES: ReadonlySet<WireHostState> = new Set([
  'online',
  'connecting',
  'offline',
  'stopped',
])

const KNOWN_RELAY_STATES: ReadonlySet<WireRelayDiscoveryState> = new Set([
  'off',
  'loading',
  'ready',
  'failed',
])

const KNOWN_RELAY_REASONS: ReadonlySet<WireRelayDiscoveryReason> = new Set([
  'signed_out',
  'cloud_disabled',
  'unavailable',
  'expired',
  'unauthorized',
  'unsupported',
])

export type WireHostState = 'online' | 'connecting' | 'offline' | 'stopped'

export interface WireHost extends WireSshHostFields {
  id: string
  name: string
  systemName?: string
  platform: string
  online: boolean
  standby?: boolean
  state: WireHostState
  disconnected?: boolean
  stopReason?: HostStop
  relayProblem?: RelayProblem
  version: string
  via?: string
  link?: WireHostLink
  fleetStatus?: WireFleetStatus
  isSsh: boolean
  sshTarget?: string
  wsl?: WireWslRoute
  wslPaused?: WslPauseReason
  lastOnlineAt: number | null
  addedAt?: number
  sshPort?: number
  directAddresses?: string[]
  routes?: HostRoutes
  deviceName?: string
  generation?: number
}

export type WirePairingPhase = 'connecting' | 'confirm' | 'ssh' | 'added' | 'failed' | 'cancelled'

export type WireSshStep = SshStep['step']

export interface WirePairing {
  pairId: number
  mode: 'link' | 'ssh' | 'relay'
  phase: WirePairingPhase
  confirmCode?: string
  matched?: boolean
  sshStep?: WireSshStep
  sshVersion?: string
  sshFromVersion?: string
  sshTarget?: string
  addedHostId?: string
  addedHostName?: string
  updated?: boolean
  reason?:
    | HostPairingFailure
    | 'code_not_found'
    | 'code_rate_limited'
    | 'code_unavailable'
    | 'cloud_disabled'
}

export interface WireConnectAllEntry {
  candidateId: string
  name: string
  platform: string
  pairId: number
  phase: 'connecting' | 'confirm' | 'added' | 'failed' | 'cancelled'
  confirmCode?: string
  matched?: boolean
  addedHostId?: string
  addedHostName?: string
  reason?: HostPairingFailure
}

export interface WireConnectAllBatch {
  groupCode?: string
  entries: WireConnectAllEntry[]
}

export type WireIdentityStatus = RemoteIdentityStatus

export interface WireHostsSnapshot {
  revision: number
  selfDeviceId?: string
  autoUpdateSshDaemons?: boolean
  relayNodes?: RelayNodes
  relayPreferenceUnavailable?: boolean
  hosts: WireHost[]
  pairing: WirePairing | null
  identity: WireIdentityStatus
  relay?: WireRelayDiscovery
  wslAdds?: WireWslAddEntry[]
  connectAll?: WireConnectAllBatch
}

export interface WireFleetTopologyReply {
  active: boolean
}

type RelayDiscoveryController = Pick<
  LiveRemoteRelay,
  'snapshot' | 'enable' | 'refresh' | 'disable' | 'pair'
> & {
  pairGroup?: (
    pairs: ReadonlyArray<{ pairId: number; candidateId: string }>,
    model: string,
  ) => ReadonlyMap<number, string> | Promise<ReadonlyMap<number, string>>
}

interface ActiveConnectAll {
  id: number
  entries: WireConnectAllEntry[]
  relayIds: Map<number, string>
  transcripts: Map<string, PairTranscript>
  groupCode?: string
}

type SnapshotBody = Omit<WireHostsSnapshot, 'revision'>
interface HostProjection {
  body: SnapshotBody
  displayedRoutes: Map<string, string[]>
}

type ParsedRequest =
  | { action: 'list' | 'refresh' }
  | {
      action: 'hostAddresses' | 'hostRoute'
      hostId: string
      selection: unknown
      expectedRevision: number
    }
  | { action: 'relayPreference'; selection: string | null; expectedRevision: number }
  | { action: 'measureNodes'; expectedRevision: number }
  | { action: 'sshAutoUpdate'; enabled: boolean; expectedRevision: number }
  | { action: 'pair'; link: string }
  | { action: 'updateRelay'; link: string; hostId: string; expectedRevision: number }
  | { action: 'addSsh'; address: SshAddress }
  | { action: 'sshConfig' }
  | { action: 'changeSsh'; hostId: string; address: SshAddress }
  | { action: 'uninstallSsh'; hostId: string; data: boolean }
  | { action: 'cancelPairing'; pairId: number }
  | { action: 'dismissPairing' }
  | { action: 'reconnect'; hostId: string }
  | { action: 'disconnect'; hostId: string; expectedRevision: number }
  | { action: 'remove'; hostId: string; expectedRevision: number }
  | {
      action: 'rename' | 'renameDevice'
      hostId: string
      generation: number
      expectedRevision: number
      name: string
    }
  | { action: 'enableRelay'; revision: number }
  | { action: 'refreshRelay' }
  | { action: 'disableRelay' }
  | { action: 'pairRelay'; candidateId: string; revision: number }
  | { action: 'pairRelayAll'; revision: number; candidateIds?: string[] }
  | { action: 'matchPairing'; pairId: number; match: boolean; reverse: boolean }
  | { action: 'matchPairingAll'; match: boolean }
  | { action: 'cancelPairingAll' }
  | { action: 'dismissPairingAll' }
  | { action: 'wslDistros' }
  | { action: 'addWsl'; distro: string; startup: WslStartupMode }
  | { action: 'cancelWslAdd'; pairId: number }
  | { action: 'dismissWslAdd'; distro?: string }
  | { action: 'wakeWsl'; hostId: string }
  | { action: 'disconnectWsl'; hostId: string }
  | { action: 'setWslStartup'; hostId: string; startup: WslStartupMode }
  | { action: 'uninstallWsl'; hostId: string; data: boolean }
  | { action: 'remoteDevices'; hostId: string }
  | { action: 'remoteDeviceActivity'; hostId: string; deviceId: string }
  | { action: 'remoteRenameDevice'; hostId: string; deviceId: string; name: string }
  | { action: 'remoteRemoveDevice'; hostId: string; deviceId: string }
  | { action: 'remotePairStart'; hostId: string }
  | {
      action: 'remotePairAnswer'
      hostId: string
      codeId: number
      add: boolean
      name: string
      attempt?: string
    }
  | { action: 'remotePairClose'; hostId: string; codeId?: number }
  | { action: 'remotePairShortCode'; hostId: string; codeId: number }
  | { action: 'fleetTopology'; active: boolean }

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isRelayController(value: unknown): value is RelayDiscoveryController {
  return (
    isRecord(value) &&
    typeof value.snapshot === 'function' &&
    typeof value.enable === 'function' &&
    typeof value.refresh === 'function' &&
    typeof value.disable === 'function' &&
    typeof value.pair === 'function'
  )
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
}

const PAIRING_LINK_PREFIX = `${PAIRING_URL}#`.toLowerCase()

function hasSensitiveMarker(value: string): boolean {
  return (
    value.toLowerCase().includes(PAIRING_LINK_PREFIX) ||
    /-----BEGIN\b|ssh-(?:rsa|ed25519|dss)\b|ecdsa-sha2-/i.test(value)
  )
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

function parseHostIdParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_HOST_ID_CHARS ||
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
  if (!DEVICE_ID.test(value) && !/^[A-Za-z0-9][A-Za-z0-9._:-]{0,127}$/.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

const HOSTS_DESKTOP_RESUME_KEYS: ReadonlySet<string> = new Set([
  'revision',
  'shown',
  'disconnected',
  'generation',
])

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  if (!isRecord(value)) return false
  const proto = Object.getPrototypeOf(value)
  return proto === Object.prototype || proto === null
}

function parseResumeNonNegativeInt(value: unknown): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseResumeHostIds(raw: unknown): string[] {
  if (!Array.isArray(raw) || raw.length > MAX_HOSTS) {
    throw new PreviewError('invalid_request')
  }
  const seen = new Set<string>()
  const out: string[] = []
  for (const item of raw) {
    const id = parseHostIdParam(item)
    if (seen.has(id)) throw new PreviewError('invalid_request')
    seen.add(id)
    out.push(id)
  }
  return out
}

export function parseHostsDesktopResume(raw: unknown): HostsDesktopResume {
  if (!isPlainRecord(raw)) throw new PreviewError('invalid_request')
  const keys = Object.keys(raw)
  if (keys.length !== HOSTS_DESKTOP_RESUME_KEYS.size) throw new PreviewError('invalid_request')
  for (const key of keys) {
    if (!HOSTS_DESKTOP_RESUME_KEYS.has(key)) throw new PreviewError('invalid_request')
  }
  const revision = parseResumeNonNegativeInt(raw.revision)
  const generation = parseResumeNonNegativeInt(raw.generation)
  const shown = parseResumeHostIds(raw.shown)
  const disconnected = parseResumeHostIds(raw.disconnected)
  if (revision === 0 && shown.length > 0) throw new PreviewError('invalid_request')
  return { revision, shown, disconnected, generation }
}

function isOpaqueCandidateId(value: unknown): value is string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_CANDIDATE_ID_CHARS ||
    value.trim() !== value ||
    /\s/.test(value) ||
    hasControlOrSurrogate(value) ||
    hasSensitiveMarker(value)
  ) {
    return false
  }
  const lowered = value.toLowerCase()
  if (
    value === '.' ||
    value === '..' ||
    value === '*' ||
    value.includes('*') ||
    lowered === 'all'
  ) {
    return false
  }
  // Allow only opaque token characters; reject URLs, slashes, colons, and queries.
  return /^[A-Za-z0-9_-][A-Za-z0-9._-]{0,127}$/.test(value)
}

function parseCandidateIdParam(value: unknown): string {
  if (!isOpaqueCandidateId(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseLinkParam(value: unknown): string {
  if (
    typeof value !== 'string' ||
    value.length === 0 ||
    value.length > MAX_LINK_CHARS ||
    hasControlOrSurrogate(value)
  ) {
    throw new PreviewError('invalid_request')
  }
  const trimmed = value.trim()
  const short = normalizeShortPairingCode(trimmed)
  if (short) return short
  if (!trimmed || parsePairingLink(trimmed) === null) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseSshAddressParams(data: Record<string, unknown>): SshAddress {
  if (typeof data.target !== 'string' || hasControlOrSurrogate(data.target)) {
    throw new PreviewError('invalid_request')
  }
  if (data.identityFile !== undefined) {
    if (typeof data.identityFile !== 'string' || hasControlOrSurrogate(data.identityFile)) {
      throw new PreviewError('invalid_request')
    }
  }
  const parsed = parseSshAddress({
    target: data.target,
    ...(data.sshPort !== undefined ? { sshPort: data.sshPort } : {}),
    ...(data.identityFile !== undefined ? { identityFile: data.identityFile } : {}),
  })
  if (!parsed) throw new PreviewError('invalid_request')
  return parsed
}

function parseSshAddParams(data: Record<string, unknown>): SshAddress {
  if (!Object.hasOwn(data, 'confirmedDeploy') || data.confirmedDeploy !== true) {
    throw new PreviewError('invalid_request')
  }
  return parseSshAddressParams(data)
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
    case 'sshAutoUpdate':
      checkAllowedKeys(data, new Set(['action', 'enabled', 'expectedRevision']))
      if (typeof data.enabled !== 'boolean') throw new PreviewError('invalid_request')
      return {
        action: data.action,
        enabled: data.enabled,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'hostAddresses':
    case 'hostRoute':
      checkAllowedKeys(data, new Set(['action', 'hostId', 'selection', 'expectedRevision']))
      return {
        action: data.action,
        hostId: parseHostIdParam(data.hostId),
        selection: data.selection,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'relayPreference':
      checkAllowedKeys(data, new Set(['action', 'selection', 'expectedRevision']))
      if (data.selection !== null && !isRegionId(data.selection))
        throw new PreviewError('invalid_request')
      return {
        action: data.action,
        selection: data.selection,
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'measureNodes':
      checkAllowedKeys(data, new Set(['action', 'expectedRevision']))
      return { action: data.action, expectedRevision: requirePositiveInt(data.expectedRevision) }
    case 'pair':
      checkAllowedKeys(data, PAIR_KEYS)
      return { action: 'pair', link: parseLinkParam(data.link) }
    case 'updateRelay':
      checkAllowedKeys(data, new Set(['action', 'link', 'hostId', 'expectedRevision']))
      return {
        action: data.action,
        link: parseLinkParam(data.link),
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'addSsh':
      checkAllowedKeys(data, ADD_SSH_KEYS)
      return { action: 'addSsh', address: parseSshAddParams(data) }
    case 'sshConfig':
      checkAllowedKeys(data, SSH_CONFIG_KEYS)
      return { action: 'sshConfig' }
    case 'changeSsh':
      checkAllowedKeys(data, CHANGE_SSH_KEYS)
      return {
        action: 'changeSsh',
        hostId: parseHostIdParam(data.hostId),
        address: parseSshAddressParams(data),
      }
    case 'uninstallSsh':
      checkAllowedKeys(data, UNINSTALL_SSH_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (data.data !== undefined && typeof data.data !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'uninstallSsh',
        hostId: parseHostIdParam(data.hostId),
        data: data.data === true,
      }
    case 'cancelPairing':
      checkAllowedKeys(data, CANCEL_PAIRING_KEYS)
      return { action: 'cancelPairing', pairId: requirePositiveInt(data.pairId) }
    case 'dismissPairing':
      checkAllowedKeys(data, DISMISS_PAIRING_KEYS)
      return { action: 'dismissPairing' }
    case 'reconnect':
      checkAllowedKeys(data, RECONNECT_KEYS)
      return { action: 'reconnect', hostId: parseHostIdParam(data.hostId) }
    case 'disconnect':
      checkAllowedKeys(data, DISCONNECT_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'expectedRevision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'disconnect',
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'rename':
    case 'renameDevice': {
      checkAllowedKeys(data, RENAME_KEYS)
      if (
        typeof data.name !== 'string' ||
        (data.name !== '' &&
          (!isDeviceName(data.name) || sanitizeText(data.name, MAX_LABEL_CHARS) === null))
      ) {
        throw new PreviewError('invalid_request')
      }
      if (data.action === 'renameDevice' && data.name === '')
        throw new PreviewError('invalid_request')
      return {
        action: data.action,
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
        generation: requirePositiveInt(data.generation),
        name: data.name,
      }
    }
    case 'remove':
      checkAllowedKeys(data, REMOVE_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'expectedRevision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remove',
        hostId: parseHostIdParam(data.hostId),
        expectedRevision: requirePositiveInt(data.expectedRevision),
      }
    case 'enableRelay':
      checkAllowedKeys(data, ENABLE_RELAY_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'revision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'enableRelay',
        revision: requirePositiveInt(data.revision),
      }
    case 'refreshRelay':
      checkAllowedKeys(data, REFRESH_RELAY_KEYS)
      return { action: 'refreshRelay' }
    case 'disableRelay':
      checkAllowedKeys(data, DISABLE_RELAY_KEYS)
      return { action: 'disableRelay' }
    case 'pairRelay':
      checkAllowedKeys(data, PAIR_RELAY_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (!Object.hasOwn(data, 'revision')) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'pairRelay',
        candidateId: parseCandidateIdParam(data.candidateId),
        revision: requirePositiveInt(data.revision),
      }
    case 'pairRelayAll': {
      checkAllowedKeys(data, PAIR_RELAY_ALL_KEYS)
      if (!Object.hasOwn(data, 'revision')) {
        throw new PreviewError('invalid_request')
      }
      let candidateIds: string[] | undefined
      if (data.candidateIds !== undefined) {
        if (!Array.isArray(data.candidateIds) || data.candidateIds.length > MAX_GROUP_HOSTS) {
          throw new PreviewError('invalid_request')
        }
        const seen = new Set<string>()
        candidateIds = []
        for (const item of data.candidateIds) {
          const parsed = parseCandidateIdParam(item)
          if (!seen.has(parsed)) {
            seen.add(parsed)
            candidateIds.push(parsed)
          }
        }
      }
      return {
        action: 'pairRelayAll',
        revision: requirePositiveInt(data.revision),
        ...(candidateIds !== undefined ? { candidateIds } : {}),
      }
    }
    case 'matchPairing':
      checkAllowedKeys(data, MATCH_PAIRING_KEYS)
      if (typeof data.match !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.reverse !== undefined && typeof data.reverse !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'matchPairing',
        pairId: requirePositiveInt(data.pairId),
        match: data.match,
        reverse: data.reverse === true,
      }
    case 'matchPairingAll':
      checkAllowedKeys(data, MATCH_PAIRING_ALL_KEYS)
      if (typeof data.match !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'matchPairingAll',
        match: data.match,
      }
    case 'cancelPairingAll':
      checkAllowedKeys(data, CANCEL_PAIRING_ALL_KEYS)
      return { action: 'cancelPairingAll' }
    case 'dismissPairingAll':
      checkAllowedKeys(data, DISMISS_PAIRING_ALL_KEYS)
      return { action: 'dismissPairingAll' }
    case 'wslDistros':
      checkAllowedKeys(data, WSL_DISTROS_KEYS)
      return { action: 'wslDistros' }
    case 'addWsl':
      checkAllowedKeys(data, ADD_WSL_KEYS)
      return {
        action: 'addWsl',
        distro: parseWslDistroParam(data.distro),
        startup: data.startup === undefined ? 'on_demand' : parseWslStartupParam(data.startup),
      }
    case 'cancelWslAdd':
      checkAllowedKeys(data, CANCEL_WSL_ADD_KEYS)
      return {
        action: 'cancelWslAdd',
        pairId: requirePositiveInt(data.pairId),
      }
    case 'dismissWslAdd':
      checkAllowedKeys(data, DISMISS_WSL_ADD_KEYS)
      return {
        action: 'dismissWslAdd',
        ...(data.distro !== undefined ? { distro: parseWslDistroParam(data.distro) } : {}),
      }
    case 'wakeWsl':
      checkAllowedKeys(data, WAKE_WSL_KEYS)
      return { action: 'wakeWsl', hostId: parseHostIdParam(data.hostId) }
    case 'disconnectWsl':
      checkAllowedKeys(data, DISCONNECT_WSL_KEYS)
      return { action: 'disconnectWsl', hostId: parseHostIdParam(data.hostId) }
    case 'setWslStartup':
      checkAllowedKeys(data, SET_WSL_STARTUP_KEYS)
      return {
        action: 'setWslStartup',
        hostId: parseHostIdParam(data.hostId),
        startup: parseWslStartupParam(data.startup),
      }
    case 'uninstallWsl':
      checkAllowedKeys(data, UNINSTALL_WSL_KEYS)
      if (!Object.hasOwn(data, 'confirmed') || data.confirmed !== true) {
        throw new PreviewError('invalid_request')
      }
      if (data.data !== undefined && typeof data.data !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'uninstallWsl',
        hostId: parseHostIdParam(data.hostId),
        data: data.data === true,
      }
    case 'remoteDevices':
      checkAllowedKeys(data, REMOTE_DEVICES_KEYS)
      return { action: 'remoteDevices', hostId: parseHostIdParam(data.hostId) }
    case 'remoteDeviceActivity':
      checkAllowedKeys(data, REMOTE_DEVICE_ACTIVITY_KEYS)
      if (typeof data.deviceId !== 'string' || !DEVICE_ID.test(data.deviceId)) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remoteDeviceActivity',
        hostId: parseHostIdParam(data.hostId),
        deviceId: data.deviceId,
      }
    case 'remoteRenameDevice':
      checkAllowedKeys(data, REMOTE_RENAME_DEVICE_KEYS)
      if (
        typeof data.deviceId !== 'string' ||
        !DEVICE_ID.test(data.deviceId) ||
        typeof data.name !== 'string' ||
        !isDeviceName(data.name)
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remoteRenameDevice',
        hostId: parseHostIdParam(data.hostId),
        deviceId: data.deviceId,
        name: data.name,
      }
    case 'remoteRemoveDevice':
      checkAllowedKeys(data, REMOTE_REMOVE_DEVICE_KEYS)
      if (
        typeof data.deviceId !== 'string' ||
        !DEVICE_ID.test(data.deviceId) ||
        !Object.hasOwn(data, 'confirmed') ||
        data.confirmed !== true
      ) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remoteRemoveDevice',
        hostId: parseHostIdParam(data.hostId),
        deviceId: data.deviceId,
      }
    case 'remotePairStart':
      checkAllowedKeys(data, REMOTE_PAIR_START_KEYS)
      return { action: 'remotePairStart', hostId: parseHostIdParam(data.hostId) }
    case 'remotePairAnswer':
      checkAllowedKeys(data, REMOTE_PAIR_ANSWER_KEYS)
      if (data.attempt !== undefined && !isPairingAttempt(data.attempt)) {
        throw new PreviewError('invalid_request')
      }
      if (typeof data.add !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      if (data.name !== undefined && typeof data.name !== 'string') {
        throw new PreviewError('invalid_request')
      }
      if (data.add && (typeof data.name !== 'string' || !isDeviceName(data.name))) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'remotePairAnswer',
        hostId: parseHostIdParam(data.hostId),
        codeId: requirePositiveInt(data.codeId),
        ...(data.attempt ? { attempt: data.attempt } : {}),
        add: data.add,
        name: typeof data.name === 'string' ? data.name : '',
      }
    case 'remotePairClose':
      checkAllowedKeys(data, REMOTE_PAIR_CLOSE_KEYS)
      return {
        action: 'remotePairClose',
        hostId: parseHostIdParam(data.hostId),
        ...(data.codeId !== undefined ? { codeId: requirePositiveInt(data.codeId) } : {}),
      }
    case 'remotePairShortCode':
      checkAllowedKeys(data, REMOTE_PAIR_SHORT_CODE_KEYS)
      return {
        action: 'remotePairShortCode',
        hostId: parseHostIdParam(data.hostId),
        codeId: requirePositiveInt(data.codeId),
      }
    case 'fleetTopology':
      checkAllowedKeys(data, FLEET_TOPOLOGY_KEYS)
      if (!Object.hasOwn(data, 'active') || typeof data.active !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'fleetTopology',
        active: data.active,
      }
    default:
      throw new PreviewError('invalid_request')
  }
}

function sanitizeText(raw: unknown, maxChars: number): string | null {
  if (typeof raw !== 'string') return null
  const cleaned = raw
    .replace(/[\p{Cc}\ud800-\udfff]/gu, ' ')
    .trim()
    .replace(/\s+/g, ' ')
  if (!cleaned || hasSensitiveMarker(cleaned)) return null
  return cleaned.length > maxChars ? cleaned.slice(0, maxChars) : cleaned
}

function sanitizeRelayText(raw: unknown, maxChars: number): string | null {
  const cleaned = sanitizeText(raw, maxChars)
  if (!cleaned) return null
  if (/\b(?:https?|wss?):\/\//i.test(cleaned) || /\bbearer\s+/i.test(cleaned)) {
    return null
  }
  return cleaned
}

function sanitizeRelaySnapshot(raw: unknown): WireRelayDiscovery {
  if (!isRecord(raw)) {
    return { state: 'off', enabled: false, candidates: [] }
  }
  const state: WireRelayDiscoveryState =
    typeof raw.state === 'string' && KNOWN_RELAY_STATES.has(raw.state as WireRelayDiscoveryState)
      ? (raw.state as WireRelayDiscoveryState)
      : 'off'
  const enabled = raw.enabled === true
  const reason: WireRelayDiscoveryReason | undefined =
    typeof raw.reason === 'string' &&
    KNOWN_RELAY_REASONS.has(raw.reason as WireRelayDiscoveryReason)
      ? (raw.reason as WireRelayDiscoveryReason)
      : undefined
  const candidates: WireRelayCandidate[] = []
  if (enabled && state !== 'off' && Array.isArray(raw.candidates)) {
    const seen = new Set<string>()
    for (const item of raw.candidates) {
      if (!isRecord(item) || !isOpaqueCandidateId(item.id) || seen.has(item.id)) continue
      seen.add(item.id)
      const name = sanitizeRelayText(item.name, MAX_LABEL_CHARS) ?? item.id
      const platform = sanitizeRelayText(item.platform, 32) ?? 'unknown'
      candidates.push({ id: item.id, name, platform })
      if (candidates.length >= MAX_HOSTS) break
    }
  }
  return {
    state,
    enabled,
    ...(reason !== undefined ? { reason } : {}),
    candidates,
  }
}

function sanitizeTimestamp(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function isPairingInFlight(pairing: WirePairing | null): boolean {
  return (
    pairing !== null &&
    (pairing.phase === 'connecting' || pairing.phase === 'confirm' || pairing.phase === 'ssh')
  )
}

function projectHostRow(row: RemoteHostRow, detail: HostStatus | null): WireHost | null {
  const id = sanitizeText(row.id, MAX_HOST_ID_CHARS)
  if (!id) return null

  const detailName = detail ? sanitizeText(hostDisplayName(detail), MAX_LABEL_CHARS) : null
  const name = detailName ?? sanitizeText(row.name, MAX_LABEL_CHARS) ?? id
  const rawSystem = detail ? sanitizeText(hostOriginalName(detail), MAX_LABEL_CHARS) : null
  const systemName = rawSystem && rawSystem !== name ? rawSystem : undefined

  const platform = sanitizeText(detail?.platform ?? row.platform, 32) ?? 'unknown'
  const version = sanitizeText(detail?.version ?? row.version, MAX_VERSION_CHARS) ?? ''

  const rawState = detail?.connection.state ?? row.state
  const state: WireHostState = KNOWN_STATES.has(rawState as WireHostState)
    ? (rawState as WireHostState)
    : row.online
      ? 'online'
      : 'offline'
  const online = detail
    ? detail.connection.state === 'online'
    : row.online === true && state === 'online'
  const disconnected = isHostExplicitlyDisconnected(detail)

  const stopReason = detail?.connection.state === 'stopped' ? detail.connection.reason : undefined
  const relayProblem = detail?.connection.state === 'offline' ? detail.connection.relay : undefined
  const wslPaused = detail?.connection.state === 'offline' ? detail.connection.wslPaused : undefined

  const isSsh = Boolean(detail?.ssh)
  const sshTarget = detail?.ssh?.target
    ? (sanitizeText(detail.ssh.target, MAX_LABEL_CHARS) ?? undefined)
    : undefined
  const wsl = projectWslRoute(detail?.wsl)
  const via = sanitizeText(row.via, MAX_VIA_CHARS) ?? (isSsh ? 'ssh' : wsl ? 'wsl' : undefined)
  const lastOnlineAt = detail ? sanitizeTimestamp(detail.lastOnlineAt) : null
  const deviceName = sanitizeText(detail?.deviceName, MAX_LABEL_CHARS)
  const addedAt = sanitizeTimestamp(detail?.addedAt)
  const directAddresses =
    !isSsh && !wsl && Array.isArray(detail?.addresses)
      ? detail.addresses.flatMap((raw) => {
          const addr = parseDirectAddress(raw)
          return addr ? [addressText(addr)] : []
        })
      : []

  return {
    id,
    name,
    ...(systemName !== undefined ? { systemName } : {}),
    platform,
    online,
    ...(isHostOnDemandStandby(detail) && { standby: true }),
    state,
    ...(disconnected ? { disconnected: true } : {}),
    ...(stopReason !== undefined ? { stopReason } : {}),
    ...(relayProblem !== undefined ? { relayProblem } : {}),
    version,
    ...(via !== undefined ? { via } : {}),
    isSsh,
    ...projectSshHost(detail),
    ...(sshTarget !== undefined ? { sshTarget } : {}),
    ...(wsl !== undefined ? { wsl } : {}),
    ...(wslPaused !== undefined ? { wslPaused } : {}),
    lastOnlineAt,
    ...(addedAt !== null ? { addedAt } : {}),
    ...(deviceName ? { deviceName } : {}),
    ...(isPort(detail?.ssh?.sshPort) ? { sshPort: detail.ssh.sshPort } : {}),
    ...(directAddresses.length ? { directAddresses } : {}),
  }
}

export class HostsService {
  private closed = false
  private used = false
  private restored = false
  private restoredDisconnected: string[] = []
  private restoredGeneration = 0
  private inFlightOps = 0
  private started = false
  private starting: Promise<void> | null = null
  private unsubscribe: (() => void) | null = null
  private revision = 0
  private nextPairId = 0
  private activePairing: WirePairing | null = null
  private activeConnectAll: ActiveConnectAll | null = null
  private nextConnectAllId = 0
  private redeeming: AbortController | null = null
  private suppressEmit = false
  private lastBody: SnapshotBody | null = null
  private displayedRoutes = new Map<string, string[]>()
  private shownHostIds = new Set<string>()
  private activeFilesScope: { hostId: string; generation: number } | null = null
  private activeTransfer = false
  private activeRemotePairHost: string | null = null
  private readonly watchedRemoteDeviceHosts = new Set<string>()
  private readonly watchedWorkspaceHosts = new Set<string>()
  private readonly fleet: FleetUpdates
  private readonly fleetTopology: FleetTopologyStatuses
  private readonly workspace: LiveWorkspaceIndex
  private readonly files: HostFiles
  private readonly wsl: HostWslController
  private readonly ssh: HostSshController
  private readonly remoteAdmin: RemoteHostAdminController
  private shownRelayCandidateIds = new Set<string>()
  private relayOpSeq = 0

  constructor(
    private readonly ctx: ServiceContext,
    private readonly hub: RemoteHub,
    private readonly redeem?: (
      code: string,
      signal: AbortSignal,
    ) => Promise<RedeemShortPairingResult>,
    private readonly settings?: LiveSettings,
    options?: {
      fleetPollMs?: number
      workspacePageSize?: number
      workspaceTimeoutMs?: number
      listWslDistros?: ListWslDistrosFn
      listSshConfig?: ListSshConfigFn
      platform?: NodeJS.Platform
      shortCodes?: () => Pick<AccountService, 'issuePairingCode' | 'revokePairingCode'>
    },
  ) {
    this.fleet = new FleetUpdates(
      hub,
      (host) => this.shownHostIds.has(host),
      this.settings ? { profile: ctx.profile, settings: this.settings } : undefined,
    )
    this.fleetTopology = new FleetTopologyStatuses({
      readStatus: (hostId) =>
        typeof this.hub.readRemoteStatus === 'function'
          ? this.hub.readRemoteStatus(hostId)
          : Promise.reject(new PreviewError('operation_restricted')),
      currentGeneration: (hostId) => this.onlineHostGeneration(hostId),
      onChanged: () => this.emitIfChanged(),
      ...(options?.fleetPollMs !== undefined ? { pollMs: options.fleetPollMs } : {}),
    })
    this.workspace = new LiveWorkspaceIndex({
      getPort: (hostId) => this.workspacePortFor(hostId),
      currentGeneration: (hostId) => this.onlineHostGeneration(hostId),
      locale: () => this.ctx.locale(),
      onChanged: (hostId, kind) => this.emitWorkspaceChanged(hostId, kind),
      ...(options?.workspacePageSize !== undefined ? { pageSize: options.workspacePageSize } : {}),
      ...(options?.workspaceTimeoutMs !== undefined
        ? { requestTimeoutMs: options.workspaceTimeoutMs }
        : {}),
    })
    this.files = new HostFiles(hub)
    this.wsl = new HostWslController({
      ...(options?.listWslDistros ? { listWslDistros: options.listWslDistros } : {}),
      ...(options?.platform ? { platform: options.platform } : {}),
    })
    this.ssh = new HostSshController({
      ...(options?.listSshConfig ? { listSshConfig: options.listSshConfig } : {}),
    })
    this.remoteAdmin = new RemoteHostAdminController(
      hub,
      (payload) => {
        if (!this.closed && this.started) {
          this.ctx.emit(0, payload)
        }
      },
      {
        cloud: () => this.ctx.cloud(),
        ...(options?.shortCodes ? { shortCodes: options.shortCodes } : {}),
      },
    )
  }

  /**
   * Restores revision and shown host IDs from Rust handoff before any request
   * or startup occurs. Route slots, relay candidates, and approvals are never
   * imported and always require fresh checks.
   */
  restoreDesktopState(raw: unknown): void {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (
      this.used ||
      this.restored ||
      this.started ||
      this.starting !== null ||
      this.revision > 0 ||
      this.lastBody !== null ||
      this.shownHostIds.size > 0
    ) {
      throw new PreviewError('conflict')
    }
    const parsed = parseHostsDesktopResume(raw)
    this.revision = parsed.revision
    this.shownHostIds = new Set(parsed.shown)
    this.restoredDisconnected = [...parsed.disconnected]
    this.restoredGeneration = parsed.generation
    this.restored = true
  }

  private currentDisconnectedHostIds(): string[] {
    if (typeof this.hub.disconnectedHosts === 'function') {
      return this.hub.disconnectedHosts()
    }
    if (!this.started) return [...this.restoredDisconnected]
    const client = this.hub.client()
    const out: string[] = []
    const seen = new Set<string>()
    for (const row of this.hub.list()) {
      if (!row || typeof row.id !== 'string' || seen.has(row.id)) continue
      const detail = typeof client.statusOf === 'function' ? client.statusOf(row.id) : null
      if (detail && !detail.removed && isHostExplicitlyDisconnected(detail)) {
        seen.add(row.id)
        out.push(row.id)
        if (out.length >= MAX_HOSTS) break
      }
    }
    return out
  }

  sleepDesktopState(): HostsDesktopResume | undefined {
    if (this.closed || (!this.restored && !this.used && !this.started)) return undefined
    const shown = [...this.shownHostIds]
    const disconnected = this.currentDisconnectedHostIds()
    const generation =
      typeof this.hub.generation === 'function'
        ? Math.max(this.restoredGeneration, this.hub.generation())
        : this.restoredGeneration
    if (
      this.revision === 0 &&
      shown.length === 0 &&
      disconnected.length === 0 &&
      generation === 0
    ) {
      return undefined
    }
    return {
      revision: this.revision,
      shown,
      disconnected,
      generation,
    }
  }

  canSleep(): boolean {
    if (this.closed || this.starting !== null || this.inFlightOps > 0) {
      return false
    }
    if (
      this.activePairing !== null ||
      this.redeeming !== null ||
      this.activeConnectAll !== null
    ) {
      return false
    }
    if (this.wsl.snapshotAdds().length > 0) {
      return false
    }
    if (this.fleetTopology.isActive()) {
      return false
    }
    if (this.activeFilesScope !== null || this.activeTransfer) {
      return false
    }
    if (this.activeRemotePairHost !== null || this.watchedRemoteDeviceHosts.size > 0) {
      return false
    }
    if (this.watchedWorkspaceHosts.size > 0) {
      return false
    }
    const relay = this.readOptionalRelaySnapshot()
    if (relay && (relay.enabled || relay.state !== 'off' || relay.candidates.length > 0)) {
      return false
    }
    if (typeof this.hub.canSleep === 'function' && !this.hub.canSleep()) {
      return false
    }
    return true
  }

  private clearFilesScopeForHost(hostId: string): void {
    if (this.activeFilesScope?.hostId === hostId && !this.activeTransfer) {
      this.activeFilesScope = null
    }
  }

  private getRelay(): RelayDiscoveryController | null {
    const relay: unknown = this.hub.relay
    return isRelayController(relay) ? relay : null
  }

  private requireRelay(): RelayDiscoveryController {
    const relay = this.getRelay()
    if (!relay) throw new PreviewError('operation_restricted')
    return relay
  }

  private readOptionalRelaySnapshot(): WireRelayDiscovery | undefined {
    const relay = this.getRelay()
    if (!relay) return undefined
    try {
      return sanitizeRelaySnapshot(relay.snapshot())
    } catch {
      return { state: 'failed', enabled: false, reason: 'unavailable', candidates: [] }
    }
  }

  private async ensureStarted(): Promise<void> {
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.started) return
    if (!this.starting) {
      this.starting = this.hub
        .start()
        .then(() => {
          if (this.closed) return
          this.started = true
          if (!this.unsubscribe) {
            this.unsubscribe = this.hub.subscribe((event) => this.onRemoteEvent(event))
          }
          if (this.fleetTopology.isActive()) {
            this.fleetTopology.syncOnline(this.onlineHostGenerations())
          }
        })
        .catch((error: unknown) => {
          throw new PreviewError(toSafeErrorCode(error, 'host_start_failed'))
        })
        .finally(() => {
          this.starting = null
        })
    }
    await this.starting
    if (this.closed) throw new PreviewError('operation_restricted')
  }

  private relayProjection(): { relay?: WireRelayDiscovery; nodes?: ClientRelayNodes } {
    const relay = this.readOptionalRelaySnapshot()
    if (!this.started || !this.ctx.cloud() || !relay?.enabled) return { relay }
    try {
      return { relay, nodes: this.hub.client().relayNodes?.() }
    } catch {
      return { relay: { state: 'failed', enabled: false, reason: 'unavailable', candidates: [] } }
    }
  }

  private onlineHostGeneration(hostId: string): number | null {
    if (this.closed || !this.started) return null
    const client = this.hub.client()
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (!detail || detail.removed || detail.connection.state !== 'online') return null
    return typeof this.hub.settingsGeneration === 'function'
      ? this.hub.settingsGeneration(hostId)
      : null
  }

  private onlineHostGenerations(): Map<string, number> {
    const online = new Map<string, number>()
    if (this.closed || !this.started) return online
    for (const row of this.hub.list()) {
      if (!row || typeof row.id !== 'string' || online.has(row.id)) continue
      const generation = this.onlineHostGeneration(row.id)
      if (generation !== null) online.set(row.id, generation)
    }
    return online
  }

  private workspacePortFor(hostId: string) {
    if (this.closed) throw new PreviewError('session_closed')
    // Never start RemoteHub or open new connections from workspace aggregation reads.
    if (!this.started) throw new PreviewError('agent_unavailable')
    if (!this.shownHostIds.has(hostId) && !this.isLiveHostId(hostId)) {
      throw new PreviewError('not_found')
    }
    if (typeof this.hub.workspacePort === 'function') {
      return this.hub.workspacePort(hostId)
    }
    const generation = this.onlineHostGeneration(hostId)
    if (generation === null) throw new PreviewError('agent_unavailable')
    if (typeof this.hub.port !== 'function') throw new PreviewError('operation_restricted')
    return { generation, port: this.hub.port(hostId) }
  }

  private emitWorkspaceChanged(hostId: string, kind?: WorkspacePageKind): void {
    if (this.closed || !this.started) return
    const payload: WorkspaceChangedEvent = {
      event: 'workspaceChanged',
      hostId,
      ...(kind ? { kind } : {}),
    }
    this.ctx.emit(0, payload)
  }

  private collectHosts(
    nodes?: ClientRelayNodes,
    displayedRoutes?: Map<string, string[]>,
  ): WireHost[] {
    const rows = this.hub.list()
    const client = this.hub.client()
    const seen = new Set<string>()
    const hosts: WireHost[] = []
    for (const row of rows) {
      if (!row || typeof row.id !== 'string' || seen.has(row.id)) continue
      seen.add(row.id)
      const detail = typeof client.statusOf === 'function' ? client.statusOf(row.id) : null
      const projected = projectHostRow(row, detail)
      if (!projected) continue
      if (detail && !detail.ssh && !detail.wsl && !detail.removed)
        projected.routes = hostRoutes(detail, nodes, sanitizeRelayText, displayedRoutes)
      const canProjectLink =
        detail &&
        detail.connection.state === 'online' &&
        (detail.ssh ||
          'peer' in detail.connection ||
          'relay' in detail.connection ||
          ('address' in detail.connection && detail.connection.address !== undefined))
      const link = canProjectLink
        ? projectHostLink(detail, nodes, this.ctx.locale(), sanitizeRelayText)
        : undefined
      if (link) projected.link = link
      if (projected.online) {
        const generation = this.hub.settingsGeneration(projected.id)
        if (generation !== null) {
          projected.generation = generation
          const remoteStatus = this.fleetTopology.statusFor(projected.id, generation)
          if (remoteStatus) {
            projected.fleetStatus = projectFleetStatus(
              remoteStatus,
              nodes,
              this.ctx.locale(),
              sanitizeRelayText,
            )
          }
        }
      }
      hosts.push(projected)
      if (hosts.length >= MAX_HOSTS) break
    }
    return hosts
  }

  private isLiveHostId(hostId: string): boolean {
    if (this.hub.list().some((row) => row.id === hostId)) return true
    const client = this.hub.client()
    return typeof client.statusOf === 'function' && client.statusOf(hostId) !== null
  }

  private readIdentityStatus(): WireIdentityStatus {
    const raw =
      typeof this.hub.identityStatus === 'function' ? this.hub.identityStatus() : undefined
    const plainTextKey = raw?.plainTextKey === true
    const keyFailed = raw?.keyFailed === true
    const degraded = raw?.degraded === true || plainTextKey || keyFailed
    return { plainTextKey, keyFailed, degraded }
  }

  private buildBody(): HostProjection {
    // Use exactly one relay snapshot for the wire labels and the private
    // slot list. Re-reading the live routes here can bind a label to a new slot.
    const { relay, nodes } = this.relayProjection()
    const displayedRoutes = new Map<string, string[]>()
    const hosts = this.started ? this.collectHosts(nodes, displayedRoutes) : []
    const choices =
      nodes && this.settings
        ? clientRelayNodes(
            nodes,
            this.settings.snapshot().remote.relayPreference,
            this.ctx.locale(),
            sanitizeRelayText,
          )
        : undefined
    const selfDeviceId =
      this.started && typeof this.hub.deviceId === 'function'
        ? (sanitizeText(this.hub.deviceId(), MAX_HOST_ID_CHARS) ?? undefined)
        : undefined
    const wslAdds = this.wsl.snapshotAdds()
    const connectAll: WireConnectAllBatch | undefined = this.activeConnectAll
      ? {
          ...(this.activeConnectAll.groupCode
            ? { groupCode: this.activeConnectAll.groupCode }
            : {}),
          entries: this.activeConnectAll.entries.map((entry) => ({ ...entry })),
        }
      : undefined
    const body: SnapshotBody = {
      ...(selfDeviceId ? { selfDeviceId } : {}),
      hosts,
      ...(choices?.relayNodes.length ? choices : {}),
      ...(this.settings && hosts.some((h) => h.isSsh)
        ? { autoUpdateSshDaemons: this.settings.snapshot().remote.autoUpdateSshDaemons }
        : {}),
      pairing: this.activePairing ? { ...this.activePairing } : null,
      identity: this.readIdentityStatus(),
      ...(relay !== undefined ? { relay } : {}),
      ...(wslAdds.length > 0 ? { wslAdds } : {}),
      ...(connectAll !== undefined ? { connectAll } : {}),
    }
    return { body, displayedRoutes }
  }

  private async setSshAutoUpdate(
    expectedRevision: number,
    enabled: boolean,
  ): Promise<WireHostsSnapshot> {
    if (!this.settings || this.lastBody?.autoUpdateSshDaemons === undefined)
      throw new PreviewError('operation_restricted')
    await this.settings.mutate((current) => {
      if (
        this.closed ||
        this.revision !== expectedRevision ||
        current.remote.autoUpdateSshDaemons !== this.lastBody?.autoUpdateSshDaemons ||
        !this.collectHosts().some((h) => h.isSsh && this.shownHostIds.has(h.id))
      )
        throw new PreviewError('conflict')
      return { ...current, remote: { ...current.remote, autoUpdateSshDaemons: enabled } }
    })
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private commitSnapshot(
    { body, displayedRoutes }: HostProjection,
    alwaysIncrement: boolean,
  ): WireHostsSnapshot | null {
    if (
      !alwaysIncrement &&
      this.lastBody &&
      isDeepStrictEqual(this.lastBody, body) &&
      isDeepStrictEqual(this.displayedRoutes, displayedRoutes)
    ) {
      return null
    }
    if (this.revision >= Number.MAX_SAFE_INTEGER) {
      throw new PreviewError('conflict')
    }
    this.displayedRoutes = displayedRoutes
    this.lastBody = body
    this.shownHostIds = new Set(body.hosts.map((host) => host.id))
    this.fleet.syncHosts(this.shownHostIds)
    this.shownRelayCandidateIds = new Set(
      body.relay?.enabled ? body.relay.candidates.map((candidate) => candidate.id) : [],
    )
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private emitIfChanged(): void {
    if (this.closed || !this.started || this.suppressEmit) return
    const snapshot = this.commitSnapshot(this.buildBody(), false)
    if (snapshot) {
      this.ctx.emit(0, snapshot)
    }
  }

  private onRemoteEvent(event: RemoteEvent): void {
    if (this.closed || !this.started) return
    switch (event.type) {
      case 'changed': {
        const online = this.onlineHostGenerations()
        if (
          this.activeFilesScope &&
          !this.activeTransfer &&
          online.get(this.activeFilesScope.hostId) !== this.activeFilesScope.generation
        ) {
          this.activeFilesScope = null
        }
        this.fleetTopology.syncOnline(online)
        this.workspace.syncGenerations(online)
        this.emitIfChanged()
        return
      }
      case 'closed': {
        this.clearFilesScopeForHost(event.hostId)
        this.watchedRemoteDeviceHosts.delete(event.hostId)
        if (this.activeRemotePairHost === event.hostId) this.activeRemotePairHost = null
        this.fleetTopology.invalidateHost(event.hostId)
        this.fleetTopology.syncOnline(this.onlineHostGenerations())
        this.workspace.invalidateHost(event.hostId, null)
        this.remoteAdmin.onHostClosed(event.hostId)
        this.emitIfChanged()
        return
      }
      case 'resync': {
        const online = this.onlineHostGenerations()
        this.clearFilesScopeForHost(event.hostId)
        this.watchedRemoteDeviceHosts.delete(event.hostId)
        if (this.activeRemotePairHost === event.hostId) this.activeRemotePairHost = null
        this.fleetTopology.invalidateHost(event.hostId)
        this.fleetTopology.syncOnline(online)
        this.workspace.invalidateHost(event.hostId, online.get(event.hostId) ?? null)
        this.remoteAdmin.onHostClosed(event.hostId)
        this.emitIfChanged()
        return
      }
      case 'pairing':
        if (this.wsl.applyPairingEvent(event.pairId, event.state)) {
          this.emitIfChanged()
          return
        }
        if (this.applyConnectAllPairingEvent(event.pairId, event.state)) {
          this.emitIfChanged()
          return
        }
        this.applyPairingEvent(event.pairId, event.state)
        return
      case 'event': {
        const raw = event.event as unknown as Record<string, unknown>
        if (
          this.activeRemotePairHost === event.hostId &&
          raw?.type === 'remote.pairing' &&
          isRecord(raw.pairing) &&
          (raw.pairing.state === 'added' || raw.pairing.state === 'void')
        ) {
          this.activeRemotePairHost = null
        }
        this.workspace.onHostEvent(event.hostId, event.event)
        this.remoteAdmin.onHostEvent(event.hostId, event.event)
        return
      }
    }
  }

  private applyPairingEvent(pairId: number, rawState: HostPairingState): void {
    const current = this.activePairing
    if (!current || current.pairId !== pairId || !isPairingInFlight(current)) return

    const state = parseHostPairingState(rawState)
    if (!state) return

    let next: WirePairing | null = null
    switch (state.state) {
      case 'connecting':
        next = {
          pairId,
          mode: current.mode,
          phase: 'connecting',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
        }
        break
      case 'confirm':
        next = {
          pairId,
          mode: current.mode,
          phase: 'confirm',
          ...(state.code ? { confirmCode: state.code } : {}),
        }
        break
      case 'ssh': {
        const sshVersion =
          state.step === 'installing'
            ? (sanitizeText(state.version, MAX_VERSION_CHARS) ?? undefined)
            : state.step === 'updating'
              ? (sanitizeText(state.to, MAX_VERSION_CHARS) ?? undefined)
              : undefined
        const sshFromVersion =
          state.step === 'updating'
            ? (sanitizeText(state.from, MAX_VERSION_CHARS) ?? undefined)
            : undefined
        next = {
          pairId,
          mode: 'ssh',
          phase: 'ssh',
          sshStep: state.step,
          ...(sshVersion ? { sshVersion } : {}),
          ...(sshFromVersion ? { sshFromVersion } : {}),
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
        }
        break
      }
      case 'added': {
        const addedHostId = sanitizeText(state.host.id, MAX_HOST_ID_CHARS) ?? undefined
        const addedHostName =
          sanitizeText(hostDisplayName(state.host), MAX_LABEL_CHARS) ?? addedHostId
        next = {
          pairId,
          mode: current.mode,
          phase: 'added',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
          ...(addedHostId ? { addedHostId } : {}),
          ...(addedHostName ? { addedHostName } : {}),
          ...(state.updated === true ? { updated: true } : {}),
        }
        break
      }
      case 'failed':
        // Never forward raw `state.detail` (SSH stderr or raw exception strings) over the wire.
        next = {
          pairId,
          mode: current.mode,
          phase: 'failed',
          ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
          reason: state.reason,
        }
        break
      case 'compare':
        // Reuse the existing confirm phase for discovery pairing; never forward raw transcript.
        next = {
          pairId,
          mode: current.mode,
          phase: 'confirm',
          confirmCode: state.code,
          ...(state.matched ? { matched: true } : {}),
        }
        break
    }

    if (next) {
      this.activePairing = next
      this.emitIfChanged()
    }
  }

  private isConnectAllInFlight(): boolean {
    return Boolean(
      this.activeConnectAll?.entries.some(
        (entry) => entry.phase === 'connecting' || entry.phase === 'confirm',
      ),
    )
  }

  private applyConnectAllPairingEvent(pairId: number, rawState: HostPairingState): boolean {
    const batch = this.activeConnectAll
    if (!batch) return false
    const index = batch.entries.findIndex((entry) => entry.pairId === pairId)
    if (index === -1) return false
    const current = batch.entries[index]
    if (current.phase !== 'connecting' && current.phase !== 'confirm') return false

    const state = parseHostPairingState(rawState)
    if (!state) return false

    let next: WireConnectAllEntry
    switch (state.state) {
      case 'connecting':
        next = {
          candidateId: current.candidateId,
          name: current.name,
          platform: current.platform,
          pairId,
          phase: 'connecting',
        }
        break
      case 'compare': {
        next = {
          candidateId: current.candidateId,
          name: current.name,
          platform: current.platform,
          pairId,
          phase: 'confirm',
          confirmCode: state.code,
          ...(state.matched || current.matched ? { matched: true } : {}),
        }
        const relayId = batch.relayIds.get(pairId)
        if (relayId && state.transcript) {
          batch.transcripts.set(relayId, state.transcript)
        }
        break
      }
      case 'added': {
        const addedHostId = sanitizeText(state.host.id, MAX_HOST_ID_CHARS) ?? undefined
        const addedHostName =
          sanitizeText(hostDisplayName(state.host), MAX_LABEL_CHARS) ?? addedHostId
        next = {
          candidateId: current.candidateId,
          name: current.name,
          platform: current.platform,
          pairId,
          phase: 'added',
          ...(addedHostId ? { addedHostId } : {}),
          ...(addedHostName ? { addedHostName } : {}),
        }
        break
      }
      case 'failed':
        next = {
          candidateId: current.candidateId,
          name: current.name,
          platform: current.platform,
          pairId,
          phase: 'failed',
          reason: state.reason,
        }
        break
      default:
        return false
    }

    batch.entries[index] = next
    this.maybeComputeConnectAllGroupCode(batch)
    return true
  }

  private maybeComputeConnectAllGroupCode(batch: ActiveConnectAll): void {
    if (batch.groupCode || batch.relayIds.size < 2) return
    const allRelayIds = [...batch.relayIds.values()].sort()
    if (allRelayIds.length < 2) return
    for (const relayId of allRelayIds) {
      if (!batch.transcripts.has(relayId)) return
    }
    const batchId = batch.id
    const transcripts = new Map(batch.transcripts)
    void groupCodeOf(allRelayIds, transcripts)
      .then((code) => {
        if (!code || this.closed || this.activeConnectAll?.id !== batchId) return
        if (this.activeConnectAll.groupCode !== code) {
          this.activeConnectAll.groupCode = code
          this.emitIfChanged()
        }
      })
      .catch(() => {
        // Individual confirm codes remain usable if group code calculation fails.
      })
  }

  // The client also checks that the payload belongs to this host before dialing.
  private canUpdateRelay(hostId: string): boolean {
    const row = this.lastBody?.hosts.find((item) => item.id === hostId)
    if (
      !row ||
      row.isSsh ||
      row.wsl ||
      row.stopReason === 'removed' ||
      row.stopReason === 'other_account'
    )
      return false
    const host = this.hub.client().statusOf(hostId)
    return (
      !!host &&
      host.id === hostId &&
      !host.ssh &&
      !host.wsl &&
      !host.removed &&
      (host.connection.state !== 'stopped' ||
        (host.connection.reason !== 'removed' && host.connection.reason !== 'other_account'))
    )
  }

  private async resolvePairingCode(
    code: string,
    pairId: number,
    request: AbortController,
    expectedHostId?: string,
  ): Promise<void> {
    const current = () =>
      !this.closed &&
      this.activePairing?.pairId === pairId &&
      this.activePairing.phase === 'connecting' &&
      !request.signal.aborted
    const fail = (reason: NonNullable<WirePairing['reason']>) => {
      if (!current()) return
      this.activePairing = { pairId, mode: 'link', phase: 'failed', reason }
      this.emitIfChanged()
    }
    try {
      if (!this.redeem || !this.ctx.cloud()) return fail('cloud_disabled')
      const result = await this.redeem(code, request.signal)
      if (!current()) return
      if (!this.ctx.cloud()) return fail('cloud_disabled')
      if (!result.ok) {
        if (result.reason === 'rate_limited') return fail('code_rate_limited')
        if (result.reason === 'not_found' || result.reason === 'invalid')
          return fail('code_not_found')
        return fail('code_unavailable')
      }
      const payload = parsePairingLink(result.link)
      if (!payload || (result.expiresAt > 0 && result.expiresAt <= Date.now()))
        return fail('code_not_found')
      if (this.readIdentityStatus().keyFailed) return fail('code_unavailable')
      if (expectedHostId && !this.canUpdateRelay(expectedHostId)) return fail('other_host')
      this.redeeming = null
      this.hub.client().pair(pairId, payload, DEVICE_MODEL, expectedHostId)
    } catch {
      fail(this.ctx.cloud() ? 'code_unavailable' : 'cloud_disabled')
    } finally {
      if (this.redeeming === request) this.redeeming = null
    }
  }

  private async startLinkPairing(
    link: string,
    update?: Extract<ParsedRequest, { action: 'updateRelay' }>,
  ): Promise<WireHostsSnapshot> {
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    const short = normalizeShortPairingCode(link)
    const payload = short ? null : parsePairingLink(link)
    if (!payload && !short) {
      throw new PreviewError('invalid_request')
    }
    if (short && (!this.ctx.cloud() || !this.redeem)) throw new PreviewError('operation_restricted')
    await this.ensureStarted()
    if (update) {
      if (this.revision !== update.expectedRevision) throw new PreviewError('conflict')
      if (!this.canUpdateRelay(update.hostId)) throw new PreviewError('operation_restricted')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    // Set activePairing before invoking pair() so synchronous state callbacks are captured.
    this.activePairing = {
      pairId,
      mode: 'link',
      phase: 'connecting',
    }
    if (short) {
      const request = new AbortController()
      this.redeeming = request
      const snapshot = this.commitSnapshot(this.buildBody(), true)!
      void this.resolvePairingCode(short, pairId, request, update?.hostId)
      return snapshot
    }
    this.suppressEmit = true
    try {
      this.hub.client().pair(pairId, payload!, DEVICE_MODEL, update?.hostId)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async startSshAdd(address: SshAddress): Promise<WireHostsSnapshot> {
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    await this.ensureStarted()
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    const safeTarget = sanitizeText(address.target, MAX_LABEL_CHARS) ?? undefined
    // Never include `identityFile` in wire state.
    this.activePairing = {
      pairId,
      mode: 'ssh',
      phase: 'ssh',
      sshStep: 'connecting',
      ...(safeTarget ? { sshTarget: safeTarget } : {}),
    }
    this.suppressEmit = true
    try {
      this.hub.client().addSsh(pairId, address, DEVICE_MODEL)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async cancelPairing(pairId: number): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const current = this.activePairing
    if (!current || current.pairId !== pairId || !isPairingInFlight(current)) {
      throw new PreviewError('not_found')
    }
    this.activePairing = {
      pairId,
      mode: current.mode,
      phase: 'cancelled',
      ...(current.sshTarget ? { sshTarget: current.sshTarget } : {}),
    }
    if (this.redeeming) {
      this.redeeming.abort()
      this.redeeming = null
      return this.commitSnapshot(this.buildBody(), true)!
    }
    try {
      this.hub.client().closePairing(pairId)
    } catch (error) {
      this.activePairing = current
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async dismissPairing(): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (isPairingInFlight(this.activePairing)) {
      throw new PreviewError('session_busy')
    }
    this.activePairing = null
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async reconnectHost(hostId: string): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.revision === 0 || !this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    if (!this.isLiveHostId(hostId)) {
      throw new PreviewError('conflict')
    }
    const client = this.hub.client()
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (
      detail?.removed ||
      (detail?.connection.state === 'stopped' && detail.connection.reason === 'removed')
    ) {
      throw new PreviewError('operation_restricted')
    }
    if (detail?.ssh && typeof client.manageSsh === 'function') {
      const result = await client.manageSsh(hostId, { kind: 'reconnect' })
      if (!result.ok) {
        if (result.reason === 'busy') throw new PreviewError('session_busy')
        if (result.reason === 'unknown_host') throw new PreviewError('conflict')
        throw new PreviewError('request_failed')
      }
    } else {
      await client.reconnect(hostId)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async disconnectHost(
    hostId: string,
    expectedRevision: number,
  ): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    if (!this.isLiveHostId(hostId)) {
      throw new PreviewError('conflict')
    }
    const client = this.hub.client()
    if (typeof client.disconnect !== 'function') {
      throw new PreviewError('operation_restricted')
    }
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (
      detail?.removed ||
      (detail?.connection.state === 'stopped' && detail.connection.reason === 'removed')
    ) {
      throw new PreviewError('operation_restricted')
    }
    if (!client.disconnect(hostId)) {
      throw new PreviewError('conflict')
    }
    this.clearFilesScopeForHost(hostId)
    this.watchedRemoteDeviceHosts.delete(hostId)
    if (this.activeRemotePairHost === hostId) this.activeRemotePairHost = null
    this.fleetTopology.invalidateHost(hostId)
    this.fleetTopology.syncOnline(this.onlineHostGenerations())
    this.workspace.invalidateHost(hostId, null)
    return this.commitSnapshot(this.buildBody(), true)!
  }

  // Canonical names live on the computer itself. HostClient.rename changes the
  // connecting device name instead, so the Settings action uses settings.update.
  private async renameHost({
    action,
    hostId,
    name,
    generation,
    expectedRevision,
  }: Extract<ParsedRequest, { action: 'rename' | 'renameDevice' }>): Promise<WireHostsSnapshot> {
    if (!this.started || !this.shownHostIds.has(hostId))
      throw new PreviewError('operation_restricted')
    const displayed = this.lastBody?.hosts.find((h) => h.id === hostId)
    if (
      this.revision !== expectedRevision ||
      !displayed?.online ||
      displayed.generation !== generation
    )
      throw new PreviewError('conflict')
    const client = this.hub.client()
    const host = client.statusOf(hostId)
    const admin = this.hub.settingsPort(hostId)
    if (
      !host ||
      host.connection.state !== 'online' ||
      admin.generation !== generation ||
      sanitizeText(hostDisplayName(host), MAX_LABEL_CHARS) !== displayed.name
    )
      throw new PreviewError('conflict')
    if (action === 'renameDevice') {
      if (sanitizeText(host.deviceName, MAX_LABEL_CHARS) !== displayed.deviceName)
        throw new PreviewError('conflict')
      if (host.deviceName !== name && !client.rename(hostId, name))
        throw new PreviewError('agent_unavailable')
      // Do not synthesize an acknowledgement. The peer publishes the new
      // device name in a subsequent 'renamed' event if it accepts it.
      return this.commitSnapshot(this.buildBody(), true)!
    }
    const next = nextRemoteHostName(host, name)
    if (next.changed) {
      const saved = await admin.update({ remote: { name: next.value } })
      if (
        this.closed ||
        this.hub.settingsGeneration(hostId) !== generation ||
        !this.shownHostIds.has(hostId)
      )
        throw new PreviewError('session_closed')
      if (saved?.remote?.name !== next.value) throw new PreviewError('request_failed')
      if (host.displayName !== undefined) {
        if (client.statusOf(hostId)?.displayName !== host.displayName)
          throw new PreviewError('conflict')
        if (!client.setDisplayName(hostId, null)) throw new PreviewError('request_failed')
      }
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async saveRoute({
    hostId,
    action,
    selection,
    expectedRevision,
  }: Extract<
    ParsedRequest,
    { action: 'hostAddresses' | 'hostRoute' }
  >): Promise<WireHostsSnapshot> {
    if (!this.started || !this.shownHostIds.has(hostId))
      throw new PreviewError('operation_restricted')
    if (this.revision !== expectedRevision) throw new PreviewError('conflict')
    const client = this.hub.client()
    const host = client.statusOf(hostId)
    const displayed = this.lastBody?.hosts.find((row) => row.id === hostId)
    if (
      !host ||
      !displayed ||
      host.ssh ||
      host.wsl ||
      host.removed ||
      host.id !== hostId ||
      displayed.isSsh ||
      displayed.wsl ||
      displayed.stopReason === 'other_account'
    )
      throw new PreviewError('operation_restricted')
    const { nodes } = this.relayProjection()
    if (
      !isDeepStrictEqual(
        this.collectHosts(nodes).find((row) => row.id === hostId),
        displayed,
      )
    )
      throw new PreviewError('conflict')
    if (action === 'hostAddresses') {
      const next = hostAddresses(selection)
      if (!client.setAddresses(hostId, next)) throw new PreviewError('request_failed')
    } else {
      const slots = buildHostRelayChain(host, nodes).map((item) => item.slot)
      if (!isDeepStrictEqual(slots, this.displayedRoutes.get(hostId) ?? []))
        throw new PreviewError('conflict')
      const next = hostMode(host, nodes, selection)
      if (!client.setHostRelayRoute(hostId, next)) throw new PreviewError('request_failed')
    }
    if (!(await client.options.hosts.flushWritten())) throw new PreviewError('request_failed')
    if (this.closed || !this.isLiveHostId(hostId)) throw new PreviewError('session_closed')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async chooseNode(
    request: Extract<ParsedRequest, { action: 'relayPreference' | 'measureNodes' }>,
  ): Promise<WireHostsSnapshot> {
    if (!this.started || !this.settings || !this.lastBody?.relayNodes?.length || !this.ctx.cloud())
      throw new PreviewError('operation_restricted')
    if (
      this.revision !== request.expectedRevision ||
      !this.relayProjection().nodes?.official.length
    )
      throw new PreviewError('conflict')
    const client = this.hub.client()
    if (request.action === 'measureNodes') {
      if (!(client.options.relay?.regions ?? client.options.relay?.discovered)?.measureClientRelays)
        throw new PreviewError('operation_restricted')
      await client.measureRelays()
    } else {
      const id = request.selection
      if (id !== null && !this.lastBody.relayNodes.some((node) => node.id === id))
        throw new PreviewError('invalid_request')
      const next = id === null ? 'auto' : 'official:' + id
      await this.settings.mutate((current) => {
        const { nodes } = this.relayProjection()
        if (
          this.closed ||
          !nodes ||
          this.revision !== request.expectedRevision ||
          (id !== null && !nodes.official.some((node) => node.id === id))
        )
          throw new PreviewError('conflict')
        return { ...current, remote: { ...current.remote, relayPreference: next } }
      })
      client.setRelayPreference(next)
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async removeHost(hostId: string, expectedRevision: number): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (!this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    if (!this.isLiveHostId(hostId)) {
      throw new PreviewError('conflict')
    }
    const removed = await this.hub.client().remove(hostId)
    if (!removed) {
      throw new PreviewError('conflict')
    }
    this.clearFilesScopeForHost(hostId)
    this.watchedRemoteDeviceHosts.delete(hostId)
    this.watchedWorkspaceHosts.delete(hostId)
    if (this.activeRemotePairHost === hostId) this.activeRemotePairHost = null
    this.fleetTopology.invalidateHost(hostId)
    this.fleetTopology.syncOnline(this.onlineHostGenerations())
    this.workspace.forgetHost(hostId)
    if (this.activePairing?.addedHostId === hostId) {
      this.activePairing = null
    }
    const snapshot = this.commitSnapshot(this.buildBody(), true)!
    if (snapshot.hosts.some((host) => host.id === hostId)) {
      throw new PreviewError('request_failed')
    }
    return snapshot
  }

  private async enableRelay(expectedRevision: number): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    const op = ++this.relayOpSeq
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    await relay.enable()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async refreshRelay(): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    const op = ++this.relayOpSeq
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    const current = this.readOptionalRelaySnapshot()
    if (!current?.enabled) {
      throw new PreviewError('operation_restricted')
    }
    await relay.refresh()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (op !== this.relayOpSeq) throw new PreviewError('conflict')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private disableRelay(): WireHostsSnapshot {
    const relay = this.requireRelay()
    ++this.relayOpSeq
    this.shownRelayCandidateIds.clear()
    this.suppressEmit = true
    try {
      relay.disable()
      const current = this.activePairing
      if (current && current.mode === 'relay' && isPairingInFlight(current)) {
        this.activePairing = {
          pairId: current.pairId,
          mode: 'relay',
          phase: 'cancelled',
        }
        if (this.started) {
          try {
            this.hub.client().closePairing(current.pairId)
          } catch {
            // Best-effort cancellation of in-flight relay pairing on explicit stop.
          }
        }
      }
      if (this.activeConnectAll) {
        for (const entry of this.activeConnectAll.entries) {
          if (entry.phase === 'connecting' || entry.phase === 'confirm') {
            entry.phase = 'cancelled'
            if (this.started) {
              try {
                this.hub.client().closePairing(entry.pairId)
              } catch {
                // Best-effort cancellation of in-flight batch pairing on explicit stop.
              }
            }
          }
        }
      }
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async pairRelay(
    candidateId: string,
    expectedRevision: number,
  ): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    if (isPairingInFlight(this.activePairing) || this.isConnectAllInFlight()) {
      throw new PreviewError('session_busy')
    }
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const currentRelay = this.readOptionalRelaySnapshot()
    if (!currentRelay?.enabled) {
      throw new PreviewError('operation_restricted')
    }
    if (!this.shownRelayCandidateIds.has(candidateId)) {
      throw new PreviewError('not_found')
    }
    if (!currentRelay.candidates.some((candidate) => candidate.id === candidateId)) {
      throw new PreviewError('conflict')
    }
    const pairId = ++this.nextPairId
    const previous = this.activePairing
    // Set activePairing before invoking relay.pair() so synchronous pairing callbacks are captured.
    this.activePairing = {
      pairId,
      mode: 'relay',
      phase: 'connecting',
    }
    this.suppressEmit = true
    try {
      relay.pair(pairId, candidateId, DEVICE_MODEL)
    } catch (error) {
      this.activePairing = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async pairRelayAll(
    expectedRevision: number,
    requestedIds?: string[],
  ): Promise<WireHostsSnapshot> {
    const relay = this.requireRelay()
    if (isPairingInFlight(this.activePairing) || this.isConnectAllInFlight()) {
      throw new PreviewError('session_busy')
    }
    await this.ensureStarted()
    if (this.closed) throw new PreviewError('operation_restricted')
    if (this.revision === 0 || expectedRevision !== this.revision) {
      throw new PreviewError('conflict')
    }
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const currentRelay = this.readOptionalRelaySnapshot()
    if (!currentRelay?.enabled) {
      throw new PreviewError('operation_restricted')
    }
    const byId = new Map(currentRelay.candidates.map((c) => [c.id, c]))
    const selected: WireRelayCandidate[] = []
    if (requestedIds) {
      for (const candidateId of requestedIds) {
        if (!this.shownRelayCandidateIds.has(candidateId)) {
          throw new PreviewError('not_found')
        }
        const candidate = byId.get(candidateId)
        if (!candidate) {
          throw new PreviewError('conflict')
        }
        selected.push(candidate)
      }
    } else {
      for (const candidate of currentRelay.candidates) {
        if (this.shownRelayCandidateIds.has(candidate.id)) {
          selected.push(candidate)
          if (selected.length >= MAX_GROUP_HOSTS) break
        }
      }
    }
    if (selected.length === 0) {
      throw new PreviewError('operation_restricted')
    }

    const pairs = selected.map((candidate) => ({
      candidate,
      pairId: ++this.nextPairId,
    }))
    const batch: ActiveConnectAll = {
      id: ++this.nextConnectAllId,
      entries: pairs.map(({ candidate, pairId }) => ({
        candidateId: candidate.id,
        name: candidate.name,
        platform: candidate.platform,
        pairId,
        phase: 'connecting',
      })),
      relayIds: new Map(),
      transcripts: new Map(),
    }
    const previous = this.activeConnectAll
    this.activeConnectAll = batch
    this.suppressEmit = true
    try {
      if (typeof relay.pairGroup === 'function' && pairs.length >= 2) {
        const mapped = await relay.pairGroup(
          pairs.map((p) => ({ pairId: p.pairId, candidateId: p.candidate.id })),
          DEVICE_MODEL,
        )
        for (const [pairId, relayId] of mapped.entries()) {
          batch.relayIds.set(pairId, relayId)
        }
        this.maybeComputeConnectAllGroupCode(batch)
      } else {
        for (const { pairId, candidate } of pairs) {
          relay.pair(pairId, candidate.id, DEVICE_MODEL)
        }
      }
    } catch (error) {
      for (const { pairId } of pairs) {
        try {
          this.hub.client().closePairing(pairId)
        } catch {
          // Best-effort rollback on partial failure.
        }
      }
      this.activeConnectAll = previous
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async matchPairing(
    pairId: number,
    match: boolean,
    reverse: boolean,
  ): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const client = this.hub.client()
    if (typeof client.matchPairing !== 'function') {
      throw new PreviewError('unsupported_op')
    }
    if (
      this.activePairing &&
      this.activePairing.pairId === pairId &&
      this.activePairing.mode === 'relay' &&
      this.activePairing.phase === 'confirm'
    ) {
      client.matchPairing(pairId, match, reverse)
      this.activePairing = match
        ? { ...this.activePairing, matched: true }
        : { pairId, mode: 'relay', phase: 'cancelled' }
      return this.commitSnapshot(this.buildBody(), true)!
    }
    const entry = this.activeConnectAll?.entries.find((item) => item.pairId === pairId)
    if (entry && entry.phase === 'confirm') {
      client.matchPairing(pairId, match, reverse)
      if (match) {
        entry.matched = true
      } else {
        entry.phase = 'cancelled'
      }
      return this.commitSnapshot(this.buildBody(), true)!
    }
    throw new PreviewError('not_found')
  }

  private async matchPairingAll(match: boolean): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const batch = this.activeConnectAll
    if (!batch) throw new PreviewError('not_found')
    const client = this.hub.client()
    if (typeof client.matchPairing !== 'function') {
      throw new PreviewError('unsupported_op')
    }
    let touched = 0
    for (const entry of batch.entries) {
      if (entry.phase !== 'confirm') continue
      if (match && entry.matched) continue
      client.matchPairing(entry.pairId, match, false)
      touched += 1
      if (match) {
        entry.matched = true
      } else {
        entry.phase = 'cancelled'
      }
    }
    if (touched === 0) throw new PreviewError('conflict')
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async cancelPairingAll(): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const batch = this.activeConnectAll
    if (!batch) throw new PreviewError('not_found')
    for (const entry of batch.entries) {
      if (entry.phase === 'connecting' || entry.phase === 'confirm') {
        entry.phase = 'cancelled'
        try {
          this.hub.client().closePairing(entry.pairId)
        } catch {
          // Best-effort cancellation.
        }
      }
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async dismissPairingAll(): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.isConnectAllInFlight()) {
      throw new PreviewError('session_busy')
    }
    this.activeConnectAll = null
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async listWslDistros(): Promise<WireWslDistrosReply> {
    await this.ensureStarted()
    const client = this.hub.client() as unknown as WslHostClientLike
    const known = typeof client.knownHosts === 'function' ? client.knownHosts() : []
    return await this.wsl.listDistros(known)
  }

  private async addWslDistro(distro: string, startup: WslStartupMode): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    if (this.readIdentityStatus().keyFailed) {
      throw new PreviewError('host_start_failed')
    }
    const client = this.hub.client() as unknown as WslHostClientLike
    const pairId = ++this.nextPairId
    this.suppressEmit = true
    try {
      this.wsl.startAdd(client, pairId, distro, startup, DEVICE_MODEL)
    } finally {
      this.suppressEmit = false
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async cancelWslAdd(pairId: number): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    const client = this.hub.client() as unknown as WslHostClientLike
    if (!this.wsl.cancelAdd(client, pairId)) {
      throw new PreviewError('not_found')
    }
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async dismissWslAdd(distro?: string): Promise<WireHostsSnapshot> {
    await this.ensureStarted()
    this.wsl.dismissAdd(distro)
    return this.commitSnapshot(this.buildBody(), true)!
  }

  private async readSshConfig(): Promise<WireSshConfigReply> {
    await this.ensureStarted()
    const client = this.hub.client() as unknown as SshHostClientLike
    const known = typeof client.knownHosts === 'function' ? client.knownHosts() : []
    return this.ssh.readConfig(known)
  }

  private async manageSshHost(
    hostId: string,
    action: WireSshManageReply['action'],
    manageAction: { kind: 'address'; address: SshAddress } | { kind: 'uninstall'; data: boolean },
  ): Promise<WireSshManageReply> {
    await this.ensureStarted()
    if (this.revision === 0 || !this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    const client = this.hub.client()
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (!detail?.ssh || detail.removed) {
      throw new PreviewError('operation_restricted')
    }
    const reply = await this.ssh.manage(
      client as unknown as SshHostClientLike,
      hostId,
      action,
      manageAction,
    )
    if (reply.ok && action === 'uninstallSsh') {
      this.clearFilesScopeForHost(hostId)
      this.watchedRemoteDeviceHosts.delete(hostId)
      this.watchedWorkspaceHosts.delete(hostId)
      if (this.activeRemotePairHost === hostId) this.activeRemotePairHost = null
      this.fleetTopology.invalidateHost(hostId)
      this.fleetTopology.syncOnline(this.onlineHostGenerations())
      this.workspace.forgetHost(hostId)
      this.remoteAdmin.onHostClosed(hostId)
    }
    this.emitIfChanged()
    return reply
  }

  private async manageWslHost(
    hostId: string,
    action: WireWslManageReply['action'],
    manageAction:
      | { kind: 'wake' }
      | { kind: 'disconnect' }
      | { kind: 'startup'; startup: WslStartupMode }
      | { kind: 'uninstall'; data: boolean },
  ): Promise<WireWslManageReply> {
    await this.ensureStarted()
    if (this.revision === 0 || !this.shownHostIds.has(hostId)) {
      throw new PreviewError('not_found')
    }
    const client = this.hub.client()
    const detail = typeof client.statusOf === 'function' ? client.statusOf(hostId) : null
    if (!detail?.wsl || detail.removed) {
      throw new PreviewError('operation_restricted')
    }
    const reply = await this.wsl.manage(
      client as unknown as WslHostClientLike,
      hostId,
      action,
      manageAction,
    )
    if (reply.ok && (action === 'disconnectWsl' || action === 'uninstallWsl')) {
      this.clearFilesScopeForHost(hostId)
      this.watchedRemoteDeviceHosts.delete(hostId)
      if (this.activeRemotePairHost === hostId) this.activeRemotePairHost = null
      this.fleetTopology.invalidateHost(hostId)
      this.fleetTopology.syncOnline(this.onlineHostGenerations())
      if (action === 'uninstallWsl') {
        this.watchedWorkspaceHosts.delete(hostId)
        this.workspace.forgetHost(hostId)
      } else {
        this.workspace.invalidateHost(hostId, null)
      }
      this.remoteAdmin.onHostClosed(hostId)
    }
    this.emitIfChanged()
    return reply
  }

  private requireShownHostForAdmin(hostId: string): void {
    if (!this.started || !this.shownHostIds.has(hostId)) {
      throw new PreviewError('operation_restricted')
    }
  }

  private setFleetTopology(active: boolean): WireFleetTopologyReply {
    // Never start RemoteHub or open new connections; only poll already-online hosts.
    const changed = this.fleetTopology.setActive(active, this.onlineHostGenerations())
    if (changed) {
      this.emitIfChanged()
    }
    return { active }
  }

  async handle(
    id: number,
    _token: number,
    data: unknown,
  ): Promise<
    | WireHostsSnapshot
    | WireSshHostReply
    | HostSettingsView
    | FleetView
    | HostFilesView
    | WireFleetTopologyReply
    | WorkspacePageResponse
    | WireWslDistrosReply
    | WireWslManageReply
    | WireSshConfigReply
    | WireSshManageReply
    | WireRemoteDevicesSnapshot
    | WireRemoteDeviceActivityReply
    | WireRemotePairSession
    | WireRemotePairShortCodeReply
    | { action: 'remoteRemoveDevice'; hostId: string; deviceId: string; removed: boolean }
  > {
    if (this.closed) throw new PreviewError('operation_restricted')
    this.used = true
    this.inFlightOps++
    try {
      return await this.handleTracked(id, data)
    } finally {
      this.inFlightOps--
    }
  }

  private async handleTracked(
    id: number,
    data: unknown,
  ): Promise<
    | WireHostsSnapshot
    | WireSshHostReply
    | HostSettingsView
    | FleetView
    | HostFilesView
    | WireFleetTopologyReply
    | WorkspacePageResponse
    | WireWslDistrosReply
    | WireWslManageReply
    | WireSshConfigReply
    | WireSshManageReply
    | WireRemoteDevicesSnapshot
    | WireRemoteDeviceActivityReply
    | WireRemotePairSession
    | WireRemotePairShortCodeReply
    | { action: 'remoteRemoveDevice'; hostId: string; deviceId: string; removed: boolean }
  > {
    if (!Number.isSafeInteger(id) || id < 0) throw new PreviewError('invalid_session_id')
    if (isRecord(data) && (data.action === 'setSshPolicy' || data.action === 'sshRunningWork')) {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      const hostId = parseHostIdParam(data.hostId)
      this.requireShownHostForAdmin(hostId)
      try {
        const reply = await handleSshHost(this.hub, this.shownHostIds, hostId, data)
        if (this.closed || !this.shownHostIds.has(hostId)) throw new PreviewError('session_closed')
        if (reply.action === 'setSshPolicy' && reply.ok) this.emitIfChanged()
        return reply
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'workspacePage') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      try {
        const response = await this.workspace.handle(data)
        this.watchedWorkspaceHosts.add(response.hostId)
        return response
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'fleetUpdates') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      try {
        return await this.fleet.handle(parseHostIdParam(data.hostId), data)
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'hostFiles') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      try {
        const view = await this.files.handle(data, this.shownHostIds)
        if (this.closed || !this.shownHostIds.has(view.hostId))
          throw new PreviewError('session_closed')
        if (view.kind === 'closed') {
          this.activeFilesScope = null
          this.activeTransfer = false
        } else {
          this.activeFilesScope = { hostId: view.hostId, generation: view.generation }
          if (view.kind === 'released') {
            this.activeTransfer = false
          } else if (
            view.kind !== 'directory' &&
            view.kind !== 'preview' &&
            view.kind !== 'changed'
          ) {
            this.activeTransfer = true
          }
        }
        return view
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    if (isRecord(data) && data.action === 'hostSettings') {
      if (id !== 0) throw new PreviewError('invalid_session_id')
      checkAllowedKeys(data, new Set(['action', 'hostId', 'section', 'edit']))
      const hostId = parseHostIdParam(data.hostId)
      if (!this.shownHostIds.has(hostId)) throw new PreviewError('operation_restricted')
      try {
        const view = await readHostSettings(this.hub, hostId, data.section, data.edit, sanitizeText)
        if (this.closed || !this.shownHostIds.has(hostId)) throw new PreviewError('session_closed')
        return view
      } catch (error) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
    }
    const request = parseRequest(data)
    if (
      (request.action === 'disconnect' ||
        request.action === 'rename' ||
        request.action === 'renameDevice' ||
        request.action === 'sshAutoUpdate' ||
        request.action === 'hostAddresses' ||
        request.action === 'hostRoute' ||
        request.action === 'relayPreference' ||
        request.action === 'measureNodes' ||
        request.action === 'enableRelay' ||
        request.action === 'refreshRelay' ||
        request.action === 'disableRelay' ||
        request.action === 'pairRelay' ||
        request.action === 'pairRelayAll' ||
        request.action === 'matchPairing' ||
        request.action === 'matchPairingAll' ||
        request.action === 'cancelPairingAll' ||
        request.action === 'dismissPairingAll' ||
        request.action === 'sshConfig' ||
        request.action === 'changeSsh' ||
        request.action === 'uninstallSsh' ||
        request.action === 'wslDistros' ||
        request.action === 'addWsl' ||
        request.action === 'cancelWslAdd' ||
        request.action === 'dismissWslAdd' ||
        request.action === 'wakeWsl' ||
        request.action === 'disconnectWsl' ||
        request.action === 'setWslStartup' ||
        request.action === 'uninstallWsl' ||
        request.action === 'remoteDevices' ||
        request.action === 'remoteDeviceActivity' ||
        request.action === 'remoteRenameDevice' ||
        request.action === 'remoteRemoveDevice' ||
        request.action === 'remotePairStart' ||
        request.action === 'remotePairAnswer' ||
        request.action === 'remotePairClose' ||
        request.action === 'remotePairShortCode' ||
        request.action === 'fleetTopology') &&
      id !== 0
    ) {
      throw new PreviewError('invalid_session_id')
    }
    try {
      switch (request.action) {
        case 'list':
        case 'refresh':
          await this.ensureStarted()
          if (this.fleetTopology.isActive()) {
            this.fleetTopology.syncOnline(this.onlineHostGenerations())
          }
          return this.commitSnapshot(this.buildBody(), true)!
        case 'sshAutoUpdate':
          return await this.setSshAutoUpdate(request.expectedRevision, request.enabled)
        case 'hostAddresses':
        case 'hostRoute':
          return await this.saveRoute(request)
        case 'relayPreference':
        case 'measureNodes':
          return await this.chooseNode(request)
        case 'pair':
          return await this.startLinkPairing(request.link)
        case 'updateRelay':
          return await this.startLinkPairing(request.link, request)
        case 'addSsh':
          return await this.startSshAdd(request.address)
        case 'sshConfig':
          return await this.readSshConfig()
        case 'changeSsh':
          return await this.manageSshHost(request.hostId, 'changeSsh', {
            kind: 'address',
            address: request.address,
          })
        case 'uninstallSsh':
          return await this.manageSshHost(request.hostId, 'uninstallSsh', {
            kind: 'uninstall',
            data: request.data,
          })
        case 'cancelPairing':
          return await this.cancelPairing(request.pairId)
        case 'dismissPairing':
          return await this.dismissPairing()
        case 'reconnect':
          return await this.reconnectHost(request.hostId)
        case 'disconnect':
          return await this.disconnectHost(request.hostId, request.expectedRevision)
        case 'rename':
        case 'renameDevice':
          return await this.renameHost(request)
        case 'remove':
          return await this.removeHost(request.hostId, request.expectedRevision)
        case 'enableRelay':
          return await this.enableRelay(request.revision)
        case 'refreshRelay':
          return await this.refreshRelay()
        case 'disableRelay':
          return this.disableRelay()
        case 'pairRelay':
          return await this.pairRelay(request.candidateId, request.revision)
        case 'pairRelayAll':
          return await this.pairRelayAll(request.revision, request.candidateIds)
        case 'matchPairing':
          return await this.matchPairing(request.pairId, request.match, request.reverse)
        case 'matchPairingAll':
          return await this.matchPairingAll(request.match)
        case 'cancelPairingAll':
          return await this.cancelPairingAll()
        case 'dismissPairingAll':
          return await this.dismissPairingAll()
        case 'wslDistros':
          return await this.listWslDistros()
        case 'addWsl':
          return await this.addWslDistro(request.distro, request.startup)
        case 'cancelWslAdd':
          return await this.cancelWslAdd(request.pairId)
        case 'dismissWslAdd':
          return await this.dismissWslAdd(request.distro)
        case 'wakeWsl':
          return await this.manageWslHost(request.hostId, 'wakeWsl', { kind: 'wake' })
        case 'disconnectWsl':
          return await this.manageWslHost(request.hostId, 'disconnectWsl', { kind: 'disconnect' })
        case 'setWslStartup':
          return await this.manageWslHost(request.hostId, 'setWslStartup', {
            kind: 'startup',
            startup: request.startup,
          })
        case 'uninstallWsl':
          return await this.manageWslHost(request.hostId, 'uninstallWsl', {
            kind: 'uninstall',
            data: request.data,
          })
        case 'remoteDevices': {
          this.requireShownHostForAdmin(request.hostId)
          const snapshot = await this.remoteAdmin.readDevices(request.hostId)
          this.watchedRemoteDeviceHosts.add(request.hostId)
          return snapshot
        }
        case 'remoteDeviceActivity':
          this.requireShownHostForAdmin(request.hostId)
          return await this.remoteAdmin.readDeviceActivity(request.hostId, request.deviceId)
        case 'remoteRenameDevice':
          this.requireShownHostForAdmin(request.hostId)
          return await this.remoteAdmin.renameDevice(request.hostId, request.deviceId, request.name)
        case 'remoteRemoveDevice':
          this.requireShownHostForAdmin(request.hostId)
          return await this.remoteAdmin.removeSelfDevice(request.hostId, request.deviceId, true)
        case 'remotePairStart': {
          this.requireShownHostForAdmin(request.hostId)
          const session = await this.remoteAdmin.startPair(request.hostId)
          this.activeRemotePairHost =
            session.phase !== 'void' && session.phase !== 'added' ? request.hostId : null
          return session
        }
        case 'remotePairAnswer': {
          this.requireShownHostForAdmin(request.hostId)
          const session = await this.remoteAdmin.answerPair(
            request.hostId,
            request.codeId,
            request.add,
            request.name,
            request.attempt,
          )
          if (
            this.activeRemotePairHost === request.hostId &&
            (session.phase === 'void' || session.phase === 'added')
          ) {
            this.activeRemotePairHost = null
          }
          return session
        }
        case 'remotePairClose': {
          this.requireShownHostForAdmin(request.hostId)
          const session = await this.remoteAdmin.closePair(request.hostId, request.codeId)
          if (this.activeRemotePairHost === request.hostId) this.activeRemotePairHost = null
          return session
        }
        case 'remotePairShortCode':
          this.requireShownHostForAdmin(request.hostId)
          return await this.remoteAdmin.createShortCode(request.hostId, request.codeId)
        case 'fleetTopology':
          return this.setFleetTopology(request.active)
      }
    } catch (error) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  async close(): Promise<void> {
    if (this.closed) return
    this.closed = true
    this.fleet.close()
    this.fleetTopology.close()
    this.workspace.close()
    ++this.relayOpSeq
    this.shownRelayCandidateIds.clear()
    const inFlightPairId =
      !this.redeeming && isPairingInFlight(this.activePairing) ? this.activePairing!.pairId : null
    const inFlightBatchPairIds = this.activeConnectAll
      ? this.activeConnectAll.entries
          .filter((entry) => entry.phase === 'connecting' || entry.phase === 'confirm')
          .map((entry) => entry.pairId)
      : []
    this.redeeming?.abort()
    this.redeeming = null
    this.activePairing = null
    this.activeConnectAll = null
    this.activeFilesScope = null
    this.activeTransfer = false
    this.activeRemotePairHost = null
    this.watchedRemoteDeviceHosts.clear()
    this.watchedWorkspaceHosts.clear()
    this.unsubscribe?.()
    this.unsubscribe = null
    const relay = this.getRelay()
    if (relay) {
      try {
        relay.disable()
      } catch {
        // Best-effort relay cleanup during shutdown.
      }
    }
    const client = this.started ? this.hub.client() : null
    this.wsl.close(client as unknown as WslHostClientLike | null)
    if (inFlightPairId !== null && client) {
      try {
        client.closePairing(inFlightPairId)
      } catch {
        // Best-effort cleanup during shutdown.
      }
    }
    for (const pairId of inFlightBatchPairIds) {
      if (!client) break
      try {
        client.closePairing(pairId)
      } catch {
        // Best-effort cleanup during shutdown.
      }
    }
    await this.remoteAdmin.close()
    await this.files.close()
  }
}
