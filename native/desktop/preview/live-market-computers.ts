// Cross-computer Marketplace service (`computers.*` actions) for GPUI `--live` mode.
// Implements Compare Computers (2..4 side-by-side), Install on Other Computers (per-item
// computer rail, multi-host install picker, skill name conflict detection, MCP fingerprint
// matching, per-computer OAuth & keychain isolation, and plugin consent verification with
// `package_changed` protection), and "Set up <to> like <from>" with FIFO interactive ask queue.
// Delegates actual MCP and Plugin operations to MarketServers and MarketPluginLifecycle bound
// to each host's real port + admin port and strictly validates remote `settingsGeneration`.
import { randomBytes } from 'node:crypto'
import process from 'node:process'
import type { HostEvent } from '@shared/agent-host'
import type { AgentId } from '@shared/agents'
import { listingIdOf } from '@shared/market-community'
import { LISTING_ID } from '@shared/market-publish'
import type { MarketServer, McpSpec, SkillSource } from '@shared/marketplace'
import {
  buildMatrix,
  collectNeedsYou,
  computeOnOtherComputers,
  countMatrix,
  countUpdates,
  defaultPickedIds,
  defaultSetUpPicks,
  filterCompareGroups,
  isAttention,
  MATRIX_KINDS,
  MAX_COMPARE_COMPUTERS,
  MIN_COMPARE_COMPUTERS,
  missingOn,
  pickBestSourceForTarget,
  pickDefaultCompareIds,
  pickSetUpGap,
  resolveComputerChoices,
  resolveMultiHostPluginBatchOutcome,
  shapeRailRow,
  summarizePresence,
  thingKey,
  type AttentionFailure,
  type ComputerFacts,
  type ComputerThing,
  type ItemFacts,
  type MatrixKind,
} from '@shared/marketplace-computers'
import { PLUGIN_ID, type InstalledKettuPlugin, type PluginSource } from '@shared/plugins'
import type { Platform } from '@shared/platform'
import { PortRequestError } from '@shared/port-rpc'
import type { LiveMcpInstall } from './live-mcp-install'
import {
  MarketPluginLifecycle,
  type PluginInspectMeta,
  type WirePluginInstallPreview,
} from './live-market-plugins'
import { MarketServers, type RemoteMarketAdmin } from './live-market-servers'
import type { LiveNative } from './live-native'
import type { RemoteEvent, RemoteHub } from './live-remote-hub'
import type { Service, ServiceContext } from './live-services'
import type { LiveSettings } from './live-settings'
import { PreviewError, toSafeErrorCode } from './protocol'
import {
  checkAllowedKeys,
  COMPARE_PLAN_HANDLE_RE,
  describeNativePluginId,
  failureKey,
  findInstalledMcpMatch,
  formatErrorReason,
  hasForbiddenChars,
  hostCellKey,
  installCommunityWorkflowOnHost,
  installFallbackMcpOnHost,
  installSkillOnHost,
  isRecord,
  localHostName,
  MAX_BATCH_KEYS,
  MAX_ITEM_ID_CHARS,
  MAX_TITLE_CHARS,
  mcpOAuthFlowOf,
  mcpServerAsks,
  normalizePlatform,
  parseAgentsChoice,
  parseExpectedGenerations,
  parseHostIdList,
  parseOptionalHostId,
  pluginConsentFingerprint,
  pluginKeyOfSource,
  projectWireServerInputs,
  projectWireThing,
  readLocalHostInventory,
  readRemoteHostInventory,
  removeSkillOnHost,
  resolveTargetAgents,
  sanitizeText,
  toWireComputerFacts,
  type HostInventory,
  type HostThingEntry,
  type InstallFailureRecord,
  type WireComputerFacts,
  type WireComputerThing,
  type WireComputerWhy,
  type WireInstallFailure,
  type WireInstallTargetResult,
  type WireMatrixCell,
  type WireMatrixGroup,
  type WireNeedsYouItem,
  type WireOtherComputerItem,
  type WireQueuedAsk,
  type WireRailComputerRow,
  type WireRailRowState,
  type WireSetUpGap,
} from './live-market-computers-helpers'

export type LiveRemoteHub = RemoteHub

export type {
  WireComputerFacts,
  WireComputerThing,
  WireComputerWhy,
  WireInstallFailure,
  WireInstallTargetResult,
  WireMatrixCell,
  WireMatrixGroup,
  WireNeedsYouItem,
  WireOtherComputerItem,
  WireQueuedAsk,
  WireRailComputerRow,
  WireRailRowState,
  WireSetUpGap,
}

export interface WireComputersOverview {
  action: 'computers.overview'
  chosenHostId: string | null
  computers: WireComputerFacts[]
  defaultCompareIds: (string | null)[]
  selectedCompareIds: (string | null)[]
  onlyDifferences: boolean
  matrix: WireMatrixGroup[]
  shownCount: number
  hiddenCount: number
  totalThings: number
  updateCount: number
  needsYou: WireNeedsYouItem[]
  setupGap: WireSetUpGap | null
  onOtherComputers: WireOtherComputerItem[]
  failures: WireInstallFailure[]
}

export interface WireItemRailResponse {
  action: 'computers.itemRail'
  itemKey: string
  kind: MatrixKind | 'native'
  id: string
  title: string
  meta: string
  presence: { installed: number; total: number; state: 'none' | 'some' | 'all' }
  defaultPicked: (string | null)[]
  rows: WireRailComputerRow[]
  ask: 'consent' | 'sign-in' | 'key' | null
  inputs: ReturnType<typeof projectWireServerInputs>
  oauthFlow: 'browser' | 'device' | null
  pluginSource: PluginSource | null
}

export interface WireSetupLikePlanResponse {
  action: 'computers.setupLikePlan'
  from: WireComputerFacts | null
  to: WireComputerFacts | null
  fromCount: number
  sharedCount: number
  missing: WireComputerThing[]
  defaultPicks: string[]
  availableSources: WireComputerFacts[]
  availableTargets: WireComputerFacts[]
}

export interface WireSetupLikeRunResponse {
  action: 'computers.setupLikeRun'
  fromHostId: string | null
  toHostId: string | null
  toName: string
  done: number
  asks: number
  failed: number
  results: (WireInstallTargetResult & { key: string; name: string })[]
  queuedAsks: WireQueuedAsk[]
}

export interface WirePluginInspectResponse {
  action: 'computers.pluginInspect'
  handle: string | null
  hostId: string | null
  hostName: string
  hostGeneration: number | null
  thingKey: string
  preview: WirePluginInstallPreview
  eligibleOtherHostIds: (string | null)[]
}

export interface WirePluginBatchInstallResponse {
  action: 'computers.pluginInstall'
  allFailed: boolean
  shouldClose: boolean
  results: WireInstallTargetResult[]
}

const OVERVIEW_KEYS = new Set([
  'action',
  'refresh',
  'chosenHostId',
  'compareIds',
  'onlyDifferences',
])
const ITEM_RAIL_KEYS = new Set([
  'action',
  'kind',
  'id',
  'title',
  'name',
  'listingId',
  'sourceKind',
  'githubUrl',
  'desktopOnly',
  'platforms',
  'refresh',
])
const INSTALL_ON_KEYS = new Set([
  'action',
  'thingKey',
  'item',
  'hostIds',
  'expectedGenerations',
  'agents',
  'values',
  'connectOAuth',
  'detectSignIn',
])
const SETUP_PLAN_KEYS = new Set(['action', 'fromHostId', 'toHostId', 'refresh'])
const SETUP_RUN_KEYS = new Set(['action', 'fromHostId', 'toHostId', 'toGeneration', 'keys'])
const PLUGIN_INSPECT_KEYS = new Set([
  'action',
  'hostId',
  'thingKey',
  'source',
  'meta',
  'expectedGeneration',
])
const PLUGIN_INSTALL_KEYS = new Set([
  'action',
  'handle',
  'hostIds',
  'expectedGenerations',
  'acceptRecall',
  'includeRequired',
])
const PLUGIN_DISCARD_KEYS = new Set(['action', 'handle'])
const MCP_OAUTH_CONNECT_KEYS = new Set([
  'action',
  'hostId',
  'serverId',
  'thingKey',
  'listingId',
  'agents',
  'expectedGeneration',
])
const MCP_OAUTH_SIMPLE_KEYS = new Set(['action', 'hostId', 'serverId'])
const MCP_DETECT_KEYS = new Set(['action', 'hostId', 'serverId', 'listingId', 'url', 'headers'])
const UPDATE_ITEM_KEYS = new Set(['action', 'hostId', 'thingKey', 'expectedGeneration'])
const REMOVE_ITEM_KEYS = new Set(['action', 'hostId', 'thingKey', 'confirm', 'expectedGeneration'])
const RETRY_ATTENTION_KEYS = new Set(['action', 'hostId', 'thingKey', 'expectedGeneration'])
const DISMISS_FAILURE_KEYS = new Set(['action', 'hostId', 'thingKey'])

const MAX_STAGED_PLUGIN_PLANS = 16
const EVENT_COALESCE_MS = 350

interface HostServicePoolEntry {
  hostId: string | null
  generation: number | null
  servers: MarketServers
  plugins: MarketPluginLifecycle<{ id: string }>
}

interface StagedComparePluginPlan {
  handle: string
  hostId: string | null
  hostGeneration: number | null
  innerHandle: string
  source: PluginSource
  meta: PluginInspectMeta
  thingKey: string
  name: string
  metaText: string
  fingerprint: string
  listingId: string | null
  version: string | null
  createdAt: number
}

interface ResolvedItemDescriptor {
  kind: 'mcp' | 'skill' | 'plugin' | 'workflow' | 'native'
  id: string
  key: string
  title: string
  name: string
  listingId: string | null
  skillSource: SkillSource | null
  pluginSource: PluginSource | null
  mcpServer: MarketServer | null
  mcpSpec: McpSpec | null
  mcpSourceKind: 'registry' | 'kettu' | 'manual' | null
  itemFacts: ItemFacts
  meta: string
  official: boolean
}

function parseInputValues(raw: unknown): Record<string, string> {
  if (raw === undefined || raw === null) return {}
  if (!isRecord(raw)) throw new PreviewError('invalid_request')
  const entries = Object.entries(raw)
  if (entries.length > 64) throw new PreviewError('invalid_request')
  const out: Record<string, string> = {}
  for (const [k, v] of entries) {
    if (k.length === 0 || k.length > 128 || hasForbiddenChars(k)) {
      throw new PreviewError('invalid_request')
    }
    if (typeof v !== 'string' || v.length > 4096 || v.includes('\0')) {
      throw new PreviewError('invalid_request')
    }
    out[k] = v
  }
  return out
}

function parseThingKey(raw: unknown): string {
  if (
    typeof raw !== 'string' ||
    raw.length < 3 ||
    raw.length > MAX_ITEM_ID_CHARS + 24 ||
    hasForbiddenChars(raw) ||
    !raw.includes(':')
  ) {
    throw new PreviewError('invalid_request')
  }
  return raw
}

function parsePluginSourceInput(raw: unknown): PluginSource {
  if (!isRecord(raw) || typeof raw.kind !== 'string') {
    throw new PreviewError('invalid_request')
  }
  if (raw.kind === 'kettu') {
    if (typeof raw.id !== 'string' || !LISTING_ID.test(raw.id)) {
      throw new PreviewError('invalid_request')
    }
    return { kind: 'kettu', id: raw.id }
  }
  if (raw.kind === 'github') {
    if (typeof raw.url !== 'string' || raw.url.length === 0 || raw.url.length > 512) {
      throw new PreviewError('invalid_request')
    }
    return { kind: 'github', url: raw.url.trim() }
  }
  throw new PreviewError('invalid_request')
}

