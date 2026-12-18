// Live model providers service for GPUI --live mode (`providers.*`, `agentProviders.*`).
// Projects only safe, credential-free metadata and requires explicit confirmation on all
// binding, default-route, discovery-import, and probe mutations.
import { randomUUID } from 'node:crypto'
import { isDeepStrictEqual } from 'node:util'
import type { AgentStatus, HostEvent } from '@shared/agent-host'
import {
  resolveProviderRoute,
  supportedProtocolsForHarness,
  supportsModelProviders,
  type AgentDefaultProviderChoice,
  type AgentProviderBinding,
  type AgentProviderSelectionInput,
  type AgentProvidersConfig,
  type DiscoveredConfigProvider,
  type ProviderRoute,
} from '@shared/agent-providers'
import { harnessOf, isAgentId, sortAgentIds, type AgentId, type HarnessId } from '@shared/agents'
import {
  PROVIDER_ID_RE,
  PROVIDER_MAX_MODEL_ID_CHARS,
  PROVIDER_MAX_MODELS,
  PROVIDER_MAX_NAME_CHARS,
  PROVIDER_MAX_URL_CHARS,
  PROVIDER_PROTOCOLS,
  isLocalEndpoints,
  isLoopbackUrl,
  isProviderAuthKind,
  isProviderProtocol,
  providerProtocols,
  type ModelProvider,
  type ProviderAuthKind,
  type ProviderConnectionState,
  type ProviderEndpoints,
  type ProviderErrorKind,
  type ProviderKind,
  type ProviderModel,
  type ProviderModelSource,
  type ProviderProtocol,
  type ProviderProtocolProbeStatus,
  type ProviderTestOutcome,
} from '@shared/providers'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const LIST_KEYS = new Set(['action'])
const BIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed', 'convert'])
const UNBIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed'])
const SET_DEFAULT_KEYS = new Set(['action', 'agentId', 'target', 'confirmed'])
const SET_CONVERT_KEYS = new Set(['action', 'agentId', 'providerId', 'convert', 'confirmed'])
const IMPORT_DISCOVERED_KEYS = new Set(['action', 'opaqueId', 'confirmed'])
const PROBE_PROVIDER_KEYS = new Set(['action', 'providerId', 'confirmed'])
const DEFAULT_OFFICIAL_KEYS = new Set(['kind'])
const DEFAULT_PROVIDER_KEYS = new Set(['kind', 'providerId', 'model'])

const MAX_PROVIDERS = 128
const MAX_AGENTS = 64
const MAX_DISCOVERED = 64
const MAX_FILENAME_CHARS = 128
const CURRENCY_RE = /^[A-Z]{3}$/
const OPAQUE_DISCOVERED_ID_RE = /^disc_[a-f0-9-]{36}$/

const PROVIDER_KINDS: ReadonlySet<string> = new Set<ProviderKind>([
  'preset',
  'custom',
  'local',
  'plugin',
])
const CONNECTION_STATES: ReadonlySet<string> = new Set<ProviderConnectionState>([
  'unknown',
  'connected',
  'unreachable',
  'auth_error',
  'error',
])
const ERROR_KINDS: ReadonlySet<string> = new Set<ProviderErrorKind>([
  'auth_invalid',
  'auth_forbidden',
  'insufficient_balance',
  'rate_limited',
  'invalid_address',
  'timeout',
  'not_running',
  'error',
])
const PROBE_STATUSES: ReadonlySet<string> = new Set<ProviderProtocolProbeStatus>([
  'ok',
  'error',
  'skipped',
  'unsupported',
])
const MODEL_SOURCES: ReadonlySet<string> = new Set<ProviderModelSource>([
  'preset',
  'synced',
  'custom',
])
const TEST_OUTCOMES: ReadonlySet<string> = new Set<ProviderTestOutcome>([
  'ok',
  'no_models_endpoint',
  'auth_error',
  'unreachable',
  'error',
])

type ParsedDefaultTarget =
  { kind: 'official' } | { kind: 'provider'; providerId: string; model?: string } | null

type ParsedRequest =
  | { action: 'list' | 'refresh' | 'discover' }
  | { action: 'bind'; agentId: AgentId; providerId: string; convert?: boolean }
  | { action: 'unbind'; agentId: AgentId; providerId: string }
  | { action: 'setDefault'; agentId: AgentId; target: ParsedDefaultTarget }
  | { action: 'setConvert'; agentId: AgentId; providerId: string; convert: boolean }
  | { action: 'importDiscovered'; opaqueId: string }
  | { action: 'probeProvider'; providerId: string }

export interface WireProviderModel {
  id: string
  name?: string
  enabled: boolean
  recommended?: boolean
  reasoning?: boolean
  contextWindow: number | null
  source: ProviderModelSource
  missingUpstream?: boolean
  protocols?: ProviderProtocol[]
}

export interface WireProtocolStatus {
  protocol: ProviderProtocol
  status: ProviderProtocolProbeStatus
  latencyMs: number | null
}

export interface WireProviderBalance {
  total: number | null
  currency: string
  unlimited?: boolean
  scope?: 'account' | 'key'
}

