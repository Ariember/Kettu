// Live model providers service for GPUI --live mode (`providers.*`, `agentProviders.*`).
// Projects only safe, credential-free metadata and requires explicit confirmation on all
// binding and default-route mutations, operating strictly on already-configured providers.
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
} from '@shared/providers'
import type { ServiceContext } from './live-services'
import { PreviewError, toSafeErrorCode } from './protocol'

const LIST_KEYS = new Set(['action'])
const BIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed', 'convert'])
const UNBIND_KEYS = new Set(['action', 'agentId', 'providerId', 'confirmed'])
const SET_DEFAULT_KEYS = new Set(['action', 'agentId', 'target', 'confirmed'])
const SET_CONVERT_KEYS = new Set(['action', 'agentId', 'providerId', 'convert', 'confirmed'])
const DEFAULT_OFFICIAL_KEYS = new Set(['kind'])
const DEFAULT_PROVIDER_KEYS = new Set(['kind', 'providerId', 'model'])

const MAX_PROVIDERS = 128
const MAX_AGENTS = 64
const CURRENCY_RE = /^[A-Z]{3}$/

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

type ParsedDefaultTarget =
  { kind: 'official' } | { kind: 'provider'; providerId: string; model?: string } | null

type ParsedRequest =
  | { action: 'list' | 'refresh' }
  | { action: 'bind'; agentId: AgentId; providerId: string; convert?: boolean }
  | { action: 'unbind'; agentId: AgentId; providerId: string }
  | { action: 'setDefault'; agentId: AgentId; target: ParsedDefaultTarget }
  | { action: 'setConvert'; agentId: AgentId; providerId: string; convert: boolean }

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

export interface WireProvidersSnapshot {
  revision: number
  providers: WireProvider[]
  agents: WireAgentProviders[]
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

// Extract only host[:port] from HTTP(S) endpoints without credentials, paths, or query params.
function safeHostLabel(endpoints: ProviderEndpoints): string | null {
  for (const proto of PROVIDER_PROTOCOLS) {
    const raw = endpoints[proto]
    if (typeof raw !== 'string') continue
    const trimmed = raw.trim()
    if (!trimmed || trimmed.length > PROVIDER_MAX_URL_CHARS || hasControlOrSurrogate(trimmed)) {
      continue
    }
    try {
      const parsed = new URL(trimmed)
      if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') continue
      if (parsed.username !== '' || parsed.password !== '') continue
      const hostname = parsed.hostname.trim().toLowerCase()
      if (!hostname || hasControlOrSurrogate(hostname)) continue
      return parsed.port ? `${hostname}:${parsed.port}` : hostname
    } catch {
      continue
    }
  }
  return null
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
  private syncing?: Promise<void>
  private dirty = false

  constructor(private readonly ctx: ServiceContext) {}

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

    return { body: { providers, agents }, rawProviders, visibleAgents }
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
      case 'bind':
        return this.handleBind(req.agentId, req.providerId, req.convert)
      case 'unbind':
        return this.handleUnbind(req.agentId, req.providerId)
      case 'setDefault':
        return this.handleSetDefault(req.agentId, req.target)
      case 'setConvert':
        return this.handleSetConvert(req.agentId, req.providerId, req.convert)
    }
  }

  async close(): Promise<void> {
    this.closed = true
    await this.syncing
  }
}