export class MarketComputers implements Required<Service> {
  private readonly inventories = new Map<string | null, HostInventory>()
  private readonly desktopInfo = new Map<string, boolean | null>()
  private readonly desktopInfoGeneration = new Map<string, number | null>()
  private readonly hostPools = new Map<string | null, HostServicePoolEntry>()
  private readonly stagedPluginPlans = new Map<string, StagedComparePluginPlan>()
  private readonly failures = new Map<string, InstallFailureRecord>()
  private readonly busyKeys = new Set<string>()
  private readonly lastEmitAt = new Map<string, number>()
  private unsubHub?: () => void
  private closing = false

  constructor(
    private readonly ctx: ServiceContext,
    private readonly settings?: LiveSettings,
    private readonly hub?: LiveRemoteHub,
    private readonly native?: LiveNative,
    private readonly installer?: LiveMcpInstall,
  ) {
    if (this.hub && typeof this.hub.subscribe === 'function') {
      this.unsubHub = this.hub.subscribe((event) => this.onHubEvent(event))
    }
  }

  private emitCoalesced(eventName: string, extra?: Record<string, unknown>): void {
    if (this.closing) return
    const now = Date.now()
    const key = `${eventName}:${String(extra?.hostId ?? '')}`
    const prev = this.lastEmitAt.get(key) ?? 0
    if (now - prev < EVENT_COALESCE_MS) return
    this.lastEmitAt.set(key, now)
    this.ctx.emit(0, { event: eventName, ...extra })
  }

  private onHubEvent(event: RemoteEvent): void {
    if (this.closing) return
    if (event.type === 'event') {
      const pool = this.hostPools.get(event.hostId)
      if (pool) {
        pool.servers.receive(event.event)
      }
      const t = event.event.type
      if (
        t === 'plugins.changed' ||
        t === 'market.connectionChanged' ||
        t === 'market.mcpCheckChanged' ||
        t === 'market.mcpToolsChanged' ||
        t === 'market.keysChanged' ||
        t === 'workflows.changed'
      ) {
        this.emitCoalesced('computers.changed', { hostId: event.hostId })
      }
      return
    }
    if (event.type === 'closed' || event.type === 'resync') {
      void this.evictHostPool(event.hostId)
      this.desktopInfo.delete(event.hostId)
      this.desktopInfoGeneration.delete(event.hostId)
      this.emitCoalesced('computers.changed', { hostId: event.hostId })
      return
    }
    if (event.type === 'changed') {
      this.emitCoalesced('computers.changed')
    }
  }

  receive(event: HostEvent): void {
    if (this.closing) return
    const localPool = this.hostPools.get(null)
    if (localPool) {
      localPool.servers.receive(event)
    }
    switch (event.type) {
      case 'plugins.changed':
      case 'market.connectionChanged':
      case 'market.mcpCheckChanged':
      case 'market.mcpToolsChanged':
      case 'market.keysChanged':
      case 'workflows.changed':
        this.emitCoalesced('computers.changed', { hostId: null })
        break
    }
  }

  async close(): Promise<void> {
    this.closing = true
    this.unsubHub?.()
    this.unsubHub = undefined

    const discardOps: Promise<void>[] = []
    for (const plan of this.stagedPluginPlans.values()) {
      const pool = this.hostPools.get(plan.hostId)
      if (pool) {
        discardOps.push(
          pool.plugins.discardHandle(plan.innerHandle).then(
            () => {},
            () => {},
          ),
        )
      }
    }
    this.stagedPluginPlans.clear()
    await Promise.all(discardOps)

    const pools = [...this.hostPools.values()]
    this.hostPools.clear()
    await Promise.all(
      pools.map(async (pool) => {
        await Promise.all([
          pool.servers.close().catch(() => {}),
          pool.plugins.close().catch(() => {}),
        ])
      }),
    )

    this.inventories.clear()
    this.desktopInfo.clear()
    this.desktopInfoGeneration.clear()
    this.failures.clear()
    this.busyKeys.clear()
    this.lastEmitAt.clear()
  }

  private async evictHostPool(hostId: string | null): Promise<void> {
    for (const [handle, plan] of [...this.stagedPluginPlans.entries()]) {
      if (plan.hostId === hostId) {
        this.stagedPluginPlans.delete(handle)
      }
    }
    const existing = this.hostPools.get(hostId)
    if (!existing) return
    this.hostPools.delete(hostId)
    await Promise.all([
      existing.servers.close().catch(() => {}),
      existing.plugins.close().catch(() => {}),
    ])
  }

  private assertRemoteHostReady(hostId: string, expectedGeneration?: number): number {
    if (!this.hub) throw new PreviewError('agent_unavailable')
    const gen = this.hub.settingsGeneration(hostId)
    if (gen === null) throw new PreviewError('agent_unavailable')
    if (expectedGeneration !== undefined && expectedGeneration !== gen) {
      throw new PreviewError('conflict')
    }
    return gen
  }

  private createScopedContext(hostId: string | null, port: ServiceContext['port']): ServiceContext {
    const cloudForHost = (): boolean => {
      if (hostId === null) return this.ctx.cloud()
      return this.inventories.get(hostId)?.cloudEnabled ?? true
    }
    const catalogForHost = (): boolean => {
      if (hostId === null) {
        return this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud()
      }
      const inv = this.inventories.get(hostId)
      return inv ? inv.cloudEnabled || inv.marketplaceCatalog : true
    }
    return {
      ...this.ctx,
      profile: hostId === null ? this.ctx.profile : '',
      port,
      cloud: cloudForHost,
      marketplaceCatalog: catalogForHost,
      emit: (_id: number, payload: unknown) => {
        if (this.closing || !isRecord(payload)) return
        if (payload.event === 'servers.oauth') {
          this.ctx.emit(0, {
            event: 'computers.oauth',
            hostId,
            serverId: payload.serverId,
            connectionState: payload.connectionState,
            oauth: payload.oauth,
            ...(payload.removedFresh === true ? { removedFresh: true } : {}),
          })
          return
        }
        if (payload.event === 'servers.changed') {
          this.emitCoalesced('computers.changed', { hostId })
        }
      },
    }
  }

  private getOrCreateHostPool(
    hostId: string | null,
    expectedGeneration?: number,
  ): HostServicePoolEntry {
    if (hostId === null) {
      const existing = this.hostPools.get(null)
      if (existing) return existing
      const scopedCtx = this.createScopedContext(null, this.ctx.port)
      const entry: HostServicePoolEntry = {
        hostId: null,
        generation: null,
        servers: new MarketServers(scopedCtx, this.settings, this.installer, undefined),
        plugins: new MarketPluginLifecycle<{ id: string }>(scopedCtx, {
          sanitizeText,
          safeTokenLabel: (v, max = 128) => sanitizeText(v, max) || null,
          projectInstalledPlugin: (plugin: InstalledKettuPlugin) => ({ id: plugin.id }),
          setKnownPlugins: () => {},
        }),
      }
      this.hostPools.set(null, entry)
      return entry
    }

    const gen = this.assertRemoteHostReady(hostId, expectedGeneration)
    const existing = this.hostPools.get(hostId)
    if (existing && existing.generation === gen) {
      return existing
    }
    if (existing) {
      void this.evictHostPool(hostId)
    }
    if (!this.hub) throw new PreviewError('agent_unavailable')
    const port = this.hub.port(hostId)
    const admin = this.hub.marketAdminPort(hostId)
    const scopedCtx = this.createScopedContext(hostId, port)
    const entry: HostServicePoolEntry = {
      hostId,
      generation: gen,
      servers: new MarketServers(scopedCtx, undefined, undefined, admin),
      plugins: new MarketPluginLifecycle<{ id: string }>(scopedCtx, {
        sanitizeText,
        safeTokenLabel: (v, max = 128) => sanitizeText(v, max) || null,
        projectInstalledPlugin: (plugin: InstalledKettuPlugin) => ({ id: plugin.id }),
        setKnownPlugins: () => {},
      }),
    }
    this.hostPools.set(hostId, entry)
    return entry
  }

  private resolveHostAccess(
    hostId: string | null,
    expectedGeneration?: number,
  ): {
    port: ServiceContext['port']
    settings?: LiveSettings
    remoteAdmin?: RemoteMarketAdmin
    generation: number | null
  } {
    if (hostId === null) {
      return {
        port: this.ctx.port,
        settings: this.settings,
        generation: null,
      }
    }
    const gen = this.assertRemoteHostReady(hostId, expectedGeneration)
    if (!this.hub) throw new PreviewError('agent_unavailable')
    return {
      port: this.hub.port(hostId),
      remoteAdmin: this.hub.marketAdminPort(hostId),
      generation: gen,
    }
  }

  private async resolveDesktopFlag(
    hostId: string,
    generation: number | null,
  ): Promise<boolean | null> {
    if (!this.hub || generation === null) return this.desktopInfo.get(hostId) ?? null
    if (this.desktopInfo.has(hostId) && this.desktopInfoGeneration.get(hostId) === generation) {
      return this.desktopInfo.get(hostId) ?? null
    }
    if (typeof this.hub.updatesPort !== 'function') {
      return null
    }
    try {
      const info = await this.hub.updatesPort(hostId).info()
      const flag = info?.remoteSwitch === true
      this.desktopInfo.set(hostId, flag)
      this.desktopInfoGeneration.set(hostId, generation)
      return flag
    } catch {
      return this.desktopInfo.get(hostId) ?? null
    }
  }

  private buildComputerList(): {
    facts: ComputerFacts[]
    meta: Map<
      string | null,
      {
        via: string | null
        generation: number | null
        cachedOnly: boolean
        readError: string | null
      }
    >
  } {
    const facts: ComputerFacts[] = []
    const meta = new Map<
      string | null,
      {
        via: string | null
        generation: number | null
        cachedOnly: boolean
        readError: string | null
      }
    >()

    const localFacts: ComputerFacts = {
      id: null,
      name: localHostName(this.settings),
      platform: normalizePlatform(process.platform),
      thisComputer: true,
      online: true,
      connecting: false,
      lastOnlineAt: null,
      desktop: true,
      owned: true,
    }
    facts.push(localFacts)
    meta.set(null, {
      via: 'local',
      generation: null,
      cachedOnly: false,
      readError: this.inventories.get(null)?.errorCode ?? null,
    })

    if (!this.hub) return { facts, meta }

    const rows = this.hub.list()
    const known = typeof this.hub.knownHosts === 'function' ? this.hub.knownHosts() : []
    const knownById = new Map(known.map((item) => [item.id, item]))

    for (const row of rows) {
      const status = knownById.get(row.id)
      const generation = this.hub.settingsGeneration(row.id)
      const online = row.online && generation !== null
      const connecting = !online && row.state === 'connecting'
      const lastOnlineAt = status?.lastOnlineAt ?? null
      const cachedInv = this.inventories.get(row.id)
      const owned = cachedInv?.errorCode !== 'forbidden' && cachedInv?.errorCode !== 'restricted'
      facts.push({
        id: row.id,
        name: sanitizeText(row.name, 80) || row.id,
        platform: normalizePlatform(row.platform),
        thisComputer: false,
        online,
        connecting,
        lastOnlineAt,
        desktop: this.desktopInfo.get(row.id) ?? null,
        owned,
      })
      meta.set(row.id, {
        via: row.via ?? null,
        generation,
        cachedOnly: !online && Boolean(cachedInv),
        readError: cachedInv?.errorCode ?? null,
      })
    }

    return { facts, meta }
  }

