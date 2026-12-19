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
  isModelReasoningLevel,
  isProviderAuthKind,
  isProviderProtocol,
  providerProtocols,
  type ModelProvider,
  type ModelReasoningLevel,
  type ProviderAuthKind,
  type ProviderConnectionState,
  type ProviderCreateInput,
  type ProviderEndpoints,
  type ProviderErrorKind,
  type ProviderKind,
  type ProviderModel,
  type ProviderModelSource,
  type ProviderPreset,
  type ProviderPresetsState,
  type ProviderProtocol,
  type ProviderProtocolProbeStatus,
  type ProviderTestOutcome,
  type ProviderUpdatePatch,
} from '@shared/providers'
import {
  checkAllowedKeys,
  hasControlOrSurrogate,
  hasEndpointAddressChange,
  isRecord,
  isValidProviderId,
  parseApiKeyParam,
  parseAuthKindParam,
  parseEndpointKeyPolicyParam,
  parseEndpointsParam,
  parseInitialModelsParam,
  parseModelIdParam,
  parseModelInputParam,
  parseProviderNameParam,
  type EndpointKeyPolicy,
  type ParsedModelInput,
} from './live-providers-validate'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const LIST_KEYS = new Set(['action'])
const CATALOG_KEYS = new Set(['action', 'catalog'])
const BIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed', 'convert'])
const UNBIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed'])
const SET_OFFICIAL_DISABLED_KEYS = new Set(['action', 'agentId', 'disabled', 'confirmed'])
const SET_DEFAULT_KEYS = new Set(['action', 'agentId', 'target', 'confirmed'])
const SET_CONVERT_KEYS = new Set(['action', 'agentId', 'providerId', 'convert', 'confirmed'])
const IMPORT_DISCOVERED_KEYS = new Set(['action', 'opaqueId', 'confirmed'])
const PROBE_PROVIDER_KEYS = new Set(['action', 'providerId', 'confirmed'])
const SYNC_MODELS_KEYS = new Set(['action', 'providerId', 'confirmed'])
const APPLY_MODEL_SYNC_KEYS = new Set([
  'action',
  'providerId',
  'syncToken',
  'addIds',
  'removeIds',
  'confirmed',
])
const CREATE_PROVIDER_KEYS = new Set([
  'action',
  'presetId',
  'routeId',
  'catalogSequence',
  'name',
  'endpoints',
  'authKind',
  'models',
  'apiKey',
  'confirmed',
])
const UPDATE_PROVIDER_KEYS = new Set([
  'action',
  'providerId',
  'name',
  'endpoints',
  'authKind',
  'endpointKeyPolicy',
  'clearAddressBoundConfig',
  'apiKey',
  'confirmed',
])
const SET_KEY_KEYS = new Set(['action', 'providerId', 'apiKey', 'confirmed'])
const CLEAR_KEY_KEYS = new Set(['action', 'providerId', 'confirmed'])
const TOGGLE_MODEL_KEYS = new Set(['action', 'providerId', 'modelId', 'enabled', 'confirmed'])
const UPSERT_MODEL_KEYS = new Set(['action', 'providerId', 'model', 'confirmed'])
const REMOVE_MODEL_KEYS = new Set(['action', 'providerId', 'modelId', 'confirmed'])
const REMOVE_PROVIDER_KEYS = new Set(['action', 'providerId', 'confirmed'])
const DEFAULT_OFFICIAL_KEYS = new Set(['kind'])
const DEFAULT_PROVIDER_KEYS = new Set(['kind', 'providerId', 'model'])

const MAX_PROVIDERS = 128
const MAX_AGENTS = 64
const MAX_DISCOVERED = 64
const MAX_FILENAME_CHARS = 128
const MAX_SYNC_UNCHANGED_SAMPLE = 8
const CURRENCY_RE = /^[A-Z]{3}$/
const OPAQUE_DISCOVERED_ID_RE = /^disc_[a-f0-9-]{36}$/
const OPAQUE_SYNC_TOKEN_RE = /^sync_[a-f0-9-]{36}$/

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
  | { action: 'list' | 'refresh' | 'discover'; catalog?: true }
  | { action: 'bind'; agentId: AgentId; providerId: string; convert?: boolean }
  | { action: 'unbind'; agentId: AgentId; providerId: string }
  | { action: 'setOfficialDisabled'; agentId: AgentId; disabled: boolean }
  | { action: 'setDefault'; agentId: AgentId; target: ParsedDefaultTarget }
  | { action: 'setConvert'; agentId: AgentId; providerId: string; convert: boolean }
  | { action: 'importDiscovered'; opaqueId: string }
  | { action: 'probeProvider'; providerId: string }
  | { action: 'syncModels'; providerId: string }
  | {
      action: 'applyModelSync'
      providerId: string
      syncToken: string
      addIds: string[]
      removeIds: string[]
    }
  | {
      action: 'createProvider'
      presetId?: string
      routeId?: string
      name: string
      endpoints: ProviderEndpoints
      authKind?: ProviderAuthKind
      models?: ParsedModelInput[]
      apiKey?: string
    }
  | {
      action: 'updateProvider'
      providerId: string
      name?: string
      endpoints?: ProviderEndpoints
      authKind?: ProviderAuthKind
      endpointKeyPolicy?: EndpointKeyPolicy
      clearAddressBoundConfig?: boolean
      apiKey?: string
    }
  | { action: 'setKey'; providerId: string; apiKey: string }
  | { action: 'clearKey'; providerId: string }
  | { action: 'toggleModel'; providerId: string; modelId: string; enabled: boolean }
  | { action: 'upsertModel'; providerId: string; model: ParsedModelInput }
  | { action: 'removeModel'; providerId: string; modelId: string }
  | { action: 'removeProvider'; providerId: string }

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
  icon?: string
  id: string
  name: string
  kind: ProviderKind
  readOnly: boolean
  isLocal: boolean
  hostLabel: string | null
  protocolHosts: Partial<Record<ProviderProtocol, string>>
  protocols: ProviderProtocol[]
  authKind: ProviderAuthKind
  keyConfigured: boolean
  hasCustomHeaders: boolean
  hasBalanceSpec: boolean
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

export interface WireSyncAddedModel {
  id: string
  name?: string
  contextWindow: number | null
  reasoning?: boolean
  protocols?: ProviderProtocol[]
}

export interface WireSyncMissingModel {
  id: string
  protectedBy: string[]
}

export interface WireModelSyncPreview {
  syncToken: string
  providerId: string
  upstreamCount: number
  added: WireSyncAddedModel[]
  missing: WireSyncMissingModel[]
  unchangedCount: number
  unchangedSample: string[]
}