export interface WireProvider {
  id: string
  name: string
  kind: ProviderKind
  isLocal: boolean
  hostLabel: string | null
  protocols: ProviderProtocol[]
  authKind: ProviderAuthKind
  keyConfigured: boolean
  status: ProviderConnectionState
  errorKind: ProviderErrorKind | null
  checkedAt: number | null
  latencyMs: number | null
  protocolStatuses: WireProtocolStatus[]
  balance: WireProviderBalance | null
  enabledModelCount: number
  totalModelCount: number
  models: WireProviderModel[]
}

export type WireProviderRoute =
  | { kind: 'direct'; protocol: ProviderProtocol }
  | { kind: 'convert'; agentProtocol: ProviderProtocol; upstreamProtocol: ProviderProtocol }
  | {
      kind: 'unavailable'
      reason:
        'unsupported-agent' | 'no-endpoints' | 'conversion-disabled' | 'no-compatible-protocol'
      agentProtocol?: ProviderProtocol
      upstreamProtocol?: ProviderProtocol
    }

export interface WireAgentBinding {
  providerId: string
  mainModel?: string
  fastModel?: string
  subagentModel?: string
  contextWindow?: number
  convert: boolean
  terminalEnabled: boolean
  route: WireProviderRoute
}

export type WireDefaultSelection =
  { kind: 'official' } | { kind: 'provider'; providerId: string; model?: string }

export interface WireAgentProviderOption {
  providerId: string
  route: WireProviderRoute
}

export interface WireAgentProviders {
  agentId: AgentId
  name: string
  harnessId: HarnessId
  supportedProtocols: ProviderProtocol[]
  officialDisabled: boolean
  defaultSelection: WireDefaultSelection | null
  bindings: WireAgentBinding[]
  compatibleProviders: WireAgentProviderOption[]
}

export interface WireDiscoveredProvider {
  opaqueId: string
  agentId: AgentId
  agentName: string
  sourceFileName: string
  protocol: ProviderProtocol
  hostLabel: string
  isLocal: boolean
  keyFound: boolean
  authKind: ProviderAuthKind
  displayName: string
  model?: string
  matchedProviderId?: string
  matchedProviderName?: string
}

export interface WireProvidersSnapshot {
  revision: number
  providers: WireProvider[]
  agents: WireAgentProviders[]
  discoveredChecked: boolean
  discovered: WireDiscoveredProvider[]
}

interface StoredDiscoveredEntry {
  opaqueId: string
  agentId: AgentId
  discoveredId: string
  protocol: ProviderProtocol
  hostLabel: string
  isLocal: boolean
  sourceFileName: string
  defaultName: string
  wire: WireDiscoveredProvider
}