  private async refreshAllInventories(refreshUpdates: boolean): Promise<{
    facts: ComputerFacts[]
    meta: Map<
      string | null,
      {
        via: string | null
        generation: number | null
        cachedOnly: boolean
        readError: string | null
      }
    >
  }> {
    const locale = this.ctx.locale()
    const initial = this.buildComputerList()

    const tasks = initial.facts.map(async (computer) => {
      if (computer.id === null) {
        try {
          const inv = await readLocalHostInventory({
            port: this.ctx.port,
            settings: this.settings,
            native: this.native,
            locale,
            cloudEnabled: this.ctx.cloud(),
            marketplaceCatalog: this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud(),
            refreshUpdates,
          })
          this.inventories.set(null, inv)
        } catch (error) {
          const code = toSafeErrorCode(error, 'request_failed')
          const prev = this.inventories.get(null)
          if (prev) {
            prev.errorCode = code
          }
        }
        return
      }

      if (!computer.online || !this.hub) return
      const generation = this.hub.settingsGeneration(computer.id)
      if (generation === null) return

      await this.resolveDesktopFlag(computer.id, generation)

      try {
        const port = this.hub.port(computer.id)
        const admin = this.hub.marketAdminPort(computer.id)
        const inv = await readRemoteHostInventory({
          hostId: computer.id,
          generation,
          port,
          admin,
          locale,
          refreshUpdates,
        })
        this.inventories.set(computer.id, inv)
      } catch (error) {
        const code =
          error instanceof PortRequestError &&
          (error.code === 'forbidden' || error.code === 'restricted')
            ? error.code
            : toSafeErrorCode(error, 'request_failed')
        const prev = this.inventories.get(computer.id)
        if (prev) {
          this.inventories.set(computer.id, { ...prev, errorCode: code, generation })
        } else {
          this.inventories.set(computer.id, {
            hostId: computer.id,
            generation,
            readAt: Date.now(),
            cloudEnabled: true,
            marketplaceCatalog: false,
            servers: [],
            skills: [],
            plugins: [],
            workflows: [],
            nativePlugins: [],
            standings: {},
            mcpChecks: {},
            connections: {},
            mcpToolChanges: {},
            skillUpdates: {},
            entries: [],
            errorCode: code,
          })
        }
      }
    })

    await Promise.all(tasks)
    return this.buildComputerList()
  }

  private async refreshSingleHostInventory(hostId: string | null): Promise<void> {
    const locale = this.ctx.locale()
    if (hostId === null) {
      const inv = await readLocalHostInventory({
        port: this.ctx.port,
        settings: this.settings,
        native: this.native,
        locale,
        cloudEnabled: this.ctx.cloud(),
        marketplaceCatalog: this.ctx.marketplaceCatalog?.() ?? this.ctx.cloud(),
        refreshUpdates: false,
      })
      this.inventories.set(null, inv)
      return
    }
    if (!this.hub) return
    const generation = this.hub.settingsGeneration(hostId)
    if (generation === null) return
    try {
      const inv = await readRemoteHostInventory({
        hostId,
        generation,
        port: this.hub.port(hostId),
        admin: this.hub.marketAdminPort(hostId),
        locale,
        refreshUpdates: false,
      })
      this.inventories.set(hostId, inv)
    } catch {
      // Keep last cached snapshot if refresh failed transiently.
    }
  }

  private thingsMap(computers: readonly ComputerFacts[]): {
    things: Map<string | null, ComputerThing[]>
    entriesByHost: Map<string | null, HostThingEntry[]>
    refs: Map<string, HostThingEntry>
  } {
    const things = new Map<string | null, ComputerThing[]>()
    const entriesByHost = new Map<string | null, HostThingEntry[]>()
    const refs = new Map<string, HostThingEntry>()
    for (const computer of computers) {
      const entries = this.inventories.get(computer.id)?.entries ?? []
      entriesByHost.set(computer.id, entries)
      things.set(
        computer.id,
        entries.map((entry) => entry.thing),
      )
      for (const entry of entries) {
        if (!refs.has(entry.thing.key)) {
          refs.set(entry.thing.key, entry)
        }
      }
    }
    return { things, entriesByHost, refs }
  }

  private findSourceEntry(
    computers: readonly ComputerFacts[],
    key: string,
    preferredHostId?: string | null,
  ): { hostId: string | null; entry: HostThingEntry } | null {
    if (preferredHostId !== undefined) {
      const preferred = this.inventories
        .get(preferredHostId)
        ?.entries.find((candidate) => candidate.thing.key === key)
      if (preferred) return { hostId: preferredHostId, entry: preferred }
    }
    let fallback: { hostId: string | null; entry: HostThingEntry } | null = null
    for (const computer of computers) {
      const entry = this.inventories
        .get(computer.id)
        ?.entries.find((candidate) => candidate.thing.key === key)
      if (!entry) continue
      if (computer.online) return { hostId: computer.id, entry }
      fallback ??= { hostId: computer.id, entry }
    }
    return fallback
  }

  private recordFailure(record: InstallFailureRecord): void {
    this.failures.set(failureKey(record.hostId, record.key), record)
  }

  private clearFailure(hostId: string | null, key: string): void {
    this.failures.delete(failureKey(hostId, key))
  }

  private attentionFailures(): AttentionFailure[] {
    return [...this.failures.values()].map((item) => ({
      hostId: item.hostId,
      key: item.key,
      kind: item.kind,
      name: item.name,
      meta: item.meta,
      reason: item.reason,
    }))
  }

  private wireComputers(
    facts: readonly ComputerFacts[],
    meta: ReadonlyMap<
      string | null,
      {
        via: string | null
        generation: number | null
        cachedOnly: boolean
        readError: string | null
      }
    >,
  ): WireComputerFacts[] {
    return facts.map((computer) =>
      toWireComputerFacts(
        computer,
        meta.get(computer.id) ?? {
          via: null,
          generation: null,
          cachedOnly: false,
          readError: null,
        },
      ),
    )
  }