export interface WirePartialWriteNotice {
  providerId: string
  stage: 'endpoints_failed' | 'new_key_failed'
}

export interface WireProvidersSnapshot {
  revision: number
  providers: WireProvider[]
  agents: WireAgentProviders[]
  discoveredChecked: boolean
  discovered: WireDiscoveredProvider[]
  syncPreview: WireModelSyncPreview | null
  partialWrite: WirePartialWriteNotice | null
}

interface StoredSyncPreview {
  syncToken: string
  providerId: string
  providerUpdatedAt: number
  fingerprint: string
  addedById: Map<string, ProviderModel>
  missingIds: Set<string>
  wire: WireModelSyncPreview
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

function parseSyncTokenParam(value: unknown): string {
  if (typeof value !== 'string' || !OPAQUE_SYNC_TOKEN_RE.test(value)) {
    throw new PreviewError('invalid_request')
  }
  return value
}

function parseModelIdArrayParam(value: unknown): string[] {
  if (!Array.isArray(value) || value.length > PROVIDER_MAX_MODELS) {
    throw new PreviewError('invalid_request')
  }
  const out: string[] = []
  const seen = new Set<string>()
  for (const item of value) {
    if (typeof item !== 'string') throw new PreviewError('invalid_request')
    const trimmed = item.trim()
    if (
      !trimmed ||
      trimmed.length > PROVIDER_MAX_MODEL_ID_CHARS ||
      hasControlOrSurrogate(trimmed) ||
      /\s/.test(trimmed) ||
      seen.has(trimmed)
    ) {
      throw new PreviewError('invalid_request')
    }
    seen.add(trimmed)
    out.push(trimmed)
  }
  return out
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

function parseRequest(data: unknown, catalog?: ProviderPresetsState): ParsedRequest {
  if (!isRecord(data) || !Object.hasOwn(data, 'action') || typeof data.action !== 'string') {
    throw new PreviewError('invalid_request')
  }
  switch (data.action) {
    case 'list':
    case 'refresh':
      if (data.catalog === true) {
        checkAllowedKeys(data, CATALOG_KEYS)
        return { action: data.action, catalog: true }
      }
      checkAllowedKeys(data, LIST_KEYS)
      return { action: data.action }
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
    case 'setOfficialDisabled': {
      checkAllowedKeys(data, SET_OFFICIAL_DISABLED_KEYS)
      requireConfirmed(data)
      if (typeof data.disabled !== 'boolean') throw new PreviewError('invalid_request')
      return {
        action: 'setOfficialDisabled',
        agentId: parseAgentIdParam(data.agentId),
        disabled: data.disabled,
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
    case 'syncModels': {
      checkAllowedKeys(data, SYNC_MODELS_KEYS)
      requireConfirmed(data)
      return {
        action: 'syncModels',
        providerId: parseProviderIdParam(data.providerId),
      }
    }
    case 'applyModelSync': {
      checkAllowedKeys(data, APPLY_MODEL_SYNC_KEYS)
      requireConfirmed(data)
      const addIds = parseModelIdArrayParam(data.addIds)
      const removeIds = parseModelIdArrayParam(data.removeIds)
      if (addIds.length === 0 && removeIds.length === 0) {
        throw new PreviewError('invalid_request')
      }
      const addSet = new Set(addIds)
      if (removeIds.some((id) => addSet.has(id))) {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'applyModelSync',
        providerId: parseProviderIdParam(data.providerId),
        syncToken: parseSyncTokenParam(data.syncToken),
        addIds,
        removeIds,
      }
    }
    case 'createProvider': {
      checkAllowedKeys(data, CREATE_PROVIDER_KEYS)
      requireConfirmed(data)
      const presetId = data.presetId === undefined ? undefined : parseProviderIdParam(data.presetId)
      const routeId = data.routeId === undefined ? undefined : parseProviderIdParam(data.routeId)
      if (
        (!presetId && (routeId || data.catalogSequence !== undefined)) ||
        (presetId && (data.endpoints !== undefined || !Number.isSafeInteger(data.catalogSequence)))
      ) {
        throw new PreviewError('invalid_request')
      }
      const preset = catalog?.presets.find((p) => p.id === presetId)
      const presetEndpoints = routeId
        ? preset?.routes?.find((route) => route.id === routeId)?.endpoints
        : preset?.endpoints
      if (presetId && (data.catalogSequence !== catalog?.sequence || !presetEndpoints)) {
        throw new PreviewError('conflict')
      }
      const name = parseProviderNameParam(data.name)
      const endpoints = parseEndpointsParam(presetEndpoints ?? data.endpoints)
      const authKind =
        Object.hasOwn(data, 'authKind') && data.authKind !== undefined
          ? parseAuthKindParam(data.authKind)
          : undefined
      const models =
        Object.hasOwn(data, 'models') && data.models !== undefined
          ? parseInitialModelsParam(data.models, endpoints)
          : undefined
      const apiKey =
        Object.hasOwn(data, 'apiKey') && data.apiKey !== undefined && data.apiKey !== null
          ? parseApiKeyParam(data.apiKey)
          : undefined
      return {
        action: 'createProvider',
        ...(presetId && { presetId }),
        ...(routeId && { routeId }),
        name,
        endpoints,
        ...(authKind !== undefined ? { authKind } : {}),
        ...(models !== undefined ? { models } : {}),
        ...(apiKey !== undefined ? { apiKey } : {}),
      }
    }
    case 'updateProvider': {
      checkAllowedKeys(data, UPDATE_PROVIDER_KEYS)
      requireConfirmed(data)
      const providerId = parseProviderIdParam(data.providerId)
      const name =
        Object.hasOwn(data, 'name') && data.name !== undefined
          ? parseProviderNameParam(data.name)
          : undefined
      const endpoints =
        Object.hasOwn(data, 'endpoints') && data.endpoints !== undefined
          ? parseEndpointsParam(data.endpoints)
          : undefined
      const authKind =
        Object.hasOwn(data, 'authKind') && data.authKind !== undefined
          ? parseAuthKindParam(data.authKind)
          : undefined
      if (name === undefined && endpoints === undefined && authKind === undefined) {
        throw new PreviewError('invalid_request')
      }
      const endpointKeyPolicy =
        Object.hasOwn(data, 'endpointKeyPolicy') && data.endpointKeyPolicy !== undefined
          ? parseEndpointKeyPolicyParam(data.endpointKeyPolicy)
          : undefined
      if (endpointKeyPolicy !== undefined && endpoints === undefined) {
        throw new PreviewError('invalid_request')
      }
      let clearAddressBoundConfig: boolean | undefined
      if (
        Object.hasOwn(data, 'clearAddressBoundConfig') &&
        data.clearAddressBoundConfig !== undefined
      ) {
        if (typeof data.clearAddressBoundConfig !== 'boolean' || endpoints === undefined) {
          throw new PreviewError('invalid_request')
        }
        clearAddressBoundConfig = data.clearAddressBoundConfig
      }
      const hasApiKeyField =
        Object.hasOwn(data, 'apiKey') && data.apiKey !== undefined && data.apiKey !== null
      if (hasApiKeyField && endpointKeyPolicy !== 'replace') {
        throw new PreviewError('invalid_request')
      }
      if (endpointKeyPolicy === 'replace' && !hasApiKeyField) {
        throw new PreviewError('invalid_request')
      }
      const apiKey = hasApiKeyField ? parseApiKeyParam(data.apiKey) : undefined
      return {
        action: 'updateProvider',
        providerId,
        ...(name !== undefined ? { name } : {}),
        ...(endpoints !== undefined ? { endpoints } : {}),
        ...(authKind !== undefined ? { authKind } : {}),
        ...(endpointKeyPolicy !== undefined ? { endpointKeyPolicy } : {}),
        ...(clearAddressBoundConfig !== undefined ? { clearAddressBoundConfig } : {}),
        ...(apiKey !== undefined ? { apiKey } : {}),
      }
    }
    case 'setKey': {
      checkAllowedKeys(data, SET_KEY_KEYS)
      requireConfirmed(data)
      return {
        action: 'setKey',
        providerId: parseProviderIdParam(data.providerId),
        apiKey: parseApiKeyParam(data.apiKey),
      }
    }
    case 'clearKey': {
      checkAllowedKeys(data, CLEAR_KEY_KEYS)
      requireConfirmed(data)
      return {
        action: 'clearKey',
        providerId: parseProviderIdParam(data.providerId),
      }
    }
    case 'toggleModel': {
      checkAllowedKeys(data, TOGGLE_MODEL_KEYS)
      requireConfirmed(data)
      if (!Object.hasOwn(data, 'enabled') || typeof data.enabled !== 'boolean') {
        throw new PreviewError('invalid_request')
      }
      return {
        action: 'toggleModel',
        providerId: parseProviderIdParam(data.providerId),
        modelId: parseModelIdParam(data.modelId),
        enabled: data.enabled,
      }
    }
    case 'upsertModel': {
      checkAllowedKeys(data, UPSERT_MODEL_KEYS)
      requireConfirmed(data)
      return {
        action: 'upsertModel',
        providerId: parseProviderIdParam(data.providerId),
        model: parseModelInputParam(data.model),
      }
    }
    case 'removeModel': {
      checkAllowedKeys(data, REMOVE_MODEL_KEYS)
      requireConfirmed(data)
      return {
        action: 'removeModel',
        providerId: parseProviderIdParam(data.providerId),
        modelId: parseModelIdParam(data.modelId),
      }
    }
    case 'removeProvider': {
      checkAllowedKeys(data, REMOVE_PROVIDER_KEYS)
      requireConfirmed(data)
      return {
        action: 'removeProvider',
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

function safeProtocolHosts(
  endpoints: ProviderEndpoints,
): Partial<Record<ProviderProtocol, string>> {
  const out: Partial<Record<ProviderProtocol, string>> = {}
  for (const proto of PROVIDER_PROTOCOLS) {
    const label = safeHostLabelFromUrl(endpoints[proto])
    if (label) out[proto] = label
  }
  return out
}

/** The signed catalog is public. Only project display data and destination hostnames,
 * never raw addresses, custom headers, billing configuration or private profile data. */
function projectPreset(p: ProviderPreset) {
  const text = (raw: unknown) =>
    typeof raw === 'string' && !raw.includes('://') ? sanitizeLine(raw, 240) : undefined
  const route = (endpoints: ProviderEndpoints) => ({
    hosts: safeProtocolHosts(parseEndpointsParam(endpoints)),
    local: isLocalEndpoints(endpoints),
  })
  return {
    id: parseProviderIdParam(p.id),
    icon: isValidProviderId(p.icon) ? p.icon : p.id,
    name: text(p.name) ?? p.id,
    zhName: text(p.zhName),
    description: text(p.description),
    zhDescription: text(p.zhDescription),
    catalogGroup: p.catalogGroup ?? (p.isCodingPlan ? 'coding_plan' : p.category),
    authKind: parseAuthKindParam(p.authKind),
    modelKeywords: (p.modelKeywords ?? []).flatMap((word) => text(word) ?? []),
    models: p.models.map((m) => ({
      id: parseModelIdParam(m.id),
      name: text(m.name),
      recommended: m.recommended === true,
    })),
    routes: (p.routes ?? []).map((r) => ({
      id: parseProviderIdParam(r.id),
      name: text(r.name) ?? r.id,
      zhName: text(r.zhName),
      ...route(r.endpoints),
    })),
    ...route(p.endpoints),
  }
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
  const hasCustomHeaders = isRecord(raw.headers) && Object.keys(raw.headers).length > 0
  const hasBalanceSpec = isRecord(raw.balanceSpec)
  const readOnly = kind === 'plugin'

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
    ...(isValidProviderId(raw.icon) && { icon: raw.icon }),
    readOnly,
    isLocal,
    hostLabel: safeHostLabel(endpoints),
    protocolHosts: safeProtocolHosts(endpoints),
    protocols,
    authKind,
    keyConfigured,
    hasCustomHeaders,
    hasBalanceSpec,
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

function modelsFingerprint(provider: ModelProvider): string {
  if (!Array.isArray(provider.models)) return ''
  return provider.models
    .map(
      (m) =>
        `${m.id}\x1f${m.enabled === true ? '1' : '0'}\x1f${m.missingUpstream === true ? '1' : '0'}`,
    )
    .join('\x1e')
}

function extractModelIdSet(models: unknown): Set<string> | null {
  if (!Array.isArray(models)) return null
  const ids = new Set<string>()
  for (const item of models) {
    if (!isRecord(item)) return null
    const id = sanitizeLine(item.id, PROVIDER_MAX_MODEL_ID_CHARS)
    if (!id) return null
    ids.add(id)
  }
  return ids
}

function matchesAppliedModels(
  modelIds: ReadonlySet<string>,
  addIds: readonly string[],
  removeIds: readonly string[],
  requiredProtectedIds: ReadonlySet<string>,
): boolean {
  for (const id of addIds) {
    if (!modelIds.has(id)) return false
  }
  for (const id of removeIds) {
    if (modelIds.has(id)) return false
  }
  for (const id of requiredProtectedIds) {
    if (!modelIds.has(id)) return false
  }
  return true
}

function protectedModelsForProvider(
  providerId: string,
  rawConfigs: Partial<Record<AgentId, AgentProvidersConfig>>,
  visibleAgents: ReadonlyMap<AgentId, AgentStatus>,
): { protectedByModel: Map<string, string[]>; providerReferenced: boolean } {
  const protectedByModel = new Map<string, string[]>()
  let providerReferenced = false

  const mark = (modelId: unknown, label: string): void => {
    const clean = sanitizeLine(modelId, PROVIDER_MAX_MODEL_ID_CHARS)
    if (!clean) return
    const list = protectedByModel.get(clean) ?? []
    if (!list.includes(label)) {
      list.push(label)
      protectedByModel.set(clean, list)
    }
  }

  for (const [agentId, cfg] of Object.entries(rawConfigs)) {
    if (!isRecord(cfg)) continue
    const status = isAgentId(agentId) ? visibleAgents.get(agentId) : undefined
    const label = sanitizeLine(status?.name, PROVIDER_MAX_NAME_CHARS) ?? agentId
    if (
      isRecord(cfg.defaultSelection) &&
      cfg.defaultSelection.kind === 'provider' &&
      cfg.defaultSelection.providerId === providerId
    ) {
      providerReferenced = true
      mark(cfg.defaultSelection.model, label)
    }
    if (Array.isArray(cfg.bindings)) {
      for (const binding of cfg.bindings) {
        if (!isRecord(binding) || binding.providerId !== providerId) continue
        providerReferenced = true
        mark(binding.mainModel, label)
        mark(binding.fastModel, label)
        mark(binding.subagentModel, label)
      }
    }
  }

  return { protectedByModel, providerReferenced }
}

function projectSyncAddedModel(
  raw: unknown,
): { wire: WireSyncAddedModel; model: ProviderModel } | null {
  if (!isRecord(raw)) return null
  const id = sanitizeLine(raw.id, PROVIDER_MAX_MODEL_ID_CHARS)
  if (!id || /\s/.test(id)) return null
  const name = sanitizeLine(raw.name, PROVIDER_MAX_NAME_CHARS)
  const contextWindow = safePositiveInt(raw.contextWindow) ?? null
  const maxOutputTokens = safePositiveInt(raw.maxOutputTokens)
  const reasoning = typeof raw.reasoning === 'boolean' ? raw.reasoning : undefined
  const reasoningLevels = Array.isArray(raw.reasoningLevels)
    ? raw.reasoningLevels.filter((item): item is ModelReasoningLevel => isModelReasoningLevel(item))
    : undefined
  const protocols = Array.isArray(raw.protocols)
    ? raw.protocols.filter((item): item is ProviderProtocol => isProviderProtocol(item))
    : undefined

  const wire: WireSyncAddedModel = {
    id,
    ...(name && name !== id ? { name } : {}),
    contextWindow,
    ...(reasoning !== undefined ? { reasoning } : {}),
    ...(protocols && protocols.length > 0 ? { protocols } : {}),
  }

  const model: ProviderModel = {
    id,
    ...(name ? { name } : {}),
    contextWindow,
    ...(maxOutputTokens !== undefined ? { maxOutputTokens } : {}),
    ...(reasoning !== undefined ? { reasoning } : {}),
    ...(reasoningLevels && reasoningLevels.length > 0 ? { reasoningLevels } : {}),
    ...(protocols && protocols.length > 0 ? { protocols } : {}),
    price: null,
    enabled: true,
    isNew: true,
    source: 'synced',
  }

  return { wire, model }
}

export class ProvidersService {
  private catalog?: ProviderPresetsState
  private closed = false
  private loaded = false
  private revision = 0
  private lastBody: SnapshotBody | null = null
  private discoveredChecked = false
  private discoveredTokens = new Map<string, StoredDiscoveredEntry>()
  private activeSyncPreview: StoredSyncPreview | null = null
  private syncing?: Promise<void>
  private dirty = false

  constructor(private readonly ctx: ServiceContext) {}

  private currentSyncPreviewWire(
    rawProviders: ReadonlyMap<string, ModelProvider>,
    rawConfigs: Partial<Record<AgentId, AgentProvidersConfig>>,
    visibleAgents: ReadonlyMap<AgentId, AgentStatus>,
  ): WireModelSyncPreview | null {
    const stored = this.activeSyncPreview
    if (!stored) return null
    const live = rawProviders.get(stored.providerId)
    if (
      !live ||
      live.updatedAt !== stored.providerUpdatedAt ||
      modelsFingerprint(live) !== stored.fingerprint
    ) {
      this.activeSyncPreview = null
      return null
    }
    const { protectedByModel } = protectedModelsForProvider(
      stored.providerId,
      rawConfigs,
      visibleAgents,
    )
    const missing: WireSyncMissingModel[] = stored.wire.missing.map((item) => ({
      id: item.id,
      protectedBy: [...(protectedByModel.get(item.id) ?? [])],
    }))
    stored.wire = { ...stored.wire, missing }
    return stored.wire
  }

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
    rawConfigs: Partial<Record<AgentId, AgentProvidersConfig>>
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
        syncPreview: this.currentSyncPreviewWire(rawProviders, rawConfigs, visibleAgents),
        partialWrite: null,
      },
      rawProviders,
      rawConfigs,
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

  private async handleSetOfficialDisabled(
    agentId: AgentId,
    disabled: boolean,
  ): Promise<WireProvidersSnapshot> {
    const { visibleAgents } = await this.readSnapshotBody()
    if (!visibleAgents.has(agentId)) throw new PreviewError('agent_unavailable')
    try {
      await this.ctx.port.request('agentProviders.setOfficialDisabled', { agentId, disabled })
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

  private async handleSyncModels(providerId: string): Promise<WireProvidersSnapshot> {
    const { rawProviders } = await this.readSnapshotBody()
    const provider = rawProviders.get(providerId)
    if (!provider) throw new PreviewError('not_found')
    if (providerProtocols(provider).length === 0) {
      throw new PreviewError('operation_restricted')
    }

    let rawSync: unknown
    try {
      rawSync = await this.ctx.port.request('providers.syncModels', { providerId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    if (
      !isRecord(rawSync) ||
      rawSync.providerId !== providerId ||
      typeof rawSync.upstreamCount !== 'number' ||
      !Number.isSafeInteger(rawSync.upstreamCount) ||
      rawSync.upstreamCount < 0 ||
      !Array.isArray(rawSync.added) ||
      !Array.isArray(rawSync.missing) ||
      !Array.isArray(rawSync.unchanged)
    ) {
      throw new PreviewError('request_failed')
    }

    const addedById = new Map<string, ProviderModel>()
    const addedWire: WireSyncAddedModel[] = []
    for (const item of rawSync.added.slice(0, PROVIDER_MAX_MODELS)) {
      const projected = projectSyncAddedModel(item)
      if (!projected) throw new PreviewError('request_failed')
      if (addedById.has(projected.wire.id)) continue
      addedById.set(projected.wire.id, projected.model)
      addedWire.push(projected.wire)
    }

    const missingIds = new Set<string>()
    for (const item of rawSync.missing.slice(0, PROVIDER_MAX_MODELS)) {
      const clean = sanitizeLine(item, PROVIDER_MAX_MODEL_ID_CHARS)
      if (!clean || /\s/.test(clean)) throw new PreviewError('request_failed')
      missingIds.add(clean)
    }

    const unchangedIds: string[] = []
    for (const item of rawSync.unchanged.slice(0, PROVIDER_MAX_MODELS)) {
      const clean = sanitizeLine(item, PROVIDER_MAX_MODEL_ID_CHARS)
      if (!clean || /\s/.test(clean)) throw new PreviewError('request_failed')
      unchangedIds.push(clean)
    }

    const updated = await this.readSnapshotBody()
    const liveProvider = updated.rawProviders.get(providerId)
    if (!liveProvider) throw new PreviewError('not_found')

    const { protectedByModel } = protectedModelsForProvider(
      providerId,
      updated.rawConfigs,
      updated.visibleAgents,
    )
    const missingWire: WireSyncMissingModel[] = [...missingIds].map((id) => ({
      id,
      protectedBy: [...(protectedByModel.get(id) ?? [])],
    }))

    const syncToken = `sync_${randomUUID()}`
    const wire: WireModelSyncPreview = {
      syncToken,
      providerId,
      upstreamCount: rawSync.upstreamCount,
      added: addedWire,
      missing: missingWire,
      unchangedCount: unchangedIds.length,
      unchangedSample: unchangedIds.slice(0, MAX_SYNC_UNCHANGED_SAMPLE),
    }

    this.activeSyncPreview = {
      syncToken,
      providerId,
      providerUpdatedAt: liveProvider.updatedAt,
      fingerprint: modelsFingerprint(liveProvider),
      addedById,
      missingIds,
      wire,
    }

    return this.commitSnapshot({
      ...updated.body,
      syncPreview: wire,
    })
  }

  private async handleApplyModelSync(
    providerId: string,
    syncToken: string,
    addIds: string[],
    removeIds: string[],
  ): Promise<WireProvidersSnapshot> {
    const stored = this.activeSyncPreview
    if (!stored || stored.syncToken !== syncToken) {
      throw new PreviewError('not_found')
    }
    if (stored.providerId !== providerId) {
      throw new PreviewError('conflict')
    }

    const current = await this.readSnapshotBody()
    const liveProvider = current.rawProviders.get(providerId)
    if (!liveProvider) {
      this.activeSyncPreview = null
      throw new PreviewError('not_found')
    }
    if (
      liveProvider.updatedAt !== stored.providerUpdatedAt ||
      modelsFingerprint(liveProvider) !== stored.fingerprint
    ) {
      this.activeSyncPreview = null
      throw new PreviewError('conflict')
    }

    const configuredProtocols = providerProtocols(liveProvider)
    if (configuredProtocols.length === 0) {
      throw new PreviewError('operation_restricted')
    }
    const configuredSet = new Set(configuredProtocols)
    const liveModelIds = new Set(liveProvider.models.map((m) => m.id))

    const addModels: ProviderModel[] = []
    for (const id of addIds) {
      const model = stored.addedById.get(id)
      if (!model || liveModelIds.has(id)) {
        throw new PreviewError('conflict')
      }
      if (model.protocols && model.protocols.length > 0) {
        const compatible = model.protocols.some((proto) => configuredSet.has(proto))
        if (!compatible) throw new PreviewError('operation_restricted')
      }
      addModels.push(model)
    }

    for (const id of removeIds) {
      if (!stored.missingIds.has(id) || !liveModelIds.has(id)) {
        throw new PreviewError('conflict')
      }
    }

    const { protectedByModel, providerReferenced } = protectedModelsForProvider(
      providerId,
      current.rawConfigs,
      current.visibleAgents,
    )
    if (removeIds.some((id) => protectedByModel.has(id))) {
      throw new PreviewError('operation_restricted')
    }
    if (
      providerReferenced &&
      liveProvider.models.length - removeIds.length + addModels.length <= 0
    ) {
      throw new PreviewError('operation_restricted')
    }

    const requiredProtectedIds = new Set<string>()
    for (const id of protectedByModel.keys()) {
      if (liveModelIds.has(id)) requiredProtectedIds.add(id)
    }

    let rawApplied: unknown
    try {
      rawApplied = await this.ctx.port.request('providers.applyModelSync', {
        providerId,
        ...(addModels.length > 0 ? { add: addModels } : {}),
        ...(removeIds.length > 0 ? { remove: removeIds } : {}),
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    this.activeSyncPreview = null
    if (!isRecord(rawApplied) || rawApplied.id !== providerId) {
      throw new PreviewError('request_failed')
    }
    const appliedModelIds = extractModelIdSet(rawApplied.models)
    if (
      !appliedModelIds ||
      !matchesAppliedModels(appliedModelIds, addIds, removeIds, requiredProtectedIds)
    ) {
      throw new PreviewError('request_failed')
    }

    const updated = await this.readSnapshotBody()
    const updatedProvider = updated.rawProviders.get(providerId)
    if (!updatedProvider) {
      throw new PreviewError('not_found')
    }
    const readbackModelIds = extractModelIdSet(updatedProvider.models)
    const { protectedByModel: updatedProtected } = protectedModelsForProvider(
      providerId,
      updated.rawConfigs,
      updated.visibleAgents,
    )
    const readbackProtectedIds = new Set<string>(requiredProtectedIds)
    for (const id of updatedProtected.keys()) {
      if (liveModelIds.has(id) && !removeIds.includes(id)) {
        readbackProtectedIds.add(id)
      }
    }
    if (
      !readbackModelIds ||
      !matchesAppliedModels(readbackModelIds, addIds, removeIds, readbackProtectedIds)
    ) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleCreateProvider(req: {
    presetId?: string
    routeId?: string
    name: string
    endpoints: ProviderEndpoints
    authKind?: ProviderAuthKind
    models?: ParsedModelInput[]
    apiKey?: string
  }): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    if (current.rawProviders.size >= MAX_PROVIDERS) {
      throw new PreviewError('operation_restricted')
    }

    let models: ProviderModel[] | undefined = req.models?.map((m) => ({
      id: m.id,
      ...(m.name ? { name: m.name } : {}),
      contextWindow: m.contextWindow,
      ...(m.reasoning !== undefined ? { reasoning: m.reasoning } : {}),
      ...(m.protocols ? { protocols: m.protocols } : {}),
      price: null,
      enabled: m.enabled,
      source: 'custom',
      userModified: true,
    }))

    let preset: ProviderPreset | undefined
    if (req.presetId) {
      // Resolve the preset again at confirmation. Never send a key to a route which
      // changed since the dialog was opened, or trust client-supplied preset metadata.
      const manifest = await this.ctx.port.request('providers.presets', undefined)
      preset = manifest.presets.find((item) => item.id === req.presetId)
      const endpoints = req.routeId
        ? preset?.routes?.find((route) => route.id === req.routeId)?.endpoints
        : preset?.endpoints
      if (
        !preset ||
        !endpoints ||
        !isDeepStrictEqual(parseEndpointsParam(endpoints), req.endpoints)
      ) {
        throw new PreviewError('conflict')
      }
      const selected = new Set(models?.map((m) => m.id) ?? [])
      const known = new Set(preset.models.map((m) => m.id))
      models = [
        ...preset.models.map((m): ProviderModel => ({
          ...m,
          source: 'preset',
          enabled: selected.size ? selected.has(m.id) : m.recommended === true,
        })),
        ...(models ?? []).filter((m) => !known.has(m.id)),
      ]
    }
    const createInput: ProviderCreateInput = {
      name: req.name,
      endpoints: req.endpoints,
      ...(preset && {
        presetId: preset.id,
        icon: preset.icon,
        ...(req.routeId && { routeId: req.routeId }),
        ...(preset.currency && { currency: preset.currency }),
        ...(preset.balance && { balanceSpec: preset.balance }),
        ...(preset.headers && { headers: preset.headers }),
      }),
      ...(req.authKind !== undefined ? { authKind: req.authKind } : {}),
      ...(req.apiKey !== undefined ? { apiKey: req.apiKey } : {}),
      ...(models && models.length > 0 ? { models } : {}),
    }

    let rawCreated: unknown
    try {
      rawCreated = await this.ctx.port.request('providers.create', createInput)
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    if (!isRecord(rawCreated) || !isValidProviderId(rawCreated.id)) {
      throw new PreviewError('request_failed')
    }
    if (req.apiKey !== undefined && (!isRecord(rawCreated.key) || rawCreated.key.set !== true)) {
      throw new PreviewError('request_failed')
    }
    const createdId = rawCreated.id

    const updated = await this.readSnapshotBody()
    const createdWire = updated.body.providers.find((item) => item.id === createdId)
    if (!createdWire) {
      throw new PreviewError('request_failed')
    }
    if (req.apiKey !== undefined && !createdWire.keyConfigured) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async emitPartialWriteSnapshot(
    providerId: string,
    stage: 'endpoints_failed' | 'new_key_failed',
  ): Promise<void> {
    if (this.closed) return
    try {
      const refreshed = await this.readSnapshotBody()
      if (this.closed) return
      this.ctx.emit(
        0,
        this.commitSnapshot({
          ...refreshed.body,
          partialWrite: { providerId, stage },
        }),
      )
    } catch {
      // Do not hide the original failure if refresh also fails.
    }
  }

  private async handleUpdateProvider(req: {
    providerId: string
    name?: string
    endpoints?: ProviderEndpoints
    authKind?: ProviderAuthKind
    endpointKeyPolicy?: EndpointKeyPolicy
    clearAddressBoundConfig?: boolean
    apiKey?: string
  }): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const existing = current.rawProviders.get(req.providerId)
    if (!existing) throw new PreviewError('not_found')
    if (existing.kind === 'plugin') throw new PreviewError('operation_restricted')

    const existingEndpoints: ProviderEndpoints = isRecord(existing.endpoints)
      ? (existing.endpoints as ProviderEndpoints)
      : {}
    const hasStoredKey = isRecord(existing.key) && existing.key.set === true
    const hasCustomHeaders = isRecord(existing.headers) && Object.keys(existing.headers).length > 0
    const hasBalanceSpec = isRecord(existing.balanceSpec)
    const addressChanged =
      req.endpoints !== undefined && hasEndpointAddressChange(existingEndpoints, req.endpoints)

    // Never silently keep an old stored API key, custom headers, or balanceSpec across an address change.
    if (addressChanged && hasStoredKey) {
      if (req.endpointKeyPolicy !== 'clear' && req.endpointKeyPolicy !== 'replace') {
        throw new PreviewError('operation_restricted')
      }
    }
    if (addressChanged && (hasCustomHeaders || hasBalanceSpec)) {
      if (req.clearAddressBoundConfig !== true) {
        throw new PreviewError('operation_restricted')
      }
    }

    // Only clear the stored key before update when explicitly clearing OR when changing
    // endpoint addresses (so an old key can never reach a new address). Pure in-place key
    // replacement without an address change must NOT wipe the working key beforehand.
    const shouldClearKeyBeforeUpdate =
      hasStoredKey &&
      (req.endpointKeyPolicy === 'clear' || (addressChanged && req.endpointKeyPolicy === 'replace'))

    let keyClearedBeforeUpdate = false
    if (shouldClearKeyBeforeUpdate) {
      let cleared: unknown
      try {
        cleared = await this.ctx.port.request('providers.clearKey', { providerId: req.providerId })
      } catch (error: unknown) {
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
      if (
        !isRecord(cleared) ||
        cleared.id !== req.providerId ||
        !isRecord(cleared.key) ||
        cleared.key.set !== false
      ) {
        throw new PreviewError('request_failed')
      }
      keyClearedBeforeUpdate = true
    }

    const patch: ProviderUpdatePatch = {
      ...(req.name !== undefined ? { name: req.name } : {}),
      ...(req.endpoints !== undefined ? { endpoints: req.endpoints } : {}),
      ...(req.authKind !== undefined ? { authKind: req.authKind } : {}),
      ...(addressChanged && hasCustomHeaders ? { headers: {} } : {}),
      ...(addressChanged && hasBalanceSpec ? { balanceSpec: null } : {}),
    }

    let rawUpdated: unknown
    try {
      rawUpdated = await this.ctx.port.request('providers.update', {
        providerId: req.providerId,
        patch,
      })
    } catch (error: unknown) {
      if (keyClearedBeforeUpdate) {
        await this.emitPartialWriteSnapshot(req.providerId, 'endpoints_failed')
      }
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!isRecord(rawUpdated) || rawUpdated.id !== req.providerId) {
      if (keyClearedBeforeUpdate) {
        await this.emitPartialWriteSnapshot(req.providerId, 'endpoints_failed')
      }
      throw new PreviewError('request_failed')
    }

    if (req.endpointKeyPolicy === 'replace' && req.apiKey !== undefined) {
      let keyed: unknown
      try {
        keyed = await this.ctx.port.request('providers.setKey', {
          providerId: req.providerId,
          apiKey: req.apiKey,
        })
      } catch (error: unknown) {
        await this.emitPartialWriteSnapshot(req.providerId, 'new_key_failed')
        throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
      }
      if (
        !isRecord(keyed) ||
        keyed.id !== req.providerId ||
        !isRecord(keyed.key) ||
        keyed.key.set !== true
      ) {
        await this.emitPartialWriteSnapshot(req.providerId, 'new_key_failed')
        throw new PreviewError('request_failed')
      }
    }

    if (this.activeSyncPreview?.providerId === req.providerId) {
      this.activeSyncPreview = null
    }

    const updated = await this.readSnapshotBody()
    const updatedWire = updated.body.providers.find((item) => item.id === req.providerId)
    if (!updatedWire) throw new PreviewError('not_found')
    if (req.name !== undefined && updatedWire.name !== req.name) {
      throw new PreviewError('request_failed')
    }
    if (req.endpointKeyPolicy === 'clear' && updatedWire.keyConfigured) {
      throw new PreviewError('request_failed')
    }
    if (req.endpointKeyPolicy === 'replace' && !updatedWire.keyConfigured) {
      throw new PreviewError('request_failed')
    }
    if (addressChanged && (updatedWire.hasCustomHeaders || updatedWire.hasBalanceSpec)) {
      throw new PreviewError('request_failed')
    }
    if (req.endpoints !== undefined) {
      const expectedProtocols = providerProtocols({ endpoints: req.endpoints })
      if (!isDeepStrictEqual(updatedWire.protocols, expectedProtocols)) {
        throw new PreviewError('request_failed')
      }
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleSetKey(providerId: string, apiKey: string): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const existing = current.rawProviders.get(providerId)
    if (!existing) throw new PreviewError('not_found')
    if (existing.kind === 'plugin') throw new PreviewError('operation_restricted')

    let rawResult: unknown
    try {
      rawResult = await this.ctx.port.request('providers.setKey', { providerId, apiKey })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (
      !isRecord(rawResult) ||
      rawResult.id !== providerId ||
      !isRecord(rawResult.key) ||
      rawResult.key.set !== true
    ) {
      throw new PreviewError('request_failed')
    }

    const updated = await this.readSnapshotBody()
    const wire = updated.body.providers.find((item) => item.id === providerId)
    if (!wire || !wire.keyConfigured) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleClearKey(providerId: string): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const existing = current.rawProviders.get(providerId)
    if (!existing) throw new PreviewError('not_found')
    if (existing.kind === 'plugin') throw new PreviewError('operation_restricted')

    let rawResult: unknown
    try {
      rawResult = await this.ctx.port.request('providers.clearKey', { providerId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (
      !isRecord(rawResult) ||
      rawResult.id !== providerId ||
      !isRecord(rawResult.key) ||
      rawResult.key.set !== false
    ) {
      throw new PreviewError('request_failed')
    }

    const updated = await this.readSnapshotBody()
    const wire = updated.body.providers.find((item) => item.id === providerId)
    if (!wire || wire.keyConfigured) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleToggleModel(
    providerId: string,
    modelId: string,
    enabled: boolean,
  ): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const provider = current.rawProviders.get(providerId)
    if (!provider) throw new PreviewError('not_found')
    if (provider.kind === 'plugin') throw new PreviewError('operation_restricted')
    const models = Array.isArray(provider.models) ? provider.models : []
    if (!models.some((m) => isRecord(m) && m.id === modelId)) {
      throw new PreviewError('not_found')
    }
    if (!enabled) {
      const { protectedByModel } = protectedModelsForProvider(
        providerId,
        current.rawConfigs,
        current.visibleAgents,
      )
      if (protectedByModel.has(modelId)) {
        throw new PreviewError('operation_restricted')
      }
    }

    const nextModels: ProviderModel[] = models.map((m) => {
      if (m.id !== modelId) return m
      const next: ProviderModel = { ...m, enabled, userModified: true }
      delete next.isNew
      return next
    })

    let rawUpdated: unknown
    try {
      rawUpdated = await this.ctx.port.request('providers.update', {
        providerId,
        patch: { models: nextModels },
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!isRecord(rawUpdated) || rawUpdated.id !== providerId) {
      throw new PreviewError('request_failed')
    }

    const updated = await this.readSnapshotBody()
    const wire = updated.body.providers.find((item) => item.id === providerId)
    const updatedModel = wire?.models.find((m) => m.id === modelId)
    if (!updatedModel || updatedModel.enabled !== enabled) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleUpsertModel(
    providerId: string,
    input: ParsedModelInput,
  ): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const provider = current.rawProviders.get(providerId)
    if (!provider) throw new PreviewError('not_found')
    if (provider.kind === 'plugin') throw new PreviewError('operation_restricted')

    const configured = new Set(providerProtocols(provider))
    if (input.protocols && input.protocols.some((proto) => !configured.has(proto))) {
      throw new PreviewError('operation_restricted')
    }

    const models = Array.isArray(provider.models) ? [...provider.models] : []
    const existingIdx = models.findIndex((m) => isRecord(m) && m.id === input.id)
    if (existingIdx >= 0) {
      if (!input.enabled) {
        const { protectedByModel } = protectedModelsForProvider(
          providerId,
          current.rawConfigs,
          current.visibleAgents,
        )
        if (protectedByModel.has(input.id)) {
          throw new PreviewError('operation_restricted')
        }
      }
      const prev = models[existingIdx]!
      const next: ProviderModel = {
        ...prev,
        id: input.id,
        contextWindow: input.contextWindow,
        enabled: input.enabled,
        userModified: true,
      }
      if (input.name) next.name = input.name
      else delete next.name
      if (input.reasoning !== undefined) next.reasoning = input.reasoning
      else delete next.reasoning
      if (input.protocols) next.protocols = input.protocols
      else delete next.protocols
      delete next.isNew
      models[existingIdx] = next
    } else {
      if (models.length >= PROVIDER_MAX_MODELS) {
        throw new PreviewError('operation_restricted')
      }
      models.push({
        id: input.id,
        ...(input.name ? { name: input.name } : {}),
        contextWindow: input.contextWindow,
        ...(input.reasoning !== undefined ? { reasoning: input.reasoning } : {}),
        ...(input.protocols ? { protocols: input.protocols } : {}),
        price: null,
        enabled: input.enabled,
        source: 'custom',
        userModified: true,
      })
    }

    let rawUpdated: unknown
    try {
      rawUpdated = await this.ctx.port.request('providers.update', {
        providerId,
        patch: { models },
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!isRecord(rawUpdated) || rawUpdated.id !== providerId) {
      throw new PreviewError('request_failed')
    }

    if (this.activeSyncPreview?.providerId === providerId) {
      this.activeSyncPreview = null
    }

    const updated = await this.readSnapshotBody()
    const wire = updated.body.providers.find((item) => item.id === providerId)
    const saved = wire?.models.find((m) => m.id === input.id)
    if (!saved || saved.enabled !== input.enabled || saved.contextWindow !== input.contextWindow) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleRemoveModel(
    providerId: string,
    modelId: string,
  ): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const provider = current.rawProviders.get(providerId)
    if (!provider) throw new PreviewError('not_found')
    if (provider.kind === 'plugin') throw new PreviewError('operation_restricted')
    const models = Array.isArray(provider.models) ? provider.models : []
    if (!models.some((m) => isRecord(m) && m.id === modelId)) {
      throw new PreviewError('not_found')
    }

    const { protectedByModel, providerReferenced } = protectedModelsForProvider(
      providerId,
      current.rawConfigs,
      current.visibleAgents,
    )
    if (protectedByModel.has(modelId)) {
      throw new PreviewError('operation_restricted')
    }
    if (providerReferenced && models.length <= 1) {
      throw new PreviewError('operation_restricted')
    }

    const nextModels = models.filter((m) => m.id !== modelId)
    let rawUpdated: unknown
    try {
      rawUpdated = await this.ctx.port.request('providers.update', {
        providerId,
        patch: { models: nextModels },
      })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }
    if (!isRecord(rawUpdated) || rawUpdated.id !== providerId) {
      throw new PreviewError('request_failed')
    }

    if (this.activeSyncPreview?.providerId === providerId) {
      this.activeSyncPreview = null
    }

    const updated = await this.readSnapshotBody()
    const wire = updated.body.providers.find((item) => item.id === providerId)
    if (!wire || wire.models.some((m) => m.id === modelId)) {
      throw new PreviewError('request_failed')
    }
    return this.commitSnapshot(updated.body)
  }

  private async handleRemoveProvider(providerId: string): Promise<WireProvidersSnapshot> {
    const current = await this.readSnapshotBody()
    const existing = current.rawProviders.get(providerId)
    if (!existing) throw new PreviewError('not_found')
    if (existing.kind === 'plugin') throw new PreviewError('operation_restricted')
    const { providerReferenced } = protectedModelsForProvider(
      providerId,
      current.rawConfigs,
      current.visibleAgents,
    )
    if (providerReferenced) throw new PreviewError('operation_restricted')

    try {
      await this.ctx.port.request('providers.remove', { providerId })
    } catch (error: unknown) {
      throw new PreviewError(toSafeErrorCode(error, 'request_failed'))
    }

    if (this.activeSyncPreview?.providerId === providerId) {
      this.activeSyncPreview = null
    }

    const updated = await this.readSnapshotBody()
    if (updated.rawProviders.has(providerId)) {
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

  private async catalogSnapshot() {
    const catalog = this.ctx.port
      .request('providers.presets', undefined)
      .then((manifest) => {
        const presets = manifest.presets.map(projectPreset)
        this.catalog = manifest
        return { catalog: { sequence: manifest.sequence, presets } }
      })
      .catch((error) => ({ catalogError: toSafeErrorCode(error, 'request_failed') }))
    // A failed config scan must not hide already configured providers.
    const snapshot = await this.handleDiscover().catch(async (error) => {
      const { body } = await this.readSnapshotBody()
      return {
        ...this.commitSnapshot(body),
        discoveryError: toSafeErrorCode(error, 'request_failed'),
      }
    })
    return { ...snapshot, ...(await catalog) }
  }

  async handle(_id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closed) throw new PreviewError('operation_restricted')
    const req = parseRequest(data, this.catalog)
    switch (req.action) {
      case 'list':
      case 'refresh': {
        if (req.catalog) return this.catalogSnapshot()
        const { body } = await this.readSnapshotBody()
        return this.commitSnapshot(body)
      }
      case 'discover':
        return this.handleDiscover()
      case 'bind':
        return this.handleBind(req.agentId, req.providerId, req.convert)
      case 'unbind':
        return this.handleUnbind(req.agentId, req.providerId)
      case 'setOfficialDisabled':
        return this.handleSetOfficialDisabled(req.agentId, req.disabled)
      case 'setDefault':
        return this.handleSetDefault(req.agentId, req.target)
      case 'setConvert':
        return this.handleSetConvert(req.agentId, req.providerId, req.convert)
      case 'importDiscovered':
        return this.handleImportDiscovered(req.opaqueId)
      case 'probeProvider':
        return this.handleProbeProvider(req.providerId)
      case 'syncModels':
        return this.handleSyncModels(req.providerId)
      case 'applyModelSync':
        return this.handleApplyModelSync(req.providerId, req.syncToken, req.addIds, req.removeIds)
      case 'createProvider':
        return this.handleCreateProvider(req)
      case 'updateProvider':
        return this.handleUpdateProvider(req)
      case 'setKey':
        return this.handleSetKey(req.providerId, req.apiKey)
      case 'clearKey':
        return this.handleClearKey(req.providerId)
      case 'toggleModel':
        return this.handleToggleModel(req.providerId, req.modelId, req.enabled)
      case 'upsertModel':
        return this.handleUpsertModel(req.providerId, req.model)
      case 'removeModel':
        return this.handleRemoveModel(req.providerId, req.modelId)
      case 'removeProvider':
        return this.handleRemoveProvider(req.providerId)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    this.discoveredTokens.clear()
    this.activeSyncPreview = null
    await this.syncing
  }
}