type SnapshotBody = Omit<WireProvidersSnapshot, 'revision'>

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function hasControlOrSurrogate(value: string): boolean {
  return /[\p{Cc}\ud800-\udfff]/u.test(value)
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

function parseAgentIdParam(value: unknown): AgentId {
  if (typeof value !== 'string' || !isAgentId(value)) {
    throw new PreviewError('invalid_request')
  }
  const harness = harnessOf(value)
  if (harness === 'fake-agent' || !supportsModelProviders(harness)) {
    throw new PreviewError('operation_restricted')
  }
  return value
}

function parseProviderIdParam(value: unknown): string {
  if (typeof value !== 'string' || !PROVIDER_ID_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOpaqueDiscoveredIdParam(value: unknown): string {
  if (typeof value !== 'string' || !OPAQUE_DISCOVERED_ID_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseOptionalModelParam(value: unknown): string | undefined {
  if (value === undefined || value === null) return undefined
  if (typeof value !== 'string') throw new PreviewError('invalid_request')
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > PROVIDER_MAX_MODEL_ID_CHARS || hasControlOrSurrogate(trimmed)) {
    throw new PreviewError('invalid_request')
  }
  return trimmed
}

function parseDefaultTarget(value: unknown): ParsedDefaultTarget {
  if (value === null) return null
  if (!isRecord(value) || !Object.hasOwn(value, 'kind')) {
    throw new PreviewError('invalid_request')
  }
  if (value.kind === 'official') {
    checkAllowedKeys(value, DEFAULT_OFFICIAL_KEYS)
    return { kind: 'official' }
  }
  if (value.kind === 'provider') {
    checkAllowedKeys(value, DEFAULT_PROVIDER_KEYS)
    const providerId = parseProviderIdParam(value.providerId)
    const model = Object.hasOwn(value, 'model') ? parseOptionalModelParam(value.model) : undefined
    return model !== undefined
      ? { kind: 'provider', providerId, model }
      : { kind: 'provider', providerId }
  }
  throw new PreviewError('invalid_request')
}

function parseRequest(data: unknown): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list':
    case 'refresh':
    case 'discover':
      checkAllowedKeys(data, LIST_KEYS)
      return { action: data.action }
    case 'bind': {
      checkAllowedKeys(data, BIND_KEYS)
      requireConfirmed(data)
      const agentId = parseAgentIdParam(data.agentId)
      const providerId = parseProviderIdParam(data.providerId)
      if (Object.hasOwn(data, 'convert') && typeof data.convert !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'bind',
        agentId,
        providerId,
        ...(typeof data.convert === 'boolean' ? { convert: data.convert } : {}),
      }
    }
    case 'unbind': {
      checkAllowedKeys(data, UNBIND_KEYS)
      requireConfirmed(data)
      return {
        action: 'unbind',
        agentId: parseAgentIdParam(data.agentId),
        providerId: parseProviderIdParam(data.providerId),
      }
    }
    case 'setDefault': {
      checkAllowedKeys(data, SET_DEFAULT_KEYS)
      requireConfirmed(data)
      if (!Object.hasOwn(data, 'target')) throw new PreviewError('invalid_request')
      return {
        action: 'setDefault',
        agentId: parseAgentIdParam(data.agentId),
        target: parseDefaultTarget(data.target),
      }
    }
    case 'setConvert': {
      checkAllowedKeys(data, SET_CONVERT_KEYS)
      requireConfirmed(data)
      if (!Object.hasOwn(data, 'convert') || typeof data.convert !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'setConvert',
        agentId: parseAgentIdParam(data.agentId),
        providerId: parseProviderIdParam(data.providerId),
        convert: data.convert,
      }
    }
    case 'importDiscovered': {
      checkAllowedKeys(data, IMPORT_DISCOVERED_KEYS)
      requireConfirmed(data)
      return {
        action: 'importDiscovered',
        opaqueId: parseOpaqueDiscoveredIdParam(data.opaqueId),
      }
    }
    case 'probeProvider': {
      checkAllowedKeys(data, PROBE_PROVIDER_KEYS)
      requireConfirmed(data)
      return {
        action: 'probeProvider',
        providerId: parseProviderIdParam(data.providerId),
      }
    }
    default:
      throw new PreviewError('invalid_request')
  }
}

function sanitizeLine(value: unknown, maxLen: number): string | undefined {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  if (!trimmed || trimmed.length > maxLen || hasControlOrSurrogate(trimmed)) return undefined
  return trimmed
}

function safeNonNegativeInt(value: unknown): number | null {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0 ? value : null
}

function safePositiveInt(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0 ? value : undefined
}

function safeHostLabelFromUrl(raw: unknown): string | null {
  if (typeof raw !== 'string') return null
  const trimmed = raw.trim()
  if (!trimmed || trimmed.length > PROVIDER_MAX_URL_CHARS || hasControlOrSurrogate(trimmed)) {
    return null
  }
  try {
    const parsed = new URL(trimmed)
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null
    if (parsed.username !== '' || parsed.password !== '') return null
    const hostname = parsed.hostname.trim().toLowerCase()
    if (!hostname || hasControlOrSurrogate(hostname)) return null
    return parsed.port ? `${hostname}:${parsed.port}` : hostname
  } catch {
    return null
  }
}

function hasUrlCredentials(raw: unknown): boolean {
  if (typeof raw !== 'string') return false
  try {
    const parsed = new URL(raw.trim())
    return parsed.username !== '' || parsed.password !== ''
  } catch {
    return false
  }
}

function safeSourceFileName(raw: unknown): string {
  if (typeof raw !== 'string') return 'config'
  const trimmed = raw.trim()
  if (!trimmed) return 'config'
  const base = trimmed.slice(Math.max(trimmed.lastIndexOf('/'), trimmed.lastIndexOf('\\')) + 1)
  const clean = sanitizeLine(base, MAX_FILENAME_CHARS)
  return clean && clean !== '.' && clean !== '..' ? clean : 'config'
}

// Extract only host[:port] from HTTP(S) endpoints without credentials, paths, or query params.
function safeHostLabel(endpoints: ProviderEndpoints): string | null {
  for (const proto of PROVIDER_PROTOCOLS) {
    const label = safeHostLabelFromUrl(endpoints[proto])
    if (label) return label
  }
  return null
}

function projectDiscoveredEntry(
  raw: DiscoveredConfigProvider,
  agentId: AgentId,
  agentName: string,
  rawProviders: ReadonlyMap<string, ModelProvider>,
): StoredDiscoveredEntry | null {
  if (!isRecord(raw) || raw.agentId !== agentId) return null
  const discoveredId = sanitizeLine(raw.id, 256)
  if (!discoveredId) return null
  if (!isProviderProtocol(raw.protocol)) return null
  if (hasUrlCredentials(raw.baseUrl)) return null
  const hostLabel = safeHostLabelFromUrl(raw.baseUrl)
  if (!hostLabel) return null
  const sourceFileName = safeSourceFileName(raw.sourceFileName)
  const isLocal =
    raw.isLocal === true || (typeof raw.baseUrl === 'string' && isLoopbackUrl(raw.baseUrl))
  const authKind: ProviderAuthKind = isProviderAuthKind(raw.authKind) ? raw.authKind : 'bearer'
  const keyFound = raw.keyFound === true
  const model = sanitizeLine(raw.model, PROVIDER_MAX_MODEL_ID_CHARS)

  const matchedProvider =
    typeof raw.matchedProviderId === 'string' && rawProviders.has(raw.matchedProviderId)
      ? rawProviders.get(raw.matchedProviderId)
      : undefined
  const matchedProviderName = matchedProvider
    ? (sanitizeLine(matchedProvider.name, PROVIDER_MAX_NAME_CHARS) ?? matchedProvider.id)
    : undefined
  const matchedPresetName = sanitizeLine(raw.matchedPresetName, PROVIDER_MAX_NAME_CHARS)
  const displayName = matchedProviderName ?? matchedPresetName ?? hostLabel
  const opaqueId = `disc_${randomUUID()}`

  const wire: WireDiscoveredProvider = {
    opaqueId,
    agentId,
    agentName,
    sourceFileName,
    protocol: raw.protocol,
    hostLabel,
    isLocal,
    keyFound,
    authKind,
    displayName,
    ...(model ? { model } : {}),
    ...(matchedProvider ? { matchedProviderId: matchedProvider.id, matchedProviderName } : {}),
  }

  return {
    opaqueId,
    agentId,
    discoveredId,
    protocol: raw.protocol,
    hostLabel,
    isLocal,
    sourceFileName,
    defaultName: displayName,
    wire,
  }
}

function projectRoute(route: ProviderRoute): WireProviderRoute {
  if (route.kind === 'direct') {
    return { kind: 'direct', protocol: route.protocol }
  }
  if (route.kind === 'convert') {
    return {
      kind: 'convert',
      agentProtocol: route.agentProtocol,
      upstreamProtocol: route.upstreamProtocol,
    }
  }
  return {
    kind: 'unavailable',
    reason: route.reason,
    ...(route.agentProtocol ? { agentProtocol: route.agentProtocol } : {}),
    ...(route.upstreamProtocol ? { upstreamProtocol: route.upstreamProtocol } : {}),
  }
}

function projectModel(raw: ProviderModel): WireProviderModel | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, PROVIDER_MAX_MODEL_ID_CHARS)
  if (!id) return null
  const name = sanitizeLine(raw.name, PROVIDER_MAX_NAME_CHARS)
  const source: ProviderModelSource =
    typeof raw.source === 'string' && MODEL_SOURCES.has(raw.source)
      ? (raw.source as ProviderModelSource)
      : 'custom'
  const protocols = Array.isArray(raw.protocols)
    ? raw.protocols.filter((item): item is ProviderProtocol => isProviderProtocol(item))
    : undefined
  return {
    id,
    ...(name && name !== id ? { name } : {}),
    enabled: raw.enabled === true,
    ...(raw.recommended === true ? { recommended: true } : {}),
    ...(typeof raw.reasoning === 'boolean' ? { reasoning: raw.reasoning } : {}),
    contextWindow: safePositiveInt(raw.contextWindow) ?? null,
    source,
    ...(raw.missingUpstream === true ? { missingUpstream: true } : {}),
    ...(protocols && protocols.length > 0 ? { protocols } : {}),
  }
}