  private async handleOverview(data: Record<string, unknown>): Promise<WireComputersOverview> {
    checkAllowedKeys(data, OVERVIEW_KEYS)
    if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    if (data.onlyDifferences !== undefined && typeof data.onlyDifferences !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const chosenHostId = parseOptionalHostId(data.chosenHostId)
    let requestedCompare: (string | null)[] | null = null
    if (data.compareIds !== undefined && data.compareIds !== null) {
      requestedCompare = parseHostIdList(data.compareIds, MAX_COMPARE_COMPUTERS)
    }
    const onlyDifferences = data.onlyDifferences !== false

    const { facts, meta } = await this.refreshAllInventories(data.refresh === true)
    const { things, entriesByHost, refs } = this.thingsMap(facts)
    const effectiveChosen = facts.some((c) => c.id === chosenHostId) ? chosenHostId : null

    const defaultCompareIds = pickDefaultCompareIds(facts, things, effectiveChosen)
    const knownSet = new Set(facts.map((c) => c.id))
    let selectedCompareIds: (string | null)[]
    if (requestedCompare && requestedCompare.length > 0) {
      const filtered = requestedCompare.filter((id) => knownSet.has(id))
      if (filtered.length >= MIN_COMPARE_COMPUTERS || facts.length < MIN_COMPARE_COMPUTERS) {
        selectedCompareIds = filtered.slice(0, MAX_COMPARE_COMPUTERS)
      } else {
        const filled = [...filtered]
        for (const id of defaultCompareIds) {
          if (filled.length >= MIN_COMPARE_COMPUTERS) break
          if (!filled.includes(id)) filled.push(id)
        }
        selectedCompareIds = filled.slice(0, MAX_COMPARE_COMPUTERS)
      }
    } else {
      selectedCompareIds = defaultCompareIds
    }

    const selectedComputers = selectedCompareIds
      .map((id) => facts.find((c) => c.id === id))
      .filter((c): c is ComputerFacts => c !== undefined)

    const rawGroups = buildMatrix(selectedComputers, things, MATRIX_KINDS)
    const filtered = filterCompareGroups(rawGroups, selectedCompareIds, onlyDifferences)
    const { things: totalThings } = countMatrix(rawGroups, selectedComputers)
    const updateCount = countUpdates(rawGroups, selectedComputers)

    const matrix: WireMatrixGroup[] = filtered.groups.map((group) => ({
      kind: group.kind,
      rows: group.rows.map((row) => {
        const refEntry = refs.get(row.key)
        const wireRef = refEntry ? projectWireThing(refEntry) : null
        const cells: Record<string, WireMatrixCell> = {}
        for (const computer of selectedComputers) {
          const cell = row.cells.get(computer.id) ?? { kind: 'none' as const }
          const hostEntry = entriesByHost
            .get(computer.id)
            ?.find((candidate) => candidate.thing.key === row.key)
          if (cell.kind === 'has') {
            cells[hostCellKey(computer.id)] = {
              kind: 'has',
              state: cell.state,
              version: cell.version,
              latest: hostEntry?.thing.latest ?? null,
            }
          } else {
            cells[hostCellKey(computer.id)] = cell
          }
        }
        return {
          key: row.key,
          kind: row.kind,
          name: row.name,
          meta: row.meta,
          brand: wireRef?.brand ?? null,
          official: wireRef?.official ?? false,
          itemId: wireRef?.itemId ?? row.key,
          listingId: wireRef?.listingId ?? null,
          sourceKind:
            wireRef?.sourceKind ??
            (row.kind === 'mcp'
              ? 'mcp'
              : row.kind === 'skills'
                ? 'skill'
                : row.kind === 'workflows'
                  ? 'workflow'
                  : 'plugin'),
          ask: wireRef?.ask ?? null,
          cells,
        }
      }),
    }))

    const hostNameMap = new Map(facts.map((c) => [c.id, c.name]))
    const needsRaw = collectNeedsYou(facts, things, this.attentionFailures())
    const needsYou: WireNeedsYouItem[] = needsRaw.map((item) => {
      const entry = entriesByHost.get(item.hostId)?.find((e) => e.thing.key === item.key)
      const wire = entry ? projectWireThing(entry) : null
      let actionKind: WireNeedsYouItem['actionKind'] = 'review'
      if (item.notInstalled) {
        actionKind = 'retryInstall'
      } else if (entry?.source.kind === 'mcp') {
        actionKind =
          item.why === 'sign-in' ? 'signIn' : item.why === 'failed' ? 'checkMcp' : 'review'
      } else if (entry?.source.kind === 'plugin') {
        actionKind =
          item.why === 'failed' && entry.source.plugin.program?.state === 'failed'
            ? 'startProgram'
            : 'review'
      } else if (entry?.source.kind === 'native') {
        actionKind = item.why === 'failed' ? 'restartNative' : 'review'
      }
      return {
        id: item.id,
        hostId: item.hostId,
        hostName: hostNameMap.get(item.hostId) ?? item.hostId ?? 'This computer',
        key: item.key,
        kind: item.kind,
        name: item.name,
        meta: item.meta,
        why: item.why,
        reason: item.reason,
        notInstalled: item.notInstalled,
        actionKind,
        itemId: wire?.itemId ?? item.key,
        listingId: wire?.listingId ?? null,
      }
    })

    const gap = pickSetUpGap(facts, things)
    const setupGap: WireSetUpGap | null = gap
      ? {
          from: gap.from,
          fromName: hostNameMap.get(gap.from) ?? gap.from ?? 'This computer',
          to: gap.to,
          toName: hostNameMap.get(gap.to) ?? gap.to ?? 'This computer',
          missingCount: gap.missing.length,
        }
      : null

    const onOtherRaw = computeOnOtherComputers(facts, things, effectiveChosen)
    const onOtherComputers: WireOtherComputerItem[] = onOtherRaw.map((item) => {
      const refEntry = refs.get(item.key)
      return {
        key: item.key,
        thing: refEntry
          ? projectWireThing(refEntry)
          : {
              key: item.key,
              kind: item.thing.kind,
              name: item.thing.name,
              meta: item.thing.meta,
              state: item.thing.state,
              version: item.thing.version,
              latest: item.thing.latest ?? null,
              account: item.thing.account ?? null,
              portable: item.thing.portable,
              ownToken: item.thing.ownToken === true,
              desktopOnly: item.thing.desktopOnly === true,
              platforms: item.thing.platforms ? [...item.thing.platforms] : null,
              remoteInstallable: item.thing.remoteInstallable !== false,
              ask: item.thing.ask ?? null,
              brand: null,
              official: false,
              removable: false,
              activeMemoryLayers: [],
              sourceKind:
                item.thing.kind === 'mcp'
                  ? 'mcp'
                  : item.thing.kind === 'skills'
                    ? 'skill'
                    : item.thing.kind === 'workflows'
                      ? 'workflow'
                      : 'plugin',
              itemId: item.key,
              listingId: null,
            },
        hostIds: [...item.hostIds],
        count: item.count,
        installable: item.installable,
      }
    })

    const wireFailures: WireInstallFailure[] = [...this.failures.entries()].map(([id, f]) => ({
      id,
      hostId: f.hostId,
      key: f.key,
      kind: f.kind,
      name: f.name,
      meta: f.meta,
      reason: f.reason,
      at: f.at,
    }))

    return {
      action: 'computers.overview',
      chosenHostId: effectiveChosen,
      computers: this.wireComputers(facts, meta),
      defaultCompareIds,
      selectedCompareIds,
      onlyDifferences,
      matrix,
      shownCount: filtered.shownCount,
      hiddenCount: filtered.hiddenCount,
      totalThings,
      updateCount,
      needsYou,
      setupGap,
      onOtherComputers,
      failures: wireFailures,
    }
  }

  private resolveItemDescriptor(
    computers: readonly ComputerFacts[],
    raw: Record<string, unknown>,
  ): ResolvedItemDescriptor {
    const rawKind = raw.kind
    const rawId = raw.id
    if (
      typeof rawKind !== 'string' ||
      !['mcp', 'skill', 'plugin', 'workflow', 'native'].includes(rawKind) ||
      typeof rawId !== 'string' ||
      rawId.length === 0 ||
      rawId.length > MAX_ITEM_ID_CHARS ||
      hasForbiddenChars(rawId)
    ) {
      throw new PreviewError('invalid_request')
    }
    const kind = rawKind as ResolvedItemDescriptor['kind']
    const titleInput = sanitizeText(raw.title ?? raw.name ?? rawId, MAX_TITLE_CHARS) || rawId
    const nameInput = sanitizeText(raw.name ?? raw.title ?? rawId, MAX_TITLE_CHARS) || rawId
    const listingId =
      typeof raw.listingId === 'string' && LISTING_ID.test(raw.listingId)
        ? raw.listingId
        : LISTING_ID.test(rawId)
          ? rawId
          : null

    const matrixKind: MatrixKind | 'native' =
      kind === 'mcp'
        ? 'mcp'
        : kind === 'skill'
          ? 'skills'
          : kind === 'workflow'
            ? 'workflows'
            : kind === 'plugin'
              ? 'plugins'
              : 'native'

    let key = thingKey(matrixKind, rawId)
    if (kind === 'plugin' && listingId) {
      key = thingKey('plugins', listingId)
    } else if (kind === 'plugin' && typeof raw.githubUrl === 'string' && raw.githubUrl.trim()) {
      key = pluginKeyOfSource({ kind: 'github', url: raw.githubUrl.trim() })
    } else if (kind === 'workflow' && listingId) {
      key = thingKey('workflows', listingId)
    } else if (kind === 'mcp' && listingId && !rawId.startsWith('kettu:')) {
      key = thingKey('mcp', `kettu:${listingId}`)
    } else if (kind === 'skill' && listingId && !rawId.startsWith('kettu:')) {
      key = thingKey('skills', `kettu:${listingId}`)
    }

    // The installed detail page uses the local instance id. A portable plugin's matrix key uses its source.
    const installed =
      kind === 'plugin'
        ? this.inventories
            .get(null)
            ?.entries.find((e) => e.source.kind === 'plugin' && e.source.plugin.id === rawId)
        : undefined
    const found =
      (installed ? { entry: installed, hostId: null } : null) ??
      this.findSourceEntry(computers, key) ??
      this.findSourceEntry(computers, thingKey(matrixKind, rawId))

    if (found) {
      const { entry } = found
      const { source, thing } = entry
      return {
        kind: source.kind,
        id: rawId,
        key: thing.key,
        title: thing.name,
        name:
          source.kind === 'skill'
            ? source.skill.name
            : source.kind === 'mcp'
              ? source.server.name
              : thing.name,
        listingId:
          listingId ??
          (source.kind === 'mcp' && source.server.source === 'kettu'
            ? listingIdOf(source.server.id)
            : source.kind === 'skill' && source.skill.source === 'kettu'
              ? listingIdOf(source.skill.id)
              : source.kind === 'workflow'
                ? source.listingId
                : source.kind === 'plugin' && source.source.kind === 'kettu'
                  ? source.source.id
                  : null),
        skillSource: source.kind === 'skill' ? source.source : null,
        pluginSource: source.kind === 'plugin' ? source.source : null,
        mcpServer: source.kind === 'mcp' ? source.server : null,
        mcpSpec: source.kind === 'mcp' ? source.server.spec : null,
        mcpSourceKind:
          source.kind === 'mcp' && source.server.source !== 'plugin' ? source.server.source : null,
        itemFacts: {
          ...(thing.desktopOnly ? { desktopOnly: true } : {}),
          ...(thing.platforms ? { platforms: thing.platforms } : {}),
          ...(thing.remoteInstallable === false ? { remoteInstallable: false } : {}),
        },
        meta: thing.meta,
        official: entry.official,
      }
    }

    const platforms: Platform[] | undefined = Array.isArray(raw.platforms)
      ? raw.platforms.map((p) => normalizePlatform(p))
      : undefined
    const desktopOnly = raw.desktopOnly === true || kind === 'native'
    const remoteInstallable = kind !== 'native'
    const sourceKind = typeof raw.sourceKind === 'string' ? raw.sourceKind : null

    const skillSource: SkillSource | null =
      kind === 'skill'
        ? listingId
          ? { kind: 'kettu', id: listingId }
          : sourceKind === 'github' && typeof raw.githubUrl === 'string' && raw.githubUrl.trim()
            ? { kind: 'github', url: raw.githubUrl.trim() }
            : { kind: 'catalog', id: rawId }
        : null

    const pluginSource: PluginSource | null =
      kind === 'plugin'
        ? listingId
          ? { kind: 'kettu', id: listingId }
          : typeof raw.githubUrl === 'string' && raw.githubUrl.trim()
            ? { kind: 'github', url: raw.githubUrl.trim() }
            : null
        : null

    return {
      kind,
      id: rawId,
      key,
      title: titleInput,
      name: nameInput,
      listingId,
      skillSource,
      pluginSource,
      mcpServer: null,
      mcpSpec: null,
      mcpSourceKind: kind === 'mcp' ? (listingId ? 'kettu' : 'registry') : null,
      itemFacts: {
        ...(desktopOnly ? { desktopOnly: true } : {}),
        ...(platforms && platforms.length > 0 ? { platforms } : {}),
        ...(!remoteInstallable ? { remoteInstallable: false } : {}),
      },
      meta: '',
      official: false,
    }
  }

  private async handleItemRail(data: Record<string, unknown>): Promise<WireItemRailResponse> {
    checkAllowedKeys(data, ITEM_RAIL_KEYS)
    if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const { facts, meta } =
      data.refresh === true || this.inventories.size === 0
        ? await this.refreshAllInventories(false)
        : this.buildComputerList()

    const desc = this.resolveItemDescriptor(facts, data)
    const installedOn = new Set<string | null>()
    const matchedEntryByHost = new Map<string | null, HostThingEntry>()
    const conflicts = new Map<string | null, string>()

    for (const computer of facts) {
      const inv = this.inventories.get(computer.id)
      if (!inv) continue
      let matched: HostThingEntry | undefined
      if (desc.kind === 'mcp') {
        const foundMcp = findInstalledMcpMatch(
          inv.servers,
          desc.mcpServer?.id ?? (desc.listingId ? `kettu:${desc.listingId}` : desc.id),
          desc.mcpSpec,
        )
        if (foundMcp) {
          matched = inv.entries.find(
            (e) => e.source.kind === 'mcp' && e.source.server.id === foundMcp.id,
          )
        }
      } else if (desc.kind === 'skill') {
        const expectedId = desc.listingId ? `kettu:${desc.listingId}` : desc.id
        matched = inv.entries.find(
          (e) => e.source.kind === 'skill' && e.source.skill.id === expectedId,
        )
        if (!matched) {
          const clash = inv.skills.find((s) => s.name === desc.name && s.id !== expectedId)
          if (clash) {
            conflicts.set(computer.id, `Name “${clash.name}” already used`)
          }
        }
      } else if (desc.kind === 'plugin') {
        matched = inv.entries.find(
          (e) =>
            e.source.kind === 'plugin' &&
            (e.thing.key === desc.key ||
              e.source.plugin.id === desc.id ||
              (desc.listingId !== null &&
                e.source.source.kind === 'kettu' &&
                e.source.source.id === desc.listingId)),
        )
      } else if (desc.kind === 'workflow') {
        matched = inv.entries.find(
          (e) =>
            e.source.kind === 'workflow' &&
            (e.thing.key === desc.key ||
              e.source.entryId === desc.id ||
              (desc.listingId !== null && e.source.listingId === desc.listingId)),
        )
      } else if (desc.kind === 'native') {
        matched = inv.entries.find(
          (e) => e.source.kind === 'native' && e.source.record.id === desc.id,
        )
      }

      if (matched) {
        installedOn.add(computer.id)
        matchedEntryByHost.set(computer.id, matched)
      }
    }

    const choices = resolveComputerChoices(facts, desc.itemFacts, installedOn, conflicts)
    const presence = summarizePresence(facts, desc.itemFacts, installedOn)
    const defaultPicked = defaultPickedIds(choices)

    const rows: WireRailComputerRow[] = facts.map((computer) => {
      const choice = choices.find((c) => c.id === computer.id)!
      const matched = matchedEntryByHost.get(computer.id) ?? null
      const failure = this.failures.get(failureKey(computer.id, desc.key))
      const busy = this.busyKeys.has(`${computer.id ?? ''}|${desc.key}`)
      const railRow = shapeRailRow(choice, computer, {
        installed: installedOn.has(computer.id),
        version: matched?.thing.version ?? null,
        latest: matched?.thing.latest ?? null,
        account: matched?.thing.account ?? null,
        attention: matched && isAttention(matched.thing.state) ? matched.thing.state : null,
        failure: failure ? { reason: failure.reason } : null,
        busy,
      })

      const wireRow: WireRailRowState =
        railRow.kind === 'cannot'
          ? { kind: 'cannot', why: railRow.why as WireComputerWhy }
          : railRow

      return {
        computer: toWireComputerFacts(
          computer,
          meta.get(computer.id) ?? {
            via: null,
            generation: null,
            cachedOnly: false,
            readError: null,
          },
        ),
        row: wireRow,
        picked: choice.picked,
        cannotRun: choice.cannotRun,
        why: choice.why as WireComputerWhy[],
        installed: installedOn.has(computer.id),
        removable: matched?.removable ?? false,
        activeMemoryLayers: matched?.activeMemoryLayers ?? [],
        requiresOAuth:
          matched?.source.kind === 'mcp'
            ? Boolean(mcpOAuthFlowOf(matched.source.server.spec))
            : Boolean(desc.mcpSpec && mcpOAuthFlowOf(desc.mcpSpec)),
      }
    })

    const ask: WireItemRailResponse['ask'] =
      desc.kind === 'plugin'
        ? 'consent'
        : desc.mcpSpec
          ? mcpOAuthFlowOf(desc.mcpSpec)
            ? 'sign-in'
            : projectWireServerInputs(desc.mcpSpec).some((i) => i.required || i.secret)
              ? 'key'
              : null
          : null

    return {
      action: 'computers.itemRail',
      itemKey: desc.key,
      kind:
        desc.kind === 'mcp'
          ? 'mcp'
          : desc.kind === 'skill'
            ? 'skills'
            : desc.kind === 'workflow'
              ? 'workflows'
              : desc.kind === 'plugin'
                ? 'plugins'
                : 'native',
      id: desc.id,
      title: desc.title,
      meta: desc.meta,
      presence,
      defaultPicked,
      rows,
      ask,
      inputs: desc.mcpSpec ? projectWireServerInputs(desc.mcpSpec) : [],
      oauthFlow: desc.mcpSpec ? mcpOAuthFlowOf(desc.mcpSpec) : null,
      pluginSource: desc.pluginSource,
    }
  }

  private async installMcpViaService(input: {
    rowId: number
    hostId: string | null
    expectedGeneration?: number
    server: MarketServer | null
    serverId: string
    listingId: string | null
    agents: 'all' | AgentId[]
    values: Record<string, string>
    connectOAuth: boolean
    detectSignIn: boolean
  }): Promise<{ ok: boolean; oauthPending?: boolean; detail?: unknown }> {
    const pool = this.getOrCreateHostPool(input.hostId, input.expectedGeneration)
    const access = this.resolveHostAccess(input.hostId, input.expectedGeneration)
    const targetAgents = await resolveTargetAgents(access.port, input.agents)

    if (input.listingId) {
      const result = (await pool.servers.handle(input.rowId, 0, {
        action: 'servers.installCommunity',
        listingId: input.listingId,
        agents: targetAgents,
        values: input.values,
        ...(input.connectOAuth ? { connectOAuth: true } : {}),
        ...(input.detectSignIn ? { detectSignIn: true } : {}),
      })) as { detail?: unknown; oauth?: unknown }
      return { ok: true, oauthPending: Boolean(result?.oauth), detail: result?.detail }
    }

    try {
      const result = (await pool.servers.handle(input.rowId, 0, {
        action: 'servers.install',
        serverId: input.serverId,
        agents: targetAgents,
        values: input.values,
        ...(input.connectOAuth ? { connectOAuth: true } : {}),
        ...(input.detectSignIn ? { detectSignIn: true } : {}),
      })) as { detail?: unknown; oauth?: unknown }
      return { ok: true, oauthPending: Boolean(result?.oauth), detail: result?.detail }
    } catch (error) {
      if (
        error instanceof PreviewError &&
        error.code === 'not_found' &&
        input.server &&
        !input.connectOAuth
      ) {
        await installFallbackMcpOnHost({
          server: input.server,
          agents: targetAgents,
          values: input.values,
          settings: access.settings,
          remoteAdmin: access.remoteAdmin,
        })
        return { ok: true }
      }
      throw error
    }
  }

  private async handleInstallOn(rowId: number, data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, INSTALL_ON_KEYS)
    const hostIds = parseHostIdList(data.hostIds)
    const expectedGens = parseExpectedGenerations(data.expectedGenerations)
    const agentsChoice = parseAgentsChoice(data.agents)
    const values = parseInputValues(data.values)
    const connectOAuth = data.connectOAuth === true
    const detectSignIn = data.detectSignIn === true

    if (this.inventories.size === 0) {
      await this.refreshAllInventories(false)
    }
    const { facts } = this.buildComputerList()
    const hostMap = new Map(facts.map((c) => [c.id, c]))

    let desc: ResolvedItemDescriptor
    if (typeof data.thingKey === 'string') {
      const key = parseThingKey(data.thingKey)
      const found = this.findSourceEntry(facts, key)
      if (!found) throw new PreviewError('not_found')
      const { entry } = found
      const wire = projectWireThing(entry)
      desc = this.resolveItemDescriptor(facts, {
        kind: wire.sourceKind,
        id: wire.itemId,
        title: wire.name,
        name:
          entry.source.kind === 'skill'
            ? entry.source.skill.name
            : entry.source.kind === 'mcp'
              ? entry.source.server.name
              : wire.name,
        ...(wire.listingId ? { listingId: wire.listingId } : {}),
      })
    } else if (isRecord(data.item)) {
      desc = this.resolveItemDescriptor(facts, data.item)
    } else {
      throw new PreviewError('invalid_request')
    }

    if (desc.kind === 'native') {
      throw new PreviewError('operation_restricted')
    }

    if (desc.kind === 'plugin') {
      // Plugins always require explicit permission consent per target host.
      const queuedAsks: WireQueuedAsk[] = hostIds
        .map((hostId) => hostMap.get(hostId))
        .filter((c): c is ComputerFacts => Boolean(c && c.online && c.owned))
        .map((computer) => ({
          askKind: 'plugin-consent',
          hostId: computer.id,
          hostName: computer.name,
          hostGeneration:
            computer.id === null ? null : (this.hub?.settingsGeneration(computer.id) ?? null),
          thingKey: desc.key,
          name: desc.title,
          meta: desc.meta,
          itemId: desc.id,
          listingId: desc.listingId,
          ...(desc.pluginSource ? { pluginSource: desc.pluginSource } : {}),
          official: desc.official,
        }))
      return {
        action: 'computers.installOn',
        status: 'needsConsent',
        thingKey: desc.key,
        results: [],
        queuedAsks,
      }
    }

    // Check whether an MCP server requires interactive sign-in or keys before installing.
    if (desc.kind === 'mcp' && desc.mcpSpec) {
      const flow = mcpOAuthFlowOf(desc.mcpSpec)
      const inputs = projectWireServerInputs(desc.mcpSpec)
      const missingRequired = inputs.filter(
        (input) => input.required && !values[input.name]?.trim(),
      )
      if (flow && !connectOAuth) {
        const queuedAsks: WireQueuedAsk[] = hostIds
          .map((hostId) => hostMap.get(hostId))
          .filter((c): c is ComputerFacts => Boolean(c && c.online && c.owned))
          .map((computer) => ({
            askKind: 'mcp-oauth',
            hostId: computer.id,
            hostName: computer.name,
            hostGeneration:
              computer.id === null ? null : (this.hub?.settingsGeneration(computer.id) ?? null),
            thingKey: desc.key,
            name: desc.title,
            meta: desc.meta,
            itemId: desc.mcpServer?.id ?? desc.id,
            listingId: desc.listingId,
            oauthFlow: flow,
          }))
        return {
          action: 'computers.installOn',
          status: 'needsOAuth',
          thingKey: desc.key,
          oauthFlow: flow,
          results: [],
          queuedAsks,
        }
      }
      if (!flow && missingRequired.length > 0) {
        const queuedAsks: WireQueuedAsk[] = hostIds
          .map((hostId) => hostMap.get(hostId))
          .filter((c): c is ComputerFacts => Boolean(c && c.online && c.owned))
          .map((computer) => ({
            askKind: 'mcp-keys',
            hostId: computer.id,
            hostName: computer.name,
            hostGeneration:
              computer.id === null ? null : (this.hub?.settingsGeneration(computer.id) ?? null),
            thingKey: desc.key,
            name: desc.title,
            meta: desc.meta,
            itemId: desc.mcpServer?.id ?? desc.id,
            listingId: desc.listingId,
            inputs,
          }))
        return {
          action: 'computers.installOn',
          status: 'needsInput',
          thingKey: desc.key,
          inputs,
          results: [],
          queuedAsks,
        }
      }
    }

    const matrixKind: MatrixKind =
      desc.kind === 'mcp' ? 'mcp' : desc.kind === 'skill' ? 'skills' : 'workflows'

    const results = await Promise.all(
      hostIds.map(async (hostId): Promise<WireInstallTargetResult> => {
        const computer = hostMap.get(hostId)
        const hostName = computer?.name ?? hostId ?? 'This computer'
        if (!computer || !computer.online || !computer.owned) {
          const reason = !computer?.owned ? 'forbidden' : 'agent_unavailable'
          return { hostId, hostName, ok: false, outcome: 'failed', errorCode: reason, reason }
        }
        const expectedGen = hostId === null ? undefined : expectedGens.get(hostId)
        const busyId = `${hostId ?? ''}|${desc.key}`
        this.busyKeys.add(busyId)
        try {
          const access = this.resolveHostAccess(hostId, expectedGen)
          if (desc.kind === 'skill') {
            if (!desc.skillSource) throw new PreviewError('operation_restricted')
            await installSkillOnHost({
              port: access.port,
              settings: access.settings,
              remoteAdmin: access.remoteAdmin,
              source: desc.skillSource,
              agents: agentsChoice,
              expectedSkillName: desc.name,
            })
          } else if (desc.kind === 'workflow') {
            if (!desc.listingId) throw new PreviewError('operation_restricted')
            await installCommunityWorkflowOnHost(access.port, desc.listingId)
          } else if (desc.kind === 'mcp') {
            const sourceAgents =
              data.agents !== undefined ? agentsChoice : (desc.mcpServer?.agents ?? 'all')
            await this.installMcpViaService({
              rowId,
              hostId,
              expectedGeneration: expectedGen,
              server: desc.mcpServer,
              serverId: desc.mcpServer?.id ?? desc.id,
              listingId: desc.listingId,
              agents: sourceAgents,
              values,
              connectOAuth,
              detectSignIn,
            })
          }
          this.clearFailure(hostId, desc.key)
          await this.refreshSingleHostInventory(hostId)
          return {
            hostId,
            hostName,
            ok: true,
            outcome: 'done',
            errorCode: null,
            reason: null,
          }
        } catch (error) {
          const errorCode = toSafeErrorCode(error, 'request_failed')
          const reason =
            error instanceof Error && error.message === 'package_changed'
              ? 'package_changed'
              : formatErrorReason(error)
          this.recordFailure({
            hostId,
            key: desc.key,
            kind: matrixKind,
            name: desc.title,
            meta: desc.meta,
            reason,
            at: Date.now(),
          })
          return { hostId, hostName, ok: false, outcome: 'failed', errorCode, reason }
        } finally {
          this.busyKeys.delete(busyId)
        }
      }),
    )

    return {
      action: 'computers.installOn',
      status: results.every((r) => r.ok)
        ? 'done'
        : results.some((r) => r.ok)
          ? 'partial'
          : 'failed',
      thingKey: desc.key,
      results,
      queuedAsks: [],
    }
  }

  private async handleSetupLikePlan(
    data: Record<string, unknown>,
  ): Promise<WireSetupLikePlanResponse> {
    checkAllowedKeys(data, SETUP_PLAN_KEYS)
    if (data.refresh !== undefined && typeof data.refresh !== 'boolean') {
      throw new PreviewError('invalid_request')
    }
    const { facts, meta } =
      data.refresh === true || this.inventories.size === 0
        ? await this.refreshAllInventories(false)
        : this.buildComputerList()
    const { things, entriesByHost } = this.thingsMap(facts)

    let fromId: string | null | undefined =
      data.fromHostId !== undefined ? parseOptionalHostId(data.fromHostId) : undefined
    let toId: string | null | undefined =
      data.toHostId !== undefined ? parseOptionalHostId(data.toHostId) : undefined

    if (fromId === undefined && toId === undefined) {
      const gap = pickSetUpGap(facts, things)
      if (gap) {
        fromId = gap.from
        toId = gap.to
      } else {
        toId = facts.find((c) => !c.thisComputer && c.online && c.owned)?.id ?? null
        fromId = pickBestSourceForTarget(facts, things, toId)
      }
    } else if (fromId === undefined && toId !== undefined) {
      fromId = pickBestSourceForTarget(facts, things, toId)
    } else if (toId === undefined && fromId !== undefined) {
      toId =
        facts.find((c) => c.id !== fromId && c.online && c.owned)?.id ??
        facts.find((c) => c.id !== fromId)?.id ??
        null
    }

    const fromFacts = facts.find((c) => c.id === fromId) ?? null
    const toFacts = facts.find((c) => c.id === toId) ?? null

    const fromThings = fromFacts ? (things.get(fromFacts.id) ?? []) : []
    const toThings = toFacts ? (things.get(toFacts.id) ?? []) : []
    const toKeySet = new Set(toThings.map((t) => t.key))
    const sharedCount = fromThings.filter((t) => toKeySet.has(t.key)).length

    const missingThings = fromFacts && toFacts ? missingOn(fromThings, toThings, toFacts) : []
    const fromEntries = fromFacts ? (entriesByHost.get(fromFacts.id) ?? []) : []
    const fromEntryByKey = new Map(fromEntries.map((e) => [e.thing.key, e]))
    const missing: WireComputerThing[] = missingThings
      .map((t) => fromEntryByKey.get(t.key))
      .filter((e): e is HostThingEntry => e !== undefined)
      .map(projectWireThing)
    const defaultPicks = defaultSetUpPicks(missingThings)

    const wireAll = this.wireComputers(facts, meta)
    const availableTargets = wireAll.filter((c) => c.owned)
    const availableSources = wireAll.filter((c) => !toFacts || c.id !== toFacts.id)

    return {
      action: 'computers.setupLikePlan',
      from: fromFacts
        ? toWireComputerFacts(
            fromFacts,
            meta.get(fromFacts.id) ?? {
              via: null,
              generation: null,
              cachedOnly: false,
              readError: null,
            },
          )
        : null,
      to: toFacts
        ? toWireComputerFacts(
            toFacts,
            meta.get(toFacts.id) ?? {
              via: null,
              generation: null,
              cachedOnly: false,
              readError: null,
            },
          )
        : null,
      fromCount: fromThings.length,
      sharedCount,
      missing,
      defaultPicks,
      availableSources,
      availableTargets,
    }
  }