function projectBalance(provider: ModelProvider): WireProviderBalance | null {
  if (provider.isLocal || !provider.balance || !isRecord(provider.balance)) return null
  if (provider.balance.error) return null
  const currency =
    typeof provider.balance.currency === 'string'
      ? provider.balance.currency.trim().toUpperCase()
      : ''
  if (!CURRENCY_RE.test(currency)) return null
  const total =
    typeof provider.balance.total === 'number' && Number.isFinite(provider.balance.total)
      ? Math.round(provider.balance.total * 100) / 100
      : null
  const unlimited = provider.balance.unlimited === true
  if (total === null && !unlimited) return null
  const scope =
    provider.balance.scope === 'account' || provider.balance.scope === 'key'
      ? provider.balance.scope
      : undefined
  return {
    total,
    currency,
    ...(unlimited ? { unlimited: true } : {}),
    ...(scope ? { scope } : {}),
  }
}

function projectProvider(raw: ModelProvider): WireProvider | null {
  if (!isRecord(raw) || typeof raw.id !== 'string' || !PROVIDER_ID_RE.test(raw.id)) return null
  const name = sanitizeLine(raw.name, PROVIDER_MAX_NAME_CHARS) ?? raw.id
  const kind: ProviderKind =
    typeof raw.kind === 'string' && PROVIDER_KINDS.has(raw.kind)
      ? (raw.kind as ProviderKind)
      : 'custom'
  const endpoints: ProviderEndpoints = isRecord(raw.endpoints)
    ? (raw.endpoints as ProviderEndpoints)
    : {}
  const protocols = providerProtocols({ endpoints })
  const isLocal = raw.isLocal === true || isLocalEndpoints(endpoints)
  const authKind: ProviderAuthKind = isProviderAuthKind(raw.authKind) ? raw.authKind : 'bearer'
  const keyConfigured = isRecord(raw.key) && raw.key.set === true

  const rawStatus = isRecord(raw.status) ? raw.status : undefined
  const status: ProviderConnectionState =
    rawStatus && typeof rawStatus.state === 'string' && CONNECTION_STATES.has(rawStatus.state)
      ? (rawStatus.state as ProviderConnectionState)
      : 'unknown'
  const errorKind: ProviderErrorKind | null =
    rawStatus && typeof rawStatus.errorKind === 'string' && ERROR_KINDS.has(rawStatus.errorKind)
      ? (rawStatus.errorKind as ProviderErrorKind)
      : null
  const checkedAt = rawStatus ? safeNonNegativeInt(rawStatus.checkedAt) : null
  const latencyMs = rawStatus ? safeNonNegativeInt(rawStatus.latencyMs) : null

  const protocolStatuses: WireProtocolStatus[] = []
  const rawProbes = rawStatus && isRecord(rawStatus.protocols) ? rawStatus.protocols : undefined
  if (rawProbes) {
    for (const proto of PROVIDER_PROTOCOLS) {
      const probe = rawProbes[proto]
      if (
        !isRecord(probe) ||
        typeof probe.status !== 'string' ||
        !PROBE_STATUSES.has(probe.status)
      ) {
        continue
      }
      protocolStatuses.push({
        protocol: proto,
        status: probe.status as ProviderProtocolProbeStatus,
        latencyMs: safeNonNegativeInt(probe.latencyMs),
      })
    }
  }

  const models: WireProviderModel[] = []
  const seenModels = new Set<string>()
  if (Array.isArray(raw.models)) {
    for (const item of raw.models.slice(0, PROVIDER_MAX_MODELS)) {
      const projected = projectModel(item)
      if (!projected || seenModels.has(projected.id)) continue
      seenModels.add(projected.id)
      models.push(projected)
    }
  }
  const enabledModelCount = models.filter((m) => m.enabled && !m.missingUpstream).length

  return {
    id: raw.id,
    name,
    kind,
    isLocal,
    hostLabel: safeHostLabel(endpoints),
    protocols,
    authKind,
    keyConfigured,
    status,
    errorKind,
    checkedAt,
    latencyMs,
    protocolStatuses,
    balance: projectBalance({ ...raw, isLocal }),
    enabledModelCount,
    totalModelCount: models.length,
    models,
  }
}

function isVisibleSupportedAgent(status: AgentStatus | undefined): status is AgentStatus {
  if (!status || !isRecord(status) || !isAgentId(status.id)) return false
  const harness = harnessOf(status.id)
  if (harness === 'fake-agent' || status.harnessId === 'fake-agent') return false
  if (!supportsModelProviders(harness)) return false
  return status.registered !== false && !status.uninstalled && !status.hidden && !status.disabled
}

function projectBinding(
  harnessId: HarnessId,
  binding: AgentProviderBinding,
  provider: ModelProvider,
): WireAgentBinding {
  const mainModel = sanitizeLine(binding.mainModel, PROVIDER_MAX_MODEL_ID_CHARS)
  const fastModel = sanitizeLine(binding.fastModel, PROVIDER_MAX_MODEL_ID_CHARS)
  const subagentModel = sanitizeLine(binding.subagentModel, PROVIDER_MAX_MODEL_ID_CHARS)
  const contextWindow = safePositiveInt(binding.contextWindow)
  const convert = binding.convert !== false
  const route = resolveProviderRoute(harnessId, provider, { convert })
  return {
    providerId: provider.id,
    ...(mainModel ? { mainModel } : {}),
    ...(fastModel ? { fastModel } : {}),
    ...(subagentModel ? { subagentModel } : {}),
    ...(contextWindow ? { contextWindow } : {}),
    convert,
    terminalEnabled: binding.terminal?.enabled === true,
    route: projectRoute(route),
  }
}

function projectDefaultSelection(
  raw: AgentDefaultProviderChoice | null | undefined,
  boundIds: ReadonlySet<string>,
  officialDisabled: boolean,
): WireDefaultSelection | null {
  if (!raw || !isRecord(raw)) return null
  if (raw.kind === 'official') {
    return officialDisabled ? null : { kind: 'official' }
  }
  if (
    raw.kind === 'provider' &&
    typeof raw.providerId === 'string' &&
    boundIds.has(raw.providerId)
  ) {
    const model = sanitizeLine(raw.model, PROVIDER_MAX_MODEL_ID_CHARS)
    return model
      ? { kind: 'provider', providerId: raw.providerId, model }
      : { kind: 'provider', providerId: raw.providerId }
  }
  return null
}

function toSelectionInputs(
  bindings: readonly AgentProviderBinding[],
): AgentProviderSelectionInput[] {
  return bindings.map((binding) => ({
    providerId: binding.providerId,
    ...(binding.mainModel ? { mainModel: binding.mainModel } : {}),
    ...(binding.fastModel !== undefined ? { fastModel: binding.fastModel } : {}),
    ...(binding.subagentModel !== undefined ? { subagentModel: binding.subagentModel } : {}),
    ...(binding.contextWindow !== undefined ? { contextWindow: binding.contextWindow } : {}),
    ...(typeof binding.convert === 'boolean' ? { convert: binding.convert } : {}),
  }))
}

export class ProvidersService {
  private closed = false
  private loaded = false
  private revision = 0
  private lastBody: SnapshotBody | null = null
  private discoveredChecked = false
  private discoveredTokens = new Map<string, StoredDiscoveredEntry>()
  private syncing?: Promise<void>
  private dirty = false

  constructor(private readonly ctx: ServiceContext) {}