  private async handleSetupLikeRun(
    rowId: number,
    data: Record<string, unknown>,
  ): Promise<WireSetupLikeRunResponse> {
    checkAllowedKeys(data, SETUP_RUN_KEYS)
    const fromHostId = parseOptionalHostId(data.fromHostId)
    const toHostId = parseOptionalHostId(data.toHostId)
    if (fromHostId === toHostId) throw new PreviewError('invalid_request')
    if (!Array.isArray(data.keys) || data.keys.length === 0 || data.keys.length > MAX_BATCH_KEYS) {
      throw new PreviewError('invalid_request')
    }
    const keys = [...new Set(data.keys.map((k) => parseThingKey(k)))]
    let toGeneration: number | undefined
    if (data.toGeneration !== undefined && data.toGeneration !== null) {
      if (
        typeof data.toGeneration !== 'number' ||
        !Number.isSafeInteger(data.toGeneration) ||
        data.toGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      toGeneration = data.toGeneration
    }

    if (this.inventories.size === 0) {
      await this.refreshAllInventories(false)
    }
    const { facts } = this.buildComputerList()
    const fromFacts = facts.find((c) => c.id === fromHostId)
    const toFacts = facts.find((c) => c.id === toHostId)
    if (!fromFacts || !toFacts) throw new PreviewError('not_found')
    if (!toFacts.online || !toFacts.owned) throw new PreviewError('agent_unavailable')

    const access = this.resolveHostAccess(toHostId, toGeneration)
    const fromEntries = this.inventories.get(fromHostId)?.entries ?? []
    const toThings = this.inventories.get(toHostId)?.entries.map((e) => e.thing) ?? []
    const eligibleKeys = new Set(
      missingOn(
        fromEntries.map((e) => e.thing),
        toThings,
        toFacts,
      ).map((t) => t.key),
    )

    let done = 0
    let asks = 0
    let failed = 0
    const results: (WireInstallTargetResult & { key: string; name: string })[] = []
    const queuedAsks: WireQueuedAsk[] = []

    for (const key of keys) {
      const entry = fromEntries.find((e) => e.thing.key === key)
      if (!entry || !eligibleKeys.has(key)) continue
      const { source, thing } = entry
      const wire = projectWireThing(entry)

      if (source.kind === 'plugin') {
        asks += 1
        queuedAsks.push({
          askKind: 'plugin-consent',
          hostId: toHostId,
          hostName: toFacts.name,
          hostGeneration: access.generation,
          thingKey: thing.key,
          name: thing.name,
          meta: thing.meta,
          itemId: source.plugin.id,
          listingId: source.source.kind === 'kettu' ? source.source.id : null,
          pluginSource: source.source,
          publisher: entry.official ? 'Kettu' : thing.meta,
          official: entry.official,
        })
        results.push({
          key: thing.key,
          name: thing.name,
          hostId: toHostId,
          hostName: toFacts.name,
          ok: true,
          outcome: 'asks',
          errorCode: null,
          reason: null,
        })
        continue
      }

      if (source.kind === 'mcp' && mcpServerAsks(source.server)) {
        asks += 1
        const flow = mcpOAuthFlowOf(source.server.spec)
        queuedAsks.push({
          askKind: flow ? 'mcp-oauth' : 'mcp-keys',
          hostId: toHostId,
          hostName: toFacts.name,
          hostGeneration: access.generation,
          thingKey: thing.key,
          name: thing.name,
          meta: thing.meta,
          itemId: source.server.id,
          listingId: wire.listingId,
          ...(flow ? { oauthFlow: flow } : { inputs: projectWireServerInputs(source.server.spec) }),
        })
        results.push({
          key: thing.key,
          name: thing.name,
          hostId: toHostId,
          hostName: toFacts.name,
          ok: true,
          outcome: 'asks',
          errorCode: null,
          reason: null,
        })
        continue
      }

      const busyId = `${toHostId ?? ''}|${thing.key}`
      this.busyKeys.add(busyId)
      try {
        // Re-check generation before each item in case the host reconnected mid-batch.
        const stepAccess = this.resolveHostAccess(toHostId, toGeneration)
        if (source.kind === 'skill') {
          if (!source.source) throw new PreviewError('operation_restricted')
          await installSkillOnHost({
            port: stepAccess.port,
            settings: stepAccess.settings,
            remoteAdmin: stepAccess.remoteAdmin,
            source: source.source,
            agents: source.skill.agents,
            expectedSkillName: source.skill.name,
          })
        } else if (source.kind === 'workflow') {
          if (!source.listingId) throw new PreviewError('operation_restricted')
          await installCommunityWorkflowOnHost(stepAccess.port, source.listingId)
        } else if (source.kind === 'mcp') {
          await this.installMcpViaService({
            rowId,
            hostId: toHostId,
            expectedGeneration: toGeneration,
            server: source.server,
            serverId: source.server.id,
            listingId: wire.listingId,
            agents: source.server.agents,
            values: {},
            connectOAuth: false,
            detectSignIn: false,
          })
        } else {
          throw new PreviewError('operation_restricted')
        }
        done += 1
        this.clearFailure(toHostId, thing.key)
        results.push({
          key: thing.key,
          name: thing.name,
          hostId: toHostId,
          hostName: toFacts.name,
          ok: true,
          outcome: 'done',
          errorCode: null,
          reason: null,
        })
      } catch (error) {
        failed += 1
        const errorCode = toSafeErrorCode(error, 'request_failed')
        const reason = formatErrorReason(error)
        this.recordFailure({
          hostId: toHostId,
          key: thing.key,
          kind: thing.kind,
          name: thing.name,
          meta: thing.meta,
          reason,
          at: Date.now(),
        })
        results.push({
          key: thing.key,
          name: thing.name,
          hostId: toHostId,
          hostName: toFacts.name,
          ok: false,
          outcome: 'failed',
          errorCode,
          reason,
        })
      } finally {
        this.busyKeys.delete(busyId)
      }
    }

    await this.refreshSingleHostInventory(toHostId)

    return {
      action: 'computers.setupLikeRun',
      fromHostId,
      toHostId,
      toName: toFacts.name,
      done,
      asks,
      failed,
      results,
      queuedAsks,
    }
  }

  private async handlePluginInspect(
    data: Record<string, unknown>,
  ): Promise<WirePluginInspectResponse> {
    checkAllowedKeys(data, PLUGIN_INSPECT_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    let expectedGen: number | undefined
    if (data.expectedGeneration !== undefined && data.expectedGeneration !== null) {
      if (
        typeof data.expectedGeneration !== 'number' ||
        !Number.isSafeInteger(data.expectedGeneration) ||
        data.expectedGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedGen = data.expectedGeneration
    }

    if (this.inventories.size === 0) {
      await this.refreshAllInventories(false)
    }
    const { facts } = this.buildComputerList()
    const targetComputer = facts.find((c) => c.id === hostId)
    if (!targetComputer || !targetComputer.online || !targetComputer.owned) {
      throw new PreviewError('agent_unavailable')
    }

    let source: PluginSource
    let tKey: string
    let meta: PluginInspectMeta = {}
    let name = ''
    let metaText = ''

    if (data.source !== undefined) {
      source = parsePluginSourceInput(data.source)
      tKey =
        typeof data.thingKey === 'string' ? parseThingKey(data.thingKey) : pluginKeyOfSource(source)
      if (isRecord(data.meta)) {
        meta = {
          ...(typeof data.meta.publisher === 'string'
            ? { publisher: sanitizeText(data.meta.publisher, 80) }
            : {}),
          ...(typeof data.meta.official === 'boolean' ? { official: data.meta.official } : {}),
          ...(typeof data.meta.title === 'string'
            ? { title: sanitizeText(data.meta.title, MAX_TITLE_CHARS) }
            : {}),
        }
      }
    } else if (typeof data.thingKey === 'string') {
      tKey = parseThingKey(data.thingKey)
      const found = this.findSourceEntry(facts, tKey)
      if (!found || found.entry.source.kind !== 'plugin') {
        throw new PreviewError('not_found')
      }
      if (found.entry.source.source.kind === 'local') {
        throw new PreviewError('operation_restricted')
      }
      source = found.entry.source.source
      name = found.entry.thing.name
      metaText = found.entry.thing.meta
      meta = {
        publisher: found.entry.official ? 'Kettu' : found.entry.thing.meta,
        official: found.entry.official,
        title: found.entry.thing.name,
      }
    } else {
      throw new PreviewError('invalid_request')
    }

    const pool = this.getOrCreateHostPool(hostId, expectedGen)
    if (source.kind === 'local') {
      throw new PreviewError('operation_restricted')
    }
    const preview = await pool.plugins.inspectPlugin(
      source.kind === 'kettu'
        ? { kind: 'kettu', id: source.id }
        : { kind: 'github', url: source.url },
      { meta },
    )

    if (this.stagedPluginPlans.size >= MAX_STAGED_PLUGIN_PLANS) {
      const oldest = this.stagedPluginPlans.keys().next().value
      if (oldest) {
        const dropped = this.stagedPluginPlans.get(oldest)
        this.stagedPluginPlans.delete(oldest)
        if (dropped) {
          const dropPool = this.hostPools.get(dropped.hostId)
          if (dropPool) {
            void dropPool.plugins.discardHandle(dropped.innerHandle).catch(() => {})
          }
        }
      }
    }

    let handle: string | null = null
    if (preview.handle && preview.installable) {
      handle = `cmpplan_${randomBytes(16).toString('hex')}`
      this.stagedPluginPlans.set(handle, {
        handle,
        hostId,
        hostGeneration: pool.generation,
        innerHandle: preview.handle,
        source,
        meta,
        thingKey: tKey,
        name: name || preview.title || preview.name,
        metaText: metaText || preview.publisher,
        fingerprint: pluginConsentFingerprint(preview),
        listingId: source.kind === 'kettu' ? source.id : null,
        version: preview.version || null,
        createdAt: Date.now(),
      })
    }

    const eligibleOtherHostIds = facts
      .filter((c) => {
        if (c.id === hostId || !c.online || !c.owned) return false
        const inv = this.inventories.get(c.id)
        if (!inv) return true
        return !inv.entries.some((e) => e.thing.key === tKey)
      })
      .map((c) => c.id)

    return {
      action: 'computers.pluginInspect',
      handle,
      hostId,
      hostName: targetComputer.name,
      hostGeneration: pool.generation,
      thingKey: tKey,
      preview: { ...preview, handle },
      eligibleOtherHostIds,
    }
  }

  private async handlePluginInstall(
    data: Record<string, unknown>,
  ): Promise<WirePluginBatchInstallResponse> {
    checkAllowedKeys(data, PLUGIN_INSTALL_KEYS)
    if (typeof data.handle !== 'string' || !COMPARE_PLAN_HANDLE_RE.test(data.handle)) {
      throw new PreviewError('invalid_request')
    }
    const staged = this.stagedPluginPlans.get(data.handle)
    if (!staged) throw new PreviewError('not_found')

    const expectedGens = parseExpectedGenerations(data.expectedGenerations)
    const targetIds = data.hostIds !== undefined ? parseHostIdList(data.hostIds) : [staged.hostId]
    const acceptRecall =
      typeof data.acceptRecall === 'string' && data.acceptRecall.length > 0
        ? data.acceptRecall
        : null
    const includeRequired = data.includeRequired !== false

    const { facts } = this.buildComputerList()
    const hostMap = new Map(facts.map((c) => [c.id, c]))

    const results = await Promise.all(
      targetIds.map(async (hostId): Promise<WireInstallTargetResult> => {
        const computer = hostMap.get(hostId)
        const hostName = computer?.name ?? hostId ?? 'This computer'
        if (!computer || !computer.online || !computer.owned) {
          return {
            hostId,
            hostName,
            ok: false,
            outcome: 'failed',
            errorCode: 'agent_unavailable',
            reason: 'agent_unavailable',
          }
        }
        const expectedGen =
          hostId === null
            ? undefined
            : expectedGens.has(hostId)
              ? expectedGens.get(hostId)
              : hostId === staged.hostId && staged.hostGeneration !== null
                ? staged.hostGeneration
                : undefined

        try {
          const pool = this.getOrCreateHostPool(hostId, expectedGen)
          if (hostId === staged.hostId) {
            await pool.plugins.installPlugin(staged.innerHandle, {
              listingId: staged.listingId,
              version: staged.version,
              acceptRecall,
              includeRequired,
            })
          } else {
            // Inspect on each additional host and verify security-sensitive permissions match
            // the reviewed plan before installing (matches upstream `packageChanged` guard).
            const otherPreview = await pool.plugins.inspectPlugin(
              staged.source.kind === 'kettu'
                ? { kind: 'kettu', id: staged.source.id }
                : staged.source.kind === 'github'
                  ? { kind: 'github', url: staged.source.url }
                  : { kind: 'local', path: staged.source.path },
              { meta: staged.meta },
            )
            const otherHandle = otherPreview.handle
            if (!otherHandle || !otherPreview.installable) {
              if (otherHandle) await pool.plugins.discardHandle(otherHandle).catch(() => {})
              throw new PreviewError('operation_restricted')
            }
            if (pluginConsentFingerprint(otherPreview) !== staged.fingerprint) {
              await pool.plugins.discardHandle(otherHandle).catch(() => {})
              const mismatchError = new PreviewError('conflict')
              mismatchError.message = 'package_changed'
              throw mismatchError
            }
            await pool.plugins.installPlugin(otherHandle, {
              listingId: staged.listingId,
              version: otherPreview.version || staged.version,
              acceptRecall,
              includeRequired,
            })
          }
          this.clearFailure(hostId, staged.thingKey)
          await this.refreshSingleHostInventory(hostId)
          return {
            hostId,
            hostName,
            ok: true,
            outcome: 'done',
            errorCode: null,
            reason: null,
          }
        } catch (error) {
          const errorCode = toSafeErrorCode(error, 'request_failed')
          const reason =
            error instanceof Error && error.message === 'package_changed'
              ? 'package_changed'
              : formatErrorReason(error)
          this.recordFailure({
            hostId,
            key: staged.thingKey,
            kind: 'plugins',
            name: staged.name,
            meta: staged.metaText,
            reason,
            at: Date.now(),
          })
          return { hostId, hostName, ok: false, outcome: 'failed', errorCode, reason }
        }
      }),
    )

    const outcome = resolveMultiHostPluginBatchOutcome(
      staged.hostId,
      results.map((r) => ({ hostId: r.hostId, ok: r.ok })),
    )

    if (outcome.shouldClose) {
      this.stagedPluginPlans.delete(staged.handle)
      if (outcome.shouldDiscardInitialPlan) {
        const initialPool = this.hostPools.get(staged.hostId)
        if (initialPool) {
          await initialPool.plugins.discardHandle(staged.innerHandle).catch(() => {})
        }
      }
    }

    return {
      action: 'computers.pluginInstall',
      allFailed: outcome.allFailed,
      shouldClose: outcome.shouldClose,
      results,
    }
  }

  private async handlePluginDiscard(data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, PLUGIN_DISCARD_KEYS)
    if (data.handle !== undefined) {
      if (typeof data.handle !== 'string' || !COMPARE_PLAN_HANDLE_RE.test(data.handle)) {
        throw new PreviewError('invalid_request')
      }
      const staged = this.stagedPluginPlans.get(data.handle)
      if (!staged) return { action: 'computers.pluginDiscard', discarded: false }
      this.stagedPluginPlans.delete(data.handle)
      const pool = this.hostPools.get(staged.hostId)
      if (pool) {
        await pool.plugins.discardHandle(staged.innerHandle).catch(() => {})
      }
      return { action: 'computers.pluginDiscard', discarded: true }
    }

    let discarded = false
    const plans = [...this.stagedPluginPlans.values()]
    this.stagedPluginPlans.clear()
    await Promise.all(
      plans.map(async (plan) => {
        discarded = true
        const pool = this.hostPools.get(plan.hostId)
        if (pool) {
          await pool.plugins.discardHandle(plan.innerHandle).catch(() => {})
        }
      }),
    )
    return { action: 'computers.pluginDiscard', discarded }
  }

  private async handleMcpOAuthConnect(
    rowId: number,
    data: Record<string, unknown>,
  ): Promise<unknown> {
    checkAllowedKeys(data, MCP_OAUTH_CONNECT_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    if (
      typeof data.serverId !== 'string' ||
      data.serverId.length === 0 ||
      data.serverId.length > MAX_ITEM_ID_CHARS ||
      hasForbiddenChars(data.serverId)
    ) {
      throw new PreviewError('invalid_request')
    }
    const serverId = data.serverId
    const agents = parseAgentsChoice(data.agents)
    const listingId =
      typeof data.listingId === 'string' && LISTING_ID.test(data.listingId)
        ? data.listingId
        : serverId.startsWith('kettu:')
          ? listingIdOf(serverId)
          : null
    let expectedGen: number | undefined
    if (data.expectedGeneration !== undefined && data.expectedGeneration !== null) {
      if (
        typeof data.expectedGeneration !== 'number' ||
        !Number.isSafeInteger(data.expectedGeneration) ||
        data.expectedGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedGen = data.expectedGeneration
    }

    const pool = this.getOrCreateHostPool(hostId, expectedGen)
    const access = this.resolveHostAccess(hostId, expectedGen)
    const inv = this.inventories.get(hostId)
    const alreadyInstalled = Boolean(inv?.servers.some((s) => s.id === serverId))

    let result: unknown
    if (alreadyInstalled) {
      result = await pool.servers.handle(rowId, 0, {
        action: 'servers.oauthConnect',
        serverId,
      })
    } else if (listingId) {
      const targetAgents = await resolveTargetAgents(access.port, agents)
      result = await pool.servers.handle(rowId, 0, {
        action: 'servers.installCommunity',
        listingId,
        agents: targetAgents,
        values: {},
        connectOAuth: true,
      })
    } else {
      const targetAgents = await resolveTargetAgents(access.port, agents)
      try {
        result = await pool.servers.handle(rowId, 0, {
          action: 'servers.install',
          serverId,
          agents: targetAgents,
          values: {},
          connectOAuth: true,
        })
      } catch (error) {
        if (
          error instanceof PreviewError &&
          error.code === 'not_found' &&
          typeof data.thingKey === 'string'
        ) {
          const { facts } = this.buildComputerList()
          const found = this.findSourceEntry(facts, parseThingKey(data.thingKey))
          if (found?.entry.source.kind === 'mcp') {
            await installFallbackMcpOnHost({
              server: found.entry.source.server,
              agents: targetAgents,
              values: {},
              settings: access.settings,
              remoteAdmin: access.remoteAdmin,
            })
            result = await pool.servers.handle(rowId, 0, {
              action: 'servers.oauthConnect',
              serverId: found.entry.source.server.id,
            })
          } else {
            throw error
          }
        } else {
          throw error
        }
      }
    }

    await this.refreshSingleHostInventory(hostId)
    return {
      action: 'computers.mcpOAuthConnect',
      hostId,
      serverId,
      ...(isRecord(result) ? { oauth: result.oauth ?? null, detail: result.detail ?? null } : {}),
    }
  }

  private async handleMcpOAuthSimple(
    rowId: number,
    action:
      'computers.mcpOAuthReopen' | 'computers.mcpOAuthCancel' | 'computers.mcpOAuthDisconnect',
    data: Record<string, unknown>,
  ): Promise<unknown> {
    checkAllowedKeys(data, MCP_OAUTH_SIMPLE_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    if (
      typeof data.serverId !== 'string' ||
      data.serverId.length === 0 ||
      data.serverId.length > MAX_ITEM_ID_CHARS ||
      hasForbiddenChars(data.serverId)
    ) {
      throw new PreviewError('invalid_request')
    }
    const pool = this.getOrCreateHostPool(hostId)
    const serverAction =
      action === 'computers.mcpOAuthReopen'
        ? 'servers.oauthReopen'
        : action === 'computers.mcpOAuthCancel'
          ? 'servers.oauthCancel'
          : 'servers.oauthDisconnect'
    const result = await pool.servers.handle(rowId, 0, {
      action: serverAction,
      serverId: data.serverId,
    })
    await this.refreshSingleHostInventory(hostId)
    return {
      ...(isRecord(result) ? result : {}),
      action,
      hostId,
      serverId: data.serverId,
    }
  }

  private async handleMcpDetectSignIn(
    rowId: number,
    data: Record<string, unknown>,
  ): Promise<unknown> {
    checkAllowedKeys(data, MCP_DETECT_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    const pool = this.getOrCreateHostPool(hostId)
    const payload: Record<string, unknown> = { action: 'servers.detectSignIn' }
    if (data.serverId !== undefined) payload.serverId = data.serverId
    if (data.listingId !== undefined) payload.listingId = data.listingId
    if (data.url !== undefined) payload.url = data.url
    if (data.headers !== undefined) payload.headers = data.headers
    const result = await pool.servers.handle(rowId, 0, payload)
    return {
      ...(isRecord(result) ? result : {}),
      action: 'computers.mcpDetectSignIn',
      hostId,
    }
  }

  private async handleUpdateItem(rowId: number, data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, UPDATE_ITEM_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    const key = parseThingKey(data.thingKey)
    let expectedGen: number | undefined
    if (data.expectedGeneration !== undefined && data.expectedGeneration !== null) {
      if (
        typeof data.expectedGeneration !== 'number' ||
        !Number.isSafeInteger(data.expectedGeneration) ||
        data.expectedGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedGen = data.expectedGeneration
    }

    if (!this.inventories.has(hostId)) {
      await this.refreshAllInventories(false)
    }
    const entry = this.inventories.get(hostId)?.entries.find((e) => e.thing.key === key)
    if (!entry) throw new PreviewError('not_found')

    const access = this.resolveHostAccess(hostId, expectedGen)
    const { source } = entry

    if (source.kind === 'workflow') {
      // Upstream rule: new workflow versions always require diff review and approval.
      return {
        action: 'computers.updateItem',
        hostId,
        thingKey: key,
        outcome: 'needsReview',
      }
    }

    if (source.kind === 'native') {
      if (hostId !== null || !this.native) {
        throw new PreviewError('operation_restricted')
      }
      const liveNative = (await this.native.listNativePlugins()).find(
        (item) => item.id === source.record.id,
      )
      const activeSessions = liveNative?.activeSessionCount ?? source.record.activeSessionCount ?? 0
      if (activeSessions > 0) {
        await this.native.deferNativePluginUpdate(source.record.id, true)
        await this.refreshSingleHostInventory(null)
        return {
          action: 'computers.updateItem',
          hostId: null,
          thingKey: key,
          outcome: 'deferred',
        }
      }
      await this.native.updateNativePlugin(source.record.id)
      await this.refreshSingleHostInventory(null)
      return {
        action: 'computers.updateItem',
        hostId: null,
        thingKey: key,
        outcome: 'updated',
      }
    }

    if (source.kind === 'plugin') {
      if (source.plugin.held) {
        return {
          action: 'computers.updateItem',
          hostId,
          thingKey: key,
          outcome: 'needsReview',
        }
      }
      await access.port.request('plugins.applyUpdate', { pluginId: source.plugin.id })
      await this.refreshSingleHostInventory(hostId)
      return {
        action: 'computers.updateItem',
        hostId,
        thingKey: key,
        outcome: 'updated',
      }
    }

    if (source.kind === 'skill') {
      if (!source.source) throw new PreviewError('operation_restricted')
      await installSkillOnHost({
        port: access.port,
        settings: access.settings,
        remoteAdmin: access.remoteAdmin,
        source: source.source,
        agents: source.skill.agents,
        allowReplaceId: source.skill.id,
      })
      await this.refreshSingleHostInventory(hostId)
      return {
        action: 'computers.updateItem',
        hostId,
        thingKey: key,
        outcome: 'updated',
      }
    }

    if (source.kind === 'mcp') {
      if (source.server.source !== 'kettu') {
        return {
          action: 'computers.updateItem',
          hostId,
          thingKey: key,
          outcome: 'needsReview',
        }
      }
      const listingId = listingIdOf(source.server.id)
      if (!listingId) throw new PreviewError('not_found')
      if (mcpServerAsks(source.server)) {
        return {
          action: 'computers.updateItem',
          hostId,
          thingKey: key,
          outcome: 'needsReview',
        }
      }
      const pool = this.getOrCreateHostPool(hostId, expectedGen)
      await pool.servers.handle(rowId, 0, {
        action: 'servers.installCommunity',
        listingId,
        agents: source.server.agents,
        values: {},
        replace: true,
      })
      await this.refreshSingleHostInventory(hostId)
      return {
        action: 'computers.updateItem',
        hostId,
        thingKey: key,
        outcome: 'updated',
      }
    }

    throw new PreviewError('unsupported_op')
  }

  private async handleRemoveItem(rowId: number, data: Record<string, unknown>): Promise<unknown> {
    checkAllowedKeys(data, REMOVE_ITEM_KEYS)
    if (data.confirm !== true) throw new PreviewError('invalid_request')
    const hostId = parseOptionalHostId(data.hostId)
    const key = parseThingKey(data.thingKey)
    let expectedGen: number | undefined
    if (data.expectedGeneration !== undefined && data.expectedGeneration !== null) {
      if (
        typeof data.expectedGeneration !== 'number' ||
        !Number.isSafeInteger(data.expectedGeneration) ||
        data.expectedGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedGen = data.expectedGeneration
    }

    if (!this.inventories.has(hostId)) {
      await this.refreshAllInventories(false)
    }
    const entry = this.inventories.get(hostId)?.entries.find((e) => e.thing.key === key)
    if (!entry) throw new PreviewError('not_found')
    if (!entry.removable) throw new PreviewError('operation_restricted')

    const access = this.resolveHostAccess(hostId, expectedGen)
    const { source } = entry

    if (source.kind === 'skill') {
      await removeSkillOnHost({
        skillId: source.skill.id,
        settings: access.settings,
        remoteAdmin: access.remoteAdmin,
      })
    } else if (source.kind === 'mcp') {
      const pool = this.getOrCreateHostPool(hostId, expectedGen)
      await pool.servers.handle(rowId, 0, {
        action: 'servers.uninstall',
        serverId: source.server.id,
        confirm: true,
      })
    } else if (source.kind === 'plugin') {
      if (!PLUGIN_ID.test(source.plugin.id)) throw new PreviewError('invalid_request')
      const pool = this.getOrCreateHostPool(hostId, expectedGen)
      await pool.plugins.uninstallPlugin(source.plugin.id, {
        version: source.plugin.contents.version ?? null,
      })
    } else if (source.kind === 'workflow') {
      await access.port.request('workflows.remove', { workflowId: source.entryId })
    } else {
      throw new PreviewError('operation_restricted')
    }

    this.clearFailure(hostId, key)
    await this.refreshSingleHostInventory(hostId)
    return {
      action: 'computers.removeItem',
      hostId,
      thingKey: key,
      removed: true,
    }
  }

  private async handleRetryAttention(
    rowId: number,
    data: Record<string, unknown>,
  ): Promise<unknown> {
    checkAllowedKeys(data, RETRY_ATTENTION_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    const key = parseThingKey(data.thingKey)
    let expectedGen: number | undefined
    if (data.expectedGeneration !== undefined && data.expectedGeneration !== null) {
      if (
        typeof data.expectedGeneration !== 'number' ||
        !Number.isSafeInteger(data.expectedGeneration) ||
        data.expectedGeneration < 0
      ) {
        throw new PreviewError('invalid_request')
      }
      expectedGen = data.expectedGeneration
    }

    if (!this.inventories.has(hostId)) {
      await this.refreshAllInventories(false)
    }

    const entry = this.inventories.get(hostId)?.entries.find((e) => e.thing.key === key)
    if (!entry) {
      // Failed install retry: re-attempt installation onto `hostId`.
      const failure = this.failures.get(failureKey(hostId, key))
      if (!failure) throw new PreviewError('not_found')
      return this.handleInstallOn(rowId, {
        action: 'computers.installOn',
        thingKey: key,
        hostIds: [hostId],
        ...(expectedGen !== undefined && hostId !== null
          ? { expectedGenerations: { [hostId]: expectedGen } }
          : {}),
      })
    }

    const access = this.resolveHostAccess(hostId, expectedGen)
    if (entry.source.kind === 'mcp') {
      await access.port.request('market.checkMcp', { serverId: entry.source.server.id })
      await this.refreshSingleHostInventory(hostId)
      return { action: 'computers.retryAttention', hostId, thingKey: key, ok: true }
    }
    if (entry.source.kind === 'plugin') {
      await access.port.request('plugins.startProgram', { pluginId: entry.source.plugin.id })
      await this.refreshSingleHostInventory(hostId)
      return { action: 'computers.retryAttention', hostId, thingKey: key, ok: true }
    }
    if (entry.source.kind === 'native') {
      const nativeId = describeNativePluginId(entry.source.record.id)
      if (hostId !== null || !this.native || !nativeId) {
        throw new PreviewError('operation_restricted')
      }
      await this.native.restartNativePlugin(nativeId)
      await this.refreshSingleHostInventory(null)
      return { action: 'computers.retryAttention', hostId: null, thingKey: key, ok: true }
    }
    throw new PreviewError('unsupported_op')
  }

  private handleDismissFailure(data: Record<string, unknown>): unknown {
    checkAllowedKeys(data, DISMISS_FAILURE_KEYS)
    const hostId = parseOptionalHostId(data.hostId)
    const key = parseThingKey(data.thingKey)
    this.clearFailure(hostId, key)
    return { action: 'computers.dismissFailure', hostId, thingKey: key, cleared: true }
  }

  async handle(id: number, _token: number, data: unknown): Promise<unknown> {
    if (this.closing) throw new PreviewError('request_failed')
    if (!isRecord(data) || typeof data.action !== 'string') {
      throw new PreviewError('invalid_request')
    }
    const { action } = data
    if (!action.startsWith('computers.')) {
      throw new PreviewError('unsupported_op')
    }

    switch (action) {
      case 'computers.overview':
        return this.handleOverview(data)
      case 'computers.itemRail':
        return this.handleItemRail(data)
      case 'computers.installOn':
        return this.handleInstallOn(id, data)
      case 'computers.setupLikePlan':
        return this.handleSetupLikePlan(data)
      case 'computers.setupLikeRun':
        return this.handleSetupLikeRun(id, data)
      case 'computers.pluginInspect':
        return this.handlePluginInspect(data)
      case 'computers.pluginInstall':
        return this.handlePluginInstall(data)
      case 'computers.pluginDiscard':
        return this.handlePluginDiscard(data)
      case 'computers.mcpOAuthConnect':
        return this.handleMcpOAuthConnect(id, data)
      case 'computers.mcpOAuthReopen':
      case 'computers.mcpOAuthCancel':
      case 'computers.mcpOAuthDisconnect':
        return this.handleMcpOAuthSimple(id, action, data)
      case 'computers.mcpDetectSignIn':
        return this.handleMcpDetectSignIn(id, data)
      case 'computers.updateItem':
        return this.handleUpdateItem(id, data)
      case 'computers.removeItem':
        return this.handleRemoveItem(id, data)
      case 'computers.retryAttention':
        return this.handleRetryAttention(id, data)
      case 'computers.dismissFailure':
        return this.handleDismissFailure(data)
      default:
        throw new PreviewError('unsupported_op')
    }
  }
}