  private currentDiscoveredWire(
    rawProviders: ReadonlyMap<string, ModelProvider>,
  ): WireDiscoveredProvider[] {
    const out: WireDiscoveredProvider[] = []
    for (const entry of this.discoveredTokens.values()) {
      const matchedId = entry.wire.matchedProviderId
      if (matchedId && !rawProviders.has(matchedId)) {
        const cleaned: WireDiscoveredProvider = {
          opaqueId: entry.wire.opaqueId,
          agentId: entry.wire.agentId,
          agentName: entry.wire.agentName,
          sourceFileName: entry.wire.sourceFileName,
          protocol: entry.wire.protocol,
          hostLabel: entry.wire.hostLabel,
          isLocal: entry.wire.isLocal,
          keyFound: entry.wire.keyFound,
          authKind: entry.wire.authKind,
          displayName: entry.wire.displayName,
          ...(entry.wire.model ? { model: entry.wire.model } : {}),
        }
        entry.wire = cleaned
      }
      out.push(entry.wire)
    }
    return out
  }

  private async readSnapshotBody(): Promise<{
    body: SnapshotBody
    rawProviders: Map<string, ModelProvider>
    visibleAgents: Map<AgentId, AgentStatus>
  }> {
    let rawProvidersList: ModelProvider[]
    let rawConfigs: Partial<Record<AgentId, AgentProvidersConfig>>
    let rawAgents: AgentStatus[]
    try {
      ;[rawProvidersList, rawConfigs, rawAgents] = await Promise.all([
        this.ctx.port.request('providers.list', undefined),
        this.ctx.port.request('agentProviders.listAll', undefined),
        this.ctx.port.request('agents.list', undefined),
      ])
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    if (!Array.isArray(rawProvidersList) || !isRecord(rawConfigs) || !Array.isArray(rawAgents)) {
      throw new PreviewError('request_failed')
    }

    const rawProviders = new Map<string, ModelProvider>()
    const providers: WireProvider[] = []
    for (const item of rawProvidersList.slice(0, MAX_PROVIDERS)) {
      const projected = projectProvider(item)
      if (!projected || rawProviders.has(projected.id)) continue
      rawProviders.set(projected.id, item)
      providers.push(projected)
    }

    const visibleAgents = new Map<AgentId, AgentStatus>()
    for (const status of rawAgents) {
      if (isVisibleSupportedAgent(status)) {
        visibleAgents.set(status.id, status)
      }
    }

    const agents: WireAgentProviders[] = []
    for (const agentId of sortAgentIds(visibleAgents.keys()).slice(0, MAX_AGENTS)) {
      const status = visibleAgents.get(agentId)!
      const harnessId = harnessOf(agentId)
      const config = isRecord(rawConfigs[agentId]) ? rawConfigs[agentId] : undefined
      const officialDisabled = config?.officialDisabled === true
      const rawBindings = Array.isArray(config?.bindings) ? config.bindings : []

      const bindings: WireAgentBinding[] = []
      const bindingByProvider = new Map<string, AgentProviderBinding>()
      for (const item of rawBindings) {
        if (!isRecord(item) || typeof item.providerId !== 'string') continue
        const provider = rawProviders.get(item.providerId)
        if (!provider || bindingByProvider.has(provider.id)) continue
        bindingByProvider.set(provider.id, item)
        bindings.push(projectBinding(harnessId, item, provider))
      }

      const boundIds = new Set(bindingByProvider.keys())
      const compatibleProviders: WireAgentProviderOption[] = []
      for (const wireProvider of providers) {
        const provider = rawProviders.get(wireProvider.id)!
        const existing = bindingByProvider.get(wireProvider.id)
        const route = resolveProviderRoute(
          harnessId,
          provider,
          existing ? { convert: existing.convert } : { convert: true },
        )
        const reachableWithConvert =
          route.kind !== 'unavailable' ||
          (existing !== undefined && route.reason === 'conversion-disabled')
        if (!reachableWithConvert) continue
        compatibleProviders.push({
          providerId: wireProvider.id,
          route: projectRoute(route),
        })
      }

      agents.push({
        agentId,
        name: sanitizeLine(status.name, PROVIDER_MAX_NAME_CHARS) ?? agentId,
        harnessId,
        supportedProtocols: [...supportedProtocolsForHarness(harnessId)],
        officialDisabled,
        defaultSelection: projectDefaultSelection(
          config?.defaultSelection,
          boundIds,
          officialDisabled,
        ),
        bindings,
        compatibleProviders,
      })
    }

    return {
      body: {
        providers,
        agents,
        discoveredChecked: this.discoveredChecked,
        discovered: this.currentDiscoveredWire(rawProviders),
      },
      rawProviders,
      visibleAgents,
    }
  }

  private commitSnapshot(body: SnapshotBody): WireProvidersSnapshot {
    this.loaded = true
    this.lastBody = body
    return {
      revision: ++this.revision,
      ...body,
    }
  }

  private async readAgentConfig(agentId: AgentId): Promise<AgentProvidersConfig> {
    try {
      const config = await this.ctx.port.request('agentProviders.get', { agentId })
      if (!isRecord(config) || !Array.isArray(config.bindings)) {
        throw new PreviewError('request_failed')
      }
      return config
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
  }

  private async handleBind(
    agentId: AgentId,
    providerId: string,
    convert?: boolean,
  ): Promise<WireProvidersSnapshot> {
    const { rawProviders, visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(agentId)) throw new PreviewError('agent_unavailable')
    const provider = rawProviders.get(providerId)
    if (!provider) throw new PreviewError('not_found')

    const harnessId = harnessOf(agentId)
    const route = resolveProviderRoute(harnessId, provider, { convert: convert ?? true })
    if (route.kind === 'unavailable') throw new PreviewError('operation_restricted')

    const current = await this.readAgentConfig(agentId)
    const existing = current.bindings.find((b) => b.providerId === providerId)
    const selections = toSelectionInputs(current.bindings)
    if (existing) {
      for (const item of selections) {
        if (item.providerId === providerId && convert !== undefined) {
          item.convert = convert
        }
      }
    } else {
      selections.push({
        providerId,
        ...(convert !== undefined ? { convert } : {}),
      })
    }

    try {
      await this.ctx.port.request('agentProviders.setSelected', { agentId, selections })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const updated = await this.readSnapshotBody()
    return this.commitSnapshot(updated.body)
  }

  private async handleUnbind(agentId: AgentId, providerId: string): Promise<WireProvidersSnapshot> {
    const { visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(agentId)) throw new PreviewError('agent_unavailable')
    const current = await this.readAgentConfig(agentId)
    if (!current.bindings.some((b) => b.providerId === providerId)) {
      throw new PreviewError('not_found')
    }

    try {
      await this.ctx.port.request('agentProviders.disconnect', { agentId, providerId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const updated = await this.readSnapshotBody()
    return this.commitSnapshot(updated.body)
  }

  private async handleSetDefault(
    agentId: AgentId,
    target: ParsedDefaultTarget,
  ): Promise<WireProvidersSnapshot> {
    const { rawProviders, visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(agentId)) throw new PreviewError('agent_unavailable')
    const current = await this.readAgentConfig(agentId)

    let choice: AgentDefaultProviderChoice | null = null
    if (target?.kind === 'official') {
      if (current.officialDisabled === true) throw new PreviewError('operation_restricted')
      choice = { kind: 'official' }
    } else if (target?.kind === 'provider') {
      const provider = rawProviders.get(target.providerId)
      if (!provider) throw new PreviewError('not_found')
      const binding = current.bindings.find((b) => b.providerId === target.providerId)
      if (!binding) throw new PreviewError('operation_restricted')
      const modelMeta = target.model
        ? (provider.models.find((m) => m.id === target.model && !m.missingUpstream) ?? null)
        : null
      if (target.model && !modelMeta) throw new PreviewError('not_found')
      const route = resolveProviderRoute(harnessOf(agentId), provider, binding, modelMeta)
      if (route.kind === 'unavailable') throw new PreviewError('operation_restricted')
      choice = {
        kind: 'provider',
        providerId: target.providerId,
        ...(target.model ? { model: target.model } : {}),
      }
    }

    try {
      await this.ctx.port.request('agentProviders.setDefault', { agentId, choice })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const updated = await this.readSnapshotBody()
    return this.commitSnapshot(updated.body)
  }

  private async handleSetConvert(
    agentId: AgentId,
    providerId: string,
    convert: boolean,
  ): Promise<WireProvidersSnapshot> {
    const { rawProviders, visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(agentId)) throw new PreviewError('agent_unavailable')
    if (!rawProviders.has(providerId)) throw new PreviewError('not_found')
    const current = await this.readAgentConfig(agentId)
    if (!current.bindings.some((b) => b.providerId === providerId)) {
      throw new PreviewError('not_found')
    }

    try {
      await this.ctx.port.request('agentProviders.updateBinding', {
        agentId,
        binding: { providerId, convert },
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const updated = await this.readSnapshotBody()
    return this.commitSnapshot(updated.body)
  }

  private async handleDiscover(): Promise<WireProvidersSnapshot> {
    const { body, rawProviders, visibleAgents } = await this.readSnapshotBody()
    const agentIds = sortAgentIds(visibleAgents.keys()).slice(0, MAX_AGENTS)
    let perAgent: DiscoveredConfigProvider[][]
    try {
      perAgent = await Promise.all(
        agentIds.map((agentId) => this.ctx.port.request('agentProviders.discover', { agentId })),
      )
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    const nextTokens = new Map<string, StoredDiscoveredEntry>()
    const seen = new Set<string>()
    for (let i = 0; i < agentIds.length; i++) {
      const agentId = agentIds[i]!
      const list = perAgent[i]
      if (!Array.isArray(list)) throw new PreviewError('request_failed')
      const status = visibleAgents.get(agentId)!
      const agentName = sanitizeLine(status.name, PROVIDER_MAX_NAME_CHARS) ?? agentId
      for (const raw of list) {
        if (nextTokens.size >= MAX_DISCOVERED) break
        const projected = projectDiscoveredEntry(raw, agentId, agentName, rawProviders)
        if (!projected) continue
        const dedupKey = `${agentId}\0${projected.discoveredId}`
        if (seen.has(dedupKey)) continue
        seen.add(dedupKey)
        nextTokens.set(projected.opaqueId, projected)
      }
    }

    this.discoveredTokens = nextTokens
    this.discoveredChecked = true
    return this.commitSnapshot({
      ...body,
      discoveredChecked: true,
      discovered: this.currentDiscoveredWire(rawProviders),
    })
  }

  private async handleImportDiscovered(opaqueId: string): Promise<WireProvidersSnapshot> {
    const stored = this.discoveredTokens.get(opaqueId)
    if (!stored) throw new PreviewError('not_found')

    const { rawProviders, visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(stored.agentId)) throw new PreviewError('agent_unavailable')

    let liveList: DiscoveredConfigProvider[]
    try {
      liveList = await this.ctx.port.request('agentProviders.discover', { agentId: stored.agentId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!Array.isArray(liveList)) throw new PreviewError('request_failed')

    const live = liveList.find((item) => isRecord(item) && item.id === stored.discoveredId)
    if (!live) {
      this.discoveredTokens.delete(opaqueId)
      throw new PreviewError('not_found')
    }

    const liveHost = safeHostLabelFromUrl(live.baseUrl)
    const liveLocal =
      live.isLocal === true || (typeof live.baseUrl === 'string' && isLoopbackUrl(live.baseUrl))
    const liveFile = safeSourceFileName(live.sourceFileName)
    if (
      live.agentId !== stored.agentId ||
      live.protocol !== stored.protocol ||
      hasUrlCredentials(live.baseUrl) ||
      liveHost !== stored.hostLabel ||
      liveLocal !== stored.isLocal ||
      liveFile !== stored.sourceFileName
    ) {
      this.discoveredTokens.delete(opaqueId)
      throw new PreviewError('conflict')
    }

    if (typeof live.matchedProviderId === 'string' && rawProviders.has(live.matchedProviderId)) {
      this.discoveredTokens.delete(opaqueId)
      throw new PreviewError('conflict')
    }

    try {
      // Import into library only (`bindAgent: false`) so existing agent routing and defaults
      // never switch automatically to an unconfirmed provider or model.
      await this.ctx.port.request('agentProviders.import', {
        agentId: stored.agentId,
        discoveredId: stored.discoveredId,
        name: stored.defaultName,
        bindAgent: false,
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    this.discoveredTokens.delete(opaqueId)
    const updated = await this.readSnapshotBody()
    return this.commitSnapshot(updated.body)
  }

  private async handleProbeProvider(providerId: string): Promise<WireProvidersSnapshot> {
    const { rawProviders } = await this.readSnapshotBody()
    if (!rawProviders.has(providerId)) throw new PreviewError('not_found')

    let rawTestResult: unknown
    try {
      rawTestResult = await this.ctx.port.request('providers.test', { providerId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    if (
      !isRecord(rawTestResult) ||
      typeof rawTestResult.outcome !== 'string' ||
      !TEST_OUTCOMES.has(rawTestResult.outcome)
    ) {
      throw new PreviewError('request_failed')
    }
    const outcome = rawTestResult.outcome as ProviderTestOutcome

    if (outcome === 'ok') {
      let rawRefreshResult: unknown
      try {
        rawRefreshResult = await this.ctx.port.request('providers.refreshModels', {
          providerIds: [providerId],
          force: true,
        })
      } catch (error: unknown) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
      if (
        !isRecord(rawRefreshResult) ||
        !Array.isArray(rawRefreshResult.updatedIds) ||
        !rawRefreshResult.updatedIds.every((item) => typeof item === 'string')
      ) {
        throw new PreviewError('request_failed')
      }
    }

    const updated = await this.readSnapshotBody()
    const probed = updated.body.providers.find((item) => item.id === providerId)
    if (!probed) throw new PreviewError('not_found')
    if (
      (outcome === 'auth_error' || outcome === 'unreachable' || outcome === 'error') &&
      probed.status !== outcome
    ) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  receive(event: HostEvent): void {
    if (this.closed || !this.loaded) return
    if (
      event.type !== 'providers.changed' &&
      event.type !== 'agentProviders.changed' &&
      event.type !== 'agent.status' &&
      event.type !== 'agent.removed'
    ) {
      return
    }
    this.dirty = true
    if (this.syncing) return
    this.syncing = (async () => {
      while (this.dirty && !this.closed) {
        this.dirty = false
        try {
          const { body } = await this.readSnapshotBody()
          if (this.closed) return
          if (!isDeepStrictEqual(this.lastBody, body)) {
            this.ctx.emit(0, this.commitSnapshot(body))
          }
        } catch {
          // Wait for the next explicit refresh or host event rather than emitting empty data.
        }
      }
    })().finally(() => {
      this.syncing = undefined
    })
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = parseRequest(data)
    switch (req.action) {
      case 'list':
      case 'refresh': {
        const { body } = await this.readSnapshotBody()
        return this.commitSnapshot(body)
      }
      case 'discover':
        return this.handleDiscover()
      case 'bind':
        return this.handleBind(req.agentId, req.providerId, req.convert)
      case 'unbind':
        return this.handleUnbind(req.agentId, req.providerId)
      case 'setDefault':
        return this.handleSetDefault(req.agentId, req.target)
      case 'setConvert':
        return this.handleSetConvert(req.agentId, req.providerId, req.convert)
      case 'importDiscovered':
        return this.handleImportDiscovered(req.opaqueId)
      case 'probeProvider':
        return this.handleProbeProvider(req.providerId)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.discoveredTokens.clear()
    await this.syncing
  }
}
